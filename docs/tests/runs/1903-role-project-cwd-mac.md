# #1903 · Role chat working directories on macOS

## 2026-12-28 · Automated reproduction

On macOS 26.6.2, the new launcher tests failed against the original code at `0c560f931`. The local launcher showed project alpha and sent its ID with the role’s beta directory. The simulated remote host received a request for the role’s directory after the user picked a project.

The first run after the fix passed locally and for the remote picker. The remote project’s **+** case failed because the fixture used different project IDs in the host overview and catalog. Runner treated the selected project as deleted. After matching the IDs, the test checks the selected project and displayed path before launch, the absence of a role lookup and the outgoing project and directory.

The local and remote regression tests and the existing unbound-project test passed together in 20 of 20 nextest stress iterations. The local test records the daemon request for a role’s **+** followed by a project pick, a project’s **+**, and an inherited project. Only the inherited project keeps the role directory.

`cargo test --locked -p runner-app` finished with 2,500 passed and four ignored. Workspace and updater Clippy, formatting, guide translation checks and `git diff --check` passed.

## 2026-12-29 · Review follow-up

On `46323e8e3`, the simulated remote launcher kept `C:\Users\dev\repo` after the refreshed catalog supplied `C:\work` for a newly selected project. The first correction handled the project’s **+**. Opening a role’s **+** while the refresh was still pending exposed the previous launch choices again. The revised launcher waits for the selected project even if that second click unlocks the picker.

The seven focused tests passed. The remote regression covers the picker, a project’s **+**, reusing an open launcher with an outdated catalog, entering the role launcher during refresh, and keeping an explicit folder override. It checks the actual outgoing project ID and folder and verifies that the host never receives an extra role lookup. The two regression tests and the unbound-project test passed together in another 20 of 20 nextest stress iterations.

The revised app suite passed with 2,500 passed and four ignored. Both Clippy passes, formatting, guide translations and whitespace checks passed again.

## Live checks pending

Verify the session’s actual working directory with conflicting role and project folders in Active with grouping on and off, in Projects, and on a paired host. Cover both the launcher picker and the project’s **+**, then check that automatic preselection keeps the role folder and **Change** overrides it. On the paired host, also open the launcher before creating the target project and use its **+** after it appears in the sidebar. See [WS-CREATE-07](../regression/workspace.md) and [REMOTE-CHAT-06](../regression/remote.md).
