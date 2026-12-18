"""合成夹具验证 Windows 安装器对内置主程序版本资源的覆盖前拒绝。"""

import ctypes
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[1]
TEST_TMP_ROOT = PROJECT / "tmp" / "um2api-s6-pe" / "installer-tests"
ISCC = Path(os.environ.get("UM2API_ISCC") or shutil.which("ISCC.exe") or "")

PREVIEW_VERSION = "1.0.0-preview.2"
PREVIEW_NUMERIC = "1.0.0.2"
RC_VERSION = "1.0.0-rc.2"
RC_NUMERIC = "1.0.0.2"
SENTINEL_PRODUCT_NAME = "EVIL_PAYLOAD_PRODUCT_NAME"


def _decode(data: bytes) -> str:
    for encoding in ("utf-8", "mbcs"):
        try:
            return data.decode(encoding)
        except UnicodeDecodeError:
            continue
    return data.decode("utf-8", errors="replace")


def _remove_version_resource(path: Path) -> None:
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.BeginUpdateResourceW.argtypes = [ctypes.c_wchar_p, ctypes.c_bool]
    kernel32.BeginUpdateResourceW.restype = ctypes.c_void_p
    kernel32.EndUpdateResourceW.argtypes = [ctypes.c_void_p, ctypes.c_bool]
    kernel32.EndUpdateResourceW.restype = ctypes.c_bool
    handle = kernel32.BeginUpdateResourceW(str(path), True)
    if not handle:
        raise OSError("无法打开合成夹具 PE 资源")
    if not kernel32.EndUpdateResourceW(handle, False):
        raise OSError("无法移除合成夹具版本资源")


