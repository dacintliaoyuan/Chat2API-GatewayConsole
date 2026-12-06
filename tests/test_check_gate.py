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


if __name__ == "__main__":
    unittest.main()
