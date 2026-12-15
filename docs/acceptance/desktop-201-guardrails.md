# PR #201 的五项复盘改进

2026-12-15，北京时间。本文补充 [#178 验收](178-windows.md)和[图标与托盘实测](desktop-icons-tray-windows.md)。改动起点为 `70cbc95`，本地全量核对版本为 `abd274e`，最终 GitHub 运行链接见 [PR #201](https://github.com/dacintliaoyuan/Chat2API-GatewayConsole/pull/201)。

## 改动与判定

| 改进 | 验证结果 |
|---|---|
| 剪贴板隔离 | Windows 原生写入留在 [clipboard.rs](../../desktop/src/clipboard.rs) 内。GPUI 测试从内存读回完整地址，原生替身计数为 0。模块外直接写入和公开原生函数的样例在编译前被[源码检查](../../scripts/check_desktop_clipboard.py)拒绝。复制错误和模型目录错误仍分别显示。 |
| Windows 持续回归 | [工作流](../../.github/workflows/check.yml)加入 `windows-desktop`。本机与 Windows CI 均覆盖 [12 个平台用例和 4 个真实网关用例](../../desktop/acceptance/platform-cases.json)。原生通知区与标题栏在交互桌面另外实测。 |
| 验收证据 | [验收脚本](../../scripts/check_desktop_acceptance.py)从本次 Cargo 构建取得独立测试程序，逐个读取退出码、标准输出和汇总。交错标题不会改变归属，同名用例不能互相替代。忽略、缺失、失败均能定位完整名称与关联故事。记录不完整或进程异常退出会使检查失败。 |
| 并行任务核对 | [分工与交付流程](../agents/parallel-work.md)要求先核对实际响应模型和工具结果。只读试运行在 `70cbc95` 返回本轮目录与分支，调度端确认指定模型响应成功。自述与调度记录不一致时采用调度证据。临时 Git 仓库覆盖分工重叠、越界移动、未提交改动、错误提交与合入前后归属。 |
| 导航与工具提示 | [仓库入口](../../AGENTS.md)改为当前单账号能力、`tdd` 和本轮工作树。[CI 排障](../agents/ci.md)列出 GPUI 与五个任务。检出及 Python、Node 环境准备动作使用 Node 24 运行时，Web 测试仍使用 Node 22。 |

## 本地回归

工作目录为 `%USERPROFILE%/.codex/worktrees/d178-int/Chat2API-GatewayConsole` 仓库根，分支 `codex/desktop-178`。Windows 10.0.26300、PowerShell 7.6.9、Python 3.14.10、Rust 1.100.0、Node.js 26.13.1。以下命令在独立 PowerShell 会话执行，`$e` 指向本机忽略的 `tmp/desktop-41` 证据目录。网关为已核对哈希的本地测试构建。

```powershell
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_TARGET_DIR = "$e/cargo-2"
$env:UM_DESKTOP_REAL_GATEWAY = "$e/rust/debug/um-gateway-candidate.exe"
foreach ($mode in 'Headless','Gateway') {
    pwsh -NoProfile -File scripts/check-desktop-178-acceptance.ps1 -Mode $mode -EvidenceRoot "$e/retro-guardrail-evidence" -CargoTargetDir "$e/cargo-2"
    if ($LASTEXITCODE) { throw "$mode 验收失败" }
}
Remove-Item -LiteralPath Env:UM_DESKTOP_REAL_GATEWAY
& 'C:/Program Files/Git/bin/bash.exe' scripts/check.sh --full
```

- `Headless` 通过 5 项，含矩阵自身检查。`Gateway` 启动独立二进制，串行通过 4 项，覆盖启停、接入和两个流式维护场景。
- `scripts/check.sh --full` 返回 0。Web 契约 80 项、日志 4 项、UM 29 项通过。Python 370 项中通过 357 项、跳过 13 项，包含本轮 22 项脚本测试。桌面 `Full` 的 42 个测试程序共通过 559 项、默认忽略 4 项。109 个故事用例和 12 个 Windows 专项全部命中。`Headless` 已包含在 `Full` 中，真实网关 4 项单独统计。日志保留 Python 对 HTTP 错误对象回收的提示和 Rust 测试中的未使用代码警告。
- `git log --merges --first-parent` 按票号取出 #179 至 #200 各自最近一次合并的第二父提交，逐一用 `git merge-base --is-ancestor` 核对。22 个提交均已包含在本轮集成分支。此前票枝已完成的工作没有重新派发。
- `python scripts/check_line_endings.py --since 8398a5e` 和 `git -c core.whitespace=cr-at-eol diff --check 8398a5e HEAD` 通过。

## Windows 原生实测

以 `0ef8510` 的桌面源码和随后提交为 `118c7ff` 的验收脚本运行。执行[普通构建和故障副本两组操作](../agents/desktop-preview.md#原生窗口与托盘)，使用上述 `$env:CARGO_TARGET_DIR` 与同一隔离网关。普通构建用 `cargo build --locked -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop`。副本用 `python -X utf8 scripts/build_desktop_tray_fixture.py --target-dir "$e/cargo-2"`。两次均运行 `python -X utf8 scripts/check_desktop_native.py --app $app --gateway $gateway`，仅副本追加 `--fault-copy`。

| 构建 | 本机 SHA-256 前 16 位 | 图标丢失后的实测 |
|---|---|---|
| 普通应用 | `8eae7481db947b01` | 3.032 秒完成重新注册与原窗口还原。图标恢复时窗口保持隐藏，触发托盘还原后才显示。 |
| 独立故障副本 | `08572db7d5ce345b` | 8.017 秒完成任务栏回退、还原原窗口、解除模拟故障和图标恢复。 |
| 共用测试网关 | `6ba54b835ab14868` | 两轮均从合成上游收到首段，窗口恢复后才放行末段，并收到 `[DONE]`。 |

两轮均取得 `HTCLOSE` 命中，原生关闭和客户区点击均可收起。最初脚本假定菜单打开时没有选中项。实测预选第 4 行后，一次向上键无法选中退出项，脚本超时并清理本轮进程。修正后按实际高亮位置移动，确认末项 ID 为 1002 且可用后才执行。普通版和故障副本都从托盘正常退出，7998 监听与本轮进程均已释放。证据留在各自的 `evidence.json`、`window.json`、`quit.json`。耗时是现场采样。

## 评审与边界

- **仓库标准**　按 [CODING_STANDARDS.md](../../CODING_STANDARDS.md) 复查进程归属、窗口和剪贴板隔离、失败状态及证据。故障模拟仅修改临时解出的源码。测试退出时不按进程名停止服务。
- **产品约定**　逐项核对五条建议。首批 `515c007` 的 [PR](https://github.com/dacintliaoyuan/Chat2API-GatewayConsole/actions/runs/49448369691) 和[分支](https://github.com/dacintliaoyuan/Chat2API-GatewayConsole/actions/runs/49448359852)各五项首次通过。PR 实际检出 `269192f`，Linux 桌面通过 547 项，Windows 通过 559 项并另过网关 4 项。跨平台数字有重叠。最终合入依据为 PR 最新提交的独立运行结果。

本轮未读取真实剪贴板内容，未验证实际剪贴板占用、真实 UM 或 Duo、通知中心送达、重启资源管理器或 Windows 自启注册表。原生演练使用回环上游与独立目录。未部署，也未进行生产切换。
