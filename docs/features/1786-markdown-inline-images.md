# 1786 — Preview Markdown images inline

[#1786](https://github.com/yicheng47/runner/issues/1786) is part of the Markdown rendering umbrella [#1443](https://github.com/yicheng47/runner/issues/1443) and builds on the unified Markdown renderer ([#1342](archive/1342-unified-markdown-renderer.md)), native image preview ([#1460](archive/1460-image-preview.md)) and Mission Feed attachments ([#987](archive/987-mission-feed-images.md)). Platforms: macOS, Windows and Linux. Frontend-only (`crates/runner-app/`).

## Motivation

Standard Markdown images (`![alt](source)`) currently collapse to plain alt text in two everyday places:

- In **Files → Rendered**, relative workspace images already render inline, while HTTPS images such as shields.io badges (`![Build status](https://img.shields.io/badge/build-passing-green.svg)`) and GitHub `user-attachments` screenshots show only their alt text.
- In the **Mission Feed** and question cards, Compact Markdown collapses both local workspace screenshots (`![Screenshot](assets/shot.png)`) and remote URLs to plain alt text, giving readers no way to inspect a referenced screenshot in context.

Even for images that already render in Files, consecutive images on one line (such as a README badge bar) split into separate vertical rows, and `read_image` hands raw bytes directly to GPUI without the bounded raster/SVG decoders and system-font SVG support already built for [#1460](archive/1460-image-preview.md).

## Design

No new Pencil file is needed for this scope. The visual primitives are already signed off in the private design repo:

- `runner/desktop/specs/1443-markdown-rendering-features.pen` (board `kFV8z`, section `DcxZE`): **R1** automatic `https` image loading in Files and the **Compact alt-text chip** (subtle bordered chip with a leading image icon and alt text, preserving any outer link) for images that do not auto-load in Compact views.
- `runner/desktop/runner.pen` (`a6t6n` and `llCs8`, from [#987](archive/987-mission-feed-images.md)): Mission Feed rounded image preview containers and the full-size in-app lightbox viewer (**Fit**, **100%** pan, **Copy image**, file reveal and **Escape** to close).

Add the Lucide `image.svg` icon to `crates/runner-app/src/assets.rs` alongside the existing `image-off.svg` icon so the `kFV8z` chip distinguishes a non-loaded/remote image (`image.svg`) from an unavailable or failed image (`image-off.svg`).

## Scope

This spec covers standard Markdown `![alt](source)` images only. HTML `<img>` elements stay in [#1455](https://github.com/yicheng47/runner/issues/1455), click-to-load remote image controls in the Feed stay out of scope for now, and no new Settings toggle is added (consistent with [#1443](https://github.com/yicheng47/runner/issues/1443)).

### Surface policy

| Surface | Local relative / root-relative images (`![alt](assets/shot.png)`) | Remote `https://` images | Other schemes (`http:`, `file:`, `data:`, `javascript:`, escaping `..`) |
| --- | --- | --- | --- |
| **Files → Rendered** (Document look) | Render inline via `files_read` against the open tab's root (workspace root, or parent folder for an outside-root file) | Load asynchronously off the UI thread (HTTPS-only, no cookies, session-cached) | Never load; readable fallback keeping any allowed outer link |
| **Local Mission Feed & Question cards** (Compact look, local mission with `mission.cwd`) | Render inline lazily via `files_read` against `mission.cwd` | Never auto-load; render `kFV8z` alt-text chip keeping any allowed outer link | Never load; alt-text chip or alt text keeping any allowed outer link |
| **Remote Mission Feed & Question cards** (`client.is_remote()`) | No host disk access; render `kFV8z` alt-text chip keeping any allowed outer link | Never auto-load; render `kFV8z` alt-text chip | Never load; alt-text chip or alt text |
| **Role/Crew prompt previews, Settings → Skills preview, Chat Info System prompt, Template Import reader** (Compact look) | No workspace root; keep alt text / `kFV8z` chip with zero disk access | Never auto-load; render `kFV8z` alt-text chip with zero network requests | Never load; alt text keeping any allowed outer link |

Only **local Mission Feed and Question cards** with a configured `mission.cwd` get a trusted workspace root among Compact surfaces. Remote missions, global Role/Crew prompts, Skills, Info popovers and untrusted Template Import previews perform zero filesystem reads for Markdown images and zero network requests (preserving `MIS-CREW-03`).

### Parsing, layout and links

- **Typed image sources.** Replace `ImageRef`'s local-only path string with a typed source: `Local(String)` (a root-contained normalized relative path from `route(dest_url, from)`) or `Remote(String)` (a trimmed `https://` URL). Paths that escape the root (`..`), contain backslashes, or use any scheme other than `https` stay inline fallback text/chips without creating a fetchable image source. In Compact mode with a trusted workspace root, parse relative paths against `""` (the mission `cwd` root) using the same `route` helper; without a root, only `Remote` (`https://`) becomes a non-fetching `kFV8z` chip while relative paths stay alt text.
- **Consecutive inline image rows.** When a paragraph contains consecutive images separated only by whitespace (for example `[![Stars](https://img.shields.io/...)](...) [![License](https://img.shields.io/...)](...)`), group them into one horizontal wrapping image row (`flex().flex_wrap().items_center().gap(px(6.))`) instead of stacking each badge on its own vertical line. Text before or after an image still splits into neighboring paragraphs so row-based text selection stays clean. Table cells continue rendering `Piece::Image` inline inside the cell's wrapping flex container, and headings continue flattening images to alt text.
- **Sizing and aspect ratio.** Fit every rendered image to the available column width while preserving its natural aspect ratio and never upscaling small icons or badges beyond their intrinsic logical pixel size. In **Files → Rendered**, cap width to `100%` of the content column (`max_w_full()`). In the **Mission Feed and Question cards**, cap width to `100%` of the message column and cap height to `320 px` so tall screenshots stay scannable without taking over the feed.
- **Linked vs. unlinked clicks.** Keep linked images (`[![alt](src)](href)`) clickable with pointer cursor and the existing `ClickGuard` drag check so a drag-selection never triggers navigation: in Files, relative file links open in a new tab and `http`/`https`/`mailto` links open in the browser; in Compact views, only `http`/`https`/`mailto` links open in the browser. Clicking an **unlinked** rendered local workspace image in a local Mission Feed opens it in the existing [#987](archive/987-mission-feed-images.md) full-size image viewer overlay (`attachment_view.rs`) with Fit, 100% pan, Copy image, file reveal and Escape-to-close; clicking an unlinked image in Files remains inert (the file is already in the Files viewer and can be opened directly from the tree).
- **Selection stability.** Keep `Row::text()` deterministic for image rows regardless of whether an image is `Loading`, `Ready` or `Failed`, so async loads never invalidate an active drag selection (`Page::matches_text`, `WS-FILES-06`).

### Safe decoding and format detection

Route both local and remote Markdown images through the bounded decoding helpers in `crates/runner-app/src/surfaces/files/image.rs` (`decode_raster_image`, `decode_svg_image`, `detect_raster_magic`, `MAX_IMAGE_SIDE`, `MAX_IMAGE_PIXELS`, `MAX_TEXTURE_SIDE`) instead of handing raw bytes straight to `gpui::Image::from_bytes`:

- **Supported formats:** PNG, JPEG, GIF, WebP, BMP and SVG. Animated GIF/WebP images may display their static decoded frame or bounded multi-frame `RenderImage` without exceeding `MAX_IMAGE_PIXELS`.
- **SVG safety and badge text:** Parse SVGs off the UI thread with `safe_svg_options()` (host filesystem access and external `<image>` hrefs disabled, system font fallback enabled so `<text>` inside shields.io badges renders legibly). Rasterize SVGs at `2×` logical size (clamped to `MAX_TEXTURE_SIDE`) while keeping layout dimensions at the SVG's logical `(width, height)` so small badges stay crisp on HiDPI displays.
- **Extensionless remote URLs:** Do not reject remote HTTPS URLs for lacking a `.png`/`.svg` filename extension (for example `https://img.shields.io/github/stars/yicheng47/runner?style=flat-square` or GitHub `user-attachments` UUID URLs). Determine the format from the downloaded payload: inspect raster magic bytes first (`detect_raster_magic`), then SVG content (`Content-Type` containing `image/svg+xml` or trimmed XML/UTF-8 payload containing `<svg`), rejecting HTML/JSON/plain-text error pages even on HTTP `200`.
- **Texture lifetime:** Drop atlas textures (`window.drop_image`) when cached or view-owned `RenderImage`s are evicted or replaced, matching `ImageCanvas`.

### Remote HTTPS fetch policy (Files only)

- **Async and non-blocking:** Opening or live-reloading a Markdown file in Files must never block on remote image downloads. Parse the page and load local workspace images as today; trigger background fetches for unique `https://` URLs after the page mounts and apply each decoded result incrementally to `MarkdownView`, calling `list.remeasure_items(...)` for affected rows while keeping scroll position and text selection intact. Cancel or ignore late replies if the tab closes or navigates to a different page.
- **Network constraints:** Use `reqwest::blocking::Client` on background workers (respecting system proxy settings as Runner's other HTTP clients do). Enforce `https://` on the initial URL and on every redirect hop (custom redirect policy, max 5 hops — reject any downgrade to `http://` or non-HTTPS scheme). Send no cookies, no `Authorization` header and no Runner account credentials; send an explicit image `Accept` header and a neutral `User-Agent`.
- **Resource bounds:** Cap each download at `10 MiB` (`MAX_READ_BYTES`), streaming chunks and aborting early if `Content-Length` or cumulative bytes exceed the cap. Cap each request at `10 s` total timeout. Bound app-wide concurrent Markdown image fetches (max 4 in flight) and deduplicate concurrent requests for the same URL.
- **Session cache:** Cache remote outcomes (`Ready` decoded image + logical size, or bounded `Failed` marker) in memory for the app session with a bounded budget (for example 128 entries / 64 MiB decoded pixel budget with LRU eviction) so switching tabs, re-rendering or live-reloading a Markdown file does not re-fetch unchanged URLs. Expose an injectable fetcher seam for automated tests so unit and app tests exercise every policy rule without hitting the internet.

### Local workspace loading in the Mission Feed

- **Lazy on-draw loading:** Never read image files from disk during `FeedMarkdown::new(text)` or bulk feed projection, preserving `PARSE_COUNT` and zero-I/O projection across long feeds (`MIS-FEED-03`).
- **Daemon-contained reads:** When a local Mission Feed or Question card row draws a `Local(path)` image and `mission.cwd` is present (and `!client.is_remote()`), request the image asynchronously off the UI thread through the local `DaemonClient`'s `files_read(&mission_cwd, &path, true, None)` RPC. This reuses `runnerd`'s symlink-safe root containment (`files::fs::resolve`), `MAX_READ_BYTES` cap and Windows/WSL2 path handling with zero new daemon protocol surface.
- **Per-mission cache and remeasure:** Cache loaded local feed images in `MissionWorkspace` (cleared on mission switch / `generation` change, bounded in size, deduplicating in-flight reads). When an image resolves to `Ready`, trigger `remeasure_feed_doc` (via the existing `CompactHeightHandler`) and `cx.notify()` so virtualized row heights update cleanly without losing bottom pinning or selection.

### Fallback presentation

- **Compact remote / unavailable chip (`kFV8z`):** Render a compact inline bordered chip (`theme::panel()` / `theme::bg()` surface, `1 px` `theme::border()`, `5 px` radius, `px(7)` horizontal and `px(2)` vertical padding, `px(4)` gap) with a `12 px` `image.svg` icon (or `image-off.svg` when a local image is missing/corrupt/oversized) and the image's `alt` text (falling back to the basename for local paths or host/last path segment for remote URLs when `alt` is empty). Linked chips use `theme::accent()` text with pointer cursor and hover highlight; unlinked chips use `theme::muted()`. Hover tooltip shows the full URL or relative path (plus a short unavailable note when failed).
- **Files loading and failure states:** While an HTTPS image is loading in Files, show the quiet `kFV8z`-style muted chip (keeping any outer link clickable) so badges and images do not collapse to blank space. When a local or remote image is missing, blocked (`http://`), timed out, oversized or corrupt, show the muted `image-off.svg` fallback chip with its alt text (keeping any outer link clickable) and tooltip detail. Localize any static fallback/tooltip strings in `en.toml` and `zh-hans.toml`.

## Implementation phases

1. **Markdown model, parser and layout (`crates/runner-app/src/ui/markdown/`).** Introduce typed `MarkdownImageSource` (`Local` / `Remote`), allow relative local image resolution when Compact parsing receives a trusted root flag, retain `Remote` (`https://`) references in both looks, and group consecutive inline images in a paragraph into a wrapping image row while keeping `Row::text()` invariant.
2. **Bounded image decoder and remote session cache (`crates/runner-app/src/ui/markdown/` + `surfaces/files/image.rs`).** Share safe raster/SVG decoding with intrinsic logical `(width, height)` and `2×` SVG rasterization for Markdown images. Build the HTTPS-only async fetcher with redirect checks, 10 MiB streaming cap, 10 s timeout, concurrency limit, magic/SVG sniffing, LRU session cache and a test-injectable fetcher seam.
3. **Files `MarkdownView` and `UnifiedViewer` integration (`crates/runner-app/src/surfaces/files/open_file/` + `ui/markdown/view.rs`).** Migrate local Markdown image reads to the safe decoder, trigger non-blocking remote fetches for Document pages, remeasure affected rows on completion without dropping scroll or selection, and wire the `kFV8z` loading/failed chip + `image.svg` asset.
4. **Local Mission Feed integration (`crates/runner-app/src/surfaces/mission_workspace/` + `ui/markdown/feed.rs` + `draw.rs`).** Pass local-root capability for local missions with `mission.cwd`, lazily load and decode local workspace images via `files_read`, cap feed height at `320 px`, remeasure rows on load, connect unlinked local image clicks to the existing `#987` lightbox viewer, and render `kFV8z` chips for remote/unavailable images in all Compact surfaces.
5. **Guide and verification.** Update EN/`zh-CN` user guide pages, run automated tests + stress loop, and complete targeted macOS live QA.

## Guide

With the implementation, update:

- [Read a file in the right sidebar](../guide/guides/chats-and-windows.md#read-a-file-in-the-right-sidebar) and [在右侧边栏中阅读文件](../guide/zh-CN/guides/chats-and-windows.md#在右侧边栏中阅读文件) — note that rendered Markdown shows both project images and HTTPS images (with plain HTTP and broken sources falling back to alt text).
- [Feed, attachments, and inbox push](../guide/concepts/missions.md#feed-attachments-and-inbox-push) and [动态、附件与收件箱推送](../guide/zh-CN/concepts/missions.md#动态附件与收件箱推送) — note that Markdown image references to workspace files render inline in local missions (click to inspect full size), while remote image URLs stay as alt-text chips without auto-fetching.

Run `python3 script/check-guide-translations.py` with the implementation.

## Verification

### Automated

Add and update tests in `crates/runner-app/src/ui/markdown/tests.rs`, `crates/runner-app/src/surfaces/files/tests.rs` and `crates/runner-app/src/surfaces/mission_workspace/tests.rs`:

- **Parsing and routing:** Standalone images, consecutive badge rows on one line, mixed text + image paragraphs, table-cell images, linked images, escaping `../` paths, `http://` / `file://` / `data:` blocked, `https://` captured as `Remote` in both looks, and Compact parsing with vs. without a trusted workspace root. Update `compact_images_render_as_alt_text_without_disk_access` and `local_images_stand_alone_and_remote_ones_show_their_alt_text` to match the new contract while preserving no-root safety checks.
- **Remote fetcher policy (via injected mock transport, no real network):** HTTPS-only enforcement, HTTPS-to-HTTP redirect rejection, redirect hop cap (>5 rejected), 10 MiB streaming size abort, timeout fallback, HTTP 200 HTML response rejection, extensionless `shields.io`-style SVG and PNG/WebP sniffing, zero cookies/auth headers, session cache deduplication and eviction, and zero fetch calls from any Compact surface (including Template Import).
- **Safe decoding:** Raster + SVG with `<text>`, oversized pixel dimensions rejected cleanly, corrupt bytes falling back without panic.
- **Files `MarkdownView`:** Async remote image arrival remeasures the row while keeping drag selection (`WS-FILES-06`) and scroll position intact; drag across a linked image does not open it; click opens file or web target.
- **Mission Feed:** Local workspace image loads lazily through `files_read` off the UI thread (zero disk reads during bulk 2,000-message feed projection), renders inline, opens the `#987` lightbox on unlinked click, opens allowed web URL on linked click, falls back to chip on missing/escaping/remote-mission paths, and renders remote HTTPS URLs as `kFV8z` chips with zero network activity.
- **Gates:** `cargo test --locked -p runner-app`, `make clippy`, `cargo fmt --all -- --check`, `git diff --check`, `python3 script/check-guide-translations.py`, and a 20-run `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` loop covering every new or changed test that waits on background image decoding or async fetching.

### Live checks

Run in the macOS development app via `qa` holding `script/qa-lock`, recording screenshots and results in `docs/tests/runs/1786-markdown-inline-images-mac.md`. Selected regression cases: [WS-FILES-03](../tests/regression/workspace.md), [WS-FILES-06](../tests/regression/workspace.md), [MIS-FEED-05](../tests/regression/missions.md), [MIS-FEED-06](../tests/regression/missions.md) and [MIS-CREW-03](../tests/regression/missions.md).

| Check | Why it matters and what must pass |
| --- | --- |
| Files → Rendered (`WS-FILES-03`, `WS-FILES-06`) | Open a Markdown file containing local PNG/SVG images, a horizontal row of linked HTTPS shields.io badges (no `.svg` extension), a wide HTTPS raster image, a broken URL and an `http://` image in Dark and Runner Light. Verify badges flow horizontally and read crisply, wide images fit column width with aspect ratio preserved, linked image click opens the target while drag-selecting over it does not, broken/`http://` images show the muted fallback chip, narrow resize and `⌘+`/`⌘-` zoom stay clean, and selection survives live reload. |
| Local Mission Feed & Question card (`MIS-FEED-05`, `MIS-FEED-06`) | In a disposable local mission under `/tmp`, post a Markdown message and an ask card referencing a local workspace PNG (`![Shot](assets/shot.png)`), a linked local image, a missing path, an escaping `../` path and an `https://` image URL. Verify the workspace screenshot renders inline within column width and 320 px height cap, clicking the unlinked image opens the `#987` lightbox (Fit, 100%, Escape back to Feed), the linked image opens the URL, the missing/escaping paths show fallback chips, the remote HTTPS image shows the `kFV8z` chip with zero remote fetch, and scrolling/selection stay smooth in Dark and Runner Light. |
| Non-workspace Compact surfaces (`MIS-CREW-03`) | Inspect a role prompt preview, a Settings → Skills preview and a Template Import rendered preview containing both relative local image paths and an `https://` image URL. Verify zero local images load from disk, zero remote images fetch, and chips/alt text remain readable with links intact. |
