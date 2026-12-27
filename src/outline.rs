//! Markdown outline scan: headings, fenced-block handling, and the link table, matching the semantics established by toolslm's read_md.

use mdhtml::{InlineData, MathMode, Options, SourceNode, source_nodes};
use std::borrow::Cow;

/// One heading: level, title, and the span of its section. Lines are 1-based; `end_line` is the last non-blank line before the next heading of the same or a higher level.
pub struct HeadingRow { pub level: usize, pub title: String, pub start_line: usize, pub end_line: usize }

/// One single-line link (images excluded), numbered in document reading order. `tail` is the rest of the line after the link, up to the next link. `span` is the link's 0-based character column range on `line`, when aligned with the source line.
pub struct LinkRow { pub n: usize, pub txt: String, pub url: String, pub tail: String, pub line: usize, pub span: Option<(usize, usize)> }

fn clean_tail(tail: &str) -> String { tail.trim().trim_start_matches(':').trim().to_string() }

fn line_starts(s: &str) -> Vec<usize> { std::iter::once(0).chain(s.match_indices('\n').map(|(i, _)| i + 1)).collect() }

fn parse_base_url(line: &str) -> Option<String> {
    let (key, rest) = line.split_once(':')?;
    let url = key.eq_ignore_ascii_case("base url").then(|| rest.trim())?;
    let (scheme, body) = url.split_once("://")?;
    let http = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    (http && !body.is_empty() && !url.chars().any(char::is_whitespace)).then(|| format!("{}/", url.trim_end_matches('/')))
}

struct MdScanner<'a> {
    lines: &'a [&'a str], rm_fenced: bool, frontmatter: bool, headings: Vec<(usize, String, usize)>, links: Vec<LinkRow>, preamble: bool, base: Option<String>
}

impl<'a> MdScanner<'a> {
    fn scan(&mut self, src: &str, starts: &[usize], line_offset: usize, in_fence: bool) {
        let orig = &self.lines[line_offset..(line_offset + starts.len()).min(self.lines.len())];
        if src.is_empty() || orig.is_empty() { return; }
        let base = starts[0];
        let line_of = |b: usize| starts.partition_point(|&s| s - base <= b).saturating_sub(1);
        let opts = Options { math: MathMode::Off, bare_autolinks: false, frontmatter: !in_fence && self.frontmatter && line_offset == 0, ..Options::default() };
        let mut prev_link: Option<(usize, usize, usize)> = None;
        for node in source_nodes(src, &opts) {
            match node {
                SourceNode::Block { span, .. } if matches!(span.kind, "heading" | "panel_title") => {
                    let Some(at) = (span.start.min(orig.len())..span.end.min(orig.len())).find(|&i| orig[i].trim_start().starts_with('#')) else { continue };
                    if !in_fence && span.depth == 0 && span.level == Some(2) { self.preamble = false; }
                    if let (Some(level), Some(title)) = (span.level, span.text) && !title.is_empty() {
                        self.headings.push((level as usize, title, line_offset + at));
                    }
                }
                SourceNode::Block { span, .. } if !in_fence && self.preamble && span.depth == 0 && span.kind == "paragraph" => {
                    if let Some(url) = orig[span.start.min(orig.len())..span.end.min(orig.len())].iter().find_map(|l| parse_base_url(l)) {
                        (self.base, self.preamble) = (Some(url), false);
                    }
                }
                SourceNode::Block { span, .. }
                    if !self.rm_fenced && matches!(span.kind, "code_block" | "raw_block")
                        && let Some(fs) = span.fence_start =>
                {
                    let end = span.fence_end.unwrap_or(span.end).min(orig.len());
                    if fs + 1 < end && let Some(inner) = span.text.as_deref() {
                        let inner = inner.strip_suffix('\n').unwrap_or(inner);
                        self.scan(inner, &line_starts(inner), line_offset + fs + 1, true);
                    }
                }
                SourceNode::Inline(node) if node.kind == "link" => {
                    let InlineData::Link { url, label_range, .. } = node.data else { continue };
                    let sl = line_of(node.range.start);
                    if url.is_empty() || sl != line_of(node.range.end.saturating_sub(1)) { continue; }
                    let ls = starts[sl] - base;
                    let line = &src[ls..starts.get(sl + 1).map_or(src.len(), |&n| n - base - 1)];
                    let (sb, eb) = (node.range.start - ls, (node.range.end - ls).min(line.len()));
                    if let Some((pi, pl, pe)) = prev_link && pl == sl && sb >= pe { self.links[pi].tail = clean_tail(&line[pe..sb]); }
                    let span = orig.get(sl).and_then(|o| o.strip_suffix(&line[sb..])).map(|p| {
                        let c = p.chars().count();
                        (c, c + line[sb..eb].chars().count())
                    });
                    prev_link = Some((self.links.len(), sl, eb));
                    self.links.push(LinkRow { n: self.links.len() + 1, txt: src[label_range].into(), url, tail: clean_tail(&line[eb..]),
                        line: line_offset + sl + 1, span });
                }
                _ => {}
            }
        }
    }
}

/// Scan headings, links and the preamble's optional Base URL. Only headings and links can opt into fenced content.
pub fn scan_md(text: &str, rm_fenced: bool) -> (Vec<HeadingRow>, Vec<LinkRow>, Option<String>) { scan_md_cells(text, rm_fenced, &[]) }

