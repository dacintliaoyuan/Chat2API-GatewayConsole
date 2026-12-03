# 服务启停由 gateway-runtime 按原有进程归属执行；发布锁在调用方持有。
function Write-LocalReleaseJson {
    param([string]$Path, $Value)
    $temp = "$Path.$PID.tmp"
    $Value | ConvertTo-Json -Depth 16 | Set-Content -LiteralPath $temp -Encoding UTF8
    if ([IO.File]::Exists($Path)) { [IO.File]::Replace($temp, $Path, [NullString]::Value) }
    else { [IO.File]::Move($temp, $Path) }
}

function Invoke-LocalReleaseCheck {
    param([string]$Unit, [string]$Manifest, [string]$CompletionModel)
    $shell = (Get-Process -Id $PID).Path
    $arguments = @('-NoProfile', '-File', (Join-Path $root 'scripts/verify-local-release.ps1'), '-Unit', $Unit)
    if ($Manifest) { $arguments += @('-Manifest', $Manifest) }
    if ($CompletionModel) { $arguments += @('-CompletionModel', $CompletionModel) }
    try {
        $output = & $shell @arguments
        $code = $LASTEXITCODE
        $result = ($output -join "`n") | ConvertFrom-Json
        if ($null -eq $result -or ($code -eq 0) -ne ($result.status -eq 'passed') -or
                ($code -eq 2) -ne ($result.status -eq 'pending_um')) {
            throw '验收结果不完整'
        }
        return $result
    } catch {
        return [ordered]@{ status = 'failed'; errors = @('运行产物验收未生成有效记录') }
    }
}

function Get-LocalReleaseBaseline {
    param([string]$Key, [string]$Attempt, [string]$Dist)
    $destination = Resolve-GatewayStartPath -Key $Key
    $name = [IO.Path]::GetFileName($destination)
    $legacy = 'rust\target\release\' + $name
    $legacyPath = Join-Path $root $legacy
    Assert-LocalReleasePaths @($destination, $legacyPath)
    $legacyRunning = @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($name)) -ErrorAction SilentlyContinue |
        Where-Object Path -eq $legacyPath).Count -gt 0
    $prior = if ($legacyRunning) { $legacyPath }
        elseif ([IO.File]::Exists($destination)) { $destination }
        elseif ([IO.File]::Exists($legacyPath)) { $legacyPath }
    $backup = Join-Path $Attempt ('previous-' + $name)
    if ($prior) { [IO.File]::Copy($prior, $backup) }
    $baseline = [ordered]@{
        destination = $destination; name = $name; previous_path = $prior; backup = $backup
        sha256 = if ($prior) { (Get-FileHash -LiteralPath $backup).Hash }
        legacy = if ($legacyRunning) { $legacy }
        state = $null; restore_running = $false; binary_changed = $false; service_transition_attempted = $false
        web_hash = $null; previous_web = (Join-Path $Attempt 'previous-web'); web_changed = $false; web_installed = $false
    }
    if ($Dist -and [IO.Directory]::Exists($Dist)) {
        $baseline.web_hash = Get-LocalWebTreeHash -Path $Dist
    }
    return $baseline
}

function Assert-LocalReleaseServiceStopped {
    param([string]$Key, [switch]$KeepDesiredState)
    $stopped = Stop-GatewayService -Key $Key -KeepDesiredState:$KeepDesiredState
    if ($stopped.Status -notin @('Stopped', 'AlreadyStopped')) { throw "$Key 停止失败：$($stopped.Status)" }
}

