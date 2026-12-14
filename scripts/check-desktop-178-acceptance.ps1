[CmdletBinding()]
param(
    [ValidateSet("Headless", "Full")]
    [string]$Mode = "Headless",
    [string]$EvidenceRoot = "",
    [string]$CargoTargetDir = ""
)

$ErrorActionPreference = "Stop"
$repo = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
if ([string]::IsNullOrWhiteSpace($EvidenceRoot)) {
    $EvidenceRoot = Join-Path $repo "tmp/desktop-178"
}
if ([string]::IsNullOrWhiteSpace($CargoTargetDir)) {
    $CargoTargetDir = Join-Path $EvidenceRoot "cargo"
}
$evidence = [System.IO.Path]::GetFullPath($EvidenceRoot)
$target = [System.IO.Path]::GetFullPath($CargoTargetDir)
New-Item -ItemType Directory -Force -Path $evidence | Out-Null
New-Item -ItemType Directory -Force -Path $target | Out-Null

$branch = (& git -C $repo branch --show-current).Trim()
$head = (& git -C $repo rev-parse HEAD).Trim()
$shortHead = (& git -C $repo rev-parse --short HEAD).Trim()
$started = [DateTimeOffset]::UtcNow.ToString("o")
$modeKey = $Mode.ToLowerInvariant()
$testLog = Join-Path $evidence "$modeKey-test.log"
$lineEndingLog = Join-Path $evidence "$modeKey-line-endings.log"
$summaryPath = Join-Path $evidence "$modeKey-summary.json"

$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_TEST_DEBUG = "0"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
$env:CARGO_TARGET_DIR = $target

$cargoArgs = if ($Mode -eq "Full") {
    @(
        "test",
        "-j", "2",
        "--manifest-path", "desktop/Cargo.toml",
        "--lib",
        "--tests"
    )
} else {
    @(
        "test",
        "-j", "2",
        "--manifest-path", "desktop/Cargo.toml",
        "--test", "acceptance_178"
    )
}

Push-Location $repo
$nativeErrorAction = $ErrorActionPreference
try {
    $ErrorActionPreference = "Continue"
    & cargo @cargoArgs *> $testLog
    $testExit = $LASTEXITCODE

    & python scripts/check_line_endings.py *> $lineEndingLog
    $lineEndingExit = $LASTEXITCODE
} finally {
    $ErrorActionPreference = $nativeErrorAction
    Pop-Location
}

$summary = [ordered]@{
    ticket = 200
    parent = 178
    mode = $Mode
    branch = $branch
    head = $head
    short_head = $shortHead
    started_utc = $started
    finished_utc = [DateTimeOffset]::UtcNow.ToString("o")
    repository = $repo
    evidence_root = $evidence
    cargo_target_dir = $target
    command = "cargo $($cargoArgs -join ' ')"
    test_exit = $testExit
    line_endings_exit = $lineEndingExit
    test_log = $testLog
    line_endings_log = $lineEndingLog
    interactive_ui_started = $false
    production_services_touched = $false
    real_accounts_touched = $false
    real_registry_touched = $false
}
$summary | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $summaryPath -Encoding utf8
$summary | Format-List

if ($testExit -ne 0) {
    exit $testExit
}
exit $lineEndingExit
