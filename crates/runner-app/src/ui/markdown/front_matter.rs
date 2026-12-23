//! Bounded YAML front matter extraction and parsing for Files Markdown
//! rendering (#1687).
//!
//! Recognizes a leading standalone `---` block on the first line closed by a
//! matching standalone `---` line when the enclosed text is a nonempty YAML
//! mapping. Uses `saphyr-parser`'s iterative YAML 1.2 event stream so scalars
//! are decoded in file order, aliases are validated without ever expanding
//! them, and parsing stays stack-safe and bounded on untrusted files. Simple
//! flat mappings render in a two-column key/value table (Option A); valid
//! mappings with nested data or complex YAML constructs fall back to an
//! indented, YAML-highlighted block preserving the interior lines without the
//! delimiter lines (Fallback C). Any unclosed, empty, non-mapping, malformed,
//! or oversized block returns `None` so the full original document passes
//! through the existing Markdown renderer.

use std::sync::Arc;

use saphyr_parser::{Event, Parser, ScalarStyle, StrInput};
use unicode_width::UnicodeWidthStr as _;

use super::{CodeBlock, FrontMatter};
use crate::surfaces::files::document::Document;
use crate::surfaces::files::highlight;

/// Maximum interior bytes scanned between the opening and closing `---` lines.
const MAX_FRONT_MATTER_BYTES: usize = 64 * 1024;
/// Maximum interior lines scanned between the opening and closing `---` lines.
const MAX_FRONT_MATTER_LINES: usize = 1_024;
/// Maximum collection nesting depth accepted in a front matter header.
const MAX_YAML_DEPTH: usize = 32;
/// Maximum YAML parser events consumed per front matter header.
const MAX_YAML_EVENTS: usize = 8_192;

enum ParsedHeader {
    Fields(Vec<(String, String)>),
    YamlBlock,
}

/// Extracts and parses leading YAML front matter from a Markdown document.
///
/// Returns `Some((front_matter, body))` where `body` starts immediately after
/// the closing delimiter line's newline (or at EOF if the closing line is the
/// last line). Returns `None` if no valid nonempty YAML mapping front matter is
/// present, leaving the entire original input untouched.
pub(super) fn parse_front_matter(text: &str) -> Option<(FrontMatter, &str)> {
    let (interior, body) = split_front_matter(text)?;
    if interior.is_empty() || first_content_line_has_tab_indent(interior) {
        return None;
    }

    match parse_yaml_mapping(interior)? {
        ParsedHeader::Fields(entries) => {
            let key_columns = entries
                .iter()
                .map(|(key, _)| key.as_str().width().min(usize::from(u16::MAX)) as u16)
                .max()
                .unwrap_or(0);
            Some((
                FrontMatter::Fields {
                    entries,
                    key_columns,
                },
                body,
            ))
        }
        ParsedHeader::YamlBlock => {
            // `interior` ends with the final EOL before the closing `---` line,
            // which `Document::decode` strips once so any interior trailing blank
            // line stays visible and copyable.
            let document = Document::decode(interior.as_bytes());
            let highlights = highlight::grammar_named("yaml")
                .and_then(|grammar| highlight::highlight(&document, grammar, None));
            let yaml = Arc::new(CodeBlock::new(Some("yaml".into()), document, highlights));
            Some((FrontMatter::Yaml(yaml), body))
        }
    }
}

fn first_content_line_has_tab_indent(interior: &str) -> bool {
    for raw in interior.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        return line[..line.len() - trimmed.len()].contains('\t');
    }
    false
}

fn is_delimiter_line(raw_line: &str) -> bool {
    let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    // Keep leading whitespace significant so indented `---` inside a literal
    // block scalar stays content instead of closing the header.
    line.trim_end_matches([' ', '\t']) == "---"
}

fn split_front_matter(text: &str) -> Option<(&str, &str)> {
    let first_nl = text.find('\n')?;
    if !is_delimiter_line(&text[..first_nl]) {
        return None;
    }
    let interior_start = first_nl + 1;
    let mut pos = interior_start;
    let mut line_count = 0usize;

    while pos < text.len() {
        let (line_end, next_pos) = match text[pos..].find('\n') {
            Some(rel) => (pos + rel, pos + rel + 1),
            None => (text.len(), text.len()),
        };
        if is_delimiter_line(&text[pos..line_end]) {
            return Some((&text[interior_start..pos], &text[next_pos..]));
        }
        line_count += 1;
        if line_count > MAX_FRONT_MATTER_LINES
            || (next_pos - interior_start) > MAX_FRONT_MATTER_BYTES
        {
            return None;
        }
        pos = next_pos;
    }

    None
}

struct EventReader<'a> {
    parser: Parser<'a, StrInput<'a>>,
    events: usize,
}

