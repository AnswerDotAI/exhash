use crate::LnHash;
use std::collections::{BTreeSet, HashMap};

use crate::EditError;
use crate::lnhash::{format_hash, format_lnhash, line_hash_u16};
use crate::parse::{Address, Command, Subcommand, Subst, build_regex};

impl Subcommand {
    fn edits_in_place(&self, range_len: usize) -> bool {
        match self {
            Self::Substitute(_) | Self::Transliterate { .. } | Self::Indent { .. } | Self::Dedent { .. } => true, Self::Change(text) => text.len() == range_len,
            Self::Global { cmd, .. } => cmd.edits_in_place(1), _ => false
        }
    }
}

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
        if self.lines.iter().map(String::as_str).eq(original_lines.iter().copied()) { return String::new(); }
        let modified = self.modified.iter().copied().collect();
        let anchors = anchored(&self.origins, &modified, original_lines.len()).into_iter().filter_map(|j| {
            let i = self.origins[j]? - 1;
            (original_lines[i] == self.lines[j]).then_some((i, j))
        });
        let row = |out: &mut String, tag, lineno, text: &str, skip| {
            let prefix = format!("{tag}{}", format_lnhash(lineno, text));
            out.push_str(&match maxlen { Some(m) => cap_row(&prefix, text, skip, m), None => prefix + text });
            out.push('\n');
        };
        let (from, to) = if path.is_empty() { ("original", "modified") } else { (path, path) };
        let mut out = String::new();
        let (mut old, mut new, mut shown, mut through) = (0, 0usize, 0, 0);
        // Each gap between unchanged anchors contains all its removals, then all its additions.
        for (i, j) in anchors.chain([(original_lines.len(), self.lines.len())]) {
            if i > old || j > new {
                let start = new.saturating_sub(context).max(shown);
                if out.is_empty() { out.push_str(&format!("--- {from}\n+++ {to}\n")); }
                else if start > shown { out.push_str("---\n"); }
                for k in start..new { row(&mut out, ' ', k + 1, &self.lines[k], 0); }
                let skips: Vec<_> = if maxlen.is_some() && i - old == j - new {
                    original_lines[old..i].iter().zip(&self.lines[new..j])
                        .map(|(a, b)| a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count().saturating_sub(DIFF_LEAD)).collect()
                } else { Vec::new() };
                for (k, text) in original_lines[old..i].iter().enumerate() { row(&mut out, '-', old + k + 1, text, skips.get(k).copied().unwrap_or(0)); }
                for (k, text) in self.lines[new..j].iter().enumerate() { row(&mut out, '+', new + k + 1, text, skips.get(k).copied().unwrap_or(0)); }
                shown = j;
                through = j.saturating_add(context).min(self.lines.len());
            }
            if j < through {
                row(&mut out, ' ', j + 1, &self.lines[j], 0);
                shown = j + 1;
            }
            (old, new) = (i + 1, j + 1);
        }
        out
    }
}

/// Shared chars kept before the first difference in a capped row that skips its head.
const DIFF_LEAD: usize = 20;

/// The new lines, by index, that keep their place in a diff. They are the run of lines with rising origins that holds the most lines no command changed, and then the most lines. A diff shows each other line that has an origin as removed where it stood and added where it stands, as it shows a line moved from another file.
fn anchored(origins: &[Option<usize>], modified: &BTreeSet<usize>, old_len: usize) -> BTreeSet<usize> {
    // The heaviest run ending at each line, as (unchanged lines, lines), and the line before it in that run.
    // A Fenwick tree over origins gives the heaviest run that ends below an origin.
    let mut best = vec![((0, 0), None); origins.len()];
    let mut tree: Vec<((usize, usize), Option<usize>)> = vec![((0, 0), None); old_len + 1];
    for (i, &origin) in origins.iter().enumerate() {
        let Some(o) = origin else { continue };
        let (mut below, mut k) = (((0, 0), None), o - 1);
        while k > 0 {
            if tree[k].0 > below.0 { below = tree[k]; }
            k &= k - 1;
        }
        let weight = (below.0.0 + usize::from(!modified.contains(&(i + 1))), below.0.1 + 1);
        best[i] = (weight, below.1);
        let mut k = o;
        while k <= old_len {
            if weight > tree[k].0 { tree[k] = (weight, Some(i)); }
            k += k & k.wrapping_neg();
        }
    }
    let mut kept = BTreeSet::new();
    let mut at = (0..origins.len()).filter(|&i| origins[i].is_some()).max_by_key(|&i| best[i].0);
    while let Some(i) = at {
        kept.insert(i);
        at = best[i].1;
    }
    kept
}

