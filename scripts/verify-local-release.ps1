# 核对实际提供服务的本机产物。仅部署脚本传入 CompletionModel 发起模型请求。
param(
    [string]$Manifest,
    [switch]$VerifyUm,
    [ValidateSet('All', 'Gateway', 'Console')][string]$Unit = 'All',
    [string]$CompletionModel
)

Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $root 'lib/gateway-runtime.ps1')
. (Join-Path $root 'lib/local-release-files.ps1')
foreach ($entry in Get-GatewayProxyEnvironment) {
    Set-Item -LiteralPath "Env:$($entry.Name)" -Value $entry.Value
}

$errors = [Collections.Generic.List[string]]::new()
$expected = $null
if ($Manifest) {
    $expected = Get-Content -LiteralPath $Manifest -Raw | ConvertFrom-Json
    if ($expected.schema -notin @(1, 2)) { throw '不支持的本机发布清单版本。' }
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
    param([int]$Port, [string]$Path, [hashtable]$Request = @{}, [int]$Timeout = 6)
    try {
        $response = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:$Port$Path" -TimeoutSec $Timeout -MaximumRedirection 0 @Request
        return @{ status = [int]$response.StatusCode; response = $response; body = $response.Content; timeout = $false }
    } catch {
        $exception = $_.Exception
        $reply = $_.Exception.PSObject.Properties['Response']
        $status = if ($reply -and $reply.Value) { [int]$reply.Value.StatusCode } else { $null }
        $body = if ($_.ErrorDetails) { $_.ErrorDetails.Message }
        if ($status -and -not $body -and $reply.Value -is [Net.HttpWebResponse]) {
            try {
                $reader = [IO.StreamReader]::new($reply.Value.GetResponseStream())
                try { $body = $reader.ReadToEnd() } finally { $reader.Dispose() }
            } catch { $body = $null }
        }
        $timedOut = $exception -is [OperationCanceledException] -or
            ($exception -is [Net.WebException] -and $exception.Status -eq [Net.WebExceptionStatus]::Timeout)
        return @{ status = $status; response = $null; body = $body; timeout = $timedOut }
    }
}

