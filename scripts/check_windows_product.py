#!/usr/bin/env python3
"""串行验收已构建的两个 Windows 成品。默认仅使用隔离安装器和本地上版。"""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
from zipfile import ZipFile

if __package__:
    from . import build_windows_candidate as build
    from . import check_desktop_native as native
else:
    import build_windows_candidate as build
    import check_desktop_native as native

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "packaging/windows"))
import verify_release as verify  # noqa: E402
from verify_release import ARCHIVE, SETUP, PAYLOAD  # noqa: E402

PREVIOUS = "1.0.0-rc.1"
PREVIOUS_FILES = {
    SETUP: "04f4a44eea6e037b2bf9d67c3ba9c2f6c6ca75f8584c859b45408a0d096538e4",
    ARCHIVE: "caae0c2e4411047942ee933a73d84781098d00610a0da62596ed3fc00ac93f6b",
}
SILENT = ["/SP-", "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]


def require_disposable_runner(env):
    if not (env.get("GITHUB_ACTIONS") == "true" and env.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and env.get("RUNNER_OS") == "Windows"):
        raise ValueError("仅可在 GitHub 托管的临时 Windows Runner 上注册安装程序")
    import winreg
    key = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{049CAC46-17DB-44B8-B241-1BDD26BFFDD6}_is1"
    for hive in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
        for view in (winreg.KEY_WOW64_32KEY, winreg.KEY_WOW64_64KEY):
            try:
                with winreg.OpenKey(hive, key, 0, winreg.KEY_READ | view):
                    raise RuntimeError("Runner 已存在 UM2API 安装记录")
            except FileNotFoundError:
                pass


def verify_previous(folder):
    for name, expected in PREVIOUS_FILES.items():
        if build.digest(folder / name) != expected:
            raise ValueError(f"上版 {name} 摘要与记录不符")
    verify.verify_portable(folder / ARCHIVE, PREVIOUS)


def download_previous(folder):
    folder.mkdir()
    for name in PREVIOUS_FILES:
        url = f"https://github.com/dacintliaoyuan/UM2API/releases/download/v{PREVIOUS}/{name}"
        with urllib.request.urlopen(url, timeout=90) as response, (folder / name).open("xb") as out:
            shutil.copyfileobj(response, out)


def extract_payload(archive, target):
    hashes = {}
    with ZipFile(archive) as package:
        for name in PAYLOAD:
            dst = target / name
            with package.open(f"UM2API/{name}") as source, dst.open("xb") as output:
                shutil.copyfileobj(source, output)
            hashes[name] = build.digest(dst)
    return hashes


def snapshot(root):
    return {path.relative_to(root).as_posix(): build.digest(path)
            for path in root.rglob("*") if path.is_file()}


def local_setup(folder, archive, compiler, version):
    # 本机复用完全相同的载荷，但禁用卸载注册、快捷方式和启动项写入。
    payload = folder / "payload"
    payload.mkdir(parents=True)
    extract_payload(archive, payload)
    script = folder / "UM2API.iss"
    shutil.copyfile(ROOT / "packaging/windows/UM2API.iss", script)
    subprocess.run([compiler, "/Q", "/DIsolatedVerification=1", f"/DReleaseVersion={version.text}",
                    f"/DVersionInfoVersion={version.windows_version}", f"/O{folder}", script],
                   check=True, timeout=240, cwd=folder)
    return folder / SETUP


def install(setup, target, log, *, rejected=False):
    cmd = [setup, *SILENT, "/NOICONS", "/TASKS=", f"/DIR={target}", f"/LOG={log}"]
    result = subprocess.run(cmd, cwd=log.parent, timeout=150)
    if result.returncode != (7 if rejected else 0):
        raise RuntimeError(f"{log.stem} 安装器退出码 {result.returncode}")


def run_update_test(target, previous, new):
    env = build.build_env(target)
    env.update(UM2API_TEST_PREVIOUS_ZIP=str(previous), UM2API_TEST_CURRENT_ZIP=str(new))
    # 使用产品的解压和替换模块，回滚和提交分别与 ZIP 中的每个文件比对。
    result = subprocess.run([
        "cargo", "test", "--offline", "--locked", "--release", "--manifest-path", "desktop/Cargo.toml",
        "--target-dir", target, "--target", build.TARGET, "--test", "package_updates",
        "--", "--ignored", "--test-threads=1",
    ], cwd=ROOT, env=env, text=True, capture_output=True, encoding="utf-8", errors="replace")
    print(result.stderr[-4000:], result.stdout[-3000:], sep="\n", flush=True)
    if result.returncode or "test recover_then_upgrade_the_real_portable_package ... ok" not in result.stdout:
        raise RuntimeError("未通过真实便携包的回滚和再升级检查")


def run_dir():
    base = ROOT / "tmp/desktop-native"
    base.mkdir(parents=True, exist_ok=True)
    return Path(tempfile.mkdtemp(prefix="run-", dir=base)).resolve()


def check_executables(run, expected):
    if {name: build.digest(run / name) for name in PAYLOAD} != expected:
        raise RuntimeError("安装后的文件未逐一匹配已验收的 ZIP 载荷")


def run_app(run, prepared, expected):
    check_executables(run, expected)
    native.check(run / "UM2API.exe", run / "um-gateway.exe", run, False, package=True, prepared=prepared)
    report = json.loads((run / "evidence.json").read_text(encoding="utf-8"))
    for name in ("UM2API.exe", "um-gateway.exe"):
        if report[name] != expected[name]:
            raise RuntimeError(f"实机验收的 {name} 与载荷不符")
    check_executables(run, expected)
    return report


def uninstall(run, evidence, *, log_name="uninstall.log"):
    before = snapshot(run)
    remove = set(PAYLOAD) | {"unins000.exe", "unins000.dat"}
    kept = {name: sha for name, sha in before.items() if name not in remove}
    if not remove.issubset(before) or "用户文件.txt" not in kept:
        raise RuntimeError("缺少卸载所需文件或用户数据")
    subprocess.run([run / "unins000.exe", *SILENT, f"/LOG={evidence / log_name}"],
                   timeout=150, check=True, cwd=evidence)
    # Inno 的临时卸载进程会在启动器退出后清理自身，等待这次异步交接。
    deadline = time.monotonic() + 20
    while snapshot(run) != kept:
        if time.monotonic() >= deadline:
            raise RuntimeError("卸载残留程序文件或改变了用户数据")
        time.sleep(0.2)


def fresh_install(setup, evidence, expected):
    folder = run_dir()
    print(f"全新安装当前版 {folder}", flush=True)
    install(setup, folder, evidence / "fresh-current.log")
    (folder / "用户文件.txt").write_bytes(b"preserve")
    result = run_app(folder, native.prepare(folder, os.environ), expected)
    if (folder / "data").exists() or (folder / "用户文件.txt").read_bytes() != b"preserve":
        raise RuntimeError("首次运行污染了安装目录或改动了用户文件")
    uninstall(folder, evidence, log_name="uninstall-current.log")
    return result


def verify_run(metadata, packages):
    if build.check_source(metadata["commit"]) != metadata["version"]:
        raise ValueError("验收版本与源码不符")
    if metadata["tree"] != build.git("rev-parse", "HEAD^{tree}"):
        raise ValueError("候选源码树不符")
    version = verify.verify_output(packages, metadata["version"])
    if metadata["packages"] != {p.name: build.digest(p) for p in packages.iterdir()}:
        raise ValueError("构建后成品摘要变化")
    return version


def exercise(candidate, target, previous, compiler, registered):
    packages = candidate / "packages"
    info = json.loads((candidate / "build.json").read_text(encoding="utf-8"))
    version = verify_run(info, packages)
    if registered:
        require_disposable_runner(os.environ)
    evidence = run_dir()
    print(f"隔离验收目录 {evidence}", flush=True)
    if not previous:
        previous = evidence / "previous"
        download_previous(previous)
    verify_previous(previous)
    run_update_test(target, previous / ARCHIVE, packages / ARCHIVE)
    native.probe("Preflight", evidence)
    installed = run_dir()
    portable = run_dir()
    print(f"安装版 {installed}\n便携版 {portable}", flush=True)
    expected = extract_payload(packages / ARCHIVE, portable)
    if info["binaries"] != {k: expected[k] for k in ("UM2API.exe", "um-gateway.exe")}:
        raise ValueError("候选 ZIP 内的程序和构建记录不一致")
    (portable / "portable.flag").write_bytes(b"")
    setups = []
    for folder, release in ((previous, verify.parse_release_version(PREVIOUS)), (packages, version)):
        setups.append(folder / SETUP if registered else local_setup(
            evidence / release.text, folder / ARCHIVE, compiler, release))
    old, new = setups
    # 先检查两个禁止目标，任何写入或错误退出码都要保留现场。
    occupied = evidence / "用户目录"
    occupied.mkdir()
    (occupied / "保留.txt").write_text("fixture", encoding="utf-8")
    for mode, folder in (("occupied", occupied), ("portable", portable)):
        before = snapshot(folder)
        install(new, folder, evidence / f"reject-{mode}.log", rejected=True)
        if snapshot(folder) != before:
            raise RuntimeError("被拒绝的安装改变了目标目录")
    fresh_result = fresh_install(new, evidence, expected)
    if registered:
        require_disposable_runner(os.environ)
    install(old, installed, evidence / "fresh.log")
    old_payload = evidence / "verified-old"
    old_payload.mkdir()
    check_executables(installed, extract_payload(previous / ARCHIVE, old_payload))
    installed_env = native.prepare(installed, os.environ)
    portable_env = native.prepare(portable, os.environ, portable=True)
    user = installed / "Local/UM2API"
    for directory in (installed, user, portable, portable / "data"):
        (directory / "用户文件.txt").write_bytes(b"preserve")
    original = snapshot(user)
    install(new, installed, evidence / "upgrade.log")
    if (installed / "portable.flag").exists() or snapshot(user) != original:
        raise RuntimeError("覆盖升级后数据目录发生变化")
    print(f"{PREVIOUS} → {version.text} 覆盖完成，启动安装版", flush=True)
    installed_result = run_app(installed, installed_env, expected)
    print("安装版运行和退出通过，启动便携版", flush=True)
    portable_result = run_app(portable, portable_env, expected)
    if (portable / "Local/UM2API").exists() or (installed / "data").exists():
        raise RuntimeError("安装版与便携版写入了错误的数据目录")
    for directory in (installed, user, portable, portable / "data"):
        if (directory / "用户文件.txt").read_bytes() != b"preserve":
            raise RuntimeError("用户文件未保留")
    uninstall(installed, evidence)
    if registered:
        require_disposable_runner(os.environ)
    native.probe("Finished", evidence)
    native.verify_port_free(native.PORT)
    before, after = [json.loads((evidence / f"{stage}.json").read_text(encoding="utf-8"))
                     for stage in ("Preflight", "Finished")]
    native.verify_lifecycle(before, after)
    verify_run(info, packages)
    result = {"commit": info["commit"], "version": version.text, "previous": PREVIOUS,
              "packages": info["packages"], "registered": registered,
              "fresh": fresh_result, "installed": installed_result, "portable": portable_result,
              "rollback": True, "uninstalled": True, "lifecycle_unchanged": True}
    with (candidate / "acceptance.json").open("x", encoding="utf-8") as out:
        json.dump(result, out, ensure_ascii=False, indent=2)
    print("安装、拒绝错误目录、升级、回滚、运行、退出、卸载和数据保留通过", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--previous", type=Path, help="存放上版安装器和便携包的目录")
    parser.add_argument("--compiler", type=Path, default=os.getenv("UM2API_ISCC"))
    parser.add_argument("--registered-runner", action="store_true",
                        help="仅在 GitHub 托管的临时 Windows Runner 上测试原始安装器")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("成品验收需要 Windows")
    if not args.registered_runner and not (args.previous and args.compiler and args.compiler.is_file()):
        parser.error("本机需要 --previous 和 --compiler 或 UM2API_ISCC")
    if (args.candidate / "acceptance.json").exists():
        parser.error("该目录已完成验收，不覆盖原记录")
    exercise(args.candidate.resolve(), args.target_dir.resolve(),
             args.previous.resolve() if args.previous else None,
             args.compiler.resolve() if args.compiler else None, args.registered_runner)


if __name__ == "__main__":
    main()
