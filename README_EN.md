# UM2API

English | [简体中文](README.md)

UM2API gives UM users on Windows x64 a local model gateway and a native desktop console. Download the installer or portable package, sign in to UM, copy the model API URL, and call models from your own client. Regular use does not require running deployment scripts or installing Python, Node.js, or Rust development tools.

> **[Windows x64 release candidate v1.0.0-rc.2](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2)** · [Validation report in Chinese](docs/um2api-v1/rc2-validation.md)
>
> First sign-in requires Microsoft Edge and an active UM account.

[Download the installer](https://github.com/dacintliaoyuan/UM2API/releases/download/v1.0.0-rc.2/UM2API-Setup-x64.exe) · [Download the portable ZIP](https://github.com/dacintliaoyuan/UM2API/releases/download/v1.0.0-rc.2/UM2API-Windows-x64.zip) · [SHA-256 checksums](https://github.com/dacintliaoyuan/UM2API/releases/download/v1.0.0-rc.2/SHA256SUMS.txt)

[Quick Start](#quick-start) · [Screenshots](#screenshots) · [First Use](#first-use) · [Client Setup](#client-setup) · [UM Sign-in and Duo](#um-sign-in-and-duo) · [Tray and Exit](#tray-and-exit) · [Limits and Privacy](#limits-and-privacy) · [Troubleshooting](#troubleshooting) · [Development and Operations](#development-and-operations) · [Attribution and Licensing](#attribution-and-licensing)

## Quick Start

1. Choose a package on the [release page](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2) and compare its SHA-256 hash after downloading.
2. Use the installer wizard for the installed build. For the portable build, extract the entire archive to a writable folder, keep `portable.flag` and `data/` together, and run `UM2API.exe`.
3. You can choose **暂时跳过** on first launch. To call models, sign in to UM from **UM 账号** at the bottom of the sidebar.
4. In Overview, choose **复制模型 API 地址**, enter the URL ending in `/v1` as your client's Base URL, and use **接入配置** to copy a snippet and run the local connectivity test.
5. Closing the window may only hide the app to the tray. To exit completely and stop the gateway, choose **退出并停止网关** from the tray menu.

## Screenshots

The overview shows gateway status, usage and trends by model. These screenshots use sample data. Use the address and port shown in your own app.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img src="docs/images/overview.png" alt="UM2API overview showing live statistics, usage and seven-day trends by model" width="100%">
</picture>

<table>
  <tr>
    <th width="50%">Request diagnostics</th>
    <th width="50%">Appearance settings</th>
  </tr>
  <tr>
    <td>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/requests-dark.png">
        <img src="docs/images/requests.png" alt="Request diagnostics showing failures, time to first token and model details" width="100%">
      </picture>
    </td>
    <td>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/appearance-dark.png">
        <img src="docs/images/appearance.png" alt="Appearance settings with theme previews, accent colors and display scaling" width="100%">
      </picture>
    </td>
  </tr>
</table>

## First Use

### Download and Choose

- **Installer**: `UM2API-Setup-x64.exe` installs for the current user. The default directory is `%LOCALAPPDATA%\Programs\UM2API`; you can choose the install directory and shortcuts, and the installer does not start the app automatically. User data stays separately in `%LOCALAPPDATA%\UM2API` and is preserved on uninstall.
- **Portable**: `UM2API-Windows-x64.zip` contains `UM2API.exe`, `um-gateway.exe`, `portable.flag`, the readme, and third-party notices. Extract the entire `UM2API` folder to a writable location. Do not copy only the executable or omit `portable.flag` or `data/`.
- Choose one package. Only one desktop instance runs at a time. Before switching between packages, choose **退出并停止网关** from the tray and wait for the gateway to stop. Do not place the install directory inside the portable folder or its subfolders, and do not install into the user data directory.
- The installer and app have no Windows Authenticode signature. For manual downloads, run `Get-FileHash .\UM2API-Setup-x64.exe -Algorithm SHA256` in PowerShell and compare the hash with `SHA256SUMS.txt` on the same release page. Substitute the ZIP filename for the portable edition. Do not run a mismatched file.

### Launch and Interface

1. Run `UM2API.exe`. The desktop app starts and manages its own local loopback gateway; use the address shown in Overview. It does not take over local `8000/8001` or cloud `8002/8003`.
2. On first launch, you can choose **暂时跳过** to view Overview, Requests, Logs, Models, Settings, and Help first. Complete UM sign-in before calling models.
3. Overview shows gateway status, UM sign-in status, upstream status, usage analysis, and recent issues. The model API URL and access requirements are also shown in Overview.
4. The gateway uses real forwarding with no sample data. Model calls count toward your UM usage and depend on account permissions and upstream status.

## Client Setup

### Copy the URL and Verify Models

- In Overview, choose **复制模型 API 地址** to get the URL ending in `/v1`. Enter it as the Base URL in an OpenAI-compatible client, with only one `/v1`.
- **复制网关地址** gives the root URL without `/v1` for clients that append protocol paths themselves.
- Overview and console pages are not the model API. Do not enter them into a model client.
- Choose **接入配置** to copy snippets for general OpenAI-compatible clients, Claude Code, Codex / OpenAI SDK, and curl, and to run **一键本地连通自测**. Copying a snippet does not read or modify other clients' configuration.
- Follow the access requirements shown in Overview. A local loopback instance may not require an API key. If a key is required, use the instructions or snippets in Overview, and do not write keys to logs or commit them to the repository.

### Verify with `/v1/models` and Send a Test

The following PowerShell example assumes Overview says no API key is required. Paste the contents of **复制模型 API 地址** when prompted. If a key is required, add `Authorization: Bearer <你的调用密钥>` to the request, or use a snippet from **接入配置** directly.

```powershell
$baseUrl = (Read-Host 'Paste the model API URL ending in /v1').Trim().TrimEnd('/')
(Invoke-RestMethod -Uri "$baseUrl/models").data.id
```

The returned model IDs identify what the gateway can currently list. Actual availability still depends on account permissions and upstream status. Copy an exact ID and send a test request:

```powershell
$body = @{
    model = (Read-Host 'Model ID').Trim()
    messages = @(@{ role = 'user'; content = 'Reply with OK.' })
    max_tokens = 16
} | ConvertTo-Json -Depth 4

Invoke-RestMethod -Uri "$baseUrl/chat/completions" `
    -Method Post -ContentType 'application/json' -Body $body
```

After changing the gateway port, copy the updated URL from Overview. Do not guess the port or hard-code a fixed port in your client.

## UM Sign-in and Duo

- Open **UM 账号** at the bottom of the sidebar. You can skip sign-in on first launch; calling models requires a usable UM sign-in state.
- UM sign-in uses Microsoft Edge installed on the PC. If Edge is not found, the sign-in browser cannot open.
- When you sign in with account and password, the same desktop instance starts a minimized Edge window in the background and submits automatically once after confirming a trusted UMPASS form can be uniquely identified. After submission, it only observes late prompts and does not submit again.
- Edge is brought to the foreground only when Duo confirmation or manual takeover is needed. Waiting for Duo is not a failure: approve the push on your phone as prompted, and the same round continues automatically. For manual takeover, follow the prompt in the same sign-in round and do not click sign-in again.
- Choose **使用浏览器登录** to fill in and complete sign-in directly in Edge. This is the manual browser sign-in entry and does not use background automatic submission. Account/password sign-in and browser sign-in share the attempt limit and retry time; when the limit is reached, wait as prompted before trying again.
- **记住账号和密码** is your choice. After successful verification on Windows, the saved account and password are protected with DPAPI for the current Windows user. You will be prompted to sign in again after switching Windows users or PCs, or if the credential becomes unreadable. If unchecked, no password is saved, and a valid sign-in session can still be reused.
- When the password is explicitly rejected, automatic resubmission stops. Follow the Overview or sidebar prompt to update the account and password or continue manual handling.

## Tray and Exit

- Closing the main window usually hides the app to the system tray, and the gateway keeps running. The icon may appear in the notification area or in the hidden icons menu opened from the up arrow.
- Left-click the tray icon to restore the window; right-click to open the menu. To exit completely and stop this instance's gateway, choose **退出并停止网关**.
- If requests are in flight, the app waits for them to finish by default and pauses new requests meanwhile. You can choose **取消** or **立即中断**. A wait timeout or cancellation resumes accepting requests without stopping the gateway; **立即中断** truncates answers that are still generating.
- If the tray is unavailable, closing the main window keeps the window open and explains why. If the app is already hidden and the icon disappears, it tries to restore the icon; if that fails, it minimizes the window to the taskbar while the gateway keeps running.
- The app does not register autostart automatically. To start with Windows, enable **随 Windows 登录自启** manually in **设置 → 常规**.

## Limits and Privacy

### Current Limits

- For local use on Windows x64. Each desktop instance manages one UM account; it is not a multi-account pool or a sharing gateway. The desktop instance binds only to a local loopback address and does not take over local `8000/8001` or cloud `8002/8003`.
- It runs a real gateway with no sample data. Model calls count toward your UM usage and depend on account permissions and upstream status.
- This is a release candidate. Back up your data before upgrading. Remove account details, keys, and local paths before sharing feedback.
- Old Chat2API data is not scanned, migrated, or deleted. Keep the old directory and avoid mixing the two installations.

### Checking for and installing updates

1. Open **Settings → About** and choose **Check for updates**. A fresh RC installation uses **Preview**, which includes prereleases and stable versions. **Stable** receives stable versions only. Updates come from [UM2API on GitHub Releases](https://github.com/dacintliaoyuan/UM2API/releases).
2. Automatic checks run at most once a day and only notify you. Read the notes before choosing **Download update**. **Remind me later** pauses reminders for that version for 24 hours. You can still check manually.
3. The app verifies the Ed25519 signature on the manifest with its built-in public key, then checks the size and SHA-256 hash of the installer or portable ZIP. Deferring a downloaded update removes the downloaded file.
4. After you confirm installation, the gateway pauses new requests and waits for active ones to finish. You can cancel during this wait. If the new process fails its startup check, the app tries to restore the previous version. If it cannot verify the files, keep the original folder and backups and download a fresh package from Releases.

The app uses `UM2API-update.json` and its signature `UM2API-update.json.sig` for in-app updates. You do not need to install these files.

### Data Locations and Privacy

- The installer places the app in `%LOCALAPPDATA%\Programs\UM2API` by default and keeps the user data root in `%LOCALAPPDATA%\UM2API`. Uninstalling preserves user data. The portable package keeps data in `data/` beside the app when a regular `portable.flag` file is present in the same directory.
- The data root stores settings, credentials (if remembered), the control token, login token, Edge sign-in profile, login history, usage ledger, runtime logs, and optional temporary content. `logs/` stores desktop supervision logs. Temporary content is off by default and can be retained or deleted in **设置 → 数据与隐私**.
- When moving or backing up the portable package, keep `portable.flag` and `data/` together. Do not send a used portable folder, data root, logs, or credentials to anyone else.
- Logs, ledgers, tokens, browser profiles, and local data may contain private information. Do not commit, upload, or share them publicly. The desktop instance is for local use only; do not expose its loopback gateway directly to the public internet. Confirm UM account, upstream terms, and data boundaries before sharing or offering it as a service.

## Troubleshooting

| Symptom | Check first | What to do |
| --- | --- | --- |
| Missing installer or checksums | Check the release tag `v1.0.0-rc.2` | Expand **Assets** and look for the installer or portable ZIP and `SHA256SUMS.txt`. The **Source code** archives contain the project files and cannot be used as installers. |
| A client cannot connect | Gateway status, model API URL, and port in Overview | Confirm the gateway is running, then copy the URL from Overview again. Update the client after changing the port. |
| HTTP `401` or `403` | Access requirements and UM sign-in state in Overview | Configure the API key if required, then check or restore UM sign-in. |
| Model not found or invalid parameters | Whether the model ID came from the current catalog | Read `/v1/models` again and copy an exact ID. Check account permissions and upstream status. |
| Sign-in stops at Duo or asks for manual action | The prompt and the Edge window | Approve Duo on your phone without starting another sign-in. For manual action, use **继续登录** or **使用浏览器登录** in Edge. |
| Saved credentials are unavailable | Whether you switched Windows users or PCs, or the credential is damaged | Enter and save the account and password again under the current Windows user. Clear the old credential if needed. |
| The app keeps running after closing the window | Whether the tray icon is in the notification area or hidden icons | Right-click the tray icon and choose **退出并停止网关**. If the tray is unavailable or the icon is lost, follow the prompt to restore the window. |
| Data remains after uninstalling | The installer preserves user data | Exit from the tray first, then back up or delete `%LOCALAPPDATA%\UM2API` yourself. |
| Old Chat2API data is missing | Whether you expected automatic migration | It is not migrated. Keep the old directory and do not mix the two installations. |
| Update check failed | Message in Settings → About | Check connectivity to GitHub. If rate limited, try again later. If signature or file verification fails, stop installation and download a fresh package from Releases. |
| The installed and portable builds cannot run together | Single-instance limit | Exit from the tray and wait for the gateway to stop before switching packages. |

## Development and Operations

Regular users do not need this section. The desktop app, the existing local source route, and the cloud route are independent; source development and acceptance do not replace final candidate acceptance.

### Desktop Development

- For builds, tests, isolated data, and native window acceptance, see [desktop/README.md](desktop/README.md) and [desktop build, preview, and safe restart](docs/agents/desktop-preview.md).
- The desktop crate is `desktop/` with binary `um-desktop`, outside the `rust/` workspace. In Windows release packages, the app is `UM2API.exe` and the gateway is `um-gateway.exe`. The desktop crate declares Rust `1.95` and needs the Windows build tools.
- Build the matching development gateway and desktop app from the repository root:

```powershell
cargo build --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
cargo build --locked -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop
$env:UM_DESKTOP_GATEWAY_BIN = (Resolve-Path 'rust/target/debug/um-gateway-candidate.exe').Path
.\desktop\target\debug\um-desktop.exe
```

The desktop app manages its own loopback instance and does not take over local `8000/8001` or cloud `8002/8003`. A development build reads local configuration; use the scripts in [desktop/README.md](desktop/README.md) for isolated drills.

### Existing Local and Cloud Routes

- Local `8000/8001` source deployment, verification, and recovery: [local gateway operations](docs/agents/local-gateway.md), [local UM flows](docs/local-um-flows.md).
- Cloud `8002/8003` console and sharing API: [um-cloud-deploy/README.md](um-cloud-deploy/README.md), [SHARING.md](SHARING.md), [cloud onboarding](docs/agents/cloud-onboarding.md). The old Windows local sharing chain is retired.
- Architecture, product, and design boundaries: [GLOSSARY.md](GLOSSARY.md), [PRODUCT.md](PRODUCT.md), [DESIGN.md](DESIGN.md), [ADR 0016](docs/adr/0016-retire-local-web-console.md), [ADR 0018](docs/adr/0018-desktop-gpui-kit-and-six-page-architecture.md), [ADR 0019](docs/adr/0019-desktop-um-account-change-and-sign-out.md), [ADR 0020](docs/adr/0020-desktop-temporary-content-capture.md), [ADR 0021](docs/adr/0021-desktop-gateway-maintenance.md).
- Plan, progress, and release notes: [UM2API v1.0.0 plan](docs/um2api-v1/README.md), [decisions](docs/um2api-v1/decisions.md), [progress](docs/um2api-v1/progress.md), [RC.2 release notes](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2).

### Repository and Verification

- `desktop/` is the standalone desktop app; `rust/` holds the production gateway and console; `web/` is the TypeScript/Vite frontend; `scripts/` and `lib/` hold deployment, launch, verification, and check scripts; `share/` and `um-cloud-deploy/` hold the cloud sharing chain and Linux deployment tools; `docs/`, `tests/`, and `assets/` hold documentation, regression tests, and icon source files.
- Documentation and line-ending checks from the repository root: `python scripts/check_line_endings.py`, `python scripts/check_docs_references.py`, `git -c core.whitespace=cr-at-eol diff --check`.
- The full gate entry is `scripts/check.sh`; for a first setup, run `bash scripts/install-hooks.sh`. For the desktop test entry and targeted frontend, Python, and Rust checks, see [desktop/README.md](desktop/README.md), [web/README.md](web/README.md), and [scripts/check.sh](scripts/check.sh). Real UM sign-in, clean Windows testing, and formal releases still require separate acceptance.

## Attribution and Licensing

The current desktop app uses GPUI Kit (`longbridge/gpui-kit`) and the Lucide icons supplied with the crate. Thanks also to the GPUI Kit, Lucide, MiSans, and JetBrains Mono projects and their contributors.

Third-party code, fonts and icons retain their licenses and notices in their respective directories.

- [web/LICENSE](web/LICENSE)
- [Third-party components and attribution](THIRD_PARTY_NOTICES.md)
- [Font and third-party notices](web/public/fonts/NOTICE.txt), [MiSans license](web/public/fonts/MiSans-license.pdf), [JetBrains Mono license](web/public/fonts/jetbrains-mono/OFL.txt)
- [rolling-number license text](web/public/licenses/rolling-number.txt)
- [console icon source notes](assets/console-icon-source/README.md), [cloud icon source notes](assets/cloud-console-icon-source/README.md)
- [desktop icon provenance and license notes](desktop/README.md#图标)

### Third-Party and License Scope

- The root [LICENSE](LICENSE) is the standard MIT text with `Copyright (c) 2026 UM2API contributors`. It covers only parts owned by the project that the project is entitled to license under MIT. It does not cover or change historical `chat2api` attribution, the existing copyright notice in [web/LICENSE](web/LICENSE), or any third-party code, fonts, icons, or license texts.
- Third-party Rust crates, GPUI Kit, Lucide, MiSans, JetBrains Mono, rolling-number, historical sources, and materials whose ownership is not yet confirmed remain under their original directories, [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), and the notices actually shipped in release packages. Do not read the root MIT license as a unified license for the whole repository or all assets.
- Both packages include `ThirdParty.zip` with the project license, third-party notices, license texts, and `manifest.json`. See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and the bundled texts for individual terms.
