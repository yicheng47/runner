use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    div, point, px, Context, FontWeight, Modifiers, MouseButton, Render, TestAppContext, TextRun,
    VisualTestContext, Window,
};
use pulldown_cmark::Alignment;

use super::code::CompactCodeStates;
use super::draw::{
    compact_code_highlights, compact_highlights, openable_links, with_selection, MarkdownLinkHover,
};
use super::feed::{clear_compact_syntax_theme_cache, SYNTAX_THEME_BUILDS};
use super::layout::fragments;
use super::*;
use crate::surfaces::files::syntax::{SyntaxTheme, CAPTURES};
use crate::theme;

fn deep_files() -> Vec<String> {
    const DEEP: usize = 20_000;
    vec![
        format!("{} deep", ">".repeat(DEEP)),
        format!("{}deep", "- ".repeat(DEEP)),
        format!("{}deep", "1. ".repeat(DEEP)),
        format!("{}deep", "> - ".repeat(DEEP)),
    ]
}

/// Run alone in a process by `a_deeply_nested_file_parses_in_a_small_stack`,
/// since a stack overflow aborts the process it happens in.
#[test]
#[ignore = "run by a_deeply_nested_file_parses_in_a_small_stack"]
fn deeply_nested_files_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            for file in deep_files() {
                let page = Page::parse(&file, "deep.md");
                let last = page.rows.last().expect("a row");
                assert_eq!(last.text().trim(), "deep", "{}", &file[..8]);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_deeply_nested_file_parses_in_a_small_stack() {
    let module = module_path!().split_once("::").unwrap().1;
    let name = format!("{module}::deeply_nested_files_on_a_small_stack");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn nesting_past_the_limit_flattens_and_shows_everything() {
    let quotes = format!("{} deep\n", ">".repeat(100));
    let page = Page::parse(&quotes, "a.md");
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].text(), "deep");
    assert_eq!(page.rows[0].quotes as usize, MAX_NESTING);

    let mut lists = String::new();
    for level in 0..40 {
        lists.push_str(&format!("{}- level {level}\n", "  ".repeat(level)));
    }
    lists.push_str(&format!("{}- sibling\n", "  ".repeat(39)));
    let page = Page::parse(&lists, "a.md");
    let text: Vec<String> = page.rows.iter().map(|row| row.text()).collect();
    for level in 0..40 {
        let found = format!("level {level}");
        assert!(
            text.iter().any(|row| row.contains(&found)),
            "{found} in {text:?}"
        );
    }
    assert!(
        page.rows
            .iter()
            .all(|row| row.indent as usize <= MAX_NESTING),
        "indent stays bounded"
    );
    let last = text.last().unwrap();
    assert!(
        last.contains("sibling"),
        "items past the limit keep their order: {text:?}"
    );
    assert!(
        !text.iter().any(|row| row.contains("level 39sibling")),
        "and stay apart: {text:?}"
    );
}

#[test]
fn a_list_at_the_limit_keeps_its_items_text() {
    // Quote, list and item nest in turn, so the limit falls on each.
    for levels in 1..=MAX_NESTING {
        let file = format!("{}deep", "> - ".repeat(levels));
        let page = Page::parse(&file, "a.md");
        assert_eq!(page.rows.last().unwrap().text().trim(), "deep", "{levels}");
    }
    for levels in 1..=MAX_NESTING {
        let file = format!("{}deep", "- ".repeat(levels));
        let page = Page::parse(&file, "a.md");
        assert_eq!(page.rows.last().unwrap().text().trim(), "deep", "{levels}");
    }
}

#[test]
fn nesting_up_to_the_limit_is_unchanged() {
    let quotes = format!("{} kept\n", ">".repeat(MAX_NESTING));
    assert_eq!(
        Page::parse(&quotes, "a.md").rows[0].quotes as usize,
        MAX_NESTING
    );
    let page = Page::parse("- a\n  - b\n", "a.md");
    assert_eq!(page.rows[1].indent, 2);
    assert_eq!(page.rows[1].marker, Some(Marker::Bullet));
}

#[test]
fn links_open_urls_and_files_inside_the_root_only() {
    let from = "docs/guide/README.md";
    assert_eq!(
        route("https://runner.dev/a?b#c", from),
        LinkTarget::Url("https://runner.dev/a?b#c".into())
    );
    assert_eq!(
        route("mailto:a@b.c", from),
        LinkTarget::Url("mailto:a@b.c".into())
    );
    assert_eq!(route("#install", from), LinkTarget::None);
    assert_eq!(route("javascript:alert(1)", from), LinkTarget::None);
    assert_eq!(route("file:///etc/passwd", from), LinkTarget::None);
    assert_eq!(route("C:/Windows/win.ini", from), LinkTarget::None);
    assert_eq!(route("..\\..\\secret", from), LinkTarget::None);
    assert_eq!(
        route("setup.md", from),
        LinkTarget::File("docs/guide/setup.md".into())
    );
    assert_eq!(
        route("./setup.md#step-2", from),
        LinkTarget::File("docs/guide/setup.md".into())
    );
    assert_eq!(
        route("../../crates/a%20b.rs?plain=1", from),
        LinkTarget::File("crates/a b.rs".into())
    );
    assert_eq!(
        route("/Cargo.toml", from),
        LinkTarget::File("Cargo.toml".into())
    );
    assert_eq!(
        route("../../../outside.md", from),
        LinkTarget::None,
        "leaves the root"
    );
    assert_eq!(route("/../outside.md", from), LinkTarget::None);
    assert_eq!(route("../..", from), LinkTarget::None, "the root itself");
    assert_eq!(
        route("img.png", "README.md"),
        LinkTarget::File("img.png".into())
    );
}

fn page(text: &str) -> Page {
    Page::parse(text, "docs/README.md")
}

#[test]
fn headings_paragraphs_and_inline_styles_parse() {
    let page =
        page("# Runner\n\nA *local* **cockpit** with `code`, ~~old~~ and [a guide](guide.md).\n");
    let [Block::Heading(1, title), Block::Paragraph(text)] = &page.blocks[..] else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(title.text, "Runner");
    assert_eq!(text.text, "A local cockpit with code, old and a guide.");
    let style_of = |word: &str| {
        let at = text.text.find(word).unwrap();
        text.styles
            .iter()
            .find(|(range, _)| range.contains(&at))
            .unwrap()
            .1
    };
    assert!(style_of("local").emphasis);
    assert!(style_of("cockpit").strong);
    assert!(style_of("code").code);
    assert!(style_of("old").strike);
    assert!(style_of("guide").link);
    assert_eq!(text.links.len(), 1);
    assert_eq!(&text.text[text.links[0].0.clone()], "a guide");
    assert_eq!(&*text.links[0].1, "guide.md");
}

#[test]
fn lists_task_lists_and_nested_blocks_parse() {
    let page =
        page("- one\n- [x] done\n- [ ] todo\n  - nested\n\n3. three\n4. four\n\n> quoted\n\n---\n");
    let Block::List { start: None, items } = &page.blocks[0] else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].task, None);
    assert_eq!(items[1].task, Some(true));
    assert_eq!(items[2].task, Some(false));
    let Block::Paragraph(text) = &items[1].blocks[0] else {
        panic!("{:?}", items[1].blocks);
    };
    assert_eq!(text.text, "done");
    assert!(
        matches!(items[2].blocks[1], Block::List { .. }),
        "{:?}",
        items[2].blocks
    );
    let Block::List {
        start: Some(3),
        items,
    } = &page.blocks[1]
    else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(items.len(), 2);
    assert!(
        matches!(&page.blocks[2], Block::Quote(inner) if matches!(inner[0], Block::Paragraph(_)))
    );
    assert!(matches!(page.blocks[3], Block::Rule));
}

#[test]
fn code_blocks_are_highlighted_as_their_language() {
    let page = page("```rust\nfn main() {}\n```\n\n```\nplain\n```\n\n    indented\n");
    let Block::Code(rust) = &page.blocks[0] else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(rust.document.line(0), "fn main() {}");
    assert_eq!(rust.document.line_count(), 1);
    let spans = rust.highlights.as_ref().expect("highlighted").line(0);
    assert_eq!(
        crate::surfaces::files::syntax::CAPTURES[spans[0].capture as usize],
        "keyword"
    );
    let Block::Code(plain) = &page.blocks[1] else {
        panic!("{:?}", page.blocks);
    };
    assert!(plain.highlights.is_none());
    assert!(matches!(&page.blocks[2], Block::Code(code) if code.document.line(0) == "indented"));
}

#[test]
fn tables_keep_their_alignment_and_cells() {
    let page = page("| Role | Slots |\n| :--- | ---: |\n| **coder** | 1 |\n| reviewer | 2 |\n");
    let Block::Table {
        alignments,
        header,
        rows,
    } = &page.blocks[0]
    else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(alignments, &[Alignment::Left, Alignment::Right]);
    assert_eq!(
        header
            .iter()
            .map(|cell| cell_text(cell))
            .collect::<Vec<_>>(),
        ["Role", "Slots"]
    );
    assert_eq!(rows.len(), 2);
    let [Piece::Text(coder)] = &rows[0][0][..] else {
        panic!("{:?}", rows[0][0]);
    };
    assert_eq!(coder.text, "coder");
    assert!(coder.styles[0].1.strong);
}

#[test]
fn html_shows_as_text_and_footnotes_and_math_stay_as_written() {
    let page = page("<div align=\"center\">\n  <b>hi</b>\n</div>\n\nInline <kbd>⌘</kbd> key.\n\nA note[^1] and $x$.\n\n[^1]: The note.\n");
    let Block::Html(html) = &page.blocks[0] else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(html, "<div align=\"center\">\n  <b>hi</b>\n</div>");
    let Block::Paragraph(text) = &page.blocks[1] else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(text.text, "Inline <kbd>⌘</kbd> key.");
    let Block::Paragraph(text) = &page.blocks[2] else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(text.text, "A note[^1] and $x$.");
    assert!(matches!(&page.blocks[3], Block::Paragraph(text) if text.text == "[^1]: The note."));
}

#[test]
fn local_images_stand_alone_and_remote_ones_show_their_alt_text() {
    let page = page(
        "Intro\n![Shot](../assets/shot.png)\nafter\n\n![badge](https://img.shields.io/x.svg) [![ci](https://x/ci.svg)](https://x)\n\n![up](../../escape.png)\n",
    );
    let kinds: Vec<_> = page
        .blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(text) => format!("p:{}", text.text),
            Block::Images(images) => {
                let items: Vec<_> = images
                    .iter()
                    .map(|image| match &image.source {
                        MarkdownImageSource::Local(path) => format!("local:{path}:{}", image.alt),
                        MarkdownImageSource::Remote(url) => format!("remote:{url}:{}", image.alt),
                        MarkdownImageSource::Blocked { raw, reason } => {
                            format!("blocked:{reason:?}:{raw}:{}", image.alt)
                        }
                    })
                    .collect();
                format!("imgs:[{}]", items.join(","))
            }
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "p:Intro ",
            "imgs:[local:assets/shot.png:Shot]",
            "p: after",
            "imgs:[remote:https://img.shields.io/x.svg:badge,remote:https://x/ci.svg:ci]",
            "imgs:[blocked:EscapesRoot:../../escape.png:up]",
        ]
    );
    assert_eq!(page.local_images(), ["assets/shot.png"]);
    assert_eq!(
        page.remote_images(),
        ["https://img.shields.io/x.svg", "https://x/ci.svg"]
    );
}

#[test]
fn images_are_recognised_by_their_extension() {
    assert_eq!(image_format("a/b.PNG"), Some(gpui::ImageFormat::Png));
    assert_eq!(image_format("logo.svg"), Some(gpui::ImageFormat::Svg));
    assert_eq!(image_format("notes.txt"), None);
    assert_eq!(image_format("noext"), None);
}

