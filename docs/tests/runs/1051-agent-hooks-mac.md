# #1051 Phase 3 Agent Hooks live QA on macOS

## 2026-11-30 — Candidate `e99e9b8b`

**Failed. Runner Light scope labels have insufficient contrast.** The native layout, Copilot toggle and command previews, zero-hook cards, and Simplified Chinese wrapping passed. The failed contrast check remains open for a reviewed retest.

- Authorized by the [feature spec at v0.23.0](https://github.com/yicheng47/runner/blob/v0.23.0/docs/features/1051-agent-hooks.md) and Runner handoff `01M8NFPAK3CPRY8MVHVCT0NAN0`. Branch `feat/1051-agent-hooks` at `e99e9b8b3f937b97987607d268f55d24f47d80aa`, with a clean tree at build.
- macOS 26.6.2 (25G83), arm64, development app 0.20.5, CLI 0.20.5, existing 140% app zoom. All nine agents appeared as installed. This run exercised Settings with native Computer Use and opened no test chats or missions.
- Held `script/qa-lock` and built with `ZIG=/Users/jason/.local/share/zig/0.17.0/zig make run`, with inherited mission context and `NO_COLOR` removed. Compared the temporary wrapper binaries byte-for-byte with this worktree’s build. App SHA-256 `b3a332bc07d910e59277b0da222909e80c670ad75a41f37c5f794ffaed9dbfff`. CLI and running daemon SHA-256 `d95063bcc2133e9d1ac0b2ce2f2043a5807939c6909d623429c2101ac7d5ba35`. Verified the development socket `com.wycstudios.runner-dev/runnerd.sock` with the absolute development CLI before UI input.
- Screenshots and structured endpoint evidence are under `/private/tmp/runner-1051-qa.UDKNv4/evidence/`. The Claude Code screenshot is cropped above the signed-in account details and retains the Accounts heading. Automated checks are recorded separately by the coder.

| Check | Result | Observation | Screenshot evidence |
| --- | --- | --- | --- |
| Runner Light contrast | Failed | Small green scope labels on Codex and Copilot are faint against the tinted pills. Codex’s green status-source label also has low contrast. Card borders and mechanism bars are distinct. | `appearance-runner-light.png`, `codex-light.png`, `copilot-light.png` |
| Read-only Hooks layout | Passed | Codex and Claude Code show two monospace events, aligned scopes and the ⌘T caption below Launch. Claude Code places Accounts after the caption. All five pi rows fit without clipping or overlap. Grok shows both events, the persistent hook-file path and the `RUNNER_HOOK_EXECUTABLE` caveat. OpenCode v2 also shows its single TUI plugin row and ⌘T caption. | `codex-dark.png`, `claude-dark.png`, `pi-dark.png`, `grok-dark.png`, `opencode-dark.png` |
| Copilot switch placement and persistence | Passed | Launch shows Custom flags and Command. Only Hooks contains the switch. Hooks 13 lists SessionStart and 12 grouped status events. Off updates the visible Chat preview to `copilot-identity-hooks`, and On returns it to `copilot-hooks`. The Mission preview keeps `copilot-hooks` with “always in missions” in both states. Off and On each persist after leaving and reopening Copilot. | `copilot-launch-top.png`, `copilot-baseline.png`, `copilot-chat-off-live.png`, `copilot-chat-on-live.png`, `copilot-mission-on.png`, `copilot-mission-off.png`, `copilot-off-reopened.png`, `copilot-on-reopened.png` |
| Zero-hook cards | Passed | Antigravity, TRAE CLI 2.0 and Cursor each have a single Hooks 0 row and no Hooks switch. Antigravity distinguishes the `--settings` title callback, TRAE says no hooks are injected, and Cursor explains its local `~/.cursor` watcher. | `antigravity-zero.png`, `trae-zero.png`, `cursor-zero.png` |
| Simplified Chinese localization and layout | Passed | Codex and Copilot localize headings, labels, scopes and captions in both modes. Event names and command flags stay literal. Counts, dividers and wrapped descriptions render without overlap or clipping. The Runner Light contrast failure above applies in both languages. | `codex-light-zh-cn.png`, `copilot-light-zh-cn.png`, `codex-dark-zh-cn.png`, `copilot-dark-zh-cn.png`, `appearance-dark-restored.png` |

### Contrast finding

In Settings → Appearance select Light with Runner Light active, then open Agents → Codex or GitHub Copilot CLI → General and scroll to Hooks. The small **Required for missions** and **Chats toggle · Missions** scope text uses Runner Light’s `#00A66A` accent over the 10% accent tint on the card, approximately `#DFF0EC`. The token pair measures about 2.67:1. The green OSC 7501 status label measures about 2.84:1 against the page. The native screenshot samples are consistent with those colors. The 4.5:1 normal-text reference is used to quantify the legibility issue. The signed-off design also uses the base accent, so the contrast issue is present in that specified color treatment. [Scope pill and status rendering](../../../crates/runner-app/src/surfaces/settings/agents/hooks.rs#L354), [Runner Light palette](../../../crates/runner-app/src/theme.rs#L358), [W3C contrast reference](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html)

### Cleanup

Restored Copilot’s original On value, Dark mode and English through native Settings. The final development UI settings match the backup after JSON normalization. The QA wrapper quit and was unregistered. Stopped the development daemon this run started and verified that its socket and the restored idle shell process had exited, returning to the pre-run process baseline. Released the QA lock. The run created no test chats or missions. Evidence and the wrapper remain in the scratch directory.

## 2026-11-30 — Contrast retest on `b2361e9c`

**NO REMAINING MUST-FIX QA ISSUES.** All three Runner Light retests passed. The initial contrast failure remains recorded above. The previously passing layout, toggle persistence, command preview and localization checks carry forward from `e99e9b8b` for this reviewed contrast change.

- Reviewed handoff `01M8NGE9E8PS8CBKAKMNGSWVT2`, candidate `b2361e9c16ed4395d4b3ebe51172469563087879` on `feat/1051-agent-hooks`. The candidate had no tracked diff at build and this QA record was the only untracked file.
- Same macOS 26.6.2 (25G83), arm64 host, development app 0.20.5 and 140% app zoom. Held the QA lock, built with `ZIG=/Users/jason/.local/share/zig/0.17.0/zig make run` and drove the byte-identical wrapper with native Computer Use. App SHA-256 `b21e06fcaccf6582b4335b4eacd21b1eaa997b56168bc579b78729483e2d7f39`. CLI and daemon SHA-256 `d95063bcc2133e9d1ac0b2ce2f2043a5807939c6909d623429c2101ac7d5ba35`. Verified the development socket before UI input.
- Native screenshots, sampled foreground and background values, and structured endpoint evidence are in `/private/tmp/runner-1051-contrast.Gy8N5c/evidence/`. The ratios below are approximate samples from the captured glyph and adjacent fill colors.

| Check | Result | Observation | Screenshot evidence |
| --- | --- | --- | --- |
| Codex in Runner Light | Passed | **Required for missions** and **Status: Terminal (OSC 7501)** are clearly legible. Both foreground and background pairs sampled at 4.80:1. | `appearance-runner-light.png`, `codex-light.png` |
| Copilot in Runner Light | Passed | **Chats toggle · Missions** is legible against its light green pill, with sampled contrast of 4.86:1. | `copilot-light.png` |
| Antigravity in Runner Light | Passed | The zero-hook row’s green check icon is distinct from the card surface, with sampled contrast of 4.94:1. | `antigravity-light.png` |
| Codex Dark sanity check | Passed | The status-source label and mission scope pill retain their readable dark-theme treatment after restoring Dark mode. | `appearance-dark-restored.png`, `codex-dark.png` |

Restored Dark mode and verified the normalized development settings matched the backup. Quit and unregistered the wrapper, stopped the development daemon started by this retest, verified its processes and socket exited, and released the QA lock. The retest created no chats or missions.
