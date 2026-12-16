# UM2API

[简体中文](README.md) | English

UM2API lets UM users on Windows run a model gateway on their own computer and point their favorite clients at it. The gateway talks to UM upstream and helps with UM sign-in and sign-in recovery when needed.

**There is no downloadable installer or portable package yet.** The three states below are different, so please do not treat the development preview or the first-release plan as a finished download.

## Available Now, Development Preview, and First-Release Target

| State | What it is today | What you can do now |
| --- | --- | --- |
| Available now | Local gateway (`8000`) and local web console (`8001`) deployed from source | Follow Quick Start, build and start them, then connect a client to `8000` |
| Development preview | GPUI desktop app in `desktop/`, using its own loopback port `7999` by default | Build and try the six-page console, tray, and independent local gateway from source; it is not packaged yet |
| First-release target | Windows x64 installer and portable package, not delivered yet | Installing or unzipping without developer tools, first-run sign-in, protected credential storage, and updates are planned for this target, not available today |

The local web console on `8001` **has not been retired**. It remains the current daily entry point and the fallback while the desktop app is being finished. See [ADR 0016](docs/adr/0016-retire-local-web-console.md) and [local web retirement scope](docs/um2api-v1/web-retirement.md).

## Quick Start

### 1. Get the source and prepare the tools

Use `git clone` to get this repository and keep the `.git` directory. The one-click deployment script reads the current commit. There is no release download address to give yet.

The default one-click deployment needs:

- Windows x64 and Git;
- the Rust toolchain and Cargo;
- Node.js and npm;
- Microsoft Edge for UM sign-in;
- PowerShell 7 (`pwsh`) is recommended; the root batch file falls back to Windows PowerShell when `pwsh` is missing.

Normal use does not require Python. Python is only used by some repository tests and development scripts.

### 2. Prepare UM sign-in

For first-time use of the current `8000/8001` route, run this from the repository root:

```powershell
pwsh -NoProfile -File scripts/Set-LocalUmCredentials.ps1
```

Enter your UM account and password when prompted. The script shows the password while you type so you can check it, then saves the account and password in **plain text** at `%LOCALAPPDATA%\Chat2API\credentials.json`, readable and writable only by the current user. This is not Windows protected credential storage. Do not sync, share, or commit this file. If `8000` is already running, restart it after changing the credentials so they are loaded.

If you prefer not to save credentials, you can reuse the gateway’s own saved token at `chat2api/token.json` or its dedicated sign-in profile at `chat2api/.edge-profile`; the gateway does not read your regular Edge profile. When usable credentials or gateway-specific sign-in data are missing, one-click deployment treats it as an ordinary validation failure and exits with code `1`, without installing or switching the `8001` console in this run, and any existing console from before the upgrade stays as it is. Save credentials with `scripts/Set-LocalUmCredentials.ps1` or prepare existing gateway data, then run it again. Only when UM upstream is explicitly confirmed temporarily unavailable does deployment enter `pending_um` (recorded as `paused_um`), exit with code `2`, and keep the candidate for a later `-Resume $batch` (see the next step).

### 3. Deploy local `8000/8001` with one click

From the repository root, double-click `一键部署本机网关.bat`, or run:

```powershell
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1
```

The script builds and stages the Rust gateway, console, and local page, installs and starts candidate `8000`, and sends it one real short request for validation. After that passes, it installs and starts `8001`, creates or repairs the “本地控制台” desktop shortcut, and opens `http://127.0.0.1:8001/`. That validation request can use a small amount of UM usage.

If deployment pauses because UM is temporarily unavailable, it keeps the candidate, exits with code `2`, and prints a batch name in the form `local-release-YYYYMMDD-HHMMSS-PID` (with actual digits for the date, time, and process ID). After resolving the sign-in or network issue in the paused record, run this from the repository root and enter the actual batch name from the output:

```powershell
$batch = Read-Host 'Batch name'
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1 -Resume $batch
```

Candidate gateway and console validation results are written to the release record, and once validation passes the record is saved as passed. A later failure while creating or repairing the desktop shortcut may make the script report an error and exit without changing that record, so check the record path named in the output and do not overwrite the runtime directories by hand.

### 4. Daily use

Double-click the “本地控制台” shortcut, or run:

```powershell
pwsh -NoProfile -File scripts/Open-GatewayConsole.ps1
```

This starts or reuses `8001` and opens the local web console. `8001` is not the model API. If `8000` is not running, click “启动” in the console overview, or run:

```powershell
pwsh -NoProfile -File invoke-gateway-service.ps1 -Key chat2api -Action Start
```

