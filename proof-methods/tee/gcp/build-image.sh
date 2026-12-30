#!/usr/bin/env bash
# Builds the Confidential Space workload image without a container daemon and
# pushes it to Artifact Registry over the OCI distribution API.
#
# usage: proof-methods/tee/gcp/build-image.sh
#
# The image has one layer: the static (x86_64-unknown-linux-musl)
# sparq-vcq-tee-cs binary and a CA bundle. Its config carries the Confidential
# Space launch policy: container logs may be redirected (to the serial
# console). The operator can neither replace the command nor set an
# environment variable, so the settings of the measurement are fixed here.
#
# The last line on stdout is the pushed image by digest,
#   europe-west2-docker.pkg.dev/<repository>@sha256:<hex>
# Pass the whole reference to run.sh. The image is for measurement only, so
# never approve its digest in a policy. Everything else goes to stderr.
#
# Environment:
#   REPS        (21) repetitions per query and credential count, fixed in the
#               image, so another value gives another image digest
#   REGISTRY    (europe-west2-docker.pkg.dev)
#   REPOSITORY  (sparq-zk-paper-bench/sparq-tee/sparq-vcq-tee-cs)
#   TAG         (the git commit of this checkout)
#   CA_BUNDLE   (/etc/ssl/certs/ca-certificates.crt) PEM bundle to ship
#   OUT         directory to keep the OCI image layout in (default: discarded)
#   PUSH=0      assemble the image only, do not push
#   CC_x86_64_unknown_linux_musl (clang) C compiler for ring
#
# Needs rustup (adds the musl target if missing), clang, GNU tar, gzip,
# sha256sum, python3, curl and, to push, gcloud signed in to an account that
# may write to the repository. gcloud runs with CLOUDSDK_AUTH_ACCESS_TOKEN
# unset, so the account of CLOUDSDK_CONFIG (or the default configuration)
# provides the access token.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
REGISTRY=${REGISTRY:-europe-west2-docker.pkg.dev}
REPOSITORY=${REPOSITORY:-sparq-zk-paper-bench/sparq-tee/sparq-vcq-tee-cs}
TAG=${TAG:-$(git -C "$ROOT" rev-parse HEAD)}
CA_BUNDLE=${CA_BUNDLE:-/etc/ssl/certs/ca-certificates.crt}
PUSH=${PUSH:-1}
export REPS=${REPS:-21}
if [[ ! $REPS =~ ^[1-9][0-9]*$ ]]; then
  echo "REPS must be a positive integer" >&2
  exit 2
fi
TARGET=x86_64-unknown-linux-musl
SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git -C "$ROOT" log -1 --format=%ct)}
export SOURCE_DATE_EPOCH

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
umask 077
OUT=${OUT:-$WORK/oci}

if [ -n "$(git -C "$ROOT" status --porcelain --untracked-files=no)" ]; then
  echo "warning: the checkout has uncommitted changes; tag $TAG does not describe them" >&2
fi

# 1. The static binary.
if ! rustup target list --installed | grep -x "$TARGET" >/dev/null; then
  rustup target add "$TARGET" >&2
fi
CC_x86_64_unknown_linux_musl=${CC_x86_64_unknown_linux_musl:-clang} \
  cargo build --locked --release --manifest-path "$ROOT/proof-methods/Cargo.toml" \
  --target "$TARGET" -p sparq-zk-answers --features confidential-space --bin sparq-vcq-tee-cs >&2
TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT/proof-methods/target}
BIN="$TARGET_DIR/$TARGET/release/sparq-vcq-tee-cs"

# 2. One deterministic layer.
ROOTFS="$WORK/rootfs"
mkdir -p "$ROOTFS/usr/local/bin" "$ROOTFS/etc/ssl/certs" "$ROOTFS/tmp"
chmod 0755 "$ROOTFS/usr" "$ROOTFS/usr/local" "$ROOTFS/usr/local/bin" "$ROOTFS/etc" \
  "$ROOTFS/etc/ssl" "$ROOTFS/etc/ssl/certs"