function Start-LocalReleaseCandidate {
    param([string]$Key, $Baseline, [string]$Candidate, [string]$Digest,
        [string]$Dist, [string]$CandidateWeb, [string]$WebDigest, [string]$Attempt)
    $replace = $Baseline.legacy -or -not [IO.File]::Exists($Baseline.destination) -or $Baseline.sha256 -ne $Digest
    $replaceWeb = $Dist -and $Baseline.web_hash -ne $WebDigest
    $descriptor = (Get-GatewayServiceDescriptors)[$Key]
    $identities = @()
    if ($Baseline.legacy) {
        $identities = @(Get-GatewayStopIdentities -Descriptor $descriptor | Where-Object InstanceScript -eq $descriptor.StartPath)
        foreach ($identity in $identities) { $identity.InstanceScript = $Baseline.legacy }
    }
    try {
        $Baseline.state = (Get-GatewayServiceInspection -Key $Key).State
        if ($Baseline.state -notin @('Running', 'Stopped', 'Residual', 'Degraded')) { throw "$Key 进程状态：$($Baseline.state)" }
        $Baseline.restore_running = $Baseline.state -ne 'Stopped'
        if (-not $Baseline.restore_running -and $Key -eq 'chat2api') {
            $desired = Read-GatewayDesiredState -Key $Key
            $boot = Get-GatewayBootIdentity
            $Baseline.restore_running = $null -ne $desired -and $desired.state -eq 'running' -and $boot -and
                $desired.PSObject.Properties['boot_id'] -and $desired.boot_id -eq $boot
        }
        if ($replace -or $replaceWeb) {
            # 发布持有服务锁，临时停进程时保留维护者的运行意图。
            $Baseline.service_transition_attempted = $true
            Assert-LocalReleaseServiceStopped -Key $Key -KeepDesiredState
        }
    } finally {
        foreach ($identity in $identities) { $identity.InstanceScript = $descriptor.StartPath }
    }

    if ($replace) {
        $swap = Join-Path $Attempt ('install-' + $Baseline.name)
        [IO.File]::Copy($Candidate, $swap)
        if ((Get-FileHash -LiteralPath $swap).Hash -ne $Digest) { throw "$Key 待安装的文件与发布清单不一致" }
        if ([IO.File]::Exists($Baseline.destination)) { [IO.File]::Replace($swap, $Baseline.destination, [NullString]::Value) }
        else { [IO.File]::Move($swap, $Baseline.destination) }
        $Baseline.binary_changed = $true
    }
    if ($replaceWeb) {
        $nextWeb = Join-Path $Attempt 'install-web'
        Copy-Item -LiteralPath $CandidateWeb -Destination $nextWeb -Recurse
        if ((Get-LocalWebTreeHash -Path $nextWeb) -ne $WebDigest) { throw '待安装的前端文件与发布清单不一致' }
        if ($Baseline.web_hash) {
            [IO.Directory]::Move($Dist, $Baseline.previous_web)
            $Baseline.web_changed = $true
        }
        [IO.Directory]::Move($nextWeb, $Dist)
        $Baseline.web_changed = $true
        $Baseline.web_installed = $true
    }

    if ($Baseline.state -ne 'Running') { $Baseline.service_transition_attempted = $true }
    $start = Start-GatewayService -Key $Key
    if ($start.Status -notin @('Started', 'AlreadyRunning')) { throw "$Key 启动失败：$($start.Status)" }
}