To stop the local gateway:

```powershell
pwsh -NoProfile -File invoke-gateway-service.ps1 -Key chat2api -Action Stop
```

### 5. Development entry points

To work on the web console:

```powershell
cd web
npm ci
npm run dev
```

The dev server listens on `http://127.0.0.1:5173`. Full frontend gates are in [web/README.md](web/README.md).

To try the desktop development preview, build the matching candidate gateway and desktop binary from the repository root:

```powershell
cargo build --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
cargo build --locked -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop
$env:UM_DESKTOP_GATEWAY_BIN = (Resolve-Path 'rust/target/debug/um-gateway-candidate.exe').Path
.\desktop\target\debug\um-desktop.exe
```

The desktop crate declares Rust `1.95` and needs Windows build tools. It manages its own loopback instance on port `7999` by default and does not take over `8000/8001`. Isolated profiles and native window/tray checks are documented in [desktop/README.md](desktop/README.md) and [desktop build, preview, and safe restart](docs/agents/desktop-preview.md).

## Read First

| To learn about | Read |
| --- | --- |
| What works now, the preview, and the first-release target | [UM2API v1.0.0 plan](docs/um2api-v1/README.md), [progress](docs/um2api-v1/progress.md), [first-run and exit study](docs/um2api-v1/runtime-study.md) |
| Project conventions and development entry points | [AGENTS.md](AGENTS.md), [coding standards](CODING_STANDARDS.md) |
| Domain terms and product boundaries | [GLOSSARY.md](GLOSSARY.md), [PRODUCT.md](PRODUCT.md), [DESIGN.md](DESIGN.md) |
| Local gateway operations | [Local gateway operations](docs/agents/local-gateway.md), [local UM flows](docs/local-um-flows.md) |
| Desktop development preview | [desktop/README.md](desktop/README.md), [desktop build, preview, and safe restart](docs/agents/desktop-preview.md) |
| Cloud deployment and sharing | [um-cloud-deploy/README.md](um-cloud-deploy/README.md), [SHARING.md](SHARING.md) |
| Interface and implementation contracts | [docs/rust-contract.md](docs/rust-contract.md), [rust/README.md](rust/README.md) |

## Roles and Entry Points

| Role | Main entry points | Current state |
| --- | --- | --- |
| Local gateway and console | `一键部署本机网关.bat`, `scripts/Open-GatewayConsole.ps1`, `invoke-gateway-service.ps1` | Available from source; production page is `web/dist` |
| Desktop development preview | `um-desktop` from `desktop/`, loopback port `7999` by default | Buildable from source; not packaged |
| Cloud console and sharing API | `um-cloud-deploy/`, console `8002`, sharing gateway `8003` | Separate advanced route; not enabled by local deployment |
| First-release packages | `UM2API-Setup-x64.exe`, `UM2API-Windows-x64.zip` | Planned names only; not delivered and no download address is published here |

## Signing In to UM

### Current local `8000/8001`

The local gateway (`8000`) reads UM credentials injected by its launcher when it starts, or reuses the gateway’s own saved token at `chat2api/token.json` and dedicated sign-in profile at `chat2api/.edge-profile`; it does not read your regular Edge profile. Open `http://127.0.0.1:8001/` and check the UM sign-in card in the overview:

- “检查并按需登录” first verifies the current session and starts sign-in only when needed;
- “强制重新登录（可见窗口）” opens Edge so you can finish sign-in on the UMPASS page;
- approve a Duo prompt on your phone, or complete any manual step in the visible Edge window;
- after sign-in succeeds, the gateway saves the session token in `chat2api/token.json` and continues using `chat2api/.edge-profile`; an expired or revoked session, or one that needs another verification, still needs a new sign-in.

### Desktop development preview

You can skip sign-in on first launch and sign in later from the account entry at the bottom of the sidebar. Enter your UM account and password, or choose “使用浏览器登录”. The desktop preview manages one UM account at a time.

At present, “记住账号和密码” still saves credentials in plain text at `%LOCALAPPDATA%\Chat2API\credentials.json`, readable and writable only by the current user. This is not Windows protected credential storage. If you clear the checkbox, the password is not written to the credential file, although a valid UM session can still be reused. Moving to Windows protected credential storage is a first-release target and is not complete yet; the first-release target also includes verifying the sign-in flow when credentials are unavailable.

## Check the Copied URL and Available Models

### Know which URL you copied

