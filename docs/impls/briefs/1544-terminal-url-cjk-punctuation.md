# #1544 — Stop terminal URL detection at CJK and fullwidth punctuation

## Starting point

- **Issue:** [#1544](https://github.com/yicheng47/runner/issues/1544) (`bug: terminal URL detection swallows trailing Chinese punctuation into the link`)
- **Branch:** `fix/1544-terminal-url-cjk-punctuation`
- **Worktree:** `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1544-terminal-url-cjk-punctuation`
- **Base revision:** `origin/main` at `d381572a`
- **Isolation:** keep the root checkout on `main` and use this worktree's own `target/` (no shared `CARGO_TARGET_DIR`). Sibling worktrees `.worktrees/feat-1489-kitty-graphics-protocol` (active `#1489` mission), `.worktrees/fix-818-terminal-round-trips`, and `.worktrees/preview` exist on disk; do not touch them or assume their unmerged changes landed.

## Problem and outcome

When terminal output prints a URL followed immediately by Chinese punctuation and prose — e.g. `需要你手动贴：https://github.com/o3ku/SongBird/issues/new，标题建议：` — Runner matches through `标题建议：` and passes the trailing text to the browser, which percent-encodes it (`%EF%BC%8C...`).

Link detection moved from `terminal.rs` to `crates/runner-terminal/src/terminal/links.rs` in #1452. Its `url_regex()` excludes only ASCII whitespace and ASCII punctuation. Crucial nuance: excluding CJK punctuation only from the final-character class will not fix the repro, because the body class `[^\s...]*` would still consume `，` and `标题建议`. CJK, fullwidth, typographic punctuation, and box-drawing characters must be excluded from **both** the body class and the final-character class.

Likewise, `is_local_uri_terminator()` (for `file://` and `<editor>://file/`) and `is_spaced_word_delimiter()` already list a subset of CJK punctuation (`，。、：；（）「」【】—…“”‘’` + `\u{2500}..=\u{257F}`) but omit `！`, `？`, `《》`, `〈〉`, `『』`, `〔〕`, fullwidth brackets/punctuation, and halfwidth CJK punctuation (`｡｢｣､･`).

Intended outcome:

- `url_regex()` stops before CJK Symbols and Punctuation (`\u{3000}..=\u{303F}`), fullwidth/halfwidth punctuation (`\u{FF01}..=\u{FF0F}`, `\u{FF1A}..=\u{FF20}`, `\u{FF3B}..=\u{FF40}`, `\u{FF5B}..=\u{FF65}`), typographic quotes/dashes/ellipsis (`“”‘’—…`), and box-drawing characters (`\u{2500}..=\u{257F}`), in both body and final-character classes.
- `is_local_uri_terminator()` and `is_spaced_word_delimiter()` share the same non-ASCII punctuation and box-drawing boundary set so `file://`, `<editor>://file/`, and plain paths behave consistently.
- Valid IRIs containing Unicode/CJK letters (`https://zh.wikipedia.org/wiki/中文，详见这里`, `file:///tmp/计划.md。`) preserve the CJK letters and stop only at punctuation.
- Existing ASCII URL behavior stays unchanged: mid-URL commas (`https://example.com/a,b`), trailing ASCII backtracking (including `https://example.com/a.，说明` -> `https://example.com/a`), wrapped underlined URLs, nested `file://` query params in `https://`, non-file editor URIs (`cursor://settings/editor`), and OSC 8 links.

## Read first

- `crates/runner-terminal/src/terminal/links.rs` (`url_regex`, `find_uri_range_overlapping`, `scan_local_uri`, `is_local_uri_terminator`, `is_spaced_word_delimiter`, `link_rows_joined`)
- `crates/runner-terminal/src/terminal/tests.rs` (URL, file-URI, editor-URI, and CJK boundary tests)
- `crates/runner-app/src/terminal/element.rs` (`refresh_hovered_link`, `mouse_up`, hover underline painting)
- `docs/tests/regression/terminal.md` (`TERM-LINK-01`, `TERM-LINK-03`) and `docs/tests/runs/1452-terminal-file-link-detection-mac.md`

## Deliverables and boundaries

1. Update `url_regex()` and align the non-ASCII punctuation terminators in `crates/runner-terminal/src/terminal/links.rs`, keeping the excluded classes readable and free of accidental exclusions of valid ASCII URL characters or Unicode letters.
2. Add unit tests in `crates/runner-terminal/src/terminal/tests.rs` covering:
   - exact #1544 repro (`需要你手动贴：https://github.com/o3ku/SongBird/issues/new，标题建议：`), checking target, exact cell start/end, and `None` on `，` and `标题建议：`;
   - CJK/fullwidth/typographic delimiters and wrappers (`。`, `、`, `：`, `；`, `！`, `？`, `（）`, `【】`, `「」`, `『』`, `《》`, `〈〉`, `〔〕`, `“”`, `‘’`, `—`, `…`, `～`, halfwidth `｡｢｣､`, box-drawing `│`);
   - trailing ASCII punctuation before CJK punctuation (`https://example.com/a.，说明` -> `https://example.com/a`);
   - adjacent URLs separated only by CJK punctuation (`https://example.com/a，https://example.com/b`);
   - wrapped underlined URL followed by CJK punctuation;
   - CJK-path IRI followed by CJK punctuation (`https://zh.wikipedia.org/wiki/中文，详见这里`), including wide-char hover/bounds;
   - non-file editor and local URIs (`cursor://settings/editor，说明`, `file:///tmp/a.rs！`, `vscode://file/tmp/a.rs？`, `file:///tmp/计划.md。`);
   - unchanged ASCII cases (`https://example.com/a,b`, `https://example.com/path(42)`, nested `file://` query URLs).
3. Non-goals: no OSC 8 target changes, no Markdown parser changes, no ASCII parenthesis grammar changes, no settings or guide edits.

## Validation and handoffs

- **`@coder`:** run `cargo test -p runner-terminal`, `cargo test -p runner-app --lib terminal`, `make clippy`, `cargo fmt --all -- --check`, and `git diff --check`. Do not launch the dev app. Hand off the candidate commit SHA to `@reviewer`.
- **`@reviewer`:** review body-vs-final regex classes, Unicode range precision (preserving Unicode letters and ASCII URL syntax), trailing ASCII-before-CJK backtracking, wide-char cell bounds, local URI parity, and tests. Name the candidate SHA and live checks in the clean review; after PR creation, add `reviewed` and post the reviewed SHA on the PR.
- **`@qa`:** after clean review, acquire `script/qa-lock` (sibling `#1489` may contend; wait cleanly with bounded `acquire` calls) and run targeted macOS dev-app checks built from this worktree (`make run`, worktree-local `target/`):
  1. In an owned scratch shell chat under `/tmp`, print the exact #1544 repro line (`需要你手动贴：https://github.com/o3ku/SongBird/issues/new，标题建议：`), CJK bracket/sentence-punctuation cases (`（https://example.com/a）【https://example.com/b】https://example.com/c。https://example.com/d！`), a box-bordered URL (`│https://example.com/table│`), and a CJK-path IRI (`https://zh.wikipedia.org/wiki/中文，详见这里`).
  2. Verify hover underline and tooltip stop cleanly before the CJK/fullwidth/box punctuation, and hovering `，` or trailing Chinese prose shows no link underline or tooltip.
  3. Verify modifier-click activation against a local loopback HTTP listener printed with trailing Chinese punctuation (`需要你手动贴：http://127.0.0.1:<port>/issues/new，标题建议：`) and confirm the server receives `/issues/new` with no percent-encoded trailing CJK bytes.
  4. Record results and screenshots in `docs/tests/runs/1544-terminal-url-cjk-punctuation-mac.md`, disclosing that native Windows and Linux were not run on macOS (covered by unit tests and CI). Clean up only QA-created sessions and `/tmp` fixtures, and release `script/qa-lock`.

## Authorization

Approved crew: **neon trio** (3 agents: Antigravity coder, Codex reviewer, Codex qa). After clean review and clean macOS live QA, the crew may commit and push `fix/1544-terminal-url-cjk-punctuation` (folding this brief into the implementation commit), open a PR against `main` (`Fixes #1544`, labels `frontend-only`, `risk-medium`, `reviewed`; keep `needs-live-test` only if a selected macOS check fails or is blocked, otherwise omit it and disclose the macOS-only live scope and Windows/Linux CI coverage in the PR body), and drive CI green. Do not merge.
