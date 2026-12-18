# 在 Windows x64 构建与离线核对发行包

两个包使用同一份桌面程序和网关。安装版默认放在 `%LOCALAPPDATA%\Programs\UM2API`，数据放在 `%LOCALAPPDATA%\UM2API`。便携版要把整个 `UM2API` 文件夹解压到可写位置，保留 `portable.flag`，数据在同级的 `data` 中。安装目录不能位于便携版目录或其子目录。两种版本共用一个运行实例。切换版本前，从托盘退出并等待网关停止。

默认流程在本机生成安装版、便携版与 `SHA256SUMS.txt`，不自动签名或发布。请使用干净的候选源码和独立输出目录，避免将已使用的程序目录、用户数据或登录资料打包。真实模型请求会计入 UM 用量。

## 两个入口

- `--build 5` 保留本机预览 5 的旧流程，仍允许 `--inventory` 生成的显式盘点清单，并沿用对应预览编号的随包说明；其他构建号直接拒绝。
- `--version <版本>` 用于后续预览、RC 和正式候选。版本必须是不带 `v` 前缀、无构建元数据的 `MAJOR.MINOR.PATCH`，可附加 `-preview.N` 或 `-rc.N`。数字不能有多余前导零，出现的各数字段都必须先满足 `0..2147483647`，并额外满足 Windows 版本资源的 `0..65535` 限制。
- 显式版本必须与 `desktop/Cargo.toml` 的 `[package].version` 完全一致，包名必须为 `um-desktop`。安装程序在写入前检查内置应用的产品名和版本。
- 显式版本只接受严格许可清单：`mode="strict"`、顶层和汇总 `complete=true`、`issues` 为空且 `issue_count=0`，并且每种依赖至少有一份真实许可原文。任何缺口、空依赖、摘要不符或清单与文件不一致都会在生成成品前失败。

## RC 操作顺序

从仓库根运行 [release_candidate.py](../../scripts/release_candidate.py)。它只处理形如 `1.0.0-rc.2` 的候选，不能公开正式版。Dev 需要相关测试通过。Preview 需要核心功能通过并列出已知缺陷。RC 需要完整验收、更新清单签名和对应提交的绿色 CI，任何例外都要重新确认。Stable 还需独立干净环境验证且无已知阻塞问题。

打包需要 Windows x64、Rust MSVC 工具链、Python 3.14、`cryptography` 和包含中文语言文件的 Inno Setup 7。使用未修改的检出，准备独立的编译目录和未使用过的候选目录。先把上版两个原始附件放入 `tmp/previous`，脚本按 [固定摘要](../../scripts/check_windows_product.py) 核实。下次更换对照版本时要同时更新版本号、文件名与摘要。首次构建可传 `--fetch` 补齐锁定依赖。

```powershell
$ErrorActionPreference = 'Stop'
$sha = git rev-parse HEAD
$dir = "tmp/rc-$($sha.Substring(0,12))"
$common = @('--commit', $sha, '--candidate', $dir, '--target-dir', 'tmp/rc-target')
./scripts/setup_inno.ps1 -Destination "$PWD/tmp/rc-inno"
$env:UM2API_ISCC = "$PWD/tmp/rc-inno/compiler/ISCC.exe"
python -B scripts/release_candidate.py prepare @common --previous tmp/previous --fetch
if ($LASTEXITCODE) { throw '候选构建或成品验收失败' }
```

`prepare` 先运行打包、许可和签名测试，按提交构建两个程序，收集严格许可，打包并校验。然后用相同载荷重编无注册的隔离安装器，测试全新安装、上版覆盖、便携回滚、两种成品运行和卸载。GitHub 托管 Windows Runner 使用两个原始安装器，作为交叉检查。保留 `build.json`、`acceptance.json` 与所有本地证据。失败时检查第一处错误，另选新目录重建，不能手改结果。

合入后以远端 main 的实际提交重建。以下步骤各自单独调用，只能在获得对应授权后执行。命令行的 `--approve` 用于核对动作和版本，不能代替用户确认。短说明文件为 UTF-8 纯文本。完整发行说明使用已审阅的 Markdown。不要把密钥、日志、临时目录或真实用户信息写进发行说明。

| 动作 | 在 `python -B scripts/release_candidate.py` 后使用的参数 |
|---|---|
| 本机签名 | `sign @common --notes-file tmp/changes.txt --approve sign:v1.0.0-rc.2` |
| 本机重新验签 | `verify @common` |
| 创建预发行草稿并回下载核对 | `draft @common --body-file tmp/release.md --approve draft:v1.0.0-rc.2` |
| 重验指定草稿后公开预发行版 | `publish @common --body-file tmp/release.md --approve publish:v1.0.0-rc.2` |
| 只读复核已公开的预发行版 | `audit @common --body-file tmp/release.md` |

签名、草稿和公开分别核对 GitHub 的 main 提交与 `check.yml` 各项结论。签名只使用当前 Windows 用户在仓库外持有的 DPAPI 密钥。脚本和桌面应用分别验签、核对两个包，确认只有预览频道能接受该 RC。签署的是更新清单，不能替代 Windows Authenticode。远端操作只面向 `dacintliaoyuan/UM2API`，要求已登录且有相应权限的 GitHub CLI。

