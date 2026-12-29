#!/usr/bin/env python3
"""Loopback resource tests and complete driver runs with local suite/process fixtures."""

import base64
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import signal
import ssl
import subprocess
import sys
import tempfile
import threading
import unittest

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("durable", HERE / "durable-check.py")
durable = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(durable)


def event(value):
    with open(os.environ["FIXTURE_TRACE"], "a") as stream:
        stream.write(json.dumps(value) + "\n")


def fixture_kek():
    path = os.environ.get("SOLID_SERVER_CRYPT_LOCAL_KEK_FILE")
    if path:
        return [os.stat(path).st_mode & 0o777, hashlib.sha256(Path(path).read_bytes()).hexdigest(),
                len(Path(path).read_bytes())]
    return None


def fixture_server():
    directory = os.environ.get("SOLID_SERVER_DATA_DIR")
    event({"boot": directory, "backend": os.environ.get("PSS_SPARQ_BACKEND"),
           "seed": os.environ.get("SOLID_SERVER_SEED_CONFORMANCE"),
           "allow_seed": os.environ.get("SOLID_SERVER_ALLOW_SEED_NONMEMORY"),
           "wait": os.environ.get("SOLID_SERVER_WAIT_FOR_LOCK_SECS"), "pid": os.getpid(),
           "crypt": {name: value for name, value in os.environ.items() if name.startswith("SOLID_SERVER_CRYPT_")},
           "kek": fixture_kek()})
    key = os.environ.get("SOLID_SERVER_LWS_AS_KEY_FILE")
    if key and not Path(key).exists():
        Path(key).write_text('{"fixture":true}')
    def terminate(*_):
        event({"term": os.getpid()})
        if os.environ.get("FIXTURE_BAD_SHUTDOWN"):
            rows = [json.loads(line) for line in Path(os.environ["FIXTURE_TRACE"]).read_text().splitlines()]
            if sum("boot" in row for row in rows) == int(os.environ["FIXTURE_BAD_SHUTDOWN"]):
                sys.exit(7)
        sys.exit(0)
    signal.signal(signal.SIGTERM, terminate)
    while True:
        signal.pause()


def fixture_suite(kind, argv):
    details = {"suite": kind}
    if kind == "touchstone":
        targets = Path(argv[argv.index("--targets") + 1]).read_text()
        match = re.search(r"^      parallelism: '([0-9]+)'$", targets, re.M)
        details["parallelism"] = match[1] if match else None
    event(details)
    bad_phase = os.environ.get("FIXTURE_BAD_FLOOR", "")
    if kind == "cth":
        mount = next(value for value in argv if value.endswith(":/reports"))
        output = Path(mount.removesuffix(":/reports"))
        bad = bad_phase == "initial" or (bad_phase and bad_phase in str(output))
        base = json.loads((HERE / "baseline.json").read_text())
        # The driver must independently enforce the real, unchanged floor.
        rows = ["earl:outcome earl:passed .\n"] * (base["expected_total"] - bool(bad))
        if bad:
            rows.append("earl:outcome earl:failed .\n")
        (output / "report.ttl").write_text("".join(rows))
    else:
        output = Path(argv[argv.index("--report-dir") + 1]) / "fresh"
        bad = bad_phase == "initial" or (bad_phase and bad_phase in str(output))
        output.mkdir(parents=True)
        floor = json.loads((HERE / "lws/floor.json").read_text())
        tests = [{"id": name, "outcome": "passed", "level": "MUST"} for name in floor["passing"]]
        for name, why in floor["supported"].items():
            tests.append({"id": name, "outcome": "inapplicable", "level": "MUST",
                          "reason": f"precondition '{why['precondition']}' does not hold: "
                                    f"{why['assertion']} expected {why['expected']}, got PUT"})
        if bad:
            tests[0]["outcome"] = "failed"
        (output / "report.json").write_text(json.dumps({"tests": tests}))
        print("fixture suite completed")


