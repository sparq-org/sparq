#!/usr/bin/env bash
# Google Cloud benchmark run for the ESWC 2027 ZK SPARQL paper (GCP counterpart of the Azure
# wrapper on the harness branch). Runs bench/zk-paper/run-campaign.sh at FREEZE_COMMIT, alone on
# one dedicated VM, and copies the measurement records back to this Mac.
#
# Paste on the Mac (Terminal, any directory):
#
#   PROJECT=<gcp project id> bash <(curl -fsSL https://raw.githubusercontent.com/sparq-org/sparq/<sha>/bench/zk-paper/gcp-command.sh)
#
# What it does, in order (re-running the same command resumes where it stopped):
#   1. Dry run (no cloud writes): installs gcloud if it is missing, signs in if needed, checks the
#      project, its billing, the Compute Engine API, the vCPU quota and machine type in the zone,
#      that no benchmark VM, bucket or receipt exists, fetches FREEZE_COMMIT anonymously from
#      GitHub (as the VM will), picks the verified-issuer graph form and renders the VM payload.
#   2. Asks you to type LAUNCH (or set ASSUME_YES=1).
#   3. Live: creates a private results bucket and the VM. Teardown does not depend on this Mac:
#      the VM is created with --termination-time (launch + CAP_HOURS) and
#      --instance-termination-action=DELETE, so Compute Engine deletes the VM and its boot disk at
#      the cap even if this Mac sleeps, crashes or goes offline. The VM uploads a records archive
#      to the bucket after every campaign phase; this Mac polls it, and deletes the VM as soon as
#      the final archive is in. caffeinate keeps the Mac awake while the command runs.
#   4. Copies the evidence to ~/sparq-zk-paper-results/<freeze>-<launch id>/ and a .tar.gz beside
#      it, prints a short summary, then deletes the bucket (only after the local copy verifies).
#
# Variables:
#   PROJECT        required. The Google Cloud project to run in (billing enabled).
#   FREEZE_COMMIT  default f512aa70dd0b20ab883ad159724955cd51c08256 (the paper's freeze commit;
#                  it must contain bench/zk-paper/run-campaign.sh).
#   MACHINE_TYPE   default c3-standard-8.   ZONE  default europe-west2-a (London).
#   CAP_HOURS      default 24. Hard wall-clock cap; Compute Engine deletes the VM at the cap.
#   ISSUER_GRAPH   auto (default) | default | <IRI>, as in the Azure wrapper.
#   PHASES         optional run-campaign.sh --phases selection (comma- or space-separated phase
#                  names, campaign order). Empty (default) runs the whole campaign.
#   DRY_RUN_ONLY=1 stop after step 1.      ASSUME_YES=1  skip the LAUNCH prompt.
#   WORK_DIR       default ~/sparq-zk-paper-gcp.   RESULTS_DIR  default ~/sparq-zk-paper-results.
#   RESULTS_BUCKET use this existing bucket (objects under <launch id>/, kept after the run)
#                  instead of creating and deleting a per-launch bucket.
#   GCP_SA_KEY_B64 / GCP_SA_KEY_JSON  non-interactive mode (cloud sessions): a service-account
#                  key, base64 or raw JSON. It is written 0600 under STATE_DIR and activated in a
#                  private gcloud config; the user's own gcloud sign-in is not touched. The key needs
#                  Compute Instance Admin (v1), Service Account User on the default compute service
#                  account, and Storage Object Admin on RESULTS_BUCKET (set RESULTS_BUCKET with it).
set -euo pipefail

PROJECT=${PROJECT:-}
FREEZE_COMMIT=${FREEZE_COMMIT:-f512aa70dd0b20ab883ad159724955cd51c08256}
MACHINE_TYPE=${MACHINE_TYPE:-c3-standard-8}
ZONE=${ZONE:-europe-west2-a}
REGION=${ZONE%-*}
CAP_HOURS=${CAP_HOURS:-24}
ISSUER_GRAPH=${ISSUER_GRAPH:-auto}
PHASES=${PHASES:-}
WORK_DIR=${WORK_DIR:-$HOME/sparq-zk-paper-gcp}
RESULTS_DIR=${RESULTS_DIR:-$HOME/sparq-zk-paper-results}
STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/sparq-zk-paper-bench-gcp"
REPO_URL=https://github.com/sparq-org/sparq.git
VM=sparq-zk-paper-bench
IMAGE_PROJECT=ubuntu-os-cloud
IMAGE_FAMILY=ubuntu-2404-lts-amd64
DISK_GB=200
POLL_SECONDS=60

