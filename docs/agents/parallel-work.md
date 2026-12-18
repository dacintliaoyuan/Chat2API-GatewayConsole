# 并行任务的分工和验收

适用于单人任务及已经获准并行的票。总控使用 [check_agent_work.py](../../scripts/check_agent_work.py) 做只读核对。脚本不调用模型，不创建或合并分支，也不更改模型配置。

## 并行任务开工前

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

执行者先完成本票测试；按 `implement-spec` 第 4 步，在自己干净票枝上执行 `git merge -m "merge: 同步本地集成分支" <integration-branch>` 同步集成分支（已包含时记录 `already up to date`）。有冲突时保留现场并报告，不得反向合入集成分支或改写历史。同步后若引入相关变动，先复测，再回传 `git log --oneline -1`、`git rev-parse HEAD` 和 `git status --short` 的真实结果。

计划中的原始 `base` 与 `pilot` 保持不变。不要把 `base` 改为同步基线，也不要伪造或重做试运行 probe 来匹配新基线；`preflight` 只核对开工起点，同步后仍用原计划的 `delivery` 和 `landed`。总控按下面的顺序核对，计划与分支名称沿用本批记录。

任务分支合入集成分支固定使用 `--no-ff`，以保留授权集成的第一父历史：

```powershell
git switch <integration-branch>
git merge --no-ff -m "merge: 合入 <票号>" <票头>
```

只有最终 `main` 从集成分支合入时才获准使用 `git merge --ff-only <集成分支>`。任务分支合入集成分支与最终 `main` 合入是两个不同步骤，不能混用；集成分支不得快进到票枝。若集成分支曾被错误快进到票枝，同步快照会离开集成分支第一父链，`landed` 会拒绝并报告缺少 `--no-ff` 合并提交、无法证明第一父历史，不会降级接受缺失的历史证明。

```powershell
python -X utf8 scripts/check_agent_work.py delivery --plan tmp/batch.json --ticket A --sha $sha
# 核对真实文件清单和测试，按授权评审并合入计划指定的集成分支。
python -X utf8 scripts/check_agent_work.py landed --plan tmp/batch.json --ticket A --sha $sha
```

- `delivery` 核对票枝尖端、工作树和原计划起点，保留重命名两侧路径检查。无同步的普通票仍逐提交核对改动范围；有同步合并时，脚本沿票枝第一父链从原始 `base` 开始逐段核对：普通提交和同步后的净增量都必须落在授权路径内；每个同步合并必须由票枝当前尖端作第一父、集成分支第一父历史中的已有快照作第二父，父顺序颠倒、无关或伪造第二父、多父合并、旧快照回退、重复同步一律拒绝。同步点还须无冲突合并，`git merge-tree --write-tree` 的树哈希必须与合并提交树一致，且同步前原票差异与同步后相对集成快照的净增量一致；冲突解决、夹带隐藏改动、额外路径或票外修改都会被拒绝。`merge-tree --write-tree` 在临时对象目录中运行并在结束后清理（异常路径同样清理），不向仓库对象库写入不可达对象；linked worktree 使用 Git 返回的公共对象目录，并忽略外部 `GIT_DIR`、`GIT_OBJECT_DIRECTORY` 等仓库定位环境变量。
- 同步后可以继续提交或再次同步，脚本按同样规则逐段核对。`delivery` 输出的 `files` 只列票本身贡献的路径，受信同步导入的集成分支文件不计入票范围。无法证明来源或结果时一律拒绝。
- `landed` 在相同历史核对之外，额外确认该提交是本次集成分支的祖先。不能因为合入后的集成分支尖端包含该提交、使尖端差异为空就跳过票枝历史核对。若集成分支以快进方式合入票枝（票枝尖端已在集成分支第一父链上而同步快照不在），明确报告快进合入缺少 `--no-ff` 合并提交、无法证明第一父历史，不降级接受。先执行这一步，再按项目规则清理已合入的干净票枝和工作树。此检查适用于保留原提交的合并。
- 普通票不需要同步合并；票枝第一父链从原始 `base` 起且改动不越界即可。同步后发现范围被扩大或历史无法证明时，先查明来源并保留现场。

## 同一负责人独立执行

一人承担实施与核对时，把计划的 `execution` 设为 `"single"`，删除 `model`、`pilot` 字段，所有票的 `owner` 与 `lead` 一致。先用 `probe` 确认检出。沿用同一套 `preflight`、`delivery`、`landed` 命令，起点、范围和合入检查不变。记录实际自审的项目，不能把自审记为独立复核。并行计划省略 `execution` 或使用 `"parallel"`，仍需成功的路由和工具证据。

## 汇总与恢复

在当前检出目录运行。只看工作树时可省略所有选项。

```powershell
python -X utf8 scripts/check_agent_work.py summary
python -X utf8 scripts/check_agent_work.py summary --plan tmp/batch.json --log tmp/desktop.log --log tmp/gateway.log --save batch-01
```

- 按工作树列出分支、完整提交、是否有改动和锁。提供计划后逐票核对。待开工为 `pending`，范围通过且待合入为 `ready`，已在集成分支并通过复核为 `landed`。目录缺失、不可访问、改动未交付或计划不符分别显示。交付时仍用 `delivery` 绑定执行者报告的 SHA。
- `cleanup` 只建议检查已合入的票。主工作树、当前或集成分支、未纳入计划的树、存在改动、忽略文件、未完成 Git 操作或锁时不建议清理。清理前再核对使用中的进程、证据和对应提交。命令本身不会移除工作树。
- 每份日志保留对应命令退出码，例如 `python -m unittest tests.test_agent_report *> tmp/test.log` 后立即执行 `$LASTEXITCODE > tmp/test.log.exit`。为每次执行使用新名称。汇总识别 Rust 和 Python unittest 结尾的通过、失败和忽略数。非零退出、已知失败记为 `failed`，无测试、未跑完或全部跳过记为 `unknown`，缺少退出码记为 `unconfirmed`。汇总命令返回零只表示生成了报告，不能代替原始门禁。
- 控制台只摘录可识别的失败测试名、编译错误编号和源码位置。原始日志留在本机核查。可选 `--save` 只在已忽略的 `tmp/agent-work/` 新建同名 JSON，保留时间、提交、状态、测试数量和退出码，省去路径、分支、命令、错误文本等自由输入。不要将凭据写进计划或日志。