def fixture_command(argv):
    kind, *args = argv
    if kind == "server":
        fixture_server()
    elif kind == "docker":
        if "--skip-teardown" in args:
            fixture_suite("cth", args)
    elif kind == "java":
        fixture_suite("touchstone", args)
    elif kind == "curl":
        if "-w" in args:
            trace = Path(os.environ["FIXTURE_TRACE"])
            boots = [json.loads(line) for line in trace.read_text().splitlines()] if trace.exists() else []
            boots = [row for row in boots if "boot" in row]
            try:
                if not boots:
                    sys.exit(7)
                os.kill(boots[-1]["pid"], 0)
            except ProcessLookupError:
                sys.exit(7)
            print("200", end="")
    elif kind == "python":
        if args[0].endswith("/durable-check.py"):
            event({"verify": args[1], "args": args[2:]})
        else:
            os.execv(sys.executable, [sys.executable, *args])


class ResourceTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="sparq-check-test-")
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.resources = {"/suite.bin": b"suite bytes", "/alice/test/item.bin": b"solid suite bytes"}
        self.requests = []
        self.etag_override = None
        self.omit_etag = False
        self.put_status = 201
        self.post_status = 201
        self.omit_location = False
        self.allowed = {}
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def answer(self, status, body=b"", etag=True, headers=None):
                self.send_response(status)
                self.send_header("Content-Length", str(len(body)))
                if etag and not outer.omit_etag:
                    self.send_header("ETag", outer.etag_override or '"' + hashlib.sha256(body).hexdigest() + '"')
                for key, value in (headers or {}).items():
                    self.send_header(key, value)
                self.end_headers()
                self.wfile.write(body)

            def do_PUT(self):
                outer.requests.append(("PUT", self.path, dict(self.headers)))
                body = self.rfile.read(int(self.headers["Content-Length"]))
                if not self.path.startswith("/alice/") and self.path not in outer.resources:
                    self.answer(404)
                    return
                outer.resources[self.path] = body
                self.answer(outer.put_status)

            def do_POST(self):
                outer.requests.append(("POST", self.path, dict(self.headers)))
                body = self.rfile.read(int(self.headers["Content-Length"]))
                if self.path == "/token":
                    credentials = base64.b64decode(self.headers["Authorization"].split()[1]).decode()
                    identity = credentials.split(":")[0]
                    self.answer(200, json.dumps({"access_token": identity + "-token"}).encode())
                else:
                    path = "/created-" + str(len(outer.resources))
                    outer.resources[path] = body
                    headers = {} if outer.omit_location else {"Location": outer.base + path}
                    self.answer(outer.post_status, headers=headers)

            def do_GET(self):
                outer.requests.append(("GET", self.path, dict(self.headers)))
                if self.path in outer.allowed and self.headers.get("Authorization", "") not in outer.allowed[self.path]:
                    self.answer(403, etag=False)
                    return
                if self.path == "/.well-known/lws-configuration":
                    self.answer(200, json.dumps({"issuer": outer.base}).encode())
                elif self.path == "/realm/.well-known/openid-configuration":
                    self.answer(200, json.dumps({"token_endpoint": outer.base + "/token"}).encode())
                elif self.path in ("/alice/test/", "/bob/test/"):
                    members = [outer.base + name for name in outer.resources if name.startswith(self.path)]
                    values = [{"@id": name} for name in members]
                    listing = {"@id": outer.base + self.path}
                    if values:
                        listing["http://www.w3.org/ns/ldp#contains"] = values[0] if len(values) == 1 else values
                    self.answer(200, json.dumps(listing).encode())
                elif self.path in outer.resources:
                    self.answer(200, outer.resources[self.path])
                else:
                    self.answer(404, etag=False)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.base = f"http://localhost:{self.server.server_port}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self.close_server)
        self.key = self.root / "key.json"
        self.key.write_text(json.dumps({"kty": "EC", "crv": "P-256", "kid": "fixture-key",
                                        "d": durable.b64(b"\x01" * 32)}))
        self.env = self.root / "fixture.env"
        self.env.write_text("".join(f"USERS_{user.upper()}_{key}={value}\n"
                            for user in ("alice", "bob") for key, value in
                            (("IDP", self.base + "/realm/"), ("CLIENTID", user), ("CLIENTSECRET", "local-fixture"))))
        evidence = self.root / "runs/one"
        evidence.mkdir(parents=True)
        (evidence / "run.json").write_text(json.dumps({"tests": [{"steps": [
            {"trace": {"method": "PUT", "status": 201, "uri": self.base + path}}
            for path in ("/suite.bin", "/deleted.bin")]}]}))
        self.manifest = self.root / "manifest.json"

    def close_server(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()

    def cli(self, command, protocol="lws", success=True, phase="term"):
        result = subprocess.run([sys.executable, "-B", str(HERE / "durable-check.py"), command,
                                 "--protocol", protocol, "--base", self.base, "--key", str(self.key),
                                 "--owner", "https://fixture.invalid/alice", "--env-file", str(self.env),
                                 "--runs", str(self.root / "runs"), "--manifest", str(self.manifest), "--phase", phase],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        return result

    def test_capture_and_read_only_recheck(self):
        self.cli("capture")
        saved = json.loads(self.manifest.read_text())
        self.assertEqual(len(saved["probes"]), 2)
        urls = {row["url"] for row in saved["resources"]}
        self.assertIn(self.base + "/suite.bin", urls)
        self.assertIn(self.base + "/deleted.bin", urls)
        blob = next(row for row in saved["resources"] if row["url"] == saved["probes"][1])
        self.assertEqual(durable.unb64(blob["body"]), bytes(range(256)) + b"\x00\xff\r\n")
        self.requests.clear()
        self.cli("check")
        self.assertTrue(self.requests)
        self.assertTrue(all(method == "GET" for method, _, _ in self.requests))
        self.assertNotIn("Bearer ", self.manifest.read_text())

    def test_second_capture_retains_old_and_new_writes(self):
        self.cli("capture")
        original = set(json.loads(self.manifest.read_text())["probes"])
        self.cli("capture", phase="kill")
        probes = json.loads(self.manifest.read_text())["probes"]
        self.assertEqual(len(set(probes)), 4)
        self.assertTrue(original.issubset(probes))
        self.assertEqual(len(set(probes) - original), 2)
        self.cli("check")

    def test_lws_creates_before_put_and_uses_the_returned_location(self):
        self.cli("capture")
        probes = json.loads(self.manifest.read_text())["probes"]
        self.assertTrue(all(url.startswith(self.base + "/created-") for url in probes))
        methods = [(method, path) for method, path, _ in self.requests if method in ("POST", "PUT")]
        self.assertEqual(methods, [("POST", "/"), ("PUT", "/created-2"),
                                   ("POST", "/"), ("PUT", "/created-3"), ("PUT", "/created-3")])
        self.assertEqual(self.resources["/created-2"], b'<urn:durable:s> <urn:durable:p> "persisted" .\n')
        self.assertEqual(self.resources["/created-3"], bytes(range(256)) + b"\x00\xff\r\n")

    def test_lws_requires_successful_create_and_location(self):
        self.post_status = 503
        self.assertIn("POST", self.cli("capture", success=False).stderr)
        self.post_status = 201
        self.omit_location = True
        self.assertIn("Location", self.cli("capture", success=False).stderr)

    def test_changed_bytes_fail(self):
        self.cli("capture")
        self.etag_override = '"' + hashlib.sha256(b"suite bytes").hexdigest() + '"'
        self.resources["/suite.bin"] = b"corrupt bytes"
        self.assertIn("bytes changed", self.cli("check", success=False).stderr)

    def test_changed_etag_fails(self):
        self.cli("capture")
        self.etag_override = '"other-validator"'
        self.assertIn("ETag changed", self.cli("check", success=False).stderr)

    def test_missing_resource_fails(self):
        self.cli("capture")
        del self.resources["/suite.bin"]
        self.assertIn("status changed", self.cli("check", success=False).stderr)

    def test_resurrected_delete_fails(self):
        self.cli("capture")
        self.resources["/deleted.bin"] = b"resurrected"
        self.assertIn("status changed", self.cli("check", success=False).stderr)

    def test_empty_manifest_fails(self):
        self.manifest.write_text('{"probes":[],"resources":[]}')
        self.assertIn("empty persistence manifest", self.cli("check", success=False).stderr)

    def test_capture_requires_etags(self):
        self.omit_etag = True
        self.assertIn("lacks ETag", self.cli("capture", success=False).stderr)

    def test_capture_requires_successful_put(self):
        self.put_status = 507
        self.assertIn("returned 507", self.cli("capture", success=False).stderr)

    def test_capture_requires_suite_put_evidence(self):
        (self.root / "runs/one/run.json").write_text('{"tests":[]}')
        self.assertIn("no successful PUT", self.cli("capture", success=False).stderr)

    def test_lws_filters_fixture_puts_before_reading_resources(self):
        evidence = self.root / "runs/one/run.json"
        report = json.loads(evidence.read_text())
        report["fixtures"] = [{"method": "PUT", "status": 201, "uri": "http://localhost:1/identity"},
                              {"method": "PUT", "status": 204, "uri": "https://fixtures.invalid/inbox"}]
        evidence.write_text(json.dumps(report))
        self.cli("capture")
        saved = json.loads(self.manifest.read_text())
        self.assertIn(self.base + "/suite.bin", {row["url"] for row in saved["resources"]})
        self.assertTrue(all(row["url"].startswith(self.base + "/") for row in saved["resources"]))
        self.cli("check")
        evidence.write_text(json.dumps({"fixtures": report["fixtures"]}))
        self.assertIn("no successful PUT", self.cli("capture", success=False).stderr)

    def test_fixture_jwt_signatures_verify(self):
        signer = durable.Signer(self.root, json.loads(self.key.read_text()))
        token = signer.jwt({"typ": "at+jwt"}, {"sub": "https://fixture.invalid/alice"})
        header, claims, encoded_signature = token.split(".")
        raw = durable.unb64(encoded_signature)
        def integer(data):
            value = data.lstrip(b"\x00") or b"\x00"
            if value[0] & 0x80:
                value = b"\x00" + value
            return b"\x02" + bytes([len(value)]) + value
        parts = integer(raw[:32]) + integer(raw[32:])
        signature = self.root / "signature.der"
        signature.write_bytes(b"\x30" + bytes([len(parts)]) + parts)
        public = self.root / "public.pem"
        public.write_bytes(subprocess.check_output(["openssl", "pkey", "-inform", "DER", "-in",
                                                   str(signer.path), "-pubout"], stderr=subprocess.DEVNULL))
        verified = subprocess.run(["openssl", "dgst", "-sha256", "-verify", str(public), "-signature", str(signature)],
                                  input=(header + "." + claims).encode(), capture_output=True)
        self.assertEqual(verified.returncode, 0, verified.stderr)

    def test_solid_tree_and_fresh_request_bound_auth(self):
        # Exercise the self-signed TLS path used by the real CTH, including the IdP.
        certificate, key = self.root / "cert.pem", self.root / "tls-key.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
                        "-nodes", "-days", "1", "-subj", "/CN=localhost", "-keyout", str(key), "-out", str(certificate)],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.server.shutdown()
        self.thread.join()
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)
        self.server.socket = context.wrap_socket(self.server.socket, server_side=True)
        self.base = self.base.replace("http:", "https:")
        self.env.write_text(self.env.read_text().replace("http:", "https:"))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.cli("capture", "solid")
        rows = json.loads(self.manifest.read_text())["resources"]
        self.assertIn(self.base + "/alice/test/item.bin", {row["url"] for row in rows})
        self.assertIn(self.base + "/alice/test/item.bin.acl", {row["url"] for row in rows})
        self.requests.clear()
        self.cli("check", "solid")
        authenticated = [(method, path, headers) for method, path, headers in self.requests if "DPoP" in headers]
        proofs = [headers["DPoP"] for _, _, headers in authenticated]
        self.assertEqual(len(proofs), len(set(proofs)))
        for method, path, headers in authenticated:
            proof = json.loads(durable.unb64(headers["DPoP"].split(".")[1]))
            self.assertEqual(proof["htm"], method)
            self.assertEqual(proof["htu"], self.base + path)
            if method == "GET":
                self.assertEqual(proof["ath"], durable.b64(hashlib.sha256(b"alice-token").digest()))

    def test_solid_reads_with_the_identity_that_has_access(self):
        self.resources["/alice/test/bob.bin"] = b"bob can read"
        self.resources["/alice/test/public.bin"] = b"public can read"
        self.allowed["/alice/test/bob.bin"] = {"DPoP bob-token"}
        self.allowed["/alice/test/public.bin"] = {""}
        self.cli("capture", "solid")
        rows = {row["url"]: row for row in json.loads(self.manifest.read_text())["resources"]}
        self.assertEqual(rows[self.base + "/alice/test/bob.bin"]["identity"], "bob")
        self.assertEqual(rows[self.base + "/alice/test/public.bin"]["identity"], "anonymous")
        self.cli("check", "solid")


