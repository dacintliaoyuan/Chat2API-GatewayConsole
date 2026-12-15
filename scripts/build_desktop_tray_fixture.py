"""从 HEAD 建立独立的 Windows 托盘故障副本。只修改本轮解出的源码。"""

import argparse
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
import tempfile
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]


def fixture_sources(cargo, tray):
    binary = '[[bin]]\nname = "um-desktop"'
    ensure = "pub fn ensure(&self) -> bool {"
    if cargo.count(binary) != 1 or tray.count(ensure) != 1:
        raise ValueError("二进制声明或托盘注册检查已变化，请先核对副本改动位置")
    unavailable = """
            if std::env::var_os("LOCALAPPDATA").is_some_and(|dir|
                std::path::PathBuf::from(dir).join("fixture-no-shell").is_file()) {
                return false;
            }"""
    return (cargo.replace(binary, '[[bin]]\nname = "tray-fallback-fixture"'),
            tray.replace(ensure, ensure + unavailable))


def built_fixture(manifest, messages):
    apps = [Path(item["executable"]) for item in messages
            if item["reason"] == "compiler-artifact" and item["executable"]
            and item["target"]["kind"] == ["bin"] and item["target"]["name"] == "tray-fallback-fixture"
            and Path(item["manifest_path"]).resolve() == manifest]
    if len(apps) != 1:
        raise ValueError("未能从此次构建唯一确定托盘故障副本")
    return apps[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, default=ROOT / "tmp/desktop-178/cargo")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("需要 Windows 构建环境")
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    base = ROOT / "tmp/desktop-native"
    base.mkdir(parents=True, exist_ok=True)
    source = Path(tempfile.mkdtemp(prefix="fixture-", dir=base))
    archive = subprocess.check_output(
        ["git", "archive", "--format=zip", head, "--", "desktop", "rust", "assets/UM云端控制台.ico"],
        cwd=ROOT,
    )
    with ZipFile(BytesIO(archive)) as files:
        files.extractall(source)
    manifest, tray = source / "desktop/Cargo.toml", source / "desktop/src/tray.rs"
    patched = fixture_sources(manifest.read_text(encoding="utf-8"), tray.read_text(encoding="utf-8"))
    for path, content in zip((manifest, tray), patched, strict=True):
        path.write_text(content, encoding="utf-8", newline="\n")
    target = args.target_dir.resolve()
    build = subprocess.check_output(
        ["cargo", "build", "--locked", "-j", "2", "--manifest-path", str(manifest),
         "--bin", "tray-fallback-fixture", "--target-dir", str(target),
         "--message-format=json-render-diagnostics"], cwd=source, encoding="utf-8",
    )
    app = built_fixture(manifest, (json.loads(line) for line in build.splitlines()))
    with app.open("rb") as reader:
        digest = hashlib.file_digest(reader, "sha256").hexdigest()
    evidence = json.dumps({"head": head, "app": str(app), "sha256": digest}, ensure_ascii=False)
    (source / "build.json").write_text(evidence + "\n", encoding="utf-8")
    print(evidence)


if __name__ == "__main__":
    main()
