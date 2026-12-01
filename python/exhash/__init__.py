r"""Hash-verified line-addressed viewing and editing for text, files, and notebook cells.

Every edit checks a two-character line hash (`lineno|hash|`) before changing a line. Copy addresses from `lnhashview` or its file and cell variants so concurrent edits fail with `ValueError` instead of changing the wrong line; missing files raise `OSError`, and missing notebook cells raise `KeyError`. See `exhash.skill` for the full command reference.

```{python}
addr = lnhash(1, "foo")
res = exhash("foo\nbar\n", [(addr, "s", "foo", "baz")])
assert res["lines"] == ["baz", "bar"]
```
"""
# - order: 1
# - title: Editing

from __future__ import annotations

import json
from datetime import datetime
from pathlib import Path
from fastcore.basics import fail_clean, PrettyString
from .exhash import line_hash as _line_hash, lnhash as _lnhash, lnhashview as _lnhashview, exhash as _exhash
from .exhash import view_file as _view_file, view_cell as _view_cell, view_cells as _view_cells
from .exhash import edit_files as _edit_files, edit_cell as _edit_cell, truncate_diff as _truncate_diff, render as _render_edits, MAXLEN

__all__ = [
    "lnhashview", "lnhashview_file", "lnhashview_cell", "lnhashview_cells", "LnhashView",
    "exhash", "file_exhash", "cell_exhash", "FileEditResult", "FileSetEditResult",
    "journal", "Journal", "JournalStat",
    "line_hash", "lnhash", "truncate_diff",
]

_STDEXCS = (ValueError, OSError, KeyError)
_NOFIELD = {'d', 'p', 'j', 'sort'}


class _Verbatim:
    "Displays its `str` verbatim in IPython"
    def _repr_pretty_(self, p, cycle): p.text('...' if cycle else str(self))


def _norm_path(path): return str(Path(path).expanduser())


def _normalize_subcmd(op, parts):
    "Validate and canonicalize the post-address fields of a tuple command"
    if op == 's':
        if len(parts) not in {2, 3}: raise ValueError("s tuple must be (addr, 's', pattern, replacement[, flags])")
        if not all(isinstance(o, str) for o in parts): raise TypeError("s tuple fields must be strings")
        return (op, *parts)
    if op == 'y':
        if len(parts) != 2 or not all(isinstance(o, str) for o in parts): raise ValueError("y tuple must be (addr, 'y', source, dest)")
        return (op, *parts)
    if op in ('g', 'g!', 'v'):
        if len(parts) != 2 or not isinstance(parts[0], str) or not isinstance(parts[1], tuple) or not parts[1]:
            raise ValueError(f"{op} tuple must be (addr, {op!r}, pattern, (op, ...))")
        return (op, parts[0], _normalize_subcmd(parts[1][0], list(parts[1][1:])))
    if op in _NOFIELD:
        if parts: raise ValueError(f"{op!r} tuple takes no payload")
        return (op,)
    if len(parts) > 1: raise ValueError(f"{op!r} tuple accepts at most one payload field")
    if op in ('a', 'i', 'c') and not parts: raise ValueError(f"{op!r} tuple must be (addr, {op!r}, text)")
    payload = parts[0] if parts else ''
    if op in '><' and isinstance(payload, int): payload = str(payload)
    if not isinstance(payload, str): raise TypeError("tuple command payload must be a string")
    return (op, payload)


def _normalize_cmd(cmd):
    if not isinstance(cmd, tuple): raise TypeError("commands must be tuples")
    if len(cmd) < 2: raise ValueError("tuple commands must start with (address, command)")
    addr, op, *parts = cmd
    if not isinstance(addr, str) or not isinstance(op, str): raise TypeError("tuple command address and command must be strings")
    return (addr, *_normalize_subcmd(op, parts))


def _normalize_cmds(cmds): return [_normalize_cmd(cmd) for cmd in cmds]


def _diff_out(res):
    "Display output for an EditResult: its capped, truncated diff, then its printed lines in full."
    return res.report(trunc=True) or PrettyString('none: No changes.')


def _counted(diff, count):
    "What `count` gives for a recorded `diff`'s added lines and for its removed lines, summed over its hunks"
    added, removed, totals = [], [], [0, 0]
    for row in [*diff.splitlines()[2:], '---']:
        if row != '---': (added if row[0] == '+' else removed).append(row.split('|', 2)[2])
        else: totals, added, removed = [totals[0]+count(added), totals[1]+count(removed)], [], []
    return tuple(totals)


"""## Viewing lines

`lnhashview` formats in-memory text as `lineno|hash|content` rows. `lnhashview_file`, `lnhashview_cell`, and `lnhashview_cells` read files and Jupyter notebook cells directly.
"""


