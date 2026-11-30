#!/usr/bin/env bash
# Research-grade measurement campaign for the zero-knowledge SPARQL paper.
#
# Runs, one phase at a time and alone on the machine, the Noir query-method
# measurements (crates/sparq-zk-query/examples/paper_bench.rs and
# js/zk-query/scripts/paper-bench.mjs), the RISC Zero executor cycle grid and
# zkVM calibration proofs (zk/sparql-evaluator/host/examples/paper_sweep.rs).
# Every phase appends JSONL records under --out; nothing is written into the
# repository. Numbers never belong in the repository: keep --out outside it.
#
# Usage:
#   bench/zk-paper/run-campaign.sh --out DIR [--deadline EPOCH] [--phases LIST]
#       [--reps N] [--wasm-reps N] [--install-toolchains] [--checkpoint CMD]
#       [--machine-note TEXT] [--expected-image-id HEX]
#
# Phases (default: all, in this order):
#   env noir-build issuer-scoped running-example solid-targets catalogue-native
#   catalogue-consumer catalogue-wasm scaling running-example-1thread zkvm-build
#   zkvm-executor zkvm-prove-rdfc zkvm-prove-merkle summary
# A phase whose budget does not fit before --deadline (minus a reserve) is
# skipped and recorded as such in progress.jsonl.
set -euo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
out=''
deadline=0
phases='env noir-build issuer-scoped running-example solid-targets catalogue-native catalogue-consumer catalogue-wasm scaling running-example-1thread zkvm-build zkvm-executor zkvm-prove-rdfc zkvm-prove-merkle summary'
reps=5
wasm_reps=3
install=no
checkpoint=''
note="${SPARQ_BENCH_MACHINE_NOTE:-unspecified machine}"
expected_image=''
reserve=1800
while (($#)); do
  case $1 in
    --out) out=$2; shift 2 ;;
    --deadline) deadline=$2; shift 2 ;;
    --phases) phases=${2//,/ }; shift 2 ;;
    --reps) reps=$2; shift 2 ;;
    --wasm-reps) wasm_reps=$2; shift 2 ;;
    --install-toolchains) install=yes; shift ;;
    --checkpoint) checkpoint=$2; shift 2 ;;
    --machine-note) note=$2; shift 2 ;;
    --expected-image-id) expected_image=$2; shift 2 ;;
    --reserve) reserve=$2; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[[ -n $out ]] || { echo 'usage: run-campaign.sh --out DIR [...]' >&2; exit 2; }
