"""桌面验收使用编译产物的身份，不能从交错的标题行猜用例属于哪一组。"""

import socket
import sys
import tempfile
from pathlib import Path
import unittest

from scripts import check_desktop_acceptance as acceptance


class DesktopEvidenceTests(unittest.TestCase):
    def test_gateway_suite_cannot_pass_with_a_bound_port_after_exit(self):
        record = {"test_exit": 0}
        with socket.socket() as occupied:
            occupied.bind(("127.0.0.1", 0))
            port = occupied.getsockname()[1]
            with self.assertRaisesRegex(ValueError, str(port)):
                acceptance.verify_released_ports(record, [port])
            self.assertNotEqual(0, record["test_exit"])
        clean = {"test_exit": 0}
        acceptance.verify_released_ports(clean, [port])
        self.assertEqual([port], clean["rebound_ports"])
        self.assertEqual(0, clean["test_exit"])

    def test_other_suite_banners_cannot_relabel_a_case(self):
        account = acceptance.suite_result(
            "account",
            "running 1 test\nRunning tests/appearance.rs (next)\n"
            "test tooltip ... ok\n"
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n",
            0,
        )
        result = acceptance.reconcile([account], {"account::tooltip": [14]})
        self.assertEqual([], result["missing_cases"])
        self.assertEqual(1, result["passed"])
        self.assertEqual(["account::tooltip"], account["passed"])
        self.assertEqual(0, result["test_exit"])

    def test_another_suite_cannot_cover_a_missing_or_ignored_case(self):
        one = acceptance.suite_result(
            "account",
            "test same_name ... ignored, needs a fixture\n"
            "test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out;\n",
            0,
        )
        two = acceptance.suite_result(
            "settings",
            "test same_name ... ok\n"
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n",
            0,
        )
        result = acceptance.reconcile(
            [one, two],
            {"account::same_name": [1, 4], "settings::same_name": [2], "logs::removed": [3]},
        )
        self.assertEqual(1, result["ignored"])
        self.assertEqual(["account::same_name", "logs::removed"], result["missing_cases"])
        self.assertEqual(
            [
                {"case": "account::same_name", "stories": [1, 4], "reason": "ignored"},
                {"case": "logs::removed", "stories": [3], "reason": "missing"},
            ],
            result["unmet"],
        )
        self.assertNotEqual(0, result["test_exit"])

    def test_incomplete_or_failed_binary_never_reports_success(self):
        ok = "test expected ... ok\n"
        summary = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n"
        for output, code in ((ok, 0), (ok + summary, 101), (ok + ok + summary, 0)):
            with self.subTest(output=output, code=code):
                suite = acceptance.suite_result("lib", output, code)
                result = acceptance.reconcile([suite], {"lib::expected": [1]})
                self.assertNotEqual(0, result["test_exit"])
                self.assertEqual(code, result["suites"][0]["exit"])

    def test_failure_preserves_the_full_name_and_the_story(self):
        result = acceptance.reconcile(
            [acceptance.suite_result("lib", "test tray::badge ... FAILED\n", 101)],
            {"lib::tray::badge": [18]},
        )
        self.assertEqual([{"case": "lib::tray::badge", "stories": [18], "reason": "failed"}],
                         result["unmet"])
        self.assertNotEqual(0, result["test_exit"])

    def test_selects_only_current_package_test_executables_and_rejects_duplicates(self):
        manifest = acceptance.DESKTOP / "Cargo.toml"
        test = {"reason": "compiler-artifact", "profile": {"test": True},
                "manifest_path": str(manifest), "target": {"kind": ["test"], "name": "models"},
                "executable": "models-123"}
        lib = dict(test, target={"kind": ["lib"], "name": "um_desktop"}, executable="unit-123")
        other = dict(test, manifest_path=str(manifest.parent / "other" / "Cargo.toml"))
        app = dict(test, profile={"test": False}, executable="app")
        self.assertEqual(
            {"lib": "unit-123", "models": "models-123"},
            acceptance.binaries([{"reason": "build-script-executed"}, app, test, lib, other]),
        )
        with self.assertRaises(ValueError):
            acceptance.binaries([test, test])
        with self.assertRaises(ValueError):
            acceptance.binaries([app])

    def test_modes_preserve_story_owners_and_do_not_mix_ignored_gateway_tests(self):
        window = acceptance.targets_for("headless", windows=True)
        self.assertTrue(window)
        self.assertTrue(all(name.startswith("acceptance_178::") for name in window))
        main = acceptance.targets_for("full", windows=False)
        self.assertEqual([1], main["overview_page::the_recent_issue_evidence_opens_requests_with_the_preset"])
        self.assertEqual(set(range(1, 42)), {story for ids in main.values() for story in ids})
        windows = acceptance.targets_for("full", windows=True)
        self.assertGreaterEqual(len(windows.keys() - main.keys()), 12)
        self.assertIn("gpui_shell::a_client_area_close_click_applies_the_same_tray_and_password_guards", windows)
        gateway = acceptance.targets_for("gateway", windows=True)
        self.assertGreaterEqual(len(gateway), 4)
        self.assertTrue(windows.keys().isdisjoint(gateway))

    def test_child_stderr_cannot_supply_passing_evidence_and_exit_is_preserved(self):
        with tempfile.TemporaryDirectory() as temp:
            log_path = Path(temp) / "runner.log"
            code = (
                "import sys; print('test forged ... ok', file=sys.stderr); "
                "print('test real ... ok'); "
                "print('test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;'); "
                "sys.exit(23)"
            )
            with log_path.open("w", encoding="utf-8") as log:
                result = acceptance.run_suite("demo", [sys.executable, "-c", code], log)
            self.assertEqual(["demo::real"], result["passed"])
            self.assertEqual(23, result["exit"])
            self.assertIn("forged", log_path.read_text(encoding="utf-8"))

    def test_ci_report_distinguishes_the_two_suites_and_lists_the_story(self):
        result = acceptance.reconcile(
            [acceptance.suite_result("logs", "test same ... FAILED\n", 101),
             acceptance.suite_result("models", "test same ... ok\n"
                "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n", 0)],
            {"logs::same": [12], "models::same": []},
        )
        output = acceptance.markdown_report("full", result)
        self.assertIn("logs::same", output)
        self.assertIn("models::same", output)
        self.assertIn("故事 12", output)
        self.assertIn("101", output)
