"Console-script entry points for exhash tools."
import re, sys
from pathlib import Path
from fastcore.script import call_parse

from .exhash import _needs_stdin, exhash_argv as _exhash_argv, lnhashview as _lnhashview, edit_file_argv as _edit_file_argv, edit_cell_argv as _edit_cell_argv

EXHASH_USAGE = """\
Usage: exhash [-h] [--dry-run] [--stdin] [--sw N] <file|-> [commands...]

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

OPTIONS
  --dry-run  Show changes on stdout without writing
  --sw N     Shift width for < and > (default 4)
  --stdin    Read input from stdin (file must be '-'); outputs full file in lnhash
             format. Text blocks (a/i/c) are not supported in this mode.
  -h, --help Show this help
"""

LNHASHVIEW_USAGE = ("Usage: lnhashview <file> [start_line [end_line]]\n\n"
    "Prints lines as: <lineno>|<hash>|<content>; start_line/end_line are 1-based inclusive.")

EXHASH_CELL_USAGE = """\
Usage: exhash-cell [-h] [--dry-run] [--sw N] <notebook> <cell-id> [commands...]

Apply compact exhash commands to one notebook cell. Put the verified address and
operation in one argument, for example '3|7v|s/old/new/' or '3|7v|d'.

Multiline a/i/c text blocks use a command such as '3|7v|c'. The one command
that reads a text block consumes stdin through EOF. Every input line is literal.
"""


def _die(msg, code=1):
    print(msg, file=sys.stderr)
    sys.exit(code)

def _read_text_or_die(path):
    data = Path(path).expanduser().read_bytes()
    if b"\0" in data: _die("error: binary file rejected (NUL byte found)")
    try: return data.decode("utf-8")
    except UnicodeDecodeError: _die("error: non-UTF8 file rejected")

def _edit(argv, cell):
    usage = EXHASH_CELL_USAGE if cell else EXHASH_USAGE
    args = list(sys.argv[1:] if argv is None else argv)
    dry_run = stdin_mode = False
    sw = 4
    while args and args[0].startswith('-') and args[0]!='-':
        flag = args.pop(0)
        if flag=='--dry-run': dry_run = True
        elif flag=='--stdin' and not cell: stdin_mode = True
        elif flag=='--sw':
            if not args: _die("error: --sw requires an integer argument", 2)
            value = args.pop(0)
            try: sw = int(value)
            except ValueError: _die(f"error: invalid --sw value {value!r}", 2)
        elif flag in ('-h', '--help'): return print(usage, file=sys.stderr)
        else: _die(f"error: unknown flag {flag}\n{usage}", 2)

    n = 2 if cell else 1
    if len(args)<n: _die(usage, 2)
    target,cmds = args[:n],args[n:]
    try:
        need = _needs_stdin(cmds)
        if stdin_mode:
            if target[0]!='-': _die(f"error: with --stdin, file must be '-' (got '{target[0]}')", 2)
            if need: _die("error: commands requiring text blocks (a/i/c) are not supported with --stdin", 2)
            res = _exhash_argv(sys.stdin.read(), cmds, "", sw)
            for h,line in zip(res.hashes, res.lines): print(f"{h}{line}")
        else:
            edit = _edit_cell_argv if cell else _edit_file_argv
            res = edit(*target, cmds, sys.stdin.read() if need else "", sw, not dry_run)
            sys.stdout.write(str(res))
    except (ValueError, KeyError, OSError, OverflowError) as e: _die(f"error: {e}", 2)

def exhash_main(argv=None): return _edit(argv, False)


def lnhashview_main(argv=None):
    "Entry point for the `lnhashview` console script."
    argv = list(sys.argv[1:] if argv is None else argv)
    if not argv or len(argv) > 3: _die(LNHASHVIEW_USAGE, 2)
    file = argv[0]
    def _int(v, name):
        try: return int(v)
        except ValueError: _die(f"error: {name} must be an integer", 2)
    start = _int(argv[1], "start_line") if len(argv) > 1 else None
    end = _int(argv[2], "end_line") if len(argv) > 2 else None
    text = _read_text_or_die(file)
    if start is not None and end is None: end = start  # single arg shows just that line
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
    if start is not None and end is None: end = start
    cell_ids = [o.strip() for o in cell_id.split(',')]
    if any(not o for o in cell_ids): _die("error: cell IDs must be a comma-separated list without empty entries", 2)
    try:
        res = lnhashview_cell(file, cell_ids[0], start, end) if len(cell_ids) == 1 else lnhashview_cells(file, *cell_ids, start=start, end=end)
        print(res)
    except Exception as e: _die(f"error: {e}")


def exhash_cell_main(argv=None): return _edit(argv, True)


def _open_doc(src):
    from . import open_doc
    if src == '-': return open_doc(sys.stdin.read())
    if re.match(r'https?://', src): return open_doc(src)
    return open_doc(fname=src)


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
    modes = bool(token) + paths + (search is not None) + links + (open_link is not None)
    if modes > 1: _die("error: token, --paths, --search, --links, and --open-link are mutually exclusive", 2)
    if depth is not None and not paths: _die("error: --depth requires --paths", 2)
    if (nums or lnhashs) and (paths or search is not None or links or open_link is not None):
        _die("error: --nums and --lnhashs apply only to document or token views", 2)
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
