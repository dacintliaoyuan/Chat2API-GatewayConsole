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
    static [bool]$Visible = $true
    static [int]$InitialCurrent = 1
    static [int]$QuitIndex = 1
    static [bool]$QuitCommandValid = $true
    static [bool]$QuitDisabled = $false
    static [int]$Opens = 0
    static [int]$DirectionPosts = 0
    static [int]$EnterPosts = 0
    static [int]$CancelModes = 0
    static [int]$ResponsiveFromOpen = 1
    static [int]$MoveAfterDirectionPosts = 0
    static [bool]$ToggleOnDirectionPair = $false
    static [int]$LoseOwnershipAfterDirectionPosts = 0
    static [int]$OwnsMenuCalls = 0
    static [bool]$MenuPresent = $true
    static [string[]]$Events = @()

    static [void] Reset() {
        [PreviewWindow]::Current = 1
        [PreviewWindow]::Posts = 0
        [PreviewWindow]::Highlights = 0
        [PreviewWindow]::MoveAfterPosts = 0
        [PreviewWindow]::MovedTo = 0
        [PreviewWindow]::FindMatches = $true
        [PreviewWindow]::Owned = $true
        [PreviewWindow]::Visible = $true
        [PreviewWindow]::InitialCurrent = 1
        [PreviewWindow]::QuitIndex = 1
        [PreviewWindow]::QuitCommandValid = $true
        [PreviewWindow]::QuitDisabled = $false
        [PreviewWindow]::Opens = 0
        [PreviewWindow]::DirectionPosts = 0
        [PreviewWindow]::EnterPosts = 0
        [PreviewWindow]::CancelModes = 0
        [PreviewWindow]::ResponsiveFromOpen = 1
        [PreviewWindow]::MoveAfterDirectionPosts = 0
        [PreviewWindow]::ToggleOnDirectionPair = $false
        [PreviewWindow]::LoseOwnershipAfterDirectionPosts = 0
        [PreviewWindow]::OwnsMenuCalls = 0
        [PreviewWindow]::MenuPresent = $true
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
        if ($ProcessId -ne [PreviewWindow]::AppId) {
            throw '测试替身收到了错误进程'
        }
        [PreviewWindow]::Posts++
        [PreviewWindow]::Events += ('{0}:{1}' -f $Message, $WParam)
        if ($Message -eq 31) {
            if ($Handle -ne [PreviewWindow]::Owner) {
                throw 'WM_CANCELMODE 必须发给本轮托盘所有者'
            }
            [PreviewWindow]::CancelModes++
            [PreviewWindow]::Visible = $false
            return
        }
        if ($Message -eq 32769) {
            if ($Handle -ne [PreviewWindow]::Owner) {
                throw '打开菜单必须发给本轮托盘所有者'
            }
            [PreviewWindow]::Opens++
            [PreviewWindow]::Visible = [PreviewWindow]::MenuPresent
            [PreviewWindow]::FindMatches = [PreviewWindow]::MenuPresent
            [PreviewWindow]::Owned = $true
            [PreviewWindow]::Current = [PreviewWindow]::InitialCurrent
            [PreviewWindow]::DirectionPosts = 0
            return
        }
        if (($Message -eq 256 -or $Message -eq 257) -and $WParam -eq 13) {
            if ($Handle -ne [PreviewWindow]::Handle) {
                throw '回车必须发给本轮菜单'
            }
            [PreviewWindow]::EnterPosts++
            if ($Message -eq 256) {
                [PreviewWindow]::Visible = $false
                [PreviewWindow]::FindMatches = $false
            }
            return
        }
        if (($Message -eq 256 -or $Message -eq 257) -and ($WParam -eq 38 -or $WParam -eq 40)) {
            if ($Handle -ne [PreviewWindow]::Owner) {
                throw '方向键必须发给本轮托盘所有者'
            }
            [PreviewWindow]::DirectionPosts++
            if ([PreviewWindow]::ToggleOnDirectionPair -and $Message -eq 257) {
                [PreviewWindow]::Current = 1 - [PreviewWindow]::Current
            }
            if ([PreviewWindow]::MoveAfterPosts -gt 0 -and
                [PreviewWindow]::Posts -eq [PreviewWindow]::MoveAfterPosts) {
                [PreviewWindow]::Current = [PreviewWindow]::MovedTo
            }
            if ([PreviewWindow]::ResponsiveFromOpen -gt 0 -and
                [PreviewWindow]::Opens -ge [PreviewWindow]::ResponsiveFromOpen -and
                [PreviewWindow]::MoveAfterDirectionPosts -gt 0 -and
                [PreviewWindow]::DirectionPosts -eq [PreviewWindow]::MoveAfterDirectionPosts) {
                [PreviewWindow]::Current = [PreviewWindow]::MovedTo
            }
            if ([PreviewWindow]::LoseOwnershipAfterDirectionPosts -gt 0 -and
                [PreviewWindow]::DirectionPosts -eq [PreviewWindow]::LoseOwnershipAfterDirectionPosts) {
                [PreviewWindow]::Owned = $false
            }
            return
        }
        throw "测试替身收到未预期消息 $Message"
    }

    static [bool] Owns([IntPtr]$Handle, [int]$ProcessId) {
        return $ProcessId -eq [PreviewWindow]::AppId -and $Handle -ne [IntPtr]::Zero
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
        [PreviewWindow]::OwnsMenuCalls++
        return [PreviewWindow]::Owned -and [PreviewWindow]::Visible -and
            $ProcessId -eq [PreviewWindow]::AppId -and
            $Menu -eq [PreviewWindow]::Handle -and $Owner -eq [PreviewWindow]::Owner -and
            [PreviewWindow]::Find($ProcessId, '#32768') -eq $Menu -and
            [PreviewWindow]::Find($ProcessId, 'UmDesktopTrayWnd') -eq $Owner
    }

    static [bool] IsWindowVisible([IntPtr]$Handle) {
        return $Handle -eq [PreviewWindow]::Handle -and [PreviewWindow]::Visible
    }

    static [int] QuitState([IntPtr]$Handle, [int]$ProcessId) {
        if ($ProcessId -ne [PreviewWindow]::AppId -or
            $Handle -ne [PreviewWindow]::Handle -or ![PreviewWindow]::Visible) {
            return -1
        }
        if (![PreviewWindow]::QuitCommandValid) { return -2 }
        $state = 0
        if ([PreviewWindow]::Current -eq [PreviewWindow]::QuitIndex) { $state = $state -bor 0x80 }
        if ([PreviewWindow]::QuitDisabled) { $state = $state -bor 0x2 }
        return $state
    }
}

