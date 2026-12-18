#!/usr/bin/env python3
"""执行不在 tests/ 下的打包、许可和更新签名测试。"""

import argparse
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GROUPS = {
    "packaging/windows": {"test_build_release", "test_installer_version", "test_release_version"},
    "tools": {"test_collect_rust_notices", "test_sign_update"},
}


def _modules(suite):
    for child in suite:
        if isinstance(child, unittest.TestSuite):
            yield from _modules(child)
        else:
            yield type(child).__module__


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--require-windows", action="store_true", help="要求真实 Windows 且不允许跳过")
    args = parser.parse_args()
    if args.require_windows and sys.platform != "win32":
        parser.error("需要在 Windows 上运行完整的 DPAPI 和安装器验证")

    combined = unittest.TestSuite()
    missing = []
    for directory, required in GROUPS.items():
        # discover 记住上一次的顶层目录。两个独立的测试根也要使用独立 loader。
        suite = unittest.TestLoader().discover(str(ROOT / directory), pattern="test_*.py")
        print(f"{directory}  {suite.countTestCases()} 项", flush=True)
        missing.extend(f"{directory}/{name}.py" for name in sorted(required - set(_modules(suite))))
        combined.addTests(suite)
    result = unittest.TextTestRunner(verbosity=2).run(combined)
    if missing:
        print("未发现必要的发布测试", *missing, sep="\n", file=sys.stderr)
    skipped = args.require_windows and bool(result.skipped)
    if skipped:
        print("Windows 成品门禁不允许跳过测试，请检查 DPAPI 和 UM2API_ISCC", file=sys.stderr)
    return int(bool(missing) or skipped or not result.wasSuccessful())


if __name__ == "__main__":
    raise SystemExit(main())
