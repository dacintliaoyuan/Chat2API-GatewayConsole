"""汇总只接受确定的结果，清理只给出经过交付核实的候选。"""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from scripts import check_agent_work as work


class AgentReport(unittest.TestCase):
    def setUp(self):
        space = tempfile.TemporaryDirectory()
        self.addCleanup(space.cleanup)
        self.folder = Path(space.name).resolve()
        self.root = self.folder / "repo"
        self.tree = self.folder / "ticket one"
        self.root.mkdir()
        self.git("init", "-q", "-b", "main")
        (self.root / ".gitignore").write_text("tmp/\n", encoding="utf-8")
        self.git("add", ".")
        self.git("commit", "-qm", "base")
        self.git("branch", "codex/int")
        self.git("worktree", "add", "-qb", "codex/unit", str(self.tree))
        self.plan = self.folder / "plan.json"
        self.data = {
            "lead": "负责人", "integration": "codex/int", "reserved": ["web"], "execution": "single",
            "tasks": [{"ticket": "test", "owner": "负责人", "base": self.git("rev-parse", "HEAD"),
                       "paths": ["test.txt"], "branch": "codex/unit", "worktree": str(self.tree)}],
        }
        self.log = self.folder / "private.log"

    def git(self, *args, cwd=None):
        return subprocess.check_output(
            ["git", "-C", str(cwd or self.root), "-c", "user.name=Fixture", "-c",
             "user.email=test@example.invalid", "-c", "commit.gpgsign=false",
             "-c", f"core.hooksPath={self.folder / 'no-hooks'}", *args],
            env=work.git_env(), encoding="utf-8",
        ).strip()

    def invoke(self, *args, success=True):
        self.plan.write_text(json.dumps(self.data), encoding="utf-8")
        cmd = [sys.executable, "-B", "-X", "utf8", work.__file__, *args]
        proc = subprocess.run(cmd, cwd=self.root, encoding="utf-8", capture_output=True, env=work.git_env())
        if success:
            self.assertEqual(proc.returncode, 0, proc.stderr)
            return json.loads(proc.stdout)
        self.assertNotEqual(proc.returncode, 0)
        return proc.stderr

    def ticket(self, *args):
        report = self.invoke("summary", "--plan", str(self.plan), *args)
        self.assertEqual(len(report["worktrees"]), 2)
        return next(item for item in report["worktrees"] if item["branch"] == "codex/unit")

    def land(self, name="test.txt"):
        (self.tree / name).write_bytes(b"new")
        self.git("add", name, cwd=self.tree)
        self.git("commit", "-qm", "next", cwd=self.tree)
        self.git("branch", "-f", "codex/int", "codex/unit")
        return self.git("rev-parse", "codex/unit")

    def test_single_does_not_masquerade_as_a_model_probe(self):
        plan = ("--plan", str(self.plan))
        result = self.invoke("preflight", *plan)
        self.assertEqual(result["execution"], "single")
        self.assertNotIn("served", result)
        sha = self.land()
        for stage in ("delivery", "landed"):
            self.assertEqual(self.invoke(stage, *plan, "--ticket", "test", "--sha", sha)["files"], ["test.txt"])
        del self.data["execution"]
        self.invoke("landed", *plan, "--ticket", "test", "--sha", sha, success=False)
        self.data["execution"] = "typo"
        self.invoke("summary", *plan, success=False)

    def test_only_clean_verified_landed_ticket_is_a_cleanup_candidate(self):
        self.assertFalse(self.ticket()["cleanup"])
        sha = self.land()
        row = self.ticket()
        self.assertTrue(row["cleanup"])
        self.assertEqual(row["delivery"], "landed")
        self.assertEqual(row["head"], sha)
        self.git("worktree", "lock", str(self.tree))
        self.assertFalse(self.ticket()["cleanup"])
        self.git("worktree", "unlock", str(self.tree))
        (self.tree / "tmp").mkdir()
        (self.tree / "tmp" / "saved").write_bytes(b"save")
        self.assertFalse(self.ticket()["cleanup"])
        (self.tree / "extra").write_bytes(b"user")
        row = self.ticket()
        self.assertTrue(row["dirty"])
        self.assertFalse(row["cleanup"])
        self.assertTrue((self.tree / "extra").exists())

    def test_unmerged_and_wrong_scope_are_distinct(self):
        self.land()
        self.git("branch", "-f", "codex/int", "main")
        row = self.ticket()
        self.assertEqual(row["delivery"], "ready")
        self.assertFalse(row["cleanup"])
        self.land("out.txt")
        row = self.ticket()
        self.assertEqual(row["delivery"], "invalid")
        self.assertFalse(row["cleanup"])
        self.data["tasks"][0]["worktree"] = str(self.root)
        self.assertFalse(self.ticket()["cleanup"])

    def test_log_totals_keep_failures_and_do_not_copy_the_input(self):
        self.log.write_text(
            "test result: ok. 5 passed; 0 failed; 2 ignored; 0 measured; 3 filtered out\n"
            "Ran 5 tests in 0.120s\n\nOK (skipped=1)\n"
            "FAIL: test_secret (tests.module.Foo.test_secret) TOKEN=DO-NOT-COPY\n"
            "Ran 4 tests in 0.3s\n\nFAILED (failures=1, errors=1, skipped=1)\n"
            "thread 'tests::delayed' (2914) panicked at src/lib.rs:12:4:\n"
            "Bearer DO-NOT-COPY\n"
            "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n",
            encoding="utf-8",
        )
        data = self.invoke("summary", "--log", str(self.log), "--save", "batch")
        log = data["logs"][0]
        self.assertEqual((log["passed"], log["failed"], log["ignored"]), (11, 3, 4))
        self.assertEqual(log["status"], "failed")
        self.assertIn("test_secret", str(log["errors"]))
        self.assertIn("src/lib.rs:12", str(log["errors"]))
        saved = (self.root / "tmp/agent-work/batch.json").read_text(encoding="utf-8")
        self.assertNotIn("DO-NOT-COPY", saved + str(data))
        self.assertNotIn("private.log", saved)
        self.assertNotIn(self.folder.name, saved)
        self.assertEqual(json.loads(saved)["logs"][0]["failed"], 3)
        self.assertFalse(any(row["cleanup"] for row in data["worktrees"]))

    def test_exit_missing_failed_or_incomplete_never_claims_success(self):
        good = "Ran 2 tests in 0.1s\n\nOK\n"
        exit_file = self.log.with_suffix(".log.exit")
        for body, code, expected in (("", "0", "unknown"), (good, None, "unconfirmed"),
                                     (good, "1", "failed"), (good, "0", "passed"),
                                     (good + "Ran 3 tests in 0.1s\n", "0", "unknown"),
                                     (good + "error[E0502]: private\n", "1", "failed")):
            with self.subTest(code=code, text=body[-12:]):
                self.log.write_text(body, encoding="utf-8")
                if code is None:
                    exit_file.unlink(missing_ok=True)
                else:
                    exit_file.write_text(code, encoding="utf-8")
                self.assertEqual(self.invoke("summary", "--log", str(self.log))["logs"][0]["status"], expected)

    def test_no_directory_escape_or_clobber(self):
        for name in ("../outside", "x/y", r"x\y", ".git", "CON", "a:b"):
            self.invoke("summary", "--save", name, success=False)
        self.invoke("summary", "--save", "a")
        self.invoke("summary", "--save", "a", success=False)
        self.assertFalse((self.root / "tmp/outside.json").exists())

    def test_partially_executed_cargo_test_and_failed_exit_are_not_green(self):
        partial = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\nrunning 2 tests\n"
        self.log.write_text(partial, encoding="utf-16")
        self.log.with_suffix(".log.exit").write_text("0", encoding="utf-16")
        result = self.invoke("summary", "--log", str(self.log))["logs"][0]
        self.assertEqual(result["status"], "unknown")
        self.assertEqual(result["passed"], 3)

    def test_untracked_files_and_linked_progress_folder_are_not_erased(self):
        self.land()
        path = self.root / "tmp"
        path.mkdir()
        elsewhere = self.folder / "user"
        elsewhere.mkdir()
        try:
            (path / "agent-work").symlink_to(elsewhere, target_is_directory=True)
        except OSError as exc:
            self.skipTest(f"本机没有创建目录符号链接的权限 {exc.errno}")
        self.invoke("summary", "--save", "test", success=False)
        self.assertEqual(list(elsewhere.iterdir()), [])

    def test_single_mode_rejects_mixed_pilot_or_different_executor(self):
        self.data["model"] = "unconfirmed"
        self.invoke("preflight", "--plan", str(self.plan), success=False)
        del self.data["model"]
        self.data["tasks"][0]["owner"] = "worker"
        self.invoke("preflight", "--plan", str(self.plan), success=False)

    def test_unfinished_git_operations_never_appear_safe_to_remove(self):
        self.land()
        merge_head = self.git("rev-parse", "--path-format=absolute", "--git-path", "MERGE_HEAD", cwd=self.tree)
        Path(merge_head).write_text(self.data["tasks"][0]["base"] + "\n", encoding="utf-8")
        self.assertFalse(self.ticket()["cleanup"])
