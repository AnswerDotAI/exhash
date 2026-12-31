use fancy_regex::{Expr, Regex, RegexBuilder};
use std::sync::LazyLock;

use crate::EditError;
use crate::lnhash::{LnHash, parse_lnhash_prefix};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Address {
    LnHash(LnHash),
    /// `$` (last line in current buffer)
    LastLine,
    /// `%` (whole file; shorthand for `1,$`)
    WholeFile,
    /// A line number with no hash. Only print commands accept it, because they change nothing.
    Line(usize),
}

impl Address {
    /// Is this `0|AA|`, the position before line 1?
    pub(crate) fn is_start(self) -> bool { matches!(self, Self::LnHash(LnHash { lineno: 0, .. })) }
}

/// A fully parsed command, including any multiline text blocks.
#[derive(Debug, Clone)]
pub struct Command { pub addr1: Address, pub addr2: Option<Address>, pub cmd: Subcommand }

impl Command {
    /// Does the address name one line, rather than a range?
    pub(crate) fn is_single(&self) -> bool { self.addr2.is_none() && self.addr1 != Address::WholeFile }
}

/// A command operation.
#[derive(Debug, Clone)]
pub enum Subcommand {
    Delete,
    Substitute(Subst),
    Transliterate { source: String, dest: String },
    Append(Vec<String>),
    Insert(Vec<String>),
    Change(Vec<String>),
    Join,
    Move { dest: Address },
    Copy { dest: Address },
    /// Global (`g`) and inverted-global (`v`/`g!`).
    Global { invert: bool, re: Regex, cmd: Box<Subcommand> },
    Indent { levels: usize },
    Dedent { levels: usize },
    Sort,
    Print,
}

impl Subcommand {
    /// Does this command only print lines, so that its addresses need no hash?
    fn only_prints(&self) -> bool { match self { Self::Print => true, Self::Global { cmd, .. } => cmd.only_prints(), _ => false } }

    /// Where `m` or `t` puts its lines.
    pub(crate) fn destination(&self) -> Option<Address> {
        match self { Self::Move { dest } | Self::Copy { dest } => Some(*dest), Self::Global { cmd, .. } => cmd.destination(), _ => None }
    }
}

#[derive(Debug, Clone)]
pub struct Subst { pub re: Regex, pub replacement: String, pub limit: usize, pub multiline: bool }

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
pub enum CommandField { Str(String), Seq(Vec<CommandField>) }

pub fn command_from_fields(fields: &[CommandField]) -> Result<Command, EditError> {
    Ok(parse_fields(fields, |s| parse_address(s).map(|(a, r)| (None::<()>, a, r)))?.1)
}

/// Parse structured command fields using `parse_addr` for addresses and `m`/`t` destinations, returning their optional targets and the validated command.
pub(crate) fn parse_fields<T, E: From<EditError>>(
    fields: &[CommandField], parse_addr: impl Fn(&str) -> Result<(Option<T>, Address, &str), E>) -> Result<([Option<T>; 3], Command), E> {
    let [CommandField::Str(addr), CommandField::Str(op), rest @ ..] = fields else {
        return Err(EditError::new("command must start with (address, op) strings").into());
    };
    let (t1, addr1, tail) = parse_addr(addr)?;
    let (t2, addr2, tail) = if let Some(tail) = tail.strip_prefix(',') { let (t2, addr2, tail) = parse_addr(tail)?; (t2, Some(addr2), tail) }
    else { (None, None, tail) };
    at_end(tail)?;
    let (td, cmd) = if let ("m" | "t", [CommandField::Str(dest)]) = (op.as_str(), rest) {
        let (td, dest, tail) = parse_addr(dest)?;
        at_end(tail)?;
        (td, transfer(op, dest)?)
    } else { (None, subcommand_from_fields(op, rest)?) };
    Ok(([t1, t2, td], build_command(addr1, addr2, cmd)?))
}

