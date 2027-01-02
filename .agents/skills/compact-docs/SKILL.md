---
name: compact-docs
description: Audit Runner documentation for stale guidance, broken references, missing index entries and opportunities to shorten or consolidate it. Report by default. Apply only requested documentation cleanup.
---

# Compact Runner docs

Run `/compact-docs` for a read-only audit. A narrower request can name a directory or topic. Check inbound links across the repo even when reviewing one area.

## Audit

From the repository root, check `git status --short --branch` and read [the archive policy](../../../docs/README.md#archive-policy). Run the following checks.

```sh
uv run --script .agents/skills/compact-docs/scripts/audit.py
python3 script/check-guide-translations.py
```

The script scans tracked first-party Markdown in the working tree. It checks local Markdown links, estimates GitHub heading fragments and flags likely stale paths in inline code. It does not fetch external URLs. Verify findings in context, especially examples, references to other projects and dated records. Read archive indexes first and open individual records only as needed.

- Check current claims against the code, Cargo.lock, CLI help, workflows and the relevant guide. Distinguish changes on `main` from published releases. Confirm issue or milestone status on GitHub before calling planning docs obsolete.
- Look for release history accumulating in active indexes, repeated contracts across architecture and walkthroughs, and obsolete migration instructions. Identify the owner of each fact and what unique decisions, caveats and links need to survive. Size alone is a reading priority.
- Keep test evidence, task and review logs, regression cases, translations, fixtures and generated references out of deletion estimates. Leave release bookkeeping and shipped-work pruning to the [release sweep](../release/SKILL.md#sweep-version).

Report the highest-value fixes, consolidations and removal candidates with file and line references, estimated savings where measurable, and any uncertainties. Separate historical volume from what a reader needs today. If asked only to audit, stop here.

## Requested cleanup

Follow [the repo guide](../../../AGENTS.md) for execution mode and Git permissions. Preserve uncommitted edits. Move unique current guidance into its owner before pruning, check inbound references including scripts and plain paths with `git grep`, then repair links and indexes. Follow [guide authoring](../../../docs/guide-authoring.md) for bilingual or generated pages.

Rerun the checks, compare findings and sizes with the baseline, and inspect `git diff --check` and the actual diff. Report what changed and what remains. This skill grants no commit, push or release permission.
