# 桌面图标与字体资产核查

2026-12-17 · 核对起点 `e2fc620ba3c15ad615073a2badb5460a637ca5dc`。本文件复核并补充 [licensing.md](licensing.md) 中 GPUI Kit 图标与 `web/public/fonts/jetbrains-mono/` 的证据，供维护者与主控继续核对上游和最终发行物。本次未修改源码、锁文件、资产、配置、许可原文或 [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md)。

## 结论摘要

- `gpui-kit-assets 0.13.0` 的 `README.md` 写默认 `Assets` 为 101 个组件图标，当前 `default-icons.txt` 有 106 条唯一路径，`build.rs` 按该列表生成 106 条 RustEmbed include，crate 自带 `tests/icons.rs` 也断言默认 `Assets` 为 106 个。当前默认数量以 106 为准，README 的 101 与当前输入不一致，仅凭本地证据无法确定原因。
- 桌面应用在 [desktop/src/main.rs](../../desktop/src/main.rs) 只注册 `DesktopIcons`。`DesktopIcons` 在 [desktop/src/app/components/action.rs](../../desktop/src/app/components/action.rs) 组合默认 `gpui_kit::assets::Assets` 与 `ExtraIcons`，后者通过 `icon_assets!` 选择 `Funnel`、`Download`、`ClipboardCopy`，对应 `icons/funnel.svg`、`icons/download.svg`、`icons/clipboard-copy.svg`。三者都在完整目录中，也都不在默认列表，当前候选并集为 109 个唯一路径，重复为 0。
- 完整缓存目录有 1,830 个 SVG。主控提供的官方 Lucide `1.43.0` tree 元数据在 `icons/` 下有 1,818 个 SVG，缓存中对应项的 size 与 Git blob SHA-1 逐项一致，0 项缺失或差异。缓存另有 12 个官方树之外的 SVG，全部位于默认 `Assets`，具体名称见下文。`build.rs` 为全部 1,830 个 SVG 生成 `IconName::ALL` 与 `embedded` 常量，其中每个常量都使用 `include_bytes!`。默认 `Assets` 只嵌入 106 个路径，桌面未注册包含 `icons/**/*.svg` 的 `AllAssets`。
- 官方 tree 的根 `LICENSE` 为 3,208 字节、Git blob SHA-1 `718bb3f0e44153809972abed31839375804bf652`，缓存 `LICENSE-LUCIDE` 的大小与 Git blob SHA-1 完全一致。`README.md` 将 Lucide SVG 标为 ISC、Feather 衍生图标标为 MIT，本文件不据此推定 12 个差集文件的归属或任何法律义务。
- 109 个候选 `AssetSource` 路径按 UTF-8 无 BOM、LF、每行一个并保留末尾 LF 排序后，共 2,198 字节，SHA-256 为 `89ba827e26270472053996f5efc9460a357d7eb0e92a10f9cab29b55185522e8`。
- `JetBrainsMono-wght.ttf` 的原始字节数和 SHA-256 与 `source.json` 一致。`OFL.txt` 原始文件为 93 行 CRLF、4,492 字节，SHA-256 为 `ef2870fd9ccb5f68d6b89aba72c3b30a27ab66f317b41d8c2c048693236bee01`。将 CRLF 转为 LF 后为 4,399 字节，SHA-256 为 `b2fe5e8987594e9ffd1d2ca52a2f5d73eb8335243893c5d6254b5ad69269591d`，与 `source.json` 记录完全一致。

## 版本与离线证据

- 仓库根没有 `Cargo.lock`。桌面独立 crate 使用 [desktop/Cargo.lock](../../desktop/Cargo.lock)，其中 `gpui-kit-assets` 为 `0.13.0`，checksum 为 `74055c3cbad7e5a496ba680d688854d63684bda070af782ebeeba655b3259eb1`，`gpui-kit` 为 `0.13.0`，checksum 为 `87ca0063ec744a635833b5fa3e4b73d9cb2decc8de286e7132d02dc54ae104aa`。
- [desktop/Cargo.toml](../../desktop/Cargo.toml) 将 `gpui-kit` 设为 `0.13.0`、`default-features = false`、features 为 `gpui-pre`、`component`、`assets`。缓存中的 `gpui-kit 0.13.0` 定义 `assets = ["dep:gpui-kit-assets"]`，并在 `src/lib.rs` 重导出 `gpui_kit_assets as assets`。
- 在仓库根执行 `cargo metadata --offline --locked --format-version 1 --manifest-path desktop/Cargo.toml --filter-platform x86_64-pc-windows-msvc`，退出码为 0，解析到 `gpui-kit-assets@0.13.0`，source 为 `registry+https://github.com/rust-lang/crates.io-index`。
- 离线缓存目录为 `$HOME/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-kit-assets-0.13.0`。其中 `.cargo_vcs_info.json` 记录 VCS SHA-1 `24bbe05a8345e463355792e6d070f2269aec2e7a` 与 `path_in_vcs` 为 `crates/assets`。这一步只核对仓库与离线缓存。本文末尾另列后续的本机优化构建复核。

