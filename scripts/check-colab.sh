#!/usr/bin/env bash
# Thin forwarder: the local orchestrator lives in scripts/check_colab.py.
set -euo pipefail
exec python -X utf8 "$(dirname "${BASH_SOURCE[0]}")/check_colab.py" "$@"
