#!/usr/bin/env bash
# Mac-compatible. Run only after the maintainer's explicit live go.
# Lifecycle (deletion proof, off-VM deletion backstop, auto-shutdown, console
# transport) is the reviewed evidence-freeze launcher, unchanged. The VM payload
# runs bench/zk-paper/run-campaign.sh at the freeze commit, alone on the box:
# Noir query-method campaign, zkVM executor grid and zkVM calibration proofs.
# First: [--dry-run] --prove-deletion; then: [--dry-run] <full-freeze-commit>.
# Set SPARQ_BENCH_ISSUER_GRAPH to select the reserved graph for verified-issuer triples.
set -euo pipefail
preview=no
if [[ ${1:-} == --dry-run ]]; then preview=yes; shift; fi
mode=main
if [[ $# == 1 && ${1:-} == --prove-deletion ]]; then
  mode=probe;freeze=deletion-probe
elif [[ $# == 1 && ${1:-} =~ ^[0-9a-fA-F]{40}$ ]]; then
  freeze=$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')
else
  echo "usage: $0 [--dry-run] (--prove-deletion | <full-freeze-commit>)" >&2;exit 2
fi
region=uksouth
vm_size=Standard_D8s_v5
rg=sparq-zk-paper-bench-dec2026
if [[ $mode == probe ]]; then rg=sparq-zk-paper-delete-probe-dec2026; fi
vm=paper-bench
identity=sparq-read-only-vm
image_alias=Canonical:ubuntu-24_04-lts:server:latest
# The expected image is optional and specific to the chosen freeze commit.
expected_image=${SPARQ_BENCH_EXPECTED_IMAGE_ID:-}
[[ -z $expected_image || $expected_image =~ ^[0-9a-f]{64}$ ]] || { echo 'Expected image ID is not lowercase hex.' >&2; exit 2; }
# An explicitly empty issuer graph selects the historical default-graph profile.
issuer_graph=${SPARQ_BENCH_ISSUER_GRAPH-https://w3id.org/sparq/vcq#verifiedIssuers}
[[ $issuer_graph =~ ^[A-Za-z0-9:/#._~-]*$ ]] || { echo 'issuer_graph is not a plain IRI' >&2; exit 2; }
state_dir="${XDG_STATE_HOME:-$HOME/.local/state}/sparq-zk-paper-bench-azure"
# Mac-compatible lifecycle helpers. Tokens travel only through a pipe.
arm_status() {
  az_scoped account get-access-token --resource https://management.azure.com/ --query accessToken --output tsv |
    python3 -c 'import sys,urllib.error,urllib.request
method,url=sys.argv[1:];token=sys.stdin.read().strip()
if not token:raise SystemExit("No ARM access token")
request=urllib.request.Request(url,headers={"Authorization":"Bearer "+token},method=method)
try:
    with urllib.request.urlopen(request,timeout=45) as response:print(response.status)
except urllib.error.HTTPError as error:print(error.code)
except Exception as error:raise SystemExit("ARM request failed: "+type(error).__name__)
' "$1" "$2"
}
now_epoch() { python3 -c 'import time;print(int(time.time()))'; }
await_404() {
  local url=$1 stop=$2 status
  while (( $(now_epoch) < stop )); do
    if status=$(arm_status GET "$url"); then
      [[ $status == 404 ]] && return 0
    fi
    sleep 10
  done
  echo 'Deletion is unconfirmed: no HTTP 404 before the polling deadline.' >&2
  return 1
}
validate_owner() {
  python3 - "$1" "$freeze" "$launch_id" <<'OWNER'
import json,pathlib,sys
value=json.loads(pathlib.Path(sys.argv[1]).read_text());tags=value.get('tags',{})
assert (tags.get('purpose'),tags.get('freeze_commit'),tags.get('launch_id'))==('sparq-bench',sys.argv[2],sys.argv[3]),'group ownership differs'
OWNER
}
delete_owned_group() {
  local stop=$1 status
  status=$(arm_status GET "$group_url")
  [[ $status == 404 ]] && return 0
  [[ $status == 200 ]] || { echo "Cannot read owned group: HTTP $status" >&2; return 1; }
  az_scoped group show --name "$rg" --output json > "$state_dir/group-before-delete.json"
  validate_owner "$state_dir/group-before-delete.json"
  status=$(arm_status DELETE "$group_url")
  [[ $status == 200 || $status == 202 || $status == 204 || $status == 404 ]] || { echo "Group deletion returned HTTP $status" >&2; return 1; }
  # Acceptance never retires state or authorizes cleanup. Only a GET 404 does.
  await_404 "$group_url" "$stop"
}
await_assignment_removal() {
  local receipt_path=$1 item stop
  python3 - "$receipt_path" "$group_id" > "$state_dir/assignment-ids.txt" <<'ASSIGNMENT_IDS' || return 1
import json,pathlib,sys,uuid
r=json.loads(pathlib.Path(sys.argv[1]).read_text())
group='/subscriptions/'+r['subscription']+'/resourceGroups/'+r['resource_group']
assert group.lower()==sys.argv[2].lower()
for name in ('vm-assignment','logic-assignment'):
    identifier=str(uuid.uuid5(uuid.UUID(r['launch_id']),name))
    print('https://management.azure.com'+group+'/providers/Microsoft.Authorization/roleAssignments/'+identifier+'?api-version=2022-04-01')
ASSIGNMENT_IDS
  stop=$(( $(now_epoch) + 600 ))
  while IFS= read -r item; do
    if ! await_404 "$item" "$stop"; then
      echo 'RG role assignments still exist; role definitions and receipt retained for reconciliation.' >&2
      return 1
    fi
  done < "$state_dir/assignment-ids.txt"
}
cleanup_control_plane() {
  local receipt_path=$1 item status stop
  [[ $(arm_status GET "$group_url") == 404 ]] || { echo 'Group must return 404 before control-plane cleanup.' >&2; return 1; }
  python3 - "$receipt_path" "$subscription" > "$state_dir/cleanup-ids.txt" <<'CLEANUP_IDS'
import json,pathlib,sys,uuid
r=json.loads(pathlib.Path(sys.argv[1]).read_text());assert r['subscription'].lower()==sys.argv[2].lower()
launch=str(uuid.UUID(r['launch_id']));prefix='/subscriptions/'+r['subscription']+'/providers/Microsoft.Authorization/roleDefinitions/'
expected=[prefix+str(uuid.uuid5(uuid.UUID(launch),name)) for name in ('vm-read-role','logic-delete-role')]
assert [s.lower() for s in r['role_definition_ids']]==[s.lower() for s in expected]
assert r['deployment_name']=='sparq-delete-'+launch
for value in expected:print('https://management.azure.com'+value+'?api-version=2022-04-01')
print('https://management.azure.com/subscriptions/'+r['subscription']+'/providers/Microsoft.Resources/deployments/'+r['deployment_name']+'?api-version=2022-09-01')
CLEANUP_IDS
  await_assignment_removal "$receipt_path" || return 1
  while IFS= read -r item; do
    stop=$(( $(now_epoch) + 600 ))
    while :; do
      status=$(arm_status GET "$item")
      [[ $status == 404 ]] && break
      (( $(now_epoch) < stop )) || { echo 'Control-plane cleanup did not finish; receipt retained.' >&2; return 1; }
      # Role-assignment removal can propagate after the group's disappearance.
      status=$(arm_status DELETE "$item")
      [[ $status == 404 ]] && break
      sleep 5
    done
  done < "$state_dir/cleanup-ids.txt"
}
retire_receipt() {
  python3 - "$state_dir" "$1" "$launch_id" <<'RETIRE'
import json,pathlib,shutil,sys
root=pathlib.Path(sys.argv[1]);receipt=pathlib.Path(sys.argv[2]);launch=sys.argv[3]
r=json.loads(receipt.read_text());assert r['launch_id']==launch
history=root/'history'/launch;history.mkdir(parents=True,exist_ok=True)
for name in (receipt.name,'ephemeral-ssh-key','ephemeral-ssh-key.pub','bootstrap.json','off-vm-delete.json','identity.json','backstop-read.json','bootstrap-result.json'):
    source=root/name
    if source.exists():shutil.move(str(source),str(history/name))
RETIRE
}

render_bootstrap() {
python3 - "$state_dir" "$subscription" "$rg" "$identity" "$launch_id" "$deadline" "$freeze" "$region" "$mode" <<'RENDER_BOOTSTRAP'
import copy,datetime,json,pathlib,sys,time,uuid
root=pathlib.Path(sys.argv[1]);subscription,rg,identity,launch,deadline,freeze,region,mode=sys.argv[2:]
group=f'/subscriptions/{subscription}/resourceGroups/{rg}'
vm_role=str(uuid.uuid5(uuid.UUID(launch),'vm-read-role'))
delete_role=str(uuid.uuid5(uuid.UUID(launch),'logic-delete-role'))
role_prefix=f'/subscriptions/{subscription}/providers/Microsoft.Authorization/roleDefinitions/'
vm_role_id=role_prefix+vm_role;delete_role_id=role_prefix+delete_role
role_actions={vm_role:['Microsoft.Resources/subscriptions/resourceGroups/read','Microsoft.Compute/virtualMachines/read'],
              delete_role:['Microsoft.Resources/subscriptions/resourceGroups/read','Microsoft.Resources/subscriptions/resourceGroups/delete','*/delete']}
roles=[]
for role,actions in role_actions.items():
    roles.append(dict(type='Microsoft.Authorization/roleDefinitions',apiVersion='2022-04-01',name=role,
        dependsOn=["[subscriptionResourceId('Microsoft.Resources/resourceGroups', '"+rg+"')]"],properties=dict(
        roleName='sparq-'+role,type='CustomRole',description='Dedicated benchmark group lifecycle',
        assignableScopes=[group],permissions=[dict(actions=actions,notActions=[],dataActions=[],notDataActions=[])])))
rendered_at=int(time.time())
if mode=='probe':deadline=str(rendered_at+1500)
trigger=int(deadline)-600
when=datetime.datetime.fromtimestamp(trigger,datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
url='https://management.azure.com'+group+'?api-version=2022-09-01'
auth=dict(type='ManagedServiceIdentity',audience='https://management.azure.com/')
def http(method,after=None):
    return dict(type='Http',operationOptions='DisableAsyncPattern',runAfter=after or {},
                inputs=dict(method=method,uri=url,authentication=auth,retryPolicy=dict(type='none')))
read=http('GET')
expr={'and':[{'equals':["@body('Read_group')?['tags']?['purpose']",'sparq-bench']},
             {'equals':["@body('Read_group')?['tags']?['freeze_commit']",freeze]},
             {'equals':["@body('Read_group')?['tags']?['launch_id']",launch]}]}
poll=http('GET',{'Wait_before_poll':['Succeeded']})
# A failed HTTP 404 must be handled before the Until condition is evaluated.
check=dict(type='If',expression={'equals':["@outputs('Poll_group')?['statusCode']",404]},
    runAfter={'Poll_group':['Succeeded','Failed']},actions={
        'Mark_gone':dict(type='SetVariable',inputs=dict(name='group_gone',value=True),runAfter={})})
check['else']={'actions':{}}
until=dict(type='Until',expression="@equals(variables('group_gone'), true)",
    limit=dict(count=120,timeout='PT30M'),runAfter={'Delete':['Succeeded']},actions={
        'Wait_before_poll':dict(type='Wait',inputs=dict(interval=dict(count=10,unit='Second')),runAfter={}),
        'Poll_group':poll,'Check_404':check})
confirmation=dict(type='If',expression={'equals':["@variables('group_gone')",True]},runAfter={'Poll_until_gone':['Succeeded']},
    actions={'Confirmed_404':dict(type='Compose',inputs='resource group returned HTTP 404',runAfter={})})
confirmation['else']={'actions':{'Not_confirmed':dict(type='Terminate',inputs=dict(runStatus='Failed',runError=dict(code='DeletionUnconfirmed',message='no HTTP 404 observed')),runAfter={})}}
conditional=dict(type='If',expression=expr,runAfter={'Read_group':['Succeeded']},actions={
    'Delete':http('DELETE'),'Poll_until_gone':until,'Require_404':confirmation})
conditional['else']={'actions':{'Wrong_owner':dict(type='Terminate',inputs=dict(runStatus='Failed',runError=dict(code='WrongOwner',message='group ownership differs')),runAfter={})}}
read['runAfter']={'Initialise_confirmation':['Succeeded']}
workflow=dict(location=region,identity=dict(type='SystemAssigned'),tags=dict(purpose='sparq-bench',freeze_commit=freeze,launch_id=launch),
    properties=dict(state='Enabled',definition={
    '$schema':'https://schema.management.azure.com/providers/Microsoft.Logic/schemas/2016-06-01/workflowdefinition.json#',
    'contentVersion':'1.0.0.0','triggers':{'At_cap':dict(type='Recurrence',recurrence=dict(frequency='Minute',interval=1,startTime=when),
        runtimeConfiguration=dict(concurrency=dict(runs=1)))},
    'actions':{'Initialise_confirmation':dict(type='InitializeVariable',inputs=dict(variables=[dict(name='group_gone',type='boolean',value=False)]),runAfter={}),
               'Read_group':read,'Delete_owned_group':conditional}}))
(root/'off-vm-delete.json').write_text(json.dumps(workflow,indent=2)+'\n')
logic_resource=dict(type='Microsoft.Logic/workflows',apiVersion='2019-05-01',name='sparq-off-vm-delete',**copy.deepcopy(workflow))
# Identity must exist before its role can be assigned; no trigger is enabled yet.
logic_resource['properties']['state']='Disabled'
identity_resource=dict(type='Microsoft.ManagedIdentity/userAssignedIdentities',apiVersion='2023-01-31',name=identity,location=region)
resources=[identity_resource,logic_resource]
for label,role_id,principal,dependency in [
    ('vm',vm_role_id,"[reference(resourceId('Microsoft.ManagedIdentity/userAssignedIdentities', '"+identity+"'), '2023-01-31').principalId]", "[resourceId('Microsoft.ManagedIdentity/userAssignedIdentities', '"+identity+"')]"),
    ('logic',delete_role_id,"[reference(resourceId('Microsoft.Logic/workflows', 'sparq-off-vm-delete'), '2019-05-01', 'Full').identity.principalId]", "[resourceId('Microsoft.Logic/workflows', 'sparq-off-vm-delete')]")]:
    resources.append(dict(type='Microsoft.Authorization/roleAssignments',apiVersion='2022-04-01',name=str(uuid.uuid5(uuid.UUID(launch),label+'-assignment')),
        dependsOn=[dependency],properties=dict(roleDefinitionId=role_id,principalId=principal,principalType='ServicePrincipal')))
# The accepted deployment enables the trigger only after both assignments.
# This second nested deployment also completes if the Mac disconnects.
enabled_resource=dict(type='Microsoft.Logic/workflows',apiVersion='2019-05-01',name='sparq-off-vm-delete',**copy.deepcopy(workflow))
resources.append(dict(type='Microsoft.Resources/deployments',apiVersion='2022-09-01',name='enable-sparq-backstop',
    dependsOn=["[resourceId('Microsoft.Authorization/roleAssignments', '"+str(uuid.uuid5(uuid.UUID(launch),label+'-assignment'))+"')]" for label in ('vm','logic')],
    properties=dict(mode='Incremental',expressionEvaluationOptions=dict(scope='inner'),template={
        '$schema':'https://schema.management.azure.com/schemas/2019-04-01/deploymentTemplate.json#',
        'contentVersion':'1.0.0.0','resources':[enabled_resource]})))
if mode=='probe':
    resources.append(dict(type='Microsoft.Compute/disks',apiVersion='2023-10-02',name='deletion-proof-disk',location=region,
        sku=dict(name='Standard_LRS'),properties=dict(diskSizeGB=4,creationData=dict(createOption='Empty'))))
    next(r for r in resources if r['type']=='Microsoft.Resources/deployments')['dependsOn'].append("[resourceId('Microsoft.Compute/disks', 'deletion-proof-disk')]")
inner={'$schema':'https://schema.management.azure.com/schemas/2019-04-01/deploymentTemplate.json#','contentVersion':'1.0.0.0','resources':resources}
template={'$schema':'https://schema.management.azure.com/schemas/2018-05-01/subscriptionDeploymentTemplate.json#','contentVersion':'1.0.0.0','resources':[
    dict(type='Microsoft.Resources/resourceGroups',apiVersion='2022-09-01',name=rg,location=region,tags=workflow['tags']),*roles,
    dict(type='Microsoft.Resources/deployments',apiVersion='2022-09-01',name='sparq-delete-bootstrap',resourceGroup=rg,
        dependsOn=["[subscriptionResourceId('Microsoft.Resources/resourceGroups', '"+rg+"')]"]+
                  ["[subscriptionResourceId('Microsoft.Authorization/roleDefinitions', '"+r+"')]" for r in (vm_role,delete_role)],
        properties=dict(mode='Incremental',expressionEvaluationOptions=dict(scope='inner'),template=inner))]}
(root/'bootstrap.json').write_text(json.dumps(template,indent=2)+'\n')
record=dict(subscription=subscription,resource_group=rg,vm='paper-bench',launch_id=launch,freeze_commit=freeze,region=region,mode=mode,
            deadline_epoch=int(deadline),rendered_at_epoch=rendered_at,trigger_epoch=trigger,deployment_name='sparq-delete-'+launch,role_definition_ids=[vm_role_id,delete_role_id])
(root/('probe-launch.json' if mode=='probe' else 'launch.json')).write_text(json.dumps(record,indent=2)+'\n')
RENDER_BOOTSTRAP
}
require_main_start_margin() {
  [[ $mode == main ]] || return 0
  python3 - "$receipt" <<'START_MARGIN'
import json,pathlib,sys,time
record=json.loads(pathlib.Path(sys.argv[1]).read_text())
assert record['trigger_epoch']-time.time()>=900,'Setup left less than the main start margin; refusing VM creation'
START_MARGIN
}
# Bound each verification read so a stalled read cannot consume the probe margin.
az_readback() {
  python3 - "$subscription" "$@" <<'READBACK_LIMIT'
import subprocess,sys
try:result=subprocess.run(['az',*sys.argv[2:],'--subscription',sys.argv[1],'--only-show-errors'],timeout=60)
except subprocess.TimeoutExpired:raise SystemExit('Azure read-back exceeded its bound')
raise SystemExit(result.returncode)
READBACK_LIMIT
}
cloud_init() {
cat <<'CLOUD_INIT'
#!/bin/bash
# Independent deletion is armed and verified before this VM is created.
set -euo pipefail
cat > /root/sparq-paper-run.sh <<'SPARQ_RUN'
#!/bin/bash
exec > /var/log/sparq-paper.log 2>&1
set -euo pipefail
export HOME=/root
deadline=@DEADLINE@
freeze=@FREEZE_COMMIT@
out=/root/paper-results
mkdir -p "$out"
con() { printf '%s\n' "$*" > /dev/ttyS0 2>/dev/null || printf '%s\n' "$*" > /dev/console; }
# Each console line is independently hashed. A rotating sender repeats snapshots
# until collection/deletion, allowing recovery from interleaving and ring rollover.
cat > /root/publish-paper.sh <<'PUBLISH'
#!/bin/bash
set -euo pipefail
python3 - <<'PY_PUBLISH'
import io,json,os,pathlib,tarfile
root=pathlib.Path('/root/paper-results')
allowed=['machine.json','packages.txt','plan.json','exit-status.txt','diagnostic-tail.txt']
bench=root/'bench'
extra=sorted(f for f in bench.rglob('*') if f.is_file() and f.suffix in {'.jsonl','.json','.md','.txt'}) if bench.exists() else []
with tarfile.open('/root/paper-transport.new','w:gz') as archive:
    for name in allowed:
        file=root/name
        if file.exists():archive.add(file,arcname=name,recursive=False)
    for file in extra:archive.add(file,arcname=str(file.relative_to(root)),recursive=False)
os.replace('/root/paper-transport.new','/root/paper-transport.tar.gz')
PY_PUBLISH
PUBLISH
chmod 700 /root/publish-paper.sh
cat > /root/sparq-console.py <<'TRANSPORT'
import base64,hashlib,pathlib,time
path=pathlib.Path('/root/paper-transport.tar.gz');offset=0;previous=None
while True:
    try:
        data=path.read_bytes();digest=hashlib.sha256(data).hexdigest()
        chunks=[data[i:i+1536] for i in range(0,len(data),1536)]
        if digest!=previous:offset=0;previous=digest
        lines=[];used=0
        # One emission batch fits the console budget; large snapshots rotate.
        for _ in range(len(chunks)):
            chunk=chunks[offset];encoded=base64.b64encode(chunk).decode()
            header=f'main:{digest}:{offset}:{len(chunks)}:'.encode()
            chunk_hash=hashlib.sha256(header+chunk).hexdigest()
            line=f'SPARQ_CHUNK main {digest} {offset} {len(chunks)} {chunk_hash} {encoded}\n'
            if used+len(line.encode())>48000-256:break
            lines.append(line);used+=len(line.encode());offset=(offset+1)%len(chunks)
        with open('/dev/ttyS0','w') as console:
            console.write(''.join(lines));console.flush()
            status=pathlib.Path('/root/paper-results/exit-status.txt')
            if status.exists():console.write('=== SPARQ_BENCH_EXIT rc='+status.read_text().strip()+' sha256='+digest+' ===\n');console.flush()
    except Exception:pass
    time.sleep(30)
TRANSPORT
nohup python3 /root/sparq-console.py >/var/log/sparq-console.log 2>&1 &
publish_main() { bash /root/publish-paper.sh; }
finish() {
  local status=$?
  trap - EXIT
  printf '%s\n' "$status" > "$out/exit-status.txt"
  tail -c 2048 /var/log/sparq-paper.log > "$out/diagnostic-tail.txt" || true
  publish_main || con 'MAIN_CHECKPOINT_FAILED'
  con "SPARQ_RUN_FINISHED rc=$status; final status is bound to the repeated archive digest"
  sync
  exit "$status"
}
trap finish EXIT
printf '{"status":"initialising","environment":"canonical","commit":"%s","launch_id":"@LAUNCH_ID@"}\n' "$freeze" > "$out/plan.json"
publish_main
con "SPARQ_PAPER_BOOT freeze=$freeze deadline=$deadline"
# Wait for the launcher to enable managed boot diagnostics before measurements.
python3 - <<'PY'
import json,time,urllib.parse,urllib.request
direct=urllib.request.build_opener(urllib.request.ProxyHandler({}))
arm=urllib.request.build_opener()
stop=time.monotonic()+1800
while time.monotonic()<stop:
    try:
        url="http://169.254.169.254/metadata/identity/oauth2/token?"+urllib.parse.urlencode({
            "api-version":"2018-02-01","resource":"https://management.azure.com/","client_id":"@CLIENT_ID@"})
        with direct.open(urllib.request.Request(url,headers={"Metadata":"true"}),timeout=15) as response:
            token=json.load(response)["access_token"]
        url="https://management.azure.com@GROUP_ID@/providers/Microsoft.Compute/virtualMachines/paper-bench?api-version=2024-07-01"
        with arm.open(urllib.request.Request(url,headers={"Authorization":"Bearer "+token}),timeout=30) as response:
            vm=json.load(response)
        if vm.get("properties",{}).get("diagnosticsProfile",{}).get("bootDiagnostics",{}).get("enabled") is True:
            break
    except Exception:
        pass
    time.sleep(10)
else:
    raise RuntimeError("managed boot diagnostics did not become ready")
PY
con 'SPARQ_BOOT_DIAGNOSTICS_READY'
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y git build-essential pkg-config libssl-dev clang python3 python3-pip python3-venv curl tar gzip time util-linux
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
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
request = urllib.request.Request("http://169.254.169.254/metadata/instance/compute?api-version=2021-02-01", headers={"Metadata":"true"})
with opener.open(request, timeout=15) as response:
    azure = json.load(response)
def run(*args):
    return subprocess.check_output(args, text=True).strip()
cpu = json.loads(run("lscpu", "--json"))
fields = {entry["field"].rstrip(":"): entry["data"] for entry in cpu["lscpu"]}
assert azure["vmSize"] == "Standard_D8s_v5" and azure["location"].lower() == "uksouth"
assert fields["Vendor ID"] == "GenuineIntel" and fields["Architecture"] == "x86_64" and os.cpu_count() >= 8
record = dict(environment="canonical", vm_size=azure["vmSize"], region=azure["location"],
              image="@IMAGE@", cpu_model=fields["Model name"], cpu=cpu,
              commit=sys.argv[2], deadline_epoch=int(sys.argv[3]), launch_id="@LAUNCH_ID@",
              core_count=os.cpu_count(), memory=pathlib.Path("/proc/meminfo").read_text(),
              os=platform.platform(), rustc=run("rustc", "-Vv"), r0vm=run("r0vm", "--version"))
pathlib.Path(sys.argv[1], "machine.json").write_text(json.dumps(record, indent=2) + "\n")
PY
dpkg -l > "$out/packages.txt"
printf '{"status":"running","environment":"canonical","commit":"%s","launch_id":"@LAUNCH_ID@"}\n' "$freeze" > "$out/plan.json"
publish_main
apt-get install -y xz-utils
# The whole measurement campaign lives at the freeze commit; one phase at a time.
SPARQ_BENCH_MACHINE_NOTE='Azure Standard_D8s_v5 uksouth, dedicated VM, campaign alone on the box' \
SPARQ_BENCH_TOOLS=/root/sparq-zk-paper-tools SPARQ_BENCH_ISSUER_GRAPH='@ISSUER_GRAPH@' \
  bash bench/zk-paper/run-campaign.sh --out "$out/bench" --deadline "$deadline" --install-toolchains \
  --provider Azure --vm-size Standard_D8s_v5 \
  --checkpoint 'bash /root/publish-paper.sh' --expected-image-id '@EXPECTED_IMAGE_ID@'
printf '{"status":"finished","environment":"canonical","commit":"%s","launch_id":"@LAUNCH_ID@"}\n' "$freeze" > "$out/plan.json"

SPARQ_RUN
nohup /bin/bash /root/sparq-paper-run.sh </dev/null >/var/log/sparq-paper-launch.log 2>&1 &
CLOUD_INIT
}
if [[ $preview == yes ]]; then
  cat <<PLAN
DRY RUN ONLY. No Azure calls, files, keys or resources are created or deleted.
Mode: $mode; group: $rg; region: $region.
Verified-issuer graph: ${issuer_graph:-default graph (D65 fallback)}
--prove-deletion is the explicit first live step after the maintainer's go.
Main mode requires a successful deletion-proof.json bound to this script's SHA-256 and subscription.
az account show --query id --output tsv
az group list --query "[?tags.purpose=='sparq-bench'].id" --output tsv
Refuse existing tagged groups, the reserved group, local locks or active receipts.
az deployment sub create --location uksouth --name sparq-delete-UUID --template-file BOOTSTRAP_JSON
Bootstrap: dedicated group; VM read-only identity; separate Logic App system identity;
subscription-level custom roles assigned only in this group; enable the Logic App after role assignments.
Deletion role actions: resourceGroups/read, resourceGroups/delete, */delete; no create/write.
The Logic App checks ownership, requests deletion, then polls GET for 404; 202 is not confirmation.
Probe mode starts the Logic App fifteen minutes after rendering; it adds one small disk and no VM.
Main setup checks its fixed-cap margin around bounded read-back and before VM creation.
Bootstrap retries only known principal/role replication errors with bounded backoff.
On GET 404: remove both custom role definitions and the exact subscription deployment record.
Only a successful probe records deletion-proof.json. A failed probe cannot authorize the benchmark.
Main mode creates Standard_D8s_v5 / pinned Ubuntu 24.04 x86_64 after verifying the backstop.
The VM runs bench/zk-paper/run-campaign.sh at the freeze commit; the off-VM cap is 24 h.
The VM has no deletion watchdog or deletion grant; off-VM deletion and auto-shutdown enforce the cap.
Read-back comparisons normalize resource-id case, preserving ownership and workflow predicates.
Console chunks hash archive digest, index, count and payload together, and are repeated.
Collect keeps partial data and deletes at its fixed boundary even if no checkpoint is usable.
PLAN
  if [[ $mode == main ]]; then cloud_init; fi
  exit 0
fi
command -v az >/dev/null
command -v python3 >/dev/null
subscription=$(az account show --query id --output tsv --only-show-errors)
[[ $subscription =~ ^[0-9a-fA-F-]{36}$ ]] || { echo 'No valid signed-in Azure subscription.' >&2; exit 1; }
az_scoped() { az "$@" --subscription "$subscription" --only-show-errors; }
script_hash=$(python3 - "$0" <<'SCRIPT_HASH'
import hashlib,pathlib,sys
print(hashlib.sha256(pathlib.Path(sys.argv[1]).read_bytes()).hexdigest())
SCRIPT_HASH
)
# A real launch cannot precede a live deletion proof of these exact script bytes.
if [[ $mode == main ]]; then
  python3 - "$state_dir/deletion-proof.json" "$subscription" "$script_hash" <<'REQUIRE_PROOF'
import json,pathlib,sys
r=json.loads(pathlib.Path(sys.argv[1]).read_text())
assert r['subscription'].lower()==sys.argv[2].lower() and r['region']=='uksouth'
assert r['script_sha256']==sys.argv[3] and r['http_status']==404 and r['cleanup_complete'] is True,'run --prove-deletion with this script first'
REQUIRE_PROOF
fi
existing=$(az_scoped group list --query "[?tags.purpose=='sparq-bench'].id" --output tsv)
[[ -z "$existing" ]] || { echo "Existing purpose=sparq-bench group: $existing; refusing launch." >&2; exit 1; }
[[ $(az_scoped group exists --name "$rg" --output tsv) == false ]] || { echo 'Reserved group already exists.' >&2; exit 1; }
mkdir -p "$state_dir"
lock="$state_dir/launch.lock"
mkdir "$lock" 2>/dev/null || { echo 'Another launch holds the local lock.' >&2; exit 1; }
trap 'rmdir "$lock" 2>/dev/null || true' EXIT
[[ ! -e "$state_dir/launch.json" && ! -e "$state_dir/probe-launch.json" ]] || { echo 'An active launch receipt exists; reconcile it before another launch.' >&2; exit 1; }
existing=$(az_scoped group list --query "[?tags.purpose=='sparq-bench'].id" --output tsv)
[[ -z "$existing" ]] || { echo 'A tagged group already exists.' >&2; exit 1; }
az_scoped provider register --namespace Microsoft.Logic --wait
az_scoped provider register --namespace Microsoft.Compute --wait
az_scoped provider register --namespace Microsoft.ManagedIdentity --wait
if [[ $mode == main ]]; then az_scoped provider register --namespace Microsoft.DevTestLab --wait; fi
launch_id=$(python3 -c 'import uuid;print(uuid.uuid4())')
if [[ $mode == probe ]]; then
  # This explicit test invalidates an older proof until the new one completes.
  rm -f "$state_dir/deletion-proof.json"
  deadline=$(( $(now_epoch) + 1500 ))
  receipt="$state_dir/probe-launch.json"
else
  deadline=$(( $(now_epoch) + 24*60*60 ))
  receipt="$state_dir/launch.json"
fi
group_id="/subscriptions/$subscription/resourceGroups/$rg"
group_url="https://management.azure.com$group_id?api-version=2022-09-01"
render_bootstrap
# Probe rendering sets its start relative to that render, independently of setup.
deadline=$(python3 -c 'import json,pathlib,sys;print(json.loads(pathlib.Path(sys.argv[1]).read_text())["deadline_epoch"])' "$receipt")
cleanup_on_failure() {
  local status=$?
  trap - EXIT
  if [[ $status != 0 && -f "$receipt" ]]; then
    # Stop a pending bootstrap before reconciling owned resources.
    az_scoped deployment sub cancel --name "sparq-delete-$launch_id" >/dev/null 2>&1 || true
    if delete_owned_group "$(( $(now_epoch) + 1800 ))"; then
      if cleanup_control_plane "$receipt"; then retire_receipt "$receipt"; fi
    fi
  fi
  rmdir "$lock" 2>/dev/null || true
  exit "$status"
}
trap cleanup_on_failure EXIT
# Retry only initial identity/custom-role replication failures. The same
# deterministic deployment/assignment IDs make these retries idempotent.
python3 - "$state_dir" "$subscription" "$launch_id" "$region" <<'DEPLOY_RETRY'
import json,pathlib,re,subprocess,sys,time
root=pathlib.Path(sys.argv[1]);subscription,launch,region=sys.argv[2:]
stop=time.monotonic()+600
retryable={'PrincipalNotFound','RoleDefinitionDoesNotExist'}
command=['az','deployment','sub','create','--name','sparq-delete-'+launch,'--location',region,
         '--template-file',str(root/'bootstrap.json'),'--output','json','--subscription',subscription,'--only-show-errors']
records=[]
def codes(text):
    found=set()
    def visit(value):
        if isinstance(value,dict):
            if isinstance(value.get('code'),str):found.add(value['code'])
            for child in value.values():visit(child)
        elif isinstance(value,list):
            for child in value:visit(child)
    for match in re.finditer(r'\{',text):
        try:value,_=json.JSONDecoder().raw_decode(text[match.start():]);visit(value)
        except ValueError:pass
    found.update(re.findall(r'\((PrincipalNotFound|RoleDefinitionDoesNotExist)\)|\bCode:\s*(PrincipalNotFound|RoleDefinitionDoesNotExist)\b',text))
    return {item for value in found for item in (value if isinstance(value,tuple) else (value,)) if item}
for attempt in range(6):
    left=stop-time.monotonic()
    if left<=0:raise SystemExit('Bootstrap retry budget exhausted; cleanup will retain unconfirmed state')
    try:result=subprocess.run(command,capture_output=True,text=True,timeout=left)
    except subprocess.TimeoutExpired:
        raise SystemExit('Bootstrap exceeded its retry budget; cleanup will cancel the pending deployment')
    (root/'bootstrap-result.json').write_text(result.stdout)
    (root/'bootstrap.stderr').write_text(result.stderr)
    error_codes=codes(result.stderr+'\n'+result.stdout)
    records.append(dict(attempt=attempt+1,exit_status=result.returncode,error_codes=sorted(error_codes)))
    (root/'bootstrap-attempts.json').write_text(json.dumps(records,indent=2)+'\n')
    if result.returncode==0:break
    if not error_codes.intersection(retryable) or attempt==5:
        raise SystemExit('Bootstrap failed after bounded retries: '+result.stderr)
    delay=min(5*(2**attempt),max(0,stop-time.monotonic()))
    if delay<=0:raise SystemExit('Bootstrap retry budget exhausted')
    time.sleep(delay)
else:raise SystemExit('Bootstrap retry bound exhausted')
DEPLOY_RETRY

backstop_url="https://management.azure.com$group_id/providers/Microsoft.Logic/workflows/sparq-off-vm-delete?api-version=2019-05-01"
require_main_start_margin
az_readback rest --method get --url "$backstop_url" --output json > "$state_dir/backstop-read.json"
az_readback identity show --resource-group "$rg" --name "$identity" --output json > "$state_dir/identity.json"
python3 - "$state_dir" <<'VERIFY_BACKSTOP'
import json,pathlib,sys,uuid
root=pathlib.Path(sys.argv[1]);expected=json.loads((root/'off-vm-delete.json').read_text());actual=json.loads((root/'backstop-read.json').read_text())
def normal(value):
    if isinstance(value,dict):return {k.lower() if k.startswith('/subscriptions/') else k:normal(v) for k,v in value.items()}
    if isinstance(value,list):return [normal(v) for v in value]
    if isinstance(value,str) and value.lower().startswith(('/subscriptions/','https://management.azure.com/subscriptions/')):return value.lower()
    return value
assert actual['properties']['state']=='Enabled'
assert normal(actual['properties']['definition'])==normal(expected['properties']['definition']),'off-VM definition did not round-trip'
assert actual['identity']['type'].lower()=='systemassigned'
logic_id=str(uuid.UUID(actual['identity']['principalId']))
vm_id=str(uuid.UUID(json.loads((root/'identity.json').read_text())['principalId']))
assert logic_id!=vm_id,'deletion identity must be separate from VM identity'
VERIFY_BACKSTOP
require_main_start_margin
if [[ $mode == probe ]]; then
  echo "Deletion proof: waiting for the backstop to remove $rg and its disk. No Mac DELETE is used on the success path."
  if ! await_404 "$group_url" "$(( deadline + 900 ))"; then
    echo 'Deletion proof failed; the failure trap attempts cleanup without recording success.' >&2
    exit 1
  fi
  cleanup_control_plane "$receipt"
  python3 - "$state_dir/deletion-proof.json" "$subscription" "$script_hash" "$launch_id" <<'SAVE_PROOF'
import datetime,json,pathlib,sys
r=dict(subscription=sys.argv[2],region='uksouth',script_sha256=sys.argv[3],probe_launch_id=sys.argv[4],http_status=404,
       cleanup_complete=True,observed_at_utc=datetime.datetime.now(datetime.timezone.utc).isoformat())
pathlib.Path(sys.argv[1]).write_text(json.dumps(r,indent=2)+'\n')
SAVE_PROOF
  retire_receipt "$receipt"
  echo "Deletion proof passed: exact group GET returned 404; roles and deployment record removed."
  exit 0
fi
command -v ssh-keygen >/dev/null
image_version=$(az_scoped vm image show --location "$region" --urn "$image_alias" --query name --output tsv)
[[ $image_version =~ ^[0-9]+([.][0-9]+)*$ ]] || { echo 'Could not pin the VM image.' >&2; exit 1; }
image="Canonical:ubuntu-24_04-lts:server:$image_version"
client_id=$(python3 -c 'import json,pathlib,sys;print(json.loads(pathlib.Path(sys.argv[1]).read_text())["clientId"])' "$state_dir/identity.json")
identity_id="$group_id/providers/Microsoft.ManagedIdentity/userAssignedIdentities/$identity"
cloud_init > "$state_dir/cloud-init.template.sh"
python3 - "$state_dir" "$freeze" "$group_id" "$client_id" "$launch_id" "$deadline" "$image" "$region" "$vm" "$expected_image" "$issuer_graph" <<'RENDER_CLOUD'
import datetime,json,pathlib,sys
root=pathlib.Path(sys.argv[1]);freeze,group,client,launch,deadline,image,region,vm,expected_image,issuer_graph=sys.argv[2:]
source=(root/'cloud-init.template.sh').read_text()
for key,value in dict(FREEZE_COMMIT=freeze,GROUP_ID=group,CLIENT_ID=client,LAUNCH_ID=launch,DEADLINE=deadline,IMAGE=image,EXPECTED_IMAGE_ID=expected_image,ISSUER_GRAPH=issuer_graph).items():source=source.replace('@'+key+'@',value)
assert len(source.encode())<65536
(root/'cloud-init.sh').write_text(source)
r=json.loads((root/'launch.json').read_text())
r['image']=image
r['issuer_graph']=issuer_graph
(root/'launch.json').write_text(json.dumps(r,indent=2)+'\n')
when=datetime.datetime.fromtimestamp(int(deadline),datetime.timezone.utc)
schedule=dict(location=region,properties=dict(status='Enabled',taskType='ComputeVmShutdownTask',timeZoneId='UTC',
    targetResourceId=group+'/providers/Microsoft.Compute/virtualMachines/'+vm,
    weeklyRecurrence=dict(weekdays=[when.strftime('%A')],time=when.strftime('%H%M')),notificationSettings=dict(status='Disabled')))
(root/'auto-shutdown.json').write_text(json.dumps(schedule)+'\n')
RENDER_CLOUD
bash -n "$state_dir/cloud-init.sh"
ssh-keygen -q -t ed25519 -N '' -f "$state_dir/ephemeral-ssh-key"
require_main_start_margin
az_scoped vm create --resource-group "$rg" --name "$vm" --location "$region" --size "$vm_size" \
  --image "$image" --assign-identity "$identity_id" --admin-username sparqbench \
  --ssh-key-values "$state_dir/ephemeral-ssh-key.pub" --nsg-rule NONE --public-ip-sku Standard \
  --os-disk-size-gb 128 --tags purpose=sparq-bench "freeze_commit=$freeze" "launch_id=$launch_id" \
  --custom-data "$state_dir/cloud-init.sh" --no-wait
az_scoped vm wait --resource-group "$rg" --name "$vm" --created --timeout 900
shutdown_url="https://management.azure.com$group_id/providers/Microsoft.DevTestLab/schedules/shutdown-computevm-$vm?api-version=2018-09-15"
az_scoped rest --method put --url "$shutdown_url" --body "@$state_dir/auto-shutdown.json" --output json > "$state_dir/auto-shutdown-created.json"
az_scoped rest --method get --url "$shutdown_url" --output json > "$state_dir/auto-shutdown-read.json"
python3 - "$state_dir" <<'VERIFY_SHUTDOWN'
import json,pathlib,sys
root=pathlib.Path(sys.argv[1]);expected=json.loads((root/'auto-shutdown.json').read_text())['properties'];actual=json.loads((root/'auto-shutdown-read.json').read_text())['properties']
for key in ('status','taskType','timeZoneId','weeklyRecurrence'):assert actual[key]==expected[key],key
assert actual['targetResourceId'].lower()==expected['targetResourceId'].lower()
assert not actual.get('dailyRecurrence')
VERIFY_SHUTDOWN
# Measurements only start after both independent schedules are checked.
az_scoped vm boot-diagnostics enable --resource-group "$rg" --name "$vm"
echo "Created $rg/$vm in $region. Receipt: $state_dir/launch.json"
echo "Start collection now: bash $(dirname "$0")/azure-collect.sh $freeze"