只上传 `packages/` 的三个文件和 `updates/` 的 `UM2API-update.json`、`UM2API-update.json.sig`。草稿和公开后都对五个附件逐个回下载计算摘要。公开后再通过桌面程序的更新入口从上版检查预览频道。若公开操作已经完成而后续核对失败，先只读运行 `audit`，不要重复公开、覆盖同名资产或移动标签。

候选包按 [Rust 链接说明](https://doc.rust-lang.org/reference/linkage.html#static-and-dynamic-c-runtimes)静态链接 C 运行库。发布前对两个程序分别执行 `dumpbin /dependents`，确认没有直接导入 `VCRUNTIME140.dll` 等需要另装的运行库。仍需在 Windows 上验证启动、图形组件、Edge 和实际调用。不同工作树或版本的构建目录分开使用，防止复用旧产物。

旧本机预览 5 仍可把 `tools/collect_rust_notices.py --inventory` 的输出交给 `build_release.py --build 5`，并用不带 `--version` 的 `verify_release.py` 核对。显式 `--version` 不会走这条盘点边界，即使版本是 `1.0.0-preview.4` 或 `1.0.0-preview.5` 也要求完整严格清单，并给安装器传入显式预览描述标记。

构建器使用临时目录，仅在两种成品均通过校验后才移到目标目录。已有的输出目录会被拒绝；输出目录与许可清单目录重叠或相互嵌套时也会在编译前拒绝。最终仍只放入以下三个文件。

| 文件 | 用途 |
| --- | --- |
| `UM2API-Setup-x64.exe` | 当前用户安装程序，不自动启动应用。卸载保留应用数据。 |
| `UM2API-Windows-x64.zip` | 含 `UM2API.exe`、`um-gateway.exe`、`portable.flag`、`Readme.txt` 和 `ThirdParty.zip`。 |
| `SHA256SUMS.txt` | 两个包的文件名和 SHA-256。独立比对可使用 `Get-FileHash`。 |

## 校验边界

`verify_release.py` 只读检查文件清单、摘要、程序架构与子系统、便携标记、压缩包完整性和第三方清单。它不能验证发布者身份，也不会执行安装器。带 `--version` 时会核实随包说明的显式版本、严格许可清单和原文数量；不带 `--version` 时按旧预览 5 规则核对。`ThirdParty.zip` 固定包含构建根 `LICENSE` 原文（验包时按字节与构建根 `LICENSE` 精确比对）、`THIRD_PARTY_NOTICES.md`、`JetBrainsMono/OFL.txt` 与清单指定的许可文档；清单内第三方文件支持 `LICENCE` 及 `legal/TERMS.txt` 这类子目录路径。

传入 `--update-manifest` 时，`verify_release.py` 还会只读核对 `UM2API-update.json` 的固定字段、版本、两个附件名称、大小和 SHA-256，确认清单载荷与成品一致。该检查不验证 Ed25519 签名、公钥、私钥或 GitHub Release；签名生成与独立验签仍由 `tools/sign_update.py` 完成。

Inno Setup 的显示版本和安装器数字版本分别来自已校验的 `--version`。例如 `1.2.3-rc.7` 的显示版本是 `1.2.3-rc.7`，数字资源是 `1.2.3.7`；正式版 `1.2.3` 的数字资源是 `1.2.3.0`。`desktop/build.rs` 根据 `desktop/Cargo.toml` 的版本编译 `desktop/assets/app.rc` 中的 `VERSIONINFO`，`desktop/tests/windows_version.rs` 核对真实 PE 的产品名、文本版本与固定版本号。安装程序在写入前检查内置 `UM2API.exe` 的产品名和版本，缺失或不匹配时停止。`verify_release.py` 仍只检查真实 PE 的 x64 与子系统头、安装器和便携包中的文件及文本，不读取版本资源，也不验证发布者身份或执行安装器。

- 本地预览包保留试用提示。RC 和正式版的 `Readme.txt` 必须说明应用内更新、手工校验和 Windows 代码签名状态。离线打包测试使用合成文件，不能替代真实安装与回滚验收。
- 发布包须完成[严格许可核查](../../docs/um2api-v1/rust-notices.md)。核对两个成品的 SHA-256 后，使用 `tools/sign_update.py` 签署清单并独立验签。将清单与签名和另外三个附件一起核对。保管私钥的位置必须在仓库和打包目录之外。

实机检查应使用隔离的用户环境、合成数据和独立回环端口。逐个打开安装版和便携版，分别确认实际数据根、托盘退出、网关进程终止、端口可重新绑定，核对启动项和计划任务。确认升级不覆盖数据，卸载只清理安装内容。安装脚本的 `IsolatedVerification` 分支跳过卸载项注册、快捷方式及自启清理，仅用于测试文件布局，不能代替干净 Windows 用户下对普通安装程序的完整验收。
