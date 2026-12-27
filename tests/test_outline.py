import pytest, re

from exhash import open_doc, lnhash, line_hash, file_exhash

SAMPLE = '''# Hooks

Shared hook behavior.

## Common input fields

Every hook receives `session_id`.

## Hooks

### SessionStart

Runs at thread start.

```python
# This is code, not a heading
```

### PostCompact

Runs after compaction.
'''


def test_outline_structure():
    d = open_doc(SAMPLE)
    assert [f'{n.addr} {n.title}' for n in d.paths()] == [
        '1 Hooks', '1.1 Common input fields', '1.2 Hooks',
        '1.2.1 SessionStart', '1.2.2 PostCompact']
    assert d[1][2][1].title == 'SessionStart'
    assert d.find('PostCompact').addr == '1.2.2'
    with pytest.raises(KeyError, match='found 2'): d.find('Hooks')
    sec = d.find('SessionStart')
    assert sec.text == '''### SessionStart

Runs at thread start.

```python
# This is code, not a heading
```'''
    leaf = open_doc('just prose\nno headings here')
    assert not len(leaf) and 'prose' in leaf.text


def test_addresses():
    d = open_doc(SAMPLE)
    sec = d.find('PostCompact')
    first = lnhash(sec.start_line, '### PostCompact')
    assert sec.token.startswith(f'{sec.addr}.|{first}')
    assert d.at(sec.token) is sec                      # full range token
    assert d.at(f'{sec.addr}.|{first}') is sec         # nav form: addr + first lnhash
    assert d.at(d.token) is d                          # the root is ordinary: addr `.`
    with pytest.raises(ValueError, match='listing'): d.at('1.2.2')    # bare addr refused, error teaches
    with pytest.raises(ValueError, match='listing'): d.at('1.2.2.')   # dot but no hash: same refusal
    bad = f'{sec.addr}.|{sec.start_line}|7v|'
    with pytest.raises(ValueError): d.at(bad)          # wrong hash fails loudly
    with pytest.raises(ValueError): d.at(f'9.9.|{first}')


def test_repr_rows():
    d = open_doc(SAMPLE)
    rows = repr(d).splitlines()
    assert rows[0].startswith('.|1|')                  # root row: ordinary token, whole-doc range
    assert [x.split('|')[0] for x in rows] == ['.', '1.', '1.1.', '1.2.', '1.2.1.', '1.2.2.']  # the lone H1 doesn't count as a level
    r = re.compile(r"^(\d+(?:\.\d+)*\.\|\d+\|[A-Za-z0-9_-]{2}\|,\d+\|[A-Za-z0-9_-]{2}\|) (.+) \[\d+[.\w]*\](?: (.*))?$")
    sub = repr(d[1][2]).splitlines()
    m = r.match([x for x in sub if x.startswith('1.2.2.|')][0])
    assert m and m[2] == 'PostCompact'
    assert m[3].startswith('Runs after compaction')
    session = [x for x in sub if x.startswith('1.2.1.|')][0]
    assert '¶' in session                              # multi-line own body joined with pilcrow
    hooks = [x for x in rows if x.startswith('1.2.|')][0]
    assert hooks.endswith(']')                         # bodyless container section: no preview


def test_preview_truncation():
    body = '\n\n'.join(f'para {i} words here' for i in range(30))
    d = open_doc(f'# T\n\n{body}\n')
    row = repr(d).splitlines()[1]
    assert 'para 0 words here¶para 1' in row and row.endswith('…')
    assert len(row) == 180                             # fixed row width when the body suffices


def test_search():
    d = open_doc(SAMPLE)
    hits = d.search('runs')
    assert [h.section.title for h in hits] == ['SessionStart', 'PostCompact']
    assert list(d.search('(unbalanced')) == []         # invalid regex: no raise, literal, no hits
    d2 = open_doc(LINKS_MD)
    assert len(d2.search('(install')) == 1             # invalid regex falls back to literal matching
    doc = open_doc("a\u2028b\n# Exact\nhit")
    assert doc.search('hit')[0].address == lnhash(3, 'hit')


