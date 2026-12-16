# UM2API

简体中文 | [English](README_EN.md)

UM2API 让 Windows 上的 UM 用户在自己的电脑上运行一个模型网关，再把常用客户端的 Base URL 指向它。网关负责和 UM 上游通信，并在需要时帮助完成或恢复 UM 登录。

**当前还没有可下载的安装包或便携包。** 请先分清下面三种状态，避免把开发预览或首发计划当成已经交付的产品。

## 现在可用、开发预览与首发目标

| 状态 | 当前是什么 | 现在能做什么 |
| --- | --- | --- |
| 现在可用 | 从源码部署的本机网关（8000）与本机网页控制台（8001） | 按本文“快速开始”构建和启动，再用客户端连接 `8000` |
| 开发预览 | `desktop/` 中的 GPUI 桌面应用，默认使用独立端口 `7999` | 从源码构建并试用六页控制台、托盘和独立本机网关；尚未打包 |
| 首发目标 | Windows x64 安装包与便携包，尚未交付 | 无需开发工具安装或解压、首次登录、受保护凭据存储和更新都在目标范围内，目前不能当作已可用功能 |

本机网页控制台 `8001` **尚未退役**，仍是当前可用的日常入口，也是桌面版的兜底。桌面 GPUI 应用仍需完成功能对等和实机验收，详见 [ADR 0016](docs/adr/0016-retire-local-web-console.md) 和 [本机 Web 退役范围](docs/um2api-v1/web-retirement.md)。

## 快速开始

### 1. 获取源码与准备环境

当前请使用 `git clone` 获取本仓库，并保留 `.git` 目录；一键部署脚本需要读取当前提交。本页不提供尚不存在的发行下载地址。

默认的一键部署需要：

- Windows x64 和 Git；
- Rust 工具链与 Cargo；
- Node.js 与 npm；
- 用于 UM 登录的 Microsoft Edge；
- PowerShell 7（`pwsh`）推荐；缺少 `pwsh` 时，根目录批处理会回退到 Windows PowerShell。

普通使用不需要 Python。Python 只用于部分仓库测试和开发脚本。

### 2. 准备 UM 登录

首次使用当前本机 `8000/8001` 路线时，可在仓库根运行：

```powershell
pwsh -NoProfile -File scripts/Set-LocalUmCredentials.ps1
```

按提示输入 UM 账号和密码。该脚本会让密码在输入时可见，方便核对；它会把账号密码**明文**保存在 `%LOCALAPPDATA%\Chat2API\credentials.json`，并限制为当前用户读写。这个文件不是 Windows 受保护凭据存储，请不要同步、分享或提交这个文件。若 `8000` 已在运行，修改后需要重启它才会加载新凭据。

如果不保存账号密码，也可以复用网关自己已有的登录令牌 `chat2api/token.json` 或专用登录资料 `chat2api/.edge-profile`；网关不会读取日常 Edge 的登录状态。缺少可用凭据或网关专用登录资料时，一键部署会按普通验收失败处理并以退出码 `1` 返回，本次不会安装或切换 `8001` 控制台，升级前已有旧实例也会保持原状。请先用 `scripts/Set-LocalUmCredentials.ps1` 保存凭据或准备已有网关资料，再重新运行。只有明确 UM 上游暂时不可用时，部署才会进入 `pending_um`（发布记录为 `paused_um`）、以退出码 `2` 返回并保留候选，之后可用 `-Resume $batch` 继续（见下一步）。

### 3. 一键部署本机 8000/8001

在仓库根双击 `一键部署本机网关.bat`，或运行：

```powershell
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1
```

脚本会构建并暂存 Rust 网关、控制台和本机页面，安装并启动候选 `8000`，向它发送一条真实短请求做验收；通过后再安装并启动 `8001`，创建或修复桌面上的“本地控制台”快捷方式，并打开 `http://127.0.0.1:8001/`。这条验收请求可能产生少量 UM 用量。

如果部署因 UM 暂时不可用而暂停，它会保留候选并以退出码 `2` 返回，输出会给出形如 `local-release-YYYYMMDD-HHMMSS-PID` 的批次名（日期、时间和进程号均为实际数字）。待暂停记录中的登录或网络问题恢复后，在仓库根运行，按提示输入输出中的实际批次名：

