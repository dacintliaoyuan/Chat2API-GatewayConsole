#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Guard the desktop UI's visual rules on the GPUI Kit source.

`impeccable detect` only covers web pages, so these source checks are the
mechanical subset of the desktop design rules:

- icons come from `IconName` (Lucide assets), not hand-drawn paths;
- keyboard focus never uses a blue outline;
- numbers and addresses use the theme monospace family;
- every page has a stable id and test support;
- the desktop crate does not depend on Slint.

Exit codes: 0 clean; 1 rule violated.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "desktop"
APP = DESKTOP / "src" / "app"


def read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8")
    except OSError as error:
        raise SystemExit(f"{path.relative_to(ROOT)}: 无法读取（{error}）")


def check_hardcoded_colors(relative: Path, source: str) -> list[str]:
    if relative == Path("src/app/theme.rs"):
        return []
    problems: list[str] = []
    pattern = re.compile(r"\b(?:gpui_kit::)?(?:rgb|rgba|hsla)\s*\(|\bRgba\s*\{")
    for match in pattern.finditer(source):
        line = source.count("\n", 0, match.start()) + 1
        problems.append(
            f"{relative}:{line}: 禁止在 app/theme.rs 外硬编码颜色字面量；请从 cx.theme() 或 app/theme.rs 取色"
        )
    return problems


def _extract_brace_block(source: str, start: int) -> str | None:
    open_brace = source.find("{", start)
    if open_brace == -1:
        return None
    depth = 0
    for idx in range(open_brace, len(source)):
        ch = source[idx]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return source[open_brace + 1 : idx]
    return None


def check_page_root(relative: Path, source: str, page: str) -> list[str]:
    problems: list[str] = []
    page_id = f'.id("page-{page}")'
    render_match = re.search(r"impl\s+Render\s+for\s+\w+", source)
    if render_match is None:
        problems.append(f"{relative}: 缺少 impl Render 页面实现")
        return problems
    render_block = _extract_brace_block(source, render_match.start())
    if render_block is None:
        problems.append(f"{relative}: 无法解析 impl Render 块")
        return problems
    fn_match = re.search(r"fn\s+render\s*\(", render_block)
    fn_body = _extract_brace_block(render_block, fn_match.start()) if fn_match else render_block
    if fn_body is None or page_id not in fn_body:
        problems.append(f"{relative}: impl Render 根元素缺少稳定 id page-{page}")
        return problems

    id_pos = fn_body.find(page_id)
    stmt_start = fn_body.rfind(";", 0, id_pos)
    stmt_start = 0 if stmt_start == -1 else stmt_start + 1
    stmt_end = fn_body.find(";", id_pos)
    stmt = fn_body[stmt_start:] if stmt_end == -1 else fn_body[stmt_start:stmt_end]
    if ".test_support()" not in stmt:
        problems.append(f"{relative}: 页面根元素 page-{page} 缺少链式 test_support()")

    binding = re.match(r"\s*let\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=", stmt)
    if binding is not None and stmt_end != -1:
        var = binding.group(1)
        tail = fn_body[stmt_end + 1 :].strip()
        # If the page root is assigned to a local variable, it must be returned
        # directly (not wrapped inside another anonymous container via .child(var)).
        if re.search(rf"\.child\s*\(\s*{re.escape(var)}\s*\)", tail):
            problems.append(
                f"{relative}: 页面根元素 page-{page} 不能再包进外层匿名容器；请将 id(\"page-{page}\") 保留在最外层"
            )
    return problems


