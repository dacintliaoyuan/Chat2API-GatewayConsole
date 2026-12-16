# 通过发布 CLI 验证记录和运行产物。测试替身覆盖进程、构建和 HTTP 边界。
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$shellExe = (Get-Process -Id $PID).Path

function Assert-Equal {
    param($Actual, $Expected, [string]$Name)
    if ($Actual -cne $Expected) { throw "$Name：期望 [$Expected]，实际 [$Actual]" }
}

function New-ReleaseFixture {
    param([string]$Name, [hashtable]$Overrides, [switch]$WithNpmCmd)
    $fixture = Join-Path $root "tmp/local-release-test-$PID-$Name"
    foreach ($path in @('scripts', 'lib', 'fixture/tools', 'web/node_modules', 'data/runtime/bin', 'web/dist/assets', 'fixture/web/assets')) {
        [void][IO.Directory]::CreateDirectory((Join-Path $fixture $path))
    }
    Get-ChildItem (Join-Path $root 'scripts') -Filter '*local*release*.ps1' |
        Copy-Item -Destination (Join-Path $fixture 'scripts')
    Copy-Item (Join-Path $root 'scripts/deploy-local-gateway.ps1') (Join-Path $fixture 'scripts')
    Copy-Item (Join-Path $root 'lib/console-runtime-bridge.ps1') (Join-Path $fixture 'lib')
    Get-ChildItem (Join-Path $root 'lib') -Filter '*local*release*.ps1' |
        Copy-Item -Destination (Join-Path $fixture 'lib')
    Copy-Item (Join-Path $PSScriptRoot 'fixtures/local-release/gateway-runtime.ps1') (Join-Path $fixture 'lib')
    $live = @{ chat2api = 50; worker = 100; usage = 60; sequence = 100; upstream_outage = $false; fail_console_start = $false
        fail_console_page = $false; auth_required = $false; incomplete_stream = $false
        intent = 'running'; intent_boot = 'fixture-boot'; watch_armed = $true
        partial_gateway_stop = $false; stream_error_message = $null; chat_http_error_body = $null }
    foreach ($key in $Overrides.Keys) { $live[$key] = $Overrides[$key] }
    $live | ConvertTo-Json | Set-Content (Join-Path $fixture 'fixture/live.json')
    @('18000', '100') | Set-Content (Join-Path $fixture 'fixture/worker.port')
    [IO.File]::WriteAllText((Join-Path $fixture 'data/runtime/bin/um-gateway-candidate.exe'), 'gateway-previous')
    [IO.File]::WriteAllText((Join-Path $fixture 'data/runtime/bin/um-console-candidate.exe'), 'console-previous')
    foreach ($tree in @('web/dist', 'fixture/web')) {
        $variant = if ($tree -eq 'web/dist') { 'previous' } else { 'candidate' }
        $index = "<script src=""/assets/$variant.js""></script>"
        [IO.File]::WriteAllText((Join-Path $fixture "$tree/index.html"), $index)
        [IO.File]::WriteAllText((Join-Path $fixture "$tree/assets/$variant.js"), "web-$variant")
    }
    @'
$fixture = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ($args[0] -ne 'build') { exit 2 }
$release = Join-Path $fixture 'rust/target/local-deploy-build/release'
[void][IO.Directory]::CreateDirectory($release)
[IO.File]::WriteAllText((Join-Path $release 'um-gateway-candidate.exe'), 'gateway-candidate')
[IO.File]::WriteAllText((Join-Path $release 'um-console-candidate.exe'), 'console-candidate')
'fixture built both executables'
exit 0
'@ | Set-Content (Join-Path $fixture 'fixture/tools/cargo.ps1')
    @'
$fixture = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ($args[1] -eq 'build') {
    $release = Join-Path $fixture 'web/release'
    [void][IO.Directory]::CreateDirectory($release)
    Copy-Item -Recurse (Join-Path $fixture 'fixture/web') (Join-Path $release 'staged-local')
} elseif ($args[1] -ne 'check:local-release') { exit 2 }
'fixture web command completed'
exit 0
'@ | Set-Content (Join-Path $fixture 'fixture/tools/npm.ps1')
    if ($WithNpmCmd) {
        @'
$fixture = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
[IO.File]::WriteAllText((Join-Path $fixture 'fixture/npm-ps1-invoked.txt'), ($args -join '|'))
exit 41
'@ | Set-Content (Join-Path $fixture 'fixture/tools/npm.ps1')
        @'
@echo off
setlocal
for %%I in ("%~dp0..\..") do set "FIXTURE=%%~fI"
if /I not "%CD%"=="%FIXTURE%\web" exit /b 90
>>"%FIXTURE%\fixture\npm-cmd-args.txt" echo(%*
>>"%FIXTURE%\fixture\npm-cmd-cwd.txt" echo(%CD%
if not "%~1"=="run" exit /b 2
if not "%~2"=="build" exit /b 0
mkdir "%FIXTURE%\web\release\staged-local\assets" 2>nul
copy /Y "%FIXTURE%\fixture\web\index.html" "%FIXTURE%\web\release\staged-local\index.html" >nul
copy /Y "%FIXTURE%\fixture\web\candidate-build.json" "%FIXTURE%\web\release\staged-local\candidate-build.json" >nul
copy /Y "%FIXTURE%\fixture\web\assets\candidate.js" "%FIXTURE%\web\release\staged-local\assets\candidate.js" >nul
exit /b %ERRORLEVEL%
'@ | Set-Content -LiteralPath (Join-Path $fixture 'fixture/tools/npm.cmd') -Encoding ascii
    }
    & git -C $fixture init -q
    & git -C $fixture -c user.name=fixture -c user.email=fixture@example.invalid commit --allow-empty -qm fixture
    if ($LASTEXITCODE -ne 0) { throw '初始化测试仓库失败' }
    $head = & git -C $fixture rev-parse HEAD
    @{ role = 'local'; line = 'production'; sourceHash = 'a' * 64; gitHead = $head } |
        ConvertTo-Json | Set-Content (Join-Path $fixture 'web/dist/candidate-build.json')
    @{ role = 'local'; line = 'production'; sourceHash = 'b' * 64; gitHead = $head } |
        ConvertTo-Json | Set-Content (Join-Path $fixture 'fixture/web/candidate-build.json')
    $fixture
}

function Invoke-FixtureDeploy {
    param([string]$Fixture, [string[]]$Extra = @())
    $previous = $env:PATH
    $env:PATH = (Join-Path $Fixture 'fixture/tools') + [IO.Path]::PathSeparator + $previous
    try {
        $output = & $shellExe -NoProfile -File (Join-Path $Fixture 'scripts/deploy-local-gateway.ps1') -SkipShortcut -NoOpen @Extra 2>&1
        $code = $LASTEXITCODE
        $output | Write-Host
        $code
    } finally { $env:PATH = $previous }
}

function Invoke-FixtureDeployWithPs1First {
    param([string]$Fixture, [string]$Name)
    $previousPath = $env:PATH
    $previousPathExt = $env:PATHEXT
    $env:PATH = (Join-Path $Fixture 'fixture/tools') + [IO.Path]::PathSeparator + $previousPath
    $env:PATHEXT = '.PS1;' + (($previousPathExt -split ';' | Where-Object { $_ -and $_ -ine '.PS1' }) -join ';')
    try {
        $resolved = Get-Command npm -ErrorAction Stop
        Assert-Equal $resolved.CommandType 'ExternalScript' "$Name 前置条件应为 PowerShell 脚本"
        Assert-Equal ([IO.Path]::GetFullPath($resolved.Source)) ([IO.Path]::GetFullPath((Join-Path $Fixture 'fixture/tools/npm.ps1'))) "$Name 前置条件应由 npm.ps1 优先解析"
        Invoke-FixtureDeploy $Fixture
    } finally {
        $env:PATH = $previousPath
        $env:PATHEXT = $previousPathExt
    }
}

function Assert-NpmCmdInvocations {
    param([string]$Fixture, [string[]]$Expected, [string]$Name, [string]$ExpectedWorkingDirectory)
    $argsPath = Join-Path $Fixture 'fixture/npm-cmd-args.txt'
    $cwdPath = Join-Path $Fixture 'fixture/npm-cmd-cwd.txt'
    $actual = if (Test-Path -LiteralPath $argsPath) { @(Get-Content -LiteralPath $argsPath) } else { @() }
    $actualText = if ($actual.Count) { $actual -join "`n" } else { '<未调用 npm.cmd>' }
    $expectedText = $Expected -join "`n"
    $argsMatch = $actual.Count -eq $Expected.Count
    if ($argsMatch) {
        for ($index = 0; $index -lt $Expected.Count; $index++) {
            if ($actual[$index] -cne $Expected[$index]) { $argsMatch = $false; break }
        }
    }
    if (-not $argsMatch) {
        throw "$Name：npm.cmd 参数或顺序不符。`n期望：`n$expectedText`n实际：`n$actualText"
    }
    $actualCwd = if (Test-Path -LiteralPath $cwdPath) { @(Get-Content -LiteralPath $cwdPath) } else { @() }
    $actualCwdText = if ($actualCwd.Count) { $actualCwd -join "`n" } else { '<未记录工作目录>' }
    if ($actualCwd.Count -ne $Expected.Count -or
            @($actualCwd | Where-Object { $_ -cne $ExpectedWorkingDirectory }).Count -ne 0) {
        throw "$Name：npm.cmd 工作目录不符，可能写入了真实安装目录。`n期望：`n$ExpectedWorkingDirectory`n实际：`n$actualCwdText"
    }
}

function Set-FixtureDeployMutation {
    param([string]$Fixture, [string]$Name, [string]$From, [string]$To)
    $path = Join-Path $Fixture 'scripts/deploy-local-gateway.ps1'
    $source = [IO.File]::ReadAllText($path)
    if (-not $source.Contains($From)) {
        throw "$Name：夹具中的部署脚本副本缺少待变异片段 [$From]"
    }
    [IO.File]::WriteAllText($path, $source.Replace($From, $To), [Text.UTF8Encoding]::new($false))
}

function Read-FixtureReceipt {
    param([string]$Fixture)
    $receipts = @(Get-ChildItem -LiteralPath (Join-Path $Fixture 'data/runtime/releases') -Directory)
    Assert-Equal $receipts.Count 1 '同一批发布保留一个记录目录'
    [pscustomobject]@{
        name = $receipts[0].Name
        path = $receipts[0].FullName
        observed = Get-Content -LiteralPath (Join-Path $receipts[0].FullName 'observed.json') -Raw | ConvertFrom-Json
    }
}

function Set-FixtureState {
    param([string]$Fixture, [hashtable]$Changes)
    $file = Join-Path $Fixture 'fixture/live.json'
    $state = Get-Content -LiteralPath $file -Raw | ConvertFrom-Json -AsHashtable
    foreach ($key in $Changes.Keys) { $state[$key] = $Changes[$key] }
    $state | ConvertTo-Json | Set-Content -LiteralPath $file
}

function Read-Installed {
    param([string]$Fixture, [string]$Entry)
    [IO.File]::ReadAllText((Join-Path $Fixture $Entry))
}

$fixture = New-ReleaseFixture -Name 'npm-cmd-priority' -Overrides @{} -WithNpmCmd
Assert-Equal (Test-Path -LiteralPath (Join-Path $fixture 'fixture/tools/npm.ps1') -PathType Leaf) $true '双入口夹具应包含 npm.ps1'
Assert-Equal (Test-Path -LiteralPath (Join-Path $fixture 'fixture/tools/npm.cmd') -PathType Leaf) $true '双入口夹具应包含 npm.cmd'
Assert-Equal (Invoke-FixtureDeployWithPs1First $fixture '双入口夹具') 0 '同目录 npm.cmd 应优先完成本机发布'
$expectedNpmCalls = @(
    'run build -- --mode=production-local-stage'
    'run check:local-release'
)
Assert-NpmCmdInvocations -Fixture $fixture -Expected $expectedNpmCalls -Name '双入口夹具' `
    -ExpectedWorkingDirectory ([IO.Path]::GetFullPath((Join-Path $fixture 'web')))
Assert-Equal (Test-Path -LiteralPath (Join-Path $fixture 'fixture/npm-ps1-invoked.txt')) $false '存在 npm.cmd 时不应执行 npm.ps1'
Write-Host 'PASS 同目录 npm.cmd 优先，完整参数、顺序与工作目录均正确'

$npmMutations = @(
    @{ name = '删除参数分隔符'; from = 'run build -- --mode=production-local-stage'; to = 'run build --mode=production-local-stage' },
    @{ name = '改错目标模式'; from = '--mode=production-local-stage'; to = '--mode=production-local-stage-typo' },
    @{ name = '去掉 npm.cmd 优先'; from = '$npmCmd = $npmCmdSibling'; to = '$npmCmd = $npm.Source' }
)
for ($index = 0; $index -lt $npmMutations.Count; $index++) {
    $mutation = $npmMutations[$index]
    $fixture = New-ReleaseFixture -Name "npm-mutation-$($index + 1)" -Overrides @{} -WithNpmCmd
    Set-FixtureDeployMutation $fixture $mutation.name $mutation.from $mutation.to
    $mutationExitCode = Invoke-FixtureDeployWithPs1First $fixture $mutation.name
    $assertionFailure = $null
    try {
        Assert-NpmCmdInvocations -Fixture $fixture -Expected $expectedNpmCalls -Name $mutation.name `
            -ExpectedWorkingDirectory ([IO.Path]::GetFullPath((Join-Path $fixture 'web')))
    } catch {
        $assertionFailure = $_.Exception.Message
    }
    if (-not $assertionFailure) {
        throw "$($mutation.name)：变异后仍通过 npm.cmd 参数与工作目录断言"
    }
    Write-Host "PASS $($mutation.name) 被新断言捕获（部署退出码 $mutationExitCode）：$assertionFailure"
}

