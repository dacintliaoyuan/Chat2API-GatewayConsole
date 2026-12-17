"""离线核对 Windows 本地预览产物。只读，不运行 EXE，不解压到磁盘。"""

import argparse
from hashlib import sha256
import io
import json
from pathlib import Path
import re
import struct
from zipfile import ZipFile

SETUP = "UM2API-Setup-x64.exe"
ARCHIVE = "UM2API-Windows-x64.zip"
CHECKSUMS = "SHA256SUMS.txt"
PAYLOAD = ("UM2API.exe", "um-gateway.exe", "ThirdParty.zip", "Readme.txt")


def file_digest(path: Path) -> str:
    with path.open("rb") as handle:
        digest = sha256()
        for block in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(block)
        return digest.hexdigest()


def check_program(header: bytes, *, desktop: bool):
    if len(header) < 64 or not header.startswith(b"MZ"):
        raise ValueError("输入不是 Windows 程序")
    start = struct.unpack_from("<I", header, 60)[0]
    if start < 64 or start + 24 + 112 > len(header):
        raise ValueError("PE 头不完整")
    signature, machine = struct.unpack_from("<4sH", header, start)
    size, flags, magic = struct.unpack_from("<HHH", header, start + 20)
    if (signature != b"PE\0\0" or machine != 0x8664 or magic != 0x20B or size < 112
            or not flags & 2 or flags & 0x2000 or start + 24 + size > len(header)):
        raise ValueError("需要 Windows x64 程序")
    subsystem = struct.unpack_from("<H", header, start + 24 + 68)[0]
    if subsystem != (2 if desktop else 3):
        raise ValueError("请检查桌面发行版与网关程序是否选对")


def inventory_files(manifest):
    if manifest["schema_version"] != 1 or manifest["mode"] not in ("strict", "inventory"):
        raise ValueError("未知的第三方清单版本")
    targets = {t["package"] for t in manifest["targets"] if t["target"] == "x86_64-pc-windows-msvc"}
    if not {"um-desktop", "um-gateway"} <= targets:
        raise ValueError("清单缺少 Windows x64 桌面或网关")
    summary = manifest["summary"]
    records = [entry for package in manifest["packages"] for entry in package["files"]]
    if (not records or len(records) != summary["copied_license_files"]
            or len(manifest["packages"]) != summary["third_party_packages"]
            or len(manifest["issues"]) != summary["issue_count"]):
        raise ValueError("第三方清单与实际文件数量不一致")
    seen = set()
    for entry in records:
        name = entry["path"]
        if (not re.fullmatch(r"licenses/[A-Za-z0-9_][A-Za-z0-9_.+-]*/"
                             r"(?:LICENSE|UNLICENSE|COPYING|COPYRIGHT|NOTICE)[A-Za-z0-9_.+-]*",
                             name, re.IGNORECASE | re.ASCII)
                or Path(name).name != entry["name"] or name.casefold() in seen):
            raise ValueError("许可文件路径无效或存在重复")
        seen.add(name.casefold())
    return records


def verify_portable(path: Path):
    with ZipFile(path) as archive:
        expected = ["UM2API/" + name for name in (*PAYLOAD, "portable.flag")]
        if sorted(archive.namelist()) != sorted(expected) or archive.read("UM2API/portable.flag"):
            raise ValueError("便携包文件或标记不符合约定")
        for name in PAYLOAD[:2]:
            with archive.open("UM2API/" + name) as program:
                check_program(program.read(65536), desktop=name == "UM2API.exe")
        if archive.testzip():
            raise ValueError("便携包校验失败")
        with ZipFile(io.BytesIO(archive.read("UM2API/ThirdParty.zip"))) as licenses:
            manifest = json.loads(licenses.read("manifest.json"))
            records = inventory_files(manifest)
            expected = ["manifest.json", "JetBrainsMono/OFL.txt", "THIRD_PARTY_NOTICES.md"]
            expected.extend(entry["path"] for entry in records)
            if sorted(licenses.namelist()) != sorted(expected):
                raise ValueError("第三方压缩包与清单不一致")
            for entry in records:
                if sha256(licenses.read(entry["path"])).hexdigest() != entry["sha256"]:
                    raise ValueError("第三方文件摘要不匹配")
            for name in ("JetBrainsMono/OFL.txt", "THIRD_PARTY_NOTICES.md"):
                if not licenses.read(name):
                    raise ValueError("随包说明缺失")


def checksum_text(directory: Path) -> str:
    return "".join(f"{file_digest(directory / name)}  {name}\n" for name in (SETUP, ARCHIVE))


def verify_output(directory: Path):
    if {path.name for path in directory.iterdir()} != {SETUP, ARCHIVE, CHECKSUMS}:
        raise ValueError("交付目录应只包含安装包、便携包与校验文件")
    if (directory / CHECKSUMS).read_bytes() != checksum_text(directory).encode("ascii"):
        raise ValueError("包的 SHA-256 不匹配")
    with (directory / SETUP).open("rb") as installer:
        check_program(installer.read(65536), desktop=True)
    verify_portable(directory / ARCHIVE)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    verify_output(args.directory)
    print(checksum_text(args.directory), end="")
