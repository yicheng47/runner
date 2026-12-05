# 1529 — Feedback system: redesigned banners, bottom-right toasts, and inline alerts

Implement [#1529](https://github.com/yicheng47/runner/issues/1529): replace hardcoded dark-only `notice_banner` slabs, uncloseable transient error banners, bottom-docked remote errors with orphaned `Retry` buttons, flat modal bars, and split top/bottom toast placement with a unified, theme-agnostic 4-tier feedback system (**T3 · Bottom-Right** neutral toasts, **B1 · Tinted Inset Island** top workspace banners, compact `InlineAlert` cards, and harmonized pane strips).

Work only in `.worktrees/fix-1529-banners-and-toasts` on branch `fix/1529-banners-and-toasts` (base `origin/main` `c54aa1e7`). Keep the root checkout on `main`, use this worktree's own `target/`, and never share `CARGO_TARGET_DIR`. Put scratch files and QA test folders under the system temp directory with prefix `1529-banners-`.

## Read first

- **`docs/features/1529-banners-and-toasts.md`** — authoritative spec; wins over this brief on behavior.
- **Design PNGs:** `target/design-ref/1529/{0-components,1-audit-and-architecture,2-toasts-t3,3-banners-b1,4-inline-alerts-and-remote,5-light-and-tokens}.png` (exported from `yeelinks_design` `runner/desktop/specs/1529-banners-and-toasts.pen`, signed off 2026-12-05). Canvas wins on visual detail, layout, spacing, and tokens; spec wins on behavior. Do not open or edit `.pen` files.
- **Shared primitives & theme:** `crates/runner-app/src/{theme.rs,toast.rs,ui/surfaces.rs,ui/mod.rs,ui/list.rs}`, `crates/runner-app/src/surfaces/app_shell/{mod.rs,notices.rs,tests.rs}`.
- **Workspace, remote, and restore surfaces:** `crates/runner-app/src/surfaces/{panes/tab.rs,worktree_restore.rs,chat/*,mission_workspace/{mod.rs,view.rs,rail.rs,input.rs,drawer.rs,state.rs},remote_client/workspace/{mod.rs,render.rs,layout.rs,sync.rs},remote_client/actions.rs,files/open_file/render.rs}`.
- **Modal, form, and Settings alert callers:** `crates/runner-app/src/surfaces/{start_chat/{launcher.rs,add_role.rs},crews/{editor.rs,add_slot.rs},roles/detail.rs,template_import/render.rs,settings/{about.rs,agents/render.rs,archived.rs,mcp.rs,skills.rs}}`.

## Deliverables

Follow the spec's three phases as clean logical commits on top of `origin/main` (folding this brief into the first implementation commit):

1. **Theme tokens, `WorkspaceBanner` (B1), `InlineAlert`, and bottom-right `Toast` (T3):** add theme-agnostic `surface_tint` helpers (`0.085` fill / `0.30` border over `theme::panel()`, `theme::text()` copy, per-tone icons) eliminating every hardcoded `0x22161a` / `0x4a2226` / `0xd8d8dc` RGB; implement `WorkspaceBanner` (10 px radius, 8 px inset, 6 px bottom gutter, wrapping min-h 40 px, inside right-aligned action cluster, optional 24×24 `×` dismiss) and `InlineAlert` (8 px radius, first-line aligned 14 px icon, wrapping 12 px copy, optional action/`×`); update `ToastHost` and `render_toast` to unified **bottom-right** (`bottom: 20 px, right: 20 px`), neutral card (`$panel` + `$border-strong`), 4 s (Info/Success/Restart) vs. 6 s (Error/Warning) durations, hover-to-pause timer, and a generalized inline `ToastAction` slot (`Open Remote access`, `Retry`, etc.) while keeping `daemon_disconnected` suppression and PIN-dialog z-priority.
2. **Migrate transient errors & persistent workspace/remote banners:** route transient `chat_error` (~30 write sites including `Too small to split`), `remote.action_error` (+ inline `Retry`), `mission_workspace.error` (+ inline `Retry`), and `REMOTE_CONTROL_FAILED` to Tier 1 Toasts (removing `CHAT_ERROR_BANNER`, the bottom-docked remote banner, orphaned sibling `Retry` buttons, and the bare red control-failed strip so split panes never resize on transient failures); migrate `render_daemon_banner` (non-dismissible, `Open log` + `Try again`), `render_restore_fallback_banner` (chat & mission, wrapping, `Restore in main checkout` + `×`), `chat_warning`, and `mission_workspace.warning` onto `WorkspaceBanner`; harmonize `REMOTE_TAKEN_BACK` as a clean 34 px pane strip alongside `FILE_DELETED` and keep `REMOTE_RECONNECTING_PILL` floating top-center.
3. **Migrate ~13 modal, form, detail, and Settings callers to `InlineAlert` + tests:** replace flat `notice_banner` calls across launchers, modals, Roles/Crews editors, `PaginatedList`, and Settings pages (including `settings/archived.rs` `restore_fallback`) with `InlineAlert`, and retire legacy flat `notice_banner` (zero hardcoded RGBs remaining anywhere). Add/update unit and GPUI visual tests across `Carbon`, `RunnerLight`, `CatppuccinMocha`, and `CatppuccinLatte` at `0.8×`, `1.0×`, and `1.5×` zoom.

Out of scope: sidebar header button/icon changes, `#1041` host-access-off copy, `#1563` host-modal vs. client-banner take-control unification, daemon/CLI/protocol changes (`frontend-only`), `.pen` edits.

## Validation and handoffs

The coder writes the spec's automated tests in `runner-app`, logs each check to a file, and reports direct exit codes (no piping through `tail`/`grep`):

- `make verify`
- `git diff --check`
- `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` for any test waiting on async toast timers, hover pause/resume, or background services, stating filter and count.

The reviewer inspects the full diff against `docs/features/1529-banners-and-toasts.md`, `target/design-ref/1529/*.png`, and this brief (must-fix findings first with `file:line`), verifying: zero hardcoded `0x22161a`/`0x4a2226`/`0xd8d8dc` RGBs; T3 bottom-right geometry for every toast (including `pin_lock_warning` and `remote_pairing`), hover-to-pause timer correctness (no stale timer races), and inline action click isolation; B1 inset island geometry, multi-line wrapping, and non-dismissible daemon banner; zero bottom-docked error bars or orphaned `Retry` siblings; zero PTY resize on `Too small to split` and transient `chat_error`; Dark + Light parity across `WorkspaceBanner`, `InlineAlert`, `Toast`, and pane strips; and stress-tested timer tests. Iterate until `NO REMAINING MUST-FIX ISSUES`, then add `reviewed` on the PR naming the reviewed head SHA.

After a clean review, `qa` acquires `script/qa-lock` before building/running the dev app (preserving pre-existing dev sessions and archiving only QA's own sessions/missions), runs all five macOS live checks in `docs/features/1529-banners-and-toasts.md` (transient `Too small to split` bottom-right toast + zero PTY resize; Dark Carbon & Runner Light + Catppuccin Latte parity across Toast, B1 worktree restore / daemon Banner, and modal `InlineAlert`; unified bottom-right toast anchor across regular + remote/PIN toasts; remote workspace feedback on the same-Mac two-host relay fixture; and `FILE_DELETED` strip), and records results with screenshots in `docs/tests/runs/1529-banners-and-toasts-mac.md`. Mark Windows/Linux checks as not run on macOS and keep `needs-live-test` on the PR for remaining platforms.

## Authorization

Jason approved the `neon trio` (`coder`, `reviewer`, `qa`) for [#1529](https://github.com/yicheng47/runner/issues/1529). The crew may commit and push to `fix/1529-banners-and-toasts` (folding this brief into the first implementation commit), open a pull request against `main` with `Fixes #1529`, labels `frontend-only`, `risk-medium`, and `needs-live-test` (recording macOS QA results in the PR body and keeping `needs-live-test` for remaining platforms), and drive CI green on all platforms. Do not merge.
