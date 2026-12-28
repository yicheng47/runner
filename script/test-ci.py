#!/usr/bin/env python3
"""Tests for CI change classification, summary gates, Ghostty cache keys, and workflow integrity.

Run with: uv run --no-project --with pyyaml python script/test-ci.py -v
"""

from __future__ import annotations

import importlib.util
import itertools
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

import yaml

ROOT = Path(__file__).resolve().parent.parent
CI_WORKFLOW = yaml.safe_load((ROOT / ".github/workflows/ci.yaml").read_text(encoding="utf-8"))
CI_RETRY_WORKFLOW = yaml.safe_load((ROOT / ".github/workflows/ci-retry.yml").read_text(encoding="utf-8"))
NIGHTLY_WORKFLOW = yaml.safe_load((ROOT / ".github/workflows/nightly.yml").read_text(encoding="utf-8"))
NIGHTLY_RETRY_WORKFLOW = yaml.safe_load((ROOT / ".github/workflows/nightly-retry.yml").read_text(encoding="utf-8"))
RELEASE_WORKFLOW = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8"))


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


CLASSIFY = _load_module("classify_changes", ROOT / "script/ci/classify-changes.py")
CACHE_KEY = _load_module("ghostty_cache_key", ROOT / "script/ghostty-vt-cache-key.py")


def _eval_job_if(expression: str, *, changes_result: str, docs_only: str) -> bool:
    expr = expression.removeprefix("${{").removesuffix("}}").strip()
    replacements = {
        "needs.changes.result": repr(changes_result),
        "needs.changes.outputs.docs_only": repr(docs_only),
    }
    for key, value in replacements.items():
        expr = expr.replace(key, value)
    expr = expr.replace("&&", " and ").replace("||", " or ")
    return bool(eval(" ".join(expr.split()), {"__builtins__": {}}, {}))


