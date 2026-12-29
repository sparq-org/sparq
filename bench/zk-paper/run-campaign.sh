#!/usr/bin/env bash
# Research-grade measurement campaign for the zero-knowledge SPARQL paper.
#
# Runs the circuit and zkVM evidence harnesses serially on a dedicated Linux VM.
# Keep --out outside the checkout. Guest binaries and proof artifacts go in
# the sibling DIR.artifacts so the Azure console only ships measurement records.
#
# Usage:
#   bench/zk-paper/run-campaign.sh --out DIR [--deadline EPOCH] [--reserve SECONDS]
#       [--phases LIST] [--plan-only] [--reps N] [--install-toolchains]
#       [--provider NAME] [--vm-size NAME] [--machine-note TEXT]
#       [--zkvm-reps-n1 N] [--zkvm-reps-n24 N] [--zkvm-unit-budget SECONDS]
#       [--zkvm-unit-budget-n1 SECONDS] [--zkvm-unit-budget-n2 SECONDS]
#       [--zkvm-unit-budget-n4 SECONDS] [--zkvm-unit-budget-receipt SECONDS]
#       [--checkpoint CMD] [--expected-image-id HEX]
#
# Phases (default: all, in this order):
#   env noir-build e7-controls e8-circuit e9-negative zkvm-build e8-zkvm-n1
#   e14-roles e12-catalogue e13-scaling e8-zkvm-n2 e12-coverage e15-universal
#   zkvm-executor e8-zkvm-n4 e12-receipts summary
# e14-roles-circuit-revealed measures revealed issuer signatures in the Noir proof lane.
# --phases takes a comma- or space-separated selection, in campaign order.
# --plan-only writes and prints campaign-plan.json without running the phases.
# Override standalone budgets with SPARQ_BENCH_BUDGET_<STEP> in seconds (upper
# case, hyphens become underscores, see the step names in campaign-plan.json).
# e7-controls defaults to 14400s. e8-circuit uses --compile-once.
# e12-catalogue-node defaults to 9000s and e13-scaling defaults to 10800s.
# Matched units use 3 repetitions for n1 and 1 each for n2 and n4 by default.
# Proof budgets default to 9000s for n1 (including hidden roles if proving),
# 7200s for n2, 12600s for n4, and 5400s for receipts and revealed roles.
# --zkvm-unit-budget overrides all proof budgets. The plan adds 60s to each
# proof budget for writing evidence. If a unit's full timeout and shutdown
# grace do not fit before --deadline minus --reserve (default 1800s), the
# unit is recorded as skipped_no_time in progress.jsonl and the schedule continues.
set -euo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
out=''
deadline=0
phases=''
plan_only=no
reps=5
zkvm_reps_n1=3
zkvm_reps_n24=1
unset zkvm_unit_budget
zkvm_unit_budget_n1=9000
zkvm_unit_budget_n2=7200
zkvm_unit_budget_n4=12600
zkvm_unit_budget_receipt=5400
install=no
checkpoint=''
note="${SPARQ_BENCH_MACHINE_NOTE:-unspecified machine}"
provider=unspecified
vm_size=unspecified
expected_image=''
reserve=1800
kill_grace=15
while (($#)); do
  case $1 in
    --out) out=$2; shift 2 ;;
    --deadline) deadline=$2; shift 2 ;;
    --phases) phases=${2//[[:space:],]/ }; shift 2 ;;
    --plan-only) plan_only=yes; shift ;;
    --reps) reps=$2; shift 2 ;;
    --zkvm-reps-n1) zkvm_reps_n1=$2; shift 2 ;;
    --zkvm-reps-n24) zkvm_reps_n24=$2; shift 2 ;;
    --zkvm-unit-budget) zkvm_unit_budget=$2; shift 2 ;;
    --zkvm-unit-budget-n1) zkvm_unit_budget_n1=$2; shift 2 ;;
    --zkvm-unit-budget-n2) zkvm_unit_budget_n2=$2; shift 2 ;;
    --zkvm-unit-budget-n4) zkvm_unit_budget_n4=$2; shift 2 ;;
    --zkvm-unit-budget-receipt) zkvm_unit_budget_receipt=$2; shift 2 ;;
    --install-toolchains) install=yes; shift ;;
    --checkpoint) checkpoint=$2; shift 2 ;;
    --provider) provider=$2; shift 2 ;;
    --vm-size) vm_size=$2; shift 2 ;;
    --machine-note) note=$2; shift 2 ;;
    --expected-image-id) expected_image=$2; shift 2 ;;
    --reserve) reserve=$2; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[[ -n $out ]] || { echo 'usage: run-campaign.sh --out DIR [...]' >&2; exit 2; }
