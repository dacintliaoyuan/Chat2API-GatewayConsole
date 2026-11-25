# Colab 补充验证

Colab 是**按需的一次性 Linux 补充环境**，不是部署机、不是 Windows/Edge/桌面机、也不是日常门禁的替代。它只回答三类问题：

1. Linux 行为是否与 CI 一致；
2. 长跑/重复跑是否稳定；
3. 公网端点从第三个网络看是什么样。

## 命令

前置：`uv tool install google-colab-cli`，首次 `colab --auth=oauth2 sessions` 完成浏览器授权（token 缓存在系统 keyring）。

| 要做什么 | 命令 |
|---|---|
| 看 VM 形状（CPU/内存/盘/Python/Node） | `bash scripts/check-colab.sh --job env` |
| Linux 门禁镜像（Python 全量 + 前端契约 + Rust workspace） | `bash scripts/check-colab.sh --job gates` |
| 重复跑 Rust 全量抓 flake | `bash scripts/check-colab.sh --job rust-repeat --repeat 5` |
| 重复跑 Python 全量抓 flake | `bash scripts/check-colab.sh --job python-repeat --repeat 5` |
| 第三网络视角只读探测 | `bash scripts/check-colab.sh --job probe --public-8003 URL [--cloud-8002 URL] [--upstream URL]` |

`--job probe` 从环境变量 `UM_COLAB_PROBE_KEY` 读取专用测试 Key；没有就拒绝运行。`--keep` 保留 VM 供排障，默认跑完即释放。

## 边界

允许：

- 公开仓库代码（`https://github.com/dacintliaoyuan/Chat2API-GatewayConsole.git`）；
- 仓库内的合成夹具（`tests/fixtures/`、fake UM、临时 SQLite）；
- 专用测试分享 Key（`UM_COLAB_PROBE_KEY`），用完可撤销。

禁止：

- `data/`、`profile/`、`chat2api/token.json`、`%LOCALAPPDATA%\Chat2API\credentials.json`；
- 云端 SSH key、真实 UM 账号密码、生产分享 Key；
- 生产日志原文、`output/` 里未脱敏的截图。

不做：

- 云端部署/回滚（要 Aliyun SSH 和生产状态）；
- Windows/Edge/桌面 Slint/PowerShell（Colab 是 Linux、无 GUI）；
- `local_8000_parity` / `local_8001_parity`（要真实 8000/8001 进程和 token）；
- `test_rust_contract_fixture`（main 上夹具哈希已过期，需单独重生成）；
- `test_rust_store_fixture`（要本机 `data/share-secret.key` 和对应夹具状态）；
- `check-desktop.sh`（Slint GUI、Rust 1.95、Windows 倾向）；
- `check:local-release`（Playwright，GitHub Actions 已覆盖）。

## 成本与生命周期

- 默认 `colab run`：开 VM → 跑脚本 → 自动释放；长任务必须加 `--timeout 0`（默认 30 秒无输出就失败）。
- 只有连续迭代超过 3 次才开长驻 session；结束必须 `colab stop -s <name>`；同一时间最多 1 个 session。
- 月度软上限 30 计算单元（2026-11-25 余额 211.77）；每次运行后用 `colab usage` 核对，到了就暂停到下个月。脚本不自动强制上限。
- 默认 CPU；不开 GPU/TPU（本项目没有 ML 负载）；`--high-mem` 只在 OOM 时用。

## 证据

每次运行写到 `output/colab/<timestamp>-<job>/`（`.gitignore` 已覆盖 `output/`）：

- `meta.txt`：job、ref、session、Colab 版本、本地 HEAD、dirty 行数；
- `run.log`：完整 stdout/stderr；
- `evidence/summary.json`：每个门禁的退出码和耗时；
- `evidence/` 下的测试日志。

记录必须写清：命令、commit SHA、VM 形状（`nproc` / `free -h`）、实际结果、未验证范围。**Colab 绿色只算补充证据**，发布/切流仍以 GitHub Actions 和本机 Windows 门禁为准。

## 已知事实（2026-11-25 试点）

- Colab VM：Ubuntu 24.04.5 LTS、2 vCPU、12 GiB 内存、226 GB 盘、Python 3.13.18、Node 22.23.4、uv 0.13.5、无 Rust；
- 本机：Ryzen 9 9955HX 16C/32T、32 GiB，比 Colab CPU 快，所以 Colab 不用来"加速"；
- `check:cloud-console` 用 `channel: "chrome"`，脚本会装 Google Chrome stable；没有 Chrome 时 16 个浏览器用例直接失败；
- `check:cloud-console` 有一条纯渲染测试按宿主时区断言北京时间，UTC 机器上会失败（repo 既有缺陷，另票修）；
- `um-cloud-deploy/run-linux-checks.sh` 仍启动已删除的 `chat2api/chat2api.py`，这条 Linux 链现在是死的，不在 Colab 里跑。

## 排障

- `colab sessions`：服务端分配和本地记录；`colab status -s NAME`：硬件和 IDLE/BUSY；`colab log -s NAME -n 50`：结构化事件。
- 401/403：`colab whoami` 看身份和 scope；CLI 认证是 `--auth`，不是 `colab auth`（后者给 VM 内代码注入 GCP 凭据）。
- 会话被回收：`colab sessions` 后重新 `new`；内核卡住：`colab restart-kernel -s NAME` 或 `stop` + `new`。