/// `prefix` then `text`, capped at `maxlen` chars plus a closing `…`. A capped row drops `skip` leading chars of `text` behind a `…`.
fn cap_row(prefix: &str, text: &str, skip: usize, maxlen: usize) -> String {
    let row = format!("{prefix}{text}");
    if row.chars().count() <= maxlen { return row; }
    let row = if skip == 0 { row } else { format!("{prefix}…{}", text.chars().skip(skip).collect::<String>()) };
    if row.chars().count() <= maxlen { row } else { row.chars().take(maxlen).chain(['…']).collect() }
}

#[derive(Debug, Clone)]
struct Line { text: String, origin: Option<usize>, call_start: Option<(usize, u16)>, modified: bool, printed: bool, global_mark: bool }

pub(crate) struct Engine { lines: Vec<Line>, original_len: usize, call_start_hashes: HashMap<usize, u16>, sw: usize }

impl Engine {
    pub(crate) fn new(input: &str, sw: usize) -> Self {
        let lines: Vec<_> = input.lines().enumerate().map(|(i, text)| {
            let line = i + 1;
            let hash = line_hash_u16(text);
            Line { text: text.into(), origin: Some(line), call_start: Some((line, hash)), modified: false, printed: false, global_mark: false }
        }).collect();
        Self { original_len: lines.len(), lines, call_start_hashes: HashMap::new(), sw }
    }

    pub(crate) fn apply_command(&mut self, cmd: &Command) -> Result<(), EditError> {
        self.verify_command_addresses(cmd)?;
        self.verify_subcommand_refs(&cmd.cmd)?;
        let (start, end, is_range) = self.resolve_command_range(cmd)?;
        if start > end && start != 0 { return Err(EditError::new(format!("invalid range: {start}..{end}"))); }
        let before = self.lines.clone();
        self.apply_subcommand(start, end, is_range, &cmd.cmd, true)?;
        self.track_command_effect(&before, start, end, &cmd.cmd);
        Ok(())
    }

    fn verify_command_addresses(&self, cmd: &Command) -> Result<(), EditError> {
        let single = !cmd.has_comma && cmd.addr2.is_none();
        self.verify_address(cmd.addr1, &cmd.cmd, single)?;
        if let Some(a2) = cmd.addr2 { self.verify_address(a2, &cmd.cmd, false)?; }
        Ok(())
    }

    fn verify_subcommand_refs(&self, cmd: &Subcommand) -> Result<(), EditError> {
        match cmd {
            Subcommand::Move { dest } | Subcommand::Copy { dest } => { self.verify_destination(*dest)?; Ok(()) }
            Subcommand::Global { cmd, .. } => self.verify_subcommand_refs(cmd), _ => Ok(())
        }
    }

    fn verify_address(&self, addr: Address, cmd: &Subcommand, allow_call_start: bool) -> Result<(), EditError> {
        match addr {
            Address::LnHash(lh) => self.verify_lnhash(lh, cmd, allow_call_start), Address::LastLine => self.resolve_last_line().map(|_| ()),
            Address::WholeFile | Address::Line(_) => Ok(())
        }
    }

    fn verify_destination(&self, dest: Address) -> Result<(), EditError> {
        match dest {
            Address::LnHash(addr) if addr.lineno == 0 && addr.hash == 0 => Ok(()), Address::LnHash(lh) => self.verify_lnhash_basic(lh, true),
            Address::LastLine => self.resolve_last_line().map(|_| ()), Address::WholeFile => Err(EditError::new("destination % is not allowed")),
            Address::Line(n) => Err(EditError::new(format!("destination {n} needs a hash (lineno|hash|)")))
        }
    }

    fn verify_lnhash(&self, addr: LnHash, cmd: &Subcommand, allow_call_start: bool) -> Result<(), EditError> {
        if addr.lineno == 0 {
            // Only valid for i/a, enforced by parser.
            if addr.hash != 0 { return Err(EditError::new("0|AA| must have hash AA")); }
            match cmd { Subcommand::Append(_) | Subcommand::Insert(_) => Ok(()), _ => Err(EditError::new("0|AA| is only valid with i or a")) }
        } else { self.verify_lnhash_basic(addr, allow_call_start) }
    }

