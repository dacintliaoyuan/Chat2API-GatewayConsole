# 第三方组件与归属说明

## 最新复核（2026-12-17）

以下结论基于当前票枝起点 `7a6a289a` 与工作树中的 Windows 打包/文档修改；核对范围仍限于仓库文件、锁文件、离线 Cargo 元数据和本机缓存，未联网、未生成或发行最终安装包。

- 根目录 `LICENSE` 已提交（提交 `09987582`，合入 `7a6a289a`），为 1076 字节的标准 MIT 原文，SHA-256 `fe8710db21a5a94bdb8a67ce782aaa1a10ce6f723cc4aad9130456cae1adcf11`，版权行为 `Copyright (c) 2026 UM2API contributors`。它仅覆盖项目自有且有权按 MIT 许可的部分，不覆盖也不改变历史 `chat2api`、`web/LICENSE` 或第三方材料。
- Windows 构建器 `packaging/windows/build_release.py` 读取构建根 `LICENSE` 并原样写入 `ThirdParty.zip` 的 `LICENSE`；`packaging/windows/verify_release.py` 按字节与构建根 `LICENSE` 精确比对。`ThirdParty.zip` 同时包含 `manifest.json`、清单中的许可原文、`THIRD_PARTY_NOTICES.md` 和 `JetBrainsMono/OFL.txt`。本票未生成、签名或发行最终安装包/便携包。
- `desktop/compat/mac` 是桌面端私有的 MIT 宏兼容包 `mac 0.1.1`，通过 `desktop/Cargo.toml` 的 `[patch.crates-io]` 替换 registry `mac 0.1.1`。其 `LICENSE` 与根 `LICENSE` 字节一致（Git blob `e9ca7fabca98b81a5d4ce4464271fb5ed4fcb56d`），仅适用于该兼容包自身，不是上游 registry `mac 0.1.1` 的许可证原文，也不代表豁免上游缺口。registry `mac 0.1.1` 的历史缺口保留在下方初次核对记录中，已不在最新第三方闭包中。
- 2026-12-17 在当前票枝工作树根运行 `python -B tools/collect_rust_notices.py --output tmp/notices104`，退出码 `0`，生成 `tmp/notices104/manifest.json`，`complete=true`。汇总为 416 个闭包包（409 个第三方 crate、7 个本地项目包），409 个第三方 crate 中有 31 个 proc-macro，409 个第三方包有许可原文，0 个缺失，共复制 757 份原文；锁定补录 15 个包、25 份原文、2 个仓库地址，`issues=0`。该结果只表示离线机械核对通过，不证明最终二进制覆盖或法律义务已全部满足。
- `seahash 4.1.0` 的锁定补录来源为 `https://gitlab.redox-os.org/redox-os/seahash` 的提交 `3088c5c912b70b586d27bf553fbe964e025a2c89`，补录 `LICENSE` 为 1023 字节，SHA-256 `23f18e03dc49df91622fe2a76176497404e46ced8a715d9d2b67a7446571cca3`。署名为锁定原包 `seahash-4.1.0.crate` 的 `Cargo.toml.orig` 中 `package.authors` 记录的 `ticki` 与 `Tom Almeida`。来源与署名分列，原文没有版权行，不推断或杜撰版权人和年份。
- 初次核对中的 15 个许可原文缺口在当前闭包中已由 14 个锁定补录包和 `desktop/compat/mac` 本地替换覆盖；`gpui-component-macros` 与 `zune-inflate` 的仓库地址缺口也由锁定补录的 `repository_evidence` 补足。`gpui-kit-assets 0.13.0` 仍只有缓存中的 `LICENSE-LUCIDE`，其 Apache-2.0 原文、12 个保留图标、MiSans CSS 快照、JetBrains Mono 哈希差异、云端 Python/Chromium/apt 原文、Windows 运行库及最终发行包覆盖仍需发布前核对。

## 初次核对原始记录（2026-12-17，快照 `d2abf1df12c2785dbca8cc7a2b3fec6e4e765673`）

核对基线为 `243f454a895fa471b17e006d27542d8f1b500a65`，事实核对快照 `d2abf1df12c2785dbca8cc7a2b3fec6e4e765673`（相对基线仅新增这两份文档），核对日期为 2026-12-17。依据只限仓库源码、锁文件、随仓第三方许可证文件、本机只读依赖缓存和已注册 Python 3.14 的安装元数据；Cargo 依赖闭包与许可证元数据使用本机缓存 registry 和带 `--locked --offline` 的离线命令核对，未联网。本文件记录可查证的版本、归属和上游入口，不构成法律意见，也不替代发行包必须附带的许可证原文。本记录仅反映上述事实核对快照，不代表相关安装包已生成或发行，新增镜像直接依赖由独立票处理，合入时由主控更新。

