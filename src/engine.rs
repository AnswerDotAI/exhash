use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use crate::lnhash::{format_hash, format_lnhash, line_hash_u16};
use crate::parse::{Address, Command, Subcommand, Subst};
use crate::{EditError, LnHash};

/// Result of applying an edit script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditResult {
    /// Full edited content, split into lines (without trailing `\n`).
    pub lines: Vec<String>,
    /// New-file 1-based line numbers that are new, changed, or reordered.
    pub modified: Vec<usize>,
    /// Old-file 1-based line numbers that were removed.
    pub deleted: Vec<usize>,
    /// For each output line, the 1-based original line number it came from (None if inserted).
    pub origins: Vec<Option<usize>>,
    /// New-file 1-based line numbers explicitly addressed by `p`.
    pub printed: Vec<usize>,
}

/// Most characters shown per displayed diff row when a report is truncated for display.
pub const MAXLEN: usize = 180;
/// Most diff lines shown when a report is truncated for display.
pub const MAX_DIFF_LINES: usize = 15;

/// `diff`, then `printed` under a `# printed` header. Either one alone shows bare.
pub fn with_printed(diff: String, printed: String) -> String {
    if diff.is_empty() || printed.is_empty() { diff + &printed } else { format!("{diff}# printed\n{printed}") }
}

/// Keep up to `max_lines` diff rows, sharing each changed block's budget between removals and additions. Mark omitted runs in place.
pub fn truncate_diff(s: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    let changed = |s: &str| matches!(s.as_bytes(), [b'-' | b'+', b'0'..=b'9', ..]);
    let mut keep = BTreeSet::new();
    let mut offset = 0;
    for run in lines.chunk_by(|a, b| changed(a) == changed(b)) {
        if keep.len() == max_lines { break; }
        let remaining = max_lines - keep.len();
        if changed(run[0]) {
            let old: Vec<_> = (offset..offset + run.len()).filter(|&i| lines[i].starts_with('-')).collect();
            let new: Vec<_> = (offset..offset + run.len()).filter(|&i| lines[i].starts_with('+')).collect();
            keep.extend((0..old.len().max(new.len())).flat_map(|i| [old.get(i), new.get(i)]).flatten().copied().take(remaining));
        } else { keep.extend((offset..offset + run.len()).take(remaining)); }
        offset += run.len();
    }
    let mut out = String::new();
    let mut next = 0;
    for i in keep.into_iter().chain([lines.len()]) {
        if i > next { out.push_str(&format!("…{} lines elided…\n", i - next)); }
        if i < lines.len() {
            out.push_str(lines[i]);
            out.push('\n');
        }
        next = i + 1;
    }
    out
}

impl EditResult {
    /// The lnhash of each line in the edited content (e.g. `"42|Py|"`).
    pub fn hashes(&self) -> Vec<String> { self.lines.iter().enumerate().map(|(i, line)| format_lnhash(i + 1, line)).collect() }

    /// The diff, then the printed lines under a `# printed` header. Either one alone shows bare. The diff headers name `path` unless it is empty. `trunc` caps diff rows at `MAXLEN` characters and the diff at `MAX_DIFF_LINES` lines, for display.
    pub fn report(&self, original_lines: &[&str], path: &str, context: usize, trunc: bool) -> String {
        let diff = self.format_diff_with_maxlen(original_lines, path, context, trunc.then_some(MAXLEN));
        with_printed(if trunc { truncate_diff(&diff, MAX_DIFF_LINES) } else { diff }, self.format_printed())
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
        let lines: Vec<_> = self.lines.iter().map(String::as_str).collect();
        if lines == original_lines { return String::new(); }
        let anchors = self.anchored(original_lines.len()).into_iter().filter_map(|j| {
            let i = self.origins[j]? - 1;
            (original_lines[i] == lines[j]).then_some((i, j))
        });
        // Rows for `texts`, whose first line follows line `at`. Where `other` has as many lines, each row skips the head that it shares with its counterpart.
        let rows = |out: &mut String, tag, at: usize, texts: &[&str], other: &[&str]| {
            for (k, text) in texts.iter().enumerate() {
                let prefix = format!("{tag}{}", format_lnhash(at + k + 1, text));
                let pair = other.get(k).filter(|_| other.len() == texts.len());
                let shared = pair.map_or(0, |other| text.chars().zip(other.chars()).take_while(|(x, y)| x == y).count());
                out.push_str(&match maxlen { Some(m) => cap_row(&prefix, text, shared.saturating_sub(DIFF_LEAD), m), None => prefix + text });
                out.push('\n');
            }
        };
        // The old and new lines of each gap between unchanged anchors.
        let mut hunks = Vec::new();
        let (mut old, mut new) = (0, 0);
        for (i, j) in anchors.chain([(original_lines.len(), lines.len())]) {
            if i > old || j > new { hunks.push((old..i, new..j)); }
            (old, new) = (i + 1, j + 1);
        }
        let (from, to) = if path.is_empty() { ("original", "modified") } else { (path, path) };
        let mut out = format!("--- {from}\n+++ {to}\n");
        // The first new line not yet shown.
        let mut shown = 0;
        for (k, (old, new)) in hunks.iter().enumerate() {
            let start = new.start.saturating_sub(context).max(shown);
            if k > 0 && start > shown { out.push_str("---\n"); }
            let (removed, added) = (&original_lines[old.clone()], &lines[new.clone()]);
            rows(&mut out, ' ', start, &lines[start..new.start], &[]);
            rows(&mut out, '-', old.start, removed, added);
            rows(&mut out, '+', new.start, added, removed);
            shown = new.end.saturating_add(context).min(hunks.get(k + 1).map_or(lines.len(), |(_, next)| next.start));
            rows(&mut out, ' ', new.end, &lines[new.end..shown], &[]);
        }
        out
    }

