#!/usr/bin/env python3
"""从固定的 main 提交准备候选。构建、签名、草稿与公开预发行各自显式执行。"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from urllib import request

if __package__:
    from . import build_windows_candidate as build
    from . import check_windows_product as product
else:
    import build_windows_candidate as build
    import check_windows_product as product

verify = product.verify
ROOT = build.ROOT
REPO = verify.UPDATE_REPOSITORY
KEY = ROOT / "desktop/src/updates/update.pub"
SIG = verify.UPDATE_MANIFEST + ".sig"
JOBS = {"check", "rust", "edge-regression", "windows-runtime", "windows-desktop", "windows-release"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def check_proof(info, proof):
    for field in ("commit", "version", "packages"):
        require(info[field] == proof.get(field), f"验收记录与构建的 {field} 不同")
    require(info["target"] == build.TARGET and info["key_sha256"] == build.KEY_DIGEST, "构建平台或公钥不符")
    require(proof.get("previous") == product.PREVIOUS and proof.get("registered") is False,
            "升级来源不符或缺少本机隔离验收")
    for field in ("uninstalled", "lifecycle_unchanged", "rollback"):
        require(proof.get(field) is True, f"缺少验证结果 {field}")
    for stage in ("fresh", "installed", "portable"):
        run = proof.get(stage)
        kind = "portable" if stage == "portable" else "installed"
        require(isinstance(run, dict) and run.get("kind") == kind and run.get("passed") is True
                and run.get("rebound_port") == product.native.PORT
                and run.get("stream") == "first-token → last-token → [DONE]", f"成品未通过完整验收 {stage}")
        for name in ("UM2API.exe", "um-gateway.exe"):
            require(run.get(name) == info["binaries"][name], f"实测程序摘要不符 {stage} {name}")


def assets_at(root):
    result = {}
    for subdir, expected in (("packages", {verify.ARCHIVE, verify.SETUP, verify.CHECKSUMS}),
                             ("updates", {verify.UPDATE_MANIFEST, SIG})):
        folder = root / subdir
        require(folder.resolve() == folder and {p.name for p in folder.iterdir()} == expected,
                f"{subdir} 含额外文件、路径跳转或缺少附件")
        for name in sorted(expected):
            path = folder / name
            require(path.resolve() == path and path.is_file() and path.stat().st_nlink == 1,
                    f"附件必须为独立常规文件 {name}")
            result[name] = path
    return result


def verify_signed(root, version, public_key):
    """独立于签名工具，核对精确字节、签名域、版本与两份载荷。"""
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

    files = assets_at(root)
    key = Ed25519PublicKey.from_public_bytes(public_key.read_bytes())
    data = files[verify.UPDATE_MANIFEST].read_bytes()
    try:
        key.verify(files[SIG].read_bytes(), b"UM2API-UPDATE-V1\x00" + data)
    except InvalidSignature as exc:
        raise ValueError("候选清单签名错误") from exc
    verify.verify_update_manifest(files[verify.UPDATE_MANIFEST], root / "packages", version)
    require(files[verify.CHECKSUMS].read_bytes() == verify.checksum_text(root / "packages").encode(),
            "校验清单与成品不匹配")
    return files


def check_ci(commit, run, jobs):
    require(run.get("head_sha") == commit and run.get("head_branch") == "main" and run.get("event") == "push",
            "CI 与待发 main 提交不一致")
    require(len(jobs) == len({job["name"] for job in jobs}) and JOBS <= {job["name"] for job in jobs},
            "缺少必需的 CI 作业或作业重复")
    require(all(x.get("status") == "completed" and x.get("conclusion") == "success" for x in [run, *jobs]),
            "该 main 提交的 CI 尚未全部通过")


def gh(*args, binary=False):
    data = subprocess.check_output(["gh", *args], cwd=ROOT, timeout=240)
    return data if binary else json.loads(data)


def api(path, *args):
    return gh("api", f"repos/{REPO}/{path}", *args)


def green_main(commit):
    require(api("git/ref/heads/main")["object"]["sha"] == commit, "远端 main 已变化，请重建")
    runs = api(f"actions/workflows/check.yml/runs?event=push&branch=main&head_sha={commit}")["workflow_runs"]
    require(runs, "未找到该提交的 main CI")
    run = max(runs, key=lambda x: x["id"])
    result = api(f"actions/runs/{run['id']}/jobs?per_page=100")
    require(result["total_count"] == len(result["jobs"]), "CI 作业列表不完整")
    check_ci(commit, run, result["jobs"])
    return run["id"]


def authorize(phase, version, approval):
    require(re.fullmatch(r"\d+\.\d+\.\d+-rc\.[1-9]\d*", version), "此入口只处理 RC 预发行版")
    require(phase in ("sign", "draft", "publish") and approval == f"{phase}:v{version}",
            "本次操作需要与阶段和版本一致的显式确认")


def find_release(tag):
    releases = api("releases?per_page=100")
    matches = [item for item in releases if item["tag_name"] == tag]
    require(len(matches) == 1, "找不到唯一候选草稿或预发行版")
    return matches[0]


def check_release(release, info, assets, body, *, draft):
    tag = "v" + info["version"]
    require(release["draft"] is draft and release["prerelease"] is True and release["tag_name"] == tag
            and release["target_commitish"] == info["commit"] and release["name"] == "UM2API " + tag,
            "远端发行状态、目标提交或版本不符")
    require((release["body"] or "").replace("\r\n", "\n").rstrip() == body.replace("\r\n", "\n").rstrip(),
            "远端发行说明不一致")
    rows = release["assets"]
    require(len(rows) == len(assets) == len({row["id"] for row in rows}) == 5
            and {row["name"] for row in rows} == assets.keys(), "需要且只允许五个指定附件")
    for row in rows:
        path = assets[row["name"]]
        require(type(row["id"]) is int and row["id"] > 0 and row["state"] == "uploaded"
                and row["size"] == path.stat().st_size and row["size"] <= 512 * 1024 * 1024,
                f"附件元数据异常 {path.name}")
        if row.get("digest") is not None:
            require(row["digest"] == "sha256:" + build.digest(path), f"远端摘要不符 {path.name}")


class ReleaseRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        from urllib.parse import urlsplit
        url = urlsplit(newurl)
        require(url.scheme == "https" and url.netloc in ("github.com", "release-assets.githubusercontent.com",
                                                        "objects.githubusercontent.com"), "未知附件重定向")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def fetch_asset(row, release):
    if release["draft"]:
        return gh("api", f"repos/{REPO}/releases/assets/{row['id']}",
                  "-H", "Accept: application/octet-stream", binary=True)
    url = f"https://github.com/{REPO}/releases/download/{release['tag_name']}/{row['name']}"
    with request.build_opener(ReleaseRedirect()).open(url, timeout=120) as response:
        return response.read(row["size"] + 1)


def compare_downloads(release, assets):
    sums = {}
    for row in release["assets"]:
        name = row["name"]
        sums[name] = hashlib.sha256(fetch_asset(row, release)).hexdigest()
        require(sums[name] == build.digest(assets[name]), f"回下载字节与本地不符 {name}")
    return sums


def check_tag(tag, commit, *, required):
    tags = api(f"git/matching-refs/tags/{tag}")
    exact = [item for item in tags if item["ref"] == f"refs/tags/{tag}"]
    if not exact:
        require(not required, "公开版本未指向对应标签")
        return
    target = exact[0]["object"]
    if target["type"] == "tag":
        target = api(f"git/tags/{target['sha']}")["object"]
    require(target["type"] == "commit" and target["sha"] == commit, "标签已指向不同的提交")


def draft(info, assets, body, approval):
    authorize("draft", info["version"], approval)
    tag = "v" + info["version"]
    check_tag(tag, info["commit"], required=False)
    require(not any(row["tag_name"] == tag for row in api("releases?per_page=100")), "已存在候选，不能覆盖")
    gh("release", "create", tag, "--repo", REPO, "--target", info["commit"], "--draft", "--prerelease",
       "--title", "UM2API " + tag, "--notes", body, *map(str, assets.values()), binary=True)
    release = find_release(tag)
    check_release(release, info, assets, body, draft=True)
    return compare_downloads(release, assets)


def publish(info, assets, body, approval):
    authorize("publish", info["version"], approval)
    tag = "v" + info["version"]
    release = find_release(tag)
    check_release(release, info, assets, body, draft=True)
    compare_downloads(release, assets)
    check_tag(tag, info["commit"], required=False)
    require(find_release(tag) == release, "核验期间草稿变化，停止发布")
    result = api(f"releases/{release['id']}", "--method", "PATCH", "-F", "draft=false",
                 "-F", "prerelease=true", "-f", "make_latest=false")
    check_release(result, info, assets, body, draft=False)


def audit(info, assets, body):
    tag = "v" + info["version"]
    check_tag(tag, info["commit"], required=True)
    release = find_release(tag)
    check_release(release, info, assets, body, draft=False)
    return compare_downloads(release, assets)


def check_app(root, target, *, online=False):
    """使用桌面程序同一份 Rust 验签、版本选择与更新源实现。"""
    env = build.build_env(target)
    env["UM2API_RELEASE_PROOF"] = str(root)
    test = ("updates::runtime::tests::published_preview_reaches_application" if online
            else "signed_candidate_matches_application")
    scope = ["--lib"] if online else ["--test", "update_release"]
    run = subprocess.run([
        "cargo", "test", "--locked", "--offline", "--release", "--manifest-path", "desktop/Cargo.toml",
        "--target-dir", target, "--target", build.TARGET, *scope, "--",
        "--ignored", "--exact", test, "--test-threads=1",
    ], cwd=ROOT, env=env, capture_output=True, text=True, encoding="utf-8", errors="replace")
    require(not run.returncode and f"test {test} ... ok" in run.stdout,
            f"未通过应用验签或更新源检查 {test}\n{run.stdout[-600:]}\n{run.stderr[-600:]}")


def prepare(args):
    require(os.name == "nt" and args.previous and args.compiler and args.compiler.is_file(),
            "准备成品需要 Windows、上版成品目录和 Inno Setup")
    build.check_source(args.commit)
    env = dict(os.environ, UM2API_ISCC=str(args.compiler.resolve()))
    subprocess.run([sys.executable, "-B", "scripts/check_release_tests.py", "--require-windows"],
                   cwd=ROOT, env=env, check=True)
    build.build(args.commit, args.candidate, args.target_dir, args.compiler.resolve(), args.fetch)
    product.exercise(args.candidate, args.target_dir, args.previous.resolve(), args.compiler.resolve(), False)


def sign(root, info, notes, approval):
    authorize("sign", info["version"], approval)
    require(os.name == "nt" and "GITHUB_ACTIONS" not in os.environ, "仅允许本机当前 Windows 用户签名")
    key = Path(os.environ["LOCALAPPDATA"]) / "UM2API-Signing/update.dpapi"
    require(key.is_file() and key.resolve() == key and not key.is_relative_to(ROOT), "签名密钥位置不符")
    subprocess.run([
        sys.executable, "-B", "tools/sign_update.py", "sign", "--windows-dpapi",
        "--private-key", key, "--public-key", KEY, "--version", info["version"],
        "--artifacts-dir", root / "packages", "--output-dir", root / "updates", "--notes-file", notes,
    ], cwd=ROOT, check=True)


def execute(args):
    root = args.candidate
    require(ROOT / "tmp" in root.parents, "候选目录必须位于当前检出 tmp/ 下")
    if args.stage == "prepare":
        prepare(args)
        return
    info = read_json(root / "build.json")
    require(info["commit"] == args.commit and re.fullmatch(r"\d+\.\d+\.\d+-rc\.[1-9]\d*", info["version"]),
            "不是指定提交的 RC")
    product.verify_run(info, root / "packages")
    check_proof(info, read_json(root / "acceptance.json"))
    if args.stage in ("sign", "draft", "publish"):
        authorize(args.stage, info["version"], args.approve)
        print(f"已核实 main 的 CI {green_main(args.commit)}", flush=True)
    if args.stage == "sign":
        sign(root, info, args.notes_file, args.approve)
    files = verify_signed(root, info["version"], KEY)
    check_app(root, args.target_dir)
    if args.stage in ("verify", "sign"):
        print(f"本地候选已验签 {info['version']} {args.commit}")
        return
    body = args.body_file.read_text(encoding="utf-8-sig").strip()
    require(bool(body), "缺少发行说明")
    if args.stage == "draft":
        sums = draft(info, files, body, args.approve)
    else:
        if args.stage == "publish":
            publish(info, files, body, args.approve)
            print("已公开预发行版，开始匿名回下载与应用内更新检查", flush=True)
        sums = audit(info, files, body)
        check_app(root, args.target_dir, online=True)
    print(json.dumps(sums, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="stage", required=True)
    for stage in ("prepare", "sign", "verify", "draft", "publish", "audit"):
        sub = commands.add_parser(stage)
        sub.add_argument("--commit", required=True)
        sub.add_argument("--candidate", type=Path, required=True)
        sub.add_argument("--target-dir", type=Path, required=True)
        if stage == "prepare":
            sub.add_argument("--previous", type=Path, required=True)
            sub.add_argument("--compiler", type=Path, default=os.getenv("UM2API_ISCC"))
            sub.add_argument("--fetch", action="store_true")
        if stage in ("draft", "publish", "audit"):
            sub.add_argument("--body-file", type=Path, required=True)
        if stage in ("draft", "publish", "sign"):
            sub.add_argument("--approve", required=True, help="明确授权的 操作:v版本")
        if stage == "sign":
            sub.add_argument("--notes-file", type=Path, required=True)
    args = parser.parse_args()
    args.candidate = args.candidate.resolve()
    args.target_dir = args.target_dir.resolve()
    try:
        execute(args)
    except (ValueError, OSError, KeyError, TypeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f"候选操作失败，请保留现场核对。{exc}\n")


if __name__ == "__main__":
    main()
