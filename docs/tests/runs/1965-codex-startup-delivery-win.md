# #1965 Codex startup delivery on Windows

## Pre-fix baseline on 2027-01-02

**Reproduced (P1).** Automated inbox delivery navigated from folder trust to a different test conversation, then retried its writer lock four times for one further notice. No tester keystrokes were sent to either PTY.

The clean build started at `309bf59fb8b17a35a956caba3a87f578fb0be674` in `.worktrees/fix-1965-codex-startup-delivery` on `fix/1965-codex-startup-delivery`. Native Windows x64 build 26300, Cargo 1.100.1, coordination CLI 0.23.1, Codex CLI 0.180.0 and GPT-6 Luna low. The development app and daemon reported 0.23.1 (dev), private pipe suffix 0f265cbe0d89. Runner.exe SHA-256 was 997CECDA6DC2B139FEA4783CAC334A18776772761C7FCEE8D4C1028998D52F2E. Source edits began after build and launch.

The private RUNNER_DEV_DATA_DIR and role-specific CODEX_HOME contained only test sessions. Two separate disposable Git roots shared this Codex home. The writer had an ordinary trusted path and answered its direct prompt. Runner added a duplicate verbatim trusted entry for it. The second repo had no prior entry or threads. A fresh mission add-role with a positional task seeded only its verbatim path. These are live ConPTY screen captures from the private CLI, not a visual app review.

| UTC | Observed behavior |
| --- | --- |
| 13:47:39.055 | Started the second role. The router held delivery as Pending, then Starting. Mission show reported idle while Codex showed Folder access with Trust and continue and Back to Agent Command Center. |
| 13:47:50.204 | Posted one directed message. Folder access remained through +61.012 seconds from add-role. |
| 13:48:40.484 | First-turn deadline expired with program_status=true, hook=false and first_output=true. Delivery released at 40.486. The first automated input was the single-unread inbox notice per router/dispatch.rs. Individual PTY bytes and the intermediate picker frame were not traced. |
| 13:48:41.072 | At +62.019 seconds the screen already showed Working directory · resume with the writer folder selected and the fresh folder as the alternative. The router logged Unverified. |
| 13:49:23.730 | A second directed message advanced to the other thread. At 24.100 Codex recorded an in-process thread/resume conflict for the writer. Its transcript appeared with This conversation is open in another app and the retry, fork and command center controls. |
| 13:49:32.222 | One more directed message caused four new writer conflicts at 32.286, 32.335, 32.382 and 32.430. Each emitted two log records. All three notice attempts were Unverified. |

This demonstrates the failure across successive notices with a directory choice between trust and lock. It does not establish which individual keystrokes navigated the original incident or whether that session had the same directory choice.

Local evidence under %TEMP%\qa1965-01MBBA47 includes build.log, commands.log, writer.txt, trust.txt, 061.012.txt, 062.019.txt, second.txt, third.txt, conflicts.txt and dev\logs\runnerd.log. The uv Python QA lock acquire and release, make.cmd build, role creation, session start, mission start after creating an empty fixture crew, add-role, captures by session ID, three posts, fixture stop/archive and private daemon stop all exited 0. Setup corrections included the Windows Store Python alias (1), empty inherited Runner variables on the first status probe (2), missing crew (2) and using the returned role handle instead of a session ID for the first capture (2). The app exited, the temporary sign-in copy expired, and the real Codex config SHA-256 matched preflight.

## Reviewed Windows candidate

The reviewed working tree was HEAD `309bf59fb8b17a35a956caba3a87f578fb0be674` plus SHA-256 `58153a2b1d2961528ebc36294f90ec2098b382b026509093bc4a1813bbed71f9` of `git diff --binary HEAD` on the same branch. The QA record was untracked. The private development build reported 0.23.1 (dev), x64 Windows build 26300, ConPTY, pipe suffix 6d377cd85bfb, Runner.exe SHA-256 `18D144D404118B96CA8A42F16381F27344203261BC3343C44F2B4BC3A7E89C23`. All times are UTC on 2027-01-02. Four disposable Git repos shared a fresh isolated Codex 0.180.0 home. Both the native window and private CLI were used. GPT-6 Luna low ran with Runner's default role settings, recorded by Codex for the fresh turn as never / danger-full-access.

