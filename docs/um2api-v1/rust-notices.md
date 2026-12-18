# Rust 第三方许可材料离线收集

`tools/collect_rust_notices.py` 用于候选打包前从当前工作树和本机 Cargo 缓存收集第三方 Rust 许可原文与清单。工具只核对本地证据，不作法律判断，不修改根 `LICENSE`、`THIRD_PARTY_NOTICES.md`、现有许可声明或打包产物。许可背景见 [许可核查记录](licensing.md) 与 [第三方归属说明](../../THIRD_PARTY_NOTICES.md)。

## 最新五目标严格盘点（2026-12-17）

2026-12-17 在当前票枝工作树根执行 `python -B tools/collect_rust_notices.py --output tmp/notices104`，退出码 `0`，生成 `tmp/notices104/manifest.json`，`complete=true`。本次仍只使用仓库文件、锁文件和离线 Cargo 缓存，未联网、未生成或发行最终安装包。

- 汇总为 416 个闭包包（409 个第三方 crate、7 个本地项目包），409 个第三方 crate 中有 31 个 proc-macro，409 个第三方包有许可原文，0 个缺失，共复制 757 份原文；锁定补录 15 个包、25 份原文、2 个仓库地址，`issues=0`。
- `desktop/compat/mac` 是桌面端私有 MIT 宏兼容包 `mac 0.1.1`，通过 `desktop/Cargo.toml` 的 `[patch.crates-io]` 替换 registry `mac 0.1.1`。其 `LICENSE` 与根 `LICENSE` 字节一致，只适用于该兼容包自身，不是上游 registry `mac 0.1.1` 的许可证原文，也不代表豁免上游缺口；registry `mac` 缺口已不在最新第三方闭包中。
- `seahash 4.1.0` 已由 `tools/rust_notices/manifest.json` 的锁定补录解析。来源为 `https://gitlab.redox-os.org/redox-os/seahash` 的提交 `3088c5c912b70b586d27bf553fbe964e025a2c89`，补录 `LICENSE` 为 1023 字节、SHA-256 `23f18e03dc49df91622fe2a76176497404e46ced8a715d9d2b67a7446571cca3`。署名为锁定原包 `Cargo.toml.orig` 的 `package.authors` 记录的 `ticki` 与 `Tom Almeida`。来源与署名分列，许可原文没有版权行，不推断或杜撰版权人和年份。
- 最新 `complete=true` 只表示离线机械规则通过，不证明最终二进制、链接器裁剪、Windows 运行库、最终安装包或法律义务已全部覆盖；下文各日期小节保留当时原始结论。

## 收集范围与规则

五个固定目标对应桌面与云端候选二进制：

| 目标包 | manifest | Rust target |
|---|---|---|
| `um-desktop` | `desktop/Cargo.toml` | `x86_64-pc-windows-msvc` |
| `um-gateway` | `rust/Cargo.toml` | `x86_64-pc-windows-msvc` |
| `um-console` | `rust/Cargo.toml` | `x86_64-pc-windows-msvc` |
| `um-gateway` | `rust/Cargo.toml` | `x86_64-unknown-linux-gnu` |
| `um-console` | `rust/Cargo.toml` | `x86_64-unknown-linux-gnu` |

