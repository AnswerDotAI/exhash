r"""Hierarchical document outlines: `Section` trees with verified `addr.|lnhash` addresses, links by number, and `open_doc`.

`open_doc` parses Markdown files, source code files (via tree-sitter), notebooks, directories, URLs, or raw text into a `Section` tree. Each section carries a verified address token (`addr.|start_lnhash,end_lnhash`) accepted by both `view` and `file_exhash`. Invalid or stale tokens raise `ValueError`, missing or ambiguous `find` headings raise `KeyError`, and out-of-range link numbers raise `IndexError`.

```{python}
d = open_doc("# Intro\n\nHello\n\n## Next\n\nWorld\n")
assert d.find("Next").title == "Next"
```
"""
# - order: 2
# - title: Document outlines

from __future__ import annotations

import json, re
from collections import Counter, defaultdict
from bisect import bisect_right
from functools import cached_property
from pathlib import Path
from urllib.parse import quote, unquote, urldefrag, urljoin
from warnings import warn
from fastcore.basics import store_attr, humanize, PrettyString, groupby
from fastcore.nbio import dir_tag
from fastcore.xtras import md_blocks
from .exhash import md_scan as _md_scan, code_scan as _code_scan
from .exhash import lnhash as _lnhash, line_hash as _line_hash
from . import MAXLEN, _Verbatim

__all__ = ['open_doc', 'Section', 'Sections', 'SearchHit', 'SearchHits', 'Link', 'Links']


def _preview(text, maxlen=MAXLEN):
    text = re.sub(r'\n(?:\s*\n)*', '¶', text.strip())
    return text if len(text) <= maxlen else text[:maxlen-1] + '…'


def _row(prefix, preview, width=MAXLEN):
    budget = width - len(prefix) - 1
    if budget < 2: return prefix
    if len(preview) > budget: preview = preview[:budget-1] + '…'
    return f'{prefix} {preview}' if preview else prefix