$fixture = New-ReleaseFixture 'crashed-gateway' @{ chat2api = 0; worker = 0; incomplete_stream = $true }
Assert-Equal (Invoke-FixtureDeploy $fixture) 1 '候选流失败时恢复发布前网关'
$receipt = Read-FixtureReceipt $fixture
$live = Read-Installed $fixture 'fixture/live.json' | ConvertFrom-Json
Assert-Equal $live.intent 'running' '进程意外退出后保留本次开机的运行意图'
Assert-Equal $live.watch_armed $true '保留守护注册'
Assert-Equal $receipt.observed.gateway.rollback.status 'restored' '恢复并核验正在运行的旧网关'
Assert-Equal (Read-Installed $fixture 'data/runtime/bin/um-gateway-candidate.exe') 'gateway-previous' '恢复旧网关二进制'
Write-Host 'PASS 进程意外退出后失败回滚保留运行意图和守护'

foreach ($intent in @('stopped', 'prior-boot')) {
    $overrides = @{ chat2api = 0; worker = 0; incomplete_stream = $true; watch_armed = $false }
    if ($intent -eq 'stopped') { $overrides.intent = 'stopped' }
    else { $overrides.intent_boot = 'old-fixture-boot' }
    $fixture = New-ReleaseFixture $intent $overrides
    Assert-Equal (Invoke-FixtureDeploy $fixture) 1 '候选流失败时恢复发布前网关'
    $receipt = Read-FixtureReceipt $fixture
    $live = Read-Installed $fixture 'fixture/live.json' | ConvertFrom-Json
    Assert-Equal $receipt.observed.gateway.rollback.status 'restored_stopped' '无本次开机运行意图时恢复停止'
    Assert-Equal $live.watch_armed $false '释放本批候选的守护注册'
    Write-Host "PASS $intent 停止状态在失败后恢复"
}