```powershell
$batch = Read-Host '批次名'
pwsh -NoProfile -File scripts/deploy-local-gateway.ps1 -Resume $batch
```

候选网关和控制台验收期间的实际结果会写入发布记录，验收通过后记录即写为通过，后续创建或修复桌面快捷方式失败可能令脚本报错退出，但不会改写该记录。请先按输出中的记录路径检查，不要直接覆盖运行目录。

### 4. 日常启动与打开控制台

日常双击桌面的“本地控制台”快捷方式，或运行：

```powershell
pwsh -NoProfile -File scripts/Open-GatewayConsole.ps1
```

该入口会启动或复用 `8001`，并打开本机网页控制台。`8001` 不是模型 API。若 `8000` 没有运行，可在控制台总览中点“启动”，或在仓库根运行：

```powershell
pwsh -NoProfile -File invoke-gateway-service.ps1 -Key chat2api -Action Start
```

需要停止本机网关时使用：

```powershell
pwsh -NoProfile -File invoke-gateway-service.ps1 -Key chat2api -Action Stop
```

### 5. 开发入口

只开发或预览网页控制台：

```powershell
cd web
npm ci
npm run dev
```

开发服务监听 `http://127.0.0.1:5173`，完整前端门禁见 [web/README.md](web/README.md)。

试用桌面开发预览时，先在仓库根构建同版本的网关候选程序和桌面程序：

```powershell
cargo build --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
cargo build --locked -j 2 --manifest-path desktop/Cargo.toml --bin um-desktop
$env:UM_DESKTOP_GATEWAY_BIN = (Resolve-Path 'rust/target/debug/um-gateway-candidate.exe').Path
.\desktop\target\debug\um-desktop.exe
```

桌面 crate 声明 Rust `1.95`，并需要 Windows 构建工具。它管理自己的回环实例，默认端口 `7999`，不会接管 `8000/8001`。隔离资料、原生窗口和托盘验收命令见 [desktop/README.md](desktop/README.md) 与 [桌面构建、预览与安全重启](docs/agents/desktop-preview.md)。

## 先读

| 要知道 | 读 |
| --- | --- |
| 当前可用、开发预览与首发目标 | [UM2API v1.0.0 总体规划](docs/um2api-v1/README.md)、[进度记录](docs/um2api-v1/progress.md)、[首次运行与退出调查](docs/um2api-v1/runtime-study.md) |
| 项目约定与开发入口 | [AGENTS.md](AGENTS.md)、[编码标准](CODING_STANDARDS.md) |
| 领域词汇与产品边界 | [GLOSSARY.md](GLOSSARY.md)、[PRODUCT.md](PRODUCT.md)、[DESIGN.md](DESIGN.md) |
| 本机网关运维 | [本机网关运维](docs/agents/local-gateway.md)、[本机 UM 流程](docs/local-um-flows.md) |
| 桌面开发预览 | [desktop/README.md](desktop/README.md)、[桌面构建、预览与安全重启](docs/agents/desktop-preview.md) |
| 云端部署与分享 | [um-cloud-deploy/README.md](um-cloud-deploy/README.md)、[SHARING.md](SHARING.md) |
| 接口与实现契约 | [docs/rust-contract.md](docs/rust-contract.md)、[rust/README.md](rust/README.md) |

## 角色与入口

| 角色 | 常用入口 | 当前状态 |
| --- | --- | --- |
| 本机网关与控制台 | `一键部署本机网关.bat`、`scripts/Open-GatewayConsole.ps1`、`invoke-gateway-service.ps1` | 当前可用，需从源码构建；生产页为 `web/dist` |
| 桌面开发预览 | `desktop/` 的 `um-desktop`，默认回环端口 `7999` | 可从源码构建；尚未打包 |
| 云端控制台与分享 API | `um-cloud-deploy/`，控制台 `8002`、分享网关 `8003` | 独立高级路线，不随本机部署启用 |
| 首发发行包 | `UM2API-Setup-x64.exe`、`UM2API-Windows-x64.zip` | 目标名称，尚未交付，不提供下载地址 |

