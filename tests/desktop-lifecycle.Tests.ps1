param([Parameter(Mandatory)][string]$Run)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/../scripts/desktop_lifecycle.ps1"

# 替身只返回合成数据，不访问本机任务、注册表或真实桌面。
$script:round = 0
$script:final = 0
$script:empty = $false
function Get-ScheduledTask {
    if ($script:empty) { return }
    [pscustomobject]@{TaskName='fixture'; TaskPath='\'; State='Ready'; Actions=@{Arguments='um-desktop.exe secret-marker'}}
    if ($args -notcontains '-TaskName') {
        [pscustomobject]@{TaskName='other'; TaskPath='\'; State='Ready'; Actions=@{Execute='unrelated'}}
    }
}
function Export-ScheduledTask { '<fixture>secret-marker</fixture>' }
function Get-ScheduledTaskInfo {
    $script:round++
    $now = [datetime]::Now
    [pscustomobject]@{
        LastRunTime = if ($script:round -eq 1) { $now.AddMinutes(-1) } else { $now.AddSeconds(1) }
        LastTaskResult = if ($script:round -eq 2) { 267009 } else { $script:final }
        NextRunTime = $now.AddMinutes(1)
    }
}
function Start-Sleep { if ($script:round -gt 3) { throw '任务已结束，仍在等待' } }
function Test-Path { !$script:empty }
function Get-Item {
    $item = [pscustomobject]@{}
    $item | Add-Member ScriptMethod GetValueNames { @('related','other') }
    $item | Add-Member ScriptMethod GetValue { if ($args[0] -eq 'related') { 'UM2API.exe secret-marker' } else { 'unrelated' } }
    $item | Add-Member ScriptMethod GetValueKind { 'String' }
    $item
}

# Get-ScheduledTask 先读到 Ready，紧接着任务开始执行，第二次查询读到运行中。
Wait-PreviewWatch
if ($script:round -ne 3) { throw '未等待本轮自然完成' }
$script:final = 5
try {
    Wait-PreviewWatch
    throw '没有检测到非零退出码'
} catch {
    if ($_.Exception.Message -notmatch '执行失败：5$') { throw }
}
foreach ($count in 1, 0) {
    $script:empty = ($count -eq 0)
    Save-PreviewLifecycle $Run 'snapshot'
    $raw = [IO.File]::ReadAllText("$Run/snapshot.json")
    $snapshot = $raw | ConvertFrom-Json -AsHashtable
    if ($raw -match 'secret-marker|fixture|related|UM2API|um-desktop') { throw '快照包含明文' }
    if ($snapshot.tasks.Count -ne $count -or $snapshot.activity.Count -ne $count -or
        $snapshot.startup.Count -ne $count) { throw '任务或启动项筛选失败' }
}
