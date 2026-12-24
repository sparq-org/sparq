#!/usr/bin/env bash
# Creates one Confidential Space VM running the evaluation image. NOT YET RUN.
# Creates billable resources. Compute Engine deletes a VM that is still running
# after MAX_RUN, with every byte the server stored. A VM that STOPS first, as it
# does when the key is refused, is not deleted: it and its disk stay until you
# delete them with the printed command or `teardown.sh vms`.
#
#   KEY_PROJECT=... VM_PROJECT=... ZONE=... deploy/gcp/confidential-space/run.sh IMAGE@sha256:<hex>
#
#   MACHINE_TYPE  (c3-standard-4) a type that offers CC_TYPE in ZONE
#   CC_TYPE       (TDX) or SEV, with an N2D MACHINE_TYPE and setup.sh HWMODEL=GCP_AMD_SEV
#   MAX_RUN       (2h)
#   DISK_GB       (50) boot disk; the encrypted scratch space is taken from it
# shellcheck source=deploy/gcp/confidential-space/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
: "${ZONE:?zone in the REGION given to setup.sh}"
REF=${1:-}
[[ $REF =~ @sha256:[0-9a-f]{64}$ ]] || { echo "usage: run.sh IMAGE@sha256:<64 hex>" >&2; exit 2; }
VM=sparq-lws-cs-$(date +%s)

vm compute instances create "$VM" \
  --zone "$ZONE" \
  --labels "created-by=$MARK" \
  --subnet sparq-lws \
  --machine-type "${MACHINE_TYPE:-c3-standard-4}" \
  --confidential-compute-type "${CC_TYPE:-TDX}" \
  --maintenance-policy TERMINATE \
  --shielded-secure-boot \
  --image-project confidential-space-images \
  --image-family confidential-space \
  --boot-disk-size "${DISK_GB:-50}GB" \
  --service-account "$WORKLOAD" \
  --scopes cloud-platform \
  --max-run-duration "${MAX_RUN:-2h}" \
  --instance-termination-action DELETE \
  --metadata "tee-image-reference=$REF,tee-restart-policy=Never"

cat <<OUT
Probe:  gcloud --project $VM_PROJECT compute start-iap-tunnel $VM 3000 --local-host-port localhost:3000 --zone $ZONE
        curl -fsS http://localhost:3000/readyz
Delete: gcloud --project $VM_PROJECT compute instances delete $VM --zone $ZONE
OUT
