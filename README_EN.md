# UM2API

English | [简体中文](README.md)

UM2API lets UM users on Windows run a model gateway on their own computer. Point your favorite client’s Base URL at the local gateway and use the models through it. The gateway talks to UM and helps complete or recover UM sign-in when needed.

> **Windows x64 local preview 04** · We built and tested `1.0.0-preview.4` in an isolated local environment on 17 December 2026. This unsigned build is for private testing. It is unavailable on GitHub.

[First use](#first-use) · [Client setup](#client-setup) · [Limits and privacy](#limits-and-privacy) · [FAQ](#faq) · [Development and operations](#development-and-operations)

## Experience

### Available Now, Development Preview, and First-Release Target

| Status | What it is now | What you can do |
| --- | --- | --- |
| Local Preview 04 | Private, unsigned Windows x64 build | If you have the files, follow the [preview notes](docs/um2api-v1/preview-notes.en.md). |
| Source deployment | The existing local gateway and console (`8000/8001`) and the separate cloud route (`8002/8003`) | See “Development and Operations.” These routes do not depend on the desktop preview. |
| Formal release | Not published yet | This page does not provide a download URL. |

The Preview 04 files are `UM2API-Setup-x64.exe`, `UM2API-Windows-x64.zip`, and `SHA256SUMS.txt`. Choose either the installer or the portable package.

Preview 04 cannot check for, download, or install updates in the app.

### Read First

| To learn about | Read |
| --- | --- |
| Local Preview 04 status, files, and limits | [Local Preview 04 notes](docs/um2api-v1/preview-notes.en.md), [中文说明](docs/um2api-v1/preview-notes.md) |
| User decisions, the plan, progress, and first-run behavior | [Decisions](docs/um2api-v1/decisions.md), [UM2API v1.0.0 plan](docs/um2api-v1/README.md), [progress](docs/um2api-v1/progress.md), [first-run and exit study](docs/um2api-v1/runtime-study.md) |
| Retirement scope for the local web console | [Local web retirement scope](docs/um2api-v1/web-retirement.md) |
| Project conventions and development entry points | [AGENTS.md](AGENTS.md), [coding standards](CODING_STANDARDS.md) |
| Domain terms and product boundaries | [GLOSSARY.md](GLOSSARY.md), [PRODUCT.md](PRODUCT.md), [DESIGN.md](DESIGN.md) |
| Local gateway operations and UM flows | [Local gateway operations](docs/agents/local-gateway.md), [local UM flows](docs/local-um-flows.md) |
| Desktop build, preview, and safe restart | [desktop/README.md](desktop/README.md), [desktop build, preview, and safe restart](docs/agents/desktop-preview.md) |
| Cloud deployment, sharing, and onboarding | [um-cloud-deploy/README.md](um-cloud-deploy/README.md), [SHARING.md](SHARING.md), [cloud onboarding](docs/agents/cloud-onboarding.md) |
| Frontend and API contracts | [web/README.md](web/README.md), [docs/rust-contract.md](docs/rust-contract.md), [rust/README.md](rust/README.md) |

### Roles and Entry Points

| Role | Common entry point | Current status |
| --- | --- | --- |
| Desktop local preview | `UM2API-Setup-x64.exe` or `UM2API-Windows-x64.zip` | Preview 04 is a private local build; GitHub has no release yet |
| Local gateway and web console | `一键部署本机网关.bat`, `scripts/Open-GatewayConsole.ps1`, `invoke-gateway-service.ps1` | Existing source route; does not depend on the desktop preview |
| Desktop development preview | `um-desktop` in `desktop/` | For development and acceptance |
| Cloud console and sharing API | `um-cloud-deploy/` | Separate advanced route; not started by the local deployment |
| Formal release packages | `UM2API-Setup-x64.exe`, `UM2API-Windows-x64.zip` | Not published; no download URL |

## First Use

If you have the Preview 04 files, [verify their SHA-256 checksums](docs/um2api-v1/preview-notes.en.md) before opening them. The desktop app includes its own gateway.

### Desktop development preview

1. Choose the installer or the portable package. Each runs independently.
2. **Installer** — Run `UM2API-Setup-x64.exe`. By default, the app goes in `%LOCALAPPDATA%\Programs\UM2API`. User data stays in `%LOCALAPPDATA%\UM2API`, even after uninstalling.
3. **Portable** — Extract all of `UM2API-Windows-x64.zip` to a writable folder and run `UM2API.exe`. Keep `portable.flag` and `data` beside the executable.
4. You can temporarily skip sign-in on first launch. Sign in from inside the app when needed.
5. Closing the window may hide the app to the system tray, depending on your settings. To exit completely, use the tray menu.
6. Data from the old Chat2API is not migrated automatically.

Preview 04 runs a real gateway with no sample data. Model requests count toward your UM usage.

### Signing In to UM

Open **UM 账号** at the bottom of the sidebar. Follow the prompts to sign in within the app or use a browser.

If you choose to remember your account and password, the app encrypts them with Windows DPAPI for the current user. Sign in again if you switch Windows accounts, move to another PC, or the saved credentials become unreadable.

We have yet to test sign-in with a real UM account or installation on a clean Windows machine.

## Client Setup

### Check the Copied URL and Available Models

#### Know which URL you copied

- In Overview, select **复制模型 API 地址**. For an OpenAI-compatible client, use the copied Base URL ending in `/v1`. Include `/v1` only once.
- **复制网关地址** copies the root URL without `/v1` for clients that append the protocol path themselves.
- The Overview and console pages are not the model API. Do not put a console page URL into a model client.
- Follow the access requirements shown in Overview. Sign in to UM if prompted.

#### Verify with `/v1/models`

These PowerShell examples assume Overview says your local instance requires no API key. Paste the model API URL when prompted. If the instance requires a key, use the client instructions in Overview.

```powershell
$baseUrl = (Read-Host 'Paste the model API URL ending in /v1').Trim().TrimEnd('/')
(Invoke-RestMethod -Uri "$baseUrl/models").data.id
```

The returned IDs identify the models the gateway can list. Access depends on your account permissions and the upstream service.

### Client Setup Examples

| Setting | What to enter |
| --- | --- |
| Base URL | The model API URL from Overview, ending in `/v1` |
| Access requirements | The requirements shown in Overview |
| Model ID | An ID returned by `/v1/models` |

In the same PowerShell window, enter one of the returned model IDs to send a test request. This counts toward your UM usage.

```powershell
$body = @{
    model = (Read-Host 'Model ID').Trim()
    messages = @(@{ role = 'user'; content = 'Reply with OK.' })
    max_tokens = 16
} | ConvertTo-Json -Depth 4

Invoke-RestMethod -Uri "$baseUrl/chat/completions" `
    -Method Post -ContentType 'application/json' -Body $body
```

After changing the gateway port, copy the updated URL from Overview.

## Limits and Privacy

### Current Limits

- Preview 04 is an unsigned, private Windows x64 build for local testing.
- Isolated local tests covered installation, in-place upgrades, uninstallation, and port release on exit.
- Testing with a real UM account and on a clean Windows system is still pending.
- This build does not support in-app updates.
- The app includes no sample data. Requests count toward your UM usage.
- Data from the old Chat2API is not migrated to Preview 04.

### Tray Exit and Ports

- Closing the main window may hide the app to the system tray, depending on your settings. The app may keep running. Use the tray menu to exit completely.
- Use the connection address shown in Overview for clients. Do not guess the port or hard-code a fixed port.
- The existing source-based local route uses `8000/8001`, and the cloud route uses `8002/8003`. They run independently of the desktop preview.

### Privacy and Data

- The installed app keeps user data in `%LOCALAPPDATA%\UM2API`. Uninstalling leaves this data in place.
- The portable package keeps `data` beside the program. Keep `portable.flag` and `data` together when moving or backing up.
- On Windows, remembered sign-in credentials are protected with current-user DPAPI. If the credential becomes damaged, sign in again.
- Logs, ledgers, tokens, browser profiles, and local data may contain private information. Do not commit, upload, or share them.
- Real requests consume UM usage. Confirm your data and account boundaries before sharing or exposing the service.

## FAQ

### Minimal Troubleshooting

| Symptom | Check first | What to do |
| --- | --- | --- |
| No download on GitHub | Release status | Preview 04 is a private local build. |
| Must I deploy `8000/8001` before using the desktop app? | Whether you mixed up two routes | No. The desktop preview and the existing source deployment are independent. |
| A client cannot connect | The address and access requirements in Overview, gateway state, and UM sign-in | Re-enter the address and requirements shown in Overview, confirm the gateway is running, and complete UM sign-in. |
| HTTP `401` or `403` | Access requirements and UM sign-in state | Follow the access requirements in Overview, then check or restore UM sign-in. |
| Model not found or invalid parameters | Whether the model ID came from the model list | Read `/v1/models` again and copy an exact ID from the response. |
| The app still runs after I close the window | Window-close setting and the tray icon | The app may hide to the tray. Use the tray menu to exit. |
| Saved sign-in no longer works | Changes to your Windows account, PC, or credentials file | Sign in again and save credentials under the current Windows account. |
| Data remains after uninstalling | Package type | The installer preserves user data in `%LOCALAPPDATA%\UM2API`. |
| I cannot find old Chat2API data | Whether you expected automatic migration | Preview 04 does not migrate old data. Keep the old data and avoid mixing the two setups. |
| In-app updates are unavailable | App version | Preview 04 does not support in-app updates. |

For more troubleshooting, see [local gateway operations](docs/agents/local-gateway.md) and [local UM flows](docs/local-um-flows.md).

## Development and Operations

### Current local `8000/8001`

This is the existing source-based deployment route, not a prerequisite for the desktop preview. It uses the local gateway on `8000` and the local web console on `8001`. Port `8001` serves the browser management page, not the model API.

#### 1. Get the source and prepare the tools

Use `git clone` to get this repository and keep its `.git` directory. One-click deployment needs Windows x64, Git, Rust and Cargo, Node.js and npm, and Microsoft Edge for UM sign-in. PowerShell 7 (`pwsh`) is recommended. Regular use does not need Python.

#### 2. Prepare UM sign-in

Prepare UM sign-in:

```powershell
pwsh -NoProfile -File scripts/Set-LocalUmCredentials.ps1
```

This source route stores credentials in `%LOCALAPPDATA%\Chat2API\credentials.json`, readable and writable only by the current user. It is not Windows protected credential storage. See [local UM flows](docs/local-um-flows.md) for details.

#### 3. Deploy local `8000/8001` with one click

One-click deployment:

```powershell
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1
```

Deployment sends one real short request for acceptance and may consume UM usage. If UM is temporarily unavailable, enter the batch name from the output and resume:

```powershell
$batch = Read-Host 'Batch name'
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1 -Resume $batch
```

#### 4. Daily use

Daily open, start, and stop:

```powershell
pwsh -NoProfile -File scripts/Open-GatewayConsole.ps1
pwsh -NoProfile -File invoke-gateway-service.ps1 -Key chat2api -Action Start
pwsh -NoProfile -File invoke-gateway-service.ps1 -Key chat2api -Action Stop
```

For deployment verification, recovery, and release records, see [local gateway operations](docs/agents/local-gateway.md).

### Quick Start

#### 5. Development entry points

To develop only the web console:

```powershell
cd web
npm ci
npm run dev
```

See [web/README.md](web/README.md) for the full frontend gate.

To develop or try the desktop app, build the gateway and desktop binaries from the repository root:

```powershell
cargo build --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
cargo build --locked -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop
$env:UM_DESKTOP_GATEWAY_BIN = (Resolve-Path 'rust/target/debug/um-gateway-candidate.exe').Path
.\desktop\target\debug\um-desktop.exe
```

The desktop app manages its own loopback instance and does not take over `8000/8001`. The desktop crate declares Rust `1.95` and needs the Windows build tools. For isolated data and native window acceptance, see [desktop/README.md](desktop/README.md) and [desktop build, preview, and safe restart](docs/agents/desktop-preview.md).

### Cloud Deployment

The cloud console and sharing API are a separate advanced route. They run on a Linux cloud host on `8002/8003` and are not started by local `8000/8001` or the desktop preview. For installation, updates, rollback, sharing keys, and Cloudflare boundaries, see [um-cloud-deploy/README.md](um-cloud-deploy/README.md) and [SHARING.md](SHARING.md). Only trusted colleagues should read the [cloud onboarding guide](docs/agents/cloud-onboarding.md).

### Advanced Operations

| Task | Read |
| --- | --- |
| Deploy, verify, or recover local `8000/8001` | [Local gateway operations](docs/agents/local-gateway.md), [local UM flows](docs/local-um-flows.md) |
| Build or accept the desktop GPUI preview | [desktop/README.md](desktop/README.md), [desktop build, preview, and safe restart](docs/agents/desktop-preview.md) |
| Develop or gate the frontend | [web/README.md](web/README.md), [scripts/check.sh](scripts/check.sh) |
| Inspect the Rust implementation and contracts | [rust/README.md](rust/README.md), [docs/rust-contract.md](docs/rust-contract.md) |
| Read architecture decisions | [ADR 0016](docs/adr/0016-retire-local-web-console.md), [ADR 0018](docs/adr/0018-desktop-gpui-kit-and-six-page-architecture.md), [ADR 0019](docs/adr/0019-desktop-um-account-change-and-sign-out.md), [ADR 0020](docs/adr/0020-desktop-temporary-content-capture.md), [ADR 0021](docs/adr/0021-desktop-gateway-maintenance.md) |
| Review the first-release plan, risks, and unverified areas | [UM2API v1.0.0 plan](docs/um2api-v1/README.md), [decisions](docs/um2api-v1/decisions.md), [progress](docs/um2api-v1/progress.md), [first-run and exit study](docs/um2api-v1/runtime-study.md) |

### Repository Layout

- `rust/`: production Rust implementation. `um-gateway` serves local `8000` and cloud `8003`; `um-console` serves local `8001` and cloud `8002`.
- `desktop/`: standalone GPUI Kit desktop app, binary `um-desktop`, outside the `rust/` workspace.
- `web/`: TypeScript/Vite frontend that builds either the local or cloud console by build-time role. Production pages are not committed.
- `scripts/` and `lib/`: deployment, launch, release verification, port checks, and tests.
- `share/` and `um-cloud-deploy/`: cloud broker, sharing chain, Linux deployment, and rollback tools.
- `docs/`: ADRs, operations guides, acceptance records, and the UM2API v1.0.0 plan. `tests/` holds regressions; `assets/` holds icon sources and notes.

### Verification

Documentation and whitespace checks from the repository root:

```powershell
python scripts/check_line_endings.py
python scripts/check_docs_references.py
git -c core.whitespace=cr-at-eol diff --check
```

The full gate is `scripts/check.sh`. For a first setup, run `bash scripts/install-hooks.sh`. The targeted checks below start from the repository root:

```powershell
# Frontend
Push-Location web
try {
    npm run check:cloud-console
    npm run check:um
}
finally {
    Pop-Location
}

# Python regressions from the repository root
python -m unittest discover -s tests -p "test_*.py"

# Rust gateway and console from the repository root
bash scripts/check-rust.sh

# Desktop development preview from the repository root
python scripts/check_desktop_clipboard.py
$env:CARGO_INCREMENTAL = '0'
cargo test -j 2 --manifest-path desktop/Cargo.toml --lib --tests
```

These are development checks, not installation steps for end users. Real-account sign-in, clean-machine checks, and formal releases still need separate acceptance.

## Open-Source Attribution and Thanks

The early `chat2api` implementation was a modified version of Sozbo-Tang/openwebui-chat2api. Thank you to its author and contributors. The current desktop app uses GPUI Kit (`longbridge/gpui-kit`) and the Lucide icons supplied with the crate. Thanks also to the GPUI Kit, Lucide, MiSans, and JetBrains Mono projects and their contributors.

Existing licenses and third-party code, fonts, icons, and notices stay in their original directories, with the original text unchanged:

- [web/LICENSE](web/LICENSE)
- [font and third-party notices](web/public/fonts/NOTICE.txt), [MiSans license](web/public/fonts/MiSans-license.pdf), [JetBrains Mono license](web/public/fonts/jetbrains-mono/OFL.txt)
- [rolling-number license text](web/public/licenses/rolling-number.txt)
- [console icon source notes](assets/console-icon-source/README.md), [cloud icon source notes](assets/cloud-console-icon-source/README.md)
- [desktop icon provenance](desktop/README.md#图标)

There is no single root `LICENSE` file today, so the repository as a whole cannot be described as MIT. Planning documents propose MIT for own code that the project is entitled to license, after checking provenance and third-party notices in release packages. That is not a blanket commitment to relicense the whole repository.

### Boundaries

- Local `8000/8001` and cloud `8002/8003` run independently. The old Windows local sharing chain is retired; cloud sharing follows `um-cloud-deploy/` and `SHARING.md`.
- The Python local rollback closure is retired. If a machine still keeps an offline `tmp/python-rollback-<date>.tar.gz` archive, it is a local backup outside the repository, not part of the current installation. See [ADR 0010](docs/adr/0010-retire-python-rollback.md).
- Local production builds must set `CONSOLE_PRODUCTION_BUILD=1`, `CONSOLE_ROLE=local`, and `CONSOLE_LOCAL_SHARE_RETIRED=1`. Cloud production builds use `CONSOLE_PRODUCTION_BUILD=1` and `CONSOLE_ROLE=cloud` and do not require `CONSOLE_LOCAL_SHARE_RETIRED=1`. The build guard refuses undeclared production-directory overwrites; one-click deployment stages and validates first.
- Credentials, runtime data, browser profiles, logs, ledgers, and build outputs are not committed. Sharing keys in plain text exist only in restricted delivery files; logs, handoffs, and commits record the storage class, not the value.
- Push, merge, tag, and release actions require explicit maintainer authorization. This page and local builds do not authorize publishing.
