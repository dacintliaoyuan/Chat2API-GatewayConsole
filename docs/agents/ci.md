# CI 排障

## GitHub 红叉

1. 从报错页记下提交 SHA 和分支。运行 `gh run list --workflow check.yml --commit $sha --branch $branch`，核对 run 的 `headSha`。PR 检查用 `gh pr checks $pr`。修复分支、PR 和主线的 run 分别取证。
2. 运行 `gh run view $run --json headSha,status,conclusion,jobs` 定位失败的 job 和步骤。已结束的 run 用 `gh run view $run --job $job --log-failed`。同一 run 还有 job 在跑时，用 `gh api "repos/{owner}/{repo}/actions/jobs/$job/logs"` 读取已结束 job 的日志。
3. 按下面的环境复现首条具体错误。提交修复后核对新 SHA 的检查，用 `gh run watch $run --exit-status` 等待结果。

## 本地复现

| 要核对的内容 | 环境与入口 |
|---|---|
| 快速检查和前端契约 | 仓库根 `bash scripts/check.sh`。`--quick` 还跑分享部署测试和云端浏览器门禁，需要能执行 Linux Bash 和 Chrome |
| 全量 Python 与 Slint | 对照 [CI 依赖和命令](../../.github/workflows/check.yml)。单独跑桌面用 `bash scripts/check-desktop.sh --no-fail-fast` |
| Rust 工作区 | Linux 下 `xvfb-run -a bash scripts/check-rust.sh`，虚拟显示供登录流程的测试夹具使用 |
| Windows 运行时和真实 Edge | 使用 [Windows jobs 的命令](../../.github/workflows/check.yml)，Edge 走隔离配置与回环夹具 |

## 合入 `main`

通过 PR 合入。检查 PR 当前提交上的 `check`、`rust`、`windows-runtime` 和 `edge-regression` 全部通过，再提交合并。合入后查主线新 SHA 的 run，记录链接和结论。
