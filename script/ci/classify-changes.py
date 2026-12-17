#!/usr/bin/env python3
"""Classify whether a GitHub Actions CI diff touches only ordinary documentation.

Fail-closed by design: mixed, empty, unknown-event, missing-base, or uncertain
diffs always report ``docs_only=false`` so full CI runs.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path, PurePosixPath
import subprocess
import sys

ZERO_SHA = "0" * 40
EXCLUDED_DOCS_PATHS = frozenset(
    {
        "docs/guide/reference/cli.md",
        "docs/guide/zh-CN/reference/cli.md",
    }
)


def is_docs_only_path(raw_path: str) -> bool:
    """Return True iff *raw_path* is ordinary documentation safe to skip Rust CI."""
    if not raw_path or "\\" in raw_path:
        return False
    if raw_path.startswith("/") or raw_path.endswith("/"):
        return False

    path = PurePosixPath(raw_path)
    parts = path.parts
    if not parts or any(part in ("", ".", "..") for part in parts):
        return False

    normalized = path.as_posix()
    if normalized != raw_path:
        return False

    if normalized in EXCLUDED_DOCS_PATHS:
        return False

    # Root-level Markdown files (e.g. README.md, README.zh-CN.md, AGENTS.md).
    if len(parts) == 1:
        return normalized.endswith(".md") and len(normalized) > 3

    # Ordinary Markdown documentation under docs/, excluding test fixtures.
    if parts[0] == "docs":
        if "fixtures" in parts[1:]:
            return False
        return normalized.endswith(".md")

    return False


def _git(repo: Path, *args: str) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        check=False,
    )


def _commit_exists(repo: Path, rev: str) -> bool:
    if not rev or rev == ZERO_SHA:
        return False
    res = _git(repo, "cat-file", "-e", f"{rev}^{{commit}}")
    return res.returncode == 0


def _diff_paths(repo: Path, base: str, head: str) -> tuple[list[str] | None, str | None]:
    """Return all paths changed between *base* and *head*, treating both sides of renames as changes."""
    res = _git(repo, "diff", "--name-only", "-z", "--no-renames", base, head)
    if res.returncode != 0:
        err = res.stderr.decode("utf-8", errors="replace").strip()
        return None, f"git-diff-failed: {err or res.returncode}"
    raw = res.stdout
    if not raw:
        return [], None
    paths = [
        entry.decode("utf-8", errors="surrogateescape")
        for entry in raw.split(b"\0")
        if entry
    ]
    return paths, None


def classify_git_event(
    repo: Path,
    *,
    event_name: str,
    pr_base: str = "",
    pr_head: str = "",
    push_before: str = "",
    push_after: str = "",
) -> dict[str, object]:
    """Resolve the exact diff range for *event_name* and classify its paths."""
    event_name = event_name.strip()
    pr_base = pr_base.strip()
    pr_head = pr_head.strip()
    push_before = push_before.strip()
    push_after = push_after.strip()

    if event_name == "pull_request":
        if not _commit_exists(repo, pr_base):
            return {
                "docs_only": False,
                "reason": "missing-pr-base",
                "base": pr_base,
                "head": pr_head,
                "changed_paths": [],
                "blocking_paths": [],
            }
        if not _commit_exists(repo, pr_head):
            return {
                "docs_only": False,
                "reason": "missing-pr-head",
                "base": pr_base,
                "head": pr_head,
                "changed_paths": [],
                "blocking_paths": [],
            }
        mb = _git(repo, "merge-base", pr_base, pr_head)
        if mb.returncode != 0:
            return {
                "docs_only": False,
                "reason": "missing-merge-base",
                "base": pr_base,
                "head": pr_head,
                "changed_paths": [],
                "blocking_paths": [],
            }
        base = mb.stdout.decode("utf-8", errors="replace").strip()
        head = pr_head
    elif event_name == "push":
        if not _commit_exists(repo, push_before):
            return {
                "docs_only": False,
                "reason": "missing-push-before",
                "base": push_before,
                "head": push_after,
                "changed_paths": [],
                "blocking_paths": [],
            }
        if not _commit_exists(repo, push_after):
            return {
                "docs_only": False,
                "reason": "missing-push-after",
                "base": push_before,
                "head": push_after,
                "changed_paths": [],
                "blocking_paths": [],
            }
        anc = _git(repo, "merge-base", "--is-ancestor", push_before, push_after)
        if anc.returncode != 0:
            return {
                "docs_only": False,
                "reason": "non-ancestor-push-base",
                "base": push_before,
                "head": push_after,
                "changed_paths": [],
                "blocking_paths": [],
            }
        base = push_before
        head = push_after
    else:
        return {
            "docs_only": False,
            "reason": f"unsupported-event:{event_name or 'empty'}",
            "base": "",
            "head": "",
            "changed_paths": [],
            "blocking_paths": [],
        }

    paths, err = _diff_paths(repo, base, head)
    if err is not None or paths is None:
        return {
            "docs_only": False,
            "reason": err or "diff-error",
            "base": base,
            "head": head,
            "changed_paths": [],
            "blocking_paths": [],
        }

    if not paths:
        return {
            "docs_only": False,
            "reason": "empty-diff",
            "base": base,
            "head": head,
            "changed_paths": [],
            "blocking_paths": [],
        }

    blocking = [p for p in paths if not is_docs_only_path(p)]
    if blocking:
        return {
            "docs_only": False,
            "reason": "non-docs-changes",
            "base": base,
            "head": head,
            "changed_paths": paths,
            "blocking_paths": blocking,
        }

    return {
        "docs_only": True,
        "reason": "docs-only",
        "base": base,
        "head": head,
        "changed_paths": paths,
        "blocking_paths": [],
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--repo",
        type=Path,
        default=Path.cwd(),
        help="Path to the Git repository (defaults to cwd).",
    )
    parser.add_argument(
        "--event",
        default=os.environ.get("EVENT_NAME", ""),
        help="GitHub Actions event name (pull_request or push).",
    )
    parser.add_argument(
        "--pr-base",
        default=os.environ.get("PR_BASE_SHA", ""),
        help="Pull request base SHA.",
    )
    parser.add_argument(
        "--pr-head",
        default=os.environ.get("PR_HEAD_SHA", ""),
        help="Pull request head SHA.",
    )
    parser.add_argument(
        "--push-before",
        default=os.environ.get("PUSH_BEFORE_SHA", ""),
        help="Push event before SHA.",
    )
    parser.add_argument(
        "--push-after",
        default=os.environ.get("PUSH_AFTER_SHA")
        or os.environ.get("GITHUB_SHA_FALLBACK", ""),
        help="Push event after SHA.",
    )
    parser.add_argument(
        "--github-output",
        action="store_true",
        help="Write docs_only and reason to $GITHUB_OUTPUT when set.",
    )
    args = parser.parse_args(argv)

    result = classify_git_event(
        args.repo,
        event_name=args.event,
        pr_base=args.pr_base,
        pr_head=args.pr_head,
        push_before=args.push_before,
        push_after=args.push_after,
    )

    docs_only_str = "true" if result["docs_only"] else "false"
    reason = str(result["reason"])
    changed = list(result["changed_paths"])  # type: ignore[arg-type]
    blocking = list(result["blocking_paths"])  # type: ignore[arg-type]

    print(
        f"event={args.event} base={result['base']} head={result['head']} "
        f"docs_only={docs_only_str} reason={reason} changed={len(changed)} blocking={len(blocking)}"
    )
    for path in blocking[:20]:
        print(f"  blocking: {path}")
    if len(blocking) > 20:
        print(f"  ... and {len(blocking) - 20} more blocking paths")
    if not blocking:
        for path in changed[:20]:
            print(f"  docs: {path}")
        if len(changed) > 20:
            print(f"  ... and {len(changed) - 20} more doc paths")

    if args.github_output:
        output_path = os.environ.get("GITHUB_OUTPUT")
        if output_path:
            with Path(output_path).open("a", encoding="utf-8", newline="\n") as fh:
                fh.write(f"docs_only={docs_only_str}\n")
                fh.write(f"reason={reason}\n")

    summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
    if args.github_output and summary_path:
        with Path(summary_path).open("a", encoding="utf-8", newline="\n") as fh:
            fh.write(
                f"### Change classification\n\n"
                f"- Decision: `docs_only={docs_only_str}` (`{reason}`)\n"
                f"- Changed paths: {len(changed)} (blocking: {len(blocking)})\n"
            )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