| Where it is used | Model API base URL | Notes |
| --- | --- | --- |
| Current local `8000/8001` | `http://127.0.0.1:8000/v1` | The local web console shows and copies it in the “接入信息” card on the “模型与设置” page |
| Desktop development preview | `http://127.0.0.1:<current-port>/v1` | Port `7999` by default; the overview has two copy buttons and the tray has both addresses |
| Claude Code / Anthropic Messages | `http://127.0.0.1:8000` or the current desktop port | Use the gateway address without `/v1`; the client appends `/v1/messages` |

Before pasting, check these four things:

1. The scheme is `http` and the host is `127.0.0.1`.
2. The port is the actual gateway port, usually `8000` for the deployed local gateway or `7999` for the desktop preview.
3. You did not paste the console address on `8001` into a model client.
4. An OpenAI-compatible Base URL ends with exactly one `/v1`, never `/v1/v1`.

In the desktop overview, “复制网关地址” copies `http://127.0.0.1:<port>` and “复制模型 API 地址” copies the address with `/v1`. The tray menu also offers “复制 API 地址” and “复制 API 地址 (/v1)”. If you change the port in Settings, trust the address shown by the current instance.

### Verify with `/v1/models`

Request the model catalog from PowerShell:

```powershell
Invoke-RestMethod 'http://127.0.0.1:8000/v1/models'
```

For the desktop development preview, replace `8000` with `7999` or the port you configured. If a local API key was set when starting the gateway, include the same key:

```powershell
Invoke-RestMethod 'http://127.0.0.1:8000/v1/models' -Headers @{
    Authorization = 'Bearer <local-api-key>'
}
```

HTTP `200` with a list of model IDs means the gateway is reachable and the catalog could be read. Use an ID from that list in your client; do not guess. HTTP `200` does not prove every model can complete inference, so try one short request with the model you plan to use.

The local gateway does not require a client API key by default. It requires `Authorization: Bearer <key>` only when `CHAT2API_LOCAL_API_KEY` was set to a non-empty value before the gateway started (and compatible routes also accept `X-Api-Key`). The console never displays the key value. If the variable is not set, no extra key is needed; if a client insists on a non-empty key, a local placeholder is enough for loopback use only.

## Client Setup Examples

For a generic OpenAI-compatible client:

| Setting | Value |
| --- | --- |
| Base URL | `http://127.0.0.1:8000/v1` (use the desktop port, `7999` by default, for the preview) |
| API Key | Leave blank or use a local placeholder when `CHAT2API_LOCAL_API_KEY` is unset; otherwise use the same key |
| Model ID | Choose an ID returned by `/v1/models` |

Send a minimal request:

```powershell
$body = @{
    model = '<model-id from /v1/models>'
    messages = @(@{ role = 'user'; content = 'Reply with OK.' })
    max_tokens = 16
} | ConvertTo-Json -Depth 4

Invoke-RestMethod 'http://127.0.0.1:8000/v1/chat/completions' `
    -Method Post -ContentType 'application/json' -Body $body
```

If the gateway requires a local API key, use:

```powershell
Invoke-RestMethod 'http://127.0.0.1:8000/v1/chat/completions' `
    -Method Post -ContentType 'application/json' -Body $body `
    -Headers @{ Authorization = 'Bearer <local-api-key>' }