## 登录 UM

### 当前本机 8000/8001

本机网关 `8000` 启动时会读取启动器注入的 UM 账号密码，或复用网关自己的登录令牌 `chat2api/token.json` 与专用登录资料 `chat2api/.edge-profile`，不使用日常 Edge 配置。打开 `http://127.0.0.1:8001/` 后，在总览查看“UM 登录”状态：

- 点“检查并按需登录”会先核验当前登录；有效时不打开窗口，需要时再启动登录；
- 点“强制重新登录（可见窗口）”会在本机打开 Edge，由你在 UMPASS 页面完成登录；
- 如果出现 Duo 提示，请在手机上批准；需要人工接管时，按页面提示在可见 Edge 中完成；
- 登录成功后，网关会把会话令牌保存到 `chat2api/token.json`，并继续使用 `chat2api/.edge-profile`；会话过期、被撤销或需要再次验证时，仍需重新登录。

### 桌面开发预览

首次启动可以暂时跳过登录，进入总览后再从侧栏底部的账号入口登录。可以输入 UM 账号和密码，也可以选择“使用浏览器登录”。桌面预览一次只管理一个 UM 账号。

当前“记住账号和密码”仍会在 `%LOCALAPPDATA%\Chat2API\credentials.json` 中明文保存，仅限当前用户读写；这不是 Windows 受保护凭据存储。取消勾选时不会保存密码，但有效的 UM 登录态仍可复用。首发目标才是改用 Windows 受保护凭据存储，并验证凭据不可用时的重新登录流程。

## 确认 URL 与模型

### 先分清两个地址

| 场景 | 模型 API Base URL | 说明 |
| --- | --- | --- |
| 当前本机 `8000/8001` | `http://127.0.0.1:8000/v1` | 本机网页控制台的“模型与设置”页在“接入信息”卡片中显示并可复制 |
| 桌面开发预览 | `http://127.0.0.1:<当前端口>/v1` | 默认端口 `7999`；总览有两个复制按钮，托盘也能复制 |
| Claude Code / Anthropic Messages | `http://127.0.0.1:8000` 或当前桌面端口 | 使用不带 `/v1` 的网关地址，由客户端追加 `/v1/messages` |

复制后先检查四点：

1. 主机必须是 `127.0.0.1`，协议是 `http`；
2. 端口必须是实际网关端口，通常是 `8000`（当前本机部署）或 `7999`（桌面开发预览）；
3. 不要把控制台地址 `8001` 填进模型客户端；
4. OpenAI 兼容客户端通常需要正好一个 `/v1`，不要出现 `/v1/v1`。

桌面总览的“复制网关地址”复制 `http://127.0.0.1:<port>`，“复制模型 API 地址”复制带 `/v1` 的地址；托盘菜单也分别提供“复制 API 地址”和“复制 API 地址 (/v1)”。端口在设置中修改后，以当前实例实际显示的地址为准。

### 用 `/v1/models` 核对模型

在 PowerShell 中请求模型目录：

```powershell
Invoke-RestMethod 'http://127.0.0.1:8000/v1/models'
```

桌面开发预览把端口改为 `7999`（或你实际设置的端口）。如果启动网关时设置了本机调用密钥，需要带同一个 Bearer：

```powershell
Invoke-RestMethod 'http://127.0.0.1:8000/v1/models' -Headers @{
    Authorization = 'Bearer <调用密钥>'
}
```

返回 HTTP `200` 且列出模型 ID，说明网关可达并能读取模型目录。客户端里的模型 ID 应使用返回列表中的值，不要自行猜测。`200` 不证明每个模型都能完成推理；实际使用时请再发一条短请求验证。

本机网关默认不要求调用密钥；只有启动进程前设置了非空 `CHAT2API_LOCAL_API_KEY` 时，才要求 `Authorization: Bearer <调用密钥>`（或兼容路由上的 `X-Api-Key`）。控制台不会显示密钥值。若没有设置这个环境变量，就不需要额外填写密钥；若客户端强制要求非空值，仅对本机回环地址填一个占位值即可。

## 客户端接入示例

通用 OpenAI 兼容客户端填写：

