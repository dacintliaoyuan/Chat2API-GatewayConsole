# UM2API 第三方许可核查记录

## 最新复核（2026-12-17）

最新复核基于当前票枝起点 `7a6a289a` 和工作树中的 Windows 打包/文档修改；只使用仓库文件、锁文件和离线 Cargo 缓存，未联网、未生成或发行最终安装包。

- 根目录 `LICENSE` 已提交（提交 `09987582`，合入 `7a6a289a`），为 1076 字节标准 MIT 原文，SHA-256 `fe8710db21a5a94bdb8a67ce782aaa1a10ce6f723cc4aad9130456cae1adcf11`，版权行为 `Copyright (c) 2026 UM2API contributors`。它仅覆盖项目自有且有权按 MIT 许可的部分，不覆盖历史 `chat2api`、`web/LICENSE` 或第三方材料。
- Windows 构建器 `packaging/windows/build_release.py` 读取构建根 `LICENSE` 并原样写入 `ThirdParty.zip` 的 `LICENSE`；`packaging/windows/verify_release.py` 按字节与构建根 `LICENSE` 精确比对。`ThirdParty.zip` 同时包含 `manifest.json`、清单中的许可原文、`THIRD_PARTY_NOTICES.md` 和 `JetBrainsMono/OFL.txt`。本票只用合成夹具验证，未生成、签名或发行最终安装包/便携包。
- 2026-12-17 在当前票枝工作树根执行 `python -B tools/collect_rust_notices.py --output tmp/notices104`，退出码 `0`，生成 `tmp/notices104/manifest.json`，`complete=true`。汇总为 416 个闭包包（409 个第三方 crate、7 个本地项目包），409 个第三方 crate 中有 31 个 proc-macro，409 个第三方包有许可原文，0 个缺失，共复制 757 份原文；锁定补录 15 个包、25 份原文、2 个仓库地址，`issues=0`。该结果只表示离线机械核对通过，不证明最终二进制覆盖或法律义务已全部满足。
- `desktop/compat/mac` 是桌面端私有的 MIT 宏兼容包 `mac 0.1.1`，通过 `desktop/Cargo.toml` 的 `[patch.crates-io]` 替换 registry `mac 0.1.1`。其 `LICENSE` 与根 `LICENSE` 字节一致（Git blob `e9ca7fabca98b81a5d4ce4464271fb5ed4fcb56d`），仅适用于该兼容包自身，不是上游 registry `mac 0.1.1` 的许可证原文，也不代表豁免上游缺口。registry `mac` 缺口保留在下方初次核对记录中，已不在最新第三方闭包中。
- `seahash 4.1.0` 的锁定补录来源为 `https://gitlab.redox-os.org/redox-os/seahash` 的提交 `3088c5c912b70b586d27bf553fbe964e025a2c89`，补录 `LICENSE` 为 1023 字节，SHA-256 `23f18e03dc49df91622fe2a76176497404e46ced8a715d9d2b67a7446571cca3`。署名为锁定原包 `seahash-4.1.0.crate` 的 `Cargo.toml.orig` 中 `package.authors` 记录的 `ticki` 与 `Tom Almeida`。来源与署名分列，原文没有版权行，不推断或杜撰版权人和年份。
- 初次核对中的 15 个许可原文缺口在当前闭包中已由 14 个锁定补录包和 `desktop/compat/mac` 本地替换覆盖；`gpui-component-macros` 与 `zune-inflate` 的仓库地址缺口由锁定补录的 `repository_evidence` 补足。`gpui-kit` 的 Apache-2.0 原文已有锁定补录；`gpui-kit-assets 0.13.0` 仍只有缓存中的 `LICENSE-LUCIDE`，其 Apache-2.0 原文、12 个保留图标、MiSans CSS 快照、JetBrains Mono `OFL.txt` 哈希差异、云端 Python/Chromium/apt 原文、Windows 运行库及最终发行包覆盖仍需发布前人工核对。

## 初次核查记录（2026-12-17，历史快照 `d2abf1df12c2785dbca8cc7a2b3fec6e4e765673`）

2026-12-17 · 基线 `243f454a895fa471b17e006d27542d8f1b500a65`，事实核对快照 `d2abf1df12c2785dbca8cc7a2b3fec6e4e765673`（相对基线仅新增这两份文档） · 第三方归属清单见 [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md)。

以下各节保留 2026-12-17 初次核对的原始结论；其中“当前”“尚无”等表述均指该历史快照，不代表最新工作树状态。

