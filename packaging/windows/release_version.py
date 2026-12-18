"""Windows 打包使用的严格发行版本与 Windows 资源版本规则。"""

from dataclasses import dataclass
from pathlib import Path
import re
import tomllib


MAX_VERSION_NUMBER = 2147483647
MAX_WINDOWS_VERSION_PART = 65535
VERSION_RE = re.compile(
    r"(?P<major>0|[1-9][0-9]*)\."
    r"(?P<minor>0|[1-9][0-9]*)\."
    r"(?P<patch>0|[1-9][0-9]*)"
    r"(?:-(?P<channel>preview|rc)\.(?P<revision>0|[1-9][0-9]*))?"
)


@dataclass(frozen=True)
class ReleaseVersion:
    text: str
    major: int
    minor: int
    patch: int
    channel: str | None
    revision: int | None

    @property
    def windows_version(self) -> str:
        fourth = self.revision if self.channel is not None else 0
        return f"{self.major}.{self.minor}.{self.patch}.{fourth}"

    @property
    def readme_title(self) -> str:
        if self.channel == "preview":
            return f"本地预览 {self.text}"
        return self.text


def _bounded_number(raw_value: str, group_name: str, maximum: int) -> int:
    maximum_text = str(maximum)
    if (len(raw_value) > len(maximum_text)
            or (len(raw_value) == len(maximum_text) and raw_value > maximum_text)):
        raise ValueError(f"版本数字部分 {group_name} 超出 0..{maximum}")
    return int(raw_value)


def parse_release_version(value: str) -> ReleaseVersion:
    if not isinstance(value, str):
        raise ValueError("版本必须是字符串")
    match = VERSION_RE.fullmatch(value)
    if match is None:
        raise ValueError(
            "版本格式无效：必须是无 v 前缀、无构建元数据的 MAJOR.MINOR.PATCH，"
            "可附加 -preview.N 或 -rc.N"
        )
    parts = {
        name: _bounded_number(match.group(name), name, MAX_VERSION_NUMBER)
        for name in ("major", "minor", "patch")
    }
    channel = match.group("channel")
    revision = None
    if channel is not None:
        revision = _bounded_number(match.group("revision"), "revision", MAX_VERSION_NUMBER)
    windows_values = [parts["major"], parts["minor"], parts["patch"]]
    if revision is not None:
        windows_values.append(revision)
    if any(part > MAX_WINDOWS_VERSION_PART for part in windows_values):
        raise ValueError(
            f"版本超出 Windows 版本资源可表达的 0..{MAX_WINDOWS_VERSION_PART} 范围"
        )
    return ReleaseVersion(
        text=value,
        major=parts["major"],
        minor=parts["minor"],
        patch=parts["patch"],
        channel=channel,
        revision=revision,
    )


def read_cargo_version(manifest: Path) -> str:
    try:
        with manifest.open("rb") as handle:
            document = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise ValueError("无法读取目标 desktop/Cargo.toml") from exc
    package = document.get("package")
    if not isinstance(package, dict):
        raise ValueError("目标 Cargo.toml 缺少 [package]")
    if package.get("name") != "um-desktop":
        raise ValueError("目标 Cargo.toml 的 [package].name 必须为 um-desktop")
    version = package.get("version")
    if not isinstance(version, str):
        raise ValueError("目标 Cargo.toml 缺少字符串 [package].version")
    parse_release_version(version)
    return version


parse_version = parse_release_version
read_desktop_version = read_cargo_version
