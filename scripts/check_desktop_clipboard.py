"""限定桌面端的原生剪贴板访问入口。扫描测试夹具时不启动程序。"""

from pathlib import Path
import re
import sys

DESKTOP = Path(__file__).resolve().parents[1] / "desktop"
ENTRY = Path("src/clipboard.rs")
# Preserve line numbers when skipping Rust comments, character and string literals.
NON_CODE = re.compile(
    r"""//[^\n]*|/\*.*?\*/|(?:b|c)?r(?P<hash>\#*)".*?"(?P=hash)"""
    r"""|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\\n])'""",
    re.DOTALL,
)
PUBLIC_NATIVE = re.compile(r"\bpub(?:\s*\([^)]*\))?\s+(?:unsafe\s+)?fn\s+write_text\b")
ACCESS = re.compile(
    r"\b(?:(?:Open|Close|Empty|Get|Set|OleGet|OleSet|OleFlush)Clipboard(?:Data)?"
    r"|write_to_clipboard|write_to_primary)\b"
)


def main(desktop: Path) -> int:
    if not (desktop / ENTRY).is_file():
        print(f"找不到 {desktop / ENTRY}", file=sys.stderr)
        return 1
    issues = []
    sources = list(desktop.glob("*.rs"))
    for folder in ("src", "tests", "examples", "benches"):
        sources.extend((desktop / folder).rglob("*.rs"))
    for path in sorted(sources):
        rel = path.relative_to(desktop)
        text = path.read_text(encoding="utf-8")
        source = NON_CODE.sub(lambda m: " " + "\n" * m.group().count("\n"), text)
        rule = PUBLIC_NATIVE if rel == ENTRY else ACCESS
        for match in rule.finditer(source):
            line = source.count("\n", 0, match.start()) + 1
            issues.append(f"{rel.as_posix()}:{line} 请封装 {match.group()}")
    if issues:
        print("\n".join(issues), file=sys.stderr)
        print("桌面复制统一通过 clipboard::write_in_app，窗口测试使用内存剪贴板。", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]) if len(sys.argv) == 2 else DESKTOP))