- 闭包来自 `cargo tree --locked --offline -e normal --manifest-path <manifest> --target <target> -p <package> --prefix none --format '{p}|{l}|{r}'`，只包含当前启用的 normal 依赖，含 proc-macro，不按全量锁文件猜测，也不纳入 dev、build 或未启用包。
- 包目录、许可表达式、来源、仓库链接与 `license-file` 来自带 `--locked --offline --filter-platform <target>` 的 `cargo metadata`。本地项目包计入闭包统计，但不进入第三方清单。
- 第三方包按包名、版本与来源去重，合并各自适用目标。清单记录仓库链接、许可表达式、原文相对文件名与 SHA-256；原文按包与版本写入输出目录的 `licenses/` 下。
- 当 `tools/rust_notices/manifest.json` 存在时自动加载锁定补录，只补 metadata 缺失的许可证原文或仓库链接，不覆盖已声明的许可证文件、许可表达式或仓库链接。补录条目按 registry 来源、版本、许可表达式、仓库链接与 `Cargo.lock` 的 crate checksum 精确匹配，记录来源仓库、提交与用途。
- 补录原文按锁定路径读取，只接受普通文件，拒绝绝对路径、越界路径、符号链接、junction 或其他重解析路径，并逐文件核对大小、SHA-256 与 Git blob。清单目录中的未引用文件、未引用目录、重复或冲突条目会使自检失败，严格模式不写出，显式盘点也返回非零。
- 元数据声明了 `license-file` 时只使用该文件。否则检查包根目录中 `LICENSE`、`LICENCE`、`COPYING`、`NOTICE`、`UNLICENSE`、`COPYRIGHT` 及其扩展名或后缀变体。
- 缺失、歧义、空文件、越界路径、符号链接或缓存不完整都会写入 `issues`，并将 `complete` 置为 `false`。默认严格模式遇到任何问题都返回非零且不创建输出目录。显式 `--inventory` 可写出盘点清单与可读取原文，但 `complete=false` 不代表校验通过；Cargo 命令失败或输出不可解析时仍返回非零。
- `complete=true` 只表示按上述机械规则找到了非空许可样式文件并记录了元数据，不证明许可表达式中的每项义务都已满足，也不替代人工复核。
- 只有清单文件实际位于本工作树内的无来源包才视作本地项目。仓库和注册表链接不接受用户信息、查询串或片段。Git 来源要有十六进制提交标识，查询串只接受一个十六进制 `rev`。无法核对的值记录为问题，报告中省略原值。工具检查这些格式，不验证域名归属或链接是否公开可用。
- 输出目录必须是当前工作树 `tmp/` 下尚不存在的新子目录。已有目录、文件、符号链接、`tmp` 本身及越界路径都会被拒绝。清单不写主机绝对路径或隐私字段，按确定排序生成，重复运行可得到相同清单；生成的第三方原文只留在 `tmp/`，暂不入库。

## 使用

在工作树根执行：

```powershell
python tools/collect_rust_notices.py --output tmp/rust-notices-s7
python tools/collect_rust_notices.py --output tmp/rust-notices-s7-inventory --inventory
python -B tools/test_collect_rust_notices.py -v
```

输出目录包含 `manifest.json` 和 `licenses/<包名>-<版本>-<来源哈希>/<原文件名>`。`manifest.json` 的 `summary` 给出动态计数与缺口数，`packages` 记录每个第三方包的适用目标、仓库链接、许可表达式、proc-macro 标记、原文相对路径与 SHA-256，`issues` 记录未通过项。重新收集前须使用新的 `tmp/` 子目录，工具不会覆盖已有目录。

## 初次五目标盘点（2026-12-17，历史快照）

2026-12-17 在当前工作树分支 `codex/um2api-s7-notices`、起点提交 `744ced6b29ce15750e973d0474c2e8382a64adb3` 上运行。环境为 `cargo 1.100.0 (3acc79c0c 2026-11-05)` 与 `rustc 1.100.0 (0ef1bc386 2026-11-09)`。