$probe = Join-Path $PSScriptRoot '../scripts/desktop_tray_probe.ps1'
$tokens = $null
$errors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile($probe, [ref]$tokens, [ref]$errors)
if ($errors.Count) { throw "探针无法解析：$($errors[0])" }
$functionNames = @(
    'Step-PreviewMenu',
    'Test-PreviewQuitMenuOpen',
    'Wait-PreviewQuitMenu',
    'Assert-PreviewQuitReady',
    'Reset-PreviewUnresponsiveMenu',
    'Send-PreviewQuitEnter',
    'Invoke-PreviewQuitMenu'
)
foreach ($name in $functionNames) {
    $functionAst = $ast.Find({
        param($node)
        $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name
    }, $true)
    if (!$functionAst) { throw "探针缺少 $name" }
    . ([scriptblock]::Create($functionAst.Extent.Text))
}

$AppId = 4321
$app = [pscustomobject]@{ HasExited = $false }
$script:waits = 0
$script:waitedSeconds = 0.0
$script:onTimeout = $null
$script:stepError = $null
$script:quitError = $null
$script:quitResult = $null
$script:waitError = $null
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
    $app.HasExited = $false
    $script:waits = 0
    $script:waitedSeconds = 0.0
    $script:onTimeout = $null
    $script:stepError = $null
    $script:quitError = $null
    $script:quitResult = $null
    $script:waitError = $null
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

function Assert-NoError {
    param($ErrorRecord, [string]$Name)
    if ($ErrorRecord) { throw "$Name，实际失败：$($ErrorRecord.Exception.Message)" }
}

function Assert-ErrorContains {
    param($ErrorRecord, [string]$Pattern, [string]$Name)
    if (!$ErrorRecord) { throw "$Name，期望失败但实际成功" }
    if ($ErrorRecord.Exception.Message -notmatch $Pattern) {
        throw "$Name，异常消息不匹配：$($ErrorRecord.Exception.Message)"
    }
}

