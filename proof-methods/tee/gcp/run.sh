#!/usr/bin/env bash
# Runs the TEE attestation measurement on Google Cloud Confidential Space:
# creates one Confidential VM (n2d-standard-2, AMD SEV) that launches the
# workload image, collects the workload's result lines from the serial
# console, and deletes the VM.
#
# usage: proof-methods/tee/gcp/run.sh IMAGE_REF
#   IMAGE_REF  the image by digest, REGISTRY/REPOSITORY@sha256:<hex>, as
#              build-image.sh prints it. The workload reports the digest its
#              tokens state, and the run fails unless it is this one.
#
# The launch sets no container environment: a verifier refuses tokens from
# such a launch. build-image.sh fixes the repetitions in the image.
#
# Writes one JSON object per (query, credentials) to $OUT
# (default tee-attestation-gcp.jsonl), and the raw serial console to
# $OUT.serial.log. Exits non-zero unless the workload reports success and
# every line states the digest of IMAGE_REF.
#
# Environment:
#   PROJECT          (sparq-zk-paper-bench)
#   ZONE             (europe-west2-a; europe-west2-b also offers N2D)
#   SERVICE_ACCOUNT  (sparq-tee-workload@sparq-zk-paper-bench.iam.gserviceaccount.com)
#   VM_NAME          (sparq-tee-cs-<unix time>)
#   TIMEOUT_SECS     (5400) how long to wait for the workload's done line
#   POLL_SECS        (20)
#
# The service account needs Confidential Space workload access
# (roles/confidentialcomputing.workloadUser), read access to the image's
# repository and log writing. gcloud runs with CLOUDSDK_AUTH_ACCESS_TOKEN
# unset, so the account of CLOUDSDK_CONFIG (or the default configuration) is
# used. The VM is created with --max-run-duration=2h and
# --instance-termination-action=DELETE, so Compute Engine deletes it even if
# this script dies before its own cleanup.
set -euo pipefail

REF=${1:?usage: run.sh REGISTRY/REPOSITORY@sha256:<hex>}
if [ $# -gt 1 ]; then
  echo "run.sh takes only IMAGE_REF; set REPS for build-image.sh" >&2
  exit 2
fi
DIGEST=${REF##*@}
if [[ $REF != *@* || ! $DIGEST =~ ^sha256:[0-9a-f]{64}$ ]]; then
  echo "IMAGE_REF must name the image by digest (...@sha256:<64 hex>)" >&2
  exit 2
fi
PROJECT=${PROJECT:-sparq-zk-paper-bench}
ZONE=${ZONE:-europe-west2-a}
SERVICE_ACCOUNT=${SERVICE_ACCOUNT:-sparq-tee-workload@sparq-zk-paper-bench.iam.gserviceaccount.com}
VM=${VM_NAME:-sparq-tee-cs-$(date +%s)}
TIMEOUT_SECS=${TIMEOUT_SECS:-5400}
POLL_SECS=${POLL_SECS:-20}
OUT=${OUT:-tee-attestation-gcp.jsonl}
RESULT_MARKER='SPARQ-TEE-RESULT '
DONE_MARKER='SPARQ-TEE-DONE '

gc() { env -u CLOUDSDK_AUTH_ACCESS_TOKEN gcloud --project "$PROJECT" "$@"; }

WORK=$(mktemp -d)
CREATING=0
cleanup() {
  if [ "$CREATING" = 1 ]; then
    if ! gc compute instances delete "$VM" --zone "$ZONE" --quiet >&2; then
      echo "warning: could not delete $VM in $ZONE; Compute Engine deletes it at its 2h limit" >&2
    fi
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

echo "creating $VM in $ZONE for $REF" >&2
# Mark the VM as ours only once create succeeds, so a failed create (for
# example a name clash) never deletes an instance this run did not make. A
# create that fails half-way is still removed by --max-run-duration.
gc compute instances create "$VM" \
  --zone "$ZONE" \
  --machine-type n2d-standard-2 \
  --confidential-compute-type SEV \
  --maintenance-policy TERMINATE \
  --shielded-secure-boot \
  --image-project confidential-space-images \
  --image-family confidential-space \
  --service-account "$SERVICE_ACCOUNT" \
  --scopes cloud-platform \
  --max-run-duration 2h \
  --instance-termination-action DELETE \
  --metadata "tee-image-reference=$REF,tee-container-log-redirect=true" >&2
CREATING=1

# Poll the serial console. get-serial-port-output names the offset of the
# next unread byte on stderr; reading from there keeps lines whole across
# polls and survives the console buffer dropping old output.
SERIAL="$WORK/serial"
: > "$SERIAL"
START=0
DEADLINE=$((SECONDS + TIMEOUT_SECS))
while :; do
  if gc compute instances get-serial-port-output "$VM" --zone "$ZONE" --port 1 \
    --start "$START" > "$WORK/chunk" 2> "$WORK/stderr"; then
    NEXT=$(grep -o -- '--start=[0-9]*' "$WORK/stderr" | tail -n 1 | cut -d= -f2 || true)
    if [ -n "$NEXT" ]; then
      cat "$WORK/chunk" >> "$SERIAL"
      START=$NEXT
    elif [ "$START" = 0 ]; then
      cp "$WORK/chunk" "$SERIAL"
    fi
  else
    echo "serial console not readable yet: $(tail -n 1 "$WORK/stderr")" >&2
  fi
  if grep -q -- "$DONE_MARKER" "$SERIAL"; then
    break
  fi
  if [ "$SECONDS" -ge "$DEADLINE" ]; then
    echo "timed out after ${TIMEOUT_SECS}s without the workload's done line" >&2
    break
  fi
  sleep "$POLL_SECS"
done

tr -d '\r' < "$SERIAL" > "$OUT.serial.log"
sed -n "s/.*$RESULT_MARKER//p" "$OUT.serial.log" > "$OUT"
DONE=$(sed -n "s/.*$DONE_MARKER//p" "$OUT.serial.log" | tail -n 1)
echo "$(wc -l < "$OUT") result lines in $OUT; done: ${DONE:-none}" >&2
python3 -I - "$OUT" "$DONE" "$DIGEST" <<'PY'
import json, sys
path, done, digest = sys.argv[1:]
done = json.loads(done) if done else {"status": "missing"}
if done["status"] != "ok":
    sys.exit(1)
# Each result line must be one JSON object about the launched image.
for entry in [done, *map(json.loads, open(path))]:
    if entry["image_digest"] != digest:
        sys.exit(f"the workload states image {entry['image_digest']}, not {digest}")
PY