say() { printf '\n== %s\n' "$*"; }
die() { printf '\nSTOP: %s\n' "$*" >&2; exit 1; }
json() { python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$@"; }

[[ -n $PROJECT ]] || die 'set PROJECT to the Google Cloud project id'
[[ $FREEZE_COMMIT =~ ^[0-9a-fA-F]{40}$ ]] || die 'FREEZE_COMMIT must be a full 40-character commit'
FREEZE_COMMIT=$(printf '%s' "$FREEZE_COMMIT" | tr '[:upper:]' '[:lower:]')
[[ $PHASES =~ ^[a-z0-9,\ -]*$ ]] || die 'PHASES may hold only phase names, commas and spaces'
[[ $CAP_HOURS =~ ^[0-9]+$ && $CAP_HOURS -ge 2 && $CAP_HOURS -le 48 ]] || die 'CAP_HOURS must be 2..48'
mkdir -p "$STATE_DIR" "$WORK_DIR"

# ---------------------------------------------------------------- 1. dry run
say "Local tools"
for tool in python3 git curl tar; do command -v "$tool" >/dev/null || die "missing tool: $tool"; done
if ! command -v gcloud >/dev/null; then
  for sdk in "$HOME/google-cloud-sdk" /opt/homebrew/share/google-cloud-sdk /usr/local/share/google-cloud-sdk; do
    [[ -x $sdk/bin/gcloud ]] && export PATH="$sdk/bin:$PATH" && break
  done
fi
if ! command -v gcloud >/dev/null; then
  echo 'gcloud is missing: installing the Google Cloud CLI into ~/google-cloud-sdk'
  case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) sdk_arch=darwin-arm ;;
    Darwin-x86_64) sdk_arch=darwin-x86_64 ;;
    Linux-x86_64) sdk_arch=linux-x86_64 ;;
    Linux-aarch64) sdk_arch=linux-arm ;;
    *) die "no Google Cloud CLI build for $(uname -sm)" ;;
  esac
  [[ ! -e $HOME/google-cloud-sdk ]] || die "$HOME/google-cloud-sdk exists but has no bin/gcloud; move it aside"
  tmp=$(mktemp -d)
  curl --proto '=https' --tlsv1.2 -fsSL "https://dl.google.com/dl/cloudsdk/channels/rapid/downloads/google-cloud-cli-$sdk_arch.tar.gz" -o "$tmp/sdk.tar.gz"
  tar -xzf "$tmp/sdk.tar.gz" -C "$HOME"
  rm -rf "$tmp"
  "$HOME/google-cloud-sdk/install.sh" --quiet --usage-reporting=false --path-update=false --command-completion=false >/dev/null
  export PATH="$HOME/google-cloud-sdk/bin:$PATH"
  command -v gcloud >/dev/null || die 'gcloud install failed'
  echo "installed. To use gcloud later: export PATH=\"\$HOME/google-cloud-sdk/bin:\$PATH\""
fi
echo "ok: $(gcloud version 2>/dev/null | head -1), $(python3 --version), $(git --version)"
g() { gcloud --project "$PROJECT" --quiet "$@"; }

sa_mode=no
if [[ -n ${GCP_SA_KEY_B64:-}${GCP_SA_KEY_JSON:-} ]]; then
  sa_mode=yes
  [[ -n ${RESULTS_BUCKET:-} ]] || die 'service-account mode needs RESULTS_BUCKET (the key cannot create buckets)'
  export CLOUDSDK_CONFIG="$STATE_DIR/gcloud-config"
  mkdir -p "$CLOUDSDK_CONFIG"; chmod 700 "$CLOUDSDK_CONFIG"
  keyfile="$CLOUDSDK_CONFIG/sa-key.json"
  (umask 077; python3 -c 'import base64,os,sys
b = os.environ.get("GCP_SA_KEY_B64", "").strip()
sys.stdout.buffer.write(base64.b64decode(b) if b else os.environ["GCP_SA_KEY_JSON"].encode())' > "$keyfile") ||
    die 'GCP_SA_KEY_B64 does not decode'
  python3 -c 'import json,sys;k=json.load(open(sys.argv[1]));assert k["type"]=="service_account"' "$keyfile" 2>/dev/null ||
    die 'the key is not a service-account JSON key'
  gcloud auth activate-service-account --key-file "$keyfile" --quiet >/dev/null 2>&1 ||
    die 'gcloud refused the service-account key (revoked or deleted?)'
fi

say "Google Cloud project"
if [[ $sa_mode == yes ]]; then
  g compute project-info describe --format='value(name)' >/dev/null 2>&1 ||
    die "the service account cannot read Compute Engine in $PROJECT"
elif ! gcloud projects describe "$PROJECT" --format='value(projectId)' >/dev/null 2>&1; then
  echo "The signed-in gcloud account ($(gcloud config get-value account 2>/dev/null)) cannot see $PROJECT. Opening the browser sign-in:"
  gcloud auth login --brief < /dev/tty
  gcloud projects describe "$PROJECT" --format='value(projectId)' >/dev/null 2>&1 || die "this account cannot see project $PROJECT"
fi
account=$(gcloud config get-value account 2>/dev/null)
echo "account: $account   project: $PROJECT"
billing=$(gcloud billing projects describe "$PROJECT" --format='value(billingEnabled)' 2>/dev/null || echo unknown)
case $billing in
  True) ;;
  unknown) echo 'WARNING: could not read the billing state; Compute Engine refuses the launch if billing is off.' ;;
  *) die "billing is not enabled on $PROJECT (link the free-trial billing account in the console)" ;;
