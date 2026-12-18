"""Windows 成品验收的边界，测试只使用临时目录。"""

from pathlib import Path
import hashlib
import json
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

from scripts import build_windows_candidate as build
from scripts import check_desktop_native as native
from scripts import check_windows_product as product


class ProductTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_candidate_refuses_unversioned_or_mixed_source(self):
        with patch.object(build, "git", side_effect=["b" * 40]):
            with self.assertRaisesRegex(ValueError, "提交"):
                build.check_source("a" * 40)
        with patch.object(build, "git", side_effect=["a" * 40, " M desktop/src/main.rs"]):
            with self.assertRaisesRegex(ValueError, "工作树"):
                build.check_source("a" * 40)

    def test_rust_build_uses_static_crt_and_remaps_both_windows_path_spellings(self):
        flags = build.build_env(self.root)["CARGO_ENCODED_RUSTFLAGS"].split("\x1f")
        self.assertIn("-Ctarget-feature=+crt-static", flags)
        for path in (build.ROOT, self.root, Path.home()):
            for spelling in (str(path), path.as_posix()):
                self.assertTrue(any(f"--remap-path-prefix={spelling}=" in f for f in flags))

    def test_previous_artifacts_are_pinned_before_execution(self):
        for name in product.PREVIOUS_FILES:
            (self.root / name).write_bytes(b"tampered")
        with self.assertRaisesRegex(ValueError, "摘要"):
            product.verify_previous(self.root)

    def test_portable_and_installed_runs_do_not_cross_data_roots(self):
        for portable in (False, True):
            with self.subTest(portable=portable):
                run = self.root / str(portable)
                run.mkdir()
                env = native.prepare(run, {"UM_TEST": "bad", "CHAT2API_TEST": "bad"}, portable=portable)
                self.assertNotIn("UM_TEST", env)
                self.assertNotIn("CHAT2API_TEST", env)
                expected = run / ("data" if portable else "Local/UM2API")
                other = run / ("Local/UM2API" if portable else "data")
                self.assertFalse(other.exists())
                self.assertIs(json.loads((expected / "updates.json").read_text())["auto_check"], False)
                args = native.gateway_args(run, 34183, portable=portable)
                token_file = Path(args[args.index("--token-file") + 1])
                self.assertEqual(expected / "instance" / "token.json", token_file)
                self.assertIn("http://127.0.0.1:34183", args)

    def test_extraction_only_writes_known_payload_and_never_overwrites(self):
        path = self.root / "test.zip"
        with ZipFile(path, "w") as package:
            for name in product.PAYLOAD:
                package.writestr("UM2API/" + name, name.encode())
            package.writestr("UM2API/portable.flag", b"")
            package.writestr("../outside.txt", b"not part of the application")
        run = self.root / "app"
        run.mkdir()
        result = product.extract_payload(path, run)
        self.assertEqual(result["Readme.txt"], hashlib.sha256(b"Readme.txt").hexdigest())
        self.assertEqual({p.name for p in run.iterdir()}, set(product.PAYLOAD))
        self.assertFalse((self.root / "outside.txt").exists())
        with self.assertRaises(FileExistsError):
            product.extract_payload(path, run)

    def test_uninstall_requires_exact_retained_data(self):
        user = self.root / "data"
        user.mkdir()
        note = user / "fixture.txt"
        note.write_bytes(b"saved")
        first = product.snapshot(self.root)
        note.write_bytes(b"different")
        self.assertNotEqual(first, product.snapshot(self.root))
        note.write_bytes(b"saved")
        (self.root / "UM2API.exe").write_bytes(b"extra executable")
        self.assertNotEqual(first, product.snapshot(self.root))

    def test_only_disposable_windows_runner_can_install_registered_products(self):
        with self.assertRaisesRegex(ValueError, "Runner"):
            product.require_disposable_runner({})
        with self.assertRaisesRegex(ValueError, "Runner"):
            product.require_disposable_runner({"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "self-hosted"})

    def test_candidate_outside_checkout_tmp_rejected_before_compiling(self):
        with (patch.object(build, "check_source", return_value="1.0.0-rc.2"),
              patch.object(build, "ROOT", self.root / "repo"),
              patch.object(build, "compile_binaries", side_effect=AssertionError("开始构建"))):
            for out in (self.root / "repo/tmp", self.root / "repo/build", self.root / "outside"):
                with self.subTest(out=out), self.assertRaisesRegex(ValueError, "tmp/"):
                    build.build("a" * 40, out, self.root / "target", self.root / "inno")
                self.assertFalse(out.exists())

    def test_runner_uses_same_checkout_temp_for_build_and_proof(self):
        workflow = (build.ROOT / ".github/workflows/check.yml").read_text(encoding="utf-8")
        for option in ("--output ", "--candidate ", "Get-Content "):
            self.assertIn(option + '"tmp/um2api-candidate', workflow)
        self.assertNotIn("$env:RUNNER_TEMP/um2api-candidate", workflow)

    def test_current_clean_install_also_runs_and_uninstalls(self):
        with (patch.object(product, "run_dir", return_value=self.root),
              patch.object(product, "install") as install,
              patch.object(product, "run_app", return_value={"rebound_port": 7998}) as run,
              patch.object(product, "uninstall") as uninstall):
            result = product.fresh_install("latest", self.root, {"expected": "digest"})
            self.assertEqual(result["rebound_port"], 7998)
            install.assert_called_once()
            self.assertEqual(install.call_args.args[0], "latest")
            run.assert_called_once()
            self.assertEqual(run.call_args.args[2], {"expected": "digest"})
            uninstall.assert_called_once()
            self.assertTrue((self.root / "用户文件.txt").is_file())
