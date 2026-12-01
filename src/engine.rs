use crate::LnHash;
use std::collections::{BTreeSet, HashMap};

use fancy_regex::{Regex, RegexBuilder};

use crate::EditError;
use crate::lnhash::{format_hash, format_lnhash, line_hash_u16};
use crate::parse::{Address, Command, Subcommand, Subst};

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
    /// lnhash for each line in the edited content (e.g. `"42|Py|"`).
    pub hashes: Vec<String>,
    /// New-file 1-based line numbers that are new, changed, or reordered.
    pub modified: Vec<usize>,
    /// Old-file 1-based line numbers that were removed.
    pub deleted: Vec<usize>,
    /// For each output line, the 1-based original line number it came from (None if inserted).
    pub origins: Vec<Option<usize>>,
    /// New-file 1-based line numbers explicitly addressed by `p`.
    pub printed: Vec<usize>,
}

pub struct BufferCommand { pub target: String, pub command: Command, pub destination: Option<String> }

pub struct BufferEditResult { pub target: String, pub original_text: String, pub result: EditResult }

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
    /// The diff, then the printed lines under a `# printed` header. Either one alone shows bare. `trunc` caps diff rows at `MAXLEN` characters and the diff at `MAX_DIFF_LINES` lines, for display.
    pub fn report(&self, original_lines: &[&str], context: usize, trunc: bool) -> String {
        let diff = self.format_diff_with_maxlen(original_lines, context, trunc.then_some(MAXLEN));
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
    pub fn format_diff(&self, original_lines: &[&str], context: usize) -> String { self.format_diff_with_maxlen(original_lines, context, None) }

    /// `format_diff`, capping each row at `maxlen` chars plus a closing `…`. A capped row that has a changed counterpart starts shortly before their first difference, so the edit shows. A `…` after its lnhash marks the skipped head. Any other capped row keeps its head.
    pub fn format_diff_with_maxlen(&self, original_lines: &[&str], context: usize, maxlen: Option<usize>) -> String {
        let mod_set: BTreeSet<usize> = self.modified.iter().copied().collect();
        let del_set: BTreeSet<usize> = self.deleted.iter().copied().collect();

        if self.lines.len() == original_lines.len() && self.lines.iter().zip(original_lines).all(|(new, old)| new == old) { return String::new(); }
        if mod_set.is_empty() && del_set.is_empty() { return String::new(); }

        // Walk new lines, emitting (tag, lnhash, text) with tag ' ', '+' or '-'. An anchored line (`anchored`) keeps its
        // place. Every other line is added where it now stands. An old line is removed where it stood if a command
        // deleted or moved it.
        let anchored = anchored(&self.origins, &mod_set, original_lines.len());
        let moved: BTreeSet<usize> = self.origins.iter().enumerate().filter(|(i, _)| !anchored.contains(i)).filter_map(|(_, o)| *o).collect();
        let removed = |old: usize| del_set.contains(&old) || moved.contains(&old);
        let mut events: Vec<(char, String, &str)> = Vec::new();
        let mut next_old = 1usize; // next original line we expect

        for (new_idx, line) in self.lines.iter().enumerate() {
            let Some(orig) = self.origins[new_idx].filter(|_| anchored.contains(&new_idx)) else {
                events.push(('+', self.hashes[new_idx].clone(), line.as_str()));
                continue;
            };
            // Emit the removed old lines that came before this line's origin
            while next_old < orig {
                if removed(next_old) {
                    let old_line = original_lines[next_old - 1];
                    events.push(('-', format_lnhash(next_old, old_line), old_line));
                }
                next_old += 1;
            }
            next_old = orig + 1;
            let old_line = original_lines[orig - 1];
            if old_line == line.as_str() { events.push((' ', self.hashes[new_idx].clone(), line.as_str())); continue; }
            events.push(('-', format_lnhash(orig, old_line), old_line));
            events.push(('+', self.hashes[new_idx].clone(), line.as_str()));
        }

        // Emit the removed old lines after the last anchored line
        let old_len = original_lines.len();
        while next_old <= old_len {
            if removed(next_old) {
                let old_line = original_lines[next_old - 1];
                events.push(('-', format_lnhash(next_old, old_line), old_line));
            }
            next_old += 1;
        }

        // Keep each changed block in source order, with all removals before additions.
        for run in events.chunk_by_mut(|a, b| (a.0 == ' ') == (b.0 == ' ')) { run.sort_by_key(|e| e.0 == '+'); }

        // Now group into hunks with context
        let interesting: BTreeSet<usize> = events.iter().enumerate().filter(|(_, (tag, _, _))| *tag != ' ').flat_map(|(i, _)| {
            let start = i.saturating_sub(context);
            let end = (i + context).min(events.len() - 1);
            start..=end
        }).collect();

        if interesting.is_empty() { return String::new(); }

        let mut out = String::from("--- original\n+++ modified\n");
        let mut last: Option<usize> = None;
        let skips = if maxlen.is_some() { pair_skips(&events) } else { Vec::new() };
        for i in &interesting {
            if let Some(prev) = last && *i > prev + 1 { out.push_str("---\n"); }
            let (tag, ref hash, text) = events[*i];
            let prefix = format!("{tag}{hash}");
            out.push_str(&match maxlen { Some(m) => cap_row(&prefix, text, skips[*i], m), None => prefix + text });
            out.push('\n');
            last = Some(*i);
        }
        out
    }
}