def test_search_hits_and_continuation():
    d = open_doc('# Outer\nbefore\nhit hit\nhit again\ncontinued\n' + 'x'*200 + '\n## Inner\nhit\n# Next\nhit')
    hits = d.search('HIT')
    assert [h.section for h in hits] == [d[1], d[1], d[1][1], d[2]]
    assert hits[0].address == lnhash(3, 'hit hit') and hits[1].address == lnhash(4, 'hit again')
    rows = repr(hits).splitlines()
    assert rows[0].startswith(f'{d[1].token} {hits[0].address} hit hit¶hit again¶continued¶')
    assert len(rows[0]) == 180 and rows[0].endswith('…')
    assert [h.preview for h in hits[2:]] == ['hit', 'hit']  # no continuation into the next section
    assert repr(hits[:2]) == '\n'.join(rows[:2])
    assert repr(d[1].search('hit')) == '\n'.join(rows[:3])
    assert all(d.at(row.split()[0]) is h.section for row,h in zip(rows, hits))


LINKS_MD = '''# Guide

Start with the [install](install.md): five minutes.

## Reference

- [API](https://example.com/api.md): every function
- ![logo](logo.png)

```
[fenced](ignored.md)
```
'''


def test_links():
    d = open_doc(LINKS_MD)
    ls = d.links()
    assert [(l.n, l.txt) for l in ls] == [(1, 'install'), (2, 'API')]
    assert ls[1].tail == 'every function'
    assert '[install][1]' in d.text and '[API][2]' in d.text
    row = [x for x in repr(d).splitlines() if x.startswith('1.|')][0]
    assert '[install][1]' in row and 'install.md' not in row   # previews render links numbered, never URLs
    assert repr(d).splitlines()[0].startswith('.|1|')         # root row: ordinary, addressable, range-editable
    assert '[install][1]' in d.search('five minutes')[0].preview
    assert '[install][1]' in d.search('Guide')[0].preview   # links on continuation lines are numbered too
    assert '![logo](logo.png)' in d.text               # images untouched
    assert '[fenced](ignored.md)' in d.text            # fenced content untouched
    assert d.view() == d.text and '[install][1]' in d.view()   # plain view: reading mode, links numbered
    assert repr(d.view()) == str(d.view())              # displays unescaped, ready to read bare
    assert d.view(lnhashs=True).splitlines()[2].endswith('Start with the [install](install.md): five minutes.')  # address modes: stored lines
    assert open_doc('Café — [a](a.md) and [b](b.md)').text == 'Café — [a][1] and [b][2]'
    assert open_doc('See [hello\nworld](https://example.com) and [ok](ok.md)').text == 'See [hello\nworld](https://example.com) and [ok][1]'
    div = open_doc('::: note\n## DivH\n:::\n::: {.callout-note}\n## CallH\n:::\n> # QuoteH\n- # ListH\n')
    assert [n.title for n in div.paths()] == ['DivH', 'CallH']
    r_doc = open_doc('line1\r# H2\r[a](a.md)')
    assert r_doc[1].title == 'H2' and r_doc.links()[0].txt == 'a'
    fd = open_doc('> ```md\n> # QuoteH\n> [q](q.md)\n> ```\n\n   ```md\n    # IndH\n    [i](i.md)\n   ```\n\n```md\n---\nkey: [fm](fm.md)\n---\n# After\n```\n', rm_fenced=False)
    assert [n.title for n in fd.paths()] == ['IndH', 'After']
    assert [l.txt for l in fd.links()] == ['q', 'i', 'fm']
    assert '> [q][1]' in fd.text and '    [i][2]' in fd.text