impl<'a> EventReader<'a> {
    fn next(&mut self) -> Option<Event<'a>> {
        self.events += 1;
        if self.events > MAX_YAML_EVENTS {
            return None;
        }
        match self.parser.next_event()? {
            Ok((event, _)) => Some(event),
            Err(_) => None,
        }
    }

    /// Consumes events inside an already-entered mapping or sequence at
    /// `initial_depth` until its matching end event, enforcing depth and event
    /// limits while letting the parser validate every nested token and alias.
    fn drain_nested(&mut self, initial_depth: usize) -> Option<()> {
        let mut depth = initial_depth;
        if depth > MAX_YAML_DEPTH {
            return None;
        }
        while depth >= initial_depth {
            match self.next()? {
                Event::MappingStart(..) | Event::SequenceStart(..) => {
                    depth += 1;
                    if depth > MAX_YAML_DEPTH {
                        return None;
                    }
                }
                Event::MappingEnd | Event::SequenceEnd => {
                    depth -= 1;
                }
                Event::Scalar(..) | Event::Alias(_) => {}
                _ => return None,
            }
        }
        Some(())
    }
}

fn parse_yaml_mapping(interior: &str) -> Option<ParsedHeader> {
    let mut reader = EventReader {
        parser: Parser::new_from_str(interior),
        events: 0,
    };

    if !matches!(reader.next()?, Event::StreamStart) {
        return None;
    }
    if !matches!(reader.next()?, Event::DocumentStart(false)) {
        return None;
    }
    let Event::MappingStart(root_anchor, root_tag) = reader.next()? else {
        return None;
    };

    let mut entries = Vec::new();
    let mut entry_count = 0usize;
    let mut force_yaml_block = root_anchor != 0 || root_tag.is_some();

    loop {
        let key = match reader.next()? {
            Event::MappingEnd => break,
            Event::Scalar(text, style, anchor, tag) => {
                entry_count += 1;
                let formatted = format_scalar(&text, style);
                if anchor != 0 || tag.is_some() || formatted == "<<" || formatted.contains('\n') {
                    force_yaml_block = true;
                }
                Some(formatted)
            }
            Event::MappingStart(..) | Event::SequenceStart(..) => {
                entry_count += 1;
                force_yaml_block = true;
                reader.drain_nested(2)?;
                None
            }
            Event::Alias(_) => {
                entry_count += 1;
                force_yaml_block = true;
                None
            }
            _ => return None,
        };

        match reader.next()? {
            Event::Scalar(text, style, anchor, tag) => {
                if anchor != 0 || tag.is_some() {
                    force_yaml_block = true;
                } else if !force_yaml_block && let Some(key) = key {
                    entries.push((key, format_scalar(&text, style)));
                }
            }
            Event::SequenceStart(anchor, tag) => {
                if anchor != 0 || tag.is_some() {
                    force_yaml_block = true;
                }
                if force_yaml_block {
                    reader.drain_nested(2)?;
                } else {
                    let mut items = Vec::new();
                    let mut simple = true;
                    loop {
                        match reader.next()? {
                            Event::SequenceEnd => break,
                            Event::Scalar(text, style, item_anchor, item_tag) => {
                                let formatted = format_scalar(&text, style);
                                if item_anchor != 0
                                    || item_tag.is_some()
                                    || formatted.contains('\n')
                                {
                                    simple = false;
                                } else if simple {
                                    items.push(formatted);
                                }
                            }
                            Event::MappingStart(..) | Event::SequenceStart(..) => {
                                simple = false;
                                reader.drain_nested(3)?;
                            }
                            Event::Alias(_) => {
                                simple = false;
                            }
                            _ => return None,
                        }
                    }
                    if simple {
                        if let Some(key) = key {
                            entries.push((key, format_simple_list(&items)));
                        }
                    } else {
                        force_yaml_block = true;
                    }
                }
            }
            Event::MappingStart(..) => {
                force_yaml_block = true;
                reader.drain_nested(2)?;
            }
            Event::Alias(_) => {
                force_yaml_block = true;
            }
            _ => return None,
        }
    }

    if entry_count == 0 {
        return None;
    }
    if !matches!(reader.next()?, Event::DocumentEnd) {
        return None;
    }
    if !matches!(reader.next()?, Event::StreamEnd) {
        return None;
    }

    if force_yaml_block {
        Some(ParsedHeader::YamlBlock)
    } else {
        Some(ParsedHeader::Fields(entries))
    }
}

fn format_scalar(text: &str, style: ScalarStyle) -> String {
    match style {
        ScalarStyle::Literal | ScalarStyle::Folded => {
            text.strip_suffix('\n').unwrap_or(text).to_owned()
        }
        ScalarStyle::Plain | ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted => {
            text.to_owned()
        }
    }
}

fn format_simple_list(items: &[String]) -> String {
    if items.is_empty() {
        return "[]".into();
    }
    let mut out = String::from("[");
    for (index, text) in items.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        if needs_list_item_quoting(text) {
            out.push('"');
            for ch in text.chars() {
                match ch {
                    '\\' => out.push_str("\\\\"),
                    '"' => out.push_str("\\\""),
                    '\t' => out.push_str("\\t"),
                    '\r' => out.push_str("\\r"),
                    _ => out.push(ch),
                }
            }
            out.push('"');
        } else {
            out.push_str(text);
        }
    }
    out.push(']');
    out
}

fn needs_list_item_quoting(text: &str) -> bool {
    text.is_empty()
        || text.starts_with([' ', '\t'])
        || text.ends_with([' ', '\t'])
        || text.contains([',', '[', ']', '{', '}', '"', '\r', '\t'])
}