/// Shared chars kept before the first difference in a capped row that skips its head.
const DIFF_LEAD: usize = 20;

/// Leading chars that each event's row skips when capped. A changed run's nth `-` pairs with its nth `+` when their counts match. A paired row skips to `DIFF_LEAD` chars before the pair's first difference.
fn pair_skips(events: &[(char, String, &str)]) -> Vec<usize> {
    let mut skips = vec![0; events.len()];
    let mut off = 0;
    for run in events.chunk_by(|a, b| (a.0 == ' ') == (b.0 == ' ')) {
        let idx = |tag: char| (off..off + run.len()).filter(|&i| events[i].0 == tag).collect::<Vec<_>>();
        let (old, new) = (idx('-'), idx('+'));
        if old.len() == new.len() {
            for (&o, &n) in old.iter().zip(&new) {
                let same = events[o].2.chars().zip(events[n].2.chars()).take_while(|(a, b)| a == b).count();
                skips[o] = same.saturating_sub(DIFF_LEAD);
                skips[n] = skips[o];
            }
        }
        off += run.len();
    }
    skips
}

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

struct Engine { lines: Vec<Line>, deleted: BTreeSet<usize>, call_start_hashes: HashMap<usize, u16>, sw: usize }

impl Engine {
    fn new(input_lines: Vec<String>, sw: usize) -> Self {
        let lines = input_lines.into_iter().enumerate().map(|(i, text)| {
            let line = i + 1;
            let hash = line_hash_u16(&text);
            Line { text, origin: Some(line), call_start: Some((line, hash)), modified: false, printed: false, global_mark: false }
        }).collect();
        Self { lines, deleted: BTreeSet::new(), call_start_hashes: HashMap::new(), sw }
    }

    fn apply_command(&mut self, cmd: &Command) -> Result<(), EditError> {
        let (start, end, is_range) = self.resolve_command_range(cmd)?;
        if start > end && start != 0 { return Err(EditError::new(format!("invalid range: {start}..{end}"))); }
        let before = self.lines.clone();
        self.apply_subcommand(start, end, is_range, &cmd.cmd, true)?;
        self.track_command_effect(&before, start, end, &cmd.cmd);
        Ok(())
    }

