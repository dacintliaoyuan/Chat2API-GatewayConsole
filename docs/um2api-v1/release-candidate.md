# UM2API v1.0.0-rc.1 候选说明

[简体中文](#简体中文) · [English](#english)

[GitHub Releases · v1.0.0-rc.1](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.1)

## 简体中文

### UM2API v1.0.0-rc.1（Windows x64 候选版）

UM2API 为 Windows x64 上的 UM 用户提供本机模型网关和原生桌面控制台。下载安装版或便携版后，登录 UM、复制模型 API 地址，即可在自己的客户端调用模型；普通使用不需要部署本机 `8000/8001` 或云端 `8002/8003`，也不需要安装 Python、Node.js 或 Rust 开发工具。

#### 下载与安装

- [获取 Windows x64 候选版](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.1)
- 安装版：`UM2API-Setup-x64.exe`，按当前用户安装，默认目录为 `%LOCALAPPDATA%\Programs\UM2API`；用户数据保存在 `%LOCALAPPDATA%\UM2API`，卸载时保留。
- 便携版：`UM2API-Windows-x64.zip`，完整解压到可写目录后运行 `UM2API.exe`，保留 `portable.flag` 与同级 `data/`。
- 两种版本二选一；同一时间只运行一个桌面实例。切换前先从托盘选择「退出并停止网关」并等待网关停止。
- 安装程序和应用没有 Windows Authenticode 代码签名。手动下载后，在 PowerShell 中运行 `Get-FileHash .\UM2API-Setup-x64.exe -Algorithm SHA256`，将结果与同一发行页的 `SHA256SUMS.txt` 对照。使用便携版时换成 ZIP 文件名。摘要不符时请勿运行。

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

#### 检查和安装更新

1. 在「设置 → 关于」查看版本，点击「检查更新」。首次安装候选版默认选中「预览版」，可同时接收候选版和正式版。「稳定版」只接收正式版。更新来自 [UM2API 的 GitHub Releases](https://github.com/dacintliaoyuan/UM2API/releases)。
2. 开启「自动检查更新」后，每天最多自动检查一次。自动检查只会提醒。可先阅读版本说明再点「下载更新」，也可以点「稍后提醒」，24 小时内不会再自动提醒这个版本，仍可手动检查。
3. 应用先用内置公钥验证更新清单的 Ed25519 签名，再核对下载文件的大小和 SHA-256。安装版和便携版各自下载对应文件。选择「移除并稍后提醒」会同时清理已下载的更新包。
4. 点击「确认安装并重启」后，网关暂停接收新请求，等待在途请求结束。等待时可取消安装。新版未能确认启动时，应用会尝试恢复原版本。如果无法确认文件完整性，请保留原目录和备份，从发行页重新下载。

更新清单 `UM2API-update.json` 和签名 `UM2API-update.json.sig` 供应用内更新使用，无需手动安装。

#### 使用限制和许可

- 本候选版在同一台 Windows x64 电脑上隔离验证安装和便携成品。GitHub CI 检查源码与网关进程，未安装成品。正式版发布前另在一套干净的 Windows 上实测。
- 桌面端仅供本机使用。模型和 Duo 要求取决于 UM 账号及上游服务。升级前请备份数据。
- 安装目录和便携版文件夹内的 `ThirdParty.zip` 收录项目许可、第三方声明、许可原文与 `manifest.json`。各项材料适用的许可见 [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) 和随包原文。

## English

### UM2API v1.0.0-rc.1 (Windows x64 Release Candidate)

UM2API gives UM users on Windows x64 a local model gateway and a native desktop console. Download the installer or portable package, sign in to UM, copy the model API URL, and call models from your own client. Regular use does not require deploying local `8000/8001` or cloud `8002/8003`, or installing Python, Node.js, or Rust development tools.

#### Download and Installation

- [Get the Windows x64 release candidate](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.1)
- Installer: `UM2API-Setup-x64.exe` installs for the current user. The default directory is `%LOCALAPPDATA%\Programs\UM2API`; user data stays in `%LOCALAPPDATA%\UM2API` and is preserved on uninstall.
- Portable: `UM2API-Windows-x64.zip` runs from a fully extracted writable folder with `UM2API.exe`, keeping `portable.flag` and `data/` in the same folder.
- Choose one package. Only one desktop instance runs at a time. Before switching, choose **退出并停止网关** from the tray and wait for the gateway to stop.
- The installer and app have no Windows Authenticode signature. For manual downloads, run `Get-FileHash .\UM2API-Setup-x64.exe -Algorithm SHA256` in PowerShell and compare the hash with `SHA256SUMS.txt` on the same release page. Substitute the ZIP filename for the portable edition. Do not run a mismatched file.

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

#### Checking for and installing updates

1. Open **Settings → About** and choose **Check for updates**. A fresh RC installation uses **Preview**, which includes prereleases and stable versions. **Stable** receives stable versions only. Updates come from [UM2API on GitHub Releases](https://github.com/dacintliaoyuan/UM2API/releases).
2. Automatic checks run at most once a day and only notify you. Read the notes before choosing **Download update**. **Remind me later** pauses reminders for that version for 24 hours. You can still check manually.
3. The app verifies the Ed25519 signature on the manifest with its built-in public key, then checks the size and SHA-256 hash of the installer or portable ZIP. Deferring a downloaded update removes the downloaded file.
4. After you confirm installation, the gateway pauses new requests and waits for active ones to finish. You can cancel during this wait. If the new process fails its startup check, the app tries to restore the previous version. If it cannot verify the files, keep the original folder and backups and download a fresh package from Releases.

The app uses `UM2API-update.json` and its signature `UM2API-update.json.sig` for in-app updates. You do not need to install these files.

#### Limits and licenses

- The installer and portable package were tested in isolation on one Windows x64 machine. GitHub CI tests the code and gateway processes without installing these packages. A second, clean Windows machine is planned for package testing before the stable release.
- The desktop gateway is for local use. Model access and Duo requirements depend on your UM account and the upstream service. Back up your data before upgrading.
- Both packages include `ThirdParty.zip` with the project license, third-party notices, license texts, and `manifest.json`. See [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) and the bundled texts for individual terms.