| 设置项 | 值 |
| --- | --- |
| Base URL | `http://127.0.0.1:8000/v1`（桌面预览为当前端口，默认 `7999`） |
| API Key | 未设置 `CHAT2API_LOCAL_API_KEY` 时留空或填任意非空占位值；已设置时填同一个密钥 |
| 模型 ID | 从 `/v1/models` 返回的列表中选择 |

发送一条最小请求：

```powershell
$body = @{
    model = '<从 /v1/models 返回的模型 ID>'
    messages = @(@{ role = 'user'; content = 'Reply with OK.' })
    max_tokens = 16
} | ConvertTo-Json -Depth 4

Invoke-RestMethod 'http://127.0.0.1:8000/v1/chat/completions' `
    -Method Post -ContentType 'application/json' -Body $body
```

如果网关要求本机调用密钥，把请求改为：

```powershell
Invoke-RestMethod 'http://127.0.0.1:8000/v1/chat/completions' `
    -Method Post -ContentType 'application/json' -Body $body `
    -Headers @{ Authorization = 'Bearer <调用密钥>' }
```

本机网关还提供 OpenAI Responses 的 `/v1/responses` 与 Anthropic Messages 的 `/v1/messages`。使用 Claude Code 时设置：

```powershell
$env:ANTHROPIC_BASE_URL = 'http://127.0.0.1:8000'
$env:ANTHROPIC_API_KEY = '<调用密钥或 local>'
```

未设置本机调用密钥时，`ANTHROPIC_API_KEY` 可填仅用于本机回环的占位值。模型选择仍以 `/v1/models` 返回的 ID 为准。桌面开发预览的“接入配置”对话框可以复制 OpenAI 兼容、Claude Code、OpenAI SDK 和 `curl` 片段，也可以执行只访问 `<base>/v1/models` 的本机连通自测；它不会修改其他软件的配置。

## 托盘退出与端口

桌面开发预览关闭主窗口后会留在系统托盘，本实例网关继续运行。在任务栏时钟附近或上箭头展开的隐藏图标中找程序图标：左键恢复窗口，右键打开菜单。需要完全退出时，在托盘菜单选择“退出并停止网关”。有在途请求时默认等待完成，也可以取消或明确中断；等待超时后会恢复接收请求。若托盘不可用，关闭窗口会保留主窗口并说明原因。

当前 `8001` 是浏览器控制台，没有托盘；需要停止服务时，用控制台维护操作或 `invoke-gateway-service.ps1`。

| 端口 | 用途 | 说明 |
| --- | --- | --- |
| `8000` | 当前本机模型 API 网关 | 只监听回环地址，客户端连接这里 |
| `8001` | 当前本机网页控制台 | 浏览器管理页面，不是模型 API |
| `7999` | 桌面开发预览的默认模型 API 端口 | 独立实例，可在设置中修改 |
| `7998`、`7997` | 桌面测试与隔离实例的回环端口 | 供开发验收使用，不是日常入口 |
| `5173` | 网页前端开发服务 | 仅开发使用 |
| `8002`、`8003` | 云端控制台与分享网关 | 与本机 `8000/8001` 分开 |

## 最小故障排查

| 现象 | 先检查什么 | 处理 |
| --- | --- | --- |
| 客户端连接被拒绝 | 网关是否在监听；桌面预览是否已启动本实例网关 | 启动 `8000` 或桌面实例；检查端口是否与复制地址一致 |
| 打开 `8001` 失败或显示 404 | `8001` 进程、`web/dist` 和发布记录 | 运行 `scripts/Open-GatewayConsole.ps1`，或运行 `scripts/verify-local-release.ps1` |
| 返回 `401` 或 `403` | 本机调用密钥是否设置，UM 登录是否有效 | 客户端带同一个 Bearer；在控制台完成按需登录或可见 Edge 登录 |
| `/v1/models` 返回 `404` | URL 是否多写或漏写 `/v1`，是否误用了 `8001` | 改回实际的 `http://127.0.0.1:<网关端口>/v1/models` |
| 模型不存在或参数错误 | 模型 ID 是否来自最新 `/v1/models` | 刷新模型目录，复制列表中的精确 ID |
| 登录等待 Duo 或需要人工操作 | 是否需要本人确认或可见 Edge | 在手机上批准 Duo，或按提示打开可见 Edge 完成登录 |
| 部署因 UM 暂时不可用暂停 | 登录状态、UM 网络和发布批次名 | 待暂停记录中的登录或网络问题恢复后，先运行 `$batch = Read-Host '批次名'` 输入输出中的批次名，再运行 `pwsh -NoProfile -File scripts/deploy-local-gateway.ps1 -Resume $batch` |
| 端口被占用 | 实际监听进程和地址 | 在控制台查看原因；不要按进程名批量结束无关程序 |

