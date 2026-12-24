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
VM_LABEL=sparq-recipe=confidential-space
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
create() { tolerate 'already (exists|own)|ALREADY_EXISTS' "$@" >/dev/null; }
# Removal carries on past a failure, so one refused step cannot leave the others
# undone; the script then exits with $FAILED.
remove() { tolerate 'not.?found|does not exist|matched no objects' "$@" >/dev/null || FAILED=1; }