初次核对快照中，根目录没有 `LICENSE`。现有 `web/LICENSE`、`web/public/fonts/`、`web/public/licenses/rolling-number.txt` 等文件保持原样。项目自有部分的 MIT 计划、核查方法和发行前条件见 [许可核查记录](docs/um2api-v1/licensing.md)。

## 分发范围

| 范围 | 初次核对可核实内容（历史快照） | 发布前仍需确认 |
|---|---|---|
| Windows 桌面 | `desktop/Cargo.toml` 构建 `um-desktop`，依赖 `um-gateway`、`um-console` 与 `gpui-kit 0.13.0`。`desktop/build.rs` 通过 `embed-resource` 嵌入 `assets/UM云端控制台.ico`。 | 安装包和便携包尚未产出，最终文件名、同目录 `um-gateway.exe`、运行库和随包许可原文仍待打包票完成。 |
| 本机 Rust 二进制 | `um-gateway-candidate.exe` 与 `um-console-candidate.exe` 由 `scripts/deploy-local-gateway.ps1` 构建，`um-console` 托管 `web/dist`。 | 最终安装器尚未生成。`um-gateway` 内嵌项目自有脚本 `playwright_worker.py`，外部 Python `playwright` 只在显式配置时使用，未随仓交付。 |
| 云端 Rust 发布包 | `um-cloud-deploy/package-release.sh` 携带 Linux `um-gateway`、`um-console`、`web/dist-cloud` 作为 `web/dist`、`share/` Python broker 与 `um-cloud-deploy/` 部署脚本。Rust 发布闭包不含 Playwright Python 包，`um-ops` 不进入发布闭包。 | `install.sh` 在目标机使用 `/opt/um-share/venv`（不存在时创建），从 `requirements.lock` 安装 Python 包，并下载 Playwright Chromium 到 `/opt/um-share/pw-browsers`，再写入 `console.env` 的 `CHAT2API_BROWSER_PATH`。当前提交树没有 `requirements.lock` 与 wheelhouse，默认发布包不携带 wheelhouse，仅显式传入 `--wheelhouse` 时复制。目标机 apt 包、Playwright Chromium 和 Python 包的实际许可原文仍需打包时收集。 |
| 历史 Python 产品路径 | 当前提交树没有 `chat2api/` 目录，也没有 `chat2api/LICENSE`。`um-cloud-deploy/RELEASE-MANIFEST.json` 是 `s2-20261113b` 的历史快照，仍引用旧 Python 路径。 | 不要把历史清单当作当前构建闭包。旧路径、历史运维入口和第三方原文均保留原处，本次不改动。 |

## Rust GUI 与框架

| 组件 | 版本 | 声明的许可证 | 已核对上游入口 | 本地证据与边界 |
|---|---|---|---|---|
| `gpui-kit` | 0.13.0 | Apache-2.0 | <https://github.com/longbridge/gpui-kit> | 本机 crate 缓存的许可证据只有 `Cargo.toml` 元数据，没有 `LICENSE` 文件，缓存本身含 `README.md`、`src/` 与 `tests/`。`desktop/Cargo.toml` 关闭默认特性，启用 `gpui-pre`、`component`、`assets`。 |
| `gpui-base` | 0.13.0 | Apache-2.0 | <https://github.com/longbridge/gpui-kit> | 本机 crate 缓存有 `LICENSE-APACHE`。 |
| `gpui-component` | 0.13.0 | Apache-2.0 | <https://github.com/longbridge/gpui-kit> | 本机 crate 缓存有 `LICENSE-APACHE`。 |
| `gpui-component-macros` | 0.13.0 | Apache-2.0 | 元数据未记录 repository | 本机 crate 缓存有 `LICENSE-APACHE`，属于 proc-macro 主机构建依赖。 |
| `gpui-pre` 及同系列 crate | 0.3.16 | Apache-2.0 | <https://github.com/zed-industries/zed> | 本机 crate 缓存有 `LICENSE-APACHE`，其中多个 crate 是 proc-macro。 |
| `gpui-kit-assets` | 0.13.0 | crate 代码声明 Apache-2.0，Lucide 资产声明 ISC，Feather 衍生图标声明 MIT | <https://github.com/longbridge/gpui-kit> | 本机 crate 缓存的许可文件只有 `LICENSE-LUCIDE`，没有 Apache-2.0 原文。 |
| `gpui-fast` 系列 | 0.1.22 | Apache-2.0 | <https://github.com/longbridge/gpui-fast> | 当前桌面启用 `gpui-pre`，`cargo tree` 正常依赖闭包没有该系列。 |

