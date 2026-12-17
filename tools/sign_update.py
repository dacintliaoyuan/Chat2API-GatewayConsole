#!/usr/bin/env python3
from __future__ import annotations

import argparse
import getpass
import hashlib
import hmac
import json
import os
import re
import stat
import sys
import warnings
from getpass import GetPassWarning
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Sequence

from cryptography.exceptions import InvalidSignature, UnsupportedAlgorithm
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import (
    Ed25519PrivateKey,
    Ed25519PublicKey,
)


REPO_ROOT = Path(__file__).resolve().parents[1]

EXIT_OK = 0
EXIT_INVALID = 1
EXIT_USAGE = 2
EXIT_CANCELLED = 3
EXIT_IO = 4

SCHEMA_VERSION = 1
REPOSITORY = "dacintliaoyuan/UM2API"
TARGET = "windows-x86_64"
MANIFEST_NAME = "UM2API-update.json"
SIGNATURE_NAME = "UM2API-update.json.sig"
INSTALLER_NAME = "UM2API-Setup-x64.exe"
PORTABLE_NAME = "UM2API-Windows-x64.zip"
SIGNATURE_PREFIX = b"UM2API-UPDATE-V1\x00"

MAX_MANIFEST_BYTES = 65536
MAX_NOTES_BYTES = 16384
MIN_ARTIFACT_BYTES = 1
MAX_ARTIFACT_BYTES = 536870912
MAX_VERSION_NUMBER = 2147483647
PUBLIC_KEY_BYTES = 32
SIGNATURE_BYTES = 64
MAX_PRIVATE_KEY_PEM_BYTES = 1048576
READ_CHUNK_BYTES = 1048576

TOP_LEVEL_FIELDS = frozenset(
    {
        "schema",
        "repository",
        "target",
        "version",
        "notes",
        "installer",
        "portable",
    }
)
ARTIFACT_FIELDS = frozenset({"name", "size", "sha256"})

VERSION_RE = re.compile(
    r"(?P<major>0|[1-9][0-9]*)\."
    r"(?P<minor>0|[1-9][0-9]*)\."
    r"(?P<patch>0|[1-9][0-9]*)"
    r"(?:-(?P<channel>preview|rc)\.(?P<revision>0|[1-9][0-9]*))?"
)
SHA256_RE = re.compile(r"[0-9a-f]{64}")
ENCRYPTED_PKCS8_HEADER = b"-----BEGIN ENCRYPTED PRIVATE KEY-----"


class UpdateToolError(Exception):
    def __init__(self, message: str, exit_code: int = EXIT_INVALID):
        super().__init__(message)
        self.message = message
        self.exit_code = exit_code


class _DuplicateKeyError(ValueError):
    def __init__(self, key: str):
        super().__init__(key)
        self.key = key


@dataclass(frozen=True)
class ArtifactInfo:
    name: str
    size: int
    sha256: str


@dataclass(frozen=True)
class VerifiedRelease:
    manifest: dict[str, Any]
    installer: ArtifactInfo
    portable: ArtifactInfo


def _display_key(key: str) -> str:
    if len(key) <= 64:
        return key
    return key[:61] + "..."


def _parse_version(version: Any) -> re.Match[str]:
    if not isinstance(version, str):
        raise UpdateToolError("version 必须是字符串。")
    match = VERSION_RE.fullmatch(version)
    if match is None:
        raise UpdateToolError(
            "version 格式无效：必须是无 v 前缀、无构建元数据的 MAJOR.MINOR.PATCH，"
            "可附加 -preview.N 或 -rc.N。"
        )
    max_version_text = str(MAX_VERSION_NUMBER)
    for group_name in ("major", "minor", "patch", "revision"):
        raw_value = match.group(group_name)
        if raw_value is not None and (
            len(raw_value) > len(max_version_text)
            or (len(raw_value) == len(max_version_text) and raw_value > max_version_text)
        ):
            raise UpdateToolError(f"version 的数字部分 {group_name} 超出 0..{MAX_VERSION_NUMBER}。")
    return match


def _validate_version(version: Any) -> str:
    _parse_version(version)
    return version


def _release_tag(version: str) -> str:
    _parse_version(version)
    return f"v{version}"


def _version_is_prerelease(version: str) -> bool:
    match = _parse_version(version)
    return match.group("channel") is not None


