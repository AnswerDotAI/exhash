use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use similar::{DiffTag, TextDiff};

use crate::lnhash::{format_hash, format_lnhash, format_view_line, line_hash_u16};
use crate::parse::{Address, Command, Subcommand, Subst};
use crate::{EditError, LnHash};

/// Unified diff text and changed-line counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff { pub text: String, pub added: usize, pub removed: usize }

/// Result of applying an edit script to text, a file, or a notebook cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditResult {
    /// Resolved target key (`path` or `path:cell_id`), or `None` for in-memory text.
    pub path: Option<String>,
    /// Resolved notebook cell id, if targeting a cell.
    pub cell: Option<String>,
    /// Input text before edits.
    pub original_text: String,
    /// Full edited content, split into lines (without trailing `\n`).
    pub lines: Vec<String>,
    /// New-file 1-based line numbers explicitly addressed by `p`.
    pub printed: Vec<usize>,
}

/// Most characters shown per displayed diff row when a report is truncated for display.
pub const MAXLEN: usize = 180;
/// Most diff lines shown when a report is truncated for display.
const MAX_DIFF_LINES: usize = 15;

fn output_text(lines: &[String], trailing_newline: bool) -> String {
    let mut text = lines.join("\n");
    if lines.last().is_some_and(|last| trailing_newline || last.is_empty()) { text.push('\n'); }
    text
}

fn text_changed(original: &str, lines: &[String]) -> bool { original.lines().ne(lines.iter().map(String::as_str)) }

/// Return unchanged input verbatim. Edited text uses LF and keeps the original final newline unless all lines were deleted.
pub fn edited_text(original: &str, lines: &[String]) -> String {
    if text_changed(original, lines) { output_text(lines, original.ends_with('\n')) } else { original.to_owned() }
}

impl EditResult {
    /// Whether any line changed from `original_text`.
    pub fn changed(&self) -> bool { text_changed(&self.original_text, &self.lines) }

    /// Edited text with LF line endings; keeps the original final newline, or adds one for a newly written file.
    pub fn text(&self) -> String {
        if self.original_text.is_empty() && self.path.is_some() && self.cell.is_none() { return output_text(&self.lines, true); }
        edited_text(&self.original_text, &self.lines)
    }

    /// Original text split into lines.
    pub fn original_lines(&self) -> Vec<&str> { self.original_text.lines().collect() }

    /// The lnhash of each line in the edited content (e.g. `"42|Py|"`).
    pub fn hashes(&self) -> Vec<String> { self.lines.iter().enumerate().map(|(i, line)| format_lnhash(i + 1, line)).collect() }

    /// Unified diff and `(added, removed)` line counts, short-circuiting when unchanged.
    pub fn diff(&self, context: usize) -> Diff {
        if !self.changed() { return Diff::default(); }
        let original = self.original_lines();
        let lines: Vec<_> = self.lines.iter().map(String::as_str).collect();
        let diff = TextDiff::from_slices(&original, &lines);
        let (from, to) = match self.path.as_deref() { Some(p) if !p.is_empty() => (p, p), _ => ("original", "modified") };
        let text = diff.unified_diff().context_radius(context).header(from, to).to_string();
        let (added, removed) =
            diff.ops().iter().filter(|op| op.tag() != DiffTag::Equal).fold((0, 0), |(a, r), op| (a + op.new_range().len(), r + op.old_range().len()));
        Diff { text, added, removed }
    }

    /// Standard unified diff of changes (empty string when unchanged). Headers name `path`, or `original`/`modified` when unset.
    pub fn format_diff(&self, context: usize) -> String { self.diff(context).text }

    /// Render a precomputed `diff`, then printed lines under `# printed`. Either one alone shows bare. `trunc` caps diff rows at `MAXLEN` characters and the diff at 15 lines.
    pub fn format_report(&self, diff: &Diff, trunc: bool) -> String {
        let diff = if trunc && !diff.text.is_empty() { cap_diff(&diff.text) } else { diff.text.clone() };
        let printed = self.format_printed();
        if diff.is_empty() || printed.is_empty() { diff + &printed } else { format!("{diff}# printed\n{printed}") }
    }

    /// The diff, then the printed lines under a `# printed` header. Either one alone shows bare. `trunc` caps diff rows at `MAXLEN` characters and the diff at 15 lines, for display.
    pub fn report(&self, context: usize, trunc: bool) -> String { self.format_report(&self.diff(context), trunc) }