def open_doc(
    src:str|Path|dict=None, # `Path`: a file or directory to read (expands `~`); `https?://` str: a URL to fetch; any other str (or notebook dict): the text itself
    rm_fenced=True, # Ignore headings inside fenced code blocks?
    fname:str=None, # File or directory name to open (expands `~`), as an alternative to passing a `Path` as `src`
    lang:str=None, # Optional file extension or language for in-memory text (e.g. `'py'`, `'rs'`, `'js'`, `'zig'`, `'swift'`, `'ipynb'`)
):
    """Open a file, directory, URL, or text as a `Section` tree for hierarchical reading and verified edit addresses.

    Always open a file with `open_doc` before you read or search it, and always first display the result bare to see its outline: the bare object as the cell's last expression, with no `paths()`, slicing or `print`. Then read the sections you need with one `view` call, passing the section number and first line address that start each listing row, as in `d.view('1.2.|12|Py|', '1.4.|30|Xk|')`. Index into a large section, as in `d[1][3]`, to see its own outline. `d.search(pat)` finds a pattern within the file and gives the section token of each hit. Use `rg` for searches across files.

    Pass a file or directory with `fname=` or a `Path` as `src` (retained for `refresh()` and edits), a URL as an `https?://` string, or held text as any other string (with optional `lang=` for code or notebooks). Trees use Markdown headings, tree-sitter definitions for code files (py/js/ts/tsx/rs/zig/swift), notebook heading cells, or (for directories) a `.gitignore`-aware subdirectory index whose numbered links open each file with `d.open(n)`.

    Listing rows are `token title [size] preview`; code previews start with the definition/signature instead of a title. Newlines display as ¶ and links as `[text][n]`.

    A listing token joins a dotted section address (root `.`, trailing dot otherwise) to the addresses of the section's first and last lines, as in `1.2.|12|Py|,45|HD|`. `at()` and `view()` need only its first part, `1.2.|12|Py|`, and fail if that line's hash is stale. A bare dotted address fails too. The whole token is an exhash range for editing the section. `find(title)` finds a section by title, and `paths(depth)` lists sections down to a depth. Use `links(pat)` to list links and `open(n)` to open one by number. Opened links record `base` (overridden by a preamble `Base URL:` line, normalized with a trailing `/`); non-Markdown targets become leaves with text in `.src`.

    `view()` renders links as `[text][n]`; `.src` is raw text. `view(*tokens)` puts each section under a `# token` header. `nums=True` or `lnhashs=True` shows stored lines with line numbers or hash addresses. Notebook tokens contain heading cell IDs (`1.2.|ab12cd34|86|`); hashed views use `cellid:lineno|hash|` for cell edits.

    For llms.txt: `toc = open_doc(url)` → `toc.links(topic)` → `page = toc.open(n)` → display `page`. Read `page.view()` when small; otherwise use `page.search(topic)` and `page.view(*tokens)`.
    """
    if fname: src = Path(fname)
    if isinstance(src, Path):
        path = src.expanduser()
        if path.is_dir(): return _parse_dir(path)
        if path.suffix == '.ipynb': return _parse_nb(path)
        lg = _resolve_lang(path.suffix)
        text = path.read_text()
        if text.startswith('# AUTOGENERATED!'):
            warn('WARNING, auto-generated incomplete artifact viewed; view the ipynb instead', stacklevel=2)
        res = _build(text, _code_scan(text, lg), cls=_CodeSection) if lg else _parse_md(text, rm_fenced, base=path)
        res.path = path
        return res
    if isinstance(src, str) and re.match(r'https?://', src):
        import httpx2
        r = httpx2.get(src, follow_redirects=True)
        r.raise_for_status()
        return _parse_md(r.text, rm_fenced, base=src)
    if isinstance(src, dict) or (lang and lang.lstrip('.').lower() == 'ipynb'): return _parse_nb(src)
    if lang and (lg := _resolve_lang(lang)): return _build(src, _code_scan(src, lg), cls=_CodeSection)
    return _parse_md(src, rm_fenced)


def _lines(src):
    # Match Rust str::lines: Unicode separators are line content, not line breaks.
    return src.replace('\r\n','\n').removesuffix('\n').split('\n') if src else []

