# Windows 桌面图标、登录与托盘验收

2026-12-15，北京时间。范围是[桌面操作与说明文字](../../DESIGN.md#桌面操作与说明文字2026-12-15-设计目标)和[后台驻留约定](../../PRODUCT.md#桌面版设置托盘与维护)中的 20 项变更。本文补充 [#178 验收记录](178-windows.md)，保留原记录的版本和结论。

## 版本与环境

- 代码位于 `codex/desktop-178`。评审范围从 `877fc234057c7ba851e2530f361c277ffb0d7e5d` 到 `6149e6568e8bd9b9fabebf0e62940a2c14688c02`，后续验收文档单独提交。
- 运行目录为本机 `%USERPROFILE%/.codex/worktrees/d178-int/Chat2API-GatewayConsole` 集成工作树的仓库根。Windows 10.0.26300，系统 DPI 144，PowerShell 7.6.9，Rust 1.100.0，Python 3.14.10，Node.js 26.13.1。
- 下文 `$e` 代表主仓库忽略的 `tmp/desktop-41` 的绝对路径。原始输出以 `ui20-` 为前缀。原生窗口和本地夹具在其下的 `ui20-native`。截图、日志、二进制和测试数据不进版本库。
- 运行时清除测试进程继承的网关参数，设置 `CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0` 和 `CARGO_BUILD_JOBS=2`。桌面测试、真实网关组、实机演练串行执行。开始前排除已有应用实例与测试端口占用。

## 复验命令

命令从上述集成工作树根目录执行。实测复用了已构建的隔离网关。复验时请在独立 PowerShell 会话中把 `$e` 指向新的绝对路径，按需先构建网关。

```powershell
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_TARGET_DIR = "$e/rust"
cargo build -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
$env:CARGO_TARGET_DIR = "$e/cargo-2"
pwsh -NoProfile -File scripts/check-desktop-178-acceptance.ps1 -Mode Full -EvidenceRoot "$e/ui20-accept-6149e65" -CargoTargetDir $env:CARGO_TARGET_DIR
pwsh -NoProfile -File scripts/check-desktop-178-acceptance.ps1 -Mode Headless -EvidenceRoot "$e/ui20-accept-6149e65" -CargoTargetDir $env:CARGO_TARGET_DIR
$env:UM_DESKTOP_REAL_GATEWAY = "$e/rust/debug/um-gateway-candidate.exe"
cargo test -j 2 --manifest-path desktop/Cargo.toml --test gateway -- --ignored --test-threads=1
$env:UM_DESKTOP_REAL_GATEWAY = $null
& 'C:/Program Files/Git/bin/bash.exe' scripts/check.sh --full
cargo build -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop
```

网关文件在 `5791045` 构建，此后 `rust/` 无差异。实测 SHA-256 为 `6BA54B835AB148685B53AA29BB944B77165BCEEDED31196C5D83FF00764D3087`。仅用隔离回环地址、临时实例目录和合成上游。

## 最终代码的自动化结果

| 检查 | `6149e65` 的结果 |
| --- | --- |
| 桌面 Full | 558 项通过，0 失败，默认忽略的 4 项单列。41 条故事映射到 109 个不同用例，实际通过集合无缺项。 |
| 桌面 Headless | 5 项通过，矩阵要求的 4 个用例均在其中。该组也包含在 Full 中。 |
| 真实 Rust 网关进程 | 4 项全部通过。覆盖已有实例接入、启停换端口、流式等待与取消、强制中断与用量来源。 |
| 仓库 `scripts/check.sh --full` | 退出码 0。TypeScript 通过，Web 契约 80 项、日志 4 项、UM 29 项通过。Python 共 348 项，335 通过、13 跳过。独立桌面构建目录再次通过 558 项，默认忽略 4 项。 |
| 桌面程序构建 | 开发构建成功。用于普通窗口复核的文件 SHA-256 为 `D29BBB53F20E3968B0C161CE82F42BBA8127142FAC2AA656305F9547CFB896B7`。 |

另在集成树运行 `python scripts/check_line_endings.py`、`python scripts/check_desktop_ui.py`、`python scripts/check_process_test_isolation.py`、`python scripts/check_docs_references.py` 和 `git -c core.whitespace=cr-at-eol diff --check 877fc23 HEAD`，均通过。编译仍报告 `desktop/tests/config.rs` 两处不必要的 `mut` 和 `desktop/tests/um_service.rs` 一处未使用的 `stopped_payload`，这两个文件与评审基线相同。以上各次运行有重叠，未相加为不同测试。

## 20 项界面复核

编号沿用[用户已确认的复核场景](../agents/desktop-review.md#图标与托盘优化的后续验收)。表中的窗口测试使用 GPUI 测试平台，实机使用独立的 Windows 进程。两者能证明的范围不同。

| 场景 | 实际结果 | 依据 |
| --- | --- | --- |
| Q1 刷新 | 悬停显示刷新对象。正常模式在读取时旋转，减少动画时保持静态并显示「刷新中」。成功或失败后恢复。 | 总览取帧、模型页失败和重试窗口测试 |
| Q2 显示密码 | 眼睛位于输入框内，两个方向都有对应的提示和可访问名称。明文保存提醒保留。 | 实机登录、Tab 和空格键测试 |
| Q3 图标和键盘 | 常用操作改用图标。登录、测速、探测、重启、停止、退出保留文字。悬停和键盘聚焦可见操作名。 | 六页截图、焦点提示和 Enter 打开菜单的窗口测试 |
| Q4 说明与错误 | 使用按需说明，省去空闲进度与重复副标题。登录未核验、数据过期、托盘不可用时直接给出原因。 | 设置、总览、帮助、故障提示及错误路径测试 |
| Q5 托盘入口 | 原生右键菜单可打开，左键回调恢复原窗口。异常状态使用程序原图加角标，正常状态恢复原图。 | 本实例注册与菜单记录、16 / 32 / 48 像素 HICON 测试 |
| Q6 请求筛选 | 来源、时间、结果为下拉选择。折叠后保留生效的模型和搜索条件。 | 实机下拉菜单及 `active_filters_survive_collapsing_and_can_be_removed_one_at_a_time` |
| Q7 跟随和多选 | 跟随与暂停共用同一入口。选中后才显示多选复制，「清空显示」保留文字。 | 宽窗和窄窗日志页、暂停与恢复测试 |
| Q8 模型操作 | 空闲优先显示列表，勾选后出现数量，执行时展示进度。历史中已下架的模型不会被全选带入。 | 模型目录实机、勾选和任务窗口测试 |
| Q9 窄窗 | 「接入配置」「维护」进入「更多」，两个地址、复制诊断和刷新仍直接可用。放宽后移回。 | 540 × 420 逻辑像素实机、往返调整窗口测试 |
| Q10 复制 | 成功后短暂显示对勾，约 1.5 秒后复原。失败显示具体原因。模型 ID 重试成功只清除复制错误，保留目录过期提示。 | GPUI 内存剪贴板、失败结果注入及重试窗口测试 |
| Q11 导出 | 请求页直接导出当前全部匹配记录。设置页列出今天用量 CSV 和本实例全部脱敏记录 JSON。 | 隔离 CSV 实际行数、宽窄窗口中的导出菜单 |
| Q12 密码遮挡 | 切换窗口、提交、关闭弹窗或收起应用后恢复遮挡。同一轮重新打开可继续填写。 | 实机关闭和恢复、失焦与提交窗口测试 |
| Q13 托盘恢复 | 收起前核验注册。图标丢失后自动补回。恢复失败时保留打开的窗口并说明原因。 | 仅删除本实例注册的恢复实测、故障副本 |
| Q14 首次提示 | 静默启动和收起失败不消耗提示。开启通知时首次成功手动收起会请求一次提示，重读设置后不重复。 | 偏好持久化测试、提示调用检查。未验证 Windows 实际送达 |
| Q15 条件计数 | 32 条中 4 条失败。选择失败和指定模型后匹配 1 条，移除模型后 4 条，清空后 32 条。蓝色数字依次为 2、1、隐藏。 | 实机请求页与导出文件 |
| Q16 日志计数 | 120 条筛出 4 条时显示「匹配 4 / 120 条 · 跟随中」。暂停后仍保留过滤前总数。 | `live_toolbar_combines_counts_and_only_shows_relevant_actions` |
| Q17 导出一致性 | 慢查询或失败时不能导出旧结果。成功后按确认的查询快照取全量。支持进度、取消、报告实际行数和保护既有文件。 | 查询交错、过期结果、跨页导出及取消测试 |
| Q18 临时输入 | 主动取消后重开为空。换账号与退出释放本轮输入。「记住账号和密码」独立决定本机保存。 | 实机 Esc 后重开、账号切换及保存测试、退出路径核对 |
| Q19 关闭通知 | 不请求首次系统提示，之后开启通知也不补发。关闭悬停提示和设置说明仍可用。 | 实机关闭通知、配置读回和窗口测试 |
| Q20 无托盘时找回 | 已隐藏窗口改为任务栏最小化，可还原同一窗口。故障期间网关与在途请求保持运行。 | 故障副本、窗口状态、隔离网关和流式客户端记录 |

## Windows 原生验收

用单独的 `LOCALAPPDATA` 和 `APPDATA` 启动测试构建，将 `UM_DESKTOP_GATEWAY_BIN` 明确指向隔离夹具。网关为 `127.0.0.1:7998`。每轮检查进程路径、启动时间、窗口归属和端口。通过定向消息触发鼠标、键盘和托盘回调，只保存本实例窗口或菜单。观察完成后，从应用菜单或托盘故障提示条退出，回读进程及监听情况。

### 普通窗口与缩放

- `auditWide`、`auditDark`、`auditLogin` 和 `auditProgress` 使用上表的同一份 `6149e65` 构建。登录用合成文本及假网关。六页使用隔离的 Rust 网关、固定时间种子和假上游。浅色为标准密度、应用缩放 100%。深色为紧凑密度、应用缩放 150% 且减少动画。Windows 缩放均为 150%。
- 浅色宽窗用「失败」与指定模型筛选并导出。读取隔离目录中的 `requests.csv`，确认只有一条匹配记录。深色窄窗检查「更多」、筛选、日志多选、模型勾选和多目标导出菜单。选定模型时没有实际发起测速或探测。
- `11d77b5` 的 `motionNormal` 和 `motionReduced`、修复后的 `progressBright` 以及最终版本的 `auditProgress` 用慢响应夹具延迟本轮手动读取 1.2 秒。连续检查同一按钮区域的 7 帧像素。普通模式得到 7 种图案，减少动画模式只有 1 种。读取结束后两次截屏的按钮像素一致。`progressBright` 的两份文件内容已与 `0461969` 比对。最终构建复测的浅色对比度为 15.94∶1。

### 托盘与任务栏

- `auditDark` 收起后只删除本实例图标，用 Windows 的托盘图标矩形查询确认注册消失。3.469 秒后注册恢复，期间窗口保持隐藏。托盘左键回调后，同一个窗口句柄重新可见。定向操作中，菜单曾在拍摄前消失或没有选中退出项。仅在确认本实例原生菜单最后一项为「退出并停止网关」且被选中时执行。未截取系统通知区。
- `outageB` 和 `outageStream` 使用基于 `11d77b5` 的临时测试副本，SHA-256 为 `55319D98059C667AC9D2DAD2E7A1652790ED9AC3614A146FDAA8FCD684964490`。只在此副本中用隔离目录内的标志模拟 `Tray::ensure` 返回失败。正式实现没有故障开关。窗口可见时点 × 保留原窗口，并显示原因和退出入口。
- `outageB` 在隐藏后模拟失效，首次看到最小化，下一次观测为已还原。未确定还原的触发原因。另用 `outageStream` 连续采样，自失去图标后第 997 至 7098 毫秒共 25 次观测均为任务栏可见且最小化。定向还原后仍是原窗口，恢复注册后故障提示消失。
- 在 `ui20-native/outageStream` 运行 `python -I -u ../held.py`。只向归属已确认的本实例发起合成流式请求。首段到达后等待测试放行最后一段。故障前、故障期间和请求完成时，网关进程未换，在途数为 1、1、0。客户端收到 HTTP 200、最后一段与结束标记，退出码为 0。网关退出码为 0。各轮完成时均无本轮实例和测试端口残留。
- 使用最终代码的 `desktop/src/tray/badge.rs` 与应用图标资源，在本地 `ui20-native/hicon` 中执行 `cargo run --offline -j 2`。通过 Win32 `DrawIconEx` 绘制到内存，核对角标和原图，保存 16、32、48 像素的正常和异常图标。没有修改桌面资源。

### 离线图册

在集成树运行 `python -I "$e/ui20-native/gallery.py"` 和 `python -I "$e/ui20-native/gallery-check.py"`。本机图册 `desktop-ui20-windows.html` 包含最终普通构建的 29 张原图和故障副本的 3 张原图。生成时核查程序哈希、窗口记录、PNG 完整性及退出记录。通过独立无头 Edge 在离线环境检查 320、390、834、1440 像素宽度，每种宽度的 32 张图均可解码且无横向溢出。已检验托盘直达链接、键盘翻页、原图缩放和 Esc 关闭，未产生外部请求。网页只展示应用原图。

## 调查与回归

- 标题栏首轮实机检查中，最小化、最大化和关闭曾被识别为拖动区。已将窗口控件移出拖动父元素。定向发送鼠标移动消息时，拖动和关闭位置偶尔返回普通客户区。实机分别触发原生关闭和客户区点击，两种路径均检查托盘并遮住密码。最后一组复核侧栏、拖动区、最小化、最大化、关闭的 `WM_NCHITTEST` 分别返回 1、2、8、9、20。
- 以 `11d77b5` 运行全量桌面测试，556 项通过，4 项忽略。另跑全部 4 项真实网关测试通过。该版本 `scripts/check.sh --full` 返回 0。随后实机发现减少动画模式下的进度文字偏淡。浅色画面相同区域的文字与背景对比度从约 2.04∶1 提高到 15.94∶1。运行 `cargo test -j 2 --manifest-path desktop/Cargo.toml --test models_page --test overview_page --test requests_page --test logs_page --test settings_page --no-fail-fast`，117 项通过。
- `0461969` 的全量桌面回归在 `capture_api::a_stream_without_done_is_stored_as_truncated_visible_text` 失败。Windows 假上游接到连接时请求头可能尚未到达，非阻塞读取返回 10035，测试网关随后报 504。用 `cargo test -j 2 --manifest-path desktop/Cargo.toml --test capture_api upstream_waits_for_request_bytes_after_accepting_a_connection -- --exact` 复现。保留监听器非阻塞轮询，只将已接收的连接切回带 2 秒超时的阻塞读取。相同拆包用例从 10 次全失败变为 10 次全通过，原截断用例连续通过 15 次，`--test capture_api` 20 项通过。生产网关没有改动。
- 在 `aa9c2b2` 上补充窗口测试，模拟目录已过期且剪贴板被占用。首轮断言显示目录错误被复制错误替换。修复后用 `cargo test -j 2 --manifest-path desktop/Cargo.toml --lib --test models --test models_page --test overview_page --no-fail-fast` 验证，59 项通过。现在重试只清除复制错误。
- 早期 GPUI 复制测试在 Windows 上可能写入过合成示例文本。未读取或恢复此前的系统剪贴板内容。从 `a58747d` 起，GPUI 测试改用内存剪贴板。后续原生窗口演练未触发复制，未实测真实系统剪贴板被其他程序占用时的表现。

## 两项评审结论

| 评审范围 | 结论与边界 |
| --- | --- |
| 仓库标准（Standards） | 按 [CODING_STANDARDS.md](../../CODING_STANDARDS.md) 核对桌面控件、焦点、配色、测试隔离与证据。主要图标用组件库的 `IconName`，基础子集缺少的 `Funnel`、`Download`、`ClipboardCopy` 从同一 GPUI Kit 内置 Lucide 资源加载。未引入外部 SVG。异步导出复用锁文件中已有的 `async-channel`，托盘角标使用 Windows GDI。 |
| 产品约定（Spec） | 按上表逐项核对。关窗与退出的语义、密码临时输入与本机保存、导出查询快照、剪贴板错误与目录刷新结果分别处理。普通窗口和模拟故障路径有独立证据。 |

未登录真实 UM 或 Duo，未更改 Windows 自启注册表、用户的通知设置或任务栏图标固定方式。未重启 Windows 资源管理器、未实测真实通知中心的展示、未运行屏幕阅读器。未触及 8000 / 8001 的运行实例，没有部署或打包。此次没有改动 `rust/`、`web/` 或 CI 脚本，未重跑整个 Rust 工作区和真实 Edge 登录套件。以上结论只覆盖本地代码与记录的构建，不能代替远程 CI。
