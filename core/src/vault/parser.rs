use std::path::Path;
use std::{borrow::Cow, collections::HashSet};

use anyhow::{Result, ensure};
use markdown_it::common::sourcemap::SourcePos;
use markdown_it::parser::block::builtin::BlockParserRule;
use markdown_it::parser::core::CoreRule;
use markdown_it::parser::inline::builtin::InlineParserRule;
use markdown_it::parser::inline::{InlineRoot, Text, TextSpecial};
use markdown_it::plugins::cmark::block::{
    code::CodeBlock, fence::CodeFence, heading::ATXHeading, lheading::SetextHeader, list::ListItem,
    paragraph::Paragraph,
};
use markdown_it::plugins::cmark::inline::{
    autolink::Autolink,
    image::Image,
    link::Link,
    newline::{Hardbreak, Softbreak},
};
use markdown_it::plugins::html::{html_block::HtmlBlock, html_inline::HtmlInline};
use markdown_it::{MarkdownIt, Node};
use serde::Serialize;
use serde_json::{Map, Value};

use super::{frontmatter, source_loader::MAX_NOTE_BYTES};

// Update this version and the migration when changes require existing indexes to be rebuilt.
pub(super) const PROCESSOR_VERSION: &str = "markdown-v3";
const MAX_FRONTMATTER_BYTES: usize = 64 * 1024;

pub(super) struct NoteIndexFields {
    pub(super) title: String,
    pub(super) frontmatter_json: String,
    pub(super) tags_json: String,
    pub(super) headings_json: String,
    pub(super) links_json: String,
    pub(super) searchable_text: String,
}

#[derive(Serialize)]
struct Heading {
    level: u8,
    text: String,
}

#[derive(Serialize)]
struct Destination<'a> {
    target: &'a str,
    label: String,
    kind: &'static str,
}

fn split_frontmatter(content: &str) -> (Map<String, Value>, &str) {
    if let Some((opening, rest)) = content.split_once('\n')
        && opening.trim_end() == "---"
    {
        let mut end = 0;
        for line in rest.split_inclusive('\n') {
            let next = end + line.len();
            let size = next + usize::from(!line.ends_with('\n'));
            if size > MAX_FRONTMATTER_BYTES {
                break;
            }
            if matches!(line.trim_end(), "---" | "...") {
                if let Some(metadata) = frontmatter::load(&rest[..end.saturating_sub(1)]) {
                    return (metadata, &rest[next..]);
                }
                break;
            }
            end = next;
        }
    }
    // Treat malformed or oversized metadata as Markdown text.
    (Map::new(), content)
}

fn extract_tags(metadata: &Map<String, Value>) -> Vec<&str> {
    let candidates: Vec<&str> = match metadata.get("tags") {
        Some(Value::String(tags)) => tags
            .split(|c: char| c.is_whitespace() || c == ',')
            .collect(),
        Some(Value::Array(tags)) => tags.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .map(|tag| tag.trim().trim_start_matches('#'))
        .filter(|tag| !tag.is_empty() && seen.insert(*tag))
        .collect()
}

fn append_inline(node: &Node, text: &mut String) {
    if let Some(value) = node.cast::<Text>() {
        text.push_str(&value.content);
    } else if let Some(value) = node.cast::<TextSpecial>() {
        text.push_str(&value.content);
    } else if let Some(value) = node.cast::<HtmlInline>() {
        text.push_str(&value.content);
    } else if node.is::<Softbreak>() || node.is::<Hardbreak>() {
        text.push('\n');
    } else {
        for child in &node.children {
            append_inline(child, text);
        }
    }
}

fn inline_text(node: &Node) -> String {
    let mut text = String::new();
    append_inline(node, &mut text);
    text
}

fn extract_destinations<'a>(node: &'a Node, links: &mut Vec<Destination<'a>>) {
    let destination = if let Some(link) = node.cast::<Link>() {
        Some((&link.url, "link"))
    } else if let Some(link) = node.cast::<Autolink>() {
        Some((&link.url, "link"))
    } else {
        node.cast::<Image>().map(|image| (&image.url, "image"))
    };
    if let Some((target, kind)) = destination {
        links.push(Destination {
            target,
            label: inline_text(node),
            kind,
        });
        if kind == "image" {
            return;
        }
    }
    for child in &node.children {
        extract_destinations(child, links);
    }
}

