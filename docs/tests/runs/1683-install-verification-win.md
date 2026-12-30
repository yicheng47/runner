# Windows install verification (#1683)

Windows x64, Rust 1.100.1, Runner 0.22.3 at 7391c70 plus this patch. The issue covers finding an executable added to the user PATH, refreshing the starter crew, and dropping the stale failure after Recheck.

## First-run timing

On a fresh profile, the x64 Copilot CLI 1.0.125 executable from the signed MSI took 6.997 s to answer `--version` by absolute path. Its own extraction message reported 5429 ms. Calling the same executable again took 0.359 s. Both calls exited 0. The first call was still running when the usual five-second deadline elapsed. With only the PATH fix in place, a cold install still produced the missing-command message on this machine.

## Daemon checks

A local harness linked the development build of runner-daemon, started an isolated service with a fresh database and private named pipes, and called `runtime_install_start` over IPC. A controlled installer checked the WinGet arguments, deployed the signed executable to a private `LocalAppData\GitHubCopilotCLI` and appended that directory to a temporary registry PATH visible only to the test processes. Host user PATH was unchanged. No WinGet or MSI installation was performed on the host.

| Scenario | Result |
| --- | --- |
| Cold Copilot install | Verified 1.0.125 in 5.82 s. Coder and Reviewer both selected Copilot by 9.03 s, with no Recheck or service restart. |
| Warm Copilot install | Initially absent. Both slots filled automatically by 6.49 s. |
| Delayed PATH update | A clean exit without a command produced the missing-command error. Adding the executable and choosing Recheck verified 1.0.125 and filled both slots. |
| Installer exits 23 | The task remained failed and the crew was empty. |
| Unparseable version fixture | The task failed and neither slot was populated. |
| Below-minimum fixture | OpenCode 0.1.0 was rejected against its 2.1.0 minimum. Copilot has no minimum in this catalog. |
| Slow version fixture | The post-install probe accepted a valid version returned after seven seconds. |

All seven runs exited 0 and each daemon shut down cleanly. The last three rows used controlled version commands. GPUI was tested separately from the daemon.

## Automated checks

- Development build and CLI version check passed. The build used one job, no debug information, and unoptimized dependencies.
- All 20 Setup tests passed. The Recheck filter and the GPUI rendering test passed 20 nextest stress iterations each. The latter checked Retry and Open terminal after verification.
- Workspace Clippy for libraries and binaries passed under the CI profile with warnings denied. Formatting and whitespace checks passed.

## Follow-up with WinGet

With Setup open in the development app, a client called the same runtime_install_start operation over IPC against the patched daemon. The test profile used a private registry view to exclude the existing VS Code Copilot shim. A watcher mirrored the new GitHubCopilotCLI directory from the actual user PATH into that view after installation. The installer, executable and version probe were real.

The initial Copilot status was NotFound and a Copilot-only starter crew had no slots. WinGet installed GitHub Copilot CLI 1.0.129 and returned 0. The task reported Succeeded with version 1.0.129 after 164.43 s. By 171.32 s the daemon returned the new GitHubCopilotCLI executable and proposed Copilot for both roles without a restart or Recheck. The elapsed times include the download. The result was verified over IPC. The final Setup screen was not captured.

## Additional automated checks

On 15777e9, workspace Clippy with all targets and warnings denied under the CI profile, formatting and whitespace checks exited 0. The Setup test binary passed all 20 tests again. The daemon unit-test binary passed 38 focused tests in an isolated profile, including the Windows PATH regression.

After moving the same patch onto fba8a21, the full daemon test binary built. All 40 selected tests passed in a clean Windows profile, including runtime tasks, version probes, shell PATH, onboarding, worktree recovery and the WSL path test fixed upstream in #1872. These focused results do not cover the full Windows or macOS suites.

## 2026-12-30 — Maintainer follow-up, native Windows QA passed

The candidate was the clean-reviewed working tree on top of `d16503e3083c6274ffd45f7baf6a9a006fd22f96` on `fix/1683-windows`, with contributor commit `fe2c1f01b5ecd9e9e99cac3bd6f4827e43881dff` preserved. The complete binary diff from PR parent `fba8a219` had SHA-256 `2d5357f4c2daaeca7862464f306feba406595715f979c0d582f2e0905dfa1350` before and after live testing. Windows 11 Pro x64 build 26300, PowerShell 7.7.1, Git 2.55.0.windows.3, Rust and Cargo 1.100.1, and nextest 0.9.148.

