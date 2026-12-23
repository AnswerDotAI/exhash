//! File and notebook orchestration, independent of Python. All commands are validated/applied in memory before any writes; this is not a multi-file transaction.
use crate::commands::buffer_command_from_fields;
use crate::engine::Engine;
use crate::{Command, CommandField, EditError, EditResult, edit_text_with_sw};
use io::ErrorKind;
use regex::Regex;
use serde_json::Value;
use std::path::PathBuf;
use std::{collections::BTreeMap, env, fs, io::{self, Write}, path, path::Path, sync::LazyLock, time::{SystemTime, UNIX_EPOCH}};

#[derive(Debug)]
pub enum FileError { Io(io::Error), Edit(EditError), Cell(String), Json(serde_json::Error) }
impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::Io(e) => e.fmt(f), Self::Edit(e) => e.fmt(f), Self::Cell(e) => e.fmt(f), Self::Json(e) => e.fmt(f) }
    }
}
impl std::error::Error for FileError {}
impl From<io::Error> for FileError { fn from(e: io::Error) -> Self { Self::Io(e) } }
impl From<EditError> for FileError { fn from(e: EditError) -> Self { Self::Edit(e) } }
impl From<serde_json::Error> for FileError { fn from(e: serde_json::Error) -> Self { Self::Json(e) } }
type Result<T> = std::result::Result<T, FileError>;
fn invalid(message: impl Into<String>) -> FileError { EditError::new(message).into() }

/// Expand a current-user home prefix and normalize redundant separators/dots, without resolving symlinks or making a relative path absolute.
pub fn normalize_path(path: &str) -> Result<String> {
    let expanded = if path == "~" || path.starts_with("~/") {
        let home = env::var("HOME").map_err(|_| invalid("cannot expand ~: HOME is not set"))?;
        format!("{home}{}", &path[1..])
    } else { path.to_owned() };
    let normalized: PathBuf = Path::new(&expanded).components().filter(|c| !matches!(c, std::path::Component::CurDir)).collect();
    Ok(if normalized.as_os_str().is_empty() { ".".into() } else { normalized.to_string_lossy().into_owned() })
}

fn unexpanded(path: &str) -> String {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[A-Za-z_]\w*\}|\$\{?[A-Za-z_]\w*\}?").unwrap());
    RE.find(path)
        .map(|m| format!(" -- note: {:?} looks like an unexpanded IPython variable (undefined names in a magic line are passed through literally)", m.as_str()))
        .unwrap_or_default()
}
fn missing(message: String) -> FileError { io::Error::new(ErrorKind::NotFound, message).into() }

/// A file or notebook cell that commands edit. Results report `path`, the file as the caller spelled it. Targets compare by `file`, the file itself (`identity`), so two spellings of one file edit one buffer.
#[derive(Clone, Debug)]
struct Target { path: String, cell: Option<String>, file: PathBuf }
impl PartialEq for Target { fn eq(&self, other: &Self) -> bool { self.file == other.file && self.cell == other.cell } }
impl Eq for Target {}
impl Target {
    fn new(path: String, cell: Option<String>) -> Self { let file = identity(&path); Self { path, cell, file } }
    fn key(&self) -> String { match &self.cell { Some(id) => format!("{}:{id}", self.path), None => self.path.clone() } }
}
/// The file that `path` names, however it's spelled. It's the canonical path where the file exists, and otherwise the absolute path.
fn identity(path: &str) -> PathBuf { fs::canonicalize(path).or_else(|_| path::absolute(path)).unwrap_or_else(|_| path.into()) }
fn unescape(path: &str) -> String {
    let mut out = String::new();
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        if c != '\\' { out.push(c); continue; }
        if let Some(next) = chars.next() {
            if next != ':' && next != '\\' { out.push('\\'); }
            out.push(next);
        } else { out.push('\\'); }
    }
    out
}
fn address(input: &str, default: Option<&Target>) -> Result<(Target, String, String)> {
    // A bare line number must end the field or precede `,`. Otherwise a cell ID such as `9f8e` would read as line 9.
    static ADDR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(\$|%|\d+\|[A-Za-z0-9_-]{2}\|)|(\d+)(?:,|$))").unwrap());
    static CELL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*\.ipynb):([A-Za-z0-9_-]+)$").unwrap());
    let input = input.trim_start();
    let mut target = None;
    let mut rest = input;
    if !ADDR.is_match(input) {
        let mut escaped = false;
        for (i, c) in input.char_indices() {
            if escaped { escaped = false; continue; }
            if c == '\\' { escaped = true; continue; }
            if c != ':' || !ADDR.is_match(&input[i + 1..]) { continue; }
            if i == 0 { return Err(invalid("empty filename prefix")); }
            let path = normalize_path(&unescape(&input[..i]))?;
            target = Some(match CELL.captures(&path) { Some(m) => Target::new(m[1].into(), Some(m[2].into())), None => Target::new(path, None) });
            rest = &input[i + 1..];
            break;
        }
    }
    let m = ADDR.captures(rest).and_then(|c| c.get(1).or(c.get(2)))
        .ok_or_else(|| invalid(format!("expected exhash address near {:?}", input.chars().take(40).collect::<String>())))?;
    let target = match target { Some(t) => t, None => default.cloned().ok_or_else(|| invalid("unqualified address requires a default path"))? };
    Ok((target, m.as_str().into(), rest[m.end()..].into()))
}

