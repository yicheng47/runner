//! Shared Markdown parser, block model, row layout and GPUI renderer (#1342).
//!
//! Parsed with `pulldown-cmark` into a tree of [`Block`]s, laid out as
//! virtualized [`Row`]s (a code line, list item, or table row each one) so long
//! documents and blocks draw only what is in view.

mod code;
mod draw;
mod feed;
mod front_matter;
mod layout;
mod links;
mod parse;
mod remote_images;
mod view;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use gpui::{App, EntityId};
use pulldown_cmark::Alignment;
use unicode_width::UnicodeWidthChar as _;

use crate::surfaces::files::document::{Document, TAB_WIDTH};
use crate::surfaces::files::highlight::{self, Grammar, Highlights};

pub(crate) use draw::reset_compact_press;
pub(crate) use feed::{
    render_compact, render_compact_clamped, CompactHeightHandler, CompactLightboxOpener,
    CompactLocalImages, FeedMarkdown, FeedSelection, FeedSelectionHandler, FeedSelectionPhase,
};
#[cfg(test)]
pub(crate) use feed::{HIGHLIGHT_COUNT, LINE_COUNT, PARSE_COUNT, RENDER_COUNT};
#[cfg(test)]
pub(crate) use layout::Marker;
pub(crate) use layout::{Row, RowKind};
pub(crate) use links::{image_format, CompactImageMode, LinkTarget, MarkdownImageSource};
#[cfg(test)]
pub(crate) use links::{route, route_web, BlockedImageReason};
pub(crate) use remote_images::{
    decode_local_markdown_image, decode_local_markdown_image_with_max_side, ImageFailureReason,
    MarkdownImageEntry, MAX_FEED_INLINE_TEXTURE_SIDE,
};
#[cfg(test)]
pub(crate) use remote_images::{
    fetch_remote_image_with, FetchRequest, RemoteImageCache, RemoteImageTransport, TransportStep,
};
#[cfg(test)]
pub(crate) use view::DRAWN_CODE_BYTES;
pub(crate) use view::{MarkdownView, OpenLink, Position};

/// How many quotes, lists and list items may nest. Parsing, laying out and
/// dropping a page each recurse once per level, and a file of a few KB can ask
/// for tens of thousands, which would overflow the stack and end the app.
const MAX_NESTING: usize = 32;

/// The most bytes of a code line one row draws: a longer line is split
/// across rows, so one long line never makes a frame shape all of it.
const FRAGMENT_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct InlineStyle {
    pub(crate) strong: bool,
    pub(crate) emphasis: bool,
    pub(crate) strike: bool,
    pub(crate) code: bool,
    pub(crate) link: bool,
}

/// A run of text with its styles and the links in it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Inline {
    pub(crate) text: String,
    /// Consecutive, covering `text`.
    pub(crate) styles: Vec<(Range<usize>, InlineStyle)>,
    pub(crate) links: Vec<(Range<usize>, Arc<str>)>,
}

impl Inline {
    pub(super) fn push(&mut self, text: &str, style: InlineStyle) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        match self.styles.last_mut() {
            Some((range, last)) if *last == style && range.end == start => {
                range.end = self.text.len()
            }
            _ => self.styles.push((start..self.text.len(), style)),
        }
    }

    pub(super) fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// An image referenced in Markdown, its typed source, alt text, and outer link.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ImageRef {
    pub(crate) source: MarkdownImageSource,
    pub(crate) alt: String,
    pub(crate) link: Option<Arc<str>>,
}

/// Inline content: text, or an image drawn inline / as a fallback chip.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Piece {
    Text(Inline),
    Image(ImageRef),
}

/// A table cell's content.
pub(crate) type Cell = Vec<Piece>;

pub(super) fn cell_text(cell: &[Piece]) -> String {
    cell.iter()
        .map(|piece| match piece {
            Piece::Text(inline) => inline.text.as_str(),
            Piece::Image(image) => image.alt.as_str(),
        })
        .collect()
}

pub(crate) struct CodeBlock {
    pub(crate) language: Option<String>,
    pub(crate) document: Arc<Document>,
    /// Full raw code to copy when this block is rendered from a clamped prefix
    /// (e.g. a collapsed role or crew prompt); `None` copies `self.document`.
    copy_text: Option<Arc<str>>,
    /// Interaction identity token shared across collapsed/expanded presentations
    /// of the same mounted preview and dropped on teardown.
    pub(super) state_token: Arc<()>,
    pub(crate) highlights: Option<Arc<Highlights>>,
    /// The widest rendered row in monospace columns, accounting for 512-byte
    /// line splits so unwrapped horizontal scrolling matches drawn rows.
    pub(super) max_row_columns: usize,
    /// Filled off the UI thread for large blocks parsed in Compact mode.
    async_highlights: OnceLock<Option<Arc<Highlights>>>,
    highlight_started: AtomicBool,
    cancel: Arc<AtomicUsize>,
}

