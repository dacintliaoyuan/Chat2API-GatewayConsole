# 在 Windows x64 构建本机预览

两个包使用同一份桌面程序和网关。安装版默认放在 `%LOCALAPPDATA%\Programs\UM2API`，数据放在 `%LOCALAPPDATA%\UM2API`。便携版要把整个 `UM2API` 文件夹解压到可写位置，保留 `portable.flag`，数据在同级的 `data` 中。安装目录不能位于便携版目录或其子目录。两种版本共用一个运行实例。切换版本前，从托盘退出并等待网关停止。

这是给维护者的构建流程。预览程序未签名，不会自动发布。它使用真实网关，登录后发起模型调用会产生实际用量。已有的旧程序目录、用户数据和登录材料不要放进打包目录。

## 构建与复核

在检出目标提交的仓库根使用 PowerShell。需要 Windows x64 Rust MSVC 工具链、已缓存的锁定依赖、Python 3.14（与仓库的 CI 版本一致）和带简体中文语言文件的 Inno Setup 7。把 `$env:ISCC` 设为本机 `ISCC.exe` 的绝对路径。当前脚本仅接受预览 4，构建编号应与 `desktop/Cargo.toml` 中的预览版本一致。选择未占用的输出目录。

```powershell
$ErrorActionPreference = 'Stop'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_TARGET_DIR = Join-Path $PWD 'tmp/windows-x64-preview-04'
python -B -m unittest discover -s packaging/windows -p "test_*.py"
if ($LASTEXITCODE) { throw '打包测试失败' }
cargo build --manifest-path desktop/Cargo.toml --offline --locked --release --bin um-desktop -j 2
if ($LASTEXITCODE) { throw '桌面构建失败' }
cargo build --manifest-path rust/Cargo.toml --offline --locked --release --bin um-gateway-candidate -j 2
if ($LASTEXITCODE) { throw '网关构建失败' }
python tools/collect_rust_notices.py --inventory --output tmp/windows-notices-04
if ($LASTEXITCODE) { throw '声明清单生成失败' }
python -B packaging/windows/build_release.py `
  --desktop "$env:CARGO_TARGET_DIR/release/um-desktop.exe" `
  --gateway "$env:CARGO_TARGET_DIR/release/um-gateway-candidate.exe" `
  --inventory tmp/windows-notices-04 --compiler "$env:ISCC" `
  --build 4 --output output/UM2API-Windows-preview-04
if ($LASTEXITCODE) { throw '组包失败' }
python -B packaging/windows/verify_release.py output/UM2API-Windows-preview-04
if ($LASTEXITCODE) { throw '成品校验失败' }
```

构建器使用临时目录，仅在两种成品均通过校验后才移到目标目录。已有的输出目录会被拒绝。最终放入以下三个文件。

| 文件 | 用途 |
| --- | --- |
| `UM2API-Setup-x64.exe` | 当前用户安装程序，不自动启动应用。卸载保留应用数据。 |
| `UM2API-Windows-x64.zip` | 含 `UM2API.exe`、`um-gateway.exe`、`portable.flag`、`Readme.txt` 和 `ThirdParty.zip`。 |
| `SHA256SUMS.txt` | 两个包的文件名和 SHA-256。独立比对可使用 `Get-FileHash`。 |

## 校验边界

`verify_release.py` 只读检查文件清单、摘要、程序架构与子系统、便携标记、压缩包完整性和第三方清单。它不能验证发布者身份，也不会执行安装器。脚本会核实随包说明里的预览编号、未签名提示和待核对事项数量。第三方文件只能来自清单指定的许可文档，支持 `LICENCE` 及 `legal/TERMS.txt` 这类子目录路径。正式分发前还要独立执行[严格许可核查](../../docs/um2api-v1/rust-notices.md)，确认签名、更新、安装与卸载行为。

实机检查应使用隔离的用户环境、合成数据和独立回环端口。逐个打开安装版和便携版，分别确认实际数据根、托盘退出、网关进程终止、端口可重新绑定，核对启动项和计划任务。确认升级不覆盖数据，卸载只清理安装内容。安装脚本的 `IsolatedVerification` 分支跳过卸载项注册、快捷方式及自启清理，仅用于测试文件布局，不能代替干净 Windows 用户下对普通安装程序的完整验收。