esac
if [[ $sa_mode == no ]]; then
  [[ -n $(g services list --enabled --filter='config.name=compute.googleapis.com' --format='value(config.name)') ]] ||
    die "the Compute Engine API is not enabled on $PROJECT (run: gcloud services enable compute.googleapis.com --project $PROJECT)"
fi
echo "ok: billing $billing; Compute Engine API $([[ $sa_mode == yes ]] && echo reachable || echo enabled)"

say "Existing benchmark state"
resume=no
if [[ ! -f $STATE_DIR/launch.json && -n ${RESULTS_BUCKET:-} ]]; then
  # A fresh machine (e.g. a new cloud container) resumes from the receipt the launch left in the bucket.
  label=$(g compute instances list --filter='labels.purpose=sparq-bench' --format='value(labels.launch)' | head -n 1)
  if [[ -n $label ]]; then
    for receipt in $(g storage ls "gs://$RESULTS_BUCKET/*/launch.json" 2>/dev/null); do
      id=$(basename "$(dirname "$receipt")")
      if [[ $(printf '%s' "$id" | tr '[:upper:]' '[:lower:]') == "$label" ]]; then
        g storage cp "$receipt" "$STATE_DIR/launch.json" >/dev/null && echo "Recovered launch receipt $id from the bucket."
        break
      fi
    done
  fi
fi
if [[ -f $STATE_DIR/launch.json ]]; then
  [[ $(json "$STATE_DIR/launch.json" freeze_commit) == "$FREEZE_COMMIT" ]] ||
    die "an active launch receipt for another commit exists in $STATE_DIR"
  resume=yes
  echo "An active launch for this freeze commit exists: resuming collection (no new launch)."
else
  existing=$(g compute instances list --filter='labels.purpose=sparq-bench' --format='value(name,zone.basename())')
  [[ -z $existing ]] || die "a purpose=sparq-bench VM already exists: $existing"
  echo 'ok: no benchmark VM, no receipt'
fi

if [[ $resume == no ]]; then
  say "Capacity: $MACHINE_TYPE in $ZONE"
  g compute machine-types describe "$MACHINE_TYPE" --zone "$ZONE" --format='value(name,guestCpus,memoryMb)' >/dev/null 2>&1 ||
    die "$MACHINE_TYPE is not offered in $ZONE (try ZONE=europe-west2-b or MACHINE_TYPE=n2-standard-8)"
  vcpus=$(g compute machine-types describe "$MACHINE_TYPE" --zone "$ZONE" --format='value(guestCpus)')
  family=$(printf '%s' "${MACHINE_TYPE%%-*}" | tr '[:lower:]' '[:upper:]')
  g compute regions describe "$REGION" --format=json > "$WORK_DIR/region.json"
  g compute project-info describe --format=json > "$WORK_DIR/project-info.json"
  python3 - "$WORK_DIR/region.json" "$WORK_DIR/project-info.json" "$family" "$vcpus" <<'PYQUOTA' ||
import json, sys
region, project, family, need = json.load(open(sys.argv[1])), json.load(open(sys.argv[2])), sys.argv[3], int(sys.argv[4])
quotas = {q['metric']: q for q in region.get('quotas', [])}
quotas.update({q['metric']: q for q in project.get('quotas', []) if q['metric'] == 'CPUS_ALL_REGIONS'})
metrics = ['CPUS_ALL_REGIONS', 'CPUS' if family in ('N1', 'E2') else family + '_CPUS']
ok = True
for metric in metrics:
    q = quotas.get(metric)
    free = None if q is None else q['limit'] - q['usage']
    print(f'{metric}: free vCPUs {free} (need {need})')
    ok = ok and free is not None and free >= need
