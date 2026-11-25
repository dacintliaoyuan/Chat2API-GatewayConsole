# Read-only acceptance of the artifacts and HTTP routes actually serving localhost.
param([string]$Manifest, [switch]$VerifyUm)

Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $root 'lib/gateway-runtime.ps1')
foreach ($entry in Get-GatewayProxyEnvironment) {
    Set-Item -LiteralPath "Env:$($entry.Name)" -Value $entry.Value
}

$errors = [Collections.Generic.List[string]]::new()
$expected = $null
if ($Manifest) {
    $expected = Get-Content -LiteralPath $Manifest -Raw | ConvertFrom-Json
    if ($expected.schema -ne 1) { throw '不支持的本机发布清单版本。' }
}

function Read-ListenerArtifact {
    param([int]$Port, [string]$Key, [string]$Mode, [int]$ExpectedPid = 0)
    try {
        $listener = @(Get-NetTCPConnection -State Listen -LocalAddress 127.0.0.1 -LocalPort $Port -ErrorAction SilentlyContinue)
        if ($listener.Count -ne 1) { throw '回环监听不存在或归属不唯一' }
        $owner = Get-Process -Id $listener[0].OwningProcess
        if ($ExpectedPid -and $owner.Id -ne $ExpectedPid) { throw '监听 PID 与 worker 端口文件不一致' }
        $exe = Get-Item -LiteralPath $owner.Path
        $command = Get-CimInstance Win32_Process -Filter ('ProcessId={0}' -f $owner.Id)
        if ($exe.FullName -ne (Resolve-GatewayStartPath -Key $Key) -or
                $command.CommandLine -notmatch ('(?:^|\s)--mode\s+{0}(?:\s|$)' -f $Mode)) {
            throw '监听进程的可执行文件或启动模式不匹配'
        }
        if ($exe.LastWriteTimeUtc -gt $owner.StartTime.ToUniversalTime()) {
            throw '磁盘文件比运行中的进程新，无法把其哈希归给该进程'
        }
        [pscustomobject]@{
            pid = $owner.Id; port = $Port; mode = $Mode; path = $exe.FullName
            started = $owner.StartTime.ToString('o'); sha256 = (Get-FileHash -LiteralPath $exe.FullName).Hash
        }
    } catch {
        $errors.Add(('{0} {1}：{2}' -f $Key, $Mode, $_.Exception.Message))
        $null
    }
}

function Read-LocalRoute {
    param([int]$Port, [string]$Path)
    try {
        $response = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:$Port$Path" -TimeoutSec 6 -MaximumRedirection 0
        return @{ status = [int]$response.StatusCode; response = $response }
    } catch {
        $reply = $_.Exception.PSObject.Properties['Response']
        $status = if ($reply -and $reply.Value) { [int]$reply.Value.StatusCode } else { $null }
        return @{ status = $status; response = $null }
    }
}

function Confirm-Route {
    param([int]$Port, [string]$Path)
    $result = Read-LocalRoute -Port $Port -Path $Path
    $routes["$Port$Path"] = $result.status
    if ($result.status -ne 200) { $errors.Add(('{0}{1} 未返回 HTTP 200' -f $Port, $Path)) }
    return $result.response
}

function Confirm-ServedAsset {
    param([string]$Path, [string]$File)
    $response = Confirm-Route -Port 8001 -Path $Path
    if ($null -eq $response) { return }
    $algorithm = [Security.Cryptography.SHA256]::Create()
    try { $servedHash = [BitConverter]::ToString($algorithm.ComputeHash($response.RawContentStream.ToArray())).Replace('-', '') }
    finally { $algorithm.Dispose() }
    if ($servedHash -ne (Get-FileHash -LiteralPath $File).Hash) {
        $errors.Add("8001 返回的 $Path 与托管目录文件不一致")
    }
}

$routes = [ordered]@{}
$ingress = Read-ListenerArtifact -Port 8000 -Key 'chat2api' -Mode 'ingress'
$console = Read-ListenerArtifact -Port 8001 -Key 'usage' -Mode 'production'
$worker = $null
try {
    $desc = (Get-GatewayServiceDescriptors)['chat2api']
    $published = Get-Content -LiteralPath (Get-GatewayWorkerPortFilePath -Descriptor $desc)
    if (@($published).Count -ne 2 -or [int]$published[0] -lt 1 -or [int]$published[0] -gt 65535 -or [int]$published[1] -le 0) {
        throw 'worker 端口文件必须有有效端口和 PID'
    }
    $worker = Read-ListenerArtifact -Port ([int]$published[0]) -Key 'chat2api' -Mode 'worker' -ExpectedPid ([int]$published[1])
} catch {
    $errors.Add('无法核对 worker 的端口和 PID')
}

