#!/usr/bin/env python3
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import Any, Sequence, TextIO
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
SCHEMA_VERSION = 1
DEFAULT_OUTPUT = "tmp/rust-notices"
CRATES_IO_SOURCE = "registry+https://github.com/rust-lang/crates.io-index"
LICENSE_FILE_RE = re.compile(
    r"^(?:LICENSE|LICENCE|COPYING|NOTICE|UNLICENSE|COPYRIGHT)(?:$|[._-].*)",
    re.IGNORECASE,
)
TREE_PACKAGE_RE = re.compile(r"^(?P<name>\S+) v(?P<version>\S+)(?: \((?P<extra>.*)\))?$")
LICENSE_ISSUE_CODES = frozenset(
    {
        "missing_license_file",
        "empty_license_file",
        "invalid_license_file",
        "unsafe_path",
        "unsafe_link",
    }
)


@dataclass(frozen=True)
class Target:
    package: str
    manifest: str
    target: str

    @property
    def label(self) -> str:
        return f"{self.package}:{self.target}"


DEFAULT_TARGETS: tuple[Target, ...] = (
    Target("um-desktop", "desktop/Cargo.toml", "x86_64-pc-windows-msvc"),
    Target("um-gateway", "rust/Cargo.toml", "x86_64-pc-windows-msvc"),
    Target("um-console", "rust/Cargo.toml", "x86_64-pc-windows-msvc"),
    Target("um-gateway", "rust/Cargo.toml", "x86_64-unknown-linux-gnu"),
    Target("um-console", "rust/Cargo.toml", "x86_64-unknown-linux-gnu"),
)


@dataclass
class CollectionResult:
    exit_code: int
    manifest: dict[str, Any] | None
    output_dir: Path | None
    issues: list[dict[str, Any]]


@dataclass
class _TreeEntry:
    name: str
    version: str
    extra: str | None
    proc_macro: bool
    target: Target


def _issue(
    code: str,
    *,
    message: str,
    package: str | None = None,
    version: str | None = None,
    source: str | None = None,
    targets: Sequence[str] | None = None,
    file: str | None = None,
    command: str | None = None,
    exit_code: int | None = None,
    fatal: bool = False,
) -> dict[str, Any]:
    issue: dict[str, Any] = {
        "code": code,
        "message": message,
        "fatal": fatal,
    }
    optional = {
        "package": package,
        "version": version,
        "source": source,
        "targets": list(targets) if targets else None,
        "file": file,
        "command": command,
        "exit_code": exit_code,
    }
    issue.update({key: value for key, value in optional.items() if value is not None})
    return issue


def _cache_issue(
    target: Target,
    command: str,
    message: str,
    *,
    exit_code: int | None = None,
) -> dict[str, Any]:
    return _issue(
        "incomplete_cache",
        message=message,
        targets=[target.label],
        command=command,
        exit_code=exit_code,
        fatal=True,
    )


def _cargo_env() -> dict[str, str]:
    env = os.environ.copy()
    env["CARGO_NET_OFFLINE"] = "true"
    env["CARGO_TERM_COLOR"] = "never"
    return env