def _validate_notes(notes: Any, *, field_name: str = "notes") -> str:
    if not isinstance(notes, str):
        raise UpdateToolError(f"{field_name} 必须是字符串。")
    try:
        encoded = notes.encode("utf-8")
    except UnicodeEncodeError as exc:
        raise UpdateToolError(f"{field_name} 不是有效的 UTF-8 文本。") from exc
    if len(encoded) > MAX_NOTES_BYTES:
        raise UpdateToolError(
            f"{field_name} 的 UTF-8 长度不能超过 {MAX_NOTES_BYTES} 字节。"
        )
    if not notes.strip():
        raise UpdateToolError(f"{field_name} 去除首尾空白后不能为空。")
    for character in notes:
        codepoint = ord(character)
        if (codepoint < 0x20 and character not in ("\t", "\n")) or codepoint == 0x7F:
            raise UpdateToolError(
                f"{field_name} 包含不允许的控制字符 U+{codepoint:04X}。"
            )
    return notes


def _reject_non_local_path(path: Path, label: str) -> None:
    text = os.fspath(path)
    if not isinstance(text, str) or not text.strip():
        raise UpdateToolError(f"{label}路径不能为空。")
    if "\x00" in text:
        raise UpdateToolError(f"{label}路径包含非法字符。")
    if ".." in path.parts:
        raise UpdateToolError(f"{label}路径不能包含 ..。")
    lowered = text.lower()
    if lowered.startswith(("file:", "http:", "https:")):
        raise UpdateToolError(f"{label}只接受本地路径。")
    if text.startswith("\\\\") or text.startswith("//"):
        raise UpdateToolError(f"{label}只接受本地路径，不接受 UNC 或设备路径。")


def _path_from_arg(raw: Any, label: str) -> Path:
    if not isinstance(raw, str) or not raw.strip():
        raise UpdateToolError(f"{label}路径不能为空。")
    if "\x00" in raw:
        raise UpdateToolError(f"{label}路径包含非法字符。")
    return Path(raw)


def _is_link_stat(info: os.stat_result, path: Path) -> bool:
    if stat.S_ISLNK(info.st_mode):
        return True
    attributes = getattr(info, "st_file_attributes", 0)
    reparse_flag = getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)
    if reparse_flag and attributes & reparse_flag:
        return True
    isjunction = getattr(os.path, "isjunction", None)
    if isjunction is not None:
        try:
            return bool(isjunction(path))
        except OSError:
            return True
    return False


def _is_within(path: Path, directory: Path) -> bool:
    path_text = os.path.normcase(os.path.realpath(os.fspath(path)))
    directory_text = os.path.normcase(os.path.realpath(os.fspath(directory)))
    try:
        return os.path.commonpath([path_text, directory_text]) == directory_text
    except ValueError:
        return False


def _is_lexically_within(path: Path, directory: Path) -> bool:
    path_text = os.path.normcase(os.path.abspath(os.fspath(path)))
    directory_text = os.path.normcase(os.path.abspath(os.fspath(directory)))
    try:
        return os.path.commonpath([path_text, directory_text]) == directory_text
    except ValueError:
        return False


def _absolute_path(path: Path, label: str) -> Path:
    _reject_non_local_path(path, label)
    return Path(os.path.abspath(os.fspath(path)))


def _validate_existing_path(
    path: Path,
    label: str,
    *,
    allow_missing_leaf: bool,
) -> tuple[Path, os.stat_result | None]:
    absolute = _absolute_path(path, label)
    current = Path(absolute.anchor)
    chain = [current]
    for part in absolute.parts[1:]:
        current = current / part
        chain.append(current)
    leaf_info: os.stat_result | None = None
    for index, component in enumerate(chain):
        is_leaf = index == len(chain) - 1
        try:
            info = os.lstat(component)
        except FileNotFoundError as exc:
            if is_leaf and allow_missing_leaf:
                return absolute, None
            raise UpdateToolError(f"{label}不存在。") from exc
        if _is_link_stat(info, component):
            raise UpdateToolError(f"{label}不能是符号链接或重解析点。")
        if not is_leaf and not stat.S_ISDIR(info.st_mode):
            raise UpdateToolError(f"{label}的上级路径不是目录。")
        if is_leaf:
            leaf_info = info
    return absolute, leaf_info


def _require_regular_file_details(
    path: Path,
    label: str,
) -> tuple[Path, os.stat_result]:
    absolute, info = _validate_existing_path(
        path,
        label,
        allow_missing_leaf=False,
    )
    if info is None or not stat.S_ISREG(info.st_mode):
        raise UpdateToolError(f"{label}必须是普通文件。")
    return absolute, info


def _require_regular_file(path: Path, label: str) -> os.stat_result:
    _, info = _require_regular_file_details(path, label)
    return info


def _require_existing_directory(path: Path, label: str) -> Path:
    absolute, info = _validate_existing_path(
        path,
        label,
        allow_missing_leaf=False,
    )
    if info is None or not stat.S_ISDIR(info.st_mode):
        raise UpdateToolError(f"{label}必须是目录。")
    return absolute


