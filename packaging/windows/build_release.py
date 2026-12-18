"""从指定的 Windows x64 发行构建生成本地试用安装包和便携包。"""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile

import release_version as release_versions
import verify_release as verify


HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[1]
DEFAULT_DESKTOP_MANIFEST = PROJECT / "desktop" / "Cargo.toml"


def add_notices(folder: Path, target: Path, require_complete: bool = False):
    """仅复制收集器清单中的许可原文；候选版本拒绝任何缺口。"""
    source = folder / "manifest.json"
    if source.is_symlink() or source.resolve().parent != folder.resolve():
        raise ValueError("清单位置不正确")
    content = source.read_bytes()
    manifest = json.loads(content)
    if require_complete:
        records = verify.require_complete_inventory(manifest)
    else:
        records = verify.inventory_files(manifest)
    with ZipFile(target, "x", ZIP_DEFLATED) as archive:
        archive.writestr("manifest.json", content)
        for entry in records:
            name = entry["path"]
            item = folder / name
            if item.resolve() != folder.resolve() / name:
                raise ValueError("许可文件经过链接")
            data = item.read_bytes()
            if not data or sha256(data).hexdigest() != entry["sha256"]:
                raise ValueError("许可文件与原清单不一致")
            archive.writestr(name, data)
        archive.write(PROJECT / "THIRD_PARTY_NOTICES.md", "THIRD_PARTY_NOTICES.md")
        archive.write(PROJECT / "LICENSE", "LICENSE")
        archive.write(PROJECT / "web/public/fonts/jetbrains-mono/OFL.txt", "JetBrainsMono/OFL.txt")
    return manifest


def _run_setup_compiler(
    compiler: Path,
    payload: Path,
    output: Path,
    version: release_versions.ReleaseVersion,
    *,
    preview_build: int | None = None,
):
    # 固定相对目录，避免把路径拼接到预处理器表达式。
    script = payload.parent / "UM2API.iss"
    shutil.copyfile(HERE / script.name, script)
    arguments = [str(compiler.resolve(strict=True)), "/Q"]
    if preview_build is not None:
        arguments.append(f"/DPreviewBuild={preview_build}")
    arguments.extend([
        f"/DReleaseVersion={version.text}",
        f"/DVersionInfoVersion={version.windows_version}",
        f"/O{output.parent}",
        str(script),
    ])
    subprocess.run(arguments, check=True, cwd=script.parent)


def compile_setup(compiler: Path, payload: Path, output: Path, number: int):
    if type(number) is not int or number not in verify.LEGACY_PREVIEW_BUILDS:
        raise ValueError("本次仅支持预览 4 或 5")
    version = release_versions.parse_release_version(f"1.0.0-preview.{number}")
    _run_setup_compiler(compiler, payload, output, version, preview_build=number)


def compile_release_setup(
    compiler: Path,
    payload: Path,
    output: Path,
    version: str | release_versions.ReleaseVersion,
):
    parsed = (
        version
        if isinstance(version, release_versions.ReleaseVersion)
        else release_versions.parse_release_version(version)
    )
    preview_build = parsed.revision if parsed.channel == "preview" else None
    _run_setup_compiler(
        compiler,
        payload,
        output,
        parsed,
        preview_build=preview_build,
    )


def _render_readme(
    manifest,
    *,
    number: int | None = None,
    version: release_versions.ReleaseVersion | None = None,
):
    info = (HERE / "preview.txt").read_text(encoding="utf-8")
    if version is None or version.channel == "preview":
        distribution = (
            "仅供本机试用。安装程序和应用没有 Windows 代码签名。"
            "本地预览不作为公开发行包，请勿分发。"
        )
    else:
        distribution = (
            "更新与校验\n"
            "在「设置 → 关于」检查更新。你确认安装后，网关会暂停接收新请求，"
            "等待在途请求结束，再重启应用。\n"
            "安装程序和应用没有 Windows 代码签名。应用内更新先用 Ed25519 验证更新清单，"
            "再用 SHA-256 核对下载文件。手动下载时请与发行页的 SHA256SUMS.txt 比对，"
            "校验失败时请勿分发或运行。\n"
            "https://github.com/dacintliaoyuan/UM2API/releases\n\n"
            "English\n"
            "Install for your Windows user or extract the portable ZIP to a writable folder. "
            "Keep portable.flag and the data folder beside UM2API.exe. "
            "Sign in with your UM account and complete Duo in Edge when prompted.\n"
            "Open Settings → About to check for updates. After you confirm installation, "
            "UM2API waits for active requests before restarting. "
            "In-app updates verify an Ed25519 signature and SHA-256 file hashes. "
            "The Windows binaries have no Authenticode signature. "
            "Check manual downloads against SHA256SUMS.txt on the release page.\n"
        )
    if version is None:
        title = f"本地预览 {number}"
        license_status = (
            f"清单保留了 {len(manifest['issues'])} 项待核对记录，详见 manifest.json。"
        )
    else:
        records = verify.require_complete_inventory(manifest)
        title = version.readme_title
        license_status = (
            f"许可清单校验通过，共 {len(records)} 项原文记录，详见 manifest.json。"
        )
    return (
        info.replace("@RELEASE_TITLE@", title)
        .replace("@DISTRIBUTION_NOTICE@", distribution)
        .replace("@LICENSE_STATUS@", license_status)
    )


