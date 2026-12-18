# UM2API 1.0.0-preview.4 Local Preview Notes

English | [简体中文](preview-notes.md) · [Back to README](../../README_EN.md)

We built `UM2API 1.0.0-preview.4` locally on 17 December 2026 for private Windows x64 testing. Both packages are unsigned and unavailable on GitHub.

Isolated local tests covered installation, in-place upgrades, uninstallation, and port release on exit. Testing with a real UM account and on a clean Windows system is still pending.

## Files and Choices

The local preview includes three files.

- `UM2API-Setup-x64.exe` installs the app for the current user.
- `UM2API-Windows-x64.zip` runs from an extracted folder.
- `SHA256SUMS.txt` lists both checksums.

Choose one package. In PowerShell, open the folder containing the files and run `Get-FileHash -Algorithm SHA256 -LiteralPath .\UM2API-Setup-x64.exe`. For the portable build, substitute the ZIP filename. Compare the result with the matching entry in `SHA256SUMS.txt`. Stop if the checksums differ. Preview 04 leaves old Chat2API data in place without migrating it.

## First Use

### Installer

Run `UM2API-Setup-x64.exe`. By default, the app goes in `%LOCALAPPDATA%\Programs\UM2API`. User data stays in `%LOCALAPPDATA%\UM2API`, even after uninstalling.

### Portable Package

Fully extract `UM2API-Windows-x64.zip` to a writable location, then run `UM2API.exe`. Keep `portable.flag` and `data` in the same folder. Do not copy only the program file.

### Start, Sign In, and Exit

You can skip sign-in at first launch. To use a model, open **UM 账号** at the bottom of the sidebar and follow the prompts in the app or browser.

If you choose to remember your account and password, the app encrypts them with Windows DPAPI for the current user. Sign in again if you switch Windows accounts, move to another PC, or the saved credentials become unreadable.

Closing the window may hide the app to the system tray. To exit completely, use the tray menu.

Preview 04 runs a real gateway with no sample data. Model requests count toward your UM usage.

## Client Setup

For OpenAI-compatible clients, select **复制模型 API 地址** in Overview and paste the URL ending in `/v1` into Base URL. Use **复制网关地址** for clients that add their own protocol path. Follow the access requirements in Overview.

Use the address and access requirements shown in Overview to read the model list. HTTP `200` with a list of model IDs means the list is readable. It does not prove that every model can complete a request. Use an exact ID from the list.

If a connection fails, check your sign-in status, network, and gateway.

## Implemented UI Improvements

- The settings navigation uses the same selection style as the main sidebar.
- Hover over a trend chart to read values for a time interval. The refresh icon moves slightly on hover and rotates on click.
- The model list adapts to the available height and reserves space for the scrollbar in narrow windows.
- Clicking outside the account menu closes the menu.
- You can select and copy export results, the data directory, and the configuration file path.
- At startup, Overview and the sidebar display the same confirmed sign-in status.
- The app ignores stale sign-in results that arrive after a newer update.
- Trend readouts adapt to layout at larger scaling settings.

Preview 04 cannot check for, download, or install updates in the app.

## Limits and Privacy

- Preview 04 is an unsigned, private Windows x64 build for local testing.
- Testing with a real UM account and on a clean Windows system is still pending.
- This build does not support in-app updates.
- The installed app keeps user data in `%LOCALAPPDATA%\UM2API`. Uninstalling leaves this data in place.
- Portable data is in `data` beside the program. Keep `portable.flag` and `data` together when moving or backing up.
- Logs, ledgers, tokens, browser profiles, and local data may contain private information. Do not commit, upload, or share them publicly.
- Real requests consume UM usage. Confirm your account and data boundaries before sharing or exposing the service.

## FAQ

| Question | Answer |
| --- | --- |
| Can I download it from GitHub? | Preview 04 is available only as a private build. |
| Must I deploy `8000/8001` before using the desktop app? | No. The desktop preview and the existing source deployment are independent. |
| Why does the app keep running after I close the window? | Closing the window may hide it to the tray, depending on your settings. Use the tray menu to exit. |
| Will uninstalling delete my data? | Uninstalling leaves your data in `%LOCALAPPDATA%\UM2API`. |
| Why might I have to sign in again? | Switching PCs or Windows accounts, or a damaged credentials file, can prevent access to the saved credentials. |
| Are in-app updates available? | This preview does not support in-app updates. |
| Why can I not find old Chat2API data? | Preview 04 does not migrate old data. Keep the old data and do not mix the two setups. |

## Development and Troubleshooting

- Development, operations, verification, and boundaries on the home page: [repository home](../../README_EN.md#development-and-operations).
- Local `8000/8001` deployment, verification, and recovery: [local gateway operations](../agents/local-gateway.md), [local UM flows](../local-um-flows.md).
- Desktop build, preview, and safe restart: [desktop/README.md](../../desktop/README.md), [desktop build, preview, and safe restart](../agents/desktop-preview.md).
- User decisions and acceptance scope: [decisions](decisions.md), [acceptance criteria](acceptance.md).
- Cloud deployment and sharing: [um-cloud-deploy/README.md](../../um-cloud-deploy/README.md), [SHARING.md](../../SHARING.md).

The desktop preview runs independently of the local `8000/8001` and cloud `8002/8003` deployments.
