use crate::EditError;

/// A verified line address: a 1-based line number paired with a short content hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LnHash { pub lineno: usize, pub hash: u16 }

const HASH_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Compute the 12-bit lnhash of a line's content.
///
/// The hash is the low 12 bits of CRC-32 (IEEE) over the UTF-8 line content (excluding the line ending), matching Python's `zlib.crc32(line) & 0xfff`.
pub fn line_hash_u16(line: &str) -> u16 { (crc32fast::hash(line.as_bytes()) & 0xfff) as u16 }

pub fn format_hash(hash: u16) -> String { format!("{}{}", HASH_ALPHABET[((hash >> 6) & 63) as usize] as char, HASH_ALPHABET[(hash & 63) as usize] as char) }

/// Compute the 2-char Base64url lnhash of a line's content.
pub fn line_hash(line: &str) -> String { format_hash(line_hash_u16(line)) }

/// Format a line address as `lineno|hash|`.
pub fn format_lnhash(lineno: usize, line: &str) -> String { format!("{lineno}|{}|", line_hash(line)) }

/// Format one line as `lineno|hash|content`, with `lineno` right-aligned to `width`.
pub fn format_view_line(lineno: usize, line: &str, width: usize) -> String { format!("{lineno:>width$}|{}|{line}", line_hash(line)) }

/// Format lines as `lineno|hash|content`, with line numbers space-padded to align the shown range.
/// `start` and `end` are 1-based inclusive. Pass `None` for defaults (1 and len). `end` past EOF is clamped to the last line.
/// Returns an error if start is 0, end < start, or start is beyond EOF.
pub fn lnhashview(lines: &[&str], start: Option<usize>, end: Option<usize>) -> Result<Vec<String>, EditError> {
    if lines.is_empty() { return Ok(vec![]); }
    let s = start.unwrap_or(1);
    let requested_e = end.unwrap_or(lines.len());
    if s == 0 { return Err(EditError::new("start_line is 1-based (must be >= 1)")); }
    if requested_e < s { return Err(EditError::new("end_line must be >= start_line")); }
    if s > lines.len() { return Err(EditError::new(format!("start_line {} is beyond EOF (file has {} line(s))", s, lines.len()))); }
    let e = requested_e.min(lines.len());
    let width = e.to_string().len();
    Ok(lines[s - 1..e].iter().enumerate().map(|(i, l)| format_view_line(s + i, l, width)).collect())
}

/// Parse a `lineno|hash|` address.
pub fn parse_lnhash(s: &str) -> Result<LnHash, EditError> {
    let (lh, rest) = parse_lnhash_prefix(s)?;
    if !rest.is_empty() { return Err(EditError::new(format!("invalid lnhash: trailing characters after address: {:?}", rest))); }
    Ok(lh)
}

/// Parse a `lineno|hash|` from the start of `input`, returning the address and the remaining suffix.
pub fn parse_lnhash_prefix(input: &str) -> Result<(LnHash, &str), EditError> {
    let invalid = |problem: String| EditError::new(format!("invalid lnhash: {problem}"));
    let (lineno, rest) = input.split_once('|').ok_or_else(|| invalid("missing '|' after line number".into()))?;
    let lineno = lineno.parse().map_err(|_| invalid(format!("bad line number: {lineno:?}")))?;
    let (chars, rest) = rest.split_once('|').ok_or_else(|| invalid("missing trailing '|' after hash".into()))?;
    if chars.len() != 2 { return Err(invalid(format!("hash must be 2 Base64url chars, got {chars:?}"))); }
    let mut hash = 0;
    for c in chars.bytes() {
        let digit = HASH_ALPHABET.iter().position(|&b| b == c).ok_or_else(|| invalid(format!("bad hash: {chars:?}")))?;
        hash = (hash << 6) | digit as u16;
    }
    Ok((LnHash { lineno, hash }, rest))
}