def _prepare_output(output: Path) -> Path:
    _check_output_absent(output)
    output.parent.mkdir(exist_ok=True, parents=True)
    return output.absolute()


def _check_output_absent(output: Path):
    if output.exists() or output.is_symlink():
        raise FileExistsError(output)


def _ensure_disjoint_output(output: Path, inventory: Path):
    output_path = output.resolve()
    inventory_path = inventory.resolve()
    if (output_path == inventory_path
            or output_path.is_relative_to(inventory_path)
            or inventory_path.is_relative_to(output_path)):
        raise ValueError("输出目录不能与许可清单目录重叠或相互嵌套")


def build_preview(desktop: Path, gateway: Path, inventory: Path, output: Path, number: int, compiler):
    if type(number) is not int or number != verify.PREVIEW_BUILD:
        raise ValueError(f"旧打包入口仅支持预览 {verify.PREVIEW_BUILD}")
    _check_output_absent(output)
    _ensure_disjoint_output(output, inventory)
    output = _prepare_output(output)
    with tempfile.TemporaryDirectory(dir=output.parent, prefix=".um2api-") as workspace:
        payload = Path(workspace) / "payload"
        ready = Path(workspace) / "ready"
        payload.mkdir()
        ready.mkdir()
        for source, name in ((desktop, "UM2API.exe"), (gateway, "um-gateway.exe")):
            destination = payload / name
            shutil.copyfile(source, destination)
            with destination.open("rb") as handle:
                verify.check_program(handle.read(65536), desktop=source == desktop)
        manifest = add_notices(inventory, payload / "ThirdParty.zip")
        text = _render_readme(manifest, number=number)
        (payload / "Readme.txt").write_text(text, encoding="utf-8-sig", newline="\r\n")
        compiler(payload, ready / verify.SETUP, number)
        with ZipFile(ready / verify.ARCHIVE, "x", ZIP_DEFLATED, compresslevel=6) as archive:
            for name in verify.PAYLOAD:
                archive.write(payload / name, "UM2API/" + name)
            archive.writestr("UM2API/portable.flag", b"")
        (ready / verify.CHECKSUMS).write_bytes(verify.checksum_text(ready).encode("ascii"))
        verify.verify_output(ready)
        ready.rename(output)


def build_version(
    desktop: Path,
    gateway: Path,
    inventory: Path,
    output: Path,
    version: str | release_versions.ReleaseVersion,
    compiler,
    cargo_manifest: Path = DEFAULT_DESKTOP_MANIFEST,
):
    parsed = (
        version
        if isinstance(version, release_versions.ReleaseVersion)
        else release_versions.parse_release_version(version)
    )
    _check_output_absent(output)
    cargo_version = release_versions.read_cargo_version(cargo_manifest)
    if cargo_version != parsed.text:
        raise ValueError(
            f"显式版本 {parsed.text} 与目标 desktop/Cargo.toml 的版本 {cargo_version} 不一致"
        )
    _ensure_disjoint_output(output, inventory)
    output = _prepare_output(output)
    with tempfile.TemporaryDirectory(dir=output.parent, prefix=".um2api-") as workspace:
        payload = Path(workspace) / "payload"
        ready = Path(workspace) / "ready"
        payload.mkdir()
        ready.mkdir()
        for source, name in ((desktop, "UM2API.exe"), (gateway, "um-gateway.exe")):
            destination = payload / name
            shutil.copyfile(source, destination)
            with destination.open("rb") as handle:
                verify.check_program(handle.read(65536), desktop=source == desktop)
        manifest = add_notices(
            inventory,
            payload / "ThirdParty.zip",
            require_complete=True,
        )
        text = _render_readme(manifest, version=parsed)
        (payload / "Readme.txt").write_text(text, encoding="utf-8-sig", newline="\r\n")
        compiler(payload, ready / verify.SETUP, parsed)
        with ZipFile(ready / verify.ARCHIVE, "x", ZIP_DEFLATED, compresslevel=6) as archive:
            for name in verify.PAYLOAD:
                archive.write(payload / name, "UM2API/" + name)
            archive.writestr("UM2API/portable.flag", b"")
        (ready / verify.CHECKSUMS).write_bytes(verify.checksum_text(ready).encode("ascii"))
        verify.verify_output(ready, parsed)
        ready.rename(output)
    return parsed


build_release = build_version


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("desktop", "gateway", "inventory", "compiler", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    selector = parser.add_mutually_exclusive_group(required=True)
    selector.add_argument("--build", type=int)
    selector.add_argument("--version")
    parser.add_argument(
        "--cargo-manifest",
        type=Path,
        default=DEFAULT_DESKTOP_MANIFEST,
        help="显式版本要核对的目标 desktop/Cargo.toml",
    )
    args = parser.parse_args()
    if args.build is not None:
        build_preview(
            args.desktop,
            args.gateway,
            args.inventory,
            args.output,
            args.build,
            lambda *a: compile_setup(args.compiler, *a),
        )
        print(f"本地预览 {args.build}，未签名，未发布\n{args.output.resolve()}")
    else:
        parsed = build_version(
            args.desktop,
            args.gateway,
            args.inventory,
            args.output,
            args.version,
            lambda *a: compile_release_setup(args.compiler, *a),
            cargo_manifest=args.cargo_manifest,
        )
        print(f"Windows x64 {parsed.text}，未签名，未发布\n{args.output.resolve()}")
    print(verify.checksum_text(args.output), end="")


if __name__ == "__main__":
    main()