class Section(_Verbatim, dict):
    "One document section: numbered child sections, source span, and a verified address"
    title,addr,show_title = '','',True
    def __init__(self, src:str="", start_line:int=1):
        super().__init__()
        self.src,self.start_line = src,start_line
        self.root,self._links = self,()
        self._lines = _lines(src)

    @property
    def end_line(self):
        "Document-absolute 1-based line number of this section's last line."
        return self.start_line + len(self._lines) - 1

    @property
    def token(self):
        "The verified address `addr.|start_lnhash,end_lnhash`, as shown in listings; the root's is `.|...`"
        lines = self._lines or ['']
        return f'{self.addr}.|{_lnhash(self.start_line, lines[0])},{_lnhash(self.end_line, lines[-1])}'

    @cached_property
    def _rendered(self):
        if not self.root._links: return self._lines
        links = self.root._by_line
        return [_numbered(line, links[i]) if i in links else line for i,line in enumerate(self._lines,self.start_line)]

    @property
    def text(self):
        "Section Markdown, with each parsed inline link rendered as `[text][n]`."
        return '\n'.join(self._rendered) if self.root._links else self.src

    def preview(self, maxlen:int=MAXLEN)->str:
        "This section's own body before any subsection, one ¶-joined truncated line; the heading line is omitted where the listing row already shows the title"
        head = 1 if self.title and self.show_title else 0
        end = min((c.start_line for c in self.values()), default=self.end_line+1) - self.start_line
        return _preview('\n'.join(self._rendered[head:end]), maxlen)

    def _walk(self):
        for node in self.values():
            yield node
            yield from node._walk()

    def paths(self,
        depth=None, # Deepest address depth to include; None for all
    ):
        "Outline of every section as address-token rows; each row is the live node"
        ns = self._walk()
        if depth: ns = (n for n in ns if n.addr.count('.') < depth)
        return Sections(ns)

    def at(self, token:str)->Section:
        "The section at a verified address: a listing token, or only its section number and first line address, such as `1.2.|12|Py|` (the root's addr is `.`)"
        addr,_,rest = token.partition('|')
        if not addr.endswith('.') or not rest:
            raise ValueError(f"Section addresses come from the listing - copy the token, e.g. '1.2.|12|Py|' (got {token!r})")
        node = self.root
        try:
            for k in addr[:-1].split('.') if addr != '.' else []: node = node[int(k)]
        except (KeyError, ValueError): raise ValueError(f'No section at {addr!r} - re-view and copy a fresh token') from None
        node._verify(addr, rest)
        return node

    def _verify(self, addr, rest):
        "Check an address payload against this section's current heading line; raise if stale"
        m = re.fullmatch(r'(\d+)\|([A-Za-z0-9_-]{2})\|.*', rest)
        if not m: raise ValueError(f"Section addresses come from the listing - copy the token, e.g. '1.2.|12|Py|' (got {addr}|{rest})")
        lineno,h = int(m[1]),m[2]
        head = self._lines[0] if self.src else ''
        if lineno != self.start_line or h != _line_hash(head):
            raise ValueError(f'Stale address for section {addr}: expected {_lnhash(self.start_line, head)}, got {lineno}|{h}| - re-view and copy a fresh token')

    def find(self, title:str)->Section:
        "The unique section titled `title`; raises if absent or ambiguous"
        ms = [n for n in self._walk() if n.title == title]
        if len(ms) != 1: raise KeyError(f'Expected one heading named {title!r}, found {len(ms)}: {[n.addr for n in ms]}')
        return ms[0]

    def search(self, pat):
        """Return `SearchHits` matching case-insensitive regex `pat` (falling back to literal match if invalid), one `SearchHit` per matching source line in source order.

        Each hit exposes `section` (the containing live section), `address` (the matching line's verified address), and `preview`. Rows are `section-token line-address preview`, capped at 180 characters. The preview starts at the matching line and continues across newlines as ¶, up to the section's end; links display as `[text][n]`. Matching uses raw source, and multiple regex matches on one line still produce only one hit.

        Section tokens repeat for hits in the same section: copy the token to `view()` to read that section, or use the line address to edit the hit. Notebook line addresses are `cellid:lineno|hash|`. Slicing the results preserves their display format.
        """
        try: r = re.compile(pat, re.IGNORECASE)
        except re.error: r = re.compile(re.escape(pat), re.IGNORECASE)
        owners = [self]*len(self._lines)
        for node in self._walk():
            start = node.start_line-self.start_line
            owners[start:start+len(node._lines)] = [node]*len(node._lines)
        hits = SearchHits()
        for i,line in enumerate(self._lines):
            if not r.search(line): continue
            ln = self.start_line+i
            own = owners[i]
            preview = _preview('\n'.join(self._rendered[i:own.end_line-self.start_line+1]))
            hits.append(SearchHit(own, self._line_address(ln, line), preview))
        return hits

    def _line_address(self, lineno, line): return _lnhash(lineno, line)

    def links(self, pat=''):
        "This section's `Link` rows, numbered document-wide, filtered by case-insensitive regex `pat` over text, target, and tail."
        ls = [l for l in self.root._links if self.start_line <= l.line <= self.end_line]
        if pat:
            r = re.compile(pat, re.IGNORECASE)
            ls = [l for l in ls if r.search(l.txt) or r.search(l.url) or r.search(l.tail)]
        return Links(ls)

    def open(self, n):
        "The document behind link `n`: fetched or read, parsed, with `base` recorded"
        ls = self.root._links
        if not 1 <= n <= len(ls): raise IndexError(f'Link {n} is not in 1..{len(ls)}')
        url = ls[n-1].url
        base = getattr(self.root, 'base', None)
        if not re.match(r'https?://', url):
            if base is None: raise ValueError(f'{url!r} is relative and this document has no `base`')
            if isinstance(base, Path):
                path = unquote(urldefrag(url).url)
                return open_doc((base if base.is_dir() else base.parent)/path if path else base)
            url = urljoin(str(base), url)
        return open_doc(url)

    def refresh(self):
        "Fresh tree re-read from `path` (file-backed roots only)"
        return open_doc(self.root.path)

    def view(self, *tokens, # Section addresses from a listing, such as `1.2.|12|Py|` (see `at`); none: this section
        nums=False, # Prefix stored lines with document-absolute line numbers, `lineno: ` (`cellid:lineno: ` in notebooks)
        lnhashs=False # Prefix `lineno|hash|` exhash addresses instead (`cellid:lineno|hash|` in notebooks); wins over `nums`
    ):
        "Rendered text, links as `[text][n]`; `nums`/`lnhashs` instead show stored lines with edit-ready addresses; `tokens` views those sections, each under a `# token` header when more than one"
        if tokens: return _SectionViews([self.at(t) for t in tokens], tokens, nums, lnhashs)
        if nums or lnhashs: return PrettyString(self._addressed(lnhashs))
        return PrettyString(self.text)

    def _addressed(self, lnhashs):
        "Stored lines prefixed with `lineno: ` addresses, or `lineno|hash|` when `lnhashs`"
        lines = self._lines
        if lnhashs: return '\n'.join(_lnhash(self.start_line+i, l)+l for i,l in enumerate(lines))
        return '\n'.join(f'{self.start_line+i}: {l}' for i,l in enumerate(lines))

    def __repr__(self):
        "Own row, then the sections below down to the second level that holds more than one section, as an orientation view"
        seg = lambda a: a.count('.')+1 if a else 0
        base,nodes = seg(self.addr),list(self._walk())
        sizes = Counter(seg(n.addr)-base for n in nodes)
        depth,counted = 0,0
        for depth in sorted(sizes):
            counted += sizes[depth] > 1
            if counted == 2: break
        return repr(Sections([self, *(n for n in nodes if seg(n.addr)-base <= depth)]))



