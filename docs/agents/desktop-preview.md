# 桌面 App 构建、预览与安全重启

`desktop/` 是独立的 GPUI Kit crate，二进制名为 `um-desktop`。从仓库根运行下面的命令。8000 和 8001 由其他启动器管理，桌面预览不操作它们。

## 窗口测试与构建

- 调整 UI 时先跑 `bash scripts/check-desktop.sh --test gpui_shell`。无头窗口覆盖六页导航、侧栏、窄窗、缩放和主题。夹具按页面实际的时间、千分位和统计范围生成数据。复制操作只访问内存剪贴板。
- [桌面测试入口](../../desktop/README.md#实机验收)按程序核对矩阵和平台用例。`bash scripts/check.sh --desktop` 和 `--full` 使用独立的 `desktop/target/test`，限制编译并行度为 2 并关闭增量编译，避开本机出现过的链接内存不足和编译器崩溃。
- Windows 会锁住正在运行的二进制。构建预览时使用单独的 target，保留已有实例。直接打开普通构建会读取个人配置，隔离演练请使用下方脚本。

## 原生窗口与托盘

需要有通知区的交互式 Windows 桌面、PowerShell 7、Python 3.11 以上和 Rust。使用独立 PowerShell 会话，先确认没有其他桌面实例或正在执行的端口测试。脚本发现冲突会停止，保留现有进程。执行期间会显示窗口和通知区菜单。

```powershell
$ErrorActionPreference = 'Stop'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$target = Join-Path $PWD 'tmp/desktop-178/cargo'
cargo build --locked -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop --target-dir $target
if ($LASTEXITCODE) { throw '桌面构建失败' }
cargo build --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate --target-dir $target
if ($LASTEXITCODE) { throw '网关构建失败' }
$gateway = Join-Path $target 'debug/um-gateway-candidate.exe'
python -X utf8 scripts/check_desktop_native.py --app "$target/debug/um-desktop.exe" --gateway $gateway
if ($LASTEXITCODE) { throw '普通构建验收失败' }
```

[启动脚本](../../scripts/check_desktop_native.py)在 `tmp/desktop-native/run-*` 内创建独立的本地数据、漫游数据和合成账号资料。脚本先启动本轮 7998 网关，连接随机端口上的回环上游，再打开 App。[窗口检查](../../scripts/desktop_tray_probe.ps1)等待首段流式响应后，核对关闭按钮的原生命中、原生关闭、托盘恢复和普通点击。窗口隐藏后只移除本实例的图标，等待它重新注册，恢复原窗口后再放行末段和结束标志，最后从托盘退出。

### 区分收起、退出与端口占用

原生验收在启动前、窗口显示、收起到托盘、明确退出后分别保存 `Preflight.json`、`Running.json`、`Tray.json`、`Finished.json`。对相关计划任务和当前用户 Run 启动项只保存名称与定义的摘要，另记任务状态、上次执行时间、返回码和下次执行时间。未变更启动偏好时，各阶段定义应一致。不得为通过验收而禁用或删除既有守护任务。

- 收起后必须保留原窗口所属进程和原网关的 7998 监听，进行中的回环请求仍应收到完整结尾。
- 从托盘明确退出后，检查两个子进程正常结束、互斥量消失、无进程继续引用本轮实例目录，并对 7998 进行独占绑定与监听。退出计时包含托盘探测程序启动及菜单操作。
- Gateway 专项在启动前和测试程序退出后检查 7997、7998、7999。摘要中的 `rebound_ports` 应包含三个端口，需同时核对 `test_exit` 和 `unmet`。只看没有 LISTEN 会漏掉已绑定的出站连接；仅有 TIME_WAIT 时以实际重绑为准。
- 既有 8000/8001 属于另一套监督路径。若端口冲突，记录状态和归属，保留无关程序。

已配置本机每分钟守护任务的环境可追加以下验收。脚本在退出检查完成后最多观察 90 秒，等到下一轮自然执行结束并核对返回码，再查进程、启动项、端口和 `AfterWatch.json`。任务状态与结果由两个系统调用读取，遇到[正在执行的返回值](https://learn.microsoft.com/en-us/windows/win32/taskschd/task-scheduler-error-and-success-constants)会继续等，不提前判定成功或失败。没有此任务的环境使用上面的普通命令即可。

```powershell
python -X utf8 scripts/check_desktop_native.py --app "$target/debug/um-desktop.exe" --gateway $gateway --watch-cycle
```

### 模拟托盘持续不可用

在普通构建通过后，用同一会话和相同版本的网关再跑一轮。先确认当前检出版本，下面的[副本构建脚本](../../scripts/build_desktop_tray_fixture.py)只取已提交的 `HEAD`，未提交的改动不在内。

```powershell
$build = python -X utf8 scripts/build_desktop_tray_fixture.py --target-dir $target
if ($LASTEXITCODE) { throw '故障副本构建失败' }
$fixture = $build | ConvertFrom-Json
if ($fixture.head -ne (git rev-parse HEAD) -or (Get-FileHash -LiteralPath $fixture.app).Hash -ne $fixture.sha256) {
    throw '故障副本与本次构建不符'
}
python -X utf8 scripts/check_desktop_native.py --fault-copy --app $fixture.app --gateway $gateway
if ($LASTEXITCODE) { throw '故障副本验收失败' }
```

脚本在 `tmp/desktop-native/fixture-*` 单独解出源码，记录版本和文件哈希，生成独立的 `tray-fallback-fixture.exe`。仅此副本会在本轮 `Local/fixture-no-shell` 存在时报告托盘注册失败。`--fault-copy` 检查原窗口退回任务栏并能还原，然后撤销模拟故障并核对图标恢复。普通构建没有此开关。两轮分别核对 `evidence.json` 的 `kind`、哈希、进程号、流式结果、`passed`。在 `window.json` 中核对原窗口恢复和关闭命中，在 `quit.json` 中核对菜单高亮路径及退出命令。临时文件与截图留在本机。

## 安全停止

- 上述验收由同一启动器创建网关和 App。检查父进程、路径、启动时间、7998 监听和窗口归属。退出异常时只用创建进程时保留的句柄清理本轮实例。
- 普通 App 自行拉起的网关应同时匹配 App 父 PID、本轮二进制路径和启动时间。已接入的外部网关不能按子进程处理。优先通过托盘「退出并停止网关」正常退出。
- 生产 8000 入口与测试网关共用进程名。禁止按进程名批量停止。

## 动效与视觉核对

用隔离窗口的截图检查窄窗、焦点和主题。录制翻页与侧栏收起过程检查动效。涉及本机账号或项目的参考画面只在本地查看。设计评审可用 `impeccable` 的 `critique`，`impeccable detect` 只覆盖 Web。历史测量见 [#168 验收](../acceptance/168-windows.md)和[图标与托盘验收](../acceptance/desktop-icons-tray-windows.md)。
