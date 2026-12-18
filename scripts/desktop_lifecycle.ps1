# 只读观测既有的计划任务与登录启动项。由 desktop_tray_probe.ps1 加载。
function Save-PreviewLifecycle([string]$Run, [string]$Stage) {
    # 只比较本产品的定义。既有守护任务可以正常执行，不把它的运行状态当作配置漂移。
    $pattern = 'Chat2API|UM2API|um-desktop|um-gateway|um-console|' + [regex]::Escape($Run)
    $snapshot = @{ tasks = @{}; startup = @{}; activity = @{}; observed = [datetime]::UtcNow.ToString('o') }
    function Get-PreviewDigest([string]$Value) {
        [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($Value)))
    }
    foreach ($task in Get-ScheduledTask -ErrorAction Stop) {
        $name = $task.TaskPath + $task.TaskName
        if (($name + ' ' + ($task.Actions.Execute -join ' ') + ' ' + ($task.Actions.Arguments -join ' ')) -notmatch $pattern) { continue }
        $key = Get-PreviewDigest $name
        $snapshot.tasks[$key] = Get-PreviewDigest (Export-ScheduledTask -InputObject $task -ErrorAction Stop)
        $info = Get-ScheduledTaskInfo -InputObject $task -ErrorAction Stop
        $snapshot.activity[$key] = @{
            state = [string]$task.State
            result = $info.LastTaskResult
            last = if ($info.LastRunTime) { $info.LastRunTime.ToUniversalTime().ToString('o') }
            next = if ($info.NextRunTime) { $info.NextRunTime.ToUniversalTime().ToString('o') }
        }
    }
    $keyPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    if (Test-Path -LiteralPath $keyPath) {
        $runKey = Get-Item -LiteralPath $keyPath
        foreach ($name in $runKey.GetValueNames()) {
            $value = [string]$runKey.GetValue($name, '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            if ("$name $value" -match $pattern) {
                $snapshot.startup[(Get-PreviewDigest $name)] = Get-PreviewDigest "$($runKey.GetValueKind($name)):$value"
            }
        }
    }
    $snapshot | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath "$Run/$Stage.json" -Encoding utf8
}

function Wait-PreviewWatch {
    # 已有生产守护任务按分钟执行。只观察下一次自然完成，不手动触发或更改任务。
    $start = Get-Date
    # 两次系统查询不是原子操作。第一次读到 Ready 后，第二次可能已是 SCHED_S_TASK_RUNNING。
    $running = 0x00041301
    do {
        $task = Get-ScheduledTask -TaskPath '\' -TaskName 'SelfUseAI AI Gateway Chat2API Watch' -ErrorAction Stop
        $info = Get-ScheduledTaskInfo -InputObject $task -ErrorAction Stop
        if ($info.LastRunTime -gt $start -and $task.State -eq 'Ready' -and $info.LastTaskResult -ne $running) {
            if ($info.LastTaskResult -ne 0) { throw "既有守护任务执行失败：$($info.LastTaskResult)" }
            break
        }
        if (((Get-Date) - $start).TotalSeconds -ge 90) { throw '未观测到退出后守护任务自然完成' }
        Start-Sleep -Seconds 1
    } while ($true)
}
