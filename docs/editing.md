---
title: Editing
description: Hash-verified line-addressed viewing and editing for text, files, and notebook cells
order: 1
module: exhash
---

Every `exhash` edit checks a two-character line hash (`lineno|hash|`) before changing a line. Copy addresses from `lnhashview` or its file and cell variants so concurrent edits fail instead of silently modifying the wrong line.

## Viewing lines

`lnhashview` formats in-memory text as `lineno|hash|content` rows. `lnhashview_file`, `lnhashview_cell`, and `lnhashview_cells` read files and Jupyter notebook cells directly.

```python
lnhashview("foo\nbar\n")
lnhashview_file("app.py", start=1, end=40)
lnhashview_cell("nb.ipynb", "a1b2c3d4")
```

{{< doc lnhashview >}}

{{< doc lnhashview_file >}}

{{< doc lnhashview_cell >}}

{{< doc lnhashview_cells >}}

## Applying edits

Pass tuple commands `(address, op, ...)` to `exhash` for strings, `file_exhash` for files and cross-file transfers, or `cell_exhash` for a single notebook cell. With `inplace=True`, `file_exhash` and `cell_exhash` write only after every command succeeds and return a compact diff.

```python
addr = lnhash(1, "foo")
res = exhash("foo\nbar\n", [(addr, "s", "foo", "baz")])
res.format_diff()

file_exhash("a.py", ("a.py:10|qq|,20|u7|", "m", "b.py:$"))
cell_exhash("nb.ipynb", "a1b2c3d4", ("3|Py|", "s", "old", "new"))
```

{{< doc exhash >}}

{{< doc file_exhash >}}

{{< doc cell_exhash >}}

## Edit journal

When `EXHASH_JOURNAL` names a directory, every write through `file_exhash`, `cell_exhash`, or the `%%exhash` magic appends a record there. Use `journal` to inspect recorded edits and per-file diff counts.

```python
j = journal("/tmp/exhash-journal", author="alice")
j.stat()
j.diff()
```

{{< doc journal >}}

{{< doc Journal >}}

{{< doc Journal.stat >}}

{{< doc Journal.diff >}}

## IPython cell magic

Importing `exhash.skill` or loading `exhash.magic` in IPython registers the `%%exhash` cell magic, which passes the cell body verbatim to `a`, `i`, or `c` commands without Python string escaping.

{{< doc exhash.magic.exhash_magic >}}

## Helpers

{{< doc line_hash >}}

{{< doc lnhash >}}

{{< doc FileEditResult >}}

{{< doc FileSetEditResult >}}

{{< doc truncate_diff >}}