```

The local gateway also exposes OpenAI Responses at `/v1/responses` and Anthropic Messages at `/v1/messages`. For Claude Code:

```powershell
$env:ANTHROPIC_BASE_URL = 'http://127.0.0.1:8000'
$env:ANTHROPIC_API_KEY = '<local-api-key-or-local>'
```

When no local API key is configured, a loopback-only placeholder value such as `local` is fine if the client requires a non-empty key. Choose the model from `/v1/models`. The desktop preview’s “接入配置” dialog provides copyable snippets for OpenAI-compatible clients, Claude Code, the OpenAI SDK, and `curl`, plus a loopback probe that only calls `<base>/v1/models`. It never edits another application’s configuration.

## Tray Exit and Ports

Closing the desktop preview’s main window leaves the app in the system tray while this instance’s gateway keeps serving requests. Look for the app icon near the clock or in the hidden-icons menu: left-click restores the window and right-click opens the menu. To exit completely and stop this instance’s gateway, choose “退出并停止网关” from the tray menu. With requests in flight, the app waits for them to finish by default, and also lets you cancel or interrupt them explicitly. If the wait times out, it resumes accepting requests. If the tray is unavailable, closing keeps the window open and explains why.

The current `8001` entry is a browser console and has no tray. Stop services through the console maintenance action or `invoke-gateway-service.ps1`.

| Port | Purpose | Notes |
| --- | --- | --- |
| `8000` | Current local model API gateway | Loopback only; point model clients here |
| `8001` | Current local web console | Browser management page, not a model API |
| `7999` | Default model API port for the desktop development preview | Independent instance; configurable in Settings |
| `7998`, `7997` | Loopback ports for desktop test and isolated instances | For development checks, not daily clients |
| `5173` | Web frontend development server | Development only |
| `8002`, `8003` | Cloud console and sharing gateway | Separate from local `8000/8001` |

## Minimal Troubleshooting

| Symptom | Check first | What to do |
| --- | --- | --- |
| Client gets connection refused | Whether the gateway is listening; for the preview, whether this instance’s gateway is running | Start `8000` or the desktop instance; confirm the port in the copied URL |
| `8001` will not open or shows 404 | The `8001` process, `web/dist`, and release records | Run `scripts/Open-GatewayConsole.ps1` or inspect with `scripts/verify-local-release.ps1` |
| HTTP `401` or `403` | Whether a local API key is required and whether UM sign-in is valid | Send the same Bearer key, then finish sign-in or visible Edge verification |
| `/v1/models` returns `404` | Whether `/v1` is missing or doubled, or the console port `8001` was used by mistake | Use `http://127.0.0.1:<gateway-port>/v1/models` |
| Model not found or invalid parameters | Whether the model ID came from the latest `/v1/models` response | Refresh the catalog and copy the exact ID |
| Duo or manual sign-in is waiting | Whether a person must approve or open Edge | Approve Duo on your phone or finish sign-in in visible Edge |
| Deployment paused because UM is temporarily unavailable | Sign-in state, UM connectivity, and the batch name | After resolving the sign-in or network issue in the paused record, enter the batch name from the output with `$batch = Read-Host 'Batch name'`, then run `pwsh -NoProfile -File scripts/deploy-local-gateway.ps1 -Resume $batch` |
| A port is already in use | Which process owns the listener and on which address | Check the console reason; do not bulk-stop unrelated processes by name |

Check listeners on Windows:

```powershell
Get-NetTCPConnection -State Listen -LocalPort 8000,8001,7999 -ErrorAction SilentlyContinue |
    Select-Object LocalAddress,LocalPort,OwningProcess
```

For release verification and time-based incident checks, see [local gateway operations](docs/agents/local-gateway.md).

## Privacy and Data

- The local gateway listens on loopback only and does not expose `8000`, `8001`, or `7999` to the public internet. Model requests go to the UM upstream, and sign-in uses UM’s UMPASS/Duo pages.
- Ledgers, logs, sign-in records, and browser profiles stay on this machine. The current deployment stores them under `data/`, `chat2api/token.json`, `chat2api/.edge-profile`, and the current service log at `chat2api/chat2api.log` in the repository root. The desktop preview stores its instance data under `%LOCALAPPDATA%\Chat2API`. These files are runtime data, not source, so do not commit or share them.
- The account/password file used by current local sign-in, and the desktop preview’s “记住账号和密码” option, still use plain-text files readable and writable only by the current user. Windows protected credential storage is a first-release target and is not complete yet. Do not share credential files, browser profiles, login tokens, or full ledgers.
- The desktop preview redacts accounts, passwords, keys, and auth tokens from ordinary diagnostics and exports. Temporary content capture is off by default and shows an explicit notice and automatic stop time when enabled. Runtime logs and request metadata are still written locally, so review them before sharing.
- Do not publish `data/`, `profile/`, `tmp/`, `output/`, `chat2api/token.json`, `chat2api/.edge-profile`, `chat2api/chat2api.log`, `web/dist*`, or anything under `%LOCALAPPDATA%\Chat2API`.

## Cloud Deployment

Cloud deployment is a separate advanced route. It runs a Linux cloud console on `8002` and a sharing gateway on `8003`, and it is not started by the local `8000/8001` deployment. See [um-cloud-deploy/README.md](um-cloud-deploy/README.md) and [SHARING.md](SHARING.md) for installation, updates, rollback, sharing keys, and Cloudflare boundaries. Only trusted colleagues should use the [cloud onboarding guide](docs/agents/cloud-onboarding.md).

## Advanced Operations

