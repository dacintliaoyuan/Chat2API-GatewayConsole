$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Assert-Equal {
    param($Actual, $Expected, [string]$Name)
    if ($Actual -ne $Expected) {
        throw "$Name，期望 $Expected，实际 $Actual"
    }
}

class PreviewWindow {
    static [int]$AppId
    static [IntPtr]$Handle = [IntPtr]1
    static [IntPtr]$Owner = [IntPtr]2
    static [int]$Current = 1
    static [int]$Posts = 0
    static [int]$Highlights = 0
    static [int]$MoveAfterPosts = 0
    static [int]$MovedTo = 0
    static [bool]$FindMatches = $true
    static [bool]$Owned = $true
    static [string[]]$Events = @()

    static [void] Reset() {
        [PreviewWindow]::Current = 1
        [PreviewWindow]::Posts = 0
        [PreviewWindow]::Highlights = 0
        [PreviewWindow]::MoveAfterPosts = 0
        [PreviewWindow]::MovedTo = 0
        [PreviewWindow]::FindMatches = $true
        [PreviewWindow]::Owned = $true
        [PreviewWindow]::Events = @()
    }

    static [int] Highlighted([int]$ProcessId, [IntPtr]$Handle) {
        [PreviewWindow]::Highlights++
        if ($ProcessId -ne [PreviewWindow]::AppId -or $Handle -ne [PreviewWindow]::Handle) {
            throw '测试替身收到了错误进程或菜单'
        }
        return [PreviewWindow]::Current
    }

    static [void] Post([int]$ProcessId, [IntPtr]$Handle, [uint]$Message, [long]$WParam, [long]$LParam) {
        if ($ProcessId -ne [PreviewWindow]::AppId -or $Handle -ne [PreviewWindow]::Owner) {
            throw '测试替身收到了错误进程或窗口，方向键必须发给托盘所有者'
        }
        [PreviewWindow]::Posts++
        [PreviewWindow]::Events += ('{0}:{1}' -f $Message, $WParam)
        if ([PreviewWindow]::MoveAfterPosts -gt 0 -and
            [PreviewWindow]::Posts -eq [PreviewWindow]::MoveAfterPosts) {
            [PreviewWindow]::Current = [PreviewWindow]::MovedTo
        }
    }

    static [IntPtr] Find([int]$ProcessId, [string]$ClassName) {
        if ($ProcessId -ne [PreviewWindow]::AppId) {
            return [IntPtr]::Zero
        }
        if ($ClassName -eq '#32768' -and [PreviewWindow]::FindMatches) {
            return [PreviewWindow]::Handle
        }
        if ($ClassName -eq 'UmDesktopTrayWnd') {
            return [PreviewWindow]::Owner
        }
        return [IntPtr]::Zero
    }

    static [bool] OwnsMenu([int]$ProcessId, [IntPtr]$Menu, [IntPtr]$Owner) {
        return [PreviewWindow]::Owned -and $ProcessId -eq [PreviewWindow]::AppId -and
            $Menu -eq [PreviewWindow]::Handle -and $Owner -eq [PreviewWindow]::Owner -and
            [PreviewWindow]::Find($ProcessId, '#32768') -eq $Menu -and
            [PreviewWindow]::Find($ProcessId, 'UmDesktopTrayWnd') -eq $Owner
    }
}

$probe = Join-Path $PSScriptRoot '../scripts/desktop_tray_probe.ps1'
$tokens = $null
$errors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile($probe, [ref]$tokens, [ref]$errors)
if ($errors.Count) { throw "探针无法解析：$($errors[0])" }
$stepAst = $ast.Find({
    param($node)
    $node -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -eq 'Step-PreviewMenu'
}, $true)
if (!$stepAst) { throw '探针缺少 Step-PreviewMenu' }
. ([scriptblock]::Create($stepAst.Extent.Text))

$AppId = 4321
$script:waits = 0
$script:waitedSeconds = 0.0
$script:onTimeout = $null
$script:stepError = $null
function Wait-DesktopCondition {
    param([string]$Description, [scriptblock]$Condition, [double]$Seconds = 10)
    $script:waits++
    $script:waitedSeconds += $Seconds
    if (& $Condition) { return }
    if ($script:onTimeout) { & $script:onTimeout }
    throw [TimeoutException]::new("超时未满足条件 $Description")
}

function Reset-MenuFixture {
    [PreviewWindow]::Reset()
    $script:waits = 0
    $script:waitedSeconds = 0.0
    $script:onTimeout = $null
    $script:stepError = $null
}

function Invoke-MenuStep {
    param([IntPtr]$Owner)
    if ($null -eq $Owner) { $Owner = [PreviewWindow]::Owner }
    try {
        Step-PreviewMenu -Handle ([PreviewWindow]::Handle) -Key 38 -Owner $Owner
    } catch {
        $script:stepError = $_
    }
}

function Assert-DirectionMessages {
    param([int]$Pairs, [string]$Name)
    $expected = for ($pair = 0; $pair -lt $Pairs; $pair++) { '256:38'; '257:38' }
    Assert-Equal ([PreviewWindow]::Events -join ',') ($expected -join ',') $Name
}