    /// Render the lines addressed by `p` as a bare `lnhashview`, with no tags or headers. Line numbers are space-padded to the width of the largest one. Rows are never capped.
    pub fn format_printed(&self) -> String {
        let width = self.printed.iter().copied().max().map_or(0, |n| n.to_string().len());
        self.printed.iter().map(|&n| format!("{}\n", format_view_line(n, &self.lines[n - 1], width))).collect()
    }
}

/// Keep at most `MAX_DIFF_LINES` lines, capping each row at `MAXLEN` characters plus `…`.
fn cap_diff(diff: &str) -> String {
    let mut lines = diff.lines();
    let mut out: String = lines.by_ref().take(MAX_DIFF_LINES).map(|line| match line.char_indices().nth(MAXLEN) {
        Some((i, _)) => format!("{}…\n", &line[..i]), None => format!("{line}\n")
    }).collect();
    let elided = lines.count();
    if elided > 0 { out.push_str(&format!("…{elided} lines elided…\n")); }
    out
}

/// `call_start` is the hash that the first in-place edit replaced.
#[derive(Debug, Clone, Default)]
struct Line { text: String, call_start: Option<u16>, printed: bool, marked: bool }

impl Line {
    fn new(text: &str) -> Self { Self { text: text.into(), ..Default::default() } }

    fn set(&mut self, text: String) {
        if text == self.text { return; }
        self.call_start.get_or_insert(line_hash_u16(&self.text));
        self.text = text;
    }
}

/// The first `stable` lines keep the line numbers they had at the start of the call. Their `call_start` hashes are still valid addresses.
pub(crate) struct Engine { lines: Vec<Line>, stable: usize, sw: usize }

impl Engine {
    pub(crate) fn new(input: &str, sw: usize) -> Self { let lines: Vec<_> = input.lines().map(Line::new).collect(); Self { stable: lines.len(), lines, sw } }

    pub(crate) fn apply_command(&mut self, cmd: &Command) -> Result<(), EditError> {
        let range = self.range(cmd)?;
        if let Some(dest) = cmd.cmd.destination() { self.verify(dest, true)?; }
        let strict = !range.is_empty();
        self.apply(range, cmd.is_single(), &cmd.cmd, strict)
    }

    /// Move or copy lines to `target`, another buffer.
    pub(crate) fn transfer(&mut self, cmd: &Command, target: &mut Self) -> Result<(), EditError> {
        let range = self.range(cmd)?;
        let dest = target.verify(cmd.cmd.destination().expect("only m/t accept a destination"), true)?;
        let copy = matches!(cmd.cmd, Subcommand::Copy { .. });
        let lines: Vec<_> = self.lines[range.clone()].iter().map(|l| Line { printed: l.printed && !copy, ..Line::new(&l.text) }).collect();
        if !copy { self.splice(range, []); }
        target.splice(dest..dest, lines);
        Ok(())
    }

    /// The indices of the lines that `cmd` addresses, after checking their hashes. `0|AA|` gives an empty range at the start.
    fn range(&self, cmd: &Command) -> Result<Range<usize>, EditError> {
        if cmd.addr1 == Address::WholeFile { return Ok(0..self.lines.len()); }
        let start = self.verify(cmd.addr1, cmd.is_single())?;
        let end = match cmd.addr2 { None => start, Some(Address::Line(n)) => n.min(self.lines.len()), Some(addr) => self.verify(addr, false)? };
        if start > end { return Err(EditError::new(format!("invalid range: {start}..{end}"))); }
        Ok(start.saturating_sub(1)..end)
    }

    fn lineno(&self, addr: Address) -> usize {
        match addr { Address::LnHash(a) => a.lineno, Address::Line(n) => n, Address::LastLine | Address::WholeFile => self.lines.len() }
    }

    /// Check that `addr` names a line with the hash it gives, and return the line number. `single` also accepts the line's call-start hash.
    fn verify(&self, addr: Address, single: bool) -> Result<usize, EditError> {
        let n = self.lineno(addr);
        if addr.is_start() { return Ok(n); }
        let Some(line) = n.checked_sub(1).and_then(|i| self.lines.get(i)) else {
            return Err(EditError::new(format!("address out of range: line {n} of {}", self.lines.len())));
        };
        let Address::LnHash(LnHash { hash, .. }) = addr else { return Ok(n) };
        let actual = line_hash_u16(&line.text);
        let call_start = line.call_start.filter(|_| single && n <= self.stable);
        if hash == actual || call_start == Some(hash) { return Ok(n); }
        let (expected, actual) = (format_hash(hash), format_hash(actual));
        Err(EditError::new(match call_start {
            Some(start) => format!(
                "stale lnhash at line {n}: line was already edited by an earlier command in this call; expected {expected}, current {actual}, call-start {}",
                format_hash(start)
            ),
            None => format!("stale lnhash at line {n}: expected {expected}, got {actual} (line changed since your view)"),
        }))
    }

