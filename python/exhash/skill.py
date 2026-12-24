r"""Read, navigate and precisely edit files and notebook cells using hash-verified addresses; transfer text between files/cells, read large files, and navigate Markdown, code, notebook, directory and linked-document hierarchies.

- prefer exhash over ad hoc patching (no edit tokens, no per-file sessions)    /exhash guards conflicts itself
- MUST `open_doc` a file before reading or searching it (`doc(open_doc)`); directories (`Path`/`fname=`) open as `.gitignore`-aware link indexes (`links()`, `open(n)`)

### Edit loop

- view first: `lnhashview_{file,cell,cells}`, `rg(lnhashs=True)`, outline views, or `file_exhash` `p`; copy addresses from that view, never guess line numbers or compute hashes
- non-trivial edit: build `cmds = [...]` first; failed: fix `cmds`, retry; apply `file_exhash([path,] *cmds)` (omit `path` if all addresses qualified) or `cell_exhash(path, cell_id, *cmds)`; capped diff: add `p`
- re-view before more commands and after stale-hash errors; structural edits shift later lines: apply bottom-to-top

### Addresses and payloads

- `12|Py|` one line; `12|Py|,15|HD|` range (one file/cell); `$` last line, `%` whole (`1,$`), no hash; `0|AA|` before line 1 (`a`/`i`, `m`/`t` destination); plain `12`/`12,15` only for `p` (or `g`/`g!`/`v` whose sub is `("p",)`)
- cross-target prefix: `path:` or `path.ipynb:cellid:` (unique cellid prefix fine)
- payloads (`a`/`i`/`c`): interactive IPython: always `%%exhash` (body unquoted, 1 payload line/line; `doc(exhash.magic.exhash_magic)`); scripts/tests: raw triple-quoted tuple field with literal newlines (`"x\n"` → `x` + blank line; `""` → one blank line)

### Commands

- `(addr, "s", pat, repl[, flags])`: substitute; flags `g` all, `i` case-insensitive; repl `$1` `$0` `${name}` (`${1}x` before name char; `\1` literal; newlines/slashes/backslashes literal); `$`-heavy text: prefer `c`
- `(addr, "a"|"i"|"c", text)`: append after, insert before, change
- `(addr, "d"|"j"|"sort"|"p")`: delete, join range, sort, print (no write)
- `(addr, "m"|"t", dest)`: move or copy after `dest` (transfer existing lines, never retype: `file_exhash(("src/a.py:10|qq|,20|u7|", "m", "src/b.py:$"))`, `file_exhash(("nb.ipynb:ab12cd34:%", "t", "snippets.py:0|AA|"))`)
- `(addr, ">"|"<"[, n])`: indent/dedent `n` levels (default 1, 4 spaces; blank lines stay blank); `(addr, "y", src, dst)`: transliterate chars (equal counts)
- `(addr, "g"|"g!"|"v", pat, sub)`: address-free sub (`("d",)`, `("s", "a", "b", "g")`) on matching (`g!`/`v`: non-matching) lines; no nesting
- regex: fancy-regex (lookaround, `\1`); match/backtracking error aborts whole call, nothing written
- exact reads (untruncated, `p` clamps at EOF; multi-target adds `# file <path>`): `file_exhash("a.py", ("1,20", "p"), ("80,95", "p"))`; `file_exhash(("a.py:1,20", "p"), ("b.py:1,20", "p"))`; `(addr, "g", pat, ("p",))`
- reflow: `j` range, re-view, one `g`-flagged `s` inserting `\n` before chosen tokens

### Edit journal

- `EDIT_JOURNAL` dir: `file_exhash`, `cell_exhash`, `%%exhash` and CLI append `<dir>/<author>.jsonl` before writing (`EDIT_AUTHOR` names writer); read via `fastcore.tools.journal()`
"""

from . import exhash, cell_exhash, file_exhash, line_hash, lnhash, lnhashview, lnhashview_cell, lnhashview_cells, lnhashview_file, magic
from . import open_doc, Section, Sections, SearchHit, SearchHits, Link, Links

__all__ = ["line_hash", "lnhash", "lnhashview", "lnhashview_file", "lnhashview_cell", "lnhashview_cells", "exhash", "file_exhash", "cell_exhash", "open_doc", "Section", "Sections", "SearchHit", "SearchHits", "Link", "Links"]

import sys
if 'IPython' in sys.modules:
    from IPython import get_ipython
    if (_ip := get_ipython()): magic.load_ipython_extension(_ip)
