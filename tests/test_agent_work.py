"""用临时 Git 仓库核验并行分工、票枝和集成分支，不改项目引用。"""

import json
from pathlib import Path
import sys
import subprocess
import tempfile
import unittest

from scripts import check_agent_work as work


class WorkChecks(unittest.TestCase):
    def git(self, *args):
        return subprocess.check_output(
            ["git", "-C", str(self.root), "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
             "-c", "commit.gpgsign=false", "-c", f"core.hooksPath={self.root / 'no-hooks'}", *args],
            encoding="utf-8",
        ).strip()

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.git("init", "-q", "-b", "codex/ticket")
        self.git("commit", "--allow-empty", "-qm", "起点")
        self.base = self.git("rev-parse", "HEAD")
        self.git("branch", "codex/current-integration", self.base)

    def test_probe_reads_actual_checkout_and_rejects_fallback_or_missing_model(self):
        result = work.probe(self.root)
        self.assertEqual(str(self.root), result["worktree"])
        self.assertEqual("codex/ticket", result["branch"])
        self.assertEqual(self.base, result["head"])
        observed = dict(requested="provider/model", served="model", status=200, tool=result)
        work.verify_pilot(observed, "provider/model", result)
        for changed in ({"status": 400}, {"served": None}, {"served": "other"},
                        {"requested": "other/model"}, {"tool": dict(result, branch="main")}):
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                work.verify_pilot({**observed, **changed}, "provider/model", result)

    def test_planning_keeps_the_ui_and_parallel_tickets_separate(self):
        first = {"ticket": "T1", "owner": "one", "branch": "codex/s1",
                 "worktree": "/test/one", "paths": ["desktop/tests"], "base": self.base}
        second = {**first, "ticket": "T2", "owner": "two", "branch": "codex/s2",
                  "worktree": "/test/two", "paths": ["scripts"]}
        plan = {"lead": "主对话", "reserved": ["desktop/src/app", "web"],
                "integration": "codex/current-integration", "tasks": [first, second]}
        work.check_plan(plan)
        for change in ({"owner": ""}, {"paths": ["desktop/src"]}, {"paths": ["../web"]},
                       {"paths": "src"}, {"paths": ["WEB/src"]}, {"paths": ["desktop/tests/nested"]},
                       {"paths": ["*"]}, {"branch": first["branch"]}, {"worktree": first["worktree"]},
                       {"branch": plan["integration"]}, {"ticket": first["ticket"]}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                work.check_plan({**plan, "tasks": [first, {**second, **change}]})

    def ticket(self):
        return {"ticket": "T1", "owner": "worker", "worktree": str(self.root),
                "branch": "codex/ticket", "base": self.base, "paths": ["tests"]}

    def commit_file(self, path):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text("fixture", encoding="utf-8")
        self.git("add", "--", path)
        self.git("commit", "-qm", "交付")
        return self.git("rev-parse", "HEAD")

    def test_delivery_and_landing_use_real_sha_and_the_selected_integration_branch(self):
        task = self.ticket()
        sha = self.commit_file("tests/a")
        target = "codex/current-integration"
        check = work.verify_delivery(task, target, sha)
        self.assertEqual(["tests/a"], check["files"])
        with self.assertRaises(ValueError):
            work.verify_delivery(task, target, self.base)
        with self.assertRaises(ValueError):
            work.verify_delivery(task, target, sha, landed=True)
        # 临时仓库的集成引用快进后才可以报告已合入。
        self.git("branch", "-f", target, sha)
        self.assertEqual(sha, work.verify_delivery(task, target, sha, landed=True)["head"])

    def test_dirty_tree_wrong_branch_and_prefix_lookalike_fail_closed(self):
        task = self.ticket()
        target = "codex/current-integration"
        sha = self.commit_file("tests/a")
        with self.assertRaises(ValueError):
            work.verify_delivery({**task, "branch": "main"}, target, sha)
        (self.root / "untracked").write_text("pending", encoding="utf-8")
        with self.assertRaises(ValueError):
            work.verify_delivery(task, target, sha)
        (self.root / "untracked").unlink()
        outside = self.commit_file("tests-other/b")
        with self.assertRaisesRegex(ValueError, "tests-other/b"):
            work.verify_delivery(task, target, outside)

    def test_preflight_checks_the_pilots_tool_result_against_the_first_ticket(self):
        first = self.ticket()
        target = "codex/current-integration"
        route = dict(requested="provider/model", served="model", status=200,
                     tool=work.probe(self.root))
        plan = {"lead": "主对话", "integration": target, "tasks": [first],
                "model": "provider/model", "pilot": route, "reserved": ["web"]}
        self.assertEqual("model", work.preflight(plan)["served"])
        self.commit_file("tests/after-probe")
        with self.assertRaises(ValueError):
            work.preflight(plan)

    def test_probe_cli_matches_the_checked_out_branch(self):
        output = subprocess.check_output(
            [sys.executable, "-X", "utf8", work.__file__, "probe", "--worktree", str(self.root)],
            encoding="utf-8",
        )
        self.assertEqual(work.probe(self.root), json.loads(output))

    def test_cli_checks_both_sides_of_a_move_and_the_pilot_route(self):
        before = self.commit_file("outside/file")
        self.git("branch", "-f", "codex/current-integration", before)
        task = dict(self.ticket(), base=before)
        pilot = {"requested": "provider/model", "served": "model", "status": 200,
                 "tool": work.probe(self.root)}
        plan = {"lead": "主对话", "model": "provider/model", "pilot": pilot,
                "integration": "codex/current-integration", "reserved": ["web"], "tasks": [task]}
        (self.root / "tests").mkdir()
        self.git("mv", "outside/file", "tests/file")
        self.git("commit", "-qm", "移动文件")
        plan_path = self.root / ".git" / "batch.json"
        for served, expected in (("model", "outside/file"), ("other", "响应模型")):
            pilot["served"] = served
            plan_path.write_text(json.dumps(plan), encoding="utf-8")
            result = subprocess.run(
                [sys.executable, "-X", "utf8", work.__file__, "delivery", "--plan", str(plan_path),
                 "--ticket", "T1", "--sha", self.git("rev-parse", "HEAD")],
                capture_output=True, encoding="utf-8", timeout=20,
            )
            self.assertNotEqual(0, result.returncode)
            self.assertIn(expected, result.stderr)