## 范围与现有读者

初次核对票只修改 `THIRD_PARTY_NOTICES.md` 与本文件。核查只使用仓库源码、锁文件、随仓第三方许可证文件、本机只读依赖缓存和已注册 Python 3.14 的安装元数据；Cargo 依赖闭包与许可证元数据使用本机缓存 registry 和带 `--locked --offline` 的离线命令核对。未联网，未读取个人配置、私密数据、凭据或运行日志，未使用真实服务，未启动桌面应用，未修改依赖、其他工作树或根目录 `LICENSE`。该记录仅反映上述事实核对快照，不代表相关安装包已生成或发行，新增镜像直接依赖由独立票处理，合入时由主控更新。

基线提交中没有文件引用 `THIRD_PARTY_NOTICES.md` 或 `docs/um2api-v1/licensing.md`，`git grep` 无匹配。初次核对时，根目录没有 `LICENSE`。现有 `web/LICENSE` 为前端目录 MIT 文本，版权行为 `Copyright (c) 2026 LBEILC`，`web/package.json` 的 `license` 为 `MIT`。本次保留这些文件原样，也不把它们解释为全仓许可。

现有第三方原文和运维入口保持原处，包括 `web/public/fonts/NOTICE.txt`、`web/public/fonts/MiSans-license.pdf`、`web/public/fonts/misans-webfont-4.3.1/`、`web/public/fonts/jetbrains-mono/`、`web/public/licenses/rolling-number.txt`、[本机网关运维](../../docs/agents/local-gateway.md)、[桌面预览](../../docs/agents/desktop-preview.md) 与 [云端部署说明](../../um-cloud-deploy/README.md)。本票没有修改或删除这些入口。

本票范围不允许修改 `docs/um2api-v1/README.md`，所以新文档在现有总览表中还没有入口。后续文档整合票可以在 [总体规划](README.md) 的导航表补上 [许可核查记录](licensing.md) 与 [第三方归属说明](../../THIRD_PARTY_NOTICES.md)。[决策记录](decisions.md) 已经确定项目自有部分选择 MIT 前要核对来源和发行包第三方声明，[首次运行与发行依赖](runtime-study.md) 已经记录运行库和发行包缺口，[风险与未决事项](risks.md) 保留许可及发布范围不清的风险。

## 核查方法

### 1. 工作树与引用

在工作树根执行 `git status --short --branch`、`git rev-parse HEAD` 与 `git branch --show-current`。本次增量核对开始时结果为分支 `codex/um2api-s7-licenses`、HEAD `d2abf1df12c2785dbca8cc7a2b3fec6e4e765673`、工作树干净。相对 `243f454a895fa471b17e006d27542d8f1b500a65` 仅新增这两份文档，源码与部署脚本快照一致。

执行 `git grep -n -I -E 'THIRD_PARTY_NOTICES|licensing\.md|docs/um2api-v1/licensing' -- .`，没有匹配，说明基线没有指向这两份新文档的现有读者。执行 `git ls-tree --name-only HEAD`，当前提交树没有 `chat2api/` 目录。`AGENTS.md` 与 `um-cloud-deploy/RELEASE-MANIFEST.json` 仍含旧 Python 路径，本次只记录差异。

### 2. Rust 依赖

先对 `desktop/Cargo.toml` 执行 `cargo metadata --locked --offline --format-version 1 --manifest-path desktop/Cargo.toml`。未加平台过滤时，Cargo 因本机缓存缺少 `accesskit_atspi_common v0.19.1` 且指定了 `--offline` 而失败退出（退出码 101，未发起网络请求）。之后增加 `--filter-platform x86_64-pc-windows-msvc` 重试，退出码为 0。

`cargo metadata` 的 `resolve.nodes` 会列出未启用的可选依赖。例如 `gpui-kit` 节点中出现 `gpui-fast 0.1.22`，但 `cargo tree -e normal` 的当前启用闭包没有它。因此最终数量使用 `cargo tree --locked --offline -e normal --manifest-path <manifest> --target <target> -p <package> --prefix none --format '{p}|{l}|{r}'` 按目标平台统计。输出中 `{p}` 对 proc-macro 包带有 `(proc-macro)` 标记，对本地路径包带有本机路径；按包名与版本去重并排除本地路径包后，以 `(proc-macro)` 标记区分 proc-macro 与其余正常依赖。五条命令按 `um-desktop`（`desktop/Cargo.toml`，`x86_64-pc-windows-msvc`）、`um-gateway` 与 `um-console`（`rust/Cargo.toml`，各跑 `x86_64-pc-windows-msvc` 与 `x86_64-unknown-linux-gnu`）运行，退出码均为 0，去重后得到下表。

