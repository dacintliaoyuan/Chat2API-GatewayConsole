# um-desktop

UM2API 桌面端的独立 GPUI Kit crate（二进制 `um-desktop`；Windows 发行包中为 `UM2API.exe`），不在 `rust/` workspace 内，也不由 8000/8001 启动器拉起。桌面程序管理自己的回环实例（默认 `7999`，测试实例 `7998`），不接管本机 `8000/8001` 或云端 `8002/8003`。

## 构建与测试

从仓库根运行。测试入口先检查剪贴板隔离，再用独立目录编译，避免 Windows 上运行中的应用锁住测试产物。

```bash
CARGO_INCREMENTAL=0 cargo build --locked -j 2 --manifest-path desktop/Cargo.toml
bash scripts/check-desktop.sh --no-fail-fast
```

开发运行需要同版本网关；可在仓库根设置 `UM_DESKTOP_GATEWAY_BIN` 指向网关可执行文件。发行包内使用同目录的 `um-gateway.exe`。开发构建会读取本机数据根，隔离演练请使用验收脚本。

窗口级测试在 `desktop/tests/gpui_shell.rs`，用 `#[gpui_kit::test]` 的 headless 窗口检查六页导航、侧栏收起、540×420 + 150% 缩放、主题切换、关闭收起托盘与首启「尚未登录」。

编辑后跑 `python scripts/check_line_endings.py`，保持文件原有 LF；只格式化本票改动的文件，不跑全仓 `cargo fmt --all`。桌面 UI 规则与测试隔离见 `CODING_STANDARDS.md` §桌面 UI、§桌面测试。

## 外观

- Windows 标题栏把拖动区与窗口按钮分开。原生关闭和普通点击 × 都会先遮住密码、检查托盘入口。
- 启动时请求 Mica（`WindowBackgroundAppearance::MicaBackdrop`）；Windows 11 旧版本或失败时由 GPUI 自动保持纯色。设置「降低透明」后切到 `Opaque`。
- 主题默认跟随系统浅/深色；`app/theme.rs` 的 `window_background(reduced)` 是纯函数，测试直接断言 Mica/Opaque。
- 侧栏展开时宽 180px，收起时宽 56px。窗口窄于 800px 时自动收起，放宽后恢复手动选择。
- 点击 × 后，在任务栏时钟附近或上箭头展开的隐藏图标中找程序图标。左键恢复原窗口，右键打开菜单。网关或登录异常时图标右下角带有琥珀色角标。
- 若托盘不可用，关闭时保留窗口。已收起后图标丢失，应用会尝试恢复图标。无法恢复时原窗口会最小化到任务栏，网关继续运行。
- 要完全退出，请在托盘菜单选择「退出并停止网关」。有在途请求时默认等待完成，也可点「取消」或选择「立即中断」；等待超时或取消会恢复接收请求，立即中断会截断正在生成的回答。

## 账号和数据

- 首次启动可以跳过登录，稍后从侧栏底部登录一个 UM 账号。跳过登录时仍能查看本地记录和设置，调用模型需要可用的登录状态。
- 输入账号密码登录时，同一桌面实例在后台启动最小化的 Edge，在可信 UMPASS 页面确认表单可唯一识别后自动提交一次；提交后只观察迟到的提示，不重复提交。只有需要确认 Duo 或需要人工接管时，才把 Edge 带到前台；手动选择「使用浏览器登录」时由用户在 Edge 中直接操作。两个入口共用尝试上限与重试时间。
- 点击密码框右侧的眼睛可查看或隐藏密码。切换窗口、提交、关闭弹窗或收起应用都会重新遮挡。主动取消会清空本轮输入。Windows 上勾选「记住账号和密码」并验证成功后，保存的账号和密码由 Windows 当前用户 DPAPI 保护；凭据不可用时提示重新登录。非 Windows 平台不提供 DPAPI 保护。
- 从侧栏底部打开 UM 账号菜单。更换账号时先隔离核验，退出登录只清除当前实例的登录信息，保留用量与历史记录。
- 安装版程序默认位于 `%LOCALAPPDATA%\Programs\UM2API`，数据根为 `%LOCALAPPDATA%\UM2API`；程序同目录存在普通文件 `portable.flag` 时，便携版使用程序同目录的 `data/`。安装目录不能选在便携版目录或其子目录，也不能安装到用户数据目录；切换安装版和便携版前先从托盘退出并等待网关停止。应用不会扫描、迁移或删除旧 Chat2API 数据。
- 应用不会自动注册开机自启；需要时可在「设置 → 常规」手动开启「随 Windows 登录自启」。
- 在「设置 → 数据与隐私」管理日志保留和临时正文。正文默认关闭，开启后全局显示剩余时间。停止记录后，已保存的内容可在请求详情中单独确认删除。
- 在「设置 → 高级」导出或预览普通设置。仅在确认后应用差异，导出的文件不含登录资料和临时正文。

