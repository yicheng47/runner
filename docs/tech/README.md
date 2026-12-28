# Tech Notes

Deep dives on Runner's internal machinery and the libraries it is built on, written for someone reading the code for the first time. `arch/` says how Runner is designed; these notes walk through how the machinery works, with pointers into Runner and the pinned dependency sources so the reader can follow along in real code.

Dependency notes name the crate version they were written against; internal code walkthroughs name the Runner revision or date. When a dependency is bumped, re-read the note against the new source and fix what moved; a note that drifts from the pinned version is worse than none.

## Notes

- [`orchestration-model.md`](./orchestration-model.md) — how sessions, missions, membership, links and reports fit together, with a worked handoff and the proposed boundaries for operator and chat messaging.
- [`mission-message-delivery.md`](./mission-message-delivery.md) — the current mission message path from append through inbox projection, terminal readiness, submission confirmation, read acknowledgment and recovery, with timing constants, a sequence diagram and debugging pointers.
- [`sessions-and-routing.md`](./sessions-and-routing.md) — runnerd's local and remote process models, session ownership and lifecycle, mission startup, inbox projection, notification delivery and acknowledgment, with recovery boundaries, diagrams, and a code reading path.
- [`remote-control.md`](./remote-control.md) — how a Runner client reaches another computer's terminal through the relay (#836): two outbound connections, the three layers a byte is wrapped in, who holds which key, PIN pairing with CPace inside Noise `XXpsk3`, reconnecting with `IK`, records and credit, the adapter, the terminal-size controller, the client's routes, a keystroke hop by hop and where its latency goes, with Mermaid diagrams, a table of timing constants and a reading path; `snow` 0.9.6 at `main` `0d5ef17a`.
- [`runtime-adapters.md`](./runtime-adapters.md) — current runtime launch and status flow: agent identity, adapters, hook IPC, the shared session reducer and the PTY process layer, with diagrams and a code reading path.
- [`terminal-rendering.md`](./terminal-rendering.md) — the path from a PTY read to painted pixels: single-owner `libghostty-vt` actors, immutable `ViewportSnapshot` publishing, viewport wakes, the GPUI element and the four design decisions that shape it.
- [`libghostty-vt.md`](./libghostty-vt.md) — Ghostty `libghostty-vt` `vt-1.0.2` behind `crates/runner-terminal`: Zig `0.17.0` offline build, `!Send`/`!Sync` actor ownership, native effect callbacks, binary local vs. VT companion snapshots, `RenderState`, `selection.h`, lazy VT-row regex search, and `TrackedGridRef` anchoring.
- [`libghostty-vt-migration.md`](./libghostty-vt-migration.md) — why Runner moved `runner-terminal` from `alacritty_terminal` to `libghostty-vt` (#1508) and the roadmap from the landed Phase 1 engine swap into Phase 2 Kitty graphics (#1489) and `terminal-browser` (#1492).
- [`markdown-rendering.md`](./markdown-rendering.md) — how Markdown becomes text on screen: the block model and the rows cut from it, CommonMark and GFM, `pulldown-cmark` 0.13.6's event stream and source spans, Runner's two renderers and where they disagree, why rows keep drawing cheap, how Zed's shared renderer and Mermaid work, and the two-phase plan (#1342, #1443), with a glossary and a reading path; Runner `main` `c8cd3b70`, Zed `main` `4aa53044`.
- [`gpui-rendering.md`](./gpui-rendering.md) — `gpui` 0.3.0 (`zed-industries/gpui@v0.3.0`) as Runner uses it for the terminal: the frame lifecycle, the Element trait, the scene and its GPU batches, text shaping and the layout cache, paths, masks, hitboxes, IME input, and entities.

## Background reading

These notes assume terminal fundamentals: a PTY, escape sequences, and the cell grid. When a note reads as jargon, the gap is usually here rather than in the note. In order:

- [Anatomy of a Terminal Emulator](https://poor.dev/blog/terminal-anatomy/) — Zellij's author builds an emulator from scratch in Rust: spawn a shell, read its bytes, parse the sequences, draw a grid. The best single prerequisite for `terminal-rendering.md`, because it establishes the emulator-and-renderer split that note opens by assuming.
- [The TTY demystified](https://www.linusakesson.net/programming/tty/) — where the PTY master, the blocking reader thread, and SIGWINCH come from. Skim the teletype history at the top and slow down at the diagrams.
- [ANSI escape code](https://en.wikipedia.org/wiki/ANSI_escape_code) — a reference to keep open, not a read-through. `ESC [` is the Control Sequence Introducer and `ESC [ ?` marks a DEC private mode, which is all it takes to read `CSI ? 1049 h` and the 2026 and 2031 sequences as English.
- [The Secret Rules of the Terminal](https://wizardzines.com/zines/terminal/), or free on the same author's blog, [Entering text in the terminal is complicated](https://jvns.ca/blog/2024/07/08/readline/) and [Rules that terminal programs follow](https://jvns.ca/blog/2024/11/26/terminal-rules/) — the shell, the emulator, the program, and the TTY driver as four separate pieces with no single owner. Motivates the key-encoding and IME half of `terminal-rendering.md`.
- [A parser for DEC's ANSI-compatible video terminals](https://vt100.net/emu/dec_ansi_parser) — skim the state diagram for how VT500/ANSI escape sequences are parsed before reading [`libghostty-vt.md`](./libghostty-vt.md).

`gpui-rendering.md` has a different prerequisite, immediate-mode rendering and glyph atlases rather than terminals, and nothing above covers it.

## Finding the sources

Cargo keeps every pinned Rust crate's source on disk, and `libghostty-vt` `vt-1.0.2` is vendored directly in the repository under `vendor/libghostty-vt/src/`. On macOS:

```sh
ls vendor/libghostty-vt/src/terminal
ls ~/.cargo/registry/src/*/gpui-0.3.0/src
ls ~/.cargo/registry/src/*/gpui_platform_macos-0.3.0/src
ls ~/.cargo/registry/src/*/gpui_platform_windows-0.3.0/src
ls ~/.cargo/registry/src/*/gpui_platform_apple-0.3.0/src
ls ~/.cargo/registry/src/*/gpui_platform_linux-0.3.0/src
ls ~/.cargo/registry/src/*/gpui_renderer_d3d11-0.3.0/src
ls ~/.cargo/registry/src/*/gpui_renderer_wgpu-0.3.0/src
ls ~/.cargo/registry/src/*/pulldown-cmark-0.13.6/src
```

For GPUI, 0.3.0 is published from `zed-industries/gpui` tag `v0.3.0` (`531fd5d`). Core code is in `gpui`; macOS and Windows window code is in `gpui_platform_macos` and `gpui_platform_windows`, the Apple Metal renderer and CoreText text system are in `gpui_platform_apple`, the Windows Direct3D 11 renderer is in `gpui_renderer_d3d11`, and Linux windowing and WGPU rendering live in `gpui_platform_linux` and `gpui_renderer_wgpu`.

For `libghostty-vt`, `vendor/libghostty-vt.vendor.json` records the upstream `vt-1.0.2` commit and tarball checksums, and `vendor/libghostty-vt.patches.md` lists Runner's tracked local patches.