| 目标 | 正常闭包包数 | 第三方 crate | 本地项目 crate | proc-macro |
|---|---:|---:|---:|---:|
| `um-desktop`，Windows x64 | 406 | 401 | 5 | 30 |
| `um-gateway`，Windows x64 | 33 | 32 | 1 | 1 |
| `um-console`，Windows x64 | 57 | 53 | 4 | 1 |
| `um-gateway`，Linux x64 | 34 | 33 | 1 | 1 |
| `um-console`，Linux x64 | 60 | 55 | 5 | 1 |
| 五个目标并集（去重） | 411 | 405 | 6 | 30 |

五个目标并集去重后共 411 个正常闭包包，其中 6 个是本地项目 crate（`um-broker`、`um-console`、`um-contract`、`um-desktop`、`um-gateway`、`um-store`），405 个是第三方 crate。405 个第三方 crate 中，375 个是非 proc-macro 正常依赖，30 个是 proc-macro；表中的 proc-macro 是第三方 crate 的子集。按文档既有分类口径，375 个非 proc-macro 中有 320 个为常见许可、55 个为特别许可；30 个 proc-macro 中有 24 个为常见许可、6 个为特别许可。特别许可表共 61 项，其中 55 个非 proc-macro、6 个 proc-macro（`bytemuck_derive 1.12.1`、`enum-iterator-derive 1.5.0`、`yoke-derive 0.8.4`、`zerocopy-derive 0.8.63`、`zerofrom-derive 0.1.8`、`zerovec-derive 0.11.7`）。相对桌面闭包，工作区还增加 `hmac 0.12.1`、`iana-time-zone 0.1.65`、`smallvec 1.16.5` 与 `zeroize 1.9.1` 四个第三方 crate（按名称与版本去重）。`um-desktop` 的 5 个本地 crate 是 `um-desktop`、`um-gateway`、`um-console`、`um-store` 与 `um-contract`。Linux `um-console` 还包含本地 `um-broker`。

这里的常见许可指许可证字段为 `MIT`、`Apache-2.0`、`Unlicense`、`Zlib`，或其中两者之间的二选一组合（含 `/` 旧写法）；其余表达式计入特别许可表。该口径只用于统计，不对许可义务作法律判断。

`cargo tree -e normal` 不包含 `dev-dependencies` 与 `build-dependencies`，但仍会列出由正常依赖引入的 proc-macro。proc-macro 在主机上编译，不链接进目标二进制。正常闭包也不证明链接器保留了每个 crate 的代码。最终发行二进制仍需在打包后检查实际符号、嵌入资源与随包文件。

### 3. 本地许可证文件

按上述 405 个第三方 crate 的缓存目录检查根目录 `LICENSE`、`LICENCE`、`COPYING`、`NOTICE` 或 `UNLICENSE` 样式文件。390 个存在至少一个根目录文件，15 个未发现。缺失清单列在 [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) 的 Rust 传递依赖章节。`gpui-kit-assets` 因存在 `LICENSE-LUCIDE` 计入有文件，但其 crate 代码声明的 Apache-2.0 原文仍不在缓存中。

### 4. Web 锁文件与构建产物

用只读 Python 解析 `web/package.json` 与 `web/package-lock.json`。`web/package-lock.json` 为 lockfileVersion 3，共 73 个包条目，根 `dependencies` 为空，`devDependencies` 有 7 个直接项。直接版本为 `esbuild 0.28.2`、`husky 9.1.7`、`lint-staged 17.6.0`、`playwright 1.65.0`、`prettier 3.9.10`、`typescript 5.9.3` 与 `vite 7.3.6`。73 个条目的许可证字段为 67 个 MIT、3 个 Apache-2.0、2 个 ISC（`picocolors`、`yaml`）和 1 个 BSD-3-Clause（`source-map-js`）。本机 `web/node_modules` 存在，但仅 23 个锁条目对应目录存在。7 个直接开发依赖的目录与许可证文件均存在，3 个已安装平台包 `@esbuild/win32-x64`、`@rollup/rollup-win32-x64-gnu`、`@rollup/rollup-win32-x64-msvc` 缺少 `LICENSE` 文件，其余 50 个目录未安装。该目录不能作为 73 个条目的完整许可原文集合。