@unittest.skipUnless(
    sys.platform == "win32" and ISCC.is_file(),
    "请设置 UM2API_ISCC 或将 Inno Setup 编译器加入 PATH",
)
class InstallerVersionTests(unittest.TestCase):
    def setUp(self):
        TEST_TMP_ROOT.mkdir(parents=True, exist_ok=True)
        temp = tempfile.TemporaryDirectory(dir=TEST_TMP_ROOT, prefix="case-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.payload = self.root / "payload"
        self.payload.mkdir()
        shutil.copyfile(HERE / "UM2API.iss", self.root / "UM2API.iss")
        for name in ("um-gateway.exe", "ThirdParty.zip", "Readme.txt"):
            (self.payload / name).write_bytes(b"fixture")

    def _run_iscc(
        self,
        script: Path,
        *defines: str,
        preprocess: bool = False,
        output_dir: Path | None = None,
    ):
        arguments = [str(ISCC)]
        if preprocess:
            arguments.append("/e")
        else:
            arguments.append("/Q")
        arguments.append("/DIsolatedVerification=1")
        if output_dir is not None:
            arguments.append(f"--output-dir={output_dir}")
        arguments.extend(f"/D{define}" for define in defines)
        arguments.append(str(script))
        completed = subprocess.run(
            arguments,
            cwd=self.root,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
        output = _decode(completed.stdout + completed.stderr)
        self.assertEqual(
            completed.returncode,
            0,
            f"ISCC 失败：{' '.join(arguments)}\n{output}",
        )
        return output

    def _make_payload(
        self,
        product_name: str = "UM2API",
        product_version: str = PREVIEW_VERSION,
        numeric_version: str = PREVIEW_NUMERIC,
    ) -> Path:
        script = self.root / "payload.iss"
        script.write_text(
            "[Setup]\n"
            "AppName=PayloadFixture\n"
            f"AppVersion={product_version}\n"
            f"VersionInfoVersion={numeric_version}\n"
            f"VersionInfoProductName={product_name}\n"
            f"VersionInfoTextVersion={product_version}\n"
            f"VersionInfoProductTextVersion={product_version}\n"
            "OutputDir=payload\n"
            "OutputBaseFilename=UM2API\n"
            "DefaultDirName={tmp}\\UM2API-PayloadFixture\n"
            "PrivilegesRequired=lowest\n"
            f"[Files]\n",
            encoding="utf-8",
        )
        self._run_iscc(script)
        payload_exe = self.payload / "UM2API.exe"
        self.assertTrue(payload_exe.is_file())
        return payload_exe

    def _preprocess(
        self,
        *,
        release_version: str = PREVIEW_VERSION,
        numeric_version: str = PREVIEW_NUMERIC,
        preview_build: int | None = None,
    ) -> str:
        defines = [
            f"ReleaseVersion={release_version}",
            f"VersionInfoVersion={numeric_version}",
        ]
        if preview_build is not None:
            defines.append(f"PreviewBuild={preview_build}")
        return self._run_iscc(
            self.root / "UM2API.iss",
            *defines,
            preprocess=True,
        )

    def _compile(
        self,
        output_name: str,
        *,
        release_version: str = PREVIEW_VERSION,
        numeric_version: str = PREVIEW_NUMERIC,
        preview_build: int | None = None,
    ) -> Path:
        output_dir = self.root / output_name
        defines = [
            f"ReleaseVersion={release_version}",
            f"VersionInfoVersion={numeric_version}",
        ]
        if preview_build is not None:
            defines.append(f"PreviewBuild={preview_build}")
        self._run_iscc(
            self.root / "UM2API.iss",
            *defines,
            output_dir=output_dir,
        )
        installer = output_dir / "UM2API-Setup-x64.exe"
        self.assertTrue(installer.is_file())
        return installer

    def _assert_refusal_branch(self, output: str):
        self.assertIn("PayloadVersionMatches = 0;", output)
        self.assertIn("if PayloadVersionMatches = 0 then", output)
        self.assertIn("CustomMessage('PayloadVersionMismatch')", output)
        refusal = output.index("if PayloadVersionMatches = 0 then")
        directory_check = output.index("Folder := AddBackslash")
        self.assertLess(refusal, directory_check)
        self.assertIn("DirectoryInUse", output)
        self.assertIn("WithinPortableTree", output)
        self.assertIn("ChooseSeparateFolder", output)
        self.assertIn("CreateUninstallRegKey=no", output)
        self.assertIn("UsePreviousTasks=no", output)

    def test_matching_payload_builds_installer_and_preserves_existing_guards(self):
        self._make_payload()
        output = self._preprocess(preview_build=2)
        self.assertIn("PayloadVersionMatches = 1;", output)
        self.assertNotIn("PayloadVersionMatches = 0;", output)
        self.assertIn("DirectoryInUse", output)
        self.assertIn("WithinPortableTree", output)
        self.assertIn("ChooseSeparateFolder", output)
        self.assertIn("CreateUninstallRegKey=no", output)
        self.assertIn("UsePreviousTasks=no", output)
        self.assertIn("VersionInfoDescription=UM2API", output)

        normal = self._preprocess()
        self.assertNotEqual(output, normal)
        self._compile("out-valid", preview_build=2)

    def test_mismatched_product_name_builds_refusing_installer_without_injection(self):
        self._make_payload(product_name=SENTINEL_PRODUCT_NAME)
        output = self._preprocess(preview_build=2)
        self._assert_refusal_branch(output)
        self.assertNotIn(SENTINEL_PRODUCT_NAME, output)
        self._compile("out-bad-name", preview_build=2)

    def test_same_numeric_preview_and_rc_versions_are_distinguished(self):
        self._make_payload(
            product_version=PREVIEW_VERSION,
            numeric_version=PREVIEW_NUMERIC,
        )
        output = self._preprocess(
            release_version=RC_VERSION,
            numeric_version=RC_NUMERIC,
            preview_build=2,
        )
        self._assert_refusal_branch(output)
        self.assertNotIn(PREVIEW_VERSION, output)
        self._compile(
            "out-preview-vs-rc",
            release_version=RC_VERSION,
            numeric_version=RC_NUMERIC,
            preview_build=2,
        )

    def test_product_version_prefix_is_not_accepted(self):
        self._make_payload(
            product_version="1.0.0-preview.20",
            numeric_version="1.0.0.20",
        )
        output = self._preprocess(preview_build=2)
        self._assert_refusal_branch(output)
        self.assertNotIn("1.0.0-preview.20", output)
        self._compile("out-prefix", preview_build=2)

    def test_missing_version_resource_builds_refusing_installer(self):
        payload_exe = self._make_payload()
        _remove_version_resource(payload_exe)
        output = self._preprocess(preview_build=2)
        self._assert_refusal_branch(output)
        self._compile("out-no-version", preview_build=2)


if __name__ == "__main__":
    unittest.main()