raise SystemExit(0 if ok else 1)
PYQUOTA
    die "not enough vCPU quota for $MACHINE_TYPE in $REGION (try MACHINE_TYPE=n2-standard-8, or request a quota increase)"
  [[ $vcpus -le 8 ]] || echo "NOTE: $MACHINE_TYPE has $vcpus vCPUs; free-trial accounts are capped at 8."
fi

say "Freeze commit (anonymous fetch, as the VM does)"
checkout="$WORK_DIR/$FREEZE_COMMIT"
if [[ ! -f $checkout/.fetched ]]; then
  rm -rf "$checkout"; mkdir -p "$checkout"
  git -C "$checkout" init -q
  GIT_TERMINAL_PROMPT=0 git -C "$checkout" -c credential.helper= fetch -q --depth 1 "$REPO_URL" "$FREEZE_COMMIT" ||
    die "GitHub does not serve $FREEZE_COMMIT anonymously"
  git -C "$checkout" -c advice.detachedHead=false checkout -q FETCH_HEAD
  touch "$checkout/.fetched"
fi
[[ $(git -C "$checkout" rev-parse HEAD) == "$FREEZE_COMMIT" ]] || die 'checkout does not match the freeze commit'
for f in bench/zk-paper/run-campaign.sh crates/sparq-zk-query/examples/paper_bench.rs \
         zk/sparql-evaluator/host/examples/paper_sweep.rs; do
  [[ -f $checkout/$f ]] || die "the freeze commit lacks $f (it must contain the benchmark harness)"
done
echo "ok: $(git -C "$checkout" log -1 --format='%h %s')"

say "Verified-issuer graph form"
case $ISSUER_GRAPH in
  auto)
    graph=$(python3 - "$checkout/crates/sparq-zk-query/src" <<'PYGRAPH'
import pathlib, re, sys
for path in sorted(pathlib.Path(sys.argv[1]).rglob('*.rs')):
    m = re.search(r'pub const VERIFIED_ISSUERS:\s*&str\s*=\s*"([^"]+)"', path.read_text())
    if m: print(m.group(1)); break
PYGRAPH
)
    ;;
  default) graph='' ;;
  *) graph=$ISSUER_GRAPH ;;
esac
[[ $graph != *"'"* ]] || die 'ISSUER_GRAPH must not contain a quote'
if [[ -n $graph ]]; then echo "reserved graph: $graph"; else echo 'default graph (D65 fallback)'; fi