`web/vite.config.ts` 未关闭 `build.modulePreload.polyfill`，`web/index.html` 的模块入口没有 `async` 属性。检查本机 Vite 7.3.6 安装源码，未禁用 polyfill 且脚本不是 `async` 时，入口脚本会导入 `vite/modulepreload-polyfill`。因此按源码逻辑，构建流程会向入口注入 Vite 的这段 MIT 代码。未实际构建前端，未核对最终产物字节。

`web/scripts/build-icons.mjs` 从 `assets/AI网关控制台.ico` 导出浏览器图标，`tools/build-cloud-icons.py` 从用户提供的 `assets/cloud-console-icon-source/cutout.png` 导出云端图标。实测 `web/public/favicon.ico` 与 `assets/AI网关控制台.ico` 均为 161,905 字节、SHA-256 `1d469bfa08db76ae7153c753ac744f1e2409ea56fefb2f75793662aaa7f8fe3b`。`assets/UM云端控制台.ico`、`assets/UM云端控制台-transparent.ico` 与 `web/public/icons/cloud/favicon.ico` 均为 131,533 字节、SHA-256 `a812de25f0ea3196ef0e1cf536692f99c263c503b3d0e9e4f3ad0c7de973555f`。仓库只记录云图标源图由用户提供，没有单独权属或许可文件。

### 5. 字体与图标

解析 `web/public/fonts/misans-webfont-4.3.1/source.json`，记录包版本 `4.3.1`、字体版本 `4.003`、753 个 WOFF2 文件。逐个计算实际字节数与 SHA-256，753 个文件全部与 `source.json` 一致。`MiSans-license.pdf` 存在，79,535 字节，SHA-256 `4a93a27cd2bd81b3b5ecfd0a853144a876fa26938a93a68443c67d74172fcb86`。用 `pdftotext` 只读提取确认文件含中英双语 MiSans 字体知识产权许可协议，条款包括在软件中特别注明使用 MiSans 字体、保留版权声明和协议、限制改编和单独再分发。

`web/public/fonts/jetbrains-mono/source.json` 记录 `JetBrainsMono-wght.ttf` 为 187,208 字节、SHA-256 `48715a42ec242c21e9f02692891e147d022299a52e48d5e413e1a942193ffeda`，实际一致。`OFL.txt` 在 `source.json` 中记录为 4,399 字节、SHA-256 `b2fe5e8987594e9ffd1d2ca52a2f5d73eb8335243893c5d6254b5ad69269591d`，当前 Git 对象实际为 4,492 字节、SHA-256 `ef2870fd9ccb5f68d6b89aba72c3b30a27ab66f317b41d8c2c048693236bee01`，记录与实际不一致。

`gpui-kit-assets 0.13.0` 的 `lucide.json` 记录 Lucide `1.43.0` 与 1,818 个规范图标。缓存 `assets/icons/` 实际有 1,830 个 SVG，全部存在。README 说明目录包含 1,818 个 Lucide 1.43.0 图标与 12 个保留的 GPUI Kit 图标。`default-icons.txt` 实际有 106 条路径，全部存在，与 README 所称 101 个不一致。`desktop/src/app/components/action.rs` 的 `ExtraIcons` 另含 `Funnel`、`Download`、`ClipboardCopy`，三者均在完整目录且不在默认列表，桌面实际嵌入 109 个图标。`desktop/src/main.rs` 只注册 `DesktopIcons`，没有注册 `AllAssets`。

桌面闭包未发现随包字体文件。`gpui-component` 使用系统 UI 与等宽字体回退，`gpui-pre 0.3.16` 包内的 `test_fonts/GpuiTestColor.ttf` 未被正常构建源码引用，未进入正常依赖闭包。Web 前端则随 `web/public` 分发 MiSans 与 JetBrains Mono。

### 6. Python 与云端环境

