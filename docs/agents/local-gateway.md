# 本机网关运维

用[本机 UM 流程图](../local-um-flows.md)查看 8000／8001 总览、自动重登录和核验结果的来源。

## 8000 中断或 8001 显示 404

在仓库根先读现用入口、worker、控制台的 PID、启动时间、模式、可执行文件 SHA-256 和静态构建标记。命令还验证 8001 实际返回的首页、入口脚本和上游故障接口。带 `-VerifyUm` 时额外读取 `/ready` 和 `/v1/models`，会发起 UM 只读核验。

```powershell
pwsh -NoProfile -File scripts/verify-local-release.ps1
pwsh -NoProfile -File scripts/verify-local-release.ps1 -VerifyUm
```

用实际故障的起止时间读本机记录。省略时区时按北京时间处理，窗口含起点、不含终点。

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

一键部署在 `rust/target/local-deploy-build` 构建 Rust，校验两份产物后才逐项启停并安装。
首次迁移可用 `-SkipRustBuild` 导入旧 `rust/target/release` 二进制。已有安装时该参数复用
`data/runtime/bin`。二进制未改变且服务健康时复用现有进程。每项安装的旧二进制备份在
该次发布记录目录，启动失败时恢复旧二进制。

一键部署先构建本机生产前端到 `web/release/staged-local`，在随机回环端口用离线 API 夹具打开 `#requests/upstream`。浏览器须读到接口结果、渲染历史，再次点击刷新时须重新读取。验收通过后部署同一份产物。

启动后，部署把预期值与实测结果写入 `data/runtime/releases/local-release-*/expected.json` 和 `observed.json`。核验失败时部署返回失败，恢复已备份的前端目录，并保留两份记录。要复查同一批发布，传入原来的预期清单。

```powershell
pwsh -NoProfile -File scripts/verify-local-release.ps1 -Manifest $expectedFile
```

`installed_observation` 只说明实际观察到的版本与 HTTP 结果。`checked_against_manifest` 还核对运行产物与清单。跳过某个构建时，清单记录为复用。源码有改动时，清单标记构建输入处于修改状态。核对模型业务时另取一次实际模型请求的结果或对应账本记录。

隔离浏览器检查用法见[前端门禁](../../web/scripts/console-gate/README.md)。Windows CI 单独运行 `gateway-runtime.Tests.ps1` 和 `console-runtime.Tests.ps1`，覆盖显式停止、快捷方式重开和进程复用。
