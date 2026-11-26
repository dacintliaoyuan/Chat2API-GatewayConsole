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
    [switch]$NoOpen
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

function Install-LocalBinary {
    param([string]$Key, [string]$Destination, [string]$LegacyPath,
        [string]$Staged, [string]$ExpectedHash)

    $legacy = Join-Path $root $LegacyPath
    $lock = Enter-ConsoleResourceLock -Resource ('service:' + $Key) -Owner 'local-deploy'
    try {
        $installed = Test-Path -LiteralPath $Destination -PathType Leaf
        $legacyProcesses = @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($legacy)) -ErrorAction SilentlyContinue |
            Where-Object Path -eq $legacy)
        $replace = -not $installed -or (Get-FileHash -LiteralPath $Destination).Hash -ne $ExpectedHash
        if ($replace -or $legacyProcesses.Count) {
            $backup = Join-Path $receiptDir ('previous-' + [IO.Path]::GetFileName($Destination))
            $previous = if ($installed) { $Destination } elseif (Test-Path -LiteralPath $legacy -PathType Leaf) { $legacy }
            if ($previous) { [IO.File]::Copy($previous, $backup) }

            # The old image is recognized only for this managed stop. The
            # shortcut and watchdog always resolve the installed image.
            $descriptor = (Get-GatewayServiceDescriptors)[$Key]
            $identities = @(Get-GatewayStopIdentities -Descriptor $descriptor |
                Where-Object InstanceScript -eq $descriptor.StartPath)
            $runtimePath = $descriptor.StartPath
            if ($legacyProcesses.Count) {
                foreach ($identity in $identities) {
                    $identity.InstanceScript = $LegacyPath
                }
            }
            try {
                $stop = Stop-GatewayService -Key $Key
                if ($stop.Status -notin @('Stopped', 'AlreadyStopped')) {
                    throw "$Key 停止失败：$($stop.Status) $($stop.Detail)"
                }
            } finally {
                foreach ($identity in $identities) { $identity.InstanceScript = $runtimePath }
            }

            try {
                [IO.File]::Move($Staged, $Destination, $true)
                $start = Start-GatewayService -Key $Key
                if ($start.Status -ne 'Started') { throw "$Key 启动失败：$($start.Status)" }
            } catch {
                $failure = $_
                if (Test-Path -LiteralPath $backup -PathType Leaf) {
                    $stop = Stop-GatewayService -Key $Key
                    if ($stop.Status -notin @('Stopped', 'AlreadyStopped')) {
                        throw "$Key 无法停止失败版本以恢复，备份位于 $backup。$failure"
                    }
                    $restore = Join-Path $receiptDir ('restore-' + [IO.Path]::GetFileName($Destination))
                    [IO.File]::Copy($backup, $restore)
                    [IO.File]::Move($restore, $Destination, $true)
                    $start = Start-GatewayService -Key $Key
                    if ($start.Status -ne 'Started') { throw "$Key 恢复启动失败，备份位于 $backup。$failure" }
                    Write-Host "[部署] $Key 已恢复先前二进制。"
                }
                throw $failure
            }
        } else {
            $start = Start-GatewayService -Key $Key
            if ($start.Status -notin @('Started', 'AlreadyRunning')) { throw "$Key 启动失败：$($start.Status)" }
        }
    } finally {
        Exit-ConsoleResourceLock -Lock $lock
    }
}

function Assert-LocalWebPaths {
    # Directory moves and Vite's output cleanup must stay in this checkout.
    foreach ($path in @($webRoot, $releaseRoot, $stagedWeb, $webDist)) {
        if ((Test-Path -LiteralPath $path) -and
                ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            Stop-Deploy '本机前端托管或预检目录含重解析点，无法安全发布。'
        }
    }
}

