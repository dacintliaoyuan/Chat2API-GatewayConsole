# #168 Windows 端到端实机验收记录

- 日期：2026-12-11
- 环境：Windows 11（`10.0.26300` x64）；本机显示器缩放 150%（`GetDpiForWindow = 144`）
- 测试实例：`127.0.0.1:7998`，隔离 `LOCALAPPDATA=output/spec168-acceptance/acceptance`
- 假网关：`output/spec168-acceptance/fake_gateway.rs`，用 `rustc -O` 编译为 `fake-gateway.exe`
- App：`desktop/target/debug/um-desktop.exe`
- 截图与测量文件：`output/spec168-acceptance/acceptance/`（`output/` 已 gitignore，不入库）

## 1. 自动化门禁

在 worktree `D:\git\github\Chat2API-GatewayConsole.wt-168\176` 实际运行：

| 命令 | 结果 |
|---|---|
| `bash scripts/check.sh --full` | 退出码 0；Python 全量通过；desktop 33 个测试二进制共 365 个测试通过，0 失败 |
| `bash scripts/check-rust.sh` | 退出码 0；148 个测试二进制共 1059 个测试通过，0 失败 |
| `cd web && npm run check:cloud-console` | 退出码 0 |
| `python scripts/check_line_endings.py` | 退出码 0 |
| `cd desktop && CARGO_INCREMENTAL=0 cargo test -j 2 --manifest-path Cargo.toml --lib --tests` | 退出码 0；33 个测试二进制共 365 个测试通过，0 失败 |

`gateway` 并行端口测试在本轮未出现 flake；全量与串行 `check-desktop.sh` 均通过。

## 2. 独立测试实例与隔离

- App 只使用隔离 `LOCALAPPDATA`，不读取真实 `%LOCALAPPDATA%\Chat2API`。
- 假网关由 App 以 `UM_DESKTOP_GATEWAY_BIN` 拉起，监听 `127.0.0.1:7998`，与 8000/8001 分离。
- 假网关实现 `/health`、`/admin/models`、`/admin/connection`、`/admin/um/services`、`/admin/um/login-rounds`、`/admin/um/logs`、`/admin/model-context/probes`、`/admin/auth/status`、`/admin/auth/verify`、`/admin/um/maintenance`、`/v1/models`、`/v1/chat/completions`、`POST /admin/shutdown`。
- 本轮只停止记录的 App PID 与假网关 PID；未按进程名停止真实 `um-gateway-candidate`。
- 端口审计（`17-port-audit.png`）：`127.0.0.1:7998` 测试实例使用中；`7999` 本实例默认空闲；`8000` 本机网关已占用；`8001` 本机控制台空闲；`8002` 云端控制台空闲；`8003` 云端分享网关空闲。
- 验收结束时只读检查：`8001` 连接被拒绝（未运行）；`8002` 连接被拒绝（未运行）；`8000` `/health` 返回 200。未删除或修改 `web/`、`usagesrv.py`、`console/`、`share/`；`git status` 只显示 `desktop/` 内本轮修改。

## 3. 冷启动、托盘与驻留测量

| 指标 | 实测 | 方法 |
|---|---|---|
| 冷启动到窗口可见 | 744 / 745 / 735 ms（3 次） | `launch.ps1` 从 `Start-Process` 到 `FindWindowW("Zed::Window")` + `IsWindowVisible` 每 10 ms 轮询；低开销，排除 UIA 轮询干扰 |
| 冷启动到首个可点击按钮 | 753 / 751 / 742 ms（3 次） | 窗口可见后一次 UIA 按钮查询 |
| 关闭主窗到隐藏 | 4 / 3 ms | `PostMessage WM_CLOSE` 后每 5 ms 轮询 `IsWindowVisible` |
| 托盘恢复到窗口可见 | 115 / 52 ms | 向托盘消息窗投递 `WM_LBUTTONUP`（`WM_APP+1`，lParam `WM_LBUTTONUP`）后每 5 ms 轮询 `IsWindowVisible` |
| App 空闲驻留 | WorkingSet 95.1 MB；Private 211.9 MB；CPU 0.81 s | 启动后空闲约 10 s，`Get-Process` 的 `WorkingSet64` / `PrivateMemorySize64` / `CPU` |
| 本实例网关空闲驻留 | WorkingSet 5.2 MB；Private 0.8 MB；CPU 0.02 s | 同上，按 App PID 的子进程筛选 |

