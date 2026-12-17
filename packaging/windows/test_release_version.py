"""发行版本解析与桌面 Cargo 版本读取测试。仅使用合成文件。"""

from pathlib import Path
import tempfile
import unittest

import release_version as versions


TEST_TMP_ROOT = (
    Path(__file__).resolve().parents[2] / "tmp" / "um2api-s6-bundle" / "version-tests"
)


class ReleaseVersionTests(unittest.TestCase):
    def setUp(self):
        TEST_TMP_ROOT.mkdir(parents=True, exist_ok=True)
        temp = tempfile.TemporaryDirectory(dir=TEST_TMP_ROOT, prefix="case-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_parses_supported_versions_and_windows_resource_values(self):
        cases = (
            ("1.0.0", "1.0.0.0", "1.0.0"),
            ("1.0.0-preview.0", "1.0.0.0", "本地预览 1.0.0-preview.0"),
            ("1.2.3-rc.7", "1.2.3.7", "1.2.3-rc.7"),
            (
                "65535.65535.65535-rc.65535",
                "65535.65535.65535.65535",
                "65535.65535.65535-rc.65535",
            ),
        )
        for text, windows_version, readme_title in cases:
            with self.subTest(version=text):
                parsed = versions.parse_release_version(text)
                self.assertEqual(parsed.text, text)
                self.assertEqual(parsed.windows_version, windows_version)
                self.assertEqual(parsed.readme_title, readme_title)

    def test_rejects_invalid_or_unrepresentable_versions(self):
        invalid = (
            "",
            "v1.0.0",
            "1.0",
            "1.0.0.0",
            "1.0.0+build",
            "1.00.0",
            "1.0.0-rc.01",
            "1.0.0-alpha.1",
            "1.0.0-RC.1",
            "1.0.0-rc",
            "1.0.0-rc.1\n",
            " 1.0.0-rc.1",
            "1.0.0-rc.2147483648",
            "1.0.0-preview.2147483648",
            "2147483648.0.0",
            "65536.0.0",
            "1.65536.0",
            "1.0.65536",
            "1.0.0-rc.65536",
            "1.0.0-preview.1 /DInjected=yes",
            "1.0.0-rc.1+meta",
            "1.0.0-rc.1 ",
            "1.0.0-rc.1#injected",
            "١.0.0",
        )
        for text in invalid:
            with self.subTest(version=text), self.assertRaises(ValueError):
                versions.parse_release_version(text)

    def test_rejects_huge_digit_groups_without_converting_them(self):
        oversized = "1" * 4301
        for text in (
            f"{oversized}.0.0",
            f"1.{oversized}.0",
            f"1.0.{oversized}",
            f"1.0.0-rc.{oversized}",
        ):
            with self.subTest(length=len(text)), self.assertRaisesRegex(ValueError, "超出"):
                versions.parse_release_version(text)

    def test_reads_only_um_desktop_package_version_from_cargo_manifest(self):
        manifest = self.root / "Cargo.toml"
        manifest.write_text(
            '[package]\nname = "um-desktop"\nversion = "1.2.3-rc.7"\n',
            encoding="utf-8",
        )
        self.assertEqual(versions.read_cargo_version(manifest), "1.2.3-rc.7")

        for content, fragment in (
            ('[package]\nname = "other"\nversion = "1.2.3-rc.7"\n', "um-desktop"),
            ('[package]\nname = "um-desktop"\nversion = "v1.2.3"\n', "版本"),
            ('[workspace]\nmembers = []\n', "package"),
        ):
            manifest.write_text(content, encoding="utf-8")
            with self.subTest(content=content), self.assertRaisesRegex(ValueError, fragment):
                versions.read_cargo_version(manifest)


if __name__ == "__main__":
    unittest.main()
