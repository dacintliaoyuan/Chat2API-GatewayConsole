[CmdletBinding()]
param(
    [ValidateSet("Headless", "Full", "Gateway")]
    [string]$Mode = "Headless",
    [string]$EvidenceRoot = "",
    [string]$CargoTargetDir = ""
)

$ErrorActionPreference = "Stop"
# 与 Linux CI 共用逐个测试程序取证的入口，保留既有的参数和输出路径。
$arguments = @("-X", "utf8", (Join-Path $PSScriptRoot "check_desktop_acceptance.py"),
               "--mode", $Mode.ToLowerInvariant())
if ($EvidenceRoot) { $arguments += @("--evidence-root", $EvidenceRoot) }
if ($CargoTargetDir) { $arguments += @("--target-dir", $CargoTargetDir) }
& python @arguments
exit $LASTEXITCODE