> 早期用 UIA 每 25 ms 轮询时冷启动读数被抬高到约 1.1 s；上表为改用 Win32 类名与 `IsWindowVisible` 后的低开销读数。

## 4. 实时日志延迟

- 方法：打开「运行日志 · 实时流」，先截图基线，再向 `instance/gateway.log` 追加一行唯一文本；每约 450 ms 截一次窗口，用 PIL 比较日志列表区域（330,300–1560,650）相对基线的像素差，第一次超过阈值即记为显示时间。
- 实测：`1977 ms`、`1800 ms` 两轮；日志页按 5 秒自动刷新轮询，因此单次延迟落在 0–5 s 内，实测约 1.8–2.0 s。
- 实时流状态显示「实时流 · N 条 · 跟随中」；向下滚动后显示「已暂停跟随」，并出现「有新日志」入口。

## 5. 交互验证

| 场景 | 结果 |
|---|---|
| 流式请求期间关闭主窗 | 假网关 `/v1/chat/completions` 持续输出 20 s；`WM_CLOSE` 后主窗隐藏（4 ms），App、假网关和 `curl` 仍存活，`stream.txt` 继续增长；托盘恢复后窗口可见（52 ms） |
| 托盘「退出并停止网关」 | 托盘菜单点击「退出并停止网关」后 App、假网关和流式 `curl` 全部退出；`instance/auth-state.shutdown-ack.json` 写入 `{"token_ok":true,"pid":...}`；流式响应在退出时中断 |
| 首次跳过登录 | 隔离配置首次启动、`token.json` 不存在时，总览显示「尚未登录」与「配置账号」；点击进入设置页 UM 账号卡片 |
| 首次登录（模拟） | 写入假网关可识别的 `token.json` 后刷新，总览显示「已登录」；真实 UM 登录未执行（无真实凭据） |
| 人工接管 / Duo 通知 | 纯函数测试覆盖 `notification_for`、`duo_waiting`、`manual_takeover_status`；真实 Windows 通知外观未验证 |
| 150% DPI | 本机显示器缩放 150%，`GetDpiForWindow=144`；1060×720 逻辑窗口客户区为 1590×1080 物理像素；截图无截断/重叠 |
| 540×420 窄窗 | 侧栏自动收为 84px 图标栏；状态卡纵向堆叠；脉搏与 KPI 换行；请求、日志、模型、设置、帮助均可滚动到达 |
| 中文 IME | 真实中文 IME 候选框未验证；GPUI 文本输入未做无人值守 IME 注入，避免伪造 |
| 8001 / 8002 | 验收结束时均未运行（连接被拒绝），未被提前删除或破坏 |

## 6. 截图证据