- 盘点命令：`python -B tools/collect_rust_notices.py --output tmp/rust-notices-s7-inventory --inventory`，退出码 `0`，清单保留在 `tmp/rust-notices-s7-inventory/manifest.json`，`complete=false`。
- 复跑到 `tmp/rust-notices-s7-inventory-repro` 退出码 `0`，两份 `manifest.json` 逐字节一致，SHA-256 均为 `03ae1719a57723f11f1226d36ad4414e5edb90becabf477848e00bc3203b63f6`。
- 严格命令：`python -B tools/collect_rust_notices.py --output tmp/rust-notices-s7-strict`，退出码 `1`，未创建 `tmp/rust-notices-s7-strict`。
- 该轮闭包共 411 个包，其中 405 个第三方 crate、6 个本地项目 crate；405 个第三方 crate 中有 30 个 proc-macro。共复制 723 个许可原文文件，390 个第三方包有许可原文，15 个没有。
- 旧快照为 405 个第三方包与 15 个许可原文缺口。该轮仍为 405 个与 15 个，包数和许可原文缺口数量未变；15 个缺失包与 `THIRD_PARTY_NOTICES.md` 所列一致。该轮 `desktop/Cargo.toml` 新增 `image` 依赖与 `windows` 的 `Win32_System_WindowsProgramming` 特性，`desktop/Cargo.lock` 只新增 `image` 直接依赖引用，五目标闭包仍为 411 包（405 个第三方、6 个本地）。
- 该轮另有 2 个仓库链接缺口：`gpui-component-macros 0.13.0` 与 `zune-inflate 0.2.54` 的 metadata 未提供 `repository`，旧文档已记录这两项。许可表达式缺口为 0，总 `issues` 为 17（15 个许可原文缺口加 2 个仓库链接缺口）。
- `gpui-kit-assets 0.13.0` 该轮只复制到 `LICENSE-LUCIDE`，清单按机械规则记为有许可原文；它是否覆盖声明的 Apache-2.0 仍属人工核查范围，工具不作法律判断。
- 离线盘点不验证外部链接，也不检查链接器裁剪结果、嵌入资源、安装包或 Windows 运行库。锁文件或缓存变化后须换新目录重跑。

### 收集工具回归

在上述票枝根目录补测外部路径、本机文件链接、带用户信息和查询参数的来源。旧逻辑会把测试标记写进清单，或把树外路径误判为本地包。修正后，`python -B tools/test_collect_rust_notices.py -v` 的 12 项测试通过。对 `tools/collect_rust_notices.py` 和 `tools/test_collect_rust_notices.py` 运行 `python -B -m ruff check` 和 `python -B -m ruff format --check` 均通过。

将上述严格检查和盘点命令分别改用新目录 `tmp/rust-notices-strict60`、`tmp/rust-notices-green60`。严格检查退出码为 1，没有写出目录。盘点退出码为 0，保留 17 个问题。按相对路径逐一比对，清单和 723 份原文的 SHA-256 与首轮盘点完全相同。未将临时盘点文件放入发行包。

2026-12-17，从 `1f21e4a` 继续补测三类边界。包根、上层目录或 `Cargo.toml` 经由链接指向其他位置时，跳过原文并标记 `unsafe_link`。同一包的许可或来源资料在不同目标间不一致时，清单和该包都标记为不完整。即使 `cargo tree` 正常退出，空白输出也会使严格模式和盘点模式失败。

在同一工作树根重跑上述单元测试及两条 Ruff 检查，15 项测试全部通过，静态检查和格式检查通过。将输出目录分别换成 `tmp/rust-notices-strict62`、`tmp/rust-notices-green62`，严格模式仍以 1 退出且未生成目录。盘点模式以 0 退出，清单仍有 17 个问题。按相对路径比较 724 个文件的 SHA-256，全部与首轮相同。

## 按发布版本补查上游（2026-12-17，历史）

2026-12-17 以本页盘点的版本为准，另行只读核对了 15 个原文缺口和 2 个关联包。收集工具本身仍完全离线。以下链接指向当时核对的提交，仓库首页或最新分支不能代替对应版本。

在集成工作树 `a657b5d` 下运行 `cargo metadata --offline --locked --format-version 1 --manifest-path desktop/Cargo.toml --filter-platform x86_64-pc-windows-msvc`。按包名和版本定位原始发布包，从 `.cargo_vcs_info.json` 读取提交和包内路径。`mac` 的发布包缺这份元数据，改用同名版本标签对应的提交。对每个包逐字节比较上游 `Cargo.toml` 与发布包 `Cargo.toml.orig`（无该文件时用 `Cargo.toml`），再比对 `src/lib.rs`。17 个包的 34 份文件全部相符。

其中 13 个缺口有可核对的上游根目录文件。GitHub Trees API 返回的文件对象 ID 与下载原文的 Git blob 摘要一致。另对原文计算 SHA-256，原始文件与摘要保留在本机核查目录。表中保留声明、附加归属和许可原文之间的区别，未据此改变离线清单的状态。

