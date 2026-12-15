#!/usr/bin/env bash
# Desktop crate tests.
#
# `desktop/` is a standalone GPUI Kit crate outside the `rust/` workspace, so
# `scripts/check.sh` cannot reach it through `cargo test` there. Two jobs plus no
# incremental keeps parallel rustc/link invocations inside this machine's limits;
# the default job count has produced `link.exe` 1102 and rustc ICEs.
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT" || exit 1
# 默认和 CI 全量路径按测试程序分别核对矩阵。保留任意 cargo 筛选参数的调试用法。
if [ "$#" -eq 0 ] || { [ "$#" -eq 1 ] && [ "$1" = "--no-fail-fast" ]; }; then
  exec python -X utf8 scripts/check_desktop_acceptance.py --mode full --target-dir "$ROOT/desktop/target/test"
fi
python scripts/check_desktop_clipboard.py || exit 1
# Cargo also builds the application binary for integration tests. Give the
# test build its own target directory so a running preview cannot lock it.
CARGO_INCREMENTAL=0 cargo test -j 2 --manifest-path desktop/Cargo.toml \
  --target-dir "$ROOT/desktop/target/test" --lib --tests "$@"