$fixture = New-ReleaseFixture 'partial-stop' @{ partial_gateway_stop = $true }
Assert-Equal (Invoke-FixtureDeploy $fixture) 1 '停止被拒，中止候选安装'
$receipt = Read-FixtureReceipt $fixture
Assert-Equal $receipt.observed.gateway.error 'chat2api 停止失败：StopRefused' '保留停止失败原因'
Assert-Equal $receipt.observed.gateway.rollback.status 'restored' '恢复并核验停止了一部分的旧网关'
Assert-Equal $receipt.observed.gateway.rollback.observation.worker.pid 100 '沿用尚存的受管 worker'
Assert-Equal (Read-Installed $fixture 'data/runtime/bin/um-gateway-candidate.exe') 'gateway-previous' '沿用旧网关二进制'
Assert-Equal $receipt.observed.console.status 'not_started' '不启动后续控制台发布'
Write-Host 'PASS 停止一部分后被拒，恢复原网关服务'

$fixture = New-ReleaseFixture 'sse-upstream-outage' @{ stream_error_message = 'no healthy upstream' }
Assert-Equal (Invoke-FixtureDeploy $fixture) 2 '明确的 SSE 上游故障暂停发布'
$receipt = Read-FixtureReceipt $fixture
Assert-Equal $receipt.observed.status 'paused_um' '已暂停发布'
Assert-Equal $receipt.observed.gateway.observation.completion.http_status 200 'HTTP 200 流内报错'
Assert-Equal $receipt.observed.gateway.observation.completion.error_code 'upstream_stream_error' '记录流内错误码'
Assert-Equal $receipt.observed.gateway.observation.completion.upstream_reason 'no_healthy_upstream' '记录明确的上游故障原因'
Assert-Equal ($null -eq $receipt.observed.gateway.observation.http.PSObject.Properties['8000/ready']) $true '无需目录接口佐证'
Assert-Equal $receipt.observed.console.status 'not_started' '控制台尚未安装'
Assert-Equal (Read-Installed $fixture 'data/runtime/bin/um-gateway-candidate.exe') 'gateway-candidate' '保留候选网关'
Write-Host 'PASS HTTP 200 的明确流内故障无需目录探测即可暂停发布'

