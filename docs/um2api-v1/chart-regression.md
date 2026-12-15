# 总览图表缺失样本的历史复测

[调查 #206](https://github.com/dacintliaoyuan/UM2API/issues/206) · 2026-12-16，Windows x64，仓库根。只改[窗口测试](../../desktop/tests/overview_page.rs)，产品源码不变。

## 哪个操作会让旧错误重新出现

选中「请求」中有数据的 12 时，切换到这个时段没有数据的 Token，再切回「请求」。第二步看不见固定读数时，旧实现仍可能保留内部选择。第三步若旧读数重新出现，就能确定固定状态没有清空。

[渲染端](../../desktop/src/app/pages/overview.rs)本来就会隐藏无样本的固定读数。因此，只看第二步的界面，旧实现和修复后都能通过。原测试在修复前代码上确实通过了。现在补查第三步的读数和「取消固定」按钮。

## 可复用的追溯表

| 证据 | 观察与边界 |
|---|---|
| [#170 总览](https://github.com/dacintliaoyuan/UM2API/issues/170)、[#189 用量双图](https://github.com/dacintliaoyuan/UM2API/issues/189) | 两张前置功能票均已关闭。不能据此推定所有键盘场景已验收。 |
| [#202](https://github.com/dacintliaoyuan/UM2API/pull/202)、[修复 acb0a96](https://github.com/dacintliaoyuan/UM2API/commit/acb0a96) | 父提交 `21915f9` 方向键按相邻下标移动，无固定点时第一次向右取下标 1，向左取下标 0。修复后从对应边界开始，按方向查找有效值，指标变化时清理失效选择。 |
| `6318002`、[#203](https://github.com/dacintliaoyuan/UM2API/pull/203) | 修复随 `6318002` 进入集成历史。GitHub 显示 #202 已关闭、#203 已合并。最终合并提交为 `0086c11`。 |
| [图表组件](../../desktop/src/app/components/usage_chart.rs)、[总览页](../../desktop/src/app/pages/overview.rs) | 缺失允许悬停查看「暂无数据」，不能点击固定。明确的零值可以固定。切换指标后是否继续保留悬停提示与是否固定是两个问题。 |
| [验收矩阵](../../desktop/acceptance/178-matrix.json) | 既有矩阵不能单凭通过总数证明覆盖缺失序列。此次用实际窗口行为作独立验证。 |

## 输入与预期

固定北京时间 2026-12-10。用带有效请求 ID 的合成账本构造 24 个时段。指定时段有请求，三项 Token 为 null，来源为 missing。未发生请求的其余时段在该夹具里有明确零值。

| 输入 | 操作 | 预期与实测 |
|---|---|---|
| 12 时一条缺失记录 | 悬停、点击、改为请求、固定、切回 Token、再切回请求 | 悬停提示缺失，不能固定缺失点。最后读数及取消按钮都不复现。旧版最后一步失败。 |
| 0、1、3、4、22、23 时缺失 | 聚焦、Esc、右、右、左、左、Esc、左、右 | 清空、02、05、02、02、清空、21、21。各固定点都是 Token 0。旧版第一次右键无法显示有效固定值。 |
| 全天 24 个时段缺失 | 聚焦、Esc、右、左，切到请求 | 没有固定点。旧版切换后暴露隐藏选择。 |

最小行为反例可用两个桶表达。没有固定点、两个桶分别为 `[Some(0), None]` 时，按右应取下标 0。旧版取 1。此为源码推演，实测用上表的完整日视图。上述三个场景是确定性行为测试，不涵盖任意序列、时区或所有历史缺陷。

## 复跑

在仓库根将 `git archive --format=zip 21915f9 desktop rust assets/UM云端控制台.ico` 解到独立的 `tmp/um2api-phase2/chart-before`。只将本次 `desktop/tests/overview_page.rs` 复制到副本同路径。正常工作区使用 `dd68fab` 及上述测试改动。两端共用同一套窗口断言。

```powershell
python scripts/check_desktop_clipboard.py
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
foreach ($package in 'tmp/um2api-phase2/chart-before/desktop', 'desktop') {
    cargo test --locked -j 2 --manifest-path "$package/Cargo.toml" --target-dir desktop/target/test --test overview_page -- chart_ --test-threads=1
}
python -X utf8 scripts/check_desktop_acceptance.py --mode full --target-dir desktop/target/test --evidence-root tmp/um2api-phase2/desktop
```

旧版 1 通过、3 失败，退出码 101。当前版 4 通过，退出码 0。当前桌面全量 568 通过、4 项网关专项按约定忽略、矩阵缺项 0。编译器既有警告保留。原始日志留在本机 `tmp/um2api-phase2`。未修改图表交互，未运行真实账号或系统键盘输入。