def _require_real_directory(path: Path, label: str, *, must_exist: bool) -> Path:
    if must_exist:
        return _require_existing_directory(path, label)
    absolute, info = _validate_existing_path(
        path,
        label,
        allow_missing_leaf=True,
    )
    if info is not None and not stat.S_ISDIR(info.st_mode):
        raise UpdateToolError(f"{label}必须是目录。")
    return absolute


def _safe_child_path(directory: Path, name: str, label: str) -> Path:
    if (
        not isinstance(name, str)
        or name in ("", ".", "..")
        or "/" in name
        or "\\" in name
        or "\x00" in name
        or Path(name).name != name
    ):
        raise UpdateToolError(f"{label}名称不合法。")
    directory_absolute = _absolute_path(directory, label)
    candidate = directory_absolute / name
    if not _is_lexically_within(candidate, directory_absolute):
        raise UpdateToolError(f"{label}路径越出指定目录。")
    return candidate


def _open_regular_file(path: Path, label: str) -> tuple[int, os.stat_result]:
    _require_regular_file(path, label)
    flags = os.O_RDONLY | getattr(os, "O_BINARY", 0)
    flags |= getattr(os, "O_NOFOLLOW", 0)
    try:
        descriptor = os.open(path, flags)
    except FileNotFoundError as exc:
        raise UpdateToolError(f"{label}不存在。") from exc
    try:
        info = os.fstat(descriptor)
        if not stat.S_ISREG(info.st_mode):
            raise UpdateToolError(f"{label}必须是普通文件。")
    except BaseException:
        os.close(descriptor)
        raise
    return descriptor, info


def _read_regular_file(path: Path, label: str, max_bytes: int) -> bytes:
    descriptor, _ = _open_regular_file(path, label)
    try:
        with os.fdopen(descriptor, "rb") as handle:
            descriptor = -1
            data = handle.read(max_bytes + 1)
    finally:
        if descriptor >= 0:
            os.close(descriptor)
    if len(data) > max_bytes:
        raise UpdateToolError(f"{label}不能超过 {max_bytes} 字节。")
    return data


def _read_notes_file(path: Path) -> str:
    raw = _read_regular_file(path, "说明文件", MAX_NOTES_BYTES)
    if raw.startswith(b"\xef\xbb\xbf"):
        raise UpdateToolError("说明文件必须是 UTF-8 无 BOM 文本。")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise UpdateToolError("说明文件不是有效的 UTF-8 文本。") from exc
    return _validate_notes(text, field_name="说明文件")


def _stream_artifact(path: Path, label: str) -> ArtifactInfo:
    descriptor, initial_info = _open_regular_file(path, label)
    initial_size = initial_info.st_size
    if initial_size < MIN_ARTIFACT_BYTES or initial_size > MAX_ARTIFACT_BYTES:
        os.close(descriptor)
        raise UpdateToolError(
            f"{label}大小必须在 {MIN_ARTIFACT_BYTES} 到 {MAX_ARTIFACT_BYTES} 字节之间。"
        )
    digest = hashlib.sha256()
    total = 0
    try:
        with os.fdopen(descriptor, "rb") as handle:
            descriptor = -1
            while True:
                chunk = handle.read(READ_CHUNK_BYTES)
                if not chunk:
                    break
                total += len(chunk)
                if total > MAX_ARTIFACT_BYTES:
                    raise UpdateToolError(
                        f"{label}大小超过 {MAX_ARTIFACT_BYTES} 字节。"
                    )
                digest.update(chunk)
            final_info = os.fstat(handle.fileno())
    finally:
        if descriptor >= 0:
            os.close(descriptor)
    if total < MIN_ARTIFACT_BYTES:
        raise UpdateToolError(
            f"{label}大小必须在 {MIN_ARTIFACT_BYTES} 到 {MAX_ARTIFACT_BYTES} 字节之间。"
        )
    if (
        final_info.st_size != initial_info.st_size
        or final_info.st_mtime_ns != initial_info.st_mtime_ns
        or total != initial_info.st_size
    ):
        raise UpdateToolError(f"{label}在读取期间发生变化，请重试。")
    return ArtifactInfo(name=path.name, size=total, sha256=digest.hexdigest())


def _load_public_key_bytes(path: Path, label: str) -> bytes:
    raw = _read_regular_file(path, label, PUBLIC_KEY_BYTES)
    if len(raw) != PUBLIC_KEY_BYTES:
        raise UpdateToolError(
            f"{label}必须是恰好 {PUBLIC_KEY_BYTES} 字节的原始公钥文件。"
        )
    return raw


def _validate_private_key_location(
    path: Path,
    artifacts_dir: Path,
    output_dir: Path,
) -> Path:
    resolved_key, _ = _require_regular_file_details(path, "私钥")
    protected_directories = (
        ("代码仓库", REPO_ROOT.resolve(strict=False)),
        ("产物目录", artifacts_dir.resolve(strict=True)),
        ("输出目录", output_dir.resolve(strict=False)),
    )
    for label, directory in protected_directories:
        if _is_within(resolved_key, directory):
            raise UpdateToolError(f"私钥必须位于{label}之外。")
    return resolved_key