$jsonOutage = @'
{
  "error": {
    "message": "Upstream reported an explicit stream error; the completion is incomplete.",
    "type": "upstream_error",
    "code": "upstream_stream_error",
    "param": null,
    "detail": {
      "reason": "upstream_stream_error",
      "events": 1,
      "duration_s": 0.1,
      "request_id": "fixture-request-id",
      "upstream_message": "no healthy upstream"
    }
  }
}
'@
$fixture = New-ReleaseFixture 'json-stream-upstream-outage' @{ chat_http_error_body = $jsonOutage }
Assert-Equal (Invoke-FixtureDeploy $fixture) 2 '尚未输出时的明确上游故障暂停发布'
$receipt = Read-FixtureReceipt $fixture
$live = Read-Installed $fixture 'fixture/live.json' | ConvertFrom-Json
Assert-Equal $receipt.observed.status 'paused_um' '发布记录标明等待 UM'
Assert-Equal $receipt.observed.gateway.status 'pending_um' '8000 待验收'
Assert-Equal $receipt.observed.gateway.observation.completion.http_status 502 '保留 HTTP 502 状态'
Assert-Equal $receipt.observed.gateway.observation.completion.error_code 'upstream_stream_error' '保留错误码'
Assert-Equal $receipt.observed.gateway.observation.completion.upstream_reason 'no_healthy_upstream' '记录明确的上游故障原因'
Assert-Equal ($null -eq $receipt.observed.gateway.observation.http.PSObject.Properties['8000/ready']) $true '无需目录接口佐证'
Assert-Equal $receipt.observed.gateway.observation.ingress.pid $live.chat2api '候选网关继续运行'
Assert-Equal (Read-Installed $fixture 'data/runtime/bin/um-gateway-candidate.exe') 'gateway-candidate' '保留候选网关二进制'
Assert-Equal $receipt.observed.console.status 'not_started' '8001 尚未安装'
Assert-Equal $live.usage 60 '8001 沿用原进程'
Assert-Equal (Read-Installed $fixture 'data/runtime/bin/um-console-candidate.exe') 'console-previous' '继续使用原控制台'
Assert-Equal (Read-Installed $fixture 'web/dist/assets/previous.js') 'web-previous' '继续使用原页面'
Write-Host 'PASS HTTP 502 的明确流前故障保留候选网关并暂停后续安装'

