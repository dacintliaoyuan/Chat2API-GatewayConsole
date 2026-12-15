# 编码标准（review 用）

本文件只写 review agent 需要执行的判断规则；能用 `scripts/check.sh` 机械检查的，不在这里重复。

## 分享链

- 改分享链名字前先跑 `python scripts/check_share_names.py`；它失败说明旧链/新链混了。
- 生产 8100 只运行 `chat2api/chat2api.py`；纯 helper 在 `chat2api/share_auth.py`。
- `share_gateway` 是读面组件键，不要改成 `share_auth`；模块名是 `share_auth`。
- `chat2api.py` 只在 `--share-config` 分支内延迟 import `share_auth`，顶层 import 视为违规。
- 旧链/新链的完整映射见 `docs/share-chain-map.md`；改名前先读它。

## Python

- 新代码不得出现 `except ...: pass`；必须写明补偿的缺陷，或记录后继续。
- 环境变量解析必须捕获 `TypeError`/`ValueError` 并给默认值；不要让配置错误在 import 时炸掉进程。
- 成功、合法空结果、用户取消、暂时失败、配置错误、数据损坏要可区分；不用一个布尔压平。
- 失败关闭的路径必须返回可读原因；不要用「看起来没问题」补齐未知。

## Rust 网关状态机

- 跨状态机等待闸门（如 `upstream_recovery`）必须区分「上游不可达」与「上游可达但需认证/终态」；收到明确 401/403 响应时解除等待并结案故障，避免与认证状态机互相死锁。
- 跨慢 I/O（关闭浏览器、上游核验）提交结果时直接携带本次核验返回值，不回读可能被并发探针改写的共享快照。
- 为某类失败终态（如 `timeout`）接入有界自动退避重试时，一并核对同类无人工证据的超时变体（如 `idle_timeout`）及 `auth_watch` 唤醒点是否保持一致。

## 桌面 UI（GPUI）

- 图标用 `gpui_kit::component::IconName`（Lucide，ISC；资产随 gpui-kit 提供）；不手绘 `Path`，不用 Unicode 字符或 emoji 代替图标。
- 侧栏导航展开态为图标 + 文字；仅图标态提供 tooltip；图标动作按钮带可访问名称。
- 键盘焦点用背景或主题 ring/`edge-strong` 表达；不用蓝色描边，不用 2px 焦点边框。
- 数字、地址、请求 ID 与日志用主题等宽字体（`theme.mono_font_family`）；标题与说明用系统 UI 字体。
- 每个页面根元素有稳定 id 与 `test_support()`；窗口测试按 id 查找并断言可见性与状态。
- 动效只用于 150–250ms 的功能过渡（展开、切换、抽屉）；不做入场编排；尊重 reduced motion。
- 窗口默认请求 Mica，失败或「降低透明」时使用纯色主题背景；不自行绘制半透明表面。
- 失败原因、缺失读数与空态如实显示；空态不保留可见但占版面的占位元素。
- 视觉复核用 GPUI 窗口截图与人工/评审 subagent；`impeccable detect` 只覆盖 web，不适用于 GPUI 原生窗口。
- 请求诊断、运行日志与总览的账本/日志行使用固定时钟；测试不得用 `Utc::now()`/`Local::now()` 生成「今天」数据。
- 请求页状态行只写「本页 N 条」；指标卡与图表标题写「所选范围」，失败数大于 0 时用固定错误色。
- 请求页 KPI 同时保留亿/万缩写与精确值；详情与提示不丢精确总数。
- 上游故障行提供「查看诊断」跳转（`Failed/Today`）；近期问题有证据的条目可跳请求诊断。
- 请求页导出 CSV 覆盖当前筛选的全部结果，不是已加载页；设置页导出目录可编辑，留空用默认目录。
- 语义色映射只在 `app/theme.rs` 保留一份；组件从主题取色，不各自复制。
- 图表缺失样本（`None`）在 tooltip、读数条、点击固定、键盘导航、指标切换与参考线中保持一致，不可固定缺失样本，也不与真实零值混淆。
- 同一底层错误码或故障文案只在领域层映射一次；通用组件不做业务子串匹配，单行截断的报错须提供 tooltip 展示原文。
- 删除无读方的抽象与空占位模块；需要时再加。

## 桌面测试

- 进程/端口测试使用隔离的进程名与端口；`ProcessName`/`StopProcessName` 不得写成 `pwsh.exe`、`python.exe` 这类通用名，改用测试专用的 `dummy-pwsh.exe`。
- 进程/端口测试的启动、停止与冲突断言在隔离夹具上运行；测试不依赖机器上其他进程或端口的状态。
- 桌面测试的账本/日志行使用固定北京时间（如 `noon_ms()`），并调用页面的 `refresh_at(noon)`；测试不依赖墙上时钟。

## 文档与证据

- 运行过测试、构建或脚本时，记录命令、工作目录、版本或状态、实际结果与未验证范围。
- 本次回归、既有失败和环境缺失分别报告；不把未跑过的检查写成交付证据。
- 生成物走生成器；契约夹具用 `python tests/generate_frontend_contract_fixture.py` 重新生成，不手改。
- 新建或修改文件保持原行尾风格；提交前跑 `python scripts/check_line_endings.py`。
- 只格式化本票改动的文件；不跑全仓 `cargo fmt --all`，也不格式化其他 crate 或 `rust/`。