## GPUI Kit 图标

### 默认集合的三种口径

| 证据 | 观察 |
|---|---|
| 缓存 `README.md` | 写默认 `Assets` 为 101 个组件图标，并在对比表中以 101 为基线。 |
| 缓存 `default-icons.txt` | 106 条非空路径，106 个 LF、0 个 CRLF，无 BOM、无空行、无重复，文件本身已按路径排序。文件 2,137 字节，SHA-256 为 `2a9d9c3cbd277a50abe030b8127b041ad83e5677cf53b67aa7d2e83e11badf41`。 |
| 缓存 `build.rs` | 用 `.lines().filter(!empty)` 读入 `BTreeSet`，筛选 `assets/icons` 中对应路径，断言 `defaults.len() == default_paths.len()`，并为每条路径向生成的 `default_assets.rs` 写一个 `#[include = "..."]`。当前输入得到 106 条 include。 |
| 缓存 `tests/icons.rs` | 断言 `Assets.list("icons/")` 等于 `default-icons.txt` 集合，`actual.len() == 106`，`Assets::iter().count() == 106`。 |
| 缓存 `src/native_assets.rs` | `Assets` 通过 RustEmbed 嵌入生成的 `default_assets.rs`。 |

当前默认 `Assets` 的构建输入与 crate 测试口径均为 106 个路径。`README.md` 的 101 与当前列表、构建规则和测试均不一致，本地证据无法解释该差异。

### 完整目录与生成输入