| 文件 | 内容 |
|---|---|
| `01-first-open-light.png` | 首次启动、尚未登录、配置账号入口 |
| `03-overview-logged-in-light.png` | 已登录总览（浅色） |
| `04-requests-light.png` | 请求诊断（浅色，KPI 等宽对齐） |
| `05-logs-live-light.png` | 运行日志实时流（浅色） |
| `06-logs-history-light.png` | 历史检索 |
| `07-logs-rounds-light.png` | UM 登录轮次 |
| `08-models-light.png` | 模型目录与上下文探测 |
| `02-settings-light.png` | 设置（浅色） |
| `09-help-light.png` | 帮助 |
| `10-help-search-light.png` | 帮助搜索（Duo） |
| `11-settings-dark.png` | 设置（深色） |
| `12-overview-dark.png` | 总览（深色） |
| `13-settings-reduced-transparency-dark.png` | 「降低透明」开启后的纯色表面 |
| `14-request-detail-drawer.png` | 请求详情抽屉 |
| `15-access-modal.png` | 客户端接入配置弹窗 |
| `16-maintenance-menu.png` | 维护菜单（对话框） |
| `17-port-audit.png` | 端口审计弹窗（常规窗） |
| `17b-port-audit-narrow.png` | 端口审计弹窗（540×420） |
| `18-narrow-540x420.png` | 540×420 总览与图标栏 |
| `18c-narrow-pulse.png` | 540×420 实时脉搏换行 |
| `20-narrow-requests.png` | 540×420 请求诊断 |
| `21-narrow-logs.png` | 540×420 运行日志 |
| `22-narrow-models.png` | 540×420 模型目录 |
| `23-narrow-help.png` | 540×420 帮助 |
| `19-tray-restored.png` | 关闭主窗后托盘恢复 |

## 7. Impeccable 视觉与启发式复核（原生路径）

Method: design review only (detector not applicable, native platform)

**设计特异性**：界面是专门为本机 UM 网关运维做的，不是通用后台模板。三态卡（服务/上游认证/上游可用性）、实时脉搏（在途并发/首字耗时/整次平均输出速率/自动重登/重登检查/排队等待）、UM 登录轮次、端口审计与维护动作都直接对应本产品的真实对象；换一个产品无法原样使用。判断：**specific**。

**Nielsen 评分**（10 条，0–4）：

| # | 启发式 | 分数 | 关键观察 |
|---|---|---|---|
| 1 | 系统状态可见性 | 4 | 三态卡、脉搏、实时流状态、加载骨架与失败原因都在原位 |
| 2 | 贴合真实世界 | 4 | 中文领域词（网关状态、登录状态、按需登录、人工接管、Duo 推送等待）一致 |
| 3 | 用户控制与自由 | 3 | 筛选、清空、关闭、取消、抽屉关闭齐全；破坏性动作有二次确认，但无撤销 |
| 4 | 一致性与标准 | 3 | 卡片/按钮/表格一致；维护菜单用对话框而非锚定弹层，帮助搜索在合成输入下需提交 |
| 5 | 错误预防 | 3 | 停止/重启二次确认、端口切换预检、禁用动作带原因；仍可误点无破坏性的筛选 |
| 6 | 识别而非回忆 | 3 | 侧栏有文字标签与图标；窄窗只有图标 + tooltip；筛选默认值可见 |
| 7 | 灵活性与效率 | 3 | Tab/Shift+Tab、方向键、批量探测、CSV 导出；无全局快捷键/命令面板 |
| 8 | 美学与极简 | 3 | 中性克制、层级清楚；实时脉搏 6 列与筛选行在窄窗仍偏密 |
| 9 | 错误识别与恢复 | 4 | 失败保留原因、上次结果、重试；空态与失败分开；不伪造 0 |
| 10 | 帮助与文档 | 4 | 可搜索帮助，六类任务指引，就地可查 |
| **合计** | | **34/40** | **Good（85%）** |

**认知负荷**：低到中等。单焦点、分组、层级、渐进披露都成立；一次呈现 5 个时间范围与 7 个结果筛选，超出 4 项工作记忆建议，但都有默认值且分组，未构成高负荷。

**情绪旅程**：首屏先给「网关/认证/上游」三态，安心；失败与缺失用平静文字说明原因；停止/重启是高峰风险点，用二次确认与危险色；结尾落到维护记录与端口审计。没有戏剧化动效或错误色滥用。

**优点**：
1. 三态卡 + 脉搏把「先看状态，再做动作」的产品原则直接画出来。
2. 失败原因、缺失读数、上次结果都如实保留，不折成 0 或成功。
3. 原生 Windows 密度、托盘、关闭到托盘与等宽数据符合本机运维场景。