class EncryptedStoreTests(unittest.TestCase):
    """Each fault below is one way an "encrypted" run could pass without encrypting."""

    BODY = b"probe bytes that must never be stored"
    KEK = bytes(range(32))

    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="sparq-encrypted-test-")
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.data = self.root / "data"
        for plane, name in (("objects/ab/cd", "e1-" + "ab" * 16), ("pool/ab/cd", "$pool$e1-" + "cd" * 16)):
            folder = self.data / "blobs" / plane
            folder.mkdir(parents=True)
            (folder / name).write_bytes(b"SQLB\x01" + os.urandom(64))
        self.blob = self.data / "blobs/objects/ab/cd" / ("e1-" + "ab" * 16)
        (self.data / "index").mkdir()
        self.format({"major": 2, "encryption": "envelope-v1"})
        (self.root / "kek").write_bytes(self.KEK)
        self.probes([{"url": "http://localhost/probe", "status": 200, "body": durable.b64(self.BODY)}])

    def format(self, blobs):
        (self.data / "format.json").write_text(json.dumps({"schema": 1, "index": {"major": 1}, "blobs": blobs}))

    def probes(self, resources):
        (self.root / "manifest.json").write_text(json.dumps(
            {"probes": ["http://localhost/probe"], "resources": resources}))

    def check(self, error=None):
        result = subprocess.run([sys.executable, "-B", str(HERE / "durable-check.py"), "encrypted",
                                 "--data-dir", str(self.data), "--kek", str(self.root / "kek"),
                                 "--manifest", str(self.root / "manifest.json")],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode == 0, error is None, result.stdout + result.stderr)
        self.assertIn(error or "Every stored body is encrypted", result.stdout + result.stderr)

    def test_envelopes_pass_and_the_plaintext_index_is_allowed(self):
        (self.data / "index/terms").write_bytes(self.BODY)
        self.check()

    def test_plaintext_format_fails(self):
        self.format({"major": 1})
        self.check("does not mark an encrypted byte plane")

    def test_plaintext_name_fails(self):
        self.blob.rename(self.blob.with_name("b1-" + "ab" * 16))
        self.check("unencrypted blob name")

    def test_non_envelope_bytes_fail(self):
        self.blob.write_bytes(self.BODY)
        self.check("not an envelope")

    def test_plaintext_inside_an_envelope_or_leftover_fails(self):
        self.blob.write_bytes(b"SQLB\x01" + self.BODY)
        self.check("plaintext body found")
        self.blob.write_bytes(b"SQLB\x01" + os.urandom(64))
        (self.data / "blobs/tmp").mkdir()
        (self.data / "blobs/tmp/leftover").write_bytes(self.BODY)
        self.check("plaintext body found")

    def test_stored_key_fails(self):
        (self.data / "index/record").write_bytes(b"prefix" + self.KEK)
        self.check("key-encryption key found")

    def test_empty_evidence_fails(self):
        self.probes([])
        self.check("no captured probe body")
        shutil.rmtree(self.data / "blobs")
        self.check("no stored body witnesses encryption")


