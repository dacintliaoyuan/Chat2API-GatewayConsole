# 由 check_desktop_native.py 调用。只接受同一父进程在本轮新目录启动的程序。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Preflight','Ready','Exercise','Quit','Finished','AfterWatch')][string]$Action,
    [Parameter(Mandatory)][string]$Run,
    [int]$AppId,
    [int]$GatewayId,
    [switch]$FaultCopy,
    [switch]$Packaged
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$runDir = Get-Item -LiteralPath $Run
if ($runDir.Parent.FullName -ne [IO.Path]::GetFullPath("$PSScriptRoot/../tmp/desktop-native") -or
    $runDir.Name -notlike 'run-*' -or $runDir.LinkType) { throw '需要本轮临时目录' }

# 只轮询本轮进程启动、窗口状态、托盘五秒自检及原生菜单选择等异步结果。
function Wait-DesktopCondition([string]$Description, [scriptblock]$Condition, [double]$Seconds = 10) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    do {
        if (& $Condition) { return }
        Start-Sleep -Milliseconds 80
    } while ([DateTime]::UtcNow -lt $deadline)
    throw [TimeoutException]::new("超时未满足条件 $Description")
}

function Get-PreviewListener {
    Get-NetTCPConnection -State Listen -ErrorAction Stop | Where-Object { $_.LocalPort -eq 7998 }
}

. "$PSScriptRoot/desktop_lifecycle.ps1"
if ($Action -eq 'AfterWatch') { Wait-PreviewWatch }

if ($Action -in 'Preflight','Finished','AfterWatch') {
    if (![Environment]::UserInteractive) { throw '没有交互桌面' }
    $mutex = $null
    if ([Threading.Mutex]::TryOpenExisting('Local\UM2API',[ref]$mutex)) {
        $mutex.Dispose()
        throw '已有桌面实例，请保留现场'
    }
    if (Get-Process -Name um-desktop -ErrorAction SilentlyContinue) { throw '检测到其他桌面应用实例' }
    if (Get-PreviewListener) { throw '回环端口 7998 已占用' }
    if ($Action -ne 'Preflight') {
        $prefix = $runDir.FullName + '\'
        $left = @(Get-CimInstance Win32_Process -ErrorAction Stop | Where-Object {
            ($_.ExecutablePath -and $_.ExecutablePath.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) -or
            ($_.ProcessId -ne $PID -and $_.CommandLine -and $_.CommandLine.Contains($prefix, [StringComparison]::OrdinalIgnoreCase))
        })
        if ($left.Count) { throw "退出后仍有进程引用本轮隔离目录，PID $($left.ProcessId -join ',')" }
    }
    Save-PreviewLifecycle $Run $Action
    return
}

$launcher = (Get-CimInstance Win32_Process -Filter "ProcessId = $PID").ParentProcessId
function Get-PreviewChild([int]$ProcessId, [string]$Name) {
    if ($ProcessId -le 0) { throw '缺少进程号' }
    $proc = Get-Process -Id $ProcessId
    $null = $proc.Handle
    $info = Get-CimInstance Win32_Process -Filter "ProcessId = $ProcessId"
    if ($info.ParentProcessId -ne $launcher -or $proc.StartTime.ToUniversalTime() -lt $runDir.CreationTimeUtc -or
        $proc.Path -ne (Get-Item -LiteralPath "$Run/$Name").FullName -or $proc.HasExited) {
        throw "$Name 的父进程、路径或启动时间不匹配"
    }
    return $proc
}