function Get-DirectionEvents {
    param([int]$Pairs, [int]$Key)
    $events = @()
    for ($pair = 0; $pair -lt $Pairs; $pair++) {
        $events += ('256:{0}' -f $Key)
        $events += ('257:{0}' -f $Key)
    }
    return $events
}

function Assert-Events {
    param([string[]]$Expected, [string]$Name)
    Assert-Equal ([PreviewWindow]::Events -join ',') ($Expected -join ',') $Name
}

function Invoke-QuitMenu {
    param([switch]$FaultCopy)
    $script:quitError = $null
    $script:quitResult = $null
    try {
        $script:quitResult = Invoke-PreviewQuitMenu -Window ([IntPtr]99) -Tray ([PreviewWindow]::Owner) -FaultCopy:$FaultCopy
    } catch {
        $script:quitError = $_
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

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Current = 0
[PreviewWindow]::Owned = $false
$waitHandle = $null
try {
    $waitHandle = Wait-PreviewQuitMenu -Owner ([PreviewWindow]::Owner)
} catch {
    $script:waitError = $_
}
Assert-ErrorContains $script:waitError '托盘退出项已显示且可操作' 'QuitState 可用但菜单未归属时等待必须超时'
if ($null -ne $waitHandle) { throw '等待未确认菜单归属时不应返回菜单句柄' }
if ([PreviewWindow]::OwnsMenuCalls -lt 1) { throw '等待阶段必须核对 OwnsMenu' }

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Current = 0
[PreviewWindow]::QuitDisabled = $true
try {
    $waitHandle = Wait-PreviewQuitMenu -Owner ([PreviewWindow]::Owner)
} catch {
    $script:waitError = $_
}
Assert-ErrorContains $script:waitError '托盘退出项已显示且可操作' 'QuitState 不可用时等待必须超时'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Current = 0
[PreviewWindow]::Owned = $true
$waitHandle = Wait-PreviewQuitMenu -Owner ([PreviewWindow]::Owner)
Assert-Equal $waitHandle ([PreviewWindow]::Handle) '归属和 QuitState 均满足时返回本轮菜单'
Assert-Equal ($script:waits) 1 '归属和 QuitState 均满足时只观察一次'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Owned = $true
Reset-PreviewUnresponsiveMenu -Handle ([PreviewWindow]::Handle) -Owner ([PreviewWindow]::Owner)
Assert-Equal ([PreviewWindow]::CancelModes) 1 '未响应菜单归属明确时向托盘所有者投递 WM_CANCELMODE'
Assert-Equal ([PreviewWindow]::Visible) $false 'WM_CANCELMODE 后菜单应关闭'
Assert-Equal ([PreviewWindow]::Events -join ',') '31:0' '关闭未响应菜单只投递 WM_CANCELMODE'
Assert-Equal ($script:waits) 1 '关闭未响应菜单后等待确认关闭'
Assert-Equal ($script:waitedSeconds) 2.0 '确认关闭菜单最多等待两秒'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Owned = $false
[PreviewWindow]::Visible = $false
[PreviewWindow]::FindMatches = $false
Reset-PreviewUnresponsiveMenu -Handle ([PreviewWindow]::Handle) -Owner ([PreviewWindow]::Owner)
Assert-Equal ([PreviewWindow]::CancelModes) 0 '菜单已关闭时不得投递 WM_CANCELMODE'
Assert-Equal ([PreviewWindow]::Events -join ',') '' '菜单已关闭时不发送消息'
Assert-Equal ($script:waits) 0 '菜单已关闭时无需等待'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Owned = $false
[PreviewWindow]::Visible = $true
$resetError = $null
try {
    Reset-PreviewUnresponsiveMenu -Handle ([PreviewWindow]::Handle) -Owner ([PreviewWindow]::Owner)
} catch {
    $resetError = $_
}
Assert-ErrorContains $resetError '失去本轮归属' '可见但失去所有权时必须安全停止'
Assert-Equal ([PreviewWindow]::CancelModes) 0 '失去所有权时不得投递 WM_CANCELMODE'
Assert-Equal ([PreviewWindow]::Events -join ',') '' '失去所有权时不发送消息'
Assert-Equal ($script:waits) 0 '失去所有权时不再等待'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Current = 1
[PreviewWindow]::Owned = $true
$enterSent = Send-PreviewQuitEnter -Handle ([PreviewWindow]::Handle) -Owner ([PreviewWindow]::Owner)
Assert-Equal $enterSent $true '确认退出项后可发送回车'
Assert-Equal ([PreviewWindow]::EnterPosts) 2 '确认退出项后只发送一对回车'
Assert-Equal ([PreviewWindow]::CancelModes) 0 '正常回车不发送 WM_CANCELMODE'
Assert-Events @('256:13', '257:13') '回车只发给本轮菜单'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Current = 0
[PreviewWindow]::Owned = $true
$enterError = $null
try {
    $null = Send-PreviewQuitEnter -Handle ([PreviewWindow]::Handle) -Owner ([PreviewWindow]::Owner)
} catch {
    $enterError = $_
}
Assert-ErrorContains $enterError '未确认退出菜单项' '末项未高亮时不得发送回车'
Assert-Equal ([PreviewWindow]::EnterPosts) 0 '末项未高亮时不盲发回车'
Assert-Equal ([PreviewWindow]::Events -join ',') '' '末项未高亮时不发送任何按键'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Current = 1
[PreviewWindow]::Owned = $false
[PreviewWindow]::Visible = $true
$enterError = $null
try {
    $null = Send-PreviewQuitEnter -Handle ([PreviewWindow]::Handle) -Owner ([PreviewWindow]::Owner)
} catch {
    $enterError = $_
}
Assert-ErrorContains $enterError '未确认退出菜单项 128' '菜单可见但失去所有权时不得发送回车'
Assert-Equal ([PreviewWindow]::EnterPosts) 0 '失去所有权时不盲发回车'
Assert-Equal ([PreviewWindow]::Events -join ',') '' '失去所有权时不发送任何按键'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Current = 1
[PreviewWindow]::QuitDisabled = $true
$enterError = $null
try {
    $null = Send-PreviewQuitEnter -Handle ([PreviewWindow]::Handle) -Owner ([PreviewWindow]::Owner)
} catch {
    $enterError = $_
}
Assert-ErrorContains $enterError '未确认退出菜单项 130' '退出项禁用时不得发送回车'
Assert-Equal ([PreviewWindow]::EnterPosts) 0 '退出项禁用时不盲发回车'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::Current = 1
[PreviewWindow]::QuitCommandValid = $false
$enterError = $null
try {
    $null = Send-PreviewQuitEnter -Handle ([PreviewWindow]::Handle) -Owner ([PreviewWindow]::Owner)
} catch {
    $enterError = $_
}
Assert-ErrorContains $enterError '未确认退出菜单项 -2' '末项命令不是 1002 时不得发送回车'
Assert-Equal ([PreviewWindow]::EnterPosts) 0 '退出命令无效时不盲发回车'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::InitialCurrent = 0
[PreviewWindow]::QuitIndex = 1
[PreviewWindow]::ResponsiveFromOpen = 1
[PreviewWindow]::MoveAfterDirectionPosts = 2
[PreviewWindow]::MovedTo = 1
Invoke-QuitMenu
Assert-NoError $script:quitError '正常退出路径不应失败'
Assert-Equal ([PreviewWindow]::Opens) 1 '正常路径只打开一次菜单'
Assert-Equal ([PreviewWindow]::CancelModes) 0 '正常路径不投递 WM_CANCELMODE'
Assert-Equal ([PreviewWindow]::EnterPosts) 2 '正常路径发送一对回车'
Assert-Equal ($script:quitResult.attempt) 1 '正常路径在首轮完成'
Assert-Equal ($script:quitResult.positions -join ',') '0,1' '正常路径记录经过的位置'
Assert-Events @('32769:1', '256:38', '257:38', '256:13', '257:13') '正常路径只发送原有按键'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::InitialCurrent = 0
[PreviewWindow]::QuitIndex = 1
[PreviewWindow]::ResponsiveFromOpen = 2
[PreviewWindow]::MoveAfterDirectionPosts = 2
[PreviewWindow]::MovedTo = 1
Invoke-QuitMenu
Assert-NoError $script:quitError '首轮方向键超时后应关闭并重开一次'
Assert-Equal ([PreviewWindow]::Opens) 2 '首轮超时后只重开一次'
Assert-Equal ([PreviewWindow]::CancelModes) 1 '首轮超时后只投递一次 WM_CANCELMODE'
Assert-Equal ([PreviewWindow]::EnterPosts) 2 '第二轮确认后只发送一对回车'
Assert-Equal ($script:quitResult.attempt) 2 '恢复后记录第二轮成功'
Assert-Equal ($script:quitResult.positions -join ',') '0,1' '恢复后记录经过的位置'
$expected = @('32769:1') + (Get-DirectionEvents 3 38) +
    @('31:0', '32769:1') + (Get-DirectionEvents 1 38) + @('256:13', '257:13')
Assert-Events $expected '首轮超时后关闭原菜单再重开，且不提前发送回车'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::InitialCurrent = 0
[PreviewWindow]::QuitIndex = 1
[PreviewWindow]::ResponsiveFromOpen = 99
Invoke-QuitMenu
Assert-ErrorContains $script:quitError '^超时未满足条件 菜单离开位置 0$' '第二轮仍无响应必须超时失败'
Assert-Equal ([PreviewWindow]::Opens) 2 '第二轮无响应时总计最多打开两轮'
Assert-Equal ([PreviewWindow]::CancelModes) 1 '第二轮无响应时不得再次投递 WM_CANCELMODE'
Assert-Equal ([PreviewWindow]::EnterPosts) 0 '持续无响应时不得盲发回车'
$expected = @('32769:1') + (Get-DirectionEvents 3 38) +
    @('31:0', '32769:1') + (Get-DirectionEvents 3 38)
Assert-Events $expected '第二轮无响应只保留首轮关闭和原有方向键'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::InitialCurrent = 0
[PreviewWindow]::QuitIndex = 1
[PreviewWindow]::ResponsiveFromOpen = 1
[PreviewWindow]::MoveAfterDirectionPosts = 2
[PreviewWindow]::MovedTo = 1
[PreviewWindow]::LoseOwnershipAfterDirectionPosts = 2
Invoke-QuitMenu
Assert-ErrorContains $script:quitError '未确认退出菜单项 128' '可见但失去所有权时必须在回车前停止'
Assert-Equal ([PreviewWindow]::Opens) 1 '失去所有权时不重开菜单'
Assert-Equal ([PreviewWindow]::CancelModes) 0 '失去所有权时不得投递 WM_CANCELMODE'
Assert-Equal ([PreviewWindow]::EnterPosts) 0 '失去所有权时不得盲发回车'
Assert-Events @('32769:1', '256:38', '257:38') '失去所有权时只保留已经发送的方向键'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::InitialCurrent = 0
[PreviewWindow]::QuitIndex = 1
[PreviewWindow]::MenuPresent = $false
Invoke-QuitMenu
Assert-ErrorContains $script:quitError '托盘退出项已显示且可操作' '等待菜单出现超时不得进入方向键恢复流程'
Assert-Equal ([PreviewWindow]::Opens) 1 '等待菜单出现超时不得重开菜单'
Assert-Equal ([PreviewWindow]::CancelModes) 0 '等待菜单出现超时不得投递 WM_CANCELMODE'
Assert-Equal ([PreviewWindow]::EnterPosts) 0 '等待菜单出现超时不盲发回车'
Assert-Events @('32769:1') '等待菜单出现超时只发送原托盘点击'

Reset-MenuFixture
[PreviewWindow]::AppId = $AppId
[PreviewWindow]::InitialCurrent = 0
[PreviewWindow]::QuitIndex = 1
[PreviewWindow]::ToggleOnDirectionPair = $true
Invoke-QuitMenu -FaultCopy
Assert-NoError $script:quitError '故障副本只移动高亮后应正常退出'
Assert-Equal ([PreviewWindow]::Opens) 1 '故障副本正常路径只打开一次菜单'
Assert-Equal ([PreviewWindow]::CancelModes) 0 '故障副本正常路径不投递 WM_CANCELMODE'
Assert-Equal ([PreviewWindow]::EnterPosts) 2 '故障副本确认高亮后发送一对回车'
$expected = @('32769:1') + (Get-DirectionEvents 3 40) + @('256:13', '257:13')
Assert-Events $expected '故障副本保留三对方向键并只发原有回车'