"## Result types"

class Sections(_Verbatim, list):
    "Sections listed as fixed-width `token title [size] preview` rows; each row is the live node. Code rows show the def line instead of a title"
    def __init__(self, items:list=None, width:int=MAXLEN):
        super().__init__(items or [])
        self.width = width
    def __getitem__(self, k):
        if isinstance(k, slice): return Sections(list.__getitem__(self, k), self.width)
        return list.__getitem__(self, k)
    def _row(self, n):
        parts = [n.token, n.title if n.show_title else '', f'[{humanize(len(n.src))}]']
        pre = ' '.join(x for x in parts if x)
        return _row(pre, n.preview(self.width), self.width)
    def __repr__(self): return '\n'.join(self._row(n) for n in self)


class SearchHit:
    "One matching source line: its containing `section`, verified line `address`, and ¶-joined continuation `preview`"
    def __init__(self, section:Section, address:str, preview:str): store_attr()
    def __repr__(self): return _row(f'{self.section.token} {self.address}', self.preview)


class SearchHits(_Verbatim, list):
    "Search hits in source order, displayed as `section-token line-address preview` rows within 180 characters"
    def __getitem__(self, k):
        res = list.__getitem__(self, k)
        return SearchHits(res) if isinstance(k, slice) else res
    def __repr__(self): return '\n'.join(map(repr, self))