`gpui-kit-assets 0.13.0` 的 `lucide.json` 记录 Lucide `1.43.0`、归档地址 <https://api.github.com/repos/lucide-icons/lucide/tarball/1.43.0> 和 1,818 个规范图标。该 crate 缓存实际有 1,830 个 SVG，README 说明其中 1,818 个来自 Lucide，12 个是保留的 GPUI Kit 图标。README 声称默认 `Assets` 嵌入 101 个图标，但打包的 `default-icons.txt` 实际列出 106 个路径，且 106 个文件全部存在。`desktop/src/app/components/action.rs` 通过 `ExtraIcons` 额外嵌入 `Funnel`、`Download`、`ClipboardCopy` 三个图标，三者均存在于 `gpui-kit-assets` 的完整目录且不在 `default-icons.txt` 中。按当前源码，桌面实际嵌入 109 个 SVG，没有注册 `AllAssets`。本地 `LICENSE-LUCIDE` 覆盖 Lucide 的 ISC 与 Feather 衍生图标的 MIT，未列出那 12 个保留 GPUI Kit 图标的名称和单独许可，`github.svg` 也没有 Lucide 标记。

## Rust 运行时直接依赖与随附组件

下表列出发行二进制或桌面程序直接声明及 `bundled` 随附的第三方组件。`libsqlite3-sys` 是 `rusqlite` 的传递依赖，随附 SQLite 3.46.0 amalgamation。版本来自 `desktop/Cargo.lock` 与 `rust/Cargo.lock`，许可证和仓库地址来自离线 Cargo 元数据与本机 crate 缓存。

| 组件 | 版本 | 声明的许可证 | 已核对上游仓库入口 | 本地许可文件 |
|---|---|---|---|---|
| `async-channel` | 2.5.0 | Apache-2.0 OR MIT | <https://github.com/smol-rs/async-channel> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `aes-gcm` | 0.10.3 | Apache-2.0 OR MIT | <https://github.com/RustCrypto/AEADs> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `chrono` | 0.4.45 | MIT OR Apache-2.0 | <https://github.com/chronotope/chrono> | `LICENSE.txt` |
| `getrandom` | 0.2.17 | MIT OR Apache-2.0 | <https://github.com/rust-random/getrandom> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `hmac` | 0.12.1 | MIT OR Apache-2.0 | <https://github.com/RustCrypto/MACs> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `libc` | 0.2.191 | MIT OR Apache-2.0 | <https://github.com/rust-lang/libc> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `raw-window-handle` | 0.6.2 | MIT OR Apache-2.0 OR Zlib | <https://github.com/rust-windowing/raw-window-handle> | `LICENSE-APACHE.md`、`LICENSE-MIT.md`、`LICENSE-ZLIB.md` |
| `rusqlite` | 0.32.1 | MIT | <https://github.com/rusqlite/rusqlite> | `LICENSE` |
| `libsqlite3-sys` | 0.30.1 | MIT | <https://github.com/rusqlite/rusqlite> | `LICENSE`，`bundled` 特性编译随附 SQLite 3.46.0 |
| SQLite amalgamation | 3.46.0 | 源码内为公有领域奉献声明 | 仓库未记录上游 URL，见本机 crate 缓存 | 本机 crate 缓存的 `sqlite3/sqlite3.c` 含公有领域声明，发行前仍需核对随包声明 |
| `rustls` | 0.23.46 | Apache-2.0 OR ISC OR MIT | <https://github.com/rustls/rustls> | `LICENSE-APACHE`、`LICENSE-ISC`、`LICENSE-MIT` |
| `serde` | 1.0.229 | MIT OR Apache-2.0 | <https://github.com/serde-rs/serde> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `serde_json` | 1.0.154 | MIT OR Apache-2.0 | <https://github.com/serde-rs/json> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 | <https://github.com/RustCrypto/hashes> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `tempfile` | 3.27.0 | MIT OR Apache-2.0 | <https://github.com/Stebalien/tempfile> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `ureq` | 2.12.1 | MIT OR Apache-2.0 | <https://github.com/algesten/ureq> | `LICENSE-APACHE`、`LICENSE-MIT` |
| `webpki-root-certs` | 1.0.12 | CDLA-Permissive-2.0 | <https://github.com/rustls/webpki-roots> | `LICENSE`，含 CDLA-Permissive-2.0 原文 |
| `windows` | 0.62.2 | MIT OR Apache-2.0 | <https://github.com/microsoft/windows-rs> | `license-apache-2.0`、`license-mit` |

`um-gateway` 的正常依赖在 Linux 目标上另含 `libc`，`um-console` 与 `um-store` 在 Linux 目标上另含 `libc`，`um-broker` 在 Linux 目标上另含 `hmac`。`um-store` 的 `rusqlite` 使用 `bundled` 特性，因此编译随附 SQLite 3.46.0。桌面与工作区二进制还依赖项目自有的 `um-gateway`、`um-console`、`um-store`、`um-contract` 与 Linux `um-broker`，这些不是第三方 crate。

