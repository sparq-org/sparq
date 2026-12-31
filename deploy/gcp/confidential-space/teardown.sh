#!/usr/bin/env bash
# Deletes what setup.sh and run.sh created and marked. NOT YET RUN. Prints the
# full list first. A resource without the mark is left alone and reported as a
# failure. Safe to rerun: absent resources are skipped, except the key itself, and
# every step is tried before a failure is reported.
#
#   KEY_PROJECT=... VM_PROJECT=...            deploy/gcp/confidential-space/teardown.sh vms
#   KEY_PROJECT=... VM_PROJECT=... REGION=... deploy/gcp/confidential-space/teardown.sh vm
#   KEY_PROJECT=... VM_PROJECT=... REGION=... deploy/gcp/confidential-space/teardown.sh key
#
#   vms  the recipe's VMs and their boot disks, stopped ones included
#   vm   the above, then firewall rule, subnet, network, registry with every image
#        in it, and account
#   key  every grant on the KEK, the bucket with its wrapped copy, the identity
#        pool, and all key versions. After the destruction delay, data under this
#        KEK is lost.
#
#   LIST_ONLY=1  stop after printing the list
#
# The empty key and key ring stay. README.md says what deleting them later means.
# shellcheck source=deploy/gcp/confidential-space/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
WORK=$(mktemp -d /tmp/sparq-teardown.XXXXXX)
trap 'rm -rf "$WORK"' EXIT

PLAN=() # one command per entry; no word in them contains a space
add() { PLAN+=("$*"); }

# ours RESOURCE: true if this recipe created it.
ours() {
  local state
  state=$(state_of "$1") || { FAILED=1; return 1; }
  if [[ $state == foreign ]]; then
    echo "left alone: the $1 is not marked as created by this recipe here" >&2
    FAILED=1
  fi
  [[ $state == ours ]]
}

plan_vms() {
  local list name zone creator
  if ! list=$(vm compute instances list --format 'value(name,zone.basename(),labels.created-by)'); then
    FAILED=1
    return
  fi
  while IFS=$'\t' read -r name zone creator; do
    if [[ $creator == "$MARK" ]]; then add vm compute instances delete "$name" --zone "$zone"; fi
  done <<<"$list"
}

# A registry left in another region keeps its images, and no other step would fail
# because of it.
check_other_regions() {
  local list location creator
  if ! list=$(vm artifacts repositories list --location all \
    --format 'value(name.segment(3),labels.created-by)'); then
    FAILED=1
    return
  fi
  while IFS=$'\t' read -r location creator; do
    if [[ $creator == "$MARK" && $location != "$REGION" ]]; then
      echo "left alone: a registry of this recipe in $location; rerun with REGION=$location" >&2
      FAILED=1
    fi
  done <<<"$list"
}

plan_vm_project() {
  plan_vms
  check_other_regions
  if ours firewall; then add vm compute firewall-rules delete sparq-lws-iap; fi
  if ours subnet; then add vm compute networks subnets delete sparq-lws --region "$REGION"; fi
  if ours network; then add vm compute networks delete sparq-lws; fi
  if ours registry; then add vm artifacts repositories delete sparq-lws --location "$REGION"; fi
  if ours account; then
    # Before the account: a deleted account leaves its binding behind.
    add vm projects remove-iam-policy-binding "$VM_PROJECT" --condition=None \
      --member "serviceAccount:$WORKLOAD" --role roles/confidentialcomputing.workloadUser
    add vm iam service-accounts delete "$WORKLOAD"
  fi
}

plan_key_project() {
  local at="--keyring sparq-lws --location $REGION" versions version state
  require_kek
  # Grants first, so no image can use the key while the rest goes. They would
  # otherwise survive on the key and apply again after another setup.
  echo '{"bindings":[]}' >"$WORK/no-grants.json"
  add key kms keys set-iam-policy kek "$WORK/no-grants.json" "$at"
  if ours bucket; then add key storage rm --recursive "gs://$BUCKET"; fi
  if ours pool; then
    if ! state=$(pool_state); then
      FAILED=1
    elif [[ $state != DELETED ]]; then
      add key iam workload-identity-pools delete sparq-lws --location global
    fi
  fi
  # shellcheck disable=SC2086 # $at is several words
  if versions=$(key kms keys versions list --key kek $at \
    --filter 'state:(ENABLED DISABLED)' --format 'value(name.basename())'); then
    for version in $versions; do
      add key kms keys versions destroy "$version" --key kek "$at"
    done
  else
    FAILED=1
  fi
}

# A mistyped project must stop here, not look like one with nothing left in it.
case ${1:-} in
  vms) vm projects describe "$VM_PROJECT" >/dev/null; plan_vms ;;
  vm) : "${REGION:?region}"; vm projects describe "$VM_PROJECT" >/dev/null; plan_vm_project ;;
  key) : "${REGION:?region}"; key projects describe "$KEY_PROJECT" >/dev/null; plan_key_project ;;
  *) echo "usage: teardown.sh vms|vm|key" >&2; exit 2 ;;
esac

echo "To run (key: project $KEY_PROJECT, vm: project $VM_PROJECT), ${#PLAN[@]} steps:"
if ((${#PLAN[@]})); then
  printf '  %s\n' "${PLAN[@]}"
  for step in "${PLAN[@]}"; do
    # shellcheck disable=SC2086 # each word is one argument
    [[ ${LIST_ONLY:-} == 1 ]] || remove $step
  done
fi
((FAILED == 0)) || echo "teardown incomplete; see the messages above" >&2
exit "$FAILED"