# ---------------------------------------------------------------- VM payload
render_payload() { # launch_id bucket deadline -> stdout
cat <<'STARTUP' | sed -e "s|@FREEZE_COMMIT@|$FREEZE_COMMIT|g" -e "s|@LAUNCH_ID@|$1|g" -e "s|@BUCKET@|$2|g" \
  -e "s|@DEADLINE@|$3|g" -e "s|@MACHINE_TYPE@|$MACHINE_TYPE|g" -e "s|@ZONE@|$ZONE|g" \
  -e "s|@ISSUER_GRAPH@|$graph|g" -e "s|@PHASES@|$PHASES|g" -e "s|@EXPECTED_IMAGE_ID@|${SPARQ_BENCH_EXPECTED_IMAGE_ID:-}|g"
#!/bin/bash
# Startup script: runs once per boot as root. The campaign starts only on the first boot.
set -euo pipefail
[[ ! -e /root/sparq-started ]] || exit 0
touch /root/sparq-started
cat > /root/publish-paper.sh <<'PUBLISH'
#!/bin/bash
# Pack the measurement records and upload them to the results bucket (metadata-server token).
set -euo pipefail
python3 - <<'PY_PUBLISH'
import hashlib, json, os, pathlib, tarfile, urllib.parse, urllib.request
root = pathlib.Path('/root/paper-results')
allowed = ['machine.json', 'packages.txt', 'plan.json', 'exit-status.txt', 'diagnostic-tail.txt']
bench = root / 'bench'
extra = sorted(f for f in bench.rglob('*') if f.is_file() and f.suffix in {'.jsonl', '.json', '.md', '.txt'}) if bench.exists() else []
with tarfile.open('/root/paper-transport.new', 'w:gz') as archive:
    for name in allowed:
        f = root / name
        if f.exists(): archive.add(f, arcname=name, recursive=False)
    for f in extra: archive.add(f, arcname=str(f.relative_to(root)), recursive=False)
os.replace('/root/paper-transport.new', '/root/paper-transport.tar.gz')
data = pathlib.Path('/root/paper-transport.tar.gz').read_bytes()
digest = hashlib.sha256(data).hexdigest()
direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
req = urllib.request.Request('http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token',
                             headers={'Metadata-Flavor': 'Google'})
with direct.open(req, timeout=15) as r: token = json.load(r)['access_token']
def put(name, body, kind):
    url = 'https://storage.googleapis.com/upload/storage/v1/b/@BUCKET@/o?' + urllib.parse.urlencode({'uploadType': 'media', 'name': '@LAUNCH_ID@/' + name})
    req = urllib.request.Request(url, data=body, method='POST', headers={'Authorization': 'Bearer ' + token, 'Content-Type': kind})
    with urllib.request.urlopen(req, timeout=300) as r: r.read()
put('paper-transport.tar.gz', data, 'application/gzip')
status = {'sha256': digest, 'bytes': len(data)}
exit_file = root / 'exit-status.txt'
if exit_file.exists(): status['exit_status'] = exit_file.read_text().strip()
put('transport-status.json', (json.dumps(status) + '\n').encode(), 'application/json')
PY_PUBLISH
PUBLISH
chmod 700 /root/publish-paper.sh
cat > /root/sparq-paper-run.sh <<'SPARQ_RUN'
#!/bin/bash
exec > /var/log/sparq-paper.log 2>&1
set -euo pipefail
export HOME=/root
deadline=@DEADLINE@
freeze=@FREEZE_COMMIT@
out=/root/paper-results
mkdir -p "$out"
con() { printf '%s\n' "$*" > /dev/ttyS0 2>/dev/null || true; }
publish_main() { local i; for i in 1 2 3; do bash /root/publish-paper.sh && return 0; sleep 20; done; return 1; }
finish() {
  local status=$?
  trap - EXIT
  printf '%s\n' "$status" > "$out/exit-status.txt"
  tail -c 2048 /var/log/sparq-paper.log > "$out/diagnostic-tail.txt" || true
  publish_main || con 'MAIN_CHECKPOINT_FAILED'
  con "SPARQ_RUN_FINISHED rc=$status"
  sync
  exit "$status"
}
trap finish EXIT
printf '{"status":"initialising","environment":"canonical","commit":"%s","launch_id":"@LAUNCH_ID@"}\n' "$freeze" > "$out/plan.json"
publish_main
con "SPARQ_PAPER_BOOT freeze=$freeze deadline=$deadline"
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y git build-essential pkg-config libssl-dev clang python3 python3-pip python3-venv curl tar gzip time util-linux xz-utils
curl --proto '=https' --tlsv1.2 --fail --location --retry 3 https://static.rust-lang.org/rustup/archive/1.28.2/x86_64-unknown-linux-gnu/rustup-init -o /root/rustup-init
echo '20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c  /root/rustup-init' | sha256sum --check --strict
chmod 700 /root/rustup-init
/root/rustup-init -y --default-toolchain none
source /root/.cargo/env
export PATH="/root/.cargo/bin:$PATH"
git clone --filter=blob:none --no-checkout https://github.com/sparq-org/sparq.git /root/sparq
cd /root/sparq
git fetch origin "$freeze"
git checkout --detach "$freeze"
test "$(git rev-parse HEAD)" = "$freeze"
export RISC0_BUILD_LOCKED=1
unset RISC0_DEV_MODE
tool_root=/root/sparq-risc0-3.0.6
mkdir -p "$tool_root/bin" "$tool_root/home/toolchains/v1.97.0-rust-x86_64-unknown-linux-gnu"
curl --fail --location --retry 3 https://github.com/risc0/risc0/releases/download/v3.0.6/cargo-risczero-x86_64-unknown-linux-gnu.tgz -o "$tool_root/cli.tgz"
curl --fail --location --retry 3 https://github.com/risc0/rust/releases/download/r0.1.97.0/rust-toolchain-x86_64-unknown-linux-gnu.tar.gz -o "$tool_root/rust.tar.gz"
echo "615d961bfb81d318db5071d7548389c850e324ac7f421c075176daf26082a60a  $tool_root/cli.tgz" | sha256sum --check --strict
echo "100b597d605b706bec94e1d32bfaaf5851df8d75173f986d4b56a3e90916be53  $tool_root/rust.tar.gz" | sha256sum --check --strict
tar -xzf "$tool_root/cli.tgz" -C "$tool_root/bin"
tar -xzf "$tool_root/rust.tar.gz" -C "$tool_root/home/toolchains/v1.97.0-rust-x86_64-unknown-linux-gnu"
printf '[default_versions]\nrust = "1.97.0"\n' > "$tool_root/home/settings.toml"
export PATH="$tool_root/bin:$PATH"
export RISC0_HOME="$tool_root/home"
export RISC0_SERVER_PATH="$tool_root/bin/r0vm"
python3 - "$out" "$freeze" "$deadline" <<'PY'
import json, os, pathlib, platform, subprocess, sys, urllib.request
direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
def md(path):
    req = urllib.request.Request('http://metadata.google.internal/computeMetadata/v1/instance/' + path, headers={'Metadata-Flavor': 'Google'})
    with direct.open(req, timeout=15) as r: return r.read().decode().strip()
def run(*args): return subprocess.check_output(args, text=True).strip()
machine_type, zone = md('machine-type').rsplit('/', 1)[-1], md('zone').rsplit('/', 1)[-1]
cpu = json.loads(run('lscpu', '--json'))
fields = {e['field'].rstrip(':'): e['data'] for e in cpu['lscpu']}
assert machine_type == '@MACHINE_TYPE@' and zone == '@ZONE@', (machine_type, zone)
assert fields['Architecture'] == 'x86_64' and os.cpu_count() >= 2
record = dict(environment='canonical', provider='GCP', vm_size=machine_type, region=zone,
              cpu_platform=md('cpu-platform'), image=md('image'), cpu_model=fields.get('Model name'), cpu=cpu,
              commit=sys.argv[2], deadline_epoch=int(sys.argv[3]), launch_id='@LAUNCH_ID@',
              core_count=os.cpu_count(), memory=pathlib.Path('/proc/meminfo').read_text(),
              os=platform.platform(), rustc=run('rustc', '-Vv'), r0vm=run('r0vm', '--version'))
pathlib.Path(sys.argv[1], 'machine.json').write_text(json.dumps(record, indent=2) + '\n')
PY
dpkg -l > "$out/packages.txt"
printf '{"status":"running","environment":"canonical","commit":"%s","launch_id":"@LAUNCH_ID@"}\n' "$freeze" > "$out/plan.json"
publish_main
# The whole measurement campaign lives at the freeze commit; one phase at a time.
SPARQ_BENCH_MACHINE_NOTE='GCP @MACHINE_TYPE@ @ZONE@, dedicated VM, campaign alone on the box' \
phases='@PHASES@'
SPARQ_BENCH_TOOLS=/root/sparq-zk-paper-tools SPARQ_BENCH_ISSUER_GRAPH='@ISSUER_GRAPH@' \
  bash bench/zk-paper/run-campaign.sh --out "$out/bench" --deadline "$deadline" --install-toolchains \
  ${phases:+--phases "$phases"} \
  --provider GCP --vm-size @MACHINE_TYPE@ \
  --checkpoint 'bash /root/publish-paper.sh' --expected-image-id '@EXPECTED_IMAGE_ID@'
printf '{"status":"finished","environment":"canonical","commit":"%s","launch_id":"@LAUNCH_ID@"}\n' "$freeze" > "$out/plan.json"
SPARQ_RUN
nohup /bin/bash /root/sparq-paper-run.sh </dev/null >/var/log/sparq-paper-launch.log 2>&1 &
STARTUP
}

