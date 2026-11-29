"""IPython cell magic carrying `a`, `i`, and `c` payload text verbatim so delimiter-hostile payloads need no Python string quoting.

Importing `exhash.skill` or loading `exhash.magic` in IPython registers the `%%exhash` cell magic.
"""
# - order: 3
# - title: IPython cell magic

import shlex
from fastcore.basics import fail_clean
from . import _STDEXCS

__all__ = ["exhash_magic", "load_ipython_extension"]


@fail_clean(*_STDEXCS)
def exhash_magic(
    line:str, # Magic header: `<path> [<cell_id>] <address> <a|i|c>`
    cell:str, # Verbatim payload lines for the command
):
    r"""Apply one `exhash` `a`, `i`, or `c` command with the cell body as its payload.

    Usage: `%%exhash <path> [<cell_id>] <address> <a|i|c>`.

    The header line is shlex-split: quote a path containing spaces (`"My File.md"`) or escape them (`My\ File.md`). IPython expands `{expr}` and `$var` on the header line only, as in `%%exhash {path} {cid} % c`. The payload is the rest of the cell, taken verbatim, with one line for each line of the cell. With `<cell_id>`, edits that notebook cell via `cell_exhash`.

    ```text
    %%exhash f.py 0|AA| a            create f.py
    %%exhash f.py % c                replace the whole file
    %%exhash f.py 12|Py|,15|HD| c    replace lines 12 to 15
    ```
    """
    from . import file_exhash, cell_exhash
    args = shlex.split(line)
    if len(args) not in (3,4): raise ValueError('usage: %%exhash <path> [<cell_id>] <address> <a|i|c>')
    *target, addr, cmd = args
    if cmd not in ('a','i','c'): raise ValueError(f'command must be a, i, or c; got {cmd!r}')
    command = (addr, cmd, cell.removesuffix('\n'))
    return cell_exhash(*target, command) if len(target)==2 else file_exhash(target[0], command)


def load_ipython_extension(ipython):
    "Register `exhash_magic` as the `%%exhash` cell magic on `ipython`."
    ipython.register_magic_function(exhash_magic, 'cell', 'exhash')