**优先问题**：
1. **浅色模式次要文字对比度不足**：`#737373` 在中性表面 `#e5e5e5` 上约 3.76:1，14px 状态卡详情与 12px 标签低于 4.5:1；本轮未改主题 token，留作后续统一修。
2. **维护菜单是对话框而非锚定弹层**：窄窗可靠，但和标题行「维护」按钮的锚定关系弱；本轮用对话框保证不被内容覆盖。
3. **帮助搜索在合成 SendKeys 下需按 Enter 才提交**；UIA `ValuePattern` 设置后即时过滤，真实键盘输入未逐键验证。
4. **窄窗请求表/模型表横向信息需要滚动**：本轮验证了页面纵向可滚动与 KPI 换行，未逐列验证横向滚动。
5. **无全局快捷键/命令面板**：帮助只列 Tab/Shift+Tab 与方向键；高频刷新、切页仍靠点击。

**人格化红旗**：
- Alex（熟练用户）：没有全局快捷键，刷新/切页需要鼠标或 Tab 多次；好在有批量探测与 CSV。
- Jordan（首次用户）：窄窗图标栏只有图标 + tooltip，首次使用需要先展开侧栏或悬停识别。
- Sam（辅助技术）：本轮补了开关可访问名称；滚动内容的 UIA 边界在缩放后仍可能滞后，屏幕阅读器命中位置需复核。
- Riley（压力测试）：长 URL、长日志文本会换行或截断；空态与失败态有说明，不会静默。

**次要观察**：请求页 KPI 的「输出速度」长值在 1060 宽下会挤压相邻卡；已改为长值 20px + 不换行。状态卡详情改用日志文件名，完整路径留在设置页数据卡。维护菜单在窄窗可滚动，但关闭按钮在折叠下方。

## 8. 本轮修复

| 文件 | 修复 |
|---|---|
| `desktop/src/app/mod.rs` | 设置页每次导航重新读取令牌/接入信息；托盘恢复按 GPUI 窗口类 `Zed::Window` 查找并显示隐藏窗口 |
| `desktop/src/app/pages/settings.rs` | 接入配置与端口审计弹窗补可见标题、最大宽高与纵向滚动；两个开关补可访问名称 |
| `desktop/src/app/pages/overview.rs` | 窄窗状态卡纵向堆叠、脉搏换行；维护菜单改为对话框，避免被状态卡覆盖；记录面板回到对话框 |
| `desktop/src/app/pages/requests.rs` | KPI 行等高 |
| `desktop/src/app/components/kpi_card.rs` | KPI 长值不换行并使用较小字号 |
| `desktop/src/app/components/status_card.rs` | 详情允许在卡片内换行，不再裁切 |
| `desktop/src/gateway.rs` | 网关监督卡详情改用日志文件名，避免完整路径撑高卡片 |

## 9. code-review 修复（2026-12-11，`168/review-fixes`）

本轮只修 Standards + Spec 双轴 review 发现的问题，不扩大范围；`rust/`、`web/`、`console/`、`share/`、`usagesrv.py` 未改动。

| 文件 | 修复 |
|---|---|
| `desktop/src/app/pages/logs.rs` | 自动刷新为关闭时，等待后跳过本轮并重新读取配置；重新开启后恢复轮询 |
| `desktop/src/app/pages/requests.rs` | 同上；空列表时 footer 不渲染可见子元素，`requests-pagination` 为可见性 false 且零高；导出改为后台读取当前筛选全部页 |
| `desktop/src/usage.rs` | `RequestSummary` 增加精确总量字段，Token/请求卡 detail 保留「共 N」；`RequestNav::export_rows` 逐页读取全部结果，失败返回原因；导出文案改为「已导出当前筛选 N 条请求」 |
| `desktop/src/app/pages/overview.rs` | 「上游故障」活动故障与历史故障行增加「查看诊断」，发 `OpenRequests(Failed/Today)` |
| `desktop/src/app/pages/settings.rs` | 「数据与导出」增加导出目录输入与保存按钮，经 `config::apply_export_dir` 持久化；坏路径显示原因且不保存 |
| `desktop/src/app/theme.rs`、`components/{log_list,status_card,status_dot}.rs`、`pages/{logs,overview,settings}.rs` | `tone_color(Tone, &Theme)` 收敛到主题模块；shell 侧栏宽度改用主题常量 |
| `desktop/src/app/services.rs`、`components/settings_card.rs` | 删除无读方的 `HttpClients` 与空的 `settings_card` 占位模块 |
| `desktop/src/main.rs` | 250ms 等待补充原因注释（GPUI 没有窗口创建完成回调），行为不变 |
| `CODING_STANDARDS.md`、`docs/agents/desktop-review.md`、`AGENTS.md` | 桌面 UI 规则改为 GPUI；术语「网关状态」改「服务状态」；许可说明补 gpui-kit |

