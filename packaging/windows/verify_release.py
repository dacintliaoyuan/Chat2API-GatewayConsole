"""离线核对 Windows 发行产物。只读，不运行 EXE，不解压到磁盘。"""

import argparse
from hashlib import sha256
import io
import json
import ntpath
from pathlib import Path, PureWindowsPath
import re
import struct
from zipfile import ZipFile

from release_version import ReleaseVersion, parse_release_version


HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[1]
PREVIEW_BUILD = 5
LEGACY_PREVIEW_BUILDS = (4, 5)
SETUP = "UM2API-Setup-x64.exe"
ARCHIVE = "UM2API-Windows-x64.zip"
CHECKSUMS = "SHA256SUMS.txt"
PAYLOAD = ("UM2API.exe", "um-gateway.exe", "ThirdParty.zip", "Readme.txt")
UPDATE_MANIFEST = "UM2API-update.json"
UPDATE_SCHEMA = 1
UPDATE_REPOSITORY = "dacintliaoyuan/UM2API"
UPDATE_TARGET = "windows-x86_64"
MAX_UPDATE_MANIFEST_BYTES = 65536
MAX_UPDATE_NOTES_BYTES = 16384
MIN_UPDATE_ARTIFACT_BYTES = 1
MAX_UPDATE_ARTIFACT_BYTES = 536870912
UPDATE_TOP_LEVEL_FIELDS = frozenset({
    "schema",
    "repository",
    "target",
    "version",
    "notes",
    "installer",
    "portable",
})
UPDATE_ARTIFACT_FIELDS = frozenset({"name", "size", "sha256"})
SHA256_RE = re.compile(r"[0-9a-f]{64}")
KNOWN_LICENSE_NAMES = frozenset({
    "copying.lesser",
    "license.chromium",
    "license.mit",
})


class _DuplicateKeyError(ValueError):
    pass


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
    if not isinstance(entry, dict):
        raise ValueError("许可清单文件记录格式无效")
    path = entry.get("path")
    entry_name = entry.get("name")
    if not isinstance(path, str) or not isinstance(entry_name, str):
        raise ValueError("许可清单文件记录缺少路径或名称")
    parts = path.split("/")
    if (len(parts) < 3 or parts[0] != "licenses" or "/".join(parts[2:]) != entry_name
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
        entry_name, re.IGNORECASE | re.ASCII,
    ):
        raise ValueError("许可清单含非文档文件")
    return path


def verify_readme(
    data: bytes,
    issue_count: int,
    version: ReleaseVersion | None = None,
    complete: bool = False,
    record_count: int | None = None,
) -> ReleaseVersion:
    if isinstance(version, str):
        version = parse_release_version(version)
    elif version is not None and not isinstance(version, ReleaseVersion):
        raise ValueError("随包说明的期望版本类型无效")
    text = data.decode("utf-8-sig")
    first_line = text.splitlines()[0] if text else ""
    if version is None:
        if complete:
            raise ValueError("旧预览校验不能要求严格许可清单")
        match = re.fullmatch(
            rf"UM2API 本地预览 ({PREVIEW_BUILD})　·　Windows x64",
            first_line,
        )
        if match is None:
            raise ValueError("随包说明、版本或许可核查数量不符")
        expected_version = parse_release_version(
            f"1.0.0-preview.{match.group(1)}"
        )
        expected_title = f"本地预览 {match.group(1)}"
        license_ok = f"清单保留了 {issue_count} 项待核对记录" in text
    else:
        if not complete:
            raise ValueError("显式版本校验需要严格许可清单")
        expected_version = version
        expected_title = version.readme_title
        license_ok = "许可清单校验通过" in text and "待核对记录" not in text
        if record_count is not None:
            license_ok = license_ok and f"共 {record_count} 项原文记录" in text
    if version is None or version.channel == "preview":
        if "仅供本机试用" not in text:
            raise ValueError("本地预览缺少试用范围说明")
    else:
        required = (
            "设置 → 关于", "Settings → About", "Ed25519", "SHA256SUMS.txt",
            "https://github.com/dacintliaoyuan/UM2API/releases",
        )
        stale = ("尚未完成更新机制", "候选构建尚未签名", "仅供本机试用")
        if not all(item in text for item in required) or any(item in text for item in stale):
            raise ValueError("发行包缺少更新与校验说明，或仍含内部预览提示")
    expected_line = f"UM2API {expected_title}　·　Windows x64"
    if (first_line != expected_line
            or not license_ok
            or "没有 Windows 代码签名" not in text or "请勿分发" not in text
            or "@ISSUES@" in text or "@BUILD@" in text
            or "@RELEASE_TITLE@" in text or "@LICENSE_STATUS@" in text
            or "@DISTRIBUTION_NOTICE@" in text):
        raise ValueError("随包说明、版本或许可核查数量不符")
    return expected_version


