//! File and notebook orchestration, independent of Python. All commands are validated/applied in memory before any writes; this is not a multi-file transaction.
use crate::commands::{subcommand_from_fields, transfer};
use crate::engine::Engine;
use crate::parse::{at_end, build_command, parse_address};
use crate::{Address, Command, CommandField, EditError, EditResult};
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
/// The directory that holds `path`, which is `.` for a bare filename.
fn parent(path: &str) -> &Path { Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")) }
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
/// Parse an address, after its target and a `:` unless it belongs to `default`. Returns the rest of `input` too.
fn address<'a>(input: &'a str, default: Option<&Target>) -> Result<(Target, Address, &'a str)> {
    static CELL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*\.ipynb):([A-Za-z0-9_-]+)$").unwrap());
    // An address must end the field or precede `,`. Otherwise a cell ID such as `9f8e` would read as line 9.
    let parse = |s: &'a str| parse_address(s).ok().map(|(addr, rest)| (addr, rest.trim_start())).filter(|(_, rest)| rest.is_empty() || rest.starts_with(','));
    let input = input.trim_start();
    if let Some((addr, rest)) = parse(input) {
        return Ok((default.cloned().ok_or_else(|| invalid("unqualified address requires a default path"))?, addr, rest));
    }
    let mut escaped = false;
    for (i, c) in input.char_indices() {
        let colon = c == ':' && !escaped;
        escaped = c == '\\' && !escaped;
        if colon && let Some((addr, rest)) = parse(&input[i + 1..]) {
            if i == 0 { return Err(invalid("empty filename prefix")); }
            let path = normalize_path(&unescape(&input[..i]))?;
            let target = match CELL.captures(&path) { Some(m) => Target::new(m[1].into(), Some(m[2].into())), None => Target::new(path, None) };
            return Ok((target, addr, rest));
        }
    }
    Err(invalid(format!("expected exhash address near {:?}", input.chars().take(40).collect::<String>())))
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
fn read_text(path: impl AsRef<Path>) -> io::Result<String> {
    fs::read_to_string(path).map(|s| if s.contains('\r') { s.replace("\r\n", "\n").replace('\r', "\n") } else { s })
}

pub fn view_file(path: &str, start: Option<usize>, end: Option<usize>) -> Result<Vec<String>> {
    let path = normalize_path(path)?;
    let text = read_text(&path)
        .map_err(|e| if e.kind() == ErrorKind::NotFound { missing(format!("file not found: {path}{}", unexpanded(&path))) } else { e.into() })?;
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

/// The edited state of one file or cell. `path` is its resolved target key, or empty for in-memory text.
#[derive(Debug)]
pub struct FileEdit { pub path: String, pub cell: Option<String>, pub original_text: String, pub result: EditResult }
impl FileEdit {
    pub fn changed(&self) -> bool { text_changed(&self.original_text, &self.result.lines) }
    pub fn original_lines(&self) -> Vec<&str> { self.original_text.lines().collect() }
    pub fn format_diff(&self, context: usize) -> String { self.format_diff_with_maxlen(context, None) }
    pub fn format_diff_with_maxlen(&self, context: usize, maxlen: Option<usize>) -> String {
        self.result.format_diff_with_maxlen(&self.original_lines(), &self.path, context, maxlen)
    }
    /// `EditResult::report` with this target's path in the diff headers.
    pub fn report(&self, context: usize, trunc: bool) -> String { self.result.report(&self.original_lines(), &self.path, context, trunc) }
}

/// Each changed or printing target's `report`, in order. When several show, one that only prints starts with `# cell <id>` or `# file <path>`.
pub fn render<'a>(edits: impl IntoIterator<Item = &'a FileEdit>, context: usize, trunc: bool) -> String {
    let shown: Vec<_> = edits.into_iter().filter(|e| e.changed() || !e.result.printed.is_empty()).collect();
    shown.iter().map(|e| {
        let report = e.report(context, trunc);
        if e.changed() || shown.len() == 1 { return report; }
        match &e.cell { Some(id) => format!("# cell {id}\n{report}"), None => format!("# file {}\n{report}", e.path) }
    }).collect()
}
struct Buffer { target: Target, text: String, engine: Engine, cell_index: Option<usize> }
struct Files { sw: usize, buffers: Vec<Buffer>, notebooks: BTreeMap<PathBuf, Value> }
impl Files {
    fn new(sw: usize) -> Self { Self { sw, buffers: Vec::new(), notebooks: BTreeMap::new() } }