#[test]
fn loose_task_items_keep_their_boxes() {
    let page = page("- [x] done\n\n  more about it\n\n- [ ] next\n");
    let Block::List { items, .. } = &page.blocks[0] else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(
        items.iter().map(|item| item.task).collect::<Vec<_>>(),
        [Some(true), Some(false)]
    );
    let texts: Vec<_> = items
        .iter()
        .flat_map(|item| &item.blocks)
        .map(|block| match block {
            Block::Paragraph(text) => text.text.clone(),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(texts, ["done", "more about it", "next"], "no literal [x]");
    let markers: Vec<_> = page.rows.iter().map(|row| row.marker).collect();
    assert_eq!(
        markers,
        [Some(Marker::Task(true)), None, Some(Marker::Task(false))]
    );
}

#[test]
fn linked_and_table_images_stay_images() {
    let page = page(
        "[![Shot](shot.png)](guide.md) after\n\n| Logo | Name |\n| --- | --- |\n| ![Logo](logo.svg) | Runner |\n",
    );
    let Block::Images(images) = &page.blocks[0] else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(
        images,
        &[ImageRef {
            source: MarkdownImageSource::Local("docs/shot.png".into()),
            alt: "Shot".into(),
            link: Some(Arc::from("guide.md")),
        }]
    );
    assert!(matches!(&page.blocks[1], Block::Paragraph(text) if text.text == " after"));
    let Block::Table { rows, .. } = &page.blocks[2] else {
        panic!("{:?}", page.blocks);
    };
    assert!(matches!(
        &rows[0][0][..],
        [Piece::Image(image)] if image.source == MarkdownImageSource::Local("docs/logo.svg".into())
    ));
    assert_eq!(page.local_images(), ["docs/shot.png", "docs/logo.svg"]);
}

#[test]
fn long_blocks_lay_out_as_a_row_each() {
    let mut text = String::from("```\n");
    for line in 0..1000 {
        text.push_str(&format!("line {line}\n"));
    }
    text.push_str("```\n\n");
    for item in 0..50 {
        text.push_str(&format!("- item {item}\n"));
    }
    text.push_str("\n| a |\n| - |\n| 1 |\n| 2 |\n\n> quoted\n>\n> - inside\n");
    let page = page(&text);
    let code = page
        .rows
        .iter()
        .filter(|row| matches!(row.kind, RowKind::Code { .. }))
        .count();
    assert_eq!(code, 1000);
    assert!(matches!(page.rows[0].kind, RowKind::CodeHeader { .. }));
    assert_eq!(page.rows[1000].text(), "line 999");
    let bullets = page
        .rows
        .iter()
        .filter(|row| row.marker == Some(Marker::Bullet))
        .count();
    assert_eq!(bullets, 51, "50 items and the quoted one");
    let table: Vec<_> = page
        .rows
        .iter()
        .filter_map(|row| match &row.kind {
            RowKind::TableRow { head, last, .. } => Some((*head, *last)),
            _ => None,
        })
        .collect();
    assert_eq!(table, [(true, false), (false, false), (false, true)]);
    let quoted: Vec<_> = page.rows.iter().filter(|row| row.quotes == 1).collect();
    assert_eq!(quoted.len(), 2);
    assert_eq!(quoted[1].indent, 1);
}

#[test]
fn a_selection_copies_rows_and_marks_only_its_bytes() {
    let runs = |lens: &[usize]| {
        lens.iter()
            .map(|len| TextRun {
                len: *len,
                font: gpui::font("x"),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect::<Vec<_>>()
    };
    let marked = with_selection(runs(&[4, 6]), 2..7, gpui::white());
    assert_eq!(
        marked
            .iter()
            .map(|run| (run.len, run.background_color.is_some()))
            .collect::<Vec<_>>(),
        [(2, false), (2, true), (3, true), (3, false)]
    );
    assert_eq!(with_selection(runs(&[4]), 0..0, gpui::white()).len(), 1);
}

#[test]
fn a_long_code_line_splits_into_rows_that_copy_back_whole() {
    let line = "é\t".repeat(600) + "end";
    let pieces = fragments(&line);
    assert!(pieces.len() > 1);
    assert!(pieces.iter().all(|piece| piece.len() <= FRAGMENT_BYTES + 4));
    assert_eq!(pieces.first().unwrap().start, 0);
    assert_eq!(pieces.last().unwrap().end, line.len());
    assert!(pieces.windows(2).all(|pair| pair[0].end == pair[1].start));
    let empty = fragments("");
    assert!(
        empty.len() == 1 && empty[0].is_empty(),
        "an empty line is one row"
    );
    // A combining mark stays with its base.
    let marks = format!("{}e\u{301}x", "a".repeat(FRAGMENT_BYTES - 1));
    assert_eq!(fragments(&marks)[0], 0..FRAGMENT_BYTES + 2);

    let page = page(&format!("```\n{line}\nnext\n```\n"));
    let rows = page.rows.len();
    assert_eq!(rows, pieces.len() + 2);
    assert!(matches!(page.rows[0].kind, RowKind::CodeHeader { .. }));
    assert_eq!(page.rows[0].text(), "");
    // Tabs keep their stops across a split: every piece expands as the
    // whole line would.
    let drawn: String = (1..=pieces.len())
        .map(|row| page.rows[row].text())
        .collect();
    assert_eq!(drawn, "é   ".repeat(600) + "end");
    let view_text = page
        .selected_text(
            Position { row: 0, offset: 0 },
            Position {
                row: rows - 1,
                offset: page.rows[rows - 1].text().len(),
            },
        )
        .unwrap();
    assert_eq!(view_text, format!("{drawn}\nnext"));
}

#[test]
fn link_text_on_both_sides_of_a_linked_image_stays_linked() {
    let page = page(
        "[before ![image](image.png) after](guide.md)\n\n| x |\n| - |\n| [a ![i](i.png) b](t.md) |\n",
    );
    let [Block::Paragraph(before), Block::Images(images), Block::Paragraph(after), Block::Table { rows, .. }] =
        &page.blocks[..]
    else {
        panic!("{:?}", page.blocks);
    };
    assert_eq!(before.text, "before ");
    assert_eq!(before.links, [(0..7, Arc::from("guide.md"))]);
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].link.as_deref(), Some("guide.md"));
    assert_eq!(after.text, " after");
    assert_eq!(after.links, [(0..6, Arc::from("guide.md"))]);
    let [Piece::Text(a), Piece::Image(i), Piece::Text(b)] = &rows[0][0][..] else {
        panic!("{:?}", rows[0][0]);
    };
    assert_eq!(a.links, [(0..2, Arc::from("t.md"))]);
    assert_eq!(i.link.as_deref(), Some("t.md"));
    assert_eq!(b.links, [(0..2, Arc::from("t.md"))]);
}

// ── Compact look tests (#1342) ─────────────────────────────────────────

#[test]
fn compact_soft_breaks_split_into_one_row_per_line_with_styles_and_links() {
    let source = "First **bold\nsecond** line\n[link\npart](https://example.com)";
    let compact = Page::parse_compact(source);
    assert_eq!(compact.rows.len(), 4);
    assert_eq!(
        compact.rows.iter().map(Row::text).collect::<Vec<_>>(),
        ["First bold", "second line", "link", "part"]
    );
    assert_eq!(compact.rows[0].top, 6.);
    assert_eq!(compact.rows[1].top, 0.);
    assert_eq!(compact.rows[2].top, 0.);
    assert_eq!(compact.rows[3].top, 0.);

    let RowKind::Paragraph(line0) = &compact.rows[0].kind else {
        panic!("{:?}", compact.rows[0]);
    };
    let RowKind::Paragraph(line1) = &compact.rows[1].kind else {
        panic!("{:?}", compact.rows[1]);
    };
    let RowKind::Paragraph(line2) = &compact.rows[2].kind else {
        panic!("{:?}", compact.rows[2]);
    };
    let RowKind::Paragraph(line3) = &compact.rows[3].kind else {
        panic!("{:?}", compact.rows[3]);
    };
    assert!(line0
        .styles
        .iter()
        .any(|(r, s)| &line0.text[r.clone()] == "bold" && s.strong));
    assert!(line1
        .styles
        .iter()
        .any(|(r, s)| &line1.text[r.clone()] == "second" && s.strong));
    assert_eq!(line2.links, [(0..4, Arc::from("https://example.com"))]);
    assert_eq!(line3.links, [(0..4, Arc::from("https://example.com"))]);
    assert!(
        Arc::ptr_eq(&line2.links[0].1, &line3.links[0].1),
        "multi-line link destination should be shared across row slices"
    );

    // Document keeps soft breaks as spaces in a single row.
    let document = page("First line\nsecond line");
    assert_eq!(document.rows.len(), 1);
    assert_eq!(document.rows[0].text(), "First line second line");
}

#[test]
fn compact_multiline_link_shares_one_destination_allocation_across_all_rows() {
    let url = format!("https://example.com/{}", "segment/".repeat(64));
    let label = (0..12)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let source = format!("[{label}]({url})");
    let compact = Page::parse_compact(&source);
    assert_eq!(compact.rows.len(), 12);
    let RowKind::Paragraph(first) = &compact.rows[0].kind else {
        panic!("{:?}", compact.rows[0]);
    };
    let shared = &first.links[0].1;
    assert_eq!(&**shared, url);
    for (i, row) in compact.rows.iter().enumerate() {
        let RowKind::Paragraph(inline) = &row.kind else {
            panic!("row {i}: {row:?}");
        };
        assert_eq!(inline.links.len(), 1);
        assert!(
            Arc::ptr_eq(shared, &inline.links[0].1),
            "row {i} cloned the link destination instead of sharing it"
        );
        let (ranges, urls) = openable_links(&inline.links);
        assert_eq!(ranges.len(), 1);
        assert_eq!(urls.len(), 1);
        assert!(
            Arc::ptr_eq(shared, &urls[0]),
            "row {i} clickable link preparation cloned the destination instead of sharing Arc<str>"
        );
    }
}

#[test]
fn loose_task_checklist_preserves_every_box_and_paragraph_in_linear_time() {
    let source = (0..2000)
        .map(|i| {
            let box_char = if i % 2 == 0 { 'x' } else { ' ' };
            format!("- [{box_char}] item {i}\n\n  detail {i}\n\n")
        })
        .collect::<String>();
    let compact = Page::parse_compact(&source);
    assert_eq!(compact.rows.len(), 4000);
    assert_eq!(compact.rows[0].marker, Some(Marker::Task(true)));
    assert_eq!(compact.rows[0].text(), "item 0");
    assert_eq!(compact.rows[1].marker, None);
    assert_eq!(compact.rows[1].text(), "detail 0");
    assert_eq!(compact.rows[3998].marker, Some(Marker::Task(false)));
    assert_eq!(compact.rows[3998].text(), "item 1999");
    assert_eq!(compact.rows[3999].text(), "detail 1999");
}

#[test]
fn compact_nested_lists_task_boxes_and_h4_to_h6_parse_and_lay_out() {
    let source = concat!(
        "#### Heading 4\n\n",
        "##### Heading 5\n\n",
        "###### Heading 6\n\n",
        "- top\n",
        "  - child\n",
        "    - grandchild\n",
        "- [x] done\n",
        "- [ ] todo\n",
    );
    let compact = Page::parse_compact(source);
    assert!(matches!(&compact.rows[0].kind, RowKind::Heading(4, i) if i.text == "Heading 4"));
    assert!(matches!(&compact.rows[1].kind, RowKind::Heading(5, i) if i.text == "Heading 5"));
    assert!(matches!(&compact.rows[2].kind, RowKind::Heading(6, i) if i.text == "Heading 6"));
    assert_eq!(compact.rows[0].top, 8.);
    assert_eq!(compact.rows[1].top, 8.);
    assert_eq!(compact.rows[2].top, 8.);

    let list_rows: Vec<_> = compact.rows[3..]
        .iter()
        .map(|row| (row.indent, row.marker, row.top, row.text()))
        .collect();
    assert_eq!(
        list_rows,
        [
            (1, Some(Marker::Bullet), 6., "top".into()),
            (2, Some(Marker::Bullet), 4., "child".into()),
            (3, Some(Marker::Bullet), 4., "grandchild".into()),
            (1, Some(Marker::Task(true)), 4., "done".into()),
            (1, Some(Marker::Task(false)), 4., "todo".into()),
        ]
    );
    assert_eq!(compact.bottom, 6.);
}

#[test]
fn compact_commonmark_rules_setext_heading_indented_code_literal_stars_and_multiline_quote() {
    let source = concat!(
        "Summary\n---\n\n",
        "    let indented = 1;\n\n",
        "2 * 3 * 4 and \\*escaped\\*\n\n",
        "> line one\n> line two\n\n",
        "```rust\nfn main() {}\n```\n",
    );
    let compact = Page::parse_compact(source);
    assert!(matches!(&compact.rows[0].kind, RowKind::Heading(2, i) if i.text == "Summary"));
    assert_eq!(compact.rows[0].top, 12.);

    assert!(matches!(
        &compact.rows[1].kind,
        RowKind::CodeHeader { code } if code.language.is_none()
    ));
    assert_eq!(compact.rows[1].top, 8.);
    assert!(matches!(
        &compact.rows[2].kind,
        RowKind::Code { code, line: 0, .. }
            if code.document.line(0) == "let indented = 1;" && code.highlights().is_none()
    ));
    assert_eq!(compact.rows[2].top, 0.);

    let RowKind::Paragraph(math) = &compact.rows[3].kind else {
        panic!("{:?}", compact.rows[3]);
    };
    assert_eq!(math.text, "2 * 3 * 4 and *escaped*");
    assert!(math.styles.iter().all(|(_, style)| !style.emphasis));
    assert_eq!(compact.rows[3].top, 8.);

    assert_eq!(compact.rows[4].quotes, 1);
    assert_eq!(compact.rows[4].text(), "line one");
    assert_eq!(compact.rows[4].top, 8.);
    assert_eq!(compact.rows[4].inner_top, 0.);
    assert_eq!(compact.rows[5].quotes, 1);
    assert_eq!(compact.rows[5].text(), "line two");
    assert_eq!(compact.rows[5].top, 0.);
    assert_eq!(compact.rows[5].inner_top, 0.);

    assert!(matches!(
        &compact.rows[6].kind,
        RowKind::CodeHeader { code } if code.language.as_deref() == Some("rust")
    ));
    assert_eq!(compact.rows[6].top, 8.);
    assert!(matches!(
        &compact.rows[7].kind,
        RowKind::Code { code, line: 0, .. }
            if code.document.line(0) == "fn main() {}"
                && code.highlights().is_none()
                && code.pending_grammar().is_some()
    ));
    assert_eq!(compact.rows[7].top, 0.);
    assert_eq!(compact.bottom, 8.);
}

#[test]
fn compact_images_render_as_alt_text_without_disk_access() {
    let source = concat!(
        "![Shot](assets/shot.png)\n\n",
        "[![Linked](logo.svg)](https://example.com) and ![Remote](https://img.example/x.png)\n\n",
        "| Icon | Label |\n| --- | --- |\n| ![CellImg](icon.png) | Runner |\n",
    );
    let compact = Page::parse_compact(source);
    // Without a workspace root, relative local paths never enter local_images
    // (zero disk access), while https:// becomes a non-fetching Remote chip.
    assert!(compact.local_images().is_empty());
    assert_eq!(compact.remote_images(), ["https://img.example/x.png"]);
    assert_eq!(compact.rows[0].text(), "Shot");
    assert_eq!(compact.rows[1].text(), "Linked and ");
    let RowKind::Paragraph(linked) = &compact.rows[1].kind else {
        panic!("{:?}", compact.rows[1]);
    };
    assert_eq!(linked.links, [(0..6, Arc::from("https://example.com"))]);
    assert!(matches!(
        &compact.rows[2].kind,
        RowKind::Images(images) if images.len() == 1
            && images[0].source == MarkdownImageSource::Remote("https://img.example/x.png".into())
            && images[0].alt == "Remote"
    ));
    assert_eq!(compact.rows[2].text(), "");
    assert_eq!(compact.rows[4].text(), "CellImg\tRunner");
}

#[test]
fn compact_links_route_only_http_https_and_mailto() {
    assert_eq!(
        route_web("https://runner.dev/a?b#c"),
        LinkTarget::Url("https://runner.dev/a?b#c".into())
    );
    assert_eq!(
        route_web("  http://example.com  "),
        LinkTarget::Url("http://example.com".into())
    );
    assert_eq!(
        route_web("HTTPS://EXAMPLE.COM"),
        LinkTarget::Url("HTTPS://EXAMPLE.COM".into())
    );
    assert_eq!(
        route_web("mailto:a@b.c"),
        LinkTarget::Url("mailto:a@b.c".into())
    );
    assert_eq!(route_web("file:///etc/hosts"), LinkTarget::None);
    assert_eq!(route_web("javascript:alert(1)"), LinkTarget::None);
    assert_eq!(route_web("data:text/plain,hi"), LinkTarget::None);
    assert_eq!(route_web("C:/Windows/win.ini"), LinkTarget::None);
    assert_eq!(route_web("#heading"), LinkTarget::None);
    assert_eq!(route_web("guide.md"), LinkTarget::None);
    assert_eq!(route_web("/Cargo.toml"), LinkTarget::None);
    assert_eq!(route_web("../secret"), LinkTarget::None);
    assert_eq!(route_web(""), LinkTarget::None);
}

#[test]
fn compact_selection_copies_paragraphs_table_rows_and_code_lines() {
    let long_code = "a".repeat(FRAGMENT_BYTES + 20);
    let source = format!(
        "Intro line\nSecond line\n\n| Key | Val |\n| --- | --- |\n| one | two |\n\n```\n{long_code}\nlast\n```\n"
    );
    let feed = FeedMarkdown::new(&source);
    let rows: Vec<String> = feed.page().rows.iter().map(Row::text).collect();
    // Row 0: Intro line, Row 1: Second line, Row 2: Key\tVal, Row 3: one\ttwo,
    // Row 4: CodeHeader (""), Row 5..=6: long_code split into 2 fragments, Row 7: last.
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[2], "Key\tVal");
    assert_eq!(rows[3], "one\ttwo");
    assert_eq!(rows[4], "");
    assert!(feed.page().rows[6].continues());

    // Reverse selection from row 7 offset 4 back to row 1 offset 7 skips the header row.
    let sel = FeedSelection {
        event_id: "e1".into(),
        anchor: Position { row: 7, offset: 4 },
        head: Position { row: 1, offset: 7 },
    };
    assert_eq!(
        feed.selected_text(&sel).as_deref(),
        Some(format!("line\nKey\tVal\none\ttwo\n{long_code}\nlast").as_str())
    );

    // Selecting any non-empty span inside a table row selects the whole row, tab-separated.
    let table_sel = FeedSelection {
        event_id: "e1".into(),
        anchor: Position { row: 3, offset: 0 },
        head: Position { row: 3, offset: 1 },
    };
    assert_eq!(feed.selected_text(&table_sel).as_deref(), Some("one\ttwo"));

    // Equal anchor and head yields None.
    let empty_sel = FeedSelection {
        event_id: "e1".into(),
        anchor: Position { row: 0, offset: 2 },
        head: Position { row: 0, offset: 2 },
    };
    assert_eq!(feed.selected_text(&empty_sel), None);

    // Distinct endpoints spanning zero bytes across a 512-byte code fragment
    // boundary keep Files' Some("") semantics in Page::selected_text while
    // FeedMarkdown filters empty copies out.
    let frag0_len = feed.page().rows[5].text().len();
    let boundary_start = Position {
        row: 5,
        offset: frag0_len,
    };
    let boundary_end = Position { row: 6, offset: 0 };
    assert_eq!(
        feed.page().selected_text(boundary_start, boundary_end),
        Some(String::new())
    );
    assert_eq!(
        feed.selected_text(&FeedSelection {
            event_id: "e1".into(),
            anchor: boundary_start,
            head: boundary_end,
        }),
        None
    );
}

#[test]
fn compact_selection_across_lists_omits_list_markers_matching_files() {
    let source = "# **Title**\n\n- one `code`\n- [x] done\n2. two\n\nParagraph";
    let feed = FeedMarkdown::new(source);
    assert_eq!(
        feed.page().rows.iter().map(Row::text).collect::<Vec<_>>(),
        ["Title", "one code", "done", "two", "Paragraph"]
    );
    let sel = FeedSelection {
        event_id: "e1".into(),
        anchor: Position { row: 4, offset: 4 },
        head: Position { row: 1, offset: 4 },
    };
    assert_eq!(
        feed.selected_text(&sel).as_deref(),
        Some("code\ndone\ntwo\nPara")
    );
}

#[test]
fn link_hover_returns_when_reentering_a_cached_line() {
    let mut hover = MarkdownLinkHover::default();
    assert!(hover.set_link("line-a", Some(1)));
    assert!(hover.set_line_active("line-a", true));
    assert_eq!(hover.link_for("line-a"), Some(1));

    assert!(hover.set_line_active("line-a", false));
    assert_eq!(hover.link_for("line-a"), None);
    assert!(hover.set_link("line-b", Some(0)));
    assert!(hover.set_line_active("line-b", true));
    assert_eq!(hover.link_for("line-b"), Some(0));

    assert!(hover.set_line_active("line-b", false));
    assert!(hover.set_line_active("line-a", true));
    assert_eq!(hover.link_for("line-a"), Some(1));
}

#[test]
fn compact_inline_markers_recurse_and_code_overrides_outer_weight() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let page = Page::parse_compact("**`runner-app` is the binary**");
    let RowKind::Paragraph(inline) = &page.rows[0].kind else {
        panic!("{:?}", page.rows[0]);
    };
    assert_eq!(inline.text, "runner-app is the binary");
    let highlights = compact_highlights(inline, None, 0..0, theme::raised());
    let code = highlights
        .iter()
        .find(|(range, _)| range.contains(&0))
        .map(|(_, style)| style)
        .expect("inline code style");
    assert_eq!(code.font_weight, Some(FontWeight::NORMAL));
    assert_eq!(code.color, Some(theme::accent()));
    assert_eq!(code.background_color, Some(theme::raised()));
    let bold = highlights
        .iter()
        .find(|(range, _)| range.contains(&12))
        .map(|(_, style)| style)
        .expect("outer bold style");
    assert_eq!(bold.font_weight, Some(FontWeight::SEMIBOLD));
}

#[test]
fn compact_inline_links_nest_in_strong_but_stay_literal_inside_code() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let page = Page::parse_compact("**[Runner](https://example.com)** and `[literal](url)`");
    let RowKind::Paragraph(inline) = &page.rows[0].kind else {
        panic!("{:?}", page.rows[0]);
    };
    assert_eq!(inline.text, "Runner and [literal](url)");
    assert_eq!(inline.links, vec![(0..6, Arc::from("https://example.com"))]);
    let unhovered = compact_highlights(inline, None, 0..0, theme::raised());
    let link = unhovered
        .iter()
        .find(|(range, _)| range.contains(&0))
        .map(|(_, style)| style)
        .expect("link style");
    assert_eq!(link.font_weight, Some(FontWeight::SEMIBOLD));
    assert_eq!(
        link.underline.unwrap().color,
        Some(theme::with_alpha(theme::accent(), 0.4))
    );
    let hovered = compact_highlights(inline, Some(0..6), 0..0, theme::raised());
    let hovered_link = hovered
        .iter()
        .find(|(range, _)| range.contains(&0))
        .map(|(_, style)| style)
        .expect("hovered link style");
    assert_eq!(hovered_link.underline.unwrap().color, Some(theme::accent()));
}

#[test]
fn compact_block_margins_match_the_spec_table() {
    let page = Page::parse_compact(concat!(
        "# H1\n\n",
        "## H2\n\n",
        "### H3\n\n",
        "Para A\n\n",
        "Para B\n\n",
        "- item 1\n- item 2\n\n",
        "---\n\n",
        "> quoted\n\n",
        "```\ncode\n```\n\n",
        "| a |\n| - |\n| 1 |\n",
    ));
    let tops: Vec<f32> = page.rows.iter().map(|row| row.top).collect();
    assert_eq!(
        tops,
        [
            12., // H1: (12, 6)
            12., // H2: max(6, 12) = 12, bottom 4
            8.,  // H3: max(4, 8) = 8, bottom 4
            6.,  // Para A: max(4, 6) = 6, bottom 6
            12., // Para B: Para+Para = 6+6 = 12, bottom 6
            6.,  // item 1: max(6, 6) = 6
            4.,  // item 2: list+list = 4, bottom 6
            12., // Rule: max(6, 12) = 12, bottom 12
            12., // Quote: max(12, 8) = 12, bottom 8
            8.,  // Code header: max(8, 8) = 8
            0.,  // Code line: 0, bottom 8
            8.,  // Table head: max(8, 8) = 8
            0.,  // Table body: 0, bottom 8
        ]
    );
    assert_eq!(page.bottom, 8.);
}

struct MarkdownWrapTest;

struct MarkdownSpacingTest;

struct MarkdownDragTest {
    feed: FeedMarkdown,
    handler: FeedSelectionHandler,
}

struct MarkdownLinkDragTest {
    feed: FeedMarkdown,
    handler: FeedSelectionHandler,
}

impl Render for MarkdownWrapTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(280.))
            .debug_selector(|| "COMPACT_WRAP_CONTAINER".into())
            .child(render_compact(
                "wrap-test",
                concat!(
                    "A narrow feed line with **styled text**, `inline code`, and [a link whose label also needs to wrap](https://example.com) before the final words.\n\n",
                    "| Name | Meaning |\n| --- | :---: |\n",
                    "| a long description that cannot fit on one line of a narrow column | `an_unbroken_inline_code_value_far_longer_than_its_column` |\n\n",
                    "```\n",
                    "let very_long_code_identifier_that_must_wrap_inside_a_narrow_compact_feed = 1234567890;\n",
                    "```\n",
                ),
                cx.entity_id(),
                cx,
            ))
    }
}

impl Render for MarkdownSpacingTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().child(
            div()
                .w(px(280.))
                .debug_selector(|| "COMPACT_SPACING_CONTAINER".into())
                .child(render_compact(
                    "spacing-test",
                    "First paragraph\n\nSecond paragraph\n\n# Heading",
                    cx.entity_id(),
                    cx,
                )),
        )
    }
}

impl Render for MarkdownDragTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().w(px(280.)).child(self.feed.render_all(
            "drag-test",
            cx.entity_id(),
            None,
            theme::raised(),
            Some(&self.handler),
            None,
            None,
            cx,
        ))
    }
}

impl Render for MarkdownLinkDragTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().w(px(320.)).child(self.feed.render_all(
            "link-drag-test",
            cx.entity_id(),
            None,
            theme::raised(),
            Some(&self.handler),
            None,
            None,
            cx,
        ))
    }
}

#[test]
fn inline_markdown_table_and_code_wrap_inside_a_narrow_feed() {
    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, _| MarkdownWrapTest);
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(window.into(), &cx);
    let container = window
        .debug_bounds("COMPACT_WRAP_CONTAINER")
        .expect("container bounds");
    let paragraph = window
        .debug_bounds("COMPACT_MD_TEXT wrap-test 0")
        .expect("paragraph bounds");
    assert_eq!(container.size.width, px(280.));
    assert!(paragraph.size.height > px(20.));

    for (cell, piece) in [
        ("COMPACT_MD_CELL 2-0", "COMPACT_MD_CELL_PIECE 2-0-0"),
        ("COMPACT_MD_CELL 2-1", "COMPACT_MD_CELL_PIECE 2-1-0"),
    ] {
        let cell_bounds = window.debug_bounds(cell).expect(cell);
        let piece_bounds = window.debug_bounds(piece).expect(piece);
        assert!(
            piece_bounds.left() >= cell_bounds.left()
                && piece_bounds.right() <= cell_bounds.right(),
            "{piece} is {piece_bounds:?}, outside {cell_bounds:?}"
        );
    }
    let header_cell = window.debug_bounds("COMPACT_MD_CELL 1-0").unwrap();
    let wrapped_cell = window.debug_bounds("COMPACT_MD_CELL 2-0").unwrap();
    assert!(wrapped_cell.size.height > header_cell.size.height);

    let code_line = window
        .debug_bounds("COMPACT_MD_TEXT wrap-test 4")
        .expect("code line bounds");
    assert!(code_line.right() <= container.right());
    assert!(
        code_line.size.height > px(20.),
        "long code line should wrap: {code_line:?}"
    );
}

