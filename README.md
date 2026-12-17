# UM2API

简体中文 | [English](README_EN.md)

UM2API 让 Windows 上的 UM 用户在自己的电脑上运行模型网关。常用客户端把 Base URL 指向本机网关，就能调用模型。网关负责与 UM 通信，并在需要时帮助完成或恢复 UM 登录。

> **Windows x64 本机预览 04** · `1.0.0-preview.4` 于 2026-12-17 在本机完成打包和隔离测试。这是未签名的内部试用版，尚未在 GitHub 发布。

[首次使用](#首次使用) · [客户端接入](#客户端接入) · [限制及隐私](#限制及隐私) · [常见问题](#常见问题) · [开发运维](#开发运维)

## 体验方式

### 现在可用、开发预览与首发目标

| 状态 | 当前是什么 | 现在能做什么 |
| --- | --- | --- |
| 本机预览 04 | Windows x64，私有、未签名、未公开 | 已拿到文件的用户可以按[预览说明](docs/um2api-v1/preview-notes.md)试用。 |
| 源码部署 | 既有本机网关与控制台（`8000/8001`），以及独立的云端路线（`8002/8003`） | 见“开发运维”。这些路线不依赖桌面预览。 |
| 正式发行 | 尚未发布 | 本页不提供下载地址。 |

预览 04 的运行文件和校验文件为 `UM2API-Setup-x64.exe`、`UM2API-Windows-x64.zip` 与 `SHA256SUMS.txt`。安装版和便携版二选一。

预览 04 暂不支持在软件内检查、下载或安装更新。

### 先读

| 要知道 | 读 |
| --- | --- |
| 本机预览 04 的状态、文件和使用边界 | [本地预览 04 说明](docs/um2api-v1/preview-notes.md)、[English notes](docs/um2api-v1/preview-notes.en.md) |
| 用户决策、总体规划、进度与首次运行 | [决策记录](docs/um2api-v1/decisions.md)、[UM2API v1.0.0 总体规划](docs/um2api-v1/README.md)、[进度记录](docs/um2api-v1/progress.md)、[首次运行与退出调查](docs/um2api-v1/runtime-study.md) |
| 本机网页控制台的退役范围 | [本机 Web 退役范围](docs/um2api-v1/web-retirement.md) |
| 项目约定与开发入口 | [AGENTS.md](AGENTS.md)、[编码标准](CODING_STANDARDS.md) |
| 领域词汇与产品边界 | [GLOSSARY.md](GLOSSARY.md)、[PRODUCT.md](PRODUCT.md)、[DESIGN.md](DESIGN.md) |
| 本机网关与 UM 流程 | [本机网关运维](docs/agents/local-gateway.md)、[本机 UM 流程](docs/local-um-flows.md) |
| 桌面构建、预览与安全重启 | [desktop/README.md](desktop/README.md)、[桌面构建、预览与安全重启](docs/agents/desktop-preview.md) |
| 云端部署、分享与 onboarding | [um-cloud-deploy/README.md](um-cloud-deploy/README.md)、[SHARING.md](SHARING.md)、[云端 onboarding](docs/agents/cloud-onboarding.md) |
| 前端与接口契约 | [web/README.md](web/README.md)、[docs/rust-contract.md](docs/rust-contract.md)、[rust/README.md](rust/README.md) |

### 角色与入口

| 角色 | 常用入口 | 当前状态 |
| --- | --- | --- |
| 桌面本机预览 | `UM2API-Setup-x64.exe` 或 `UM2API-Windows-x64.zip` | 预览 04 为私有本机构建；GitHub 尚未发布 |
| 本机网关与网页控制台 | `一键部署本机网关.bat`、`scripts/Open-GatewayConsole.ps1`、`invoke-gateway-service.ps1` | 既有源码路线，不依赖桌面预览 |
| 桌面开发预览 | `desktop/` 中的 `um-desktop` | 供开发和验收使用 |
| 云端控制台与分享 API | `um-cloud-deploy/` | 独立高级路线，不随本机部署启用 |
| 正式发行包 | `UM2API-Setup-x64.exe`、`UM2API-Windows-x64.zip` | 尚未发布，不提供下载地址 |

## 首次使用

拿到预览 04 文件后，先按[本地预览说明](docs/um2api-v1/preview-notes.md)核对 SHA-256。桌面版自带网关，可以独立运行。

### 桌面开发预览

1. 选择安装版或便携版。两个版本都能独立运行。
2. **安装版**运行 `UM2API-Setup-x64.exe`。程序默认安装到 `%LOCALAPPDATA%\Programs\UM2API`，用户数据单独保存在 `%LOCALAPPDATA%\UM2API`。卸载时保留用户数据。
3. **便携版**把 `UM2API-Windows-x64.zip` 完整解压到可写目录，运行 `UM2API.exe`。保留同目录的 `portable.flag` 和 `data`。
4. 首次启动可以暂时跳过登录。需要时再从应用内登录。
5. 关闭窗口后，程序可能按设置隐藏到托盘。需要完全退出时，从托盘菜单退出。
6. 旧 Chat2API 数据不会自动迁移。

预览 04 使用真实网关，不含演示数据。向模型发送请求会计入 UM 用量。

### 登录 UM

在侧栏底部打开「UM 账号」，按提示在应用内登录或选择浏览器登录。

勾选「记住账号和密码」后，Windows 会使用当前用户的 DPAPI 加密保存凭据。如果更换 Windows 用户、电脑或遇到凭据损坏，请重新登录。

本次隔离测试没有覆盖真实 UM 账号登录和全新 Windows 环境。

## 客户端接入

### 确认 URL 与模型

#### 先分清两个地址

- 在总览选择「复制模型 API 地址」。OpenAI 兼容客户端的 Base URL 以 `/v1` 结尾，只需要一个 `/v1`。
- 「复制网关地址」得到的是不带 `/v1` 的根地址，供自行追加协议路径的客户端使用。
- 总览和控制台页面不是模型 API。不要把控制台页面地址填进客户端。
- 按总览的访问要求配置客户端。如果页面提示需要登录，先完成 UM 登录。

#### 用 `/v1/models` 核对模型

下面两个 PowerShell 示例适用于总览显示无需调用密钥的本机实例。把复制的模型 API 地址粘贴到提示框里。如果实例要求密钥，请使用总览里的客户端接入说明。

```powershell
$baseUrl = (Read-Host '粘贴以 /v1 结尾的模型 API 地址').Trim().TrimEnd('/')
(Invoke-RestMethod -Uri "$baseUrl/models").data.id
```

返回的 ID 表示网关能列出这些模型。可用性还取决于账号权限和上游状态。

### 客户端接入示例

| 设置项 | 怎么填 |
| --- | --- |
| Base URL | 总览的「模型 API 地址」，以 `/v1` 结尾 |
| 访问要求 | 按总览实际显示填写 |
| 模型 ID | 从 `/v1/models` 返回的列表中选择 |

在同一个 PowerShell 窗口输入上一步返回的模型 ID，发送一条会计入 UM 用量的测试请求。

```powershell
$body = @{
    model = (Read-Host '模型 ID').Trim()
    messages = @(@{ role = 'user'; content = 'Reply with OK.' })
    max_tokens = 16
} | ConvertTo-Json -Depth 4

Invoke-RestMethod -Uri "$baseUrl/chat/completions" `
    -Method Post -ContentType 'application/json' -Body $body
```

更改网关端口后，重新从总览复制地址。

## 限制及隐私

### 当前限制

- 预览 04 仅供 Windows x64 本机试用，未签名、未公开。
- 本机隔离测试通过了首次安装、覆盖升级、卸载和退出后端口释放。
- 真实账号登录和全新 Windows 环境还没有验证。
- 此版本不提供应用内更新。
- 预览不含模拟数据，真实请求会计入 UM 用量。
- 旧 Chat2API 数据不会迁移到预览 04。

### 托盘退出与端口

- 关闭主窗口可能按设置隐藏到系统托盘，程序可能仍在运行。完全退出请使用托盘菜单。
- 客户端连接地址以总览实际显示为准。不要猜端口，也不要把固定端口写死到配置里。
- 既有本机源码路线使用 `8000/8001`，云端路线使用 `8002/8003`。它们与桌面预览独立运行。

### 隐私与数据

- 安装版的用户数据位于 `%LOCALAPPDATA%\UM2API`。卸载后仍会保留。
- 便携版把 `data` 放在程序旁边。移动或备份时，请同时保留 `portable.flag` 和 `data`。
- Windows 记住登录时，凭据由当前用户 DPAPI 保护。凭据损坏后需要重新登录。
- 日志、账本、令牌、浏览器资料和本机数据都可能包含隐私。不要提交、上传或公开分享。
- 真实调用会消耗 UM 用量。公开分享或对外提供服务前，请先确认数据与账号边界。

## 常见问题

### 最小故障排查

| 现象 | 先检查什么 | 处理 |
| --- | --- | --- |
| GitHub 上找不到下载 | 版本是否已经发布 | 预览 04 仅在本机生成，尚未公开发布。 |
| 想用桌面版，是否要先部署 `8000/8001` | 是否混用了两条路线 | 不需要。桌面预览和既有源码部署相互独立。 |
| 客户端连接失败 | 总览显示的地址、访问要求和网关状态 | 按总览重新填写地址与访问要求，确认网关正在运行并完成 UM 登录。 |
| 返回 `401` 或 `403` | 访问要求与 UM 登录状态 | 按总览要求配置客户端，再检查或恢复 UM 登录。 |
| 模型不存在或参数错误 | 模型 ID 是否来自模型列表 | 重新读取 `/v1/models` 返回的列表，复制精确 ID。 |
| 关闭窗口后程序仍在运行 | 窗口关闭设置与托盘图标 | 程序可能按设置隐藏到托盘。需要退出时，从托盘菜单退出。 |
| 记住的登录失效 | Windows 用户、设备或凭据文件是否发生变化 | 在当前 Windows 用户下重新登录并保存。 |
| 卸载后数据还在 | 使用的版本 | 安装版会保留 `%LOCALAPPDATA%\UM2API` 下的用户数据。 |
| 找不到旧 Chat2API 数据 | 是否期待自动迁移 | 预览 04 不迁移旧数据。请保留旧数据，不要混用两套安装。 |
| 应用内不能更新 | 版本号 | 预览 04 暂不支持应用内更新。 |

更多排障入口见[本机网关运维](docs/agents/local-gateway.md)和[本机 UM 流程](docs/local-um-flows.md)。

## 开发运维

### 当前本机 8000/8001

这是既有的源码部署路线，不是桌面预览的前置条件。它使用本机网关 `8000` 和本机网页控制台 `8001`。`8001` 是浏览器管理页面，不是模型 API。

#### 1. 获取源码与准备环境

使用 `git clone` 获取本仓库，并保留 `.git` 目录。一键部署需要 Windows x64、Git、Rust 与 Cargo、Node.js 与 npm，以及用于 UM 登录的 Microsoft Edge。PowerShell 7（`pwsh`）为推荐项。普通使用不需要 Python。

#### 2. 准备 UM 登录

准备 UM 登录：

```powershell
pwsh -NoProfile -File scripts/Set-LocalUmCredentials.ps1
```

这条源码路线会把凭据保存在 `%LOCALAPPDATA%\Chat2API\credentials.json`，仅供当前用户读写，不是 Windows 受保护凭据存储。详细说明见[本机 UM 流程](docs/local-um-flows.md)。

#### 3. 一键部署本机 8000/8001

一键部署：

```powershell
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1
```

部署会发送一条真实短请求做验收，可能产生 UM 用量。若因 UM 暂时不可用而暂停，按输出取得批次名后继续：

```powershell
$batch = Read-Host '批次名'
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1 -Resume $batch
```

#### 4. 日常启动与打开控制台

日常打开、启动与停止：

```powershell
pwsh -NoProfile -File scripts/Open-GatewayConsole.ps1
pwsh -NoProfile -File invoke-gateway-service.ps1 -Key chat2api -Action Start
pwsh -NoProfile -File invoke-gateway-service.ps1 -Key chat2api -Action Stop
```

部署核验、恢复和发布记录见[本机网关运维](docs/agents/local-gateway.md)。

### 快速开始

#### 5. 开发入口

只开发网页控制台：

```powershell
cd web
npm ci
npm run dev
```

完整前端门禁见 [web/README.md](web/README.md)。

开发或试用桌面程序时，在仓库根构建同版本的网关和桌面程序：

```powershell
cargo build --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
cargo build --locked -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop
$env:UM_DESKTOP_GATEWAY_BIN = (Resolve-Path 'rust/target/debug/um-gateway-candidate.exe').Path
.\desktop\target\debug\um-desktop.exe
```

桌面程序管理自己的回环实例，不接管 `8000/8001`。桌面 crate 声明 Rust `1.95`，并需要 Windows 构建工具。隔离资料和原生窗口验收见 [desktop/README.md](desktop/README.md) 与[桌面构建、预览与安全重启](docs/agents/desktop-preview.md)。

### 云端部署

云端控制台与分享 API 是独立高级路线。它使用 Linux 云机上的 `8002/8003`，不随本机 `8000/8001` 或桌面预览启用。安装、更新、回滚、分享 Key 和 Cloudflare 边界见 [um-cloud-deploy/README.md](um-cloud-deploy/README.md) 与 [SHARING.md](SHARING.md)。仅受信任的同事可阅读[云端 onboarding](docs/agents/cloud-onboarding.md)。

### 高级运维导航

| 要做什么 | 读 |
| --- | --- |
| 部署、核验、恢复本机 `8000/8001` | [本机网关运维](docs/agents/local-gateway.md)、[本机 UM 流程](docs/local-um-flows.md) |
| 开发或验收桌面 GPUI 预览 | [desktop/README.md](desktop/README.md)、[桌面构建、预览与安全重启](docs/agents/desktop-preview.md) |
| 开发或门禁检查前端 | [web/README.md](web/README.md)、[scripts/check.sh](scripts/check.sh) |
| 查看 Rust 实现与契约 | [rust/README.md](rust/README.md)、[docs/rust-contract.md](docs/rust-contract.md) |
| 查看架构决策 | [ADR 0016](docs/adr/0016-retire-local-web-console.md)、[ADR 0018](docs/adr/0018-desktop-gpui-kit-and-six-page-architecture.md)、[ADR 0019](docs/adr/0019-desktop-um-account-change-and-sign-out.md)、[ADR 0020](docs/adr/0020-desktop-temporary-content-capture.md)、[ADR 0021](docs/adr/0021-desktop-gateway-maintenance.md) |
| 查看首发规划、风险和未验证范围 | [UM2API v1.0.0 总体规划](docs/um2api-v1/README.md)、[决策记录](docs/um2api-v1/decisions.md)、[进度记录](docs/um2api-v1/progress.md)、[首次运行与退出](docs/um2api-v1/runtime-study.md) |

### 文件

- `rust/`：Rust 生产实现。`um-gateway` 负责本机 `8000` 和云端 `8003`，`um-console` 负责本机 `8001` 和云端 `8002`。
- `desktop/`：独立的 GPUI Kit 桌面程序，二进制为 `um-desktop`，不隶属于 `rust/` workspace。
- `web/`：TypeScript/Vite 前端，按构建角色产出本机与云端控制台页面。生产页不入库。
- `scripts/` 与 `lib/`：部署、启动、发布核验、端口检查和测试脚本。
- `share/` 与 `um-cloud-deploy/`：云端 broker、分享链与 Linux 部署、回滚工具。
- `docs/`：ADR、运维说明、验收记录和 UM2API v1.0.0 规划。`tests/` 为回归测试，`assets/` 为图标源文件和说明。

### 验证

文档与空白检查（仓库根）：

```powershell
python scripts/check_line_endings.py
python scripts/check_docs_references.py
git -c core.whitespace=cr-at-eol diff --check
```

完整门禁入口是 `scripts/check.sh`。首次使用可先运行 `bash scripts/install-hooks.sh`。以下单项检查从仓库根开始：

```powershell
# 前端
Push-Location web
try {
    npm run check:cloud-console
    npm run check:um
}
finally {
    Pop-Location
}

# Python 回归（仓库根）
python -m unittest discover -s tests -p "test_*.py"

# Rust 网关与控制台（仓库根，串行）
bash scripts/check-rust.sh

# 桌面开发预览（仓库根）
python scripts/check_desktop_clipboard.py
$env:CARGO_INCREMENTAL = '0'
cargo test -j 2 --manifest-path desktop/Cargo.toml --lib --tests
```

这些是开发检查命令，不是普通用户安装步骤。真实账号、干净机和正式发行仍需单独验收。

## 开源归属与致谢

早期 `chat2api` 实现基于 Sozbo-Tang/openwebui-chat2api 的修改版，感谢上游作者的探索和工作。当前桌面程序使用 GPUI Kit（`longbridge/gpui-kit`）和随 crate 提供的 Lucide 图标，感谢 GPUI Kit、Lucide、MiSans、JetBrains Mono 等项目的作者与贡献者。

现有许可证与第三方代码、字体、图标和声明保留在原目录，原文不作改写：

- [web/LICENSE](web/LICENSE)
- [字体与第三方声明](web/public/fonts/NOTICE.txt)、[MiSans 许可证](web/public/fonts/MiSans-license.pdf)、[JetBrains Mono 许可证](web/public/fonts/jetbrains-mono/OFL.txt)
- [rolling-number 许可证原文](web/public/licenses/rolling-number.txt)
- [控制台图标源说明](assets/console-icon-source/README.md)、[云端图标源说明](assets/cloud-console-icon-source/README.md)
- [桌面图标来源与许可证说明](desktop/README.md#图标)

当前仓库根没有统一的 `LICENSE` 文件，不能把整个仓库笼统称为 MIT。规划中拟对项目有权许可的自有代码采用 MIT，但需先核对代码来源和发行包中的第三方声明，这不构成对全仓无条件改许可的承诺。

### 边界

- 本机 `8000/8001` 与云端 `8002/8003` 独立运行。旧 Windows 本机分享链已退役，云端分享只走 `um-cloud-deploy/` 和 `SHARING.md` 描述的边界。
- Python 本机回滚闭包已退役。某台机器若仍保留 `tmp/python-rollback-<date>.tar.gz` 离线包，它只是该机器的现场备份，不在仓库中，也不是当前安装步骤；见 [ADR 0010](docs/adr/0010-retire-python-rollback.md)。
- 本机生产构建必须显式设置 `CONSOLE_PRODUCTION_BUILD=1`、`CONSOLE_ROLE=local` 和 `CONSOLE_LOCAL_SHARE_RETIRED=1`。云端生产构建对应 `CONSOLE_PRODUCTION_BUILD=1` 和 `CONSOLE_ROLE=cloud`，不要求 `CONSOLE_LOCAL_SHARE_RETIRED=1`。构建守卫会拒绝未经声明的生产目录覆盖，一键部署会先暂存和验收。
- 凭据、运行数据、浏览器资料、日志、账本和构建产物不入库。分享 Key 明文只留在受限交付位置，日志、交接和提交只记录存储类别。
- 推送、合并、打标签和发布都需要维护者明确授权。本页和本地构建不构成自动发布授权。
