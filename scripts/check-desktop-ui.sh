#!/usr/bin/env bash
# Desktop UI gate: GPUI window tests plus the source-level design rules.
# The screenshots are local evidence, not a CI golden.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT" || exit 1

FAIL=0
run() {
  echo "== $*"
  "$@" || FAIL=1
}

python scripts/check_desktop_clipboard.py || exit 1
run python scripts/check_desktop_ui.py
run cargo test --manifest-path desktop/Cargo.toml

if [ -d output/impeccable-ui-review ]; then
  echo "== desktop screenshots (local evidence)"
  echo "GPUI 窗口截图与 Mica/IME 真机核对见 docs/agents/desktop-preview.md。"
fi

exit "$FAIL"