def inventory_files(manifest):
    if not isinstance(manifest, dict):
        raise ValueError("第三方清单格式无效")
    schema_version = manifest.get("schema_version")
    if (type(schema_version) is not int or schema_version != 1
            or manifest.get("mode") not in ("strict", "inventory")):
        raise ValueError("未知的第三方清单版本")
    targets_data = manifest.get("targets")
    packages = manifest.get("packages")
    issues = manifest.get("issues")
    summary = manifest.get("summary")
    if (not isinstance(targets_data, list) or not isinstance(packages, list)
            or not isinstance(issues, list) or not isinstance(summary, dict)):
        raise ValueError("第三方清单结构无效")
    targets = {
        target.get("package")
        for target in targets_data
        if isinstance(target, dict)
        and target.get("target") == "x86_64-pc-windows-msvc"
    }
    if not {"um-desktop", "um-gateway"} <= targets:
        raise ValueError("清单缺少 Windows x64 桌面或网关")
    records = []
    for package in packages:
        if not isinstance(package, dict) or not isinstance(package.get("files"), list):
            raise ValueError("第三方清单的依赖记录无效")
        for entry in package["files"]:
            if not isinstance(entry, dict):
                raise ValueError("第三方清单的文件记录无效")
            records.append(entry)
    expected_counts = {
        "copied_license_files": len(records),
        "third_party_packages": len(packages),
        "issue_count": len(issues),
    }
    if (not records
            or any(
                type(summary.get(field)) is not int
                or summary.get(field) != expected
                for field, expected in expected_counts.items()
            )):
        raise ValueError("第三方清单与实际文件数量不一致")
    seen = set()
    for entry in records:
        name = license_path(entry)
        if name.casefold() in seen:
            raise ValueError("许可文件路径无效或存在重复")
        seen.add(name.casefold())
    return records


def package_directory(package):
    """与 collect_rust_notices._package_slug 的清单目录约定保持一致。"""
    for key in ("name", "version", "source"):
        value = package.get(key)
        if (not isinstance(value, str) or not value.strip() or value != value.strip()
                or any(ord(char) < 32 for char in value)):
            raise ValueError("许可清单的依赖身份无效")
    name, version = (
        re.sub(r"[^A-Za-z0-9._-]+", "_", package[key]).strip("._")
        for key in ("name", "version")
    )
    if not name or not version:
        raise ValueError("许可清单缺少依赖名称或版本")
    origin = sha256(package["source"].encode("utf-8")).hexdigest()[:12]
    return f"licenses/{name}-{version}-{origin}/"


def require_complete_inventory(manifest):
    if not isinstance(manifest, dict):
        raise ValueError("许可清单格式无效")
    packages = manifest.get("packages")
    if not isinstance(packages, list) or not packages:
        raise ValueError("许可清单缺少依赖记录")
    directories = set()
    for package in packages:
        if not isinstance(package, dict):
            raise ValueError("许可清单的依赖记录格式无效")
        files = package.get("files")
        if not isinstance(files, list) or not files:
            raise ValueError("许可清单的依赖缺少许可材料")
        if type(package.get("complete")) is not bool or not package["complete"]:
            raise ValueError("许可清单存在未完成的依赖")
        directory = package_directory(package)
        if directory.casefold() in directories:
            raise ValueError("许可清单的依赖目录重复")
        directories.add(directory.casefold())
        if any(not isinstance(item, dict) or not license_path(item).startswith(directory)
               for item in files):
            raise ValueError("许可文件所在目录与依赖身份不符")
    records = inventory_files(manifest)
    summary = manifest.get("summary")
    if (manifest.get("mode") != "strict" or manifest.get("complete") is not True
            or manifest.get("issues") != []):
        raise ValueError("候选版本需要 complete=true 且 issues 为空的严格许可清单")
    issue_count = summary.get("issue_count") if isinstance(summary, dict) else None
    if (not isinstance(summary, dict)
            or type(summary.get("complete")) is not bool or not summary["complete"]
            or type(issue_count) is not int or issue_count != 0
            or type(summary.get("packages_without_license_files")) is not int
            or summary.get("packages_without_license_files") != 0
            or type(summary.get("packages_with_license_file_issues")) is not int
            or summary.get("packages_with_license_file_issues") != 0):
        raise ValueError("许可清单汇总仍包含缺口")
    return records


