#!/usr/bin/env bash
# Creates one Confidential Space VM running the evaluation image. NOT YET RUN.
# Creates billable resources; Compute Engine deletes the VM, and with it every
# byte the server stored, after MAX_RUN.
#
#   PROJECT=... ZONE=... deploy/gcp/confidential-space/run.sh IMAGE@sha256:<hex>
#
#   MACHINE_TYPE  (c3-standard-4) a type that offers CC_TYPE in ZONE
#   CC_TYPE       (TDX) or SEV, with an N2D MACHINE_TYPE and setup.sh HWMODEL=GCP_AMD_SEV
#   MAX_RUN       (2h)
#   DISK_GB       (50) boot disk; the encrypted scratch space is taken from it
set -euo pipefail

: "${PROJECT:?project id}" "${ZONE:?zone}"
REF=${1:-}
[[ $REF =~ @sha256:[0-9a-f]{64}$ ]] || { echo "usage: run.sh IMAGE@sha256:<64 hex>" >&2; exit 2; }
VM=sparq-lws-cs-$(date +%s)

gcloud --project "$PROJECT" --quiet compute instances create "$VM" \
  --zone "$ZONE" \
  --machine-type "${MACHINE_TYPE:-c3-standard-4}" \
  --confidential-compute-type "${CC_TYPE:-TDX}" \
  --maintenance-policy TERMINATE \
  --shielded-secure-boot \
  --image-project confidential-space-images \
  --image-family confidential-space \
  --boot-disk-size "${DISK_GB:-50}GB" \
  --service-account "sparq-lws-cs@$PROJECT.iam.gserviceaccount.com" \
  --scopes cloud-platform \
  --max-run-duration "${MAX_RUN:-2h}" \
  --instance-termination-action DELETE \
  --metadata "tee-image-reference=$REF,tee-restart-policy=Never"

cat <<OUT
Probe: gcloud --project $PROJECT compute start-iap-tunnel $VM 3000 --local-host-port localhost:3000 --zone $ZONE
       curl -fsS http://localhost:3000/readyz
Stop:  gcloud --project $PROJECT compute instances delete $VM --zone $ZONE
OUT
