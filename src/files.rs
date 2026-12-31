//! File and notebook orchestration, independent of Python. All commands are validated/applied in memory before any writes; this is not a multi-file transaction.
use crate::engine::Engine;
use crate::parse::{parse_address, parse_fields};
use crate::{Address, Command, CommandField, EditError, EditResult};
use io::ErrorKind;
use nbmini::{directives::dir_tag, nb_to_bytes, set_source, try_text_str};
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

/// A parsed target reference as the caller spelled it (cell ID may still be a prefix).
#[derive(Clone, Debug)]
struct TargetRef { path: String, cell: Option<String> }

/// Resolved identity of a loaded buffer: canonical file path plus resolved cell index.
#[derive(Clone, Debug, PartialEq, Eq)]
struct BufferKey { file: PathBuf, cell: Option<usize> }

/// The file that `path` names, however it's spelled: canonical where it exists, otherwise the deepest existing ancestor canonicalized with remaining components lexically normalized.
fn identity(path: &str) -> PathBuf {
    let Ok(abs) = path::absolute(path) else { return fs::canonicalize(path).unwrap_or_else(|_| path.into()) };
    let (mut tail, mut cur) = (Vec::new(), abs.as_path());
    loop {
        if let Ok(mut base) = fs::canonicalize(cur) {
            for c in tail.into_iter().rev() { match c { path::Component::ParentDir => { base.pop(); } path::Component::CurDir => {} p => base.push(p) } }
            return base;
        }
        let Some(parent) = cur.parent() else { return abs };
        if let Some(c) = cur.components().next_back() { tail.push(c); }
        cur = parent;
    }
}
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
/// Parse an address, with an optional `target:` prefix. Returns the rest of `input` too.
fn address<'a>(input: &'a str) -> Result<(Option<TargetRef>, Address, &'a str)> {
    static CELL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*\.ipynb):([A-Za-z0-9_-]+)$").unwrap());
    // An address must end the field or precede `,`. Otherwise a cell ID such as `9f8e` would read as line 9.
    let parse = |s: &'a str| parse_address(s).ok().map(|(addr, rest)| (addr, rest.trim_start())).filter(|(_, rest)| rest.is_empty() || rest.starts_with(','));
    let input = input.trim_start();
    if let Some((addr, rest)) = parse(input) { return Ok((None, addr, rest)); }
    let mut escaped = false;
    for (i, c) in input.char_indices() {
        let colon = c == ':' && !escaped;
        escaped = c == '\\' && !escaped;
        if colon && let Some((addr, rest)) = parse(&input[i + 1..]) {
            if i == 0 { return Err(invalid("empty filename prefix")); }
            let path = normalize_path(&unescape(&input[..i]))?;
            let target = match CELL.captures(&path) {
                Some(m) => TargetRef { path: m[1].into(), cell: Some(m[2].into()) }, None => TargetRef { path, cell: None }
            };
            return Ok((Some(target), addr, rest));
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
fn cell_text(cell: &Value) -> Result<String> { try_text_str(&cell["source"]).map_err(invalid) }
fn read_notebook(path: &str) -> Result<Value> {
    let text = fs::read_to_string(path)
        .map_err(|e| if e.kind() == ErrorKind::NotFound { missing(format!("notebook not found: {path}{}", unexpanded(path))) } else { e.into() })?;
    Ok(serde_json::from_str(&text)?)
}

// Match Python's universal-newline file reads without splitting Unicode content; reject binary (NUL-bearing) files.
fn read_text(path: impl AsRef<Path>) -> io::Result<String> {
    let text = fs::read_to_string(path)?;
    if text.contains('\0') { return Err(io::Error::new(ErrorKind::InvalidData, "binary file rejected (NUL byte found)")); }
    Ok(if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text })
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
    let tag = dir_tag(cell);
    if tag.is_empty() { format!("# cell {id}") } else { format!("# cell {id} {tag}") }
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

/// Each changed or printing target's `report`, in order. When several show, one that only prints starts with `# cell <id>` or `# file <path>`.
pub fn render<'a>(edits: impl IntoIterator<Item = &'a EditResult>, context: usize, trunc: bool) -> String {
    let shown: Vec<_> = edits.into_iter().filter(|e| e.changed() || !e.printed.is_empty()).collect();
    shown.iter().map(|e| {
        let report = e.report(context, trunc);
        if e.changed() || shown.len() == 1 { return report; }
        match &e.cell { Some(id) => format!("# cell {id}\n{report}"), None => format!("# file {}\n{report}", e.path.as_deref().unwrap_or_default()) }
    }).collect()
}
struct Buffer { key: BufferKey, path: String, cell: Option<String>, text: String, engine: Engine }
struct Files { sw: usize, buffers: Vec<Buffer>, notebooks: BTreeMap<PathBuf, Value> }
impl Files {
    fn new(sw: usize) -> Self { Self { sw, buffers: Vec::new(), notebooks: BTreeMap::new() } }

    fn resolve_key(&mut self, target: &TargetRef) -> Result<(BufferKey, Option<String>)> {
        let file = identity(&target.path);
        let Some(id) = &target.cell else { return Ok((BufferKey { file, cell: None }, None)); };
        if !self.notebooks.contains_key(&file) { self.notebooks.insert(file.clone(), read_notebook(&target.path)?); }
        let nb = &self.notebooks[&file];
        let idx = cell_index(nb, id, &target.path)?;
        let resolved = nb["cells"][idx]["id"].as_str().unwrap_or(id).to_owned();
        Ok((BufferKey { file, cell: Some(idx) }, Some(resolved)))
    }

    fn load(&mut self, target: TargetRef, missing_ok: bool) -> Result<usize> {
        let (key, cell) = self.resolve_key(&target)?;
        if let Some(i) = self.buffers.iter().position(|b| b.key == key) { return Ok(i); }
        let text = if let Some(idx) = key.cell { cell_text(&self.notebooks[&key.file]["cells"][idx])? } else {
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
        self.buffers.push(Buffer { key, path: target.path, cell, text, engine });
        Ok(self.buffers.len() - 1)
    }

    /// Return each target's result. With `inplace`, journal the changed targets and write them, each notebook once.
    fn finish(mut self, inplace: bool) -> Result<Vec<EditResult>> {
        let (meta, out): (Vec<_>, Vec<_>) = self.buffers.into_iter().map(|b| {
            let report_path = match &b.cell { Some(id) => format!("{}:{id}", b.path), None => b.path.clone() };
            let result = b.engine.into_result(Some(report_path), b.cell, b.text);
            ((b.path, b.key), result)
        }).unzip();
        if !inplace { return Ok(out); }
        let changed: Vec<_> = meta.iter().zip(&out).filter_map(|((p, k), r)| r.changed().then_some((p.as_str(), k, r))).collect();
        if changed.is_empty() { return Ok(out); }
        journal(changed.iter().map(|&(p, _, r)| (p, r)))?;
        let mut changed_notebooks = std::collections::BTreeSet::new();
        for (path, key, result) in changed {
            if let Some(index) = key.cell {
                let cell = &mut self.notebooks.get_mut(&key.file).unwrap()["cells"][index];
                set_source(cell, result.text());
                changed_notebooks.insert(&key.file);
            } else {
                fs::create_dir_all(parent(path))?;
                fs::write(path, result.text())?;
            }
        }
        for path in changed_notebooks { fs::write(path, nb_to_bytes(&self.notebooks[path]))?; }
        Ok(out)
    }

    /// Apply local commands to the only loaded target.
    fn edit(mut self, commands: &[Command], inplace: bool) -> Result<EditResult> {
        for command in commands { self.buffers[0].engine.apply_command(command)?; }
        Ok(self.finish(inplace)?.remove(0))
    }

    fn same_target(&mut self, i: usize, other: &TargetRef) -> Result<bool> {
        if identity(&other.path) != self.buffers[i].key.file || other.cell.is_none() != self.buffers[i].key.cell.is_none() { return Ok(false); }
        Ok(self.resolve_key(other)?.0 == self.buffers[i].key)
    }

    fn run(&mut self, source: usize, target: usize, command: &Command) -> Result<()> {
        if source == target { return Ok(self.buffers[source].engine.apply_command(command)?); }
        let [source, target] = self.buffers.get_disjoint_mut([source, target]).unwrap();
        Ok(source.engine.transfer(command, &mut target.engine)?)
    }
}

/// Apply structured file-aware commands, optionally writing changed files/cells. Cell ID prefixes are resolved once; each notebook is read/written only once.
pub fn edit_files(path: &str, commands: &[Vec<CommandField>], sw: usize, inplace: bool) -> Result<Vec<EditResult>> {
    let default = (!path.is_empty()).then(|| normalize_path(path).map(|p| TargetRef { path: p, cell: None })).transpose()?;
    let mut files = Files::new(sw);
    for fields in commands {
        let ([t1, t2, td], command) = parse_fields(fields, address)?;
        let target = t1.or_else(|| default.clone()).ok_or_else(|| invalid("unqualified address requires a default path"))?;
        let source = files.load(target, command.addr1.is_start())?;
        if let Some(t2) = t2 && !files.same_target(source, &t2)? { return Err(invalid("a range must stay within one file or cell")); }
        let target = match td { Some(t) => files.load(t, command.cmd.destination().is_some_and(Address::is_start))?, None => source };
        files.run(source, target, &command)?;
    }
    if files.buffers.is_empty() && let Some(default) = default { files.load(default, false)?; }
    files.finish(inplace)
}

/// Edit a single notebook cell using already parsed, local commands.
pub fn edit_cell(path: &str, id: &str, commands: &[Command], sw: usize, inplace: bool) -> Result<EditResult> {
    let mut files = Files::new(sw);
    files.load(TargetRef { path: normalize_path(path)?, cell: Some(id.into()) }, false)?;
    files.edit(commands, inplace)
}

/// Append a record of each changed target in `edits` to the edit journal, where `EDIT_JOURNAL` names a directory. Each author, named by `EDIT_AUTHOR` (default `unknown`), appends to its own `<author>.jsonl` there, one JSON line per target. Concurrent writers never share a file. A record holds `time` in seconds since the epoch, `author`, the absolute `path`, the `cell` id or null, the `added` and `removed` diff rows, and the full `diff` with no context lines. Callers record before they write. A journal that can't be written stops the edit.
fn journal<'a>(edits: impl IntoIterator<Item = (&'a str, &'a EditResult)>) -> io::Result<()> {
    let Some(dir) = env::var_os("EDIT_JOURNAL").filter(|d| !d.is_empty()) else { return Ok(()) };
    let author = env::var("EDIT_AUTHOR").ok().filter(|a| !a.is_empty()).unwrap_or_else(|| "unknown".into());
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    let mut records = Vec::new();
    for (raw_path, e) in edits {
        let d = e.diff(0);
        let path = path::absolute(raw_path).map_or_else(|_| raw_path.to_owned(), |p| p.to_string_lossy().into_owned());
        let record = serde_json::json!({"time": time, "author": author, "path": path, "cell": e.cell, "added": d.added, "removed": d.removed, "diff": d.text});
        writeln!(records, "{record}")?;
    }
    fs::create_dir_all(&dir)?;
    let name: String = author.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    fs::OpenOptions::new().create(true).append(true).open(Path::new(&dir).join(format!("{name}.jsonl")))?.write_all(&records)
}

/// Edit a single file using already parsed, local commands.
pub fn edit_file(path: &str, commands: &[Command], sw: usize, inplace: bool) -> Result<EditResult> {
    let mut files = Files::new(sw);
    files.load(TargetRef { path: normalize_path(path)?, cell: None }, commands.first().is_some_and(|c| c.addr1.is_start()))?;
    files.edit(commands, inplace)
}