function Confirm-Route {
    param([int]$Port, [string]$Path)
    $result = Read-LocalRoute -Port $Port -Path $Path
    $routes["$Port$Path"] = $result.status
    if ($result.status -ne 200) { $errors.Add(('{0}{1} 未返回 HTTP 200' -f $Port, $Path)) }
    if ($result.status -eq 200) { return $result.response }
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

function Set-ReleaseUpstreamStreamOutage {
    param($ErrorBody, $Result)
    if ($ErrorBody -isnot [pscustomobject] -or -not $ErrorBody.PSObject.Properties['code'] -or
            $ErrorBody.code -isnot [string] -or $ErrorBody.code -cne 'upstream_stream_error' -or
            -not $ErrorBody.PSObject.Properties['detail']) { return }
    $detail = $ErrorBody.detail
    # Rust 网关在流前 JSON 和流内 SSE 错误中都保留上游原始原因。
    if ($detail -is [pscustomobject] -and $detail.PSObject.Properties['upstream_message'] -and
            $detail.upstream_message -is [string] -and $detail.upstream_message -match '\bno healthy upstream\b') {
        $Result.error_code = $ErrorBody.code
        $Result.upstream_reason = 'no_healthy_upstream'
        $Result.status = 'pending_um'
    }
}

function Read-ReleaseCompletion {
    param([string]$Model)
    $request = @{
        Method = 'Post'; ContentType = 'application/json; charset=utf-8'; Headers = @{ Accept = 'text/event-stream' }
        Body = (@{ model = $Model; stream = $true; max_tokens = 32
            messages = @(@{ role = 'user'; content = 'Reply with OK only.' }) } | ConvertTo-Json -Depth 4 -Compress)
    }
    if ($env:CHAT2API_LOCAL_API_KEY) { $request.Headers.Authorization = 'Bearer ' + $env:CHAT2API_LOCAL_API_KEY }
    $reply = Read-LocalRoute -Port 8000 -Path '/v1/chat/completions' -Request $request -Timeout 90
    $routes['8000/v1/chat/completions'] = $reply.status
    $requestId = if ($null -ne $reply.response) { $reply.response.Headers['X-Request-Id'] -join ', ' }
    $result = [ordered]@{ status = 'failed'; http_status = $reply.status; model = $Model
        request_id = if ($requestId -cmatch '^[A-Za-z0-9_.:-]{1,128}$') { $requestId }
        content_received = $false
        finish_reason = $null; terminal_received = $false; error_code = $null; upstream_status = $null
        upstream_reason = $null; readiness_reason = $null }
    if ($reply.status -ne 200) {
        if ($reply.timeout) { $result.error_code = 'release_probe_timeout' }
        if ($reply.body) {
            try { $errorBody = ($reply.body | ConvertFrom-Json).error } catch { $errorBody = $null }
            if ($errorBody -is [pscustomobject] -and $errorBody.PSObject.Properties['code'] -and
                    $errorBody.code -is [string] -and $errorBody.code -cmatch '^[a-z0-9_]{1,64}$') {
                $result.error_code = $errorBody.code
                $statusProperty = $errorBody.PSObject.Properties['upstream_status']
                if ($statusProperty -and $statusProperty.Value -match '^\d{3}$') { $result.upstream_status = [int]$statusProperty.Value }
            }
            if ($reply.status -eq 502) {
                Set-ReleaseUpstreamStreamOutage -ErrorBody $errorBody -Result $result
                if ($result.status -eq 'pending_um') { return $result }
            }
        }
        if ($result.upstream_status -ge 500 -and $result.upstream_status -le 599 -and
                $result.error_code -in @('upstream_unavailable', 'upstream_timeout', 'request_deadline_exceeded')) {
            $result.status = 'pending_um'
        } elseif ($result.error_code -in @('upstream_unavailable', 'upstream_timeout', 'upstream_recovery_timeout',
                'request_deadline_exceeded', 'release_probe_timeout')) {
            # 传输失败或等待过期也可能源于本机。另查目录，只在有明确上游响应时暂停发布。
            $ready = Read-LocalRoute -Port 8000 -Path '/ready'
            $routes['8000/ready'] = $ready.status
            if ($ready.status -eq 503 -and $ready.body) {
                try {
                    $payload = $ready.body | ConvertFrom-Json
                    if ($payload.status -eq 'not_ready' -and $payload.authentication -eq 'unknown' -and
                            $payload.upstream_status -match '^\d{3}$' -and
                            [int]$payload.upstream_status -ge 500 -and [int]$payload.upstream_status -le 599) {
                        $result.status = 'pending_um'
                        if ($payload.reason -cmatch '^[a-z0-9_]{1,64}$') { $result.readiness_reason = $payload.reason }
                        $result.upstream_status = $payload.upstream_status
                    }
                } catch { $result.status = 'failed' }
            }
        }
        return $result
    }

    $contentType = $reply.response.Headers['Content-Type'] -join ', '
    if ($contentType -notmatch '^text/event-stream(?:\s*;|$)') { return $result }
    if ($reply.body -notmatch '\r?\n\r?\n$') { return $result }
    $events = $reply.body -split '\r?\n\r?\n'
    foreach ($frame in $events) {
        $data = @(foreach ($line in ($frame -split '\r?\n')) {
            if ($line -cmatch '^data: ?(.*)$') { $Matches[1] }
        }) -join "`n"
        if (-not $data) { continue }
        if ($result.terminal_received) { return $result }
        if ($data.Trim() -ceq '[DONE]') {
            $result.terminal_received = $true
            continue
        }
        try {
            $event = $data | ConvertFrom-Json
            if ($event.PSObject.Properties['error']) {
                Set-ReleaseUpstreamStreamOutage -ErrorBody $event.error -Result $result
                return $result
            }
            foreach ($choice in $event.choices) {
                if ($choice.index -ne 0) { continue }
                if ($choice.delta.PSObject.Properties['content'] -and -not [string]::IsNullOrWhiteSpace($choice.delta.content)) {
                    $result.content_received = $true
                }
                if ($choice.finish_reason -in @('stop', 'length')) { $result.finish_reason = $choice.finish_reason }
            }
        } catch { return $result }
    }
    if ($result.content_received -and $result.finish_reason -and $result.terminal_received) {
        $result.status = 'passed'
    }
    return $result
}

$routes = [ordered]@{}
$ingress = $null
$worker = $null
$console = $null
$web = $null
$intentMatches = $null
$completion = $null
if ($Unit -ne 'Console') {
    $ingress = Read-ListenerArtifact -Port 8000 -Key 'chat2api' -Mode 'ingress'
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
    if ($null -ne $expected -and ($null -eq $ingress -or $null -eq $worker -or
            $ingress.sha256 -ne $expected.gateway_sha256 -or $worker.sha256 -ne $expected.gateway_sha256)) {
        $errors.Add('8000 入口或 worker 的哈希与发布清单未对齐')
    }
    if ($CompletionModel -and $errors.Count -eq 0) {
        $completion = Read-ReleaseCompletion -Model $CompletionModel
        if ($completion.status -eq 'failed') { $errors.Add('8000 真实模型请求未返回完整 SSE 输出') }
    }
    if ($VerifyUm) {
        [void](Confirm-Route -Port 8000 -Path '/ready')
        [void](Confirm-Route -Port 8000 -Path '/v1/models')
    }
}

if ($Unit -ne 'Gateway') {
    $console = Read-ListenerArtifact -Port 8001 -Key 'usage' -Mode 'production'
    [void](Confirm-Route -Port 8001 -Path '/health')
    $faults = Confirm-Route -Port 8001 -Path '/gw/usagesrv/api/console/um/upstream-faults'
    if ($null -ne $faults) {
        try {
            $faultsPayload = $faults.Content | ConvertFrom-Json
            if ($faultsPayload.status -ne 'ok' -or $faultsPayload.history -isnot [array]) { throw 'bad response' }
        } catch { $errors.Add('8001 上游故障接口的响应结构无效') }
    }

    try {
        $dist = Join-Path $root 'web/dist'
        $identity = Get-Content -LiteralPath (Join-Path $dist 'candidate-build.json') -Raw | ConvertFrom-Json
        if ($identity.role -ne 'local' -or $identity.line -ne 'production' -or $identity.sourceHash -notmatch '^[0-9a-f]{64}$') {
            throw '需要有效的 local 生产构建标记'
        }
        $index = Join-Path $dist 'index.html'
        $entry = [regex]::Match([IO.File]::ReadAllText($index), '<script\b[^>]+src="(?<asset>/assets/[\w.-]+\.js)"').Groups['asset'].Value
        if (-not $entry) { throw '首页缺少构建后的 JS 入口' }
        $web = [ordered]@{ role = $identity.role; line = $identity.line; git_head = $identity.gitHead
            source_hash = $identity.sourceHash; entry = $entry; tree_sha256 = (Get-LocalWebTreeHash -Path $dist) }
        Confirm-ServedAsset -Path '/' -File $index
        Confirm-ServedAsset -Path $entry -File (Join-Path $dist $entry.TrimStart('/'))
    } catch {
        $errors.Add(('8001 前端产物核对失败：{0}' -f $_.Exception.Message))
    }
    if ($null -ne $expected) {
        if ($null -eq $console -or $console.sha256 -ne $expected.console_sha256) {
            $errors.Add('8001 后端哈希与发布清单未对齐')
        }
        if ($null -eq $web -or $web.source_hash -ne $expected.web_source_hash -or $web.git_head -cne $expected.web_git_head -or
                ($expected.schema -eq 2 -and $web.tree_sha256 -ne $expected.web_tree_sha256)) {
            $errors.Add('8001 前端产物与发布清单未对齐')
        }
    }
}

foreach ($artifact in @($ingress, $worker, $console)) {
    if ($null -eq $artifact) { continue }
    $owner = @(Get-NetTCPConnection -State Listen -LocalAddress 127.0.0.1 -LocalPort $artifact.port -ErrorAction SilentlyContinue)
    if ($owner.Count -ne 1 -or $owner[0].OwningProcess -ne $artifact.pid) {
        $errors.Add("$($artifact.mode) 的监听进程在核验期间发生变化")
    }
}

$status = if ($errors.Count) { 'failed' }
    elseif ($null -ne $completion -and $completion.status -eq 'pending_um') { 'pending_um' }
    else { 'passed' }
[ordered]@{
    ok = $status -eq 'passed'; status = $status; unit = $Unit.ToLowerInvariant()
    scope = if ($Manifest) { 'checked_against_manifest' } else { 'installed_observation' }
    observed_at = [DateTimeOffset]::UtcNow.ToOffset([TimeSpan]::FromHours(8)).ToString('o')
    checkout_commit = (git -C $root rev-parse HEAD)
    expected = $expected; ingress = $ingress; worker = $worker; console = $console; web = $web
    running_intent = $intentMatches; http = $routes; completion = $completion; errors = @($errors)
} | ConvertTo-Json -Depth 8
if ($status -eq 'pending_um') { exit 2 }
if ($status -eq 'failed') { exit 1 }
