# Windows 桌面版验收记录 · #178 / #200

## 结论和范围

本次按 [父票 #178](https://github.com/dacintliaoyuan/Chat2API-GatewayConsole/issues/178) 的 41 条用户故事复核 22 张子票。产品代码和验收矩阵取自集成分支 `codex/desktop-178` 的 `aadfb55844a62ec7b623941f41b3172d9553baa4`。后续只更新验收记录的提交可用 `git diff aadfb55 HEAD -- desktop rust web scripts` 核对实现与测试是否一致。

- 2026-12-15（北京时间），Windows 11 中文版，系统版本 10.0.26300，PowerShell 7.6.9，Rust 1.100.0，Python 3.14.10，Node.js 26.13.1。
- 工作目录为 `%USERPROFILE%\.codex\worktrees\d178-int\Chat2API-GatewayConsole`。分票红绿回归在同级 `d178-N\Chat2API-GatewayConsole` 运行，N 为票号减 178。命令中的 `<证据目录>` 指本机主仓库忽略的 `tmp/desktop-41`，可替换为空的本机目录。
- 合成数据使用固定北京时间。实机选今天，账本以 02:10 为基准生成 32 条请求，新增的实际回环请求按执行时间写入。测试前排除已有 App 和端口占用。只向本轮 Windows 窗口发送定向消息，只截取该进程的窗口。截图、运行目录、私有资料和测试日志留在本机。
- `desktop/acceptance/178-matrix.json` 给出每条故事的测试目标和原生复核点。`windows` 是检查项目，不能从自动化通过推断实机结果。下文分别记录自动化、真实窗口及尚未验证的部分。

## 在集成工作树复验

使用独立 Cargo 目标目录，设置 `CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0` 和 `CARGO_PROFILE_TEST_DEBUG=0`。清除当前测试进程继承的 `UM_*` 和 `CHAT2API_*` 运行参数。全量桌面、真实网关及原生窗口分开执行，避免争用同一实例端口。Bash 取自 Git for Windows。

```powershell
$e = '<证据目录>'
$bash = 'C:/Program Files/Git/bin/bash.exe'
foreach ($item in @(Get-ChildItem Env: | Where-Object Name -match '^(UM_|CHAT2API_)')) {
  [Environment]::SetEnvironmentVariable($item.Name, $null, 'Process')
}
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:CARGO_TARGET_DIR = "$e/rust"
cargo build -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
$env:CARGO_TARGET_DIR = "$e/cargo-22"
cargo build -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop
$env:UM_DESKTOP_REAL_GATEWAY = "$e/rust/debug/um-gateway-candidate.exe"
cargo test -j 2 --manifest-path desktop/Cargo.toml --test gateway -- --ignored --test-threads=1 --nocapture
Remove-Item Env:UM_DESKTOP_REAL_GATEWAY
pwsh -NoProfile -File scripts/check-desktop-178-acceptance.ps1 -Mode Full `
  -EvidenceRoot "$e/accept-full-aadfb55" -CargoTargetDir "$e/cargo-22"
$env:CARGO_TARGET_DIR = "$e/rust"
& $bash scripts/check-rust.sh
& $bash scripts/check-rust.sh --edge
& $bash scripts/check.sh --full
Push-Location web
npm run check:cloud-console
Pop-Location
```

`Full` 运行 `cargo test -j 2 --manifest-path desktop/Cargo.toml --lib --tests` 和行尾检查，写出 `full-summary.json`。脚本按测试二进制和完整用例名核对实际通过的集合，缺项或仅被忽略的用例均不能算通过。`Headless` 仅运行 `acceptance_178` 交叉流程，不能替代全量。

| 检查 | 集成分支执行结果 |
| --- | --- |
| 构建与行尾 | App 与网关普通构建成功。全量验收的 `working_tree_modified=false`、`test_exit=0`、`line_endings_exit=0`。 |
| 桌面与 GPUI | 531 通过、0 失败，4 项标为忽略的实进程测试另跑。41 条故事的 109 个独立用例全部命中，缺项 0。 |
| 独立真实网关组 | 上述 4 项全部通过。验证 7999 上启动、切换、附接，已有实例复用，SSE 等待与取消，以及同时中断日常和测速流。仅使用回环假上游。 |
| Rust 工作区 | 串行工作区 1,071 通过、0 失败、9 忽略。忽略项含单独运行的 2 个 Edge 用例，其余涉及外部 TLS、跨语言锁及存储回读、额外浏览器交互，本轮未执行。 |
| Edge | 隔离 profile 和回环页面单独通过 2 项，验证关闭重开后 Cookie 保留、替换表单并提交。未连接真实 UM。 |
| 根目录全量 | `bash scripts/check.sh --full` 退出码 0。Python 共 348 项，其中 13 跳过。类型、生成契约、文档、进程隔离和桌面 UI 检查均通过。Web 契约 80、日志 4、UM 29 项通过。另一套 Cargo 目录复跑桌面测试，531 项通过的名称与验收入口一致，不重复累加。 |
| 云端页面回归 | `npm run check:cloud-console` 在 `web/` 目录通过 74 项，未连接生产服务。 |
| GitHub Actions | 产品提交的 [push](https://github.com/dacintliaoyuan/Chat2API-GatewayConsole/actions/runs/49397270430) 与 [pull_request](https://github.com/dacintliaoyuan/Chat2API-GatewayConsole/actions/runs/49397272706) 各 4 项通过。仅更新验收记录的最终提交另以 PR 当次检查为准。 |

日志可按 `desktop-aadfb55.log`、`gateway-aadfb55.log`、`real-aadfb55.log`、`accept-full-aadfb55/full-summary.json`、`rust-aadfb55.log`、`edge-aadfb55.log`、`gate-aadfb55.log` 和 `cloud-web-aadfb55.log` 区分。既有编译警告涉及 `desktop/tests/config.rs` 两个不必要的 `mut`、`desktop/tests/um_service.rs` 的未用函数、网关 `readonly.rs` 的未用导入及 `tests/login.rs` 的未用常量。历史提交上遇到过 Edge 预连接及 Cookie 恢复用例失败，按本次单独运行结果报告。

## 交叉流程

`desktop/tests/acceptance_178.rs` 在集成全量中通过 5 项。其中一项检查矩阵按序覆盖 41 条故事，另外四项验证以下路径。可单独用 `cargo test -j 2 --manifest-path desktop/Cargo.toml --test acceptance_178` 复查。

| 场景 | 通过的用例 |
| --- | --- |
| 失败筛选、全部结果导出、请求详情、关联日志、返回原请求 | `filtered_export_and_related_logs_preserve_the_request_context` |
| 窄窗从日志打开请求，返回仍在同一阅读位置 | `returning_from_a_request_preserves_the_narrow_log_viewport` |
| 请求记录清理后打开旧通知，不误选其他请求，返回日志页 | `a_cleaned_request_notification_returns_to_logs_without_an_unrelated_drawer` |
| 普通配置迁移往返保留偏好，排除登录资料 | `ordinary_config_migration_keeps_preferences_and_omits_login_material` |

## 评审修复与回归

下表通常列出增加失败用例时的基点。早期日志未带提交号的 #184、#186、#187、#193、#198 列出对应实现提交，均由本页集成版本复测。分票用 `cargo test -j 2 --manifest-path desktop/Cargo.toml` 加表中目标运行。修复后回到同一公开入口复测，并在上面的集成全量中复核。

| 票和版本 | 目标 | 问题与回归结果 |
| --- | --- | --- |
| #179 · `b6695a3` | `--test gpui_shell` | 放大后异常提示和固定工具栏占去总览可用区域。工具栏现在能随内容滚动，焦点使用单层边线。 |
| #180 · `3f3ce54`、`b6695a3` | `--test settings_page` | 损坏配置在修改偏好时需要保护，窄窗无法看到完整路径。修复后保留损坏提示及原文件，分类可进入，路径可换行。 |
| #181 · `9419c12` | `--test gpui_shell` | 换号弹窗无法按 Esc 返回。现在空表单提示具体字段，取消后保持原会话。 |
| #182 · `8a1080f` | `--test gpui_shell banner_recovery` | 密码被拒的提示未跟随实际原因，恢复后丢失原页面。现在保存经核验的更新，回到原页。 |
| #183 · `5094920` | `--test gateway maintenance_real_sse -- --ignored --test-threads=1 --nocapture` | 立即中断已输出首段的回答后，客户端断开但账本文件不存在。修复后等待流程的两条成功只记一次。同时中断日常和测速请求时，各留一条取消记录，来源、请求 ID 独立，未写入测试正文或控制令牌。 |
| #184 · `bbb2e0f` | `--test gateway sign_out_removes`、`--test gpui_shell signed_out_gateway` | 首轮测试代码类型不匹配，随后修复重复定义。这两次是编译失败，无行为结论。修正后验证退出仅清除本实例登录、保留历史。带退出标记重新启动的网关返回 401，未唤起登录，主动核验后才清除标记。 |
| #185 · `063a4a1` | `--lib gateway::change` | 返回的邮箱和用户名冲突时可能误认账号。现在身份不明保留原账号，等待排空后重新核验，换号、取消和安装失败回滚均有夹具。 |
| #186 · `66e58dc` | `--test instance startup_command_quotes` | 自启参数未采用托盘模式。现在覆盖路径带空格和 `--tray`，不写真实注册表。 |
| #187 · `86d6815` | `--test settings_page gateway_limits` | 高级限制缺少可验证的保存及恢复入口。修复后越界值不保存，恢复默认值可用，另用回环请求验证网关执行限制。 |
| #188 · `ea8111e` | `--test overview_page --test recent_issues` | 总览把尚未读取的模型状态当成失败。现在复用模型页的结果，区分未读、读取失败、探测失败及有效空结果。 |
| #189 · `63e2f4c`、`a783536`、`d24e6cd` | `--test overview_page` | 单次峰值产生小数刻度，13,830 只显示为 1.38 万，固定值重复并在对比时横移。现有窗口用例同时检查整数刻度、精确值、唯一性、坐标及双向跨时段对比。 |
| #189 · `c44364c` | `--test overview_page zoomed_trend` | 应用缩放 150% 时趋势读数出现在模型图之后。现在读数紧跟趋势图，五行图例均可读。 |
| #190、#192 · `40ec95d`、`f56801e` | `--test models_page --test logs_page` | 放大后模型名称与操作、日志条目可能相互遮挡。行高按内容和缩放调整，表格竖滚不再引起横移。 |
| #191 · `b6695a3`、`e32043d` | `--test requests_page` | 窄窗模型指标错位，请求趋势出现非整数刻度。修复后逐项对齐，稀疏与繁忙时段均从零按整数标示。 |
| #191 · `80e4dde` | `--test usage interrupted_without_usage` | 被中断的请求没有输出用量，诊断却显示约 0.0 Token/秒。修正后缺读数显示不可用，保留耗时和请求数。仅有一个 18 Token、1 秒有效样本时混合平均为约 18.0，明确报告 0 仍显示 0.0。 |
| #193 · `c58496d` | `--test requests_page request_source` | 旧记录没有来源时无法与日常、测试区分。现在保留未知来源，单独筛选时不冒充日常或测试。 |
| #194 · `eec1ec5` | `--test acceptance_178` | 窄窗从请求返回时原来的日志行移位。按页面保存阅读位置，返回后核对同一行的坐标。 |
| #194 · `2d398a3` | `--test gpui_shell recent_login_opens` | 网关重启后轮次号可能相同。现在用运行编号和轮次共同定位，原记录已清理时显示空态。 |
| #195 · `65b7c9b`、`58d3ad8` | `--test requests_page --test usage` | 取消导出可能破坏原文件，用量记录不完整时仍可能提示成功。现在取消保留已有导出，缺失分桶拒绝宣称完整。 |
| #196 · `605f73e` | `--test requests_page temporary_body` | 临时正文没有独立查看和确认删除入口。现在需主动查看，取消删除后记录仍在，确认后才移除。 |
| #197 · `3cba61b` | `--test retention stderr` | 空目录误报需停机，无日期日志未按期清理，Windows 打开文件时替换失败。现在只提示确实需要清理的占用，纯文本按最后写入时间保守保留，原子替换前关闭读取句柄并与启动过程互斥。 |
| #198 · `29cd163` | `--test settings_page notification_preferences` | 分类通知缺少独立持久化。现在仅改变所选类别，保留其他通知偏好。 |
| #199 · `96960bc`、`bd2c53b` | `--test gpui_shell`、`--test settings_page` | 导入结果没有同步到已打开的页面。现在确认后同步生效，预览已过期、端口冲突、写入失败均有回归。 |
| #200 · `08fac7b`、`9595b91` | `--test gateway loopback`、`--test gpui_shell enlarged_account` | 真实网关参数未强制回环，放大后侧栏账号信息不可见。现有测试核对回环和禁用浏览器参数，也检查名称和状态。 |

## Windows 原生窗口检查

本机用 `native/review.ps1` 启动复制到各自证据目录的 App，用 `native/ui.ps1` 向已核对 PID、启动时间和路径的窗口定向发送鼠标、键盘及菜单操作。两者是本地取证工具，未纳入仓库。每次使用独立的 `LOCALAPPDATA`，设置 `UM_DESKTOP_GATEWAY_BIN` 指向绝对路径的合成夹具，禁用系统通知及真实自启写入。连接真实网关的场次由夹具启动本次构建的 Rust 进程，核对父子关系和监听进程，模型接口为 `127.0.0.1:7998`，上游为临时回环端口。结束后复查本轮进程和端口，未停止其他实例。

### 版本与证据

- 以下五组 GUI 取自 `509492018456e18b7bb81f9eb7766093cb8e2e12`，桌面二进制 SHA-256 为 `F2C05F955C2DC2D2843F3544A1F5BBADD34FA03438759C1A8B6192CA33546381`。与本页产品版本之间的 `desktop/src` 差异为空。首版图册收录其中四组的原生截图，分别是 `wideFinal` 17 张、`narrow178` 20 张、`first178` 6 张和 `flow178` 4 张。后续图册另加入中断与重开证据。
- `wideFinal`、`narrow178`、`flow178` 用同源 Cargo 测试构建的网关 `9A1DE162AA5FF6E994A9261D2236283CE0D434F7836C63FD1A6E5B7B4C1BEF6B`。`flow178Force` 用同源普通构建的网关 `CBEF6B55D67D39205655C761E1905649AB8DF3CAA4EB7491FD6281998A541424`。`first178` 只用假网关。
- 各组按 `<证据目录>/native/<组名>/` 保存 `version.json`、`launch.json` 和 `exit-verified.json`。真实网关另存 `verified-gateway.json`。首版图册为 8 组 47 张。补入后续实机复测后，最终图册为 10 组 55 张，SHA-256 为 `4c5bd5afc0466fa86f4a35a795cf97285e8a6bd90b069aa7f6d5e49b4fdbc0c1`。逐张核对嵌入图与原始 PNG 字节，使用 Playwright 驱动离线 Edge，按页滚动触发延迟加载。在 1330 和 414 像素宽度下分别解码 55 张，目录跳转、放大及 Esc 返回通过，无横向溢出。图册与原始数据留在本机。
- `flow178Fixed` 使用 `80e4dde0025242c23d783c7d6b7dbd3becc84d80` 的普通构建，桌面 App 的 SHA-256 是 `84F86B789CC30DD0870B448072B8E62F10484049FA595588B77DA6F65D0AFFCC`，网关是 `6BA54B835AB148685B53AA29BB944B77165BCEEDED31196C5D83FF00764D3087`。
- `reopen178Verified` 使用 `80e4dde` 的桌面测试构建 `2A5A351897E13CE14B9489C05AE288821F9FC675D2F2FB50D1D6A64A3BD2DDD5`，网关与 `flow178Fixed` 相同。首次尝试 `reopen178` 中假网关在启动时重写了测试账本副本，其统计读数作废。改用 `native/reopen-real.ps1` 与隔离 Rust 网关，加载 `flow178Force` 的配置和 `flow178Fixed` 的账本副本，在新进程启动前后分别核对两份 SHA-256。未复制任何登录资料。
- `reopen178Final` 使用 `aadfb55` 普通构建的 App `832B0FEC31F859DC2FDEFBFF80C2FFAC257220821027661147E205DC5FD9E65B`，网关与 `flow178Fixed` 哈希相同。本机 `native/reopen-final.ps1` 按相同方法检查输入，启动后配置和账本哈希均一致。执行筛选后仅设置发生预期改变，账本未改动。

### 操作与实际结果

| 组别与场景 | 操作与可观察结果 |
| --- | --- |
| `wideFinal` 浅色、标准、应用 100% | 总览显示 32 次请求、4 次失败、87.50%。01 时段 20 次、13,830，精确值可读。固定后移到另一时段，固定读数区域的像素未变化。展开近期问题看到 4 次请求失败和 1 次登录失败。 |
| `wideFinal` 跨页定位和账号 | 点击登录问题定位到 01:57 的 `issue-run:7`，没有误开 02:08 的 `other-run:7`。返回前后的截屏哈希相同。换号弹窗验证空表单、Tab、Enter 和 Esc，不提交真实账号。 |
| `wideFinal` 正文 | 默认关闭，预选 15 分钟。改选 5 分钟开启，跨页提示可停。一条合成消息产生独立正文记录，账本和普通日志均不含样本文本。确认删除后正文文件从 1 变 0，33 条账本的文件哈希未变。 |
| `wideFinal` 设置和托盘 | 导出 19 项普通设置。预览、取消均未写配置，确认后浅色 100% 变深色 125%，端口仍为 7998。读取该进程的托盘菜单，核对网关、认证状态、启停项可用性、两种复制地址入口、设置和退出。 |
| `narrow178` 深色、紧凑、应用 150% | 系统 144 DPI，客户区物理 810×630，对应逻辑 540×420。趋势读数位于图后，固定与悬停内容分开，五行图例均可见。验证分类设置的进入、返回、密度、缩放和帮助。 |
| `narrow178` 诊断、测速和导出 | 从 01:28 日志打开 `summit-pro` 请求详情并返回，前后截图哈希一致。勾选 `atlas-small` 后实际回环测速，33 条中恰好 1 条来自测速，输入 80、输出 18、合计 98。筛选后 CSV 仅含相同请求 ID。以 `WM_CHAR` 输入中文，匹配数从 1 变为 0。 |
| `first178` 首启和单实例 | 深色、紧凑、应用 150%。默认勾选记住账号和密码，明示本机明文保存。回车空提交显示字段提示，可滚动到浏览器登录和跳过。跳过未建凭据或令牌，重新打开可按 Esc 取消。隐藏后再次启动，原进程和窗口恢复，第二个进程退出码为 0。假网关不支持认证核验时，托盘提示暂时无法核验并提供继续登录。 |
| `flow178` 等待与取消 | 上游发出 SSE 首段后暂留末段，总览显示 1 个在途。关窗仅隐藏，托盘退出默认等待。等待时新请求返回 503，取消后恢复 200。再次等待并放行末段，原客户端收到末段和 `[DONE]`，账本从 32 变 34。 |
| `flow178Force` 日期及中断复现 | 昨天为空，成功率为暂无。选择近 7 天后趋势变化且配置写入 `7d`。另一次 SSE 收首段后点立即中断，客户端未收末段或 `[DONE]`，账本仍为 32，触发上述 #183 修复。 |
| `flow178Fixed` 中断复验 | 首段到达后总览显示并发 1，通过托盘退出，弹窗显示 1 个请求及中断影响。点立即中断，客户端已收首段、未收末段和 `[DONE]`，网关退出码 0。账本从 32 变 33，新增唯一的 `cancelled`，来源 `daily`，模型 `lotus-chat`，用量来源 `none`，有 32 位请求 ID，无样本文本。复核无残留进程或监听。 |
| `reopen178Verified` 新进程读取 | 原配置和账本副本在启动后均与输入哈希一致，近 7 天自动选中。33 条中有 28 次成功、4 次失败、1 次取消。成功率 87.50%，取消不进分母。筛选已取消只剩 1 条，详情显示收到明确的取消请求后停止，但缺输出时速度误报约 0.0，引出 #191 回归。 |
| `reopen178Final` 同一组输入复测 | 近 7 天 33 次请求，成功率 87.50%。筛选已取消得到唯一的 `lotus-chat`，ID 与原始记录一致。保留 17,066 ms，指标卡及列表显示缺失，详情注明速度不可用。来源为日常调用，时间线含接收、发送与结束。其余 32 个有输出读数的样本合计 2,768 Token、41,696 ms，独立重算 66.4 Token/秒，与总览一致。 |

### 未验证的范围

- 自动化覆盖合成登录、换号、退出、重新进入、保护在途请求、保留策略、配置迁移等边界。未访问真实 UM、真实 Duo、在线客户端或外部模型，速度数据不代表真实网络表现。
- 实机使用系统 150% DPI，定向键盘与字符消息可验证交互路径。未验证物理按键、中文输入法候选窗、系统文件选择器与外部剪贴板互操作、多显示器切换、真实注册表开机启动、系统通知外观与送达。系统策略下 Mica、强调色或减少动效的所有组合未逐项切换。
- 未在交互窗口逐一重放账号、通知、数据清理与故障注入的每种组合。日期范围通过新进程原样读回普通配置验证。未制作安装包、部署、切流或合入主线。