$fixture = New-ReleaseFixture 'upstream' @{ upstream_outage = $true }
Assert-Equal (Invoke-FixtureDeploy $fixture) 2 '明确的 UM 暂时故障暂停'
$receipt = Read-FixtureReceipt $fixture
Assert-Equal $receipt.observed.status 'paused_um' '发布记录标明等待 UM'
Assert-Equal $receipt.observed.gateway.status 'pending_um' '8000 待验收'
Assert-Equal $receipt.observed.console.status 'not_started' '8001 尚未安装'
Assert-Equal ([IO.File]::ReadAllText((Join-Path $fixture 'data/runtime/bin/um-gateway-candidate.exe'))) 'gateway-candidate' '候选网关继续运行'
Assert-Equal ([IO.File]::ReadAllText((Join-Path $fixture 'data/runtime/bin/um-console-candidate.exe'))) 'console-previous' '继续使用原控制台'
Assert-Equal (Read-Installed $fixture 'web/dist/assets/previous.js') 'web-previous' '暂停不安装新页面'
Write-Host 'PASS 明确的 UM 暂时故障保留候选网关并暂停后续安装'

$pausedGateway = $receipt.observed.gateway.observation.ingress.pid
Set-FixtureState $fixture @{ upstream_outage = $false }
Assert-Equal (Invoke-FixtureDeploy $fixture -Extra @('-Resume', $receipt.name)) 0 '明确继续原批次'
$resumed = Read-FixtureReceipt $fixture
Assert-Equal $resumed.observed.gateway_revalidation.observation.ingress.pid $pausedGateway '复核原候选进程'
Assert-Equal $resumed.observed.gateway_revalidation.observation.completion.terminal_received $true '复核要求真实请求的终止事件'
Assert-Equal $resumed.observed.gateway_revalidation.observation.completion.request_id 'fixture-request-id' '发布记录能关联对应模型请求'
Assert-Equal $resumed.observed.console.status 'passed' '复核后按原批次验收控制台'
Assert-Equal (Read-Installed $fixture 'web/dist/assets/candidate.js') 'web-candidate' '安装原批次页面'
Assert-Equal (Get-Content -LiteralPath (Join-Path $receipt.path "$($receipt.observed.attempt)/observed.json") -Raw | ConvertFrom-Json).status 'paused_um' '保留原暂停记录'
Write-Host 'PASS 显式继续复核原候选网关并安装同批控制台'

