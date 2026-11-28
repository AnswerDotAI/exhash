---
title: Document outlines
description: Hierarchical section trees, link resolution, and verified edit addresses
order: 2
module: exhash.outline
---

`open_doc` parses Markdown files, source code files (via tree-sitter), notebooks, URLs, or raw text into a `Section` tree. Each section carries a verified address token (`addr.|start_lnhash,end_lnhash`) that works with both `view` and `file_exhash`.

## Opening a document

```python
doc = open_doc(fname="README.md")
doc.paths(depth=2)
```

{{< doc open_doc >}}

## Navigating and reading sections

Index into a `Section` by child number, look up by verified token with `at` or by heading with `find`, and read selected sections in one `view` call. Pass `lnhashs=True` to get edit-ready addresses for `file_exhash`.

```python
doc.view("1.2.|12|Py|", "1.4.|30|Xk|")
doc.view("1.2.|12|Py|", lnhashs=True)
```

{{< doc Section >}}

{{< doc Section.paths >}}

{{< doc Section.at >}}

{{< doc Section.find >}}

{{< doc Section.view >}}

{{< doc Section.refresh >}}

## Searching and following links

`search` matches lines inside the document and returns verified section and line addresses. `links` lists numbered inline links, and `open` fetches or reads a link target as its own `Section` tree.

```python
doc.search("timeout")
toc = open_doc("https://fastcore.fast.ai/llms.txt")
toc.links("script")
page = toc.open(1)
```

{{< doc Section.search >}}

{{< doc Section.links >}}

{{< doc Section.open >}}

## Helpers

{{< doc SearchHit >}}

{{< doc Link >}}

{{< doc Sections >}}

{{< doc Links >}}

{{< doc SearchHits >}}