def _run_cargo(
    cargo_prefix: Sequence[str],
    args: Sequence[str],
    repo_root: Path,
) -> subprocess.CompletedProcess[str] | None:
    try:
        return subprocess.run(
            [*cargo_prefix, *args],
            cwd=repo_root,
            env=_cargo_env(),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
    except OSError:
        return None


def _run_cargo_checked(
    cargo_prefix: Sequence[str],
    args: Sequence[str],
    repo_root: Path,
    *,
    target: Target,
    command: str,
) -> tuple[subprocess.CompletedProcess[str] | None, dict[str, Any] | None]:
    proc = _run_cargo(cargo_prefix, args, repo_root)
    if proc is None:
        return None, _cache_issue(target, command, f"无法执行离线 cargo {command}")
    if proc.returncode != 0:
        return None, _cache_issue(
            target,
            command,
            f"离线 cargo {command} 失败，未使用网络重试",
            exit_code=proc.returncode,
        )
    return proc, None


def _cargo_args_for_metadata(manifest: str, target: str) -> list[str]:
    return [
        "metadata",
        "--locked",
        "--offline",
        "--format-version",
        "1",
        "--manifest-path",
        manifest,
        "--filter-platform",
        target,
    ]


def _cargo_args_for_tree(target: Target) -> list[str]:
    return [
        "tree",
        "--locked",
        "--offline",
        "-e",
        "normal",
        "--manifest-path",
        target.manifest,
        "--target",
        target.target,
        "-p",
        target.package,
        "--prefix",
        "none",
        "--format",
        "{p}|{l}|{r}",
    ]


def _load_metadata_packages(
    repo_root: Path,
    cargo_prefix: Sequence[str],
    target: Target,
) -> tuple[list[dict[str, Any]] | None, dict[str, Any] | None]:
    proc, failure = _run_cargo_checked(
        cargo_prefix,
        _cargo_args_for_metadata(target.manifest, target.target),
        repo_root,
        target=target,
        command="metadata",
    )
    if failure is not None:
        return None, failure
    assert proc is not None
    try:
        data = json.loads(proc.stdout)
    except json.JSONDecodeError:
        return None, _cache_issue(target, "metadata", "离线 cargo metadata 输出不是有效 JSON")
    packages = data.get("packages") if isinstance(data, dict) else None
    if not isinstance(packages, list):
        return None, _cache_issue(target, "metadata", "离线 cargo metadata 缺少 packages 列表")
    return packages, None


def _parse_tree_entry(
    raw_line: str,
    target: Target,
) -> tuple[_TreeEntry | None, str | None]:
    line = raw_line.rstrip()
    if not line:
        return None, None
    if line.endswith(" (*)"):
        line = line[:-4]
    parts = line.split("|", 2)
    if len(parts) != 3:
        return None, "cargo tree 输出行格式无法解析"
    match = TREE_PACKAGE_RE.match(parts[0].strip())
    if match is None:
        return None, "cargo tree 包标识格式无法解析"
    extra = match.group("extra")
    return (
        _TreeEntry(
            name=match.group("name"),
            version=match.group("version"),
            extra=extra.strip() if isinstance(extra, str) else None,
            proc_macro=extra == "proc-macro",
            target=target,
        ),
        None,
    )


def _load_tree_entries(
    repo_root: Path,
    cargo_prefix: Sequence[str],
    target: Target,
) -> tuple[list[_TreeEntry], list[dict[str, Any]]]:
    proc, failure = _run_cargo_checked(
        cargo_prefix,
        _cargo_args_for_tree(target),
        repo_root,
        target=target,
        command="tree",
    )
    if failure is not None:
        return [], [failure]
    assert proc is not None

    entries: list[_TreeEntry] = []
    issues: list[dict[str, Any]] = []
    for raw_line in proc.stdout.splitlines():
        entry, error = _parse_tree_entry(raw_line, target)
        if error is not None:
            issues.append(_cache_issue(target, "tree", error))
        elif entry is not None:
            entries.append(entry)
    if not entries and not issues:
        issues.append(_cache_issue(target, "tree", "离线 cargo tree 输出为空或未解析出任何包"))
    return entries, issues


def _index_metadata(
    packages: Sequence[dict[str, Any]],
) -> dict[tuple[str, str], list[dict[str, Any]]]:
    by_name_version: dict[tuple[str, str], list[dict[str, Any]]] = {}
    for package in packages:
        if not isinstance(package, dict):
            continue
        name = package.get("name")
        version = package.get("version")
        if isinstance(name, str) and isinstance(version, str):
            by_name_version.setdefault((name, version), []).append(package)
    return by_name_version


def _is_proc_macro_package(package: dict[str, Any]) -> bool:
    targets = package.get("targets")
    return isinstance(targets, list) and any(
        isinstance(target, dict)
        and isinstance(target.get("kind"), list)
        and "proc-macro" in target["kind"]
        for target in targets
    )


def _normalize_source(source: str) -> str:
    text = source.strip()
    for prefix in ("git+", "registry+", "sparse+"):
        if text.startswith(prefix):
            text = text[len(prefix) :]
            break
    return text


def _source_matches(hint: str, source: str) -> bool:
    hint_norm = _normalize_source(hint)
    source_norm = _normalize_source(source)
    if hint_norm == source_norm:
        return True
    hint_base, hint_sep, hint_fragment = hint_norm.partition("#")
    source_base, source_sep, source_fragment = source_norm.partition("#")
    if hint_base != source_base:
        return False
    if hint_sep and source_sep and hint_fragment != source_fragment:
        return False
    return True


def _resolve_path(path: Path) -> Path | None:
    try:
        return path.resolve(strict=False)
    except OSError, ValueError:
        return None


def _is_local_manifest_within_repo(package: dict[str, Any], repo_root: Path) -> bool:
    manifest_raw = package.get("manifest_path")
    if not isinstance(manifest_raw, str) or not manifest_raw.strip():
        return False
    manifest_path = Path(manifest_raw)
    if not manifest_path.is_absolute():
        manifest_path = repo_root / manifest_path
    resolved_manifest = _resolve_path(manifest_path)
    resolved_root = _resolve_path(repo_root)
    if resolved_manifest is None or resolved_root is None:
        return False
    return resolved_manifest != resolved_root and resolved_manifest.is_relative_to(resolved_root)


def _path_matches(hint: str, package: dict[str, Any], repo_root: Path) -> bool:
    manifest_path = package.get("manifest_path")
    if not isinstance(manifest_path, str):
        return False
    try:
        hint_path = Path(hint)
        if not hint_path.is_absolute():
            hint_path = repo_root / hint_path
        package_root = Path(manifest_path).parent
        hint_resolved = _resolve_path(hint_path)
        package_resolved = _resolve_path(package_root)
        if hint_resolved is None or package_resolved is None:
            return False
        return os.path.normcase(str(hint_resolved)) == os.path.normcase(str(package_resolved))
    except OSError, ValueError:
        return False


def _select_metadata(
    entry: _TreeEntry,
    matches: Sequence[dict[str, Any]],
    repo_root: Path,
) -> tuple[dict[str, Any] | None, dict[str, Any] | None]:
    def fail(code: str, message: str) -> tuple[None, dict[str, Any]]:
        return None, _issue(
            code,
            message=message,
            package=entry.name,
            version=entry.version,
            targets=[entry.target.label],
        )

    if not matches:
        return fail("incomplete_cache", "cargo tree 包未在带平台过滤的 metadata 中找到")

    if entry.extra is None or entry.extra == "proc-macro":
        candidates = [
            package for package in matches if _is_proc_macro_package(package) == entry.proc_macro
        ]
        if len(candidates) == 1:
            return candidates[0], None
        crates_io = [package for package in candidates if package.get("source") == CRATES_IO_SOURCE]
        if len(crates_io) == 1:
            return crates_io[0], None
        if len(matches) == 1:
            return matches[0], None
        return fail(
            "ambiguous_package",
            "cargo tree 包在 filtered metadata 中对应多个来源，无法唯一确定",
        )

    source_matches = [
        package
        for package in matches
        if isinstance(package.get("source"), str)
        and _source_matches(entry.extra, package["source"])
    ]
    if len(source_matches) == 1:
        return source_matches[0], None
    if len(source_matches) > 1:
        return fail("ambiguous_package", "cargo tree 来源提示在 metadata 中对应多个包")

    path_matches = [
        package
        for package in matches
        if package.get("source") is None and _path_matches(entry.extra, package, repo_root)
    ]
    if len(path_matches) == 1:
        return path_matches[0], None
    if len(path_matches) > 1:
        return fail("ambiguous_package", "cargo tree 本地路径在 metadata 中对应多个包")

    if len(matches) == 1:
        return fail("incomplete_cache", "cargo tree 来源提示与 filtered metadata 不一致")
    return fail("ambiguous_package", "cargo tree 来源提示无法在 filtered metadata 中唯一匹配")


def _text_or_none(value: Any) -> str | None:
    if isinstance(value, str):
        stripped = value.strip()
        if stripped:
            return stripped
    return None


def _is_safe_url(
    raw: str,
    allowed_schemes: frozenset[str],
    *,
    allow_rev_query: bool = False,
    require_fragment: bool = False,
) -> bool:
    if not raw or raw != raw.strip() or "\\" in raw:
        return False
    if any(ch.isspace() or ord(ch) < 0x20 or ord(ch) == 0x7F for ch in raw):
        return False
    try:
        parts = urlsplit(raw)
        hostname = parts.hostname
        _ = parts.port
    except ValueError:
        return False
    if parts.scheme.lower() not in allowed_schemes or not hostname:
        return False
    if parts.username is not None or parts.password is not None:
        return False
    decoded_netloc = unquote(parts.netloc)
    if "@" in decoded_netloc or "\\" in decoded_netloc:
        return False
    if any(ch.isspace() or ord(ch) < 0x20 or ord(ch) == 0x7F for ch in decoded_netloc):
        return False
    if "?" in raw and (
        not allow_rev_query or re.fullmatch(r"rev=[0-9a-fA-F]+", parts.query) is None
    ):
        return False
    if "#" in raw:
        if not require_fragment or re.fullmatch(r"[0-9a-fA-F]+", parts.fragment) is None:
            return False
    elif require_fragment:
        return False
    return True


def _is_safe_repository_url(value: str) -> bool:
    return _is_safe_url(value, frozenset({"http", "https"}))


def _is_safe_source(source: str) -> bool:
    if not source or source != source.strip():
        return False
    if source.startswith("git+"):
        return _is_safe_url(
            source[len("git+") :],
            frozenset({"http", "https", "ssh", "git"}),
            allow_rev_query=True,
            require_fragment=True,
        )
    for prefix in ("registry+", "sparse+"):
        if source.startswith(prefix):
            return _is_safe_url(
                source[len(prefix) :],
                frozenset({"http", "https"}),
            )
    return False


def _is_link(path: Path) -> bool:
    try:
        if path.is_symlink():
            return True
        is_junction = getattr(path, "is_junction", None)
        return bool(is_junction()) if callable(is_junction) else False
    except OSError:
        return True


def _path_has_link(path: Path) -> bool:
    current = path
    while True:
        if _is_link(current):
            return True
        parent = current.parent
        if parent == current:
            return False
        current = parent


def _safe_license_parts(raw: str) -> tuple[list[str] | None, str | None]:
    if "\x00" in raw or not raw.strip():
        return None, "unsafe_path"
    windows_path = PureWindowsPath(raw)
    posix_path = PurePosixPath(raw)
    if (
        windows_path.is_absolute()
        or windows_path.drive
        or posix_path.is_absolute()
        or raw.startswith(("/", "\\"))
    ):
        return None, "unsafe_path"
    parts = [part for part in re.split(r"[\\/]+", raw) if part not in ("", ".")]
    if not parts or any(part == ".." for part in parts):
        return None, "unsafe_path"
    return parts, None


def _package_slug(name: str, version: str, source: str) -> str:
    def clean(value: str) -> str:
        cleaned = re.sub(r"[^A-Za-z0-9._-]+", "_", value).strip("._")
        return cleaned or "unknown"

    source_hash = hashlib.sha256(source.encode("utf-8")).hexdigest()[:12]
    return f"{clean(name)}-{clean(version)}-{source_hash}"


def _file_record(name: str, data: bytes) -> dict[str, Any]:
    return {
        "name": name,
        "sha256": hashlib.sha256(data).hexdigest(),
        "_data": data,
    }


def _read_license_file(
    path: Path,
    *,
    missing_message: str | None,
    invalid_message: str,
    read_message: str,
    empty_message: str,
) -> bytes | tuple[str, str]:
    if missing_message is not None:
        try:
            exists = path.exists()
            is_file = path.is_file()
        except OSError:
            exists = False
            is_file = False
        if not exists:
            return "missing_license_file", missing_message
    else:
        try:
            is_file = path.is_file()
        except OSError:
            is_file = False
    if not is_file:
        return "invalid_license_file", invalid_message
    try:
        data = path.read_bytes()
    except OSError:
        return "incomplete_cache", read_message
    if not data:
        return "empty_license_file", empty_message
    return data


def _collect_license_files(
    package: dict[str, Any],
    *,
    repo_root: Path,
    package_name: str,
    version: str,
    source: str,
    targets: Sequence[str],
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    files: list[dict[str, Any]] = []
    issues: list[dict[str, Any]] = []

    def record(code: str, message: str, *, file: str | None = None) -> None:
        issues.append(
            _issue(
                code,
                message=message,
                package=package_name,
                version=version,
                source=source,
                targets=targets,
                file=file,
            )
        )

    if _text_or_none(package.get("license")) is None:
        record("missing_license_expression", "metadata 未提供许可表达式")
    repository = _text_or_none(package.get("repository"))
    if repository is None:
        record("missing_repository", "metadata 未提供仓库链接")
    elif not _is_safe_repository_url(repository):
        record("unsafe_repository", "metadata 的 repository 不是安全的公开 HTTP(S) 链接")

    manifest_raw = package.get("manifest_path")
    if not isinstance(manifest_raw, str) or not manifest_raw.strip():
        record("incomplete_cache", "metadata 缺少 manifest_path，无法定位本机包目录")
        return files, issues

    manifest_path = Path(manifest_raw)
    if not manifest_path.is_absolute():
        manifest_path = repo_root / manifest_path
    package_root = manifest_path.parent
    if _path_has_link(manifest_path):
        record("unsafe_link", "包根目录或 Cargo.toml 路径包含符号链接")
        return files, issues
    try:
        root_exists = package_root.is_dir()
        manifest_exists = manifest_path.is_file()
    except OSError:
        root_exists = False
        manifest_exists = False
    if not root_exists or not manifest_exists:
        record("incomplete_cache", "本机 Cargo 缓存缺少包目录或 Cargo.toml")
        return files, issues

    license_file = package.get("license_file")
    if license_file is not None:
        if not isinstance(license_file, str) or not license_file.strip():
            record("invalid_license_file", "metadata 的 license-file 字段为空或类型无效")
            return files, issues
        parts, error_code = _safe_license_parts(license_file)
        if parts is None or error_code is not None:
            record("unsafe_path", "license-file 指向包根目录之外或绝对路径")
            return files, issues
        relative_name = "/".join(parts)
        current = package_root
        for part in parts:
            current = current / part
            if _is_link(current):
                record("unsafe_link", "license-file 路径包含符号链接", file=relative_name)
                return files, issues
        resolved_candidate = _resolve_path(current)
        resolved_root = _resolve_path(package_root)
        if (
            resolved_candidate is None
            or resolved_root is None
            or not resolved_candidate.is_relative_to(resolved_root)
        ):
            record("unsafe_path", "license-file 解析后越出包根目录")
            return files, issues
        result = _read_license_file(
            current,
            missing_message="license-file 指定的许可证文件不存在",
            invalid_message="license-file 指定的路径不是普通文件",
            read_message="无法读取 license-file 指定的许可证文件",
            empty_message="license-file 指定的许可证文件为空",
        )
        if isinstance(result, tuple):
            record(*result, file=relative_name)
            return files, issues
        files.append(_file_record(relative_name, result))
        return files, issues

    try:
        root_entries = sorted(package_root.iterdir(), key=lambda item: item.name)
    except OSError:
        record("incomplete_cache", "无法读取本机包目录")
        return files, issues

    matching_entries = [entry for entry in root_entries if LICENSE_FILE_RE.match(entry.name)]
    if not matching_entries:
        record("missing_license_file", "包根目录未找到许可证样式文件")
        return files, issues

    for entry in matching_entries:
        if _is_link(entry):
            record("unsafe_link", "包根目录中的许可证文件是符号链接", file=entry.name)
            continue
        result = _read_license_file(
            entry,
            missing_message=None,
            invalid_message="包根目录中的许可证样式路径不是普通文件",
            read_message="无法读取许可证文件",
            empty_message="包根目录中的许可证文件为空",
        )
        if isinstance(result, tuple):
            record(*result, file=entry.name)
            continue
        files.append(_file_record(entry.name, result))
    return files, issues


def _prepare_output_dir(repo_root: Path, output: str | Path) -> Path | None:
    repo_root = Path(repo_root).resolve()
    tmp_root = repo_root / "tmp"
    raw = str(output)
    if not raw.strip() or "\x00" in raw:
        return None

    windows_raw = PureWindowsPath(raw)
    posix_raw = PurePosixPath(raw)
    if ".." in windows_raw.parts or ".." in posix_raw.parts:
        return None

    candidate = Path(raw)
    if not candidate.is_absolute():
        candidate = repo_root / candidate
    try:
        lexical_relative = candidate.relative_to(repo_root)
    except ValueError:
        return None
    if not lexical_relative.parts or lexical_relative.parts[0] != "tmp":
        return None
    if len(lexical_relative.parts) < 2:
        return None

    current = repo_root
    for part in lexical_relative.parts[:-1]:
        current = current / part
        if current.exists() or current.is_symlink():
            if _is_link(current) or not current.is_dir():
                return None
    if candidate.exists() or candidate.is_symlink():
        return None

    tmp_resolved = _resolve_path(tmp_root)
    candidate_resolved = _resolve_path(candidate)
    if tmp_resolved is None or candidate_resolved is None:
        return None
    if tmp_resolved == repo_root or not tmp_resolved.is_relative_to(repo_root):
        return None
    if candidate_resolved == tmp_resolved or not candidate_resolved.is_relative_to(tmp_resolved):
        return None
    return candidate


def _sorted_issues(issues: Sequence[dict[str, Any]]) -> list[dict[str, Any]]:
    unique: dict[str, dict[str, Any]] = {}
    for issue in issues:
        unique[json.dumps(issue, ensure_ascii=False, sort_keys=True)] = issue
    return sorted(
        unique.values(),
        key=lambda item: (
            str(item.get("code", "")),
            str(item.get("package", "")),
            str(item.get("version", "")),
            str(item.get("source", "")),
            str(item.get("file", "")),
            str(item.get("command", "")),
            str(item.get("message", "")),
        ),
    )


def _write_output(
    output_dir: Path,
    manifest: dict[str, Any],
    package_files: Sequence[tuple[dict[str, Any], list[dict[str, Any]]]],
) -> bool:
    try:
        output_dir.mkdir(parents=True, exist_ok=False)
    except OSError:
        return False
    for package, files in package_files:
        slug = _package_slug(package["name"], package["version"], package["source"])
        for file in files:
            relative = PurePosixPath("licenses", slug, file["name"])
            target = output_dir.joinpath(*relative.parts)
            try:
                target.parent.mkdir(parents=True, exist_ok=True)
                with target.open("xb") as handle:
                    handle.write(file["_data"])
            except OSError:
                return False
    manifest_path = output_dir / "manifest.json"
    try:
        with manifest_path.open("x", encoding="utf-8", newline="\n") as handle:
            handle.write(json.dumps(manifest, ensure_ascii=False, indent=2, sort_keys=True))
            handle.write("\n")
    except OSError:
        return False
    return True


def _packages_with_issue_codes(
    issues: Sequence[dict[str, Any]],
    codes: set[str] | frozenset[str],
) -> set[tuple[Any, Any, Any]]:
    return {
        (issue.get("package"), issue.get("version"), issue.get("source"))
        for issue in issues
        if issue.get("code") in codes
    }


def collect_notices(
    repo_root: Path,
    output: str | Path = DEFAULT_OUTPUT,
    *,
    targets: Sequence[Target] = DEFAULT_TARGETS,
    inventory: bool = False,
    cargo_prefix: Sequence[str] = ("cargo",),
) -> CollectionResult:
    repo_root = Path(repo_root).resolve()
    output_dir = _prepare_output_dir(repo_root, output)
    if output_dir is None:
        return CollectionResult(
            exit_code=2,
            manifest=None,
            output_dir=None,
            issues=[
                _issue(
                    "unsafe_output",
                    message="输出目录必须是当前工作树 tmp/ 下尚不存在的新子目录",
                )
            ],
        )

    metadata_cache: dict[
        tuple[str, str], tuple[list[dict[str, Any]] | None, dict[str, Any] | None]
    ] = {}
    third_party: dict[tuple[str, str, str], dict[str, Any]] = {}
    local_packages: set[tuple[str, str, str]] = set()
    issues: list[dict[str, Any]] = []
    target_order = {target.label: index for index, target in enumerate(targets)}

    for target in targets:
        cache_key = (target.manifest, target.target)
        if cache_key not in metadata_cache:
            metadata_cache[cache_key] = _load_metadata_packages(repo_root, cargo_prefix, target)
        metadata_packages, metadata_issue = metadata_cache[cache_key]
        if metadata_issue is not None:
            issues.append(metadata_issue)
            continue
        assert metadata_packages is not None

        tree_entries, tree_issues = _load_tree_entries(repo_root, cargo_prefix, target)
        issues.extend(tree_issues)
        by_name_version = _index_metadata(metadata_packages)

        for entry in tree_entries:
            matches = by_name_version.get((entry.name, entry.version), [])
            selected, selection_issue = _select_metadata(entry, matches, repo_root)
            if selection_issue is not None:
                issues.append(selection_issue)
                continue
            assert selected is not None
            source = selected.get("source")
            if source is None:
                if not _is_local_manifest_within_repo(selected, repo_root):
                    issues.append(
                        _issue(
                            "unsafe_local_package",
                            message="source 为空的本地包不在当前工作树内",
                            package=entry.name,
                            version=entry.version,
                            targets=[target.label],
                        )
                    )
                    continue
                manifest_path = selected.get("manifest_path")
                local_key = (
                    entry.name,
                    entry.version,
                    manifest_path if isinstance(manifest_path, str) else "",
                )
                local_packages.add(local_key)
                continue
            if not isinstance(source, str) or not source.strip():
                issues.append(
                    _issue(
                        "incomplete_cache",
                        message="metadata 的 source 字段为空或类型无效",
                        package=entry.name,
                        version=entry.version,
                        targets=[target.label],
                    )
                )
                continue
            if not _is_safe_source(source):
                issues.append(
                    _issue(
                        "unsafe_source",
                        message="metadata 的 source 不是安全的 Cargo 源地址",
                        package=entry.name,
                        version=entry.version,
                        targets=[target.label],
                    )
                )
                continue
            key = (entry.name, entry.version, source)
            existing = third_party.get(key)
            if existing is None:
                third_party[key] = {
                    "name": entry.name,
                    "version": entry.version,
                    "source": source,
                    "package": selected,
                    "targets": {target.label},
                    "proc_macro": entry.proc_macro,
                    "issues": [],
                }
                continue
            existing["targets"].add(target.label)
            if entry.proc_macro:
                existing["proc_macro"] = True
            existing_package = existing["package"]
            identity_fields = ("license", "repository", "license_file", "manifest_path")
            if any(existing_package.get(field) != selected.get(field) for field in identity_fields):
                existing["issues"].append(
                    _issue(
                        "ambiguous_package",
                        message="同一包、版本与来源在不同平台 metadata 中不一致",
                        package=entry.name,
                        version=entry.version,
                        source=source,
                        targets=[target.label],
                    )
                )

    manifest_packages: list[dict[str, Any]] = []
    package_files: list[tuple[dict[str, Any], list[dict[str, Any]]]] = []
    for key in sorted(third_party):
        entry = third_party[key]
        package = entry["package"]
        target_labels = sorted(
            entry["targets"],
            key=lambda label: (target_order.get(label, len(target_order)), label),
        )
        license_expression = _text_or_none(package.get("license"))
        repository = _text_or_none(package.get("repository"))
        if repository is not None and not _is_safe_repository_url(repository):
            repository = None
        files, package_issues = _collect_license_files(
            package,
            repo_root=repo_root,
            package_name=entry["name"],
            version=entry["version"],
            source=entry["source"],
            targets=target_labels,
        )
        package_issues = [*entry["issues"], *package_issues]
        issues.extend(package_issues)
        slug = _package_slug(entry["name"], entry["version"], entry["source"])
        serialized_files = []
        for file in sorted(files, key=lambda item: item["name"]):
            relative_path = PurePosixPath("licenses", slug, file["name"]).as_posix()
            serialized_files.append(
                {
                    "name": file["name"],
                    "path": relative_path,
                    "sha256": file["sha256"],
                }
            )
        manifest_packages.append(
            {
                "name": entry["name"],
                "version": entry["version"],
                "source": entry["source"],
                "repository": repository,
                "license": license_expression,
                "proc_macro": entry["proc_macro"],
                "targets": target_labels,
                "files": serialized_files,
                "complete": not package_issues,
            }
        )
        package_files.append((entry, files))

    sorted_issues = _sorted_issues(issues)
    fatal = any(issue.get("fatal") for issue in sorted_issues)
    complete = not sorted_issues

    packages_with_files = sum(1 for package in manifest_packages if package["files"])
    license_issue_packages = _packages_with_issue_codes(sorted_issues, LICENSE_ISSUE_CODES)
    missing_repo_packages = _packages_with_issue_codes(
        sorted_issues,
        {"missing_repository", "unsafe_repository"},
    )
    missing_expr_packages = _packages_with_issue_codes(
        sorted_issues, {"missing_license_expression"}
    )
    summary = {
        "targets": len(targets),
        "closure_packages": len(manifest_packages) + len(local_packages),
        "third_party_packages": len(manifest_packages),
        "local_packages": len(local_packages),
        "proc_macro_packages": sum(1 for package in manifest_packages if package["proc_macro"]),
        "packages_with_license_files": packages_with_files,
        "packages_without_license_files": len(manifest_packages) - packages_with_files,
        "copied_license_files": sum(len(package["files"]) for package in manifest_packages),
        "packages_with_license_file_issues": len(license_issue_packages),
        "packages_missing_repository": len(missing_repo_packages),
        "packages_missing_license_expression": len(missing_expr_packages),
        "issue_count": len(sorted_issues),
        "complete": complete,
    }
    manifest = {
        "schema_version": SCHEMA_VERSION,
        "mode": "inventory" if inventory else "strict",
        "complete": complete,
        "targets": [
            {
                "package": target.package,
                "manifest": target.manifest,
                "target": target.target,
            }
            for target in targets
        ],
        "summary": summary,
        "packages": manifest_packages,
        "issues": sorted_issues,
    }

    should_write = inventory or complete
    if should_write:
        if not _write_output(output_dir, manifest, package_files):
            return CollectionResult(
                exit_code=2,
                manifest=manifest,
                output_dir=None,
                issues=[
                    _issue(
                        "unsafe_output",
                        message="无法创建新输出目录或写入文件，未覆盖已有内容",
                    )
                ],
            )
    else:
        output_dir = None

    if complete:
        exit_code = 0
    elif inventory and not fatal:
        exit_code = 0
    else:
        exit_code = 1
    return CollectionResult(
        exit_code=exit_code,
        manifest=manifest,
        output_dir=output_dir if should_write else None,
        issues=sorted_issues,
    )


def _issue_line(issue: dict[str, Any]) -> str:
    parts = [str(issue.get("code", "unknown"))]
    package = issue.get("package")
    version = issue.get("version")
    if package:
        parts.append(f"{package} {version}" if version else str(package))
    if issue.get("file"):
        parts.append(str(issue["file"]))
    if issue.get("command"):
        parts.append(str(issue["command"]))
    return "  - " + ": ".join(parts)


def _print_result(
    result: CollectionResult,
    *,
    repo_root: Path,
    inventory: bool,
    stdout: TextIO,
    stderr: TextIO,
) -> None:
    if result.exit_code == 2 and result.manifest is None:
        for issue in result.issues:
            print(issue.get("message", "输出目录无效"), file=stderr)
        return
    assert result.manifest is not None
    summary = result.manifest["summary"]
    if result.exit_code == 2:
        for issue in result.issues:
            print(issue.get("message", "输出失败"), file=stderr)
        return
    if result.exit_code != 0:
        if inventory:
            print(
                "rust-notices: 盘点存在无法继续的收集错误，未视为通过。",
                file=stderr,
            )
        else:
            print(
                "rust-notices: 严格校验未通过，未写入输出目录；可使用 --inventory 显式盘点。",
                file=stderr,
            )
        for issue in result.issues:
            print(_issue_line(issue), file=stderr)
        return

    output = result.output_dir
    manifest_relative = (
        (output / "manifest.json").relative_to(repo_root).as_posix()
        if output is not None
        else "(none)"
    )
    print(
        "rust-notices: "
        f"third_party={summary['third_party_packages']} "
        f"local={summary['local_packages']} "
        f"proc_macro={summary['proc_macro_packages']} "
        f"with_files={summary['packages_with_license_files']} "
        f"without_files={summary['packages_without_license_files']} "
        f"copied={summary['copied_license_files']} "
        f"issues={summary['issue_count']} "
        f"complete={'true' if summary['complete'] else 'false'} "
        f"manifest={manifest_relative}",
        file=stdout,
    )
    if not summary["complete"]:
        print("rust-notices: 当前为显式盘点结果，不代表校验通过。", file=stdout)
        for issue in result.issues:
            print(_issue_line(issue), file=stdout)


def main(
    argv: Sequence[str] | None = None,
    *,
    repo_root: Path = ROOT,
    cargo_prefix: Sequence[str] = ("cargo",),
    targets: Sequence[Target] = DEFAULT_TARGETS,
) -> int:
    parser = argparse.ArgumentParser(
        description="离线收集五个 Rust 产品目标的第三方许可原文与清单。"
    )
    parser.add_argument(
        "--output",
        default=DEFAULT_OUTPUT,
        help="相对当前工作树根的输出目录，必须位于 tmp/ 下且尚不存在。",
    )
    parser.add_argument(
        "--inventory",
        action="store_true",
        help="显式盘点模式：允许写出不完整清单，不视为校验通过。",
    )
    args = parser.parse_args(list(argv) if argv is not None else None)
    result = collect_notices(
        Path(repo_root),
        args.output,
        targets=targets,
        inventory=args.inventory,
        cargo_prefix=cargo_prefix,
    )
    _print_result(
        result,
        repo_root=Path(repo_root).resolve(),
        inventory=args.inventory,
        stdout=sys.stdout,
        stderr=sys.stderr,
    )
    return result.exit_code


if __name__ == "__main__":
    raise SystemExit(main())