用只读 AST 扫描 `share/` 与 `um-cloud-deploy/` 的 Python 文件。非标准库、非本地模块导入为 `share/secret_protection.py` 与 `um-cloud-deploy/backup_restore/` 的 `cryptography`，以及 `um-cloud-deploy/cloudflared/check-ingress.py` 的 `yaml`。`um-cloud-deploy/install.sh` 在目标机使用 `/opt/um-share/venv`（不存在时创建），从 `requirements.lock` 安装 `requests`、`playwright`、`PyYAML`、`cryptography` 及传递包，并运行 `playwright install chromium`。`um-cloud-deploy/bootstrap-wsl.sh` 仅用于任务专用 Ubuntu 24.04 WSL2 环境的引导和 `--verify`，其验证块导入 `requests`、`playwright`、`yaml` 与 `cryptography`，不属于云端发布闭包。`rust/crates/gateway/src/login/playwright_worker.py` 是项目自有文件，由 `um-gateway` 通过 `include_str!` 内嵌，只有 Windows 本机生产角色设置 `CHAT2API_LOGIN_PLAYWRIGHT_PYTHON` 时才使用外部 Python `playwright`。

`um-cloud-deploy/dependencies.lock.json` 记录 4 个直接 Python 包、9 个传递 Python 包、117 个 apt 包与 Playwright Chromium 156.0.8078.4。`um-cloud-deploy/install.sh` 在目标机从 `requirements.lock` 安装 Python 包并下载 Chromium。`um-cloud-deploy/verify-release.ps1` 与 `install.sh` 均引用 `um-cloud-deploy/requirements.lock`，当前提交树没有该文件，也没有 wheelhouse，`package-release.sh` 仅在显式传入 `--wheelhouse` 时复制该目录。按本机 `py -3.14` 注册的 `%LOCALAPPDATA%\Programs\Python\Python314\python.exe`（3.14.10）只读核对解释器级 `Lib\site-packages`（不含用户级 `%APPDATA%\Python\Python314\site-packages`），直接包 `cryptography 50.0.2`、`PyYAML 6.0.3`、`requests 2.34.2`、`playwright 1.64.0` 中仅 `playwright` 与锁文件 `1.64.1` 不同，传递包 `certifi 2026.10.19` 与锁文件一致。默认 `sys.path` 还会检索用户级目录，其中 `certifi` 为 `2026.10.23`（用户级目录的差异为前次记录，本轮未复核，留待主控复核），因此必须区分路径类别。这些本机安装元数据只能作为线索，不能作为发布包证据。

## 对应版本与证据

| 产物或目录 | 已核对版本与内容 | 证据 |
|---|---|---|
| 桌面 crate | `um-desktop 0.1.0`，`gpui-kit 0.13.0`，`gpui-base 0.13.0`，`gpui-component 0.13.0`，`gpui-pre 0.3.16`，`gpui-kit-assets 0.13.0`，`windows 0.62.2` | `desktop/Cargo.toml`、`desktop/Cargo.lock`、离线 Cargo 元数据与 `cargo tree` |
| 桌面图标 | 应用图标 `assets/UM云端控制台.ico`，GPUI 默认 106 个加 3 个额外图标，共 109 个 SVG | `desktop/build.rs`、`desktop/assets/app.rc`、`desktop/src/app/components/action.rs`、`gpui-kit-assets 0.13.0` 缓存 |
| Rust 工作区 | `um-gateway`、`um-console`、`um-store`、`um-contract`、`um-broker`、`um-ops`、`um-test-harness` 均为 `0.1.0`，`publish = false` | `rust/Cargo.toml`、`rust/Cargo.lock` 与各 crate `Cargo.toml` |
| Rust 加密与网络 | `rustls 0.23.46`、`ring 0.17.14`、`webpki-root-certs 1.0.12`、`webpki-roots 0.26.11`、`rustls-webpki 0.103.17`、`untrusted 0.9.0` | `rust/Cargo.lock` 与本机 crate 缓存许可证文件 |
| SQLite | `rusqlite 0.32.1` 启用 `bundled`，`libsqlite3-sys 0.30.1` 内含 SQLite 3.46.0 amalgamation | `rust/crates/console/Cargo.toml`、`rust/crates/store/Cargo.toml` 与本机 crate 缓存 |
| Web 前端 | `vite 7.3.6`、`typescript 5.9.3`、`playwright 1.65.0`、`esbuild 0.28.2`、`prettier 3.9.10`、`husky 9.1.7`、`lint-staged 17.6.0` 均为开发依赖 | `web/package.json`、`web/package-lock.json`、`web/node_modules` |
| Web 字体 | MiSans 4.003，`misans-webfont 4.3.1`，753 个 WOFF2。JetBrains Mono 变量 TTF 与 `OFL.txt` | `web/public/fonts/NOTICE.txt`、`web/public/fonts/misans-webfont-4.3.1/source.json`、`web/public/fonts/jetbrains-mono/source.json` |
| Web 许可文本 | `web/public/licenses/rolling-number.txt`，MIT，1089 字节，SHA-256 `eec0989c3e8c8234c9c9af074a6e9800eda4c34f4f355c9476d42dcabd7f7f7a` | 当前 `web/package-lock.json` 与 `web/src` 无 `@kitlangton/rolling-number`，文件仍会从 `web/public` 复制 |
| 云端 Python 锁 | `cryptography 50.0.2`、`PyYAML 6.0.3`、`requests 2.34.2`、`playwright 1.64.1`，另有 9 个传递包 | `um-cloud-deploy/dependencies.lock.json`、`install.sh`、`bootstrap-wsl.sh`，当前没有 `requirements.lock` 与 wheelhouse，`package-release.sh` 仅显式 `--wheelhouse` 时复制 |
| 云端历史清单 | `um-cloud-deploy/RELEASE-MANIFEST.json` 为 `s2-20261113b`，`runtime = python`，含旧 `chat2api/` 与 `console/` 文件 | 该文件是历史快照，不代表当前 Rust 发布闭包 |