## Rust 传递依赖中的特别许可

按 `cargo tree --locked --offline -e normal` 汇总五个产品目标并去重后，共有 411 个正常闭包包，其中 405 个第三方 crate、6 个本地项目 crate。405 个第三方 crate 中，30 个是 proc-macro 主机构建依赖，375 个是非 proc-macro 正常依赖。按文档既有分类口径，375 个非 proc-macro 中有 320 个的许可证字段为常见许可、55 个为特别许可；30 个 proc-macro 中有 24 个的许可证字段为常见许可、6 个为特别许可。下表列出其余 55 个非 proc-macro 与 6 个 proc-macro（`bytemuck_derive 1.12.1`、`enum-iterator-derive 1.5.0`、`yoke-derive 0.8.4`、`zerocopy-derive 0.8.63`、`zerofrom-derive 0.1.8`、`zerovec-derive 0.11.7`），共 61 个不满足上述常见许可口径的 crate；版本和入口来自离线 Cargo 元数据。这里的常见许可指许可证字段为 `MIT`、`Apache-2.0`、`Unlicense`、`Zlib`，或其中两者之间的二选一组合（含 `/` 旧写法）；其余表达式计入特别许可表。该分类只用于统计，不对许可义务作法律判断。

| 声明的许可证 | crate 与版本 | 已核对上游仓库入口 |
|---|---|---|
| MPL-2.0 | `option-ext 0.2.0` | <https://github.com/soc/option-ext.git> |
| CDLA-Permissive-2.0 | `webpki-root-certs 1.0.12`、`webpki-roots 0.26.11`、`webpki-roots 1.0.12` | <https://github.com/rustls/webpki-roots> |
| Apache-2.0 AND ISC | `ring 0.17.14` | <https://github.com/briansmith/ring> |
| Apache-2.0 OR ISC OR MIT | `rustls 0.23.46` | <https://github.com/rustls/rustls> |
| ISC | `rustls-webpki 0.103.17`、`untrusted 0.9.0` | <https://github.com/rustls/webpki>、<https://github.com/briansmith/untrusted> |
| Unicode-3.0 | `icu_collections 2.4.0`、`icu_locale_core 2.4.0`、`icu_locale_fallback 2.4.0`、`icu_locale_fallback_data 2.4.0`、`icu_normalizer 2.4.0`、`icu_normalizer_data 2.4.0`、`icu_properties 2.4.0`、`icu_properties_data 2.4.0`、`icu_provider 2.4.0`、`icu_segmenter 2.4.0`、`icu_segmenter_data 2.4.0`、`litemap 0.8.3`、`potential_utf 0.1.6`、`tinystr 0.8.5`、`writeable 0.6.4`、`yoke 0.8.4`、`yoke-derive 0.8.4`、`zerofrom 0.1.8`、`zerofrom-derive 0.1.8`、`zerotrie 0.2.5`、`zerovec 0.11.9`、`zerovec-derive 0.11.7` | <https://github.com/unicode-org/icu4x> |
| (MIT OR Apache-2.0) AND Unicode-3.0 | `unicode-ident 1.0.27` | <https://github.com/dtolnay/unicode-ident> |
| (Apache-2.0 OR MIT) AND BSD-3-Clause | `encoding_rs 0.8.44` | <https://github.com/hsivonen/encoding_rs> |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | `rustix 1.1.6` | <https://github.com/bytecodealliance/rustix> |
| BSD-3-Clause | `exr 1.74.3`、`instant 0.1.13`、`lebe 0.5.3`、`sha1_smol 1.0.1`、`subtle 2.6.1`、`tiny-skia 0.12.0`、`tiny-skia-path 0.12.0` | <https://github.com/johannesvollmer/exrs>、<https://github.com/sebcrozet/instant>、<https://github.com/johannesvollmer/lebe>、<https://github.com/mitsuhiko/sha1-smol>、<https://github.com/dalek-cryptography/subtle>、<https://github.com/linebender/tiny-skia> |
| BSD-2-Clause | `arrayref 0.3.9` | <https://github.com/droundy/arrayref> |
| BSD-3-Clause OR Apache-2.0 | `moxcms 0.8.1`、`pxfm 0.1.30` | <https://github.com/awxkee/moxcms.git>、<https://github.com/awxkee/pxfm> |
| BSD-2-Clause OR Apache-2.0 OR MIT | `zerocopy 0.8.63`、`zerocopy-derive 0.8.63` | <https://github.com/google/zerocopy> |
| 0BSD | `enum-iterator 2.3.0`、`enum-iterator-derive 1.5.0` | <https://github.com/stephaneyfx/enum-iterator.git> |
| 0BSD OR MIT OR Apache-2.0 | `adler2 2.0.1` | <https://github.com/oyvindln/adler2> |
| BSL-1.0 | `xxhash-rust 0.8.21` | <https://github.com/DoumanAsh/xxhash-rust> |
| Apache-2.0 OR BSL-1.0 | `ryu 1.0.23` | <https://github.com/dtolnay/ryu> |
| CC0-1.0 | `notify 9.0.0` | <https://github.com/notify-rs/notify.git> |
| CC0-1.0 OR MIT-0 OR Apache-2.0 | `dunce 1.0.5` | <https://gitlab.com/kornelski/dunce> |
| MIT OR Apache-2.0 OR Zlib | `raw-window-handle 0.6.2`、`zune-core 0.5.3`、`zune-inflate 0.2.54`、`zune-jpeg 0.5.15` | <https://github.com/rust-windowing/raw-window-handle>、<https://github.com/etemesi254/zune-image> |
| MIT OR Zlib OR Apache-2.0 | `miniz_oxide 0.8.9`、`miniz_oxide 0.9.1` | <https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide> |
| Zlib OR Apache-2.0 OR MIT | `bytemuck 1.25.2`、`bytemuck_derive 1.12.1`、`tinyvec 1.13.3` | <https://github.com/Lokathor/bytemuck>、<https://github.com/Lokathor/tinyvec> |