def lnhashview(text:str, start:int=None, end:int=None)->LnhashView:
    "Return 1-based `lineno|hash|content` lines for `text`, optionally filtered by `start`..`end` (clamped at EOF)."
    return LnhashView(_lnhashview(text, start, end))


@fail_clean(*_STDEXCS)
def lnhashview_file(path:str, start:int=None, end:int=None)->LnhashView:
    "Return 1-based `lineno|hash|content` lines for file `path` (expands `~`), optionally filtered by `start`..`end` (clamped at EOF)."
    return LnhashView(_view_file(str(path), start, end))


@fail_clean(*_STDEXCS)
def lnhashview_cell(
    path:str, # Notebook `.ipynb` path (expands `~`)
    cell_id:str, # Exact cell id or unique prefix
    start:int=None, # Optional 1-based first line to include
    end:int=None, # Optional 1-based last line to include
)->LnhashView:
    "Return lines formatted as `lineno|hash|content` for notebook cell `cell_id` in `path`."
    return LnhashView(_view_cell(str(path), cell_id, start, end))


@fail_clean(*_STDEXCS)
def lnhashview_cells(
    path:str, # Notebook `.ipynb` path (expands `~`)
    *cell_ids:str, # Exact cell ids or unique prefixes to include
    start:int=None, # Optional 1-based first line to include in each cell
    end:int=None, # Optional 1-based last line to include in each cell
)->LnhashView:
    "Return grouped lnhash views for explicit notebook cell ids in `path`, each headed by `# cell <id>` (plus any nbdev metadata directive tag such as `[export]`)."
    return LnhashView(_view_cells(str(path), cell_ids, start, end))


class LnhashView(_Verbatim, list):
    "List of `lineno|hash|content` lines, displayed verbatim one per line."
    def __str__(self): return '\n'.join(self)


"""## Applying edits

Pass tuple commands `(address, op, ...)` to `exhash` for strings, `file_exhash` for files and cross-file transfers, or `cell_exhash` for one notebook cell. With `inplace=True`, file and cell edits write only after every command succeeds and return a compact diff.
"""


@fail_clean(ValueError)
def exhash(
    text:str, # Source text to edit
    cmds:list[tuple], # Sequence of `(address, op, ...)` command tuples
    sw:int=4, # Shift width in spaces for `<` and `>` indent commands
):
    r"""Verified line-addressed editor: apply tuple commands to `text` and return an `EditResult`.

    Raw command strings are rejected. Use `lnhashview(text)` or `lnhash(lineno, line)` to obtain hash-verified address strings. Each command's hashes are checked immediately before it runs; a single-line address matches either the line's current hash or its call-start hash so commands can stack on one line.

    Addresses, command tuples, and payload rules are documented in `exhash.skill`. Engine details:

    - `s` fails if the pattern matches nothing in the addressed range (substitutes inside `g` subcommands stay lenient).
    - `s` fails if the replacement references an undefined capture group; write a literal `$` as `$$`.
    - In-place edits record each changed line's call-start hash. Structural edits drop records at and below their topmost affected line; range addresses never use the recorded-hash fallback.
    - Do not use `.` terminators: a final `.` line is inserted literally and emits a warning.

    Returns an `EditResult` with attributes (also accessible as dict keys):

    - `lines`: list of output lines
    - `hashes`: lnhash for each output line
    - `modified`: 1-based line numbers of modified or added lines
    - `deleted`: 1-based line numbers of removed lines (in original)
    - `origins`: for each output line, its 1-based original line number (`None` if inserted)
    - `printed`: 1-based line numbers explicitly addressed by `p`

    Call `res.format_diff(context=1)` for a unified-diff summary where each changed block shows all removed lines before all added lines. `maxlen=n` caps each diff row at `n` characters plus `…`; paired equal-length `-`/`+` runs start 20 characters before their first difference with `…` after the address. Lines addressed by `p` are excluded from the diff and returned untruncated by `res.format_printed()`. `str(res)` and `repr(res)` show the diff followed by `# printed` and any printed lines (or printed lines alone when unchanged). With `inplace=True`, `file_exhash` and `cell_exhash` return that rendered output as a string with the diff capped via `format_diff(maxlen=MAXLEN)` and `truncate_diff`.
    """
    return _exhash(text, *_normalize_cmds(cmds), sw=sw)