    fn verify_lnhash_basic(&self, addr: LnHash, allow_call_start: bool) -> Result<(), EditError> {
        if addr.lineno == 0 { return Err(EditError::new("address 0 is not allowed here")); }
        if addr.lineno > self.lines.len() { return Err(EditError::new(format!("address out of range: {} > {}", addr.lineno, self.lines.len()))); }
        let actual = line_hash_u16(&self.lines[addr.lineno - 1].text);
        if actual == addr.hash { return Ok(()); }
        if allow_call_start && self.call_start_hashes.get(&addr.lineno).copied() == Some(addr.hash) { return Ok(()); }
        if allow_call_start && let Some(start) = self.call_start_hashes.get(&addr.lineno) {
            return Err(EditError::new(format!(
                "stale lnhash at line {}: line was already edited by an earlier command in this call; expected {}, current {}, call-start {}", addr.lineno,
                format_hash(addr.hash), format_hash(actual), format_hash(*start)
            )));
        }
        Err(EditError::new(format!(
            "stale lnhash at line {}: expected {}, got {} (line changed since your view)", addr.lineno, format_hash(addr.hash), format_hash(actual)
        )))
    }

    fn track_command_effect(&mut self, before: &[Line], start: usize, end: usize, sub: &Subcommand) {
        let changed = before.len() != self.lines.len() || before.iter().zip(&self.lines).any(|(old, new)| old.text != new.text);
        if !changed { return; }
        if before.len() == self.lines.len() && sub.edits_in_place(end.saturating_sub(start) + 1) {
            for (idx, (old, new)) in before.iter().zip(&self.lines).enumerate() {
                if old.text != new.text && let Some((_, hash)) = new.call_start { self.call_start_hashes.entry(idx + 1).or_insert(hash); }
            }
        } else {
            let identity = before.iter().zip(&self.lines).position(|(old, new)| old.call_start != new.call_start);
            let text = before.iter().zip(&self.lines).position(|(old, new)| old.text != new.text);
            let first = identity.into_iter().chain(text).min().unwrap_or(before.len().min(self.lines.len()));
            self.invalidate_from(first + 1);
        }
    }

    fn invalidate_from(&mut self, line: usize) {
        self.call_start_hashes.retain(|current, _| *current < line);
        for current in self.lines.iter_mut().skip(line.saturating_sub(1)) { current.call_start = None; }
    }