function Test-PreviewGatewayListener {
    if ($gateway.HasExited) { throw '测试网关已退出' }
    $sockets = @(Get-PreviewListener)
    if (!$sockets.Count) { return $false }
    if ($sockets.Count -ne 1 -or $sockets[0].LocalAddress -ne '127.0.0.1' -or
        $sockets[0].OwningProcess -ne $GatewayId) { throw '监听进程不属于本轮网关' }
    return $true
}
$gateway = if ($Packaged) {
    Get-PreviewChild $GatewayId 'um-gateway.exe'
} else {
    Get-PreviewChild $GatewayId 'um-gateway-candidate.exe'
}
Wait-DesktopCondition '本轮网关独占 7998' { Test-PreviewGatewayListener }
if ($Action -eq 'Ready') {
    $health = Invoke-RestMethod -NoProxy -TimeoutSec 5 'http://127.0.0.1:7998/health'
    if ($health.status -ne 'ok') { throw '网关健康检查未通过' }
    return
}
$app = if ($Packaged) {
    Get-PreviewChild $AppId 'UM2API.exe'
} else {
    Get-PreviewChild $AppId 'um-desktop.exe'
}

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class PreviewWindow {
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowExW(IntPtr root, IntPtr after, string cls, string name);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr h);
    struct POINT { public int X, Y; }
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref POINT pt);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT rect);
    [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] static extern IntPtr SendMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] static extern uint GetMenuState(IntPtr menu, uint pos, uint flags);
    [DllImport("user32.dll")] static extern int GetMenuItemCount(IntPtr menu);
    [DllImport("user32.dll")] static extern uint GetMenuItemID(IntPtr menu, int pos);
    [DllImport("user32.dll")] static extern bool GetGUIThreadInfo(uint idThread, ref GUITHREADINFO lpgui);
    [DllImport("shell32.dll")] static extern int Shell_NotifyIconGetRect(ref IconKey key, out RECT rect);
    [DllImport("shell32.dll")] static extern bool Shell_NotifyIconW(uint cmd, ref IconData data);

    struct RECT { public int Left, Top, Right, Bottom; }
    struct GUITHREADINFO {
        public uint cbSize, flags;
        public IntPtr hwndActive, hwndFocus, hwndCapture, hwndMenuOwner, hwndMoveSize, hwndCaret;
        public RECT rcCaret;
    }
    struct IconKey { public uint cb; public IntPtr owner; public uint id; public Guid guid; }
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    struct IconData {
        public uint cb; public IntPtr owner; public uint id, flags, callback; public IntPtr icon;
        [MarshalAs(UnmanagedType.ByValTStr,SizeConst=128)] public string tip;
        public uint state, mask;
        [MarshalAs(UnmanagedType.ByValTStr,SizeConst=256)] public string info;
        public uint timeout;
        [MarshalAs(UnmanagedType.ByValTStr,SizeConst=64)] public string title;
        public uint infoFlags; public Guid guid; public IntPtr balloon;
    }
    public static bool Owns(IntPtr h, int pid) {
        return GetWindowThreadProcessId(h, out int owner) != 0 && owner == pid;
    }
    public static IntPtr Find(int pid, string cls) {
        IntPtr root = cls == "UmDesktopTrayWnd" ? (IntPtr)(-3) : IntPtr.Zero;
        IntPtr h = IntPtr.Zero;
        while ((h = FindWindowExW(root, h, cls, null)) != IntPtr.Zero) {
            if (Owns(h, pid)) return h;
        }
        return IntPtr.Zero;
    }
    public static void Post(int pid, IntPtr h, uint msg, long w, long l) {
        if (!Owns(h, pid) || !PostMessageW(h, msg, (IntPtr)w, (IntPtr)l))
            throw new InvalidOperationException("窗口已变化或拒绝消息");
    }
    public static bool OwnsMenu(int pid, IntPtr menu, IntPtr owner) {
        if (!Owns(menu, pid) || !Owns(owner, pid) || !IsWindowVisible(menu)) return false;
        if (menu != Find(pid, "#32768") || owner != Find(pid, "UmDesktopTrayWnd")) return false;
        uint thread = GetWindowThreadProcessId(menu, out int menuPid);
        if (thread == 0 || menuPid != pid) return false;
        var info = new GUITHREADINFO{ cbSize = (uint)Marshal.SizeOf<GUITHREADINFO>() };
        return GetGUIThreadInfo(thread, ref info) &&
            info.hwndMenuOwner == owner && (info.flags & 0x10) != 0;
    }
    public static bool Registered(IntPtr tray) {
        var key = new IconKey{cb=(uint)Marshal.SizeOf<IconKey>(), owner=tray, id=1};
        return Shell_NotifyIconGetRect(ref key, out RECT rect) >= 0;
    }
    public static bool RemoveOwnIcon(IntPtr tray, int pid) {
        var data = new IconData{cb=(uint)Marshal.SizeOf<IconData>(), owner=tray, id=1};
        return Owns(tray, pid) && tray == Find(pid, "UmDesktopTrayWnd") && Shell_NotifyIconW(2, ref data);
    }
    static POINT ClosePoint(IntPtr window) {
        if (!GetClientRect(window, out RECT r)) throw new InvalidOperationException("窗口不可用");
        // 关闭按钮宽 34 逻辑像素，取右上角内侧的中心点，仅向指定窗口投递。
        int delta = (int)Math.Round(16 * GetDpiForWindow(window) / 96.0);
        return new POINT{ X = r.Right - delta, Y = delta };
    }
    public static bool HitClose(IntPtr window, int pid) {
        var pt = ClosePoint(window);
        Post(pid, window, 0x200, 0, (pt.Y << 16) | pt.X);
        if (!ClientToScreen(window, ref pt) || !Owns(window, pid)) return false;
        var screen = (IntPtr)((pt.Y << 16) | (pt.X & 0xffff));
        return SendMessageW(window, 0x84, IntPtr.Zero, screen) == (IntPtr)20; // WM_NCHITTEST / HTCLOSE
    }
    public static void ClickClose(IntPtr window, int pid) {
        var pt = ClosePoint(window);
        int point = (pt.Y << 16) | pt.X;
        Post(pid, window, 0x200, 0, point);
        Post(pid, window, 0x201, 1, point);
        Post(pid, window, 0x202, 0, point);
    }
    public static int Highlighted(int pid, IntPtr h) {
        if (!Owns(h, pid) || !IsWindowVisible(h)) return -1;
        IntPtr menu = SendMessageW(h, 0x1e1, IntPtr.Zero, IntPtr.Zero);
        int count = GetMenuItemCount(menu);
        if (count < 2 || GetMenuItemID(menu, count - 1) != 1002) return -2;
        for (int i = 0; i < count; i++) {
            uint state = GetMenuState(menu, (uint)i, 0x400);
            if (state == uint.MaxValue) return -2;
            if ((state & 0x80) != 0) return i;
        }
        return count; // 打开时没有选中项。
    }
    public static int QuitState(IntPtr h, int pid) {
        if (!Owns(h, pid) || !IsWindowVisible(h)) return -1;
        IntPtr menu = SendMessageW(h, 0x1e1, IntPtr.Zero, IntPtr.Zero);
        int last = GetMenuItemCount(menu) - 1;
        if (last <= 0 || GetMenuItemID(menu, last) != 1002) return -2;
        return (int)GetMenuState(menu, (uint)last, 0x400);
    }
}
'@
$null = [PreviewWindow]::SetThreadDpiAwarenessContext([IntPtr](-4))
$window = $tray = [IntPtr]::Zero
Wait-DesktopCondition '本轮控制台窗口和托盘' {
    if ($app.HasExited) { throw '桌面应用已退出' }
    $w = [PreviewWindow]::Find($AppId, 'Zed::Window')
    $t = [PreviewWindow]::Find($AppId, 'UmDesktopTrayWnd')
    return [PreviewWindow]::IsWindowVisible($w) -and $t -ne [IntPtr]::Zero -and [PreviewWindow]::Registered($t)
}
$window = [PreviewWindow]::Find($AppId, 'Zed::Window')
$tray = [PreviewWindow]::Find($AppId, 'UmDesktopTrayWnd')
function Step-PreviewMenu([IntPtr]$Handle, [int]$Key, [IntPtr]$Owner) {
    if (![PreviewWindow]::OwnsMenu($AppId, $Handle, $Owner)) { return }
    $previous = [PreviewWindow]::Highlighted($AppId, $Handle)
    if ($previous -lt 0) { return }
    $deadline = [DateTime]::UtcNow.AddSeconds(2)
    for ($sent = 0; $sent -lt 3; $sent++) {
        $current = [PreviewWindow]::Highlighted($AppId, $Handle)
        if ($current -ne $previous -or
            [PreviewWindow]::Find($AppId, '#32768') -ne $Handle -or
            ![PreviewWindow]::OwnsMenu($AppId, $Handle, $Owner) -or
            [DateTime]::UtcNow -ge $deadline) { break }
        [PreviewWindow]::Post($AppId, $Owner, 256, $Key, 1)
        [PreviewWindow]::Post($AppId, $Owner, 257, $Key, 0xc0000001L)
        $remaining = ($deadline - [DateTime]::UtcNow).TotalSeconds
        if ($remaining -le 0) { break }
        try {
            Wait-DesktopCondition "菜单离开位置 $previous" {
                [PreviewWindow]::Highlighted($AppId, $Handle) -ne $previous
            } ([Math]::Min(0.5, $remaining))
            return
        } catch [TimeoutException] {}
    }
    if ([PreviewWindow]::Find($AppId, '#32768') -ne $Handle -or
        ![PreviewWindow]::OwnsMenu($AppId, $Handle, $Owner)) { return }
    $current = [PreviewWindow]::Highlighted($AppId, $Handle)
    if ($current -ne $previous) { return }
    throw [TimeoutException]::new("超时未满足条件 菜单离开位置 $previous")
}

