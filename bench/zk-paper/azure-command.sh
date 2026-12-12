#!/usr/bin/env bash
# Canonical Azure Standard_D8s_v5 benchmark run for the ESWC 2027 ZK SPARQL paper.
#
# Paste on the Mac (Terminal, any shell), after `az login` to the right subscription:
#
#   FREEZE_COMMIT=<40-hex sha> bash azure-command.sh   (or fetch it by commit from GitHub raw)
#
# What it does, in order (re-running the same command resumes where it stopped):
#   1. Dry run (no Azure writes): checks local tools, Python TLS, the signed-in subscription,
#      DSv5 quota and SKU availability in uksouth, that no benchmark group or receipt exists,
#      fetches the launcher at FREEZE_COMMIT anonymously from GitHub (as the VM will), picks the
#      verified-issuer graph form, and runs the launcher's and collector's own dry runs.
#   2. Asks you to type LAUNCH (or set ASSUME_YES=1).
#   3. Live: deletion proof of the off-VM backstop (unless a valid proof for these script bytes
#      exists), then the VM launch, then continuous collection over the serial console until the
#      campaign finishes or the 24 h cap. The collector deletes the resource group (GET 404),
#      the custom roles and the deployment record. If this Mac sleeps, crashes or loses network,
#      the independent Logic App deletes the group at the cap and the VM auto-shutdown also fires;
#      nothing is left running. caffeinate keeps the Mac awake while the command runs.
#   4. Copies the collected evidence to ~/sparq-zk-paper-results/<freeze>-<launch id>/ and a
#      .tar.gz beside it, and prints a short summary.
#
# Variables:
#   FREEZE_COMMIT  required. The harness-branch commit that contains main at the cut-off
#                  (bench/zk-paper/ must exist in it).
#   ISSUER_GRAPH   auto (default): the reserved verified-issuer graph IRI if the freeze commit
#                  defines one (VERIFIED_ISSUERS in crates/sparq-zk-query/src), otherwise the
#                  default-graph form (D65 fallback). Set "default" to force the fallback, or an IRI.
#   DRY_RUN_ONLY=1 stop after step 1.      ASSUME_YES=1  skip the LAUNCH prompt.
#   WORK_DIR       where the launcher checkout lives (default ~/sparq-zk-paper-azure).
#   RESULTS_DIR    where results are copied (default ~/sparq-zk-paper-results).
set -euo pipefail

FREEZE_COMMIT=${FREEZE_COMMIT:-}
ISSUER_GRAPH=${ISSUER_GRAPH:-auto}
WORK_DIR=${WORK_DIR:-$HOME/sparq-zk-paper-azure}
RESULTS_DIR=${RESULTS_DIR:-$HOME/sparq-zk-paper-results}
REPO_URL=https://github.com/sparq-org/sparq.git
REGION=uksouth
VM_SIZE=Standard_D8s_v5
STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/sparq-zk-paper-bench-azure"

say() { printf '\n== %s\n' "$*"; }
die() { printf '\nSTOP: %s\n' "$*" >&2; exit 1; }

[[ $FREEZE_COMMIT =~ ^[0-9a-fA-F]{40}$ ]] || die 'set FREEZE_COMMIT to the full 40-character freeze commit'
FREEZE_COMMIT=$(printf '%s' "$FREEZE_COMMIT" | tr '[:upper:]' '[:lower:]')

# ---------------------------------------------------------------- 1. dry run
say "Local tools"
for tool in az python3 git ssh-keygen curl tar; do
  command -v "$tool" >/dev/null || die "missing tool: $tool"
done
python3 - <<'PYVER' || die 'python3 3.8 or later is required'
import sys; assert sys.version_info >= (3, 8)
PYVER
# The launcher talks to ARM with urllib: Python must trust the system's TLS roots.
python3 - <<'PYTLS' || die 'python3 cannot reach https://management.azure.com with verified TLS (reason above; python.org installs: run "Install Certificates.command")'
import urllib.error, urllib.request
try:
    urllib.request.urlopen('https://management.azure.com/', timeout=30)
except urllib.error.HTTPError:
    pass  # any HTTP status means the TLS chain verified
except Exception as error:
    raise SystemExit('reason: ' + str(getattr(error, 'reason', error)))
PYTLS
echo "ok: az $(az version --query '"azure-cli"' --output tsv 2>/dev/null), $(python3 --version), $(git --version)"

say "Azure subscription"
az account show --output none 2>/dev/null || die 'not signed in: run az login (and az account set --subscription ...)'
subscription=$(az account show --query id --output tsv)
az account show --query '{name:name, id:id, state:state, user:user.name}' --output table
[[ $(az account show --query state --output tsv) == Enabled ]] || die 'subscription is not Enabled'
az_s() { az "$@" --subscription "$subscription" --only-show-errors; }

