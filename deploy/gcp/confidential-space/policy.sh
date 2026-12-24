#!/usr/bin/env bash
# Allows or revokes one image digest on the KEK and its bucket. NOT YET RUN.
#
#   PROJECT=... REGION=... deploy/gcp/confidential-space/policy.sh allow  sha256:<hex>
#   PROJECT=... REGION=... deploy/gcp/confidential-space/policy.sh revoke sha256:<hex>
#
# Each digest is its own binding, so an upgrade allows the new digest, hands
# over, then revokes the old one. Revocation takes effect after IAM propagation
# and does not recall a key that a running process already holds.
set -euo pipefail

: "${PROJECT:?project id}" "${REGION:?region}"
case ${1:-} in
  allow) VERB=add-iam-policy-binding ;;
  revoke) VERB=remove-iam-policy-binding ;;
  *) echo "usage: policy.sh allow|revoke sha256:<hex>" >&2; exit 2 ;;
esac
DIGEST=${2:-}
[[ $DIGEST =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "expected sha256:<64 hex>" >&2; exit 2; }
gc() { gcloud --project "$PROJECT" --quiet "$@"; }

NUMBER=$(gc projects describe "$PROJECT" --format 'value(projectNumber)')
MEMBER=principalSet://iam.googleapis.com/projects/$NUMBER/locations/global/workloadIdentityPools/sparq-lws/attribute.image_digest/$DIGEST
gc kms keys "$VERB" kek --keyring sparq-lws --location "$REGION" \
  --member "$MEMBER" --role roles/cloudkms.cryptoKeyEncrypterDecrypter
# Create and read, not delete: the wrapped KEK is write-once for the workload.
for role in objectCreator objectViewer; do
  gc storage buckets "$VERB" "gs://$PROJECT-sparq-lws-kek" \
    --member "$MEMBER" --role "roles/storage.$role"
done