查看本机监听：

```powershell
Get-NetTCPConnection -State Listen -LocalPort 8000,8001,7999 -ErrorAction SilentlyContinue |
    Select-Object LocalAddress,LocalPort,OwningProcess
```

更详细的发布核验和时间线见 [本机网关运维](docs/agents/local-gateway.md)。

## 隐私与数据

- 本机网关只监听回环地址，不向公网开放 `8000`、`8001` 或 `7999`。模型请求会发往 UM 上游，登录会访问 UM 的 UMPASS/Duo 页面。
- 运行账本、日志、登录记录和浏览器资料保存在本机：当前部署使用仓库根下的 `data/`、`chat2api/token.json`、`chat2api/.edge-profile` 与当前服务日志 `chat2api/chat2api.log`；桌面预览使用 `%LOCALAPPDATA%\Chat2API` 下的本实例目录和日志目录。它们不属于源码，不要提交或分享。
- 当前本机登录使用的账号密码文件，以及桌面预览的“记住账号和密码”，仍是明文凭据文件，仅限当前用户读写。首发目标才是 Windows 受保护凭据存储，尚未完成。不要把凭据文件、浏览器资料、登录令牌或完整账本发给别人。
- 桌面预览的普通诊断和导出会脱敏账号、密码、密钥和认证令牌；临时正文记录默认关闭，开启时有明确提示和自动停止时间。运行日志和请求元数据仍会记录模型、时间和结果，提交问题前请先检查内容。
- 不要公开分享 `data/`、`profile/`、`tmp/`、`output/`、`chat2api/token.json`、`chat2api/.edge-profile`、`chat2api/chat2api.log`、`web/dist*` 或 `%LOCALAPPDATA%\Chat2API` 下的运行资料。

## 云端部署

云端控制台与分享 API 是独立的高级部署路线，使用 Linux 云机上的 `8002/8003`，不随本机 `8000/8001` 或桌面预览启用。安装、更新、回滚、分享 Key 和 Cloudflare 边界见 [um-cloud-deploy/README.md](um-cloud-deploy/README.md) 与 [SHARING.md](SHARING.md)。仅受信任的同事可阅读[云端 onboarding](docs/agents/cloud-onboarding.md)。

## 高级运维导航

| 要做什么 | 读 |
| --- | --- |
| 部署、核验、恢复本机 `8000/8001` | [本机网关运维](docs/agents/local-gateway.md)、[本机 UM 流程](docs/local-um-flows.md) |
| 开发或验收桌面 GPUI 预览 | [desktop/README.md](desktop/README.md)、[桌面构建、预览与安全重启](docs/agents/desktop-preview.md) |
| 开发或门禁检查前端 | [web/README.md](web/README.md)、[scripts/check.sh](scripts/check.sh) |
| 查看 Rust 实现与契约 | [rust/README.md](rust/README.md)、[docs/rust-contract.md](docs/rust-contract.md) |
| 查看架构决策 | [ADR 0016](docs/adr/0016-retire-local-web-console.md)、[ADR 0018](docs/adr/0018-desktop-gpui-kit-and-six-page-architecture.md)、[ADR 0019](docs/adr/0019-desktop-um-account-change-and-sign-out.md)、[ADR 0020](docs/adr/0020-desktop-temporary-content-capture.md)、[ADR 0021](docs/adr/0021-desktop-gateway-maintenance.md) |
| 查看首发规划、风险和未验证范围 | [UM2API v1.0.0 总体规划](docs/um2api-v1/README.md)、[决策记录](docs/um2api-v1/decisions.md)、[进度记录](docs/um2api-v1/progress.md)、[首次运行与退出](docs/um2api-v1/runtime-study.md) |

