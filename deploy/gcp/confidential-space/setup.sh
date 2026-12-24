#!/usr/bin/env bash
# One-off project setup for the Confidential Space LWS evaluation. NOT YET RUN.
# Creates billable resources. Run as a project owner:
#
#   PROJECT=my-project REGION=europe-west4 deploy/gcp/confidential-space/setup.sh
#
# Prints the build arguments that Dockerfile needs. No image can use the key
# until policy.sh allows its digest.
#
#   HWMODEL  (GCP_INTEL_TDX) attested hardware the provider admits;
#            GCP_AMD_SEV for the SEV fallback in run.sh
set -euo pipefail

: "${PROJECT:?project id}" "${REGION:?region for the KMS key and bucket}"
HWMODEL=${HWMODEL:-GCP_INTEL_TDX}
[[ $HWMODEL =~ ^GCP_(INTEL_TDX|AMD_SEV)$ ]] || { echo "unsupported HWMODEL $HWMODEL" >&2; exit 2; }
WORKLOAD=sparq-lws-cs@$PROJECT.iam.gserviceaccount.com
BUCKET=$PROJECT-sparq-lws-kek
gc() { gcloud --project "$PROJECT" --quiet "$@"; }

gc services enable compute.googleapis.com confidentialcomputing.googleapis.com \
  cloudkms.googleapis.com iamcredentials.googleapis.com sts.googleapis.com \
  artifactregistry.googleapis.com storage.googleapis.com
gc iam service-accounts create sparq-lws-cs --display-name "sparq LWS confidential workload"
gc projects add-iam-policy-binding "$PROJECT" --condition=None \
  --member "serviceAccount:$WORKLOAD" --role roles/confidentialcomputing.workloadUser >/dev/null
gc artifacts repositories create sparq-lws --repository-format docker --location "$REGION"
gc artifacts repositories add-iam-policy-binding sparq-lws --location "$REGION" \
  --member "serviceAccount:$WORKLOAD" --role roles/artifactregistry.reader >/dev/null

gc kms keyrings create sparq-lws --location "$REGION"
gc kms keys create kek --keyring sparq-lws --location "$REGION" --purpose encryption
gc storage buckets create "gs://$BUCKET" --location "$REGION" \
  --uniform-bucket-level-access --public-access-prevention

# The provider admits only the workload account on a production Confidential
# Space image that is still supported, with debugging off, on the chosen hardware.
gc iam workload-identity-pools create sparq-lws --location global
gc iam workload-identity-pools providers create-oidc attestation \
  --location global --workload-identity-pool sparq-lws \
  --issuer-uri https://confidentialcomputing.googleapis.com/ \
  --allowed-audiences https://sts.googleapis.com \
  --attribute-mapping 'google.subject="lws::" + assertion.submods.gce.project_number + "::" + assertion.submods.gce.instance_id,attribute.image_digest=assertion.submods.container.image_digest' \
  --attribute-condition "assertion.swname == 'CONFIDENTIAL_SPACE' && 'STABLE' in assertion.submods.confidential_space.support_attributes && assertion.dbgstat == 'disabled-since-boot' && assertion.hwmodel == '$HWMODEL' && '$WORKLOAD' in assertion.google_service_accounts"

# Reachable only through Identity-Aware Proxy: this evaluation has no TLS.
gc compute firewall-rules create sparq-lws-iap --direction INGRESS --allow tcp:3000 \
  --source-ranges 35.235.240.0/20 --target-service-accounts "$WORKLOAD"

NUMBER=$(gc projects describe "$PROJECT" --format 'value(projectNumber)')
cat <<OUT
--build-arg WIF_PROVIDER=projects/$NUMBER/locations/global/workloadIdentityPools/sparq-lws/providers/attestation
--build-arg KMS_KEY=projects/$PROJECT/locations/$REGION/keyRings/sparq-lws/cryptoKeys/kek
--build-arg KEK_BUCKET=$BUCKET
OUT