    /// The new lines, by index, that keep their place in a diff. They are the run of lines with rising origins that holds the most lines no command changed, and then the most lines. A diff shows each other line that has an origin as removed where it stood and added where it stands, as it shows a line moved from another file.
    fn anchored(&self, old_len: usize) -> Vec<usize> {
        // The heaviest run ending at each line, as (unchanged lines, lines), and the line before it in that run.
        // A Fenwick tree over origins gives the heaviest run that ends below an origin.
        let mut best = vec![((0, 0), None); self.origins.len()];
        let mut tree: Vec<((usize, usize), Option<usize>)> = vec![((0, 0), None); old_len + 1];
        for (i, &origin) in self.origins.iter().enumerate() {
            let Some(o) = origin else { continue };
            let (mut below, mut k) = (((0, 0), None), o - 1);
            while k > 0 {
                if tree[k].0 > below.0 { below = tree[k]; }
                k &= k - 1;
            }
            let weight = (below.0.0 + usize::from(self.modified.binary_search(&(i + 1)).is_err()), below.0.1 + 1);
            best[i] = (weight, below.1);
            let mut k = o;
            while k <= old_len {
                if weight > tree[k].0 { tree[k] = (weight, Some(i)); }
                k += k & k.wrapping_neg();
            }
        }
        let last = (0..best.len()).filter(|&i| self.origins[i].is_some()).max_by_key(|&i| best[i].0);
        let mut kept: Vec<_> = std::iter::successors(last, |&i| best[i].1).collect();
        kept.reverse();
        kept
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

/// `origin` is the original line number, unless a command added the line. `call_start` is the hash that the first in-place edit replaced.
#[derive(Debug, Clone, Default)]
struct Line { text: String, origin: Option<usize>, call_start: Option<u16>, modified: bool, printed: bool, marked: bool }

impl Line {
    fn added(text: &str) -> Self { Self { text: text.into(), modified: true, ..Default::default() } }

    fn set(&mut self, text: String) {
        if text == self.text { return; }
        self.call_start.get_or_insert(line_hash_u16(&self.text));
        self.text = text;
        self.modified = true;
    }
}

/// The first `stable` lines keep the line numbers they had at the start of the call. Their `call_start` hashes are still valid addresses.
pub(crate) struct Engine { lines: Vec<Line>, original_len: usize, stable: usize, sw: usize }

impl Engine {
    pub(crate) fn new(input: &str, sw: usize) -> Self {
        let lines: Vec<_> = input.lines().zip(1..).map(|(text, n)| Line { text: text.into(), origin: Some(n), ..Default::default() }).collect();
        Self { original_len: lines.len(), stable: lines.len(), lines, sw }
    }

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
        let lines: Vec<_> = self.lines[range.clone()].iter().map(|l| Line { printed: l.printed && !copy, ..Line::added(&l.text) }).collect();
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
            Subcommand::Append(text) => { self.splice(range.end..range.end, text.iter().map(|t| Line::added(t))); }
            Subcommand::Insert(text) => { self.splice(range.start..range.start, text.iter().map(|t| Line::added(t))); }
            Subcommand::Change(text) if text.len() == range.len() => {
                for (line, text) in self.lines[range].iter_mut().zip(text) {
                    line.set(text.clone());
                    (line.origin, line.modified) = (None, true);
                }
            }
            Subcommand::Change(text) => { self.splice(range, text.iter().map(|t| Line::added(t))); }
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
                let mut lines = self.splice(range.clone(), []);
                for line in &mut lines { line.modified = true; }
                let at = if dest > range.start { dest - lines.len() } else { dest };
                self.splice(at..at, lines);
            }
            Subcommand::Copy { dest } => {
                let dest = self.lineno(*dest);
                let lines: Vec<_> = self.lines[range].iter().map(|l| Line::added(&l.text)).collect();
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
                for line in &mut sorted { line.modified = true; }
                self.splice(range.start + first..range.end, sorted.drain(first..));
            }
            Subcommand::Print => { for line in &mut self.lines[range] { line.printed = true; } }
        }
        Ok(())
    }

    /// Substitute each line on its own, or the lines joined by newlines if the pattern or replacement holds one. Return whether anything matched.
    fn substitute(&mut self, range: Range<usize>, s: &Subst) -> Result<bool, EditError> {
        if range.is_empty() { return Ok(false); }
        if !s.re.as_str().contains('\n') && !s.replacement.contains('\n') {
            let mut matched = false;
            for line in &mut self.lines[range] {
                if let Cow::Owned(text) = s.re.try_replacen(&line.text, s.limit, s.replacement.as_str()).map_err(match_error)? {
                    matched = true;
                    line.set(text);
                }
            }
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
            lines.extend(texts.iter().skip(last + 1 - first).map(|text| Line::added(text)));
        }
        lines.extend(done.into_iter().rev());
        self.lines.splice(range, lines);
        Ok(!matches.is_empty())
    }

    pub(crate) fn into_result(self) -> EditResult {
        let origins: Vec<_> = self.lines.iter().map(|l| l.origin).collect();
        let mut kept = vec![false; self.original_len + 1];
        for &n in origins.iter().flatten() { kept[n] = true; }
        let deleted = (1..=self.original_len).filter(|&n| !kept[n]).collect();
        let modified = self.lines.iter().enumerate().filter_map(|(i, line)| line.modified.then_some(i + 1)).collect();
        let printed = self.lines.iter().enumerate().filter_map(|(i, line)| line.printed.then_some(i + 1)).collect();
        let lines: Vec<_> = self.lines.into_iter().map(|l| l.text).collect();
        EditResult { lines, modified, deleted, origins, printed }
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