say "VM payload"
if [[ -n ${RESULTS_BUCKET:-} ]]; then results_plan="gs://$RESULTS_BUCKET/<launch id>/ (existing bucket, kept)"
else results_plan="gs://<project>-sparq-zk-<launch id> (uniform access, 30-day delete rule, deleted after copy)"; fi
render_payload preview preview-bucket 0 > "$WORK_DIR/startup-preview.sh"
bash -n "$WORK_DIR/startup-preview.sh" || die 'the rendered VM payload does not parse'
! grep -q '@[A-Z_]*@' "$WORK_DIR/startup-preview.sh" || die 'the VM payload has an unfilled placeholder'
echo "ok: payload parses ($WORK_DIR/startup-preview.sh)"
cat <<PLAN
Plan: $MACHINE_TYPE in $ZONE, $IMAGE_FAMILY, ${DISK_GB} GB pd-balanced boot disk, label purpose=sparq-bench. Phases: ${PHASES:-all}.
      Compute Engine deletes the VM at launch + ${CAP_HOURS} h (--termination-time, action DELETE).
      Results: $results_plan;
      the VM's service account needs object access to that bucket only.
PLAN
if [[ -n ${RESULTS_BUCKET:-} ]]; then
  g storage ls "gs://$RESULTS_BUCKET" >/dev/null 2>&1 || die "cannot list gs://$RESULTS_BUCKET"
  echo "ok: gs://$RESULTS_BUCKET is readable"
