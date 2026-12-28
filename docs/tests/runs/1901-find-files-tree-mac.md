# #1901 · Find files and tree visibility on macOS

## 2026-12-28 · Automated reproduction

On macOS 26.6.2, the GPUI regression test on `0c560f931` reproduced the issue in a standalone Files pane. With a document open and the tree hidden, the first run timed out waiting for the original layout after Escape. Checking the tree column directly showed that opening the picker already revealed it.

With the fix, `peer_files_search_preserves_tree_visibility_on_escape_and_selection` passed 20 of 20 nextest stress iterations. It checks the layout with the picker open, verifies that Escape keeps the original file and Enter opens the chosen file, and repeats with the tree visible and in a narrow pane. It also checks that **Show Files** reveals the hidden tree.

The full `cargo test --locked -p runner-app` run passed with 2,499 tests passing and four ignored. Workspace and updater Clippy, formatting and the guide translation check passed.

## Live checks for Jason

The relevant parts of WS-FILES-07 and WS-FILES-08 are pending. With a file open, try **Find files** with the tree hidden, with it visible after **Show Files**, and in a narrow pane. Verify that the picker preserves the layout, Escape returns to the same document and selecting a result opens the chosen file in the same pane.