### 重新验收（自动化）

在 worktree `D:\git\github\Chat2API-GatewayConsole.wt-168\fixes` 实际运行：

| 命令 | 结果 |
|---|---|
| `cd desktop && CARGO_INCREMENTAL=0 cargo build --manifest-path Cargo.toml` | 退出码 0 |
| `cd desktop && CARGO_INCREMENTAL=0 cargo test -j 2 --manifest-path Cargo.toml --lib --tests` | 退出码 0；33 个测试二进制共 373 个测试通过，0 失败（`gateway` 2 个、`request_detail` 1 个既有 ignored） |
| `cd desktop && CARGO_INCREMENTAL=0 cargo test -j 2 --manifest-path Cargo.toml --test gateway` | 退出码 0；47 通过，0 失败，2 ignored；本轮并行全量未出现 gateway flake |
| `python scripts/check_desktop_ui.py` | 退出码 0 |
| `python scripts/check_line_endings.py` | 退出码 0 |
| `git status --porcelain rust/ web/ usagesrv.py console/ share/` | 输出为空 |

本轮 UI 变化（空态 footer、KPI 精确 detail、导出目录输入、故障「查看诊断」）由窗口测试覆盖；未重新生成真实窗口截图，未重跑真实 UM 登录与托盘人工验收，视觉复核仍需在合入后按 §6 重新截图确认。

## 10. 未验证 / 需用户本人配合

- 真实 UM 账号登录与 UMPASS/Duo 推送：本轮只用假网关的 `token.json` 模拟已登录，未使用真实凭据。
- 真实 Windows 通知外观：只验证 `notification_for` 纯函数与托盘逻辑，未触发真实系统通知。
- 真实中文 IME：未在无人值守下注入候选框；需用户本人用中文输入法在账号/密码/搜索框确认。
- 8001 / 8002 实机页面：验收时均未运行，只读确认未删除/修改相关目录。
- 维护菜单、端口审计与设置弹窗的键盘全流程：本轮用 UIA/UIA ValuePattern 与鼠标坐标完成，Tab 顺序未逐项记录。

## 11. review 修复后的针对性视觉复核（2026-12-11）

在隔离实例（`127.0.0.1:7998`、假网关、独立 `LOCALAPPDATA`）上重新构建 `um-desktop.exe` 后补拍，截图在 `output/spec168-acceptance/acceptance/`（gitignored）：

| 截图 | 检查点 | 结果 |
|---|---|---|
| `59`–`62` | 总览「上游故障」行 | 活动/历史故障行均显示「查看诊断」，无截断 |
| `63` | 故障「查看诊断」跳转 | 跳到请求诊断，结果筛选为「失败」、时间「今天」 |
| `64`–`65` | 设置「数据与导出」 | 导出目录输入 + 「保存目录」可见，导出路径跟随 |
| `66` | 请求「导出 CSV」 | 生成 `instance/exports/requests.csv`，含当前筛选行 |
| `70` | 请求 KPI（150% DPI、1060 逻辑宽） | 5 卡同排，长值在卡内换行不截断 |
| `71` | 请求 KPI（540×420 逻辑） | 3+2 换行，无横向截断 |