def _read_private_key_pem(path: Path) -> bytes:
    pem_bytes = _read_regular_file(path, "私钥", MAX_PRIVATE_KEY_PEM_BYTES)
    if not pem_bytes.lstrip().startswith(ENCRYPTED_PKCS8_HEADER):
        raise UpdateToolError("私钥必须是加密的 PKCS#8 PEM（ENCRYPTED PRIVATE KEY）。")
    return pem_bytes


def _prompt_password() -> str:
    try:
        with warnings.catch_warnings():
            warnings.simplefilter("error", GetPassWarning)
            password = getpass.getpass("请输入更新签名私钥密码（输入不回显）: ")
    except GetPassWarning as exc:
        raise UpdateToolError("当前终端无法关闭密码回显，请在交互式终端重试。", EXIT_CANCELLED) from exc
    except (EOFError, KeyboardInterrupt) as exc:
        raise UpdateToolError("已取消输入私钥密码。", EXIT_CANCELLED) from exc
    if not password:
        raise UpdateToolError("未输入私钥密码，已取消。", EXIT_CANCELLED)
    return password


def _load_encrypted_ed25519_key(
    pem_bytes: bytes,
    password: str,
) -> Ed25519PrivateKey:
    try:
        key = serialization.load_pem_private_key(
            pem_bytes,
            password=password.encode("utf-8"),
        )
    except (ValueError, TypeError, UnsupportedAlgorithm) as exc:
        raise UpdateToolError("私钥解密失败或私钥格式无效。") from exc
    if not isinstance(key, Ed25519PrivateKey):
        raise UpdateToolError("仅支持 Ed25519 私钥。")
    return key


def _public_key_bytes_from_private(private_key: Ed25519PrivateKey) -> bytes:
    return private_key.public_key().public_bytes(
        encoding=serialization.Encoding.Raw,
        format=serialization.PublicFormat.Raw,
    )


def _validate_sha256(value: Any, field_name: str) -> str:
    if not isinstance(value, str) or SHA256_RE.fullmatch(value) is None:
        raise UpdateToolError(
            f"{field_name} 必须是 64 位小写十六进制 SHA-256。"
        )
    return value


def _validate_artifact_field(
    artifact: Any,
    field_name: str,
    expected_name: str,
) -> dict[str, Any]:
    if not isinstance(artifact, dict):
        raise UpdateToolError(f"字段 {field_name} 必须是对象。")
    actual_keys = set(artifact.keys())
    missing = sorted(ARTIFACT_FIELDS - actual_keys)
    unknown = sorted(actual_keys - ARTIFACT_FIELDS)
    if missing:
        raise UpdateToolError(
            f"字段 {field_name} 缺少字段：{', '.join(_display_key(item) for item in missing)}。"
        )
    if unknown:
        raise UpdateToolError(
            f"字段 {field_name} 包含未知字段：{', '.join(_display_key(item) for item in unknown)}。"
        )
    name = artifact["name"]
    if not isinstance(name, str) or name != expected_name:
        raise UpdateToolError(f"字段 {field_name}.name 必须为 {expected_name}。")
    size = artifact["size"]
    if type(size) is not int or size < MIN_ARTIFACT_BYTES or size > MAX_ARTIFACT_BYTES:
        raise UpdateToolError(
            f"字段 {field_name}.size 必须是 {MIN_ARTIFACT_BYTES} 到 {MAX_ARTIFACT_BYTES} 之间的整数。"
        )
    sha256 = _validate_sha256(artifact["sha256"], f"字段 {field_name}.sha256")
    return {"name": name, "size": size, "sha256": sha256}


