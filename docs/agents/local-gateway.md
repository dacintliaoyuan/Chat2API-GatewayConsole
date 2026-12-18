# 本机网关运维

用[本机 UM 流程图](../local-um-flows.md)查看 8000／8001 总览、自动重登录和核验结果的来源。

## 8000 中断或 8001 显示 404

在仓库根先读现用入口、worker、控制台的 PID、启动时间、模式、可执行文件 SHA-256 和静态构建标记。命令还验证 8001 实际返回的首页、入口脚本和上游故障接口。带 `-VerifyUm` 时额外读取 `/ready` 和 `/v1/models`，会发起 UM 只读核验。

```powershell
pwsh -NoProfile -File scripts/verify-local-release.ps1
pwsh -NoProfile -File scripts/verify-local-release.ps1 -VerifyUm
```

需要先做过去几天的全局报错体检时，直接跑脱敏汇总模式（含 Windows 重启事件、watch 折叠状态段、上游故障、登录异常、网关/客户端失败计数与控制台失败操作）：

```powershell
python scripts/local-gateway-timeline.py --digest --days 7 --limit 30
```

用实际故障的起止时间读本机明细记录。省略时区时按北京时间处理，窗口含起点、不含终点。

```powershell
python scripts/local-gateway-timeline.py --since 2026-11-25T17:04:00 --until 2026-11-25T17:09:00 --limit 60
```

时间线读取守护、入口与 worker 退出、控制台启停操作、UM 登录轮次、上游故障、网关运行日志和本机模型请求结果。它列出实际读取的来源和窗口内的结果汇总，`--limit` 只限制返回的事件条数。故障历史轮转和未落盘的请求会限制能追溯的范围。

- `/health` 200 时先核对当前开机的运行意图。旧停用标记能让入口拒绝模型请求。
- 入口与 worker 均存活时，对照上游故障与登录轮次的时间。上游超时与认证 401 可以先后发生。
- 进程消失时，对照退出记录、已登记的停止动作和守护拉起结果。处于停止状态时守护等待下一次显式启动。
- 8001 首页 200 时仍须核对受影响接口。页面构建和控制台二进制各有版本，接口本身的返回值决定该功能是否可用。

进程监督与两种等待语义分别见 [ADR 0013](../adr/0013-process-supervision-boundary.md) 和 [ADR 0014](../adr/0014-local-model-ingress-and-task-continuation.md)。

## 本机发布验收

8000 入口和 worker 共用 `data/runtime/bin/um-gateway-candidate.exe`，8001 使用
`data/runtime/bin/um-console-candidate.exe`。日常快捷方式只启动或复用 8001。命令行启动、
快捷方式和 8000 守护都通过 `lib/gateway-runtime.ps1` 读取各自的部署路径。运行工作目录仍是仓库根。
`rust/target` 可以清理，`data/runtime` 随本机运行数据保留。

在仓库根运行本机发布。脚本先在 `rust/target/local-deploy-build` 构建两个 Rust 产物，并在 `web/release/staged-local` 构建本机页面。页面预检在随机回环端口使用离线 API 夹具打开 `#requests/upstream`，检查接口读取、历史渲染和刷新。通过后把两份二进制及页面一起暂存到同一批发布记录。

```powershell
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1
```

在 agent 命令会话中执行发布脚本后，会话退出时 Windows 可能回收脚本直接拉起的子进程（8000 会被 watchdog 自动拉回，8001 无 watchdog 守护）。完成判据：**另起一条独立命令运行 `pwsh -NoProfile -File scripts/verify-local-release.ps1` 核实 8000 与 8001 仍真实存活**；若 8001 未存活，明确提示用户在独立终端运行 `pwsh -NoProfile -File scripts/Open-GatewayConsole.ps1` 或双击桌面快捷方式拉起。

8000 先验收。脚本核对入口、worker 正在运行的二进制和当前开机的运行意图，再发一条短模型请求。SSE 需要返回文本、结束原因和 `[DONE]`。默认模型是 `DeepSeek-V4.1-Flash-1214`，可在首次发布时用 `-Model` 指定其他模型。通过后才安装 8001 和本机页面，核对控制台二进制、首页、入口脚本和上游故障接口。

首次迁移可用 `-SkipRustBuild` 导入 `rust/target/release` 里的二进制。已有安装时该参数复用 `data/runtime/bin`。`-SkipWebBuild` 复用 `web/dist`。验收单元的产物未变且服务已运行时复用进程。

- 明确的 UM 暂时故障返回退出码 `2`。`paused_um` 表示候选 8000 已运行、待模型验收，控制台发布暂停。
- 8000 的启动或验收遇到其他故障时返回退出码 `1`。脚本尝试恢复发布前的网关并记录恢复结果。
- 8000 通过以后，8001 启动或页面验收失败会一起恢复旧控制台和页面，再核对旧首页、入口脚本和诊断读取。成功恢复后记录为 `console_reverted`，8000 保留已验收版本。首次安装前服务已停止时，恢复原停止状态并记录 `restored_stopped`。

从原 checkout 用现有发布入口显式继续。批次名由失败输出和发布记录给出。脚本核对暂存产物，确认 8000 正在运行同批候选并再次完成模型请求，然后只发布控制台和页面。

```powershell
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1 -Resume local-release-20261127-120000-12345
```

`data/runtime/releases/local-release-*/expected.json` 保存原批次身份，`observed.json` 保存最近一次结果。每次尝试的记录和备份保存在各自的 `attempt-*` 目录。恢复失败或中途中断时，先从该目录检查实际状态。可以单独复查当前运行产物与健康接口。

```powershell
pwsh -NoProfile -File scripts/verify-local-release.ps1 -Manifest $expectedFile
```

`installed_observation` 记录实际版本与 HTTP 结果。`checked_against_manifest` 同时核对清单里的产物身份。单独运行复查默认只读取状态。部署时的模型证据在网关项的 `completion` 中。跳过某个构建时，清单记录为复用。源码有改动时，清单标记构建输入处于修改状态。

隔离浏览器检查用法见[前端门禁](../../web/scripts/console-gate/README.md)。Windows CI 的 `local-release.Tests.ps1` 隔离验证暂停、重试及控制台恢复。本机默认装 Pester v3，运行守护与运行时回归用：

```powershell
pwsh -NoProfile -File lib/watch-chat2api.ps1 -SelfTest
pwsh -NoProfile -Command "Invoke-Pester -Script tests/gateway-runtime.Tests.ps1 -EnableExit"
```