def test_view_tokens():
    d = open_doc(LINKS_MD)
    ref = d.find('Reference')
    vs = d.view(d.token, ref.token)
    assert vs[0] is d and vs[1] is ref                  # elements are the live verified sections
    r = repr(vs)
    assert f'# {d.token}' in r and f'# {ref.token}' in r  # >1 tokens: each body under its `# token` header
    assert '[API][2]' in r                              # plain mode renders links
    one = repr(d.view(ref.token))
    assert f'# {ref.token}' not in one and one.startswith('## Reference')  # single token: bare body, no header
    lv = repr(d.view(ref.token, lnhashs=True))
    assert lnhash(ref.start_line, '## Reference') + '## Reference' in lv   # address mode applies per section
    with pytest.raises(ValueError): d.view(ref.token, '2.')   # bare dotted addr: at()'s grammar, at()'s error
    assert [l.n for l in d.links('api')] == [2]
    assert not hasattr(d, 'follow')                    # follow is gone: open(n).src replaces it


def test_file_backed(tmp_path):
    p = tmp_path/'doc.md'
    p.write_text(LINKS_MD.replace('install.md', 'install.md#install') + '\n[local](#reference)')
    (tmp_path/'install.md').write_text('# Install\n\nRun the thing.\n')
    d = open_doc(p)
    assert d.path == p
    assert open_doc(fname=str(p)).path == p
    assert open_doc(p, rm_fenced=False).refresh().links('fenced')
    sec = d.find('Reference')
    v = sec.view(lnhashs=True).splitlines()
    assert v[0] == lnhash(sec.start_line, '## Reference') + '## Reference'
    inst = d.open(1)
    assert inst.title == '' and inst.find('Install').addr == '1'
    assert d.open(3).path == p
    tok = d.find('Reference').token
    file_exhash(str(p), (tok.split('|', 1)[1], 'd'))   # delete the section via its own row range
    with pytest.raises(ValueError): d.refresh().at(tok)  # stale token fails loudly after refresh


PY_SRC = '''import os

def top(a, b):
    "doc"
    return a + b

@decorator
class Big:
    x = 1
    def method(self):
        def inner(): pass
        return 2

def tail(): pass
'''

RS_SRC = '''use std::fmt;

pub fn free(
    value: i32,
) -> i32 { value }

pub struct Point { x: i32 }

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { write!(f, "p") }
}

mod inner {
    pub fn helper() {}
}
'''

JS_SRC = '''import x from "y";

export function greet(name) { return `hi ${name}`; }

const shout = (s) => s.toUpperCase();

class Runner {
  run() { return 1; }
}
'''

ZIG_SRC = '''const std = @import("std");

pub fn add(a: i32, b: i32) i32 {
    return a + b;
}

test "add works" {
    try std.testing.expect(add(1, 2) == 3);
}
'''


def test_code_outlines():
    d = open_doc(PY_SRC, lang='py')
    assert [f'{n.addr} {n.title}' for n in d.paths()] == [
        '1 top', '2 Big', '2.1 method', '2.1.1 inner', '3 tail']
    big = d.find('Big')
    assert big.start_line == 7                       # decorated span starts at the decorator
    assert d.find('method').view(lnhashs=True).splitlines()[0].endswith('    def method(self):')
    assert d.at(d.find('inner').token).title == 'inner'
    with pytest.raises(ValueError, match='listing'): d.at('2.1.1')
    assert d.find('top').preview().startswith('def top(a, b):')   # code previews keep the signature line
    assert d.find('tail').preview() == 'def tail(): pass'         # a one-line body is its own preview
    row = repr(d.paths()).splitlines()[-1]
    assert 'def tail(): pass' in row and ' tail ' not in row      # listing rows show the def line, not a bare title
    hit = d.search('"doc"')[0]
    assert hit.section is d.find('top') and hit.preview == '"doc"¶    return a + b'

    r = open_doc(RS_SRC, lang='rs')
    assert [n.title for n in r.paths()] == ['free', 'Point', 'impl fmt::Display for Point', 'fmt', 'inner', 'helper']
    assert r.find('helper').addr == '4.1'
    assert r.search('fn free')[0].preview == 'pub fn free(¶    value: i32,¶) -> i32 { value }'

    j = open_doc(JS_SRC, lang='js')
    assert [n.title for n in j.paths()] == ['greet', 'shout', 'Runner', 'run']

    z = open_doc(ZIG_SRC, lang='zig')
    assert [n.title for n in z.paths()] == ['add', 'test "add works"']