impl Drop for CodeBlock {
    fn drop(&mut self) {
        self.cancel.store(1, Ordering::Relaxed);
    }
}

impl std::fmt::Debug for CodeBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeBlock")
            .field("language", &self.language)
            .field("text", &self.document.text())
            .finish()
    }
}

impl CodeBlock {
    pub(super) fn new(
        language: Option<String>,
        document: Document,
        highlights: Option<Highlights>,
    ) -> Self {
        let max_row_columns = max_row_columns(&document);
        Self {
            language,
            document: Arc::new(document),
            copy_text: None,
            state_token: Arc::new(()),
            highlights: highlights.map(Arc::new),
            max_row_columns,
            async_highlights: OnceLock::new(),
            highlight_started: AtomicBool::new(false),
            cancel: Arc::default(),
        }
    }

    pub(super) fn copy_text(&self) -> &str {
        self.copy_text
            .as_deref()
            .unwrap_or_else(|| self.document.text())
    }

    pub(crate) fn highlights(&self) -> Option<&Highlights> {
        self.highlights.as_deref().or_else(|| {
            self.async_highlights
                .get()
                .and_then(|found| found.as_deref())
        })
    }

    pub(super) fn pending_grammar(&self) -> Option<&'static Grammar> {
        if self.highlights.is_some() || self.async_highlights.get().is_some() {
            return None;
        }
        self.language.as_deref().and_then(highlight::grammar_named)
    }

    /// Queues a Compact code block to highlight off the UI thread on first
    /// draw, coalescing every block drawn for `view` in the same frame into one
    /// background batch and a single repaint without re-parsing the message.
    pub(super) fn start_async_highlight(self: &Arc<Self>, view: EntityId, cx: &App) {
        let Some(grammar) = self.pending_grammar() else {
            return;
        };
        if self.highlight_started.swap(true, Ordering::AcqRel) {
            return;
        }
        #[cfg(test)]
        feed::HIGHLIGHT_COUNT.set(feed::HIGHLIGHT_COUNT.get() + 1);

        struct QueuedHighlight {
            weak: Weak<CodeBlock>,
            grammar: &'static Grammar,
        }
        struct ResetOnAbort(Weak<CodeBlock>);
        impl Drop for ResetOnAbort {
            fn drop(&mut self) {
                if let Some(code) = self.0.upgrade()
                    && code.async_highlights.get().is_none()
                {
                    code.highlight_started.store(false, Ordering::Release);
                }
            }
        }
        thread_local! {
            static PENDING_COMPACT_HIGHLIGHTS: RefCell<HashMap<EntityId, Vec<QueuedHighlight>>> =
                RefCell::new(HashMap::new());
        }

        let item = QueuedHighlight {
            weak: Arc::downgrade(self),
            grammar,
        };
        let should_schedule = PENDING_COMPACT_HIGHLIGHTS.with(|queue| {
            let mut queue = queue.borrow_mut();
            let is_new = !queue.contains_key(&view);
            queue.entry(view).or_default().push(item);
            is_new
        });
        if !should_schedule {
            return;
        }

        struct PendingGuard(Option<EntityId>);
        impl PendingGuard {
            fn take(&mut self) -> Option<EntityId> {
                self.0.take()
            }
        }
        impl Drop for PendingGuard {
            fn drop(&mut self) {
                if let Some(view) = self.0.take() {
                    let queued = PENDING_COMPACT_HIGHLIGHTS
                        .with(|queue| queue.borrow_mut().remove(&view))
                        .unwrap_or_default();
                    for item in queued {
                        if let Some(code) = item.weak.upgrade()
                            && code.async_highlights.get().is_none()
                        {
                            code.highlight_started.store(false, Ordering::Release);
                        }
                    }
                }
            }
        }

        let mut pending_guard = PendingGuard(Some(view));
        let async_cx = cx.to_async();
        let bg_executor = cx.background_executor().clone();
        cx.foreground_executor()
            .spawn(async move {
                let Some(view) = pending_guard.take() else {
                    return;
                };
                let queued = PENDING_COMPACT_HIGHLIGHTS
                    .with(|queue| queue.borrow_mut().remove(&view))
                    .unwrap_or_default();
                let mut jobs = Vec::with_capacity(queued.len());
                let mut guards = Vec::with_capacity(queued.len());
                for item in queued {
                    let Some(code) = item.weak.upgrade() else {
                        continue;
                    };
                    if code.async_highlights.get().is_some() {
                        continue;
                    }
                    guards.push(ResetOnAbort(item.weak.clone()));
                    jobs.push((
                        item.weak,
                        Arc::clone(&code.document),
                        item.grammar,
                        Arc::clone(&code.cancel),
                    ));
                }
                if jobs.is_empty() {
                    return;
                }
                let results = bg_executor
                    .spawn(async move {
                        jobs.into_iter()
                            .filter_map(|(weak, document, grammar, cancel)| {
                                if weak.strong_count() == 0 {
                                    return None;
                                }
                                let found = highlight::highlight(&document, grammar, Some(&cancel))
                                    .map(Arc::new);
                                Some((weak, found))
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                let mut any_updated = false;
                for (weak, found) in results {
                    if let Some(code) = weak.upgrade() {
                        let _ = code.async_highlights.set(found);
                        any_updated = true;
                    }
                }
                drop(guards);
                if any_updated {
                    async_cx.update(|cx| cx.notify(view));
                }
            })
            .detach();
    }

    /// `bytes` of a line as drawn, tabs as spaces to their stops, in runs
    /// of one highlight capture.
    pub(super) fn fragment(
        &self,
        line: usize,
        bytes: Range<usize>,
    ) -> (String, Vec<(usize, Option<u16>)>) {
        let spans = self
            .highlights()
            .map_or(&[][..], |highlights| highlights.line(line));
        let source = self.document.line(line);
        let mut column = self.document.column_at(line, bytes.start);
        let mut span = spans.partition_point(|found| found.end as usize <= bytes.start);
        let mut text = String::new();
        let mut runs: Vec<(usize, Option<u16>)> = Vec::new();
        for (index, character) in source[bytes.clone()].char_indices() {
            let offset = bytes.start + index;
            while spans
                .get(span)
                .is_some_and(|found| found.end as usize <= offset)
            {
                span += 1;
            }
            let capture = spans
                .get(span)
                .filter(|found| found.start as usize <= offset)
                .map(|found| found.capture);
            let before = text.len();
            if character == '\t' {
                let cells = TAB_WIDTH - column % TAB_WIDTH;
                text.extend(std::iter::repeat_n(' ', cells));
                column += cells;
            } else {
                text.push(character);
                column += character.width().unwrap_or(1);
            }
            let added = text.len() - before;
            match runs.last_mut() {
                Some(last) if last.1 == capture => last.0 += added,
                _ => runs.push((added, capture)),
            }
        }
        (text, runs)
    }
}

fn has_code_block(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| match block {
        Block::Code(_) => true,
        Block::Quote(inner) => has_code_block(inner),
        Block::List { items, .. } => items.iter().any(|item| has_code_block(&item.blocks)),
        _ => false,
    })
}

fn collect_code_blocks<'a>(blocks: &'a [Block], out: &mut Vec<&'a CodeBlock>) {
    for block in blocks {
        match block {
            Block::Code(code) => out.push(code),
            Block::Quote(inner) => collect_code_blocks(inner, out),
            Block::List { items, .. } => {
                for item in items {
                    collect_code_blocks(&item.blocks, out);
                }
            }
            _ => {}
        }
    }
}

fn attach_full_copy_text(blocks: &mut [Block], full_codes: &[&CodeBlock], index: &mut usize) {
    for block in blocks {
        match block {
            Block::Code(code) => {
                if let Some(full) = full_codes.get(*index)
                    && full.language == code.language
                    && full.document.text().len() > code.document.text().len()
                    && full.document.text().starts_with(code.document.text())
                    && let Some(code_mut) = Arc::get_mut(code)
                {
                    code_mut.copy_text = Some(Arc::from(full.document.text()));
                }
                *index += 1;
            }
            Block::Quote(inner) => attach_full_copy_text(inner, full_codes, index),
            Block::List { items, .. } => {
                for item in items {
                    attach_full_copy_text(&mut item.blocks, full_codes, index);
                }
            }
            _ => {}
        }
    }
}

fn assign_state_tokens(blocks: &mut [Block], tokens: &mut Vec<Arc<()>>, index: &mut usize) {
    for block in blocks {
        match block {
            Block::Code(code) => {
                let token = if let Some(existing) = tokens.get(*index) {
                    Arc::clone(existing)
                } else {
                    let created = Arc::new(());
                    tokens.push(Arc::clone(&created));
                    created
                };
                if let Some(code_mut) = Arc::get_mut(code) {
                    code_mut.state_token = token;
                }
                *index += 1;
            }
            Block::Quote(inner) => assign_state_tokens(inner, tokens, index),
            Block::List { items, .. } => {
                for item in items {
                    assign_state_tokens(&mut item.blocks, tokens, index);
                }
            }
            _ => {}
        }
    }
}

fn max_row_columns(document: &Document) -> usize {
    let has_split_line =
        (0..document.line_count()).any(|line| document.line(line).len() > FRAGMENT_BYTES);
    if !has_split_line {
        return document.columns();
    }
    let mut widest = 0;
    for line in 0..document.line_count() {
        let text = document.line(line);
        if text.len() <= FRAGMENT_BYTES {
            widest = widest.max(document.column_at(line, text.len()));
        } else {
            for bytes in layout::fragments(text) {
                let width =
                    document.column_at(line, bytes.end) - document.column_at(line, bytes.start);
                widest = widest.max(width);
            }
        }
    }
    widest
}

#[derive(Debug)]
pub(crate) struct ListItem {
    /// A task list item's box: whether it is checked.
    pub(crate) task: Option<bool>,
    pub(crate) blocks: Vec<Block>,
}

#[derive(Debug)]
pub(crate) enum FrontMatter {
    /// Ordered key/value fields rendered in a compact two-column table.
    Fields {
        entries: Vec<(String, String)>,
        /// Widest key in monospace display columns, shared across rows.
        key_columns: u16,
    },
    /// Indented YAML fallback preserving interior lines without delimiters.
    Yaml(Arc<CodeBlock>),
}

#[derive(Debug)]
pub(crate) enum Block {
    FrontMatter(FrontMatter),
    Heading(u8, Inline),
    Paragraph(Inline),
    /// One or more consecutive images flowing horizontally in a wrapping row.
    Images(Vec<ImageRef>),
    Code(Arc<CodeBlock>),
    Quote(Vec<Block>),
    List {
        /// The first number of an ordered list.
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    Table {
        alignments: Vec<Alignment>,
        header: Vec<Cell>,
        rows: Vec<Vec<Cell>>,
    },
    Rule,
    /// Block HTML, shown as written.
    Html(String),
}

/// Markdown parsed into blocks and laid out as rows. Slow on a large file
/// with syntax highlighting: run [`Page::parse`] off the UI thread.
#[derive(Debug, Default)]
pub(crate) struct Page {
    /// The parsed blocks the rows were laid out from, for tests.
    #[cfg(test)]
    pub(crate) blocks: Vec<Block>,
    pub(crate) rows: Vec<Row>,
    /// Trailing bottom padding for the Compact look (in pixels).
    pub(super) bottom: f32,
}

impl Page {
    /// Parses `text`, the Markdown file at `path` from the root, for the
    /// Document look (Files preview).
    pub(crate) fn parse(text: &str, path: &str) -> Self {
        let blocks = parse::parse_document_blocks(text, path);
        let mut rows = Vec::new();
        let bottom = layout::flatten(&blocks, layout::LayoutLook::Document, &mut rows);
        Self {
            #[cfg(test)]
            blocks,
            rows,
            bottom,
        }
    }

    /// Parses `text` for the Compact look without a workspace root (prompts,
    /// Skills preview, Chat Info popover, Template Import).
    #[cfg(test)]
    pub(crate) fn parse_compact(text: &str) -> Self {
        Self::parse_compact_with_images(text, CompactImageMode::NoRoot)
    }

    /// Parses `text` for the Compact look under the given image policy.
    pub(crate) fn parse_compact_with_images(text: &str, mode: CompactImageMode) -> Self {
        #[cfg(test)]
        feed::PARSE_COUNT.set(feed::PARSE_COUNT.get() + 1);
        let blocks = parse::parse_compact_blocks(text, mode);
        let mut rows = Vec::new();
        let bottom = layout::flatten(&blocks, layout::LayoutLook::Compact, &mut rows);
        Self {
            #[cfg(test)]
            blocks,
            rows,
            bottom,
        }
    }

    /// Parses `text` for a mounted Compact preview, reusing `code_tokens` by
    /// code-block order so Wrap, horizontal scroll offset and Copy confirmation
    /// survive Show all / Show less toggles while resetting on teardown.
    pub(super) fn parse_compact_with_tokens(text: &str, code_tokens: &mut Vec<Arc<()>>) -> Self {
        #[cfg(test)]
        feed::PARSE_COUNT.set(feed::PARSE_COUNT.get() + 1);
        let mut blocks = parse::parse_compact_blocks(text, CompactImageMode::NoRoot);
        let mut index = 0;
        assign_state_tokens(&mut blocks, code_tokens, &mut index);
        let mut rows = Vec::new();
        let bottom = layout::flatten(&blocks, layout::LayoutLook::Compact, &mut rows);
        Self {
            #[cfg(test)]
            blocks,
            rows,
            bottom,
        }
    }

    /// Parses the first `prefix_len` bytes of `full_text` for a collapsed
    /// Compact preview so layout matches the prefix exactly (including borders,
    /// scrollbars and Setext boundaries), while backing any code block
    /// truncated at the cutoff with its full text for Copy and preserving
    /// interaction tokens across Show all / Show less.
    pub(super) fn parse_compact_clamped(
        full_text: &str,
        prefix_len: usize,
        code_tokens: &mut Vec<Arc<()>>,
    ) -> Self {
        #[cfg(test)]
        feed::PARSE_COUNT.set(feed::PARSE_COUNT.get() + 1);
        let prefix = &full_text[..prefix_len.min(full_text.len())];
        let mut blocks = parse::parse_compact_blocks(prefix, CompactImageMode::NoRoot);
        if has_code_block(&blocks) {
            let full_blocks = parse::parse_compact_blocks(full_text, CompactImageMode::NoRoot);
            let mut full_codes = Vec::new();
            collect_code_blocks(&full_blocks, &mut full_codes);
            let mut index = 0;
            attach_full_copy_text(&mut blocks, &full_codes, &mut index);
        }
        let mut token_index = 0;
        assign_state_tokens(&mut blocks, code_tokens, &mut token_index);
        let mut rows = Vec::new();
        let bottom = layout::flatten(&blocks, layout::LayoutLook::Compact, &mut rows);
        Self {
            #[cfg(test)]
            blocks,
            rows,
            bottom,
        }
    }

    /// The selected text, rows joined by line breaks without one before the
    /// continued piece of a long code line; a table row is taken whole, its
    /// cells joined by tabs. Returns `None` only for a collapsed or
    /// out-of-range selection, preserving `Some("")` when distinct endpoints
    /// cover zero bytes (e.g. across a code-fragment boundary).
    pub(crate) fn selected_text(&self, anchor: Position, head: Position) -> Option<String> {
        let (start, end) = (anchor.min(head), anchor.max(head));
        if start == end || start.row >= self.rows.len() {
            return None;
        }
        let mut copied = String::new();
        let mut emitted = false;
        let last_row = end.row.min(self.rows.len().saturating_sub(1));
        for (offset, line) in self.rows[start.row..=last_row].iter().enumerate() {
            let row = start.row + offset;
            if matches!(line.kind, RowKind::CodeHeader { .. }) {
                continue;
            }
            let text = line.text();
            let range = layout::selected_range(line, row, start, end, &text);
            if emitted && !line.continues() {
                copied.push('\n');
            }
            copied.push_str(&text[range]);
            emitted = true;
        }
        Some(copied)
    }

    /// Whether row continuation and rendered row text match `other`, keeping
    /// existing row/offset selection coordinates valid.
    pub(crate) fn matches_text(&self, other: &Page) -> bool {
        self.rows.len() == other.rows.len()
            && self.rows.iter().zip(&other.rows).all(|(left, right)| {
                matches!(left.kind, RowKind::CodeHeader { .. })
                    == matches!(right.kind, RowKind::CodeHeader { .. })
                    && left.selects_whole_row() == right.selects_whole_row()
                    && left.continues() == right.continues()
                    && left.text() == right.text()
            })
    }

    /// Whether every rendered row (styles, links, markers, code highlights,
    /// layout spacing, and images) matches `other`.
    pub(crate) fn same_rendered(&self, other: &Page) -> bool {
        if self.rows.len() != other.rows.len() {
            return false;
        }
        let mut last_code: Option<(*const CodeBlock, *const CodeBlock)> = None;
        let mut same_code = |a: &Arc<CodeBlock>, b: &Arc<CodeBlock>| {
            let pair = (Arc::as_ptr(a), Arc::as_ptr(b));
            if Arc::ptr_eq(a, b) || last_code == Some(pair) {
                return true;
            }
            let same = a.language == b.language
                && a.document.text() == b.document.text()
                && a.highlights() == b.highlights();
            if same {
                last_code = Some(pair);
            }
            same
        };
        self.rows.iter().zip(&other.rows).all(|(left, right)| {
            if !left.same_layout(right) {
                return false;
            }
            match (&left.kind, &right.kind) {
                (
                    RowKind::FrontMatterField {
                        key: ka,
                        value: va,
                        first: fa,
                        last: la,
                        key_columns: ca,
                    },
                    RowKind::FrontMatterField {
                        key: kb,
                        value: vb,
                        first: fb,
                        last: lb,
                        key_columns: cb,
                    },
                ) => ka == kb && va == vb && fa == fb && la == lb && ca == cb,
                (
                    RowKind::FrontMatterYaml {
                        yaml: a,
                        line: la,
                        bytes: ba,
                    },
                    RowKind::FrontMatterYaml {
                        yaml: b,
                        line: lb,
                        bytes: bb,
                    },
                ) => la == lb && ba == bb && same_code(a, b),
                (RowKind::Heading(la, ia), RowKind::Heading(lb, ib)) => la == lb && ia == ib,
                (RowKind::Paragraph(ia), RowKind::Paragraph(ib)) => ia == ib,
                (RowKind::Images(ia), RowKind::Images(ib)) => ia == ib,
                (RowKind::CodeHeader { code: a }, RowKind::CodeHeader { code: b }) => {
                    same_code(a, b)
                }
                (
                    RowKind::Code {
                        code: a,
                        line: la,
                        bytes: ba,
                    },
                    RowKind::Code {
                        code: b,
                        line: lb,
                        bytes: bb,
                    },
                ) => la == lb && ba == bb && same_code(a, b),
                (
                    RowKind::TableRow {
                        alignments: aa,
                        cells: ca,
                        head: ha,
                        last: la,
                    },
                    RowKind::TableRow {
                        alignments: ab,
                        cells: cb,
                        head: hb,
                        last: lb,
                    },
                ) => ha == hb && la == lb && ca == cb && (Arc::ptr_eq(aa, ab) || aa == ab),
                (RowKind::Rule, RowKind::Rule) => true,
                (RowKind::Html(ha), RowKind::Html(hb)) => ha == hb,
                _ => false,
            }
        })
    }

    /// Every local image the page shows, by its path from the root.
    pub(crate) fn local_images(&self) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut add = |image: &ImageRef| {
            if let Some(path) = image.source.as_local()
                && !found.iter().any(|existing| existing == path)
            {
                found.push(path.to_owned());
            }
        };
        for row in &self.rows {
            match &row.kind {
                RowKind::Images(images) => {
                    for image in images {
                        add(image);
                    }
                }
                RowKind::TableRow { cells, .. } => {
                    for piece in cells.iter().flatten() {
                        if let Piece::Image(image) = piece {
                            add(image);
                        }
                    }
                }
                _ => {}
            }
        }
        found
    }

    /// Every unique remote `https://` image URL referenced in the page.
    pub(crate) fn remote_images(&self) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut add = |image: &ImageRef| {
            if let Some(url) = image.source.as_remote()
                && !found.iter().any(|existing| existing == url)
            {
                found.push(url.to_owned());
            }
        };
        for row in &self.rows {
            match &row.kind {
                RowKind::Images(images) => {
                    for image in images {
                        add(image);
                    }
                }
                RowKind::TableRow { cells, .. } => {
                    for piece in cells.iter().flatten() {
                        if let Piece::Image(image) = piece {
                            add(image);
                        }
                    }
                }
                _ => {}
            }
        }
        found
    }

    /// Indices of rows referencing `url` as a remote image (either in an image
    /// row or inside a table cell), for targeted remeasurement when a fetch settles.
    pub(super) fn rows_with_remote_image(&self, url: &str) -> Vec<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let matches = match &row.kind {
                    RowKind::Images(images) => images
                        .iter()
                        .any(|img| img.source.as_remote() == Some(url)),
                    RowKind::TableRow { cells, .. } => cells.iter().flatten().any(|piece| {
                        matches!(piece, Piece::Image(img) if img.source.as_remote() == Some(url))
                    }),
                    _ => false,
                };
                matches.then_some(index)
            })
            .collect()
    }
}
