"""用独立临时 Git 仓库核验同步集成分支后的票据交付与集成判断。"""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from scripts import check_agent_work as work


class SyncedDeliveryChecks(unittest.TestCase):
    def git(self, *args):
        return subprocess.check_output(
            ["git", "-C", str(self.root), "-c", "user.name=Fixture",
             "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false",
             "-c", f"core.hooksPath={self.root / 'no-hooks'}", *args],
            encoding="utf-8",
        ).strip()

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.git("init", "-q", "-b", "codex/ticket")
        self.write("tests/a.txt", "base\n")
        self.write("tests/lines.txt", "l1\nl2\nl3\nl4\nl5\n")
        self.write("integration/note.txt", "base\n")
        self.write("outside.txt", "base\n")
        self.git("add", ".")
        self.git("commit", "-qm", "起点")
        self.base = self.git("rev-parse", "HEAD")
        self.git("branch", "codex/current-integration", self.base)

    def git_run(self, *args):
        return subprocess.run(
            ["git", "-C", str(self.root), "-c", "user.name=Fixture",
             "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false",
             "-c", f"core.hooksPath={self.root / 'no-hooks'}", *args],
            capture_output=True, encoding="utf-8",
        )

    def write(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")

    def commit_file(self, path, text, message="改动"):
        self.write(path, text)
        self.git("add", "--", path)
        self.git("commit", "-qm", message)
        return self.git("rev-parse", "HEAD")

    def switch(self, branch):
        self.git("checkout", "-q", branch)

    def merge(self, branch, message="同步集成分支"):
        self.git("merge", "--no-ff", "--no-edit", "-m", message, branch)
        return self.git("rev-parse", "HEAD")

    def reset_ticket(self, sha):
        self.switch("codex/current-integration")
        self.git("branch", "-f", "codex/ticket", sha)
        self.switch("codex/ticket")

    def commit_tree(self, tree, parents, message="合并"):
        args = ["commit-tree", tree]
        for parent in parents:
            args.extend(["-p", parent])
        return self.git(*args, "-m", message)

    def task(self, paths=None):
        return {"ticket": "T1", "owner": "worker", "worktree": str(self.root),
                "branch": "codex/ticket", "base": self.base, "paths": paths or ["tests"]}

    def plan(self, base=None, pilot_head=None):
        return {
            "lead": "主对话",
            "integration": "codex/current-integration",
            "reserved": ["web"],
            "model": "provider/model",
            "pilot": {"requested": "provider/model", "served": "model", "status": 200,
                      "tool": {"worktree": str(self.root), "branch": "codex/ticket",
                               "head": pilot_head or self.base}},
            "tasks": [{**self.task(), "base": base or self.base}],
        }

    def cli(self, stage, plan, sha=None):
        plan_path = self.root / ".git" / "batch.json"
        plan_path.write_text(json.dumps(plan), encoding="utf-8")
        args = [sys.executable, "-X", "utf8", work.__file__, stage, "--plan", str(plan_path)]
        if stage != "preflight":
            args.extend(["--ticket", "T1", "--sha", sha])
        return subprocess.run(args, capture_output=True, encoding="utf-8", timeout=20)

    def test_sync_merge_from_integration_mainline_is_accepted(self):
        pure = self.commit_file("tests/a.txt", "ticket\n", "票改动")
        self.switch("codex/current-integration")
        sync = self.commit_file("integration/note.txt", "integration\n", "集成改动")
        self.switch("codex/ticket")
        merged = self.merge("codex/current-integration")
        self.assertEqual([pure, sync],
                         self.git("rev-list", "--parents", "-n", "1", merged).split()[1:])
        check = work.verify_delivery(self.task(), "codex/current-integration", merged)
        self.assertEqual(["tests/a.txt"], check["files"])

    def test_ticket_commit_after_sync_and_second_sync_are_accepted(self):
        pure = self.commit_file("tests/a.txt", "ticket1\n", "票改动一")
        self.switch("codex/current-integration")
        first_sync = self.commit_file("integration/one.txt", "one\n", "集成一")
        self.switch("codex/ticket")
        first_merge = self.merge("codex/current-integration", "同步一")
        after_first = self.commit_file("tests/b.txt", "ticket2\n", "同步后票改动二")
        self.switch("codex/current-integration")
        second_sync = self.commit_file("integration/two.txt", "two\n", "集成二")
        self.switch("codex/ticket")
        second_merge = self.merge("codex/current-integration", "同步二")
        final = self.commit_file("tests/c.txt", "ticket3\n", "二次同步后票改动三")
        self.assertEqual([pure, first_sync],
                         self.git("rev-list", "--parents", "-n", "1", first_merge).split()[1:])
        self.assertEqual([after_first, second_sync],
                         self.git("rev-list", "--parents", "-n", "1", second_merge).split()[1:])
        task = self.task()
        target = "codex/current-integration"
        check = work.verify_delivery(task, target, final)
        self.assertEqual(["tests/a.txt", "tests/b.txt", "tests/c.txt"], check["files"])
        with self.assertRaises(ValueError):
            work.verify_delivery(task, target, final, landed=True)
        self.switch(target)
        self.merge("codex/ticket", "合入票")
        self.switch("codex/ticket")
        self.assertTrue(work.verify_delivery(task, target, final, landed=True)["landed_checked"])

    def test_clean_same_file_non_conflicting_merge_is_accepted(self):
        pure = self.commit_file("tests/lines.txt", "l1\nl2\nl3\nl4\nl5-ticket\n", "票改动末行")
        self.switch("codex/current-integration")
        sync = self.commit_file("tests/lines.txt", "l1-main\nl2\nl3\nl4\nl5\n", "集成改动首行")
        self.switch("codex/ticket")
        merged = self.merge("codex/current-integration")
        self.assertEqual([pure, sync],
                         self.git("rev-list", "--parents", "-n", "1", merged).split()[1:])
        check = work.verify_delivery(self.task(), "codex/current-integration", merged)
        self.assertEqual(["tests/lines.txt"], check["files"])

    def test_untrusted_and_reversed_sync_parents_are_rejected(self):
        pure = self.commit_file("tests/a.txt", "ticket\n", "票改动")
        self.switch("codex/current-integration")
        sync = self.commit_file("integration/note.txt", "integration\n", "集成改动")
        self.git("checkout", "-qb", "codex/other", self.base)
        other = self.commit_file("integration/other.txt", "other\n", "其他分支")
        self.switch("codex/ticket")
        bad = self.merge("codex/other", "无关合并")
        with self.assertRaisesRegex(ValueError, "第二父"):
            work.verify_delivery(self.task(), "codex/current-integration", bad)

        self.reset_ticket(pure)
        self.git("checkout", "-qb", "codex/peer", sync)
        peer = self.commit_file("integration/peer.txt", "peer\n", "并行票")
        self.switch("codex/current-integration")
        self.merge("codex/peer", "集成分支合入并行票")
        self.switch("codex/ticket")
        forged = self.merge(peer, "伪造同步")
        with self.assertRaisesRegex(ValueError, "第二父"):
            work.verify_delivery(self.task(), "codex/current-integration", forged)
        self.reset_ticket(pure)
        valid = self.merge("codex/current-integration", "合法同步")
        self.assertEqual(valid, work.verify_delivery(
            self.task(), "codex/current-integration", valid)["head"])

    def test_reversed_sync_parents_are_rejected(self):
        pure = self.commit_file("tests/a.txt", "ticket\n", "票改动")
        self.switch("codex/current-integration")
        sync = self.commit_file("tests/main.txt", "main\n", "集成改动")
        tree = self.git("merge-tree", "--write-tree", pure, sync).splitlines()[0]
        reversed_merge = self.commit_tree(tree, [sync, pure], "反向合并")
        self.reset_ticket(reversed_merge)
        with self.assertRaisesRegex(ValueError, "顺序颠倒"):
            work.verify_delivery(self.task(), "codex/current-integration", reversed_merge)

    def test_multi_parent_merge_is_rejected(self):
        pure = self.commit_file("tests/a.txt", "ticket\n", "票改动")
        self.switch("codex/current-integration")
        sync = self.commit_file("integration/note.txt", "integration\n", "集成改动")
        self.git("checkout", "-qb", "codex/extra", self.base)
        extra = self.commit_file("integration/extra.txt", "extra\n", "额外提交")
        self.switch("codex/ticket")
        tree = self.git("merge-tree", "--write-tree", pure, sync).splitlines()[0]
        bad = self.commit_tree(tree, [pure, sync, extra], "多父合并")
        self.reset_ticket(bad)
        with self.assertRaisesRegex(ValueError, "多父"):
            work.verify_delivery(self.task(), "codex/current-integration", bad)

    def test_same_path_conflict_and_hidden_merge_changes_are_rejected(self):
        pure = self.commit_file("tests/a.txt", "ticket\n", "票改动")
        self.switch("codex/current-integration")
        self.commit_file("tests/a.txt", "integration\n", "集成冲突")
        self.switch("codex/ticket")
        conflict = self.git_run("merge", "--no-ff", "--no-edit", "-m", "冲突合并",
                               "codex/current-integration")
        self.assertNotEqual(0, conflict.returncode)
        self.write("tests/a.txt", "resolved\n")
        self.git("add", "--", "tests/a.txt")
        self.git("commit", "-qm", "强行解决冲突")
        resolved = self.git("rev-parse", "HEAD")
        with self.assertRaisesRegex(ValueError, "冲突"):
            work.verify_delivery(self.task(), "codex/current-integration", resolved)

        self.switch("codex/current-integration")
        self.git("reset", "--hard", self.base)
        self.reset_ticket(self.base)
        pure = self.commit_file("tests/a.txt", "ticket\n", "票改动")
        self.switch("codex/current-integration")
        self.commit_file("integration/note.txt", "integration\n", "集成改动")
        self.switch("codex/ticket")
        self.git("merge", "--no-ff", "--no-commit", "--no-edit", "codex/current-integration")
        self.write("integration/hidden.txt", "hidden\n")
        self.git("add", "--", "integration/hidden.txt")
        self.git("commit", "-qm", "夹带隐藏改动")
        hidden = self.git("rev-parse", "HEAD")
        with self.assertRaisesRegex(ValueError, "合并树"):
            work.verify_delivery(self.task(), "codex/current-integration", hidden)

    def test_out_of_scope_edits_before_sync_after_sync_and_after_revert_are_rejected(self):
        self.commit_file("outside.txt", "leak\n", "越界改动")
        self.commit_file("outside.txt", "base\n", "回滚越界")
        pure = self.commit_file("tests/a.txt", "ticket\n", "票改动")
        self.switch("codex/current-integration")
        self.commit_file("integration/note.txt", "integration\n", "集成改动")
        self.switch("codex/ticket")
        merged = self.merge("codex/current-integration")
        with self.assertRaisesRegex(ValueError, "越界"):
            work.verify_delivery(self.task(), "codex/current-integration", merged)

        self.reset_ticket(pure)
        self.commit_file("outside.txt", "bad\n", "同步后越界")
        with self.assertRaisesRegex(ValueError, "越界"):
            work.verify_delivery(self.task(), "codex/current-integration",
                                  self.git("rev-parse", "HEAD"))

    def test_cli_keeps_original_base_and_pilot_and_landed_checks_ticket_history(self):
        pure = self.commit_file("tests/a.txt", "ticket\n", "票改动")
        self.switch("codex/current-integration")
        sync = self.commit_file("integration/note.txt", "integration\n", "集成改动")
        self.switch("codex/ticket")
        merged = self.merge("codex/current-integration")
        plan = self.plan()
        delivery = self.cli("delivery", plan, merged)
        self.assertEqual(0, delivery.returncode, delivery.stderr)
        self.assertEqual(["tests/a.txt"], json.loads(delivery.stdout)["files"])

        wrong_pilot = self.cli("delivery", self.plan(pilot_head=sync), merged)
        self.assertNotEqual(0, wrong_pilot.returncode)
        self.assertIn("试运行", wrong_pilot.stderr)
        wrong_base = self.cli("delivery", self.plan(base=sync, pilot_head=sync), merged)
        self.assertNotEqual(0, wrong_base.returncode)
        self.assertIn("第一父链", wrong_base.stderr)

        not_landed = self.cli("landed", plan, merged)
        self.assertNotEqual(0, not_landed.returncode)
        self.assertIn("尚未包含", not_landed.stderr)
        self.switch("codex/current-integration")
        self.merge("codex/ticket", "合入票")
        self.switch("codex/ticket")
        landed = self.cli("landed", plan, merged)
        self.assertEqual(0, landed.returncode, landed.stderr)
        self.assertTrue(json.loads(landed.stdout)["landed_checked"])

    def test_landed_rejects_invalid_history_even_when_tip_equals_delivery(self):
        pure = self.commit_file("tests/a.txt", "ticket\n", "票改动")
        self.switch("codex/current-integration")
        self.commit_file("integration/note.txt", "integration\n", "集成改动")
        self.switch("codex/ticket")
        self.git("merge", "--no-ff", "--no-commit", "--no-edit", "codex/current-integration")
        self.write("integration/hidden.txt", "hidden\n")
        self.git("add", "--", "integration/hidden.txt")
        self.git("commit", "-qm", "夹带隐藏改动")
        bad = self.git("rev-parse", "HEAD")
        self.git("branch", "-f", "codex/current-integration", bad)
        with self.assertRaisesRegex(ValueError, "顺序颠倒|第二父|合并树|越界"):
            work.verify_delivery(self.task(), "codex/current-integration", bad, landed=True)


if __name__ == "__main__":
    unittest.main()