class Link:
    "One inline link, numbered in document reading order"
    def __init__(self,
        n,    # 1-based number, in document reading order
        txt,  # The link text
        url,  # The link target (never shown by `__repr__`; the number stands for it)
        tail, # The rest of the link's line, as context - an llms.txt entry's description
        line, # Document-absolute 1-based line number
    ): store_attr()
    def __repr__(self): return f'[{self.n}] {self.txt}' + (f': {self.tail}' if self.tail else '')


class Links(_Verbatim, list):
    "A list of `Link` rows, displayed one per line"
    def __repr__(self): return '\n'.join(map(repr, self))


class _CodeSection(Section):
    "A code definition: its first line is the signature, so previews keep it and listing rows show it in place of a title"
    show_title = False


class _SectionViews(_Verbatim, list):
    "Live sections from `view(*tokens)`, displayed as each section's view, under `# token` headers when more than one"
    def __init__(self, secs, tokens, nums=False, lnhashs=False):
        super().__init__(secs)
        self.tokens,self.nums,self.lnhashs = tokens,nums,lnhashs
    def __repr__(self):
        bodies = [s.view(nums=self.nums, lnhashs=self.lnhashs) for s in self]
        if len(self) == 1: return bodies[0]
        return '\n\n'.join(f'# {t}\n{b}' for t,b in zip(self.tokens, bodies))

_LINK_RE = re.compile(r'(?<!\!)\[([^\]]*)\]\(([^)\s]+)\)')


def _numbered(line, links):
    "Render `line`'s inline links as `[text][n]` using its `Link` rows, in order"
    it = iter(links)
    return _LINK_RE.sub(lambda m: f'[{m[1]}][{next(it).n}]', line)

_LANGS = dict(py='python', js='javascript', mjs='javascript', cjs='javascript', ts='typescript', tsx='tsx', rs='rust', zig='zig', swift='swift')

def _build(text, rows, links=(), base=None, cls=None):
    "Build a `Section` tree from preorder `(level, title, start_line, end_line)` rows"
    cls = cls or Section
    root = cls(text)
    root.base,root.path = base,None
    root._links = [Link(*l) for l in links]
    root._by_line = groupby(root._links, lambda l:l.line)
    stack = [(0,root)]
    for level,title,start,end in rows:
        while stack[-1][0] >= level: stack.pop()
        parent = stack[-1][1]
        k = len(parent)+1
        parent[k] = node = cls('\n'.join(root._lines[start-1:end]), start)
        node.root,node.title = root,title
        node.addr = f'{parent.addr}.{k}' if parent.addr else str(k)
        stack.append((level,node))
    return root

_BASE_URL_RE = re.compile(r'(?i)^Base URL:\s*(https?://\S+)\s*$')

def _base_url(text):
    "Declared `Base URL:` in the preamble before the first `## ` heading (outside fences), normalized with a trailing `/`"
    for blk in md_blocks(text):
        if blk.kind == 'fence': continue
        for line in blk.lines:
            if re.match(r'^##\s+', line): return None
            if m := _BASE_URL_RE.match(line): return m.group(1).rstrip('/') + '/'
    return None

def _parse_md(text, rm_fenced=True, base=None):
    "Build a `Section` tree from Markdown using the Rust scan"
    headings,links = _md_scan(text, rm_fenced)
    return _build(text, headings, links, _base_url(text) or base)