def main() -> int:
    problems: list[str] = []

    cargo = read(DESKTOP / "Cargo.toml")
    for dependency in ("slint", "slintplot", "i-slint-backend-testing"):
        if re.search(rf"^\s*{re.escape(dependency)}\s*=", cargo, re.MULTILINE):
            problems.append(f"desktop/Cargo.toml: 仍依赖 {dependency}")
    if not re.search(r"^\s*gpui-kit\s*=", cargo, re.MULTILINE):
        problems.append("desktop/Cargo.toml: 缺少 gpui-kit 依赖")

    sources = {
        path.relative_to(DESKTOP): read(path)
        for path in sorted(APP.rglob("*.rs"))
    }
    if not sources:
        problems.append("desktop/src/app: 没有 GPUI 源文件")

    for relative, source in sources.items():
        if re.search(r"\bslint\b|i_slint", source):
            problems.append(f"{relative}: 不要引用 Slint")
        if re.search(r"PathBuilder|Path::new\(|svg\(\)\.path", source):
            problems.append(f"{relative}: 不要手绘图标 Path；改用 IconName")
        if re.search(r"\bblue\b|#0078d4|0x0078d4|rgb\(0,\s*120,\s*212\)", source):
            problems.append(f"{relative}: 键盘焦点不要用蓝色描边")
        problems.extend(check_hardcoded_colors(relative, source))

    shell = sources.get(Path("src/app/shell.rs"), "")
    if "IconName::" not in shell:
        problems.append("src/app/shell.rs: 侧栏图标必须用 IconName/Lucide")
    if "console-sidebar" not in shell or "nav-" not in shell:
        problems.append("src/app/shell.rs: 侧栏必须有稳定 id")
    if "sidebar-toggle" not in shell:
        problems.append("src/app/shell.rs: 缺少侧栏收起/展开入口")

    pages = sources.get(Path("src/app/pages/mod.rs"), "")
    if "pub enum Page" not in pages or "pub enum NavGroup" not in pages:
        problems.append("src/app/pages/mod.rs: 缺少 Page/NavGroup 定义")

    for relative, source in sources.items():
        if relative.parent.name != "pages" or relative.name == "mod.rs":
            continue
        page = relative.stem
        problems.extend(check_page_root(relative, source, page))
        if ".overflow_y_scroll()" not in source:
            problems.append(f"{relative}: 页面内容必须可滚动")

    mono_use = any(
        "mono_font_family" in source and ".font_family(" in source
        for source in sources.values()
    )
    if not mono_use:
        problems.append("desktop/src/app: 数字/地址必须使用等宽字体")

    if not (DESKTOP / "tests" / "gpui_shell.rs").is_file():
        problems.append("desktop/tests/gpui_shell.rs: 缺少 GPUI 窗口级测试")

    # Tests that build ledger rows read "today"; a wall-clock there crosses
    # midnight and turns a green suite red. A fixed Beijing noon keeps the test
    # deterministic. The settings export runs over Range::All, so its rows may use
    # the current instant.
    for test_name in ("requests_page.rs", "overview_page.rs"):
        test_path = DESKTOP / "tests" / test_name
        if not test_path.is_file():
            continue
        source = read(test_path)
        for match in re.finditer(r"(?:Utc|Local)::now\(\)", source):
            line = source.count("\n", 0, match.start()) + 1
            problems.append(
                f"desktop/tests/{test_name}:{line}: 测试账本行必须用固定时钟，不要用 Utc::now()/Local::now()"
            )

    # The standards file must describe the current UI, not the retired Slint one.
    standards = read(ROOT / "CODING_STANDARDS.md")
    for retired in ("slint", ".slint", "cross-fade", "page-out-timer"):
        if retired in standards:
            problems.append(f"CODING_STANDARDS.md: 仍描述已退役的 Slint 规则（{retired}）")

    # An empty request list must not render a visible footer bar that only
    # occupies layout; the child subtree is skipped instead.
    requests = sources.get(Path("src/app/pages/requests.rs"), "")
    footer = requests.find("requests-pagination")
    if footer != -1 and ".invisible()" in requests[footer:]:
        problems.append("src/app/pages/requests.rs: 空态 footer 不要用 .invisible() 占位")

    # The semantic color map has one source in app/theme.rs.
    tone_functions = sum(
        len(re.findall(r"fn tone_color\(", source)) for source in sources.values()
    )
    if tone_functions > 1:
        problems.append(
            f"desktop/src/app: tone_color 有 {tone_functions} 份；语义色映射只保留 theme.rs 一份"
        )
    if "fn tone_color" not in sources.get(Path("src/app/theme.rs"), ""):
        problems.append("src/app/theme.rs: 缺少 tone_color 语义色映射")

    if problems:
        print("desktop UI rules violated:", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        print(
            "规则见 CODING_STANDARDS.md §桌面 UI；视觉复核用 GPUI 窗口截图。",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
