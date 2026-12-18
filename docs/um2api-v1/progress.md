# 进度与恢复入口

[总体规划](README.md) · 最近记录于 2026-12-18。

## RC.2 · 登录修复与公开预发行

- [Windows x64 RC.2](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2) 已公开预发行。安装版和便携版均从 `780ef18a` 构建。[验收记录](rc2-validation.md)涵盖登录过期恢复、Duo 返回、真实协议调用、Windows 安装与更新验证。
- [并行任务与交付](../agents/parallel-work.md)补充了单人执行及工作树汇总。打包、版本、许可和签名测试已接入完整检查。[候选构建工具](../../packaging/windows/README.md)将准备、签名、草稿和公开发布分开执行。

## 阶段 1 · 工程基线与首批调查票

- 规划起点为 `main` 的 `0086c1147b78d4b6492d6b8036f99a7d3ee7d8d3`。更名后的[工程基线](baseline.md)固定在 `e27e668cd5b1863a44606342c03768f22ca368e8`。
- 已整理[决策](decisions.md)、[任务依赖](roadmap.md)、[验收条件](acceptance.md)和[风险](risks.md)。规划阶段只新增本目录文档。
- 经确认，GitHub 仓库已从 `dacintliaoyuan/Chat2API-GatewayConsole` 更名为 [dacintliaoyuan/UM2API](https://github.com/dacintliaoyuan/UM2API)。本地目录保留原名，origin 拉取和推送地址已同步。通过 GitHub API 和 `git ls-remote origin refs/heads/main` 核对仓库 ID 1410163497、默认分支 main 和远端提交均未变化。
- 仓库根执行 `python -X utf8 scripts/check_agent_work.py probe --worktree .`，本地主进程在 `b1fc160` 返回预期分支与提交。工具版本为 Cargo 1.100.0、Python 3.14.10、Node.js 26.13.1。
- 首次试调遇到 503，登录恢复后单个只读任务完成。随后在工程基线上复核了双路、四路、六路并发短任务。未验证长任务并发容量或票枝预检。
- 初测生产及运维 148,327 行，测试与辅助 110,953 行。已发布[首批六张调查票](investigations.md)（#204–#209），确认状态与标签，均无票间阻塞。
- 阶段 1 结束时未建立集成分支或分派实施票。以下阶段 2 结果均为隔离调查，尚无正式产品的提速或精简率。

## 阶段 2 · #209 退出与后台占用调查

2026-12-15 在仓库根 `4e3a35a` 加本轮测试改动，执行[网关专项](baseline.md)与下列普通构建原生验收。仅使用本机隔离资料、合成上游及开发二进制。

```powershell
python -X utf8 scripts/check_desktop_native.py --app desktop/target/test/debug/um-desktop.exe --gateway rust/target/debug/um-gateway-candidate.exe
```

- 初始 7999 被其他程序用作出站连接，未发现旧桌面监听。连接释放后网关专项四项通过。端口号本身不能证明有残留实例。
- 两次原生运行均在收起后保持流式请求可用，恢复后收到完整结尾。托盘明确退出后原程序和隔离网关正常结束，7998 可独占重绑。第二轮增加隔离目录残留进程检查并通过。
- 核对启动前、托盘和退出后快照，一项既有计划任务定义未变，无匹配的当前用户 Run 启动项。每轮退出后用 Get-ScheduledTaskInfo 核对下一次任务执行，结果均为 0。复查原进程及直接子进程无残留，7997–7999 可重绑，既有 8000/8001 进程身份未变。

2026-12-16 沿用上述版本和本轮脚本，按[原生窗口与托盘](../agents/desktop-preview.md)补测启动前、窗口显示、托盘、退出、下一轮守护任务完成五个时间点。原始证据保存在本机 `tmp/desktop-native/run-*`。

- 首次自动观察时，任务的状态与结果分两次读取，恰好跨越下一轮启动。脚本将仍在执行的结果误报为失败。补入替身测试重现此路径，改为等到本轮完成。保留真实非零退出码的失败检查。仓库根执行 `python -X utf8 -m unittest tests.test_desktop_native tests.test_desktop_acceptance`，17 项通过。
- 普通构建对上述命令追加 `--watch-cycle`。从触发托盘退出探测到应用和网关结束共 3,831 毫秒，包含菜单操作。退出后下一轮守护任务结果为 0，没有拉起隔离实例。
- 用 `python -X utf8 scripts/build_desktop_tray_fixture.py --target-dir desktop/target/test` 构建并核对同版故障副本，以该副本替换 `--app` 并加 `--fault-copy --watch-cycle`。托盘不可用时能从任务栏还原，解除模拟故障后图标恢复。退出耗时 3,301 毫秒，下一轮守护任务结果为 0。
- 两轮均收到完整流式响应，五次快照各有一项相关计划任务、无匹配 Run 启动项，定义不变。退出后及下一轮任务完成后 7998 均可独占重绑。另核对两轮原 PID 与直接子进程，无残留，7997–7999 可重绑，既有服务进程未变。
- 原生脚本先启动隔离网关，桌面接管同一份合成实例资料。网关专项另测自行拉起与复用。各轮使用新目录，不覆盖无配置首次注册自启、复用同一目录重启、长期运行、系统重启、实际安装卸载或真实账号路径。#209 保持开放。

## 阶段 2 · #206 图表历史复测

2026-12-16 用同一窗口测试分别运行历史源码和当前版本。原先只看固定读数消失的断言会漏掉隐藏选择。改成切回原指标并补测连续缺失时段后，历史实现 3 项失败，当前实现 4 项通过，桌面全量 568 项通过、4 项按约定忽略。命令、作用域与证据见[历史复测](chart-regression.md)。

## 阶段 2 · #204、#205 流式与计量

2026-12-16 在 `204e636` 加本轮测量脚本，完成[两批各五轮对照与异常复现](stream-study.md)，另做[七轮取时实验](stream-timing.md)。每轮直连和网关各 100 个正常样本，退出后核对 107 条独立记录，端口可重绑。用每轮保存的二进制和原始记录复核 SHA256、分位数、请求 ID 唯一性与总消耗。17 轮共 3,400 个正常样本，含预热和异常的网关记录共 1,819 条。

- 提前结束写入的实验让四段合成短流整次读完的中位数从约 122 毫秒降至 31–51 毫秒。第二批未复现第一批约 0.52 毫秒的末段等待。本机剩余波动主要出现在生成账本本地时间的调用中。尚未改正式网关或时间格式。
- 首次 502 后客户端取消，十轮均在约 501 毫秒后又观察到一次上游请求。首段前后取消时，静默 1 秒仍未观察到上游关闭。已知重试消耗还会在诊断汇总和图表中漏计。记录条数正确不能证明连接已经释放或各处总量一致。
- 原始摘要保存在本机 `tmp/um2api-phase2/` 下的 `confirm-*.log`、`observed-*.log`、`timing-check-*.log` 与 `clock-*.log`。各首行指向隔离目录。以[重放脚本](replay.py)在新的源码归档验证四个构建，独立重试用量断言如预期失败，正式 Rust 路径的 53 项定向测试通过。

## 阶段 2 · #207、#208、#209 桌面与发行调查

2026-12-16，仓库根 `204e636`，补测在 `9ed2aa9`。生产源码不变。下列调查用独立的 GPUI 窗口、合成记录和模拟上游。没有更改个人登录数据、已有守护任务或产品配置。

- [#207 本机页面](web-retirement.md)已追到请求详情。桌面详情对缺文件和路径冲突显示同一句错误，Web 在部分失败且没有返回行时隐藏了失败原因。保留本机 Web、8001 和云端共享逻辑。8,057 行是本机专属目录规模，不能当作已删除的代码。
- [#208 总览与侧栏](desktop-study.md)对照 Argus v0.8.0 源码，复现 800 缩至 799 时的工具栏跳变、文字换行与请求表格阻断外层滚动。保留当前图标和六页基线。离线画册在本机 `output/um2api-phase2/index.html`，含 190 张窗口原图，其中 142 张为连续帧。未修改正式界面。
- [#209 首次运行与退出](runtime-study.md)复测桌面自行启动同目录网关，以及端口被占、程序缺失和两种路径冲突。正常合成流完整，明确退出后未见本轮程序残留。预置配置下既有计划任务与登录启动项不变。首次无配置启动会尝试注册自启，仍需在干净环境用最终发行包验证。

## 阶段 2 · 最终复核

2026-12-16 在仓库根用 Git for Windows 的 Bash 与[基线环境](baseline.md#构建与测试条件)复测。工作树包含本轮测量脚本、测试和文档，个人工具配置未纳入提交。

| 版本和操作 | 实际结果 |
|---|---|
| `204e636` 上的 `bash scripts/check.sh --full` | 退出 0。Python 387 项含 12 项跳过，桌面 568 项通过，4 项需要单独启动网关 |
| 同一版本按下方命令补跑网关专项 | 4 项通过，失败、忽略和缺项均为 0。测试名称与常规流程忽略的 4 项一一对应。7997、7998、7999 均可独占重绑 |
| `9ed2aa9` 加探针诊断和复跑信息，重新执行 `bash scripts/check.sh --full` | 退出 0。Python 389 项含 12 项跳过。桌面 568 项通过，4 项按约定忽略，矩阵缺项 0。Web 契约 80、日志 4、本机视图 29 项通过 |

```powershell
$env:UM_DESKTOP_REAL_GATEWAY = (Resolve-Path rust/target/debug/um-gateway-candidate.exe).Path
python -X utf8 scripts/check_desktop_acceptance.py --mode gateway --target-dir desktop/target/test --evidence-root tmp/um2api-phase2/gateway-final
```

Python 的既有 `HTTPError 404` 资源清理警告仍在。最终两轮日志在本机 `tmp/um2api-phase2/final-v2.log` 与 `final-v3.log`。这两次全量检查不包含独立 Rust 工作区全套、真实登录或发行验收。Rust 定向结果见[流式复测](stream-study.md#重放实验与反例)。历史反例、实验断言失败与常规检查的结果分别记录。

## 阶段 3 · 第一批修复

2026-12-16，从 `2c56c22` 起步，分别在 `7087805`、`b3b5896` 将计量和网关改动合入本地 `codex/um2api-v1`，`6f032fc` 增加桌面回归。命令、构建标识、失败对照与结果见[阶段 3 修复与验证](stage3.md)，适用条件见[重试规则](../invariants/retry.md)。

- 等待重试或再次发送前确认断开时，网关停止发送。7 种入口的断开和保持连接对照均通过。抓取按中断收尾，主动退出独立结算。
- 本机按物理记录汇总能归属的重试消耗，保留逻辑请求数。今日、诊断和图表在 120 + 5 的例子中均为 125，跨小时和分页核对通过。旧账本只读。
- Rust 全量 1,097 项通过，9 项忽略，另补测隔离 Edge 2 项通过。完整检查退出 0，桌面常规 570 项和独立网关 4 项通过。托盘退出后端口释放，下一轮守护任务未拉起测试实例。证据在主工作树 `tmp/um2api-phase3/`。

## 阶段 3 · 第二批修复与阶段 4 首组性能对照

2026-12-16，从 `285dc3a` 继续，在本地集成分支推进到 `d2ae7fc`。本段只记录已集成的范围。全量验收和本地 `main` 快进另记。

- `d01d094`、`d4e7954`、`096c2ed` 增加时区和跨日、桌面筛选与导出、图表真实零值与缺失值的测试。
- `46557b8`、`65c39e1` 处理客户端取消后的静默读取回收，以及上游已结束时先交付排队内容。流式响应结束和错误提示的送达状态还在单独复测。
- `a9a9448`、`9c5ba6d`、`112f79b`、`d2ae7fc` 依次修正读取边界、减少无用明细、保持游标标识、限制有效记录占用。见[账本窗口与请求分页](stage4-ledger.md)。完整响应差分 5,058 份一致，包含 624 份预期错误。

## 模型、Windows 运行检查与 Chat 结束边界

2026-12-16，本地集成分支从 `d2ae7fc` 前进到 `d849373`，另在票枝复测 Chat 终态。以下记录不代表已部署。

- `4ecdf21` 更新 DeepSeek 默认与优选模型为 1214。在集成树根用 `git grep` 核对所有跟踪文件，未发现旧模型引用。未改写历史、用户数据或正在运行的网关。
- `77ebdf3` 增加 Windows 发布脚本的 npm 调用回归，`097e7b4` 针对偶发丢失方向键的隔离托盘测试补上有界重试，`d849373` 将其纳入现有 Windows 工作流。
- 在 `96d0bde` 票枝根提取工作流命令，8 组隔离脚本均按预期传回首个失败码或成功码。首次运行真实发布测试超过外层 120 秒。随后在该提交的临时副本根分别执行 `pwsh -NoProfile -NonInteractive -File tests/local-release.Tests.ps1` 与 `pwsh -NoProfile -NonInteractive -File tests/desktop-tray-menu.Tests.ps1`，前者 18 项通过，后者退出码 0。日志在主工作树 `tmp/um2api-phase3/resume1214/` 的 `valci43.log` 和 `ci43wide/`。尚未在 GitHub 托管运行器验证。
- `c6eb108` 的 Chat 末行对照按最后一次检查前后分别核对。详见[正常短流与错误帧](stage3-streams.md#正常短流与错误帧)。新的异步交错用例与[历史缺陷](stage3-history.md)分开统计。

## 请求详情与六页布局基线

2026-12-16，`925b21e` 将请求详情重读修复合入本地集成分支。关闭抽屉、切换请求、读取正文与删除正文不再共用旧日志回调。缺文件、零字节、只有空白行、尾行尚未结束、损坏、无匹配和读取失败分开处理。旧记录仍可见时保留其读取范围。

在 `codex/um2api-s3-detail` 票枝根，以 `a437449` 加新断言运行 `cargo test --offline --locked -j 2 --manifest-path desktop/Cargo.toml --test usage whitespace_only_complete_lines_are_empty_not_no_match -- --test-threads=1`，失败 1 项。加入修复后，`2ee01d9` 对应状态通过以下检查。日志在主工作树 `tmp/um2api-phase3/resume1214/` 的 `detred43.log`、`detgreen43.log`、`detfull43.log`。

- `python scripts/check_desktop_clipboard.py` 通过。
- `cargo test --offline --locked -j 2 --manifest-path desktop/Cargo.toml --test usage --test requests_page -- --test-threads=1` 通过 65 项。
- `cargo test --offline --locked -j 2 --manifest-path desktop/Cargo.toml --lib --tests -- --test-threads=1` 通过 588 项，忽略 4 项。这是票枝的桌面结果，合并后仍需复测。

[六页实机对照](stage5-layout.md)补齐四组窗口、导航和滚动基线。132 张图已逐张核对选中页面与文件摘要。账号入口高度和请求指标列宽仍为临时方案。

## 阶段 5 · 第一轮预览反馈

2026-12-17，按[首轮体验反馈](stage5-feedback.md)实施。第一轮示例预览已经退出。新版在本机隔离数据下验收，供体验后再进入下一轮。下表记录独立票枝结果，集成回归和新版实机还需单独核对。

| 反馈 | 票枝提交 | 本地合入 | 验证 |
| --- | --- | --- | --- |
| 06 遮罩只关闭当前详情 | `902fee2` | `20f2aa1` | 旧版模拟按下并松开时未正确关闭。修复后同一坐标再点一次才打开下层记录，桌面 589 项通过 |
| 16 侧栏灰底与强调色竖条 | `374f236` | `4c522b3` | 浅色和深色下核对选中、悬停和按下的绘制颜色，桌面 589 项通过 |
| 04 总览只保留地址复制 | `606fbee` | `73b1dfe` | 确认原诊断入口移除，两个地址的完整文本与详情操作保留，桌面 588 项通过 |

以上各项在对应票枝仓库根先运行 `python scripts/check_desktop_clipboard.py`，再用 `CARGO_INCREMENTAL=0 cargo test --locked --offline -j 2 --manifest-path desktop/Cargo.toml --lib --tests -- --test-threads=1`。各有 4 项真实网关测试按环境要求忽略。保留本地 `tmp/um2api-phase3/resume1214/` 下的 `scrimFull49.log`、`navFull49.log`、`cleanFull49.log`。每项通过独立需求与代码复核以及交付、合入检查。

同一轮已在 `ff124f1` 合入侧栏反向续接，在 `bcedb5d` 合入筛选更新时保持请求指标卡底色。新侧栏控件、图表、外观、动作反馈与最终预览仍在进行。

### 预览 03 的体验停点

2026-12-17，[隔离实机预览](stage5-preview-03.md)已交付。八轮交互与两次启动退出分别复核，完整证据只对应这份组合。保留试用入口和原窗口，后续正式分支的回归与发布验收另记。

## 预览交付后的正式分支

2026-12-17，以下结果对应本地 `codex/um2api-v1` 和注明的票枝。试用入口仍指向原来的 03 组合。用户可以继续体验，后续提交不覆盖该目录。

| 范围 | 票枝提交 | 本地合入 | 已核对的行为 |
| --- | --- | --- | --- |
| 背景读取 | `6e32284` | `b862348` | 读取前验证 WebP 容器并限制图片解码与转换内存。 |
| 中英文使用说明 | `b9a0c8a` | `eafae66` | 补齐候选验收和常见故障路径，区分用户操作与部署步骤。 |
| Chat 流式结束 | `cbb0be3` | `67be86b` | 保留已写出的末帧和停机前已消费的明确上游错误，未写出内容不计成功。 |
| 第三方组件 | `bff1dba` | `65f8004` | [许可核查记录](licensing.md)列出五个目标共 405 个第三方 Rust 包和 6 个本地包，随包材料尚待核对。 |
| 图标反馈 | `8c5d776` | `2fef01f` | 按动作区分反馈，鼠标释放后复位按压状态。 |
| 总览与请求趋势 | `77dc880` | `35dc304` | 降低深色主题中的图线亮度。总览按模型填色，柱体平时 68% 不透明，高亮时 84%。刷新时按模型名保持高亮，分项过多可滚动。 |
| 请求详情 | `a9dc1b4` | `8bafb07` | 抽屉关闭动画结束前阻止底层长表接收滚轮，正常关闭后恢复列表与页面之间的滚动交接。 |
| 启动与重启 | `18736f9` | `744ced6` | 网关还未确认运行时，核验和登录不会用上一次运行的状态发出请求。保留已加载的本机记录和重试入口。 |
| 网关归属应答 | `5c55897` | `a657b5d` | 本机桌面模式只对合法挑战返回可验证的应答，普通健康检查保持兼容。桌面端的正式核验仍待接入。 |
| 日志来源 | `93c32fa` | `4fcf2e1` | 菜单、已选标签和提示隐藏敏感内容，查询使用原始来源键。读取错误保留故障类型并隐藏查询地址。 |
| 设置与外观 | `694150b` | `3e4f6b2` | 统一设置行布局。支持主题、强调色预设和自定义颜色、背景材质、色调、图片与重置。 |
| 本机 HTTP 跳转 | `ef267ec` | `dba5cda` | [桌面请求检查](stage3-desktop.md)通过。拒绝跳转，错误提示仅保留对应状态码。 |
| 总览账本计算 | `a5ad7a6` | `86ae32c` | [一次读取对照](stage4-ledger.md)的 5,184 项结果一致。此提交提供计算接口，桌面接入单独验收。 |
| 三协议断连与缓存计量 | `4473f99` | `fd25f6f` | [断连和结算复核](stage3-streams.md)覆盖末帧与对端半关闭。两种系统的定向测试通过，候选进程 113 个合成场景通过。 |
| Rust 许可收集工具 | `5e8062b` | `5de9979` | [合入后盘点](rust-notices.md)两份清单一致。15 项缺少原文，2 项缺少仓库信息，严格模式按预期拒绝输出。 |
| 入口进程停止转发 | `c1bc6ef` | `1680edd` | [独立入口和工作进程](stage3-streams.md)用 90 个场景对照，旧版 45 次转发了应拦截的末帧，新版 0 次。 |
| 日志脱敏 | `e52a7cb` | `b203f99` | [桌面日志复核](stage3-desktop.md)对照管理字段旁的故障原因、计量及复制文本。 |

- 在 `s3-fin` 票枝根目录运行 `cargo test --locked --offline -j 2 --manifest-path rust/Cargo.toml -p um-gateway --lib` 并在同一命令中逐项附加 `--test <目标>`，末尾加 `-- --test-threads=1`。目标为 `chat_aliases`、`chat_budgets`、`chat_commit_gate`、`chat_completion`、`chat_disconnect`、`chat_forwarding`、`chat_ledger`、`chat_reasoning_commit`、`chat_retry`、`chat_stream_errors`、`client_errors`、`retry_cancel_matrix`、`stream_silent_disconnect`、`upstream_recovery_wait`、`messages_stream`、`responses_stream`。17 组通过 223 项，忽略 1 项。原有 `readonly.rs` 未使用导入警告仍在。命令和输出保留在 `tmp/um2api-phase3/resume1214/finReg56.log`。未用真实 UM，未重跑原生停机全过程。
- 图标票在该票枝根目录按上面的桌面全套命令通过 653 项，忽略 4 项，记录为 `icon55bAll.log`。本次仅记录票枝结果，尚未在最终集成程序上验收。
- 在 `2fef01f` 集成树根目录运行 `python scripts/check_docs_references.py` 与留存的 `python -B -X utf8 <证据目录>/guide56/check_current.py` 均通过。首轮临时检查只匹配旧标题而失败，保留失败记录，按实际部署顺序与中英文表述复核。许可计数依据锁文件与离线依赖树，未读取个人 Python 安装目录，也未核验最终分发包。发布、签名和推送均未执行。

### 图表、详情与重启的组合复测

2026-12-17，在各票枝根目录先运行 `python scripts/check_desktop_clipboard.py`，再运行 `CARGO_INCREMENTAL=0 cargo test --locked --offline -j 2 --manifest-path desktop/Cargo.toml --lib --tests -- --test-threads=1`。趋势、详情与重启票分别通过 660、603 和 621 项，各忽略 4 项。日志为证据目录 `tmp/um2api-phase3/resume1214/` 下的 `trendDelivery57All.log`、`wheelExit56All.log`、`startWait57All.log`。

合入重启票时，总览刷新和测试辅助函数有重叠。保留按模型名定位、清除过期请求的重试计数，以及根据窗口高度或维护记录构建页面的测试入口。诊断复制按钮已删除，检查改为确认按钮缺席并核对屏幕上的诊断已脱敏。先在隔离副本运行总览和外壳两组测试，通过 103 项。随后核对正式合并的三个重叠文件与该副本逐字节相同。

在本地集成树根目录对 `744ced6` 的合并内容运行剪贴板检查、`python scripts/check_desktop_ui.py` 和上述 Cargo 命令，将 `--lib --tests` 换为 `--lib --test overview_page --test gpui_shell --test settings_page --test gateway --test overview --test recent_issues`。7 组通过 306 项，忽略 4 项。日志为 `resume1214/startCompose57.log` 和 `batch-startup39/s3-startup-merge-18736f92.log`。这批测试未连接真实 UM，也没有替换[预览 03](stage5-preview-03.md) 或复跑安装版。端口被其他实例接管时的核对仍由后续测试覆盖。

### 桌面归属、日志和外观

2026-12-17，在 `s3-source` 和 `s5-look` 各自票枝的根目录先运行 `python scripts/check_desktop_clipboard.py`，再运行 `CARGO_INCREMENTAL=0 cargo test --locked --offline -j 2 --manifest-path desktop/Cargo.toml --lib --tests -- --test-threads=1`。两次均为 43 组，分别通过 673 和 675 项，各忽略 4 项。日志在 `tmp/um2api-phase3/resume1214/` 的 `srcStable58All.log` 和 `lookUi59All.log`。

- 日志读取分开验证拒绝连接、超时、正文中断。旧逻辑在三个场景都没能给出预期结果，修复后定向 74 项通过。保留 `srcTransportRed58.log` 和 `srcTransportGreen58.log`。
- 外观使用模拟窗口从设置页打开、关闭选色器并点击预设。合入时核对两处主题的调色板，保留原有深色图表调整。尚未在这份合并版本上实测 Windows 桌面窗口管理器的材质效果。
- [桌面网关检查](stage3-desktop.md)记录了真实候选进程与动态端口的结果。验收未使用个人账号或在用网关。

## 阶段 5 体验停点与阶段 6 预览 04

2026-12-17，已交付本机 Windows x64 的安装版、便携版和 SHA-256 清单。详见[预览 04 的隔离验收](stage6-preview-04.md)。交付快照以 `3977762b` 为基础，叠加独立工作树成果。维护时先核对产物摘要和逐文件记录，不能从当前分支名推断试用包的内容。

- 已合入本地集成的交互修正包括模型列表高度、窄窗外观布局、刷新悬停轻摆与点击旋转、设置二级导航指示条、账号菜单外点收起、导出与路径选择复制、趋势读数框定位。原生脚本还加强了对本次菜单归属的核验。
- 交付快照的登录时序、网关归属、存储和品牌等工作仍在分票复核。上一组组合源码通过 916 项、忽略 4 项，交付快照针对发生变化的部分通过 330 项。5 次隔离运行均退出并释放动态端口，既有计划任务和启动项没有增加。干净机器与真实账号待验。
- 暂停改动试用界面。后台继续核对更新、网关回调、性能、文档与许可。应用内的更新流程还未接通。安装脚本验证和离线签名互通均不能替代完整更新验收。没有推送、打标签、签名发行或发布。

## 试用期间的本地集成（2026-12-17）

- `acd1a68c` 分开安装版和便携版数据目录，`be3b3979` 统一标题和托盘名称，`25aed68c` 合入 Windows 当前用户 DPAPI。安装程序默认目录为 `%LOCALAPPDATA%\Programs\UM2API`，用户数据在 `%LOCALAPPDATA%\UM2API`。见 `packaging/windows/UM2API.iss`。不迁移旧产品数据。
- 在集成根按两次合并的最终文件，依次执行 `python scripts/check_desktop_clipboard.py`、`python scripts/check_desktop_ui.py` 和 `cargo test --locked --offline -j 2 --manifest-path desktop/Cargo.toml --lib --test account -- --test-threads=1`。前两项均成功，品牌阶段通过 102 项，凭据阶段通过 106 项，均无忽略。保留了带令牌的回环认证夹具，覆盖凭据密文回读、篡改拒绝、回滚与清除。使用合成凭据，未验跨 Windows 用户和其他平台。
- `38f6439d` 与 `7f04dbff` 合入首屏认证顺序和登录恢复处理。`9615cc44` 合入同一次账本快照读取。见[总览复测](stage4-ledger.md)，10 万条合成记录的本机计算中位数从 1,395.08 ms 降至 419.01 ms。
- `24732150` 合入离线更新清单工具，`4e6fdd70` 补录第三方许可材料。安装包、下载校验、应用内更新和许可完整性分别验收。当前试用包保持不变，尚未完成应用内更新和严格许可核验。

## 2026-12-17 · 本地预览 05

[安装与登录验收记录](stage6-preview-05.md)。用户试用到此暂停，后续核对预览 05 和集成分支的差异。

## 2026-12-18 · v1.0.0-rc.1 发布前核对

[候选说明](release-candidate.md)介绍安装、客户端接入和更新。[隔离验证](candidate-verification.md)列明测试环境、版本、测量结果和未覆盖的场景。[应用内更新](../invariants/update-install.md)说明哪些条件下可以停机、替换或恢复程序。

- 登录页面准备就绪且账号一致时，后台可以直接填写空白输入框。需要用户操作的 Duo 页面才会显示。主动选择浏览器登录时仍由用户输入。表单等待、Duo 等待与模型首字耗时分别计时。
- 关闭窗口沿用用户的托盘偏好。从托盘退出会结束本实例，释放它的监听端口。已有的外部网关、计划任务和其他桌面实例不属于本次安装的接管范围。
- 安装版和便携版都可以从「设置 → 关于」检查更新。自动检查只负责提示。下载、确认安装和等待在途请求是不同步骤。签名覆盖更新清单，清单记录安装包和便携包的 SHA-256。两个程序没有 Windows 代码签名。
- RC.1 的成品验收使用本机 Windows x64 隔离目录。自 RC.2 起，GitHub CI 也在托管 Windows 上安装和卸载成品。正式发布前还要在另一套干净的 Windows 上复测安装和便携布局。

每次发布以 [GitHub Releases](https://github.com/dacintliaoyuan/UM2API/releases) 上的实际标签、附件和对应提交的 CI 结果为准。旧预览的证据仅覆盖各自标记的版本。