class DriverTests(unittest.TestCase):
    def run_driver(self, protocol, bad_floor=False, mode="durable", bad_shutdown=False, crypt=None, refused=None):
        with tempfile.TemporaryDirectory(prefix="sparq-driver-test-") as directory:
            root = Path(directory)
            harness = root / "conformance"
            shutil.copytree(HERE, harness, ignore=shutil.ignore_patterns("reports", ".cache", "__pycache__"))
            commands = root / "commands"
            commands.mkdir()
            for name, fixture_mode in (("sparq-fixture", "server"), ("docker", "docker"), ("java", "java"),
                                       ("curl", "curl"), ("python3", "python")):
                wrapper = commands / name
                wrapper.write_text(f'#!/usr/bin/env bash\nexec "{sys.executable}" "{Path(__file__).resolve()}" --fixture {fixture_mode} "$@"\n')
                wrapper.chmod(0o755)
            trace = root / "trace.jsonl"
            env = {**os.environ, "PATH": str(commands) + os.pathsep + os.environ["PATH"],
                   "PSS_SPARQ_BACKEND": mode, "SERVER_BIN": str(commands / "sparq-fixture"),
                   "BIN": str(commands / "sparq-fixture"), "TOUCHSTONE": str(root), "SPEC_TESTS": str(root),
                   "OUT": str(root / "out"), "RUNNER_TEMP": str(root), "FIXTURE_TRACE": str(trace),
                   "SOLID_SERVER_SEED_DEMO": "1", "SOLID_SERVER_SPARQ_DIR": str(root / "wrong-index"),
                   "SOLID_SERVER_CRYPT_LOCAL_KEK_FILE": str(root / "wrong-kek"),
                   "SOLID_SERVER_CRYPT_POD_SCOPE": "wrong-pod", "SOLID_SERVER_CRYPT_DEK_TTL_SECS": "bad"}
            env.pop("SOLID_SERVER_CRYPT_PROVIDER", None)
            if crypt:
                env["SOLID_SERVER_CRYPT_PROVIDER"] = crypt
            if bad_floor:
                env["FIXTURE_BAD_FLOOR"] = bad_floor
            if bad_shutdown:
                env["FIXTURE_BAD_SHUTDOWN"] = "3" if mode == "durable" else "1"
            script = harness / ("run.sh" if protocol == "solid" else "lws/touchstone.sh")
            try:
                result = subprocess.run(["bash", str(script)], env=env, capture_output=True, text=True, timeout=45)
            finally:
                events = [json.loads(line) for line in trace.read_text().splitlines()] if trace.exists() else []
                lingering = []
                for row in events:
                    if "boot" in row:
                        try:
                            os.kill(row["pid"], signal.SIGKILL)
                            lingering.append(row["pid"])
                        except ProcessLookupError:
                            pass
            self.assertFalse(lingering, "driver left a fixture server alive")
            if refused:
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(refused, result.stderr)
                self.assertFalse(events, "a refused configuration must not start anything")
                return
            self.assertEqual(result.returncode == 0, not bad_floor and not bad_shutdown, result.stdout + result.stderr)
            self.assertTrue(trace.exists(), result.stdout + result.stderr)
            boots = [row for row in events if "boot" in row]
            if crypt == "local":
                # One owner-only key per run, outside the volume it protects, and removed with it.
                settings = boots[0]["crypt"]
                self.assertEqual(settings.pop("SOLID_SERVER_CRYPT_PROVIDER"), "local")
                key = Path(settings.pop("SOLID_SERVER_CRYPT_LOCAL_KEK_FILE"))
                self.assertEqual(settings, {}, "caller settings reached the server")
                self.assertNotIn(Path(boots[0]["boot"]), key.parents)
                self.assertEqual([boots[0]["kek"][0], boots[0]["kek"][2]], [0o600, 32])
                self.assertEqual({json.dumps(row["kek"]) for row in boots}, {json.dumps(boots[0]["kek"])})
                self.assertFalse(key.parent.exists(), "temporary key was not removed")
            else:
                self.assertTrue(all(row["crypt"] == {} for row in boots), events)
            if protocol == "lws":
                expected = "1" if mode == "durable" else "16"
                self.assertTrue(all(row["parallelism"] == expected for row in events if "suite" in row), events)
            if mode != "durable":
                self.assertEqual(len(boots), 1)
                self.assertIsNone(boots[0]["boot"])
                self.assertEqual(boots[0]["backend"], mode)
                self.assertEqual(boots[0]["seed"], "1" if protocol == "solid" else None)
                self.assertEqual(boots[0]["allow_seed"], "1" if protocol == "solid" and mode == "embedded" else None)
                self.assertFalse(any("verify" in row for row in events))
                return
            expected_boots = {"initial": 1, "post-term": 2, "post-kill": 3}.get(bad_floor, 3)
            self.assertEqual(len(boots), expected_boots, events)
            self.assertEqual({row["boot"] for row in boots}, {boots[0]["boot"]})
            self.assertTrue(boots[0]["boot"].startswith(str(root) + "/sparq-conformance."))
            self.assertFalse(Path(boots[0]["boot"]).exists(), "temporary store was not cleaned up")
            self.assertTrue(all(row["backend"] is None and row["wait"] == "10" for row in boots), events)
            self.assertEqual([row["seed"] for row in boots],
                             (["1"] + [None] * (len(boots) - 1)) if protocol == "solid" else [None] * len(boots))
            self.assertEqual([row["allow_seed"] for row in boots], [row["seed"] for row in boots])
            if bad_floor:
                self.assertEqual(sum(row.get("verify") == "check" for row in events), expected_boots - 1)
                return
            # SIGKILL must not invoke graceful shutdown, and each read-only recheck
            # must happen after a new PID boots, before the suite can recreate state.
            self.assertEqual([row["term"] for row in events if "term" in row], [boots[0]["pid"], boots[2]["pid"]])
            order = [next(key for key in ("boot", "suite", "verify", "term") if key in row)
                     + (":" + row["verify"] if "verify" in row else "") for row in events]
            self.assertEqual(order, ["boot", "suite", "verify:capture", "term", "boot", "verify:check", "suite",
                                     "verify:capture", "boot", "verify:check", "suite", "term"]
                             + ["verify:encrypted"] * (crypt == "local"))
            verifies = [row for row in events if row.get("verify") in ("capture", "check")]
            for row in verifies:
                self.assertEqual(row["args"][row["args"].index("--protocol") + 1], protocol)
            captures = [row["args"] for row in verifies if row["verify"] == "capture"]
            self.assertEqual([args[args.index("--phase") + 1] for args in captures], ["term", "kill"])

    def test_solid_driver(self):
        self.run_driver("solid")

    def test_touchstone_driver(self):
        self.run_driver("lws")

    def test_encrypted_drivers(self):
        for protocol in ("solid", "lws"):
            with self.subTest(protocol=protocol):
                self.run_driver(protocol, crypt="local")

    def test_unusable_encryption_settings_are_refused_before_boot(self):
        for protocol in ("solid", "lws"):
            for mode, crypt, message in (("memory", "local", "requires the durable backend"),
                                         ("embedded", "local", "requires the durable backend"),
                                         ("durable", "aws-kms", "none or local")):
                with self.subTest(protocol=protocol, mode=mode, crypt=crypt):
                    self.run_driver(protocol, mode=mode, crypt=crypt, refused=message)

    def test_final_shutdown_failure_fails_both_drivers(self):
        for protocol in ("solid", "lws"):
            for mode in ("durable", "memory", "embedded"):
                with self.subTest(protocol=protocol, mode=mode):
                    self.run_driver(protocol, mode=mode, bad_shutdown=True)

    def test_graceful_shutdown_allows_compaction_to_finish(self):
        script = '''set -euo pipefail
SERVER_BIN=/unused
source "$1"
SERVER_PID=424242
checks=0
kill() {
  if [ "$1" = -0 ]; then
    checks=$((checks + 1))
    [ "$checks" -le 200 ]
  else
    [ "$1" = -TERM ]
  fi
}
sleep() { :; }
wait() { return 0; }
stop_server TERM
[ "$checks" -gt 200 ]
[ -z "$SERVER_PID" ]
'''
        result = subprocess.run(["bash", "-c", script, "lifecycle-test", str(HERE / "server-lifecycle.sh")],
                                capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_existing_ephemeral_modes(self):
        for protocol, mode in (("solid", "memory"), ("solid", "embedded"), ("lws", "memory"), ("lws", "embedded")):
            with self.subTest(protocol=protocol, mode=mode):
                self.run_driver(protocol, mode=mode)

    def test_solid_floor_failure_stops_driver(self):
        for phase in ("initial", "post-term", "post-kill"):
            with self.subTest(phase=phase):
                self.run_driver("solid", bad_floor=phase)

    def test_touchstone_floor_failure_stops_driver(self):
        for phase in ("initial", "post-term", "post-kill"):
            with self.subTest(phase=phase):
                self.run_driver("lws", bad_floor=phase)


class WorkflowTests(unittest.TestCase):
    def test_durable_workflow_legs_are_reached(self):
        workflows = HERE.parents[2] / ".github/workflows"
        cth = (workflows / "lws-cth.yml").read_text()
        self.assertIn("        options: [memory, embedded, durable]\n", cth)
        self.assertIn("      PSS_SPARQ_BACKEND: ${{ inputs.sparq_backend }}\n", cth)
        self.assertIn("        options: [none, local]\n", cth)
        self.assertIn("      SOLID_SERVER_CRYPT_PROVIDER: ${{ inputs.crypt_provider }}\n", cth)
        self.assertIn("        run: cargo build --release -p sparq-lws-core --features crypt\n", cth)
        self.assertIn("    if: ${{ inputs.run_harness }}\n", cth)
        cth_step = re.search(r"      - name: run the Solid CTH\n(.*?)(?=      - )", cth, re.S)
        self.assertIsNotNone(cth_step, "CTH workflow invocation is absent")
        self.assertEqual(cth_step.group(1).rstrip(), "        run: ./crates/sparq-lws-core/conformance/run.sh")
        lws = (workflows / "lws-conformance.yml").read_text()
        job = lws.split("  touchstone:\n", 1)[1].split("  lws-net:\n", 1)[0]
        preamble = "\n".join(line for line in job.split("    steps:\n", 1)[0].splitlines()
                             if not line.lstrip().startswith("#"))
        self.assertEqual(preamble, """    name: ${{ matrix.name }}
    runs-on: ubuntu-latest
    concurrency:
      group: ${{ github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main' && matrix.lane || format('{0}-touchstone-{1}', github.run_id, strategy.job-index) }}
      queue: max
    timeout-minutes: ${{ matrix.timeout }}
    strategy:
      fail-fast: false
      matrix:
        include:
          - leg: memory
            backend: memory
            crypt: none
            name: lws touchstone
            lane: post-merge-lane-6
            timeout: 45
          - leg: durable
            backend: durable
            crypt: none
            name: lws touchstone durable
            timeout: 135
            lane: post-merge-lane-7
          - leg: durable-encrypted
            backend: durable
            crypt: local
            name: lws touchstone durable encrypted
            lane: post-merge-lane-5
            timeout: 135
    env:
      PSS_SPARQ_BACKEND: ${{ matrix.backend }}
      SOLID_SERVER_CRYPT_PROVIDER: ${{ matrix.crypt }}
      OUT: ${{ github.workspace }}/target/lws-touchstone-${{ matrix.leg }}""")
        self.assertIn("        run: cargo build -p sparq-lws-core --features authn-saml,crypt\n", job)
        run_step = re.search(r"      - name: run touchstone\n(.*?)(?=      - )", job, re.S)
        self.assertIsNotNone(run_step, "Touchstone workflow invocation is absent")
        self.assertEqual(run_step.group(1), """        env:
          TOUCHSTONE: ${{ github.workspace }}/touchstone
        run: crates/sparq-lws-core/conformance/lws/touchstone.sh all
""")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        fixture_command(sys.argv[2:])
    else:
        unittest.main()