def _pairs_to_dict(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise _DuplicateKeyError(key)
        result[key] = value
    return result


def _reject_json_constant(token: str) -> Any:
    raise ValueError(f"不支持的 JSON 常量：{token}")


def _parse_manifest(manifest_bytes: bytes, expected_version: str) -> dict[str, Any]:
    if len(manifest_bytes) > MAX_MANIFEST_BYTES:
        raise UpdateToolError(f"更新清单不能超过 {MAX_MANIFEST_BYTES} 字节。")
    if manifest_bytes.startswith(b"\xef\xbb\xbf"):
        raise UpdateToolError("更新清单必须是 UTF-8 无 BOM 的 JSON。")
    try:
        text = manifest_bytes.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise UpdateToolError("更新清单不是有效的 UTF-8。") from exc
    try:
        parsed = json.loads(
            text,
            object_pairs_hook=_pairs_to_dict,
            parse_constant=_reject_json_constant,
        )
    except _DuplicateKeyError as exc:
        raise UpdateToolError(
            f"更新清单包含重复字段：{_display_key(exc.key)}。"
        ) from exc
    except (json.JSONDecodeError, ValueError, RecursionError) as exc:
        raise UpdateToolError("更新清单 JSON 无效。") from exc
    if not isinstance(parsed, dict):
        raise UpdateToolError("更新清单 JSON 顶层必须是对象。")
    actual_keys = set(parsed.keys())
    missing = sorted(TOP_LEVEL_FIELDS - actual_keys)
    unknown = sorted(actual_keys - TOP_LEVEL_FIELDS)
    if missing:
        raise UpdateToolError(
            f"更新清单缺少字段：{', '.join(_display_key(item) for item in missing)}。"
        )
    if unknown:
        raise UpdateToolError(
            f"更新清单包含未知字段：{', '.join(_display_key(item) for item in unknown)}。"
        )
    schema = parsed["schema"]
    if type(schema) is not int or schema != SCHEMA_VERSION:
        raise UpdateToolError(f"更新清单字段 schema 必须为整数 {SCHEMA_VERSION}。")
    repository = parsed["repository"]
    if not isinstance(repository, str) or repository != REPOSITORY:
        raise UpdateToolError(f"更新清单字段 repository 必须为 {REPOSITORY}。")
    target = parsed["target"]
    if not isinstance(target, str) or target != TARGET:
        raise UpdateToolError(f"更新清单字段 target 必须为 {TARGET}。")
    version = _validate_version(parsed["version"])
    if version != expected_version:
        raise UpdateToolError(
            f"更新清单 version 与期望版本不一致：清单为 {version}，期望为 {expected_version}。"
        )
    notes = _validate_notes(parsed["notes"], field_name="notes")
    installer = _validate_artifact_field(
        parsed["installer"],
        "installer",
        INSTALLER_NAME,
    )
    portable = _validate_artifact_field(
        parsed["portable"],
        "portable",
        PORTABLE_NAME,
    )
    return {
        "schema": schema,
        "repository": repository,
        "target": target,
        "version": version,
        "notes": notes,
        "installer": installer,
        "portable": portable,
    }


def _verify_signature(
    public_key_bytes: bytes,
    manifest_bytes: bytes,
    signature_bytes: bytes,
) -> None:
    if len(public_key_bytes) != PUBLIC_KEY_BYTES:
        raise UpdateToolError(
            f"公钥必须是恰好 {PUBLIC_KEY_BYTES} 字节的原始文件。"
        )
    if len(signature_bytes) != SIGNATURE_BYTES:
        raise UpdateToolError(
            f"签名必须是恰好 {SIGNATURE_BYTES} 字节的原始 Ed25519 签名。"
        )
    try:
        public_key = Ed25519PublicKey.from_public_bytes(public_key_bytes)
    except ValueError as exc:
        raise UpdateToolError("公钥无效。") from exc
    try:
        public_key.verify(signature_bytes, SIGNATURE_PREFIX + manifest_bytes)
    except (InvalidSignature, ValueError) as exc:
        raise UpdateToolError("签名验证失败：签名无效或公钥不匹配。") from exc


def _compare_artifact(
    actual: ArtifactInfo,
    expected: dict[str, Any],
    label: str,
) -> None:
    if actual.size != expected["size"] or not hmac.compare_digest(
        actual.sha256,
        expected["sha256"],
    ):
        raise UpdateToolError(f"{label}大小或 SHA-256 与清单不一致。")


def _verify_public_materials(
    manifest_bytes: bytes,
    signature_bytes: bytes,
    public_key_bytes: bytes,
    expected_version: str,
    artifacts_dir: Path,
) -> VerifiedRelease:
    _verify_signature(public_key_bytes, manifest_bytes, signature_bytes)
    manifest = _parse_manifest(manifest_bytes, expected_version)
    installer_path = _safe_child_path(artifacts_dir, INSTALLER_NAME, "安装包")
    portable_path = _safe_child_path(artifacts_dir, PORTABLE_NAME, "便携包")
    installer = _stream_artifact(installer_path, "安装包")
    portable = _stream_artifact(portable_path, "便携包")
    _compare_artifact(installer, manifest["installer"], "安装包")
    _compare_artifact(portable, manifest["portable"], "便携包")
    return VerifiedRelease(
        manifest=manifest,
        installer=installer,
        portable=portable,
    )


def _build_manifest_bytes(
    version: str,
    notes: str,
    installer: ArtifactInfo,
    portable: ArtifactInfo,
) -> bytes:
    payload = {
        "schema": SCHEMA_VERSION,
        "repository": REPOSITORY,
        "target": TARGET,
        "version": version,
        "notes": notes,
        "installer": {
            "name": installer.name,
            "size": installer.size,
            "sha256": installer.sha256,
        },
        "portable": {
            "name": portable.name,
            "size": portable.size,
            "sha256": portable.sha256,
        },
    }
    manifest_bytes = json.dumps(
        payload,
        ensure_ascii=False,
        separators=(",", ":"),
        allow_nan=False,
    ).encode("utf-8")
    if len(manifest_bytes) > MAX_MANIFEST_BYTES:
        raise UpdateToolError(
            f"生成的更新清单超过 {MAX_MANIFEST_BYTES} 字节。"
        )
    return manifest_bytes


def _ensure_output_targets_free(output_dir: Path) -> None:
    output_dir = _require_real_directory(
        output_dir,
        "输出目录",
        must_exist=False,
    )
    for name in (MANIFEST_NAME, SIGNATURE_NAME):
        _ensure_output_target_free(output_dir, name)


def _ensure_output_target_free(output_dir: Path, name: str) -> Path:
    output_dir = _require_real_directory(
        output_dir,
        "输出目录",
        must_exist=False,
    )
    target = _safe_child_path(output_dir, name, "输出文件")
    try:
        info = os.lstat(target)
    except FileNotFoundError:
        return target
    if _is_link_stat(info, target):
        raise UpdateToolError(f"输出文件不能是符号链接或重解析点：{name}。")
    raise UpdateToolError(f"输出文件已存在，拒绝覆盖：{name}。")


def _cleanup_created_files(
    output_dir: Path,
    created_dir: bool,
    created_files: list[Path],
) -> list[str]:
    if not created_files and not created_dir:
        return []
    cleanup_errors: list[str] = []
    try:
        output_dir = _require_real_directory(
            output_dir,
            "输出目录",
            must_exist=True,
        )
    except UpdateToolError:
        return [output_dir.name]
    for path in reversed(created_files):
        try:
            info = os.lstat(path)
            if not _is_link_stat(info, path) and not stat.S_ISREG(info.st_mode):
                cleanup_errors.append(path.name)
                continue
            path.unlink()
        except FileNotFoundError:
            continue
        except OSError:
            cleanup_errors.append(path.name)
    if created_dir:
        try:
            output_dir.rmdir()
        except FileNotFoundError:
            return cleanup_errors
        except OSError:
            cleanup_errors.append(output_dir.name)
    return cleanup_errors


def _write_new_files(
    output_dir: Path,
    files: Sequence[tuple[str, bytes]],
) -> None:
    output_dir = _require_real_directory(
        output_dir,
        "输出目录",
        must_exist=False,
    )
    _ensure_output_targets_free(output_dir)
    created_dir = False
    created_files: list[Path] = []
    try:
        if not output_dir.exists():
            output_dir.mkdir()
            created_dir = True
            output_dir = _require_real_directory(
                output_dir,
                "输出目录",
                must_exist=True,
            )
        for name, payload in files:
            target = _ensure_output_target_free(output_dir, name)
            flags = (
                os.O_WRONLY
                | os.O_CREAT
                | os.O_EXCL
                | getattr(os, "O_BINARY", 0)
                | getattr(os, "O_NOFOLLOW", 0)
            )
            try:
                descriptor = os.open(target, flags, 0o644)
            except FileExistsError as exc:
                raise UpdateToolError(f"输出文件已存在，拒绝覆盖：{name}。") from exc
            created_files.append(target)
            try:
                with os.fdopen(descriptor, "wb") as handle:
                    descriptor = -1
                    handle.write(payload)
                    handle.flush()
                    os.fsync(handle.fileno())
            finally:
                if descriptor >= 0:
                    os.close(descriptor)
    except BaseException as exc:
        cleanup_errors = _cleanup_created_files(
            output_dir,
            created_dir,
            created_files,
        )
        suffix = (
            f"；清理未完成：{', '.join(cleanup_errors)}" if cleanup_errors else ""
        )
        if isinstance(exc, UpdateToolError):
            raise UpdateToolError(f"{exc.message}{suffix}", exc.exit_code) from exc
        if isinstance(exc, OSError):
            raise UpdateToolError(
                f"写入输出文件失败：{exc.strerror or exc}{suffix}",
                EXIT_IO,
            ) from exc
        if suffix:
            raise UpdateToolError(f"写入输出文件失败{suffix}", EXIT_IO) from exc
        raise


def _format_summary(
    title: str,
    version: str,
    installer: ArtifactInfo,
    portable: ArtifactInfo,
) -> str:
    tag = _release_tag(version)
    prerelease = "true" if _version_is_prerelease(version) else "false"
    return "\n".join(
        [
            title,
            f"version: {version}",
            f"tag: {tag}",
            f"prerelease: {prerelease}",
            f"installer: {installer.name} size={installer.size} sha256={installer.sha256}",
            f"portable: {portable.name} size={portable.size} sha256={portable.sha256}",
        ]
    )


def _windows_key_blob(data: bytes, *, protect: bool) -> bytes:
    """Wrap an Ed25519 seed for the current Windows user. Never fall back to plaintext."""
    if os.name != "nt":
        raise UpdateToolError("当前平台不支持 Windows DPAPI。")
    import ctypes
    from ctypes import wintypes

    class Blob(ctypes.Structure):
        _fields_ = [("size", wintypes.DWORD), ("pointer", ctypes.c_void_p)]

    crypt = ctypes.WinDLL("crypt32", use_last_error=True)
    free = ctypes.WinDLL("kernel32", use_last_error=True).LocalFree
    free.argtypes = [ctypes.c_void_p]
    free.restype = ctypes.c_void_p
    transform = crypt.CryptProtectData if protect else crypt.CryptUnprotectData
    transform.argtypes = [
        ctypes.POINTER(Blob), ctypes.c_void_p, ctypes.POINTER(Blob), ctypes.c_void_p,
        ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(Blob),
    ]
    transform.restype = wintypes.BOOL
    storage = ctypes.create_string_buffer(data)
    context = ctypes.create_string_buffer(b"UM2API-update-signing-v1")
    source = Blob(len(data), ctypes.addressof(storage))
    entropy = Blob(len(context) - 1, ctypes.addressof(context))
    result = Blob()
    try:
        # CRYPTPROTECT_UI_FORBIDDEN. Do not use CRYPTPROTECT_LOCAL_MACHINE.
        if not transform(source, None, entropy, None, None, 1, result):
            raise UpdateToolError("Windows DPAPI 操作失败，请检查密钥是否完整且属于当前用户。")
        return ctypes.string_at(result.pointer, result.size)
    finally:
        ctypes.memset(source.pointer, 0, source.size)
        if result.pointer:
            ctypes.memset(result.pointer, 0, result.size)
            free(result.pointer)


def _windows_signing_key(blob: bytes) -> Ed25519PrivateKey:
    seed = _windows_key_blob(blob, protect=False)
    if len(seed) != 32:
        raise UpdateToolError("DPAPI 私钥内容无效。")
    return Ed25519PrivateKey.from_private_bytes(seed)


def _init_windows_key(args: argparse.Namespace) -> int:
    directory = _require_real_directory(
        _path_from_arg(args.key_dir, "密钥目录"), "密钥目录", must_exist=False,
    )
    if _is_within(directory.resolve(strict=False), REPO_ROOT.resolve(strict=False)):
        raise UpdateToolError("密钥目录必须位于仓库之外。")
    if directory.exists():
        raise UpdateToolError("请选择不存在的密钥目录，已有目录不会被替换。")
    key = Ed25519PrivateKey.generate()
    seed = key.private_bytes(
        serialization.Encoding.Raw, serialization.PrivateFormat.Raw, serialization.NoEncryption()
    )
    protected = _windows_key_blob(seed, protect=True)
    public = _public_key_bytes_from_private(key)
    if not hmac.compare_digest(_public_key_bytes_from_private(_windows_signing_key(protected)), public):
        raise UpdateToolError("DPAPI 密钥回读校验失败。")
    _write_new_files(directory, (("update.dpapi", protected), ("update.pub", public)))
    print("已生成当前 Windows 用户的更新签名密钥。公钥 SHA-256", hashlib.sha256(public).hexdigest())
    return EXIT_OK


def _run_sign(args: argparse.Namespace) -> int:
    version = _validate_version(args.version)
    notes = _read_notes_file(_path_from_arg(args.notes_file, "说明文件"))
    artifacts_dir = _require_real_directory(
        _path_from_arg(args.artifacts_dir, "产物目录"),
        "产物目录",
        must_exist=True,
    )
    installer_path = _safe_child_path(artifacts_dir, INSTALLER_NAME, "安装包")
    portable_path = _safe_child_path(artifacts_dir, PORTABLE_NAME, "便携包")
    installer = _stream_artifact(installer_path, "安装包")
    portable = _stream_artifact(portable_path, "便携包")
    output_dir = _require_real_directory(
        _path_from_arg(args.output_dir, "输出目录"),
        "输出目录",
        must_exist=False,
    )
    _ensure_output_targets_free(output_dir)
    public_key_bytes = _load_public_key_bytes(
        _path_from_arg(args.public_key, "预期公钥"),
        "预期公钥",
    )
    private_key_path = _validate_private_key_location(
        _path_from_arg(args.private_key, "私钥"),
        artifacts_dir,
        output_dir,
    )
    if args.windows_dpapi:
        blob = _read_regular_file(private_key_path, "DPAPI 私钥", MAX_PRIVATE_KEY_PEM_BYTES)
        private_key = _windows_signing_key(blob)
    else:
        pem_bytes = _read_private_key_pem(private_key_path)
        password = _prompt_password()
        private_key = _load_encrypted_ed25519_key(pem_bytes, password)
    derived_public_key = _public_key_bytes_from_private(private_key)
    if not hmac.compare_digest(derived_public_key, public_key_bytes):
        raise UpdateToolError("私钥与预期公钥不匹配。")
    manifest_bytes = _build_manifest_bytes(
        version,
        notes,
        installer,
        portable,
    )
    signature_bytes = private_key.sign(SIGNATURE_PREFIX + manifest_bytes)
    if len(signature_bytes) != SIGNATURE_BYTES:
        raise UpdateToolError(
            f"生成的 Ed25519 签名长度不是 {SIGNATURE_BYTES} 字节。"
        )
    verified = _verify_public_materials(
        manifest_bytes,
        signature_bytes,
        public_key_bytes,
        version,
        artifacts_dir,
    )
    _write_new_files(
        output_dir,
        (
            (MANIFEST_NAME, manifest_bytes),
            (SIGNATURE_NAME, signature_bytes),
        ),
    )
    print(
        _format_summary(
            "已生成更新清单与签名。",
            version,
            verified.installer,
            verified.portable,
        )
    )
    return EXIT_OK


def _run_verify(args: argparse.Namespace) -> int:
    version = _validate_version(args.version)
    public_key_bytes = _load_public_key_bytes(
        _path_from_arg(args.public_key, "公钥"),
        "公钥",
    )
    manifest_path = _path_from_arg(args.manifest, "清单")
    signature_path = _path_from_arg(args.signature, "签名")
    if manifest_path.name != MANIFEST_NAME:
        raise UpdateToolError(f"清单文件名必须为 {MANIFEST_NAME}。")
    if signature_path.name != SIGNATURE_NAME:
        raise UpdateToolError(f"签名文件名必须为 {SIGNATURE_NAME}。")
    manifest_bytes = _read_regular_file(
        manifest_path,
        "更新清单",
        MAX_MANIFEST_BYTES,
    )
    signature_bytes = _read_regular_file(
        signature_path,
        "签名",
        SIGNATURE_BYTES,
    )
    if len(signature_bytes) != SIGNATURE_BYTES:
        raise UpdateToolError(
            f"签名必须是恰好 {SIGNATURE_BYTES} 字节的原始 Ed25519 签名。"
        )
    artifacts_dir = _require_real_directory(
        _path_from_arg(args.artifacts_dir, "产物目录"),
        "产物目录",
        must_exist=True,
    )
    verified = _verify_public_materials(
        manifest_bytes,
        signature_bytes,
        public_key_bytes,
        version,
        artifacts_dir,
    )
    print(
        _format_summary(
            "验证通过。",
            version,
            verified.installer,
            verified.portable,
        )
    )
    return EXIT_OK


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="sign_update.py",
        description="离线生成并验证 UM2API 更新清单与 Ed25519 签名。",
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    init_parser = subparsers.add_parser(
        "init-windows-key", help="首次生成当前用户 DPAPI 保护的 Ed25519 密钥"
    )
    init_parser.add_argument("--key-dir", required=True)
    init_parser.set_defaults(handler=_init_windows_key)

    sign_parser = subparsers.add_parser(
        "sign",
        help="生成 UM2API-update.json 与 UM2API-update.json.sig",
    )
    sign_parser.add_argument("--version", required=True)
    sign_parser.add_argument("--notes-file", required=True)
    sign_parser.add_argument("--artifacts-dir", required=True)
    sign_parser.add_argument("--output-dir", required=True)
    sign_parser.add_argument("--private-key", required=True)
    sign_parser.add_argument("--public-key", required=True)
    sign_parser.add_argument(
        "--windows-dpapi", action="store_true", help="使用本机当前用户保护的 update.dpapi 私钥"
    )
    sign_parser.set_defaults(handler=_run_sign)

    verify_parser = subparsers.add_parser(
        "verify",
        help="仅使用公开材料、独立公钥与期望版本进行离线校验",
    )
    verify_parser.add_argument("--version", required=True)
    verify_parser.add_argument("--manifest", required=True)
    verify_parser.add_argument("--signature", required=True)
    verify_parser.add_argument("--artifacts-dir", required=True)
    verify_parser.add_argument("--public-key", required=True)
    verify_parser.set_defaults(handler=_run_verify)

    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)
    try:
        return args.handler(args)
    except UpdateToolError as exc:
        print(f"错误：{exc.message}", file=sys.stderr)
        return exc.exit_code
    except KeyboardInterrupt:
        print("已取消。", file=sys.stderr)
        return EXIT_CANCELLED
    except OSError as exc:
        print(f"文件读写失败：{exc.strerror or exc}", file=sys.stderr)
        return EXIT_IO


if __name__ == "__main__":
    raise SystemExit(main())
