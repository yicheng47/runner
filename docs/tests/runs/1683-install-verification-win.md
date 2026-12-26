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
