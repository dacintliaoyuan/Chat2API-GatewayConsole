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

## 文档与证据

- 运行过测试、构建或脚本时，记录命令、工作目录、版本或状态、实际结果与未验证范围。
- 本次回归、既有失败和环境缺失分别报告；不把未跑过的检查写成交付证据。
- 生成物走生成器；契约夹具用 `python tests/generate_frontend_contract_fixture.py` 重新生成，不手改。