pub(super) fn parse_note(
    markdown: &MarkdownIt,
    content: &str,
    path: &str,
) -> Result<NoteIndexFields> {
    ensure!(
        content.len() <= MAX_NOTE_BYTES,
        "Source note exceeds 10 MiB"
    );
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let normalized;
    let content = if content.contains('\r') {
        normalized = content.replace("\r\n", "\n").replace('\r', "\n");
        &normalized
    } else {
        content
    };
    let (frontmatter, body) = split_frontmatter(content);
    let parsed_body = if body.contains('\0') {
        Cow::Owned(body.replace('\0', "\u{fffd}"))
    } else {
        Cow::Borrowed(body)
    };
    let document = markdown.parse(&parsed_body);
    let mut headings = Vec::new();
    let mut links = Vec::new();
    let mut spans = Vec::new();

    document.walk(|node, _| {
        let Some(position) = node.srcmap else { return };
        let level = node
            .cast::<ATXHeading>()
            .map(|heading| heading.level)
            .or_else(|| node.cast::<SetextHeader>().map(|heading| heading.level));
        let text = if let Some(level) = level {
            let text = inline_text(node);
            headings.push(Heading {
                level,
                text: text.clone(),
            });
            extract_destinations(node, &mut links);
            text
        } else if node.is::<Paragraph>() {
            extract_destinations(node, &mut links);
            inline_text(node)
        } else if let Some(fence) = node.cast::<CodeFence>() {
            fence.content.trim_end_matches('\n').to_owned()
        } else if let Some(code) = node.cast::<CodeBlock>() {
            code.content.trim_end_matches('\n').to_owned()
        } else if let Some(html) = node.cast::<HtmlBlock>() {
            html.content.trim_end_matches('\n').to_owned()
        } else {
            return;
        };
        spans.push((position.get_byte_offsets(), text));
    });

    let title = frontmatter
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .or_else(|| {
            headings
                .iter()
                .filter(|heading| heading.level == 1)
                .map(|heading| heading.text.trim())
                .find(|text| !text.is_empty())
        })
        .or_else(|| Path::new(path).file_stem().and_then(|stem| stem.to_str()))
        .unwrap_or_default()
        .to_owned();

    Ok(NoteIndexFields {
        title,
        frontmatter_json: serde_json::to_string(&frontmatter)?,
        tags_json: serde_json::to_string(&extract_tags(&frontmatter))?,
        headings_json: serde_json::to_string(&headings)?,
        links_json: serde_json::to_string(&links)?,
        searchable_text: searchable_text(body, &parsed_body, &spans),
    })
}

fn searchable_text(body: &str, parsed_body: &str, spans: &[((usize, usize), String)]) -> String {
    // Locate lines using parser byte offsets, which account for any replaced NUL bytes.
    let lines: Vec<_> = body.split('\n').collect();
    let starts: Vec<_> = std::iter::once(0)
        .chain(
            parsed_body
                .match_indices('\n')
                .map(|(offset, _)| offset + 1),
        )
        .collect();
    let mut pieces = Vec::new();
    let mut next_line = 0;
    for &((start, end), ref text) in spans {
        let start_line = starts.partition_point(|&offset| offset <= start) - 1;
        let end_line = starts.partition_point(|&offset| offset < end);
        if start_line > next_line {
            pieces.push(
                lines[next_line..start_line]
                    .join("\n")
                    .trim_end_matches('\n')
                    .to_owned(),
            );
        }
        pieces.push(text.clone());
        next_line = next_line.max(end_line);
    }
    if next_line < lines.len() {
        pieces.push(
            lines[next_line..]
                .join("\n")
                .trim_end_matches('\n')
                .to_owned(),
        );
    }
    pieces.join("\n")
}

struct PreserveTightListParagraphs;

impl CoreRule for PreserveTightListParagraphs {
    fn run(root: &mut Node, _: &MarkdownIt) {
        // Rust markdown-it flattens tight list paragraphs before inline parsing.
        // Preserve their boundaries so each item's searchable text has a source range.
        root.walk_mut(|node, _| {
            if !node.is::<ListItem>() {
                return;
            }
            for child in &mut node.children {
                let Some(inline) = child.cast::<InlineRoot>() else {
                    continue;
                };
                let Some(&(_, start)) = inline.mapping.first() else {
                    continue;
                };
                let &(last_offset, last_source) =
                    inline.mapping.last().expect("mapping is nonempty");
                let end = last_source + inline.content.len() - last_offset;
                let mut paragraph = Node::new(Paragraph);
                paragraph.srcmap = Some(SourcePos::new(start, end));
                paragraph.children.push(std::mem::take(child));
                *child = paragraph;
            }
        });
    }
}

pub(super) fn markdown_parser() -> MarkdownIt {
    let mut markdown = MarkdownIt::new();
    markdown.max_nesting = 20;
    markdown_it::plugins::cmark::add(&mut markdown);
    markdown_it::plugins::html::add(&mut markdown);
    markdown.link_formatter = Box::new(super::links::LinkFormat);
    markdown
        .add_rule::<PreserveTightListParagraphs>()
        .after::<BlockParserRule>()
        .before::<InlineParserRule>();
    markdown
}
