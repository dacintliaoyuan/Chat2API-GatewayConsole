# 并行任务的分工和验收

适用于已经获准并行的票。总控使用 [check_agent_work.py](../../scripts/check_agent_work.py) 做只读核对。脚本不调用模型，不创建或合并分支，也不更改模型配置。

## 开工前

1. 按本轮授权划分总控和执行者。每张票使用独立工作树和分支。一批只放依赖已满足且允许改动的文件互不重叠的票。共享文件留给总控，或拆到下一批处理。工作树根、票枝和集成分支从 `git worktree list --porcelain` 和当前任务取得。
2. 请指定模型先在第一张票的工作树执行一次下列只读命令，回传原始 JSON。总控从对应请求的调度或路由记录核对请求模型、实际响应模型和成功状态。将观察值填进下方计划。模型自述不能证明实际路由。请求被拒绝、实际模型缺失或被替换时，先排查兼容性再分派。
3. 运行预检。输出需列出已核实的模型、第一张票的目录、分支、起点以及全部分工。模型或任务批次变化后重新核对。

```powershell
python -X utf8 scripts/check_agent_work.py probe --worktree .
python -X utf8 scripts/check_agent_work.py preflight --plan tmp/batch.json
```

将计划放在已忽略的 `tmp/batch.json`。下例中主对话保留桌面界面与 Web，并负责评审、集成。实际使用时按当次授权替换分工和示例值。路径相对于仓库根，用正斜杠表示文件或目录。工作树写绝对路径，提交用完整 SHA。保留范围与每张票的路径均为列表。计划只存核对所需的字段，凭据和原始请求留在原处。

```json
{
  "lead": "主对话",
  "integration": "codex/current-integration",
  "reserved": ["desktop/src/app", "desktop/src/main.rs", "desktop/src/tray.rs", "desktop/src/tray", "web"],
  "model": "provider/model",
  "pilot": {
    "requested": "provider/model",
    "served": "model",
    "status": 200,
    "tool": {
      "worktree": "C:/Users/<用户名>/.codex/worktrees/task-a/repo",
      "branch": "codex/task-a",
      "head": "<第一张票的完整起点 SHA>"
    }
  },
  "tasks": [
    {
      "ticket": "A",
      "owner": "执行者甲",
      "worktree": "C:/Users/<用户名>/.codex/worktrees/task-a/repo",
      "branch": "codex/task-a",
      "base": "<第一张票的完整起点 SHA>",
      "paths": ["rust/crates/gateway/tests/example.rs"]
    }
  ]
}
```

`pilot.tool` 使用只读工具的真实结果。脚本会重新查询 Git 并检查每张票的工作树是否干净、起点是否属于集成分支。路由记录由总控核实来源，脚本只能校验填入值的一致性。协议不兼容时，在对应模型的配置说明里核对接口和工具调用支持，调整设置遵循本轮授权。

## 每张票交付时

执行者先完成本票测试，再回传 `git log --oneline -1`、`git rev-parse HEAD` 和 `git status --short` 的真实结果。总控按下面的顺序核对，计划与分支名称沿用本批记录。

```powershell
python -X utf8 scripts/check_agent_work.py delivery --plan tmp/batch.json --ticket A --sha $sha
# 核对真实文件清单和测试，按授权评审并合入计划指定的集成分支。
python -X utf8 scripts/check_agent_work.py landed --plan tmp/batch.json --ticket A --sha $sha
```

- `delivery` 核对票枝尖端、工作树和起点，检查从起点到交付提交的全部路径。重命名同时检查旧路径和新路径。出现越界改动时先查明来源，保留其他任务的现场。
- `landed` 额外确认该提交是本次集成分支的祖先。先执行这一步，再按项目规则清理已合入的干净票枝和工作树。此检查适用于保留原提交的合并。
- 票枝开始时需要先同步集成分支的，在同步后记录起点。若工作中途同步改变了范围，重新核对批次和起点，保留原记录以便审阅差异。
