# #200 桌面版 Windows 验收准备

- 日期：2026-12-15（Asia/Shanghai）
- 分支：`codex/d178-22`
- 票面：父票 #178，验收票 #200
- 当前阶段：自动化入口与交叉流程测试已准备；Windows 实机、GPUI 截图和集成枝门禁均未执行
- 产品源码边界：未修改 `desktop/src/app/**`、`desktop/src/account.rs`、`desktop/src/config.rs`、`web/**` 或其他前端代码

## 1. 当前交付物

| 文件 | 用途 |
|---|---|
| `desktop/tests/acceptance_178.rs` | 1–41 验收矩阵校验、筛选导出、清理后通知跳转、普通设置迁移 |
| `desktop/acceptance/178-matrix.json` | 每条用户故事的自动化入口、待实测 Windows 项和 `not-run` 状态 |
| `scripts/check-desktop-178-acceptance.ps1` | 隔离 target、独立日志和 JSON 汇总的可复用入口 |
| `docs/acceptance/178-windows.md` | 本记录、安全边界、命令和未验证范围 |

`tmp/desktop-41/api-22.md` 是给并行前端接入使用的精确 API 说明，不属于提交内容。

## 2. 安全边界

本轮只运行无界面 GPUI 测试和行尾检查，不启动有界面的 App。验收入口明确不执行以下动作：

- 停止现有 App，或停止/重启 8000、8001。
- 读取真实账号、登录资料、真实注册表或系统偏好。
- 截取其他窗口、桌面或通知中心。
- 部署、外发、修改生产服务或改变账号权限。

后续 Windows 实测必须只启动本轮构建的 App，使用隔离 `LOCALAPPDATA`、本轮记录的 App PID、本轮回环端口和合成假网关。停止子进程时同时核对父 PID、可执行文件路径与创建时间。

## 3. 自动化入口

默认只跑 #200 的自动化测试：

```powershell
powershell -NoProfile -File scripts/check-desktop-178-acceptance.ps1 `
  -Mode Headless `
  -EvidenceRoot D:/git/github/Chat2API-GatewayConsole/tmp/desktop-41/acceptance-22 `
  -CargoTargetDir D:/git/github/Chat2API-GatewayConsole/tmp/desktop-41/cargo-22
```

票枝全量桌面测试：

```powershell
powershell -NoProfile -File scripts/check-desktop-178-acceptance.ps1 `
  -Mode Full `
  -EvidenceRoot D:/git/github/Chat2API-GatewayConsole/tmp/desktop-41/acceptance-22 `
  -CargoTargetDir D:/git/github/Chat2API-GatewayConsole/tmp/desktop-41/cargo-22
```

脚本固定设置：

```text
CARGO_INCREMENTAL=0
CARGO_PROFILE_TEST_DEBUG=0
CARGO_PROFILE_DEV_DEBUG=0
```

每次运行写独立的测试日志、行尾日志和 `headless-summary.json` 或 `full-summary.json`。脚本不会启动窗口或网关。

## 4. 自动化结果

在 worktree `C:/Users/dacint/.codex/worktrees/d178-22/Chat2API-GatewayConsole` 实际运行。

| 阶段 | 命令 | 实际结果 |
|---|---|---|
| 红灯 | `cargo test -j 2 --manifest-path desktop/Cargo.toml --test acceptance_178` | 退出码 101；缺少 `desktop/acceptance/178-matrix.json`，符合预期 |
| 绿灯 | 同一命令 | 退出码 0；4 passed，0 failed，0 ignored |
| 票枝全量 | `cargo test -j 2 --manifest-path desktop/Cargo.toml --lib --tests` | 退出码 0；35 个测试目标，421 passed，0 failed，4 ignored |
| 行尾 | `python scripts/check_line_endings.py` | 退出码 0 |

绿灯覆盖：

- 验收矩阵正好包含 1–41，每条都有自动化入口和 Windows 待测项。
- 请求页筛选为失败后导出，CSV 只包含失败请求。
- 从请求详情跳到关联日志，再用 `Alt+Left` 返回原抽屉，筛选状态保留。
- 已清理请求的系统通知不打开无关请求抽屉，返回原运行日志页。
- 普通设置迁移保留主题、密度、缩放、范围、通知和网关参数，不写入账号、密码、令牌或 profile。

日志位置：

- `tmp/desktop-41/test-22-red-matrix.log`
- `tmp/desktop-41/test-22-green-matrix.log`
- `tmp/desktop-41/test-22-green-cross-flow.log`
- `tmp/desktop-41/test-22-full.log`

## 5. 交叉流程覆盖