    pub(crate) fn transfer(&mut self, cmd: &Command, target: &mut Self) -> Result<(), EditError> {
        let (dest, copy) = match cmd.cmd {
            Subcommand::Move { dest } => (dest, false), Subcommand::Copy { dest } => (dest, true), _ => unreachable!("only m/t accept a destination")
        };
        self.verify_command_addresses(cmd)?;
        target.verify_destination(dest)?;
        let (start, end, _) = self.resolve_command_range(cmd)?;
        let dest = target.resolve_destination_lineno(dest)?;
        if start == 0 && end == 0 { return Ok(()); }
        let (s, e) = self.resolve_range(start, end)?;
        let mut lines = if copy { self.lines[s..=e].to_vec() } else {
            let taken = self.lines.drain(s..=e).collect();
            self.invalidate_from(start);
            taken
        };
        for line in &mut lines {
            line.origin = None;
            line.call_start = None;
            line.modified = true;
            if copy { line.printed = false; }
        }
        target.lines.splice(dest..dest, lines);
        target.invalidate_from(dest + 1);
        Ok(())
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

    fn resolve_command_range(&self, cmd: &Command) -> Result<(usize, usize, bool), EditError> {
        if matches!(cmd.addr1, Address::WholeFile) {
            if cmd.has_comma || cmd.addr2.is_some() { return Err(EditError::new("% is already a whole-file range")); }
            return Ok(self.resolve_whole_file_range());
        }

        let start = self.resolve_address_lineno(cmd.addr1)?;
        let end = match cmd.addr2 { Some(a) => self.resolve_address_lineno(a)?, None => start };
        Ok((start, end, cmd.has_comma))
    }

    fn resolve_address_lineno(&self, addr: Address) -> Result<usize, EditError> {
        match addr {
            Address::LnHash(a) => Ok(a.lineno), Address::Line(n) => Ok(n), Address::LastLine => self.resolve_last_line(),
            Address::WholeFile => Err(EditError::new("% is only allowed as the first address"))
        }
    }

    fn resolve_destination_lineno(&self, dest: Address) -> Result<usize, EditError> {
        match dest {
            Address::LnHash(lh) => Ok(lh.lineno), Address::Line(n) => Ok(n), Address::LastLine => self.resolve_last_line(),
            Address::WholeFile => Err(EditError::new("destination % is not allowed"))
        }
    }

    fn resolve_last_line(&self) -> Result<usize, EditError> {
        if self.lines.is_empty() { Err(EditError::new("address '$' out of range on empty file")) } else { Ok(self.lines.len()) }
    }

    fn resolve_whole_file_range(&self) -> (usize, usize, bool) { if self.lines.is_empty() { (0, 0, true) } else { (1, self.lines.len(), true) } }

    fn apply_subcommand(&mut self, start: usize, end: usize, has_comma: bool, sub: &Subcommand, strict: bool) -> Result<(), EditError> {
        if has_comma && start == 0 && end == 0 { return self.apply_empty_range(sub); }
        match sub {
            Subcommand::Delete => self.delete_range(start, end),
            Subcommand::Substitute(s) => {
                let matched = self.substitute_range(start, end, s)?;
                if strict && !matched { return Err(EditError::new(format!("s: no match for pattern `{}` in {start},{end}", s.re.as_str()))); }
                Ok(())
            }
            Subcommand::Transliterate { source, dest } => self.transliterate_range(start, end, source, dest),
            Subcommand::Append(text) => self.append_after(start, end, text),
            Subcommand::Insert(text) => self.insert_before(start, text),
            Subcommand::Change(text) => self.change_range(start, end, text),
            Subcommand::Join => { if has_comma { self.join_range(start, end) } else { self.join_with_next(start) } }
            Subcommand::Move { dest } => self.move_range(start, end, self.resolve_destination_lineno(*dest)?),
            Subcommand::Copy { dest } => self.copy_range(start, end, self.resolve_destination_lineno(*dest)?),
            Subcommand::Global { invert, pattern, cmd } => self.global(start, end, *invert, pattern, cmd),
            Subcommand::Indent { levels } => self.indent_range(start, end, *levels),
            Subcommand::Dedent { levels } => self.dedent_range(start, end, *levels),
            Subcommand::Sort => self.sort_range(start, end),
            Subcommand::Print => self.print_range(start, end),
        }
    }

    fn apply_empty_range(&mut self, sub: &Subcommand) -> Result<(), EditError> {
        match sub { Subcommand::Append(text) | Subcommand::Insert(text) | Subcommand::Change(text) => self.insert_before(0, text), _ => Ok(()) }
    }

    fn resolve_range(&self, start: usize, end: usize) -> Result<(usize, usize), EditError> { self.resolve_range_mode(start, end, false) }

    fn resolve_range_mode(&self, start: usize, end: usize, clamp_end: bool) -> Result<(usize, usize), EditError> {
        if start == 0 || end == 0 { return Err(EditError::new("address 0 is not valid for this command")); }
        if start > end { return Err(EditError::new(format!("invalid range: {start}..{end}"))); }
        let len = self.lines.len();
        if !clamp_end && end > len { return Err(EditError::new(format!("address out of range: {end} > {len}"))); }
        if start > len { return Err(EditError::new(format!("address out of range: {start} > {len}"))); }
        Ok((start - 1, end.min(len) - 1))
    }

    fn delete_range(&mut self, start: usize, end: usize) -> Result<(), EditError> {
        let (s, e) = self.resolve_range(start, end)?;
        self.lines.drain(s..=e);
        Ok(())
    }

    fn substitute_range(&mut self, start: usize, end: usize, s: &Subst) -> Result<bool, EditError> {
        let (s_idx, e_idx) = self.resolve_range(start, end)?;
        let replace = |text: &str| -> Result<Option<String>, EditError> {
            Ok(match s.re.try_replacen(text, s.limit, s.replacement.as_str()).map_err(match_error)? {
                std::borrow::Cow::Owned(new) => Some(new), std::borrow::Cow::Borrowed(_) => None
            })
        };
        let lines = &mut self.lines[s_idx..=e_idx];
        if s.re.as_str().contains('\n') || s.replacement.contains('\n') {
            let joined = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
            let Some(result) = replace(&joined)? else { return Ok(false); };
            if result != joined {
                let new: Vec<_> = result.split('\n').enumerate().map(|(i, text)| {
                    let old = lines.get(i);
                    Line { text: text.into(), origin: old.and_then(|l| l.origin), call_start: old.and_then(|l| l.call_start), modified: true, printed: false,
                        global_mark: false }
                }).collect();
                self.lines.splice(s_idx..=e_idx, new);
            }
            return Ok(true);
        }
        let mut matched = false;
        for line in lines {
            let Some(new) = replace(&line.text)? else { continue };
            matched = true;
            if new != line.text {
                line.text = new;
                line.modified = true;
            }
        }
        Ok(matched)
    }

    fn transliterate_range(&mut self, start: usize, end: usize, source: &str, dest: &str) -> Result<(), EditError> {
        let (s_idx, e_idx) = self.resolve_range(start, end)?;
        let map: HashMap<char, char> = source.chars().zip(dest.chars()).collect();
        for idx in s_idx..=e_idx {
            let old = self.lines[idx].text.clone();
            let new: String = old.chars().map(|ch| map.get(&ch).copied().unwrap_or(ch)).collect();
            if new != old {
                self.lines[idx].text = new;
                self.lines[idx].modified = true;
            }
        }
        Ok(())
    }

    fn append_after(&mut self, start: usize, end: usize, text: &[String]) -> Result<(), EditError> {
        // Append uses the end of the range if provided.
        let after = if start == 0 { 0 } else { end };
        let insert_at = if after == 0 { 0 } else {
            if after > self.lines.len() { return Err(EditError::new(format!("address out of range: {after} > {}", self.lines.len()))); }
            after
        };

        if text.is_empty() { return Ok(()); }

        let new_lines: Vec<Line> =
            text.iter().map(|t| Line { text: t.clone(), origin: None, call_start: None, modified: true, printed: false, global_mark: false }).collect();

        self.lines.splice(insert_at..insert_at, new_lines);
        Ok(())
    }

    fn insert_before(&mut self, before: usize, text: &[String]) -> Result<(), EditError> {
        let insert_at = if before == 0 { 0 } else {
            if before > self.lines.len() { return Err(EditError::new(format!("address out of range: {before} > {}", self.lines.len()))); }
            before - 1
        };

        if text.is_empty() { return Ok(()); }

        let new_lines: Vec<Line> =
            text.iter().map(|t| Line { text: t.clone(), origin: None, call_start: None, modified: true, printed: false, global_mark: false }).collect();

        self.lines.splice(insert_at..insert_at, new_lines);
        Ok(())
    }

    fn change_range(&mut self, start: usize, end: usize, text: &[String]) -> Result<(), EditError> {
        let (s, e) = self.resolve_range(start, end)?;
        let removed: Vec<Line> = self.lines.drain(s..=e).collect();
        let call_starts: Vec<Option<(usize, u16)>> = removed.iter().map(|line| line.call_start).collect();

        if text.is_empty() { return Ok(()); }

        let new_lines: Vec<Line> = text.iter().enumerate().map(|(i, t)| Line { text: t.clone(), origin: None,
                call_start: (text.len() == removed.len()).then(|| call_starts[i]).flatten(), modified: true, printed: false, global_mark: false }).collect();

        self.lines.splice(s..s, new_lines);
        Ok(())
    }

    fn join_with_next(&mut self, line: usize) -> Result<(), EditError> {
        if line == 0 { return Err(EditError::new("address 0 is not valid for join")); }
        if self.lines.len() < 2 { return Err(EditError::new("cannot join: file has fewer than 2 lines")); }
        if line >= self.lines.len() { return Err(EditError::new("cannot join: no next line")); }
        let idx = line - 1;
        let joined = join_strings(&self.lines[idx].text, &self.lines[idx + 1].text);
        if joined != self.lines[idx].text {
            self.lines[idx].text = joined;
            self.lines[idx].modified = true;
        }
        self.lines.remove(idx + 1);
        Ok(())
    }

    fn join_range(&mut self, start: usize, end: usize) -> Result<(), EditError> {
        let (s, e) = self.resolve_range(start, end)?;
        if s == e { return Ok(()); }
        let mut joined = self.lines[s].text.clone();
        for i in (s + 1)..=e { joined = join_strings(&joined, &self.lines[i].text); }
        if joined != self.lines[s].text {
            self.lines[s].text = joined;
            self.lines[s].modified = true;
        }
        // Remove the rest.
        self.lines.drain((s + 1)..=e);
        Ok(())
    }

    fn move_range(&mut self, start: usize, end: usize, dest: usize) -> Result<(), EditError> {
        let (s, e) = self.resolve_range(start, end)?;
        if dest > self.lines.len() { return Err(EditError::new(format!("destination out of range: {dest} > {}", self.lines.len()))); }
        if dest >= start && dest <= end { return Err(EditError::new("destination is within moved range")); }

        let seg_len = e - s + 1;
        let mut seg: Vec<Line> = self.lines.drain(s..=e).collect();
        for l in &mut seg { l.modified = true; }

        let insert_at = if dest < start { dest } else {
            // dest > end
            dest - seg_len
        };

        self.lines.splice(insert_at..insert_at, seg);
        Ok(())
    }

    fn copy_range(&mut self, start: usize, end: usize, dest: usize) -> Result<(), EditError> {
        let (s, e) = self.resolve_range(start, end)?;
        if dest > self.lines.len() { return Err(EditError::new(format!("destination out of range: {dest} > {}", self.lines.len()))); }

        let mut seg: Vec<Line> = self.lines[s..=e].iter()
            .map(|l| Line { text: l.text.clone(), origin: None, call_start: None, modified: true, printed: false, global_mark: false }).collect();

        let insert_at = dest;
        self.lines.splice(insert_at..insert_at, seg.drain(..));
        Ok(())
    }

    fn indent_range(&mut self, start: usize, end: usize, levels: usize) -> Result<(), EditError> {
        let (s, e) = self.resolve_range(start, end)?;
        if levels == 0 || self.sw == 0 { return Ok(()); }
        let prefix = " ".repeat(self.sw * levels);
        for line in &mut self.lines[s..=e] {
            if line.text.trim().is_empty() { continue; }
            line.text = format!("{prefix}{}", line.text);
            line.modified = true;
        }
        Ok(())
    }

    fn dedent_range(&mut self, start: usize, end: usize, levels: usize) -> Result<(), EditError> {
        let (s, e) = self.resolve_range(start, end)?;
        if levels == 0 || self.sw == 0 { return Ok(()); }
        for idx in s..=e {
            let old = self.lines[idx].text.clone();
            let new = dedent(&old, levels, self.sw);
            if new != old {
                self.lines[idx].text = new;
                self.lines[idx].modified = true;
            }
        }
        Ok(())
    }

    fn sort_range(&mut self, start: usize, end: usize) -> Result<(), EditError> {
        let (s, e) = self.resolve_range(start, end)?;
        if s == e { return Ok(()); }
        let before: Vec<String> = self.lines[s..=e].iter().map(|l| l.text.clone()).collect();
        self.lines[s..=e].sort_by(|a, b| a.text.cmp(&b.text));
        let after: Vec<String> = self.lines[s..=e].iter().map(|l| l.text.clone()).collect();
        if before != after { for l in &mut self.lines[s..=e] { l.modified = true; } }
        Ok(())
    }

    fn print_range(&mut self, start: usize, end: usize) -> Result<(), EditError> {
        let (s, e) = self.resolve_range_mode(start, end, true)?;
        for idx in s..=e { self.lines[idx].printed = true; }
        Ok(())
    }

    fn global(&mut self, start: usize, end: usize, invert: bool, pattern: &str, subcmd: &Subcommand) -> Result<(), EditError> {
        let (s, e) = self.resolve_range_mode(start, end, matches!(subcmd, Subcommand::Print))?;
        let re = build_regex(pattern, false)?;

        // Clear existing marks.
        for l in &mut self.lines { l.global_mark = false; }

        for idx in s..=e {
            let m = re.is_match(&self.lines[idx].text).map_err(match_error)?;
            self.lines[idx].global_mark = if invert { !m } else { m };
        }

        let mut idx = 0usize;
        while idx < self.lines.len() {
            if self.lines[idx].global_mark {
                self.lines[idx].global_mark = false;
                // Apply subcommand to this line (single-line address, no comma).
                let line_no = idx + 1;
                self.apply_subcommand(line_no, line_no, false, subcmd, false)?;
                // Do not increment idx; after mutations, re-check this position.
                continue;
            }
            idx += 1;
        }

        // Ensure marks are cleared.
        for l in &mut self.lines { l.global_mark = false; }

        Ok(())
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

fn dedent(line: &str, levels: usize, sw: usize) -> String {
    let mut s = line.to_string();
    if sw == 0 { return s; }
    for _ in 0..levels {
        if s.starts_with('\t') { s = s[1..].to_string(); continue; }
        // Remove up to `sw` leading spaces as one level.
        let mut removed = 0usize;
        let bytes = s.as_bytes();
        while removed < sw && removed < bytes.len() && bytes[removed] == b' ' { removed += 1; }
        if removed > 0 { s = s[removed..].to_string(); continue; }
        break;
    }
    s
}
