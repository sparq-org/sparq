"""Offline tests for the release shim: main() against loopback STS, KMS and storage."""

import base64
import contextlib
import http.server
import io
import json
import os
import pathlib
import resource
import stat
import sys
import tempfile
import threading
import unittest
import urllib.parse
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import attested_kek as shim  # noqa: E402

KEY = "projects/x/locations/y/keyRings/r/cryptoKeys/k"
SETTINGS = {
    "SPARQ_CS_WIF_PROVIDER": "projects/1/locations/global/workloadIdentityPools/p/providers/q",
    "SPARQ_CS_KMS_KEY": KEY,
    "SPARQ_CS_KEK_BUCKET": "bucket",
    "MARKER": "an unrelated setting",
}
TOKEN = "attestation-token"


class Loopback(http.server.ThreadingHTTPServer):
    """A server whose `answer(handler, body)` returns (status, headers, body)."""

    def __init__(self, answer):
        server = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def handle_one(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                server.requests.append(f"{self.command} {self.path}")
                status, headers, reply = answer(self, body)
                if status is None:
                    self.wfile.write(reply)
                    return
                self.send_response(status)
                for name, value in {"Content-Length": str(len(reply)), **headers}.items():
                    self.send_header(name, value)
                self.end_headers()
                self.wfile.write(reply)

            do_GET = do_POST = handle_one

            def log_message(self, *_args):
                pass

        super().__init__(("127.0.0.1", 0), Handler)
        self.requests = []
        self.url = f"http://127.0.0.1:{self.server_port}/"
        threading.Thread(target=self.serve_forever, args=(0.01,), daemon=True).start()

    def close(self):
        self.shutdown()
        self.server_close()


class Cloud:
    """Stub Google endpoints. `faults` maps a step to the reply that replaces its own."""

    def __init__(self):
        self.stored = None
        self.race = None
        self.faults = {}

    def answer(self, handler, body):
        step, reply = self.route(handler, body)
        fault = self.faults.get(step)
        return fault if fault else reply()

    def route(self, handler, body):
        url = urllib.parse.urlsplit(handler.path)
        if url.path == "/sts":
            return "exchange", lambda: self.exchange(json.loads(body))
        if handler.headers["Authorization"] != "Bearer federated-token":
            return "unauthorized", lambda: (401, {}, b"")
        if url.path == f"/kms/{KEY}:encrypt":
            return "encrypt", lambda: self.encrypt(json.loads(body))
        if url.path == f"/kms/{KEY}:decrypt":
            return "decrypt", lambda: self.decrypt(json.loads(body))
        if handler.command == "GET" and url.path.endswith("/" + shim.OBJECT):
            return "read", lambda: (200, {}, self.stored) if self.stored else (404, {}, b"")
        return "create", lambda: self.create(urllib.parse.parse_qs(url.query), body)

    @staticmethod
    def exchange(fields):
        expected = "//iam.googleapis.com/" + SETTINGS["SPARQ_CS_WIF_PROVIDER"]
        if fields["audience"] != expected or fields["subjectToken"] != TOKEN:
            return 403, {}, b"secret detail"
        return 200, {}, b'{"access_token":"federated-token"}'

    @staticmethod
    def encrypt(fields):
        if fields["additionalAuthenticatedData"] != shim.AAD:
            return 400, {}, b""
        sealed = base64.b64encode(b"sealed:" + base64.b64decode(fields["plaintext"]))
        return 200, {}, json.dumps({"ciphertext": sealed.decode()}).encode()

    @staticmethod
    def decrypt(fields):
        if fields["additionalAuthenticatedData"] != shim.AAD:
            return 400, {}, b""
        opened = base64.b64decode(fields["ciphertext"]).removeprefix(b"sealed:")
        return 200, {}, json.dumps({"plaintext": base64.b64encode(opened).decode()}).encode()

    def create(self, query, body):
        self.stored = self.race or self.stored
        if query["ifGenerationMatch"] != ["0"] or self.stored:
            return 412, {}, b""
        self.stored = body
        return 200, {}, b"{}"


class Boot(unittest.TestCase):
    """Each boot() runs main() whole, with only execv replaced."""

    def setUp(self):
        self.cloud = Cloud()
        self.server = Loopback(self.cloud.answer)
        self.addCleanup(self.server.close)
        self.token_file = tempfile.NamedTemporaryFile("w", encoding="ascii")
        self.addCleanup(self.token_file.close)
        self.use_token(TOKEN)

    def use_token(self, token):
        self.token_file.seek(0)
        self.token_file.truncate()
        self.token_file.write(token + "\n")
        self.token_file.flush()

    def boot(self, settings=None):
        """Return (what the server was started with or None, everything printed)."""
        self.server.requests.clear()
        started, output, message = [], io.StringIO(), ""

        def execv(path, argv):
            kek_path = os.environ["SOLID_SERVER_CRYPT_LOCAL_KEK_FILE"]
            fd = int(kek_path.removeprefix("/proc/self/fd/"))
            self.addCleanup(os.close, fd)
            started.append({
                "path": path,
                "argv": argv,
                "env": dict(os.environ),
                "kek": pathlib.Path(kek_path).read_bytes(),
                "mode": os.stat(kek_path).st_mode,
                "inheritable": os.get_inheritable(fd),
            })

        def limit(which, limits):
            # Before any request, so also before the KEK exists.
            self.assertEqual((which, limits), (resource.RLIMIT_CORE, (0, 0)))
            self.assertEqual(self.server.requests, [])

        with (
            mock.patch.multiple(
                shim, TOKEN_FILE=self.token_file.name, STS=self.server.url + "sts",
                KMS=self.server.url + "kms/", STORAGE=self.server.url,
            ),
            mock.patch.dict(os.environ, SETTINGS if settings is None else settings, clear=True),
            mock.patch.object(shim.os, "execv", execv),
            mock.patch.object(shim.resource, "setrlimit", side_effect=limit) as setrlimit,
            contextlib.redirect_stdout(output), contextlib.redirect_stderr(output),
        ):
            try:
                shim.main()
            except SystemExit as error:
                message = str(error.code)
        setrlimit.assert_called_once()
        self.assertLessEqual(len(started), 1)
        return (started[0] if started else None), output.getvalue() + message

    def refused(self, reason, settings=None):
        """The server must not start, and only the fixed message may be printed."""
        server, output = self.boot(settings)
        self.assertIsNone(server)
        self.assertEqual(output, "attested key release failed: " + reason)

    def test_release_starts_the_server_with_the_kek_in_a_private_memory_file(self):
        server, output = self.boot()
        self.assertEqual(output, "")
        self.assertEqual((server["path"], server["argv"]), (shim.SERVER, [shim.SERVER]))
        kek_path = server["env"].pop("SOLID_SERVER_CRYPT_LOCAL_KEK_FILE")
        self.assertRegex(kek_path, r"^/proc/self/fd/[0-9]+$")
        self.assertEqual(server["env"], {**SETTINGS, "SOLID_SERVER_CRYPT_PROVIDER": "local"})
        self.assertEqual(len(server["kek"]), 32)
        self.assertTrue(server["inheritable"])
        self.assertTrue(stat.S_ISREG(server["mode"]))
        self.assertEqual(stat.S_IMODE(server["mode"]), 0o600)
        self.assertEqual(base64.b64decode(self.cloud.stored), b"sealed:" + server["kek"])

    def test_second_boot_gets_the_first_boots_kek(self):
        first, _ = self.boot()
        second, _ = self.boot()
        self.assertEqual(second["kek"], first["kek"])
        self.assertFalse(any(":encrypt" in line for line in self.server.requests))

    def test_lost_creation_race_uses_the_stored_kek(self):
        self.cloud.race = base64.b64encode(b"sealed:" + b"w" * 32)
        server, _ = self.boot()
        self.assertEqual(server["kek"], b"w" * 32)

    def test_rejected_attestation_is_refused_before_any_key_use(self):
        self.use_token("another-token")
        self.refused("token exchange refused with HTTP 403")
        self.assertEqual(self.server.requests, ["POST /sts"])

    def test_each_refusal_names_only_its_step_and_status(self):
        denied = (403, {}, b"secret detail")
        for step, reason in {
            "read": "wrapped KEK read refused with HTTP 403",
            "encrypt": "KEK wrap refused with HTTP 403",
            "create": "wrapped KEK write refused with HTTP 403",
            "decrypt": "KEK release refused with HTTP 403",
        }.items():
            with self.subTest(step):
                self.cloud.stored = None
                self.cloud.faults = {step: denied}
                self.refused(reason)

    def test_unusable_replies_are_refused_without_their_content(self):
        self.cloud.stored = base64.b64encode(b"sealed:" + b"k" * 32)
        for step, body, reason in (
            ("exchange", b"secret detail", "JSONDecodeError"),
            ("exchange", b'{"secret":"detail"}', "KeyError"),
            ("exchange", b'["secret detail"]', "TypeError"),
            ("exchange", b'{"access_token":"secret\\ndetail"}', "ValueError"),
            ("decrypt", b"secret detail", "JSONDecodeError"),
            ("decrypt", b'{"plaintext":"c2hvcnQ="}', "released KEK has the wrong length"),
        ):
            with self.subTest(step=step, body=body):
                self.cloud.faults = {step: (200, {}, body)}
                self.refused(reason)

    def test_broken_http_is_refused(self):
        for name, fault in {
            "bad status line": (None, {}, b"secret detail\r\n\r\n"),
            "no reply": (None, {}, b""),
        }.items():
            with self.subTest(name):
                self.cloud.faults = {"exchange": fault}
                self.refused("network failure")

    def test_redirects_are_not_followed(self):
        other = Loopback(lambda *_: (200, {}, b'{"access_token":"federated-token"}'))
        self.addCleanup(other.close)
        for step, reason in {
            "exchange": "token exchange refused with HTTP 302",
            "read": "wrapped KEK read refused with HTTP 302",
        }.items():
            with self.subTest(step):
                self.cloud.faults = {step: (302, {"Location": other.url}, b"")}
                self.refused(reason)
        self.assertEqual(other.requests, [])

    def test_missing_or_malformed_settings_are_refused_before_any_request(self):
        for name in ("SPARQ_CS_WIF_PROVIDER", "SPARQ_CS_KMS_KEY", "SPARQ_CS_KEK_BUCKET"):
            for value in ("", "https://elsewhere.example/?"):
                with self.subTest(name=name, value=value):
                    self.refused(f"{name} is missing or malformed", {**SETTINGS, name: value})
                    self.assertEqual(self.server.requests, [])


if __name__ == "__main__":
    unittest.main()