### Selected live checks

| Check | Result | Evidence |
| --- | --- | --- |
| RT-START-01 fresh positional add-role alongside an active writer | Pass | The writer answered WRITER1965 in its own folder. The other mission started at 14:29:25.629, skipped trust, seeded a single ordinary trusted key, captured a distinct session key and answered FRESH1965 at 14:29:37. One initial user task and one Add-Content call produced exactly `FRESH1965\r\n` in the requested folder. Four initial tool calls included a mission/inbox read, the append and readback, an attempted directed status post and one successful broadcast. No tester input. |
| MIS-MSG-01 fresh and resumed inbox | Pass | At 14:29:40 the fresh slot received a directed notice, confirmed at 14:29:42. It read the inbox and posted ARRIVED1965. Mission stop and resume at 14:30:00 retained the same key. A second notice at 14:30:10 was confirmed at 14:30:12 and answered RESUMED1965. The marker stayed one line. |
| Explicit distrust and recovery | Pass | One ordinary untrusted entry remained without a competing grant. At 14:29:26.987 the router held for NeedsYou. A directed message at 14:29:29.102 remained pending on Folder access. At 14:30:35 the UI still showed Approval needed, Inbox waiting and Open restricted selected, with a null session key, no timeout and no delivery attempt. QA chose Open restricted at 14:30:40. The router returned to Starting and released at 14:30:43.820. The first turn itself read the queued message and posted RELEASE1965. An additional notice was confirmed at 14:30:58 and answered AFTER1965. Distrust remained intact. |
| Active writer lock | Pass | To force the lock, QA used Escape in a separate disposable Folder access prompt and selected the sole test writer and its directory via the native UI. Codex logged one conflict at 14:29:17.558 (two records). At 14:29:17.602 a single lock warning explained that delivery paused and advised checking the terminal before closing the writer or restarting the member. The UI showed Needs you. Three notices at 14:29:24, 14:30:10 and 14:31:17 stayed queued. Through 14:33:30 the screen capture remained byte-identical across two 120-second intervals, with zero router attempts, timeouts or new conflicts. The separate generic NeedsYou hold reminder appeared once at 14:31:35. |
| Restart from lock | Pass | QA restarted the slot at 14:33:36. A generic queued-until-resume warning appeared, with no repeated lock warning. Folder access returned for the slot's original folder. QA selected Open restricted at 14:33:50. The new thread had a distinct key, read the backlog and answered LAST1965. A new notice was confirmed at 14:34:07 and answered WRITABLE1965. No automatic navigation, fork or retry was observed. |

### Evidence and limits

**Pass for the selected Windows checks.** Screenshots were inspected in the QA session. Local files under `%TEMP%\qa1965-candidate1` include commands.log, status.json, build.log, turns.txt, fresh-key.json, fresh-resumed-key.json, hold-past65.txt, hold-second.txt, lock-blocked.txt, lock-final.txt, lock-recovered.txt, lock-recovered-feed.json, initial.txt, final-conflicts.txt and dev\logs\runnerd.log. The lack of input while blocked was checked via router logs, live screens, keys and conflict counts. There was no raw byte trace. macOS and Linux live runs were outside this Windows scope.

The QA lock operations, `.\make.cmd build`, `git diff --check`, hash checks, private status, fixture setup, captures, messages, stop/resume, restart and cleanup all exited 0. One CLI Escape during lock setup was refused with exit 1 because the agent was still starting. QA used the native window to make that choice. The three test missions and writer were stopped and archived, the private app and daemon exited, the temporary sign-in copy expired and the real Codex configuration hash was unchanged. The tracked diff matched review again after cleanup.

Separate automated evidence from the coder, all reported exit 0, was inspected under `target/1965-{focused4,stress4,terminal,clippy4,fmt4}.log`. The logs show 521 daemon tests passed, six selected tests passed all 20 stress iterations, 289 terminal tests passed and Clippy finished. The coder also reported successful formatting and translation checks.