function Test-PreviewQuitMenuOpen([IntPtr]$Handle, [IntPtr]$Owner) {
    $state = [PreviewWindow]::QuitState($Handle, $AppId)
    return $state -ge 0 -and ($state -band 3) -eq 0 -and
        [PreviewWindow]::OwnsMenu($AppId, $Handle, $Owner)
}

function Wait-PreviewQuitMenu([IntPtr]$Owner) {
    Wait-DesktopCondition '托盘退出项已显示且可操作' {
        $h = [PreviewWindow]::Find($AppId, '#32768')
        return Test-PreviewQuitMenuOpen -Handle $h -Owner $Owner
    }
    return [PreviewWindow]::Find($AppId, '#32768')
}

function Assert-PreviewQuitReady([IntPtr]$Handle, [IntPtr]$Owner) {
    $state = [PreviewWindow]::QuitState($Handle, $AppId)
    if (![PreviewWindow]::OwnsMenu($AppId, $Handle, $Owner) -or
        $state -lt 0 -or ($state -band 0x83) -ne 0x80) {
        throw "未确认退出菜单项 $state"
    }
}

function Reset-PreviewUnresponsiveMenu([IntPtr]$Handle, [IntPtr]$Owner) {
    if ([PreviewWindow]::OwnsMenu($AppId, $Handle, $Owner)) {
        [PreviewWindow]::Post($AppId, $Owner, 31, 0, 0)
        Wait-DesktopCondition '本轮未响应的托盘菜单关闭' {
            ![PreviewWindow]::IsWindowVisible($Handle)
        } 2
        return
    }
    if ([PreviewWindow]::IsWindowVisible($Handle)) {
        throw '托盘菜单可见但已失去本轮归属'
    }
}

