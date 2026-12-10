# 一键部署本机网关（Rust 8000/8001）。
#
# 新克隆的机器上运行一次即可：检查工具链、构建 Rust release 二进制、构建
# web/dist、准备 data/ 与控制令牌、启动 8000 与 8001、创建/修复桌面快捷方式，
# 最后打开控制台。桌面快捷方式走独立的日常打开入口。
#
param(
    [switch]$SkipRustBuild,
    [switch]$SkipWebBuild,
    [switch]$SkipShortcut,
    [switch]$NoOpen,
    [string]$Resume,
    [ValidateNotNullOrEmpty()][string]$Model = 'DeepSeek-V4.1-Flash-1017'
)

Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$rustRoot = Join-Path $root 'rust'
$webRoot = Join-Path $root 'web'
$dataRoot = Join-Path $root 'data'
$localEntry = Join-Path $root 'scripts\Open-GatewayConsole.ps1'
$webDist = Join-Path $webRoot 'dist'
$releaseRoot = Join-Path $webRoot 'release'
$stagedWeb = Join-Path $releaseRoot 'staged-local'
$receiptRoot = Join-Path $dataRoot 'runtime\releases'
$cargoTarget = Join-Path $rustRoot 'target\local-deploy-build'
. (Join-Path $root 'lib\gateway-runtime.ps1')
. (Join-Path $root 'lib\console-runtime-bridge.ps1')
. (Join-Path $root 'lib/local-release-files.ps1')
. (Join-Path $root 'lib/local-release-activation.ps1')
Enable-GatewayDesiredState
foreach ($entry in Get-GatewayProxyEnvironment) {
    Set-Item -LiteralPath "Env:$($entry.Name)" -Value $entry.Value
}
$revision = git -C $root rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $revision -notmatch '^[0-9a-f]{40}$') { throw '无法读取发布源码提交。' }
$dirty = @(git -C $root status --porcelain -- web rust).Count -gt 0

function Stop-Deploy {
    param([string]$Message)
    [Console]::Error.WriteLine("[部署] $Message")
    exit 1
}

