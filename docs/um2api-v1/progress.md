# 进度与恢复入口

[总体规划](README.md) · 最近记录于 2026-12-15。

## 阶段 1 · 仓库已更名，调度预检待通过

- 规划起点为 `main` 的 `0086c1147b78d4b6492d6b8036f99a7d3ee7d8d3`。这是讨论时的提交，正式工程基线将在更名后重新采集。
- 已整理[决策](decisions.md)、[任务依赖](roadmap.md)、[验收条件](acceptance.md)和[风险](risks.md)。规划阶段只新增本目录文档。
- 经确认，GitHub 仓库已从 `dacintliaoyuan/Chat2API-GatewayConsole` 更名为 [dacintliaoyuan/UM2API](https://github.com/dacintliaoyuan/UM2API)。本地目录保留原名，origin 拉取和推送地址已同步。通过 GitHub API 和 `git ls-remote origin refs/heads/main` 核对仓库 ID 1410163497、默认分支 main 和远端提交均未变化。
- 仓库根 `b1fc160` 上执行 `python -X utf8 scripts/check_agent_work.py probe --worktree .`，本地主进程返回预期分支与提交。工具版本为 Cargo 1.100.0、Python 3.14.10、Node.js 26.13.1。首次远程模型试调未取得有效返回，不能据本地结果放行并行任务。
- 尚未发布 Issue、创建集成分支、分派实施票、测量性能、运行真实账号测试或发布软件。无已验证的性能倍数或精简率。

## 恢复顺序

1. 核对当前仓库、远端名称、分支、HEAD、工作树与未提交改动。保留他人修改，避免重复更名。
2. 核验模型服务就绪状态。恢复后重做只读试调，对照实际路由与返回结果，首票仍须在指定工作树预检。
3. 按路线开展阶段 1。记录工具链、已知失败、构建命令和基线位置。首次公开调查票另行确认。
4. 每个阶段补记日期、版本、任务、操作、结果、证据位置、未覆盖范围、阻塞和唯一下一步。详细日志与截图留在已忽略目录，公开文档只保留脱敏摘要。