say "Existing benchmark state"
resume=no
if [[ -f $STATE_DIR/launch.json ]]; then
  receipt_freeze=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["freeze_commit"])' "$STATE_DIR/launch.json")
  [[ $receipt_freeze == "$FREEZE_COMMIT" ]] || die "an active launch receipt for another commit ($receipt_freeze) exists in $STATE_DIR"
  resume=yes
  echo "An active launch for this freeze commit exists: resuming collection (no new launch)."
  if [[ -d $STATE_DIR/collect.lock ]] && ! pgrep -f azure-collect.sh >/dev/null 2>&1; then
    rmdir "$STATE_DIR/collect.lock" && echo 'removed a stale collector lock'
  fi
else
  [[ ! -e $STATE_DIR/probe-launch.json ]] || die "an unfinished deletion probe receipt exists in $STATE_DIR; reconcile it first"
  existing=$(az_s group list --query "[?tags.purpose=='sparq-bench'].id" --output tsv)
  [[ -z $existing ]] || die "a purpose=sparq-bench resource group already exists: $existing"
  for rg in sparq-zk-paper-bench-dec2026 sparq-zk-paper-delete-probe-dec2026; do
    [[ $(az_s group exists --name "$rg" --output tsv) == false ]] || die "resource group $rg already exists"
  done
  echo 'ok: no benchmark group, no receipt'
fi

if [[ $resume == no ]]; then
  say "Capacity in $REGION"
  python3 - "$subscription" "$REGION" "$VM_SIZE" <<'PYQUOTA' || die "not enough quota or $VM_SIZE is restricted in this region"
import json, subprocess, sys
subscription, region, size = sys.argv[1:]
def az(*args):
    return json.loads(subprocess.check_output(['az', *args, '--subscription', subscription, '--only-show-errors', '--output', 'json']))
usage = {u['name']['value']: u for u in az('vm', 'list-usage', '--location', region)}
ok = True
for key in ('standardDSv5Family', 'cores'):
    u = usage.get(key)
    free = None if u is None else int(u['limit']) - int(u['currentValue'])
    print(f'{key}: free vCPUs {free}')
    ok = ok and free is not None and free >= 8
skus = az('vm', 'list-skus', '--location', region, '--size', size, '--resource-type', 'virtualMachines')
match = [s for s in skus if s.get('name') == size]
restricted = [r for s in match for r in s.get('restrictions', []) if r.get('reasonCode')]
print(f'{size}: offered={bool(match)} restrictions={[r.get("reasonCode") for r in restricted]}')
raise SystemExit(0 if ok and match and not restricted else 1)
PYQUOTA
  # The bootstrap creates custom roles and role assignments: Owner or User Access Administrator.
  me=$(az ad signed-in-user show --query id --output tsv 2>/dev/null || true)
  if [[ -n $me ]]; then
    roles=$(az_s role assignment list --assignee "$me" --scope "/subscriptions/$subscription" --include-inherited --include-groups --query '[].roleDefinitionName' --output tsv 2>/dev/null | sort -u | tr '\n' ',' || true)
    echo "your roles at subscription scope: ${roles:-unknown}"
    case ",$roles" in
      *,Owner,*|*,'User Access Administrator',*) ;;
      *) echo 'WARNING: Owner or User Access Administrator was not found; the bootstrap may be refused.' ;;
    esac
  fi
fi

say "Launcher at the freeze commit (anonymous fetch, as the VM does)"
checkout="$WORK_DIR/$FREEZE_COMMIT"
if [[ ! -f $checkout/.fetched ]]; then
  rm -rf "$checkout"; mkdir -p "$checkout"
  git -C "$checkout" init -q
  GIT_TERMINAL_PROMPT=0 git -C "$checkout" -c credential.helper= fetch -q --depth 1 "$REPO_URL" "$FREEZE_COMMIT" ||
    die "GitHub does not serve $FREEZE_COMMIT anonymously (push it to a branch of $REPO_URL first)"
  git -C "$checkout" -c advice.detachedHead=false checkout -q FETCH_HEAD
  touch "$checkout/.fetched"
fi
[[ $(git -C "$checkout" rev-parse HEAD) == "$FREEZE_COMMIT" ]] || die 'checkout does not match the freeze commit'
for f in bench/zk-paper/azure-launch.sh bench/zk-paper/azure-collect.sh bench/zk-paper/run-campaign.sh \
         crates/sparq-zk-query/examples/paper_bench.rs zk/sparql-evaluator/host/examples/paper_sweep.rs; do
  [[ -f $checkout/$f ]] || die "the freeze commit lacks $f (it must contain the benchmark harness)"
done
grep -q 'SPARQ_BENCH_ISSUER_GRAPH' "$checkout/bench/zk-paper/azure-launch.sh" ||
  die 'the launcher at the freeze commit does not take SPARQ_BENCH_ISSUER_GRAPH'
launch="$checkout/bench/zk-paper/azure-launch.sh"
collect="$checkout/bench/zk-paper/azure-collect.sh"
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
if [[ -n $graph ]]; then echo "reserved graph: $graph"; else echo 'default graph (D65 fallback)'; fi
export SPARQ_BENCH_ISSUER_GRAPH=$graph