foreach ($failure in @('fail_console_start', 'fail_console_page')) {
    $fixture = New-ReleaseFixture $failure @{ $failure = $true }
    Assert-Equal (Invoke-FixtureDeploy $fixture) 1 '控制台失败返回失败'
    $receipt = Read-FixtureReceipt $fixture
    Assert-Equal $receipt.observed.status 'console_reverted' '记录已恢复控制台'
    Assert-Equal $receipt.observed.gateway.status 'passed' '保留已验收的 8000'
    Assert-Equal (Read-Installed $fixture 'data/runtime/bin/um-gateway-candidate.exe') 'gateway-candidate' '保留候选网关二进制'
    Assert-Equal (Read-Installed $fixture 'data/runtime/bin/um-console-candidate.exe') 'console-previous' '恢复旧控制台二进制'
    Assert-Equal (Read-Installed $fixture 'web/dist/assets/previous.js') 'web-previous' '恢复旧页面'
    Assert-Equal $receipt.observed.console.rollback.observation.web.entry '/assets/previous.js' '通过 HTTP 核验旧入口脚本'
    Assert-Equal $receipt.observed.console.rollback.observation.http.'8001/' 200 '通过 HTTP 核验旧首页'
    Assert-Equal $receipt.observed.console.rollback.observation.http.'8001/gw/usagesrv/api/console/um/upstream-faults' 200 '通过 HTTP 核验诊断读取'
    if ($failure -eq 'fail_console_page') {
        Assert-Equal $receipt.observed.console.observation.web.entry '/assets/candidate.js' '失败的候选页面身份保留在记录中'
        if ($receipt.observed.console.observation.console.sha256 -eq $receipt.observed.console.rollback.observation.console.sha256) {
            throw '候选与恢复的实测控制台身份应当不同'
        }
    }

    Set-FixtureState $fixture @{ $failure = $false }
    Assert-Equal (Invoke-FixtureDeploy $fixture -Extra @('-Resume', $receipt.name)) 0 '恢复后可重试同一批'
    $resumed = Read-FixtureReceipt $fixture
    Assert-Equal $resumed.observed.gateway_revalidation.observation.ingress.pid $receipt.observed.gateway.observation.ingress.pid '继续发布无需重启 8000'
    Assert-Equal $resumed.observed.gateway_revalidation.observation.completion.status 'passed' '继续发布复核 8000 完整输出'
    Assert-Equal $resumed.observed.console.status 'passed' '控制台独立重试通过'
    Write-Host "PASS $failure 保留 8000，验证控制台恢复后重试"
}