`ring 0.17.14` 的本地缓存同时有 `LICENSE`、`LICENSE-BoringSSL` 与 `LICENSE-other-bits`。`encoding_rs`、`unicode-ident` 与 ICU4X 系列也有多个许可证原文文件。`zune-inflate` 的元数据未记录 repository，`gpui-component-macros` 的元数据也未记录 repository，但后者有 `LICENSE-APACHE`。完整 405 个第三方 crate 的版本、许可证表达式和仓库地址可通过 [许可核查记录](docs/um2api-v1/licensing.md) 中的离线命令复现；这些命令带 `--locked --offline`，未联网验证上游可达性或固定到具体 commit 的原文链接。本文件只逐项列出直接依赖与特别许可类别，发行包仍应为最终纳入二进制的全部第三方 crate 收集适用原文。直接依赖表与特别许可表的上游入口仅为仓库 URL，未固定到具体 commit 的 `LICENSE` 原文链接，固定链接需在联网或打包核对时按锁文件版本补齐并核验；本文件不判断具体许可义务，也不构成法律意见。

本地缓存中 405 个第三方 crate 有 390 个存在根目录许可证样式文件，以下 15 个未发现根目录许可证样式文件。它们仍需在打包前从上游补齐原文，不能仅凭 `Cargo.toml` 的许可证字段替代。

| crate | 版本 | 声明的许可证 | 已核对上游仓库入口 |
|---|---|---|---|
| `accesskit` | 0.25.2 | MIT OR Apache-2.0 | <https://github.com/AccessKit/accesskit> |
| `accesskit_consumer` | 0.39.2 | MIT OR Apache-2.0 | <https://github.com/AccessKit/accesskit> |
| `accesskit_windows` | 0.35.2 | MIT OR Apache-2.0 | <https://github.com/AccessKit/accesskit> |
| `gpui-kit` | 0.13.0 | Apache-2.0 | <https://github.com/longbridge/gpui-kit> |
| `lyon_geom` | 1.0.20 | MIT OR Apache-2.0 | <https://github.com/nical/lyon> |
| `lyon_path` | 1.0.19 | MIT OR Apache-2.0 | <https://github.com/nical/lyon> |
| `mac` | 0.1.1 | MIT/Apache-2.0 | <https://github.com/reem/rust-mac.git> |
| `profiling` | 1.0.18 | MIT OR Apache-2.0 | <https://github.com/aclysma/profiling> |
| `profiling-procmacros` | 1.0.18 | MIT OR Apache-2.0 | <https://github.com/aclysma/profiling> |
| `rust-i18n-macro` | 4.2.4 | MIT | <https://github.com/longbridge/rust-i18n> |
| `rust-i18n-support` | 4.2.4 | MIT | <https://github.com/longbridge/rust-i18n> |
| `seahash` | 4.1.0 | MIT | <https://gitlab.redox-os.org/redox-os/seahash> |
| `svg_fmt` | 0.4.5 | MIT/Apache-2.0 | <https://github.com/nical/rust_debug> |
| `taffy` | 0.16.1 | MIT | <https://github.com/DioxusLabs/taffy> |
| `zune-inflate` | 0.2.54 | MIT OR Apache-2.0 OR Zlib | 元数据未记录 repository |

