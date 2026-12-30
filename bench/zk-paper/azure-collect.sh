#!/usr/bin/env bash
# Run on the same Mac after the reviewed live go; collect continuously.
# Reviewed evidence-freeze collector; only the group and state names differ.
# Usage: azure-collect.sh [--dry-run] <full-freeze-commit>
set -euo pipefail
preview=no
if [[ ${1:-} == --dry-run ]]; then preview=yes;shift;fi
[[ $# == 1 && ${1:-} =~ ^[0-9a-fA-F]{40}$ ]] || { echo "usage: $0 [--dry-run] <full-freeze-commit>" >&2;exit 2; }
freeze=$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')
state_dir="${XDG_STATE_HOME:-$HOME/.local/state}/sparq-zk-paper-bench-azure"
if [[ $preview == yes ]]; then
  cat <<PLAN
DRY RUN ONLY. No cloud calls, files, keys or resources are changed.
Validate the exact subscription, launch, group, role UUIDs and deployment record in launch.json.
Poll boot diagnostics; accumulate header-and-payload-hashed chunks across snapshots.
A complete final checkpoint allows early cleanup. At deadline minus the collection reserve,
delete the owned group even if no checkpoint or boot log is usable; preserve all collected bytes.
Poll exact group GET until HTTP 404. HTTP 202 never confirms deletion.
Only after 404, remove the captured custom role definitions and subscription deployment record.
Archive the receipt/key after confirmed cleanup; report missing or partial evidence as a failed run.
PLAN
  exit 0
fi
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
command -v az >/dev/null
command -v python3 >/dev/null
receipt="$state_dir/launch.json"
python3 - "$receipt" "$freeze" <<'VALIDATE_RECEIPT'
import json,pathlib,sys,uuid
r=json.loads(pathlib.Path(sys.argv[1]).read_text());assert r['freeze_commit']==sys.argv[2] and r['mode']=='main'
assert r['resource_group']=='sparq-zk-paper-bench-dec2026' and r['vm']=='paper-bench' and r['region']=='uksouth'
subscription=str(uuid.UUID(r['subscription']));launch=str(uuid.UUID(r['launch_id']))
assert isinstance(r['deadline_epoch'],int)
assert r.get('image') is None or r['image'].startswith('Canonical:ubuntu-24_04-lts:server:')
expected=['/subscriptions/'+subscription+'/providers/Microsoft.Authorization/roleDefinitions/'+str(uuid.uuid5(uuid.UUID(launch),key)) for key in ('vm-read-role','logic-delete-role')]
assert [s.lower() for s in r['role_definition_ids']]==[s.lower() for s in expected]
assert r['deployment_name']=='sparq-delete-'+launch
VALIDATE_RECEIPT
field() { python3 -c 'import json,pathlib,sys;print(json.loads(pathlib.Path(sys.argv[1]).read_text())[sys.argv[2]])' "$receipt" "$1"; }
subscription=$(field subscription);rg=$(field resource_group);vm=$(field vm)
launch_id=$(field launch_id);deadline=$(field deadline_epoch)
group_id="/subscriptions/$subscription/resourceGroups/$rg"
group_url="https://management.azure.com$group_id?api-version=2022-09-01"
az_scoped() { az "$@" --subscription "$subscription" --only-show-errors; }
lock="$state_dir/collect.lock"
mkdir "$lock" 2>/dev/null || { echo 'Another collector holds the lock.' >&2;exit 1; }
trap 'rmdir "$lock" 2>/dev/null || true' EXIT
out="$state_dir/collected/$launch_id";mkdir -p "$out"
extract_frames() {
python3 - "$out" "$freeze" "$launch_id" <<'EXTRACT'
import base64,hashlib,io,json,pathlib,re,shutil,tarfile,sys
root=pathlib.Path(sys.argv[1]);expected=sys.argv[2];expected_launch=sys.argv[3]
text=(root/'boot.log').read_text(errors='replace').replace('\r','')
# Ignore corrupt/interleaved lines; repeated chunks repair missing pieces later.
pattern=r'^SPARQ_CHUNK (main) ([0-9a-f]{64}) ([0-9]+) ([0-9]+) ([0-9a-f]{64}) ([A-Za-z0-9+/=]+)$'
candidates={}
for match in re.finditer(pattern,text,re.MULTILINE):
    label,digest,index,count,chunk_digest,encoded=match.groups();index=int(index);count=int(count)
    if not (0<=index<count<=2048 and len(encoded)<=2048):continue
    try:chunk=base64.b64decode(encoded,validate=True)
    except ValueError:continue
    header=f'{label}:{digest}:{index}:{count}:'.encode()
    if hashlib.sha256(header+chunk).hexdigest()!=chunk_digest:continue
    key=(label,digest,count)
    directory=root/'chunks'/f'{label}-{digest}-{count}';directory.mkdir(parents=True,exist_ok=True)
    (directory/'metadata.json').write_text(json.dumps(dict(label=label,digest=digest,count=count)))
    (directory/str(index)).write_bytes(chunk)
    candidates[key]=directory
# Count variants are independent, including previously cached snapshots.
for directory in (root/'chunks').glob('*'):
    if not (directory/'metadata.json').exists():continue
    meta=json.loads((directory/'metadata.json').read_text());label,digest,count=meta['label'],meta['digest'],meta['count']
    if label=='main' and re.fullmatch('[0-9a-f]{64}',digest) and isinstance(count,int) and 1<=count<=2048:
        candidates.setdefault((label,digest,count),directory)
frames=[]
for (label,digest,count),directory in candidates.items():
    if not all((directory/str(i)).exists() for i in range(count)):continue
    data=b''.join((directory/str(i)).read_bytes() for i in range(count))
    if hashlib.sha256(data).hexdigest()!=digest:continue
    target=root/(label+'-'+digest)
    if not target.exists():
        staging=root/(label+'-'+digest+'.new');shutil.rmtree(staging,ignore_errors=True);staging.mkdir()
        try:
            with tarfile.open(fileobj=io.BytesIO(data),mode='r:gz') as archive:
                members=archive.getmembers();total=0
                for member in members:
                    path=pathlib.PurePosixPath(member.name)
                    assert not path.is_absolute() and '..' not in path.parts
                    assert member.isfile() or member.isdir(),'archive contains a nonregular member'
                    total+=member.size
                assert total<=64*1024*1024,'unpacked console archive exceeds budget'
                for member in members:
                    dest=staging/member.name
                    if member.isdir():dest.mkdir(parents=True,exist_ok=True);continue
                    dest.parent.mkdir(parents=True,exist_ok=True)
                    with archive.extractfile(member) as source,dest.open('wb') as output:shutil.copyfileobj(source,output)
            # An initial checkpoint also survives build/calibration failure.
            plan=json.loads((staging/'plan.json').read_text())
            if (staging/'machine.json').exists():
                machine_bytes=(staging/'machine.json').read_bytes();machine=json.loads(machine_bytes)
                assert machine['commit']==expected and machine['environment']=='canonical'
                assert machine['launch_id']==expected_launch
                assert machine['vm_size']=='Standard_D8s_v5' and machine['region'].lower()=='uksouth'
                assert 'azure_compute' not in machine
                machine_digest=hashlib.sha256(machine_bytes).hexdigest()
                for name in ('records.jsonl','sample.jsonl','warmup.jsonl','native-roles.jsonl'):
                    if not (staging/name).exists():continue
                    for line in (staging/name).read_text().splitlines():
                        record=json.loads(line)
                        assert 'machine' not in record and record['machine_sha256']==machine_digest
                        assert all(record[k]==machine[k] for k in ('environment','vm_size','cpu_model','region','image'))
            else:
                assert plan['environment']=='canonical' and plan['commit']==expected and plan['launch_id']==expected_launch
            (staging/'transport.sha256').write_text(digest+'\n');staging.rename(target)
        except Exception as error:
            shutil.rmtree(staging,ignore_errors=True)
            with (root/'rejected-checkpoints.jsonl').open('a') as rejected:
                rejected.write(json.dumps(dict(sha256=digest,error=type(error).__name__))+'\n')
            continue
    frames.append(dict(label=label,sha256=digest,directory=str(target)))
manifest=root/'frames.json';old=json.loads(manifest.read_text()) if manifest.exists() else []
combined={(r['label'],r['sha256']):r for r in old+frames}
manifest.write_text(json.dumps(list(combined.values()),indent=2)+'\n')
assert any(r['label']=='main' for r in combined.values()),'no complete main checkpoint yet'
EXTRACT
}
complete=no
while :; do
  now=$(now_epoch)
  if status=$(arm_status GET "$group_url"); then
    [[ $status == 404 ]] && break
    if [[ $status == 200 ]]; then
      az_scoped group show --name "$rg" --output json > "$out/group.json"
      validate_owner "$out/group.json"
      if az_scoped vm boot-diagnostics get-boot-log --resource-group "$rg" --name "$vm" --output tsv > "$out/boot.log.new"; then
        mv "$out/boot.log.new" "$out/boot.log"
        if extract_frames 2> "$out/extract-status.txt"; then
          if python3 - "$out" <<'FINAL_BOUNDARY'
import json,pathlib,re,sys
root=pathlib.Path(sys.argv[1]);frames={r['sha256']:r for r in json.loads((root/'frames.json').read_text())}
markers=re.findall(r'^=== SPARQ_BENCH_EXIT rc=([0-9]+) sha256=([0-9a-f]{64}) ===$',(root/'boot.log').read_text(),re.MULTILINE)
assert markers, 'no final archive marker'
status,digest=markers[-1];assert digest in frames, 'final checkpoint is not collected yet'
assert (pathlib.Path(frames[digest]['directory'])/'exit-status.txt').read_text().strip()==status
(root/'final-status.json').write_text(json.dumps(dict(campaign_exit_status=int(status),final_archive_sha256=digest))+'\n')
FINAL_BOUNDARY
          then complete=yes;break;fi
        fi
      fi
    fi
  fi
  (( now < deadline - 900 )) || break
  sleep 10
done
# The collection boundary applies even when startup produced no usable archive.
has_checkpoint=no
if [[ -f "$out/boot.log" ]]; then
  if extract_frames 2> "$out/extract-status.txt"; then has_checkpoint=yes;fi
fi
run_status=$(python3 - "$out" "$complete" "$has_checkpoint" <<'COLLECTION_STATUS'
import json,pathlib,sys
out=pathlib.Path(sys.argv[1]);final=out/'final-status.json'
status=json.loads(final.read_text())['campaign_exit_status'] if final.exists() else None
(out/'collection-status.json').write_text(json.dumps(dict(exit_marker_seen=sys.argv[2]=='yes',has_checkpoint=sys.argv[3]=='yes',campaign_exit_status=status,
    cleanup_policy='delete at the fixed collection boundary even without evidence'))+'\n')
print(status if status is not None else 'unknown')
COLLECTION_STATUS
)
# No evidence precondition: missing results must not keep billable resources alive.
delete_owned_group "$(( $(now_epoch) + 3600 ))"
cleanup_control_plane "$receipt"
retire_receipt "$receipt"
echo "Owned group returned 404; roles and subscription deployment removed. Collected bytes: $out"
[[ $has_checkpoint == yes && $complete == yes && $run_status == 0 ]] || { echo 'Evidence is missing, partial or failed; cleanup completed.' >&2;exit 1; }