#[test]
fn markdown_layout_collapses_adjacent_block_margins() {
    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, _| MarkdownSpacingTest);
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(window.into(), &cx);
    let first = window.debug_bounds("COMPACT_MD_ROW 0").unwrap();
    let second = window.debug_bounds("COMPACT_MD_ROW 1").unwrap();
    let heading = window.debug_bounds("COMPACT_MD_ROW 2").unwrap();
    let body = window.debug_bounds("COMPACT_SPACING_CONTAINER").unwrap();

    assert_eq!(
        second.origin.y - first.origin.y - first.size.height,
        px(12.)
    );
    assert_eq!(
        heading.origin.y - second.origin.y - second.size.height,
        px(12.)
    );
    assert_eq!(
        body.origin.y + body.size.height - heading.origin.y - heading.size.height,
        px(6.)
    );
}

#[test]
fn markdown_drag_maps_pointer_positions_to_feed_offsets() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let recorded = events.clone();
    let handler = FeedSelectionHandler::new(move |phase, event_id, position, _, _| {
        recorded
            .borrow_mut()
            .push((phase, event_id.to_owned(), position));
    });
    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, _| MarkdownDragTest {
        feed: FeedMarkdown::new("Select this sentence"),
        handler,
    });
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(window.into(), &cx);
    let line = window.debug_bounds("COMPACT_MD_TEXT drag-test 0").unwrap();
    let start = point(
        line.origin.x + px(1.),
        line.origin.y + line.size.height / 2.,
    );
    let end = point(
        line.origin.x + line.size.width.min(px(80.)),
        line.origin.y + line.size.height / 2.,
    );
    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());

    let events = events.borrow();
    assert_eq!(
        events[0],
        (
            FeedSelectionPhase::Begin,
            "drag-test".into(),
            Position { row: 0, offset: 0 }
        )
    );
    assert!(events.iter().any(|(phase, event_id, position)| {
        *phase == FeedSelectionPhase::Extend
            && event_id == "drag-test"
            && position.row == 0
            && position.offset > 0
    }));
    assert_eq!(events.last().unwrap().0, FeedSelectionPhase::End);
}