## 实机验收

从仓库根在独立 PowerShell 7 会话中运行。先确保 7997、7998 和 7999 可供测试使用。以下各组串行执行，使用隔离数据根、合成账号和回环上游。

```powershell
$target = Join-Path $PWD 'tmp/desktop-178/cargo'
pwsh -NoProfile -File scripts/check-desktop-178-acceptance.ps1 -Mode Full -CargoTargetDir $target
if ($LASTEXITCODE) { throw '窗口或矩阵核对失败' }
cargo build --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate --target-dir $target
if ($LASTEXITCODE) { throw '隔离网关构建失败' }
$env:UM_DESKTOP_REAL_GATEWAY = Join-Path $target 'debug/um-gateway-candidate.exe'
pwsh -NoProfile -File scripts/check-desktop-178-acceptance.ps1 -Mode Gateway -CargoTargetDir $target
if ($LASTEXITCODE) { throw '独立网关验收失败' }
```

- `Headless` 快速检查跨页故事。`Full` 运行全部常规测试，按完整用例名核对 [41 条故事](acceptance/178-matrix.json)。Windows 还核对[平台专项](acceptance/platform-cases.json)。`Gateway` 单独运行默认忽略的真实二进制启停、接入和流式维护测试。
- 每轮在 `tmp/desktop-178` 写入对应模式的 `*-summary.json` 和测试日志。用 `-EvidenceRoot` 可以另选输出目录。检查每个测试程序的退出码、完整性和 `unmet`，缺项会列出用例名和相关故事。实际 Edge 另用 `bash scripts/check-rust.sh --edge` 验证。
- 对通知区、标题栏和任务栏还原的验证需要[交互式 Windows 桌面](../docs/agents/desktop-preview.md#原生窗口与托盘)。普通构建与模拟故障副本各自留证。

[五项复盘改进](../docs/acceptance/desktop-201-guardrails.md)记录剪贴板隔离、持续回归、矩阵、分工与导航的核对结果。

[图标与托盘验收](../docs/acceptance/desktop-icons-tray-windows.md)记录六页工具栏、登录和后台驻留的 20 项复核结果。[#178 验收记录](../docs/acceptance/178-windows.md)列出 41 条故事的自动化入口、原生窗口实测和未覆盖项。

[上轮 Windows 验收](../docs/acceptance/168-windows.md)保留 2026-12-11 的冷启动、托盘驻留及实时日志延迟测量结果。该记录对应当时版本。

自动化和隔离夹具不替代真实 UM、Duo、干净 Windows 环境与最终发行包验收。

## 图标

工具栏图标来自 GPUI Kit 内置的 Lucide 资产（ISC），许可证随 `gpui-kit-assets` crate 提供。窗口和托盘共用应用图标资源。

## 更新与发布

Windows x64 [RC.2 预发行版](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2) 提供安装版和便携版。详见[验收记录](../docs/um2api-v1/rc2-validation.md)和[构建说明](../packaging/windows/README.md)。

1. 在「设置 → 关于」查看版本，点击「检查更新」。首次安装候选版默认选中「预览版」，可同时接收候选版和正式版。「稳定版」只接收正式版。更新来自 [UM2API 的 GitHub Releases](https://github.com/dacintliaoyuan/UM2API/releases)。
2. 开启「自动检查更新」后，每天最多自动检查一次。自动检查只会提醒。可先阅读版本说明再点「下载更新」，也可以点「稍后提醒」，24 小时内不会再自动提醒这个版本，仍可手动检查。
3. 应用先用内置公钥验证更新清单的 Ed25519 签名，再核对下载文件的大小和 SHA-256。安装版和便携版各自下载对应文件。选择「移除并稍后提醒」会同时清理已下载的更新包。
4. 点击「确认安装并重启」后，网关暂停接收新请求，等待在途请求结束。等待时可取消安装。新版未能确认启动时，应用会尝试恢复原版本。如果无法确认文件完整性，请保留原目录和备份，从发行页重新下载。

更新清单 `UM2API-update.json` 和签名 `UM2API-update.json.sig` 供应用内更新使用，无需手动安装。应用内更新要求正确的发行包布局，源码调试程序不提供安装功能。Windows 程序没有 Authenticode 签名。
