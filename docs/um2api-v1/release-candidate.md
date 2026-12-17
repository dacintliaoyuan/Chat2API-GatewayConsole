# UM2API v1.0.0-rc.1 候选说明

[简体中文](#简体中文) · [English](#english)

本文件提供面向用户、可直接复用的中英候选发行说明。目标发行页为 [GitHub Releases v1.0.0-rc.1](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.1)。本文件不表示附件已上传、已签名或已完成验收；发布状态以实际发行页和验收记录为准。

## 简体中文

### UM2API v1.0.0-rc.1（Windows x64 候选版）

UM2API 为 Windows x64 上的 UM 用户提供本机模型网关和原生桌面控制台。下载安装版或便携版后，登录 UM、复制模型 API 地址，即可在自己的客户端调用模型；普通使用不需要部署本机 `8000/8001` 或云端 `8002/8003`，也不需要安装 Python、Node.js 或 Rust 开发工具。

#### 下载与安装

- 目标发行页：https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.1
- 安装版：`UM2API-Setup-x64.exe`，按当前用户安装，默认目录为 `%LOCALAPPDATA%\Programs\UM2API`；用户数据保存在 `%LOCALAPPDATA%\UM2API`，卸载时保留。
- 便携版：`UM2API-Windows-x64.zip`，完整解压到可写目录后运行 `UM2API.exe`，保留 `portable.flag` 与同级 `data/`。
- 两种版本二选一；同一时间只运行一个桌面实例。切换前先从托盘选择「退出并停止网关」并等待网关停止。
- 下载前请核对发行页公布的附件、SHA-256 与签名状态。本说明不表示相关附件已上传或已签名；未在发行页实际提供的附件或摘要不应视为可用。

#### 首次使用与客户端接入

- 首次启动可点「暂时跳过」，稍后从侧栏底部「UM 账号」登录 UM；调用模型需要可用的登录状态。
- 总览的「复制模型 API 地址」以 `/v1` 结尾，填入 OpenAI 兼容客户端的 Base URL；「复制网关地址」是不带 `/v1` 的根地址。总览和控制台页面不是模型 API。
- 点「接入配置」可复制通用 OpenAI 兼容、Claude Code、Codex / OpenAI SDK 与 curl 片段，并运行「一键本地连通自测」。复制片段不会读取或修改其他客户端配置。
- 按总览显示填写访问要求，用 `/v1/models` 核对模型 ID；实际可用性取决于账号权限和上游状态。真实调用会计入 UM 用量。

#### UM 登录与 Duo

- UM 登录使用本机已安装的 Microsoft Edge；未找到 Edge 时无法打开登录浏览器。
- 输入账号密码登录时，同一桌面实例在后台启动最小化的 Edge，在可信 UMPASS 页面确认表单可唯一识别后自动提交一次；提交后只观察迟到的提示，不重复提交。
- 只有需要确认 Duo 或需要人工接管时，才把 Edge 带到前台。Duo 等待不是失败，请在手机上批准，确认后自动继续；需要人工时，按界面提示在同一登录轮中完成。
- 手动选择「使用浏览器登录」时，由你在 Edge 中直接填写和操作；这是手动浏览器登录入口，不走后台自动提交。
- 账号密码登录与浏览器登录共用尝试上限和重试时间；达到上限后按提示等待再试。密码被明确拒绝时不要反复重试。
- 「记住账号和密码」由用户选择。Windows 上验证成功后使用当前用户 DPAPI 保护保存；更换 Windows 用户、换电脑或凭据损坏时会提示重新登录。不勾选时不保存密码，仍可复用有效登录态。

#### 托盘、数据与隐私

- 关闭主窗口通常会隐藏到系统托盘，网关继续运行；要完全退出并停止网关，请从托盘菜单选择「退出并停止网关」。有在途请求时默认等待完成，也可点「取消」或选择「立即中断」；等待超时或取消会恢复接收请求。
- 安装版数据根为 `%LOCALAPPDATA%\UM2API`；便携版使用程序旁的 `data/`。数据根可能包含设置、凭据（若记住）、令牌、Edge 登录资料、日志、用量账本、登录历史和可选临时正文；临时正文默认关闭。
- 日志、账本、令牌、浏览器资料和本机数据可能包含隐私信息。不要提交、上传、公开分享或把已使用的便携目录发给他人。桌面实例只监听本机回环地址。
- 旧 Chat2API 数据不会被扫描、迁移或删除。应用不会自动注册开机自启；可在「设置 → 常规」手动开启「随 Windows 登录自启」。

#### 更新与签名边界

- 应用内更新属于独立集成范围；本候选说明不承诺当前包已经具备检查、下载、校验或安装更新的能力，具体以最终软件界面和 Release 说明为准。
- 目标边界：更新只来自 `dacintliaoyuan/UM2API` 的 GitHub Releases；Stable 默认接收正式版，Preview 默认接收预发布和正式版，默认频道随初装版本确定且可切换；目标支持自动与手动检查、更新说明、下载、校验、确认安装、在途请求保护和失败后保留旧版可用。
- 若本次候选附带更新清单，目标文件为 `UM2API-update.json` 与 `UM2API-update.json.sig`，使用独立 Ed25519 签名与 SHA-256 校验，版本为 `1.0.0-rc.1`、tag 为 `v1.0.0-rc.1` 且为预发行。该签名只用于 UM2API 更新清单，不是 Windows Authenticode 代码签名，二者不能互相替代。
- Windows Authenticode 是对安装包或可执行文件的 Windows 代码签名，是否使用及结果以实际文件和发行页为准；不能用更新清单签名推断 Windows Authenticode 已完成，也不能反过来替代更新校验。

#### 已知限制与核对

- 发布前请按实际记录核对：干净 Windows x64 的安装、便携、升级、卸载与设置保留，真实 UM 账号登录与 Duo，真实客户端调用，在途请求保护与失败恢复，以及 Windows Authenticode 状态。
- 严格第三方许可核查可能仍有缺口；随包声明与许可原文以 `THIRD_PARTY_NOTICES.md`、`ThirdParty.zip` 和最终打包清单为准。在严格核查完成前，不应把候选版描述为已完成许可审核的正式版。
- 公开附件、说明和截图不应包含个人路径、邮箱、真实账号、凭据或密钥。本候选说明不表示候选版已通过上述验收、已上传或已签名。

## English

### UM2API v1.0.0-rc.1 (Windows x64 Release Candidate)

UM2API gives UM users on Windows x64 a local model gateway and a native desktop console. Download the installer or portable package, sign in to UM, copy the model API URL, and call models from your own client. Regular use does not require deploying local `8000/8001` or cloud `8002/8003`, or installing Python, Node.js, or Rust development tools.

#### Download and Installation

- Target release page: https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.1
- Installer: `UM2API-Setup-x64.exe` installs for the current user. The default directory is `%LOCALAPPDATA%\Programs\UM2API`; user data stays in `%LOCALAPPDATA%\UM2API` and is preserved on uninstall.
- Portable: `UM2API-Windows-x64.zip` runs from a fully extracted writable folder with `UM2API.exe`, keeping `portable.flag` and `data/` in the same folder.
- Choose one package. Only one desktop instance runs at a time. Before switching, choose **退出并停止网关** from the tray and wait for the gateway to stop.
- Before downloading, verify the assets, SHA-256 values, and signing status published on the release page. This note does not claim that assets have been uploaded or signed; assets or checksums not actually provided on the release page should not be treated as available.

#### First Use and Client Setup

- You can choose **暂时跳过** on first launch, then sign in to UM from **UM 账号** at the bottom of the sidebar. Calling models requires a usable sign-in state.
- **复制模型 API 地址** in Overview ends in `/v1` and goes into an OpenAI-compatible client's Base URL. **复制网关地址** gives the root URL without `/v1`. Overview and console pages are not the model API.
- **接入配置** copies snippets for general OpenAI-compatible clients, Claude Code, Codex / OpenAI SDK, and curl, and runs **一键本地连通自测**. Copying a snippet does not read or modify other clients' configuration.
- Follow the access requirements shown in Overview and use `/v1/models` to verify model IDs. Actual availability depends on account permissions and upstream status. Real calls count toward your UM usage.

#### UM Sign-in and Duo

- UM sign-in uses Microsoft Edge installed on the PC. If Edge is not found, the sign-in browser cannot open.
- When you sign in with account and password, the same desktop instance starts a minimized Edge window in the background and submits automatically once after confirming a trusted UMPASS form can be uniquely identified. After submission, it only observes late prompts and does not submit again.
- Edge is brought to the foreground only when Duo confirmation or manual takeover is needed. Waiting for Duo is not a failure: approve the push on your phone, and the same round continues automatically. For manual takeover, follow the prompt in the same sign-in round.
- Choose **使用浏览器登录** to fill in and complete sign-in directly in Edge. This is the manual browser sign-in entry and does not use background automatic submission.
- Account/password sign-in and browser sign-in share the attempt limit and retry time. When the limit is reached, wait as prompted before trying again. When the password is explicitly rejected, do not retry repeatedly.
- **记住账号和密码** is your choice. After successful verification on Windows, the saved account and password are protected with DPAPI for the current Windows user. You will be prompted to sign in again after switching Windows users or PCs, or if the credential becomes unreadable. If unchecked, no password is saved, and a valid sign-in session can still be reused.

#### Tray, Data, and Privacy

- Closing the main window usually hides the app to the system tray while the gateway keeps running. To exit completely and stop the gateway, choose **退出并停止网关** from the tray menu. If requests are in flight, the app waits for them by default; you can choose **取消** or **立即中断**. A wait timeout or cancellation resumes accepting requests.
- The installer's user data root is `%LOCALAPPDATA%\UM2API`; the portable package uses `data/` beside the app. The data root may contain settings, credentials (if remembered), tokens, the Edge sign-in profile, logs, usage ledger, login history, and optional temporary content. Temporary content is off by default.
- Logs, ledgers, tokens, browser profiles, and local data may contain private information. Do not commit, upload, or share them publicly, and do not send a used portable folder to anyone else. The desktop instance binds only to a local loopback address.
- Old Chat2API data is not scanned, migrated, or deleted. The app does not register autostart automatically. To start with Windows, enable **随 Windows 登录自启** manually in **设置 → 常规**.

#### Update and Signing Boundaries

- In-app updates are a separate integration scope. These candidate notes do not promise that this package can currently check, download, verify, or install updates. The actual capability is governed by the final app interface and release notes.
- Target boundaries: updates come only from `dacintliaoyuan/UM2API` GitHub Releases. Stable receives stable releases by default; Preview receives prereleases and stable releases by default. The initial package determines the default channel, and the user can switch channels. The target includes automatic and manual checks, release notes, downloads, verification, confirmed installation, protection for in-flight requests, and a usable previous version after a failed update.
- If this candidate includes an update manifest, the target files are `UM2API-update.json` and `UM2API-update.json.sig`, using independent Ed25519 signatures and SHA-256 verification, with version `1.0.0-rc.1`, tag `v1.0.0-rc.1`, and prerelease status. That signature applies only to the UM2API update manifest and is not Windows Authenticode code signing; neither replaces the other.
- Windows Authenticode is code signing for installers or executables on Windows. Whether it is used and its result are governed by the actual files and release page. Do not use update manifest signing to infer that Windows Authenticode is complete, or the reverse to replace update verification.

#### Known Limits and Checks

- Before release, verify against actual records: installation, portable use, upgrade, uninstall, and settings preservation on clean Windows x64; real UM account sign-in and Duo; real client calls; in-flight request protection and failure recovery; and Windows Authenticode status.
- The strict third-party license audit may still have gaps. Bundled notices and license texts are governed by `THIRD_PARTY_NOTICES.md`, `ThirdParty.zip`, and the final packaging inventory. Until the strict audit is complete, do not describe the candidate as a stable release that has completed license review.
- Public assets, notes, and screenshots must not contain personal paths, email addresses, real accounts, credentials, or keys. These candidate notes do not claim that the candidate has passed the checks above, has been uploaded, or has been signed.
