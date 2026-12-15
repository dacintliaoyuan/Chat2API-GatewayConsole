# 阶段 3 · 取消重试与用量核对

2026-12-16，Windows 本地开发工作树，起点 `2c56c22`。本轮只处理[候选清单](implementation-candidates.md)的第 1、3 项。判断条件和例外见[重试时的取消与用量](../invariants/retry.md)。

## 修复前

以下命令都从对应工作树的仓库根运行。使用固定北京时间的合成账本、独立回环上游和独立网关目录。未改写旧账本。

| 检查 | 实际失败 |
|---|---|
| `scripts/measure_chat_stream.py`，release 网关，2 轮 | 第一次 502 后客户端断开。上游在断开 501.495 毫秒后又收到一次 POST，时间线有两个 `sent`，账本仍只有一条 `client_disconnected` |
| 同版网关，首次上游响应为 502，`Retry-After` 为 1 秒，第二次固定返回 404 | Chat、Responses、Messages 的流式及普通请求和 Embeddings 共 7 种入口，取消组和保持连接组均收到 2 次 POST |
| 同版网关，上游在返回响应头前断开，或返回 200 但未送出任何流事件 | 前者 7 种入口、后者 3 种流式入口，客户端取消后均有第二次 POST |
| 同版网关，7 个客户端在上游要求等 8 秒时一起断开 | 5 秒后仍未等到取消结算。此时关闭隔离网关才写下 7 条 `cancelled`。另组客户端保持连接，主动退出正常记录 7 条 `cancelled` |
| 控制台 `attached_retry_cost_matches_today_row_summary_and_bucket`、桌面 `known_retry_cost_agrees_across_overview_diagnostics_and_model_series` | 今日和行 125，汇总和图表 120 |
| 桌面 `a_retry_before_the_hour_boundary_keeps_its_cost_but_adds_no_request` | 总览 9 点为 5，诊断图同一小时为 0 |
| 桌面 `diagnostics_search_page_and_link_only_matches_for_this_request` | 两页 61 条逻辑记录共用一个 ID，另有一条 2 Token 重试，原汇总为 610，预期 612 |
| 计量首版 `5a06366` 的重复 ID 反例 | 两条同 ID 的逻辑请求让一条物理重试被加了两次，实际 174，预期 169 |

## 复测方法

```powershell
cargo test --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --lib server::tests:: -- --test-threads=1
cargo test --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --test chat_disconnect --test retry_cancel_matrix --test embeddings_forwarding --test retry_matrix --test upstream_recovery_wait -- --test-threads=1
cargo test --locked -j 2 --manifest-path rust/Cargo.toml -p um-console --test local_um -- --test-threads=1
python scripts/check_desktop_clipboard.py
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
cargo test --locked -j 2 --manifest-path desktop/Cargo.toml --target-dir desktop/target/test --test usage -- --test-threads=1
cargo build --offline --locked --release -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
python -X utf8 scripts/measure_chat_stream.py --gateway rust/target/release/um-gateway-candidate.exe --rounds 2
```

测量脚本允许观察到一次或两次发送。验收时另外核对 `cases.cancel_retry` 的 `attempts` 为 1、`sent_after_cancel_ms` 为空、事件依次为 `received`、`sent`、`finished`。保持连接的 `retry` 应发送两次并成功。不要用只重放旧提交的 `replay.py retry` 判断当前树是否修复。

## 分票验证

- 网关票 `fdbd68b` 覆盖七个入口。首次 502 后在等待期内断开时，等到下一次发送前就能读到唯一结算。连接保留时，分别允许第二次返回 200 或 404。Embeddings 在退避中主动关停实例的用例通过。
- 复核发现首版虽然停止了重试，仍会把取消当作成功交付。开启抓取复测，7 个取消场景都标成了 `complete`。`d7696be` 将已断开分支贯穿到请求收尾，在有恢复许可时调用 `complete(false)`。复测 7 个取消均为 `interrupted`，7 个最终返回 404 的对照均为 `error`。检查许可交付的分支代码，另跑恢复队列回归。
- 计量票 `30e18b5` 从筛选后的逻辑请求提取有效 ID，再扫描同范围的重试记录。这样同一条物理消耗只计一次，翻页不会改变汇总。控制台 33 项通过。以该提交的 `rust/`、`desktop/`、`assets/` 和本轮桌面测试运行 `usage`，30 项通过。跨小时的两格分别为 5 和 120，61 条记录分页后汇总均为 612。
- 两票从 `2c56c22` 各自建立工作树，先在网关票执行只读试调，以路由元数据和工具结果核对实际模型及路径。实现与独立规范、需求复核都使用 DeepSeek。集成负责人另做对照实验。两票分别通过 `scripts/check_agent_work.py` 的 `delivery` 和 `landed` 核对。批次计划和日志只保存在本机。