fn subcommand_from_fields(op: &str, fields: &[CommandField]) -> Result<Subcommand, EditError> {
    if let "g" | "g!" | "v" = op {
        let [CommandField::Str(pattern), CommandField::Seq(inner)] = fields else {
            return Err(EditError::new(format!("{op} takes (pattern, (subcommand, ...))")));
        };
        let [CommandField::Str(iop), irest @ ..] = inner.as_slice() else { return Err(EditError::new("global subcommand must start with an op string")); };
        return global(op, pattern, subcommand_from_fields(iop, irest)?);
    }
    let fields = fields.iter().map(|f| match f {
        CommandField::Str(s) => Ok(s.as_str()), CommandField::Seq(_) => Err(EditError::new(format!("{op} fields must be strings")))
    }).collect::<Result<Vec<_>, _>>()?;
    subcommand(op, &fields)
}

/// Build any operation but a global from its fields.
fn subcommand(op: &str, fields: &[&str]) -> Result<Subcommand, EditError> {
    Ok(match (op, fields) {
        ("d", []) => Subcommand::Delete,
        ("p", []) => Subcommand::Print,
        ("j", []) => Subcommand::Join,
        ("sort", []) => Subcommand::Sort,
        ("a" | "i" | "c", [text]) => text_command(op, split_text_payload(text)),
        ("s", [pattern, replacement]) => Subcommand::Substitute(subst(pattern, replacement, "")?),
        ("s", [pattern, replacement, flags]) => Subcommand::Substitute(subst(pattern, replacement, flags)?),
        ("y", [source, dest]) if source.chars().count() == dest.chars().count() => Subcommand::Transliterate { source: (*source).into(), dest: (*dest).into() },
        ("y", [_, _]) => return Err(EditError::new("transliterate source and destination must have the same number of characters")),
        ("m" | "t", [dest]) => {
            let (addr, rest) = parse_address(dest)?;
            at_end(rest)?;
            transfer(op, addr)?
        }
        (">" | "<", [] | [_]) => {
            let levels = fields.first().map_or("", |s| s.trim());
            let levels = if levels.is_empty() { 1 } else { levels.parse().map_err(|_| EditError::new(format!("invalid number: {levels:?}")))? };
            if op == ">" { Subcommand::Indent { levels } } else { Subcommand::Dedent { levels } }
        }
        _ => {
            let usage = match op {
                "d" | "p" | "j" | "sort" => "no fields", "a" | "i" | "c" => "(text)", "s" => "(pattern, replacement[, flags])", "y" => "(source, dest)",
                "m" | "t" => "(destination)", ">" | "<" => "([levels])", _ => return Err(EditError::new(format!("unknown command: {op}")))
            };
            return Err(EditError::new(format!("{op} takes {usage}, not {} field(s)", fields.len())));
        }
    })
}

/// `a`, `i` or `c` with its lines.
fn text_command(op: &str, lines: Vec<String>) -> Subcommand {
    match op { "a" => Subcommand::Append(lines), "i" => Subcommand::Insert(lines), _ => Subcommand::Change(lines) }
}

/// `g`, or its inverses `g!` and `v`.
fn global(op: &str, pattern: &str, cmd: Subcommand) -> Result<Subcommand, EditError> {
    if matches!(cmd, Subcommand::Global { .. }) { return Err(EditError::new("global commands cannot nest")); }
    Ok(Subcommand::Global { invert: op != "g", re: build_regex(pattern, false)?, cmd: Box::new(cmd) })
}

/// `m` or `t` to the line after `dest`.
fn transfer(op: &str, dest: Address) -> Result<Subcommand, EditError> {
    match dest {
        Address::WholeFile => Err(EditError::new(format!("destination % is not allowed for {op}"))),
        Address::Line(n) => Err(EditError::new(format!("destination {n} for {op} needs a hash (lineno|hash|)"))),
        _ => Ok(if op == "m" { Subcommand::Move { dest } } else { Subcommand::Copy { dest } }),
    }
}

