#!/usr/bin/env bash
# Invoked once by the VM kit from a pinned checkout. Never shut down the host.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

# Called back by a same-box recipe after spawn. The parent does the common
# readiness probe and all requests. EOF (including parent death) releases the
# recipe's EXIT trap. Only this read consumes the pipe.
if [[ -n "${RESOURCE_PAPER_READY:-}" ]]; then
  printf '%s\n%s\n' "$1" "$2" > "$RESOURCE_PAPER_READY.tmp"
  mv "$RESOURCE_PAPER_READY.tmp" "$RESOURCE_PAPER_READY"
  read -r _ || true
  exit 0
fi

export GATHER_DIR="${GATHER_DIR:-/root}"
mkdir -p "$GATHER_DIR"
rm -f "$GATHER_DIR/GATHER_DONE"
step() { echo "[STEP $(date -u +%Y-%m-%dT%H:%M:%SZ)] $*" | tee -a "$GATHER_DIR/GATHER_STEP" >&2; }
finish() {
  step "GATHER_DONE (exit $?)"
  touch "$GATHER_DIR/GATHER_DONE"
}
trap finish EXIT
: "${HOST_LABEL:?set HOST_LABEL to identify this machine}"
export TAR_OPTIONS=--no-same-owner
step "resource paper gather on $HOST_LABEL"
# Include build, downloads, generation, validation and cleanup. Leave headroom
# for the TERM handler and the final marker even on a wedged subprocess.
timeout --kill-after=30s 28710s python3 -u scripts/bench/resource_paper_gather.py
