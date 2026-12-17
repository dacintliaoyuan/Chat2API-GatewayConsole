"""从指定的 Windows x64 发行构建生成本地试用安装包和便携包。"""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile

import verify_release as verify


HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[1]


def add_notices(folder: Path, target: Path):
    """仅复制收集器清单中的许可原文。缺口记录原样保留，限本地试用。"""
    source = folder / "manifest.json"
    if source.is_symlink() or source.resolve().parent != folder.resolve():
        raise ValueError("清单位置不正确")
    content = source.read_bytes()
    manifest = json.loads(content)
    with ZipFile(target, "x", ZIP_DEFLATED) as archive:
        archive.writestr("manifest.json", content)
        for entry in verify.inventory_files(manifest):
            name = entry["path"]
            item = folder / name
            if item.resolve() != folder.resolve() / name:
                raise ValueError("许可文件经过链接")
            data = item.read_bytes()
            if not data or sha256(data).hexdigest() != entry["sha256"]:
                raise ValueError("许可文件与原清单不一致")
            archive.writestr(name, data)
        archive.write(PROJECT / "THIRD_PARTY_NOTICES.md", "THIRD_PARTY_NOTICES.md")
        archive.write(PROJECT / "web/public/fonts/jetbrains-mono/OFL.txt", "JetBrainsMono/OFL.txt")
    return manifest


def compile_setup(compiler: Path, payload: Path, output: Path, number: int):
    # 固定相对目录，避免把路径拼接到预处理器表达式。
    script = payload.parent / "UM2API.iss"
    shutil.copyfile(HERE / script.name, script)
    subprocess.run([str(compiler.resolve(strict=True)), "/Q", f"/DPreviewBuild={number}",
                    f"/O{output.parent}", str(script)], check=True, cwd=script.parent)


def build_preview(desktop: Path, gateway: Path, inventory: Path, output: Path, number: int, compiler):
    if number != verify.PREVIEW_BUILD:
        raise ValueError(f"本次仅支持预览 {verify.PREVIEW_BUILD}")
    if output.exists() or output.is_symlink():
        raise FileExistsError(output)
    output.parent.mkdir(exist_ok=True, parents=True)
    output = output.absolute()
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
        info = (HERE / "preview.txt").read_text(encoding="utf-8")
        text = info.replace("@BUILD@", str(number)).replace("@ISSUES@", str(len(manifest["issues"])))
        (payload / "Readme.txt").write_text(text, encoding="utf-8-sig", newline="\r\n")
        compiler(payload, ready / verify.SETUP, number)
        with ZipFile(ready / verify.ARCHIVE, "x", ZIP_DEFLATED, compresslevel=6) as archive:
            for name in verify.PAYLOAD:
                archive.write(payload / name, "UM2API/" + name)
            archive.writestr("UM2API/portable.flag", b"")
        (ready / verify.CHECKSUMS).write_bytes(verify.checksum_text(ready).encode("ascii"))
        verify.verify_output(ready)
        ready.rename(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("desktop", "gateway", "inventory", "compiler", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--build", type=int, required=True)
    args = parser.parse_args()
    build_preview(args.desktop, args.gateway, args.inventory, args.output, args.build,
                  lambda *a: compile_setup(args.compiler, *a))
    print(f"本地预览 {args.build}，未签名，未发布\n{args.output.resolve()}")
    print(verify.checksum_text(args.output), end="")


if __name__ == "__main__":
    main()
