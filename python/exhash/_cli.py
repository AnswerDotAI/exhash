"Console-script entry points for exhash tools."
import re, sys
from pathlib import Path
from fastcore.script import call_parse
from fastcore.meta import delegates
from .outline import open_doc, _parse_md

from .exhash import _needs_stdin, exhash_argv as _exhash_argv, lnhashview as _lnhashview, edit_file_argv as _edit_file_argv, edit_cell_argv as _edit_cell_argv

def _die(msg, code=1):
    print(msg, file=sys.stderr)
    sys.exit(code)

def _edit(edit, commands, *target,
    dry_run:bool=False, # Show changes without writing
    sw:int=4,           # Shift width for < and >
    stdin:bool=False,   # Read document from stdin (file must be '-') and print all lines with hashes
):
    try:
        need = _needs_stdin(commands)
        if stdin:
            if target[0]!='-': _die("with --stdin, file must be '-'", 2)
            if need: _die('commands requiring text blocks (a/i/c) are not supported with --stdin', 2)
            res = _exhash_argv(sys.stdin.read(), commands, sw=sw)
            for h,line in zip(res.hashes, res.lines): print(f"{h}{line}")
        else:
            res = edit(*target, commands, sys.stdin.read() if need else "", sw, not dry_run)
            sys.stdout.write(str(res))
    except (ValueError, KeyError, OSError, OverflowError) as e: _die(str(e), 2)

@call_parse
@delegates(_edit)
def exhash_main(file:str, *commands, **kwargs):
    """\
Verified line-addressed file editor using lnhash addresses.

ADDRESSING
  Commands use lnhash addresses: lineno|hash| where hash is a 2-char Base64url
  content hash. Use `lnhashview file.txt` to get addresses. Single: 12|Py|cmd
  Range: 12|Py|,15|HD|cmd  Last: $cmd  Whole: %cmd  Before line 1: 0|AA|
  Print needs no hashes: 12p  12,15p

COMMANDS
  s/pat/rep/[flags]  Substitute (fancy-regex, with lookaround; flags g, i). y/src/dst/ transliterate.
  d delete   a/i/c append/insert/change (inline text, or one text block read
  from stdin through EOF)   j join   m/t move/copy to dest   >/< indent/dedent
  sort   p print   g/pat/cmd, g!/pat/cmd, v/pat/cmd global
"""
    _edit(_edit_file_argv, commands, file, **kwargs)

@call_parse
@delegates(_edit, but='stdin')
def exhash_cell_main(file:str, cell_id:str, *commands, **kwargs):
    """\
Apply compact exhash commands to one notebook cell. Put the verified address and
operation in one argument, for example '3|7v|s/old/new/' or '3|7v|d'.

Multiline a/i/c text blocks use a command such as '3|7v|c'. The one command
that reads a text block consumes stdin through EOF. Every input line is literal.
"""
    _edit(_edit_cell_argv, commands, file, cell_id, **kwargs)

@call_parse(pos=['start','end'])
def lnhashview_main(file:Path, start:int=None, end:int=None):
    "Print lineno|hash|content for the file, one line or an inclusive range."
    try: text = file.expanduser().read_text(encoding='utf-8')
    except UnicodeDecodeError: _die("error: non-UTF8 file rejected")
    if '\0' in text: _die("error: binary file rejected (NUL byte found)")
    if end is None: end = start
    for line in _lnhashview(text, start, end): print(line)


@call_parse(pos=['start', 'end'])
def lnhashview_cell_main(
    file:str, # Notebook path
    cell_id:str, # Exact/prefixed cell ID, or comma-separated IDs
    start:int=None, # First source line to show
    end:int=None, # Last source line to show
):
    "Show hash-addressed source lines from one or more notebook cells."
    from . import lnhashview_cell, lnhashview_cells
    if end is None: end = start
    cell_ids = [o.strip() for o in cell_id.split(',')]
    if "" in cell_ids: _die("error: cell IDs must be a comma-separated list without empty entries", 2)
    view = lnhashview_cell if len(cell_ids) == 1 else lnhashview_cells
    try: print(view(file, *cell_ids, start=start, end=end))
    except Exception as e: _die(f"error: {e}")


def _open_doc(src):
    if src == '-': return _parse_md(sys.stdin.read())
    return open_doc(src if re.match(r'https?://', src) else Path(src))


@call_parse(pos=['token'])
def open_doc_main(
    src:str, # File path, URL, or - for stdin
    token:str=None, # Verified section token to view
    paths:bool=False, # Show the complete section outline?
    depth:int=None, # Maximum section depth for --paths
    search:str=None, # Show matching source lines using a case-insensitive regex
    links:bool=False, # List links in document order?
    open_link:int=None, # Open a numbered link and show its outline
    nums:bool=False, # Prefix viewed lines with source line numbers?
    lnhashs:bool=False, # Prefix viewed lines with hash-verified addresses?
):
    "Open a document as a navigable, verified section outline."
    modes = paths + (search is not None) + links + (open_link is not None)
    if modes + bool(token) > 1: _die("error: token, --paths, --search, --links, and --open-link are mutually exclusive", 2)
    if depth is not None and not paths: _die("error: --depth requires --paths", 2)
    if modes and (nums or lnhashs): _die("error: --nums and --lnhashs apply only to document or token views", 2)
    try:
        d = _open_doc(src)
        if token: res = d.view(token, nums=nums, lnhashs=lnhashs)
        elif nums or lnhashs: res = d.view(nums=nums, lnhashs=lnhashs)
        elif paths: res = d.paths(depth)
        elif search is not None: res = d.search(search)
        elif links: res = d.links()
        elif open_link is not None: res = d.open(open_link)
        else: res = d
    except Exception as e: _die(f"error: {e}")
    print(res)