fi

if [[ ${DRY_RUN_ONLY:-0} == 1 ]]; then say 'Dry run complete (DRY_RUN_ONLY=1). Nothing was created.'; exit 0; fi

# ---------------------------------------------------------------- 2. go
if [[ $resume == no && ${ASSUME_YES:-0} != 1 ]]; then
  say "Ready to start the billable run: $MACHINE_TYPE in $ZONE, ${CAP_HOURS} h cap, commit $FREEZE_COMMIT"
  printf 'Type LAUNCH to continue: '
  read -r answer < /dev/tty
  [[ $answer == LAUNCH ]] || die 'not launched'
fi

# ---------------------------------------------------------------- 3. live
if command -v caffeinate >/dev/null; then caffeinate -dims -w $$ & fi

if [[ $resume == no ]]; then
  launch_id=$(date -u +%Y%m%dT%H%M%SZ)
  if [[ -n ${RESULTS_BUCKET:-} ]]; then own_bucket=no; bucket=$RESULTS_BUCKET
  else own_bucket=yes; bucket=$(printf '%s-sparq-zk-%s' "$PROJECT" "$launch_id" | tr '[:upper:]' '[:lower:]' | cut -c1-63); fi
  now=$(date -u +%s)
  cap=$(( now + CAP_HOURS * 3600 ))
  deadline=$(( cap - 1200 ))  # the campaign plans to finish 20 min before Compute Engine deletes the VM
  termination=$(python3 -c 'import datetime,sys;print(datetime.datetime.fromtimestamp(int(sys.argv[1]),datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"))' "$cap")
  sa=$(g compute project-info describe --format='value(defaultServiceAccount)')
  [[ $sa == *@* ]] || die 'no default compute service account in this project'
  render_payload "$launch_id" "$bucket" "$deadline" > "$STATE_DIR/startup.sh"
  bash -n "$STATE_DIR/startup.sh"
  python3 - "$STATE_DIR/launch.json" <<PYRECEIPT
import json, sys
json.dump(dict(freeze_commit="$FREEZE_COMMIT", launch_id="$launch_id", project="$PROJECT", zone="$ZONE",
               vm="$VM", machine_type="$MACHINE_TYPE", bucket="$bucket", own_bucket="$own_bucket",
               prefix="$launch_id/", deadline_epoch=$deadline,
               cap_epoch=$cap, termination_time="$termination", account="$account"),
          open(sys.argv[1], 'w'), indent=2)
PYRECEIPT
  if [[ $own_bucket == yes ]]; then
    say "Results bucket gs://$bucket"
    g storage buckets create "gs://$bucket" --location "$REGION" --uniform-bucket-level-access --public-access-prevention
    printf '{"rule":[{"action":{"type":"Delete"},"condition":{"age":30}}]}\n' > "$STATE_DIR/lifecycle.json"
    g storage buckets update "gs://$bucket" --lifecycle-file "$STATE_DIR/lifecycle.json" >/dev/null
    g storage buckets add-iam-policy-binding "gs://$bucket" --member "serviceAccount:$sa" --role roles/storage.objectAdmin >/dev/null
  fi
  g storage cp "$STATE_DIR/launch.json" "gs://$bucket/$launch_id/launch.json" >/dev/null
  say "Launching $VM (Compute Engine deletes it at $termination)"
  g compute instances create "$VM" --zone "$ZONE" --machine-type "$MACHINE_TYPE" \
    --image-project "$IMAGE_PROJECT" --image-family "$IMAGE_FAMILY" \
    --boot-disk-size "${DISK_GB}GB" --boot-disk-type pd-balanced --boot-disk-auto-delete \
    --labels "purpose=sparq-bench,launch=$(printf '%s' "$launch_id" | tr '[:upper:]' '[:lower:]')" \
    --service-account "$sa" --scopes https://www.googleapis.com/auth/devstorage.read_write \
    --termination-time "$termination" --instance-termination-action DELETE \
    --metadata-from-file startup-script="$STATE_DIR/startup.sh"
  g compute instances describe "$VM" --zone "$ZONE" --format='value(scheduling.terminationTime,scheduling.instanceTerminationAction)'
fi