def _parse_expected_version(version: str | ReleaseVersion | None) -> ReleaseVersion | None:
    if version is None or isinstance(version, ReleaseVersion):
        return version
    return parse_release_version(version)


def _pairs_to_dict(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise _DuplicateKeyError(key)
        result[key] = value
    return result


def _reject_json_constant(token):
    raise ValueError(f"不支持的 JSON 常量：{token}")


def _validate_update_notes(notes):
    if not isinstance(notes, str):
        raise ValueError("更新清单 notes 必须是字符串")
    try:
        encoded = notes.encode("utf-8")
    except UnicodeEncodeError as exc:
        raise ValueError("更新清单 notes 不是有效的 UTF-8 文本") from exc
    if len(encoded) > MAX_UPDATE_NOTES_BYTES:
        raise ValueError("更新清单 notes 超过长度上限")
    if not notes.strip():
        raise ValueError("更新清单 notes 不能为空")
    for character in notes:
        codepoint = ord(character)
        if (codepoint < 0x20 and character not in ("\t", "\n")) or codepoint == 0x7F:
            raise ValueError("更新清单 notes 包含不允许的控制字符")
    return notes


def _validate_update_artifact(artifact, field_name, expected_name, directory):
    if not isinstance(artifact, dict):
        raise ValueError(f"更新清单字段 {field_name} 必须是对象")
    actual_keys = set(artifact)
    if actual_keys != UPDATE_ARTIFACT_FIELDS:
        raise ValueError(f"更新清单字段 {field_name} 的字段集合无效")
    if artifact["name"] != expected_name:
        raise ValueError(f"更新清单字段 {field_name}.name 必须为 {expected_name}")
    size = artifact["size"]
    if (type(size) is not int
            or size < MIN_UPDATE_ARTIFACT_BYTES
            or size > MAX_UPDATE_ARTIFACT_BYTES):
        raise ValueError(f"更新清单字段 {field_name}.size 超出允许范围")
    expected_digest = artifact["sha256"]
    if (not isinstance(expected_digest, str)
            or SHA256_RE.fullmatch(expected_digest) is None):
        raise ValueError(
            f"更新清单字段 {field_name}.sha256 必须是 64 位小写十六进制"
        )
    package = directory / expected_name
    if package.is_symlink() or not package.is_file():
        raise ValueError(f"更新清单引用的 {expected_name} 不是普通文件")
    before = package.stat()
    actual_digest = file_digest(package)
    after = package.stat()
    if (before.st_size != after.st_size
            or before.st_mtime_ns != after.st_mtime_ns
            or before.st_size != size
            or actual_digest != expected_digest):
        raise ValueError(f"更新清单中的 {expected_name} 大小或 SHA-256 与成品不一致")


def _read_update_manifest(path: Path):
    if path.name != UPDATE_MANIFEST:
        raise ValueError(f"更新清单文件名必须为 {UPDATE_MANIFEST}")
    if path.is_symlink() or not path.is_file():
        raise ValueError("更新清单必须是普通文件")
    raw = path.read_bytes()
    if len(raw) > MAX_UPDATE_MANIFEST_BYTES:
        raise ValueError("更新清单超过长度上限")
    if raw.startswith(b"\xef\xbb\xbf"):
        raise ValueError("更新清单必须是 UTF-8 无 BOM 的 JSON")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ValueError("更新清单不是有效的 UTF-8") from exc
    try:
        manifest = json.loads(
            text,
            object_pairs_hook=_pairs_to_dict,
            parse_constant=_reject_json_constant,
        )
    except _DuplicateKeyError as exc:
        raise ValueError(f"更新清单包含重复字段：{exc}") from exc
    except (json.JSONDecodeError, ValueError, RecursionError) as exc:
        raise ValueError("更新清单 JSON 无效") from exc
    if not isinstance(manifest, dict):
        raise ValueError("更新清单顶层必须是对象")
    actual_keys = set(manifest)
    if actual_keys != UPDATE_TOP_LEVEL_FIELDS:
        raise ValueError("更新清单顶层字段集合无效")
    return manifest


def verify_update_manifest(
    manifest_path: Path,
    directory: Path,
    version: str | ReleaseVersion | None = None,
) -> ReleaseVersion:
    manifest = _read_update_manifest(manifest_path)
    if type(manifest["schema"]) is not int or manifest["schema"] != UPDATE_SCHEMA:
        raise ValueError(f"更新清单 schema 必须为整数 {UPDATE_SCHEMA}")
    if manifest["repository"] != UPDATE_REPOSITORY:
        raise ValueError(f"更新清单 repository 必须为 {UPDATE_REPOSITORY}")
    if manifest["target"] != UPDATE_TARGET:
        raise ValueError(f"更新清单 target 必须为 {UPDATE_TARGET}")
    expected_version = _parse_expected_version(version)
    if expected_version is None:
        expected_version = verify_portable(directory / ARCHIVE)
    manifest_version = manifest["version"]
    if (not isinstance(manifest_version, str)
            or manifest_version != expected_version.text):
        raise ValueError("更新清单 version 与成品版本不一致")
    _validate_update_notes(manifest["notes"])
    _validate_update_artifact(
        manifest["installer"],
        "installer",
        SETUP,
        directory,
    )
    _validate_update_artifact(
        manifest["portable"],
        "portable",
        ARCHIVE,
        directory,
    )
    return expected_version


def verify_portable(
    path: Path,
    version: str | ReleaseVersion | None = None,
) -> ReleaseVersion:
    expected_version = _parse_expected_version(version)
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
            if expected_version is None:
                records = inventory_files(manifest)
                actual_version = verify_readme(
                    archive.read("UM2API/Readme.txt"),
                    len(manifest["issues"]),
                )
            else:
                records = require_complete_inventory(manifest)
                actual_version = verify_readme(
                    archive.read("UM2API/Readme.txt"),
                    0,
                    version=expected_version,
                    complete=True,
                    record_count=len(records),
                )
            expected = [
                "LICENSE",
                "manifest.json",
                "JetBrainsMono/OFL.txt",
                "THIRD_PARTY_NOTICES.md",
            ]
            expected.extend(entry["path"] for entry in records)
            if "LICENSE" not in licenses.namelist():
                raise ValueError("第三方压缩包缺少项目 LICENSE")
            if sorted(licenses.namelist()) != sorted(expected):
                raise ValueError("第三方压缩包与清单不一致")
            for entry in records:
                content = licenses.read(entry["path"])
                if not content or sha256(content).hexdigest() != entry["sha256"]:
                    raise ValueError("第三方文件摘要不匹配")
            project_license = PROJECT / "LICENSE"
            if not project_license.is_file():
                raise ValueError("构建根目录缺少项目 LICENSE")
            if licenses.read("LICENSE") != project_license.read_bytes():
                raise ValueError("项目 LICENSE 与构建根目录不一致")
            for name in ("JetBrainsMono/OFL.txt", "THIRD_PARTY_NOTICES.md"):
                if not licenses.read(name):
                    raise ValueError("随包说明缺失")
    return actual_version


def checksum_text(directory: Path) -> str:
    return "".join(f"{file_digest(directory / name)}  {name}\n" for name in (SETUP, ARCHIVE))


def verify_output(
    directory: Path,
    version: str | ReleaseVersion | None = None,
    update_manifest: Path | None = None,
) -> ReleaseVersion:
    expected_version = _parse_expected_version(version)
    if {path.name for path in directory.iterdir()} != {SETUP, ARCHIVE, CHECKSUMS}:
        raise ValueError("交付目录应只包含安装包、便携包与校验文件")
    if (directory / CHECKSUMS).read_bytes() != checksum_text(directory).encode("ascii"):
        raise ValueError("包的 SHA-256 不匹配")
    with (directory / SETUP).open("rb") as installer:
        check_program(installer.read(65536), desktop=True)
    actual_version = verify_portable(directory / ARCHIVE, expected_version)
    if update_manifest is not None:
        verify_update_manifest(update_manifest, directory, actual_version)
    return actual_version


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument(
        "--version",
        help="候选版本；省略时按本地预览 5 的旧规则核对",
    )
    parser.add_argument(
        "--update-manifest",
        type=Path,
        help=f"可选：核对 {UPDATE_MANIFEST} 与两个成品及版本的一致性",
    )
    args = parser.parse_args(argv)
    verify_output(args.directory, args.version, args.update_manifest)
    print(checksum_text(args.directory), end="")


if __name__ == "__main__":
    main()