/// Scan one document with (1-based first line, Markdown?) cell boundaries. Each Markdown cell starts outside fences.
pub fn scan_md_cells(text: &str, rm_fenced: bool, cells: &[(usize, bool)]) -> (Vec<HeadingRow>, Vec<LinkRow>, Option<String>) {
    let text: Cow<'_, str> = if text.contains('\r') { Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n")) } else { Cow::Borrowed(text) };
    let lines: Vec<&str> = text.lines().collect();
    let starts = line_starts(&text);
    let mut scanner = MdScanner { lines: &lines, rm_fenced, frontmatter: cells.is_empty(), headings: vec![], links: vec![], preamble: true, base: None };
    let lead = cells.first().is_none_or(|&(start, _)| start > 1).then_some((1, true));
    let mut bounds = lead.into_iter().chain(cells.iter().copied()).peekable();
    while let Some((start, md)) = bounds.next() {
        if !md { continue; }
        let from = start.saturating_sub(1).min(lines.len());
        let to = bounds.peek().map_or(lines.len(), |&(n, _)| n.saturating_sub(1).min(lines.len()));
        if from < to {
            let chunk = &text[starts[from]..starts[to - 1] + lines[to - 1].len()];
            scanner.scan(chunk, &starts[from..to], from, false);
        }
    }
    let mut headings = scanner.headings;
    let rows = (0..headings.len()).map(|i| {
        let (level, start) = (headings[i].0, headings[i].2);
        let mut end = headings[i + 1..].iter().find(|(l, _, _)| *l <= level).map_or(lines.len(), |(_, _, s)| *s);
        while end > start + 1 && lines[end - 1].trim().is_empty() { end -= 1; }
        HeadingRow { level, title: std::mem::take(&mut headings[i].1), start_line: start + 1, end_line: end }
    }).collect();
    (rows, scanner.links, scanner.base)
}

use tree_sitter::{Language, Node, Parser};

fn lang_of(name: &str) -> Option<Language> {
    Some(match name {
        "python" => tree_sitter_python::LANGUAGE.into(), "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(), "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "rust" => tree_sitter_rust::LANGUAGE.into(), "zig" => tree_sitter_zig::LANGUAGE.into(), "swift" => tree_sitter_swift::LANGUAGE.into(), _ => return None
    })
}

fn section_kinds(lang: &str) -> &'static [&'static str] {
    match lang {
        "python" => &["function_definition", "class_definition"],
        "javascript" | "typescript" | "tsx" => &[
            "function_declaration", "generator_function_declaration", "class_declaration", "abstract_class_declaration", "method_definition",
            "interface_declaration", "type_alias_declaration", "enum_declaration",
        ],
        "rust" => &["function_item", "struct_item", "enum_item", "trait_item", "impl_item", "mod_item", "union_item"],
        "zig" => &["function_declaration", "test_declaration"],
        "swift" => &["function_declaration", "class_declaration", "protocol_declaration", "protocol_function_declaration", "init_declaration"],
        _ => &[],
    }
}

fn node_text(node: Node, src: &[u8]) -> String { node.utf8_text(src).unwrap_or_default().to_string() }

/// A code section's `(title, start_line, end_line)`, if `node` starts one.
fn section_of(node: Node, src: &[u8], lang: &str) -> Option<(String, usize, usize)> {
    let kind = node.kind();
    let (start, end) = (node.start_position().row + 1, node.end_position().row + 1);
    if matches!(lang, "javascript" | "typescript" | "tsx") && kind == "variable_declarator" {
        let value = node.child_by_field_name("value")?;
        if !matches!(value.kind(), "arrow_function" | "function_expression") { return None; }
        let name = node_text(node.child_by_field_name("name")?, src);
        let stmt = node.parent().filter(|p| matches!(p.kind(), "lexical_declaration" | "variable_declaration"));
        let start = stmt.map(|p| p.start_position().row + 1).unwrap_or(start);
        return Some((name, start, end));
    }
    if !section_kinds(lang).contains(&kind) { return None; }
    if lang == "zig" && kind == "test_declaration" {
        let mut cursor = node.walk();
        let title = node.named_children(&mut cursor).find(|c| c.kind() == "string").map(|s| format!("test {}", node_text(s, src)))
            .unwrap_or_else(|| "test".to_string());
        return Some((title, start, end));
    }
    if lang == "rust" && kind == "impl_item" {
        let ty = node_text(node.child_by_field_name("type")?, src);
        let title = match node.child_by_field_name("trait") { Some(t) => format!("impl {} for {ty}", node_text(t, src)), None => format!("impl {ty}") };
        return Some((title, start, end));
    }
    let name = node_text(node.child_by_field_name("name")?, src);
    let start = match node.parent() { Some(p) if p.kind() == "decorated_definition" => p.start_position().row + 1, _ => start };
    Some((name, start, end))
}

fn walk_code(node: Node, src: &[u8], lang: &str, depth: usize, rows: &mut Vec<HeadingRow>) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if let Some((title, start_line, end_line)) = section_of(child, src, lang) {
            rows.push(HeadingRow { level: depth, title, start_line, end_line });
            walk_code(child, src, lang, depth + 1, rows);
        } else { walk_code(child, src, lang, depth, rows); }
    }
}

/// Scan source code into preorder section rows using the language's tree-sitter grammar. `level` is section nesting depth, not AST depth.
pub fn scan_code(text: &str, lang: &str) -> Result<Vec<HeadingRow>, String> {
    let language = lang_of(lang).ok_or_else(|| format!("unsupported language: {lang}"))?;
    let mut parser = Parser::new();
    parser.set_language(&language).map_err(|e| format!("loading {lang} grammar: {e}"))?;
    let tree = parser.parse(text, None).ok_or_else(|| format!("parsing {lang} source failed"))?;
    let mut rows = Vec::new();
    walk_code(tree.root_node(), text.as_bytes(), lang, 1, &mut rows);
    Ok(rows)
}