for number in "$deadline" "$reserve"; do
  [[ $number =~ ^(0|[1-9][0-9]{0,11})$ ]] || { echo "invalid deadline or reserve: $number" >&2; exit 2; }
done
for number in "$reps" "$zkvm_reps_n1" "$zkvm_reps_n24" ${zkvm_unit_budget+"$zkvm_unit_budget"} \
    "$zkvm_unit_budget_n1" "$zkvm_unit_budget_n2" "$zkvm_unit_budget_n4" "$zkvm_unit_budget_receipt"; do
  [[ $number =~ ^[1-9][0-9]{0,8}$ ]] || { echo "invalid repetition count or unit budget: $number" >&2; exit 2; }
done
zkvm_unit_budget_n1=${zkvm_unit_budget:-$zkvm_unit_budget_n1}
zkvm_unit_budget_n2=${zkvm_unit_budget:-$zkvm_unit_budget_n2}
zkvm_unit_budget_n4=${zkvm_unit_budget:-$zkvm_unit_budget_n4}
zkvm_unit_budget_receipt=${zkvm_unit_budget:-$zkvm_unit_budget_receipt}
zkvm_unit_budget_revealed=${zkvm_unit_budget:-5400}
out=$(realpath -m -- "$out")
artifacts=$(realpath -m -- "${out}.artifacts")
case $out in "$repo"|"$repo"/*) echo 'refusing an output directory inside the repository' >&2; exit 2 ;; esac
case $artifacts in "$repo"|"$repo"/*|"$out"|"$out"/*) echo 'artifact directory must be outside the output and repository' >&2; exit 2 ;; esac
mkdir -p "$out"/{env,noir,zkvm,logs}
export SPARQ_BENCH_ISSUER_GRAPH="${SPARQ_BENCH_ISSUER_GRAPH-https://w3id.org/sparq/vcq#verifiedIssuers}"
printf '%s\n' "$SPARQ_BENCH_ISSUER_GRAPH" > "$out/env/issuer-graph.txt"
export SPARQ_BENCH_MACHINE_NOTE=$note SPARQ_BENCH_MACHINE_PROVIDER=$provider SPARQ_BENCH_MACHINE_SIZE=$vm_size
export SPARQ_BENCH_PROVIDER=$provider SPARQ_BENCH_VM_SIZE=$vm_size
export CARGO_INCREMENTAL=0
tools="${SPARQ_BENCH_TOOLS:-$HOME/.local/share/sparq-zk-paper}"
crs="$tools/crs"
progress="$out/progress.jsonl"

now() { date +%s; }
utc() { date -u +%Y-%m-%dT%H:%M:%SZ; }
log_progress() { # phase status [extra-json-fields]
  printf '{"phase":"%s","status":"%s","utc":"%s","epoch":%s%s}\n' "$1" "$2" "$(utc)" "$(now)" "${3:+,$3}" >> "$progress"
}
save_checkpoint() {
  [[ -n $checkpoint ]] || return 0
  local budget=60 left
  if ((deadline)); then
    left=$((deadline - $(now) - 6))
    ((left > 0)) || return 0
    ((budget > left)) && budget=$left
  fi
  timeout --kill-after=5s "${budget}s" bash -c "$checkpoint" || true
}

# A failed command still publishes its output and exit status before advancing.
run_phase() {
  local phase=$1 unit=$2 budget=$3 status=0 start
  shift 3
  local fields="\"unit\":\"$unit\",\"budget_s\":$budget"
  start=$(now)
  if ((deadline && start + budget + kill_grace >= deadline - reserve)); then
    log_progress "$phase" skipped_no_time "$fields"
    save_checkpoint
    return 0
  fi
  log_progress "$phase" started "$fields"
  timeout --signal=TERM --kill-after="${kill_grace}s" "${budget}s" \
    bash -euo pipefail -c '"$@"' bash "$@" > "$out/logs/$unit.log" 2>&1 || status=$?
  tail -c 4096 "$out/logs/$unit.log" > "$out/logs/$unit.tail.txt" || true
  log_progress "$phase" finished "$fields,\"exit_status\":$status,\"elapsed_s\":$(($(now) - start))"
  save_checkpoint
}

install_toolchains() {
  mkdir -p "$tools/bin" "$crs"
  # Noir: the same two-level pins as .github/actions/noir-toolchain/action.yml.
  if ! "$tools/nargo/bin/nargo" --version 2>/dev/null | grep '1.0.0-beta.21' >/dev/null; then
    mkdir -p "$tools/nargo/bin"
    curl -fsSL --proto '=https' --tlsv1.2 https://github.com/noir-lang/noirup/releases/download/v0.1.4/noirup -o "$tools/nargo/bin/noirup"
    chmod +x "$tools/nargo/bin/noirup"
    NARGO_HOME="$tools/nargo" "$tools/nargo/bin/noirup" --version 1.0.0-beta.21
  fi
  if ! "$tools/bb/bb" --version 2>/dev/null | grep '5.0.0-nightly.20260324' >/dev/null; then
    mkdir -p "$tools/bb"
    curl -fsSL --proto '=https' --tlsv1.2 https://raw.githubusercontent.com/AztecProtocol/aztec-packages/e80a3ada0bdc5501ff74fb2df7c9c99a19167049/barretenberg/bbup/bbup -o "$tools/bb/bbup"
    chmod +x "$tools/bb/bbup"
    BB_PATH="$tools/bb" "$tools/bb/bbup" --version 5.0.0-nightly.20260324
  fi
  # Node 24 for js/zk-query (engines: node >= 24), checked against the release SHASUMS.
  if ! "$tools/node/bin/node" --version 2>/dev/null | grep '^v24\.22\.3$' >/dev/null; then
    local tarball="$tools/node.tar.xz" want
    curl -fsSL https://nodejs.org/dist/v24.22.3/node-v24.22.3-linux-x64.tar.xz -o "$tarball"
    want=$(curl -fsSL https://nodejs.org/dist/v24.22.3/SHASUMS256.txt | awk '$2=="node-v24.22.3-linux-x64.tar.xz"{print $1}')
    [[ $(sha256sum "$tarball" | cut -d' ' -f1) == "$want" ]] || { echo 'Node tarball digest mismatch' >&2; return 1; }
    mkdir -p "$tools/node" && tar -xJf "$tarball" -C "$tools/node" --strip-components=1 && rm -f "$tarball"
  fi
  # RISC Zero 3.2.0 and its guest Rust, as .github/actions/zk-exact-setup/action.yml.
  if ! "${RISC0_SERVER_PATH:-$tools/risc0/bin/r0vm}" --version 2>/dev/null | grep '3.2.0' >/dev/null &&
     ! "$tools/risc0/bin/r0vm" --version 2>/dev/null | grep '3.2.0' >/dev/null; then
    local r=$tools/risc0
    mkdir -p "$r/bin" "$r/home/toolchains/v1.97.0-rust-x86_64-unknown-linux-gnu"
    curl --fail -sS --location --retry 3 https://github.com/risc0/risc0/releases/download/v3.2.0/cargo-risczero-x86_64-unknown-linux-gnu.tgz -o "$r/cli.tgz"
    curl --fail -sS --location --retry 3 https://github.com/risc0/rust/releases/download/r0.1.97.0/rust-toolchain-x86_64-unknown-linux-gnu.tar.gz -o "$r/rust.tar.gz"
    echo "76a7b1459ebbf5ec664f8ab4d7b8d69735eaa993ec0fa444156e581aec03dbfc  $r/cli.tgz" | sha256sum --check --strict
    echo "100b597d605b706bec94e1d32bfaaf5851df8d75173f986d4b56a3e90916be53  $r/rust.tar.gz" | sha256sum --check --strict
    tar -xzf "$r/cli.tgz" -C "$r/bin"
    tar -xzf "$r/rust.tar.gz" -C "$r/home/toolchains/v1.97.0-rust-x86_64-unknown-linux-gnu"
    rm -f "$r/cli.tgz" "$r/rust.tar.gz"
    printf '[default_versions]\nrust = "1.97.0"\n' > "$r/home/settings.toml"
  fi
  # wasm-bindgen must match Cargo.lock for js/zk-query/scripts/build.mjs.
  local wb
  wb=$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/version = |"/,""); print; exit}' "$repo/Cargo.lock")
  if ! wasm-bindgen --version 2>/dev/null | grep "$wb" >/dev/null; then
    cargo install --locked wasm-bindgen-cli --version "$wb"
  fi
}

# Include the campaign paths before installation so later phases see the tools
# installed by the bounded build subprocess.
export PATH="$tools/node/bin:$tools/nargo/bin:$tools/bb:$tools/risc0/bin:$PATH"
if [[ $install == yes ]]; then
  export SPARQ_NARGO="${SPARQ_NARGO:-$tools/nargo/bin/nargo}" SPARQ_BB="${SPARQ_BB:-$tools/bb/bb}"
else
  export SPARQ_NARGO="${SPARQ_NARGO:-$(command -v nargo || true)}" SPARQ_BB="${SPARQ_BB:-$(command -v bb || true)}"
fi
if [[ -z ${RISC0_SERVER_PATH:-} ]]; then
  if [[ $install == yes || -x $tools/risc0/bin/r0vm ]]; then
    export RISC0_HOME="$tools/risc0/home" RISC0_SERVER_PATH="$tools/risc0/bin/r0vm"
  else
    RISC0_SERVER_PATH=$(command -v r0vm || true)
    export RISC0_SERVER_PATH
  fi
fi
unset RISC0_DEV_MODE
export RISC0_BUILD_LOCKED=1

toolchain_versions() {
  printf 'nargo %s\n' "$("${SPARQ_NARGO:-nargo}" --version 2>/dev/null || echo absent)"
  printf 'bb %s\n' "$("${SPARQ_BB:-bb}" --version 2>/dev/null || echo absent)"
  printf 'node %s\n' "$(node --version 2>/dev/null || echo absent)"
  printf 'rustc %s\n' "$(RUSTUP_AUTO_INSTALL=0 rustc -V 2>/dev/null || echo absent)"
  printf 'r0vm %s\n' "$("${RISC0_SERVER_PATH:-r0vm}" --version 2>/dev/null || echo absent)"
}

phase_env() {
  local e=$out/env
  lscpu > "$e/lscpu.txt"
  lscpu --json > "$e/lscpu.json" || true
  cat /proc/meminfo > "$e/meminfo.txt"
  uname -a > "$e/uname.txt"
  cat /etc/os-release > "$e/os-release.txt" 2>/dev/null || true
  nproc > "$e/nproc.txt"
  { cat /sys/fs/cgroup/memory.max; cat /sys/fs/cgroup/cpu.max; } > "$e/cgroup.txt" 2>/dev/null || true
  {
    echo "commit $(git -C "$repo" rev-parse HEAD)"
    echo "dirty $(git -C "$repo" status --porcelain | wc -l)"
    printf 'provider %s\nvm_size %s\nnote %s\n' "$SPARQ_BENCH_PROVIDER" "$SPARQ_BENCH_VM_SIZE" "$note"
    toolchain_versions
  } > "$e/toolchains.txt" 2>&1
  uptime > "$e/uptime-start.txt"
  ps -eo pid,pcpu,pmem,rss,etime,comm --sort=-pcpu | sed -n '1,25p' > "$e/processes-start.txt"
}

stamp_build() {
  local dirty
  SPARQ_BENCH_BUILD_COMMIT=$(git rev-parse HEAD)
  dirty=$(git status --porcelain)
  SPARQ_BENCH_BUILD_DIRTY=false
  if [[ -n $dirty ]]; then SPARQ_BENCH_BUILD_DIRTY=true; fi
  export SPARQ_BENCH_BUILD_COMMIT SPARQ_BENCH_BUILD_DIRTY
}

bench_bin="$repo/target/release/examples/paper_bench"
phase_noir_build() {
  cd "$repo"
  if [[ $install == yes ]]; then install_toolchains; fi
  mkdir -p "$crs"
  export CARGO_TARGET_DIR="$repo/target"
  stamp_build
  cargo build --locked --release -p sparq-zk-query --example paper_bench
  toolchain_versions > "$out/env/noir-toolchains.txt"
  sha256sum "$bench_bin" > "$out/noir/binaries.sha256.txt"
  npm ci --ignore-scripts --prefix js/zk-query
  node js/zk-query/scripts/build.mjs
  # Prepares and checks the pinned catalogue programs.
  node js/zk-query/scripts/build-circuits.mjs --cache "$tools/catalogue-cache"
}

# Rust proof runs use all available cores by default. The Node catalogue
# harness supplies its own one-thread defaults.
threads=${SPARQ_BENCH_THREADS:-$(nproc)}
summarize_noir() {
  local name=$1
  if [[ -f $out/noir/$name.jsonl ]]; then
    "$bench_bin" summarize "$out/noir/$name.jsonl" --out "$out/noir/$name.summary.json" \
      --md "$out/noir/$name.summary.md"
  fi
}

noir_suite() { # suite reps [extra args]
  local suite=$1 count=$2 status=0
  shift 2
  HARDWARE_CONCURRENCY=$threads RAYON_NUM_THREADS=$threads "$bench_bin" --suite "$suite" \
    --reps "$count" --run-id "$suite" --out "$out/noir/$suite.jsonl" --resume "$@" || status=$?
  summarize_noir "$suite" || { if ((status == 0)); then status=1; fi; }
  return "$status"
}

phase_controls() {
  local suite status=0
  for suite in issuer-scoped issuer-scoped-capacity; do
    "$bench_bin" manifest --suite "$suite" --out "$out/noir/$suite.manifest.json" || status=$?
  done
  noir_suite issuer-scoped "$reps" --crs "$crs" --compile-once --node-verify || status=$?
  noir_suite issuer-scoped-capacity 1 --host-only || status=$?
  return "$status"
}

phase_catalogue_node() {
  local status=0
  node "$repo/js/zk-query/scripts/paper-bench.mjs" --backend native --reps "$reps" \
    --out "$out/noir/node-native.jsonl" --resume || status=$?
  summarize_noir node-native || { if ((status == 0)); then status=1; fi; }
  return "$status"
}

zkvm_target="$repo/zk/sparql-evaluator/target"
sweep_bin="$zkvm_target/release/examples/paper_sweep"
authrdf_dir="$artifacts/guest-v6"
exact_dir="$artifacts/guest-exact"
retained_q1u="$artifacts/retained-q1u-n1"
driver_path="$artifacts/vcq-authenticated-genuine-path.txt"

phase_zkvm_build() {
  cd "$repo"
  export CARGO_TARGET_DIR="$zkvm_target"
  stamp_build
  local -a cargo_args=(--locked --release --manifest-path zk/sparql-evaluator/Cargo.toml -p sparq-proved-evaluator)
  cargo build "${cargo_args[@]}" --features phase-cycles \
    --example paper_sweep --example export_authrdf_guest --example export_guest
  local driver
  driver=$(cargo test "${cargo_args[@]}" --features phase-cycles,vcq-authenticated \
    --test vcq_authenticated_genuine --no-run --message-format=json | python3 -c '
import json, sys

paths = []
for line in sys.stdin:
    item = json.loads(line)
    if (item["reason"] == "compiler-artifact" and
            item["target"]["name"] == "vcq_authenticated_genuine" and item.get("executable")):
        paths.append(item["executable"])
if len(paths) != 1:
    sys.exit("expected a single vcq_authenticated_genuine executable from cargo")
print(paths[0])
')
  mkdir -p "$artifacts"
  printf '%s\n' "$driver" > "$driver_path"
  "$zkvm_target/release/examples/export_authrdf_guest" "$authrdf_dir"
  "$zkvm_target/release/examples/export_guest" "$exact_dir"
  cp "$authrdf_dir/pin.json" "$out/zkvm/guest-pin.json"
  cp "$exact_dir/pin.json" "$out/zkvm/guest-exact-pin.json"
  python3 - "$out/zkvm/guest-pin.json" "$expected_image" > "$out/zkvm/guest-image.json" <<'PIN'
import json, struct, sys
with open(sys.argv[1]) as pin:
    observed = struct.pack('<8I', *json.load(pin)['image_id']).hex()
expected = sys.argv[2] or None
print(json.dumps(dict(image_id_hex=observed, expected_image_id_hex=expected,
                      matches_expected=None if expected is None else observed == expected)))
PIN
  sha256sum "$sweep_bin" "$zkvm_target/release/examples/export_authrdf_guest" \
    "$zkvm_target/release/examples/export_guest" "$driver" "${RISC0_SERVER_PATH:-r0vm}" \
    > "$out/zkvm/binaries.sha256.txt"
}

phase_matched() {
  local budget=$1 unit=$2 count=$3
  local -a retain=()
  mkdir -p "$out/zkvm/matched"
  if [[ $unit == q1u-n1 && ! -e $retained_q1u ]]; then
    mkdir -p "$artifacts"
    retain=(--retain "$retained_q1u")
  fi
  "$sweep_bin" --set matched --only "$unit" --suite eddsa --mode hidden \
    --prove "$count" --timeout-seconds "$budget" "${retain[@]}" > "$out/zkvm/matched/$unit.jsonl"
}

phase_role_issuers() {
  local status=0
  noir_suite issuer-signing 5 || status=$?
  "$sweep_bin" --set roles --reps 5 > "$out/zkvm/roles-issuer.jsonl" || status=$?
  return "$status"
}

phase_role_circuit_revealed() {
  local name=issuer-scoped-revealed status=0
  local cases=e2-q1-covering-returned-n2,e2-q1-covering-clean-n2
  cases+=,e2-q1-select-covering-returned-n2,e2-q1-select-covering-clean-n2
  HARDWARE_CONCURRENCY=$threads RAYON_NUM_THREADS=$threads "$bench_bin" --suite issuer-scoped \
    --signature-mode revealed --case "$cases" --reps "$reps" --run-id "$name" \
    --out "$out/noir/$name.jsonl" --resume --crs "$crs" --compile-once --node-verify || status=$?
  summarize_noir "$name" || { if ((status == 0)); then status=1; fi; }
  return "$status"
}

phase_role_verifier() {
  local budget=$1 mode=$2
  local -a proof=(--prove 1 --n 1 --timeout-seconds "$budget")
  if [[ $mode == hidden && -s $retained_q1u/answer.json && -s $retained_q1u/request.json &&
    -s $retained_q1u/credential-count.json ]]; then
    proof=(--proof-dir "$retained_q1u")
  fi
  "$sweep_bin" --set roles --mode "$mode" --reps 5 "${proof[@]}" > "$out/zkvm/roles-$mode.jsonl"
}

phase_receipt() {
  local budget=$1 case_id=$2 record_dir="$out/zkvm/receipts/$2" attempt driver status=0
  read -r driver < "$driver_path"
  mkdir -p "$artifacts/receipts" "$record_dir"
  attempt=$(mktemp -d "$artifacts/receipts/$case_id.XXXXXX")
  python3 "$repo/zk/sparql-evaluator/scripts/paper_receipt_evidence.py" \
    --only "$case_id" --sweep "$sweep_bin" --driver "$driver" \
    --authrdf-artifacts "$authrdf_dir" --exact-artifacts "$exact_dir" --out "$attempt/$case_id" \
    --timeout-seconds "$budget" > "$record_dir/evidence.jsonl" || status=$?
  if [[ -f $attempt/$case_id/driver.log ]]; then
    tail -c 4096 "$attempt/$case_id/driver.log" > "$record_dir/driver.tail.txt"
  fi
  return "$status"
}

phase_sweep() {
  local name=$1
  shift
  "$sweep_bin" "$@" > "$out/zkvm/$name.jsonl"
}

phase_summary() {
  uptime > "$out/env/uptime-end.txt"
  du -sh "$out" > "$out/env/output-size.txt"
}

# One schedule drives both the resolved plan and execution. Repeated phases
# have independent timeouts and checkpoints for each unit.
# For a proof step, supply the inner timeout before the command and its arguments.
campaign() {
  local step=$1 unit noir_ids=E7,E8,E9,E12,E13,E14,E15
  "$step" env "$noir_ids" env 120 phase_env
  "$step" noir-build "$noir_ids" noir-build 7200 phase_noir_build
  "$step" e7-controls E7 e7-controls 14400 phase_controls
  "$step" e8-circuit E8 e8-circuit 10800 noir_suite running-example "$reps" --crs "$crs" --compile-once --node-verify
  "$step" e9-negative E9 e9-negative 3600 noir_suite issuer-scoped-negative 1 --crs "$crs"
  "$step" zkvm-build E8,E12,E14 zkvm-build 7200 phase_zkvm_build
  for unit in q1u-n1 q2-n1 q4-n1; do
    "$step" e8-zkvm-n1 E8 "matched-$unit" proof "$zkvm_unit_budget_n1" phase_matched "$unit" "$zkvm_reps_n1"
  done
  "$step" e14-roles E14 e14-roles-issuers 300 phase_role_issuers
  "$step" e14-roles E14 e14-roles-circuit-revealed 3600 phase_role_circuit_revealed
  "$step" e14-roles E14 e14-roles-hidden proof "$zkvm_unit_budget_n1" phase_role_verifier hidden
  "$step" e14-roles E14 e14-roles-revealed proof "$zkvm_unit_budget_revealed" phase_role_verifier revealed
  "$step" e12-catalogue E12 e12-catalogue-node 9000 phase_catalogue_node
  "$step" e12-catalogue E12 e12-catalogue-corpus 3600 "$bench_bin" corpus \
    --case-timeout 120 --resume --out "$out/noir/corpus.json"
  "$step" e13-scaling E13 e13-scaling 10800 noir_suite scaling 1 --crs "$crs" \
    --prove-upto-log2 "${SPARQ_BENCH_PROVE_UPTO_LOG2:-22}" --pinned-crs-only
  for unit in q1u-n2 q2-n2 q4-n2; do
    "$step" e8-zkvm-n2 E8 "matched-$unit" proof "$zkvm_unit_budget_n2" phase_matched "$unit" "$zkvm_reps_n24"
  done
  "$step" e12-coverage E12 e12-coverage 1800 phase_sweep coverage --set coverage --execute
  "$step" e15-universal E15 e15-universal 1800 noir_suite issuer-scoped-universal 1 --crs "$crs" --compile-once --node-verify
  "$step" zkvm-executor '' zkvm-executor-main 7200 phase_sweep executor-main --set main --execute --phases
  "$step" zkvm-executor '' zkvm-executor-scoped 3600 phase_sweep executor-scoped --set scoped --execute --phases
  for unit in q1u-n4 q2-n4 q4-n4; do
    "$step" e8-zkvm-n4 E8 "matched-$unit" proof "$zkvm_unit_budget_n4" phase_matched "$unit" "$zkvm_reps_n24"
  done
  for unit in ask-false-holder-declared ask-true-verifier-agreed construct-holder-declared \
    construct-verifier-agreed select-bag-holder-declared select-bag-row-bound \
    ask-false-payment-verifier-agreed ask-false-payment-holder-declared; do
    "$step" e12-receipts E12 "receipt-$unit" proof "$zkvm_unit_budget_receipt" phase_receipt "$unit"
  done
  "$step" summary '' summary 300 phase_summary
}

step_budget() {
  if [[ $2 == proof ]]; then
    local proof_budget=$3
    echo "$((proof_budget + 60))"
  else
    local key=${1^^}
    key=SPARQ_BENCH_BUDGET_${key//-/_}
    local budget=${!key:-$2}
    [[ $budget =~ ^[1-9][0-9]{0,8}$ ]] || { echo "invalid $key: $budget" >&2; return 2; }
    echo "$budget"
  fi
}

plan_step() {
  local budget
  budget=$(step_budget "$3" "$4" "$5")
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$budget"
}

run_step() {
  local phase=$1 unit=$3 budget
  if [[ -z ${phases// /} || " $phases " == *" $phase "* ]]; then
    budget=$(step_budget "$unit" "$4" "$5")
    if [[ $4 == proof ]]; then
      run_phase "$phase" "$unit" "$budget" "$6" "$5" "${@:7}"
    else
      run_phase "$phase" "$unit" "$budget" "${@:5}"
    fi
  fi
}

# Validate the selection and budgets together before starting any command.
campaign plan_step | python3 -c '
import json, sys

selection, deadline, reserve, override, reps, n1, n24, provider, vm_size, *proof_budgets = sys.argv[1:]
selected = set(selection.split())
phases = {}
for line in sys.stdin:
    phase, evidence, unit, budget = line.rstrip("\n").split("\t")
    entry = phases.setdefault(phase, dict(phase=phase, evidence_ids=evidence.split(",") if evidence else [],
                                          budget_s=0, units=[]))
    entry["budget_s"] += int(budget)
    entry["units"].append(dict(unit=unit, budget_s=int(budget)))
if unknown := selected - phases.keys():
    sys.exit("unknown phase: " + ", ".join(sorted(unknown)))
plan = dict(deadline_epoch=int(deadline) or None, reserve_s=int(reserve), provider=provider, vm_size=vm_size,
            zkvm_unit_budget_s=int(override) if override else None,
            zkvm_unit_budgets_s=dict(zip(("n1", "n2", "n4", "receipt", "revealed"), map(int, proof_budgets))),
            reps=int(reps), zkvm_reps_n1=int(n1), zkvm_reps_n24=int(n24),
            phases=[entry for phase, entry in phases.items() if not selected or phase in selected])
json.dump(plan, sys.stdout, indent=2)
print()
' "$phases" "$deadline" "$reserve" "${zkvm_unit_budget:-}" "$reps" "$zkvm_reps_n1" "$zkvm_reps_n24" \
  "$provider" "$vm_size" "$zkvm_unit_budget_n1" "$zkvm_unit_budget_n2" "$zkvm_unit_budget_n4" \
  "$zkvm_unit_budget_receipt" "$zkvm_unit_budget_revealed" > "$out/campaign-plan.json"
if [[ $plan_only == yes ]]; then
  cat "$out/campaign-plan.json"
  exit 0
fi

export out repo note tools crs install bench_bin sweep_bin zkvm_target expected_image reps threads
export artifacts authrdf_dir exact_dir retained_q1u driver_path
export -f install_toolchains toolchain_versions phase_env stamp_build phase_noir_build summarize_noir noir_suite \
  phase_controls phase_catalogue_node phase_zkvm_build phase_matched phase_role_issuers phase_role_circuit_revealed \
  phase_role_verifier phase_receipt phase_sweep phase_summary
cd "$repo"
save_checkpoint
campaign run_step
log_progress campaign complete
save_checkpoint
