#!/usr/bin/env bash
# Project setup for the Confidential Space LWS evaluation. NOT YET RUN.
# Creates billable resources. Safe to rerun: existing resources are kept, and the
# identity provider is updated to the current HWMODEL.
#
#   KEY_PROJECT=... VM_PROJECT=... REGION=... deploy/gcp/confidential-space/setup.sh key
#   KEY_PROJECT=... VM_PROJECT=... REGION=... deploy/gcp/confidential-space/setup.sh vm
#
# Each half is run by an owner of that project; different people should own them.
# `key` prints the build arguments that Dockerfile needs. No image can use the
# key until policy.sh allows its digest.
#
#   HWMODEL  (GCP_INTEL_TDX) attested hardware the provider admits;
#            GCP_AMD_SEV for the SEV fallback in run.sh
# shellcheck source=deploy/gcp/confidential-space/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
: "${REGION:?region}"

setup_vm() {
  # Cloud KMS is enabled here only so that check-operator.sh reaches the key's own
  # access check instead of stopping at a disabled API.
  vm services enable compute.googleapis.com confidentialcomputing.googleapis.com \
    iam.googleapis.com artifactregistry.googleapis.com cloudkms.googleapis.com
  create vm iam service-accounts create sparq-lws-cs --display-name "sparq LWS confidential workload"
  vm projects add-iam-policy-binding "$VM_PROJECT" --condition=None \
    --member "serviceAccount:$WORKLOAD" --role roles/confidentialcomputing.workloadUser >/dev/null
  create vm artifacts repositories create sparq-lws --repository-format docker --location "$REGION"
  vm artifacts repositories add-iam-policy-binding sparq-lws --location "$REGION" \
    --member "serviceAccount:$WORKLOAD" --role roles/artifactregistry.reader >/dev/null

  # A network of its own: unlike the default network it starts with no rule that
  # admits other VMs, so the rule below is the only way in. Identity-Aware Proxy
  # is that way because this evaluation has no TLS.
  create vm compute networks create sparq-lws --subnet-mode custom
  create vm compute networks subnets create sparq-lws --network sparq-lws \
    --region "$REGION" --range 10.88.0.0/24
  create vm compute firewall-rules create sparq-lws-iap --network sparq-lws \
    --direction INGRESS --allow tcp:3000 \
    --source-ranges 35.235.240.0/20 --target-service-accounts "$WORKLOAD"
}

setup_key() {
  local hwmodel=${HWMODEL:-GCP_INTEL_TDX} number state owner provider
  [[ $hwmodel =~ ^GCP_(INTEL_TDX|AMD_SEV)$ ]] || { echo "unsupported HWMODEL $hwmodel" >&2; exit 2; }
  number=$(key projects describe "$KEY_PROJECT" --format 'value(projectNumber)')
  key services enable cloudkms.googleapis.com iam.googleapis.com sts.googleapis.com \
    storage.googleapis.com

  create key kms keyrings create sparq-lws --location "$REGION"
  create key kms keys create kek --keyring sparq-lws --location "$REGION" --purpose encryption
  # After teardown.sh the key still exists, but without a usable version.
  state=$(key kms keys describe kek --keyring sparq-lws --location "$REGION" \
    --format 'value(primary.state)')
  if [[ $state != ENABLED ]]; then
    key kms keys versions create --key kek --keyring sparq-lws --location "$REGION" --primary
  fi
  create key storage buckets create "gs://$BUCKET" --location "$REGION" \
    --uniform-bucket-level-access --public-access-prevention --soft-delete-duration 0
  # Bucket names are global, so an existing one may belong to another project.
  owner=$(key storage buckets describe "gs://$BUCKET" --raw --format 'value(projectNumber)')
  if [[ $owner != "$number" ]]; then
    echo "gs://$BUCKET does not belong to $KEY_PROJECT" >&2
    exit 1
  fi

  # The pool belongs with the key: whoever edits it decides what counts as an
  # allowed image. A deleted pool keeps its name for a while, hence undelete.
  create key iam workload-identity-pools create sparq-lws --location global
  state=$(key iam workload-identity-pools describe sparq-lws --location global --format 'value(state)')
  if [[ $state == DELETED ]]; then
    key iam workload-identity-pools undelete sparq-lws --location global >/dev/null
  fi
  # The provider admits only the workload account on a production Confidential
  # Space image that is still supported, with debugging off, on the chosen hardware.
  provider=(attestation --location global --workload-identity-pool sparq-lws
    --issuer-uri https://confidentialcomputing.googleapis.com/
    --allowed-audiences https://sts.googleapis.com
    --attribute-mapping 'google.subject="lws::" + assertion.submods.gce.project_number + "::" + assertion.submods.gce.instance_id,attribute.image_digest=assertion.submods.container.image_digest'
    --attribute-condition "assertion.swname == 'CONFIDENTIAL_SPACE' && 'STABLE' in assertion.submods.confidential_space.support_attributes && assertion.dbgstat == 'disabled-since-boot' && assertion.hwmodel == '$hwmodel' && '$WORKLOAD' in assertion.google_service_accounts")
  create key iam workload-identity-pools providers create-oidc "${provider[@]}"
  key iam workload-identity-pools providers update-oidc "${provider[@]}" >/dev/null

  cat <<OUT
--build-arg WIF_PROVIDER=projects/$number/locations/global/workloadIdentityPools/sparq-lws/providers/attestation
--build-arg KMS_KEY=projects/$KEY_PROJECT/locations/$REGION/keyRings/sparq-lws/cryptoKeys/kek
--build-arg KEK_BUCKET=$BUCKET
OUT
}

case ${1:-} in
  key) setup_key ;;
  vm) setup_vm ;;
  *) echo "usage: setup.sh key|vm" >&2; exit 2 ;;
esac
