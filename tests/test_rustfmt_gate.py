# -*- coding: utf-8 -*-
"""回归验证 `scripts/check_rustfmt.py` 仅校验改动 Rust 文件且不越界检查子模块。"""

import importlib.util
import shutil
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def _load_gate():
    spec = importlib.util.spec_from_file_location(
        "check_rustfmt", ROOT / "scripts" / "check_rustfmt.py"
    )
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


GATE = _load_gate()


@unittest.skipUnless(shutil.which("rustfmt"), "需要本地安装 rustfmt")
class RustfmtGateTests(unittest.TestCase):
    def test_flags_unformatted_file_without_failing_on_unformatted_child_module(self):
        rustfmt = shutil.which("rustfmt")
        assert rustfmt is not None
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            parent = root / "parent.rs"
            child = root / "child.rs"
            # 子模块故意格式混乱，但父模块是规范的；--skip-children 必须放行父模块
            child.write_text("pub fn bad(   x:i32)->i32{x+1}\n", encoding="utf-8")
            parent.write_text("mod child;\n\npub fn ok() -> i32 {\n    1\n}\n", encoding="utf-8")

            code, _ = GATE.check_files([parent], rustfmt)
            self.assertEqual(0, code, "只查父模块时不应因未改动子模块失败")

            code_bad, _ = GATE.check_files([child], rustfmt)
            self.assertNotEqual(0, code_bad, "未格式化的改动文件必须被拦截")


if __name__ == "__main__":
    unittest.main()