def _parse_dir(path):
    "Build a Markdown directory-index `Section` tree for `path` via `rgapi.fd`."
    from rgapi import fd
    root = path.resolve()
    by_dir = defaultdict(list)
    for p in fd(root=root):
        rel = p.relative_to(root)
        try: sz = humanize(p.stat().st_size)
        except OSError: sz = ''
        by_dir[rel.parent.parts].append((rel, sz))
    dirs = set(by_dir)
    for parts in list(dirs):
        for i in range(1, min(len(parts), 5)): dirs.add(parts[:i])
    title = (path.name if path.name not in ('', '.', '..') else root.name) or str(root)
    lines = [f'# {title}']
    def _emit(items):
        items = sorted(items, key=lambda o: (0 if o[0].name.lower().startswith('readme') else 1, o[0].name.lower()))
        if items: lines.append('')
        for rel,sz in items:
            p = rel.as_posix()
            lines.append(f'- [{p}]({quote(p, safe="/")})' + (f': {sz}' if sz else ''))
    _emit(by_dir.get((), ()))
    for parts in sorted(d for d in dirs if d):
        lv = min(len(parts) + 1, 6)
        hdr = '/'.join(parts[4:]) if len(parts) > 5 else parts[-1]
        lines.extend(['', f"{'#' * lv} {hdr}"])
        _emit(by_dir.get(parts, ()))
    res = _parse_md('\n'.join(lines) + '\n', rm_fenced=False, base=path)
    res.path = path
    return res


class _NbSection(Section):
    "A notebook section: md-cell headings over cells; `cells` holds `(cell_id, cell_type, source, tag)` rows"
    cell_id,cells = '',()

    @property
    def token(self):
        "The verified address `addr.|headingcellid|headinghash|`, as shown in listings"
        lines = self._lines or ['']
        return f'{self.addr}.|{self.cell_id}|{_line_hash(lines[0])}|'

    def _verify(self, addr, rest):
        if f'{addr}|{rest}' != self.token:
            raise ValueError(f'Stale address for section {addr}: expected {self.token} - re-view and copy a fresh token')

    def _addressed(self, lnhashs):
        def addressed(cid, _, src, tag):
            yield f'# cell {cid} {tag}' if tag else f'# cell {cid}'
            for i,line in enumerate(_lines(src), 1):
                addr = _lnhash(i,line) if lnhashs else f'{i}: '
                yield f'{cid}:{addr}{line}'
        return '\n'.join(row for cell in self.cells for row in addressed(*cell))

    def _line_address(self, lineno, line):
        starts = self.root._starts
        i = bisect_right(starts, lineno)-1
        return f'{self.root.cells[i][0]}:{_lnhash(lineno-starts[i]+1, line)}'


def _parse_nb(src):
    "Build an outline with virtual file lines mapped back to their cells."
    path = src.expanduser() if isinstance(src, Path) else None
    if path: src = path.read_text()
    nb = json.loads(src) if isinstance(src, str) else src
    cells,starts,lines,heads,links = [],[],[],[],[]
    for c in nb['cells']:
        cid,ctype = c.get('id',''),c['cell_type']
        text = c['source'] if isinstance(c['source'], str) else ''.join(c['source'])
        text = text.replace('\r\n', '\n').rstrip('\n')
        cells.append((cid, ctype, text, dir_tag(c.get('metadata'))))
        offset = len(lines)
        starts.append(offset+1)
        lines.extend(text.split('\n'))
        if ctype != 'markdown': continue
        hs,ls = _md_scan(text, True)
        heads.extend((lv,title,offset+s) for lv,title,s,_ in hs)
        for _,txt,url,tail,n in ls: links.append((len(links)+1, txt, url, tail, offset+n))
    rows = []
    for i,(lv,title,start) in enumerate(heads):
        end = next((heads[j][2]-1 for j in range(i+1,len(heads)) if heads[j][0]<=lv), len(lines))
        while end > start and not lines[end-1].strip(): end -= 1
        rows.append((lv, title, start, end))
    root = _build('\n'.join(lines), rows, links, base=path, cls=_NbSection)
    root.path,root.cells,root._starts = path,cells,starts
    if cells: root.cell_id = cells[0][0]
    for node in root._walk():
        node.cells = cells[bisect_right(starts,node.start_line)-1:bisect_right(starts,node.end_line)]
        node.cell_id = node.cells[0][0]
    return root


def _resolve_lang(ext):
    k = ext.lstrip('.').lower()
    return _LANGS.get(k, k if k in _LANGS.values() else None)