def _nb(cells):
    import json
    mk = lambda i,t,s,m=None: dict(cell_type=t, id=i, source=s, metadata=m or {}, **({'outputs': [], 'execution_count': None} if t=='code' else {}))
    return json.dumps(dict(nbformat=4, nbformat_minor=5, metadata={}, cells=[mk(*c) for c in cells]))


def test_nb_outline():
    nb = _nb([
        ('aaaa1111', 'markdown', '# Weather\n\n[Weather](weather.md)\n~~~\n## Example'),
        ('bbbb2222', 'code', '# Helper [Skip](skip)\nimport httpx'),
        ('cccc3333', 'markdown', '## Fetching'),
        ('dddd4444', 'code', 'def fetch(): pass', {'nbdev': {'export': 'true'}}),
        ('eeee5555', 'markdown', '## Reporting\n\nOne line per field.\n[Report](report.md)'),
        ('ffff6666', 'code', 'def report(): pass'),
    ])
    d = open_doc(nb, lang='ipynb')
    assert [l.txt for l in d.links()] == ['Weather', 'Report']
    assert open_doc(nb, lang='ipynb', rm_fenced=False).find('Example').cell_id == 'aaaa1111'
    assert [f'{n.addr} {n.title}' for n in d.paths()] == ['1 Weather', '1.1 Fetching', '1.2 Reporting']
    fetch = d.find('Fetching')
    assert fetch.cell_id == 'cccc3333'
    assert [c[0] for c in fetch.cells] == ['cccc3333', 'dddd4444']
    assert fetch.token == f'1.1.|cccc3333|{line_hash("## Fetching")}|'
    assert d.at(fetch.token) is fetch
    assert d.at(d.token) is d                          # root: first cell id, whole-notebook section
    with pytest.raises(ValueError, match='listing'): d.at('1.1')
    with pytest.raises(ValueError): d.at('1.1.|cccc3333|7v|')   # stale heading hash
    v = fetch.view(lnhashs=True).splitlines()
    assert v == [
        '# cell cccc3333', f'cccc3333:1|{line_hash("## Fetching")}|## Fetching',
        '# cell dddd4444 [export]', f'dddd4444:1|{line_hash("def fetch(): pass")}|def fetch(): pass',
    ]
    assert fetch.view(nums=True).splitlines() == [
        '# cell cccc3333', 'cccc3333:1: ## Fetching',
        '# cell dddd4444 [export]', 'dddd4444:1: def fetch(): pass',
    ]
    assert '# cell' not in fetch.view() and '[export]' not in fetch.view()
    assert 'def fetch' in fetch.src and d.find('Reporting').preview().startswith('One line per field.')
    hits = d.search('def')
    assert hits[0].section is fetch and hits[0].address == f'dddd4444:{lnhash(1, "def fetch(): pass")}'
    assert repr(fetch.search('def')) == repr(hits[:1])
    assert d.search('field')[0].address == f'eeee5555:{lnhash(3, "One line per field.")}'
    legacy = open_doc(dict(cells=[dict(cell_type='markdown', source='# Weather')]))
    assert legacy.view(legacy[1].token)[0] is legacy[1]
    fm_nb = open_doc(_nb([('a1', 'markdown', '---\nkey: [c0](c0.md)\n---\n# Top'), ('b2', 'markdown', '---\nkey: [fm](fm.md)\n---\n## Tail')]), lang='ipynb')
    assert [l.txt for l in fm_nb.links()] == ['c0', 'fm'] and fm_nb.find('Tail').cell_id == 'b2'