| 流程 | 自动化证据 | 未验证范围 |
|---|---|---|
| 失败筛选 → 全结果导出 → 请求详情 → 关联日志 → 返回 | `acceptance_178::filtered_export_and_related_logs_preserve_the_request_context` | 真实窗口截图、剪贴板、键盘全流程 |
| 日志页 → 已清理请求通知 → 不打开无关抽屉 → 返回日志页 | `acceptance_178::a_cleaned_request_notification_returns_to_logs_without_an_unrelated_drawer` | 真实 Windows 通知外观和通知中心点击 |
| 普通设置迁移 → 保存 → 登录资料排除 | `acceptance_178::ordinary_config_migration_keeps_preferences_and_omits_login_material` | 文件选择器、真实迁移包、真实用户资料 |
| 账号、换号、退出和在途保护 | 现有 `account`、`gateway::change`、`gateway::maintenance` 测试 | 真实 UM 登录、Duo 与真实流式请求 |
| 模型目录、测速、上下文探测与测试用量 | 现有 `models_page`、`models`、`overview_page`、`usage` 测试 | 真实模型调用与真实上游 |
| 日志实时流、暂停、复制、历史和登录轮次 | 现有 `logs_page`、`log_history`、`logs`、`login_rounds` 测试 | 真实日志延迟、IME 和跨窗口滚动 |
| 通知分类、同故障一次提醒和原轮次定位 | 现有 `settings_page`、`notify` 测试 | 真实 Windows 通知中心 |
| 主题、Mica、密度、窄窗、侧栏、底栏、动效和缩放 | 现有 `gpui_shell`、`settings_page`、`appearance` 测试 | 真实 Windows 主题、DPI、托盘、系统减少动画 |

## 6. Windows 与 GPUI 实测矩阵

以下项目当前全部为 `not-run`，不得在取得证据前标为通过。

| 组 | 必测项 | 记录字段 |
|---|---|---|
| 实例隔离 | 独立 `LOCALAPPDATA`、本轮 App PID、本轮假网关 PID、随机或 7998 回环端口 | 路径、PID、启动时间、监听地址 |
| 登录 | 首次跳过、账号密码、专用浏览器、记住密码、不记住密码、取消、超时 | 合成账号、页面、结果、截图编号 |
| 换号 | 成功、失败、取消、超时、原账号与原登录态保留 | 轮次、原/新身份、会话文件状态 |
| 退出 | 清除本实例登录资料、保留网关和历史、重启不自动登回 | 文件前后状态、网关状态、用量行数 |
| 在途保护 | 等待完成、立即中断、取消等待、关闭主窗、托盘退出 | 在途数、首段输出、最终 Token、进程存活 |
| 总览 | 三态、真实并发、排队、性能、用量、近期问题、恢复后提示消失 | 固定时钟、合成账本、截图编号 |
| 请求与日志 | 筛选、排序、详情、重试、关联日志、返回、复制、导出、清理后跳转 | 筛选快照、请求 ID、CSV、日志关键字 |
| 模型 | 排序、复制、单选、多选、快速/标准测速、取消、历史、测试用量 | 模型 ID、请求来源、结果、总量 |
| 设置 | 端口、并发、队列、三种超时、恢复、通知、保留、清理、迁移、启动项 | 旧/新值、失败原因、保存路径 |
| 外观与键盘 | 浅色、深色、跟随系统、Mica、纯色、两种密度、540×420、150% DPI、缩放、Tab/方向键、IME | 主题、尺寸、DPI、截图、按键序列 |
| 托盘 | 状态、复制地址、维护、继续登录、退出并停止网关、隐藏与恢复 | 托盘动作、窗口可见性、PID 前后状态 |

每条证据至少记录：

- worktree、分支、`git rev-parse --short HEAD` 和构建时间。
- App 可执行文件绝对路径、App PID、启动时间、隔离 `LOCALAPPDATA`。
- 假网关绝对路径、PID、监听地址和启动参数。
- 操作前的合成文件状态、操作步骤、用户可见结果、操作后文件/进程状态。
- 截图或测量文件绝对路径；没有截图时明确写“未截取”。
- 未执行或环境缺失项单列，不能写成通过。

## 7. 集成枝后续门禁

集成完成后由用户安排并在集成枝执行：

```text
bash scripts/check.sh --full
bash scripts/check-rust.sh
cd web && npm run check:cloud-console
python scripts/check_line_endings.py
```

Edge 回归按仓库规则使用：

```text
bash scripts/check-rust.sh --edge
```

这些门禁和 Windows 实测当前均未执行。

## 8. 未验证范围

- 未启动任何有界面程序。
- 未执行 Windows 截图、DPI、托盘、通知、IME 或真实键盘人工验收。
- 未读取真实账号、真实登录资料或真实注册表。
- 未访问、停止或修改 8000、8001、8002、8003。
- 未运行集成枝全量门禁、Rust 串行门禁、Edge 回归、Python 全量或前端门禁。
- 未 push、未创建 PR、未合并到集成枝。
