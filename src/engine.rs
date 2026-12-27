use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use similar::{DiffTag, TextDiff};

use crate::lnhash::{format_hash, format_lnhash, line_hash_u16};
use crate::parse::{Address, Command, Subcommand, Subst};
use crate::{EditError, LnHash};

/// Result of applying an edit script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditResult {
    /// Full edited content, split into lines (without trailing `\n`).
    pub lines: Vec<String>,
    /// New-file 1-based line numbers explicitly addressed by `p`.
    pub printed: Vec<usize>,
}

/// Most characters shown per displayed diff row when a report is truncated for display.
pub const MAXLEN: usize = 180;
/// Most diff lines shown when a report is truncated for display.
const MAX_DIFF_LINES: usize = 15;

impl EditResult {
    /// The lnhash of each line in the edited content (e.g. `"42|Py|"`).
    pub fn hashes(&self) -> Vec<String> { self.lines.iter().enumerate().map(|(i, line)| format_lnhash(i + 1, line)).collect() }

    /// The diff, then the printed lines under a `# printed` header. Either one alone shows bare. The diff headers name `path` unless it is empty. `trunc` caps diff rows at `MAXLEN` characters and the diff at 15 lines, for display.
    pub fn report(&self, original_lines: &[&str], path: &str, context: usize, trunc: bool) -> String {
        self.report_with_counts(original_lines, path, context, trunc).0
    }

    /// Like `report`, also returning total `(added, removed)` line counts from the same diff pass.
    pub fn report_with_counts(&self, original_lines: &[&str], path: &str, context: usize, trunc: bool) -> (String, usize, usize) {
        let (diff, added, removed) = self.render_diff(original_lines, path, context, trunc.then_some(MAXLEN), trunc.then_some(MAX_DIFF_LINES));
        let printed = self.format_printed();
        (if diff.is_empty() || printed.is_empty() { diff + &printed } else { format!("{diff}# printed\n{printed}") }, added, removed)
    }

    /// Render the lines addressed by `p` as a bare `lnhashview`, with no tags or headers. Line numbers are space-padded to the width of the largest one. Rows are never capped.
    pub fn format_printed(&self) -> String {
        let width = self.printed.last().map_or(0, |n| n.to_string().len());
        self.printed.iter().map(|&n| {
            let text = self.lines[n - 1].as_str();
            format!("{n:>width$}|{}|{text}\n", format_hash(line_hash_u16(text)))
        }).collect()
    }

    /// Format a unified-diff-style summary of changes.
    ///
    /// Non-header lines are prefixed with ` ` (context), `+` (added/modified), or `-` (deleted), followed by the lnhash and content. `context` controls how many unchanged lines surround each hunk (default 1). Non-empty diffs start with `--- original` and `+++ modified` headers. A result that changed nothing gives an empty string. Lines addressed by `p` are not part of the diff. `format_printed` renders them. A line that a command moved, as `m` and `sort` do, shows as removed where it stood and added where it stands.
    pub fn format_diff(&self, original_lines: &[&str], context: usize) -> String { self.format_diff_with_maxlen(original_lines, "", context, None) }

    /// `format_diff`, with `path` in both headers unless it is empty, and each row capped at `maxlen` chars plus a closing `…`. A capped row that has a changed counterpart starts shortly before their first difference, so the edit shows. A `…` after its lnhash marks the skipped head. Any other capped row keeps its head.
    pub fn format_diff_with_maxlen(&self, original_lines: &[&str], path: &str, context: usize, maxlen: Option<usize>) -> String {
        self.render_diff(original_lines, path, context, maxlen, None).0
    }