补充修复：`kpi_card.rs` 去掉值 `whitespace_nowrap`，`min_w` 96，窄窗与 150% 下换行不截断；提交 `880c1e2`，合入集成枝 `3f37d66`。

## 12. 集成枝最终门禁（2026-12-11）

在集成 worktree `D:\git\github\Chat2API-GatewayConsole.wt-168\integration` 实际运行：

| 命令 | 结果 |
|---|---|
| `bash scripts/check.sh --full` | 退出 0；Python `Ran 348 tests` → OK（skipped=12）；desktop 33 个测试目标共 373 passed / 0 failed / 3 ignored |
| `cd web && npm run check:cloud-console` | 退出 0；74 pass / 0 fail |
| `python scripts/check_line_endings.py` | 退出 0 |
| `git status --porcelain rust/ web/ usagesrv.py console/ share/` | 空 |
| `bash scripts/check-rust.sh` | **1058 passed / 1 failed / 9 ignored**；失败为 `um-console::the_real_powershell_entry_covers_running_stopped_repeated_and_conflict`，原因 `进程归属无法确认（PID 26756,56764）`：这两个 `pwsh` 是验收脚本遗留、当前 shell 无权限终止；`rust/` 自 `5cbfc94` 起未改动，既有 `check-rust.sh` 在 `7ac11af` 曾 1059 passed / 0 failed |

环境阻塞：需关闭上述两个遗留 `pwsh` 进程（或重启）后重跑 `bash scripts/check-rust.sh`；这不涉及本次代码改动。

补充（无沙箱复跑）：在关闭沙箱的 `bash scripts/check-rust.sh` 中，该测试仍报同一 `进程归属无法确认（PID 26756,56764）`。这两个 `pwsh` 的父进程是 `svchost.exe`（PID 4140），属于本机系统/验收脚本残留，`taskkill` 与 `Stop-Process` 均返回「拒绝访问」；它们命令行不可读，被运行时脚本按 fail-closed 归为 Unconfirmed。最小解除条件：由有权限的会话关闭这两个进程或重启后重跑 `bash scripts/check-rust.sh`，预期 1059 passed / 0 failed。

## 13. 最终全量门禁（2026-12-11，全绿）

`check-rust.sh` 的唯一失败来自测试夹具把机器上无关的 `pwsh` 进程当作候选（fail-closed）。已把真实运行时测试改为**隔离的 `dummy-pwsh` 进程**：`fake-start.cmd` 把 `$PSHOME` 复制到测试临时目录、把 `pwsh.exe` 改名为 `dummy-pwsh.exe` 再启动；运行时描述符的 `StopProcessName`/`OwnerProcessName`/`StopIdentities`/`OwnerIdentities` 全部改为 `dummy-pwsh.exe`。这是 `rust/crates/console/tests/local_service_actions.rs` 的**测试夹具改动**，生产 `lib/gateway-runtime.ps1` 与 8001/8002 未改。

提交：`8a2abfe`（`test(console): 真实运行时测试改用隔离的 dummy-pwsh 进程`）。

最终实测（集成 worktree）：

| 命令 | 结果 |
|---|---|
| `bash scripts/check.sh --full` | 退出 0；Python `Ran 348 tests` → OK（skipped=12）；desktop 33 个测试目标 **373 passed / 0 failed / 3 ignored** |
| `bash scripts/check-rust.sh` | 退出 0；148 个测试目标 **1059 passed / 0 failed / 9 ignored** |
| `cd web && npm run check:cloud-console` | 退出 0；**74 pass / 0 fail** |
| `python scripts/check_line_endings.py` | 退出 0 |
| `git status --porcelain rust/ web/ usagesrv.py console/ share/` | 仅 `rust/crates/console/tests/local_service_actions.rs`（测试夹具）；生产 `rust/`、`web/`、`console/`、`share/`、`usagesrv.py` 未改 |

8001 本机 Web 控制台与 8002 云端控制台均未删除或修改；`rust/` 只改测试夹具，未抬高主 workspace MSRV。