function Send-PreviewQuitEnter([IntPtr]$Handle, [IntPtr]$Owner) {
    Assert-PreviewQuitReady -Handle $Handle -Owner $Owner
    [PreviewWindow]::Post($AppId, $Handle, 256, 13, 1)
    # 回车按下即可关闭原生菜单。原菜单已消失时不向其他窗口补发抬键，
    # 仍由调用方检查两个进程的实际退出码、端口和计划任务。
    $keyUpSent = $true
    try {
        [PreviewWindow]::Post($AppId, $Handle, 257, 13, 0xc0000001L)
    } catch {
        if ([PreviewWindow]::IsWindowVisible($Handle)) { throw }
        $keyUpSent = $false
    }
    return $keyUpSent
}

function Invoke-PreviewQuitMenu([IntPtr]$Window, [IntPtr]$Tray, [switch]$FaultCopy) {
    # 菜单失去焦点会自行消失。只在原菜单已关闭、且没有发出回车时重新打开一次。
    for ($attempt = 0; $attempt -lt 2; $attempt++) {
        if ($app.HasExited -or ![PreviewWindow]::Owns($Window, $AppId)) { throw '窗口已变化' }
        [PreviewWindow]::Post($AppId, $Tray, 32769, 1, 517)
        $menu = Wait-PreviewQuitMenu -Owner $Tray
        try {
            # 故障副本同时覆盖菜单已有选中项的情形，只移动高亮，不触发命令。
            if ($FaultCopy) {
                foreach ($step in 1..3) { Step-PreviewMenu -Handle $menu -Key 40 -Owner $Tray }
            }
            # 鼠标所在位置可能已让某行高亮。从实际位置向上走，最多走到首项再回到末项。
            $position = [PreviewWindow]::Highlighted($AppId, $menu)
            $visited = @($position)
            for ($left = $position + 1; $left -gt 0; $left--) {
                $state = [PreviewWindow]::QuitState($menu, $AppId)
                if ($state -lt 0 -or ($state -band 0x83) -eq 0x80) { break }
                Step-PreviewMenu -Handle $menu -Key 38 -Owner $Tray
                $position = [PreviewWindow]::Highlighted($AppId, $menu)
                $visited += $position
                if ($position -lt 0) { break }
            }
        } catch [TimeoutException] {
            if ($attempt -ne 0) { throw }
            Reset-PreviewUnresponsiveMenu -Handle $menu -Owner $Tray
            continue
        }
        $state = [PreviewWindow]::QuitState($menu, $AppId)
        if ($state -eq -1 -and ![PreviewWindow]::IsWindowVisible($menu)) { continue }
        $keyUpSent = Send-PreviewQuitEnter -Handle $menu -Owner $Tray
        return @{ positions=$visited; command=1002; attempt=$attempt + 1; keyUpSent=$keyUpSent }
    }
    throw '托盘菜单在确认退出前关闭'
}