function Invoke-LocalReleaseBuild {
    # 1) 先在独立目录构建并验证本机生产页。
    Assert-LocalReleasePaths @($webRoot, $releaseRoot, $stagedWeb, $webDist)
    if (-not $SkipWebBuild) {
        $npm = Get-Command npm -ErrorAction SilentlyContinue
        if (-not $npm) {
            Stop-Deploy '未找到 npm。先安装 Node.js，或加 -SkipWebBuild 复用已有 web/dist。'
        }
        # PowerShell 7.7's native argument passing splits the `--mode=` argument
        # that follows `--` and hands npm an unknown `--mode` flag, so the
        # space-separated form cannot be used. The `.cmd` sibling is preferred
        # because cmd passes the argument through untouched; a PATH-provided
        # `.ps1`/`.bat` shim (the release tests install one) has no `.cmd`
        # sibling and is used as-is.
        $npmCmd = $npm.Source
        $npmCmdSibling = Join-Path (Split-Path -Parent $npm.Source) 'npm.cmd'
        if ($npm.Source -and [IO.Path]::GetExtension($npm.Source) -ne '.cmd' -and
                (Test-Path -LiteralPath $npmCmdSibling -PathType Leaf)) {
            $npmCmd = $npmCmdSibling
        }
        Push-Location $webRoot
        try {
            if (-not (Test-Path (Join-Path $webRoot 'node_modules'))) {
                & $npmCmd ci
                if ($LASTEXITCODE -ne 0) { Stop-Deploy 'npm ci 失败。' }
            }
            $env:CONSOLE_PRODUCTION_BUILD = '1'
            $env:CONSOLE_ROLE = 'local'
            $env:CONSOLE_LOCAL_SHARE_RETIRED = '1'
            try {
                & $npmCmd run build -- --mode=production-local-stage
                if ($LASTEXITCODE -ne 0) { Stop-Deploy '前端构建失败。' }
                & $npmCmd run check:local-release
                if ($LASTEXITCODE -ne 0) { Stop-Deploy '隔离端口上的生产页面验收失败。' }
            } finally {
                Remove-Item Env:CONSOLE_PRODUCTION_BUILD -ErrorAction SilentlyContinue
                Remove-Item Env:CONSOLE_ROLE -ErrorAction SilentlyContinue
                Remove-Item Env:CONSOLE_LOCAL_SHARE_RETIRED -ErrorAction SilentlyContinue
            }
        } finally {
            Pop-Location
        }
    }

    # 2) 构建目录独立于已安装二进制，也避开迁移前仍在运行的旧 release。
    if (-not $SkipRustBuild) {
        if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
            Stop-Deploy '未找到 cargo。先安装 Rust 工具链（https://rustup.rs），或加 -SkipRustBuild 复用已安装的二进制。'
        }
        & cargo build --locked --release --manifest-path (Join-Path $rustRoot 'Cargo.toml') `
            --target-dir $cargoTarget -p um-gateway -p um-console
        if ($LASTEXITCODE -ne 0) { Stop-Deploy 'Rust release 构建失败。' }
    }
}

function New-LocalReleaseReceipt {
    param([string]$Receipt)
    Invoke-LocalReleaseBuild | Out-Host
    if ((git -C $root rev-parse HEAD) -ne $revision) { Stop-Deploy '构建期间源码提交发生变化。' }

    $sourceTree = if ($SkipWebBuild) { $webDist } else { $stagedWeb }
    $webHash = Get-LocalWebTreeHash -Path $sourceTree
    $identity = Get-Content -LiteralPath (Join-Path $sourceTree 'candidate-build.json') -Raw | ConvertFrom-Json
    if ($identity.role -ne 'local' -or $identity.line -ne 'production' -or $identity.sourceHash -notmatch '^[0-9a-f]{64}$' -or
            (-not $SkipWebBuild -and $identity.gitHead -ne $revision)) {
        Stop-Deploy '本机前端构建标记与部署请求不一致。'
    }

    [void][IO.Directory]::CreateDirectory($Receipt)
    Copy-Item -LiteralPath $sourceTree -Destination (Join-Path $Receipt 'candidate-web') -Recurse
    $hashes = @{}
    foreach ($key in @('chat2api', 'usage')) {
        $destination = Resolve-GatewayStartPath -Key $key
        $leaf = [IO.Path]::GetFileName($destination)
        $legacy = Join-Path $root ('rust\target\release\' + $leaf)
        $source = if (-not $SkipRustBuild) { Join-Path $cargoTarget ('release\' + $leaf) }
            elseif ([IO.File]::Exists($destination)) { $destination }
            else { $legacy }
        if (-not [IO.File]::Exists($source)) { Stop-Deploy "缺少 $key 二进制：$source。请执行完整部署。" }
        Assert-LocalReleasePaths @($source)
        $hashes[$key] = (Get-FileHash -LiteralPath $source).Hash
        [IO.File]::Copy($source, (Join-Path $Receipt $leaf))
    }
    return [ordered]@{
        schema = 2; checkout_root = $root; checkout_commit = $revision; build_inputs_dirty = $dirty
        rust_built_this_run = -not $SkipRustBuild; web_built_this_run = -not $SkipWebBuild
        gateway_sha256 = $hashes['chat2api']; console_sha256 = $hashes['usage']
        web_source_hash = $identity.sourceHash; web_git_head = $identity.gitHead; web_tree_sha256 = $webHash
        completion_model = $Model
    }
}

function Confirm-LocalReleaseCandidate {
    param([string]$Receipt, $Expected)
    $gateway = Join-Path $Receipt ([IO.Path]::GetFileName((Resolve-GatewayStartPath -Key 'chat2api')))
    $console = Join-Path $Receipt ([IO.Path]::GetFileName((Resolve-GatewayStartPath -Key 'usage')))
    $web = Join-Path $Receipt 'candidate-web'
    Assert-LocalReleasePaths @($gateway, $console, $web)
    if ((Get-FileHash -LiteralPath $gateway).Hash -ne $Expected.gateway_sha256 -or
            (Get-FileHash -LiteralPath $console).Hash -ne $Expected.console_sha256 -or
            (Get-LocalWebTreeHash -Path $web) -ne $Expected.web_tree_sha256) {
        Stop-Deploy '暂存产物与发布清单不一致。'
    }
}

function Save-LocalReleaseReport {
    Write-LocalReleaseJson -Path (Join-Path $attempt 'observed.json') -Value $report
    Write-LocalReleaseJson -Path $reportFile -Value $report
}

if ($Resume -and ($Resume -cnotmatch '^local-release-\d{8}-\d{6}-\d+$' -or
        $SkipRustBuild -or $SkipWebBuild -or $PSBoundParameters.ContainsKey('Model'))) {
    Stop-Deploy '继续发布只接受原批次名，沿用该批次的候选产物和验收模型。'
}
Assert-LocalReleasePaths @($dataRoot, (Join-Path $dataRoot 'console-locks'), (Split-Path -Parent $receiptRoot), $receiptRoot,
    $webRoot, $webDist, (Split-Path -Parent (Resolve-GatewayStartPath -Key 'chat2api')))

$releaseLock = Enter-ConsoleResourceLock -Resource 'release:local' -Owner 'local-deploy'
try {
    $name = if ($Resume) { $Resume } else { 'local-release-{0}-{1}' -f (Get-Date -Format 'yyyyMMdd-HHmmss'), $PID }
    $receiptDir = Join-Path $receiptRoot $name
    $expectedFile = Join-Path $receiptDir 'expected.json'
    $reportFile = Join-Path $receiptDir 'observed.json'
    Assert-LocalReleasePaths @($receiptDir, $expectedFile, $reportFile)

    $prior = $null
    if ($Resume) {
        $expected = Get-Content -LiteralPath $expectedFile -Raw | ConvertFrom-Json
        $prior = Get-Content -LiteralPath $reportFile -Raw | ConvertFrom-Json
        if ($expected.schema -ne 2 -or $expected.checkout_root -ne $root -or $prior.schema -ne 2 -or
                $prior.release -cne $name -or -not $prior.resume_allowed -or
                $prior.status -notin @('paused_um', 'console_reverted', 'resume_blocked') -or
                (Get-FileHash -LiteralPath $expectedFile).Hash -ne $prior.manifest_sha256) {
            Stop-Deploy '指定发布记录无法继续。'
        }
    } else {
        $expected = New-LocalReleaseReceipt -Receipt $receiptDir
        Write-LocalReleaseJson -Path $expectedFile -Value $expected
    }
    Confirm-LocalReleaseCandidate -Receipt $receiptDir -Expected $expected

    # 网关也能首次创建控制令牌。提前准备它以便 8001 首次签发会话引导码。
    $tokenPath = Join-Path $dataRoot 'admin-control-token'
    Assert-LocalReleasePaths @($tokenPath)
    if (-not (Test-Path -LiteralPath $tokenPath)) {
        $bytes = [byte[]]::new(32)
        $random = [Security.Cryptography.RandomNumberGenerator]::Create()
        try { $random.GetBytes($bytes) } finally { $random.Dispose() }
        $token = [Convert]::ToBase64String($bytes).Replace('+', '-').Replace('/', '_').TrimEnd('=')
        [IO.File]::WriteAllText($tokenPath, $token, [Text.UTF8Encoding]::new($false))
    }
    [void][IO.Directory]::CreateDirectory((Split-Path -Parent (Resolve-GatewayStartPath -Key 'chat2api')))

    $attempt = Join-Path $receiptDir ('attempt-{0}-{1}' -f (Get-Date -Format 'yyyyMMdd-HHmmssfff'), $PID)
    [void][IO.Directory]::CreateDirectory($attempt)
    $report = [ordered]@{
        schema = 2; release = $name; status = 'in_progress'; ok = $false; resume_allowed = $false
        manifest_sha256 = (Get-FileHash -LiteralPath $expectedFile).Hash
        attempt = [IO.Path]::GetFileName($attempt)
        gateway = if ($prior) { $prior.gateway } else { [ordered]@{ status = 'not_started' } }
        gateway_revalidation = $null
        console = if ($prior) { $prior.console } else { [ordered]@{ status = 'not_started' } }
    }
    Save-LocalReleaseReport
    $gateway = Invoke-LocalReleaseUnit -Key 'chat2api' -Unit Gateway -Attempt $attempt -Receipt $receiptDir `
        -Manifest $expectedFile -Expected $expected -Revalidate:([bool]$Resume)
    if ($Resume) { $report.gateway_revalidation = $gateway }
    if (-not $prior -or ($prior.gateway.status -ne 'passed' -and $gateway.status -eq 'passed')) { $report.gateway = $gateway }
    if ($gateway.status -ne 'passed') {
        if ($gateway.status -eq 'pending_um') {
            $report.status = 'paused_um'
            $report.resume_allowed = $true
            Save-LocalReleaseReport
            Write-Host "[部署] UM 暂时不可用，保留候选。待恢复后用 -Resume $name 继续。记录：$reportFile"
            exit 2
        }
        $report.status = if ($Resume) { 'resume_blocked' } else { 'gateway_failed' }
        $report.resume_allowed = [bool]$Resume
        Save-LocalReleaseReport
        Stop-Deploy "8000 未通过验收，见 $reportFile"
    }
    Save-LocalReleaseReport

    $report.console = Invoke-LocalReleaseUnit -Key 'usage' -Unit Console -Attempt $attempt -Receipt $receiptDir `
        -Manifest $expectedFile -Expected $expected -Dist $webDist
    $report.ok = $report.console.status -eq 'passed'
    $report.resume_allowed = $report.console.status -eq 'reverted'
    $report.status = if ($report.ok) { 'passed' } elseif ($report.resume_allowed) { 'console_reverted' } else { 'console_failed' }
    Save-LocalReleaseReport
    if (-not $report.ok) {
        $retry = if ($report.resume_allowed) { " 用 -Resume $name 重试该批发布。" }
        Stop-Deploy "8001 未通过验收，见 $reportFile。$retry"
    }
    Write-Host "[部署] 核验记录：$reportFile"
} finally { Exit-ConsoleResourceLock -Lock $releaseLock }

# 6) 桌面快捷方式：不存在时用云端图标创建；已存在时修复指向已移动旧路径的
#    目标，并把图标换成云端图标；名字不改。
if (-not $SkipShortcut) {
    $desktop = [Environment]::GetFolderPath('Desktop')
    if ([string]::IsNullOrWhiteSpace($desktop) -or
            -not (Test-Path -LiteralPath $desktop -PathType Container)) {
        Stop-Deploy "桌面目录不存在：$desktop"
    }
    $shell = New-Object -ComObject WScript.Shell
    $localShortcutPath = Join-Path $desktop '本地控制台.lnk'
    $localTarget = Join-Path $root 'scripts\Open-GatewayConsole.bat'
    $localIcon = Join-Path $root 'assets\UM云端控制台.ico'
    if (Test-Path -LiteralPath $localShortcutPath) {
        $shortcut = $shell.CreateShortcut($localShortcutPath)
        $oldTargets = @(
            (Join-Path $root 'Open-GatewayConsole.bat')
            (Join-Path $root '一键部署本机网关.bat')
        )
        $changed = $false
        if ($shortcut.TargetPath -in $oldTargets) {
            $shortcut.TargetPath = $localTarget
            $shortcut.WorkingDirectory = $root
            $shortcut.Description = '打开本机 UM 网关控制台'
            $changed = $true
        }
        if ($shortcut.IconLocation -notlike "$localIcon,*") {
            $shortcut.IconLocation = $localIcon + ',0'
            $changed = $true
        }
        if ($changed) { $shortcut.Save() }
    } else {
        $shortcut = $shell.CreateShortcut($localShortcutPath)
        $shortcut.TargetPath = $localTarget
        $shortcut.IconLocation = $localIcon + ',0'
        $shortcut.WorkingDirectory = $root
        $shortcut.Description = '打开本机 UM 网关控制台'
        $shortcut.Save()
    }
    # 云端入口已收进 cloud/：只修复指向旧根路径的云端快捷方式，不新建、不改名字和图标。
    $cloudShortcutPath = Join-Path $desktop '云端控制台.lnk'
    if (Test-Path -LiteralPath $cloudShortcutPath) {
        $cloudShortcut = $shell.CreateShortcut($cloudShortcutPath)
        if ($cloudShortcut.TargetPath -eq (Join-Path $root 'Open-CloudConsole.bat')) {
            $cloudShortcut.TargetPath = Join-Path $root 'cloud\Open-CloudConsole.bat'
            if ($cloudShortcut.Arguments -match 'CloudConsolePort\s+18096') {
                $cloudShortcut.Arguments = $cloudShortcut.Arguments -replace `
                    'CloudConsolePort\s+18096', 'CloudConsolePort 8002'
            }
            $cloudShortcut.Save()
        }
    }
}

# 7) 打开控制台（复用已启动的服务，并换取一次性引导码）。
if (-not $NoOpen) {
    & $localEntry
    exit $LASTEXITCODE
}
Write-Host '[部署] 本机网关已就绪：http://127.0.0.1:8001/'
exit 0
