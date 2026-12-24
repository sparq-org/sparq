"""Offline tests for the release shim, against stub STS, KMS and storage endpoints."""

import base64
import io
import json
import os
import pathlib
import stat
import sys
import unittest
import urllib.error
import urllib.parse
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import attested_kek as shim  # noqa: E402

PROVIDER = "projects/1/locations/global/workloadIdentityPools/p/providers/q"
KEY = "projects/x/locations/y/keyRings/r/cryptoKeys/k"


class Reply(io.BytesIO):
    status = 200


class Cloud:
    """Stands in for the opener; `policy` is the set of admitted attestation tokens."""

    def __init__(self, policy, bound=True):
        self.policy = policy
        self.bound = bound
        self.stored = None
        self.race = None
        self.decrypts = 0

    def open(self, request, timeout):
        assert timeout == shim.TIMEOUT_SECS
        url, body = request.full_url, request.data
        if url == shim.STS:
            fields = json.loads(body)
            assert fields["audience"] == "//iam.googleapis.com/" + PROVIDER
            if fields["subjectToken"] not in self.policy:
                self.fail(url, 403)
            return Reply(b'{"access_token":"federated"}')
        assert request.get_header("Authorization") == "Bearer federated"
        if not self.bound:
            self.fail(url, 403)
        if url.startswith(shim.KMS):
            fields = json.loads(body)
            assert fields["additionalAuthenticatedData"] == shim.AAD
            if url.endswith(":encrypt"):
                sealed = base64.b64encode(b"sealed:" + base64.b64decode(fields["plaintext"]))
                return Reply(json.dumps({"ciphertext": sealed.decode()}).encode())
            self.decrypts += 1
            opened = base64.b64decode(fields["ciphertext"]).removeprefix(b"sealed:")
            return Reply(json.dumps({"plaintext": base64.b64encode(opened).decode()}).encode())
        if request.method == "GET":
            if self.stored is None:
                self.fail(url, 404)
            return Reply(self.stored)
        assert urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)["ifGenerationMatch"] == ["0"]
        self.stored = self.race or self.stored
        if self.stored is not None:
            self.fail(url, 412)
        self.stored = body
        return Reply(b"{}")

    @staticmethod
    def fail(url, code):
        raise urllib.error.HTTPError(url, code, "stub", {}, io.BytesIO(b"secret detail"))


class Release(unittest.TestCase):
    def obtain(self, cloud, token="allowed"):
        with mock.patch.object(shim.urllib.request, "build_opener", lambda *_: cloud):
            return shim.obtain_kek(token, PROVIDER, KEY, "bucket")

    def test_second_boot_gets_the_first_boots_kek(self):
        cloud = Cloud({"allowed"})
        first = self.obtain(cloud)
        self.assertEqual(len(first), 32)
        self.assertNotEqual(cloud.stored, first)
        self.assertEqual(self.obtain(cloud), first)

    def test_unlisted_digest_is_refused_without_creating_a_kek(self):
        cloud = Cloud({"allowed"}, bound=False)
        with self.assertRaisesRegex(shim.ReleaseRefused, "wrapped KEK read refused with HTTP 403"):
            self.obtain(cloud)
        self.assertIsNone(cloud.stored)

    def test_rejected_attestation_is_refused_before_any_key_use(self):
        cloud = Cloud({"other"})
        with self.assertRaisesRegex(shim.ReleaseRefused, "token exchange refused with HTTP 403"):
            self.obtain(cloud)
        self.assertIsNone(cloud.stored)
        self.assertEqual(cloud.decrypts, 0)

    def test_lost_creation_race_uses_the_stored_kek(self):
        cloud = Cloud({"allowed"})
        winner = b"w" * 32
        cloud.race = base64.b64encode(b"sealed:" + winner)
        self.assertEqual(self.obtain(cloud), winner)

    def test_wrong_length_kek_is_refused(self):
        cloud = Cloud({"allowed"})
        cloud.stored = base64.b64encode(b"sealed:short")
        with self.assertRaisesRegex(shim.ReleaseRefused, "wrong length"):
            self.obtain(cloud)

    def test_redirects_are_not_followed(self):
        self.assertIsNone(shim.NoRedirect().redirect_request(None, None, 302, "", {}, "https://x"))

    def test_kek_file_is_private_inheritable_and_rereadable(self):
        path = shim.kek_file(b"k" * 32)
        fd = int(path.rsplit("/", 1)[1])
        self.addCleanup(os.close, fd)
        self.assertTrue(os.get_inheritable(fd))
        mode = os.stat(path).st_mode
        self.assertTrue(stat.S_ISREG(mode))
        self.assertEqual(stat.S_IMODE(mode), 0o600)
        with open(path, "rb") as file:
            self.assertEqual(file.read(), b"k" * 32)

    def test_failure_never_starts_the_server(self):
        with mock.patch.object(shim.os, "execv") as execv, mock.patch.dict(os.environ, clear=True):
            with self.assertRaisesRegex(SystemExit, "SPARQ_CS_WIF_PROVIDER is missing"):
                shim.main()
        execv.assert_not_called()


if __name__ == "__main__":
    unittest.main()