| Task | Read |
| --- | --- |
| Deploy, verify, or recover local `8000/8001` | [Local gateway operations](docs/agents/local-gateway.md), [local UM flows](docs/local-um-flows.md) |
| Build or accept the desktop GPUI preview | [desktop/README.md](desktop/README.md), [desktop build, preview, and safe restart](docs/agents/desktop-preview.md) |
| Develop or gate the frontend | [web/README.md](web/README.md), [scripts/check.sh](scripts/check.sh) |
| Inspect Rust implementation and contracts | [rust/README.md](rust/README.md), [docs/rust-contract.md](docs/rust-contract.md) |
| Read architecture decisions | [ADR 0016](docs/adr/0016-retire-local-web-console.md), [ADR 0018](docs/adr/0018-desktop-gpui-kit-and-six-page-architecture.md), [ADR 0019](docs/adr/0019-desktop-um-account-change-and-sign-out.md), [ADR 0020](docs/adr/0020-desktop-temporary-content-capture.md), [ADR 0021](docs/adr/0021-desktop-gateway-maintenance.md) |
| Review the first-release plan, risks, and unverified areas | [UM2API v1.0.0 plan](docs/um2api-v1/README.md), [decisions](docs/um2api-v1/decisions.md), [progress](docs/um2api-v1/progress.md), [first-run and exit study](docs/um2api-v1/runtime-study.md) |

## Repository Layout

- `rust/`: production Rust implementation. `um-gateway` serves local `8000` and cloud `8003`; `um-console` serves local `8001` and cloud `8002`.
- `desktop/`: standalone GPUI Kit desktop development preview, binary `um-desktop`, outside the `rust/` workspace.
- `web/`: TypeScript/Vite frontend that builds either the local or cloud console by build-time role. `web/dist` and `web/dist-cloud` are generated and not committed.
- `scripts/` and `lib/`: deployment, launch, release verification, port checks, and tests.
- `share/` and `um-cloud-deploy/`: cloud broker, sharing chain, Linux deployment, and rollback tools.
- `docs/`: ADRs, operations guides, acceptance records, and the UM2API v1.0.0 plan. `tests/` holds regressions; `assets/` holds icon sources and notes.

## Verification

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

These are development checks, not installation steps for end users. Real UM sign-in, real Duo, and the first-release packages still need separate acceptance.

## Open-Source Attribution and Thanks

The early `chat2api` implementation was a modified version of Sozbo-Tang/openwebui-chat2api. Thank you to its author and contributors. The current desktop development preview uses GPUI Kit (`longbridge/gpui-kit`) and the Lucide icons supplied with the crate. Thanks also to the GPUI Kit, Lucide, MiSans, and JetBrains Mono projects and their contributors.

Existing licenses and third-party code, fonts, icons, and notices stay in their original directories, with the original text unchanged:

- [web/LICENSE](web/LICENSE)
- [font and third-party notices](web/public/fonts/NOTICE.txt), [MiSans license](web/public/fonts/MiSans-license.pdf), [JetBrains Mono license](web/public/fonts/jetbrains-mono/OFL.txt)
- [rolling-number license text](web/public/licenses/rolling-number.txt)
- [console icon source notes](assets/console-icon-source/README.md), [cloud icon source notes](assets/cloud-console-icon-source/README.md)
- [desktop icon provenance](desktop/README.md#图标)

There is no single root `LICENSE` file today, so the repository as a whole cannot be described as MIT. Planning documents propose MIT for own code that the project is entitled to license, after checking provenance and third-party notices in release packages. That is not a blanket commitment to relicense the whole repository.

## Boundaries

- Local `8000/8001` and cloud `8002/8003` run independently. The old Windows local sharing chain is retired; cloud sharing follows `um-cloud-deploy/` and `SHARING.md`.
- The Python local rollback closure is retired. If a machine still keeps an offline `tmp/python-rollback-<date>.tar.gz` archive, it is a local backup outside the repository, not part of the current installation. See [ADR 0010](docs/adr/0010-retire-python-rollback.md).
- Local production builds must set `CONSOLE_PRODUCTION_BUILD=1`, `CONSOLE_ROLE=local`, and `CONSOLE_LOCAL_SHARE_RETIRED=1`; cloud production builds use `CONSOLE_PRODUCTION_BUILD=1` and `CONSOLE_ROLE=cloud` and do not require `CONSOLE_LOCAL_SHARE_RETIRED=1`. The build guard refuses undeclared production-directory overwrites; one-click deployment stages and validates first.
- Credentials, runtime data, browser profiles, logs, ledgers, and build outputs are not committed. Sharing keys in plain text exist only in restricted delivery files; logs, handoffs, and commits record the storage class, not the value.
- Push, merge, tag, and release actions require explicit maintainer authorization. This README and local builds do not authorize publishing.