function Assert-WaitBudget {
    param([string]$Name)
    if ($script:waitedSeconds -gt 2.000001 -or $script:waits -gt 3) {
        throw "$Name，等待 $($script:waits) 次共 $($script:waitedSeconds) 秒"
    }
}

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::MoveAfterPosts = 4
[PreviewWindow]::MovedTo = 0
Invoke-MenuStep
if ($script:stepError) { throw "首次方向键丢失后应补发，实际失败：$($script:stepError.Exception.Message)" }
Assert-Equal ([PreviewWindow]::Posts) 4 '首次无响应后只补发一对方向键'
Assert-Equal ($script:waits) 2 '每次发送后都观察高亮'
Assert-Equal ([PreviewWindow]::Current) 0 '补发后高亮已移动'
Assert-DirectionMessages 2 '只发送两对方向键'
Assert-WaitBudget '首次无响应后恢复'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::MoveAfterPosts = 2
[PreviewWindow]::MovedTo = 0
Invoke-MenuStep
if ($script:stepError) { throw "正常首次移动不应失败：$($script:stepError.Exception.Message)" }
Assert-Equal ([PreviewWindow]::Posts) 2 '正常首次移动只发送一对方向键'
Assert-Equal ($script:waits) 1 '正常首次移动只等待一次'
Assert-DirectionMessages 1 '正常首次移动只发送一对方向键'
Assert-WaitBudget '正常首次移动'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
Invoke-MenuStep
if (!$script:stepError -or
    $script:stepError.Exception.Message -notmatch '^超时未满足条件 菜单离开位置 1$') {
    throw '始终无响应应保留明确超时错误'
}
Assert-Equal ([PreviewWindow]::Posts) 6 '始终无响应最多发送三对方向键'
Assert-Equal ($script:waits) 3 '始终无响应最多观察三次'
Assert-DirectionMessages 3 '始终无响应不发送其他按键'
Assert-WaitBudget '始终无响应'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
$script:onTimeout = { [PreviewWindow]::Current = -1; [PreviewWindow]::FindMatches = $false }
Invoke-MenuStep
if ($script:stepError) { throw "菜单关闭不应误报超时：$($script:stepError.Exception.Message)" }
Assert-Equal ([PreviewWindow]::Posts) 2 '菜单关闭后不再补发方向键'
Assert-Equal ($script:waits) 1 '菜单关闭只等待首对方向键'
Assert-DirectionMessages 1 '菜单关闭只发送首对方向键'
Assert-WaitBudget '菜单关闭'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Current = -1
Invoke-MenuStep
if ($script:stepError) { throw "初始菜单已关闭不应失败：$($script:stepError.Exception.Message)" }
Assert-Equal ([PreviewWindow]::Posts) 0 '初始菜单已关闭时不发送按键'
Assert-Equal ($script:waits) 0 '初始菜单已关闭时不再等待'
Assert-WaitBudget '初始菜单已关闭'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
$script:onTimeout = { [PreviewWindow]::Current = 0 }
Invoke-MenuStep
if ($script:stepError) { throw "旧高亮变化不应误报超时：$($script:stepError.Exception.Message)" }
Assert-Equal ([PreviewWindow]::Posts) 2 '等待期间旧高亮变化后不再补发'
Assert-Equal ($script:waits) 1 '等待期间旧高亮变化后不追加观察'
Assert-DirectionMessages 1 '旧高亮变化只发送首对方向键'
Assert-WaitBudget '旧高亮变化'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
$script:onTimeout = { [PreviewWindow]::FindMatches = $false }
Invoke-MenuStep
if ($script:stepError) { throw "受控菜单变化不应失败：$($script:stepError.Exception.Message)" }
Assert-Equal ([PreviewWindow]::Posts) 2 '受控菜单变化后不再补发'
Assert-Equal ($script:waits) 1 '受控菜单变化只等待首对方向键'
Assert-DirectionMessages 1 '受控菜单变化只发送首对方向键'
Assert-WaitBudget '受控菜单变化'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
$script:onTimeout = { [PreviewWindow]::Current = -2 }
Invoke-MenuStep
if ($script:stepError) { throw "退出命令状态无效不应误报超时：$($script:stepError.Exception.Message)" }
Assert-Equal ([PreviewWindow]::Posts) 2 '退出命令状态无效后不再补发'
Assert-Equal ($script:waits) 1 '退出命令状态无效只等待首对方向键'
Assert-DirectionMessages 1 '退出命令状态无效只发送首对方向键'
Assert-WaitBudget '退出命令状态无效'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
Invoke-MenuStep -Owner ([IntPtr]99)
if ($script:stepError) { throw "所有者错误不应失败：$($script:stepError.Exception.Message)" }
Assert-Equal ([PreviewWindow]::Posts) 0 '所有者错误时不发送方向键'
Assert-Equal ($script:waits) 0 '所有者错误时不再等待'
Assert-WaitBudget '所有者错误'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
$script:onTimeout = { [PreviewWindow]::Owned = $false }
Invoke-MenuStep
if ($script:stepError) { throw "等待期间所有者变化不应误报超时：$($script:stepError.Exception.Message)" }
Assert-Equal ([PreviewWindow]::Posts) 2 '所有者变化后不再补发方向键'
Assert-Equal ($script:waits) 1 '所有者变化只等待首对方向键'
Assert-DirectionMessages 1 '所有者变化只发送首对方向键'
Assert-WaitBudget '所有者变化'