case $out in "$repo"/*) echo 'refusing an output directory inside the repository' >&2; exit 2 ;; esac
mkdir -p "$out"/{env,noir,zkvm,logs}
out=$(cd "$out" && pwd)
export SPARQ_BENCH_MACHINE_NOTE=$note
export CARGO_INCREMENTAL=0
tools="${SPARQ_BENCH_TOOLS:-$HOME/.local/share/sparq-zk-paper}"
crs="$tools/crs"
progress="$out/progress.jsonl"

now() { date +%s; }
utc() { date -u +%Y-%m-%dT%H:%M:%SZ; }
log_progress() { # phase status [extra-json-fields]
  printf '{"phase":"%s","status":"%s","utc":"%s","epoch":%s%s}\n' "$1" "$2" "$(utc)" "$(now)" "${3:+,$3}" >> "$progress"
}
save_checkpoint() { if [[ -n $checkpoint ]]; then bash -c "$checkpoint" || true; fi; }
remaining() { if ((deadline == 0)); then echo 999999999; else echo $((deadline - reserve - $(now))); fi; }

# run_phase NAME BUDGET_SECONDS COMMAND...: bounded, logged, never aborts the campaign.
run_phase() {
  local name=$1 budget=$2 left status start
  shift 2
  left=$(remaining)
  if ((left < 60)); then log_progress "$name" skipped_no_time; save_checkpoint; return 0; fi
  ((budget > left)) && budget=$left
  log_progress "$name" started "\"budget_s\":$budget"
  save_checkpoint
  start=$(now)
  set +e
  timeout --signal=TERM --kill-after=120s "${budget}s" "$@" > "$out/logs/$name.log" 2>&1
  status=$?
  set -e
  tail -c 4096 "$out/logs/$name.log" > "$out/logs/$name.tail.txt" || true
  log_progress "$name" finished "\"exit_status\":$status,\"elapsed_s\":$(($(now) - start))"
  save_checkpoint
  return 0
}

install_toolchains() {
  mkdir -p "$tools/bin" "$crs"
  # Noir: the same two-level pins as .github/actions/noir-toolchain/action.yml.
  if ! "$tools/nargo/bin/nargo" --version 2>/dev/null | grep -q '1.0.0-beta.21'; then
    mkdir -p "$tools/nargo/bin"
    curl -fsSL --proto '=https' --tlsv1.2 https://github.com/noir-lang/noirup/releases/download/v0.1.4/noirup -o "$tools/nargo/bin/noirup"
    chmod +x "$tools/nargo/bin/noirup"
    NARGO_HOME="$tools/nargo" "$tools/nargo/bin/noirup" --version 1.0.0-beta.21
  fi
  if ! "$tools/bb/bb" --version 2>/dev/null | grep -q '5.0.0-nightly.20260324'; then
    mkdir -p "$tools/bb"
    curl -fsSL --proto '=https' --tlsv1.2 https://raw.githubusercontent.com/AztecProtocol/aztec-packages/e80a3ada0bdc5501ff74fb2df7c9c99a19167049/barretenberg/bbup/bbup -o "$tools/bb/bbup"
    chmod +x "$tools/bb/bbup"
    BB_PATH="$tools/bb" "$tools/bb/bbup" --version 5.0.0-nightly.20260324
  fi
  # Node 24 for js/zk-query (engines: node >= 24), checked against the release SHASUMS.
  if ! "$tools/node/bin/node" --version 2>/dev/null | grep -q '^v24\.22\.3$'; then
    local tarball="$tools/node.tar.xz" want
    curl -fsSL https://nodejs.org/dist/v24.22.3/node-v24.22.3-linux-x64.tar.xz -o "$tarball"
    want=$(curl -fsSL https://nodejs.org/dist/v24.22.3/SHASUMS256.txt | awk '$2=="node-v24.22.3-linux-x64.tar.xz"{print $1}')
    [[ $(sha256sum "$tarball" | cut -d' ' -f1) == "$want" ]] || { echo 'Node tarball digest mismatch' >&2; return 1; }
    mkdir -p "$tools/node" && tar -xJf "$tarball" -C "$tools/node" --strip-components=1 && rm -f "$tarball"
  fi
  # RISC Zero 3.0.6 and its guest Rust, as .github/actions/zk-exact-setup/action.yml.
  if ! "${RISC0_SERVER_PATH:-$tools/risc0/bin/r0vm}" --version 2>/dev/null | grep -q '3.0.6' &&
     ! "$tools/risc0/bin/r0vm" --version 2>/dev/null | grep -q '3.0.6'; then
    local r=$tools/risc0
    mkdir -p "$r/bin" "$r/home/toolchains/v1.97.0-rust-x86_64-unknown-linux-gnu"
    curl --fail -sS --location --retry 3 https://github.com/risc0/risc0/releases/download/v3.0.6/cargo-risczero-x86_64-unknown-linux-gnu.tgz -o "$r/cli.tgz"
    curl --fail -sS --location --retry 3 https://github.com/risc0/rust/releases/download/r0.1.97.0/rust-toolchain-x86_64-unknown-linux-gnu.tar.gz -o "$r/rust.tar.gz"
    echo "615d961bfb81d318db5071d7548389c850e324ac7f421c075176daf26082a60a  $r/cli.tgz" | sha256sum --check --strict
    echo "100b597d605b706bec94e1d32bfaaf5851df8d75173f986d4b56a3e90916be53  $r/rust.tar.gz" | sha256sum --check --strict
    tar -xzf "$r/cli.tgz" -C "$r/bin"
    tar -xzf "$r/rust.tar.gz" -C "$r/home/toolchains/v1.97.0-rust-x86_64-unknown-linux-gnu"
    rm -f "$r/cli.tgz" "$r/rust.tar.gz"
    printf '[default_versions]\nrust = "1.97.0"\n' > "$r/home/settings.toml"
  fi
  # wasm-bindgen must match Cargo.lock for js/zk-query/scripts/build.mjs.
  local wb
  wb=$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/version = |"/,""); print; exit}' "$repo/Cargo.lock")
  if ! wasm-bindgen --version 2>/dev/null | grep -q "$wb"; then
    cargo install --locked wasm-bindgen-cli --version "$wb"
  fi
}

if [[ $install == yes ]]; then install_toolchains; fi
# Prefer campaign-installed tools; fall back to whatever is already on PATH.
for d in "$tools/node/bin" "$tools/nargo/bin" "$tools/bb" "$tools/risc0/bin"; do
  [[ -d $d ]] && PATH="$d:$PATH"
done
export PATH
if [[ -z ${RISC0_SERVER_PATH:-} && -x $tools/risc0/bin/r0vm ]]; then
  export RISC0_HOME="$tools/risc0/home" RISC0_SERVER_PATH="$tools/risc0/bin/r0vm"
fi
unset RISC0_DEV_MODE
export RISC0_BUILD_LOCKED=1
export SPARQ_NARGO=${SPARQ_NARGO:-$(command -v nargo)} SPARQ_BB=${SPARQ_BB:-$(command -v bb)}

phase_env() {
  local e=$out/env
  lscpu > "$e/lscpu.txt"; lscpu --json > "$e/lscpu.json" || true
  cat /proc/meminfo > "$e/meminfo.txt"; uname -a > "$e/uname.txt"
  cat /etc/os-release > "$e/os-release.txt" 2>/dev/null || true
  nproc > "$e/nproc.txt"
  { cat /sys/fs/cgroup/memory.max; cat /sys/fs/cgroup/cpu.max; } > "$e/cgroup.txt" 2>/dev/null || true
  {
    echo "commit $(git -C "$repo" rev-parse HEAD)"
    echo "dirty $(git -C "$repo" status --porcelain | wc -l)"
    echo "nargo $(nargo --version | tr '\n' ' ')"
    echo "bb $(bb --version)"
    echo "node $(node --version)"
    echo "rustc $(cd "$repo" && rustc -V)"
    echo "r0vm $(r0vm --version 2>/dev/null || echo absent)"
    echo "note $note"
  } > "$e/toolchains.txt" 2>&1
  uptime > "$e/uptime-start.txt"
  ps -eo pid,pcpu,pmem,rss,etime,comm --sort=-pcpu | head -25 > "$e/processes-start.txt"
}

bench_bin="$repo/target/release/examples/paper_bench"
phase_noir_build() {
  cd "$repo"
  cargo build --locked --release -p sparq-zk-query --example paper_bench
  npm ci --ignore-scripts --prefix js/zk-query
  node js/zk-query/scripts/build.mjs
  # Compiles all catalogue programs once and checks them against their pins.
  node js/zk-query/scripts/build-circuits.mjs --cache "$tools/catalogue-cache"
}

# The native Rust harness runs bb and nargo with every core (a holder's native
# prover); the published Node native backend pins one thread, so the Node
# phases below measure that configuration. Override with SPARQ_BENCH_THREADS.
threads=${SPARQ_BENCH_THREADS:-$(nproc)}
noir_suite() { # suite run-name [extra args]
  local suite=$1 name=$2
  shift 2
  HARDWARE_CONCURRENCY=$threads RAYON_NUM_THREADS=$threads "$bench_bin" --suite "$suite" --reps "$reps" --crs "$crs" --run-id "$name" \
    --out "$out/noir/$name.jsonl" --node-verify --resume "$@"
  "$bench_bin" summarize "$out/noir/$name.jsonl" --out "$out/noir/$name.summary.json" --md "$out/noir/$name.summary.md"
}
phase_running_example() { noir_suite running-example running-example; }
# Q1 issuer-scoped and its control cases: one program per query, reused across
# its controls (the first record is the cold setup). The capacity probes that find
# the first refused input are admission-only. SPARQ_BENCH_ISSUER_GRAPH selects the
# reserved verified-issuer graph form of the queries.
phase_issuer_scoped() {
  noir_suite issuer-scoped issuer-scoped --compile-once
  "$bench_bin" --suite issuer-scoped-capacity --reps 1 --host-only --run-id issuer-scoped-capacity \
    --out "$out/noir/issuer-scoped-capacity.jsonl" --resume
  "$bench_bin" summarize "$out/noir/issuer-scoped-capacity.jsonl" --out "$out/noir/issuer-scoped-capacity.summary.json" \
    --md "$out/noir/issuer-scoped-capacity.summary.md"
}
phase_catalogue_consumer() { noir_suite catalogue-consumer catalogue-consumer; }
phase_solid_targets() { noir_suite solid-targets solid-targets; }
# Single-threaded native reference for the running example (Node's thread setting).
phase_running_example_1thread() {
  threads=1 noir_suite running-example running-example-1thread --case q1-false,q1-true,q2
}
phase_scaling() {
  HARDWARE_CONCURRENCY=$threads RAYON_NUM_THREADS=$threads "$bench_bin" --suite scaling --reps 1 --crs "$crs" --run-id scaling --out "$out/noir/scaling.jsonl" \
    --prove-upto-log2 "${SPARQ_BENCH_PROVE_UPTO_LOG2:-22}" --resume
  "$bench_bin" summarize "$out/noir/scaling.jsonl" --out "$out/noir/scaling.summary.json" --md "$out/noir/scaling.summary.md"
}
phase_catalogue_native() {
  HARDWARE_CONCURRENCY=$threads RAYON_NUM_THREADS=$threads "$bench_bin" --suite catalogue-n0 --reps "$reps" --crs "$crs" --run-id catalogue-n0 --out "$out/noir/catalogue-n0.jsonl" --node-verify --resume
  "$bench_bin" summarize "$out/noir/catalogue-n0.jsonl" --out "$out/noir/catalogue-n0.summary.json" --md "$out/noir/catalogue-n0.summary.md"
  node "$repo/js/zk-query/scripts/paper-bench.mjs" --backend native --reps "$reps" --out "$out/noir/node-native.jsonl" --resume
}
phase_catalogue_wasm() {
  node "$repo/js/zk-query/scripts/paper-bench.mjs" --backend wasm --reps "$wasm_reps" --out "$out/noir/node-wasm.jsonl" --resume
}

sweep_bin="$repo/zk/sparql-evaluator/target/release/examples/paper_sweep"
phase_zkvm_build() {
  cd "$repo"
  cargo build --locked --release --manifest-path zk/sparql-evaluator/Cargo.toml -p sparq-proved-evaluator --features phase-cycles --example paper_sweep
  cargo run --locked --release --manifest-path zk/sparql-evaluator/Cargo.toml -p sparq-proved-evaluator --features authenticated-rdf --example export_authrdf_guest -- "$out/zkvm/guest"
  cp "$out/zkvm/guest/pin.json" "$out/zkvm/guest-pin.json"
  rm -rf "$out/zkvm/guest"
  python3 - "$out/zkvm/guest-pin.json" "$expected_image" > "$out/zkvm/guest-image.json" <<'PIN'
import json,struct,sys
pin=json.load(open(sys.argv[1]));observed=struct.pack('<8I',*pin['image_id']).hex()
expected=sys.argv[2] or None
print(json.dumps(dict(image_id_hex=observed,expected_image_id_hex=expected,matches_expected=None if expected is None else observed==expected)))
PIN
  sha256sum "$sweep_bin" "$RISC0_SERVER_PATH" > "$out/zkvm/binaries.sha256"
}
phase_zkvm_executor() {
  "$sweep_bin" --set main --execute --phases > "$out/zkvm/executor-main.jsonl"
  # The issuer-scoped controls in the zkVM's own form (cred:issuer over the merged graph).
  "$sweep_bin" --set scoped --execute --phases > "$out/zkvm/executor-scoped.jsonl"
}
zkvm_prove() { # suite
  local suite=$1
  /usr/bin/time -v -o "$out/zkvm/prove-$suite-hidden-n1-q1.time-v.txt" \
    "$sweep_bin" --set main --execute --prove 1 --suite "$suite" --mode hidden --n 1 --only q1-ask-payment-returned \
    > "$out/zkvm/prove-$suite-hidden-n1-q1.jsonl"
}
phase_summary() {
  uptime > "$out/env/uptime-end.txt"
  du -sh "$out" > "$out/env/output-size.txt"
}

export out repo note tools crs bench_bin sweep_bin reps wasm_reps threads expected_image
export -f phase_env phase_noir_build noir_suite phase_running_example phase_solid_targets \
  phase_issuer_scoped phase_catalogue_consumer \
  phase_running_example_1thread phase_catalogue_native phase_catalogue_wasm phase_scaling \
  phase_zkvm_build phase_zkvm_executor zkvm_prove phase_summary
for phase in $phases; do
  case $phase in
    env) run_phase env 600 bash -c phase_env ;;
    noir-build) run_phase noir-build 14400 bash -c phase_noir_build ;;
    running-example) run_phase running-example 21600 bash -c phase_running_example ;;
    issuer-scoped) run_phase issuer-scoped 21600 bash -c phase_issuer_scoped ;;
    catalogue-consumer) run_phase catalogue-consumer 14400 bash -c phase_catalogue_consumer ;;
    solid-targets) run_phase solid-targets 14400 bash -c phase_solid_targets ;;
    running-example-1thread) run_phase running-example-1thread 7200 bash -c phase_running_example_1thread ;;
    catalogue-native) run_phase catalogue-native 14400 bash -c phase_catalogue_native ;;
    catalogue-wasm) run_phase catalogue-wasm 7200 bash -c phase_catalogue_wasm ;;
    scaling) run_phase scaling 21600 bash -c phase_scaling ;;
    zkvm-build) run_phase zkvm-build 7200 bash -c phase_zkvm_build ;;
    zkvm-executor) run_phase zkvm-executor 10800 bash -c phase_zkvm_executor ;;
    zkvm-prove-rdfc) run_phase zkvm-prove-rdfc 14400 bash -c 'zkvm_prove eddsa' ;;
    zkvm-prove-merkle) run_phase zkvm-prove-merkle 14400 bash -c 'zkvm_prove merkle' ;;
    summary) run_phase summary 300 bash -c phase_summary ;;
    *) echo "unknown phase: $phase" >&2; exit 2 ;;
  esac
done
log_progress campaign complete
save_checkpoint