    /// Replace the lines in `range`, returning them.
    fn splice(&mut self, range: Range<usize>, lines: impl IntoIterator<Item = Line>) -> Vec<Line> {
        self.stable = self.stable.min(range.start);
        self.lines.splice(range, lines).collect()
    }

    /// Apply `sub` to the lines in `range`. `single` marks a one-line address, which `j` joins with the next line. `strict` rejects a substitution with no match.
    fn apply(&mut self, range: Range<usize>, single: bool, sub: &Subcommand, strict: bool) -> Result<(), EditError> {
        match sub {
            Subcommand::Delete => { self.splice(range, []); }
            Subcommand::Append(text) => { self.splice(range.end..range.end, text.iter().map(|t| Line::new(t))); }
            Subcommand::Insert(text) => { self.splice(range.start..range.start, text.iter().map(|t| Line::new(t))); }
            Subcommand::Change(text) if text.len() == range.len() => { for (line, text) in self.lines[range].iter_mut().zip(text) { line.set(text.clone()); } }
            Subcommand::Change(text) => { self.splice(range, text.iter().map(|t| Line::new(t))); }
            Subcommand::Substitute(s) => {
                let (start, end) = (range.start + 1, range.end);
                if !self.substitute(range, s)? && strict {
                    return Err(EditError::new(format!("s: no match for pattern `{}` in {start},{end}", s.re.as_str())));
                }
            }
            Subcommand::Transliterate { source, dest } => {
                let map: HashMap<_, _> = source.chars().zip(dest.chars()).collect();
                for line in &mut self.lines[range] { line.set(line.text.chars().map(|c| *map.get(&c).unwrap_or(&c)).collect()); }
            }
            Subcommand::Indent { levels } => {
                let prefix = " ".repeat(self.sw * levels);
                for line in &mut self.lines[range] { if !line.text.trim().is_empty() { line.set(format!("{prefix}{}", line.text)); } }
            }
            Subcommand::Dedent { levels } => {
                for line in &mut self.lines[range] {
                    let next = dedent(&line.text, *levels, self.sw);
                    if next.len() != line.text.len() { line.set(next.into()); }
                }
            }
            Subcommand::Join => {
                let range = range.start..range.end + usize::from(single);
                if range.end > self.lines.len() { return Err(EditError::new("cannot join: no next line")); }
                let [first, rest @ ..] = &self.lines[range.clone()] else { return Ok(()) };
                if rest.is_empty() { return Ok(()); }
                let mut line = first.clone();
                line.set(rest.iter().fold(first.text.clone(), |text, next| join_strings(&text, &next.text)));
                self.splice(range, [line]);
            }
            Subcommand::Move { dest } => {
                let dest = self.lineno(*dest);
                if dest > range.start && dest <= range.end { return Err(EditError::new("destination is within moved range")); }
                let lines = self.splice(range.clone(), []);
                let at = if dest > range.start { dest - lines.len() } else { dest };
                self.splice(at..at, lines);
            }
            Subcommand::Copy { dest } => {
                let dest = self.lineno(*dest);
                let lines: Vec<_> = self.lines[range].iter().map(|l| Line::new(&l.text)).collect();
                self.splice(dest..dest, lines);
            }
            Subcommand::Global { invert, re, cmd } => {
                for line in &mut self.lines[range] { line.marked = re.is_match(&line.text).map_err(match_error)? != *invert; }
                // Each command applies to one line and can move the rest, but never moves a marked line above it.
                let mut at = 0;
                while let Some(i) = (at..self.lines.len()).find(|&i| self.lines[i].marked) {
                    self.lines[i].marked = false;
                    self.apply(i..i + 1, true, cmd, false)?;
                    at = i;
                }
            }
            Subcommand::Sort => {
                let mut sorted = self.lines[range.clone()].to_vec();
                sorted.sort_by(|a, b| a.text.cmp(&b.text));
                let Some(first) = sorted.iter().zip(&self.lines[range.clone()]).position(|(a, b)| a.text != b.text) else { return Ok(()) };
                self.splice(range.start + first..range.end, sorted.drain(first..));
            }
            Subcommand::Print => { for line in &mut self.lines[range] { line.printed = true; } }
        }
        Ok(())
    }

