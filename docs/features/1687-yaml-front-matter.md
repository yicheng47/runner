# 1687 — YAML front matter in the Files Markdown preview

[#1687](https://github.com/yicheng47/runner/issues/1687) is part of [#1443](https://github.com/yicheng47/runner/issues/1443). Jason approved **A, the compact key/value table**, on 2026-12-23.

## Motivation

In **Files → Rendered**, the opening `---` becomes a horizontal rule and the closing `---` turns the metadata into a large level-two heading. Fields run together and compete with the first heading the author wrote.

Open this file in Files and switch to **Rendered**.

```markdown
---
title: Example
status: draft
languages: [en, fr]
---

## Notes

Body text.
```

The preview should show three rows in file order. The value for `languages` reads `[en, fr]`. **Notes** is the first heading, still level two, followed by the paragraph. Switching to **Source** shows the complete original file, including both delimiters.

## Design

The signed-off design is `runner/desktop/specs/1687-yaml-front-matter.pen` in `yeelinks_design` at `d8534dc`. Board `pNBHs` shows the default table (`qdLmw`, component `dmLbH`) and the YAML fallback (`i9s1tz`). Board `LUDAc` shows the narrow light preview (`Rtz6g`) and Source (`Q9dz8`). The collapsed row in B was an alternative. The table opens fully visible and scrolls with the document.

- Place one quiet panel inside the existing Markdown margins. At default size use the panel surface, a 1 px border, 6 px corners, 10 px vertical and 12 px horizontal padding, and 4 px between rows. Leave the normal Markdown gap before the next block.
- Align muted monospace keys in a shared column and top-align values in the UI font. The reference uses a 78 px key column and a 12 px gap at a 440 px viewer width. Allow both columns to wrap as space or font size changes. A continuation line stays in its own column.
- Keep field names, values and their order. Display metadata as text, so Markdown syntax inside a value cannot create a heading, link or image. Keep simple lists together and respect folded and literal YAML line breaks. For example, the two lines under `summary: >-` in `Q9dz8` read as one sentence in `qdLmw`.
- If nested data would lose its structure in two columns, show the entire header as one indented YAML block using C. Preserve the interior lines and omit the delimiter lines. Continue with the same Markdown body in either layout.

## Recognition and scope

Only the Files **Rendered** document path recognizes front matter. Look for a standalone `---` on the first line and a matching standalone closing line. Handle LF and CRLF. Treat the enclosed text as metadata when it forms a nonempty YAML mapping. Parse the body once with the existing Markdown rules, including when it starts immediately after the closing line.

If the block is unclosed, empty, malformed or ordinary prose, pass the entire original text through the existing Markdown renderer. Never discard a prefix while looking for a closing delimiter. Later horizontal rules, Setext headings and examples inside code fences keep their normal meaning.

Use the document entry point in `crates/runner-app/src/ui/markdown/parse.rs` to keep this behavior out of Compact Markdown. Settings → Skills supplies the visual precedent. Its skill-specific parser filters out fields such as `title` and `languages`, so Files must accept arbitrary field names independently. Leave the feed, prompt previews, Skills, Source, Diff and the existing Rendered/Source controls unchanged.

Keep the header in document selection and live reload. Copy selected table rows using the existing tab-separated cell convention. Visual wrapping must not insert extra line breaks. A metadata-only edit must refresh the preview even if the body is identical.

## Guide

With the implementation, update the Markdown paragraph in [Read a file in the right sidebar](../guide/guides/chats-and-windows.md#read-a-file-in-the-right-sidebar) and [the Chinese guide](../guide/zh-CN/guides/chats-and-windows.md#在右侧边栏中阅读文件). Explain how fields appear and where to inspect the original YAML.

## Verification

### Automated checks for the implementation

Add cases in `crates/runner-app/src/ui/markdown/tests.rs` for the example above, CRLF, arbitrary keys, a quoted value containing a colon, lists, folded and literal text, nested data, and a body with no intervening blank line. Assert that only one header is recognized, the body keeps its block types, and metadata containing image syntax adds no image requests.

Cover the unchanged Markdown cases above and the same input in Compact mode. Check row text, selection across the header and body, and a reload that changes only a field. Run `cargo test --locked -p runner-app`, `make clippy`, formatting checks and `python3 script/check-guide-translations.py` with the implementation.

### Live checks for the implementation

Use the development app and the Markdown portions of [WS-FILES-03 and WS-FILES-06](../tests/regression/workspace.md). Record the macOS run in `docs/tests/runs/1687-yaml-front-matter-mac.md`.

1. Open the example and switch between Rendered and Source. Confirm the three rows, the real heading and the untouched source. This reproduces the original failure and checks both sides of the toggle.
2. In dark and light themes, narrow the viewer and increase the file font size with a long key, a folded summary and a list. Check that fields remain legible without overlap or clipping. Try a nested mapping and verify that indentation survives in the fallback.
3. Select and copy across fields into the body, then edit only a field on disk. Confirm that copy follows the displayed order and the preview refreshes. Remove the closing delimiter and check that all content remains visible. Restore it and verify that the table returns.