SWIFT_SRC = '''import Foundation

func greet(name: String) -> String {
    return "hi \\(name)"
}

class Runner {
    func run() -> Int { return 1 }
}

struct Point {
    var x: Int
}

protocol Speaker {
    func speak()
}
'''


def test_swift_outline():
    d = open_doc(SWIFT_SRC, lang='swift')
    assert [f'{n.addr} {n.title}' for n in d.paths()] == [
        '1 greet', '2 Runner', '2.1 run', '3 Point', '4 Speaker', '4.1 speak']


def test_base_url():
    from pathlib import Path
    from exhash.outline import _parse_md
    raw = '# Pkg\n\n```foo`bar\n\n```\nBase URL: http://bad/\n```\n\nBase URL: https://ex.org/docs\n\n## Mods\n\n- [Core](core.html.md)\n'
    doc = open_doc(raw)
    assert doc.base == 'https://ex.org/docs/'
    assert doc[1][1].title == 'Mods' and doc.links()[0].txt == 'Core'
    assert _parse_md(raw, base=Path('llms.txt')).base == 'https://ex.org/docs/'
    assert open_doc('# T\n\n## S\n\nBase URL: https://late.example/\n').base is None
    ind = open_doc('# T\n\n  ## Ind\n\nBase URL: https://late.example/\n')
    assert [n.title for n in ind.paths()] == ['T', 'Ind'] and ind.base is None


@pytest.mark.slow
def test_live_llms_txt():
    toc = open_doc('https://code.claude.com/docs/llms.txt')
    l = toc.links('subagent')[0]
    page = toc.open(l.n)
    assert len(page.paths()) > 3 and page.search('subagent')


def test_dir_outline(tmp_path):
    (tmp_path/'.git').mkdir()
    for p, txt in [
        ('.gitignore', 'ignored/\n*.tmp\n'), ('.hidden', 'secret'), ('ignored/skip.py', 'x = 1'), ('drop.tmp', 'tmp'),
        ('README.md', '# Project\n\nOverview.\n'), ('a.py', 'def alpha(): pass\n'),
        ('pkg/sub/mod.py', 'def inside(): return 1\n'), ('other/mod.py', 'def other(): return 2\n'),
        ('other/README.md', '# Other\n'), ('docs/my file (1).md', '# Spaced\n\nBody.\n'),
        ('a/b/c/d/e/f/deep.py', 'def deep(): pass\n'),
    ]:
        f = tmp_path/p; f.parent.mkdir(parents=True, exist_ok=True); f.write_text(txt)
    (tmp_path/'dangling.link').symlink_to(tmp_path/'nonexistent')

    d = open_doc(tmp_path)
    assert d.path == tmp_path and d.base == tmp_path
    assert [l.txt for l in d.links()][:2] == ['README.md', 'a.py']
    assert d.find('sub').addr.startswith(d.find('pkg').addr + '.')       # empty intermediate parent kept
    assert d.find('e/f').src.startswith('###### e/f')                    # deep nesting capped at H6
    assert [l.txt for l in d.links('mod\\.py')] == ['other/mod.py', 'pkg/sub/mod.py']
    assert [l.txt for l in d.find('other').links()] == ['other/README.md', 'other/mod.py']
    assert not d.links('skip|drop|hidden') and d.links('dangling')[0].tail == ''
    assert d.open(d.links('pkg/sub/mod')[0].n).find('inside').title == 'inside'
    assert d.open(d.links('my file')[0].n).find('Spaced').title == 'Spaced'
    (tmp_path/'added.py').write_text('x = 1\n')
    assert d.refresh().links('added.py')
    empty = tmp_path/'empty'; empty.mkdir()
    assert open_doc(empty)[1].title == 'empty' and not open_doc(empty).links()
