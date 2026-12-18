#!/usr/bin/env python3
"""从指定的干净提交生成 Windows x64 候选包。只构建和核验，不签名或发布。"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc"
KEY_DIGEST = "5f52a508ecb934fe22ce2b020376e2b416fa2fa79657f88380a08090fdf8644c"
PROGRAMS = (("desktop", "um-desktop", "um-desktop"), ("rust", "um-gateway", "um-gateway-candidate"))


def git(*args):
    return subprocess.check_output(["git", "--no-optional-locks", *args], cwd=ROOT, text=True).strip()


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def check_source(expected):
    if not re.fullmatch("[a-f0-9]{40}", expected) or git("rev-parse", "HEAD") != expected:
        raise ValueError("必须提供当前检出的完整提交 SHA")
    if git("status", "--porcelain", "--untracked-files=normal"):
        raise ValueError("发布工作树不干净")
    version = tomllib.loads((ROOT / "desktop/Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    lock = tomllib.loads((ROOT / "desktop/Cargo.lock").read_text(encoding="utf-8"))
    versions = [p["version"] for p in lock["package"] if p["name"] == "um-desktop"]
    if versions != [version] or digest(ROOT / "desktop/src/updates/update.pub") != KEY_DIGEST:
        raise ValueError("桌面版本、锁文件或内置更新公钥不一致")
    return version


def build_env(target):
    env = os.environ.copy()
    # 避免将构建者用户名和检出目录写进二进制。更具体的路径排在后面。
    paths = {
        Path.home(): r"C:\build\user",
        Path(env.get("CARGO_HOME") or Path.home() / ".cargo"): r"C:\build\cargo",
        Path(env.get("RUSTUP_HOME") or Path.home() / ".rustup"): r"C:\build\rustup",
        ROOT: r"C:\build\UM2API",
        target.resolve(): r"C:\build\target",
    }
    flags = []
    for path, label in sorted(paths.items(), key=lambda item: len(str(item[0]))):
        for value in dict.fromkeys((str(path), path.as_posix())):
            flags.append(f"--remap-path-prefix={value}={label}")
    flags.extend(("-Ctarget-feature=+crt-static", "-Clink-arg=/PDBALTPATH:%_PDB%"))
    env.update(CARGO_INCREMENTAL="0", CARGO_PROFILE_RELEASE_DEBUG="0",
               CARGO_PROFILE_RELEASE_STRIP="symbols", CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags))
    return env


def compile_binaries(target, env, fetch):
    if fetch:
        for workspace, _, _ in PROGRAMS:
            # 许可归集还要解析 Linux 目标和宿主工具的依赖。
            subprocess.run(["cargo", "fetch", "--locked", "--manifest-path", f"{workspace}/Cargo.toml"],
                           cwd=ROOT, env=env, check=True)
    binaries = []
    for workspace, package, binary in PROGRAMS:
        subprocess.run([
            "cargo", "build", "--manifest-path", f"{workspace}/Cargo.toml", "--offline", "--locked",
            "--release", "-p", package, "--bin", binary, "--target", TARGET, "--target-dir", target,
        ], cwd=ROOT, env=env, check=True)
        binaries.append(target / TARGET / "release" / f"{binary}.exe")
    return binaries


def build(commit, output, target, compiler, fetch=False):
    version = check_source(commit)
    # 许可工具限制所有写入都在本次检出下。编译前报告错配，避免等到打包才失败。
    if ROOT / "tmp" not in output.resolve().parents:
        raise ValueError("必须使用当前工作树 tmp/ 内的新子目录保存成品")
    if output.is_relative_to(target) or target.is_relative_to(output):
        raise ValueError("成品目录和编译缓存需要分开")
    output.mkdir(parents=True, exist_ok=False)
    inventory = output / "notices"
    packages = output / "packages"
    env = build_env(target)
    desktop, gateway = compile_binaries(target, env, fetch)
    for command in (
        ["tools/collect_rust_notices.py", "--output", inventory],
        ["packaging/windows/build_release.py", "--desktop", desktop, "--gateway", gateway,
         "--inventory", inventory, "--compiler", compiler, "--version", version, "--output", packages],
        ["packaging/windows/verify_release.py", packages, "--version", version],
    ):
        subprocess.run([sys.executable, "-B", *command], cwd=ROOT, env=env, check=True)
    if check_source(commit) != version:
        raise ValueError("构建期间版本变化")
    result = {"commit": commit, "tree": git("rev-parse", "HEAD^{tree}"), "version": version,
              "target": TARGET, "key_sha256": KEY_DIGEST,
              "binaries": {"UM2API.exe": digest(desktop), "um-gateway.exe": digest(gateway)},
              "packages": {file.name: digest(file) for file in sorted(packages.iterdir())}}
    (output / "build.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(f"{version}  {commit}  {packages}", flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--target-dir", required=True, type=Path)
    parser.add_argument("--compiler", type=Path, default=os.getenv("UM2API_ISCC"))
    parser.add_argument("--fetch", action="store_true", help="先按锁文件下载依赖，默认只用本地缓存")
    args = parser.parse_args()
    if sys.platform != "win32" or not args.compiler or not args.compiler.is_file():
        parser.error("需要 Windows 及带简体中文语言文件的 Inno Setup 7 编译器")
    build(args.commit, args.output.resolve(), args.target_dir.resolve(), args.compiler.resolve(), args.fetch)


if __name__ == "__main__":
    main()
