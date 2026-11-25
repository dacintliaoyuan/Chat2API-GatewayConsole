#!/usr/bin/env bash
# Supplementary Colab verification. Explicit invocation only: this script is not
# part of scripts/check.sh, and a green run here is supplementary evidence, not
# a replacement for GitHub Actions or the local Windows gate.
#
#   bash scripts/check-colab.sh --job env
#   bash scripts/check-colab.sh --job gates
#   bash scripts/check-colab.sh --job rust-repeat --repeat 5
#   bash scripts/check-colab.sh --job python-repeat --repeat 5
#   bash scripts/check-colab.sh --job probe --public-8003 URL [--cloud-8002 URL] [--upstream URL]
#
# The VM is disposable and CPU-only. It never receives credentials or
# production data; `probe` uses a dedicated test Key from UM_COLAB_PROBE_KEY.
# Evidence goes to output/colab/<timestamp>-<job>/ (gitignored).
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT" || exit 1

JOB=""
REPEAT=3
REF="$(git rev-parse HEAD)"
SESSION=""
KEEP=0
PUBLIC_8003=""
CLOUD_8002=""
UPSTREAM=""

usage() {
  sed -n '2,14p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
  case "$1" in
    --job)
      if [ $# -lt 2 ]; then
        echo "--job requires a value" >&2
        exit 64
      fi
      JOB="$2"
      shift 2
      ;;
    --repeat)
      if [ $# -lt 2 ]; then
        echo "--repeat requires a value" >&2
        exit 64
      fi
      REPEAT="$2"
      shift 2
      ;;
    --ref)
      if [ $# -lt 2 ]; then
        echo "--ref requires a value" >&2
        exit 64
      fi
      REF="$2"
      shift 2
      ;;
    --session)
      if [ $# -lt 2 ]; then
        echo "--session requires a value" >&2
        exit 64
      fi
      SESSION="$2"
      shift 2
      ;;
    --keep)
      KEEP=1
      shift
      ;;
    --public-8003)
      if [ $# -lt 2 ]; then
        echo "--public-8003 requires a value" >&2
        exit 64
      fi
      PUBLIC_8003="$2"
      shift 2
      ;;
    --cloud-8002)
      if [ $# -lt 2 ]; then
        echo "--cloud-8002 requires a value" >&2
        exit 64
      fi
      CLOUD_8002="$2"
      shift 2
      ;;
    --upstream)
      if [ $# -lt 2 ]; then
        echo "--upstream requires a value" >&2
        exit 64
      fi
      UPSTREAM="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      usage >&2
      exit 64
      ;;
  esac
done

case "$JOB" in
  env|gates|rust-repeat|python-repeat|probe) ;;
  *)
    echo "--job is required: env|gates|rust-repeat|python-repeat|probe" >&2
    exit 64
    ;;
esac

if ! command -v colab >/dev/null 2>&1; then
  echo "colab is not on PATH; run: uv tool install google-colab-cli" >&2
  exit 69
fi

if [ -z "$SESSION" ]; then
  SESSION="um-colab-$JOB-$(date +%H%M%S)"
fi

REPO_URL="$(git remote get-url origin 2>/dev/null || true)"
case "$REPO_URL" in
  git@github.com:*) REPO_URL="https://github.com/${REPO_URL#git@github.com:}" ;;
esac
if [ -z "$REPO_URL" ]; then
  echo "cannot resolve origin URL; pass a public clone URL via git remote" >&2
  exit 69
fi

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="$ROOT/output/colab/$STAMP-$JOB"
mkdir -p "$OUT"

{
  echo "job=$JOB"
  echo "ref=$REF"
  echo "session=$SESSION"
  echo "repo=$REPO_URL"
  echo "colab=$(colab version 2>&1 | head -1)"
  echo "head=$(git rev-parse HEAD)"
  echo "dirty=$(git status --porcelain | wc -l)"
  echo "evidence=$OUT"
} > "$OUT/meta.txt"
git status --porcelain > "$OUT/status.txt" 2>/dev/null || true

echo "== evidence $OUT"
cat "$OUT/meta.txt"

RC=0

stop_session() {
  if [ "$KEEP" -eq 1 ]; then
    echo "keeping session $SESSION; stop it with: colab stop -s $SESSION"
    return
  fi
  colab stop -s "$SESSION" >/dev/null 2>&1 || true
}

case "$JOB" in
  env)
    colab run --timeout 0 -s "$SESSION" \
      "$ROOT/scripts/colab/env_probe.py" 2>&1 | tee "$OUT/run.log"
    RC=${PIPESTATUS[0]}
    ;;
  gates|rust-repeat|python-repeat)
    colab run --timeout 0 --keep -s "$SESSION" \
      "$ROOT/scripts/colab/run_gates.py" \
      --job "$JOB" --ref "$REF" --repeat "$REPEAT" \
      --repo "$REPO_URL" 2>&1 | tee "$OUT/run.log"
    RC=${PIPESTATUS[0]}
    MSYS_NO_PATHCONV=1 colab download -s "$SESSION" /content/evidence.tar.gz \
      "$OUT/evidence.tar.gz" >> "$OUT/run.log" 2>&1 || true
    if [ -f "$OUT/evidence.tar.gz" ]; then
      tar -xzf "$OUT/evidence.tar.gz" -C "$OUT" || true
    else
      echo "evidence download failed" >&2
      [ "$RC" -eq 0 ] && RC=1
    fi
    stop_session
    ;;
  probe)
    if [ -z "${UM_COLAB_PROBE_KEY:-}" ]; then
      echo "probe needs UM_COLAB_PROBE_KEY (a dedicated test Key, never production)" >&2
      exit 64
    fi
    if [ -z "$PUBLIC_8003" ]; then
      echo "probe needs --public-8003 URL" >&2
      exit 64
    fi
    colab new -s "$SESSION" >> "$OUT/run.log" 2>&1 || {
      echo "session allocation failed; see $OUT/run.log" >&2
      exit 1
    }
    ENV_ARGS=(--env "UM_COLAB_PROBE_KEY=$UM_COLAB_PROBE_KEY"
              --env "UM_COLAB_PUBLIC_8003=$PUBLIC_8003")
    [ -n "$CLOUD_8002" ] && ENV_ARGS+=(--env "UM_COLAB_CLOUD_8002=$CLOUD_8002")
    [ -n "$UPSTREAM" ] && ENV_ARGS+=(--env "UM_COLAB_UPSTREAM=$UPSTREAM")
    colab exec -s "$SESSION" --timeout 0 "${ENV_ARGS[@]}" \
      -f "$ROOT/scripts/colab/network_probe.py" 2>&1 | tee -a "$OUT/run.log"
    RC=${PIPESTATUS[0]}
    MSYS_NO_PATHCONV=1 colab download -s "$SESSION" /content/evidence/probe.json \
      "$OUT/probe.json" >> "$OUT/run.log" 2>&1 || true
    if [ ! -f "$OUT/probe.json" ]; then
      echo "probe.json download failed" >&2
      [ "$RC" -eq 0 ] && RC=1
    fi
    stop_session
    ;;
esac

echo "== evidence: $OUT"
if [ -f "$OUT/evidence/summary.json" ]; then
  echo "== summary"
  cat "$OUT/evidence/summary.json"
fi
exit "$RC"