/// Resolve a cell by exact ID or unique prefix. Return its index, not a copy.
fn cell_index(nb: &Value, id: &str, path: &str) -> Result<usize> {
    let cells = nb.get("cells").and_then(Value::as_array).ok_or_else(|| invalid("notebook cells must be an array"))?;
    let matches: Vec<_> = cells.iter().enumerate().filter(|(_, c)| c.get("id").and_then(Value::as_str).unwrap_or("").starts_with(id)).collect();
    if let Some((i, _)) = matches.iter().find(|(_, c)| c.get("id").and_then(Value::as_str) == Some(id)) { return Ok(*i); }
    match matches.as_slice() {
        [(i, _)] => Ok(*i), [] => Err(FileError::Cell(format!("no cell with id {id:?} in {path}"))),
        _ => Err(FileError::Cell(format!("cell id prefix {id:?} is ambiguous in {path}")))
    }
}
fn cell_text(cell: &Value) -> Result<String> {
    match cell.get("source") {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(lines)) => {
            lines.iter().map(|v| v.as_str().ok_or_else(|| invalid("cell source must contain strings"))).collect::<Result<Vec<_>>>().map(|s| s.concat())
        }
        _ => Err(invalid("cell source must be a string or array of strings")),
    }
}
fn read_notebook(path: &str) -> Result<Value> {
    let text = fs::read_to_string(path)
        .map_err(|e| if e.kind() == ErrorKind::NotFound { missing(format!("notebook not found: {path}{}", unexpanded(path))) } else { e.into() })?;
    Ok(serde_json::from_str(&text)?)
}
fn set_source(cell: &mut Value, text: String) {
    cell["source"] =
        if cell["source"].is_array() { Value::Array(text.split_inclusive('\n').map(|s| Value::String(s.into())).collect()) } else { Value::String(text) };
}
pub fn notebook_text(nb: &Value) -> Result<Vec<u8>> {
    // Match Jupyter/Python's sorted, one-space-indented, UTF-8 JSON layout.
    let mut sorted = nb.clone();
    sorted.sort_all_objects();
    let mut out = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b" "));
    serde::Serialize::serialize(&sorted, &mut serializer)?;
    out.push(b'\n');
    Ok(out)
}
fn output_text(lines: &[String], trailing_newline: bool) -> String {
    let mut text = lines.join("\n");
    if trailing_newline && !lines.is_empty() { text.push('\n'); }
    text
}

fn text_changed(original: &str, lines: &[String]) -> bool { original.lines().ne(lines.iter().map(String::as_str)) }

/// Return unchanged input verbatim. Edited text uses LF and keeps the original final newline unless all lines were deleted.
pub fn edited_text(original: &str, lines: &[String]) -> String {
    if text_changed(original, lines) { output_text(lines, original.ends_with('\n')) } else { original.to_owned() }
}

// Match Python's universal-newline file reads without splitting Unicode content.
fn read_text(path: impl AsRef<Path>) -> io::Result<String> { fs::read_to_string(path).map(|s| s.replace("\r\n", "\n").replace('\r', "\n")) }