function Restore-LocalReleaseBaseline {
    param([string]$Key, $Baseline, [string]$Attempt, [string]$Dist)
    $result = [ordered]@{ status = 'failed'; previous_sha256 = $Baseline.sha256
        previous_web_sha256 = $Baseline.web_hash; previous_service_state = $Baseline.state
        installed_sha256 = $null; installed_web_sha256 = $null; observation = $null; error = $null }
    try {
        $artifactsChanged = $Baseline.binary_changed -or $Baseline.web_changed
        if ($artifactsChanged -or ($Baseline.service_transition_attempted -and -not $Baseline.restore_running)) {
            Assert-LocalReleaseServiceStopped -Key $Key -KeepDesiredState:$Baseline.restore_running
            if ($Baseline.web_changed) {
                if ($Baseline.web_installed) { [IO.Directory]::Move($Dist, (Join-Path $Attempt 'failed-web')) }
                if ($Baseline.web_hash) { [IO.Directory]::Move($Baseline.previous_web, $Dist) }
            }
            if ($Baseline.binary_changed) {
                $failed = Join-Path $Attempt ('failed-' + $Baseline.name)
                if ($Baseline.sha256) {
                    $swap = Join-Path $Attempt ('restore-' + $Baseline.name)
                    [IO.File]::Copy($Baseline.backup, $swap)
                    [IO.File]::Replace($swap, $Baseline.destination, $failed)
                } else { [IO.File]::Move($Baseline.destination, $failed) }
            }
        }
        # 停止失败也可能已停掉部分组件。产物未换时直接用旧产物补齐受管组件。
        if ($Baseline.restore_running -and ($Baseline.service_transition_attempted -or $artifactsChanged)) {
            $start = Start-GatewayService -Key $Key
            if ($start.Status -notin @('Started', 'AlreadyRunning')) { throw "$Key 恢复启动失败：$($start.Status)" }
        }

        $result.installed_sha256 = if ([IO.File]::Exists($Baseline.destination)) { (Get-FileHash -LiteralPath $Baseline.destination).Hash }
            elseif ($Baseline.previous_path -and [IO.File]::Exists($Baseline.previous_path)) { (Get-FileHash -LiteralPath $Baseline.previous_path).Hash }
        $result.installed_web_sha256 = if ($Dist -and [IO.Directory]::Exists($Dist)) { Get-LocalWebTreeHash -Path $Dist }
        if ($Baseline.sha256 -ne $result.installed_sha256 -or $Baseline.web_hash -ne $result.installed_web_sha256) {
            throw "$Key 恢复的产物与发布前不一致"
        }
        if (-not $Baseline.restore_running) {
            if ((Get-GatewayServiceInspection -Key $Key).State -ne 'Stopped') { throw "$Key 未恢复停止状态" }
            $result.status = 'restored_stopped'
            return $result
        }
        $unit = if ($Key -eq 'chat2api') { 'Gateway' } else { 'Console' }
        $observed = Invoke-LocalReleaseCheck -Unit $unit
        $result.observation = $observed
        if ($observed.status -ne 'passed') { throw "$Key 恢复后无法通过验收" }
        if ($Key -eq 'usage') {
            if ($observed.console.sha256 -ne $Baseline.sha256 -or $observed.web.tree_sha256 -ne $Baseline.web_hash) {
                throw '8001 恢复后的运行产物与发布前不一致'
            }
        } elseif ($observed.ingress.sha256 -ne $Baseline.sha256 -or $observed.worker.sha256 -ne $Baseline.sha256) {
            throw '8000 恢复后的运行产物与发布前不一致'
        }
        $result.status = 'restored'
    } catch { $result.error = $_.Exception.Message }
    return $result
}

function Invoke-LocalReleaseUnit {
    param([string]$Key, [string]$Unit, [string]$Attempt, [string]$Receipt, [string]$Manifest,
        $Expected, [string]$Dist, [switch]$Revalidate)
    $result = [ordered]@{ status = 'failed'; observation = $null; rollback = $null; error = $null }
    $lock = $null
    $baseline = $null
    try {
        $lock = Enter-ConsoleResourceLock -Resource ('service:' + $Key) -Owner 'local-deploy'
        $model = if ($Unit -eq 'Gateway') { $Expected.completion_model }
        if (-not $Revalidate) {
            $baseline = Get-LocalReleaseBaseline -Key $Key -Attempt $Attempt -Dist $Dist
            $digest = if ($Unit -eq 'Gateway') { $Expected.gateway_sha256 } else { $Expected.console_sha256 }
            Start-LocalReleaseCandidate -Key $Key -Baseline $baseline -Candidate (Join-Path $Receipt $baseline.name) -Digest $digest `
                -Dist $Dist -CandidateWeb (Join-Path $Receipt 'candidate-web') -WebDigest $Expected.web_tree_sha256 -Attempt $Attempt
        }
        $result.observation = Invoke-LocalReleaseCheck -Unit $Unit -Manifest $Manifest -CompletionModel $model
        $result.status = $result.observation.status
        if ($result.status -ne 'failed') { return $result }
    } catch { $result.error = $_.Exception.Message }
    finally {
        if ($result.status -eq 'failed' -and $baseline -and $baseline.state -in @('Running', 'Stopped', 'Residual', 'Degraded')) {
            if ($null -eq $result.observation) { $result.observation = Invoke-LocalReleaseCheck -Unit $Unit -Manifest $Manifest }
            $result.rollback = Restore-LocalReleaseBaseline -Key $Key -Baseline $baseline -Attempt $Attempt -Dist $Dist
            if ($Unit -eq 'Console') {
                $result.status = if ($result.rollback.status -in @('restored', 'restored_stopped')) { 'reverted' } else { 'rollback_failed' }
            }
        }
        Exit-ConsoleResourceLock -Lock $lock
    }
    return $result
}