if ($Action -eq 'Quit') {
    $quit = Invoke-PreviewQuitMenu -Window $window -Tray $tray -FaultCopy:$FaultCopy
    $quit | ConvertTo-Json | Set-Content -LiteralPath "$Run/quit.json" -Encoding utf8
    return
}

function Wait-PreviewVisible([bool]$Expected) {
    Wait-DesktopCondition "原窗口可见性 $Expected" {
        if ($app.HasExited -or ![PreviewWindow]::Owns($window, $AppId)) { throw '窗口归属变化' }
        return [PreviewWindow]::IsWindowVisible($window) -eq $Expected
    }
}
# GPUI 首帧绘制并处理鼠标移动后才注册标题栏命中区。
Wait-DesktopCondition '关闭按钮的原生命中结果为 HTCLOSE' { [PreviewWindow]::HitClose($window, $AppId) }
Save-PreviewLifecycle $Run 'Running'
[PreviewWindow]::Post($AppId, $window, 16, 0, 0) # WM_CLOSE
Wait-PreviewVisible $false
[PreviewWindow]::Post($AppId, $tray, 32769, 1, 514)
Wait-PreviewVisible $true
[PreviewWindow]::ClickClose($window, $AppId)
Wait-PreviewVisible $false
Save-PreviewLifecycle $Run 'Tray'
if ($app.HasExited -or !(Test-PreviewGatewayListener)) {
    throw '收起到托盘后未保留原应用和网关监听'
}
if ($FaultCopy) { [IO.File]::WriteAllText("$Run/Local/fixture-no-shell", 'unavailable') }
if (![PreviewWindow]::RemoveOwnIcon($tray, $AppId) -or [PreviewWindow]::Registered($tray)) {
    throw '未观测到本实例图标丢失'
}
$watch = [Diagnostics.Stopwatch]::StartNew()
if ($FaultCopy) {
    Wait-DesktopCondition '故障副本回到任务栏' {
        [PreviewWindow]::Owns($window, $AppId) -and [PreviewWindow]::IsIconic($window)
    }
    $null = [PreviewWindow]::ShowWindowAsync($window, 9)
    Wait-DesktopCondition '故障副本从任务栏还原到原窗口' {
        [PreviewWindow]::Owns($window, $AppId) -and ![PreviewWindow]::IsIconic($window) -and
            [PreviewWindow]::IsWindowVisible($window)
    }
    Remove-Item -LiteralPath "$Run/Local/fixture-no-shell"
}
Wait-DesktopCondition '托盘注册恢复' {
    [PreviewWindow]::Owns($tray, $AppId) -and [PreviewWindow]::Registered($tray)
}
if (!$FaultCopy) {
    if ([PreviewWindow]::IsWindowVisible($window)) { throw '图标恢复不应自行显示窗口' }
    [PreviewWindow]::Post($AppId, $tray, 32769, 1, 514)
}
Wait-PreviewVisible $true
if ($gateway.HasExited -or $app.HasExited) { throw '恢复期间进程发生变化' }
@{ window=$window.ToInt64(); app=$AppId; gateway=$GatewayId; recovery_ms=$watch.ElapsedMilliseconds
   hit_test='HTCLOSE'; native_close=$true; client_close=$true; fault_copy=[bool]$FaultCopy; restored=$true } |
    ConvertTo-Json | Set-Content -LiteralPath "$Run/window.json" -Encoding utf8
