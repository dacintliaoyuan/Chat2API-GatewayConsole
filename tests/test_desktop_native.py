"""这些测试只用临时目录与内存对象，不创建真实系统窗口。"""

import json
import shutil
import socket
import subprocess
from pathlib import Path
import tempfile
import unittest

from scripts import check_desktop_native as native


class NativePreviewTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("pwsh"), "需要 PowerShell 7")
    def test_watch_race_and_redacted_startup_snapshot(self):
        with tempfile.TemporaryDirectory() as parent:
            test = Path(__file__).with_name("desktop-lifecycle.Tests.ps1")
            subprocess.run(["pwsh", "-NoProfile", "-NonInteractive", "-File", str(test), parent],
                           timeout=15, check=True)

    def test_existing_watch_can_run_but_cannot_be_replaced_or_left_with_new_entries(self):
        before = {"tasks": {"watch": "a"}, "startup": {"app": "a"},
                  "activity": {"watch": {"last": "a", "next": "b", "result": 0, "state": "Ready"}}}
        native.verify_lifecycle(before, dict(before, activity={
            "watch": {"last": "b", "next": "c", "result": 267009, "state": "Running"}}))
        for delta in ({"tasks": {}}, {"tasks": {"watch": "b"}},
                      {"tasks": {"watch": "a", "unexpected": "x"}},
                      {"startup": {}}, {"startup": {"app": "b"}}):
            with self.subTest(delta=delta), self.assertRaises(RuntimeError):
                native.verify_lifecycle(before, dict(before, **delta))

    def test_must_distinguish_no_watch_from_missing_watch_evidence(self):
        empty = {"tasks": {}, "startup": {}, "activity": {}}
        native.verify_lifecycle(empty, empty)
        for bad in (dict(empty, tasks={"watch": "a"}),
                    dict(empty, tasks={"watch": "a"}, activity={"watch": {}})):
            with self.assertRaises(RuntimeError):
                native.verify_lifecycle(bad, bad)

    def test_release_requires_rebinding_even_when_nobody_is_listening(self):
        with socket.socket() as occupied:
            occupied.bind(("127.0.0.1", 0))
            port = occupied.getsockname()[1]
            with self.assertRaises(OSError):
                native.verify_port_free(port)
        native.verify_port_free(port)
        native.verify_port_free(port)

    def test_setup_uses_new_profile_and_disables_gateway_fallback(self):
        with tempfile.TemporaryDirectory() as parent:
            run = Path(parent)
            env = native.prepare(run, {"UM_TEST": "x", "CHAT2API_UPSTREAM_TOKEN": "x",
                                       "Path": "local", "LOCALAPPDATA": "unrelated"})
            self.assertEqual("local", env["Path"])
            self.assertNotIn("UM_TEST", env)
            self.assertNotIn("CHAT2API_UPSTREAM_TOKEN", env)
            profile = Path(env["LOCALAPPDATA"])
            self.assertTrue(profile.is_relative_to(run))
            self.assertTrue(Path(env["APPDATA"]).is_relative_to(run))
            self.assertFalse(Path(env["UM_DESKTOP_GATEWAY_BIN"]).exists())
            config = json.loads((profile / "Chat2API/desktop.json").read_text(encoding="utf-8"))
            self.assertEqual(7998, config["model_api_port"])
            self.assertFalse(config["notifications"]["enabled"])
            with self.assertRaises(FileExistsError):
                native.prepare(run, env)

    def test_gateway_is_explicitly_local_without_browser_or_production_profile(self):
        with tempfile.TemporaryDirectory() as parent:
            run = Path(parent)
            native.prepare(run, {})
            args = native.gateway_args(run, 40732)
            self.assertEqual("http://127.0.0.1:40732", args[args.index("--upstream-base-url") + 1])
            self.assertIn("--no-browser", args)
            self.assertEqual("7998", args[args.index("--port") + 1])
            for flag in ("--token-file", "--profile-dir", "--usage-log", "--control-token-file"):
                self.assertTrue(Path(args[args.index(flag) + 1]).is_relative_to(run))

    def test_tray_failure_patch_only_targets_a_unique_registration_check(self):
        from scripts.build_desktop_tray_fixture import fixture_sources

        cargo = '[package]\nname = "um-desktop"\n\n[[bin]]\nname = "um-desktop"\n'
        tray = 'pub fn ensure(&self) -> bool {\n    unsafe { true }\n}\n'
        manifest, fixture = fixture_sources(cargo, tray)
        self.assertIn('[package]\nname = "um-desktop"', manifest)
        self.assertIn('[[bin]]\nname = "tray-fallback-fixture"', manifest)
        self.assertIn("fixture-no-shell", fixture)
        self.assertIn("unsafe { true }", fixture)
        for plan, source in ((cargo, ""), (cargo, tray * 2), ("", tray), (cargo * 2, tray)):
            with self.subTest(plan=plan, source=source), self.assertRaises(ValueError):
                fixture_sources(plan, source)

    def test_fixture_path_comes_from_this_build_even_with_a_custom_target(self):
        from scripts.build_desktop_tray_fixture import built_fixture

        manifest = Path(__file__).resolve().parent / "Cargo.toml"
        custom = manifest.parent / "custom/debug/tray-fallback-fixture.exe"
        item = {"reason": "compiler-artifact", "manifest_path": str(manifest),
                "target": {"name": "tray-fallback-fixture", "kind": ["bin"]},
                "executable": str(custom)}
        wrong = dict(item, manifest_path=str(manifest.parent / "other/Cargo.toml"))
        self.assertEqual(custom, built_fixture(manifest, [wrong, item, {"reason": "build-finished"}]))
        for messages in ([wrong], [item, item], [dict(item, executable=None)]):
            with self.subTest(messages=messages), self.assertRaises(ValueError):
                built_fixture(manifest, messages)