## 字体与图标资产

| 资产 | 当前版本或来源 | 许可证与本地原文 | 上游入口 |
|---|---|---|---|
| MiSans | `misans-webfont 4.3.1`，字体版本 4.003，4 个字重，753 个 WOFF2 分片 | [MiSans-license.pdf](web/public/fonts/MiSans-license.pdf)、[NOTICE.txt](web/public/fonts/NOTICE.txt)、[UPSTREAM-README.md](web/public/fonts/misans-webfont-4.3.1/UPSTREAM-README.md) 与 [source.json](web/public/fonts/misans-webfont-4.3.1/source.json) 存在。753 个分片的字节数和 SHA-256 与 `source.json` 一致。 | <https://hyperos.mi.com/font/download>、<https://github.com/mobeicanyue/misans-webfont>、<https://registry.npmjs.org/misans-webfont/-/misans-webfont-4.3.1.tgz> |
| MiSans 许可条件 | [MiSans-license.pdf](web/public/fonts/MiSans-license.pdf) 中英双语原文存在，[UPSTREAM-README.md](web/public/fonts/misans-webfont-4.3.1/UPSTREAM-README.md) 也摘录了小米许可条款。 | 原文要求在软件中特别注明使用 MiSans 字体，保留版权声明和协议，限制对字体本身改编、二次开发或单独再分发。发布前需由维护者复核当前打包和声明方式是否满足原文要求。 | <https://hyperos.mi.com/font/download> |
| JetBrains Mono | `JetBrainsMono-wght.ttf`，来自 `google/fonts` 的 `ofl/jetbrainsmono`，`source.json` 记录提交 `6e4b84c976cadb3c49a40fd9a1c203e4f7fcf2da` | [OFL.txt](web/public/fonts/jetbrains-mono/OFL.txt) 为 SIL Open Font License 1.1，版权 2020 The JetBrains Mono Project Authors。字体文件字节数和 SHA-256 与 [source.json](web/public/fonts/jetbrains-mono/source.json) 一致，但当前 `OFL.txt` 为 4,492 字节、SHA-256 `ef2870fd9ccb5f68d6b89aba72c3b30a27ab66f317b41d8c2c048693236bee01`，与 `source.json` 记录的 4,399 字节、`b2fe5e8987594e9ffd1d2ca52a2f5d73eb8335243893c5d6254b5ad69269591d` 不一致。 | <https://github.com/google/fonts/tree/main/ofl/jetbrainsmono>、<https://github.com/JetBrains/JetBrainsMono> |
| 桌面内嵌图标 | `gpui-kit-assets 0.13.0` 默认 106 个加桌面额外 3 个，共 109 个 SVG | 本机 crate 缓存有 `LICENSE-LUCIDE`，包含 Lucide ISC 与 Feather 衍生图标 MIT 原文。12 个保留的 GPUI Kit 图标没有单独归属清单。 | <https://api.github.com/repos/lucide-icons/lucide/tarball/1.43.0>、<https://github.com/longbridge/gpui-kit> |
| Web 与桌面应用图标 | `assets/AI网关控制台.ico`、`assets/UM云端控制台.ico`、`assets/UM云端控制台-transparent.ico` 及 `web/public/icons/` | 仓库说明记录云图标源图由用户提供，`web/scripts/build-icons.mjs` 与 `tools/build-cloud-icons.py` 生成派生图标。`web/public/favicon.ico` 与 `assets/AI网关控制台.ico` 字节一致，云图标与 `assets/UM云端控制台.ico` 字节一致。未发现第三方图标许可文件，权属仍需维护者确认。 | 见 [云图标来源说明](assets/cloud-console-icon-source/README.md) 与 [控制台图标来源说明](assets/console-icon-source/README.md) |

[NOTICE.txt](web/public/fonts/NOTICE.txt) 记录 MiSans 与 JetBrains Mono 的归属、来源和许可文件位置。[UPSTREAM-README.md](web/public/fonts/misans-webfont-4.3.1/UPSTREAM-README.md) 记录 `misans-webfont 4.3.1` 的仓库声明 Apache-2.0，而字体本身使用单独的 MiSans 许可。当前目录没有 `misans-webfont` 的 Apache-2.0 原文，`light`、`regular`、`demibold`、`bold` 四个 `upstream.css.txt` 也随 `web/public` 进入构建产物。打包前需确认这些上游 CSS 快照的许可原文是否需要随包附带。

## Web 构建与运行产物