## 发送前断开实验

在独立的 `git archive` 源码副本中，用临时脚本 `permit_probe.py` 在第二次调用 `dispatch.authorize_send()` 前暂停。此时网关已经连接上游。关闭客户端，用同一个客户端连接的副本执行 `peek` 确认 EOF，再恢复原发送路径。正式代码中没有这个测试屏障。各副本从仓库根运行以下命令。

```powershell
cargo test --offline --locked --manifest-path rust/Cargo.toml -j 2 -p um-gateway --test stage3_permit -- --test-threads=1 --nocapture
```

计量票 `30e18b5` 的网关与起点相同，7 种入口均多发了一次。网关票 `fdbd68b` 和集成版 `6f032fc` 各 7 项通过。上游只收到一个 POST，账本只有一条 `client_disconnected`。时间线为 `received → sent → retry → finished`。其中 `retry` 表示进入下一次尝试，发送被拦下。退避中已经确认断开时，时间线为 `received → sent → finished`。该实验只检查指定的断开时刻。

## 独立核对账本顺序

以固定北京时间 2026-11-17 12:00 查询今日，页面大小为 1。两条逻辑请求使用不同的有效 ID。依次排列下列 5 条记录，遍历全部 120 种顺序。每种顺序核对全部、日常、测试、模型 alpha 和模型 beta 共 5 种查询。

| 模型与来源 | 逻辑请求 | 物理重试 | 预期消耗 |
|---|---|---|---|
| alpha，日常 | 10 点，100 + 20 | 9 点，5 + 0，另在 10 点有 3 + 1 | 129 |
| beta，测速 | 11 点，50 + 2 | 11 点，1 + 0 | 53 |

在仓库根把临时探针 `stage3_orders.rs` 放入 `rust/crates/console/tests/`，运行 `cargo test --offline --locked --manifest-path rust/Cargo.toml -j 2 -p um-console --test stage3_orders -- --nocapture --test-threads=1`。原版第一次全范围汇总为 172，预期 182。用 `git archive` 分别提取计量票 `30e18b5` 和集成版 `6f032fc` 的 `rust/`，在单独的构建目录重跑，各 600 组通过。覆盖分时消耗、逻辑请求数、模型分组、平均耗时和样本数。临时探针只用于本机实验。这是对指定输入的有限检查，不能推出所有历史账本均正确。

## 集成网关实测

本地 `codex/um2api-v1` 在 `7087805` 合入计量，在 `b3b5896` 合入网关。`6f032fc` 只增加桌面测试。按上面的命令从集成工作树根构建 release 网关。将二进制复制到主工作树的 `tmp/um2api-phase3/after-gw.exe`，与构建输出核对 SHA256 一致。

| 网关 | SHA256 |
|---|---|
| `2c56c22` | `f82e5fe91e4a4480c4976a66b689390328a866a6cfd3520b0cfde3227aae7e44` |
| `b3b5896` | `3605de808b3ecb9b0efa84dbaf8a9b4b60d9d25d7a653cca710881e3aae7196e` |

对副本执行上面的两轮流式测量，退出后核对 11 条记录。取消时上游只有 1 次 POST，断开后发送列表为空。账本记录 `client_disconnected`，估算输入 5、输出 0。保持连接时上游收到 2 次 POST，客户端收到 `[DONE]`，状态为 `ok`，上游报告输入 10、输出 4。

下列补充实验从集成工作树根执行，`$logs` 指主工作树的 `tmp/um2api-phase3` 绝对路径。临时脚本和日志仅在本机保留。

