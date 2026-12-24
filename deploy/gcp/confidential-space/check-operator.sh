#!/usr/bin/env bash
# Checks that the person who runs the VMs cannot use the KEK. NOT YET RUN.
# Sign in as that person. KMS_KEY is the full key name that `setup.sh key` printed
# and the image was built with. WRAPPED_KEK is the stored ciphertext, which an
# owner of KEY_PROJECT copies out after the first release; it is not secret.
#
#   KEY_PROJECT=... VM_PROJECT=... deploy/gcp/confidential-space/check-operator.sh KMS_KEY WRAPPED_KEK
#
# Exits 0 only when Google refuses every attempt for lack of the named permission.
# Google words that refusal the same way for a key or bucket that does not exist, so
# the result counts only for the names printed: the key's owner must compare them.
# It covers use of the key by the signed-in account, not changes to its policy.
# shellcheck source=deploy/gcp/confidential-space/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
KMS_KEY=${1:-}
[[ $KMS_KEY =~ ^projects/$KEY_PROJECT/locations/[a-z0-9-]+/keyRings/sparq-lws/cryptoKeys/kek$ && -s ${2:-} ]] || {
  echo "usage: check-operator.sh projects/$KEY_PROJECT/locations/<region>/keyRings/sparq-lws/cryptoKeys/kek WRAPPED_KEK" >&2
  exit 2
}

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
base64 -d "$2" >"$WORK/ciphertext"
printf %s sparq-lws-confidential-kek-v1 >"$WORK/aad"
head -c 32 /dev/zero >"$WORK/plaintext"

# must_refuse PERMISSION CMD...
must_refuse() {
  local permission=$1 message
  shift
  if message=$("$@" 2>&1 >/dev/null); then
    echo "NOT REFUSED: this account has $permission" >&2
    FAILED=1
  elif grep -qF "$permission" <<<"$message"; then
    echo "refused: $permission"
  else
    printf 'INCONCLUSIVE for %s:\n%s\n' "$permission" "$message" >&2
    FAILED=1
  fi
}

# These command groups send no quota project unless the operator configured
# billing/quota_project. A refusal from that project is reported as inconclusive.
must_refuse cloudkms.cryptoKeyVersions.useToDecrypt vm kms decrypt --key "$KMS_KEY" \
  --ciphertext-file "$WORK/ciphertext" --additional-authenticated-data-file "$WORK/aad" --plaintext-file -
must_refuse cloudkms.cryptoKeyVersions.useToEncrypt vm kms encrypt --key "$KMS_KEY" \
  --plaintext-file "$WORK/plaintext" --additional-authenticated-data-file "$WORK/aad" --ciphertext-file -
must_refuse storage.objects.get vm storage cat "gs://$BUCKET/sparq-lws-kek.wrapped"

cat <<OUT
Tested key:    $KMS_KEY
Tested bucket: gs://$BUCKET
A refusal looks the same when these do not exist. The key's owner must confirm
that both are the ones in use, or the refusals prove nothing.
OUT
exit "$FAILED"
