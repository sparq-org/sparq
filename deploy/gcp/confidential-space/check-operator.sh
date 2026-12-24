#!/usr/bin/env bash
# Checks that the person who runs the VMs cannot use the KEK. NOT YET RUN.
# Sign in as that person. WRAPPED_KEK is the stored ciphertext, which an owner of
# KEY_PROJECT copies out after the first release; it is not secret.
#
#   KEY_PROJECT=... VM_PROJECT=... REGION=... deploy/gcp/confidential-space/check-operator.sh WRAPPED_KEK
#
# Exits 0 only when Google refuses every attempt for lack of the named permission.
# It covers use of the key by the signed-in account, not changes to its policy.
# shellcheck source=deploy/gcp/confidential-space/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
: "${REGION:?region}"
[[ -s ${1:-} ]] || { echo "usage: check-operator.sh WRAPPED_KEK" >&2; exit 2; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
base64 -d "$1" >"$WORK/ciphertext"
printf %s sparq-lws-confidential-kek-v1 >"$WORK/aad"
head -c 32 /dev/zero >"$WORK/plaintext"
KEY=projects/$KEY_PROJECT/locations/$REGION/keyRings/sparq-lws/cryptoKeys/kek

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

# Billed to VM_PROJECT: with KEY_PROJECT, lack of access to that project's quota
# would be refused first and hide a grant on the key.
must_refuse cloudkms.cryptoKeyVersions.useToDecrypt vm kms decrypt --key "$KEY" \
  --ciphertext-file "$WORK/ciphertext" --additional-authenticated-data-file "$WORK/aad" --plaintext-file -
must_refuse cloudkms.cryptoKeyVersions.useToEncrypt vm kms encrypt --key "$KEY" \
  --plaintext-file "$WORK/plaintext" --additional-authenticated-data-file "$WORK/aad" --ciphertext-file -
must_refuse storage.objects.get vm storage cat "gs://$BUCKET/sparq-lws-kek.wrapped"
exit "$FAILED"
