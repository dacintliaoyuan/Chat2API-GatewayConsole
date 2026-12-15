"""这些测试只用临时目录与内存对象，不创建真实系统窗口。"""

import json
from pathlib import Path
import tempfile
import unittest

from scripts import check_desktop_native as native


class NativePreviewTests(unittest.TestCase):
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