`.\make.cmd build` exited 0. The copied native app was Runner 0.22.3 (dev), SHA-256 `9e025b52d4ee7c789742258e386fcd92405e89f3cdd7414f321e88ae9023511f`. The original development CLI was 0.22.3, SHA-256 `19a50e9f602e003bf83bdda6e3b7fec219bb7efb07c40bc96c0ea44a2a5b55c4`. Its status call verified the private development pipe and outside-mission mode. The QA sidecar, SHA-256 `f4b8cd54a49557adea7c68c78b6414b95be493c38f55b9451331effd180cc4fc`, linked the reviewed daemon and core libraries and called the normal daemon server with private paths and per-process registry mappings. This let the regular Windows registry discovery and verification paths run against disposable application hives. A setup-only fixture startup error was resolved before running any case.

Each case used its own fresh development database, private named pipes, file-backed registry hives and controlled installer executable. The fixture validated the exact installer arguments. It changed only the private registry view when exposing a tool in a directory absent from the daemon's original process PATH. No vendor installer or model turn ran. Native Windows computer use drove Setup, Retry, Recheck and Settings. A read-only IPC probe recorded the shared task list and starter proposal. The screenshots of Settings mask the host-specific prefix on the fixture path.

| Selected check | Result | Before and after evidence |
| --- | --- | --- |
| SET-SETUP-01 / SET-SETUP-04 — newly visible PATH and slow first probe | Pass | Setup began at “None found yet” with no eligible agent or starter slots. The controlled WinGet exit appended the private PATH entry. The first Copilot `--version` took 7.001 s and returned 1.0.129. The install dialog reported success and Setup showed “1 found”, Copilot installed, both starter slots on Copilot, and an enabled **Start your first chat**. Neither the app nor the daemon restarted and no Recheck ran. See `cold/evidence/01-no-eligible-agent.png`, `04-cold-verification.png` through `06-cold-both-slots.png`, and `cold/fixture.log`. |
| SET-SETUP-04 — missing command and Retry | Pass | Initial install and Retry both exited 0 with Copilot still absent. The terminal twice reported “The installer finished, but copilot was not found.” Setup retained **Retry on Windows**, the failed pill, zero eligible agents and an empty starter crew. See `missing/evidence/01-missing-command-error.png` through `04-setup-before-recheck.png` and `shared-state-before.txt`. |
| SET-SETUP-01 / SET-SETUP-04 — verified Recheck recovery | Pass | After adding the fixture directory to the private registry PATH, the stale failure remained visible until **Recheck**. Setup then showed “1 found”, installed Copilot 1.0.129, both Copilot starter slots and an enabled start button. Settings → Agents showed one installed agent and Copilot detail showed the detected fixture executable. The failed pill disappeared and the shared task list went from one failed install (exit 0, no version) to zero tasks. No success pill appeared during recovery. See `missing/evidence/05-setup-after-recheck.png` through `07-settings-copilot-after-recheck.png` and `shared-state-before.txt` / `shared-state-after.txt`. |
| SET-SETUP-04 — nonzero exit | Pass | The Copilot installer exited 23. Recheck kept **Retry on Windows**, the failed entry in the Background tasks list, and an empty starter proposal. The shared task kept exit 23. See `nonzero/evidence/01-exit-23.png` through `03-background-task-list-retains-failure.png` and `shared-state-after.txt`. |
| SET-SETUP-04 — unsupported version | Pass | The installer exited 0 and the detected OpenCode executable returned 0.1.0. The terminal reported that 2.1.0 or newer is required. Recheck retained the failed install with the version and error, left the Setup count at zero, and kept the starter proposal empty. See `unsupported/evidence/01-opencode-not-installed.png` through `03-unsupported-retained-after-recheck.png` and `shared-state-after.txt`. |

Evidence is retained under `%TEMP%\runner-qa-1683-612d67c9` on the QA machine. All four private daemons stopped with exit 0. QA confirmed that no fixture app or daemon process remained and released the shared QA lock. Host PATH, host registry, installed tools and installed Runner data stayed outside the fixture.

The coder's separate automated results on the same reviewed tree were 59 focused daemon tests and 75 focused app tests, with 20 stress iterations for each of four affected daemon background tests and the shared Setup/Settings/pill app test. Workspace Clippy, the app updater-feature Clippy pass, formatting, translation and diff checks passed. This was targeted native Windows QA with controlled installers. Cached-PATH fallback, overlap ordering, WSL isolation and update-task preservation were exercised by automated coverage.
