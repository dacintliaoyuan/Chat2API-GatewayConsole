# Colab 补充验证

Colab 是**按需的一次性 Linux 补充环境**，不是部署机、不是 Windows/Edge/桌面机、也不替代 GitHub Actions 或本机 Windows 门禁。它只回答三类问题：Linux 行为是否与 CI 一致、长跑是否稳定、公网端点从第三个网络看是什么样。

## 命令

前置：`uv tool install google-colab-cli`（0.8.0），首次 `colab --auth=oauth2 sessions` 完成浏览器授权（token 缓存在系统 keyring）。

| 要做什么 | 命令 |
|---|---|
| 本机预检（不租 VM） | `python -X utf8 scripts/check_colab.py --job gates --prepare-only` |
| 看 VM 形状（CPU/内存/盘/Python/Node） | `bash scripts/check-colab.sh --job env` |
| Linux 门禁镜像（Python 全量 + 前端契约 + Rust workspace） | `bash scripts/check-colab.sh --job gates` |
| 重复跑 Rust 全量抓 flake | `bash scripts/check-colab.sh --job rust-repeat --repeat 5` |
| 重复跑 Python 全量抓 flake | `bash scripts/check-colab.sh --job python-repeat --repeat 5` |
| 第三网络视角只读探测 | `bash scripts/check-colab.sh --job probe --public-8003 URL [--cloud-8002 URL] [--upstream URL]` |

`scripts/check-colab.sh` 只是薄转发壳；本地编排在 `scripts/check_colab.py`。优先用 PATH 上的 `colab` 0.8.0；缺失时回退 `uvx --from google-colab-cli==0.8.0 colab`。

## 源码传输与审计

- 本机 `git archive --format=zip` 打包当前提交（**含未 push 的本地提交**），`colab upload` 直传 `/content/source.zip`；远端 `run_gates.py` 先校验 `source_sha256` 再解压，**不再在远端 `git clone`**。
- 上传前审计已跟踪文件：命中 `data/`、`profile/`、`chat2api/token.json`、`credentials.json`、`.env`/`.env.*`、`*.key`、`*.pem`、`*.pfx`、`*.p12`、`id_rsa`、`id_ed25519`、`id_ecdsa` 直接拒绝（退出码 2）。
- 已跟踪文件有未提交改动时默认拒绝（退出码 2）；`--allow-dirty` 显式放行，但未提交改动不会进入 archive，`run.log` 会写明。
- `run.log` 统一脱敏 `Bearer ...` 和 `key=...` / `token=...` / `password=...`。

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
- `check_line_endings.py`（要比对 git 历史，archive 快照没有 `.git`；本机 `check.sh` 跑）；
- `check:local-release`（Playwright，GitHub Actions 已覆盖）。

## 探针 Key

`--job probe` 不再用 `--env` 传 Key：

1. 本机把 `UM_COLAB_PROBE_KEY` 写进 `output/colab/<commit-short>-<run-id>/.probe_key`（`chmod 600`）；
2. `colab upload` 到 `/content/.probe_key`；
3. `network_probe.py` 只从文件读，`finally` 里 `unlink(missing_ok=True)`；
4. 本机 `finally` 也删本地临时文件。

Key 不打印、不写进 `probe.json`；仍只允许可随时吊销的专用只读测试 Key。

## 成本与生命周期

- 账号级统一规则：默认 CPU；`--high-mem` 按需；用完默认 `colab stop`。
- 启动前跑 `colab usage`，余额低于 30.0 CU 只告警，不自动拒绝；不再写单仓月上限或全局 session 上限。
- `colab run` 必须加 `--timeout 0`，否则 30 秒无输出就失败。
- 每个 job 独立 `--config` + 唯一 session 名；结束 `colab stop`。

## 工具链

- Python `3.14.9`（`uv python install`）；
- Node `22.23.4`（官方 tarball，精确版本）；
- Rust `1.100.0`（`rustup toolchain install`）；
- `install_rust()` 后跑 `rust-smoke`：`cargo test --locked -p um-console --test display_rfb`，验证 Linux 编译（配合 `91c0272`）；
- `receipt.json` 记录实际 `python` / `node` / `cargo` / `rustc` / `uv` / `git` 版本。

## 证据与退出码

默认写到 `output/colab/<commit-short>-<run-id>/`（`.gitignore` 已覆盖 `output/`），可用 `COLAB_EVIDENCE_ROOT` 覆盖：

- `run.log`：完整 stdout/stderr（已脱敏）；
- `receipt.json`：`authority_tier: "supplemental"`、`job`、`ref`、`source_sha256`、`toolchain`、`results`、`failed`、`failure_kind`、`exit_code`、`session_stopped`。

退出码：

- `0`：门禁通过；
- `1`：门禁失败；
- `2`：本地拒绝（脏工作区、敏感文件、缺 Key/URL）；
- `3`：基础设施失败（colab/uvx 缺失、archive/upload/exec/download/stop、工具链安装失败）。

**Colab 绿色只算补充证据**，发布/切流仍以 GitHub Actions 和本机 Windows 门禁为准。

## 已知事实（2026-11-25 试点）

- Colab VM：Ubuntu 24.04.5 LTS、2 vCPU、12 GiB、226 GB、Python 3.13.18、Node 22.23.4、uv 0.13.5、无 Rust；
- 本机：Ryzen 9 9955HX 16C/32T、32 GiB，比 Colab CPU 快，所以 Colab 不用来"加速"；
- `check:cloud-console` 用 `channel: "chrome"`，脚本会装 Google Chrome stable。试点记录为 73/74，随后 `617732b` 固定了该渲染测试的时区。
- 试点记录的 8 个 `unix_socket` 失败来自临时目录权限。随后 `5b8db8f` 给测试目录显式设置了 0700。
- 两处修复已包含在 [`b1414c3` 的 GitHub 全量验收](https://github.com/dacintliaoyuan/Chat2API-GatewayConsole/actions/runs/47598272195) 中。
- `rust-smoke`（`display_rfb`）2026-11-25 实跑 9/9，`91c0272` 的 Linux 编译修复已验证；
- `um-cloud-deploy/run-linux-checks.sh` 仍启动已删除的 `chat2api/chat2api.py`，这条链现在是死的，不在 Colab 里跑。

## 排障

- `colab sessions` / `colab status -s NAME` / `colab log -s NAME -n 50`；
- 401/403：`colab whoami`；CLI 认证是 `--auth`，不是 `colab auth`；
- 会话被回收：`colab sessions` 后重新 `new`；内核卡住：`colab restart-kernel -s NAME` 或 `stop` + `new`。
