# -*- coding: utf-8 -*-
"""`scripts/check.sh --quick` 的测试清单只能引用存在的测试模块。

退役任务会删除测试模块；如果门禁脚本的 ``--quick`` 清单没跟着更新，
``bash scripts/check.sh --quick`` 会在导入阶段报 ``ModuleNotFoundError``，
整波交付因此卡在门禁上（#34 删除 ``tests/test_share_chain_window.py`` 后即如此）。

本模块检查测试文件是否存在，并用 Bash 捕获快速检查实际传给 unittest 的参数。
"""

import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CHECK_SCRIPT = ROOT / "scripts" / "check.sh"
TESTS_DIR = ROOT / "tests"

_MODULE_REF = re.compile(r"\btests\.([A-Za-z_][A-Za-z0-9_]*)")


def _quick_branch():
    text = CHECK_SCRIPT.read_text(encoding="utf-8")
    if "--quick)" not in text:
        raise AssertionError("scripts/check.sh 缺少 --quick 分支")
    return text.split("--quick)", 1)[1].split(";;", 1)[0]


class QuickGateManifestTests(unittest.TestCase):
    def test_quick_gate_names_only_existing_test_modules(self):
        modules = _MODULE_REF.findall(_quick_branch())
        self.assertTrue(modules, "scripts/check.sh --quick 没有列出任何测试模块")
        missing = sorted(name for name in modules
                         if not (TESTS_DIR / (name + ".py")).is_file())
        self.assertEqual([], missing,
                         "scripts/check.sh --quick 引用了不存在的测试模块: "
                         + ", ".join(missing))

    @unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "需要 POSIX Bash")
    def test_quick_gate_passes_only_listed_modules_to_unittest(self):
        branch = _quick_branch()
        capture = "run() { printf '%s\\n' \"$@\"; }\nweb_run() { :; }\n"
        result = subprocess.run(
            ["bash", "--noprofile", "--norc"],
            input=capture + branch,
            capture_output=True,
            check=True,
            text=True,
            timeout=5,
        )
        expected = ["python", "-m", "unittest", *(
            f"tests.{name}" for name in _MODULE_REF.findall(branch)
        )]
        self.assertEqual(expected, result.stdout.splitlines())


class ReleaseGateTests(unittest.TestCase):
    def _run(self, changes=None, *args):
        with tempfile.TemporaryDirectory() as root:
            script = Path(root) / "scripts" / "check_release_tests.py"
            script.parent.mkdir()
            shutil.copyfile(ROOT / "scripts" / script.name, script)
            for directory, names in (
                ("packaging/windows", ("build_release", "installer_version", "release_version")),
                ("tools", ("collect_rust_notices", "sign_update")),
            ):
                path = Path(root) / directory
                path.mkdir(parents=True)
                for name in names:
                    body = (changes or {}).get(name, "pass")
                    if body is not None:
                        (path / f"test_{name}.py").write_text(
                            f"import unittest\nclass Check(unittest.TestCase):\n"
                            f"    def test_run(self):\n        {body}\n", encoding="utf-8"
                        )
            return subprocess.run(
                [sys.executable, str(script), *args], cwd=root,
                capture_output=True, text=True, encoding="utf-8", errors="replace",
                env={**os.environ, "PYTHONUTF8": "1"}, timeout=30,
            )

    def test_full_gate_runs_both_discovery_roots_and_keeps_quick_lightweight(self):
        entry = "python scripts/check_release_tests.py"
        full = CHECK_SCRIPT.read_text(encoding="utf-8").split("--full)", 1)[1].split(";;", 1)[0]
        self.assertIn(f"run {entry}", full)
        self.assertNotIn(entry, _quick_branch())
        completed = self._run()
        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertIn("Ran 5 tests", completed.stderr)

    def test_a_failure_in_either_directory_fails_the_gate(self):
        for name in ("sign_update", "installer_version"):
            with self.subTest(name=name):
                result = self._run({name: "self.fail('fixture fault')"})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("fixture fault", result.stderr)

    def test_a_missing_release_module_cannot_silently_disappear(self):
        result = self._run({"sign_update": None})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("test_sign_update", result.stderr)

    def test_the_windows_release_gate_does_not_accept_skipped_tests(self):
        result = self._run({"installer_version": "self.skipTest('no compiler')"}, "--require-windows")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Windows", result.stderr)


if __name__ == "__main__":
    unittest.main()