$completionFailures = [ordered]@{
    auth_required = @{ auth_required = $true }
    incomplete_stream = @{ incomplete_stream = $true }
    'ordinary-sse-error' = @{ stream_error_message = 'upstream boom' }
    'ordinary-json-stream-error' = @{ chat_http_error_body = '{"error":{"code":"upstream_stream_error","detail":{"upstream_message":"upstream boom"}}}' }
    'unrelated-json-error' = @{ chat_http_error_body = '{"error":{"code":"proxy_error","detail":{"upstream_message":"no healthy upstream"}}}' }
    'unstructured-json-error' = @{ chat_http_error_body = '{"error":{"code":"upstream_stream_error","detail":"no healthy upstream"}}' }
}
foreach ($failure in $completionFailures.Keys) {
    $fixture = New-ReleaseFixture $failure $completionFailures[$failure]
    Assert-Equal (Invoke-FixtureDeploy $fixture) 1 '普通请求失败需处理'
    $receipt = Read-FixtureReceipt $fixture
    Assert-Equal $receipt.observed.status 'gateway_failed' '请求失败记录为 8000 验收失败'
    Assert-Equal $receipt.observed.resume_allowed $false '普通验收失败由新的部署处理'
    Assert-Equal $receipt.observed.console.status 'not_started' '8001 尚未安装'
    Assert-Equal $receipt.observed.gateway.rollback.status 'restored' '恢复并验证原网关身份'
    Assert-Equal (Read-Installed $fixture 'data/runtime/bin/um-gateway-candidate.exe') 'gateway-previous' '恢复原网关二进制'
    Write-Host "PASS $failure 由 8000 恢复路径处理"
}

$fixture = New-ReleaseFixture 'resume-drift' @{ upstream_outage = $true }
Assert-Equal (Invoke-FixtureDeploy $fixture) 2 '保留暂停的发布记录'
$receipt = Read-FixtureReceipt $fixture
$savedAsset = Join-Path $receipt.path 'candidate-web/assets/candidate.js'
[IO.File]::WriteAllText($savedAsset, 'tampered web candidate')
Assert-Equal (Invoke-FixtureDeploy $fixture -Extra @('-Resume', $receipt.name)) 1 '阻止安装变化后的候选'
Assert-Equal (Read-FixtureReceipt $fixture).observed.status 'paused_um' '保留待恢复的记录'
[IO.File]::WriteAllText($savedAsset, 'web-candidate')
Set-FixtureState $fixture @{ upstream_outage = $false }
[IO.File]::WriteAllText((Join-Path $fixture 'data/runtime/bin/um-gateway-candidate.exe'), 'different-gateway')
Assert-Equal (Invoke-FixtureDeploy $fixture -Extra @('-Resume', $receipt.name)) 1 '已运行的候选变化后续跑拒绝'
$blocked = Read-FixtureReceipt $fixture
Assert-Equal $blocked.observed.status 'resume_blocked' '登记运行产物复核失败'
Assert-Equal $blocked.observed.console.status 'not_started' '复核失败仍未启动控制台'
Assert-Equal (Read-Installed $fixture 'data/runtime/bin/um-gateway-candidate.exe') 'different-gateway' '复核不触碰其他网关产物'
Write-Host 'PASS 显式继续重新核对暂存产物与实际运行的 8000'