`web/package.json` 没有 `dependencies`，只有 7 个直接 `devDependencies`。`web/package-lock.json` 共 73 个包条目，全部来自开发、构建或测试依赖。7 个直接开发依赖的锁定版本为 `esbuild 0.28.2`、`husky 9.1.7`、`lint-staged 17.6.0`、`playwright 1.65.0`、`prettier 3.9.10`、`typescript 5.9.3`、`vite 7.3.6`，其中 `playwright` 与 `typescript` 为 Apache-2.0，其余 5 个为 MIT，本机 `web/node_modules` 中这 7 个目录及各自许可证文件均存在。73 个条目的锁文件许可证字段为 67 个 MIT、3 个 Apache-2.0、2 个 ISC（`picocolors`、`yaml`）和 1 个 BSD-3-Clause（`source-map-js`）。本机 `web/node_modules` 仅存在 23 个对应目录，其中 3 个已安装平台包 `@esbuild/win32-x64`、`@rollup/rollup-win32-x64-gnu`、`@rollup/rollup-win32-x64-msvc` 没有 `LICENSE` 文件，其余 50 个目录未安装。本段只确认 7 个直接开发依赖的原文均在本机目录中，该目录不能作为 73 个条目的完整许可原文集合，本次未联网补齐其余原文。

`web/vite.config.ts` 没有关闭 `build.modulePreload.polyfill`。Vite 7.3.6 本机安装源码会在模块脚本不是 `async` 时把 modulepreload polyfill 注入入口脚本，`web/index.html` 的入口脚本没有 `async` 属性。按源码逻辑，构建流程会向入口注入这段 Vite MIT 代码，实际产物字节未在本票构建验证。Vite、TypeScript、esbuild、Playwright、Prettier、Husky 与 lint-staged 本身不随前端作为独立包分发。

`web/public/` 会被 Vite 复制到 `web/dist` 或 `web/dist-cloud`。当前静态文件包含 MiSans 与 JetBrains Mono 字体及许可文件、`web/public/favicon.ico`、`web/public/icons/` 项目图标、`web/public/manifest.webmanifest`、`web/public/sw.js` 与 [rolling-number.txt](web/public/licenses/rolling-number.txt)。[web/LICENSE](web/LICENSE) 是现有前端目录的 MIT 文本，版权行为 `Copyright (c) 2026 LBEILC`，[web/package.json](web/package.json) 的 `license` 为 `MIT`。本次不改动这些文件，也不把它们解释为根目录或全仓许可。

[rolling-number.txt](web/public/licenses/rolling-number.txt) 是 Kit Langton 的 MIT 许可文本，当前 `web/package.json` 与 `web/package-lock.json` 没有 `@kitlangton/rolling-number`，当前 `web/src` 也没有引用它。`web/vite.config.ts` 的注释仍提到旧的 prebuild 兼容补丁，但当前 `web/package.json` 没有 `prebuild` 脚本。`um-cloud-deploy/dependencies.lock.json` 与 `um-cloud-deploy/RELEASE-MANIFEST.json` 仍记录 `0.4.1` 和旧构建中的 `licenses/rolling-number.txt`。按当前源码，该包代码不在新构建中，许可文本仍会作为 `web/public/` 静态文件复制。

## 云端 Python 与目标机环境

`share/secret_protection.py` 在 AES-GCM 路径惰性导入 `cryptography`。`um-cloud-deploy/backup_restore/package.py` 与 `recovery.py` 也惰性导入 `cryptography`。`um-cloud-deploy/cloudflared/check-ingress.py` 导入 `PyYAML`。`um-cloud-deploy/dependencies.lock.json` 记录直接 Python 包 `cryptography 50.0.2`、`PyYAML 6.0.3`、`requests 2.34.2`、`playwright 1.64.1`，以及 9 个传递包。`um-cloud-deploy/install.sh` 在目标机使用 `/opt/um-share/venv`（不存在时创建），从 `requirements.lock` 安装这些 Python 包，并运行 `playwright install chromium` 下载浏览器。`um-cloud-deploy/bootstrap-wsl.sh` 是任务专用 Ubuntu 24.04 WSL2 环境的引导与 `--verify` 脚本，其验证块导入 `requests`、`playwright`、`yaml` 与 `cryptography`，不属于云端发布闭包。当前提交树没有 `requirements.lock` 与 wheelhouse，`package-release.sh` 仅在显式传入 `--wheelhouse` 时复制该目录。按本机 `py -3.14` 注册的 `%LOCALAPPDATA%\Programs\Python\Python314\python.exe`（3.14.10）只读核对解释器级 `Lib\site-packages`（不含用户级 `%APPDATA%\Python\Python314\site-packages`），直接包仅 `playwright 1.64.0` 与锁文件 `1.64.1` 不同，传递包 `certifi 2026.10.19` 与锁文件一致。默认 `sys.path` 还会检索用户级目录，其中 `certifi` 为 `2026.10.23`（用户级目录的差异为前次记录，本轮未复核，留待主控复核），因此必须区分路径类别。这些本机安装元数据只能作为线索，不能作为发布包证据。