pub fn view_file(path: &str, start: Option<usize>, end: Option<usize>) -> Result<Vec<String>> {
    let text = read_text(normalize_path(path)?)?;
    Ok(crate::lnhashview(&text.lines().collect::<Vec<_>>(), start, end)?)
}
pub fn view_cell(path: &str, id: &str, start: Option<usize>, end: Option<usize>) -> Result<Vec<String>> {
    let path = normalize_path(path)?;
    let nb = read_notebook(&path)?;
    let text = cell_text(&nb["cells"][cell_index(&nb, id, &path)?])?;
    Ok(crate::lnhashview(&text.lines().collect::<Vec<_>>(), start, end)?)
}
fn cell_header(cell: &Value, fallback_id: &str) -> String {
    let id = cell["id"].as_str().unwrap_or(fallback_id);
    let parts: Vec<_> = cell.get("metadata").and_then(|m| m.get("nbdev")).and_then(Value::as_object).into_iter().flat_map(|d| d.iter())
        .filter_map(|(k, v)| v.as_str().map(|s| if s.is_empty() || s == "true" { k.clone() } else { format!("{k}={s}") })).collect();
    if parts.is_empty() { format!("# cell {id}") } else { format!("# cell {id} [{}]", parts.join(" ")) }
}
pub fn view_cells(path: &str, ids: &[String], start: Option<usize>, end: Option<usize>) -> Result<Vec<String>> {
    if ids.is_empty() { return Ok(vec![]); }
    let path = normalize_path(path)?;
    let nb = read_notebook(&path)?;
    let mut out = vec![];
    for id in ids {
        let cell = &nb["cells"][cell_index(&nb, id, &path)?];
        out.push(cell_header(cell, id));
        out.extend(crate::lnhashview(&cell_text(cell)?.lines().collect::<Vec<_>>(), start, end)?);
    }
    Ok(out)
}

/// The edited state of one file or cell. `path` is its resolved target key.
#[derive(Debug)]
pub struct FileEdit { pub path: String, pub cell: Option<String>, pub original_text: String, pub result: EditResult }
impl FileEdit {
    pub fn changed(&self) -> bool { text_changed(&self.original_text, &self.result.lines) }
    fn original_lines(&self) -> Vec<&str> { self.original_text.lines().collect() }
    /// `text` with the diff's `original`/`modified` headers replaced by this target's path.
    fn named(&self, text: String) -> String { text.replacen("--- original\n+++ modified\n", &format!("--- {0}\n+++ {0}\n", self.path), 1) }
    pub fn format_diff(&self, context: usize) -> String { self.format_diff_with_maxlen(context, None) }
    pub fn format_diff_with_maxlen(&self, context: usize, maxlen: Option<usize>) -> String {
        self.named(self.result.format_diff_with_maxlen(&self.original_lines(), context, maxlen))
    }
    /// `# cell <id>` for a cell target, else `# file <path>`.
    pub fn header(&self) -> String { self.cell.as_ref().map_or_else(|| format!("# file {}", self.path), |id| format!("# cell {id}")) }
    /// `EditResult::report` with this target's path in the diff headers.
    pub fn report(&self, context: usize, trunc: bool) -> String { self.named(self.result.report(&self.original_lines(), context, trunc)) }
}

/// Each changed or printing target's `report`, in order. A printed-only target gets its `header` when several targets show.
pub fn render(edits: &[FileEdit], context: usize, trunc: bool) -> String {
    let shown: Vec<_> = edits.iter().filter(|e| e.changed() || !e.result.printed.is_empty()).collect();
    shown.iter().map(|e| {
        let report = e.report(context, trunc);
        if e.changed() || shown.len() == 1 { report } else { format!("{}\n{report}", e.header()) }
    }).collect()
}
struct Buffer { target: Target, text: String, engine: Engine, cell_index: Option<usize> }
struct Files { sw: usize, buffers: Vec<Buffer>, notebooks: BTreeMap<PathBuf, Value> }
impl Files {
    fn load(&mut self, mut target: Target, missing_ok: bool) -> Result<usize> {
        let index = if let Some(id) = &target.cell {
            if !self.notebooks.contains_key(&target.file) { self.notebooks.insert(target.file.clone(), read_notebook(&target.path)?); }
            let nb = &self.notebooks[&target.file];
            let index = cell_index(nb, id, &target.path)?;
            let cell = &nb["cells"][index];
            target.cell = Some(cell["id"].as_str().ok_or_else(|| invalid("cell id must be a string"))?.into());
            Some(index)
        } else { None };
        if let Some(i) = self.buffers.iter().position(|b| b.target == target) { return Ok(i); }
        let text = if let Some(i) = index { cell_text(&self.notebooks[&target.file]["cells"][i])? } else {
            match read_text(&target.path) {
                Ok(text) => text,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let path = &target.path;
                    if !missing_ok {
                        return Err(missing(format!("file not found: {path}{} (a new file can only be created with a 0|AA| a/i command)", unexpanded(path))));
                    }
                    let parent = Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
                    let note = unexpanded(path);
                    if !parent.exists() && !note.is_empty() {
                        return Err(missing(format!("cannot create {path}: parent directory {} does not exist{note}", parent.display())));
                    }
                    String::new()
                }
                Err(e) => return Err(e.into()),
            }
        };
        let engine = Engine::new(&text, self.sw);
        self.buffers.push(Buffer { target, text, engine, cell_index: index });
        Ok(self.buffers.len() - 1)
    }
}