# 1) 先在独立目录构建并验证本机生产页。
Assert-LocalWebPaths
if (-not $SkipWebBuild) {
    if (-not (Get-Command npm -ErrorAction SilentlyContinue)) {
        Stop-Deploy '未找到 npm。先安装 Node.js，或加 -SkipWebBuild 复用已有 web/dist。'
    }
    Push-Location $webRoot
    try {
        if (-not (Test-Path (Join-Path $webRoot 'node_modules'))) {
            & npm ci
            if ($LASTEXITCODE -ne 0) { Stop-Deploy 'npm ci 失败。' }
        }
        $env:CONSOLE_PRODUCTION_BUILD = '1'
        $env:CONSOLE_ROLE = 'local'
        $env:CONSOLE_LOCAL_SHARE_RETIRED = '1'
        try {
            & npm run build -- --mode production-local-stage
            if ($LASTEXITCODE -ne 0) { Stop-Deploy '前端构建失败。' }
            & npm run check:local-release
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

# 3) 运行数据目录与控制令牌。网关首次启动也会创建令牌；这里提前准备，
#    让 8001 的会话引导码在首次打开时就能签发。
New-Item -ItemType Directory -Force -Path $dataRoot | Out-Null
$tokenPath = Join-Path $dataRoot 'admin-control-token'
if (-not (Test-Path -LiteralPath $tokenPath)) {
    $bytes = [Security.Cryptography.RandomNumberGenerator]::GetBytes(32)
    $token = [Convert]::ToBase64String($bytes).Replace('+', '-').Replace('/', '_').TrimEnd('=')
    [IO.File]::WriteAllText($tokenPath, $token, [Text.UTF8Encoding]::new($false))
}

# 4) 校验并暂存整批产物，随后逐项切换本机服务。
foreach ($path in @($dataRoot, (Split-Path -Parent $receiptRoot), $receiptRoot,
        (Split-Path -Parent (Resolve-GatewayStartPath -Key chat2api)))) {
    if ((Test-Path -LiteralPath $path) -and
            ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Stop-Deploy "本机部署目录含重解析点：$path"
    }
}
if ((git -C $root rev-parse HEAD) -ne $revision) { Stop-Deploy '构建期间源码提交发生变化。' }
$sourceTree = if ($SkipWebBuild) { $webDist } else { $stagedWeb }
$identity = Get-Content -LiteralPath (Join-Path $sourceTree 'candidate-build.json') -Raw | ConvertFrom-Json
if ($identity.role -ne 'local' -or $identity.line -ne 'production' -or
        (-not $SkipWebBuild -and $identity.gitHead -ne $revision)) {
    Stop-Deploy '本机前端构建标记与部署请求不一致。'
}
$receiptDir = Join-Path $receiptRoot ('local-release-{0}-{1}' -f (Get-Date -Format 'yyyyMMdd-HHmmss'), $PID)
[void][IO.Directory]::CreateDirectory($receiptDir)
$expectedFile = Join-Path $receiptDir 'expected.json'
$reportFile = Join-Path $receiptDir 'observed.json'
$binaries = [ordered]@{}
foreach ($key in @('chat2api', 'usage')) {
    $destination = Resolve-GatewayStartPath -Key $key
    $leaf = [IO.Path]::GetFileName($destination)
    $legacy = 'rust\target\release\' + $leaf
    $source = if (-not $SkipRustBuild) { Join-Path $cargoTarget ('release\' + $leaf) }
        elseif (Test-Path -LiteralPath $destination -PathType Leaf) { $destination }
        else { Join-Path $root $legacy }
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        Stop-Deploy "缺少 $key 二进制：$source。请执行完整部署。"
    }
    [void][IO.Directory]::CreateDirectory((Split-Path -Parent $destination))
    $staged = Join-Path $receiptDir $leaf
    [IO.File]::Copy($source, $staged)
    $hash = (Get-FileHash -LiteralPath $source).Hash
    if ((Get-FileHash -LiteralPath $staged).Hash -ne $hash) {
        Stop-Deploy "$key 暂存二进制哈希不一致。"
    }
    $binaries[$key] = @{ Destination = $destination; LegacyPath = $legacy; Staged = $staged; ExpectedHash = $hash }
}
[ordered]@{
    schema = 1; checkout_commit = $revision; build_inputs_dirty = $dirty
    rust_built_this_run = -not $SkipRustBuild; web_built_this_run = -not $SkipWebBuild
    gateway_sha256 = $binaries['chat2api'].ExpectedHash
    console_sha256 = $binaries['usage'].ExpectedHash
    web_source_hash = $identity.sourceHash; web_git_head = $identity.gitHead
} | ConvertTo-Json | Set-Content -LiteralPath $expectedFile -Encoding UTF8

foreach ($key in $binaries.Keys) {
    $binary = $binaries[$key]
    Install-LocalBinary -Key $key @binary
}

# 5) 发布已通过浏览器验收的同一份前端，并核对运行中的产物。
$backupWeb = $null
if (-not $SkipWebBuild) {
    Assert-LocalWebPaths
    if (Test-Path -LiteralPath $webDist) {
        $backupWeb = Join-Path $receiptDir 'previous-web'
        [IO.Directory]::Move((Resolve-Path -LiteralPath $webDist).Path, $backupWeb)
    }
    try { [IO.Directory]::Move((Resolve-Path -LiteralPath $stagedWeb).Path, $webDist) }
    catch {
        if ($backupWeb) { [IO.Directory]::Move($backupWeb, $webDist) }
        throw
    }
}

$shellExe = (Get-Process -Id $PID).Path
try {
    & $shellExe -NoProfile -File (Join-Path $PSScriptRoot 'verify-local-release.ps1') -Manifest $expectedFile |
        Set-Content -LiteralPath $reportFile -Encoding UTF8
    if ($LASTEXITCODE -ne 0) { throw '运行产物验收失败。' }
} catch {
    if (-not $SkipWebBuild) {
        Assert-LocalWebPaths
        [IO.Directory]::Move($webDist, (Join-Path $receiptDir 'failed-web'))
        if ($backupWeb) { [IO.Directory]::Move($backupWeb, $webDist) }
    }
    Stop-Deploy "运行产物验收失败，见 $reportFile"
}
Write-Host "[部署] 核验记录：$reportFile"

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