[playwright_worker.py](rust/crates/gateway/src/login/playwright_worker.py) 是项目自有脚本，由 `um-gateway` 通过 `include_str!` 内嵌。它在 Windows 本机生产角色显式设置 `CHAT2API_LOGIN_PLAYWRIGHT_PYTHON` 时才启动并调用外部 Python `playwright`。桌面默认登录使用 Edge。云端 `install.sh` 下载 Playwright Chromium 到 `/opt/um-share/pw-browsers`，并把 `CHAT2API_BROWSER_PATH` 写入 `console.env`，`um-share-gateway.service` 读取该文件，Rust `SystemBrowserFactory` 优先使用这个覆盖值，因此正常安装后的云端默认登录浏览器是 Playwright Chromium。Rust 发布闭包本身不含 Playwright Python 包，云端目标机安装的 Python 包与 Chromium 仍需纳入许可收集。

`um-cloud-deploy/dependencies.lock.json` 还记录 117 个目标机 apt 包与 Playwright Chromium 156.0.8078.4。这些由安装脚本在目标机安装或下载，不是 Rust 发布包内的文件。它们的版本和许可原文没有随仓保存。`um-cloud-deploy/verify-release.ps1` 与 `install.sh` 引用 `um-cloud-deploy/requirements.lock`，当前提交树没有该文件。

## 仅开发、测试或可选环境依赖

以下内容不随产品运行包作为独立第三方包分发。

- Rust `dev-dependencies` 与 `build-dependencies` 包括 `embed-resource 3.0.12`、`hex`、`tempfile` 的测试用途、`um-test-harness`、`gpui-kit` 的 `test-support` 特性以及 Rust 测试夹具。`tempfile 3.27.0` 同时是 `um-desktop` 的正常依赖，因此计入桌面闭包。
- `um-ops` 是项目自有运维 CLI。`scripts/build-linux-rust.sh` 默认只构建 `um-gateway` 与 `um-console`，`um-cloud-deploy/package-release.sh` 只携带这两个 Rust 二进制，`um-ops` 不进入发布闭包。
- `tools/build-cloud-icons.py` 使用 Pillow，`docs/um2api-v1/measure.py` 使用 Pygments，`web/scripts/build-icons.mjs` 与浏览器门禁使用 Playwright 和本机 Chrome。这些属于开发或构建工具，未随产品分发。
- `um-cloud-deploy/bootstrap-wsl.sh` 仅用于任务专用 Ubuntu 24.04 WSL2 环境的引导和 `--verify`，其 `/srv/um-share/pw-browsers` 中的 Playwright Chromium 与 ffmpeg 不属于云端发布闭包。云端目标机 `/opt/um-share/pw-browsers` 中的 Chromium 是 `install.sh` 安装的运行时依赖，见上一节。真实浏览器资料、账号、凭据和运行日志不属于分发内容。

## 初次核对缺失证据与打包入口（历史快照）

- 初次核对时，根目录没有 `LICENSE`，`THIRD_PARTY_NOTICES.md` 尚未被任何当前打包脚本复制进 Windows 安装包或云端发布包。Windows 安装与便携打包脚本也尚未存在。
- 初次核对时，`gpui-kit 0.13.0` 与 `gpui-kit-assets 0.13.0` 的 Apache-2.0 原文不在本机 crate 缓存中。15 个 Rust 第三方 crate 的根目录许可证样式文件缺失。12 个保留的 GPUI Kit 图标缺少名称清单和单独许可。
- `misans-webfont 4.3.1` 的上游 CSS 快照随包分发，但当前目录没有其 Apache-2.0 原文。`JetBrains Mono` 的 `OFL.txt` 与 `source.json` 哈希记录不一致。
- `um-cloud-deploy/requirements.lock` 与 wheelhouse 缺失，云端目标机 Python 包（含 `requests`、`playwright`）、Playwright Chromium 与 apt 包的许可证原文未随仓保存。本机 Python 安装元数据按解释器级路径类别只能作为线索。
- 最终 Windows 运行库交付方式尚未决定，`runtime-study.md` 记录的直接导入包括 `VCRUNTIME140.dll`、UCRT 及 Windows 图形组件，随包许可原文仍需在打包票收集。
- 初次核对时，上游入口仅为仓库 URL，未按锁定版本或 commit 固定 `LICENSE` 原文链接，联网或打包核对时需逐项补齐并核验。
- 完整版本、核查命令、已知边界和项目自有 MIT 计划的前置条件见 [许可核查记录](docs/um2api-v1/licensing.md)。
