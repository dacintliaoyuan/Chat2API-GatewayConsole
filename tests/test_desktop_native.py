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

    @unittest.skipUnless(shutil.which("pwsh"), "需要 PowerShell 7")
    def test_tray_menu_probe_recovers_once_without_blind_enter(self):
        test = Path(__file__).with_name("desktop-tray-menu.Tests.ps1")
        completed = subprocess.run(
            ["pwsh", "-NoProfile", "-NonInteractive", "-File", str(test)],
            capture_output=True, encoding="utf-8", errors="replace", timeout=20)
        self.assertEqual(0, completed.returncode, completed.stderr + completed.stdout)

    def test_tray_probe_never_uses_global_keyboard_or_mouse_input(self):
        probe = Path(__file__).resolve().parents[1] / "scripts/desktop_tray_probe.ps1"
        source = probe.read_text(encoding="utf-8")
        for api in ("SendInput", "keybd_event", "mouse_event", "SetCursorPos",
                    "GetAsyncKeyState", "SendKeys"):
            self.assertNotIn(api, source)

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
            self.assertEqual(run / "Local", profile)
            self.assertTrue(Path(env["APPDATA"]).is_relative_to(run))
            self.assertFalse(Path(env["UM_DESKTOP_GATEWAY_BIN"]).exists())
            self.assertTrue((profile / "UM2API/instance").is_dir())
            self.assertEqual(profile / "UM2API/instance/upstream-faults.json",
                             Path(env["CHAT2API_UPSTREAM_FAULT_LOG"]))
            self.assertFalse((profile / "Chat2API").exists())
            config = json.loads((profile / "UM2API/desktop.json").read_text(encoding="utf-8"))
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
            root = run / "Local/UM2API/instance"
            files = {"--token-file": "token.json", "--profile-dir": "profile",
                     "--usage-log": "usage.jsonl", "--service-log": "gateway.log",
                     "--auth-state-file": "auth-state.json",
                     "--control-token-file": "admin-control-token",
                     "--capture-dir": "capture"}
            for flag, name in files.items():
                self.assertEqual(root / name, Path(args[args.index(flag) + 1]))
            token = json.loads((root / "token.json").read_text(encoding="utf-8"))
            self.assertEqual("http://127.0.0.1:40732", token["url"])
            self.assertTrue(token["token"])
            self.assertEqual(64, len((root / "admin-control-token").read_text(encoding="ascii")))
            self.assertFalse((run / "Local/Chat2API").exists())

    def test_isolated_run_supports_um2api_data_directory(self):
        with tempfile.TemporaryDirectory() as parent:
            run = Path(parent)
            env = native.prepare(run, {
                "CHAT2API_NO_BROWSER": "0",
                "CHAT2API_UPSTREAM_TOKEN": "synthetic-secret",
                "UM_DESKTOP_GATEWAY_BIN": str(run / "unrelated-gateway.exe"),
                "UM_DESKTOP_REAL_GATEWAY": str(run / "unrelated-real-gateway.exe"),
                "Path": "synthetic-path",
            })
            self.assertEqual("1", env["CHAT2API_NO_BROWSER"])
            self.assertEqual("synthetic-path", env["Path"])
            self.assertNotIn("CHAT2API_UPSTREAM_TOKEN", env)
            self.assertNotIn("UM_DESKTOP_REAL_GATEWAY", env)
            self.assertEqual(run / "Local", Path(env["LOCALAPPDATA"]))
            self.assertEqual(run / "Roaming", Path(env["APPDATA"]))
            fallback = Path(env["UM_DESKTOP_GATEWAY_BIN"])
            self.assertTrue(fallback.is_relative_to(run))
            self.assertFalse(fallback.exists())
            app = run / "Local/UM2API"
            self.assertTrue((app / "instance").is_dir())
            self.assertFalse((run / "Local/Chat2API").exists())
            args = native.gateway_args(run, 45123)
            self.assertEqual(
                ["--mode", "production", "--desktop-instance", "--role", "local",
                 "--port", "7998", "--upstream-base-url", "http://127.0.0.1:45123",
                 "--no-browser"],
                args[:10])
            self.assertTrue(Path(args[args.index("--profile-dir") + 1]).is_relative_to(app / "instance"))
            self.assertEqual(64, len((app / "instance/admin-control-token").read_text(encoding="ascii")))

    @unittest.skipUnless(shutil.which("pwsh"), "需要 PowerShell 7")
    def test_powershell_probe_uses_um2api_identity_and_keeps_legacy_screening(self):
        scripts = Path(__file__).resolve().parents[1] / "scripts"
        probe = scripts / "desktop_tray_probe.ps1"
        lifecycle = scripts / "desktop_lifecycle.ps1"
        inspector_source = r'''
param(
    [Parameter(Mandatory)][string]$Probe,
    [Parameter(Mandatory)][string]$Lifecycle
)
$ErrorActionPreference = 'Stop'
function Read-Ast([string]$Path) {
    $tokens = $null
    $errors = $null
    $ast = [Management.Automation.Language.Parser]::ParseFile($Path, [ref]$tokens, [ref]$errors)
    if ($errors.Count) { throw "$Path 无法解析：$($errors[0].Message)" }
    return $ast
}
$probeAst = Read-Ast $Probe
$lifecycleAst = Read-Ast $Lifecycle

$mutexes = @($probeAst.FindAll({
    param($node)
    $node -is [Management.Automation.Language.InvokeMemberExpressionAst] -and
        $node.Member -is [Management.Automation.Language.StringConstantExpressionAst] -and
        $node.Member.Value -eq 'TryOpenExisting'
}, $true) | ForEach-Object { $_.Arguments[0].Value })
if ($mutexes.Count -ne 1) { throw "TryOpenExisting 数量异常：$($mutexes.Count)" }

$trayClasses = @($probeAst.FindAll({
    param($node)
    $node -is [Management.Automation.Language.InvokeMemberExpressionAst] -and
        $node.Member -is [Management.Automation.Language.StringConstantExpressionAst] -and
        $node.Member.Value -eq 'Find' -and
        $node.Arguments.Count -eq 2 -and
        $node.Arguments[1] -is [Management.Automation.Language.StringConstantExpressionAst]
}, $true) | ForEach-Object { $_.Arguments[1].Value } | Sort-Object -Unique)

$childNames = @($probeAst.FindAll({
    param($node)
    $node -is [Management.Automation.Language.CommandAst] -and
        $node.GetCommandName() -eq 'Get-PreviewChild'
}, $true) | ForEach-Object {
    $elements = $_.CommandElements
    $elements[1..($elements.Count - 1)] | Where-Object {
        $_ -is [Management.Automation.Language.StringConstantExpressionAst]
    } | ForEach-Object { $_.Value }
} | Sort-Object -Unique)

$listenerPorts = @($probeAst.FindAll({
    param($node)
    $node -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -eq 'Get-PreviewListener'
}, $true) | ForEach-Object {
    $_.FindAll({
        param($inner)
        $inner -is [Management.Automation.Language.ConstantExpressionAst] -and
            $inner.Value -is [int]
    }, $true) | ForEach-Object { [int]$_.Value }
} | Sort-Object -Unique)

$healthUrls = @($probeAst.FindAll({
    param($node)
    $node -is [Management.Automation.Language.StringConstantExpressionAst] -and
        $node.Value -like 'http://127.0.0.1:*'
}, $true) | ForEach-Object { $_.Value } | Sort-Object -Unique)

$patternNode = $lifecycleAst.Find({
    param($node)
    $node -is [Management.Automation.Language.AssignmentStatementAst] -and
        $node.Left -is [Management.Automation.Language.VariableExpressionAst] -and
        $node.Left.VariablePath.UserPath -eq 'pattern'
}, $true)
if (!$patternNode) { throw '生命周期脚本缺少 pattern' }
$patternText = @($patternNode.FindAll({
    param($node)
    $node -is [Management.Automation.Language.StringConstantExpressionAst] -and
        $node.Value -match 'Chat2API'
}, $true) | ForEach-Object { $_.Value })
if ($patternText.Count -ne 1) { throw "无法唯一确定生命周期筛查模式：$($patternText.Count)" }
$pattern = [regex]::new($patternText[0] + [regex]::Escape('C:\synthetic\run-1'))
$patternSamples = [ordered]@{}
foreach ($sample in @(
    'SelfUseAI AI Gateway Chat2API Watch',
    'Chat2API UmDesktop',
    'UM2API UmDesktop',
    'um-desktop.exe',
    'um-gateway.exe',
    'um-console.exe',
    'C:\synthetic\run-1\um-desktop.exe'
)) {
    $patternSamples[$sample] = [bool]($sample -match $pattern)
}

$waitFunction = $lifecycleAst.Find({
    param($node)
    $node -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -eq 'Wait-PreviewWatch'
}, $true)
if (!$waitFunction) { throw '生命周期脚本缺少 Wait-PreviewWatch' }
$taskCommand = $waitFunction.Find({
    param($node)
    $node -is [Management.Automation.Language.CommandAst] -and
        $node.GetCommandName() -eq 'Get-ScheduledTask'
}, $true)
if (!$taskCommand) { throw 'Wait-PreviewWatch 未查询计划任务' }
$taskName = $null
for ($i = 0; $i -lt $taskCommand.CommandElements.Count - 1; $i++) {
    $element = $taskCommand.CommandElements[$i]
    if ($element -is [Management.Automation.Language.CommandParameterAst] -and
        $element.ParameterName -eq 'TaskName') {
        $taskName = $taskCommand.CommandElements[$i + 1].Value
    }
}
[ordered]@{
    mutex = [string]$mutexes[0]
    tray_classes = @($trayClasses)
    child_names = @($childNames)
    listener_ports = @($listenerPorts)
    health_urls = @($healthUrls)
    pattern_samples = $patternSamples
    pattern_non_match = [bool]('unrelated' -match $pattern)
    watch_task = $taskName
} | ConvertTo-Json -Depth 5 -Compress
'''
        with tempfile.TemporaryDirectory() as parent:
            inspector = Path(parent) / "inspect-native-ast.ps1"
            inspector.write_text(inspector_source, encoding="utf-8")
            completed = subprocess.run(
                ["pwsh", "-NoProfile", "-NonInteractive", "-File", str(inspector),
                 "-Probe", str(probe), "-Lifecycle", str(lifecycle)],
                capture_output=True, encoding="utf-8", errors="replace", timeout=20)
        self.assertEqual(0, completed.returncode, completed.stderr + completed.stdout)
        inventory = json.loads(completed.stdout)

        def as_list(value):
            return value if isinstance(value, list) else [value]

        self.assertEqual(r"Local\UM2API", inventory["mutex"])
        self.assertIn("UmDesktopTrayWnd", as_list(inventory["tray_classes"]))
        self.assertEqual(["UM2API.exe", "um-desktop.exe", "um-gateway-candidate.exe", "um-gateway.exe"],
                         sorted(as_list(inventory["child_names"])))
        self.assertEqual([7998], as_list(inventory["listener_ports"]))
        self.assertEqual(["http://127.0.0.1:7998/health"],
                         as_list(inventory["health_urls"]))
        self.assertEqual("SelfUseAI AI Gateway Chat2API Watch", inventory["watch_task"])
        for sample, matched in inventory["pattern_samples"].items():
            self.assertTrue(matched, sample)
        self.assertFalse(inventory["pattern_non_match"])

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