class GitFixture:
    def __init__(self, root: Path):
        self.root = root
        self._git("init", "-b", "main")
        self._git("config", "user.name", "CI Test")
        self._git("config", "user.email", "ci-test@example.com")

    def _git(self, *args: str) -> str:
        res = subprocess.run(
            ["git", "-C", str(self.root), *args],
            capture_output=True,
            text=True,
            check=True,
        )
        return res.stdout.strip()

    def write(self, rel: str, content: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    def remove(self, rel: str) -> None:
        (self.root / rel).unlink()

    def commit(self, message: str) -> str:
        self._git("add", "-A")
        self._git("commit", "--allow-empty", "-m", message)
        return self._git("rev-parse", "HEAD")

    def branch(self, name: str, start: str = "HEAD") -> None:
        self._git("checkout", "-b", name, start)

    def checkout(self, rev: str) -> None:
        self._git("checkout", rev)

    def mv(self, src: str, dst: str) -> None:
        (self.root / dst).parent.mkdir(parents=True, exist_ok=True)
        self._git("mv", src, dst)


class PathClassifierTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="runner-ci-classify-")
        self.addCleanup(self.temp.cleanup)
        repo_dir = Path(self.temp.name) / "repo"
        repo_dir.mkdir()
        self.repo = GitFixture(repo_dir)
        self.repo.write("README.md", "# Runner\n")
        self.repo.write("README.zh-CN.md", "# Runner\n")
        self.repo.write("Cargo.toml", '[workspace.package]\nversion = "0.22.1"\n')
        self.repo.write("Cargo.lock", 'version = 4\n')
        self.repo.write("crates/runner-core/src/lib.rs", "pub fn x() {}\n")
        self.repo.write("docs/roadmap.md", "# Roadmap\n")
        self.repo.write("docs/features/1579-old.md", "# Old\n")
        self.repo.write("docs/guide/reference/cli.md", "# CLI\n")
        self.repo.write("docs/guide/zh-CN/reference/cli.md", "# CLI zh\n")
        self.repo.write("docs/tests/fixtures/797-startup.py", "print('ok')\n")
        self.repo.write("tests/fixtures/system-prompts/architect.md", "You are architect.\n")
        self.base = self.repo.commit("initial")

    def _run_cli(self, env_updates: dict[str, str]) -> tuple[dict[str, str], subprocess.CompletedProcess[str]]:
        out_file = Path(self.temp.name) / "github_output.txt"
        if out_file.exists():
            out_file.unlink()
        env = dict(os.environ, GITHUB_OUTPUT=str(out_file), **env_updates)
        res = subprocess.run(
            [sys.executable, str(ROOT / "script/ci/classify-changes.py"), "--repo", str(self.repo.root), "--github-output"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        outputs: dict[str, str] = {}
        if out_file.exists():
            for line in out_file.read_text(encoding="utf-8").splitlines():
                k, v = line.split("=", 1)
                outputs[k] = v
        return outputs, res

    def test_docs_sweep_is_docs_only(self) -> None:
        self.repo.remove("docs/features/1579-old.md")
        self.repo.write("docs/roadmap.md", "# Roadmap\n\nUpdated.\n")
        self.repo.write("docs/tests/runs/1741-ci-time-both.md", "# Run\n")
        self.repo.write("README.md", "# Runner updated\n")
        self.repo.write("AGENTS.md", "# Guide\n")
        head = self.repo.commit("docs: sweep shipped docs")
        outputs, res = self._run_cli({"EVENT_NAME": "push", "PUSH_BEFORE_SHA": self.base, "PUSH_AFTER_SHA": head})
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(outputs["docs_only"], "true")
        self.assertEqual(outputs["reason"], "docs-only")

    def test_both_generated_cli_references_trigger_full_ci(self) -> None:
        for rel in ("docs/guide/reference/cli.md", "docs/guide/zh-CN/reference/cli.md"):
            with self.subTest(path=rel):
                self.repo.checkout(self.base)
                self.repo.branch(f"cli-ref-{rel.replace('/', '-')}", self.base)
                self.repo.write(rel, "# Stale edit\n")
                head = self.repo.commit(f"edit {rel}")
                outputs, res = self._run_cli({"EVENT_NAME": "pull_request", "PR_BASE_SHA": self.base, "PR_HEAD_SHA": head})
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(outputs["docs_only"], "false")
                self.assertEqual(outputs["reason"], "non-docs-changes")

    def test_markdown_and_doc_test_fixtures_trigger_full_ci(self) -> None:
        for rel in (
            "tests/fixtures/system-prompts/architect.md",
            "docs/tests/fixtures/797-startup.py",
            "docs/tests/fixtures/sample.md",
            "crates/runner-daemon/src/repo/README.md",
            "script/nightly-release-notes.md",
        ):
            with self.subTest(path=rel):
                self.repo.checkout(self.base)
                self.repo.branch(f"fix-{rel.replace('/', '-')}", self.base)
                self.repo.write(rel, "changed\n")
                head = self.repo.commit(f"change {rel}")
                outputs, res = self._run_cli({"EVENT_NAME": "pull_request", "PR_BASE_SHA": self.base, "PR_HEAD_SHA": head})
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(outputs["docs_only"], "false")

    def test_move_between_code_and_docs_checks_both_sides_of_rename(self) -> None:
        # Move code -> docs: old path is code, must NOT skip CI!
        self.repo.branch("move-code-to-docs", self.base)
        self.repo.mv("crates/runner-core/src/lib.rs", "docs/moved.md")
        head = self.repo.commit("move code to docs")
        outputs, res = self._run_cli({"EVENT_NAME": "pull_request", "PR_BASE_SHA": self.base, "PR_HEAD_SHA": head})
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(outputs["docs_only"], "false")

        # Move docs -> code: new path is code, must NOT skip CI!
        self.repo.checkout(self.base)
        self.repo.branch("move-docs-to-code", self.base)
        self.repo.mv("docs/roadmap.md", "crates/runner-core/src/roadmap.md")
        head2 = self.repo.commit("move docs to code")
        outputs2, res2 = self._run_cli({"EVENT_NAME": "pull_request", "PR_BASE_SHA": self.base, "PR_HEAD_SHA": head2})
        self.assertEqual(res2.returncode, 0, res2.stderr)
        self.assertEqual(outputs2["docs_only"], "false")

        # Move generated CLI reference -> ordinary doc: old path is excluded, must NOT skip CI!
        self.repo.checkout(self.base)
        self.repo.branch("move-cli-ref", self.base)
        self.repo.mv("docs/guide/reference/cli.md", "docs/cli-copy.md")
        head3 = self.repo.commit("move cli ref")
        outputs3, res3 = self._run_cli({"EVENT_NAME": "pull_request", "PR_BASE_SHA": self.base, "PR_HEAD_SHA": head3})
        self.assertEqual(res3.returncode, 0, res3.stderr)
        self.assertEqual(outputs3["docs_only"], "false")

        # Move ordinary doc -> ordinary doc: both sides allowed!
        self.repo.checkout(self.base)
        self.repo.branch("move-doc-to-doc", self.base)
        self.repo.mv("docs/features/1579-old.md", "docs/features/archive/1579-old.md")
        head4 = self.repo.commit("archive doc")
        outputs4, res4 = self._run_cli({"EVENT_NAME": "pull_request", "PR_BASE_SHA": self.base, "PR_HEAD_SHA": head4})
        self.assertEqual(res4.returncode, 0, res4.stderr)
        self.assertEqual(outputs4["docs_only"], "true")

    def test_mixed_pr_and_pr_with_unrelated_main_commits(self) -> None:
        # Mixed PR: code in commit 1, docs in commit 2.
        self.repo.branch("mixed-pr", self.base)
        self.repo.write("crates/runner-core/src/lib.rs", "pub fn x() { let _ = 1; }\n")
        self.repo.commit("code change")
        self.repo.write("docs/roadmap.md", "# Updated\n")
        head = self.repo.commit("docs follow-up")
        outputs, _ = self._run_cli({"EVENT_NAME": "pull_request", "PR_BASE_SHA": self.base, "PR_HEAD_SHA": head})
        self.assertEqual(outputs["docs_only"], "false")

        # Docs-only PR while main advances with code commits after merge base.
        self.repo.checkout("main")
        self.repo.write("crates/runner-core/src/lib.rs", "pub fn x() { let _ = 2; }\n")
        new_main = self.repo.commit("main advances with code")
        self.repo.branch("docs-pr-behind-main", self.base)
        self.repo.write("docs/roadmap.md", "# Docs PR\n")
        docs_head = self.repo.commit("docs only")
        outputs2, _ = self._run_cli({"EVENT_NAME": "pull_request", "PR_BASE_SHA": new_main, "PR_HEAD_SHA": docs_head})
        self.assertEqual(outputs2["docs_only"], "true")

    def test_multi_commit_push(self) -> None:
        # Commit 1 touches code, commit 2 touches docs -> full CI.
        self.repo.write("crates/runner-core/src/lib.rs", "pub fn y() {}\n")
        self.repo.commit("commit 1 code")
        self.repo.write("docs/roadmap.md", "# Commit 2 docs\n")
        after = self.repo.commit("commit 2 docs")
        outputs, _ = self._run_cli({"EVENT_NAME": "push", "PUSH_BEFORE_SHA": self.base, "PUSH_AFTER_SHA": after})
        self.assertEqual(outputs["docs_only"], "false")

        # Multi-commit docs-only push -> docs_only=true.
        self.repo.write("docs/a.md", "a\n")
        self.repo.commit("doc 1")
        self.repo.write("README.md", "# updated\n")
        after_docs = self.repo.commit("doc 2")
        outputs2, _ = self._run_cli({"EVENT_NAME": "push", "PUSH_BEFORE_SHA": after, "PUSH_AFTER_SHA": after_docs})
        self.assertEqual(outputs2["docs_only"], "true")

    def test_version_bump_runs_full_ci(self) -> None:
        self.repo.write("Cargo.toml", '[workspace.package]\nversion = "0.22.2"\n')
        self.repo.write("Cargo.lock", 'version = 4\n# bumped\n')
        bump = self.repo.commit("chore: bump version to 0.22.2")
        outputs, _ = self._run_cli({"EVENT_NAME": "push", "PUSH_BEFORE_SHA": self.base, "PUSH_AFTER_SHA": bump})
        self.assertEqual(outputs["docs_only"], "false")

    def test_missing_base_empty_diff_non_ancestor_and_unknown_event_fail_closed(self) -> None:
        self.repo.write("docs/only.md", "# Only docs\n")
        head = self.repo.commit("docs commit")

        # All-zero before SHA (brand-new branch push).
        out, _ = self._run_cli({"EVENT_NAME": "push", "PUSH_BEFORE_SHA": "0" * 40, "PUSH_AFTER_SHA": head})
        self.assertEqual(out["docs_only"], "false")
        self.assertEqual(out["reason"], "missing-push-before")

        # Unknown / missing base commit SHA.
        out, _ = self._run_cli({"EVENT_NAME": "push", "PUSH_BEFORE_SHA": "deadbeef" * 5, "PUSH_AFTER_SHA": head})
        self.assertEqual(out["docs_only"], "false")
        self.assertEqual(out["reason"], "missing-push-before")

        # Missing PR base commit.
        out, _ = self._run_cli({"EVENT_NAME": "pull_request", "PR_BASE_SHA": "deadbeef" * 5, "PR_HEAD_SHA": head})
        self.assertEqual(out["docs_only"], "false")
        self.assertEqual(out["reason"], "missing-pr-base")

        # Empty diff (empty commit).
        empty = self.repo.commit("empty commit")
        out, _ = self._run_cli({"EVENT_NAME": "push", "PUSH_BEFORE_SHA": head, "PUSH_AFTER_SHA": empty})
        self.assertEqual(out["docs_only"], "false")
        self.assertEqual(out["reason"], "empty-diff")

        # Force-pushed non-ancestor before SHA.
        self.repo.branch("rewritten", self.base)
        self.repo.write("docs/rewritten.md", "# Rewritten\n")
        rewritten = self.repo.commit("rewritten docs")
        out, _ = self._run_cli({"EVENT_NAME": "push", "PUSH_BEFORE_SHA": head, "PUSH_AFTER_SHA": rewritten})
        self.assertEqual(out["docs_only"], "false")
        self.assertEqual(out["reason"], "non-ancestor-push-base")

        # Unsupported event.
        out, _ = self._run_cli({"EVENT_NAME": "workflow_dispatch", "PUSH_BEFORE_SHA": self.base, "PUSH_AFTER_SHA": head})
        self.assertEqual(out["docs_only"], "false")


class WorkflowIntegrityTests(unittest.TestCase):
    def test_summary_gates_truth_table_and_platform_job_predicates(self) -> None:
        jobs = CI_WORKFLOW["jobs"]
        results = ["success", "failure", "cancelled", "skipped"]
        docs_values = ["true", "false", "", "unexpected"]

        # Platform jobs must run iff changes succeeded and docs_only != 'true'.
        for job_id in ("rust", "rust-windows", "rust-linux"):
            job = jobs[job_id]
            self.assertEqual(job["needs"], "changes")
            for changes_res, docs_only in itertools.product(results, docs_values):
                expected_run = changes_res == "success" and docs_only != "true"
                actual_run = _eval_job_if(job["if"], changes_result=changes_res, docs_only=docs_only)
                self.assertEqual(actual_run, expected_run, (job_id, changes_res, docs_only))

        # Required summary jobs accept ONLY verified docs-only skip or full platform success.
        for summary_id, required_name, platform_id in (
            ("rust-macos-summary", "Rust / macOS", "rust"),
            ("rust-windows-summary", "Rust / Windows", "rust-windows"),
        ):
            summary = jobs[summary_id]
            self.assertEqual(summary["name"], required_name)
            self.assertEqual(summary["needs"], ["changes", platform_id])
            self.assertEqual(summary["if"], "always()")
            step = summary["steps"][0]
            for changes_res, docs_only, plat_res in itertools.product(results, docs_values, results):
                env = dict(
                    os.environ,
                    CHANGES_RESULT=changes_res,
                    DOCS_ONLY=docs_only,
                    PLATFORM_RESULT=plat_res,
                )
                proc = subprocess.run(
                    ["bash", "-euo", "pipefail", "-c", step["run"]],
                    env=env,
                    capture_output=True,
                    text=True,
                )
                expected_ok = (
                    (changes_res == "success" and docs_only == "true" and plat_res == "skipped")
                    or (changes_res == "success" and docs_only == "false" and plat_res == "success")
                )
                self.assertEqual(
                    proc.returncode == 0,
                    expected_ok,
                    f"{summary_id}: changes={changes_res} docs_only={docs_only!r} platform={plat_res} stderr={proc.stderr}",
                )

    def test_ci_workflow_triggers_and_windows_cleanup(self) -> None:
        # Workflow stays triggered (no paths-ignore on ci.yaml triggers).
        triggers = CI_WORKFLOW[True]
        self.assertNotIn("paths-ignore", triggers["pull_request"])
        self.assertNotIn("paths-ignore", triggers["push"])
        self.assertEqual(triggers["push"]["branches"], ["main", "release/**"])

        # macOS runs formatting, Clippy, and tests in one macOS job; Windows retains checks + three hash shards.
        mac_job = CI_WORKFLOW["jobs"]["rust"]
        self.assertNotIn("strategy", mac_job)
        mac_steps = mac_job["steps"]
        mac_step_names = [s["name"] for s in mac_steps]
        for required_step in ("Check formatting", "Clippy", "Clippy with updater", "Test", "Check generated CLI reference"):
            self.assertIn(required_step, mac_step_names)
        mac_test = next(s for s in mac_steps if s["name"] == "Test")
        self.assertNotIn("--partition", mac_test["run"])
        mac_rust_cache = next(s for s in mac_steps if s["name"] == "Cache Rust build")
        self.assertEqual(mac_rust_cache["with"]["save-if"], "${{ github.ref == 'refs/heads/main' }}")
        mac_save = next(s for s in mac_steps if s["name"] == "Save prebuilt libghostty-vt")
        self.assertEqual(mac_save["if"], "steps.ghostty-cache.outputs.cache-hit != 'true'")

        win_entries = CI_WORKFLOW["jobs"]["rust-windows"]["strategy"]["matrix"]["include"]
        self.assertEqual(
            win_entries,
            [
                {"label": "checks", "kind": "checks"},
                {"label": "1/3", "kind": "test", "shard": 1},
                {"label": "2/3", "kind": "test", "shard": 2},
                {"label": "3/3", "kind": "test", "shard": 3},
            ],
        )
        win_steps = CI_WORKFLOW["jobs"]["rust-windows"]["steps"]
        win_test = next(s for s in win_steps if s["name"] == "Test")
        self.assertIn("--partition hash:${{ matrix.shard }}/3", win_test["run"])
        self.assertEqual(win_test["env"], {"TMP": "${{ runner.temp }}", "TEMP": "${{ runner.temp }}"})

        # Windows no longer invokes cargo nextest -p ghostty-vt-sys separately,
        # while keeping manifest/icon, CLI reference, and cache save on shard 1.
        step_names = [s["name"] for s in win_steps]
        self.assertNotIn("Build and test ghostty-vt-sys", step_names)
        self.assertIn("Configure libclang", step_names)
        for name in (
            "Report ghostty-vt-sys static archive",
            "Verify Runner manifest and icon",
            "Check generated CLI reference",
        ):
            step = next(s for s in win_steps if s["name"] == name)
            self.assertEqual(step["if"], "matrix.shard == 1", name)
        win_save = next(s for s in win_steps if s["name"] == "Save prebuilt libghostty-vt")
        self.assertEqual(win_save["if"], "steps.ghostty-cache.outputs.cache-hit != 'true' && matrix.shard == 1")
        win_timings = next(s for s in win_steps if s["name"] == "Upload build timings")
        self.assertEqual(win_timings["with"]["name"], "cargo-timings-windows-${{ matrix.shard }}")
        win_rust_cache = next(s for s in win_steps if s["name"] == "Cache Rust build")
        self.assertEqual(
            win_rust_cache["with"]["save-if"],
            "${{ github.ref == 'refs/heads/main' && (matrix.kind == 'checks' || matrix.shard == 1) }}",
        )

        # Linux retains both x86_64 and aarch64 full suites.
        linux_arches = [m["arch"] for m in CI_WORKFLOW["jobs"]["rust-linux"]["strategy"]["matrix"]["include"]]
        self.assertEqual(linux_arches, ["x86_64", "aarch64"])

    def test_only_macos_tests_disable_workspace_line_tables(self) -> None:
        jobs = CI_WORKFLOW["jobs"]
        mac_test = next(step for step in jobs["rust"]["steps"] if step["name"] == "Test")
        self.assertNotIn("if", mac_test)
        self.assertCountEqual(
            re.findall(r"--config profile\.ci\.package\.([\w-]+)\.debug=0\b", mac_test["run"]),
            ["runner-app", "runner-daemon", "runner-core", "runner-terminal", "runner-cli", "ghostty-vt-sys"],
        )
        for job in jobs.values():
            for step in job["steps"]:
                if step is not mac_test:
                    self.assertNotIn(".debug=0", step.get("run", ""), step["name"])

    def test_cache_trust_and_bash_syntax_across_all_workflows(self) -> None:
        for filename, wf in (
            ("ci.yaml", CI_WORKFLOW),
            ("ci-retry.yml", CI_RETRY_WORKFLOW),
            ("nightly.yml", NIGHTLY_WORKFLOW),
            ("nightly-retry.yml", NIGHTLY_RETRY_WORKFLOW),
            ("release.yml", RELEASE_WORKFLOW),
        ):
            for job_id, job in wf["jobs"].items():
                default_shell = job.get("defaults", {}).get("run", {}).get("shell", "bash")
                runs_on = str(job.get("runs-on", ""))
                if runs_on.startswith("windows") and "defaults" not in job:
                    default_shell = "pwsh"

                restore_steps = [
                    s for s in job["steps"] if s.get("uses", "").startswith("actions/cache/restore@")
                ]
                save_steps = [
                    s for s in job["steps"] if s.get("uses", "").startswith("actions/cache/save@")
                ]

                # Exact cache key only (no restore-keys fallback).
                for step in restore_steps:
                    self.assertNotIn("restore-keys", step.get("with", {}), (filename, job_id))

                # Any job that restores prebuilt Ghostty must verify archive integrity before skipping Zig.
                if restore_steps:
                    verify_steps = [s for s in job["steps"] if s.get("id") == "ghostty-verify"]
                    self.assertEqual(len(verify_steps), 1, (filename, job_id))
                    for step in job["steps"]:
                        if step.get("name") in (
                            "Install Zig",
                            "Cache libghostty-vt Zig deps",
                            "Fetch libghostty-vt Zig deps",
                        ):
                            self.assertEqual(
                                step.get("if"),
                                "steps.ghostty-verify.outputs.usable != 'true'",
                                (filename, job_id, step["name"]),
                            )

                # macOS release/nightly jobs must read deployment target from script/bundle-mac, not hardcode it.
                if filename in ("nightly.yml", "release.yml") and job_id == "build-macos":
                    key_step = next(s for s in job["steps"] if s.get("id") == "ghostty-key")
                    verify_step = next(s for s in job["steps"] if s.get("id") == "ghostty-verify")
                    self.assertIn("--from-bundle-mac", key_step["run"])
                    self.assertIn("--from-bundle-mac", verify_step["run"])
                    self.assertNotIn("--deployment-target", key_step["run"])

                # release.yml must never save caches (tags are read-only consumers of main).
                if filename == "release.yml":
                    self.assertEqual(save_steps, [], (filename, job_id))

                # Bash syntax check on all bash steps.
                for step in job["steps"]:
                    if "run" not in step:
                        continue
                    shell = step.get("shell", default_shell)
                    if shell == "bash":
                        script = re.sub(r"\$\{\{.*?\}\}", "fixture", step["run"])
                        res = subprocess.run(["bash", "-n", "-c", script], capture_output=True, text=True)
                        self.assertEqual(res.returncode, 0, f"{filename}:{job_id}:{step['name']}: {res.stderr}")

        # release.yml keeps exact-commit CI gate.
        publish_steps = RELEASE_WORKFLOW["jobs"]["publish"]["steps"]
        ci_gate = next(s for s in publish_steps if s["name"] == "Require CI green for this commit")
        self.assertIn('gh run list --commit "$GITHUB_SHA" --workflow ci.yaml', ci_gate["run"])
        self.assertIn('gh run watch "$ci_run_id" --exit-status', ci_gate["run"])

    def test_ci_allocation_retry_workflow_guards_and_execution(self) -> None:
        triggers = CI_RETRY_WORKFLOW[True]["workflow_run"]
        self.assertEqual(triggers["workflows"], ["CI"])
        self.assertEqual(triggers["types"], ["completed"])
        self.assertNotIn("branches", triggers)
        self.assertEqual(
            CI_RETRY_WORKFLOW["permissions"],
            {"actions": "write", "checks": "read", "pull-requests": "read"},
        )
        job = CI_RETRY_WORKFLOW["jobs"]["retry"]
        self.assertEqual(job["runs-on"], "ubuntu-latest")
        self.assertIn("github.event.workflow_run.path == '.github/workflows/ci.yaml'", job["if"])
        self.assertIn("github.event.workflow_run.run_attempt <= 3", job["if"])
        self.assertFalse(any(s.get("uses", "").startswith("actions/checkout@") for s in job["steps"]))
        [step] = job["steps"]
        # Untrusted webhook fields must pass via env, never interpolated into bash.
        self.assertNotIn("${{", step["run"])

        mock = r'''
gh() {
  if [[ "$1" == api && "$2" == --method && "$3" == POST ]]; then
    printf 'POST %s\n' "$4" >> "$CALLS"
    return 0
  fi
  if [[ "$1" == api && "$2" == repos/test/runner/actions/runs/500/attempts/1/jobs?per_page=100 ]]; then
    jq -r '.jobs' <<< "$JOBS_JSON"
    return 0
  fi
  if [[ "$1" == api && "$2" == repos/test/runner/check-runs/*/annotations ]]; then
    local job_id="${2#repos/test/runner/check-runs/}"
    job_id="${job_id%/annotations}"
    jq --arg id "$job_id" '.[$id] // []' <<< "$ANNOTATIONS_JSON"
    return 0
  fi
  if [[ "$1" == api && "$2" == -X && "$3" == GET && "$4" == repos/test/runner/actions/workflows/ci.yaml/runs ]]; then
    if [[ "$*" == *--jq* ]]; then
      jq -r '(.workflow_runs[0] // {}) | [.id, .run_attempt, .conclusion] | join("/")' <<< "$RUNS_JSON"
    else
      printf '%s\n' "$RUNS_JSON"
    fi
    return 0
  fi
  if [[ "$1" == api && "$2" == -X && "$3" == GET && "$4" == repos/test/runner/pulls ]]; then
    printf '%s\n' "$PULLS_JSON"
    return 0
  fi
  echo "unexpected gh call: $*" >&2
  return 90
}
'''

        alloc_err = [{"annotation_level": "failure", "message": "The job was not acquired by Runner of type hosted even after multiple attempts"}]
        cancel_only = [{"annotation_level": "notice", "message": "Canceled by user"}]

        def run_case(
            *,
            event: str,
            jobs: list[dict[str, object]],
            annotations: dict[str, list[dict[str, str]]],
            runs_list: list[dict[str, object]],
            pulls_list: list[dict[str, object]] | None = None,
            head_branch: str = "main",
            head_sha: str = "deadbeef",
            head_repo: str = "test/runner",
            head_owner: str = "test",
        ) -> list[str]:
            with tempfile.TemporaryDirectory(prefix="runner-ci-retry-") as tmp:
                calls_file = Path(tmp) / "calls"
                env = dict(
                    os.environ,
                    GITHUB_REPOSITORY="test/runner",
                    RUN_ID="500",
                    ATTEMPT="1",
                    EVENT=event,
                    HEAD_BRANCH=head_branch,
                    HEAD_SHA=head_sha,
                    HEAD_REPO=head_repo,
                    HEAD_OWNER=head_owner,
                    CALLS=str(calls_file),
                    JOBS_JSON=json.dumps({"jobs": jobs}),
                    ANNOTATIONS_JSON=json.dumps(annotations),
                    RUNS_JSON=json.dumps({"workflow_runs": runs_list}),
                    PULLS_JSON=json.dumps(pulls_list or []),
                )
                res = subprocess.run(
                    ["bash", "-euo", "pipefail", "-c", mock + step["run"]],
                    env=env,
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                return calls_file.read_text(encoding="utf-8").splitlines() if calls_file.exists() else []

        ok_step = [{"name": "Run", "conclusion": "success"}]
        base_ok = [
            {"id": 10, "name": "Detect changes", "conclusion": "success", "runner_id": 1, "steps": ok_step},
            {"id": 12, "name": "Rust / Windows (checks)", "conclusion": "success", "runner_id": 2, "steps": ok_step},
            {"id": 13, "name": "Rust / Windows", "conclusion": "success", "runner_id": 3, "steps": ok_step},
            {"id": 14, "name": "Rust / Linux (x86_64)", "conclusion": "success", "runner_id": 4, "steps": ok_step},
        ]
        mac_missed = [
            {"id": 11, "name": "Rust / macOS (checks & test)", "conclusion": "cancelled", "runner_id": 0, "steps": []},
            {"id": 15, "name": "Rust / macOS", "conclusion": "failure", "runner_id": 5, "steps": ok_step},
        ]
        latest_run = [{"id": 500, "run_attempt": 1, "conclusion": "failure", "head_repository": {"full_name": "test/runner"}}]

        # 1. Single macOS acquisition failure on main push -> retries single job.
        self.assertEqual(
            run_case(event="push", jobs=base_ok + mac_missed, annotations={"11": alloc_err}, runs_list=latest_run),
            ["POST repos/test/runner/actions/jobs/11/rerun"],
        )

        # 2. Superseded push on main -> no retry.
        self.assertEqual(
            run_case(
                event="push",
                jobs=base_ok + mac_missed,
                annotations={"11": alloc_err},
                runs_list=[{"id": 501, "run_attempt": 1, "conclusion": "success"}],
            ),
            [],
        )

        # 3. Open fork PR matching SHA and latest run -> retries single job.
        fork_runs = [{"id": 500, "run_attempt": 1, "conclusion": "failure", "head_repository": {"full_name": "contrib/runner"}}]
        self.assertEqual(
            run_case(
                event="pull_request",
                jobs=base_ok + mac_missed,
                annotations={"11": alloc_err},
                runs_list=fork_runs,
                pulls_list=[{"head": {"sha": "abc123"}}],
                head_branch="feat/test",
                head_sha="abc123",
                head_repo="contrib/runner",
                head_owner="contrib",
            ),
            ["POST repos/test/runner/actions/jobs/11/rerun"],
        )

        # 4. Closed PR or PR with newer commit SHA -> no retry.
        self.assertEqual(
            run_case(
                event="pull_request",
                jobs=base_ok + mac_missed,
                annotations={"11": alloc_err},
                runs_list=fork_runs,
                pulls_list=[{"head": {"sha": "newer999"}}],
                head_branch="feat/test",
                head_sha="abc123",
                head_repo="contrib/runner",
                head_owner="contrib",
            ),
            [],
        )

        # 5. Multiple jobs missed acquisition (macOS + Windows shard) -> rerun-failed-jobs.
        both_missed = [
            {"id": 10, "name": "Detect changes", "conclusion": "success", "runner_id": 1, "steps": ok_step},
            {"id": 11, "name": "Rust / macOS (checks & test)", "conclusion": "cancelled", "runner_id": 0, "steps": []},
            {"id": 15, "name": "Rust / macOS", "conclusion": "failure", "runner_id": 5, "steps": ok_step},
            {"id": 12, "name": "Rust / Windows (2/3)", "conclusion": "cancelled", "runner_id": 0, "steps": []},
            {"id": 13, "name": "Rust / Windows", "conclusion": "failure", "runner_id": 3, "steps": ok_step},
            {"id": 14, "name": "Rust / Linux (x86_64)", "conclusion": "success", "runner_id": 4, "steps": ok_step},
        ]
        self.assertEqual(
            run_case(
                event="push",
                jobs=both_missed,
                annotations={"11": alloc_err, "12": alloc_err},
                runs_list=latest_run,
            ),
            ["POST repos/test/runner/actions/runs/500/rerun-failed-jobs"],
        )

        # 6. Real Linux failure alongside macOS acquisition miss -> no retry.
        real_fail = [
            *base_ok[:-1],
            {"id": 14, "name": "Rust / Linux (x86_64)", "conclusion": "failure", "runner_id": 4, "steps": ok_step},
            *mac_missed,
        ]
        self.assertEqual(
            run_case(event="push", jobs=real_fail, annotations={"11": alloc_err}, runs_list=latest_run),
            [],
        )

        # 7. Unexplained summary failure (Rust / Windows failed while only macOS missed) -> no retry.
        unexplained_summary = [
            {"id": 10, "name": "Detect changes", "conclusion": "success", "runner_id": 1, "steps": ok_step},
            {"id": 12, "name": "Rust / Windows (checks)", "conclusion": "success", "runner_id": 2, "steps": ok_step},
            {"id": 13, "name": "Rust / Windows", "conclusion": "failure", "runner_id": 3, "steps": ok_step},
            *mac_missed,
        ]
        self.assertEqual(
            run_case(event="push", jobs=unexplained_summary, annotations={"11": alloc_err}, runs_list=latest_run),
            [],
        )

        # 8. Cancelled without hosted-runner allocation error -> no retry.
        self.assertEqual(
            run_case(event="push", jobs=base_ok + mac_missed, annotations={"11": cancel_only}, runs_list=latest_run),
            [],
        )


class GhosttyCacheKeyTests(unittest.TestCase):
    def test_distinguishes_macos_arm64_and_x64_on_same_host(self) -> None:
        arm = CACHE_KEY.compute_cache_identity(
            ROOT, rust_target="aarch64-apple-darwin", zig_version="0.17.0"
        )
        x64 = CACHE_KEY.compute_cache_identity(
            ROOT, rust_target="x86_64-apple-darwin", zig_version="0.17.0"
        )
        self.assertNotEqual(arm["key"], x64["key"])
        self.assertNotEqual(arm["toolchain_hash"], x64["toolchain_hash"])
        self.assertEqual(arm["zig_target"], "aarch64-macos.12.0")
        self.assertEqual(x64["zig_target"], "x86_64-macos.12.0")
        self.assertIn("aarch64-apple-darwin", arm["key"])
        self.assertIn("x86_64-apple-darwin", x64["key"])

    def test_bundle_mac_and_build_rs_deployment_targets_agree_and_track_changes(self) -> None:
        self.assertEqual(
            CACHE_KEY.read_bundle_mac_deployment_target(ROOT),
            CACHE_KEY.read_build_rs_deployment_target(ROOT),
        )
        ci_id = CACHE_KEY.compute_cache_identity(
            ROOT, rust_target="aarch64-apple-darwin", zig_version="0.17.0"
        )
        bundle_id = CACHE_KEY.compute_cache_identity(
            ROOT, rust_target="aarch64-apple-darwin", zig_version="0.17.0", from_bundle_mac=True
        )
        self.assertEqual(ci_id["key"], bundle_id["key"])

        with tempfile.TemporaryDirectory(prefix="runner-bundle-mac-ver-") as tmp:
            fake = Path(tmp)
            (fake / "script").mkdir()
            (fake / "script/bundle-mac").write_text(
                '#!/usr/bin/env bash\nMINIMUM_SYSTEM_VERSION="14.0"\n', encoding="utf-8"
            )
            self.assertEqual(CACHE_KEY.read_bundle_mac_deployment_target(fake), "14.0")

    def test_verify_prebuilt_detects_missing_empty_stale_and_corrupted_archives(self) -> None:
        with tempfile.TemporaryDirectory(prefix="runner-verify-prebuilt-") as tmp:
            prebuilt = Path(tmp) / "prebuilt"
            key = "libghostty-vt-static-v1-aarch64-apple-darwin-0123456789abcdef0123456789abcdef"
            zig_target = "aarch64-macos.12.0"
            slot = prebuilt / zig_target
            slot.mkdir(parents=True)
            archive = slot / "libghostty-vt.a"
            meta = slot / "metadata.txt"

            # Missing files -> unusable.
            usable, reason = CACHE_KEY.verify_prebuilt_dir(
                prebuilt, rust_target="aarch64-apple-darwin", zig_target=zig_target, expected_key=key
            )
            self.assertFalse(usable)
            self.assertTrue(reason.startswith("missing-"))

            # Valid archive + matching SHA-256 metadata (LF bytes) -> usable.
            archive.write_bytes(b"!<arch>\nvalid-static-archive-bytes\n")
            sha = CACHE_KEY.sha256_file(archive)
            valid_meta = CACHE_KEY.format_prebuilt_metadata(
                key=key,
                rust_target="aarch64-apple-darwin",
                zig_target=zig_target,
                archive_name="libghostty-vt.a",
                archive_sha256=sha,
            ).encode("utf-8")
            meta.write_bytes(valid_meta)
            usable, reason = CACHE_KEY.verify_prebuilt_dir(
                prebuilt, rust_target="aarch64-apple-darwin", zig_target=zig_target, expected_key=key
            )
            self.assertTrue(usable, reason)

            # CRLF-converted metadata must be rejected to match build.rs exact byte comparison.
            meta.write_bytes(valid_meta.replace(b"\n", b"\r\n"))
            usable, reason = CACHE_KEY.verify_prebuilt_dir(
                prebuilt, rust_target="aarch64-apple-darwin", zig_target=zig_target, expected_key=key
            )
            self.assertFalse(usable)
            self.assertEqual(reason, "metadata-or-digest-mismatch")
            meta.write_bytes(valid_meta)

            # Non-empty archive with tampered byte -> unusable!
            archive.write_bytes(b"!<arch>\nCORRUPT-static-archive-bytes\n")
            usable, reason = CACHE_KEY.verify_prebuilt_dir(
                prebuilt, rust_target="aarch64-apple-darwin", zig_target=zig_target, expected_key=key
            )
            self.assertFalse(usable)
            self.assertEqual(reason, "metadata-or-digest-mismatch")

            # Restore valid bytes, then check stale key -> unusable!
            archive.write_bytes(b"!<arch>\nvalid-static-archive-bytes\n")
            usable, reason = CACHE_KEY.verify_prebuilt_dir(
                prebuilt,
                rust_target="aarch64-apple-darwin",
                zig_target=zig_target,
                expected_key=key + "-stale",
            )
            self.assertFalse(usable)
            self.assertEqual(reason, "metadata-or-digest-mismatch")

            # Empty archive -> unusable!
            archive.write_bytes(b"")
            usable, reason = CACHE_KEY.verify_prebuilt_dir(
                prebuilt, rust_target="aarch64-apple-darwin", zig_target=zig_target, expected_key=key
            )
            self.assertFalse(usable)
            self.assertTrue(reason.startswith("empty-archive:"))

            # CLI --verify-prebuilt must exit 0 with usable=false so Zig setup runs instead of stranding!
            out_file = Path(tmp) / "gh_out.txt"
            res = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "script/ghostty-vt-cache-key.py"),
                    "--verify-prebuilt",
                    str(prebuilt),
                    "--target",
                    "aarch64-apple-darwin",
                    "--expected-key",
                    key,
                    "--github-output",
                ],
                env=dict(os.environ, GITHUB_OUTPUT=str(out_file)),
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("usable=false\n", out_file.read_text(encoding="utf-8"))

    def test_deployment_target_and_sdk_invalidate_key(self) -> None:
        base = CACHE_KEY.compute_cache_identity(
            ROOT,
            rust_target="aarch64-apple-darwin",
            zig_version="0.17.0",
            deployment_target="12.0",
            toolchain_metadata={
                "schema": "v1",
                "rust_target": "aarch64-apple-darwin",
                "zig_target": "aarch64-macos.12.0",
                "zig_version": "0.17.0",
                "macos_deployment_target": "12.0",
                "macos_sdk_build": "25C58",
            },
        )
        dep14 = CACHE_KEY.compute_cache_identity(
            ROOT,
            rust_target="aarch64-apple-darwin",
            zig_version="0.17.0",
            deployment_target="14.0",
            toolchain_metadata={
                "schema": "v1",
                "rust_target": "aarch64-apple-darwin",
                "zig_target": "aarch64-macos.14.0",
                "zig_version": "0.17.0",
                "macos_deployment_target": "14.0",
                "macos_sdk_build": "25C58",
            },
        )
        sdk2 = CACHE_KEY.compute_cache_identity(
            ROOT,
            rust_target="aarch64-apple-darwin",
            zig_version="0.17.0",
            deployment_target="12.0",
            toolchain_metadata={
                "schema": "v1",
                "rust_target": "aarch64-apple-darwin",
                "zig_target": "aarch64-macos.12.0",
                "zig_version": "0.17.0",
                "macos_deployment_target": "12.0",
                "macos_sdk_build": "25D99",
            },
        )
        self.assertNotEqual(base["key"], dep14["key"])
        self.assertNotEqual(base["key"], sdk2["key"])

    def test_zig_version_mismatch_is_rejected(self) -> None:
        with self.assertRaises(ValueError):
            CACHE_KEY.compute_cache_identity(
                ROOT, rust_target="aarch64-apple-darwin", zig_version="0.18.0"
            )

    def test_source_or_build_script_change_invalidates_key(self) -> None:
        with tempfile.TemporaryDirectory(prefix="runner-ghostty-key-") as tmp:
            fake = Path(tmp)
            (fake / "vendor/libghostty-vt/src").mkdir(parents=True)
            (fake / "crates/ghostty-vt-sys").mkdir(parents=True)
            (fake / "vendor/libghostty-vt.vendor.json").write_text(
                json.dumps({"zig_version": "0.17.0", "version": "1.0.2"}), encoding="utf-8"
            )
            (fake / "crates/ghostty-vt-sys/build.rs").write_text(
                'const DEFAULT_MACOS_DEPLOYMENT_TARGET: &str = "12.0";\nfn main() {}\n',
                encoding="utf-8",
            )
            (fake / "crates/ghostty-vt-sys/Cargo.toml").write_text('[package]\nname="ghostty-vt-sys"\n', encoding="utf-8")
            (fake / "vendor/libghostty-vt/src/a.zig").write_text("const x = 1;\n", encoding="utf-8")

            tc = {"schema": "v1", "rust_target": "x86_64-unknown-linux-gnu", "zig_version": "0.17.0"}
            k1 = CACHE_KEY.compute_cache_identity(fake, rust_target="x86_64-unknown-linux-gnu", zig_version="0.17.0", toolchain_metadata=tc)["key"]

            # Change vendored source.
            (fake / "vendor/libghostty-vt/src/a.zig").write_text("const x = 2;\n", encoding="utf-8")
            k2 = CACHE_KEY.compute_cache_identity(fake, rust_target="x86_64-unknown-linux-gnu", zig_version="0.17.0", toolchain_metadata=tc)["key"]
            self.assertNotEqual(k1, k2)

            # Change build.rs.
            (fake / "crates/ghostty-vt-sys/build.rs").write_text("fn main() { /* v2 */ }\n", encoding="utf-8")
            k3 = CACHE_KEY.compute_cache_identity(fake, rust_target="x86_64-unknown-linux-gnu", zig_version="0.17.0", toolchain_metadata=tc)["key"]
            self.assertNotEqual(k2, k3)

            # Change vendor metadata.
            (fake / "vendor/libghostty-vt.vendor.json").write_text(
                json.dumps({"zig_version": "0.17.0", "version": "1.0.3"}), encoding="utf-8"
            )
            k4 = CACHE_KEY.compute_cache_identity(fake, rust_target="x86_64-unknown-linux-gnu", zig_version="0.17.0", toolchain_metadata=tc)["key"]
            self.assertNotEqual(k3, k4)

    def test_windows_libc_file_change_invalidates_key(self) -> None:
        with tempfile.TemporaryDirectory(prefix="runner-win-libc-") as tmp:
            libc = Path(tmp) / "libc.txt"
            libc.write_text("include_dir=a\n", encoding="utf-8")
            m1 = CACHE_KEY.probe_toolchain_metadata(
                "x86_64-pc-windows-msvc",
                zig_version="0.17.0",
                env={"LIBGHOSTTY_VT_WINDOWS_LIBC": str(libc)},
            )
            libc.write_text("include_dir=b\n", encoding="utf-8")
            m2 = CACHE_KEY.probe_toolchain_metadata(
                "x86_64-pc-windows-msvc",
                zig_version="0.17.0",
                env={"LIBGHOSTTY_VT_WINDOWS_LIBC": str(libc)},
            )
            m_default = CACHE_KEY.probe_toolchain_metadata(
                "x86_64-pc-windows-msvc",
                zig_version="0.17.0",
                env={},
            )
            self.assertNotEqual(m1["windows_libc_sha256"], m2["windows_libc_sha256"])
            self.assertEqual(m_default["windows_libc_sha256"], "default")
            # VS IDE shell patch version must not split identical MSVC/SDK caches across rolling runner images.
            self.assertNotIn("vs_install_version", m_default)
            self.assertIn("msvc_versions", m_default)
            self.assertIn("windows_sdks", m_default)


if __name__ == "__main__":
    unittest.main()
