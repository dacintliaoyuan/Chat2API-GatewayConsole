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
$dirty = [bool](& git -C $repo status --porcelain)
$matrix = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $repo "desktop/acceptance/178-matrix.json") | ConvertFrom-Json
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

# Cargo reports each passing case under a named test binary. Do not count
# ignored cases or assume a story passed because its suite exists.
$passed = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
$ignored = 0
$failed = 0
$suite = ""
foreach ($line in (Get-Content -LiteralPath $testLog)) {
    if ($line -match '^\s*Running (?:unittests )?(?:src|tests)[\\/]([A-Za-z0-9_]+)\.rs\s') {
        $suite = $Matches[1]
    } elseif ($line -match '^test (.+) \.\.\. ok$') {
        [void]$passed.Add("$($suite)::$($Matches[1])")
    } elseif ($line -match '^test .+ \.\.\. ignored') {
        $ignored++
    } elseif ($line -match '^test .+ \.\.\. FAILED') {
        $failed++
    }
}
$expected = @($matrix.stories.automation | Where-Object {
    $Mode -eq "Full" -or $_ -like "acceptance_178::*"
} | Sort-Object -Unique)
$missing = @($expected | Where-Object { !$passed.Contains($_) })
$summary = [ordered]@{
    ticket = 200
    parent = 178
    mode = $Mode
    branch = $branch
    head = $head
    working_tree_modified = $dirty
    passed = $passed.Count
    ignored = $ignored
    failed = $failed
    expected_cases = $expected.Count
    missing_cases = $missing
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
if ($missing.Count -or !$expected.Count) {
    Write-Error "验收矩阵与实际通过的用例不匹配，请查看 $summaryPath"
    exit 1
}
exit $lineEndingExit
