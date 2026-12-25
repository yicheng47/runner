# #1786 — Markdown inline images macOS live QA

## 2026-12-25 — Blocked at desktop preflight

- Candidate `3e5662cc70e3d122f29f6b836c818344e13ad0d0`, branch `feat/1786-markdown-inline-images`, in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1786-markdown-inline-images`. `git rev-parse HEAD` matched the review handoff and `git status --porcelain` was empty before writing this record.
- Mac Studio running macOS 26.6.2 (25G83), arm64. The candidate manifest specifies Runner 0.22.3. A running development app and CLI endpoint could not be verified.
- Desktop preflight found `/dev/console` owned by root (UID 0). `launchctl print gui/501` and `launchctl asuser 501 /bin/launchctl managername` both returned `141: Reentrancy avoided`. The process list showed WindowServer and loginwindow, with no Finder or Dock. The native computer-use call `sky.list_apps()` returned `Sky Computer Use service startup request failed` before any app interaction.
- `script/qa-lock status` reported the lock free. The session was blocked before acquiring it or running `env -u NO_COLOR make run`. No development settings, chats, missions, daemon, or other test objects were changed or created. There are no screenshots because native capture was unavailable.

| Selected live check | Dark | Runner Light | Required observations |
| --- | --- | --- | --- |
| WS-FILES-03 | Blocked | Blocked | Render local PNG/SVG and extensionless HTTPS badges in Files, verify horizontal badge flow, aspect ratio and fit of a wide raster, broken/HTTP fallbacks, linked clicks, narrow resize and zoom. |
| WS-FILES-06 | Blocked | Blocked | Verify drag over a linked image selects without opening the link, and verify selection and copied text across live reload. |
| MIS-FEED-05 | Blocked | Blocked | Verify local Mission Feed and Question card image rendering, width and 320 px height cap, scrolling and selection, and readable missing, escaping and HTTPS chips without remote fetch. |
| MIS-FEED-06 | Blocked | Blocked | Verify the unlinked image opens the lightbox, Fit, 100% and Escape work, and the linked local image opens its URL. |
| MIS-CREW-03 | Blocked | Blocked | Verify Role prompt, Skills and Template Import previews keep links and readable alt text or chips without local image reads or remote fetches. |

All five cases remain unresolved in both themes. Retry the reviewed candidate after restoring the signed-in macOS desktop and native computer use.

## 2026-12-25 — Native retry on `3e5662cc70e3d122f29f6b836c818344e13ad0d0`

**Passed. No remaining must-fix QA issues across the five selected macOS checks in Dark and Runner Light.**

### Candidate and environment

- The same reviewed candidate was still at HEAD. The only initial worktree change was this run log. Mac Studio was signed in (Aqua), and the native computer-use probe could see Finder. Built and launched `env -u NO_COLOR make run` under `script/qa-lock` and quit that run's bare development executable before testing its byte-identical wrapper.
- macOS 26.6.2 (25G83), arm64, Runner 0.22.3 (dev), CLI 0.22.3. The temporary wrapper used bundle ID `com.wycstudios.runner.qa1786` and a private development namespace under `/private/tmp/q1786.RgKWh7`. Candidate CLI `status --json` verified the private `com.wycstudios.runner-dev/runnerd.sock` and outside-mission mode.
- App SHA-256 `a61b9830c7b277537013e4ea6e05e126c09d7ac4b2f421e383c80d7a0184f96f`. CLI SHA-256 `a95f152ccabb9a00b1e7e4cd5021643d1717b438d436d313cfaf1fef94f32f6d`. Full screenshots, probe logs, clipboard results and CLI state are under `/private/tmp/runner-1786-qa.Jr8wFy/evidence/`. Fixtures are under that run's scratch root. Native computer use drove the app and the real-cursor helper drove selection and sidebar resizing.
- Dark used the default Runner dark palette with Auto following the active dark system appearance. Runner Light used explicit Light mode at the same original app zoom. The shell chat, two roles, skill and mission were disposable. The question fixtures were posted through the private development CLI. The TRAE roster slot had no session key and did not confirm a first turn. The renderer and question checks used the posted fixtures and required no agent reply.

| Selected case | Dark | Runner Light | Observations and evidence |
| --- | --- | --- | --- |
| WS-FILES-03 | Passed | Passed | Local PNG and text SVG displayed at intrinsic size. Three extensionless shields.io badges rendered crisply in a horizontal row and wrapped in the narrower Light view. The 1200×320 HTTPS raster scaled to the column without distortion. Broken HTTPS and blocked HTTP showed readable fallback chips. Hover, resize, zoom in and out, and linked-image click to the local Markdown target were exercised. See `dark-files-images.png`, `dark-files-narrow.png`, `dark-files-zoom-in.png`, `dark-linked-image-click.png`, and the corresponding `light-files-*` and `light-linked-image-click.png` captures. |
| WS-FILES-06 | Passed | Passed | Dragging over a linked badge left the preview open. A following cross-row selection highlighted both surrounding paragraphs. Rewriting the same text with a bold markup change reloaded the visible document and preserved the selected range and byte-identical copied text in each theme. See `{dark,light}-selection-before-reload.png`, `{dark,light}-selection-after-reload.png`, and `{dark,light}-selection-{before,after}.txt`. |
| MIS-FEED-05 | Passed | Passed | The 480×800 workspace fixture appeared at about 192×320 logical pixels in the Feed and Question card. Scrolling reached both entries, and a real-cursor drag selected text beside the inline images in both themes. Missing and escaping paths showed unavailable chips, and HTTPS showed a linked remote chip. See `dark-feed-message.png`, `dark-mission-initial.png`, `light-question-images.png`, `light-feed-fallbacks.png`, `light-question-fallbacks.png`, and `{dark,light}-feed-selection.png`. |
| MIS-FEED-06 | Passed | Passed | Clicking an unlinked workspace image opened the in-app lightbox. Fit, 100% and Escape were exercised. Clicking the linked local image in both the Feed post and Question card sent requests to distinctive local browser destinations in both themes. See `{dark,light}-question-lightbox-{fit,100,escape}.png`, `dark-linked-targets-clicked.png`, `light-feed-linked-click.png`, `light-question-linked-click.png`, and `link-target.log`. |
| MIS-CREW-03 | Passed | Passed | Role prompt, Skills and Template Import Rendered showed readable local alt text, linked labels and a remote image chip in both themes. The valid local PNG next to the Skills and Template fixtures stayed as alt text. Clicks from all three Dark Compact previews reached distinct outer-link destinations. See `{dark,light}-role-preview.png`, `{dark,light}-skills-preview.png`, `{dark,light}-template-rendered.png`, and `link-target.log`. The Template Import previews were canceled without creating a role. |

The loopback image-source probe recorded one positive-control connection for the Files broken HTTPS image, zero connections to the plain HTTP image port, and zero connections to the Compact HTTPS image port during the run. The separate browser test server recorded outer-link requests from both themes. Native verification observed whether the existing PNGs resolved in Compact previews. The zero-disk-read invariant is covered by the reviewed implementation and automated tests. This run did not trace individual filesystem calls or rerun the automated test suite.

Restored the original Auto appearance and backed-up private UI settings, stopped and archived the owned mission, closed the standalone terminal, and verified zero active sessions. Closed the confirmed QA tabs in Zen, quit and unregistered the wrapper, stopped the private daemon and both probes, and verified the owned process list was empty. Released the QA lock.

After another mission released the screen, reacquired `script/qa-lock` and reopened the existing wrapper after verifying both binary hashes again. Restored the test mission to the sidebar without resuming its slot. In Runner Light, scrolled the original post and Question card until all three fallback chips were visible above the pause banner. The banner dims the final two screenshots. Re-archived the mission, verified zero active sessions, restored Auto and the private settings backup, stopped the wrapper and private daemon, and released the lock again.
