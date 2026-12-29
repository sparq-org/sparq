#!/usr/bin/env bash
# One-off owner setup of a GCP project for the Confidential Space TEE measurement.
# Run as a project owner, for example in Cloud Shell: bash setup-project.sh <project>
set -u
P=${1:?project id}
L=sparq-bench-launcher@$P.iam.gserviceaccount.com; W=sparq-tee-workload@$P.iam.gserviceaccount.com
gcloud services enable confidentialcomputing.googleapis.com artifactregistry.googleapis.com --project $P
gcloud artifacts repositories create sparq-tee --repository-format=docker --location=europe-west2 --project $P
gcloud iam service-accounts create sparq-tee-workload --display-name="sparq TEE workload" --project $P
gcloud projects add-iam-policy-binding $P --member=serviceAccount:$W --role=roles/confidentialcomputing.workloadUser --condition=None -q >/dev/null
gcloud projects add-iam-policy-binding $P --member=serviceAccount:$W --role=roles/logging.logWriter --condition=None -q >/dev/null
gcloud artifacts repositories add-iam-policy-binding sparq-tee --location=europe-west2 --project $P --member=serviceAccount:$W --role=roles/artifactregistry.reader -q >/dev/null
gcloud artifacts repositories add-iam-policy-binding sparq-tee --location=europe-west2 --project $P --member=serviceAccount:$L --role=roles/artifactregistry.writer -q >/dev/null
gcloud iam service-accounts add-iam-policy-binding $W --project $P --member=serviceAccount:$L --role=roles/iam.serviceAccountUser -q >/dev/null
echo SETUP-DONE