say "Launcher and collector dry runs"
bash "$launch" --dry-run --prove-deletion > "$WORK_DIR/dry-run-probe.txt"
bash "$launch" --dry-run "$FREEZE_COMMIT" > "$WORK_DIR/dry-run-main.txt"
bash "$collect" --dry-run "$FREEZE_COMMIT" > "$WORK_DIR/dry-run-collect.txt"
python3 - "$WORK_DIR/dry-run-main.txt" "$WORK_DIR/cloud-init-preview.sh" <<'PYSPLIT'
import sys
text = open(sys.argv[1]).read(); i = text.index('#!/bin/bash')
open(sys.argv[2], 'w').write(text[i:])
PYSPLIT
bash -n "$WORK_DIR/cloud-init-preview.sh" || die 'the rendered VM payload does not parse'
grep -E '^(Mode|Verified-issuer graph)' "$WORK_DIR/dry-run-main.txt"
echo "ok: plans in $WORK_DIR/dry-run-*.txt; VM payload parses"

if [[ ${DRY_RUN_ONLY:-0} == 1 ]]; then say 'Dry run complete (DRY_RUN_ONLY=1). Nothing was created.'; exit 0; fi

# ---------------------------------------------------------------- 2. go
if [[ $resume == no && ${ASSUME_YES:-0} != 1 ]]; then
  say "Ready to start the billable run: $VM_SIZE in $REGION, 24 h cap, commit $FREEZE_COMMIT"
  printf 'Type LAUNCH to continue: '
  read -r answer < /dev/tty
  [[ $answer == LAUNCH ]] || die 'not launched'
fi

# ---------------------------------------------------------------- 3. live
if command -v caffeinate >/dev/null; then caffeinate -dims -w $$ & fi

if [[ $resume == no ]]; then
  script_hash=$(python3 -c 'import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$launch")
  if python3 - "$STATE_DIR/deletion-proof.json" "$subscription" "$script_hash" 2>/dev/null <<'PYPROOF'
import json, sys
r = json.load(open(sys.argv[1]))
assert r['subscription'].lower() == sys.argv[2].lower() and r['script_sha256'] == sys.argv[3]
assert r['http_status'] == 404 and r['cleanup_complete'] is True
PYPROOF
  then
    say 'A valid deletion proof for these launcher bytes exists; skipping the probe.'
  else
    say 'Deletion proof (about 30 to 45 minutes; creates a small disk, no VM)'
    bash "$launch" --prove-deletion
  fi
  say 'Launching the VM'
  bash "$launch" "$FREEZE_COMMIT"
fi

launch_id=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["launch_id"])' "$STATE_DIR/launch.json")
say "Collecting (launch $launch_id). This runs until the campaign ends or the 24 h cap; keep the Mac on power."
set +e
bash "$collect" "$FREEZE_COMMIT"
collect_status=$?
set -e

# ---------------------------------------------------------------- 4. results
src="$STATE_DIR/collected/$launch_id"
dest="$RESULTS_DIR/$FREEZE_COMMIT-$launch_id"
[[ -d $src ]] || die "no collected directory at $src"
mkdir -p "$RESULTS_DIR"
rm -rf "$dest"; cp -R "$src" "$dest"
[[ -f $STATE_DIR/history/$launch_id/launch.json ]] && cp "$STATE_DIR/history/$launch_id/launch.json" "$dest/launch-receipt.json"
(cd "$RESULTS_DIR" && tar -czf "$FREEZE_COMMIT-$launch_id.tar.gz" "$FREEZE_COMMIT-$launch_id")
say 'Summary'
python3 - "$dest" <<'PYSUM'
import json, pathlib, sys
root = pathlib.Path(sys.argv[1])
status = root / 'collection-status.json'
if status.exists(): print('collection:', status.read_text().strip())
frames = sorted((p for p in root.glob('main-*') if p.is_dir() and not p.name.endswith('.new')), key=lambda p: p.stat().st_mtime)
final_status = root / 'final-status.json'
if final_status.exists():
    print('final:', final_status.read_text().strip())
    digest = json.loads(final_status.read_text())['final_archive_sha256']
    frames = [p for p in frames if p.name == 'main-' + digest] or frames
if frames:
    final = frames[-1]
    progress = final / 'bench' / 'progress.jsonl'
    if progress.exists():
        for line in progress.read_text().splitlines():
            r = json.loads(line)
            if r.get('status') in ('finished', 'skipped_no_time', 'complete'):
                print(f"  {r['phase']:<26} {r['status']:<16} exit={r.get('exit_status', '')}")
    print('records:', sum(1 for _ in final.rglob('*.jsonl')), 'jsonl files under', final)
PYSUM
echo
echo "Results: $dest"
echo "Archive: $RESULTS_DIR/$FREEZE_COMMIT-$launch_id.tar.gz  (upload this to the project)"
exit "$collect_status"
