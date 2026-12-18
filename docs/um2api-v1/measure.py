"""按指定 Git 提交统计 UM2API 有效代码行。用法及边界见 baseline.md。"""

import csv
import re
import subprocess
import sys
import tarfile
from collections import Counter
from pathlib import Path

from pygments import lex
from pygments.lexers import get_lexer_by_name
from pygments.token import Comment, String

LANGUAGES = {
    "rs": "rust",
    "py": "python",
    "ts": "typescript",
    "js": "javascript",
    "mjs": "javascript",
    "css": "css",
    "html": "html",
    "ps1": "powershell",
    "sh": "bash",
    "bat": "batch",
    "vbs": "vbscript",
}
TEST_PREFIXES = (
    "tests/",
    "rust/crates/test-harness/",
    "web/scripts/check",
    "web/scripts/console-gate/",
    "web/scripts/backend-contract/",
    "scripts/check",
    "scripts/colab/",
    "scripts/desktop_tray",
    "scripts/build_desktop_tray",
    "web/scripts/ensure-",
    "web/scripts/serve-",
    "web/scripts/compare-",
    "web/Open-Prototype",
    "tools/cloud-backend-",
)


def group(path):
    if path.startswith((".", "docs/", "prototype/", "rust/prototypes/")):
        return None
    if path in {"web/src/fonts.css", "web/public/icons/cloud/brand.css", "web/src/cloud/brand.ts"}:
        return None
    if path.startswith(TEST_PREFIXES) or "/tests/" in path or ".Tests." in path:
        return "test"
    if path in {"web/src/console/backend/fixture.ts", "web/src/local/um-ui/preview.ts"}:
        return "test"
    if path.startswith("rust/crates/"):
        return "rust"
    if path.startswith("desktop/src/"):
        return "desktop"
    if path.startswith("web/src/") or path in {"web/index.html", "web/public/sw.js"}:
        return "web"
    return "ops"


def inline_test_lines(mask):
    """仅处理本基线用到的独立 cfg(test) 项，忽略字符串和注释中的括号。"""
    result = set()
    for hit in re.finditer(r"#\[cfg\(test\)\]", mask):
        depth = 0
        for end in range(hit.end(), len(mask)):
            char = mask[end]
            depth += (char == "{") - (char == "}")
            if char in "};" and depth == 0:
                result.update(range(mask.count("\n", 0, hit.start()), mask.count("\n", 0, end) + 1))
                break
        else:
            raise ValueError("未找到 cfg(test) 项的结尾，请核查统计口径")
    return result


def count(source, ext, category):
    code, mask = [], []
    for kind, token in lex(source, get_lexer_by_name(LANGUAGES[ext])):
        blank = re.sub(r"[^\n]", " ", token)
        comment = kind in Comment and kind not in Comment.Preproc
        code.append(blank if comment and kind not in Comment.Hashbang else token)
        mask.append(blank if comment or kind in String else token)
    valid = {i for i, line in enumerate("".join(code).split("\n")) if line.strip()}
    tests = inline_test_lines("".join(mask)) if ext == "rs" and category != "test" else set()
    return len(valid - tests), len(valid & tests)


def measure(revision):
    sha = subprocess.check_output(
        ["git", "rev-parse", "--verify", "--end-of-options", revision + "^{commit}"], text=True
    ).strip()
    rows = []
    with subprocess.Popen(["git", "archive", "--format=tar", sha], stdout=subprocess.PIPE) as proc:
        with tarfile.open(fileobj=proc.stdout, mode="r|") as archive:
            for member in archive:
                path = member.name
                ext = path.rsplit(".", 1)[-1]
                category = group(path)
                if not member.isfile() or ext not in LANGUAGES or not category:
                    continue
                source = archive.extractfile(member).read().decode("utf-8-sig")
                rows.append((path, category, *count(source, ext, category)))
        # 消费 tar 末尾的填充，避免管道提前关闭。
        while proc.stdout.read(65536):
            pass
        if proc.wait():
            raise RuntimeError("无法完整读取 Git 归档")
    return sha, rows


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("用法：python -X utf8 docs/um2api-v1/measure.py <commit>")
    commit, rows = measure(sys.argv[1])
    dest = Path("tmp/um2api-phase1") / f"loc-{commit}.csv"
    dest.parent.mkdir(parents=True, exist_ok=True)
    with dest.open("w", newline="", encoding="utf-8") as output:
        writer = csv.writer(output)
        writer.writerow(["path", "group", "effective", "inline_test"])
        writer.writerows(rows)
    totals = Counter()
    for _, category, lines, inline in rows:
        totals[category] += lines
        totals["inline"] += inline
    print(commit, len(rows), dict(totals))
    print("生产及运维", sum(totals[k] for k in ("desktop", "rust", "web", "ops")))
    print("测试与辅助", totals["test"] + totals["inline"])