## 文件

- `rust/`：Rust 生产实现，`um-gateway` 负责本机 `8000` 和云端 `8003`，`um-console` 负责本机 `8001` 和云端 `8002`。
- `desktop/`：独立的 GPUI Kit 桌面开发预览，二进制为 `um-desktop`，不隶属于 `rust/` workspace。
- `web/`：TypeScript/Vite 前端，按构建角色产出本机与云端控制台页面；生产页 `web/dist`、`web/dist-cloud` 不入库。
- `scripts/` 与 `lib/`：部署、启动、发布核验、端口检查和测试脚本。
- `share/` 与 `um-cloud-deploy/`：云端 broker、分享链与 Linux 部署/回滚工具。
- `docs/`：ADR、运维说明、验收记录和 UM2API v1.0.0 规划；`tests/` 为回归测试；`assets/` 为图标源文件和说明。

## 验证

文档与空白检查（仓库根）：

```powershell
python scripts/check_line_endings.py
python scripts/check_docs_references.py
git -c core.whitespace=cr-at-eol diff --check
```

完整门禁入口是 `scripts/check.sh`，首次使用可先运行 `bash scripts/install-hooks.sh`。以下单项检查从仓库根开始：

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

这些是开发检查命令，不是普通用户安装步骤。真实 UM 登录、真实 Duo 和首发安装包仍需单独验收。

## 开源归属与致谢

早期 `chat2api` 实现基于 Sozbo-Tang/openwebui-chat2api 的修改版，感谢上游作者的探索和工作。当前桌面开发预览使用 GPUI Kit（`longbridge/gpui-kit`）和随 crate 提供的 Lucide 图标，感谢 GPUI Kit、Lucide、MiSans、JetBrains Mono 等项目的作者与贡献者。

现有许可证与第三方代码、字体、图标和声明保留在原目录，原文不作改写：

- [web/LICENSE](web/LICENSE)
- [字体与第三方声明](web/public/fonts/NOTICE.txt)、[MiSans 许可证](web/public/fonts/MiSans-license.pdf)、[JetBrains Mono 许可证](web/public/fonts/jetbrains-mono/OFL.txt)
- [rolling-number 许可证原文](web/public/licenses/rolling-number.txt)
- [控制台图标源说明](assets/console-icon-source/README.md)、[云端图标源说明](assets/cloud-console-icon-source/README.md)
- [桌面图标来源与许可证说明](desktop/README.md#图标)

当前仓库根没有统一的 `LICENSE` 文件，不能把整个仓库笼统称为 MIT。规划中拟对项目有权许可的自有代码采用 MIT，但需先核对代码来源和发行包中的第三方声明，这不构成对全仓无条件改许可的承诺。

## 边界

- 本机 `8000/8001` 与云端 `8002/8003` 独立运行；旧 Windows 本机分享链已退役，云端分享只走 `um-cloud-deploy/` 和 `SHARING.md` 描述的边界。
- Python 本机回滚闭包已退役。某台机器若仍保留 `tmp/python-rollback-<date>.tar.gz` 离线包，它只是该机器的现场备份，不在仓库中，也不是当前安装步骤；见 [ADR 0010](docs/adr/0010-retire-python-rollback.md)。
- 本机生产构建必须显式设置 `CONSOLE_PRODUCTION_BUILD=1`、`CONSOLE_ROLE=local` 和 `CONSOLE_LOCAL_SHARE_RETIRED=1`；云端生产构建对应 `CONSOLE_PRODUCTION_BUILD=1` 和 `CONSOLE_ROLE=cloud`，不要求 `CONSOLE_LOCAL_SHARE_RETIRED=1`。构建守卫会拒绝未经声明的生产目录覆盖，一键部署会先暂存和验收。
- 凭据、运行数据、浏览器资料、日志、账本和构建产物不入库。分享 Key 明文只留在受限交付位置，日志、交接和提交只记录存储类别。
- 推送、合并、打标签和发布都需要维护者明确授权；本页和本地构建不构成自动发布授权。