launch_id=$(json "$STATE_DIR/launch.json" launch_id)
bucket=$(json "$STATE_DIR/launch.json" bucket)
own_bucket=$(json "$STATE_DIR/launch.json" own_bucket)
obj="gs://$bucket/$launch_id"
cap=$(json "$STATE_DIR/launch.json" cap_epoch)
src="$STATE_DIR/collected/$launch_id"
mkdir -p "$src"
say "Collecting (launch $launch_id). Polls every ${POLL_SECONDS}s until the campaign ends or the cap; Ctrl-C and re-run to resume."
vm_alive() { [[ -n $(g compute instances list --filter="name=$VM AND labels.purpose=sparq-bench" --format='value(name)' 2>/dev/null) ]]; }
last=''
collect_status=1
while :; do
  if g storage cp "$obj/transport-status.json" "$src/transport-status.json.new" >/dev/null 2>&1; then
    digest=$(json "$src/transport-status.json.new" sha256)
    if [[ $digest != "$last" ]] && g storage cp "$obj/paper-transport.tar.gz" "$src/transport.tar.gz.new" >/dev/null 2>&1 &&
       [[ $(python3 -c 'import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$src/transport.tar.gz.new") == "$digest" ]]; then
      mv "$src/transport.tar.gz.new" "$src/paper-transport.tar.gz"
      mv "$src/transport-status.json.new" "$src/transport-status.json"
      last=$digest
      rm -rf "$src/latest"; mkdir -p "$src/latest"; tar -xzf "$src/paper-transport.tar.gz" -C "$src/latest"
      printf '%s  checkpoint %s  %s\n' "$(date '+%H:%M')" "${digest:0:12}" \
        "$(tail -n 1 "$src/latest/bench/progress.jsonl" 2>/dev/null | cut -c1-120)"
    fi
    if [[ -f $src/transport-status.json ]] && python3 -c 'import json,sys;sys.exit(0 if "exit_status" in json.load(open(sys.argv[1])) else 1)' "$src/transport-status.json"; then
      collect_status=$(json "$src/transport-status.json" exit_status)
      echo "Campaign finished on the VM (exit $collect_status)."
      break
    fi
  fi
  if (( $(date -u +%s) > cap + 600 )) || ! vm_alive; then
    echo 'The VM is gone (cap reached or deleted); keeping the last checkpoint.'
    break
  fi
  sleep "$POLL_SECONDS"
done

say "Teardown"
if vm_alive; then g compute instances delete "$VM" --zone "$ZONE" --delete-disks=all; fi
for _ in $(seq 1 30); do vm_alive || break; sleep 10; done
vm_alive && die "the VM still exists; delete it in the console (Compute Engine > VM instances)"
echo 'ok: VM deleted'

# ---------------------------------------------------------------- 4. results
[[ -f $src/paper-transport.tar.gz ]] || die "no checkpoint was collected; the bucket gs://$bucket is kept for inspection"
dest="$RESULTS_DIR/$FREEZE_COMMIT-$launch_id"
mkdir -p "$RESULTS_DIR"
rm -rf "$dest"; mkdir -p "$dest"
tar -xzf "$src/paper-transport.tar.gz" -C "$dest"
cp "$src/transport-status.json" "$dest/transport-status.json"
cp "$STATE_DIR/launch.json" "$dest/launch-receipt.json"
(cd "$RESULTS_DIR" && tar -czf "$FREEZE_COMMIT-$launch_id.tar.gz" "$FREEZE_COMMIT-$launch_id")
say 'Summary'
python3 - "$dest" <<'PYSUM'
import json, pathlib, sys
root = pathlib.Path(sys.argv[1])
print('transport:', (root / 'transport-status.json').read_text().strip())
progress = root / 'bench' / 'progress.jsonl'
if progress.exists():
    for line in progress.read_text().splitlines():
        r = json.loads(line)
        if r.get('status') in ('finished', 'skipped_no_time', 'complete'):
            print(f"  {r.get('phase', ''):<26} {r['status']:<16} exit={r.get('exit_status', '')}")
print('records:', sum(1 for _ in root.rglob('*.jsonl')), 'jsonl files under', root)
PYSUM
if [[ $own_bucket == yes ]]; then
  g storage rm --recursive "gs://$bucket" >/dev/null 2>&1 || echo "NOTE: could not delete gs://$bucket (it self-deletes in 30 days)"
else
  g storage cp -r "$dest" "$obj/collected" >/dev/null 2>&1 || true
  echo "Bucket copy kept: $obj/"
fi
mkdir -p "$STATE_DIR/history/$launch_id"
mv "$STATE_DIR/launch.json" "$STATE_DIR/history/$launch_id/launch.json"
echo
echo "Results: $dest"
echo "Archive: $RESULTS_DIR/$FREEZE_COMMIT-$launch_id.tar.gz  (upload this to the project)"
exit "$collect_status"