@fail_clean(*_STDEXCS)
def file_exhash(
    path:str|Path|tuple, # Default file path for unqualified addresses (expands `~`), or first command tuple when all addresses are qualified
    *cmds:tuple, # File-aware `(address, op, ...)` command tuples
    sw:int=4, # Shift width in spaces for `<` and `>` indent commands
    inplace:bool=True, # Write changed files and return a compact diff; `False` previews as `FileSetEditResult`
):
    r"""Read files and notebook cells, apply file-aware exhash commands, and return a combined diff or `FileSetEditResult`.

    Command tuples follow `exhash.skill`; `path` (and qualified addresses) expand `~`. Prefix source addresses and `m`/`t` destinations with `path:` to target another file, or `path.ipynb:cellid:` to target one notebook cell (`cellid` may be an exact id or unique prefix). Omit `path` (pass the first command tuple directly) when every address is qualified:

    ```python
    file_exhash(("a.py:1,20", "p"), ("b.py:1,20", "p"))
    file_exhash(("src/a.py:10|qq|,20|u7|", "m", "src/b.py:$"))
    ```

    A range must stay within one file or cell. An `m`/`t` destination without a prefix inherits it from the first address rather than `path`, so qualify both ends whenever the source is qualified. Escape literal colons in filenames as `\:` and backslashes as `\\`. Plain numeric `p` ranges (and `g`/`g!`/`v` with `("p",)` subcommand) clamp `end` at EOF when `start` is in range; edit commands stay strict. Missing files act as empty buffers only for commands valid on empty buffers (`0|AA|` with `a`/`i`, or as an `m`/`t` destination) and create missing parent directories; missing cells always raise `KeyError`.

    With `inplace=True`, changed files are written only after every command succeeds. Returns each target's diff (capped at 180 characters and 15 lines via `format_diff(maxlen=MAXLEN)` and `truncate_diff`) followed by untruncated `p` lines under `# printed`, a bare `lnhashview` for single-target `p`-only calls, `# file <path>` / `# cell <id>` sections for multi-target `p`-only calls, or `none: No changes.` when nothing changed or printed. With `inplace=False`, writes nothing and returns a `FileSetEditResult` indexed by `res[path]` (or `'path:cellid'` for cells).
    """
    if isinstance(path, tuple): cmds, default_path = (path, *cmds), ''
    else: default_path = '' if path is None else str(path)
    native = _edit_files(default_path, _normalize_cmds(cmds), sw=sw, inplace=inplace)
    files = {r.path: FileEditResult(r) for r in native}
    result = FileSetEditResult(files, _norm_path(default_path) if default_path else '')
    return PrettyString(result._trunc_report() or 'none: No changes.') if inplace else result


@fail_clean(*_STDEXCS)
def cell_exhash(
    path:str, # Notebook `.ipynb` path (expands `~`)
    cell_id:str, # Exact cell id or unique prefix
    *cmds:tuple, # `(address, op, ...)` command tuples targeting the cell source
    sw:int=4, # Shift width in spaces for `<` and `>` indent commands
    inplace:bool=True, # Write changed cell back and return a compact diff; `False` previews as `EditResult`
):
    """Apply exhash commands to the source of notebook cell `cell_id` in `path`.

    Command tuples follow `exhash.skill`; copy addresses from `lnhashview_cell(path, cell_id)`. With `inplace=True`, writes the edited source back only if every command succeeds and the source changed, preserving the cell's original string or line-list JSON form. Returns the capped diff (180 characters, 15 lines) plus untruncated `p` lines under `# printed`, a bare `lnhashview` for `p`-only calls, or `none: No changes.` when nothing changed or printed. Pass `inplace=False` to preview and receive the `EditResult` without modifying the file.
    """
    res = _edit_cell(str(path), cell_id, _normalize_cmds(cmds), sw=sw, inplace=inplace)
    return _diff_out(res) if inplace else res


class FileEditResult:
    "Edited state for one file or notebook cell."
    def __init__(self, result):
        self.path, self.cell = result.path, result.cell
        self.original_lines = list(result.original_lines)
        self.lines = list(result.lines)
        self.hashes = list(result.hashes)
        self.printed = list(result.printed)
        self._result = result

    @property
    def changed(self)->bool: return self.original_lines != self.lines

    def __getitem__(self, key):
        if key in {"lines", "hashes", "original_lines", "printed"}: return getattr(self, key)
        raise KeyError(key)

    def format_diff(self,
        context:int=1, # Unchanged context lines around each hunk
        maxlen:int=None, # Optional max display width per diff row
    ):
        "Unified-diff summary for this target."
        return self._result.format_diff(context, maxlen)

    def format_printed(self):
        "Lines addressed by `p` formatted as a bare `lnhashview`."
        return self._result.format_printed()

    def __str__(self): return str(self._result)

    def __repr__(self):
        note = (f', {len(self.printed)} printed' if self.printed else '') + ('' if self.changed else ', no changes')
        report = str(self._result.report(trunc=True))
        return f'FileEditResult({self.path}: {len(self.lines)} lines{note})' + (f'\n{report}' if report else '')