- `lucide.json` 记录 Lucide `1.43.0` 与 `icon_count = 1818`。缓存 `assets/icons/` 实际有 1,830 个 `.svg`，文件名转出的变体无重复，106 个默认路径全部存在，默认集合之外有 1,724 个路径。`README.md` 说明目录包含 1,818 个 Lucide 1.43.0 图标与 12 个保留的 GPUI Kit 图标。
- 主控提供的离线快照对应 [GitHub tree 元数据](https://api.github.com/repos/lucide-icons/lucide/git/trees/1.43.0?recursive=1)，顶层 `sha` 为 `ba95e4c988b1e1b39cf5544e73b25a74b76816ee`，`truncated` 为 `false`，`icons/` 下有 1,818 个 blob 类型的 `.svg`。缓存中这 1,818 个对应文件的 size 与 Git blob SHA-1 逐项一致，0 项差异、0 项缺失。缓存另有 12 个官方树之外的 SVG，全部位于默认集合。默认 106 项由 94 个官方树图标与 12 个保留图标组成，桌面额外 3 项位于官方树 1,818 项中。
- 缓存 `build.rs` 扫描全部 1,830 个 SVG，生成包含 1,830 项的 `IconName`、`IconName::ALL` 和 `embedded` 常量。每个 `embedded` 常量都以 `include_bytes!` 引用对应 SVG，`icon_assets!` 宏只展开显式列出的 `embedded` 常量。
- 缓存 `src/native_assets.rs` 另外声明 `AllAssets`，RustEmbed 规则为 `#[folder = "assets"]` 与 `#[include = "icons/**/*.svg"]`。如果应用注册 `AllAssets`，该资源源会覆盖完整目录。当前桌面应用没有注册它。
- 缓存 `README.md` 的示例说明提到额外资源源会合并、排序并去重两个来源的列表。桌面 [desktop/src/app/components/action.rs](../../desktop/src/app/components/action.rs) 的 `DesktopIcons::list` 直接拼接 `Assets.list(path)` 与 `ExtraIcons.list(path)`，自身不排序也不去重。当前默认 106 个与额外 3 个没有交集，所以拼接结果仍为 109 个唯一路径。
- [desktop/build.rs](../../desktop/build.rs) 还通过 [desktop/assets/app.rc](../../desktop/assets/app.rc) 编译 Windows 可执行文件图标资源 `../../assets/UM云端控制台.ico`，并设置栈链接参数。这条资源链与 GPUI SVG 资产源相互独立。按文件名扫描 `desktop/` 未发现随仓 SVG 或字体文件，只发现 `desktop/assets/app.rc`。

### 官方 Lucide 1.43.0 树对照

官方树 `icons/` 下的 1,818 个 SVG 与缓存对应项逐项一致，比较字段为树条目的 `size` 与 Git blob SHA-1。缓存相对官方树的 12 个差集路径如下，全部位于默认 `Assets`，也全部不在官方树中。

| 差集路径 | 默认 `Assets` | 官方 tree |
|---|---|---|
| `icons/close.svg` | 是 | 否 |
| `icons/dash.svg` | 是 | 否 |
| `icons/github.svg` | 是 | 否 |
| `icons/inspector.svg` | 是 | 否 |
| `icons/resize-corner.svg` | 是 | 否 |
| `icons/sort-ascending.svg` | 是 | 否 |
| `icons/sort-descending.svg` | 是 | 否 |
| `icons/star-fill.svg` | 是 | 否 |
| `icons/window-close.svg` | 是 | 否 |
| `icons/window-maximize.svg` | 是 | 否 |
| `icons/window-minimize.svg` | 是 | 否 |
| `icons/window-restore.svg` | 是 | 否 |

官方树根 `LICENSE` 为 3,208 字节、Git blob SHA-1 `718bb3f0e44153809972abed31839375804bf652`。缓存顶层 `LICENSE-LUCIDE` 同为 3,208 字节、Git blob SHA-1 `718bb3f0e44153809972abed31839375804bf652`，与官方树记录一致。此处只确认许可文件与官方树元数据一致，不推定 12 个差集文件或整个发行包的归属与许可义务。

可在仓库根把主控提供的 tree JSON 路径赋给 `LUCIDE_TREE` 后复算，命令不访问网络。

```powershell
$env:LUCIDE_TREE = '<path-to-lucide-tree.json>'
@'
from pathlib import Path
import hashlib
import json
import os

data = json.loads(Path(os.environ["LUCIDE_TREE"]).read_text(encoding="utf-8"))
assert data["sha"] == "ba95e4c988b1e1b39cf5544e73b25a74b76816ee"
assert data["truncated"] is False
official = {
    entry["path"]: entry
    for entry in data["tree"]
    if entry.get("type") == "blob"
    and entry.get("path", "").startswith("icons/")
    and entry["path"].endswith(".svg")
}
cache = Path.home() / ".cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-kit-assets-0.13.0"
defaults = {line for line in (cache / "default-icons.txt").read_text(encoding="utf-8").splitlines() if line}
cached = sorted((cache / "assets/icons").glob("*.svg"))

def blob_sha1(raw):
    return hashlib.sha1(f"blob {len(raw)}\0".encode("ascii") + raw).hexdigest()

matched = 0
mismatched = 0
for path in cached:
    entry = official.get(f"icons/{path.name}")
    if entry is None:
        continue
    raw = path.read_bytes()
    if entry["size"] == len(raw) and entry["sha"] == blob_sha1(raw):
        matched += 1
    else:
        mismatched += 1
cached_paths = {f"icons/{path.name}" for path in cached}
extras = sorted(cached_paths - set(official))
license_entry = next(entry for entry in data["tree"] if entry.get("path") == "LICENSE")
license_raw = (cache / "LICENSE-LUCIDE").read_bytes()
print("official_svg", len(official), "cached_svg", len(cached), "matched", matched, "mismatched", mismatched)
print("missing", len(set(official) - cached_paths), "extra", len(extras))
print("default_official", len(defaults & set(official)), "default_retained", len(defaults - set(official)))
for rel in extras:
    print(rel, "default", rel in defaults)
print("license_match", license_entry["size"] == len(license_raw) and license_entry["sha"] == blob_sha1(license_raw))
'@ | python -
```

预期摘要为 `official_svg 1818 cached_svg 1830 matched 1818 mismatched 0`、`missing 0 extra 12`、`default_official 94 default_retained 12`、12 行差集路径且每行 `default True`、末行 `license_match True`。

### 源码、生成输入与最终发行物

| 层面 | 当前证据 | 可确认结论 |
|---|---|---|
| 完整源目录 | 官方树 `icons/` 有 1,818 个 SVG，缓存有 1,830 个 SVG 且其中 1,818 个逐项一致 | 目录规模为 1,830，12 个差集全部位于默认 `Assets` |
| 默认生成输入 | `default-icons.txt` 有 106 条唯一路径，其中 94 条对应官方树、12 条为官方树之外的保留图标，`build.rs` 生成 106 条 RustEmbed include | 默认 `Assets` 的生成输入为 106 |
| 完整目录生成输入 | 官方树 1,818 项与缓存对应项一致，缓存共 1,830 个，`build.rs` 为全部 1,830 个图标生成 `IconName::ALL` 与 `embedded` 的 `include_bytes!`，`AllAssets` 声明 `icons/**/*.svg` | 编译依赖包时完整目录属于生成输入，最终二进制保留范围未验证 |
| 桌面注册 | `DesktopIcons` 组合默认 `Assets` 的 106 项与 `ExtraIcons` 的 3 项，未注册 `AllAssets`，3 项应用额外图标位于官方树 1,818 项中 | 当前可加载的候选集合为 109 个唯一路径 |
| 最终发行物 | 本次未编译、未打包、未检查二进制或安装包 | 无法确认链接器是否裁剪未使用的 `embedded` 或 `AllAssets` 字节，也无法确认安装包内资源清单 |

### 候选路径排序摘要

复核集合取 106 个默认路径与 3 个额外路径的并集，按路径字符串升序排序，输出 UTF-8 无 BOM、LF、每行一个 `icons/...svg` 路径并保留末尾 LF。结果为 109 行、2,198 字节，SHA-256 为 `89ba827e26270472053996f5efc9460a357d7eb0e92a10f9cab29b55185522e8`。该摘要用于集合复核，运行时 `DesktopIcons.list` 的返回顺序取决于 RustEmbed 迭代顺序与额外宏列表顺序。

可在仓库根用以下命令复算。命令只读取清单和文件名元数据，不读取或复制 SVG 内容。

```powershell
@'
from pathlib import Path
import hashlib

cache = Path.home() / ".cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-kit-assets-0.13.0"
lines = [line for line in (cache / "default-icons.txt").read_text(encoding="utf-8").splitlines() if line]
assert len(lines) == len(set(lines)) == 106
extras = {"icons/funnel.svg", "icons/download.svg", "icons/clipboard-copy.svg"}
paths = sorted(set(lines) | extras)
assert len(paths) == 109
assert all((cache / "assets" / path).is_file() for path in paths)
payload = ("\n".join(paths) + "\n").encode("utf-8")
print(len(paths), len(payload), hashlib.sha256(payload).hexdigest())
'@ | python -
```

预期输出为 `109 2198 89ba827e26270472053996f5efc9460a357d7eb0e92a10f9cab29b55185522e8`。

## JetBrains Mono 的 OFL 与 source.json

[source.json](../../web/public/fonts/jetbrains-mono/source.json) 记录 `upstreamCommit` 为 `6e4b84c976cadb3c49a40fd9a1c203e4f7fcf2da`，`fontFilesModified` 为 `false`，`license` 为 `SIL Open Font License 1.1 (OFL.txt; no Reserved Font Name)`，并为两个文件记录字节数与 SHA-256。以下只核对仓库与离线文件，不验证上游地址或权属。

| 文件 | `source.json` 记录 | 当前仓库原始字节 | 行尾规范化后 |
|---|---|---|---|
| `JetBrainsMono-wght.ttf` | 187,208 字节，SHA-256 `48715a42ec242c21e9f02692891e147d022299a52e48d5e413e1a942193ffeda` | 187,208 字节，SHA-256 `48715a42ec242c21e9f02692891e147d022299a52e48d5e413e1a942193ffeda` | 与记录一致 |
| `OFL.txt` | 4,399 字节，SHA-256 `b2fe5e8987594e9ffd1d2ca52a2f5d73eb8335243893c5d6254b5ad69269591d` | 4,492 字节，SHA-256 `ef2870fd9ccb5f68d6b89aba72c3b30a27ab66f317b41d8c2c048693236bee01`，93 个 CRLF、0 个单独 LF、无 BOM、末尾有换行 | CRLF 转 LF 后 4,399 字节，SHA-256 `b2fe5e8987594e9ffd1d2ca52a2f5d73eb8335243893c5d6254b5ad69269591d`，与记录一致 |

- `git ls-files --eol` 显示 `OFL.txt` 与 `source.json` 的索引和工作树均为 `crlf`，TTF 为 `-text`。根目录 [.gitattributes](../../.gitattributes) 只有 `*.sh text eol=lf`，没有为 `.txt` 或 `.json` 指定行尾。`git check-attr text eol` 对这三个文件均为 `unspecified`。
- `OFL.txt` 的 4,492 字节与记录相差 93 字节，正好等于 93 个 CRLF 引入的额外 CR。转成 LF 后字节数与 SHA-256 均与 `source.json` 一致，本地证据未显示内容差异。仅凭离线证据无法判断上游文件行尾，也无法解释它为何以 CRLF 入库。该结论不判断权属或合规状态。

可在仓库根用以下命令复算。

```powershell
@'
from pathlib import Path
import hashlib

raw = Path("web/public/fonts/jetbrains-mono/OFL.txt").read_bytes()
norm = raw.replace(b"\r\n", b"\n")
print(len(raw), hashlib.sha256(raw).hexdigest())
print(raw.count(b"\r\n"), raw.count(b"\n") - raw.count(b"\r\n"), len(norm), hashlib.sha256(norm).hexdigest())
'@ | python -
```

预期输出为以下两行。

```text
4492 ef2870fd9ccb5f68d6b89aba72c3b30a27ab66f317b41d8c2c048693236bee01
93 0 4399 b2fe5e8987594e9ffd1d2ca52a2f5d73eb8335243893c5d6254b5ad69269591d
```

## 验证与未验证范围

本次核对在仓库根执行，按本轮要求将 Git 的 `bin` 目录置于 `PATH` 前部，并设置 `$env:PYTHONUTF8='1'`、`$env:CARGO_INCREMENTAL='0'`、`$env:CARGO_BUILD_JOBS='2'`。工具版本为 `cargo 1.100.0 (3acc79c0c 2026-11-05)`、`rustc 1.100.0 (0ef1bc386 2026-11-09)`、`Python 3.14.10`。

- `cargo metadata --offline --locked --format-version 1 --manifest-path desktop/Cargo.toml --filter-platform x86_64-pc-windows-msvc`，退出码 0。
- `python scripts/check_docs_references.py`，退出码 0。
- `python scripts/check_line_endings.py`，退出码 0。本文件同时以字节检查确认使用 LF。
- `git -c core.whitespace=cr-at-eol diff --check`，退出码 0。
- 主控提供的官方 Lucide 1.43.0 tree JSON 离线对照，退出码 0，1,818 项 size 与 Git blob SHA-1 逐项一致，12 项差集全部位于默认集合，根 `LICENSE` 与缓存 `LICENSE-LUCIDE` 的大小和 Git blob SHA-1 一致。
- 上述源码与缓存核对阶段仅新增本文件，没有构建或启动应用，也未打包、访问真实服务或运行联网测试。

仍未验证的范围包括最终 Windows 可执行文件与安装包内实际保留的 SVG 字节、`AllAssets` 与 `embedded` 在链接阶段的裁剪结果、随包字体与许可文件、上游 `gpui-kit` 与 `google/fonts` 的当前内容、官方 tree 当前 API 响应与归档 SHA-256、12 个保留 GPUI Kit 图标的单独归属或许可声明，以及任何许可义务或权属判断。上述项目需由主控在构建、打包和上游核对时补齐。本文件不修改 [licensing.md](licensing.md) 的原始记录，仅提供当前版本的细化证据。

## 本机优化构建复核

在 `codex/um2api-s6-package` 工作树根、干净提交 `e2fc620ba3c15ad615073a2badb5460a637ca5dc` 上，使用上节工具链及独立目标目录，设置 `CARGO_PROFILE_RELEASE_DEBUG=0` 后执行 `cargo build --manifest-path desktop/Cargo.toml --bin um-desktop --offline --locked --release -j 2`，退出码为 0。该次 `um-desktop.exe` 的 SHA-256 为 `ba3bae13d017804678b55196067b89a4adf9a99b7ad97ac172334a96e1ac162c`。

对这个文件扫描完整 SVG 字节，以 `gpui-kit-assets 0.13.0` 的 1,830 个图标为对照。先按 `<svg` 到 `</svg>` 的内容摘要定位，再核对每个候选文件的完整原始字节，包括头部和尾部换行。命中默认 106 项和额外 3 项，在这个对照集内没有遗漏或额外命中。这只能证明该次构建包含这些字节，不能证明图标均在运行时显示。调试构建、后续预览和正式发行包应分别记录，许可缺口仍需独立核查。
