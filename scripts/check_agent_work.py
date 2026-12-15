"""只读核对并行任务的模型试运行、工作树、提交范围和集成结果。"""

import argparse
import json
from pathlib import Path
import re
import subprocess


def git(root, *args):
    return subprocess.check_output(
        ["git", "--no-optional-locks", "-C", str(root), *args], encoding="utf-8"
    ).rstrip("\n")


def probe(root):
    return {
        "worktree": str(Path(git(root, "rev-parse", "--show-toplevel")).resolve()),
        "branch": git(root, "branch", "--show-current"),
        "head": git(root, "rev-parse", "HEAD"),
    }


def verify_pilot(observed, model, checkout):
    """只接受控制端从路由记录取得的 served 值，不能用子代理的自报名称。"""
    if not model.strip() or observed["requested"] != model or observed["status"] != 200:
        raise ValueError("指定模型的试运行未成功")
    if observed["served"] not in {model, model.partition("/")[2] or model}:
        raise ValueError("实际响应模型未确认或出现替代")
    tool = observed["tool"]
    if (Path(tool["worktree"]).resolve() != Path(checkout["worktree"]).resolve()
            or tool["branch"] != checkout["branch"] or tool["head"] != checkout["head"]):
        raise ValueError("试运行的只读命令与当前工作树、分支或提交不符")


def scoped_path(path):
    if not isinstance(path, str):
        raise ValueError("路径必须是字符串")
    value = path.removesuffix("/")
    if (not value or any(c in value for c in "\\*?[]:") or
            any(part.casefold() in {"", ".", "..", ".git"} for part in value.split("/"))):
        raise ValueError(f"范围需为仓库内的文件或目录，收到 {path!r}")
    return value + "/"


def check_plan(plan):
    if not isinstance(plan["reserved"], list) or not isinstance(plan["tasks"], list):
        raise ValueError("保留路径和任务需要使用列表")
    if not plan["lead"].strip() or not plan["integration"].strip() or not plan["tasks"]:
        raise ValueError("缺少总控、集成分支或任务")
    tickets = set()
    branches = {plan["integration"].casefold()}
    roots = set()
    scopes = [(scoped_path(path).casefold(), plan["lead"]) for path in plan["reserved"]]
    for task in plan["tasks"]:
        ticket = task["ticket"]
        branch = task["branch"].casefold()
        root = Path(task["worktree"]).resolve()
        if not isinstance(task["paths"], list) or not task["paths"]:
            raise ValueError("每张票需要非空路径列表")
        if not ticket or not task["owner"].strip() or not branch or not task["worktree"]:
            raise ValueError("请补全票号、负责人、分支、目录及文件范围")
        if ticket in tickets or branch in branches or root in roots:
            raise ValueError(f"{ticket} 复用了票号、分支或工作树")
        for path in task["paths"]:
            scope = scoped_path(path).casefold()
            for other, owner in scopes:
                if scope.startswith(other) or other.startswith(scope):
                    raise ValueError(f"{ticket} 范围 {path} 与 {owner} 重叠")
            scopes.append((scope, ticket))
        tickets.add(ticket)
        branches.add(branch)
        roots.add(root)


def require_ancestor(root, commit, ref):
    result = subprocess.run(["git", "-C", str(root), "merge-base", "--is-ancestor", commit, ref])
    if result.returncode == 1:
        raise ValueError(f"{commit} 尚未包含在 {ref}")
    result.check_returncode()


def checkout_for(task):
    root = Path(task["worktree"]).resolve()
    actual = probe(root)
    if Path(actual["worktree"]) != root or actual["branch"] != task["branch"]:
        raise ValueError(f"{task['ticket']} 工作树或分支不符")
    if git(root, "status", "--porcelain", "--untracked-files=normal"):
        raise ValueError(f"{task['ticket']} 工作树不干净")
    base = task["base"]
    if not re.fullmatch(r"[a-f0-9]{40}(?:[a-f0-9]{24})?", base):
        raise ValueError("需提供完整的起点提交")
    return actual


def verify_delivery(task, integration, sha, landed=False):
    actual = checkout_for(task)
    root = actual["worktree"]
    if actual["head"] != sha or sha == task["base"]:
        raise ValueError(f"{task['ticket']} 报告的提交不是票枝新提交或分支已变化")
    target = f"refs/heads/{integration}"
    require_ancestor(root, task["base"], sha)
    require_ancestor(root, task["base"], target)
    require_ancestor(root, sha, f"refs/heads/{task['branch']}")
    if landed:
        require_ancestor(root, sha, target)
    # 关闭重命名合并，防止只核对新路径而漏掉从其他范围删除的文件。
    files = git(root, "diff", "--no-renames", "--name-only", "-z", task["base"], sha, "--")
    changed = [name for name in files.split("\0") if name]
    if not changed:
        raise ValueError(f"{task['ticket']} 没有文件变更")
    allowed = tuple(scoped_path(p) for p in task["paths"])
    outside = [name for name in changed if not (name + "/").startswith(allowed)]
    if outside:
        raise ValueError(f"{task['ticket']} 改动越界 {outside}")
    return {**actual, "owner": task["owner"], "ticket": task["ticket"], "files": changed,
            "integration": integration, "landed_checked": landed}


def preflight(plan):
    check_plan(plan)
    first = plan["tasks"][0]
    pilot = plan["pilot"]
    verify_pilot(pilot, plan["model"], probe(first["worktree"]))
    common = None
    for task in plan["tasks"]:
        actual = checkout_for(task)
        if actual["head"] != task["base"]:
            raise ValueError(f"{task['ticket']} 起点已变化，重新核对")
        root = actual["worktree"]
        directory = git(root, "rev-parse", "--path-format=absolute", "--git-common-dir")
        if common and directory != common:
            raise ValueError("工作树属于不同仓库")
        common = directory
        require_ancestor(root, task["base"], f"refs/heads/{plan['integration']}")
    return {"lead": plan["lead"], "integration": plan["integration"],
            "served": pilot["served"], "tool": pilot["tool"], "tasks": plan["tasks"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="stage", required=True)
    commands.add_parser("probe").add_argument("--worktree", required=True, type=Path)
    for stage in ("preflight", "delivery", "landed"):
        command = commands.add_parser(stage)
        command.add_argument("--plan", type=Path, required=True)
        if stage != "preflight":
            command.add_argument("--ticket", required=True)
            command.add_argument("--sha", required=True)
    args = parser.parse_args()
    try:
        if args.stage == "probe":
            result = probe(args.worktree)
        else:
            plan = json.loads(args.plan.read_text(encoding="utf-8-sig"))
            if args.stage == "preflight":
                result = preflight(plan)
            else:
                check_plan(plan)
                first = plan["tasks"][0]
                verify_pilot(plan["pilot"], plan["model"], {
                    "worktree": first["worktree"], "branch": first["branch"], "head": first["base"],
                })
                tasks = {t["ticket"]: t for t in plan["tasks"]}
                result = verify_delivery(tasks[args.ticket], plan["integration"], args.sha,
                                         landed=args.stage == "landed")
    except (OSError, ValueError, KeyError, AttributeError, TypeError, subprocess.CalledProcessError) as error:
        parser.error(f"核对失败 {error}")
    print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