chmod 1777 "$ROOTFS/tmp"
install -m 0755 "$BIN" "$ROOTFS/usr/local/bin/sparq-vcq-tee-cs"
install -m 0644 "$CA_BUNDLE" "$ROOTFS/etc/ssl/certs/ca-certificates.crt"
tar --create --file "$WORK/layer.tar" --directory "$ROOTFS" \
  --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" \
  --format=posix --pax-option=exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime \
  etc tmp usr
gzip -n -9 < "$WORK/layer.tar" > "$WORK/layer.tar.gz"

# 3. Config and manifest; every digest is the SHA-256 of the exact bytes.
mkdir -p "$OUT/blobs/sha256"
python3 -I - "$WORK" "$OUT" <<'PY'
import datetime, hashlib, json, os, shutil, sys

work, out = sys.argv[1], sys.argv[2]

def sha256(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()

def blob(data):
    digest = sha256(data)
    with open(os.path.join(out, "blobs", "sha256", digest[7:]), "wb") as f:
        f.write(data)
    return digest

def encode(value):
    return json.dumps(value, separators=(",", ":"), sort_keys=True).encode()

created = datetime.datetime.fromtimestamp(
    int(os.environ["SOURCE_DATE_EPOCH"]), datetime.timezone.utc
).strftime("%Y-%m-%dT%H:%M:%SZ")
layer_tar = open(os.path.join(work, "layer.tar"), "rb").read()
layer_gz = open(os.path.join(work, "layer.tar.gz"), "rb").read()
config = encode({
    "architecture": "amd64",
    "os": "linux",
    "created": created,
    "config": {
        "Entrypoint": ["/usr/local/bin/sparq-vcq-tee-cs"],
        "Env": [
            "PATH=/usr/local/bin",
            "SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt",
            "REPS=" + os.environ["REPS"],
        ],
        "WorkingDir": "/",
        "Labels": {
            "tee.launch_policy.log_redirect": "always",
        },
    },
    "rootfs": {"type": "layers", "diff_ids": [sha256(layer_tar)]},
    "history": [{"created": created, "created_by": "proof-methods/tee/gcp/build-image.sh"}],
})
manifest = encode({
    "schemaVersion": 2,
    "mediaType": "application/vnd.oci.image.manifest.v1+json",
    "config": {
        "mediaType": "application/vnd.oci.image.config.v1+json",
        "digest": blob(config),
        "size": len(config),
    },
    "layers": [{
        "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
        "digest": blob(layer_gz),
        "size": len(layer_gz),
    }],
})
manifest_digest = blob(manifest)
with open(os.path.join(out, "oci-layout"), "w") as f:
    f.write('{"imageLayoutVersion":"1.0.0"}')
with open(os.path.join(out, "index.json"), "wb") as f:
    f.write(encode({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.index.v1+json",
        "manifests": [{
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": manifest_digest,
            "size": len(manifest),
        }],
    }))
with open(os.path.join(work, "digests"), "w") as f:
    f.write(f"{blob(config)} config\n{blob(layer_gz)} layer\n{manifest_digest} manifest\n")
PY
CONFIG_DIGEST=$(awk '$2 == "config" {print $1}' "$WORK/digests")
LAYER_DIGEST=$(awk '$2 == "layer" {print $1}' "$WORK/digests")
MANIFEST_DIGEST=$(awk '$2 == "manifest" {print $1}' "$WORK/digests")
blob_path() { echo "$OUT/blobs/sha256/${1#sha256:}"; }
echo "layer $LAYER_DIGEST config $CONFIG_DIGEST manifest $MANIFEST_DIGEST" >&2

if [ "$PUSH" != 1 ]; then
  echo "not pushed (PUSH=$PUSH); OCI layout in $OUT" >&2
  echo "$REGISTRY/$REPOSITORY@$MANIFEST_DIGEST"
  exit 0
fi

# 4. Push. The registry names its token endpoint in the 401 challenge; the
# gcloud access token is exchanged there for a repository-scoped token. Both
# tokens stay in files under $WORK, never on a command line.
BASE="https://$REGISTRY/v2/$REPOSITORY"
env -u CLOUDSDK_AUTH_ACCESS_TOKEN gcloud auth print-access-token > "$WORK/access-token"
printf 'user = "oauth2accesstoken:%s"\n' "$(cat "$WORK/access-token")" > "$WORK/basic.curlrc"
CHALLENGE=$(curl -sS -o /dev/null -D - "https://$REGISTRY/v2/" | tr -d '\r' \
  | sed -n 's/^[Ww][Ww][Ww]-[Aa]uthenticate: *Bearer //p')
REALM=$(printf '%s' "$CHALLENGE" | sed -n 's/.*realm="\([^"]*\)".*/\1/p')
SERVICE=$(printf '%s' "$CHALLENGE" | sed -n 's/.*service="\([^"]*\)".*/\1/p')
if [ -n "$REALM" ]; then
  curl -sS --fail -K "$WORK/basic.curlrc" --get \
    --data-urlencode "service=${SERVICE:-$REGISTRY}" \
    --data-urlencode "scope=repository:$REPOSITORY:pull,push" "$REALM" > "$WORK/token.json"
  python3 -I -c 'import json, sys; d = json.load(open(sys.argv[1])); print("Authorization: Bearer " + (d.get("token") or d["access_token"]))' \
    "$WORK/token.json" > "$WORK/auth.header"
else
  printf 'Authorization: Basic %s\n' \
    "$(printf 'oauth2accesstoken:%s' "$(cat "$WORK/access-token")" | base64 -w0)" > "$WORK/auth.header"
fi

push_blob() {
  local digest=$1 file location separator
  file=$(blob_path "$digest")
  if [ "$(curl -sS -o /dev/null -w '%{http_code}' -I -H @"$WORK/auth.header" "$BASE/blobs/$digest")" = 200 ]; then
    echo "blob $digest already present" >&2
    return
  fi
  location=$(curl -sS --fail -X POST -H @"$WORK/auth.header" -H 'Content-Length: 0' \
    -D - -o /dev/null "$BASE/blobs/uploads/" | tr -d '\r' | sed -n 's/^[Ll]ocation: *//p')
  [ -n "$location" ] || { echo "registry gave no upload location" >&2; exit 1; }
  case $location in /*) location="https://$REGISTRY$location" ;; esac
  case $location in *\?*) separator='&' ;; *) separator='?' ;; esac
  curl -sS --fail -X PUT -H @"$WORK/auth.header" -H 'Content-Type: application/octet-stream' \
    --upload-file "$file" -o /dev/null "$location${separator}digest=${digest/:/%3A}"
  echo "blob $digest pushed" >&2
}
push_blob "$LAYER_DIGEST"
push_blob "$CONFIG_DIGEST"

STATUS=$(curl -sS -X PUT -H @"$WORK/auth.header" \
  -H 'Content-Type: application/vnd.oci.image.manifest.v1+json' \
  --upload-file "$(blob_path "$MANIFEST_DIGEST")" -D "$WORK/manifest.headers" \
  -o "$WORK/manifest.response" -w '%{http_code}' "$BASE/manifests/$TAG")
if [ "$STATUS" != 201 ]; then
  echo "manifest push failed with HTTP $STATUS:" >&2
  cat "$WORK/manifest.response" >&2
  exit 1
fi
REMOTE=$(tr -d '\r' < "$WORK/manifest.headers" | sed -n 's/^[Dd]ocker-[Cc]ontent-[Dd]igest: *//p')
if [ -n "$REMOTE" ] && [ "$REMOTE" != "$MANIFEST_DIGEST" ]; then
  echo "registry reports manifest $REMOTE, expected $MANIFEST_DIGEST" >&2
  exit 1
fi
echo "pushed $REGISTRY/$REPOSITORY:$TAG" >&2
echo "$REGISTRY/$REPOSITORY@$MANIFEST_DIGEST"
