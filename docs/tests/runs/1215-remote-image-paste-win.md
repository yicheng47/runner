# #1215 Remote terminal image and file paste on Windows

## 2026-12-24 · afdb2567

**Blocked.** This run used the Mac Studio and had no authorized Windows test endpoint with a WSL2 distribution. The [macOS run](1215-remote-image-paste-mac.md) exercised the candidate through the hosted relay. Native Windows and WSL2 host-side checks remain outstanding.

| Result | Check | Evidence |
| --- | --- | --- |
| Blocked | Stage a file on a native Windows host and verify the formatted path and bytes from its terminal. | No accessible Windows host or screenshot. |
| Blocked | Stage the same file for a WSL2 session, verify translation for its real distribution and automount root, and compare the hash from inside WSL2. | No accessible WSL2 distribution or screenshot. |
| Blocked | Read a staged image in a WSL2 agent session under its normal permissions. | No accessible WSL2 agent session or screenshot. |

Keep `needs-live-test` on #1804 while these checks remain outstanding.