## 已知边界

- 初次核对时，根目录没有 `LICENSE`。`web/LICENSE` 与 `web/package.json` 的 MIT 只覆盖其所在前端目录的现有声明，当时未改动，也不做全仓授权。
- 当前提交树没有 `chat2api/` 目录，也没有 `chat2api/LICENSE`。`AGENTS.md` 仍保留旧路径说明，`um-cloud-deploy/RELEASE-MANIFEST.json` 仍保留旧 Python 清单，二者不能证明当前源码仍有该闭包。
- `um-cloud-deploy/dependencies.lock.json` 仍列 `@kitlangton/rolling-number 0.4.1` 与 `playwright 1.64.1`，当前 `web/package-lock.json` 没有前者且记录 `playwright 1.65.0`。锁文件之间存在时间差。
- `cargo tree -e normal` 只证明当前目标与特性的正常依赖闭包。proc-macro 是主机构建依赖，其他主机构建依赖与测试依赖不计入发布闭包。最终二进制仍可能有链接器裁剪，实际二进制清单仍需打包后核对。
- 本机 Python 3.14 的解释器级与用户级 `site-packages` 版本不同，且与 `um-cloud-deploy/dependencies.lock.json` 也不完全一致，不能把本机环境当作云端发布证据。
- `MiSans-license.pdf` 与 `UPSTREAM-README.md` 记录 MiSans 字体使用条件，本票只摘录原文事实，不判断当前打包方式是否满足条件。`misans-webfont 4.3.1` 的仓库 README 声明 Apache-2.0，当前目录缺少该 Apache-2.0 原文。
- `JetBrains Mono` 的 `OFL.txt` 与 `source.json` 哈希不一致。`gpui-kit-assets` 的 12 个保留图标没有单独归属清单，`LICENSE-LUCIDE` 只覆盖 Lucide 与 Feather 衍生图标。
- `option-ext 0.2.0` 的 MPL-2.0 原文在本机缓存存在，本票不分析具体义务。`ring 0.17.14`、`webpki-root-certs 1.0.12` 与 ICU4X 等特别许可 crate 的原文已在本地核对，随包声明仍需发布前复核。
- `web/public` 中的项目图标来自仓库内源图或生成器，仓库记录云图标源图由用户提供，未发现第三方许可文件，也不能仅凭仓库文件确认权属。
- 本记录中的上游入口来自本地 Cargo 元数据、`web/node_modules` 包元数据、随仓 `source.json` 或 `NOTICE.txt`，仅为仓库入口 URL，未按锁定版本或 commit 固定到具体 `LICENSE` 原文链接。本次未联网验证当前可达性或具体 `LICENSE` 文件路径，也未构造未经本地证据支持的直接许可原文 URL，联网或打包核对时需逐项补齐并核验。
- 本票未构建 Windows 安装包、便携包、云端发布包或前端生产产物，未运行应用或真实服务，未验证最终包内文件、动态库、代码签名、更新签名或运行库交付方式。

## 缺失证据

