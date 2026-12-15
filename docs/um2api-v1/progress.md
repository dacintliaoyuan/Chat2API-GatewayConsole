# 进度与恢复入口

[总体规划](README.md) · 最近记录于 2026-12-15。

## 阶段 1 · 工程基线与首批调查草案

- 规划起点为 `main` 的 `0086c1147b78d4b6492d6b8036f99a7d3ee7d8d3`。更名后的[工程基线](baseline.md)固定在 `e27e668cd5b1863a44606342c03768f22ca368e8`。
- 已整理[决策](decisions.md)、[任务依赖](roadmap.md)、[验收条件](acceptance.md)和[风险](risks.md)。规划阶段只新增本目录文档。
- 经确认，GitHub 仓库已从 `dacintliaoyuan/Chat2API-GatewayConsole` 更名为 [dacintliaoyuan/UM2API](https://github.com/dacintliaoyuan/UM2API)。本地目录保留原名，origin 拉取和推送地址已同步。通过 GitHub API 和 `git ls-remote origin refs/heads/main` 核对仓库 ID 1410163497、默认分支 main 和远端提交均未变化。
- 仓库根执行 `python -X utf8 scripts/check_agent_work.py probe --worktree .`，本地主进程在 `b1fc160` 返回预期分支与提交。工具版本为 Cargo 1.100.0、Python 3.14.10、Node.js 26.13.1。
- 首次试调遇到 503，登录恢复后单个只读任务完成。随后在工程基线上复核了双路、四路、六路并发短任务。未验证长任务并发容量或票枝预检。
- 初测生产及运维 148,327 行，测试与辅助 110,953 行。已准备[首批六张调查票](investigations.md)，均无票间阻塞。下一步请维护者确认拆分、依赖与公开范围。
- 尚未发布 Issue、创建集成分支、分派实施票、测量性能、运行真实账号测试或发布软件。无已验证的性能倍数或精简率。

## 恢复顺序

1. 核对当前仓库、远端名称、分支、HEAD、工作树与未提交改动。保留他人修改，避免重复更名。
2. 确认公开授权后再发布调查票，回填实际编号。首票仍须在指定工作树完成试调和批次预检，不能复用 main 的探测结果。
3. 按路线开展阶段 2。调查先收集证据，实施方案与工单随后确定。未通过桌面实机验收前保留本机 Web。
4. 每个阶段补记日期、版本、任务、操作、结果、证据位置、未覆盖范围、阻塞和唯一下一步。详细日志与截图留在已忽略目录，公开文档只保留脱敏摘要。
