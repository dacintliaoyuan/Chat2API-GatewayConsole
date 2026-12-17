"""离线核对 Windows 本地预览产物。只读，不运行 EXE，不解压到磁盘。"""

import argparse
from hashlib import sha256
import io
import json
import ntpath
from pathlib import Path, PureWindowsPath
import re
import struct
from zipfile import ZipFile

PREVIEW_BUILD = 4
SETUP = "UM2API-Setup-x64.exe"
ARCHIVE = "UM2API-Windows-x64.zip"
CHECKSUMS = "SHA256SUMS.txt"
PAYLOAD = ("UM2API.exe", "um-gateway.exe", "ThirdParty.zip", "Readme.txt")
KNOWN_LICENSE_NAMES = frozenset({
    "copying.lesser",
    "license.chromium",
    "license.mit",
})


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


def reserved_name(part: str) -> bool:
    if hasattr(ntpath, "isreserved"):
        return ntpath.isreserved(part)
    return PureWindowsPath(part).is_reserved()


def license_path(entry) -> str:
    # 收集器的 name 可以是 Cargo license-file 指向的包内相对路径。
    path = entry["path"]
    parts = path.split("/")
    if (len(parts) < 3 or parts[0] != "licenses" or "/".join(parts[2:]) != entry["name"]
            or not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.+-]*", parts[1])):
        raise ValueError("许可文件路径与原清单不一致")
    for part in parts[1:]:
        if (not part or part.startswith((".", " ")) or part.endswith((".", " "))
                or re.search(r'[\x00-\x1f<>:"\\|?*]', part) or reserved_name(part)):
            raise ValueError("许可文件路径不安全")
    # 只读清单指定的文档，不因增加子目录支持而纳入配置、密钥或可执行文件。
    suffix = PureWindowsPath(parts[-1]).suffix.lower()
    # Dotted version numbers (e.g. LICENSE-APACHE-2.0) are part of the
    # license name. A license prefix cannot override an unrelated extension.
    named_license = (
        parts[-1].casefold() in KNOWN_LICENSE_NAMES
        or re.fullmatch(
            r"(?:LICEN[CS]E|UNLICENSE|COPYING|COPYRIGHT|NOTICE)(?:[-_][A-Za-z0-9+_-]+(?:\.[0-9]+[A-Za-z0-9+_-]*)*)?",
            parts[-1], re.IGNORECASE | re.ASCII,
        )
    )
    if (not named_license and suffix not in (".txt", ".md", ".rst")) or re.search(
        r"(?:^|[._ /-])(?:token|credentials?|password|secret|logs?|config)(?:$|[._ /-])",
        entry["name"], re.IGNORECASE | re.ASCII,
    ):
        raise ValueError("许可清单含非文档文件")
    return path


def verify_readme(data: bytes, issue_count: int):
    text = data.decode("utf-8-sig")
    if (not text.startswith(f"UM2API 本地预览 {PREVIEW_BUILD}　·　Windows x64")
            or f"清单保留了 {issue_count} 项待核对记录" not in text
            or "没有 Windows 代码签名" not in text or "请勿分发" not in text
            or "@ISSUES@" in text or "@BUILD@" in text):
        raise ValueError("随包预览说明、版本或许可核查数量不符")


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
        name = license_path(entry)
        if name.casefold() in seen:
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
            verify_readme(archive.read("UM2API/Readme.txt"), len(manifest["issues"]))
            expected = ["manifest.json", "JetBrainsMono/OFL.txt", "THIRD_PARTY_NOTICES.md"]
            expected.extend(entry["path"] for entry in records)
            if sorted(licenses.namelist()) != sorted(expected):
                raise ValueError("第三方压缩包与清单不一致")
            for entry in records:
                content = licenses.read(entry["path"])
                if not content or sha256(content).hexdigest() != entry["sha256"]:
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