| 操作 | 结果 |
|---|---|
| `python -X utf8 "$logs/probe_protocols.py" "$logs/after-gw.exe" $kind` | `502`、`429`、`503`、`transport` 各 7 种入口，`preamble` 只测 3 种流式入口。31 个断开场景均只有一次 POST，31 个保持连接的对照均重试一次并收到预设的 404。后两种故障分别模拟响应头前断开和 200 后没有流事件 |
| 同一脚本末尾参数改为 `502 capture` | 核对 14 条抓取记录，7 条中断、7 条错误 |
| `python -X utf8 "$logs/probe_shutdown.py" "$logs/after-gw.exe" 3 clients` | 7 个客户端同时在 8 秒退避中断开。三轮分别在 35、32、22 毫秒观察到全部结算为 `client_disconnected`。耗时仅代表这三轮本机样本 |
| 同一脚本末尾参数改为 `3 shutdown` | 保持客户端连接，主动关停网关，三轮分别得到 7 条唯一的 `cancelled` 记录 |
| `python -X utf8 "$logs/probe_thinking.py" "$logs/after-gw.exe"` | 在已送出非空 `reasoning` 或 `reasoning_content` 后截断，分别关闭或保持客户端连接。四组均为一次 POST、一条 `upstream_eof_without_done`，未发生重试 |

## 集成回归

2026-12-16，Windows 集成工作树根，使用 Git for Windows 的 Bash。Rust 全量启动于 `b3b5896` 加桌面测试和文档草稿。桌面测试提交为 `6f032fc`，两版的 Rust 工作区相同。后续检查用 `6f032fc` 加文档草稿。专项与全量有重叠，分开记录。

| 操作 | 结果 |
|---|---|
| 上方网关、控制台和桌面定向命令 | 网关 48 项、控制台 33 项、桌面 `usage` 30 项通过 |
| `bash scripts/check-rust.sh` | 1,097 项通过，0 失败，9 项忽略 |
| `bash scripts/check-rust.sh --edge` | 从忽略项中补测 2 项，隔离资料和回环页面均通过。未跑其余 3 项浏览器测试、3 项已退役 Python 互通测试和真实上游 TLS 测试 |
| `bash scripts/check.sh --full` | 退出 0。Python 389 项含 12 项跳过。Web 契约 80 项、日志 4 项、本机视图 29 项通过。桌面 570 项通过，4 项忽略，缺项 0 |
| `npm.cmd --prefix web run check:cloud-console` | 74 项通过 |
| 下方桌面网关专项 | 补测桌面忽略的 4 项，全部通过。7997、7998、7999 均可独占重绑 |
| 下方普通构建原生验收 | 收到 `first-token → last-token → [DONE]`。从触发托盘退出探测到程序结束共 3,967 毫秒，含菜单操作 |

```powershell
$env:UM_DESKTOP_REAL_GATEWAY = (Resolve-Path rust/target/release/um-gateway-candidate.exe).Path
python -X utf8 scripts/check_desktop_acceptance.py --mode gateway --target-dir desktop/target/test --evidence-root tmp/stage3-gateway
python -X utf8 scripts/check_desktop_native.py --app desktop/target/test/debug/um-desktop.exe --gateway rust/target/release/um-gateway-candidate.exe --watch-cycle
```

原生验收在 `tmp/desktop-native/run-4pfw6fcw` 使用独立合成资料。启动前、窗口显示、托盘、退出、下一轮守护任务后均只有一项相关计划任务，定义未变，无匹配的 Run 启动项。退出后下一轮任务结果为 0，回到 Ready。另核对应用、网关及直接子进程无残留，7997–7999 可重绑，8000 和 8001 原有监听进程未变。脚本先启动隔离网关，网关专项另测应用自行启动与复用。

测试日志仍有 Python 的 `HTTPError 404` 资源清理警告和已有 Rust 未使用项警告。主工作树的 `tmp/um2api-phase3/` 下保留 `before.log`、`after*.log`、`joint6f032fc-*.log`、`stage3-focused.log`、`rust-full.log`、`rust-edge.log`、`check-full.log`、`web-cloud.log`、两份桌面测试摘要和 `native-tray/` 的脱敏快照。

## 范围

保留旧账本和原有详情。遇到重复 ID 时，各条旧详情仍可能显示同一重试，汇总只计算一次。跨日、缺 ID 和归属冲突保持原有处理方式。本轮没有访问真实 UM 账号、替换日常服务、部署或发布。没有验证真实网络的所有竞态、长时压力、静默上游线程回收或发行包。