    fn load(&mut self, mut target: Target, missing_ok: bool) -> Result<usize> {
        let index = if let Some(id) = &target.cell {
            if !self.notebooks.contains_key(&target.file) { self.notebooks.insert(target.file.clone(), read_notebook(&target.path)?); }
            let nb = &self.notebooks[&target.file];
            let index = cell_index(nb, id, &target.path)?;
            let cell = &nb["cells"][index];
            target.cell = Some(cell["id"].as_str().unwrap_or(id).into());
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
                    let parent = parent(path);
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

    /// Return each target's result. With `inplace`, journal the changed targets and write them, each notebook once.
    fn finish(mut self, inplace: bool) -> Result<Vec<FileEdit>> {
        let (targets, out): (Vec<_>, Vec<_>) = self.buffers.into_iter().map(|b| {
            let result = FileEdit { path: b.target.key(), cell: b.target.cell.clone(), original_text: b.text, result: b.engine.into_result() };
            ((b.target, b.cell_index), result)
        }).unzip();
        if !inplace { return Ok(out); }
        let changed: Vec<_> = targets.iter().zip(&out).filter_map(|((t, i), r)| r.changed().then_some((t, *i, r))).collect();
        if changed.is_empty() { return Ok(out); }
        journal(changed.iter().map(|&(t, _, r)| (t, r)))?;
        let mut changed_notebooks = std::collections::BTreeSet::new();
        for (target, index, result) in changed {
            if let Some(index) = index {
                let cell = &mut self.notebooks.get_mut(&target.file).unwrap()["cells"][index];
                set_source(cell, edited_text(&result.original_text, &result.result.lines));
                changed_notebooks.insert(&target.file);
            } else {
                fs::create_dir_all(parent(&target.path))?;
                fs::write(&target.path, output_text(&result.result.lines, true))?;
            }
        }
        for path in changed_notebooks { fs::write(path, notebook_text(&self.notebooks[path])?)?; }
        Ok(out)
    }

    /// Apply local commands to the only loaded target.
    fn edit(mut self, commands: &[Command], inplace: bool) -> Result<FileEdit> {
        for command in commands { self.buffers[0].engine.apply_command(command)?; }
        Ok(self.finish(inplace)?.remove(0))
    }
}

/// Apply structured file-aware commands, optionally writing changed files/cells. Cell ID prefixes are resolved once; each notebook is read/written only once.
pub fn edit_files(path: &str, commands: &[Vec<CommandField>], sw: usize, inplace: bool) -> Result<Vec<FileEdit>> {
    let default = (!path.is_empty()).then(|| normalize_path(path).map(|p| Target::new(p, None))).transpose()?;
    let mut files = Files::new(sw);
    for fields in commands {
        let [CommandField::Str(addr), CommandField::Str(op), rest @ ..] = fields.as_slice() else {
            return Err(invalid("command must start with (address, op) strings"));
        };
        let (target, addr1, tail) = address(addr, default.as_ref())?;
        let source = files.load(target, addr1.is_start())?;
        let (addr2, tail) = if let Some(tail) = tail.strip_prefix(',') {
            let (target, addr2, tail) = address(tail, Some(&files.buffers[source].target))?;
            if files.load(target, false)? != source { return Err(invalid("a range must stay within one file or cell")); }
            (Some(addr2), tail)
        } else { (None, tail) };
        at_end(tail)?;
        let (cmd, target) = if let ("m" | "t", [CommandField::Str(dest)]) = (op.as_str(), rest) {
            let (target, dest, tail) = address(dest, Some(&files.buffers[source].target))?;
            at_end(tail)?;
            (transfer(op, dest)?, files.load(target, dest.is_start())?)
        } else { (subcommand_from_fields(op, rest)?, source) };
        let command = build_command(addr1, addr2, cmd)?;
        if source == target { files.buffers[source].engine.apply_command(&command)?; } else {
            let [source, target] = files.buffers.get_disjoint_mut([source, target]).unwrap();
            source.engine.transfer(&command, &mut target.engine)?;
        }
    }
    if files.buffers.is_empty() && let Some(default) = default { files.load(default, false)?; }
    files.finish(inplace)
}

/// Edit a single notebook cell using already parsed, local commands.
pub fn edit_cell(path: &str, id: &str, commands: &[Command], sw: usize, inplace: bool) -> Result<FileEdit> {
    let mut files = Files::new(sw);
    files.load(Target::new(normalize_path(path)?, Some(id.into())), false)?;
    files.edit(commands, inplace)
}

/// Append a record of each changed target in `edits` to the edit journal, where `EDIT_JOURNAL` names a directory. Each author, named by `EDIT_AUTHOR` (default `unknown`), appends to its own `<author>.jsonl` there, one JSON line per target. Concurrent writers never share a file. A record holds `time` in seconds since the epoch, `author`, the absolute `path`, the `cell` id or null, the `added` and `removed` diff rows, and the full `diff` with no context lines. Callers record before they write. A journal that can't be written stops the edit.
fn journal<'a>(edits: impl IntoIterator<Item = (&'a Target, &'a FileEdit)>) -> io::Result<()> {
    let Some(dir) = env::var_os("EDIT_JOURNAL").filter(|d| !d.is_empty()) else { return Ok(()) };
    let author = env::var("EDIT_AUTHOR").ok().filter(|a| !a.is_empty()).unwrap_or_else(|| "unknown".into());
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    let mut records = Vec::new();
    for (target, e) in edits {
        let diff = e.format_diff(0);
        // A bare `---` row separates hunks. Every other row starts with its marker and a line number.
        let rows = diff.lines().skip(2).filter(|l| *l != "---");
        let (added, removed) = rows.fold((0, 0), |(a, r), l| match l.as_bytes().first() { Some(b'+') => (a + 1, r), Some(b'-') => (a, r + 1), _ => (a, r) });
        let path = path::absolute(&target.path).map_or_else(|_| target.path.clone(), |p| p.to_string_lossy().into_owned());
        let record = serde_json::json!({"time": time, "author": author, "path": path, "cell": e.cell, "added": added, "removed": removed, "diff": diff});
        writeln!(records, "{record}")?;
    }
    fs::create_dir_all(&dir)?;
    let name: String = author.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    fs::OpenOptions::new().create(true).append(true).open(Path::new(&dir).join(format!("{name}.jsonl")))?.write_all(&records)
}

/// Compact single-file CLI commands, with binary rejection.
pub fn edit_file_argv(path: &str, args: &[String], text_block: &str, sw: usize, inplace: bool) -> Result<FileEdit> {
    let mut files = Files::new(sw);
    files.load(Target::new(normalize_path(path)?, None), true)?;
    if files.buffers[0].text.contains('\0') { return Err(invalid("binary file rejected (NUL byte found)")); }
    files.edit(&crate::parse_commands_from_args(args, &mut io::Cursor::new(text_block.as_bytes()))?, inplace)
}