/// Parse commands from CLI argv, calling `read_stdin` at most once for a multiline `a`/`i`/`c` text block.
///
/// Each element of `args` is a single command line (e.g. `42|Py|s/foo/bar/g`).
pub fn parse_commands_from_args(args: &[String], read_stdin: impl FnOnce() -> Result<String, EditError>) -> Result<Vec<Command>, EditError> {
    let mut read_stdin = Some(read_stdin);
    args.iter().map(|line| {
        let (addr1, rest) = parse_address(line)?;
        let (addr2, rest) = match rest.strip_prefix(',') { Some(r) => { let (a, r) = parse_address(r)?; (Some(a), r) } None => (None, rest) };
        build_command(addr1, addr2, parse_subcommand(rest, &mut read_stdin)?)
    }).collect()
}

/// Split an `a`/`i`/`c` payload into lines at each newline.
fn split_text_payload(text: &str) -> Vec<String> { text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line).to_string()).collect() }

fn at_end(rest: &str) -> Result<(), EditError> {
    if rest.trim().is_empty() { Ok(()) } else { Err(EditError::new(format!("unexpected trailing characters in address: {rest:?}"))) }
}

/// Check that the addresses suit each other and `cmd`.
fn build_command(addr1: Address, addr2: Option<Address>, cmd: Subcommand) -> Result<Command, EditError> {
    for addr in [Some(addr1), addr2].into_iter().flatten() {
        if let Address::Line(n) = addr && !cmd.only_prints() {
            return Err(EditError::new(format!("line {n} has no hash: only p accepts a bare line number (use lineno|hash| from a fresh view)")));
        }
        if addr2.is_some() && (addr == Address::WholeFile || addr.is_start()) { return Err(EditError::new("% and 0|AA| are not allowed in ranges")); }
        if addr.is_start() && !matches!(cmd, Subcommand::Append(_) | Subcommand::Insert(_)) { return Err(EditError::new("0|AA| is only allowed with i or a")); }
    }
    Ok(Command { addr1, addr2, cmd })
}

/// Parse one address from the start of `input`, returning the remainder.
pub(crate) fn parse_address(input: &str) -> Result<(Address, &str), EditError> {
    let input = input.trim_start();
    if let Some(rest) = input.strip_prefix('$') { return Ok((Address::LastLine, rest)); }
    if let Some(rest) = input.strip_prefix('%') { return Ok((Address::WholeFile, rest)); }
    let digits = input.len() - input.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0 && !input[digits..].starts_with('|') {
        let n = input[..digits].parse().map_err(|_| EditError::new(format!("bad line number: {:?}", &input[..digits])))?;
        return Ok((Address::Line(n), &input[digits..]));
    }
    let (lh, rest) = parse_lnhash_prefix(input)?;
    if lh.lineno == 0 && lh.hash != 0 { return Err(EditError::new("0|AA| must have hash AA")); }
    Ok((Address::LnHash(lh), rest))
}

/// Parse the compact form of an operation, such as `s/foo/bar/g`.
fn parse_subcommand<F: FnOnce() -> Result<String, EditError>>(input: &str, read_stdin: &mut Option<F>) -> Result<Subcommand, EditError> {
    let input = input.trim_start();
    let first = input.chars().next().ok_or_else(|| EditError::new("missing command"))?;
    let op = ["sort", "g!"].into_iter().find(|op| input.starts_with(op)).unwrap_or(&input[..first.len_utf8()]);
    let rest = &input[op.len()..];
    let options = |rest: &str| Some(rest.trim()).filter(|s| !s.is_empty()).map(str::to_owned);
    match op {
        "g" | "g!" | "v" => { let (pattern, _, rest) = parse_delimited(rest, op)?; global(op, &pattern, parse_subcommand(rest, read_stdin)?) }
        "a" | "i" | "c" => Ok(text_command(op, if rest.is_empty() {
            let read = read_stdin.take().ok_or_else(|| EditError::new("only one command can read a text block from stdin"))?;
            read()?.lines().map(str::to_owned).collect()
        } else { split_text_payload(rest) })),
        "s" | "y" => {
            let (first, delim, rest) = parse_delimited(rest, op)?;
            let (second, rest) = scan_to_delim(rest, delim);
            let fields: Vec<_> = [first, second].into_iter().chain(rest.and_then(options)).collect();
            subcommand(op, &fields.iter().map(String::as_str).collect::<Vec<_>>())
        }
        _ => subcommand(op, options(rest).as_deref().as_slice()),
    }
}

