# Windows x64 RC.2 验收记录

[进度](progress.md) · [验收条件](acceptance.md) · [构建与发布步骤](../../packaging/windows/README.md) · [PR #210](https://github.com/dacintliaoyuan/UM2API/pull/210)

[Windows x64 RC.2](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2) 已于 2026-12-18 公开预发行。上一个版本见 [RC.1 说明](release-candidate.md)。以下命令都从对应提交的仓库根运行，测试使用独立的数据目录。工作流结果、提交和安装包需分别核对。

## 登录与 Windows 回归

| 提交 | 操作 | 结果 |
|---|---|---|
| `11c6a51b`、`e2855c91` | 模拟过期、权限拒绝、并发恢复及迟到响应，在隔离 Edge 中检查受保护的预填字段 | 认证失效会撤销旧状态。单纯的权限拒绝不会更换身份。自动填写只在核实目标页面和账号后执行，保留单次提交限制 |
| `6671a276`、`e9b3cd7e`、`0469168b` | 分别运行桌面的 `requests_page`、`gateway` 和 `update_source` 测试 | 抽屉退出与点击拦截 43 项通过。网关组 86 项通过、4 项需独立环境。更新源与 TLS 取消 23 项通过 |
| `d5e4e9b8` | `bash scripts/check-rust.sh` 及 `bash scripts/check-rust.sh --edge` | 常规套件 1,310 项通过、10 项忽略。另跑的真实 Edge 隔离用例 3 项通过，使用本机回环夹具 |
| `7cdcd5ac` | `cargo test --locked --manifest-path rust/Cargo.toml -p um-gateway --test login -- --test-threads=1` 和桌面登录进度测试 | 登录套件 104 项通过。单独重复 Duo 返回用例 5 次均通过，桌面进度用例 3 项通过。随后在该分支运行桌面 `--lib --tests`，1,300 项通过、5 项忽略 |

## 本机真实 UM 验证

使用 `d5e4e9b8` 的便携包程序和隔离实例，回环端口为 `7998`。没有将账号或会话带入 CI。

- 上游服务返回 503 时，没有反复提交账号。服务恢复后，一次业务请求触发后台登录。表单就绪至提交约 0.9 秒，只提交一次。需要手机确认时出现 Duo 提示，用户确认后会话有效。这个时间不包含上游等待、手机操作或模型首字延迟。
- 首条请求等到约 60.3 秒时返回 503。登录仍在后台继续，成功后需重新发送该请求。随后目录返回 5 个模型。Chat Completions、Responses 和 Messages 的非流式、流式调用各一次，另测一次工具调用，7 次均成功，逐条核对了请求记录。
- 三次实测退出后均可重新绑定端口，既有计划任务和启动项数量不变。隔离实例的登录和浏览器数据已清除。
- 这次实测发现手机确认耗时可能被计入返回页加载时间，导致短暂提示人工接管。后续提交 `7cdcd5ac` 将两个页面的计时分开，保留整轮截止时间和提交上限。回归测试复现了旧提示，并验证了新的“正在接收 UM 登录结果”状态。没有在修复后再次发起真实 Duo 验证，也没有测量窗口是否始终位于前台。

## 安装和更新

1. 在 `d5e4e9b8` 运行 `scripts/build_windows_candidate.py` 和 `scripts/check_windows_product.py`，本机使用隔离安装器和核对过的 RC.1 安装版、便携版。验证当前版全新安装、从上版覆盖、便携启动、模拟上游流式回复、回滚与重新提交、卸载和保留用户文件。三种运行布局均正常结束并释放端口。
2. 同一提交的 [push](https://github.com/dacintliaoyuan/UM2API/actions/runs/50301679981) 和 [pull_request](https://github.com/dacintliaoyuan/UM2API/actions/runs/50301687761) 各 6 项通过。`windows-release` 在 GitHub 托管 Windows 上构建成品，使用注册安装模式验证安装、升级及卸载。本机不修改现有安装注册信息。
3. 在 `3f837b2a` 运行 `python scripts/check_release_tests.py --require-windows`，打包、版本、许可与更新签名 93 项通过。发布工具的草稿和公开流程使用模拟服务。该阶段的在线核对只针对当时已发布的 RC.1，使用旧版号测试预览频道和应用内验签。

## 已发布的安装包

最终成品由 [主线提交 `780ef18a`](https://github.com/dacintliaoyuan/UM2API/commit/780ef18a2b3fd9993ee934f8239639ed1316be94) 构建。合并前的[分支检查](https://github.com/dacintliaoyuan/UM2API/actions/runs/50308243620)、[合并请求检查](https://github.com/dacintliaoyuan/UM2API/actions/runs/50308250264)和合并后的[主线检查](https://github.com/dacintliaoyuan/UM2API/actions/runs/50312742032)各有 6 项通过。

- 本机运行 `scripts/release_candidate.py prepare` 时，托盘退出项未高亮，自动化脚本在发送回车前停止。确认隔离进程结束、端口释放后，对照摘要复测同一批安装包。`python scripts/check_release_tests.py --require-windows` 的 93 项测试和 `scripts/check_windows_product.py` 均通过，覆盖全新安装、从 RC.1 升级、便携运行、回滚、卸载和保留用户文件。首次未高亮的原因尚未确定。
- 使用最终成品运行 `scripts/check_desktop_acceptance.py --mode gateway` 和 `scripts/check_desktop_native.py --watch-cycle`。4 项网关进程测试通过。桌面端收到完整流式回复，退出后又观察了一个守护周期，未重新启动。端口可重新绑定，计划任务和启动项未变。
- 用发布工具的 `sign` 和 `verify` 验证 Ed25519 更新清单。Python 校验与桌面内置公钥校验均通过。分别改动五个附件的副本，五次均被拒绝。公开后匿名下载的五个附件与本地原件逐一匹配。GitHub 对匿名请求限流时，应用可能暂时无法查询版本，额度恢复后可在「设置 → 关于」重新检查。

[发行页](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2)提供安装版、便携版、`SHA256SUMS.txt`、更新清单和签名。安装器和程序没有 Windows Authenticode 签名。正式版发布前仍需在另一套干净的 Windows 环境验收。