    /// Substitute each line on its own, or the lines joined by newlines if the pattern can match one. Return whether anything matched.
    fn substitute(&mut self, range: Range<usize>, s: &Subst) -> Result<bool, EditError> {
        if range.is_empty() { return Ok(false); }
        if range.len() <= 1 || !s.multiline {
            let (mut matched, mut out) = (false, None::<Vec<Line>>);
            for i in range.clone() {
                if let Cow::Owned(text) = s.re.try_replacen(&self.lines[i].text, s.limit, s.replacement.as_str()).map_err(match_error)? {
                    matched = true;
                    if let Some((first, rest)) = text.split_once('\n') {
                        let buf = out.get_or_insert_with(|| {
                            self.stable = self.stable.min(i);
                            self.lines[range.start..i].to_vec()
                        });
                        self.lines[i].set(first.into());
                        buf.push(self.lines[i].clone());
                        buf.extend(rest.split('\n').map(Line::new));
                        continue;
                    }
                    self.lines[i].set(text);
                }
                if let Some(buf) = &mut out { buf.push(self.lines[i].clone()); }
            }
            if let Some(buf) = out { self.lines.splice(range, buf); }
            return Ok(matched);
        }
        let old = &self.lines[range.clone()];
        let joined = old.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
        let starts: Vec<_> = std::iter::once(0).chain(joined.match_indices('\n').map(|(i, _)| i + 1)).collect();
        let locate = |pos| { let i = starts.partition_point(|&start| start <= pos) - 1; (range.start + i, pos - starts[i]) };
        let limit = if s.limit == 0 { usize::MAX } else { s.limit };
        let matches = s.re.captures_iter(joined.as_str()).take(limit).collect::<Result<Vec<_>, _>>().map_err(match_error)?;
        // Work backwards so each match still addresses the original lines and columns.
        for caps in matches.iter().rev() {
            let m = caps.get(0).unwrap();
            let ((first, start), (last, end)) = (locate(m.start()), locate(m.end()));
            let mut text = self.lines[first].text[..start].to_owned();
            caps.expand(&s.replacement, &mut text);
            text.push_str(&self.lines[last].text[end..]);
            let parts: Vec<_> = text.split('\n').collect();
            for (line, part) in self.lines[first..=last].iter_mut().zip(&parts) { line.set((*part).into()); }
            let old_len = last + 1 - first;
            if old_len != parts.len() {
                self.stable = self.stable.min(first);
                self.lines.splice(first + old_len.min(parts.len())..last + 1, parts.iter().skip(old_len).map(|p| Line::new(p)));
            }
        }
        Ok(!matches.is_empty())
    }

    pub(crate) fn into_result(self, path: Option<String>, cell: Option<String>, original_text: String) -> EditResult {
        let printed = self.lines.iter().enumerate().filter_map(|(i, line)| line.printed.then_some(i + 1)).collect();
        let lines = self.lines.into_iter().map(|l| l.text).collect();
        EditResult { path, cell, original_text, lines, printed }
    }
}

/// Apply `commands` to the input text.
///
/// Each command's lnhashes are verified immediately before it is applied. Single-line addresses may match the current text or a call-start hash recorded by an earlier in-place edit.
pub fn edit_text(input: &str, commands: &[Command]) -> Result<EditResult, EditError> { edit_text_with_sw(input, commands, 4) }

pub fn edit_text_with_sw(input: &str, commands: &[Command], sw: usize) -> Result<EditResult, EditError> {
    let mut eng = Engine::new(input, sw);
    for c in commands { eng.apply_command(c)?; }
    Ok(eng.into_result(None, None, input.into()))
}

fn match_error(err: fancy_regex::Error) -> EditError { EditError::new(format!("regex match failed: {err}")) }

fn join_strings(a: &str, b: &str) -> String {
    let b = b.trim_start_matches(char::is_whitespace);
    if a.is_empty() { return b.to_string(); }
    if b.is_empty() { return a.to_string(); }
    let a_end_ws = a.chars().last().map(|c| c.is_whitespace()).unwrap_or(false);
    if a_end_ws { format!("{a}{b}") } else { format!("{a} {b}") }
}

/// `line` without up to `levels` leading levels, each a tab or at most `sw` spaces.
fn dedent(mut line: &str, levels: usize, sw: usize) -> &str {
    for _ in 0..levels { line = line.strip_prefix('\t').unwrap_or_else(|| &line[line.bytes().take(sw).take_while(|&b| b == b' ').count()..]); }
    line
}
