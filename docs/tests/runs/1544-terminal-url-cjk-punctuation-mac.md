# #1544 Terminal URL punctuation on macOS

**Passed.** All selected macOS live checks passed on `5dde208330c0596c59bde6775ea9b842224009d8`. NO REMAINING MUST-FIX QA ISSUES.

## Candidate and setup

- Tested 2026-11-30 on macOS 26.6.2 (25G83), arm64, with zsh 5.9. Runner, the development CLI and the daemon were 0.20.5. The build used Rust and Cargo 1.98.1 and Zig 0.17.0.
- Built `fix/1544-terminal-url-cjk-punctuation` with `ZIG=/Users/jason/.local/share/zig/0.17.0/zig make run` under `script/qa-lock`, using the issue worktree's own `target/`. The worktree was clean before building. The empty tracked diff SHA-256 was `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`.
- Launched `Runner QA1544.app` with a disposable profile under `/private/tmp/r1544.T0N3lF/h`. The app and CLI binaries matched the build byte for byte. `dev-status.json` records the private development endpoint and outside-mission CLI mode. The only session was the zsh terminal `01M8NWGKPAKA4WDHVR2905EA93`, which Runner opened in `/private/tmp/r1544.T0N3lF/shell` with 149 columns. No agent account was needed.
- Exercised the URL hover and activation behavior from [TERM-LINK-01 and TERM-LINK-03](../regression/terminal.md) selected in the [mission brief](https://github.com/yicheng47/runner/blob/v0.21.0/docs/impls/briefs/1544-terminal-url-cjk-punctuation.md). Windows and Linux native testing was skipped in this macOS run. The coder tracks automated coverage and CI separately.

## Live results

Printed the exact fixture through the Runner terminal with `cat output.txt activation.txt`. Used real pointer movement for hover, native Computer Use for Command-click, and the loopback server's HTTP request line to verify the destination. Screenshots, coordinates, fixtures, logs and binary hashes are retained under `/private/tmp/r1544.T0N3lF/`. Screenshot filenames below are in `evidence/`.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| Exact #1544 reproduction | Passed | In `需要你手动贴：https://github.com/o3ku/SongBird/issues/new，标题建议：`, the underline starts at `https://` and ends after `/issues/new`. The browser tooltip appears over the URL, including at the final URL cell. `80-repro-hover-underline.png`, `102-repro-hover.png`, `95-repro-last-cell-from-iri-comma.png`. |
| Move off the URL onto punctuation or prose | Passed | Direct movement from the hovered URL onto `，` or `标题建议：` cleared both the underline and tooltip. `80-repro-hover.png`, `82-repro-comma.png`, `102-repro-hover.png`, `103-repro-prose.png`. |
| Adjacent bracketed and sentence-separated URLs | Passed | The four links ending in `/a`, `/b`, `/c` and `/d` each underlined independently and showed the browser tooltip. The parentheses, brackets, sentence period and exclamation mark stayed outside the underlines. Hovering `。` cleared the feedback. `85-bracket-a.png`, `86-bracket-b.png`, `87-sentence-c.png`, `88-sentence-d.png` and their `-underline.png` captures, plus `89-sentence-period.png`. |
| Box border | Passed | `│https://example.com/table│` underlined only the URL and showed the browser tooltip. Moving onto the closing `│` cleared both. `90-box-hover-underline.png`, `90-box-hover.png`, `91-box-border.png`. |
| Wide IRI ending | Passed | `https://zh.wikipedia.org/wiki/中文，详见这里` underlined through `中文`. Both terminal cells of `文` activated the same underline and browser tooltip when approached separately. The comma cleared the feedback. `92-iri-wide-left-underline.png`, `97-iri-right-from-repro-prose.png`, `98-iri-comma-after-right.png`, `99-iri-left-from-comma.png`. |
| Browser activation | Passed | Command-clicked `http://127.0.0.1:58943/issues/new` next to `，标题建议：`. Zen opened the loopback fixture page. The listener recorded `GET /issues/new HTTP/1.1` exactly, followed by the browser's separate favicon request. `23-loopback-hover.png`, `24-command-click.jpg`, `25-browser-page.txt`, `http-requests.jsonl`. |

The first pointer captures retained the previous hover at several positions. The macOS `UserNotificationCenter` window overlapped those screen coordinates. Moved only the QA wrapper 210 points down, verified the new coordinates were clear, then repeated the hover cases on the same build. The first captures and the window frames remain in `evidence/`, and `verified-contact-sheet.png` indexes the successful captures.

## Cleanup

Exited the owned shell through Runner. The terminal closed as expected for a shell session, and the private CLI listed zero sessions. Closed the single test browser tab, stopped the loopback listener and private daemon, quit and unregistered the wrapper, and verified the owned processes, listener and private socket had exited before releasing the QA lock. Kept the scratch fixtures and evidence for review.