#[test]
fn compact_drag_over_link_opens_nothing_and_click_opens_only_web_links() {
    let handler = FeedSelectionHandler::new(|_, _, _, _, _| {});
    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, _| MarkdownLinkDragTest {
        feed: FeedMarkdown::new(concat!(
            "[open the web link](https://example.com)\n",
            "[ignore local file](file:///etc/hosts)\n",
            "[second web link](https://second.example)",
        )),
        handler,
    });
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(window.into(), &cx);
    let web = window
        .debug_bounds("COMPACT_MD_TEXT link-drag-test 0")
        .unwrap();
    let file = window
        .debug_bounds("COMPACT_MD_TEXT link-drag-test 1")
        .unwrap();
    let second = window
        .debug_bounds("COMPACT_MD_TEXT link-drag-test 2")
        .unwrap();

    // Dragging across the web link must not open it.
    let from = point(web.left() + px(2.), web.center().y);
    let to = point(web.left() + px(70.), web.center().y);
    window.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    assert_eq!(window.cx.opened_url(), None);

    // Secondary-button press/drag on the same link must not open it.
    window.simulate_mouse_down(from, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_move(to, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(to, MouseButton::Right, Modifiers::default());
    window.run_until_parked();
    assert_eq!(window.cx.opened_url(), None);

    // A displaced primary release without an intermediate mouse-move must not open it.
    window.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    assert_eq!(window.cx.opened_url(), None);

    // Clicking the file: link does nothing.
    window.simulate_click(
        point(file.left() + px(20.), file.center().y),
        Modifiers::default(),
    );
    window.run_until_parked();
    assert_eq!(window.cx.opened_url(), None);

    // Clicking the https: link opens it.
    window.simulate_click(
        point(web.left() + px(20.), web.center().y),
        Modifiers::default(),
    );
    window.run_until_parked();
    assert_eq!(
        window.cx.opened_url().as_deref(),
        Some("https://example.com")
    );

    // After a successful primary click, a fresh secondary-button drag or
    // displaced primary release on another link still opens nothing.
    let second_from = point(second.left() + px(2.), second.center().y);
    let second_to = point(second.left() + px(70.), second.center().y);
    window.simulate_mouse_down(second_from, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_move(second_to, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(second_to, MouseButton::Right, Modifiers::default());
    window.run_until_parked();
    assert_eq!(
        window.cx.opened_url().as_deref(),
        Some("https://example.com")
    );

    window.simulate_mouse_down(second_from, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(second_to, MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    assert_eq!(
        window.cx.opened_url().as_deref(),
        Some("https://example.com")
    );
}

#[test]
fn document_secondary_drag_and_displaced_release_do_not_open_links() {
    let opened = Rc::new(RefCell::new(Vec::<LinkTarget>::new()));
    let recorded = opened.clone();
    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, cx| {
        let parsed = Arc::new(Page::parse(
            "[first web link](https://example.com)\n\n[second web link](https://second.example)\n",
            "docs/README.md",
        ));
        let mut view = MarkdownView::new(parsed, "docs/README.md".into(), Default::default(), cx);
        view.set_open_link(Rc::new(move |target, _, _| {
            recorded.borrow_mut().push(target);
        }));
        view
    });
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(window.into(), &cx);
    let first = window.debug_bounds("FILE_MD_TEXT 0").unwrap();
    let second = window.debug_bounds("FILE_MD_TEXT 1").unwrap();

    // Primary click opens the first link.
    window.simulate_click(
        point(first.left() + px(20.), first.center().y),
        Modifiers::default(),
    );
    window.run_until_parked();
    assert_eq!(
        *opened.borrow(),
        vec![LinkTarget::Url("https://example.com".into())]
    );

    // Secondary-button drag and displaced primary release on the second link open nothing.
    let from = point(second.left() + px(2.), second.center().y);
    let to = point(second.left() + px(70.), second.center().y);
    window.simulate_mouse_down(from, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_move(to, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(to, MouseButton::Right, Modifiers::default());
    window.run_until_parked();
    assert_eq!(opened.borrow().len(), 1);

    window.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    assert_eq!(opened.borrow().len(), 1);
}

struct ReadonlyExcursionTest;

impl Render for ReadonlyExcursionTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(320.))
            .flex()
            .flex_col()
            .child(render_compact(
                "readonly-link",
                "[open the link](https://example.com/readonly)",
                cx.entity_id(),
                cx,
            ))
            .child(
                div()
                    .h(px(40.))
                    .debug_selector(|| "ADJACENT_CONTROL".into())
                    .child("Adjacent control"),
            )
    }
}

#[test]
fn readonly_compact_link_out_and_back_excursion_does_not_open_link() {
    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, _| ReadonlyExcursionTest);
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(window.into(), &cx);
    let link = window
        .debug_bounds("COMPACT_MD_TEXT readonly-link 0")
        .unwrap();
    let adjacent = window.debug_bounds("ADJACENT_CONTROL").unwrap();

    // Press on the link, move outside the preview into an adjacent control
    // (producing zero in-bounds displaced moves), then return to the exact
    // press origin and release: must not open the URL.
    let origin = point(link.left() + px(20.), link.center().y);
    let outside = adjacent.center();
    window.simulate_mouse_down(origin, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(outside, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(origin, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(origin, MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    assert_eq!(window.cx.opened_url(), None);

    // A clean primary click at the same point still opens the link.
    window.simulate_click(origin, Modifiers::default());
    window.run_until_parked();
    assert_eq!(
        window.cx.opened_url().as_deref(),
        Some("https://example.com/readonly")
    );
}

struct DocumentExcursionTest {
    view: gpui::Entity<MarkdownView>,
}

impl Render for DocumentExcursionTest {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(320.))
            .flex()
            .flex_col()
            .child(div().h(px(80.)).child(self.view.clone()))
            .child(
                div()
                    .h(px(40.))
                    .debug_selector(|| "DOC_ADJACENT_CONTROL".into())
                    .child("Adjacent control"),
            )
    }
}

#[test]
fn document_link_out_and_back_excursion_does_not_open_link() {
    let opened = Rc::new(RefCell::new(Vec::<LinkTarget>::new()));
    let recorded = opened.clone();
    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, cx| {
        let parsed = Arc::new(Page::parse(
            "[open the doc link](https://example.com/doc)\n",
            "docs/README.md",
        ));
        let view = cx.new(|cx| {
            let mut view =
                MarkdownView::new(parsed, "docs/README.md".into(), Default::default(), cx);
            view.set_open_link(Rc::new(move |target, _, _| {
                recorded.borrow_mut().push(target);
            }));
            view
        });
        DocumentExcursionTest { view }
    });
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(window.into(), &cx);
    let link = window.debug_bounds("FILE_MD_TEXT 0").unwrap();
    let adjacent = window.debug_bounds("DOC_ADJACENT_CONTROL").unwrap();

    let origin = point(link.left() + px(20.), link.center().y);
    let outside = adjacent.center();
    window.simulate_mouse_down(origin, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(outside, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(origin, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(origin, MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    assert!(opened.borrow().is_empty());

    window.simulate_click(origin, Modifiers::default());
    window.run_until_parked();
    assert_eq!(
        *opened.borrow(),
        vec![LinkTarget::Url("https://example.com/doc".into())]
    );
}

// ── Code block header, Copy, Wrap & Feed highlighting (#1444) ──────────

#[test]
fn code_block_language_extracts_first_info_word_and_omits_unlabelled_and_indented() {
    let source = concat!(
        "```rust title=\"x\"\nfn a() {}\n```\n\n",
        "```  sh,copy\necho hi\n```\n\n",
        "```ts{linenos}\nconst x = 1;\n```\n\n",
        "```\nunlabelled\n```\n\n",
        "```   \nspaces\n```\n\n",
        "    indented\n",
    );
    let expected = [Some("rust"), Some("sh"), Some("ts"), None, None, None];
    for parsed in [page(source), Page::parse_compact(source)] {
        let langs: Vec<Option<&str>> = parsed
            .blocks
            .iter()
            .map(|block| match block {
                Block::Code(code) => code.language.as_deref(),
                other => panic!("expected code block, got {other:?}"),
            })
            .collect();
        assert_eq!(langs, expected);

        let headers: Vec<Option<&str>> = parsed
            .rows
            .iter()
            .filter_map(|row| match &row.kind {
                RowKind::CodeHeader { code } => Some(code.language.as_deref()),
                _ => None,
            })
            .collect();
        assert_eq!(headers, expected);
    }

    // A language-only edit must mark the rendered page changed so live reload updates the bar.
    let before = page("```\nplain\n```\n");
    let after = page("```txt\nplain\n```\n");
    assert!(before.matches_text(&after));
    assert!(!before.same_rendered(&after));
}

#[test]
fn code_header_row_precedes_code_and_stays_empty_to_selection_and_copy() {
    let source = "Before\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\nAfter\n";
    for parsed in [page(source), Page::parse_compact(source)] {
        assert_eq!(parsed.rows.len(), 5);
        assert_eq!(parsed.rows[0].text(), "Before");
        assert!(matches!(
            &parsed.rows[1].kind,
            RowKind::CodeHeader { code } if code.language.as_deref() == Some("rust")
        ));
        assert_eq!(parsed.rows[1].text(), "");
        assert_eq!(parsed.rows[2].text(), "let a = 1;");
        assert_eq!(parsed.rows[3].text(), "let b = 2;");
        assert_eq!(parsed.rows[4].text(), "After");

        // Selection spanning the whole document omits the header bar cleanly.
        assert_eq!(
            parsed.selected_text(
                Position { row: 0, offset: 0 },
                Position { row: 4, offset: 5 }
            ),
            Some("Before\nlet a = 1;\nlet b = 2;\nAfter".into())
        );
        // Select-all starting directly on a code header adds no leading newline.
        assert_eq!(
            parsed.selected_text(
                Position { row: 1, offset: 0 },
                Position { row: 3, offset: 10 }
            ),
            Some("let a = 1;\nlet b = 2;".into())
        );
    }
}

#[test]
fn compact_code_highlighting_styles_known_languages_and_keeps_unknown_plain() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    theme::set_active_variant(theme::ThemeVariant::Carbon);
    let syntax = SyntaxTheme::for_palette(&runner_terminal::palette::RUNNER);
    let keyword_idx = CAPTURES.iter().position(|name| *name == "keyword").unwrap() as u16;
    let keyword_color = syntax.color(keyword_idx).expect("keyword colour");

    HIGHLIGHT_COUNT.set(0);
    let feed = FeedMarkdown::new("```rust\nfn main() {}\n```\n\n```notalang\nfn plain() {}\n```\n");
    assert_eq!(
        HIGHLIGHT_COUNT.get(),
        0,
        "compact parsing defers tree-sitter highlighting until drawn"
    );
    let Block::Code(rust) = &feed.page().blocks[0] else {
        panic!("{:?}", feed.page().blocks);
    };
    let Block::Code(unknown) = &feed.page().blocks[1] else {
        panic!("{:?}", feed.page().blocks);
    };
    let rust = Arc::clone(rust);
    let unknown = Arc::clone(unknown);
    assert!(rust.highlights().is_none());
    assert!(unknown.highlights().is_none());

    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, _| CompactAsyncHighlightTest { feed });
    cx.run_until_parked();
    let _visual = VisualTestContext::from_window(window.into(), &cx);
    assert_eq!(
        HIGHLIGHT_COUNT.get(),
        1,
        "only the recognised language runs tree-sitter when drawn"
    );

    let spans = rust
        .highlights()
        .expect("rust highlighted in compact after draw")
        .line(0);
    assert_eq!(CAPTURES[spans[0].capture as usize], "keyword");
    let (_, fragment_spans) = rust.fragment(0, 0..rust.document.line(0).len());
    let styled = compact_code_highlights(&fragment_spans, Some(&syntax), 0..0, theme::raised());
    assert!(
        styled
            .iter()
            .any(|(range, style)| *range == (0..2) && style.color == Some(keyword_color)),
        "expected keyword highlight on 'fn', got {styled:?}"
    );
    // Selection background overlays without losing the token's syntax colour.
    let selected = compact_code_highlights(&fragment_spans, Some(&syntax), 0..5, theme::raised());
    assert!(
        selected.iter().any(|(range, style)| *range == (0..2)
            && style.color == Some(keyword_color)
            && style.background_color == Some(theme::raised())),
        "expected selected keyword style, got {selected:?}"
    );

    assert!(unknown.highlights().is_none());
    let (_, unknown_spans) = unknown.fragment(0, 0..unknown.document.line(0).len());
    assert!(
        compact_code_highlights(&unknown_spans, Some(&syntax), 0..0, theme::raised()).is_empty()
    );
}

struct CompactAsyncHighlightTest {
    feed: FeedMarkdown,
}

impl Render for CompactAsyncHighlightTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().w(px(360.)).child(self.feed.render_all(
            "async-hl",
            cx.entity_id(),
            None,
            theme::raised(),
            None,
            None,
            None,
            cx,
        ))
    }
}

#[test]
fn large_compact_rust_block_highlights_in_background_without_extra_parses() {
    let mut source = String::from("```rust\n");
    for i in 0..300 {
        source.push_str(&format!("let value_{i} = {i};\n"));
    }
    source.push_str("```\n");
    assert!(source.len() > 4 * 1024);

    PARSE_COUNT.set(0);
    HIGHLIGHT_COUNT.set(0);
    let feed = FeedMarkdown::new(&source);
    assert_eq!(PARSE_COUNT.get(), 1);
    assert_eq!(HIGHLIGHT_COUNT.get(), 0);
    let Block::Code(code) = &feed.page().blocks[0] else {
        panic!("code block");
    };
    let code = Arc::clone(code);
    assert!(
        code.highlights().is_none(),
        "compact block defers highlighting off the UI thread"
    );

    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, _| CompactAsyncHighlightTest { feed });
    cx.run_until_parked();
    let _visual = VisualTestContext::from_window(window.into(), &cx);
    assert_eq!(PARSE_COUNT.get(), 1, "highlighting must not re-parse");
    assert_eq!(HIGHLIGHT_COUNT.get(), 1, "block highlights exactly once");
    let spans = code
        .highlights()
        .expect("background highlight completed")
        .line(0);
    assert_eq!(CAPTURES[spans[0].capture as usize], "keyword");
}

#[test]
fn document_code_block_hover_copy_timer_and_drag_exclusion() {
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let mut cx = TestAppContext::single();
    let raw_code = "fn main() {\n    println!(\"hi\");\n}";
    let source = format!("```rust title=\"demo\"\n{raw_code}\n```\n\n```\nplain\n```\n");
    let window = cx.add_window(move |_, cx| {
        let parsed = Arc::new(Page::parse(&source, "docs/README.md"));
        MarkdownView::new(parsed, "docs/README.md".into(), Default::default(), cx)
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    let first_code = window
        .read_with(&visual, |view, _| {
            let Block::Code(code) = &view.page().blocks[0] else {
                panic!("first block");
            };
            Arc::clone(code)
        })
        .unwrap();

    // Header bars are visible; labelled block shows its language, unlabelled has no lang node.
    assert!(visual.debug_bounds("FILE_MD_CODE_HEADER 0").is_some());
    assert!(visual.debug_bounds("FILE_MD_CODE_LANG 0").is_some());
    assert!(visual.debug_bounds("FILE_MD_CODE_HEADER 4").is_some());
    assert!(visual.debug_bounds("FILE_MD_CODE_LANG 4").is_none());
    // Controls stay hidden until hovered.
    assert!(visual.debug_bounds("FILE_MD_CODE_WRAP 0").is_none());
    assert!(visual.debug_bounds("FILE_MD_CODE_COPY 0").is_none());

    // Hovering a code line reveals the bar's Wrap and Copy buttons.
    let line0 = visual.debug_bounds("FILE_MD_TEXT 1").unwrap();
    visual.simulate_mouse_move(line0.center(), None, Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("FILE_MD_CODE_WRAP 0").is_some());
    let copy_bounds = visual.debug_bounds("FILE_MD_CODE_COPY 0").unwrap();

    // Dragging starting on the Copy button selects nothing.
    let drag_start = copy_bounds.center();
    let drag_end = line0.center();
    visual.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(drag_end, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(drag_end, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    window
        .read_with(&visual, |view, _| {
            assert_eq!(view.selected_text(), None);
        })
        .unwrap();

    // Moving onto the header keeps the controls visible; clicking Copy copies raw code.
    let header = visual.debug_bounds("FILE_MD_CODE_HEADER 0").unwrap();
    visual.simulate_mouse_move(header.center(), None, Modifiers::default());
    visual.run_until_parked();
    let copy_bounds = visual.debug_bounds("FILE_MD_CODE_COPY 0").unwrap();
    visual.simulate_click(copy_bounds.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(raw_code)
    );
    assert!(visual.debug_bounds("FILE_MD_CODE_COPIED 0").is_some());
    assert!(window
        .read_with(&visual, |view, _| view.is_code_copied(&first_code))
        .unwrap());

    // Copied stays visible for 2 seconds of test-executor time, then clears.
    visual.executor().advance_clock(Duration::from_millis(1999));
    visual.run_until_parked();
    assert!(visual.debug_bounds("FILE_MD_CODE_COPIED 0").is_some());
    visual.executor().advance_clock(Duration::from_millis(1));
    visual.run_until_parked();
    assert!(visual.debug_bounds("FILE_MD_CODE_COPIED 0").is_none());
    assert!(!window
        .read_with(&visual, |view, _| view.is_code_copied(&first_code))
        .unwrap());
}

struct CompactCodeInteractiveTest {
    feed: FeedMarkdown,
    handler: FeedSelectionHandler,
    readonly_md: &'static str,
}

impl Render for CompactCodeInteractiveTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(280.))
            .flex()
            .flex_col()
            .child(self.feed.render_all(
                "feed-code",
                cx.entity_id(),
                None,
                theme::raised(),
                Some(&self.handler),
                None,
                None,
                cx,
            ))
            .child(render_compact(
                "readonly-code",
                self.readonly_md,
                cx.entity_id(),
                cx,
            ))
    }
}

#[test]
fn compact_code_block_hover_copy_timer_and_wrap_per_block() {
    use std::time::Duration;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let long_a = "let very_long_first_code_block_line_that_exceeds_the_narrow_viewport_width_by_far = 1234567890;";
    let long_b = "let second_long_line_in_first_block_moves_together_with_line_one_when_scrolled = 9876543210;";
    let other_long =
        "let independent_second_code_block_line_that_must_stay_wrapped_when_first_unwraps = 42;";
    let feed_md = format!("```rust\n{long_a}\n{long_b}\n```\n\n```sh\n{other_long}\n```\n");
    let readonly_md = "```sh\necho from-preview\n```\n";
    let selection_events = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&selection_events);
    let handler = FeedSelectionHandler::new(move |phase, doc, pos, _, _| {
        recorded.borrow_mut().push((phase, doc.to_owned(), pos));
    });

    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, _| CompactCodeInteractiveTest {
        feed: FeedMarkdown::new(&feed_md),
        handler,
        readonly_md,
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    // Block 0: header=row 0, line0=row 1, line1=row 2.
    // Block 1: header=row 3, line0=row 4.
    let wrapped_h_block0 = visual
        .debug_bounds("COMPACT_MD_TEXT feed-code 1")
        .unwrap()
        .size
        .height;
    let wrapped_h_block1 = visual
        .debug_bounds("COMPACT_MD_TEXT feed-code 4")
        .unwrap()
        .size
        .height;
    assert!(wrapped_h_block0 > px(24.), "block 0 starts wrapped");
    assert!(wrapped_h_block1 > px(24.), "block 1 starts wrapped");
    assert!(visual
        .debug_bounds("COMPACT_MD_CODE_SCROLLBAR feed-code 2")
        .is_none());

    // Hovering line 1 of block 0 reveals Wrap & Copy on block 0 only.
    let line0 = visual.debug_bounds("COMPACT_MD_TEXT feed-code 1").unwrap();
    visual.simulate_mouse_move(line0.center(), None, Modifiers::default());
    visual.run_until_parked();
    let wrap_btn = visual
        .debug_bounds("COMPACT_MD_CODE_WRAP feed-code 0")
        .expect("block 0 wrap button");
    assert!(visual
        .debug_bounds("COMPACT_MD_CODE_WRAP feed-code 3")
        .is_none());

    // Dragging starting on the Wrap button never begins a feed selection.
    visual.simulate_mouse_down(wrap_btn.center(), MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(
        line0.center(),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_up(line0.center(), MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    assert!(
        !selection_events
            .borrow()
            .iter()
            .any(|(phase, ..)| *phase == FeedSelectionPhase::Begin),
        "dragging from Wrap button must not start selection: {:?}",
        selection_events.borrow()
    );

    // Clicking Wrap turns wrapping off on block 0 only and shows its horizontal scrollbar.
    let wrap_btn = visual
        .debug_bounds("COMPACT_MD_CODE_WRAP feed-code 0")
        .unwrap();
    visual.simulate_click(wrap_btn.center(), Modifiers::default());
    visual.run_until_parked();
    let unwrapped_line0 = visual.debug_bounds("COMPACT_MD_TEXT feed-code 1").unwrap();
    let unwrapped_line1 = visual.debug_bounds("COMPACT_MD_TEXT feed-code 2").unwrap();
    assert!(
        unwrapped_line0.size.height < wrapped_h_block0,
        "block 0 unwrapped: {:?} vs {:?}",
        unwrapped_line0.size.height,
        wrapped_h_block0
    );
    assert_eq!(
        visual
            .debug_bounds("COMPACT_MD_TEXT feed-code 4")
            .unwrap()
            .size
            .height,
        wrapped_h_block1,
        "block 1 stays wrapped"
    );
    assert!(visual
        .debug_bounds("COMPACT_MD_CODE_SCROLLBAR feed-code 2")
        .is_some());

    // Horizontal wheel over line 0 shifts both lines of block 0 together.
    let header0 = visual
        .debug_bounds("COMPACT_MD_CODE_HEADER feed-code 0")
        .unwrap();
    let before_left0 = unwrapped_line0.left();
    let before_left1 = unwrapped_line1.left();
    assert_eq!(before_left0, before_left1);
    visual.simulate_event(gpui::ScrollEvent {
        position: point(header0.center().x, unwrapped_line0.center().y),
        delta: gpui::ScrollDelta::Pixels(point(px(-80.), px(0.))),
        ..Default::default()
    });
    visual.run_until_parked();
    let scrolled_line0 = visual.debug_bounds("COMPACT_MD_TEXT feed-code 1").unwrap();
    let scrolled_line1 = visual.debug_bounds("COMPACT_MD_TEXT feed-code 2").unwrap();
    assert!(
        scrolled_line0.left() < before_left0,
        "line 0 scrolled left: {:?} vs {:?}",
        scrolled_line0.left(),
        before_left0
    );
    assert_eq!(
        scrolled_line0.left(),
        scrolled_line1.left(),
        "both lines share one horizontal offset"
    );

    // Clicking Wrap again re-wraps block 0 and hides its scrollbar.
    let header0 = visual
        .debug_bounds("COMPACT_MD_CODE_HEADER feed-code 0")
        .unwrap();
    visual.simulate_mouse_move(header0.center(), None, Modifiers::default());
    visual.run_until_parked();
    let wrap_btn = visual
        .debug_bounds("COMPACT_MD_CODE_WRAP feed-code 0")
        .unwrap();
    visual.simulate_click(wrap_btn.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        visual
            .debug_bounds("COMPACT_MD_TEXT feed-code 1")
            .unwrap()
            .size
            .height,
        wrapped_h_block0
    );
    assert!(visual
        .debug_bounds("COMPACT_MD_CODE_SCROLLBAR feed-code 2")
        .is_none());

    // Copy in `render_compact` (Skills / role prompt previews) copies raw code and clears after 2s.
    let preview_hdr = visual
        .debug_bounds("COMPACT_MD_CODE_HEADER readonly-code 0")
        .unwrap();
    visual.simulate_mouse_move(preview_hdr.center(), None, Modifiers::default());
    visual.run_until_parked();
    let copy_btn = visual
        .debug_bounds("COMPACT_MD_CODE_COPY readonly-code 0")
        .unwrap();
    visual.simulate_click(copy_btn.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("echo from-preview")
    );
    assert!(visual
        .debug_bounds("COMPACT_MD_CODE_COPIED readonly-code 0")
        .is_some());
    visual.executor().advance_clock(Duration::from_millis(1999));
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("COMPACT_MD_CODE_COPIED readonly-code 0")
        .is_some());
    visual.executor().advance_clock(Duration::from_millis(1));
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("COMPACT_MD_CODE_COPIED readonly-code 0")
        .is_none());
}

#[test]
fn document_code_block_wrap_toggle_shared_offset_scrollbar_and_block_isolation() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let long0 =
        "let document_block_zero_line_zero_is_much_wider_than_a_narrow_markdown_panel = 100;";
    let long1 =
        "let document_block_zero_line_one_scrolls_horizontally_in_lockstep_with_line_zero = 200;";
    let other = "let document_block_one_remains_wrapped_independently_of_block_zero_state = 300;";
    let source = format!("```rust\n{long0}\n{long1}\n```\n\n```rust\n{other}\n```\n");

    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, cx| {
        let parsed = Arc::new(Page::parse(&source, "docs/WRAP.md"));
        MarkdownView::new(parsed, "docs/WRAP.md".into(), Default::default(), cx)
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(320.), px(600.)));
    visual.run_until_parked();

    let (block0, block1) = window
        .read_with(&visual, |view, _| {
            let Block::Code(b0) = &view.page().blocks[0] else {
                panic!("block 0");
            };
            let Block::Code(b1) = &view.page().blocks[1] else {
                panic!("block 1");
            };
            (Arc::clone(b0), Arc::clone(b1))
        })
        .unwrap();

    // Row 0: header0, Row 1: long0, Row 2: long1, Row 3: header1, Row 4: other.
    let wrapped_h0 = visual.debug_bounds("FILE_MD_TEXT 1").unwrap().size.height;
    let wrapped_h1 = visual.debug_bounds("FILE_MD_TEXT 4").unwrap().size.height;
    assert!(wrapped_h0 > px(26.), "block 0 wraps by default");
    assert!(wrapped_h1 > px(26.), "block 1 wraps by default");

    // Hover and click Wrap on block 0.
    let header0 = visual.debug_bounds("FILE_MD_CODE_HEADER 0").unwrap();
    visual.simulate_mouse_move(header0.center(), None, Modifiers::default());
    visual.run_until_parked();
    let wrap_btn = visual.debug_bounds("FILE_MD_CODE_WRAP 0").unwrap();
    visual.simulate_click(wrap_btn.center(), Modifiers::default());
    visual.run_until_parked();

    window
        .read_with(&visual, |view, _| {
            assert!(view.is_code_unwrapped(&block0));
            assert!(!view.is_code_unwrapped(&block1));
        })
        .unwrap();
    let line0 = visual.debug_bounds("FILE_MD_TEXT 1").unwrap();
    let line1 = visual.debug_bounds("FILE_MD_TEXT 2").unwrap();
    assert!(line0.size.height < wrapped_h0);
    assert_eq!(
        visual.debug_bounds("FILE_MD_TEXT 4").unwrap().size.height,
        wrapped_h1
    );
    let scrollbar = visual
        .debug_bounds("FILE_MD_CODE_SCROLLBAR 2")
        .expect("horizontal scrollbar under last line");

    // Wheel scroll over line 1 shifts both lines together.
    let before_left = line0.left();
    visual.simulate_event(gpui::ScrollEvent {
        position: point(header0.center().x, line1.center().y),
        delta: gpui::ScrollDelta::Pixels(point(px(-90.), px(0.))),
        ..Default::default()
    });
    visual.run_until_parked();
    let after_scroll = window
        .read_with(&visual, |view, _| view.code_scroll_x(&block0))
        .unwrap();
    assert!(after_scroll > 0., "horizontal wheel scrolled block 0");
    let shifted0 = visual.debug_bounds("FILE_MD_TEXT 1").unwrap();
    let shifted1 = visual.debug_bounds("FILE_MD_TEXT 2").unwrap();
    assert!(shifted0.left() < before_left);
    assert_eq!(shifted0.left(), shifted1.left());

    // Clicking near the right end of the scrollbar track jumps further right without selecting.
    let track_right = point(scrollbar.right() - px(4.), scrollbar.center().y);
    visual.simulate_mouse_down(track_right, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(track_right, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    let jumped_scroll = window
        .read_with(&visual, |view, _| view.code_scroll_x(&block0))
        .unwrap();
    assert!(jumped_scroll > after_scroll);
    assert_eq!(
        window
            .read_with(&visual, |view, _| view.selected_text())
            .unwrap(),
        None
    );

    // Clicking Wrap again re-wraps block 0 and hides the scrollbar.
    let header0 = visual.debug_bounds("FILE_MD_CODE_HEADER 0").unwrap();
    visual.simulate_mouse_move(header0.center(), None, Modifiers::default());
    visual.run_until_parked();
    let wrap_btn = visual.debug_bounds("FILE_MD_CODE_WRAP 0").unwrap();
    visual.simulate_click(wrap_btn.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(!window
        .read_with(&visual, |view, _| view.is_code_unwrapped(&block0))
        .unwrap());
    assert_eq!(
        visual.debug_bounds("FILE_MD_TEXT 1").unwrap().size.height,
        wrapped_h0
    );
    assert!(visual.debug_bounds("FILE_MD_CODE_SCROLLBAR 2").is_none());
}

struct CompactPreviewLifecycleTest {
    show_preview: bool,
    markdown: String,
    redraws: usize,
}

impl Render for CompactPreviewLifecycleTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(280.))
            .flex()
            .flex_col()
            .when(self.show_preview, |el| {
                el.child(render_compact(
                    "lifecycle-preview",
                    &self.markdown,
                    cx.entity_id(),
                    cx,
                ))
            })
    }
}

#[test]
fn compact_preview_teardown_and_reopen_resets_wrap_and_prunes_state() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let long = "let preview_code_line_long_enough_to_wrap_inside_a_narrow_preview_card = 42;";
    let markdown = format!("```rust\n{long}\n```\n");

    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, _| CompactPreviewLifecycleTest {
        show_preview: true,
        markdown,
        redraws: 0,
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    let wrapped_h = visual
        .debug_bounds("COMPACT_MD_TEXT lifecycle-preview 1")
        .unwrap()
        .size
        .height;
    assert!(wrapped_h > px(24.), "starts wrapped");

    // Hover and turn Wrap off.
    let header = visual
        .debug_bounds("COMPACT_MD_CODE_HEADER lifecycle-preview 0")
        .unwrap();
    visual.simulate_mouse_move(header.center(), None, Modifiers::default());
    visual.run_until_parked();
    let wrap_btn = visual
        .debug_bounds("COMPACT_MD_CODE_WRAP lifecycle-preview 0")
        .unwrap();
    visual.simulate_click(wrap_btn.center(), Modifiers::default());
    visual.run_until_parked();
    let unwrapped_h = visual
        .debug_bounds("COMPACT_MD_TEXT lifecycle-preview 1")
        .unwrap()
        .size
        .height;
    assert!(unwrapped_h < wrapped_h, "unwrapped on click");

    // Unrelated redraws while mounted preserve the Wrap choice.
    window
        .update(&mut visual, |view, _, cx| {
            view.redraws += 1;
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        visual
            .debug_bounds("COMPACT_MD_TEXT lifecycle-preview 1")
            .unwrap()
            .size
            .height,
        unwrapped_h,
        "redraw preserves unwrapped state while preview stays open"
    );

    // Closing the preview drops its element state; reopening starts wrapped again
    // and prunes the closed preview's state from CompactCodeStates.
    visual.simulate_mouse_move(point(px(0.), px(500.)), None, Modifiers::default());
    window
        .update(&mut visual, |view, _, cx| {
            view.show_preview = false;
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("COMPACT_MD_CODE_HEADER lifecycle-preview 0")
        .is_none());

    window
        .update(&mut visual, |view, _, cx| {
            view.show_preview = true;
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        visual
            .debug_bounds("COMPACT_MD_TEXT lifecycle-preview 1")
            .unwrap()
            .size
            .height,
        wrapped_h,
        "reopening a closed preview resets Wrap to default"
    );
    assert!(visual
        .debug_bounds("COMPACT_MD_CODE_SCROLLBAR lifecycle-preview 1")
        .is_none());
    visual.read(|cx| {
        assert!(
            cx.try_global::<CompactCodeStates>()
                .is_none_or(CompactCodeStates::is_empty),
            "closed preview leaves no state in CompactCodeStates"
        );
    });
}

struct CompactSyntaxThemeReuseTest {
    prose: FeedMarkdown,
    code_a: FeedMarkdown,
    code_b: FeedMarkdown,
    show_code: bool,
}

impl Render for CompactSyntaxThemeReuseTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(360.))
            .flex()
            .flex_col()
            .child(self.prose.render_all(
                "prose-only",
                cx.entity_id(),
                None,
                theme::raised(),
                None,
                None,
                None,
                cx,
            ))
            .when(self.show_code, |el| {
                el.child(self.code_a.render_all(
                    "code-a",
                    cx.entity_id(),
                    None,
                    theme::raised(),
                    None,
                    None,
                    None,
                    cx,
                ))
                .child(self.code_b.render_all(
                    "code-b",
                    cx.entity_id(),
                    None,
                    theme::raised(),
                    None,
                    None,
                    None,
                    cx,
                ))
            })
    }
}

#[test]
fn compact_syntax_theme_skips_prose_and_reuses_palette_for_code_chunks() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let mut cx = TestAppContext::single();
    clear_compact_syntax_theme_cache();
    let window = cx.add_window(|_, _| CompactSyntaxThemeReuseTest {
        prose: FeedMarkdown::new("Just a paragraph.\n\n- And a list item"),
        code_a: FeedMarkdown::new("```rust\nlet a = 1;\n```"),
        code_b: FeedMarkdown::new("```rust\nlet b = 2;\n```"),
        show_code: false,
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert_eq!(
        SYNTAX_THEME_BUILDS.get(),
        0,
        "prose chunks never build a SyntaxTheme"
    );

    window
        .update(&mut visual, |view, _, cx| {
            view.show_code = true;
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        SYNTAX_THEME_BUILDS.get(),
        1,
        "first highlighted draw builds SyntaxTheme once and shares it across both code chunks"
    );

    SYNTAX_THEME_BUILDS.set(0);
    window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
    visual.run_until_parked();
    assert_eq!(
        SYNTAX_THEME_BUILDS.get(),
        0,
        "redrawing highlighted code reuses the cached SyntaxTheme"
    );
}

#[test]
fn document_page_scrollbar_keeps_its_width_in_the_margin_and_drags_to_the_end() {
    let source = "A paragraph of the page.\n\n".repeat(400);
    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, cx| {
        let parsed = Arc::new(Page::parse(&source, "docs/LONG.md"));
        MarkdownView::new(parsed, "docs/LONG.md".into(), Default::default(), cx)
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(320.), px(300.)));
    // The pointer starts over the page, which shows the bar.
    visual.simulate_mouse_move(gpui::point(px(-10.), px(-10.)), None, Modifiers::default());
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(1));
    visual.run_until_parked();
    assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());

    let page = visual.debug_bounds("FILE_MARKDOWN").unwrap();
    visual.simulate_mouse_move(page.center(), None, Modifiers::default());
    visual.run_until_parked();
    let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
    assert!(
        thumb.size.height < px(40.),
        "rows not yet drawn count toward the page's height: {thumb:?}"
    );
    let text = visual.debug_bounds("FILE_MD_TEXT 0").unwrap();
    assert!(text.right() <= thumb.left(), "{text:?} {thumb:?}");

    visual.simulate_mouse_move(thumb.center(), None, Modifiers::default());
    visual.run_until_parked();
    let hovered = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
    assert_eq!(
        (hovered.left(), hovered.right()),
        (thumb.left(), thumb.right())
    );
    assert_eq!(hovered.size.width, px(4.));

    let end = gpui::point(thumb.center().x, page.bottom() + px(50.));
    visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::default());
    // The first move starts the drag; the next one moves it.
    for _ in 0..2 {
        visual.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    }
    visual.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    let last = visual.debug_bounds("FILE_MD_ROW 399").unwrap();
    assert!(last.top() < page.bottom(), "the last row shows: {last:?}");
    assert!(
        window
            .read_with(&visual, |view, _| view.scroll_top().item_ix)
            .unwrap()
            > 380
    );
}