/// Check a substitution's flags, pattern and replacement.
fn subst(pattern: &str, replacement: &str, flags: &str) -> Result<Subst, EditError> {
    if let Some(flag) = flags.trim().chars().find(|c| !matches!(c, 'g' | 'i')) { return Err(EditError::new(format!("unknown substitute flag: {flag}"))); }
    if pattern.is_empty() { return Err(EditError::new("substitute pattern may not be empty")); }
    let re = build_regex(pattern, flags.contains('i'))?;
    verify_template(&re, replacement)?;
    Ok(Subst { re, replacement: replacement.into(), limit: usize::from(!flags.contains('g')), multiline: matches_newline(pattern) })
}

fn matches_newline(pat: &str) -> bool {
    fn has_nl(e: &Expr) -> bool {
        match e {
            Expr::Any { newline: true, .. } | Expr::GeneralNewline { .. } => true, Expr::Literal { val, .. } => val.contains('\n'),
            Expr::Delegate { inner, .. } => inner.contains('\n') && regex::Regex::new(inner).is_ok_and(|r| r.is_match("\n")), _ => e.children_iter().any(has_nl)
        }
    }
    Expr::parse_tree(pat).is_ok_and(|t| has_nl(&t.expr))
}

fn build_regex(pattern: &str, case_insensitive: bool) -> Result<Regex, EditError> {
    RegexBuilder::new(pattern).case_insensitive(case_insensitive).multi_line(true).build().map_err(|e| EditError::new(format!("invalid regex: {e}")))
}

/// Strict template check: every `$` group reference in `repl` must resolve against `re`'s groups. The expand grammar substitutes unknown references with the EMPTY string -- in an editor that is silent corruption, so unknown references fail loudly here instead. `$$` (the literal-`$` escape), an unclosed `${` and a `$` before a non-name character involve no group and pass.
fn verify_template(re: &Regex, repl: &str) -> Result<(), EditError> {
    static REFERENCE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\$(?:\$|\{([^}]*)\}|([0-9A-Za-z_]+))").unwrap());
    let defined = |name: &str| match name.parse::<usize>() { Ok(i) => i < re.captures_len(), Err(_) => re.capture_names().flatten().any(|n| n == name) };
    let mut names = REFERENCE.captures_iter(repl).filter_map(|c| c.get(1).or(c.get(2))).map(|m| m.as_str());
    let Some(name) = names.find(|name| !defined(name)) else { return Ok(()) };
    Err(EditError::new(format!(
        "replacement references group '{name}', which the pattern does not define (a literal `$` is written `$$`; a numbered group followed by text is `${{1}}text`)"
    )))
}

/// Parse the first field of `op`, which starts with its delimiter. Returns the field, the delimiter and the rest after the closing one.
fn parse_delimited<'a>(input: &'a str, op: &str) -> Result<(String, char, &'a str), EditError> {
    let input = input.trim_start();
    let delim = input.chars().next().filter(|c| !c.is_alphanumeric() && *c != '\\')
        .ok_or_else(|| EditError::new(format!("{op} needs a delimiter that is not alphanumeric or a backslash, as in {op}/pattern/")))?;
    let (field, rest) = scan_to_delim(&input[delim.len_utf8()..], delim);
    Ok((field, delim, rest.ok_or_else(|| EditError::new("unterminated delimited string"))?))
}

/// Scan `input` up to the next unescaped `delim`. Returns the field and the rest after the closing `delim`. The rest is `None` when the field has no closing `delim`. A backslash escapes only `delim`.
fn scan_to_delim(input: &str, delim: char) -> (String, Option<&str>) {
    let mut out = String::new();
    let mut escaped = false;
    for (i, ch) in input.char_indices() {
        if escaped {
            if ch != delim { out.push('\\'); }
            out.push(ch);
            escaped = false;
        } else if ch == '\\' { escaped = true; }
        else if ch == delim { return (out, Some(&input[i + ch.len_utf8()..])); }
        else { out.push(ch); }
    }
    if escaped { out.push('\\'); }
    (out, None)
}
