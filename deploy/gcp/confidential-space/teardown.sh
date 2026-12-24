#!/usr/bin/env bash
# Removes what setup.sh and run.sh created. NOT YET RUN. Safe to rerun: absent
# resources are skipped, and every step is tried before a failure is reported.
#
#   KEY_PROJECT=... VM_PROJECT=...            deploy/gcp/confidential-space/teardown.sh vms
#   KEY_PROJECT=... VM_PROJECT=... REGION=... deploy/gcp/confidential-space/teardown.sh vm
#   KEY_PROJECT=... VM_PROJECT=... REGION=... deploy/gcp/confidential-space/teardown.sh key
#
#   vms  the recipe's VMs and their disks, stopped ones included
#   vm   the above, then firewall rule, subnet, network, registry and account
#   key  every grant on the KEK, its wrapped copy, the identity pool, and all key
#        versions. After the destruction delay, data under this KEK is lost.
#
# Cloud KMS keeps the empty key and key ring; neither can be deleted.
# shellcheck source=deploy/gcp/confidential-space/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

remove_vms() {
  local list name zone
  if ! list=$(vm compute instances list --filter "labels.$VM_LABEL" --format 'value(name,zone.basename())'); then
    FAILED=1
    return
  fi
  while read -r name zone; do
    [[ -z $name ]] || remove vm compute instances delete "$name" --zone "$zone" --delete-disks all
  done <<<"$list"
}

remove_vm_project() {
  remove_vms
  remove vm compute firewall-rules delete sparq-lws-iap
  remove vm compute networks subnets delete sparq-lws --region "$REGION"
  remove vm compute networks delete sparq-lws
  remove vm artifacts repositories delete sparq-lws --location "$REGION"
  # Before the account: a deleted account leaves its binding behind.
  remove vm projects remove-iam-policy-binding "$VM_PROJECT" --condition=None \
    --member "serviceAccount:$WORKLOAD" --role roles/confidentialcomputing.workloadUser
  remove vm iam service-accounts delete "$WORKLOAD"
}

remove_key_project() {
  local versions version
  # Grants first, so no image can use the key while the rest goes. They would
  # otherwise survive on the key and apply again after another setup.
  remove key kms keys set-iam-policy kek <(echo '{"bindings":[]}') \
    --keyring sparq-lws --location "$REGION"
  remove key storage rm --recursive "gs://$BUCKET"
  remove key iam workload-identity-pools delete sparq-lws --location global
  if versions=$(tolerate 'not.?found' key kms keys versions list --key kek --keyring sparq-lws \
    --location "$REGION" --filter 'state:(ENABLED DISABLED)' --format 'value(name.basename())'); then
    for version in $versions; do
      remove key kms keys versions destroy "$version" --key kek --keyring sparq-lws --location "$REGION"
    done
  else
    FAILED=1
  fi
}

# A mistyped project must stop here, not look like one with nothing left in it.
case ${1:-} in
  vms) vm projects describe "$VM_PROJECT" >/dev/null; remove_vms ;;
  vm) : "${REGION:?region}"; vm projects describe "$VM_PROJECT" >/dev/null; remove_vm_project ;;
  key) : "${REGION:?region}"; key projects describe "$KEY_PROJECT" >/dev/null; remove_key_project ;;
  *) echo "usage: teardown.sh vms|vm|key" >&2; exit 2 ;;
esac
((FAILED == 0)) || echo "teardown incomplete; see the failures above and rerun" >&2
exit "$FAILED"
