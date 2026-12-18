"""核对交付和集成状态，按需汇总本地测试并保存进度。"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


GIT_LOCATION_ENV = (
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
)


def git_env(**extra):
    env = {key: value for key, value in os.environ.items() if key not in GIT_LOCATION_ENV}
    env.update(extra)
    return env


def git(root, *args):
    return subprocess.check_output(
        ["git", "--no-optional-locks", "-C", str(root), *args], encoding="utf-8",
        env=git_env(),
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
    result = subprocess.run(
        ["git", "-C", str(root), "merge-base", "--is-ancestor", commit, ref],
        env=git_env(),
    )
    if result.returncode == 1:
        raise ValueError(f"{commit} 尚未包含在 {ref}")
    result.check_returncode()


def is_ancestor(root, commit, ref):
    result = subprocess.run(
        ["git", "-C", str(root), "merge-base", "--is-ancestor", commit, ref],
        env=git_env(),
    )
    if result.returncode == 1:
        return False
    result.check_returncode()
    return True


def commit_parents(root, commit):
    fields = git(root, "rev-list", "--parents", "-n", "1", commit).split()
    if not fields or fields[0] != commit:
        raise ValueError(f"无法读取提交 {commit} 的父提交")
    return fields[1:]


def first_parent_chain(root, base, tip):
    chain = git(root, "rev-list", "--first-parent", "--reverse", tip).splitlines()
    if base not in chain:
        raise ValueError(f"{base} 不在票枝第一父链上")
    return chain[chain.index(base) + 1:]


def changed_files(root, old, new):
    files = git(root, "diff", "--no-renames", "--name-only", "-z", old, new, "--")
    return [name for name in files.split("\0") if name]


def require_scope(task, changed, prefix=""):
    allowed = tuple(scoped_path(p) for p in task["paths"])
    outside = [name for name in changed if not (name + "/").startswith(allowed)]
    if outside:
        where = f"{prefix} " if prefix else ""
        raise ValueError(f"{task['ticket']} {where}改动越界 {outside}")


def git_bytes(root, *args):
    return subprocess.check_output(
        ["git", "--no-optional-locks", "-C", str(root), *args], env=git_env()
    )


def patch_id(root, patch):
    result = subprocess.run(
        ["git", "--no-optional-locks", "-C", str(root), "patch-id", "--stable"],
        input=patch, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True,
        env=git_env(),
    )
    fields = result.stdout.decode("ascii", "replace").split()
    return fields[0] if fields else ""


def diff_preserved(root, old_base, old_tip, new_base, new_tip):
    def raw_diff(left, right, *extra):
        return git_bytes(root, "diff", *extra, "--no-renames", "--full-index",
                         left, right, "--")

    if raw_diff(old_base, old_tip, "--binary") == raw_diff(new_base, new_tip, "--binary"):
        return True
    old_patch = raw_diff(old_base, old_tip, "-U0", "--binary")
    new_patch = raw_diff(new_base, new_tip, "-U0", "--binary")
    old_id = patch_id(root, old_patch)
    if not old_id or old_id != patch_id(root, new_patch):
        return False
    old_summary = git(root, "diff", "--no-renames", "--summary", old_base, old_tip, "--")
    new_summary = git(root, "diff", "--no-renames", "--summary", new_base, new_tip, "--")
    if old_summary != new_summary:
        return False
    old_counts = git(root, "diff", "--no-renames", "--numstat", old_base, old_tip, "--")
    new_counts = git(root, "diff", "--no-renames", "--numstat", new_base, new_tip, "--")
    return old_counts == new_counts


def merge_tree(root, left, right):
    objects = git(root, "rev-parse", "--path-format=absolute", "--git-path", "objects")
    with tempfile.TemporaryDirectory(prefix="um2api-merge-tree-") as temporary:
        result = subprocess.run(
            ["git", "--no-optional-locks", "-C", str(root), "merge-tree", "--write-tree",
             left, right],
            capture_output=True, encoding="utf-8",
            env=git_env(GIT_OBJECT_DIRECTORY=temporary,
                         GIT_ALTERNATE_OBJECT_DIRECTORIES=objects),
        )
    if result.returncode != 0:
        raise ValueError("同步合并存在冲突或无法验证无冲突合并")
    lines = result.stdout.splitlines()
    tree = lines[0].strip() if lines else ""
    if not re.fullmatch(r"[a-f0-9]{40}(?:[a-f0-9]{24})?", tree):
        raise ValueError("无法读取无冲突合并的树哈希")
    return tree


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
    integration_main = set(git(root, "rev-list", "--first-parent", target).splitlines())
    baseline = task["base"]
    tip = baseline
    ticket_files = []
    synced = False
    for commit in first_parent_chain(root, task["base"], sha):
        parents = commit_parents(root, commit)
        if len(parents) == 1:
            if parents[0] != tip:
                raise ValueError(f"{task['ticket']} 票枝第一父链不连续")
            step_files = changed_files(root, tip, commit)
            require_scope(task, step_files)
            tip = commit
            continue
        if len(parents) != 2:
            raise ValueError(f"{task['ticket']} 票枝包含无法核实的多父合并 {commit}")
        if parents[0] != tip:
            raise ValueError(f"{task['ticket']} 同步合并父提交顺序错误")
        sync = parents[1]
        if is_ancestor(root, sync, tip):
            raise ValueError(f"{task['ticket']} 同步来源已包含在票枝中")
        require_ancestor(root, baseline, sync)
        if git(root, "merge-base", tip, sync) != baseline:
            raise ValueError(f"{task['ticket']} 同步来源与上次基线不一致")
        if merge_tree(root, tip, sync) != git(root, "rev-parse", f"{commit}^{{tree}}"):
            raise ValueError(f"{task['ticket']} 同步合并结果与无冲突合并树不符")
        before = changed_files(root, baseline, tip)
        after = changed_files(root, sync, commit)
        if not before:
            raise ValueError(f"{task['ticket']} 同步前没有可核实的文件贡献")
        require_scope(task, before, "同步前")
        require_scope(task, after, "同步后")
        if set(before) != set(after) or not diff_preserved(root, baseline, tip, sync, commit):
            raise ValueError(f"{task['ticket']} 同步后的净增量与原票差异不一致")
        if sync not in integration_main:
            if commit in integration_main or sha in integration_main:
                raise ValueError(
                    f"{task['ticket']} 集成分支以快进方式合入了票枝，缺少 --no-ff 合并提交，无法证明第一父历史"
                )
            if tip in integration_main:
                raise ValueError(f"{task['ticket']} 同步合并父提交顺序颠倒")
            raise ValueError(f"{task['ticket']} 同步合并第二父不是集成分支第一父历史快照")
        ticket_files.extend(before)
        baseline = sync
        tip = commit
        synced = True
    final_files = changed_files(root, baseline, sha)
    require_scope(task, final_files, "同步后" if synced else "")
    if not final_files:
        raise ValueError(f"{task['ticket']} 没有文件变更")
    if synced:
        ticket_files.extend(final_files)
        files = sorted(set(ticket_files))
    else:
        files = final_files
    return {**actual, "owner": task["owner"], "ticket": task["ticket"], "files": files,
            "integration": integration, "landed_checked": landed}


def assignment(plan, checkout):
    if plan.get("execution", "parallel") == "single":
        if "pilot" in plan or "model" in plan or any(
                task["owner"] != plan["lead"] for task in plan["tasks"]):
            raise ValueError("单人任务只能由负责人执行，不应填写模型试运行")
        return {"execution": "single"}
    if plan.get("execution", "parallel") != "parallel":
        raise ValueError("无效的执行方式")
    verify_pilot(plan["pilot"], plan["model"], checkout)
    return {"served": plan["pilot"]["served"], "tool": plan["pilot"]["tool"]}


def checked_tasks(plan):
    check_plan(plan)
    first = plan["tasks"][0]
    assignment(plan, {"worktree": first["worktree"], "branch": first["branch"], "head": first["base"]})
    return plan["tasks"]


def operation_in_progress(path):
    directory = Path(git(path, "rev-parse", "--absolute-git-dir"))
    return any((directory / marker).exists() for marker in (
        "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-apply", "rebase-merge",
        "BISECT_START", "sequencer", "index.lock",
    ))


def worktree_status(root, plan):
    tasks = {Path(task["worktree"]).resolve(): task for task in checked_tasks(plan)} if plan is not None else {}
    records = git(root, "worktree", "list", "--porcelain", "-z").split("\0\0")
    for index, record in enumerate(records):
        if not record:
            continue
        info = {key: value for key, _, value in (line.partition(" ") for line in record.split("\0"))}
        path = Path(info["worktree"]).resolve()
        branch = info.get("branch", "").removeprefix("refs/heads/")
        row = dict(worktree=str(path), branch=branch, head=info.get("HEAD"), current=path == root,
                   locked="locked" in info, dirty=None, ignored=None, delivery="unplanned", cleanup=False)
        task = tasks.pop(path, None)
        if task:
            row["ticket"] = task["ticket"]
        if "prunable" in info or "bare" in info or not path.is_dir():
            row["delivery"] = "unavailable"
            yield row
            continue
        try:
            # 忽略文件也可能是未归档证据。对计划外工作树只查普通状态。
            flags = ("--ignored=matching",) if task else ()
            states = git(path, "status", "--porcelain", "--untracked-files=normal", *flags).splitlines()
            row["dirty"] = any(not state.startswith("!! ") for state in states)
            if task:
                row["ignored"] = any(state.startswith("!! ") for state in states)
                target = plan["integration"]
                if task["branch"] != branch or not row["head"]:
                    raise ValueError("不同的分支或未产生提交")
                if row["dirty"]:
                    row["delivery"] = "dirty"
                elif row["head"] == task["base"]:
                    row["delivery"] = "pending"
                else:
                    landed = is_ancestor(root, row["head"], f"refs/heads/{target}")
                    verified = verify_delivery(task, target, row["head"], landed=landed)
                    row["files"] = len(verified["files"])
                    row["busy"] = operation_in_progress(path)
                    row["delivery"] = "landed" if landed else "ready"
                    row["cleanup"] = (landed and index > 0 and not row["current"] and not row["locked"]
                                      and not row["ignored"] and not row["busy"]
                                      and branch not in ("main", "master", target))
        except ValueError:
            row["delivery"] = "invalid"
        except (OSError, subprocess.CalledProcessError):
            row["delivery"] = "unavailable"
        yield row
    for task in tasks.values():
        yield dict(worktree=task["worktree"], branch=task["branch"], ticket=task["ticket"],
                   head=None, delivery="missing", cleanup=False)


def summary(args):
    if __package__:
        from . import agent_report
    else:
        import agent_report
    root = Path(git(Path.cwd(), "rev-parse", "--show-toplevel")).resolve()
    plan = json.loads(args.plan.read_text(encoding="utf-8-sig")) if args.plan else None
    rows = list(worktree_status(root, plan))
    report = {"worktrees": rows, "logs": [agent_report.log_summary(path) for path in args.log]}
    if args.save is not None:
        if not git(root, "check-ignore", "--", "tmp/agent-work/report.json"):
            raise ValueError("进度目录未被 Git 忽略")
        agent_report.save(root, args.save, report)
    return report


def preflight(plan):
    check_plan(plan)
    first = plan["tasks"][0]
    evidence = assignment(plan, probe(first["worktree"]))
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
            **evidence, "tasks": plan["tasks"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="stage", required=True)
    commands.add_parser("probe").add_argument("--worktree", required=True, type=Path)
    report = commands.add_parser("summary", help="只核对状态，不清理工作树")
    report.add_argument("--plan", type=Path)
    report.add_argument("--log", action="append", type=Path, default=[])
    report.add_argument("--save", metavar="NAME", help="在 tmp/agent-work/ 下创建新的进度记录")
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
        elif args.stage == "summary":
            result = summary(args)
        else:
            plan = json.loads(args.plan.read_text(encoding="utf-8-sig"))
            if args.stage == "preflight":
                result = preflight(plan)
            else:
                tasks = {t["ticket"]: t for t in checked_tasks(plan)}
                result = verify_delivery(tasks[args.ticket], plan["integration"], args.sha,
                                         landed=args.stage == "landed")
    except (OSError, ValueError, KeyError, AttributeError, TypeError, subprocess.CalledProcessError) as error:
        parser.error(f"核对失败 {error}")
    print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