/// Apply structured file-aware commands, optionally writing changed files/cells. Cell ID prefixes are resolved once; each notebook is read/written only once.
pub fn edit_files(path: &str, commands: &[Vec<CommandField>], sw: usize, inplace: bool) -> Result<Vec<FileEdit>> {
    let default = (!path.is_empty()).then(|| normalize_path(path).map(|p| Target::new(p, None))).transpose()?;
    let mut files = Files { sw, buffers: Vec::new(), notebooks: BTreeMap::new() };
    for fields in commands {
        let [CommandField::Str(addr), CommandField::Str(op), rest @ ..] = fields.as_slice() else {
            return Err(invalid("command must start with (address, op) strings"));
        };
        let (src, addr1, tail) = address(addr, default.as_ref())?;
        let target = files.load(src, addr1 == "0|AA|" && matches!(op.as_str(), "a" | "i"))?;
        let src = &files.buffers[target].target;
        let (local_addr, tail) = if let Some(tail) = tail.strip_prefix(',') {
            let (src2, addr2, tail) = address(tail, Some(src))?;
            if src != &src2 && (src.file != src2.file || files.load(src2, false)? != target) {
                return Err(invalid("a range must stay within one file or cell"));
            }
            (format!("{addr1},{addr2}"), tail)
        } else { (addr1, tail) };
        if !tail.trim().is_empty() { return Err(invalid(format!("unexpected trailing characters in address: {tail:?}"))); }
        let mut local = vec![CommandField::Str(local_addr), CommandField::Str(op.clone())];
        let destination = if matches!(op.as_str(), "m" | "t") {
            let [CommandField::Str(dest)] = rest else { return Err(invalid("m/t requires one destination address")); };
            let (dest, dest_addr, tail) = address(dest, Some(&files.buffers[target].target))?;
            if !tail.trim().is_empty() { return Err(invalid(format!("unexpected trailing characters after destination: {tail:?}"))); }
            let index = files.load(dest, dest_addr == "0|AA|")?;
            local.push(CommandField::Str(dest_addr));
            index
        } else { local.extend_from_slice(rest); target };
        let command = buffer_command_from_fields(&local)?;
        if target == destination { files.buffers[target].engine.apply_command(&command)?; } else {
            let [source, dest] = files.buffers.get_disjoint_mut([target, destination]).unwrap();
            source.engine.transfer(&command, &mut dest.engine)?;
        }
    }
    if files.buffers.is_empty() && let Some(default) = default { files.load(default, false)?; }
    let (targets, out): (Vec<_>, Vec<_>) = files.buffers.into_iter().map(|b| {
        let result = FileEdit { path: b.target.key(), cell: b.target.cell.clone(), original_text: b.text, result: b.engine.into_result() };
        ((b.target, b.cell_index), result)
    }).unzip();
    if !inplace { return Ok(out); }
    journal(&out)?;
    let mut changed_notebooks = std::collections::BTreeSet::new();
    for ((target, index), result) in targets.into_iter().zip(&out).filter(|(_, r)| r.changed()) {
        if let Some(index) = index {
            let cell = &mut files.notebooks.get_mut(&target.file).unwrap()["cells"][index];
            set_source(cell, edited_text(&result.original_text, &result.result.lines));
            changed_notebooks.insert(target.file);
        } else { write_file(&target.path, output_text(&result.result.lines, true).as_bytes())?; }
    }
    for path in changed_notebooks { fs::write(&path, notebook_text(&files.notebooks[&path])?)?; }
    Ok(out)
}

