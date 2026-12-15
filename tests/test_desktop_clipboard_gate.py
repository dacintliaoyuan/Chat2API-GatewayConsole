"""剪贴板检查只扫描源码，故意违规的样例永远不会编译运行。"""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

CHECK = Path(__file__).resolve().parents[1] / "scripts" / "check_desktop_clipboard.py"


class DesktopClipboardGateTests(unittest.TestCase):
    def scan(self, path, source):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "src").mkdir()
            (root / "src/clipboard.rs").write_text(
                "fn write_text() { unsafe { SetClipboardData(); } }\n", encoding="utf-8"
            )
            file = root / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text(source, encoding="utf-8")
            return subprocess.run(
                [sys.executable, "-X", "utf8", str(CHECK), str(root)],
                capture_output=True, encoding="utf-8", timeout=10,
            )

    def test_rejects_direct_system_access_before_running_any_rust_test(self):
        result = self.scan(
            "tests/pages/bypass.rs",
            "use windows::Win32::System::DataExchange::EmptyClipboard as clear;\n"
            "fn test() { unsafe { clear(); } }\n",
        )
        self.assertEqual(1, result.returncode, result.stderr)
        self.assertIn("tests/pages/bypass.rs:1", result.stderr)
        self.assertIn("EmptyClipboard", result.stderr)

    def test_comments_literals_and_the_memory_clipboard_are_allowed(self):
        result = self.scan(
            "src/app/example.rs",
            '// OpenClipboard\n/* SetClipboardData */\n'
            'let hint = r#"EmptyClipboard"#;\n'
            'clipboard::write_in_app("OpenClipboard", cx);\n'
            'let text = cx.read_from_clipboard();\n',
        )
        self.assertEqual(0, result.returncode, result.stderr)

    def test_rejects_direct_gpui_writes_and_public_native_entry(self):
        for file, text in (
            ("src/actions.rs", "cx.write_to_clipboard(item);"),
            ("src/clipboard.rs", "pub(crate) fn write_text(text: &str) {}"),
            ("src/clipboard.rs", "pub fn write_text(text: &str) {}"),
        ):
            with self.subTest(file=file, text=text):
                result = self.scan(file, text)
                self.assertEqual(1, result.returncode, result.stderr)
                self.assertIn(f"{file}:1", result.stderr)
