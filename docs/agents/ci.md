# CI 排障

## 先核对版本

从仓库根运行下列命令。`$pr` 是 PR 编号，`$run` 是要检查的运行编号。

```powershell
$pull = gh pr view $pr --json headRefName,headRefOid,baseRefName | ConvertFrom-Json
gh pr checks $pr
gh run list --workflow check.yml --branch $pull.headRefName --commit $pull.headRefOid
gh run view $run --json event,headBranch,headSha,attempt,status,conclusion,jobs,url
```

[check.yml](../../.github/workflows/check.yml) 监听 `push` 和 `pull_request`。同仓库分支向开放的 PR 推送时，两次运行各有下表的六项检查。按事件、分支和 `headSha` 区分同名任务。PR 运行中实际检出的临时合并提交可能与源分支 SHA 不同，桌面报告会记录实际检出的版本。

## 本地复现

| 任务 | 环境与入口 |
|---|---|
| `check` | Linux 下运行 `bash scripts/check.sh --full`，包含快速检查、前端契约、Python 全量、`scripts/check_release_tests.py` 和 GPUI。云端控制台、Chromium 和本机生产页直达检查按工作流另跑。单跑桌面用 `bash scripts/check-desktop.sh --no-fail-fast`。 |
| `rust` | Linux 下运行 `xvfb-run -a bash scripts/check-rust.sh`。虚拟显示供登录流程的测试夹具使用。 |
| `windows-runtime` | Windows 下用 PowerShell 7 依次运行 `tests/gateway-runtime.Tests.ps1`、`tests/console-runtime.Tests.ps1` 和 `tests/local-release.Tests.ps1`。 |
| `edge-regression` | Windows 下运行 `bash scripts/check-rust.sh --edge`，使用已安装的 Edge、独立配置和回环夹具。 |
| `windows-release` | 用 `scripts/setup_inno.ps1` 校验官方安装包 SHA-256 后在临时目录展开便携 Inno Setup 7.1.1。执行 `python scripts/check_release_tests.py --require-windows`，打包、许可、更新签名、真实 Windows DPAPI 和安装器测试均不允许跳过。 |
| `windows-desktop` | Windows 下按[桌面验收入口](../../desktop/README.md#实机验收)顺序运行 `Full` 和 `Gateway`，分别核对 GPUI 与真实网关。交互桌面的通知区和标题栏另做[原生验收](desktop-preview.md#原生窗口与托盘)。 |

桌面任务的 GitHub Step Summary 列出每个测试程序的退出码、结果完整性和逐项状态。用完整的「套件名 + 用例名」定位缺项，并按故事编号核对[验收矩阵](../../desktop/acceptance/178-matrix.json)。Windows 专有用例和独立网关组见[平台清单](../../desktop/acceptance/platform-cases.json)。`Full` 中默认忽略的真实网关用例必须在 `Gateway` 中单独通过。

### Windows 成品验收

`windows-release` 在临时的 GitHub 托管 Windows Runner 上按本次实际检出的提交构建两个发布程序，严格核对第三方许可并打包。候选目录位于本次检出的 `tmp/um2api-candidate`，编译缓存单独放在 Runner 临时目录。先全新安装、运行和卸载当前版本。另在空目录中安装按摘要校验过的 RC.1，再用本次原始安装器覆盖。便携包用软件实际的解压与替换模块演练回滚和再次提交。两种成品分别启动，核对进程、路径和文件摘要，使用回环模拟上游跑流式请求。测试验证退出后可独占重绑 7998、相关计划任务与登录启动项不变、卸载后用户文件仍在。只使用测试数据。构建和验收不需要发布凭据或长期签名私钥。

本机使用同一入口，提供 `--previous` 指向本地 RC.1 成品目录，设置 `UM2API_ISCC`，省略 `--registered-runner`。本机重编隔离安装器，使用相同的载荷，禁用卸载注册、快捷方式和启动项改动。完整命令见 [Windows 打包](../../packaging/windows/README.md)。若安装包内容有改动，需重新构建和验收。失败时保留该次运行的首个错误、提交和证据目录。不要把安装包、凭据、运行目录或原始诊断日志写入版本库。

## 失败处理与合入

1. 定位首个失败步骤。运行结束后用 `gh run view $run --job $job --log-failed`。若其他任务还在跑，用 `gh api "repos/{owner}/{repo}/actions/jobs/$job/logs"` 读取已结束任务的日志。
2. 复现并修复后，按新 SHA 重新核对。用 `gh run watch $run --exit-status` 等待完成。若重跑同一 SHA，保留首轮失败原因和新的尝试编号。
3. 合入前重新读取 PR 当前头提交。核对该版本的 PR 与分支运行，确认预期任务均已成功。合入后用 `gh pr view $pr --json state,mergeCommit` 取得合并 SHA，再用 `gh run list --workflow check.yml --branch main --commit $mergeSha` 核对主线 `push` 的六项检查，分别记录链接和结果。
4. `main` 受仓库 Ruleset 保护：禁止直接 `git push origin main`，所有改动必须经 Pull Request 并通过必需状态检查后合入。外部首次贡献者的 PR 默认不会自动触发 GitHub Actions，需在 PR 页面批准运行 workflow，或将提交并入站内分支提 PR 触发 CI。

## 版本与验收范围

合入时按 PR 当前的完整提交 SHA 查看 `push` 和 `pull_request` 两组结果。GitHub 为 PR 检出合并预演提交，构建和验收使用各自的 `GITHUB_SHA`。合入后按远端 main 的实际提交复查。仓库中的 [RC 操作顺序](../../packaging/windows/README.md#rc-操作顺序) 会重新核对版本、源码、主分支 CI、本机验收及两种成品的摘要。旧提交的绿灯和只通过单元测试的结果都不能证明新成品可发布。
