#!/usr/bin/env bash
# Shared by the scripts beside it; not run on its own.
#
# KEY_PROJECT holds the KEK, its wrapped copy and the identity pool that admits
# images to it. VM_PROJECT holds the VMs, network and registry. An owner of
# KEY_PROJECT can use the key without any attestation, so the people who run the
# VMs must hold no role there, directly or through a shared folder.
# shellcheck disable=SC2034 # several settings are read only by the sourcing scripts
set -euo pipefail

: "${KEY_PROJECT:?project for the KEK}" "${VM_PROJECT:?project for the VMs}"
if [[ $KEY_PROJECT == "$VM_PROJECT" ]]; then
  if [[ ${ALLOW_SINGLE_PROJECT_DEMO:-} != 1 ]]; then
    echo "KEY_PROJECT and VM_PROJECT must differ (ALLOW_SINGLE_PROJECT_DEMO=1 for a mechanics-only demo)" >&2
    exit 2
  fi
  cat >&2 <<'WARN'
WARNING: single-project demo. The project's owners can decrypt the KEK directly,
replace its wrapped copy, and admit any image. Attestation protects the data from
none of them, and check-operator.sh is expected to fail. This shows that the
release mechanism runs, not that it protects anything from the operator.
WARN
fi

BUCKET=$KEY_PROJECT-sparq-lws-kek
WORKLOAD=sparq-lws-cs@$VM_PROJECT.iam.gserviceaccount.com
# On everything setup.sh and run.sh create: a `created-by` label, or the
# description where a resource has no labels. Only the key ring can carry neither.
MARK=sparq-confidential-space
FAILED=0

key() { gcloud --project "$KEY_PROJECT" --quiet "$@"; }
vm() { gcloud --project "$VM_PROJECT" --quiet "$@"; }

# tolerate REGEX CMD...: run CMD. A failure whose message matches REGEX means the
# wanted state already holds; any other failure is printed and returned.
tolerate() {
  local pattern=$1 message
  shift
  if ! { message=$("$@" 2>&1 >&3 3>&-); } 3>&1; then
    if grep -qiE "$pattern" <<<"$message"; then return 0; fi
    printf 'failed: %s\n%s\n' "$*" "$message" >&2
    return 1
  fi
}
ABSENT='not.?found|does not exist'

# describe RESOURCE: print its name and mark, separated by a tab.
describe() {
  local labelled='value(name,labels.created-by)' described='value(name,description)'
  case $1 in
    account) vm iam service-accounts describe "$WORKLOAD" --format "$described" ;;
    registry) vm artifacts repositories describe sparq-lws --location "$REGION" --format "$labelled" ;;
    network) vm compute networks describe sparq-lws --format "$described" ;;
    subnet) vm compute networks subnets describe sparq-lws --region "$REGION" --format "$described" ;;
    firewall) vm compute firewall-rules describe sparq-lws-iap --format "$described" ;;
    kek) key kms keys describe kek --keyring sparq-lws --location "$REGION" --format "$labelled" ;;
    bucket) key storage buckets describe "gs://$BUCKET" --raw \
      --format 'value(name,projectNumber,labels.created-by)' ;;
    pool) key iam workload-identity-pools describe sparq-lws --location global --format "$described" ;;
    provider) key iam workload-identity-pools providers describe attestation --location global \
      --workload-identity-pool sparq-lws --format "$described" ;;
  esac
}

# state_of RESOURCE: print absent, ours or foreign. Fails if Google does not say.
state_of() {
  local found number wanted=$'\t'$MARK
  if [[ $1 == bucket ]]; then
    # Bucket names are global, so an existing one may belong to another project.
    number=$(key projects describe "$KEY_PROJECT" --format 'value(projectNumber)') || return
    wanted=$'\t'$number$wanted
  fi
  found=$(tolerate "$ABSENT" describe "$1") || return
  case $found in
    '') echo absent ;;
    *"$wanted") echo ours ;;
    *) echo foreign ;;
  esac
}

# A deleted pool stays visible, and keeps its name, for a while.
pool_state() { key iam workload-identity-pools describe sparq-lws --location global --format 'value(state)'; }

# teardown.sh leaves the key itself, so one that is absent means a wrong REGION, or
# that its owner deleted it.
require_kek() {
  local state
  state=$(state_of kek)
  if [[ $state != ours ]]; then
    echo "no key created by this recipe in $KEY_PROJECT, $REGION ($state); nothing changed." \
      "REGION may be wrong, or the key was deleted" >&2
    exit 1
  fi
}

# Removal carries on past a failure, so one refused step cannot leave the others
# undone; the script then exits with $FAILED.
remove() { tolerate "$ABSENT|matched no objects" "$@" >/dev/null || FAILED=1; }
