"""Exercise the desktop BAT boundary with an isolated PowerShell entry."""
import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest


def run_launcher(bat):
    command = '"{}" /d /s /c ""{}""'.format(
        os.environ.get("COMSPEC", r"C:\Windows\System32\cmd.exe"), bat)
    return subprocess.run(command, capture_output=True, timeout=15)


@unittest.skipUnless(os.name == "nt" and shutil.which("pwsh"),
                     "requires Windows and PowerShell 7")
class ConsoleLauncherExitTests(unittest.TestCase):
    def _run_entry(self, source):
        launcher = (pathlib.Path(__file__).resolve().parents[1]
                    / "scripts" / "Open-GatewayConsole.bat")
        with tempfile.TemporaryDirectory(prefix="console launcher ") as directory:
            root = pathlib.Path(directory)
            bat = root / launcher.name
            bat.write_bytes(launcher.read_bytes())
            # Replacing only the final entry prevents any service or browser I/O.
            (root / "Open-GatewayConsole.ps1").write_text(source, encoding="utf-8")
            return run_launcher(bat).returncode

    def test_failure_exit_is_preserved(self):
        self.assertEqual(self._run_entry("exit 7\n"), 7)

    def test_success_exit_is_preserved(self):
        self.assertEqual(self._run_entry("exit 0\n"), 0)

    def test_terminating_error_is_not_reported_as_success(self):
        self.assertEqual(self._run_entry("throw 'isolated launch failure'\n"), 1)

    def test_shortcut_opens_console_without_starting_or_enabling_gateway(self):
        repo = pathlib.Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory(prefix="console only ") as directory:
            root = pathlib.Path(directory)
            for name in ("scripts", "lib", "data"):
                (root / name).mkdir()
            for name in ("Open-GatewayConsole.bat", "Open-GatewayConsole.ps1"):
                shutil.copyfile(repo / "scripts" / name, root / "scripts" / name)
            (root / "data" / "usage-session-code").write_text("fixture-code", encoding="utf-8")
            (root / "lib" / "gateway-runtime.ps1").write_text(
                """
function Enable-GatewayDesiredState { Add-Content $trace 'enable-gateway' }
""", encoding="utf-8")
            (root / "lib" / "console-runtime-bridge.ps1").write_text(
                """
$trace = Join-Path $here 'calls.txt'
function Invoke-ConsoleServiceReady {
    param($Key)
    Add-Content $trace "ready:$Key"
    return @{ Status = 'Started' }
}
function Invoke-GatewayConsoleOpen {
    param($Key, $Label, $BaseUrl, $BootstrapCode)
    Add-Content $trace "open:${Key}:${BaseUrl}#s=$BootstrapCode"
}
""", encoding="utf-8")
            result = run_launcher(root / "scripts" / "Open-GatewayConsole.bat")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((root / "calls.txt").read_text(encoding="utf-8").splitlines(), [
                "ready:usage", "open:usage:http://127.0.0.1:8001#s=fixture-code",
            ])


if __name__ == "__main__":
    unittest.main()
