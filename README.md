# UM2API

简体中文 | [English](README_EN.md)

UM2API 为 Windows x64 上的 UM 用户提供本机模型网关和原生桌面控制台。下载安装版或便携版后，登录 UM、复制模型 API 地址，即可在自己的客户端调用模型；普通使用不需要另跑部署脚本，也不需要安装 Python、Node.js 或 Rust 开发工具。

> **[Windows x64 候选版 v1.0.0-rc.2](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2)** · [验收记录](docs/um2api-v1/rc2-validation.md)
>
> 首次登录需要 Microsoft Edge 和可用的 UM 账号。

[下载安装版](https://github.com/dacintliaoyuan/UM2API/releases/download/v1.0.0-rc.2/UM2API-Setup-x64.exe) · [下载便携版](https://github.com/dacintliaoyuan/UM2API/releases/download/v1.0.0-rc.2/UM2API-Windows-x64.zip) · [SHA-256 校验清单](https://github.com/dacintliaoyuan/UM2API/releases/download/v1.0.0-rc.2/SHA256SUMS.txt)

[快速开始](#快速开始) · [软件截图](#软件截图) · [首次使用](#首次使用) · [客户端接入](#客户端接入) · [UM 登录与 Duo](#um-登录与-duo) · [退出托盘](#退出托盘) · [限制与隐私](#限制与隐私) · [排查](#排查) · [开发运维](#开发运维) · [致谢与许可](#致谢与许可)

## 快速开始

1. 在[发行页](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2)选择一个安装包，下载后核对文件摘要。
2. 安装版按向导安装；便携版把整个压缩包解压到可写目录，保留 `portable.flag` 与 `data/`，再运行 `UM2API.exe`。
3. 首次启动可「暂时跳过」登录；需要调用模型时，从侧栏底部「UM 账号」登录 UM。
4. 在总览点「复制模型 API 地址」，把以 `/v1` 结尾的地址填入客户端 Base URL，按「接入配置」复制片段并做本地连通自测。
5. 关闭窗口可能只是隐藏到托盘；要完全退出并停止网关，从托盘菜单选择「退出并停止网关」。

## 软件截图

总览显示网关状态、用量和各模型的调用趋势。截图使用示例数据，接入地址和端口以你的总览为准。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img src="docs/images/overview.png" alt="UM2API 总览中的实时状态、用量分析和近七天的模型趋势" width="100%">
</picture>

<table>
  <tr>
    <th width="50%">请求诊断</th>
    <th width="50%">外观设置</th>
  </tr>
  <tr>
    <td>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/requests-dark.png">
        <img src="docs/images/requests.png" alt="请求诊断中的失败次数、首字耗时和模型明细" width="100%">
      </picture>
    </td>
    <td>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/appearance-dark.png">
        <img src="docs/images/appearance.png" alt="外观设置中的主题预览、强调色和界面缩放" width="100%">
      </picture>
    </td>
  </tr>
</table>

## 首次使用

### 下载与选择

- **安装版**：`UM2API-Setup-x64.exe` 按当前用户安装，默认目录为 `%LOCALAPPDATA%\Programs\UM2API`，可选择安装目录和快捷方式，不自动启动应用。用户数据单独位于 `%LOCALAPPDATA%\UM2API`，卸载时保留。
- **便携版**：`UM2API-Windows-x64.zip` 含 `UM2API.exe`、`um-gateway.exe`、`portable.flag`、说明与第三方声明。把整个 `UM2API` 文件夹解压到可写位置，不要只复制 exe，也不要遗漏 `portable.flag` 或 `data/`。
- 两种版本二选一。桌面程序同一时间只运行一个实例；从一种切换到另一种前，先从托盘选择「退出并停止网关」并等待网关停止。安装目录不要选在便携版目录或其子目录，也不要安装到用户数据目录。
- 安装程序和应用没有 Windows Authenticode 代码签名。手动下载后，在 PowerShell 中运行 `Get-FileHash .\UM2API-Setup-x64.exe -Algorithm SHA256`，将结果与同一发行页的 `SHA256SUMS.txt` 对照。使用便携版时换成 ZIP 文件名。摘要不符时请勿运行。

### 启动与界面

1. 运行 `UM2API.exe`。桌面程序会启动并管理自己的本机回环网关，实际地址以总览显示为准；它不接管本机 `8000/8001` 或云端 `8002/8003`。
2. 首次可点「暂时跳过」，先查看总览、请求诊断、运行日志、模型目录、设置和帮助；调用模型前再完成 UM 登录。
3. 总览显示网关状态、UM 登录状态、上游状态、用量分析和近期问题；模型 API 地址与访问要求也以总览为准。
4. 网关使用真实转发，不含演示数据。模型调用会计入 UM 用量，并取决于账号权限和上游状态。

## 客户端接入

### 复制地址与核对模型

- 在总览点「复制模型 API 地址」，得到以 `/v1` 结尾的地址，填入 OpenAI 兼容客户端的 Base URL；只保留一个 `/v1`。
- 「复制网关地址」得到不带 `/v1` 的根地址，供自行追加协议路径的客户端使用。
- 总览和控制台页面不是模型 API，不要把它们填进模型客户端。
- 点「接入配置」可复制通用 OpenAI 兼容、Claude Code、Codex / OpenAI SDK 与 curl 片段，并运行「一键本地连通自测」。复制片段不会读取或修改其他客户端配置。
- 按总览显示填写访问要求。本机回环可能无需调用密钥；若要求密钥，使用总览说明或片段，不要把密钥写入日志或提交到仓库。

### 用 `/v1/models` 核对并测试

以下 PowerShell 示例假设总览显示无需调用密钥。把「复制模型 API 地址」的内容粘贴到提示框；若要求密钥，请给请求加 `Authorization: Bearer <你的调用密钥>`，或直接使用「接入配置」里的片段。

```powershell
$baseUrl = (Read-Host '粘贴以 /v1 结尾的模型 API 地址').Trim().TrimEnd('/')
(Invoke-RestMethod -Uri "$baseUrl/models").data.id
```

返回的模型 ID 表示网关当前能列出这些模型；实际可用性仍取决于账号权限和上游状态。复制一个精确 ID 后发送测试请求：

```powershell
$body = @{
    model = (Read-Host '模型 ID').Trim()
    messages = @(@{ role = 'user'; content = 'Reply with OK.' })
    max_tokens = 16
} | ConvertTo-Json -Depth 4

Invoke-RestMethod -Uri "$baseUrl/chat/completions" `
    -Method Post -ContentType 'application/json' -Body $body
```

修改网关端口后，重新从总览复制地址；不要猜端口或把固定端口写死到客户端。

## UM 登录与 Duo

- 打开侧栏底部「UM 账号」。首次可跳过登录；调用模型需要可用的 UM 登录状态。
- UM 登录使用本机已安装的 Microsoft Edge；未找到 Edge 时无法打开登录浏览器。
- 输入账号密码登录时，同一桌面实例在后台启动最小化的 Edge，在可信 UMPASS 页面确认表单可唯一识别后自动提交一次；提交后只观察迟到的提示，不重复提交。
- 只有需要确认 Duo 或需要人工接管时，才把 Edge 带到前台。Duo 等待不是失败，请按界面提示在手机上批准，确认后自动继续；需要人工时，在同一登录轮中按提示操作，不要重复点击登录。
- 选择「使用浏览器登录」时，由你在 Edge 中直接填写和操作；这是手动浏览器登录入口，不走后台自动提交。账号密码登录与浏览器登录共用尝试上限和重试时间，达到上限后按提示等待再试。
- 「记住账号和密码」由用户选择。Windows 上验证成功后会使用当前 Windows 用户的 DPAPI 保护保存；更换 Windows 用户、换电脑或凭据损坏时会提示重新登录。不勾选时不保存密码，仍可复用有效登录态。
- 密码被明确拒绝时停止自动重复提交；按总览或侧栏提示更新账号密码或继续人工处理。

## 退出托盘

- 关闭主窗口后，应用通常会隐藏到系统托盘，网关继续运行。图标可能在任务栏通知区域，或上箭头展开的隐藏图标中。
- 左键托盘图标恢复窗口，右键打开菜单。要完全退出并停止本实例网关，选择「退出并停止网关」。
- 有在途请求时，默认等待请求完成，期间暂停接收新请求；也可点「取消」或选择「立即中断」。等待超时或取消会恢复接收请求，不会停止网关；选择「立即中断」会截断正在生成的回答。
- 托盘不可用时，关闭主窗口会保留窗口并说明原因；已隐藏后图标丢失会尝试恢复，恢复失败则最小化到任务栏，网关继续运行。
- 应用不会自动注册开机自启；需要时在「设置 → 常规」手动开启「随 Windows 登录自启」。

## 限制与隐私

### 当前限制

- 面向 Windows x64 本机使用；每个桌面实例只管理一个 UM 账号，不是多账号池，也不是对外分享网关。桌面实例只绑定本机回环地址，不接管本机 `8000/8001` 或云端 `8002/8003`。
- 使用真实网关，不含演示数据；模型调用会消耗 UM 用量，并取决于账号权限和上游状态。
- 此版本供试用。升级前请备份数据，反馈问题时请隐去账号、密钥和本机路径。
- 旧 Chat2API 数据不会被扫描、迁移或删除；保留旧目录，避免混用两套安装。

### 检查和安装更新

1. 在「设置 → 关于」查看版本，点击「检查更新」。首次安装候选版默认选中「预览版」，可同时接收候选版和正式版。「稳定版」只接收正式版。更新来自 [UM2API 的 GitHub Releases](https://github.com/dacintliaoyuan/UM2API/releases)。
2. 开启「自动检查更新」后，每天最多自动检查一次。自动检查只会提醒。可先阅读版本说明再点「下载更新」，也可以点「稍后提醒」，24 小时内不会再自动提醒这个版本，仍可手动检查。
3. 应用先用内置公钥验证更新清单的 Ed25519 签名，再核对下载文件的大小和 SHA-256。安装版和便携版各自下载对应文件。选择「移除并稍后提醒」会同时清理已下载的更新包。
4. 点击「确认安装并重启」后，网关暂停接收新请求，等待在途请求结束。等待时可取消安装。新版未能确认启动时，应用会尝试恢复原版本。如果无法确认文件完整性，请保留原目录和备份，从发行页重新下载。

更新清单 `UM2API-update.json` 和签名 `UM2API-update.json.sig` 供应用内更新使用，无需手动安装。

### 数据位置与隐私

- 安装版程序默认位于 `%LOCALAPPDATA%\Programs\UM2API`，用户数据根为 `%LOCALAPPDATA%\UM2API`；卸载保留用户数据。便携版在同目录存在普通文件 `portable.flag` 时，把数据放在程序旁的 `data/`。
- 数据根保存设置、凭据（若记住）、控制令牌、登录令牌、Edge 登录资料、登录历史、用量账本、运行日志和可选临时正文；`logs/` 保存桌面监督日志。临时正文默认关闭，可在「设置 → 数据与隐私」控制保留和删除。
- 移动或备份便携版时同时保留 `portable.flag` 和 `data/`；不要把已使用的便携目录、数据根、日志或凭据发给他人。
- 日志、账本、令牌、浏览器资料和本机数据可能包含隐私信息；不要提交、上传或公开分享。桌面实例只供本机使用，不要将回环网关直接暴露到公网；公开分享或对外提供服务前，先确认 UM 账号、上游条款和数据边界。

## 排查

| 现象 | 先检查 | 处理 |
| --- | --- | --- |
| 找不到安装包或校验文件 | 是否打开了 `v1.0.0-rc.2` 的发行页 | 展开 **Assets**，找到安装程序或便携 ZIP 和 `SHA256SUMS.txt`。若只看到 Source code，请勿用源码压缩包代替安装包。 |
| 客户端连接被拒绝 | 总览的网关状态、模型 API 地址和端口 | 确认网关正在运行，重新从总览复制地址；改端口后同步更新客户端。 |
| 返回 `401` 或 `403` | 总览的访问要求和 UM 登录状态 | 按要求配置调用密钥（如需要），再检查或恢复 UM 登录。 |
| 模型不存在或参数错误 | 模型 ID 是否来自当前目录 | 重新读取 `/v1/models`，复制精确 ID；确认账号权限与上游状态。 |
| 登录停在 Duo 或要求人工 | 界面提示和 Edge 窗口 | Duo 在手机上批准，不重复发起；需人工时按「继续登录」或「使用浏览器登录」在 Edge 中处理。 |
| 已保存凭据不可用 | 是否换了 Windows 用户或电脑，或凭据损坏 | 在当前 Windows 用户下重新录入账号密码并保存；必要时清除旧凭据。 |
| 关窗后程序还在 | 托盘图标是否在通知区或隐藏图标中 | 右键托盘选择「退出并停止网关」；托盘不可用或图标丢失时按界面提示恢复窗口。 |
| 卸载后数据还在 | 安装版会保留用户数据 | 先在托盘退出，再备份或自行删除 `%LOCALAPPDATA%\UM2API`。 |
| 找不到旧 Chat2API 数据 | 是否期待自动迁移 | 不会迁移；保留旧目录，不要混用两套安装。 |
| 检查更新失败 | 「设置 → 关于」中的具体提示 | 检查能否连接 GitHub。遇到访问频率限制请稍后再试。签名或文件校验失败时停止安装，重新从发行页下载。 |
| 安装版和便携版不能同时打开 | 单实例限制 | 先从托盘退出并等待网关停止，再切换版本。 |

## 开发运维

普通用户无需本节。桌面程序、既有本机源码路线和云端路线彼此独立；源码开发与验收不替代最终候选包的实机验收。

### 桌面开发

- 构建、测试、隔离数据和原生窗口验收见 [desktop/README.md](desktop/README.md) 与[桌面构建、预览与安全重启](docs/agents/desktop-preview.md)。
- 桌面 crate 为 `desktop/`，二进制为 `um-desktop`，不在 `rust/` workspace 内；Windows 发行包内程序名为 `UM2API.exe`，网关为 `um-gateway.exe`。桌面 crate 声明 Rust `1.95` 并需要 Windows 构建工具。
- 从仓库根构建同版本的开发网关和桌面程序：

```powershell
cargo build --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
cargo build --locked -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop
$env:UM_DESKTOP_GATEWAY_BIN = (Resolve-Path 'rust/target/debug/um-gateway-candidate.exe').Path
.\desktop\target\debug\um-desktop.exe
```

桌面程序管理自己的回环实例，不接管本机 `8000/8001` 或云端 `8002/8003`。开发构建会读取本机配置；隔离演练请使用 [desktop/README.md](desktop/README.md) 中的脚本。

### 既有本机与云端路线

- 本机 `8000/8001` 源码部署、核验和恢复：[本机网关运维](docs/agents/local-gateway.md)、[本机 UM 流程](docs/local-um-flows.md)。
- 云端 `8002/8003` 控制台与分享 API：[um-cloud-deploy/README.md](um-cloud-deploy/README.md)、[SHARING.md](SHARING.md)、[云端 onboarding](docs/agents/cloud-onboarding.md)。旧 Windows 本机分享链已退役。
- 架构、产品与设计边界：[GLOSSARY.md](GLOSSARY.md)、[PRODUCT.md](PRODUCT.md)、[DESIGN.md](DESIGN.md)、[ADR 0016](docs/adr/0016-retire-local-web-console.md)、[ADR 0018](docs/adr/0018-desktop-gpui-kit-and-six-page-architecture.md)、[ADR 0019](docs/adr/0019-desktop-um-account-change-and-sign-out.md)、[ADR 0020](docs/adr/0020-desktop-temporary-content-capture.md)、[ADR 0021](docs/adr/0021-desktop-gateway-maintenance.md)。
- 规划、进度与发行说明：[UM2API v1.0.0 总体规划](docs/um2api-v1/README.md)、[决策记录](docs/um2api-v1/decisions.md)、[进度记录](docs/um2api-v1/progress.md)、[RC.2 发行说明](https://github.com/dacintliaoyuan/UM2API/releases/tag/v1.0.0-rc.2)。

### 仓库与验证

- `desktop/` 为独立桌面程序；`rust/` 为网关与控制台生产实现；`web/` 为 TypeScript/Vite 前端；`scripts/` 与 `lib/` 为部署、启动、核验和检查脚本；`share/` 与 `um-cloud-deploy/` 为云端分享链与 Linux 部署工具；`docs/`、`tests/`、`assets/` 分别为文档、回归测试和图标源文件。
- 文档与行尾检查（仓库根）：`python scripts/check_line_endings.py`、`python scripts/check_docs_references.py`、`git -c core.whitespace=cr-at-eol diff --check`。
- 完整门禁入口为 `scripts/check.sh`，首次使用可先运行 `bash scripts/install-hooks.sh`。桌面测试入口与前端、Python、Rust 单项检查见 [desktop/README.md](desktop/README.md)、[web/README.md](web/README.md) 与 [scripts/check.sh](scripts/check.sh)；真实 UM、干净机和正式发行仍需单独验收。

## 致谢与许可

当前桌面程序使用 GPUI Kit（`longbridge/gpui-kit`）和随 crate 提供的 Lucide 图标，感谢 GPUI Kit、Lucide、MiSans、JetBrains Mono 等项目的作者与贡献者。

第三方代码、字体和图标的许可证与声明保留在各自目录。

- [web/LICENSE](web/LICENSE)
- [第三方组件与归属说明](THIRD_PARTY_NOTICES.md)
- [字体与第三方声明](web/public/fonts/NOTICE.txt)、[MiSans 许可证](web/public/fonts/MiSans-license.pdf)、[JetBrains Mono 许可证](web/public/fonts/jetbrains-mono/OFL.txt)
- [rolling-number 许可证原文](web/public/licenses/rolling-number.txt)
- [控制台图标源说明](assets/console-icon-source/README.md)、[云端图标源说明](assets/cloud-console-icon-source/README.md)
- [桌面图标来源与许可证说明](desktop/README.md#图标)

### 第三方与许可范围

- 根目录 [LICENSE](LICENSE) 是标准 MIT 原文，版权行为 `Copyright (c) 2026 UM2API contributors`，仅覆盖项目自有且有权按 MIT 许可的部分。它不覆盖也不改变历史 `chat2api` 归属、[web/LICENSE](web/LICENSE) 的既有版权声明，以及任何第三方代码、字体、图标和许可原文。
- 第三方 Rust crates、GPUI Kit、Lucide、MiSans、JetBrains Mono、rolling-number、历史来源和权属尚未确认的材料，仍按各自原目录、[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) 和发行包实际随附的声明保留；不得把根 MIT 解释为全仓或所有资产的统一许可。
- 安装目录和便携版文件夹内的 `ThirdParty.zip` 收录项目许可、第三方声明、许可原文与 `manifest.json`。各项材料适用的许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) 和随包原文。