| 缓存缺少原文的包 | 对应上游提交的文件 |
| --- | --- |
| `accesskit 0.25.2`、`accesskit_consumer 0.39.2`、`accesskit_windows 0.35.2` | [LICENSE-APACHE](https://github.com/AccessKit/accesskit/blob/f3026222559c7f5f46d8f25cb7404de68eb149f0/LICENSE-APACHE) · [LICENSE-MIT](https://github.com/AccessKit/accesskit/blob/f3026222559c7f5f46d8f25cb7404de68eb149f0/LICENSE-MIT) · [LICENSE.chromium](https://github.com/AccessKit/accesskit/blob/f3026222559c7f5f46d8f25cb7404de68eb149f0/LICENSE.chromium) |
| `gpui-kit 0.13.0` | [LICENSE-APACHE](https://github.com/longbridge/gpui-kit/blob/24bbe05a8345e463355792e6d070f2269aec2e7a/LICENSE-APACHE) |
| `lyon_geom 1.0.20` | [LICENSE-APACHE](https://github.com/nical/lyon/blob/db98d26a1a90076a7a894262dcb51117eef643c8/LICENSE-APACHE) · [LICENSE-MIT](https://github.com/nical/lyon/blob/db98d26a1a90076a7a894262dcb51117eef643c8/LICENSE-MIT) |
| `lyon_path 1.0.19` | [LICENSE-APACHE](https://github.com/nical/lyon/blob/56219c95c658d4f39de7b190d98e57d5773ba241/LICENSE-APACHE) · [LICENSE-MIT](https://github.com/nical/lyon/blob/56219c95c658d4f39de7b190d98e57d5773ba241/LICENSE-MIT) |
| `profiling 1.0.18`、`profiling-procmacros 1.0.18` | [LICENSE-APACHE](https://github.com/aclysma/profiling/blob/8271551172eb6fa4cba47369aedd93790c623df9/LICENSE-APACHE) · [LICENSE-MIT](https://github.com/aclysma/profiling/blob/8271551172eb6fa4cba47369aedd93790c623df9/LICENSE-MIT) |
| `rust-i18n-macro 4.2.4`、`rust-i18n-support 4.2.4` | [LICENSE](https://github.com/longbridge/rust-i18n/blob/5f3ea5ba03395f2f2908e3587e01788cfdfd3555/LICENSE) |
| `svg_fmt 0.4.5` | [LICENSE](https://github.com/nical/rust_debug/blob/93f414cd572b5c2781df93dbdc068ed13443d05a/LICENSE) |
| `taffy 0.16.1` | [LICENSE](https://github.com/DioxusLabs/taffy/blob/d0ab9cf7344d702d2d24774d31e5237bde989c14/LICENSE) |
| `zune-inflate 0.2.54` | [LICENSE-ZLIB](https://github.com/etemesi254/zune-image/blob/69502ce83fdfecdd0beefd677e2abb3781b29d98/LICENSE-ZLIB) · [LICENSE.md](https://github.com/etemesi254/zune-image/blob/69502ce83fdfecdd0beefd677e2abb3781b29d98/LICENSE.md) |

- `gpui-kit-assets 0.13.0` 与 `gpui-component-macros 0.13.0` 同属表中 `gpui-kit` 的提交。额外核对了这两个包的清单与库入口。`LICENSE-DOCS.md` 对应文档，未计作代码许可。`LICENSE-LUCIDE` 及其他图标的来源仍需单独核对。
- 两处缺失的仓库地址有了版本证据。`gpui-component-macros` 对应 [GPUI Kit 的宏目录](https://github.com/longbridge/gpui-kit/tree/24bbe05a8345e463355792e6d070f2269aec2e7a/crates/component-macros)，`zune-inflate` 对应 [zune-image 的压缩库目录](https://github.com/etemesi254/zune-image/tree/69502ce83fdfecdd0beefd677e2abb3781b29d98/zune-inflate)。该轮元数据中的空值仍如实保留；后续锁定补录提供了仓库证据。
- 两个 `lyon` 包的 `LICENSE-APACHE` 是简短声明，旁边另有 MIT 文本。`zune-inflate` 的 `LICENSE.md` 是声明，仓库另有 Zlib 文本。仓库中的文件名不能单独证明覆盖了发行包内的所有内容。

### 补查时仍缺少原文的两个包

- [mac 0.1.1](https://github.com/reem/rust-mac/tree/66afc663b68a65633ea165c742b5a9c6734581c2) 的发布标签对应 13 条递归树记录。`Cargo.toml` 与 `README.md` 声明 MIT/Apache-2.0，未找到独立许可文本。
- [seahash 4.1.0](https://gitlab.redox-os.org/redox-os/seahash/-/tree/94b632aeac099031c373599313d5b5f0acbbaec0) 的发布提交对应 17 条递归树记录。`Cargo.toml` 声明 MIT，未找到独立许可文本。

当时这两项保留为待核实。没有把通用许可模板、其他版本文件或自行推断的版权人补进发行材料。候选打包时还应按实际分发内容核查文件覆盖关系、版权行、附加声明和最终安装包。

## 合入后的五目标复核（2026-12-17，历史）

2026-12-17 在本地集成枝根目录 `5de9979` 复核收集工具 `5e8062b`。执行 `python -B tools/test_collect_rust_notices.py` 通过 15 项。按上文使用方式执行严格模式，退出码为 1，没有创建输出目录。加 `--inventory` 分别输出到 `tmp/rust-notices-green64` 和 `tmp/rust-notices-recheck64`，两次退出码为 0，均为 `complete=false`。清单 SHA-256 同为 `158a3abbed617d7fc5eaee47fced8ac0bd65a5f229b34bdc7a0aa7cce8e2c17f`。

两份集成清单各含 405 个第三方包，另有 6 个本地包。390 个第三方包收集到共 723 份原文。首次要求票枝与集成枝清单完全相同时检查失败。核对后发现集成枝已引入网关实例验证，`hmac 0.12.1` 的适用目标从 1 个变成 5 个。逐项复核确认只有这一处目标列表变化，723 份原文逐字节相同。仍缺 15 份包级原文与 2 个仓库地址。日志在主工作树 `tmp/um2api-phase3/resume1214/ntVerify64.log` 和 `ntRecheck64.log`。该轮此工具尚未接入发行打包流程；最新 Windows 打包流程已要求严格清单，盘点结果仍不能替代发行许可审核结论。

## 锁定许可材料补录（2026-12-17，首轮历史）

2026-12-17 在当前票枝 `codex/um2api-s7-supplement`、固定起点 `c2cee46b6102c6a2b39941f9131f67d7d79a4916` 上完成。主控从对应官方提交核对了两份源码、原文 SHA-256 与 Git blob，证据仅放在本工作树 `tmp/um2api-s7-supplement/evidence75/`。收集器保持完全离线，不访问上游或下载材料。

- 该轮锁定清单位于 `tools/rust_notices/manifest.json`，记录 14 个可解决包的 registry 来源、版本、crate checksum、许可表达式、仓库、提交、用途和原文摘要。15 份原文放在 `tools/rust_notices/licenses/<提交>/`，复制后逐文件核对大小、SHA-256 与 Git blob。
- 13 个包获得缺失的许可原文，`gpui-component-macros 0.13.0` 只补缺失的仓库地址，`zune-inflate 0.2.54` 同时补两项。`gpui-kit-assets 0.13.0` 原本已有本地原文，未加入补录清单。
- 该轮 `mac 0.1.1` 与 `seahash 4.1.0` 未找到对应版本的独立许可原文，未加入清单，也未使用通用模板补写。该轮严格模式因这两项失败，`complete=false`；后续 `seahash` 已补录，`mac` 由 `desktop/compat/mac` 本地替换解决。
- 收集器从对应 manifest 同目录的 `Cargo.lock` 读取 registry 包 checksum，避免依赖 Cargo metadata 未携带的字段。补录失败时不会修改已声明的许可表达式、`license-file` 或仓库链接。

在票枝根目录以 Python `3.14.10` 运行，环境设置 `PYTHONUTF8=1`、`CARGO_INCREMENTAL=0`、`CARGO_BUILD_JOBS=2`。

- 回归命令 `python -B tools/test_collect_rust_notices.py -v`，20 项测试通过。新增测试覆盖仅补缺失、已有材料不覆盖、许可与仓库错配、registry 来源与版本及校验和不匹配、`Cargo.lock` checksum、未解决缺口、清单篡改、路径越界、普通文件类型与重解析路径。
- 最终盘点命令 `python -B tools/collect_rust_notices.py --output tmp/um2api-s7-supplement/rust-notices-inventory75-final --inventory`，退出码 `0`，清单 SHA-256 为 `f53e1d6d562425484836b4b954cf5945b211d6224d2bba302a5768551725a911`。结果含 405 个第三方包、6 个本地包、30 个 proc-macro、403 个有原文包、747 份原文，`supplement_packages=14`、`supplement_license_files=24`、`supplement_repositories=2`，`issues=2`，`complete=false`。
- 最终严格命令 `python -B tools/collect_rust_notices.py --output tmp/um2api-s7-supplement/rust-notices-strict75-final`，退出码 `1`，未创建输出目录，只报告 `mac 0.1.1` 与 `seahash 4.1.0` 的 `missing_license_file`。
- 本次只做材料补录和机械核验，不修改已声明的许可证，不推断作者，也不构成法律审核结论。工具未验证外部链接、链接器裁剪、安装包、Windows 运行库或最终发行包覆盖关系。

## mac 0.1.1 与 seahash 4.1.0 版本证据复核（2026-12-17，历史）

2026-12-17 在当前票枝 `codex/um2api-s7-license`、固定起点 `157b1060b55e95e9cf3b1c785c1cc118d9267b22` 上只读核对官方公开源码、crates.io 精确版本发布包和 Git 版本记录。没有修改上游仓库，也没有向上游提交评论或请求。收集器仍保持完全离线，只读取锁定补录材料。

### seahash 4.1.0

- crates.io 版本记录和本机 Cargo metadata 均给出 `license = "MIT"`、`repository = "https://gitlab.redox-os.org/redox-os/seahash"`；`desktop/Cargo.lock` 的 checksum 为 `1c107b6f4780854c8b126e228ea8869f4d7b71260f962fefb57b996b8959ba6b`。精确发布包 `seahash-4.1.0.crate` 的 SHA-256 与锁定值一致，包内 16 个文件没有许可样式文件。
- 官方 GitLab 的 `v4.1.0` 标签指向提交 `94b632aeac099031c373599313d5b5f0acbbaec0`，其递归树共 17 项，也没有许可文件。
- 官方 `master` 随后合并提交 `74c02182146d1edd7c91a9e6eddefc7390682a70`。其中新增许可的提交为 `3088c5c912b70b586d27bf553fbe964e025a2c89`，标题是 `fix: add missing MIT license text`，父提交正是 `94b632...`，只新增 1 个 `LICENSE` 文件、23 行，没有改动代码或其他文件。官方比较 `94b632...74c021` 也显示差异只有该文件。
- 该 `LICENSE` 的原文为 23 行、1023 字节、LF 换行，SHA-256 为 `23f18e03dc49df91622fe2a76176497404e46ced8a715d9d2b67a7446571cca3`，Git blob 为 `31aa79387f27e730e33d871925e152e35e428031`。原文没有单独列出版权人姓名或年份，只包含许可正文；本次原样保留，没有补写或猜测版权行。
- 适用依据是 `4.1.0` 已在 `Cargo.toml` 声明 MIT，而官方后续提交以该发布提交为父提交，明确补齐缺失的 MIT 原文，且只新增许可文件。清单以新增文件的提交 `3088c5...` 记录来源，并按 registry 来源、版本、checksum、许可表达式和仓库链接精确匹配 `4.1.0`。`tools/rust_notices/licenses/3088c5.../LICENSE` 已加入补录目录并暂存，大小、SHA-256 与 Git blob 均与官方原文一致。
- 补录后盘点中 `seahash 4.1.0` 为 `complete=true`，`supplement.commit` 为 `3088c5...`，`supplement.purposes` 为 `["license_text"]`；严格模式不再报告 `seahash`。

- 再核对锁定的 `seahash-4.1.0.crate` 时，使用 Python `tarfile` 只读遍历普通文件并检查 `copyright`、`©` 和年份前的 `(c)`，未检出单列的版权声明。`Cargo.toml.orig` 的 `package.authors` 列出 `ticki` 和 `Tom Almeida`。上游许可原文自身也没有单列版权行。来源与署名分列：来源为 `https://gitlab.redox-os.org/redox-os/seahash` 提交 `3088c5c912b70b586d27bf553fbe964e025a2c89`，署名为锁定原包元数据的 `ticki` 与 `Tom Almeida`；保留原文及摘要不变，不推断或杜撰版权人和年份。严格检查的 `complete` 只表示清单及文件核对结果。

### mac 0.1.1

- crates.io 版本记录给出 `license = "MIT/Apache-2.0"`、`repository = "https://github.com/reem/rust-mac.git"` 和 checksum `c41e0c4fef86961ac6d6f8a82609f55f31b05e4fce149ac5710e439df7619ba4`；精确发布包 `mac-0.1.1.crate` 的 SHA-256 与锁定值一致，12 个文件中没有许可样式文件。
- 官方 GitHub 的 `0.1.1` 标签、默认分支 `master` 都指向提交 `66afc663b68a65633ea165c742b5a9c6734581c2`；递归树共 13 项，没有许可文件。按 `LICENSE` 路径查询提交历史返回空列表，说明仓库历史中也没有许可文件提交。`Cargo.toml` 声明 `MIT/Apache-2.0`，`README.md` 只写 `MIT/Apache-2.0, like rust itself`，都没有完整许可原文或版权人声明。
- 官方 [issue #14](https://github.com/reem/rust-mac/issues/14) `Include LICENSE into the repo` 自 2019-03-11 保持开启。2026-09-15 的公开评论请求维护者提供适用于 `0.1.1` 的完整许可与版权通知；截至本次读取没有维护者回复。该评论只是公开请求，不替代版权人授权或完整原文。
- 在该轮复核中，因此 `mac 0.1.1` 仍未加入补录清单，没有用通用 MIT/Apache 模板、其他项目文件或自行推断的版权人替代，也没有豁免或降低严格模式。
- 可核实补齐路径是取得上游维护者或版权人给出、明确适用于 `0.1.1` 的完整许可与版权通知，或取得可核对的上游提交/发行文件；随后记录精确来源、长度、SHA-256 与 Git blob 并入库。若发行前仍无法取得，则应移除或替换该依赖，不能用模板补齐。

### 历史验证（2026-12-17）

在票枝根目录以 Python `3.14.10` 运行，环境设置 `PYTHONUTF8=1`、`CARGO_BUILD_JOBS=1`、`CARGO_INCREMENTAL=0`、`CARGO_PROFILE_TEST_DEBUG=0`，并使用票枝内独立临时 `CARGO_TARGET_DIR`。

- 新增回归测试先红后绿：补录前 `python -B tools/test_collect_rust_notices.py -v CollectRustNoticesTests.test_checked_in_supplement_resolves_seahash_and_preserves_mac_gap` 因未找到 `seahash` 条目失败；补齐后通过。
- 全量回归命令 `python -B tools/test_collect_rust_notices.py -v`，21 项测试通过。
- 严格命令 `python -B tools/collect_rust_notices.py --output tmp/um2api-s7-license-strict85`，退出码 `1`，未创建输出目录，只报告 `mac 0.1.1` 的 `missing_license_file`。
- 盘点命令 `python -B tools/collect_rust_notices.py --output tmp/um2api-s7-license-inventory85 --inventory`，退出码 `0`，清单 SHA-256 为 `73f87824524d41a69581779b158716ef278c79d15567b39998e5aed3976dc439`。结果含 405 个第三方包、6 个本地包、30 个 proc-macro、404 个有原文包、748 份原文，`supplement_packages=15`、`supplement_license_files=25`、`supplement_repositories=2`，`issues=1`，`complete=false`。
- 本次只做材料补录和机械核验，不修改已声明的许可证，不推断作者，也不构成法律审核结论。工具未验证外部链接、链接器裁剪、安装包、Windows 运行库或最终发行包覆盖关系。