/// Edit a single notebook cell using already parsed, local commands.
pub fn edit_cell(path: &str, id: &str, commands: &[Command], sw: usize, inplace: bool) -> Result<FileEdit> {
    edit_cell_with_writer(path, id, commands, sw, inplace, |path, text| fs::write(path, text))
}

pub(crate) fn edit_cell_with_writer(
    path: &str, id: &str, commands: &[Command], sw: usize, inplace: bool, write: impl FnOnce(&str, &[u8]) -> io::Result<()>) -> Result<FileEdit> {
    let path = normalize_path(path)?;
    let mut nb = read_notebook(&path)?;
    let index = cell_index(&nb, id, &path)?;
    let cell = &mut nb["cells"][index];
    let text = cell_text(cell)?;
    let result = edit_text_with_sw(&text, commands, sw)?;
    let resolved_id = cell["id"].as_str().unwrap_or(id).to_owned();
    let new = edited_text(&text, &result.lines);
    let edit = FileEdit { path: format!("{path}:{resolved_id}"), cell: Some(resolved_id), original_text: text, result };
    if inplace && new != edit.original_text {
        journal([&edit])?;
        set_source(cell, new);
        write(&path, &notebook_text(&nb)?)?;
    }
    Ok(edit)
}

/// Write `content` to `path` in place, creating missing parent directories.
pub(crate) fn write_file(path: &str, content: &[u8]) -> io::Result<()> {
    let parent = Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    fs::write(path, content)
}

/// Append a record of each changed target in `edits` to the edit journal, where `EDIT_JOURNAL` names a directory. Each author, named by `EDIT_AUTHOR` (default `unknown`), appends to its own `<author>.jsonl` there, one JSON line per target. Concurrent writers never share a file. A record holds `time` in seconds since the epoch, `author`, the absolute `path`, the `cell` id or null, the `added` and `removed` diff rows, and the full `diff` with no context lines. Callers record before they write. A journal that can't be written stops the edit.
fn journal<'a>(edits: impl IntoIterator<Item = &'a FileEdit>) -> io::Result<()> {
    let Some(dir) = env::var_os("EDIT_JOURNAL").filter(|d| !d.is_empty()) else { return Ok(()) };
    let author = env::var("EDIT_AUTHOR").ok().filter(|a| !a.is_empty()).unwrap_or_else(|| "unknown".into());
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    let mut records = String::new();
    for e in edits.into_iter().filter(|e| e.changed()) {
        let diff = e.format_diff(0);
        // A bare `---` row separates hunks. Every other row starts with its marker and a line number.
        let rows = diff.lines().skip(2).filter(|l| *l != "---");
        let (added, removed) = rows.fold((0, 0), |(a, r), l| match l.as_bytes().first() { Some(b'+') => (a + 1, r), Some(b'-') => (a, r + 1), _ => (a, r) });
        let file = e.cell.as_ref().and_then(|id| e.path.strip_suffix(&format!(":{id}"))).unwrap_or(&e.path);
        let path = path::absolute(file).map_or_else(|_| file.to_owned(), |p| p.to_string_lossy().into_owned());
        let record = serde_json::json!({"time": time, "author": author, "path": path, "cell": e.cell, "added": added, "removed": removed, "diff": diff});
        records.push_str(&format!("{record}\n"));
    }
    if records.is_empty() { return Ok(()); }
    fs::create_dir_all(&dir)?;
    let name: String = author.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    fs::OpenOptions::new().create(true).append(true).open(Path::new(&dir).join(format!("{name}.jsonl")))?.write_all(records.as_bytes())
}

/// Compact single-file CLI commands, with binary rejection.
pub fn edit_file_argv(path: &str, args: &[String], text_block: &str, sw: usize, inplace: bool) -> Result<FileEdit> {
    let path = normalize_path(path)?;
    let text = match fs::read_to_string(&path) { Ok(t) => t, Err(e) if e.kind() == ErrorKind::NotFound => String::new(), Err(e) => return Err(e.into()) };
    if text.contains('\0') { return Err(invalid("binary file rejected (NUL byte found)")); }
    let commands = crate::parse_commands_from_args(args, &mut io::Cursor::new(text_block.as_bytes()))?;
    let result = edit_text_with_sw(&text, &commands, sw)?;
    let edit = FileEdit { path, cell: None, original_text: text, result };
    if inplace && edit.changed() {
        journal([&edit])?;
        write_file(&edit.path, output_text(&edit.result.lines, true).as_bytes())?;
    }
    Ok(edit)
}
