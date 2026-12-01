# #1154 Windows Nerd Font fallback QA

**2026-12-01, 16:15–16:24 CST. Verdict: Incomplete.** The live installed-font fallback, available Cascadia Code native glyphs, and missing-font recovery passed. Nerd-Font-patched primary coverage remains blocked by the installed font set. The Appearance text preview in the older regression instructions was removed before this candidate.

## Candidate and environment

The authorized neon trio tested `.worktrees/fix-1154-windows-nerd-font-fallback` on branch `fix/1154-windows-nerd-font-fallback`, with five uncommitted implementation files on `c945e1db22a5c2fb5b107c5c9446a29ddc2ce168`. The blobs matched the clean review before and after live testing.

| File | Reviewed blob |
| --- | --- |
| `Cargo.lock` | `4b7b71485932f468c6e724a68f6cf954302fd4e9` |
| `crates/runner-app/Cargo.toml` | `55a1e8180080c89fdf0d53a1406dd784d19b7db8` |
| `crates/runner-app/src/assets.rs` | `90a993d2768859fe05e8364000ce67fec880b7f5` |
| `crates/runner-app/src/terminal/element.rs` | `4c6b2a3a862a123d803540dd5edd95126ab40947` |
| `crates/runner-app/src/terminal/fonts.rs` | `7f9f787978604aa2b29aea6bec12a73456f223e4` |

Windows 11 Pro x64 build 26200, PowerShell 7.7.0, Git 2.55.0.windows.3, Cargo and Rust 1.98.1. The installed Runner CLI used for mission coordination was 0.20.5. The test app was Runner 0.21.0 (dev) at `target/debug/Runner.exe`, SHA-256 `8edeb7df125ae1a9e494c2309970d61afebf5c854eb9a354a6cab752e6302d8d`. The 0.21.0 development CLI and daemon in `com.wycstudios.runner-dev/bin` each hashed to `51fb0fde51a0a1014a531b3134b901db40b284c2a315096363d6b5a5348b2def`. The development CLI confirmed the `\\.\pipe\com.wycstudios.runnerd-dev` endpoint. Native input and screenshots used Windows Computer Use, bound to the worktree executable.

Evidence and scratch files are in `%TEMP%/runner-1154-qa-01M8R8Y6/` on the test host. A disposable shell executable in a real Runner PTY printed `   中文 漢字 │├──┤` in plain, bold, italic and bold italic rows with an ASCII column ruler, a green marker and a focused block cursor on italic U+F07C. It also printed `→ λ é Ω` to exercise native coverage. The adjacent QA-owned pi 1.3.0 chat was idle with its existing DeepSeek V4 Pro/high configuration and Runner status extension. It received no prompt. The shell fixture override applied to the development process environment and emitted the test rows only in the owned scratch directory.

## Live results

| Case | Result | Evidence |
| --- | --- | --- |
| #1154 Consolas and Cascadia Code icons | Passed | All three icons matched the bundled reference shapes, with zero boxes or substitute symbols. Chinese text and line drawing remained readable and column-aligned. A separate GPUI/DirectWrite probe using the configured family order matched the four CJK `FontId`/glyph pairs to explicit Microsoft YaHei for both installed faces. `consolas-glyphs-crop.png`, `cascadia-glyphs-crop.png`, `directwrite-qa.log`. |
| #1154 installed Nerd Font primary priority | Blocked | The DirectWrite font inventory and picker searches exposed Cascadia Code, Cascadia Mono and Consolas, with no installed patched family. The available Cascadia Code variant passed its native glyph check for `→ λ é`, with the coder's DirectWrite test confirming the Primary decision. `font-search-nerd.png`, `font-search-cascadia.png`, `cascadia-glyphs-crop.png`, `directwrite-qa.log`. |
| TERM-FONT-01 picker and live panes | Passed | The picker showed Bundled JetBrains Mono followed by the alphabetized Installed options, and search narrowed the list. Both open panes changed cell widths through JetBrains Mono → Consolas → Cascadia Code → JetBrains Mono. Styled rows, CJK, ASCII columns and the solid block over the italic folder icon rendered after the switches. The switch-back shell crop was pixel-identical to the original. `font-picker.png`, `font-search-consolas.png`, `*-glyphs-crop.png`, `bundled-switch-back-crop.png`, `fixture-app.log`. |
| TERM-FONT-01 missing saved family | Passed | With the development app closed, set `terminalFontFamily` to `Runner QA 1154 Missing Mono` in the backed-up settings and relaunched the same build. The shell crop matched the original bundled crop byte-for-byte, both panes rendered, and the picker showed the full saved name selected with `Not installed`. `missing-fallback-glyphs-crop.png`, `missing-font-selection.png`, `missing-app.log`. |
| TERM-FONT-01 Appearance preview | Blocked | The [regression row](../regression/terminal.md#rendering-and-input) refers to the font-responsive text preview formerly in Appearance. The current page shows palette cards made of colored bars. The preview was replaced in #1319 (`23c1cd33`), before the #1154 implementation. `appearance-cards.png`. |

The remaining feature check is to run the same PTY line on a Windows host with an installed patched font, select that family and verify its own PUA icons take priority over the bundled face. No system fonts were changed during this run. The Appearance step needs reconciliation with the current page before it can be credited.

## Automated evidence and setup recovery

Coder handoff `01M8RARKSRC1MDE8T9TD5PGJ46` reported exit 0 for `cargo test -p runner-app` (1,823 tests passed across the library and three integration targets, including 12 terminal font tests), workspace Clippy, the updater-feature Clippy pass, formatting and `git diff --check`. QA used those results for automated coverage and ran the separate DirectWrite family probe, exit 0. QA's `git diff --check` exited 0.

The first `.\make.cmd run` exited 101 when the shell set `CARGO_TARGET_DIR` to an empty value. Removing that process variable let Cargo use the worktree target. The retry and both launches of the built app exited 0. Build commands and exits are in `make-run.log`, `make-run-retry.log`, `make-run.exit.txt`, `fixture-app.exit.txt` and `missing-app.exit.txt`. The native folder picker did not expose a reliable focus target through accessibility, so QA opened the scratch pi chat with the development CLI and launched the fixture in a split that inherited its working directory.

## Cleanup

Closed the fixture pane `01M8RB2JMF7K2MQM9B585CFBQY` and verified its process exited. Stopped and archived only the pi chat created by QA, `01M8RB2004B8D5RCA1TMSF9F0T`, with CLI exits 0, `status: stopped`, and a populated archive timestamp. Restored the original development settings with matching SHA-256 `749c1463c6753aae33b6d8eed9c11e3d7802358d7b05dd467b4bda56dbf477f7` after app exit. The development daemon stop exited 0. Process inventory confirmed that the development app, daemon and fixture had exited and the installed app and daemon retained their original PIDs. Released the QA lock and verified it was free.