| 缺失项 | 初次核对证据（历史快照） | 最小补齐条件 |
|---|---|---|
| 15 个 Rust crate 的根目录许可文件 | 初次核对时 405 个第三方 crate 中 15 个在本机缓存未发现根目录许可证样式文件 | 从上游取得对应版本的许可原文并随包保存 |
| 按锁定版本固定的上游 `LICENSE` 原文链接 | 当前只记录仓库入口 URL 与本地许可文件名，未联网核验 | 联网或打包核对时按锁文件版本或 commit 固定并核验 `LICENSE` 原文链接 |
| `gpui-kit` 与 `gpui-kit-assets` 的 Apache-2.0 原文 | 两者 `Cargo.toml` 声明 Apache-2.0，但本机缓存没有该原文，后者只有 `LICENSE-LUCIDE` | 取得 Apache-2.0 原文并随发行包保存 |
| 12 个保留 GPUI Kit 图标 | README 说明存在，未列出名称或单独许可，`github.svg` 未见 Lucide 标记 | 取得上游清单与许可原文 |
| `misans-webfont` 上游 CSS 许可 | 四个 `upstream.css.txt` 随 `web/public` 分发，仓库 README 声明 Apache-2.0，目录无原文 | 取得该版本 Apache-2.0 原文或确认 CSS 快照的归属与随包文本 |
| `JetBrains Mono` 许可一致性 | `OFL.txt` 实际 4,492 字节与 `source.json` 的 4,399 字节不一致 | 核对上游 `OFL.txt` 版本，统一记录和文件后再打包 |
| 云端 Python 包原文 | 当前提交树缺少 `requirements.lock` 与 wheelhouse，`dependencies.lock.json` 只记录版本；`install.sh` 在目标机安装 `requests`、`playwright`、`PyYAML`、`cryptography` 及传递包 | 确认锁定 requirements，按目标机实际安装包逐包收集许可原文，离线 wheelhouse 仅在显式使用时另行核验 |
| 云端 apt 与 Playwright 浏览器原文 | `dependencies.lock.json` 记录 117 个 apt 包与 Chromium 156.0.8078.4，`install.sh` 在目标机下载 Chromium，原文不在仓库 | 在打包票明确安装清单、浏览器分发方式与随包声明 |
| Windows 运行库 | [早期构建](runtime-study.md)直接导入 `VCRUNTIME140.dll`。候选包按[构建说明](../../packaging/windows/README.md)静态链接 C 运行库，不另附运行库 DLL | 检查两个程序的导入表和启动时实际加载的模块。正式版发布前在另一套干净的 Windows x64 环境复核运行库与再分发要求 |
| 项目图标权属 | 云图标源图由用户提供，控制台与云端派生图标无第三方许可文件 | 维护者确认创作、委托或授权记录，再决定项目自有 MIT 是否覆盖 |
| 发行包携带声明 | 初次核对时没有 Windows 打包脚本，云端 `package-release.sh` 不复制根级通知或 Rust 许可原文 | 打包票将 `THIRD_PARTY_NOTICES.md` 与实际适用原文放入最终安装包、便携包和云端包 |

## 打包时仍需收集的原文

1. 最终纳入 Windows 桌面、本机 Rust 与云端 Rust 二进制的每个第三方 crate 的适用许可原文，至少补齐上述 15 个缺失文件、`gpui-kit` 与 `gpui-kit-assets` 的 Apache-2.0 原文，以及 `ring` 的 `LICENSE`、`LICENSE-BoringSSL`、`LICENSE-other-bits`。
2. Lucide `1.43.0` 的 `LICENSE-LUCIDE`，包含 ISC 与 Feather 衍生图标 MIT，以及上游对 12 个保留 GPUI Kit 图标的清单与许可原文。桌面最终二进制仍需核对实际嵌入的 109 个图标。
3. MiSans 的 `MiSans-license.pdf`、`web/public/fonts/NOTICE.txt`、`source.json` 与 `UPSTREAM-README.md`，以及 `misans-webfont` 的上游 Apache-2.0 原文或对该 CSS 快照的归属确认。JetBrains Mono 的已核对 `OFL.txt` 与修正后的 `source.json` 记录。
4. Vite `7.3.6` 的 MIT 原文，若最终前端产物保留注入的 modulepreload polyfill。其他 Web 开发依赖只有在实际打包其代码时才需要作为随包第三方原文收集。
5. `web/public/licenses/rolling-number.txt` 已随 `public` 进入产物。打包前应确认是否仍有消费者，再决定保留并随包声明，或由独立清理票移除。本票不删除现有许可文本。
6. 云端目标机由 `install.sh` 实际安装的 `requests`、`playwright`、`cryptography`、`PyYAML` 等 Python 包及其传递依赖、apt 包、`/opt/um-share/pw-browsers` 中的 Playwright Chromium 与任何随包系统运行库的许可原文。离线 wheelhouse 若显式随包，另行核验其中文件。
7. 最终 Windows 安装器、便携包与云端发布包的许可证和第三方通知目录清单，以及包内每个文本文件的摘要，与最终二进制、安装脚本和发布说明绑定。