#[test]
fn a_document_page_that_fits_shows_no_scrollbar_until_it_grows() {
    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, cx| {
        let parsed = Arc::new(Page::parse("Short.\n", "docs/SHORT.md"));
        MarkdownView::new(parsed, "docs/SHORT.md".into(), Default::default(), cx)
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(320.), px(300.)));
    visual.run_until_parked();
    let page = visual.debug_bounds("FILE_MARKDOWN").unwrap();
    visual.simulate_mouse_move(page.center(), None, Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());

    let grown = "A paragraph of the page.\n\n".repeat(400);
    window
        .update(&mut visual, |view, _, cx| {
            let parsed = Arc::new(Page::parse(&grown, "docs/SHORT.md"));
            view.set_page(parsed, Default::default(), cx);
        })
        .unwrap();
    visual.run_until_parked();
    let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
    assert!(thumb.size.height < px(40.), "{thumb:?}");
}

struct TabbedMarkdownHost {
    page: gpui::Entity<MarkdownView>,
    active: bool,
}

impl Render for TabbedMarkdownHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .when(self.active, |root| root.child(self.page.clone()))
    }
}

#[test]
fn markdown_scrollbar_lost_release_across_tabs_and_resize_unfreezes_list() {
    let source = "A paragraph of the page.\n\n".repeat(400);
    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, cx| {
        let parsed = Arc::new(Page::parse(&source, "docs/LONG.md"));
        let page =
            cx.new(|cx| MarkdownView::new(parsed, "docs/LONG.md".into(), Default::default(), cx));
        TabbedMarkdownHost { page, active: true }
    });
    let page_view = window.read_with(&cx, |host, _| host.page.clone()).unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(320.), px(300.)));
    visual.run_until_parked();

    let bounds = visual.debug_bounds("FILE_MARKDOWN").unwrap();
    visual.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    visual.run_until_parked();
    let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
    visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(
        gpui::point(px(-10.), px(-10.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(1));
    visual.run_until_parked();
    assert!(page_view.read_with(&visual, |view, _| view.is_scrollbar_dragging()));

    // Switch to another tab while holding the thumb, release over it, then
    // switch back and move without a button held.
    window
        .update(&mut visual, |host, _, cx| {
            host.active = false;
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    visual.simulate_mouse_up(
        gpui::point(px(-10.), px(-10.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    window
        .update(&mut visual, |host, _, cx| {
            host.active = true;
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    visual.simulate_mouse_move(gpui::point(px(-9.), px(-9.)), None, Modifiers::default());
    visual.run_until_parked();
    assert!(!page_view.read_with(&visual, |view, _| view.is_scrollbar_dragging()));
    assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());

    // Start dragging again on a shorter page, then resize the window taller so
    // the page fits and no thumb renders during the press; releasing still
    // unfreezes the list.
    let medium = "A paragraph of the page.\n\n".repeat(25);
    page_view.update(&mut visual, |view, cx| {
        let parsed = Arc::new(Page::parse(&medium, "docs/LONG.md"));
        view.set_page(parsed, Default::default(), cx);
    });
    visual.run_until_parked();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    visual.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    visual.run_until_parked();
    let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
    visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    assert!(page_view.read_with(&visual, |view, _| view.is_scrollbar_dragging()));

    visual.simulate_resize(gpui::size(px(320.), px(2000.)));
    visual.run_until_parked();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());

    visual.simulate_mouse_up(thumb.center(), MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    assert!(!page_view.read_with(&visual, |view, _| view.is_scrollbar_dragging()));
}

#[test]
fn markdown_font_size_change_at_fixed_width_rehints_unseen_rows_and_keeps_scroll_top() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        store.settings.files_font_size = Some(8);
    });
    let source = "A paragraph of the page.\n\n".repeat(80);
    let window = cx.add_window(move |_, cx| {
        let parsed = Arc::new(Page::parse(&source, "docs/LONG.md"));
        MarkdownView::new(parsed, "docs/LONG.md".into(), Default::default(), cx)
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(320.), px(300.)));
    visual.run_until_parked();
    window
        .update(&mut visual, |view, _, cx| {
            view.scroll_to_row(25);
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    let page = visual.debug_bounds("FILE_MARKDOWN").unwrap();
    visual.simulate_mouse_move(page.center(), None, Modifiers::default());
    visual.run_until_parked();

    let max_8 = window
        .read_with(&visual, |view, _| view.scrollbar_max_offset())
        .unwrap();
    let thumb_8 = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
    assert_eq!(
        window
            .read_with(&visual, |view, _| view.scroll_top().item_ix)
            .unwrap(),
        25
    );

    // Increase Files text size from 8 to 32 px at the exact same panel width.
    store.update(&mut visual, |store, cx| {
        store.settings.files_font_size = Some(32);
        cx.notify();
    });
    window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
    visual.run_until_parked();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    let max_32 = window
        .read_with(&visual, |view, _| view.scrollbar_max_offset())
        .unwrap();
    let thumb_32 = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
    assert_eq!(
        window
            .read_with(&visual, |view, _| view.scroll_top().item_ix)
            .unwrap(),
        25,
        "logical scroll top stays at the same row"
    );
    assert!(
        max_32 > max_8 * 2.5,
        "unseen rows re-hinted for 32 px text: max_8={max_8:?} max_32={max_32:?}"
    );
    assert!(
        thumb_32.size.height < thumb_8.size.height,
        "thumb shrinks with larger text: thumb_8={thumb_8:?} thumb_32={thumb_32:?}"
    );

    // Shrink back to 8 px at the same fixed width: range and thumb recover.
    store.update(&mut visual, |store, cx| {
        store.settings.files_font_size = Some(8);
        cx.notify();
    });
    window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
    visual.run_until_parked();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    let max_back = window
        .read_with(&visual, |view, _| view.scrollbar_max_offset())
        .unwrap();
    let thumb_back = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
    assert_eq!(
        window
            .read_with(&visual, |view, _| view.scroll_top().item_ix)
            .unwrap(),
        25
    );
    assert!(
        max_back < max_32 * 0.5,
        "unseen rows re-hinted back for 8 px text: max_32={max_32:?} max_back={max_back:?}"
    );
    assert!(
        thumb_back.size.height > thumb_32.size.height,
        "thumb grows back with smaller text: thumb_32={thumb_32:?} thumb_back={thumb_back:?}"
    );
}

// ── YAML front matter in Files Markdown preview (#1687) ───────────────

#[test]
fn front_matter_renders_spec_example_with_real_body_heading() {
    let source = concat!(
        "---\n",
        "title: Example\n",
        "status: draft\n",
        "languages: [en, fr]\n",
        "---\n",
        "\n",
        "## Notes\n",
        "\n",
        "Body text.\n",
    );
    let parsed = page(source);
    let [Block::FrontMatter(FrontMatter::Fields {
        entries,
        key_columns,
    }), Block::Heading(2, heading), Block::Paragraph(body)] = &parsed.blocks[..]
    else {
        panic!("unexpected blocks: {:?}", parsed.blocks);
    };
    assert_eq!(
        entries,
        &[
            ("title".into(), "Example".into()),
            ("status".into(), "draft".into()),
            ("languages".into(), "[en, fr]".into()),
        ]
    );
    assert_eq!(*key_columns, "languages".len() as u16);
    assert_eq!(heading.text, "Notes");
    assert_eq!(body.text, "Body text.");

    assert_eq!(parsed.rows.len(), 5);
    assert_eq!(parsed.rows[0].text(), "title\tExample");
    assert_eq!(parsed.rows[1].text(), "status\tdraft");
    assert_eq!(parsed.rows[2].text(), "languages\t[en, fr]");
    assert_eq!(parsed.rows[3].text(), "Notes");
    assert_eq!(parsed.rows[4].text(), "Body text.");
    assert!(matches!(
        parsed.rows[0].kind,
        RowKind::FrontMatterField {
            first: true,
            last: false,
            ..
        }
    ));
    assert!(matches!(
        parsed.rows[1].kind,
        RowKind::FrontMatterField {
            first: false,
            last: false,
            ..
        }
    ));
    assert!(matches!(
        parsed.rows[2].kind,
        RowKind::FrontMatterField {
            first: false,
            last: true,
            ..
        }
    ));
}

#[test]
fn front_matter_handles_crlf_immediate_body_and_empty_body() {
    let crlf = "---\r\ntitle: Example\r\nstatus: draft\r\n---\r\n## Notes\r\nBody.\r\n";
    let parsed = page(crlf);
    let [Block::FrontMatter(FrontMatter::Fields { entries, .. }), Block::Heading(2, heading), Block::Paragraph(body)] =
        &parsed.blocks[..]
    else {
        panic!("unexpected blocks: {:?}", parsed.blocks);
    };
    assert_eq!(
        entries,
        &[
            ("title".into(), "Example".into()),
            ("status".into(), "draft".into()),
        ]
    );
    assert_eq!(heading.text, "Notes");
    assert_eq!(body.text, "Body.");

    // Body immediately after LF closing delimiter with no blank line.
    let immediate = "---\ntitle: Immediate\n---\n## Heading\n";
    let parsed = page(immediate);
    assert!(matches!(
        &parsed.blocks[..],
        [
            Block::FrontMatter(FrontMatter::Fields { .. }),
            Block::Heading(2, h)
        ] if h.text == "Heading"
    ));

    // Closing delimiter at EOF with no trailing newline or body.
    let no_body = "---\ntitle: Only metadata\n---";
    let parsed = page(no_body);
    let [Block::FrontMatter(FrontMatter::Fields { entries, .. })] = &parsed.blocks[..] else {
        panic!("unexpected blocks: {:?}", parsed.blocks);
    };
    assert_eq!(entries, &[("title".into(), "Only metadata".into())]);
    assert!(matches!(
        parsed.rows[0].kind,
        RowKind::FrontMatterField {
            first: true,
            last: true,
            ..
        }
    ));
}

#[test]
fn front_matter_accepts_arbitrary_keys_quoted_colons_comments_and_lists() {
    let source = concat!(
        "---\n",
        "# Leading comment\n",
        "title: \"Part 1: Overview\"\n",
        "subtitle: 'Note: it''s fine # kept'\n",
        "\"a: b\": plain value # trailing comment\n",
        "url: https://example.com/a:b#section\n",
        "custom-key: 42\n",
        "标题: 中文标题\n",
        "empty_field:\n",
        "empty_list: []\n",
        "flow_list: [\n",
        "  \"a, b\",\n",
        "  en,\n",
        "]\n",
        "block_list:\n",
        "  - rust\n",
        "  - gpui\n",
        "flush_list:\n",
        "- alpha\n",
        "- beta\n",
        "---\n",
        "Body.\n",
    );
    let parsed = page(source);
    let [Block::FrontMatter(FrontMatter::Fields { entries, .. }), Block::Paragraph(body)] =
        &parsed.blocks[..]
    else {
        panic!("unexpected blocks: {:?}", parsed.blocks);
    };
    assert_eq!(
        entries,
        &[
            ("title".into(), "Part 1: Overview".into()),
            ("subtitle".into(), "Note: it's fine # kept".into()),
            ("a: b".into(), "plain value".into()),
            ("url".into(), "https://example.com/a:b#section".into()),
            ("custom-key".into(), "42".into()),
            ("标题".into(), "中文标题".into()),
            ("empty_field".into(), "".into()),
            ("empty_list".into(), "[]".into()),
            ("flow_list".into(), "[\"a, b\", en]".into()),
            ("block_list".into(), "[rust, gpui]".into()),
            ("flush_list".into(), "[alpha, beta]".into()),
        ]
    );
    assert_eq!(body.text, "Body.");

    // Top-level flow mapping is also a valid nonempty YAML mapping.
    let flow = page("---\n{title: Flow, languages: [en, fr]}\n---\nBody.\n");
    let [Block::FrontMatter(FrontMatter::Fields { entries, .. }), Block::Paragraph(_)] =
        &flow.blocks[..]
    else {
        panic!("unexpected blocks: {:?}", flow.blocks);
    };
    assert_eq!(
        entries,
        &[
            ("title".into(), "Flow".into()),
            ("languages".into(), "[en, fr]".into()),
        ]
    );
}

#[test]
fn front_matter_respects_folded_and_literal_scalars_and_indented_delimiter() {
    let source = concat!(
        "---\n",
        "title: Chats and windows\n",
        "summary: >-\n",
        "  Start a chat, name the tab and open\n",
        "  a second window for another project.\n",
        "folded_paras: >\n",
        "  First sentence\n",
        "  continues here.\n",
        "\n",
        "  Second paragraph.\n",
        "    indented code line\n",
        "  Back to normal.\n",
        "literal_note: |\n",
        "  First\tline\n",
        "  ---\n",
        "  Third line\n",
        "---\n",
        "\n",
        "# Start a chat\n",
    );
    let parsed = page(source);
    let [Block::FrontMatter(FrontMatter::Fields { entries, .. }), Block::Heading(1, heading)] =
        &parsed.blocks[..]
    else {
        panic!("unexpected blocks: {:?}", parsed.blocks);
    };
    assert_eq!(
        entries,
        &[
            ("title".into(), "Chats and windows".into()),
            (
                "summary".into(),
                "Start a chat, name the tab and open a second window for another project.".into(),
            ),
            (
                "folded_paras".into(),
                "First sentence continues here.\nSecond paragraph.\n  indented code line\nBack to normal.".into(),
            ),
            ("literal_note".into(), "First\tline\n---\nThird line".into()),
        ]
    );
    assert_eq!(heading.text, "Start a chat");
}

#[test]
fn front_matter_falls_back_to_indented_yaml_block_for_nested_data() {
    let nested_map = concat!(
        "---\n",
        "title: Example\n",
        "author:\n",
        "  name: Alice\n",
        "  role: Editor\n",
        "---\n",
        "\n",
        "## Notes\n",
    );
    let parsed = page(nested_map);
    let [Block::FrontMatter(FrontMatter::Yaml(yaml)), Block::Heading(2, heading)] =
        &parsed.blocks[..]
    else {
        panic!("expected YAML fallback, got {:?}", parsed.blocks);
    };
    let lines: Vec<&str> = (0..yaml.document.line_count())
        .map(|i| yaml.document.line(i))
        .collect();
    assert_eq!(
        lines,
        [
            "title: Example",
            "author:",
            "  name: Alice",
            "  role: Editor"
        ]
    );
    assert!(
        yaml.highlights().is_some(),
        "YAML fallback should carry syntax highlights"
    );
    assert_eq!(heading.text, "Notes");
    assert_eq!(
        parsed.rows.iter().map(Row::text).collect::<Vec<_>>(),
        [
            "title: Example",
            "author:",
            "  name: Alice",
            "  role: Editor",
            "Notes",
        ]
    );

    // Trailing blank interior line before closing `---` survives in Fallback C
    // (LF and CRLF) and copies cleanly before the Markdown body.
    for trailing_blank in [
        "---\nauthor:\n  name: Alice\n\n---\nBody\n",
        "---\r\nauthor:\r\n  name: Alice\r\n\r\n---\r\nBody\r\n",
    ] {
        let parsed = page(trailing_blank);
        assert!(matches!(
            &parsed.blocks[..],
            [Block::FrontMatter(FrontMatter::Yaml(_)), Block::Paragraph(p)] if p.text == "Body"
        ));
        assert_eq!(
            parsed.rows.iter().map(Row::text).collect::<Vec<_>>(),
            ["author:", "  name: Alice", "", "Body"]
        );
        assert_eq!(
            parsed.selected_text(
                Position { row: 0, offset: 0 },
                Position { row: 3, offset: 4 }
            ),
            Some("author:\n  name: Alice\n\nBody".into())
        );
    }

    // Other nested structures also use the indented YAML fallback without delimiters.
    for (label, doc) in [
        (
            "flow mapping",
            "---\ntitle: A\nmeta: {a: 1, b: 2}\n---\nBody\n",
        ),
        (
            "list of mappings",
            "---\nauthors:\n  - name: Alice\n    role: Editor\n  - name: Bob\n---\nBody\n",
        ),
        (
            "nested sequence",
            "---\nmatrix:\n  - [1, 2]\n  - [3, 4]\n---\nBody\n",
        ),
        (
            "multiline list item",
            "---\nnotes:\n  - |\n    line one\n    line two\n---\nBody\n",
        ),
    ] {
        let parsed = page(doc);
        assert!(
            matches!(
                &parsed.blocks[..],
                [Block::FrontMatter(FrontMatter::Yaml(_)), Block::Paragraph(p)] if p.text == "Body"
            ),
            "{label}: unexpected blocks {:?}",
            parsed.blocks
        );
        assert!(
            !parsed.rows.iter().any(|row| row.text().trim() == "---"),
            "{label}: delimiter lines must be omitted"
        );
    }
}

#[test]
fn front_matter_recognizes_only_one_header_preserves_body_blocks_and_suppresses_metadata_images() {
    let source = concat!(
        "---\n",
        "title: \"# Not a heading [link](other.md) ![alt](meta.png)\"\n",
        "cover: Preview ![shot](../assets/shot.png)\n",
        "diagram: |\n",
        "  ![diagram](../assets/diagram.png)\n",
        "---\n",
        "\n",
        "## Real Heading\n",
        "\n",
        "A paragraph with [a link](guide.md).\n",
        "\n",
        "![Real](../assets/real.png)\n",
        "\n",
        "- item\n",
        "\n",
        "> quoted\n",
        "\n",
        "```rust\n",
        "fn main() {}\n",
        "```\n",
        "\n",
        "| Col |\n",
        "| --- |\n",
        "| val |\n",
        "\n",
        "---\n",
        "second: not front matter\n",
        "---\n",
    );
    let parsed = page(source);

    let front_matter_count = parsed
        .blocks
        .iter()
        .filter(|block| matches!(block, Block::FrontMatter(_)))
        .count();
    assert_eq!(front_matter_count, 1, "only one leading header recognized");

    // Metadata image syntax must never produce image requests; body images still load.
    assert_eq!(parsed.local_images(), ["assets/real.png"]);

    assert!(matches!(
        &parsed.blocks[0],
        Block::FrontMatter(FrontMatter::Fields { entries, .. })
            if entries[0].1 == "# Not a heading [link](other.md) ![alt](meta.png)"
                && entries[1].1 == "Preview ![shot](../assets/shot.png)"
                && entries[2].1 == "![diagram](../assets/diagram.png)"
    ));
    assert!(matches!(&parsed.blocks[1], Block::Heading(2, h) if h.text == "Real Heading"));
    assert!(matches!(&parsed.blocks[2], Block::Paragraph(p) if p.links.len() == 1));
    assert!(matches!(
        &parsed.blocks[3],
        Block::Images(imgs) if imgs.len() == 1
            && imgs[0].source == MarkdownImageSource::Local("assets/real.png".into())
    ));
    assert!(matches!(&parsed.blocks[4], Block::List { .. }));
    assert!(matches!(&parsed.blocks[5], Block::Quote(_)));
    assert!(matches!(&parsed.blocks[6], Block::Code(_)));
    assert!(matches!(&parsed.blocks[7], Block::Table { .. }));
    // Second `--- ... ---` stays ordinary Markdown (Rule + Setext heading).
    assert!(matches!(&parsed.blocks[8], Block::Rule));
    assert!(matches!(
        &parsed.blocks[9],
        Block::Heading(2, h) if h.text == "second: not front matter"
    ));

    // Metadata-only documents (both Option A and Fallback C) with image syntax add zero image requests.
    let meta_only = page("---\nimage: \"![pic](local.png)\"\n---\nPlain body.\n");
    assert!(matches!(
        meta_only.blocks.first(),
        Some(Block::FrontMatter(FrontMatter::Fields { .. }))
    ));
    assert!(meta_only.local_images().is_empty());

    let nested_meta = page("---\nmedia:\n  cover: \"![nested](nested.png)\"\n---\nPlain body.\n");
    assert!(matches!(
        nested_meta.blocks.first(),
        Some(Block::FrontMatter(FrontMatter::Yaml(_)))
    ));
    assert!(nested_meta.local_images().is_empty());

    // Plain scalar continuation line starting with `!` is valid YAML and must
    // fold into the field with zero image requests.
    let continued_img = concat!(
        "---\n",
        "title: Part one\n",
        "  ![image](photo.png)\n",
        "\n",
        "status: draft\n",
        "---\n",
        "Body\n",
    );
    let parsed = page(continued_img);
    let [Block::FrontMatter(FrontMatter::Fields { entries, .. }), Block::Paragraph(body)] =
        &parsed.blocks[..]
    else {
        panic!(
            "expected plain continuation front matter, got {:?}",
            parsed.blocks
        );
    };
    assert_eq!(
        entries,
        &[
            ("title".into(), "Part one ![image](photo.png)".into()),
            ("status".into(), "draft".into()),
        ]
    );
    assert_eq!(body.text, "Body");
    assert!(parsed.local_images().is_empty());
}

#[test]
fn front_matter_invalid_empty_unclosed_and_prose_inputs_stay_unchanged_markdown() {
    let cases = [
        (
            "unclosed",
            "---\ntitle: Example\nstatus: draft\n\n## Notes\n",
        ),
        ("empty", "---\n---\nBody text.\n"),
        ("blank lines only", "---\n\n   \n---\nBody text.\n"),
        (
            "comment only (heading between rules)",
            "---\n# Heading\n---\nBody text.\n",
        ),
        ("top-level sequence", "---\n- one\n- two\n---\nBody text.\n"),
        (
            "ordinary prose between rules",
            "---\nJust ordinary prose.\n---\nBody text.\n",
        ),
        ("empty flow mapping", "---\n{}\n---\nBody text.\n"),
        (
            "unclosed double quote",
            "---\ntitle: \"unclosed\n---\nBody text.\n",
        ),
        (
            "unclosed single quote",
            "---\ntitle: 'unclosed\n---\nBody text.\n",
        ),
        (
            "unclosed flow sequence",
            "---\nlanguages: [en, fr\n---\nBody text.\n",
        ),
        (
            "unclosed flow mapping",
            "---\nmeta: {a: 1\n---\nBody text.\n",
        ),
        (
            "colon in plain scalar",
            "---\ntitle: Part 1: Intro\n---\nBody text.\n",
        ),
        (
            "prose line after mapping",
            "---\ntitle: Example\nNot a mapping line\n---\nBody text.\n",
        ),
        (
            "tab indentation",
            "---\n\ttitle: Example\n---\nBody text.\n",
        ),
        (
            "space-plus-tab indentation",
            "---\n \ttitle: Example\n---\nBody text.\n",
        ),
        (
            "comment then tab indentation",
            "---\n# comment\n\ttitle: Example\n---\nBody text.\n",
        ),
        (
            "tab indentation in nested mapping",
            "---\nauthor:\n\tname: Alice\n---\nBody text.\n",
        ),
        (
            "tab indentation in block scalar",
            "---\nnote: |\n\tvalue\n---\nBody text.\n",
        ),
        (
            "malformed nested value",
            "---\nauthor:\n  name: [unclosed\n---\nBody text.\n",
        ),
        (
            "dot closing marker",
            "---\ntitle: Example\n...\nBody text.\n",
        ),
        (
            "trailing junk after quote",
            "---\ntitle: \"Example\" extra\n---\nBody text.\n",
        ),
        (
            "trailing junk after list",
            "---\nlanguages: [en, fr] extra\n---\nBody text.\n",
        ),
        ("undefined alias", "---\nowner: *unknown\n---\nBody text.\n"),
        (
            "markdown bold syntax",
            "---\ntitle: **Important**\n---\nBody text.\n",
        ),
        (
            "repeated node properties",
            "---\na:\n  &x\n  &y\n---\nBody text.\n",
        ),
        (
            "leading blank line",
            "\n---\ntitle: Example\n---\nBody text.\n",
        ),
        (
            "indented opening delimiter",
            "  ---\ntitle: Example\n---\nBody text.\n",
        ),
        ("setext heading", "Heading\n---\nBody text.\n"),
        (
            "fenced example",
            "```markdown\n---\ntitle: Example\n---\n```\nBody text.\n",
        ),
    ];

    for (label, source) in cases {
        let parsed = page(source);
        assert!(
            !parsed
                .blocks
                .iter()
                .any(|block| matches!(block, Block::FrontMatter(_))),
            "{label}: must not recognize front matter, got {:?}",
            parsed.blocks
        );
        // Verify lossless fallback against parsing the same text without front matter:
        // Compact parsing never recognizes front matter, so every block's visible text
        // (and count for simple cases) stays intact with zero discarded prefix.
        let combined: String = parsed
            .rows
            .iter()
            .map(Row::text)
            .collect::<Vec<_>>()
            .join("\n");
        if source.contains("Body text.") {
            assert!(
                combined.contains("Body text."),
                "{label}: body lost in {combined:?}"
            );
        }
        if source.contains("title: Example") {
            assert!(
                combined.contains("title: Example"),
                "{label}: prefix lost in {combined:?}"
            );
        }
    }

    // Specifically verify unclosed front matter preserves the leading rule and all lines.
    let unclosed = page("---\ntitle: Example\nstatus: draft\n\n## Notes\n");
    assert!(matches!(unclosed.blocks[0], Block::Rule));
    assert!(matches!(
        &unclosed.blocks[1],
        Block::Paragraph(p) if p.text == "title: Example status: draft"
    ));
    assert!(matches!(
        &unclosed.blocks[2],
        Block::Heading(2, h) if h.text == "Notes"
    ));

    // Heading between two rules stays Rule + Heading(1) + Rule + Paragraph.
    let heading_between = page("---\n# Heading\n---\nBody text.\n");
    assert!(matches!(heading_between.blocks[0], Block::Rule));
    assert!(matches!(
        &heading_between.blocks[1],
        Block::Heading(1, h) if h.text == "Heading"
    ));
    assert!(matches!(heading_between.blocks[2], Block::Rule));

    // Tab-indented line between two rules stays Rule + indented Code + Rule + Paragraph.
    let tab_indented = page("---\n\ttitle: Example\n---\nBody text.\n");
    assert!(matches!(tab_indented.blocks[0], Block::Rule));
    assert!(matches!(
        &tab_indented.blocks[1],
        Block::Code(code) if code.document.line(0) == "title: Example"
    ));
    assert!(matches!(tab_indented.blocks[2], Block::Rule));
    assert!(matches!(
        &tab_indented.blocks[3],
        Block::Paragraph(p) if p.text == "Body text."
    ));
}

#[test]
fn front_matter_does_not_affect_compact_markdown() {
    let source = concat!(
        "---\n",
        "title: Example\n",
        "status: draft\n",
        "languages: [en, fr]\n",
        "---\n",
        "\n",
        "## Notes\n",
        "\n",
        "Body text.\n",
    );
    let compact = Page::parse_compact(source);
    assert!(
        !compact
            .blocks
            .iter()
            .any(|block| matches!(block, Block::FrontMatter(_))),
        "Compact mode must not parse front matter: {:?}",
        compact.blocks
    );
    assert!(matches!(compact.blocks[0], Block::Rule));
    assert!(matches!(compact.blocks[1], Block::Heading(2, _)));
    assert!(matches!(&compact.blocks[2], Block::Heading(2, h) if h.text == "Notes"));
    assert!(matches!(&compact.blocks[3], Block::Paragraph(p) if p.text == "Body text."));
}

#[test]
fn front_matter_parsing_stays_bounded_on_untrusted_files() {
    // 1. Oversized front matter (> 64 KiB) falls back cleanly.
    let huge_val = "x".repeat(70 * 1024);
    let oversized = format!("---\ntitle: {huge_val}\n---\nBody.\n");
    let parsed = page(&oversized);
    assert!(!matches!(
        parsed.blocks.first(),
        Some(Block::FrontMatter(_))
    ));

    // 2. Too many lines (> 1024) falls back cleanly.
    let mut many_lines = String::from("---\n");
    for i in 0..1_100 {
        many_lines.push_str(&format!("k{i}: v{i}\n"));
    }
    many_lines.push_str("---\nBody.\n");
    let parsed = page(&many_lines);
    assert!(!matches!(
        parsed.blocks.first(),
        Some(Block::FrontMatter(_))
    ));

    // 3. Deeply nested YAML collections and chained node properties must not
    // overflow a 512 KB stack.
    let deep_seq = format!(
        "---\na: {}{}\n---\nBody.\n",
        "[".repeat(4_000),
        "]".repeat(4_000)
    );
    let deep_map = format!(
        "---\n{}{}\n---\nBody.\n",
        "{a: ".repeat(1_000),
        "}".repeat(1_000)
    );
    let mut deep_block = String::from("---\n");
    for depth in 0..100 {
        deep_block.push_str(&format!("{}k{depth}:\n", "  ".repeat(depth)));
    }
    deep_block.push_str(&format!("{}leaf\n---\nBody.\n", "  ".repeat(100)));
    let mut chained_props = String::from("---\na:\n");
    for i in 0..1_000 {
        chained_props.push_str(&format!("  &a{i}\n"));
    }
    chained_props.push_str("---\nBody.\n");

    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || {
            for input in [deep_seq, deep_map, deep_block, chained_props] {
                let parsed = Page::parse(&input, "untrusted.md");
                assert!(
                    !matches!(parsed.blocks.first(), Some(Block::FrontMatter(_))),
                    "deeply nested or malformed untrusted YAML should fall back cleanly"
                );
            }
        })
        .unwrap()
        .join()
        .unwrap();

    // 4. Billion-laughs YAML anchor/alias bomb never expands aliases.
    let bomb = concat!(
        "---\n",
        "a: &a [lol, lol, lol, lol, lol, lol, lol, lol, lol]\n",
        "b: &b [*a, *a, *a, *a, *a, *a, *a, *a, *a]\n",
        "c: &c [*b, *b, *b, *b, *b, *b, *b, *b, *b]\n",
        "d: &d [*c, *c, *c, *c, *c, *c, *c, *c, *c]\n",
        "e: &e [*d, *d, *d, *d, *d, *d, *d, *d, *d]\n",
        "f: &f [*e, *e, *e, *e, *e, *e, *e, *e, *e]\n",
        "---\n",
        "Body.\n",
    );
    let parsed = page(bomb);
    assert!(matches!(
        &parsed.blocks[..],
        [Block::FrontMatter(FrontMatter::Yaml(yaml)), Block::Paragraph(p)]
            if yaml.document.line_count() == 6 && p.text == "Body."
    ));
}

#[test]
fn front_matter_selection_copy_and_reload_equivalence() {
    let source = concat!(
        "---\n",
        "title: Example\n",
        "status: draft\n",
        "languages: [en, fr]\n",
        "---\n",
        "\n",
        "## Notes\n",
        "\n",
        "Body text.\n",
    );
    let parsed = page(source);

    // Selection spanning front matter rows into the body heading and paragraph.
    assert_eq!(
        parsed.selected_text(
            Position { row: 0, offset: 0 },
            Position { row: 4, offset: 4 }
        ),
        Some("title\tExample\nstatus\tdraft\nlanguages\t[en, fr]\nNotes\nBody".into())
    );
    // Reverse drag from body up into the middle front matter row selects whole field rows.
    assert_eq!(
        parsed.selected_text(
            Position { row: 3, offset: 3 },
            Position { row: 1, offset: 12 }
        ),
        Some("status\tdraft\nlanguages\t[en, fr]\nNot".into())
    );

    // Field-only reload changes row text and rendered output even when body is identical.
    let field_edited = page(&source.replace("status: draft", "status: published"));
    assert!(!parsed.matches_text(&field_edited));
    assert!(!parsed.same_rendered(&field_edited));

    // Identical rewrite matches both text and rendered output.
    let identical = page(source);
    assert!(parsed.matches_text(&identical));
    assert!(parsed.same_rendered(&identical));

    // Body formatting-only edit with identical front matter preserves row text.
    let body_formatted = page(&source.replace("Body text.", "**Body** text."));
    assert!(parsed.matches_text(&body_formatted));
    assert!(!parsed.same_rendered(&body_formatted));

    // Fallback C selection preserves leading indentation across the panel boundary.
    let nested = page("---\nauthor:\n  name: Alice\n  role: Editor\n---\n\nBody.\n");
    assert_eq!(
        nested.selected_text(
            Position { row: 1, offset: 0 },
            Position { row: 3, offset: 4 }
        ),
        Some("  name: Alice\n  role: Editor\nBody".into())
    );
    let nested_edited = page("---\nauthor:\n  name: Bob\n  role: Editor\n---\n\nBody.\n");
    assert!(!nested.matches_text(&nested_edited));
    assert!(!nested.same_rendered(&nested_edited));
}

#[test]
fn front_matter_visual_layout_wrapping_selection_and_reload() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        store.settings.files_font_size = Some(18);
    });

    let source = concat!(
        "---\n",
        "title: Example\n",
        "very_long_front_matter_key_name: draft\n",
        "languages: [en, fr]\n",
        "summary: >-\n",
        "  Start a chat, name the tab and open\n",
        "  a second window for another project.\n",
        "literal_note: |\n",
        "  First line\n",
        "  Second line\n",
        "---\n",
        "\n",
        "## Notes\n",
        "\n",
        "Body text.\n",
    );
    let window = cx.add_window(move |_, cx| {
        let parsed = Arc::new(Page::parse(source, "docs/guide.md"));
        MarkdownView::new(parsed, "docs/guide.md".into(), Default::default(), cx)
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    // Narrow viewer + increased font size across both dark and light themes:
    // keys share one aligned column, values stay clear of keys, and long text
    // wraps without horizontal overflow or extra copied line breaks.
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        visual.simulate_resize(gpui::size(px(280.), px(640.)));
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.run_until_parked();

        assert!(visual.debug_bounds("FILE_MD_FRONT_MATTER").is_some());
        let first_key = visual.debug_bounds("FILE_MD_FM_KEY 0").unwrap();
        let single_row_h = visual
            .debug_bounds("FILE_MD_FM_VALUE 0")
            .unwrap()
            .size
            .height;
        let row_selectors = [
            "FILE_MD_FM_ROW 0",
            "FILE_MD_FM_ROW 1",
            "FILE_MD_FM_ROW 2",
            "FILE_MD_FM_ROW 3",
            "FILE_MD_FM_ROW 4",
        ];
        let key_selectors = [
            "FILE_MD_FM_KEY 0",
            "FILE_MD_FM_KEY 1",
            "FILE_MD_FM_KEY 2",
            "FILE_MD_FM_KEY 3",
            "FILE_MD_FM_KEY 4",
        ];
        let value_selectors = [
            "FILE_MD_FM_VALUE 0",
            "FILE_MD_FM_VALUE 1",
            "FILE_MD_FM_VALUE 2",
            "FILE_MD_FM_VALUE 3",
            "FILE_MD_FM_VALUE 4",
        ];
        for row_ix in 0..5 {
            let row = visual.debug_bounds(row_selectors[row_ix]).unwrap();
            let key = visual.debug_bounds(key_selectors[row_ix]).unwrap();
            let value = visual.debug_bounds(value_selectors[row_ix]).unwrap();
            assert_eq!(
                key.left(),
                first_key.left(),
                "{variant:?} row {row_ix} key left"
            );
            assert_eq!(
                key.size.width, first_key.size.width,
                "{variant:?} row {row_ix} shared key width"
            );
            assert!(
                key.right() < value.left(),
                "{variant:?} row {row_ix} key overlaps value: key={key:?} value={value:?}"
            );
            assert!(
                value.right() <= row.right() + px(1.),
                "{variant:?} row {row_ix} value clips row: value={value:?} row={row:?}"
            );
        }

        // Long key and folded summary wrap onto multiple visual lines.
        let long_key = visual.debug_bounds("FILE_MD_FM_KEY 1").unwrap();
        let summary_val = visual.debug_bounds("FILE_MD_FM_VALUE 3").unwrap();
        let literal_val = visual.debug_bounds("FILE_MD_FM_VALUE 4").unwrap();
        assert!(
            long_key.size.height > single_row_h,
            "{variant:?}: long key should wrap in narrow viewer: {long_key:?} vs {single_row_h:?}"
        );
        assert!(
            summary_val.size.height > single_row_h,
            "{variant:?}: folded summary should wrap visually: {summary_val:?} vs {single_row_h:?}"
        );
        assert!(
            literal_val.size.height > single_row_h,
            "{variant:?}: literal block scalar should keep its line break: {literal_val:?}"
        );
    }

    // Drag-select across front matter rows into the body heading.
    let fm_row_2 = visual.debug_bounds("FILE_MD_FM_ROW 2").unwrap();
    let heading = visual.debug_bounds("FILE_MD_TEXT 5").unwrap();
    let from = point(fm_row_2.left() + px(6.), fm_row_2.center().y);
    let to = point(heading.right() - px(2.), heading.center().y);
    visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();

    let copied = window
        .read_with(&visual, |view, _| view.selected_text())
        .unwrap()
        .expect("selection across front matter and body");
    assert_eq!(
        copied,
        concat!(
            "languages\t[en, fr]\n",
            "summary\tStart a chat, name the tab and open a second window for another project.\n",
            "literal_note\tFirst line\nSecond line\n",
            "Notes",
        ),
        "visual wrapping must not insert extra line breaks, while literal newlines survive"
    );

    // Body formatting-only edit preserves the selection across the front matter boundary.
    let formatted = Arc::new(Page::parse(
        &source.replace("Body text.", "**Body** text."),
        "docs/guide.md",
    ));
    window
        .update(&mut visual, |view, _, cx| {
            view.set_page(formatted, Default::default(), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        window
            .read_with(&visual, |view, _| view.selected_text())
            .unwrap()
            .as_deref(),
        Some(copied.as_str())
    );

    // Field-only edit refreshes the preview and clears stale selection.
    let edited_field = Arc::new(Page::parse(
        &source.replace("title: Example", "title: Updated"),
        "docs/guide.md",
    ));
    window
        .update(&mut visual, |view, _, cx| {
            view.set_page(edited_field, Default::default(), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        window
            .read_with(&visual, |view, _| view.selected_text())
            .unwrap(),
        None
    );
    assert_eq!(
        window
            .read_with(&visual, |view, _| view.page().rows[0].text())
            .unwrap(),
        "title\tUpdated"
    );

    // Removing the closing delimiter falls back to full Markdown; restoring returns the table.
    let unclosed = Arc::new(Page::parse(
        &source.replacen("\n---\n", "\n\n", 1),
        "docs/guide.md",
    ));
    window
        .update(&mut visual, |view, _, cx| {
            view.set_page(unclosed, Default::default(), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("FILE_MD_FRONT_MATTER").is_none());

    let restored = Arc::new(Page::parse(source, "docs/guide.md"));
    window
        .update(&mut visual, |view, _, cx| {
            view.set_page(restored, Default::default(), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("FILE_MD_FRONT_MATTER").is_some());

    // Nested mapping renders as Fallback C (`FILE_MD_FM_YAML`), preserves indentation
    // across selection into the body, and keeps no `---` delimiter rows.
    let nested = concat!(
        "---\n",
        "title: Nested\n",
        "author:\n",
        "  name: Alice\n",
        "  role: Editor\n",
        "---\n",
        "\n",
        "## Notes\n",
    );
    let nested_page = Arc::new(Page::parse(nested, "docs/guide.md"));
    window
        .update(&mut visual, |view, _, cx| {
            view.set_page(nested_page, Default::default(), cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("FILE_MD_FM_YAML").is_some());
    assert!(visual.debug_bounds("FILE_MD_FRONT_MATTER").is_none());

    let indented_line = visual.debug_bounds("FILE_MD_TEXT 2").unwrap();
    let body_heading = visual.debug_bounds("FILE_MD_TEXT 4").unwrap();
    let drag_start = point(indented_line.left() + px(1.), indented_line.center().y);
    let drag_end = point(body_heading.right() - px(2.), body_heading.center().y);
    visual.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(drag_end, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(drag_end, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        window
            .read_with(&visual, |view, _| view.selected_text())
            .unwrap()
            .as_deref(),
        Some("  name: Alice\n  role: Editor\nNotes")
    );
}

// ── Inline Markdown images (#1786) ─────────────────────────────────────

fn encode_test_png(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(width, height, image::Rgba([0x3b, 0x82, 0xf6, 0xff]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode png");
    out.into_inner()
}

fn encode_test_webp(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(width, height, image::Rgba([0x10, 0xb9, 0x81, 0xff]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut out, image::ImageFormat::WebP)
        .expect("encode webp");
    out.into_inner()
}

fn test_badge_svg(width: u32, height: u32, label: &str) -> Vec<u8> {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}"><rect width="{width}" height="{height}" rx="3" fill="#2ea44f"/><text x="8" y="14" font-size="11" fill="#ffffff">{label}</text></svg>"##
    )
    .into_bytes()
}

#[test]
fn consecutive_inline_images_group_into_one_wrapping_row_while_text_splits() {
    let source = concat!(
        "## ![HeadIcon](icon.svg) Heading\n\n",
        "[![Stars](https://img.shields.io/github/stars/yicheng47/runner)](https://github.com/yicheng47/runner) ",
        "[![License](https://img.shields.io/badge/license-MIT-blue)](https://example.com/license)\n\n",
        "![Solo](solo.png)\n\n",
        "Before ![Mid](mid.png) after\n\n",
        "| Badges |\n| --- |\n| ![A](a.svg) ![B](https://img.shields.io/badge/b-ok-green) |\n",
    );
    let parsed = page(source);

    // Heading flattens images to alt text.
    assert!(matches!(&parsed.blocks[0], Block::Heading(2, h) if h.text == "HeadIcon Heading"));
    // Consecutive linked badges separated only by whitespace group into one horizontal row.
    let Block::Images(badges) = &parsed.blocks[1] else {
        panic!("expected badge row, got {:?}", parsed.blocks[1]);
    };
    assert_eq!(badges.len(), 2);
    assert_eq!(
        badges[0].source,
        MarkdownImageSource::Remote("https://img.shields.io/github/stars/yicheng47/runner".into())
    );
    assert_eq!(
        badges[0].link.as_deref(),
        Some("https://github.com/yicheng47/runner")
    );
    assert_eq!(
        badges[1].source,
        MarkdownImageSource::Remote("https://img.shields.io/badge/license-MIT-blue".into())
    );
    assert_eq!(
        badges[1].link.as_deref(),
        Some("https://example.com/license")
    );
    // Blank line starts a separate standalone image row.
    assert!(matches!(&parsed.blocks[2], Block::Images(imgs) if imgs.len() == 1));
    // Mixed text + image splits cleanly into neighboring paragraphs.
    assert!(matches!(&parsed.blocks[3], Block::Paragraph(p) if p.text == "Before "));
    assert!(matches!(&parsed.blocks[4], Block::Images(imgs) if imgs.len() == 1));
    assert!(matches!(&parsed.blocks[5], Block::Paragraph(p) if p.text == " after"));
    // Table cells keep both local and remote Piece::Image inline.
    let Block::Table { rows, .. } = &parsed.blocks[6] else {
        panic!("{:?}", parsed.blocks[6]);
    };
    assert_eq!(rows[0][0].len(), 2);
    assert!(matches!(&rows[0][0][0], Piece::Image(i) if i.source.as_local() == Some("docs/a.svg")));
    assert!(matches!(
        &rows[0][0][1],
        Piece::Image(i) if i.source.as_remote() == Some("https://img.shields.io/badge/b-ok-green")
    ));
    // Row::text() for image rows is empty and deterministic; table row text uses alt text.
    assert_eq!(parsed.rows[1].text(), "");
    assert_eq!(parsed.rows[7].text(), "AB");
}

#[test]
fn image_source_routing_enforces_root_and_https_across_modes() {
    let sample = concat!(
        "![Local](assets/shot.png)\n\n",
        "![RootRel](/images/logo.svg)\n\n",
        "![Https](https://cdn.example.com/pic?v=1)\n\n",
        "![Http](http://insecure.example.com/pic.png)\n\n",
        "![File](file:///etc/passwd)\n\n",
        "![Data](data:image/png;base64,AAAA)\n\n",
        "![Js](javascript:alert(1))\n\n",
        "![Escape](../../secret.png)\n\n",
        "![Backslash](assets\\shot.png)\n\n",
        "![EncBackslash](assets%5Cshot.png)\n\n",
        "![Creds](https://user:pass@example.com/pic.png)\n\n",
        "![ProtoRel](//example.com/pic.png)\n",
    );

    // Document mode (Files): local relative + root-relative -> Local; https -> Remote;
    // all unsafe schemes / escaping / backslashes / creds -> Blocked (never local or remote).
    let doc = Page::parse(sample, "docs/README.md");
    assert_eq!(
        doc.local_images(),
        ["docs/assets/shot.png", "images/logo.svg"]
    );
    assert_eq!(doc.remote_images(), ["https://cdn.example.com/pic?v=1"]);
    assert!(matches!(
        &doc.blocks[3],
        Block::Images(imgs) if matches!(imgs[0].source, MarkdownImageSource::Blocked { reason: BlockedImageReason::HttpsOnly, .. })
    ));
    assert!(matches!(
        &doc.blocks[4],
        Block::Images(imgs) if matches!(imgs[0].source, MarkdownImageSource::Blocked { reason: BlockedImageReason::UnsupportedScheme, .. })
    ));
    assert!(matches!(
        &doc.blocks[7],
        Block::Images(imgs) if matches!(imgs[0].source, MarkdownImageSource::Blocked { reason: BlockedImageReason::EscapesRoot, .. })
    ));
    assert!(matches!(
        &doc.blocks[8],
        Block::Images(imgs) if matches!(imgs[0].source, MarkdownImageSource::Blocked { reason: BlockedImageReason::EscapesRoot, .. })
    ));
    assert!(matches!(
        &doc.blocks[9],
        Block::Images(imgs) if matches!(imgs[0].source, MarkdownImageSource::Blocked { reason: BlockedImageReason::EscapesRoot, .. })
    ));
    assert!(matches!(
        &doc.blocks[10],
        Block::Images(imgs) if matches!(imgs[0].source, MarkdownImageSource::Blocked { reason: BlockedImageReason::UnsupportedScheme, .. })
    ));

    // Compact LocalWorkspace (local mission with mission.cwd): resolves relative against "".
    let local_feed = Page::parse_compact_with_images(sample, CompactImageMode::LocalWorkspace);
    assert_eq!(
        local_feed.local_images(),
        ["assets/shot.png", "images/logo.svg"]
    );
    assert_eq!(
        local_feed.remote_images(),
        ["https://cdn.example.com/pic?v=1"]
    );

    // Compact RemoteMission: zero local_images, local relative becomes RemoteHostLocal chip.
    let remote_feed = Page::parse_compact_with_images(sample, CompactImageMode::RemoteMission);
    assert!(remote_feed.local_images().is_empty());
    assert_eq!(
        remote_feed.remote_images(),
        ["https://cdn.example.com/pic?v=1"]
    );
    assert!(matches!(
        &remote_feed.blocks[0],
        Block::Images(imgs) if matches!(
            &imgs[0].source,
            MarkdownImageSource::Blocked { raw, reason: BlockedImageReason::RemoteHostLocal }
                if raw == "assets/shot.png"
        )
    ));

    // Compact NoRoot (Role/Crew prompts, Skills, Chat Info, Template Import): zero local_images;
    // relative paths and blocked schemes stay inline alt text; only https:// is a Remote chip.
    let no_root = Page::parse_compact_with_images(sample, CompactImageMode::NoRoot);
    assert!(no_root.local_images().is_empty());
    assert_eq!(no_root.remote_images(), ["https://cdn.example.com/pic?v=1"]);
    assert!(matches!(&no_root.blocks[0], Block::Paragraph(p) if p.text == "Local"));
    assert!(matches!(&no_root.blocks[3], Block::Paragraph(p) if p.text == "Http"));
    assert!(matches!(&no_root.blocks[7], Block::Paragraph(p) if p.text == "Escape"));

    // Fallback labels when alt text is empty.
    assert_eq!(
        MarkdownImageSource::Local("assets/screens/shot.png".into()).fallback_label(),
        "shot.png"
    );
    assert_eq!(
        MarkdownImageSource::Remote(
            "https://img.shields.io/github/stars/yicheng47/runner?style=flat".into()
        )
        .fallback_label(),
        "img.shields.io/runner"
    );
    assert_eq!(
        MarkdownImageSource::Remote("https://example.com/".into()).fallback_label(),
        "example.com"
    );
}

#[test]
fn remote_image_fetcher_enforces_https_redirects_size_timeout_and_sniffing() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    struct ScriptedTransport {
        calls: Mutex<Vec<(String, &'static str, &'static str)>>,
        handler: Box<dyn Fn(&FetchRequest) -> TransportStep + Send + Sync>,
    }

    impl RemoteImageTransport for ScriptedTransport {
        fn get(&self, req: &FetchRequest) -> TransportStep {
            self.calls
                .lock()
                .unwrap()
                .push((req.url.to_string(), req.accept, req.user_agent));
            (self.handler)(req)
        }
    }

    // 1. Plain http:// and credentialed URLs are rejected before calling transport.
    let never_called = ScriptedTransport {
        calls: Mutex::new(Vec::new()),
        handler: Box::new(|_| panic!("transport must not be called")),
    };
    assert_eq!(
        fetch_remote_image_with(&never_called, "http://example.com/a.png").err(),
        Some(ImageFailureReason::HttpsOnly)
    );
    assert_eq!(
        fetch_remote_image_with(&never_called, "https://user:pass@example.com/a.png").err(),
        Some(ImageFailureReason::UnsupportedScheme)
    );
    assert_eq!(
        fetch_remote_image_with(&never_called, "file:///etc/passwd").err(),
        Some(ImageFailureReason::UnsupportedScheme)
    );
    assert!(never_called.calls.lock().unwrap().is_empty());

    // Production ReqwestTransport client builds cleanly and rejects plain HTTP locally before dialing.
    let reqwest_transport = super::remote_images::ReqwestTransport::new();
    assert!(super::remote_images::ReqwestTransport::build_client().is_ok());
    assert_eq!(
        fetch_remote_image_with(&reqwest_transport, "http://127.0.0.1:1/nope.png").err(),
        Some(ImageFailureReason::HttpsOnly)
    );

    // 2. HTTPS-to-HTTP redirect downgrade is rejected.
    let downgrade = ScriptedTransport {
        calls: Mutex::new(Vec::new()),
        handler: Box::new(|_| TransportStep::Redirect {
            location: Some("http://downgrade.example/img.png".into()),
        }),
    };
    assert_eq!(
        fetch_remote_image_with(&downgrade, "https://safe.example/start").err(),
        Some(ImageFailureReason::HttpsOnly)
    );
    assert_eq!(downgrade.calls.lock().unwrap().len(), 1);

    // 3. Redirect hop cap: 5 hops succeed; 6th redirect is rejected.
    let png_bytes = encode_test_png(12, 8);
    let png_for_5 = png_bytes.clone();
    let five_hops = ScriptedTransport {
        calls: Mutex::new(Vec::new()),
        handler: Box::new(move |req| {
            let path = req.url.path();
            if let Some(n) = path
                .strip_prefix("/hop/")
                .and_then(|s| s.parse::<usize>().ok())
            {
                if n < 5 {
                    return TransportStep::Redirect {
                        location: Some(format!("/hop/{}", n + 1)),
                    };
                }
            }
            TransportStep::Ok {
                content_type: Some("application/octet-stream".into()),
                content_length: Some(png_for_5.len() as u64),
                body: Box::new(std::io::Cursor::new(png_for_5.clone())),
            }
        }),
    };
    let decoded = fetch_remote_image_with(&five_hops, "https://cdn.example/hop/0")
        .expect("5 redirects should succeed");
    assert_eq!((decoded.width, decoded.height), (12, 8));
    let recorded = five_hops.calls.lock().unwrap();
    assert_eq!(recorded.len(), 6);
    assert_eq!(recorded[0].1, super::remote_images::IMAGE_ACCEPT_HEADER);
    assert!(recorded[0].2.starts_with("Runner/"));
    drop(recorded);

    let six_hops = ScriptedTransport {
        calls: Mutex::new(Vec::new()),
        handler: Box::new(|req| {
            let n = req
                .url
                .path()
                .strip_prefix("/hop/")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            TransportStep::Redirect {
                location: Some(format!("/hop/{}", n + 1)),
            }
        }),
    };
    assert_eq!(
        fetch_remote_image_with(&six_hops, "https://cdn.example/hop/0").err(),
        Some(ImageFailureReason::Failed)
    );
    assert_eq!(six_hops.calls.lock().unwrap().len(), 6);

    // 4. Streaming 10 MiB cap: Content-Length > 10 MiB aborts before reading any body bytes.
    struct PanicReader;
    impl std::io::Read for PanicReader {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("must not read body when Content-Length exceeds cap");
        }
    }
    let header_oversized = ScriptedTransport {
        calls: Mutex::new(Vec::new()),
        handler: Box::new(|_| TransportStep::Ok {
            content_type: Some("image/png".into()),
            content_length: Some(super::remote_images::MAX_REMOTE_IMAGE_BYTES + 1),
            body: Box::new(PanicReader),
        }),
    };
    assert_eq!(
        fetch_remote_image_with(&header_oversized, "https://cdn.example/huge").err(),
        Some(ImageFailureReason::TooLarge)
    );

    // Streaming > 10 MiB without Content-Length aborts immediately on crossing 10 MiB.
    struct InfiniteZeroReader {
        reads: Arc<AtomicUsize>,
    }
    impl std::io::Read for InfiniteZeroReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            buf.fill(0);
            Ok(buf.len())
        }
    }
    let chunk_reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = Arc::clone(&chunk_reads);
    let stream_oversized = ScriptedTransport {
        calls: Mutex::new(Vec::new()),
        handler: Box::new(move |_| TransportStep::Ok {
            content_type: Some("image/png".into()),
            content_length: None,
            body: Box::new(InfiniteZeroReader {
                reads: Arc::clone(&reads_clone),
            }),
        }),
    };
    assert_eq!(
        fetch_remote_image_with(&stream_oversized, "https://cdn.example/stream-huge").err(),
        Some(ImageFailureReason::TooLarge)
    );
    assert!(
        chunk_reads.load(Ordering::Relaxed) <= 700,
        "must stop streaming promptly past 10 MiB"
    );

    // 5. Timeout fallback.
    let timeout_transport = ScriptedTransport {
        calls: Mutex::new(Vec::new()),
        handler: Box::new(|_| TransportStep::TimedOut),
    };
    assert_eq!(
        fetch_remote_image_with(&timeout_transport, "https://cdn.example/slow").err(),
        Some(ImageFailureReason::TimedOut)
    );

    // 6. HTTP 200 HTML (even containing inline <svg>), JSON, and plain text are rejected.
    for (ct, body) in [
        (
            Some("text/html; charset=utf-8"),
            b"<!DOCTYPE html><html><body><svg><rect width=\"10\" height=\"10\"/></svg>404</body></html>".as_slice(),
        ),
        (
            None,
            b"<html><body><svg xmlns=\"http://www.w3.org/2000/svg\"></svg></body></html>".as_slice(),
        ),
        (
            Some("application/json"),
            br#"{"error":"<svg></svg>"}"#.as_slice(),
        ),
        (Some("text/plain"), b"Not found".as_slice()),
        (
            Some("text/plain; charset=utf-8"),
            "Error: 图片不可用".as_bytes(),
        ),
    ] {
        let body = body.to_vec();
        let ct = ct.map(str::to_owned);
        let err_page = ScriptedTransport {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(move |_| TransportStep::Ok {
                content_type: ct.clone(),
                content_length: Some(body.len() as u64),
                body: Box::new(std::io::Cursor::new(body.clone())),
            }),
        };
        assert_eq!(
            fetch_remote_image_with(&err_page, "https://cdn.example/error-200").err(),
            Some(ImageFailureReason::Failed)
        );
    }

    // 7. Extensionless shields.io-style SVG (2x rasterized, logical size preserved) + extensionless WebP.
    let badge_svg = test_badge_svg(96, 20, "passing");
    let badge_transport = ScriptedTransport {
        calls: Mutex::new(Vec::new()),
        handler: Box::new(move |_| TransportStep::Ok {
            content_type: Some("image/svg+xml;charset=utf-8".into()),
            content_length: Some(badge_svg.len() as u64),
            body: Box::new(std::io::Cursor::new(badge_svg.clone())),
        }),
    };
    let badge = fetch_remote_image_with(
        &badge_transport,
        "https://img.shields.io/github/stars/yicheng47/runner?style=flat-square",
    )
    .expect("extensionless shields.io SVG should decode");
    assert_eq!((badge.width, badge.height), (96, 20));
    let tex_size = badge.render.size(0);
    assert_eq!(
        (tex_size.width.0, tex_size.height.0),
        (192, 40),
        "SVG should rasterize at 2x logical size for HiDPI crispness"
    );

    let webp_bytes = encode_test_webp(24, 16);
    let webp_transport = ScriptedTransport {
        calls: Mutex::new(Vec::new()),
        handler: Box::new(move |_| TransportStep::Ok {
            content_type: None,
            content_length: Some(webp_bytes.len() as u64),
            body: Box::new(std::io::Cursor::new(webp_bytes.clone())),
        }),
    };
    let webp = fetch_remote_image_with(
        &webp_transport,
        "https://github.com/user-attachments/assets/550e8400-e29b-41d4-a716-446655440000",
    )
    .expect("extensionless WebP should sniff via magic bytes");
    assert_eq!((webp.width, webp.height), (24, 16));
}

#[test]
fn safe_markdown_image_decoding_handles_raster_svg_sandbox_limits_and_corrupt_bytes() {
    use super::remote_images::decode_markdown_bytes;

    // SVG with <text> and blocked external file/https <image> hrefs decodes safely at 2x.
    let sandboxed_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="20"><rect width="80" height="20" fill="#111"/><image href="file:///etc/passwd" width="20" height="20"/><image href="https://evil.example/track.png" width="20" height="20"/><text x="4" y="14" font-size="12" fill="#fff">build</text></svg>"##;
    let decoded = decode_markdown_bytes(
        sandboxed_svg,
        sandboxed_svg.len() as u64,
        Some(gpui::ImageFormat::Svg),
        None,
    )
    .expect("sandboxed SVG decodes cleanly");
    assert_eq!((decoded.width, decoded.height), (80, 20));
    assert_eq!(
        (
            decoded.render.size(0).width.0,
            decoded.render.size(0).height.0
        ),
        (160, 40)
    );

    // Oversized SVG dimensions rejected before allocating pixels.
    let huge_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20000" height="20000"><rect width="20000" height="20000"/></svg>"#;
    assert_eq!(
        decode_markdown_bytes(
            huge_svg,
            huge_svg.len() as u64,
            Some(gpui::ImageFormat::Svg),
            None
        )
        .err(),
        Some(ImageFailureReason::TooLarge)
    );

    // Oversized PNG header (> MAX_IMAGE_SIDE) rejected cleanly with TooLarge.
    let mut oversized_png = encode_test_png(1, 1);
    // Patch IHDR width to 20_000 (bytes 16..20) and recompute IHDR CRC (bytes 29..33).
    oversized_png[16..20].copy_from_slice(&20_000u32.to_be_bytes());
    let ihdr_crc = crc32_ieee(&oversized_png[12..29]);
    oversized_png[29..33].copy_from_slice(&ihdr_crc.to_be_bytes());
    assert_eq!(
        decode_markdown_bytes(
            &oversized_png,
            oversized_png.len() as u64,
            Some(gpui::ImageFormat::Png),
            None
        )
        .err(),
        Some(ImageFailureReason::TooLarge)
    );

    // Corrupt bytes fall back cleanly without panic.
    assert_eq!(
        decode_markdown_bytes(
            b"\x89PNG\r\n\x1a\ncorrupt",
            15,
            Some(gpui::ImageFormat::Png),
            None
        )
        .err(),
        Some(ImageFailureReason::Failed)
    );
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[test]
fn remote_image_cache_deduplicates_bounds_concurrency_evicts_lru_and_cancels_queued() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingPngTransport {
        png: Vec<u8>,
        total_calls: AtomicUsize,
    }

    impl RemoteImageTransport for CountingPngTransport {
        fn get(&self, _req: &FetchRequest) -> TransportStep {
            self.total_calls.fetch_add(1, Ordering::SeqCst);
            TransportStep::Ok {
                content_type: Some("image/png".into()),
                content_length: Some(self.png.len() as u64),
                body: Box::new(std::io::Cursor::new(self.png.clone())),
            }
        }
    }

    struct TwoViewsHost {
        view_a: gpui::Entity<MarkdownView>,
        view_b: Option<gpui::Entity<MarkdownView>>,
    }

    impl gpui::Render for TwoViewsHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().flex_1().min_h(px(0.)).child(self.view_a.clone()))
                .children(
                    self.view_b
                        .clone()
                        .map(|view| div().flex_1().min_h(px(0.)).child(view)),
                )
        }
    }

    // 32x32 RGBA = 4,096 decoded pixel bytes per image.
    let png = encode_test_png(32, 32);
    let transport = Arc::new(CountingPngTransport {
        png,
        total_calls: AtomicUsize::new(0),
    });

    let mut cx = TestAppContext::single();
    // Bounded to 3 entries and 12 KiB decoded pixel budget (3 * 4 KiB) so 6 URLs force LRU eviction.
    cx.update(|cx| {
        let mut cache =
            RemoteImageCache::with_transport_and_budget(transport.clone(), 3, 12 * 1024, 4);
        cache.set_hold_fetches(true);
        cx.set_global(cache);
    });

    // Two views sharing URLs 0..6 (plus duplicates inside one page): 6 unique URLs total.
    let md = (0..6)
        .map(|i| format!("![img{i}](https://cdn.example/{i})"))
        .collect::<Vec<_>>()
        .join(" ");
    let md_with_dup = format!("{md} ![dup](https://cdn.example/0)\n");
    let page_a = Arc::new(Page::parse(&md_with_dup, "README.md"));
    let page_b = Arc::new(Page::parse(&md_with_dup, "OTHER.md"));

    // Constructing MarkdownView without rendering it must trigger zero remote fetches.
    let view_a =
        cx.new(|cx| MarkdownView::new(page_a.clone(), "README.md".into(), Default::default(), cx));
    let view_b = cx.new(|cx| MarkdownView::new(page_b, "OTHER.md".into(), Default::default(), cx));
    cx.run_until_parked();
    assert_eq!(
        cx.read(|cx| cx.global::<RemoteImageCache>().fetch_attempts()),
        0,
        "unrendered MarkdownView must never start remote fetches"
    );

    let host = cx.add_window(|_, _| TwoViewsHost {
        view_a: view_a.clone(),
        view_b: Some(view_b.clone()),
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(480.), px(480.)));
    visual.run_until_parked();

    // Concurrency cap holds at most 4 in-flight fetches while the remaining 2 wait in queue.
    visual.read(|cx| {
        let cache = cx.global::<RemoteImageCache>();
        assert_eq!(cache.held_fetches_len(), 4);
        assert_eq!(cache.in_flight_count(), 6);
        assert_eq!(cache.max_concurrent_observed(), 4);
    });

    // Release gate so all 6 complete in order.
    visual.update(|_, cx| {
        let cache = cx.global_mut::<RemoteImageCache>();
        cache.set_hold_fetches(false);
        assert_eq!(cache.release_held_fetches(), 4);
    });
    visual.run_until_parked();

    visual.read(|cx| {
        let cache = cx.global::<RemoteImageCache>();
        assert_eq!(cache.in_flight_count(), 0);
        assert_eq!(
            cache.fetch_attempts(),
            6,
            "deduplication must fetch each unique URL exactly once across both views"
        );
        assert!(cache.max_concurrent_observed() <= 4);
        assert_eq!(cache.entry_count(), 3, "LRU cap retains at most 3 entries");
        assert!(
            cache.total_pixel_bytes() <= 12 * 1024,
            "decoded pixel budget must stay bounded"
        );
        assert_eq!(
            cache.dropped_textures(),
            3,
            "evicted LRU entries must drop their GPU atlas textures"
        );
    });
    assert_eq!(transport.total_calls.load(Ordering::SeqCst), 6);

    // Navigating a view away cancels queued (not-yet-started) fetches.
    host.update(&mut visual, |h, _, cx| {
        h.view_b = None;
        cx.notify();
    })
    .unwrap();
    visual.update(|_, cx| cx.global_mut::<RemoteImageCache>().set_hold_fetches(true));
    let cancel_md = (10..18)
        .map(|i| format!("![q{i}](https://cdn.example/{i})"))
        .collect::<Vec<_>>()
        .join(" ");
    let cancel_page = Arc::new(Page::parse(&cancel_md, "README.md"));
    view_a.update(&mut visual, |view, cx| {
        view.set_page(cancel_page, Default::default(), cx);
    });
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| cx.global::<RemoteImageCache>().held_fetches_len()),
        4
    );

    // Navigate view_a to a text-only page before releasing the 4 active slots;
    // the 4 still-queued URLs must be cancelled and never hit the transport.
    let plain_page = Arc::new(Page::parse("Just text.\n", "README.md"));
    view_a.update(&mut visual, |view, cx| {
        view.set_page(plain_page, Default::default(), cx);
    });
    visual.update(|_, cx| {
        let cache = cx.global_mut::<RemoteImageCache>();
        cache.set_hold_fetches(false);
        cache.release_held_fetches();
    });
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| cx.global::<RemoteImageCache>().in_flight_count()),
        0
    );
    assert_eq!(
        transport.total_calls.load(Ordering::SeqCst),
        6 + 4,
        "the 4 queued fetches after navigating away must never start"
    );

    // Pixel-budget eviction independently evicts entries even when entry count <= max_entries,
    // settles evicted rows to explicit unavailable chips (never stuck Loading…), and never loops.
    let big_png = encode_test_png(64, 64); // 16 KiB decoded RGBA (> half of 20 KiB budget)
    let big_transport = Arc::new(CountingPngTransport {
        png: big_png.clone(),
        total_calls: AtomicUsize::new(0),
    });
    visual.update(|_, cx| {
        RemoteImageCache::clear(cx);
        cx.set_global(RemoteImageCache::with_transport_and_budget(
            big_transport.clone(),
            10,
            20 * 1024,
            4,
        ));
    });
    let two_big = Arc::new(Page::parse(
        "![a](https://cdn.example/big1) ![b](https://cdn.example/big2)\n",
        "README.md",
    ));
    view_a.update(&mut visual, |view, cx| {
        view.set_page(two_big, Default::default(), cx);
    });
    visual.run_until_parked();
    visual.read(|cx| {
        let cache = cx.global::<RemoteImageCache>();
        assert_eq!(cache.in_flight_count(), 0);
        assert_eq!(
            cache.entry_count(),
            1,
            "pixel budget evicts older big image"
        );
        assert!(cache.total_pixel_bytes() <= 20 * 1024);
        assert_eq!(cache.dropped_textures(), 1);
    });
    // Actual post-eviction display state: surviving image renders, evicted image shows unavailable chip (not Loading…).
    assert!(visual.debug_bounds("FILE_MD_IMAGE").is_some());
    assert!(visual.debug_bounds("FILE_MD_IMAGE_UNAVAILABLE").is_some());
    assert!(
        visual.debug_bounds("FILE_MD_IMAGE_LOADING").is_none(),
        "evicted remote image must not stay stuck on Loading…"
    );
    for _ in 0..4 {
        view_a.update(&mut visual, |_, cx| cx.notify());
        visual.run_until_parked();
    }
    assert_eq!(
        big_transport.total_calls.load(Ordering::SeqCst),
        2,
        "redrawing after eviction must not trigger a refetch loop"
    );

    // Single oversize entry exceeding max_pixel_bytes stays strictly within budget and settles to unavailable chip.
    let oversize_transport = Arc::new(CountingPngTransport {
        png: big_png,
        total_calls: AtomicUsize::new(0),
    });
    visual.update(|_, cx| {
        RemoteImageCache::clear(cx);
        cx.set_global(RemoteImageCache::with_transport_and_budget(
            oversize_transport.clone(),
            10,
            1024,
            4,
        ));
    });
    let one_oversize = Arc::new(Page::parse(
        "![huge](https://cdn.example/oversize)\n",
        "README.md",
    ));
    view_a.update(&mut visual, |view, cx| {
        view.set_page(one_oversize, Default::default(), cx);
    });
    visual.run_until_parked();
    visual.read(|cx| {
        let cache = cx.global::<RemoteImageCache>();
        assert_eq!(cache.in_flight_count(), 0);
        assert_eq!(
            cache.total_pixel_bytes(),
            0,
            "single oversize entry must never exceed max_pixel_bytes"
        );
        assert!(matches!(
            cache.peek("https://cdn.example/oversize"),
            Some(MarkdownImageEntry::Failed(ImageFailureReason::TooLarge))
        ));
        assert_eq!(cache.dropped_textures(), 1);
    });
    assert!(visual.debug_bounds("FILE_MD_IMAGE").is_none());
    assert!(visual.debug_bounds("FILE_MD_IMAGE_UNAVAILABLE").is_some());
    assert!(visual.debug_bounds("FILE_MD_IMAGE_LOADING").is_none());
    for _ in 0..3 {
        view_a.update(&mut visual, |_, cx| cx.notify());
        visual.run_until_parked();
    }
    assert_eq!(oversize_transport.total_calls.load(Ordering::SeqCst), 1);

    visual.update(|_, cx| RemoteImageCache::clear(cx));
}

#[test]
fn markdown_view_async_remote_images_preserve_selection_aspect_ratio_badge_row_and_click_guard() {
    struct BadgeAndWideTransport {
        badge_svg: Vec<u8>,
        wide_png: Vec<u8>,
    }

    impl RemoteImageTransport for BadgeAndWideTransport {
        fn get(&self, req: &FetchRequest) -> TransportStep {
            if req.url.path().contains("wide") {
                TransportStep::Ok {
                    content_type: Some("image/png".into()),
                    content_length: Some(self.wide_png.len() as u64),
                    body: Box::new(std::io::Cursor::new(self.wide_png.clone())),
                }
            } else {
                TransportStep::Ok {
                    content_type: Some("image/svg+xml".into()),
                    content_length: Some(self.badge_svg.len() as u64),
                    body: Box::new(std::io::Cursor::new(self.badge_svg.clone())),
                }
            }
        }
    }

    let transport = Arc::new(BadgeAndWideTransport {
        badge_svg: test_badge_svg(80, 20, "passing"),
        wide_png: encode_test_png(1200, 600),
    });

    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        let mut cache = RemoteImageCache::with_transport(transport.clone());
        cache.set_hold_fetches(true);
        cx.set_global(cache);
    });

    // Leading paragraphs let us scroll to a nonzero scroll anchor before remote images arrive.
    let mut source = String::new();
    let lead_rows = 16usize;
    for i in 0..lead_rows {
        source.push_str(&format!("Lead paragraph {i} before the images.\n\n"));
    }
    source.push_str(concat!(
        "Intro paragraph above.\n\n",
        "[![Build](https://img.shields.io/badge/build)](https://example.com/build) ",
        "[![Docs](https://img.shields.io/badge/docs)](https://example.com/docs)\n\n",
        "![Wide](https://cdn.example/wide)\n\n",
        "Outro paragraph below.\n\n",
    ));
    for i in 0..16 {
        source.push_str(&format!("Tail paragraph {i} after the images.\n\n"));
    }
    let parsed = Arc::new(Page::parse(&source, "README.md"));
    let opened: Rc<std::cell::RefCell<Vec<LinkTarget>>> = Default::default();
    let opened_cb = Rc::clone(&opened);
    let window = cx.add_window(|_, cx| {
        let mut view = MarkdownView::new(parsed, "README.md".into(), Default::default(), cx);
        view.set_open_link(Rc::new(move |target, _, _| {
            opened_cb.borrow_mut().push(target);
        }));
        view
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(440.), px(520.)));
    visual.run_until_parked();

    // Scroll to a nonzero row anchor so Intro, badges, Wide image, and Outro are visible.
    window
        .update(&mut visual, |view, _, cx| {
            view.scroll_to_row(lead_rows);
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    let scroll_before = window
        .read_with(&visual, |view, _| view.scroll_top())
        .unwrap();
    assert!(
        scroll_before.item_ix >= lead_rows,
        "expected nonzero scroll anchor at >= {lead_rows}, got {scroll_before:?}"
    );

    // While fetches are held, quiet loading chips render (no blank collapse) and an active mouse drag starts.
    assert!(visual.debug_bounds("FILE_MD_IMAGE_LOADING").is_some());
    assert!(visual.debug_bounds("FILE_MD_IMAGE").is_none());
    let intro = visual.debug_bounds("FILE_MD_TEXT 16").unwrap();
    let drag_from = point(intro.left() + px(1.), intro.center().y);
    let drag_mid = point(intro.left() + px(48.), intro.center().y);
    visual.simulate_mouse_down(drag_from, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(drag_mid, Some(MouseButton::Left), Modifiers::default());
    visual.run_until_parked();
    let mid_selection = window
        .read_with(&visual, |view, _| view.selected_text())
        .unwrap()
        .expect("active selection mid-drag before remote arrival");
    assert!(mid_selection.starts_with("Intro"));

    // Release held remote fetches WHILE the mouse button is still held down mid-drag.
    visual.update(|_, cx| {
        let cache = cx.global_mut::<RemoteImageCache>();
        cache.set_hold_fetches(false);
        assert_eq!(cache.release_held_fetches(), 3);
    });
    visual.run_until_parked();

    assert!(visual.debug_bounds("FILE_MD_IMAGE").is_some());
    assert!(visual.debug_bounds("FILE_MD_IMAGE_ALT").is_none());
    let scroll_after = window
        .read_with(&visual, |view, _| view.scroll_top())
        .unwrap();
    assert_eq!(
        scroll_after.item_ix, scroll_before.item_ix,
        "nonzero scroll anchor must stay intact across async remote image remeasure"
    );
    assert_eq!(
        window
            .read_with(&visual, |view, _| view.selected_text())
            .unwrap()
            .as_deref(),
        Some(mid_selection.as_str()),
        "active mid-drag selection must survive async remote image arrival"
    );

    // Extend the still-active drag across the newly rendered images down to Outro and release.
    let outro = visual.debug_bounds("FILE_MD_TEXT 19").unwrap();
    let drag_to = point(outro.right() - px(2.), outro.center().y);
    visual.simulate_mouse_move(drag_to, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(drag_to, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    let final_selection = window
        .read_with(&visual, |view, _| view.selected_text())
        .unwrap()
        .expect("completed selection after async arrival");
    assert!(final_selection.contains("Intro paragraph above."));
    assert!(final_selection.contains("Outro paragraph below."));

    // Consecutive 80x20 SVG badges flow horizontally on one line at logical 80x20 (no 2x upscaling!).
    let badge1 = visual
        .debug_bounds("FILE_MD_IMAGE_LINK https://example.com/build")
        .unwrap();
    let badge2 = visual
        .debug_bounds("FILE_MD_IMAGE_LINK https://example.com/docs")
        .unwrap();
    assert!(
        (f32::from(badge1.top()) - f32::from(badge2.top())).abs() < 1.0,
        "consecutive badges should sit on one horizontal line: {badge1:?} vs {badge2:?}"
    );
    assert!(
        badge2.left() > badge1.right(),
        "second badge should appear to the right of the first"
    );
    assert!(
        (f32::from(badge1.size.width) - 80.).abs() < 1.5
            && (f32::from(badge1.size.height) - 20.).abs() < 1.5,
        "2x rasterized SVG badge must keep logical 80x20 layout size, got {:?}",
        badge1.size
    );

    // Wide 1200x600 image fits inside the 440px viewport (400px content column) with 2:1 aspect ratio.
    let wide_row = visual.debug_bounds("FILE_MD_IMAGE_ROW 18").unwrap();
    assert!(
        f32::from(wide_row.size.width) <= 401.0,
        "wide image must fit content column, got {:?}",
        wide_row.size
    );
    let aspect = f32::from(wide_row.size.width) / f32::from(wide_row.size.height).max(1.0);
    assert!(
        (aspect - 2.0).abs() < 0.08,
        "wide 1200x600 image must preserve 2:1 aspect ratio without vertical letterboxing: {:?} (aspect={aspect})",
        wide_row.size
    );

    // Drag across a linked remote image does not open it; plain click opens its target.
    visual.simulate_mouse_down(badge1.center(), MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(
        badge1.center() + point(px(16.), px(0.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_up(
        badge1.center() + point(px(16.), px(0.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    visual.run_until_parked();
    assert!(opened.borrow().is_empty(), "drag must not activate link");

    visual.simulate_click(badge1.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        *opened.borrow(),
        [LinkTarget::Url("https://example.com/build".into())]
    );
}

#[test]
fn compact_surfaces_never_fetch_remote_images_and_keep_linked_chips_clickable() {
    struct CompactZeroFetchHost {
        feed_local: FeedMarkdown,
        feed_remote: FeedMarkdown,
    }

    impl Render for CompactZeroFetchHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(360.))
                .flex()
                .flex_col()
                .gap_2()
                .child(render_compact(
                    "prompt-preview",
                    "![Local](assets/shot.png)\n\n[![Remote](https://img.shields.io/badge/a-b-green)](https://example.com/chip)\n",
                    cx.entity_id(),
                    cx,
                ))
                .child(self.feed_local.render_all(
                    "feed-local",
                    cx.entity_id(),
                    None,
                    theme::raised(),
                    None,
                    None,
                    None,
                    cx,
                ))
                .child(self.feed_remote.render_all(
                    "feed-remote",
                    cx.entity_id(),
                    None,
                    theme::raised(),
                    None,
                    None,
                    None,
                    cx,
                ))
        }
    }

    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, _| CompactZeroFetchHost {
        feed_local: FeedMarkdown::new_with_images(
            "![RemoteOnly](https://cdn.example/pic.png)",
            CompactImageMode::LocalWorkspace,
        ),
        feed_remote: FeedMarkdown::new_with_images(
            "![RemoteHost](assets/local.png)",
            CompactImageMode::RemoteMission,
        ),
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();

    assert!(visual.debug_bounds("COMPACT_MD_IMAGE_CHIP").is_some());
    assert!(visual.debug_bounds("COMPACT_MD_IMAGE").is_none());
    let fetch_attempts = visual.read(|cx| {
        cx.try_global::<RemoteImageCache>()
            .map_or(0, |cache| cache.fetch_attempts())
    });
    assert_eq!(
        fetch_attempts, 0,
        "Compact surfaces must never fetch remote URLs"
    );

    let chip = visual
        .debug_bounds("COMPACT_MD_IMAGE_LINK https://example.com/chip")
        .expect("linked kFV8z chip");
    // Drag over linked chip does not open URL.
    visual.simulate_mouse_down(chip.center(), MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(
        chip.center() + point(px(14.), px(0.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_up(
        chip.center() + point(px(14.), px(0.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    visual.run_until_parked();
    assert_eq!(visual.cx.opened_url(), None);

    // Plain click opens allowed HTTPS URL.
    visual.simulate_click(chip.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        visual.cx.opened_url().as_deref(),
        Some("https://example.com/chip")
    );
}