$desired = Read-GatewayDesiredState -Key 'chat2api'
$boot = Get-GatewayBootIdentity
$intentMatches = $null -ne $desired -and $desired.state -eq 'running' -and $boot -and
    $desired.PSObject.Properties['boot_id'] -and $desired.boot_id -eq $boot
if (-not $intentMatches) { $errors.Add('8000 没有当前开机周期的运行意图') }

[void](Confirm-Route -Port 8000 -Path '/health')
[void](Confirm-Route -Port 8001 -Path '/health')
$faults = Confirm-Route -Port 8001 -Path '/gw/usagesrv/api/console/um/upstream-faults'
if ($null -ne $faults) {
    try {
        $faultsPayload = $faults.Content | ConvertFrom-Json
        if ($faultsPayload.status -ne 'ok' -or $faultsPayload.history -isnot [array]) { throw 'bad response' }
    } catch { $errors.Add('8001 上游故障接口的响应结构无效') }
}
if ($VerifyUm) {
    [void](Confirm-Route -Port 8000 -Path '/ready')
    [void](Confirm-Route -Port 8000 -Path '/v1/models')
}

$web = $null
try {
    $dist = Join-Path $root 'web/dist'
    $identity = Get-Content -LiteralPath (Join-Path $dist 'candidate-build.json') -Raw | ConvertFrom-Json
    if ($identity.role -ne 'local' -or $identity.line -ne 'production' -or $identity.sourceHash -notmatch '^[0-9a-f]{64}$') {
        throw '需要有效的 local 生产构建标记'
    }
    $index = Join-Path $dist 'index.html'
    Confirm-ServedAsset -Path '/' -File $index
    $entry = [regex]::Match([IO.File]::ReadAllText($index), '<script\b[^>]+src="(?<asset>/assets/[\w.-]+\.js)"').Groups['asset'].Value
    if (-not $entry) { throw '首页缺少构建后的 JS 入口' }
    Confirm-ServedAsset -Path $entry -File (Join-Path $dist $entry.TrimStart('/'))
    $web = [ordered]@{ role = $identity.role; line = $identity.line; git_head = $identity.gitHead; source_hash = $identity.sourceHash; entry = $entry }
} catch {
    $errors.Add(('8001 前端产物核对失败：{0}' -f $_.Exception.Message))
}

if ($null -ne $expected) {
    if ($null -eq $ingress -or $null -eq $worker -or $ingress.sha256 -ne $expected.gateway_sha256 -or $worker.sha256 -ne $expected.gateway_sha256) {
        $errors.Add('8000 入口或 worker 的哈希与发布清单未对齐')
    }
    if ($null -eq $console -or $console.sha256 -ne $expected.console_sha256) {
        $errors.Add('8001 后端哈希与发布清单未对齐')
    }
    if ($null -eq $web -or $web.source_hash -ne $expected.web_source_hash -or $web.git_head -cne $expected.web_git_head) {
        $errors.Add('8001 前端构建标记与发布清单未对齐')
    }
}

foreach ($artifact in @($ingress, $worker, $console)) {
    if ($null -eq $artifact) { continue }
    $owner = @(Get-NetTCPConnection -State Listen -LocalAddress 127.0.0.1 -LocalPort $artifact.port -ErrorAction SilentlyContinue)
    if ($owner.Count -ne 1 -or $owner[0].OwningProcess -ne $artifact.pid) {
        $errors.Add("$($artifact.mode) 的监听进程在核验期间发生变化")
    }
}

[ordered]@{
    ok = $errors.Count -eq 0
    scope = if ($Manifest) { 'checked_against_manifest' } else { 'installed_observation' }
    observed_at = [DateTimeOffset]::UtcNow.ToOffset([TimeSpan]::FromHours(8)).ToString('o')
    checkout_commit = (git -C $root rev-parse HEAD)
    expected = $expected; ingress = $ingress; worker = $worker; console = $console; web = $web
    running_intent = [bool]$intentMatches; http = $routes; errors = @($errors)
} | ConvertTo-Json -Depth 8
if ($errors.Count) { exit 1 }
