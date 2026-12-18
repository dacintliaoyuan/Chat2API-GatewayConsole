# 在 Windows x64 构建与离线核对发行包

两个包使用同一份桌面程序和网关。安装版默认放在 `%LOCALAPPDATA%\Programs\UM2API`，数据放在 `%LOCALAPPDATA%\UM2API`。便携版要把整个 `UM2API` 文件夹解压到可写位置，保留 `portable.flag`，数据在同级的 `data` 中。安装目录不能位于便携版目录或其子目录。两种版本共用一个运行实例。切换版本前，从托盘退出并等待网关停止。

此流程在本机生成安装版、便携版与 `SHA256SUMS.txt`，不自动签名或发布。请使用干净的候选源码和独立输出目录，避免将已使用的程序目录、用户数据或登录资料打包。真实模型请求会计入 UM 用量。

## 两个入口

- `--build 5` 保留本机预览 5 的旧流程，仍允许 `--inventory` 生成的显式盘点清单，并沿用对应预览编号的随包说明；其他构建号直接拒绝。
- `--version <版本>` 用于后续预览、RC 和正式候选。版本必须是不带 `v` 前缀、无构建元数据的 `MAJOR.MINOR.PATCH`，可附加 `-preview.N` 或 `-rc.N`。数字不能有多余前导零，出现的各数字段都必须先满足 `0..2147483647`，并额外满足 Windows 版本资源的 `0..65535` 限制。
- 显式版本必须与 `desktop/Cargo.toml` 的 `[package].version` 完全一致，包名必须为 `um-desktop`。安装程序在写入前检查内置应用的产品名和版本。
- 显式版本只接受严格许可清单：`mode="strict"`、顶层和汇总 `complete=true`、`issues` 为空且 `issue_count=0`，并且每种依赖至少有一份真实许可原文。任何缺口、空依赖、摘要不符或清单与文件不一致都会在生成成品前失败。

在检出候选提交的仓库根打开一个新的 PowerShell 窗口。需要 Windows x64 Rust MSVC 工具链、已缓存的锁定依赖、Python 3.14（与仓库的 CI 版本一致）和带简体中文语言文件的 Inno Setup 7。把 `$env:ISCC` 设为本机 `ISCC.exe` 的绝对路径。选择未占用的输出目录，且不要放在许可清单目录内或其子目录中。

```powershell
$ErrorActionPreference = 'Stop'
$env:CARGO_INCREMENTAL = '0'
$env:UM2API_ISCC = $env:ISCC
if (-not (Test-Path -LiteralPath $env:UM2API_ISCC -PathType Leaf)) { throw '未找到 Inno Setup 编译器' }
$target = 'x86_64-pc-windows-msvc'
$build = Join-Path $PWD 'tmp/windows-x64-candidate'
if (Test-Path -LiteralPath $build) { throw '请为本轮构建选择新的空目录' }
$flags = [Collections.Generic.List[string]]::new()
foreach ($pair in @(@($HOME, 'C:\build\user'), @($PWD.Path, 'C:\build\UM2API'))) {
  foreach ($path in @($pair[0], $pair[0].Replace('\', '/'))) {
    $flags.Add("--remap-path-prefix=$path=$($pair[1])")
  }
}
$flags.Add('-Ctarget-feature=+crt-static')
$flags.Add('-Clink-arg=/PDBALTPATH:%_PDB%')
$env:CARGO_ENCODED_RUSTFLAGS = [string]::Join([char]31, $flags)
$env:CARGO_PROFILE_RELEASE_DEBUG = '0'
$env:CARGO_PROFILE_RELEASE_STRIP = 'symbols'
python -B -m unittest discover -s packaging/windows -p "test_*.py"
if ($LASTEXITCODE) { throw '打包测试失败' }
cargo build --manifest-path desktop/Cargo.toml --offline --locked --release --bin um-desktop -j 2 `
  --target $target --target-dir "$build/desktop"
if ($LASTEXITCODE) { throw '桌面构建失败' }
cargo build --manifest-path rust/Cargo.toml --offline --locked --release -p um-gateway --bin um-gateway-candidate -j 2 `
  --target $target --target-dir "$build/gateway"
if ($LASTEXITCODE) { throw '网关构建失败' }
python tools/collect_rust_notices.py --output tmp/windows-notices
if ($LASTEXITCODE) { throw '严格许可清单生成失败' }
python -B packaging/windows/build_release.py `
  --desktop "$build/desktop/$target/release/um-desktop.exe" `
  --gateway "$build/gateway/$target/release/um-gateway-candidate.exe" `
  --inventory tmp/windows-notices --compiler "$env:ISCC" `
  --version 1.0.0-rc.1 --output output/UM2API-Windows-1.0.0-rc.1
if ($LASTEXITCODE) { throw '组包失败' }
python -B packaging/windows/verify_release.py output/UM2API-Windows-1.0.0-rc.1 `
  --version 1.0.0-rc.1
if ($LASTEXITCODE) { throw '成品校验失败' }
```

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