class FileSetEditResult:
    "Edited state for a `file_exhash` command set across one or more targets."
    def __init__(self, files:dict, default_path:str):
        self.files = files
        self.default_path = default_path
        self.changed = [path for path, result in files.items() if result.changed]
        self.printed = [path for path, result in files.items() if result.printed]

    def __getitem__(self, path): return self.files[_norm_path(path)]

    def _render(self, context=1, trunc=False): return _render_edits([r._result for r in self.files.values()], context, trunc)

    def format_diff(self,
        context:int=1, # Unchanged context lines around each hunk
    )->PrettyString:
        "Concatenated unified diffs for every changed target."
        return PrettyString(''.join(str(self.files[p].format_diff(context)) for p in self.changed))

    def _trunc_report(self): return PrettyString(self._render(1, trunc=True))

    def __str__(self): return self._render()

    def __repr__(self):
        diff = self._trunc_report()
        counts = f'{len(self.changed)} changed' + (f', {len(self.printed)} printed' if self.printed else '')
        return f'FileSetEditResult({len(self.files)} files, {counts})' + (f'\n{diff}' if diff else '')


"""## Edit journal

When `EXHASH_JOURNAL` names a directory, every write through `file_exhash`, `cell_exhash`, or `%%exhash` appends a JSONL record there. Use `journal` to inspect recorded edits and per-file diff counts.
"""


@fail_clean(*_STDEXCS)
def journal(
    path, # Journal directory, as `EXHASH_JOURNAL` names it, or one author's `.jsonl` file (expands `~`)
    author:str=None, # Only this author's records
    since:float=None, # Only records written at or after this time, in seconds since the epoch
)->Journal:
    "The edits recorded under `path` while `EXHASH_JOURNAL` named it, oldest first"
    p = Path(path).expanduser()
    files = [p] if p.is_file() else sorted(p.glob('*.jsonl'))
    recs = [json.loads(l) for f in files for l in f.read_text().splitlines() if l]
    recs = [r for r in recs if (author is None or r['author']==author) and (since is None or r['time']>=since)]
    return Journal(sorted(recs, key=lambda r: r['time']))


class Journal(_Verbatim, list):
    "Edit records, oldest first: dicts with `time`, `author`, `path`, `cell`, `added`, `removed` and `diff`, displayed one row each"
    def __str__(self):
        return '\n'.join(f"{datetime.fromtimestamp(r['time']):%H:%M:%S} {r['author']} {r['path']}{':'+r['cell'] if r['cell'] else ''} +{r['added']} -{r['removed']}" for r in self)

    def stat(
        self,
        count=None, # Function of one hunk's added lines, or its removed lines, giving how many to count
    )->JournalStat:
        "Added and removed rows for each file, a notebook's cells together, with their net in the display"
        res = JournalStat()
        for r in self:
            a, d = res.get(r['path'], (0, 0))
            added, removed = (r['added'], r['removed']) if count is None else _counted(r['diff'], count)
            res[r['path']] = (a+added, d+removed)
        return res

    def diff(self)->PrettyString:
        "Every recorded hunk in full, oldest first"
        return PrettyString('\n'.join(r['diff'] for r in self))


class JournalStat(_Verbatim, dict):
    "Added and removed diff rows by file path, with their sum over every path in `total`"
    @property
    def total(self)->tuple[int, int]:
        "Sum of `(added, removed)` counts across every path."
        return tuple(map(sum, zip(*self.values()))) if self else (0, 0)

    def __str__(self):
        rows = [(a, r, p) for p,(a,r) in self.items()] + [(*self.total, 'total')]
        return '\n'.join(['  added removed     net'] + [f'{a:7} {r:7} {a-r:+7}  {p}' for a,r,p in rows])


"## Helpers"


def line_hash(line:str)->str:
    "Return a 2-char Base64url hash for `line` (without trailing newline)."
    return _line_hash(line)


def lnhash(lineno:int, line:str)->str:
    "Return an lnhash address `lineno|hash|` for `line` (without trailing newline) at 1-based `lineno`."
    return _lnhash(lineno, line)


def truncate_diff(s:str, max_lines:int=15)->str:
    "Cap diff rows to `max_lines` (excluding elision markers), sharing each changed block's budget between removals and additions and marking omitted runs in place."
    return _truncate_diff(s, max_lines)


from .outline import *
