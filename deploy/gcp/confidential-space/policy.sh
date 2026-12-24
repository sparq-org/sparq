#!/usr/bin/env bash
# Allows or revokes one image digest on the KEK and its bucket. NOT YET RUN.
# Run by an owner of KEY_PROJECT, who should not also run the VMs.
#
#   KEY_PROJECT=... VM_PROJECT=... REGION=... deploy/gcp/confidential-space/policy.sh allow  sha256:<hex>
#   KEY_PROJECT=... VM_PROJECT=... REGION=... deploy/gcp/confidential-space/policy.sh revoke sha256:<hex>
#
# Each digest is its own binding, so an upgrade allows the new digest, hands
# over, then revokes the old one. Both are safe to rerun. Revocation takes effect
# after IAM propagation and does not recall a key that a process already holds.
# Both stop if REGION has no key of this recipe, so a revoke cannot miss it.
# shellcheck source=deploy/gcp/confidential-space/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
: "${REGION:?region}"

case ${1:-} in
  allow) VERB=add; apply() { key "$@"; } ;;
  revoke) VERB=remove; apply() { remove key "$@"; } ;;
  *) echo "usage: policy.sh allow|revoke sha256:<hex>" >&2; exit 2 ;;
esac
DIGEST=${2:-}
[[ $DIGEST =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "expected sha256:<64 hex>" >&2; exit 2; }

require_kek
NUMBER=$(key projects describe "$KEY_PROJECT" --format 'value(projectNumber)')
MEMBER=principalSet://iam.googleapis.com/projects/$NUMBER/locations/global/workloadIdentityPools/sparq-lws/attribute.image_digest/$DIGEST
apply kms keys "$VERB-iam-policy-binding" kek --keyring sparq-lws --location "$REGION" \
  --member "$MEMBER" --role roles/cloudkms.cryptoKeyEncrypterDecrypter
# Create and read, not delete: the wrapped KEK is write-once for the workload.
for role in objectCreator objectViewer; do
  apply storage buckets "$VERB-iam-policy-binding" "gs://$BUCKET" \
    --member "$MEMBER" --role "roles/storage.$role"
done
exit "$FAILED"