    fn verify_command(&self, cmd: &Command) -> Result<(), EditError> {
        self.verify_command_addresses(cmd)?;
        self.verify_subcommand_refs(&cmd.cmd)?;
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

    fn take_transfer(&mut self, start: usize, end: usize) -> Result<Vec<Line>, EditError> {
        if start == 0 && end == 0 { return Ok(Vec::new()); }
        let (s, e) = self.resolve_range(start, end)?;
        let removed: Vec<Line> = self.lines.drain(s..=e).collect();
        for line in &removed { if let Some(origin) = line.origin { self.deleted.insert(origin); } }
        self.invalidate_from(start);
        Ok(removed)
    }

    fn insert_transfer(&mut self, dest: usize, mut lines: Vec<Line>, copy: bool) {
        if lines.is_empty() { return; }
        for line in &mut lines {
            line.origin = None;
            line.call_start = None;
            line.modified = true;
            if copy { line.printed = false; }
        }
        self.lines.splice(dest..dest, lines);
        self.invalidate_from(dest + 1);
    }

    fn into_result(self) -> EditResult {
        let lines: Vec<String> = self.lines.iter().map(|l| l.text.clone()).collect();
        let hashes = lines.iter().enumerate().map(|(i, line)| format_lnhash(i + 1, line)).collect();
        let modified = self.lines.iter().enumerate().filter_map(|(i, line)| line.modified.then_some(i + 1)).collect();
        let printed = self.lines.iter().enumerate().filter_map(|(i, line)| line.printed.then_some(i + 1)).collect();
        EditResult { lines, hashes, modified, deleted: self.deleted.into_iter().collect(), origins: self.lines.iter().map(|line| line.origin).collect(), printed
        }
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
                if strict && !matched { return Err(EditError::new(format!("s: no match for pattern `{}` in {start},{end}", s.pattern))); }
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
        let removed: Vec<Line> = self.lines.drain(s..=e).collect();
        for l in &removed { if let Some(o) = l.origin { self.deleted.insert(o); } }
        Ok(())
    }

    fn substitute_range(&mut self, start: usize, end: usize, s: &Subst) -> Result<bool, EditError> {
        let (s_idx, e_idx) = self.resolve_range(start, end)?;
        let re = build_regex(&s.pattern, s.case_insensitive)?;
        verify_template(&re, &s.replacement)?;
        let multiline = s.pattern.contains('\n') || s.replacement.contains('\n');
        let mut matched = false;
        if multiline {
            // Join range into single string, apply substitute, split back
            let joined: String = (s_idx..=e_idx).map(|i| self.lines[i].text.as_str()).collect::<Vec<_>>().join("\n");
            if !re.is_match(&joined).map_err(match_error)? { return Ok(false); }
            matched = true;
            let result = re.try_replacen(&joined, if s.global { 0 } else { 1 }, s.replacement.as_str()).map_err(match_error)?.into_owned();
            if result == joined { return Ok(true); }
            let new_lines: Vec<String> = result.split('\n').map(|s| s.to_string()).collect();
            let origins: Vec<Option<usize>> = (s_idx..=e_idx).map(|i| self.lines[i].origin).collect();
            let call_starts: Vec<Option<(usize, u16)>> = (s_idx..=e_idx).map(|i| self.lines[i].call_start).collect();
            let new_line_objs: Vec<Line> = new_lines.into_iter().enumerate().map(|(i, text)| Line { text, origin: origins.get(i).copied().flatten(),
                    call_start: call_starts.get(i).copied().flatten(), modified: true, printed: false, global_mark: false }).collect();
            self.lines.splice(s_idx..=e_idx, new_line_objs);
        } else {
            for idx in s_idx..=e_idx {
                let old = self.lines[idx].text.clone();
                if !re.is_match(&old).map_err(match_error)? { continue; }
                matched = true;
                let new = re.try_replacen(&old, if s.global { 0 } else { 1 }, s.replacement.as_str()).map_err(match_error)?.into_owned();
                if new != old {
                    self.lines[idx].text = new;
                    self.lines[idx].modified = true;
                }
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
        for l in &removed { if let Some(o) = l.origin { self.deleted.insert(o); } }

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
        let removed = self.lines.remove(idx + 1);
        if let Some(o) = removed.origin { self.deleted.insert(o); }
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
        let removed: Vec<Line> = self.lines.drain((s + 1)..=e).collect();
        for l in removed { if let Some(o) = l.origin { self.deleted.insert(o); } }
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
    let input_lines: Vec<String> = input.lines().map(|l| l.to_string()).collect();

    let mut eng = Engine::new(input_lines, sw);
    for c in commands {
        eng.verify_command(c)?;
        eng.apply_command(c)?;
    }
    Ok(eng.into_result())
}

pub fn edit_buffers_with_sw(buffers: Vec<(String, String)>, commands: Vec<BufferCommand>, sw: usize) -> Result<Vec<BufferEditResult>, EditError> {
    let mut indexes = HashMap::new();
    let mut states = Vec::with_capacity(buffers.len());
    for (target, text) in buffers {
        if indexes.insert(target.clone(), states.len()).is_some() { return Err(EditError::new(format!("duplicate buffer target: {target}"))); }
        let lines = text.lines().map(|line| line.to_string()).collect();
        states.push((target, text, Engine::new(lines, sw)));
    }

    for BufferCommand { target, command, destination } in commands {
        let source_idx = *indexes.get(&target).ok_or_else(|| EditError::new(format!("unknown source buffer: {target}")))?;
        let transfer = match &command.cmd { Subcommand::Move { dest } => Some((*dest, false)), Subcommand::Copy { dest } => Some((*dest, true)), _ => None };
        if let Some((dest, copy)) = transfer {
            let destination = destination.unwrap_or_else(|| target.clone());
            let dest_idx = *indexes.get(&destination).ok_or_else(|| EditError::new(format!("unknown destination buffer: {destination}")))?;
            if source_idx == dest_idx {
                states[source_idx].2.verify_command(&command)?;
                states[source_idx].2.apply_command(&command)?;
                continue;
            }

            states[source_idx].2.verify_command_addresses(&command)?;
            states[dest_idx].2.verify_destination(dest)?;
            let (start, end, _) = states[source_idx].2.resolve_command_range(&command)?;
            let dest_line = states[dest_idx].2.resolve_destination_lineno(dest)?;
            let segment = if copy {
                if start == 0 && end == 0 { Vec::new() }
                else { let (s, e) = states[source_idx].2.resolve_range(start, end)?; states[source_idx].2.lines[s..=e].to_vec() }
            } else { states[source_idx].2.take_transfer(start, end)? };
            states[dest_idx].2.insert_transfer(dest_line, segment, copy);
        } else {
            if destination.is_some() { return Err(EditError::new("only m/t commands may name a destination buffer")); }
            states[source_idx].2.verify_command(&command)?;
            states[source_idx].2.apply_command(&command)?;
        }
    }

    Ok(states.into_iter().map(|(target, original_text, engine)| BufferEditResult { target, original_text, result: engine.into_result() }).collect())
}

fn build_regex(pattern: &str, case_insensitive: bool) -> Result<Regex, EditError> {
    RegexBuilder::new(pattern).case_insensitive(case_insensitive).build().map_err(|e| EditError::new(format!("invalid regex: {e}")))
}

fn match_error(err: fancy_regex::Error) -> EditError { EditError::new(format!("regex match failed: {err}")) }

fn is_name_byte(b: u8) -> bool { b == b'_' || b.is_ascii_alphanumeric() }

/// Strict template check: every `$` group reference in `repl` must resolve against `re`'s groups. The expand grammar substitutes unknown references with the EMPTY string -- in an editor that is silent corruption, so unknown references fail loudly here instead. `$$` (the literal-`$` escape) and a `$` before a non-name character involve no group and pass.
fn verify_template(re: &Regex, repl: &str) -> Result<(), EditError> {
    let names: std::collections::HashSet<&str> = re.capture_names().flatten().collect();
    let n = re.captures_len(); // includes $0
    let check = |name: &str| -> Result<(), EditError> {
        if let Ok(i) = name.parse::<usize>() {
            if i < n { return Ok(()); }
            return Err(EditError::new(format!("replacement references group ${i}, but the pattern only defines groups $0-${}", n - 1)));
        }
        if names.contains(name) { return Ok(()); }
        Err(EditError::new(format!(
            "replacement references group '{name}', which the pattern does not define \
             (a literal `$` is written `$$`; a numbered group followed by text is `${{1}}text`)"
        )))
    };
    let b = repl.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'$' { i += 1; continue; }
        if i + 1 >= b.len() {
            break; // trailing $: literal
        }
        if b[i + 1] == b'$' {
            i += 2; // $$ escape
            continue;
        }
        if b[i + 1] == b'{' {
            match repl[i + 2..].find('}') {
                Some(end) => {
                    check(&repl[i + 2..i + 2 + end])?;
                    i += end + 3;
                }
                None => i += 2, // unclosed ${: expand emits it literally, which is visible
            }
            continue;
        }
        let start = i + 1;
        let mut j = start;
        while j < b.len() && is_name_byte(b[j]) { j += 1; }
        if j > start { check(&repl[start..j])?; }
        i = j.max(i + 1);
    }
    Ok(())
}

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
