use ::exhash::{EditResult, FileEdit, FileError};
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use pyo3::exceptions::{PyRuntimeError, PyUserWarning, PyValueError};
use pyo3::prelude::*;

use ::exhash::{Command, CommandField, Subcommand, command_from_fields};

/// Run a panic-prone pure-Rust step, converting any panic into a clean `RuntimeError` instead of surfacing pyo3's `BaseException`-derived `PanicException`.
fn guard<T>(what: &str, f: impl FnOnce() -> T) -> PyResult<T> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| PyRuntimeError::new_err(format!("internal error in exhash while {what} (this is a bug, please report it)")))
}

/// Wrap `s` in fastcore's `PrettyString` so bare display shows it verbatim.
fn pretty_string(py: Python<'_>, s: String) -> PyResult<Py<PyAny>> { Ok(py.import("fastcore.basics")?.getattr("PrettyString")?.call1((s,))?.unbind()) }

/// An edit and its original text. The `path` and diff headers of a file or cell result identify its target.
#[pyclass]
struct EditResultPy(FileEdit);

#[pymethods]
impl EditResultPy {
    /// The resolved target of a file or cell result; None for text
    #[getter]
    fn path(&self) -> Option<&str> { (!self.0.path.is_empty()).then_some(&self.0.path) }

    #[getter]
    fn cell(&self) -> Option<&str> { self.0.cell.as_deref() }

    #[getter]
    fn lines(&self) -> &[String] { &self.0.result.lines }

    #[getter]
    fn hashes(&self) -> Vec<String> { self.0.result.hashes() }

    #[getter]
    fn modified(&self) -> &[usize] { &self.0.result.modified }

    #[getter]
    fn deleted(&self) -> &[usize] { &self.0.result.deleted }

    #[getter]
    fn origins(&self) -> &[Option<usize>] { &self.0.result.origins }

    #[getter]
    fn printed(&self) -> &[usize] { &self.0.result.printed }

    #[getter]
    fn original_text(&self) -> &str { &self.0.original_text }

    #[getter]
    fn original_lines(&self) -> Vec<&str> { self.0.original_lines() }

    #[getter]
    fn changed(&self) -> bool { self.0.changed() }

    #[getter]
    fn text(&self) -> String { ::exhash::edited_text(&self.0.original_text, &self.0.result.lines) }

    #[pyo3(signature = (context=1, maxlen=None))]
    fn format_diff(&self, py: Python<'_>, context: usize, maxlen: Option<usize>) -> PyResult<Py<PyAny>> {
        pretty_string(py, self.0.format_diff_with_maxlen(context, maxlen))
    }

    fn format_printed(&self, py: Python<'_>) -> PyResult<Py<PyAny>> { pretty_string(py, self.0.result.format_printed()) }

    /// The diff, then the printed lines under a `# printed` header; `trunc` caps it for display.
    #[pyo3(signature = (context=1, trunc=false))]
    fn report(&self, py: Python<'_>, context: usize, trunc: bool) -> PyResult<Py<PyAny>> { pretty_string(py, self.0.report(context, trunc)) }

    fn __str__(&self) -> String { self.0.report(1, false) }

    fn __repr__(&self) -> String {
        use std::fmt::Write;
        let EditResult { lines, modified, deleted, printed, .. } = &self.0.result;
        let changed = self.changed();
        let mut note = format!("{} lines", lines.len());
        if changed { let _ = write!(note, ", {} modified, {} deleted", modified.len(), deleted.len()); }
        if !printed.is_empty() { let _ = write!(note, ", {} printed", printed.len()); }
        if !changed { note.push_str(", no changes"); }
        let name = self.path().map_or_else(|| format!("EditResult({note})"), |path| format!("FileEditResult({path}: {note})"));
        let body = if changed { self.0.report(1, true) } else { self.0.result.format_printed() };
        if body.is_empty() { name } else { format!("{name}\n{body}") }
    }

    fn __getitem__(slf: &Bound<'_, Self>, key: &str) -> PyResult<Py<PyAny>> {
        match key {
            "text" | "original_lines" | "lines" | "hashes" | "modified" | "deleted" | "origins" | "printed" => Ok(slf.getattr(key)?.unbind()),
            _ => Err(pyo3::exceptions::PyKeyError::new_err(key.to_string())),
        }
    }
}

#[pyfunction]
fn truncate_diff(s: &str, max_lines: usize) -> String { ::exhash::truncate_diff(s, max_lines) }

#[pyfunction]
fn line_hash(line: &str) -> String { ::exhash::format_hash(::exhash::line_hash_u16(line)) }

#[pyfunction]
fn lnhash(lineno: usize, line: &str) -> String { ::exhash::format_lnhash(lineno, line) }

#[pyfunction]
#[pyo3(signature = (text, start=None, end=None))]
fn lnhashview(text: &str, start: Option<usize>, end: Option<usize>) -> PyResult<Vec<String>> {
    let lines: Vec<&str> = text.lines().collect();
    guard("listing lines", || ::exhash::lnhashview(&lines, start, end))?.map_err(value_error)
}

/// Scan Markdown into `(headings, links, base)` tuples for the Python outline layer. Headings are `(level, title, start_line, end_line)`; links are `(n, txt, url, tail, line)`. Lines are 1-based.
#[pyfunction]
#[pyo3(signature = (text, rm_fenced=true, cells=Vec::new()))]
fn md_scan(
    text: &str, rm_fenced: bool, cells: Vec<(usize, bool)>
) -> PyResult<(Vec<(usize, String, usize, usize)>, Vec<(usize, String, String, String, usize)>, Option<String>)> {
    let (headings, links, base) = guard("scanning markdown", || ::exhash::scan_md_cells(text, rm_fenced, &cells))?;
    Ok((headings.into_iter().map(|h| (h.level, h.title, h.start_line, h.end_line)).collect(),
        links.into_iter().map(|l| (l.n, l.txt, l.url, l.tail, l.line)).collect(), base))
}

/// Scan source code into preorder `(level, title, start_line, end_line)` rows via tree-sitter; `level` is section nesting depth. Lines are 1-based.
#[pyfunction]
fn code_scan(text: &str, lang: &str) -> PyResult<Vec<(usize, String, usize, usize)>> {
    let rows = guard("scanning code", || ::exhash::scan_code(text, lang))?.map_err(PyValueError::new_err)?;
    Ok(rows.into_iter().map(|h| (h.level, h.title, h.start_line, h.end_line)).collect())
}
/// A tuple-command field: a string, a number of levels for `>` or `<`, or a nested tuple (a global's subcommand).
#[derive(FromPyObject)]
enum PyField { #[pyo3(transparent)] Str(String), #[pyo3(transparent)] Int(usize), #[pyo3(transparent)] Seq(Vec<PyField>) }

impl From<PyField> for CommandField {
    fn from(field: PyField) -> Self {
        match field { PyField::Str(s) => Self::Str(s), PyField::Int(n) => Self::Str(n.to_string()), PyField::Seq(v) => Self::Seq(native_fields(v)) }
    }
}

fn native_fields(fields: Vec<PyField>) -> Vec<CommandField> { fields.into_iter().map(Into::into).collect() }

fn parse_tuples(py: Python<'_>, cmds: Vec<Vec<PyField>>) -> PyResult<Vec<Command>> {
    let cmds: Vec<_> = cmds.into_iter().map(native_fields).collect();
    let parsed = guard("parsing commands", || cmds.iter().map(|c| command_from_fields(c)).collect::<Result<Vec<_>, _>>())?.map_err(value_error)?;
    warn_on_ex_style_dot_terminators(py, &cmds)?;
    Ok(parsed)
}

fn parse_argv(cmds: &[String], text_block: &str) -> PyResult<Vec<Command>> {
    guard("parsing commands", || ::exhash::parse_commands_from_args(cmds, &mut Cursor::new(text_block.as_bytes())))?.map_err(value_error)
}

fn edit_text(text: &str, cmds: &[Command], sw: usize) -> PyResult<EditResultPy> {
    let result = guard("applying edits", || ::exhash::edit_text_with_sw(text, cmds, sw))?.map_err(value_error)?;
    Ok(EditResultPy(FileEdit { path: String::new(), cell: None, original_text: text.into(), result }))
}

fn edit_cell_commands(path: &str, cell_id: &str, cmds: &[Command], sw: usize, inplace: bool) -> PyResult<EditResultPy> {
    let edit = guard("editing a cell", || ::exhash::edit_cell(path, cell_id, cmds, sw, inplace))?.map_err(file_error)?;
    Ok(EditResultPy(edit))
}

#[pyfunction]
#[pyo3(name = "exhash", signature = (text, *cmds, sw=4))]
fn py_exhash(py: Python<'_>, text: &str, cmds: Vec<Vec<PyField>>, sw: usize) -> PyResult<EditResultPy> { edit_text(text, &parse_tuples(py, cmds)?, sw) }

#[pyfunction]
#[pyo3(signature = (text, cmds, text_block="", sw=4))]
fn exhash_argv(text: &str, cmds: Vec<String>, text_block: &str, sw: usize) -> PyResult<EditResultPy> { edit_text(text, &parse_argv(&cmds, text_block)?, sw) }

fn value_error(error: impl ToString) -> PyErr { PyValueError::new_err(error.to_string()) }

fn file_error(error: FileError) -> PyErr {
    use pyo3::exceptions::{PyFileNotFoundError, PyKeyError, PyOSError};
    match error {
        FileError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => PyFileNotFoundError::new_err(e.to_string()),
        FileError::Io(e) => PyOSError::new_err(e.to_string()), FileError::Cell(e) => PyKeyError::new_err(e), other => value_error(other)
    }
}

#[pyfunction]
#[pyo3(signature = (path, start=None, end=None))]
fn view_file(path: &str, start: Option<usize>, end: Option<usize>) -> PyResult<Vec<String>> { ::exhash::view_file(path, start, end).map_err(file_error) }
#[pyfunction]
#[pyo3(signature = (path, cell_id, start=None, end=None))]
fn view_cell(path: &str, cell_id: &str, start: Option<usize>, end: Option<usize>) -> PyResult<Vec<String>> {
    ::exhash::view_cell(path, cell_id, start, end).map_err(file_error)
}
#[pyfunction]
#[pyo3(signature = (path, cell_ids, start=None, end=None))]
fn view_cells(path: &str, cell_ids: Vec<String>, start: Option<usize>, end: Option<usize>) -> PyResult<Vec<String>> {
    ::exhash::view_cells(path, &cell_ids, start, end).map_err(file_error)
}
#[pyfunction]
#[pyo3(signature = (path, commands, sw=4, inplace=true))]
fn edit_files(py: Python<'_>, path: &str, commands: Vec<Vec<PyField>>, sw: usize, inplace: bool) -> PyResult<Vec<EditResultPy>> {
    let commands: Vec<_> = commands.into_iter().map(native_fields).collect();
    warn_on_ex_style_dot_terminators(py, &commands)?;
    let edits = guard("editing files", || ::exhash::edit_files(path, &commands, sw, inplace))?.map_err(file_error)?;
    Ok(edits.into_iter().map(EditResultPy).collect())
}

/// Each shown target's report, as `str(FileSetEditResult)` shows it.
#[pyfunction]
#[pyo3(signature = (results, context=1, trunc=false))]
fn render(results: Vec<PyRef<'_, EditResultPy>>, context: usize, trunc: bool) -> String { ::exhash::render(results.iter().map(|r| &r.0), context, trunc) }
#[pyfunction]
#[pyo3(signature = (path, cell_id, commands, sw=4, inplace=true))]
fn edit_cell(py: Python<'_>, path: &str, cell_id: &str, commands: Vec<Vec<PyField>>, sw: usize, inplace: bool) -> PyResult<EditResultPy> {
    edit_cell_commands(path, cell_id, &parse_tuples(py, commands)?, sw, inplace)
}
#[pyfunction]
fn _needs_stdin(cmds: Vec<String>) -> PyResult<bool> { Ok(parse_argv(&cmds, "")?.iter().filter_map(|c| text_block(&c.cmd)).any(<[String]>::is_empty)) }
#[pyfunction]
#[pyo3(signature = (path, cell_id, cmds, text_block="", sw=4, inplace=true))]
fn edit_cell_argv(path: &str, cell_id: &str, cmds: Vec<String>, text_block: &str, sw: usize, inplace: bool) -> PyResult<EditResultPy> {
    edit_cell_commands(path, cell_id, &parse_argv(&cmds, text_block)?, sw, inplace)
}

#[pyfunction]
#[pyo3(signature = (path, cmds, text_block="", sw=4, inplace=true))]
fn edit_file_argv(path: &str, cmds: Vec<String>, text_block: &str, sw: usize, inplace: bool) -> PyResult<EditResultPy> {
    let edit = guard("editing a file", || ::exhash::edit_file_argv(path, &cmds, text_block, sw, inplace))?.map_err(file_error)?;
    Ok(EditResultPy(edit))
}

#[pymodule]
mod exhash {
    #[pymodule_export]
    use super::{
        _needs_stdin, EditResultPy, code_scan, edit_cell, edit_cell_argv, edit_file_argv, edit_files, exhash_argv, line_hash, lnhash, lnhashview, md_scan,
        py_exhash, render, truncate_diff, view_cell, view_cells, view_file,
    };
    #[pymodule_export] const MAXLEN: usize = ::exhash::MAXLEN;
}

fn warn_on_ex_style_dot_terminators(py: Python<'_>, commands: &[Vec<CommandField>]) -> PyResult<()> {
    for (i, fields) in commands.iter().enumerate() {
        let Some(text) = field_text_block(fields.get(1..).unwrap_or_default()) else { continue; };
        let mut lines: Vec<&str> = text.split('\n').collect();
        while matches!(lines.last(), Some(&"")) { lines.pop(); }
        if lines.len() >= 2 && matches!(lines.last(), Some(&".")) {
            let msg = format!(
                "cmds[{i}] ends with a '.' line. In exhash(text, cmds), a/i/c text blocks do not use ex-style '.' terminators; that final '.' line will be inserted literally."
            );
            let warnings = py.import("warnings")?;
            warnings.call_method1("warn", (msg, py.get_type::<PyUserWarning>(), 2))?;
        }
    }
    Ok(())
}

/// The lines of an a/i/c command, or of one inside a global.
fn text_block(cmd: &Subcommand) -> Option<&[String]> {
    match cmd { Subcommand::Append(t) | Subcommand::Insert(t) | Subcommand::Change(t) => Some(t), Subcommand::Global { cmd, .. } => text_block(cmd), _ => None }
}

/// The payload of an a/i/c command, or of one inside a global, from the fields after its address.
fn field_text_block(fields: &[CommandField]) -> Option<&str> {
    match fields {
        [CommandField::Str(op), CommandField::Str(text)] if matches!(op.as_str(), "a" | "i" | "c") => Some(text),
        [_, _, CommandField::Seq(sub)] => field_text_block(sub), _ => None
    }
}
