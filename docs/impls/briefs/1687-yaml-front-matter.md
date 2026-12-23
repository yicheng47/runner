# #1687 — Render YAML front matter in Files

Continue [draft PR #1811](https://github.com/yicheng47/runner/pull/1811) for [#1687](https://github.com/yicheng47/runner/issues/1687) on its existing branch `feat/1687-yaml-front-matter` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1687-yaml-front-matter`. Draft head `3e7c6ce7` contains the approved spec on `origin/main` at `bae92330`.

## Outcome

Implement [the feature spec](../../features/1687-yaml-front-matter.md). The spec governs behavior. Use the approved option A and nested YAML fallback C in `yeelinks_design` at `d8534dc`, `runner/desktop/specs/1687-yaml-front-matter.pen`. The spec names the component, narrow preview and Source frames.

In Files → Rendered, a valid leading YAML mapping currently becomes a rule and a large heading. Show ordered, readable fields above the real Markdown body, with an indented block for data that would lose structure. Treat metadata as plain text. Preserve the full original Markdown path on invalid or incomplete input. Keep Source, Diff, Compact previews and Skills unchanged. Update both guide pages linked in the spec.

Start at `crates/runner-app/src/ui/markdown/parse.rs` (`parse_document_blocks`) and trace `Page::parse` through layout and drawing. Include metadata in document rows so selection, tab-separated copy, `matches_text` and `same_rendered` account for it. Check that an indented `---` within a literal value stays content. Keep parsing bounded on untrusted files.

## Validation and handoff

- Coder covers the spec's automated matrix in `ui/markdown/tests.rs`, including unchanged Markdown and Compact inputs, image suppression, wrapping versus copied line breaks, and field-only reload. Run `cargo test --locked -p runner-app`, `make clippy`, `cargo fmt --all -- --check`, `git diff --check` and `python3 script/check-guide-translations.py`.
- Reviewer checks the unpushed candidate against the spec, especially lossless fallback, document-only scope and selection across the panel boundary. Hand the clean candidate SHA to QA.
- QA uses the macOS development app under the QA lock. Run the spec's three live checks and the Markdown portions of WS-FILES-03 and WS-FILES-06. Verify the example and Source toggle, narrow dark/light layout at increased font size, nested indentation, copy through the body, selection on rewrite, field-only refresh and delimiter removal and restoration. Record results and screenshot evidence in `docs/tests/runs/1687-yaml-front-matter-mac.md`.

## Authorization

Jason approved the neon trio (coder, reviewer, QA) to implement, commit and push on this branch after clean review and live QA, and finish the existing draft #1811 as a ready PR against main. Update its title, body (`Fixes #1687`, `Refs #1443`, checks and evidence) and labels for the implementation, drive CI green and leave it open for Jason. Do not open a second PR or merge.