## 项目自有部分 MIT 计划的前置条件

[决策记录](decisions.md) 只确定项目自有且有权许可的代码选择 MIT，并要求先核对来源和发行包第三方声明，不对整个仓库一概改许可。`web/LICENSE` 与 `web/package.json` 已有前端 MIT 声明；初次核对时根目录尚无 `LICENSE`，当时票未新增根 `LICENSE`，也不改动现有许可证。

落地项目自有部分 MIT 前，至少需要满足以下条件。

1. 维护者确认项目自有代码、文档、脚本、构建产物和图标源图的作者与权属，确认哪些内容有权按 MIT 许可。
2. 明确根目录 MIT 与现有 `web/LICENSE`、`web/package.json` 的范围关系，避免同一文件出现冲突声明。
3. 核对并移出或单独标明第三方代码和资产，确认 `chat2api/` 旧路径、历史清单、用户提供图标、GPUI Kit 与 Lucide 资产及字体没有混入项目自有许可。
4. 完成所有实际随包第三方组件的许可原文收集与随包声明，确认发行包携带 `THIRD_PARTY_NOTICES.md` 与完整适用原文。
5. 确认最终 Windows 安装包、便携包与云端包的文件清单、运行库，以及云端目标机 Playwright Chromium 与 Python 包依赖边界。
6. 核对贡献者与历史版权记录，确定根 `LICENSE` 的版权人和年份。
7. 由维护者完成法律或合规复核后再添加根 `LICENSE`，不把本记录当作法律结论。

## 初次核对验证结果（2026-12-17，历史快照 `d2abf1df12c2785dbca8cc7a2b3fec6e4e765673`）

以下只读检查在事实核对快照 `d2abf1df12c2785dbca8cc7a2b3fec6e4e765673` 对应的代码、锁文件与依赖内容上执行；本轮只更正这两份文档的计数、版本标识与离线证据表述，未改动源码、锁文件或依赖。工作目录为工作树根（分支 `codex/um2api-s7-licenses`），`cargo` 为 `cargo 1.100.0 (3acc79c0c 2026-11-05)`，`rustc` 为 `rustc 1.100.0 (0ef1bc386 2026-11-09)`。

- 五条离线依赖枚举：`cargo tree --locked --offline -e normal --manifest-path <manifest> --target <target> -p <package> --prefix none --format '{p}|{l}|{r}'`，按 `um-desktop`（`desktop/Cargo.toml`，Windows x64）、`um-gateway` 与 `um-console`（`rust/Cargo.toml`，各跑 Windows x64 与 Linux x64）运行，退出码均为 0。按包名与版本去重并排除本地路径包后得到 405 个第三方 crate，其中 30 个 proc-macro、375 个非 proc-macro；五目标并集共 411 个正常闭包包（405 个第三方 crate、6 个本地项目 crate）。特别许可 61 项（55 个非 proc-macro、6 个 proc-macro）。
- `cargo metadata --locked --offline --format-version 1 --manifest-path desktop/Cargo.toml`：退出码 101，因本机缓存缺少 `accesskit_atspi_common v0.19.1` 且指定 `--offline` 而停止，未发起网络请求；增加 `--filter-platform x86_64-pc-windows-msvc` 后退出码 0。
- 在工作树根将 Git Bash 的 `bin` 目录置于 `PATH` 最前并设置 `$env:PYTHONUTF8='1'`，所用 `python` 为 `%LOCALAPPDATA%\Programs\Python\Python314\python.exe`（3.14.10）：`python scripts/check_docs_references.py` 退出码 0；`python scripts/check_line_endings.py` 退出码 0；`git -c core.whitespace=cr-at-eol diff --check` 退出码 0。

实际改动范围只包含 `THIRD_PARTY_NOTICES.md` 与 `docs/um2api-v1/licensing.md`。未运行应用、桌面、构建、打包、真实服务或联网测试；未验证 Windows 与云端发布包、前端产物、最终二进制符号、随包许可原文、签名与运行库。本轮未重新读取本机 Python 安装元数据（含用户级 `site-packages`），上文「Python 与云端环境」一节的用户级目录差异来自前次记录，仍需复核。