    pub(crate) fn render_diff(
        &self, original_lines: &[&str], path: &str, context: usize, maxlen: Option<usize>, max_lines: Option<usize>) -> (String, usize, usize) {
        let lines: Vec<_> = self.lines.iter().map(String::as_str).collect();
        let groups = TextDiff::from_slices(original_lines, &lines).grouped_ops(context);
        if groups.is_empty() { return (String::new(), 0, 0); }
        let (from, to) = if path.is_empty() { ("original", "modified") } else { (path, path) };
        let mut out = format!("--- {from}\n+++ {to}\n");
        let (mut left, mut elided, mut added, mut removed) = (max_lines.map_or(usize::MAX, |n| n.saturating_sub(2)), 0usize, 0usize, 0usize);
        // Emit up to `keep` rows for `texts` after line `at`, pairing against equal-length `other`, and count omitted rows as elided.
        let rows = |out: &mut String, left: &mut usize, elided: &mut usize, tag, at: usize, texts: &[&str], other: &[&str], keep: usize| {
            if keep > 0 && *elided > 0 { out.push_str(&format!("…{} lines elided…\n", std::mem::take(elided))); }
            for (k, text) in texts.iter().take(keep).enumerate() {
                let prefix = format!("{tag}{}", format_lnhash(at + k + 1, text));
                let pair = other.get(k).filter(|_| other.len() == texts.len());
                let shared = pair.map_or(0, |other| text.chars().zip(other.chars()).take_while(|(x, y)| x == y).count());
                out.push_str(&match maxlen { Some(m) => cap_row(&prefix, text, shared.saturating_sub(DIFF_LEAD), m), None => prefix + text });
                out.push('\n');
            }
            *left -= keep;
            *elided += texts.len() - keep;
        };
        for (k, group) in groups.iter().enumerate() {
            if k > 0 {
                if left > 1 {
                    out.push_str("---\n");
                    left -= 1;
                } else { (left, elided) = (0, elided + 1); }
            }
            for op in group {
                let (old, new) = (op.old_range(), op.new_range());
                if op.tag() == DiffTag::Equal {
                    let (texts, keep) = (&lines[new.clone()], new.len().min(left));
                    rows(&mut out, &mut left, &mut elided, ' ', new.start, texts, &[], keep);
                } else {
                    let (old_s, new_s) = (&original_lines[old.clone()], &lines[new.clone()]);
                    (removed, added) = (removed + old_s.len(), added + new_s.len());
                    let keep_old = old_s.len().min(left.saturating_sub(new_s.len()).max(left.div_ceil(2)));
                    let keep_new = new_s.len().min(left - keep_old);
                    rows(&mut out, &mut left, &mut elided, '-', old.start, old_s, new_s, keep_old);
                    rows(&mut out, &mut left, &mut elided, '+', new.start, new_s, old_s, keep_new);
                }
            }
        }
        if elided > 0 { out.push_str(&format!("…{elided} lines elided…\n")); }
        (out, added, removed)
    }
}

/// Shared chars kept before the first difference in a capped row that skips its head.
const DIFF_LEAD: usize = 20;

/// `prefix` then `text`, capped at `maxlen` chars plus a closing `…`. A capped row drops `skip` leading chars of `text` behind a `…`.
fn cap_row(prefix: &str, text: &str, skip: usize, maxlen: usize) -> String {
    let row = format!("{prefix}{text}");
    if row.chars().count() <= maxlen { return row; }
    let row = if skip == 0 { row } else { format!("{prefix}…{}", text.chars().skip(skip).collect::<String>()) };
    if row.chars().count() <= maxlen { row } else { row.chars().take(maxlen).chain(['…']).collect() }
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
        let mut lines = self.lines[range.clone()].to_vec();
        let joined = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
        let starts: Vec<_> = std::iter::once(0).chain(joined.match_indices('\n').map(|(i, _)| i + 1)).collect();
        let locate = |at| { let line = starts.partition_point(|&start| start <= at) - 1; (line, at - starts[line]) };
        let limit = if s.limit == 0 { usize::MAX } else { s.limit };
        let matches = s.re.captures_iter(joined.as_str()).take(limit).collect::<Result<Vec<_>, _>>().map_err(match_error)?;
        // Go from the last match to the first, so that earlier positions still hold. `done` holds the lines after the current match, last first.
        let mut done = Vec::new();
        for caps in matches.iter().rev() {
            let m = caps.get(0).unwrap();
            let ((first, start), (last, end)) = (locate(m.start()), locate(m.end()));
            done.extend(lines.drain(last + 1..).rev());
            let mut text = lines[first].text[..start].to_owned();
            caps.expand(&s.replacement, &mut text);
            text += &lines[last].text[end..];
            let mut old = lines.split_off(first);
            let texts: Vec<_> = text.split('\n').collect();
            if texts.len() != old.len() { self.stable = self.stable.min(range.start + first); }
            for (line, text) in old.iter_mut().zip(&texts) { line.set((*text).into()); }
            old.truncate(texts.len());
            lines.extend(old);
            lines.extend(texts.iter().skip(last + 1 - first).map(|text| Line::new(text)));
        }
        lines.extend(done.into_iter().rev());
        self.lines.splice(range, lines);
        Ok(!matches.is_empty())
    }

    pub(crate) fn into_result(self) -> EditResult {
        let printed = self.lines.iter().enumerate().filter_map(|(i, line)| line.printed.then_some(i + 1)).collect();
        let lines = self.lines.into_iter().map(|l| l.text).collect();
        EditResult { lines, printed }
    }
}

/// Apply `commands` to the input text.
///
/// Each command's lnhashes are verified immediately before it is applied. Single-line addresses may match the current text or a call-start hash recorded by an earlier in-place edit.
pub fn edit_text(input: &str, commands: &[Command]) -> Result<EditResult, EditError> { edit_text_with_sw(input, commands, 4) }

pub fn edit_text_with_sw(input: &str, commands: &[Command], sw: usize) -> Result<EditResult, EditError> {
    let mut eng = Engine::new(input, sw);
    for c in commands { eng.apply_command(c)?; }
    Ok(eng.into_result())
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
