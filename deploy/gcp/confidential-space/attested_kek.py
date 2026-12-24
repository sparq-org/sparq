"""Entrypoint: obtain the KEK through attested release, then exec the LWS server.

Evaluation shim for research/lws-confidential-computing.md. NOT YET RUN on a
Confidential VM. The KEK is created inside the workload, stored only as Cloud KMS
ciphertext, and handed to the server's `local` provider through an anonymous
memory file. Any failure exits before the server starts.
"""

import base64
import http.client
import json
import os
import re
import resource
import sys
import urllib.error
import urllib.parse
import urllib.request

TOKEN_FILE = "/run/container_launcher/attestation_verifier_claims_token"
SERVER = "/usr/local/bin/sparq-lws-core"
STS = "https://sts.googleapis.com/v1/token"
KMS = "https://cloudkms.googleapis.com/v1/"
STORAGE = "https://storage.googleapis.com/"
OBJECT = "sparq-lws-kek.wrapped"
AAD = base64.b64encode(b"sparq-lws-confidential-kek-v1").decode()
KEK_BYTES = 32
TIMEOUT_SECS = 30
MAX_RESPONSE = 1 << 20


class ReleaseRefused(Exception):
    """A fixed description; never carries a token, key or response body."""


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """A redirect must not carry the bearer token to another host."""

    def redirect_request(self, *_args):
        return None


def fetch(method, url, body=None, token=None):
    """Return (status, body bytes). Network failures raise ReleaseRefused."""
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + token
    request = urllib.request.Request(url, data=body, headers=headers, method=method)
    try:
        with urllib.request.build_opener(NoRedirect).open(request, timeout=TIMEOUT_SECS) as reply:
            return reply.status, reply.read(MAX_RESPONSE)
    except urllib.error.HTTPError as error:
        error.close()
        return error.code, b""
    except (OSError, http.client.HTTPException):
        raise ReleaseRefused("network failure") from None


def post(step, url, fields, token=None):
    status, body = fetch("POST", url, json.dumps(fields).encode(), token)
    if status != 200:
        raise ReleaseRefused(f"{step} refused with HTTP {status}")
    return json.loads(body)


def exchange(attestation, provider):
    """Trade the attestation token for a short-lived federated access token."""
    return post("token exchange", STS, {
        "audience": "//iam.googleapis.com/" + provider,
        "grantType": "urn:ietf:params:oauth:grant-type:token-exchange",
        "requestedTokenType": "urn:ietf:params:oauth:token-type:access_token",
        "scope": "https://www.googleapis.com/auth/cloud-platform",
        "subjectToken": attestation,
        "subjectTokenType": "urn:ietf:params:oauth:token-type:jwt",
    })["access_token"]


def read_wrapped(token, bucket):
    status, body = fetch("GET", f"{STORAGE}storage/v1/b/{bucket}/o/{OBJECT}?alt=media", token=token)
    if status == 404:
        return None
    if status != 200:
        raise ReleaseRefused(f"wrapped KEK read refused with HTTP {status}")
    return body.decode("ascii")


def create_wrapped(token, bucket, kms_key):
    """Wrap a fresh KEK and store it create-only; the plaintext never leaves here."""
    wrapped = post("KEK wrap", f"{KMS}{kms_key}:encrypt", {
        "plaintext": base64.b64encode(os.urandom(KEK_BYTES)).decode(),
        "additionalAuthenticatedData": AAD,
    }, token)["ciphertext"]
    query = urllib.parse.urlencode({"uploadType": "media", "name": OBJECT, "ifGenerationMatch": 0})
    status, _ = fetch("POST", f"{STORAGE}upload/storage/v1/b/{bucket}/o?{query}", wrapped.encode(), token)
    # 412: another boot created it first. Either way the stored copy is read back.
    if status not in (200, 412):
        raise ReleaseRefused(f"wrapped KEK write refused with HTTP {status}")


def obtain_kek(attestation, provider, kms_key, bucket):
    token = exchange(attestation, provider)
    wrapped = read_wrapped(token, bucket)
    if wrapped is None:
        create_wrapped(token, bucket, kms_key)
        wrapped = read_wrapped(token, bucket)
        if wrapped is None:
            raise ReleaseRefused("wrapped KEK missing after creation")
    kek = base64.b64decode(post("KEK release", f"{KMS}{kms_key}:decrypt", {
        "ciphertext": wrapped,
        "additionalAuthenticatedData": AAD,
    }, token)["plaintext"])
    if len(kek) != KEK_BYTES:
        raise ReleaseRefused("released KEK has the wrong length")
    return kek


def kek_file(kek):
    """An anonymous memory file: no path on any disk, gone when the server exits.

    The server rereads it by path, so it stays open and readable to the server's
    own process until then.
    """
    fd = os.memfd_create("kek", flags=0)  # not close-on-exec
    os.fchmod(fd, 0o600)
    os.write(fd, kek)
    return f"/proc/self/fd/{fd}"


def required(name, pattern):
    value = os.environ.get(name, "")
    if not re.fullmatch(pattern, value):
        raise ReleaseRefused(f"{name} is missing or malformed")
    return value


def main():
    try:
        # Inherited by the server: neither process may leave the KEK in a core file.
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        provider = required(
            "SPARQ_CS_WIF_PROVIDER",
            r"projects/[0-9]+/locations/global/workloadIdentityPools/[a-z0-9-]+/providers/[a-z0-9-]+",
        )
        kms_key = required(
            "SPARQ_CS_KMS_KEY",
            r"projects/[a-z0-9-]+/locations/[a-z0-9-]+/keyRings/[\w-]+/cryptoKeys/[\w-]+",
        )
        bucket = required("SPARQ_CS_KEK_BUCKET", r"[a-z0-9][a-z0-9._-]+")
        with open(TOKEN_FILE, encoding="ascii") as file:
            attestation = file.read().strip()
        path = kek_file(obtain_kek(attestation, provider, kms_key, bucket))
    except ReleaseRefused as error:
        sys.exit(f"attested key release failed: {error}")
    except (OSError, ValueError, KeyError, TypeError) as error:
        sys.exit(f"attested key release failed: {type(error).__name__}")
    os.environ["SOLID_SERVER_CRYPT_PROVIDER"] = "local"
    os.environ["SOLID_SERVER_CRYPT_LOCAL_KEK_FILE"] = path
    os.execv(SERVER, [SERVER])


if __name__ == "__main__":
    main()
