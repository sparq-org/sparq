#!/usr/bin/env python3
"""Self-test of flip-drill.py: every assertion about reads, writes and load must be able to fail.

Fake loopback servers misbehave in one way each; no sparq-lws-core build is needed.
"""

import contextlib
import importlib.util
from pathlib import Path
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("flip_drill", HERE / "flip-drill.py")
drill = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(drill)

DRAINING = ("503 Service Unavailable\r\nRetry-After: 2\r\n"
            "Content-Type: application/problem+json")


def answer(status="200 OK", body=b"body"):
    return f"HTTP/1.1 {status}\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body


TRUNCATED = answer()[:-2]
RESET = None


class Fake:
    """Answers its n-th request with replies[n], repeating the last reply. A reply is response
    bytes, a tuple of parts sent slowly, RESET, or a callable returning one of these."""

    def __init__(self, *replies, port=0):
        self.replies, self.hits = replies, 0
        self.listener = socket.create_server(("127.0.0.1", port))
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            try:
                conn, _ = self.listener.accept()
            except OSError:
                return
            with contextlib.suppress(OSError), conn:
                if not conn.recv(65536):
                    continue  # A probe of the listener.
                reply = self.replies[min(self.hits, len(self.replies) - 1)]
                self.hits += 1
                reply = reply() if callable(reply) else reply
                if reply is RESET:
                    conn.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                    continue
                for part in reply if isinstance(reply, tuple) else (reply,):
                    conn.sendall(part)
                    if part is not reply:
                        time.sleep(0.2)

    def close(self):
        with contextlib.suppress(OSError):
            self.listener.shutdown(socket.SHUT_RDWR)
        self.listener.close()


class Case(unittest.TestCase):
    def setUp(self):
        self.stats = drill.Stats(read_limit=7.0)

    def fake(self, *replies, **kwargs):
        server = Fake(*replies, **kwargs)
        self.addCleanup(server.close)
        return server

    def read(self, router):
        return drill.read(router, self.stats, "/x")

    def write(self, router):
        return drill.write(router, self.stats, "PUT", "/x", b"new", {})

    def failed(self, result, reason):
        self.assertIsNone(result)
        self.assertEqual(len(self.stats.failures), 1, self.stats.failures)
        self.assertIn(reason, self.stats.failures[0])

    def handover(self, old, new_port, compacted=True):
        router = drill.Router(old)
        router.switch(new_port, old)
        router.release(lambda: compacted)
        return router


class Reads(Case):
    def test_truncated_response_fails(self):
        server = self.fake(TRUNCATED, answer())
        self.failed(self.read(drill.Router(server.port)), "response lost")
        self.assertEqual(server.hits, 1)

    def test_truncated_response_fails_even_at_listener_close(self):
        server = self.fake(lambda: server.close() or TRUNCATED)
        self.failed(self.read(self.handover(server.port, drill.free_port())), "response lost")

    def test_reset_in_normal_service_fails(self):
        server = self.fake(RESET, answer())
        self.failed(self.read(drill.Router(server.port)), "response lost")

    def test_reset_while_the_listener_stays_open_fails(self):
        server = self.fake(RESET, answer())
        self.failed(self.read(self.handover(server.port, drill.free_port())), "response lost")

    def test_reset_before_compaction_fails(self):
        server = self.fake(lambda: server.close() or RESET)
        router = self.handover(server.port, drill.free_port(), compacted=False)
        self.failed(self.read(router), "response lost")

    def test_reset_at_listener_close_is_retried_and_counted(self):
        new_port = drill.free_port()

        def close():
            old.close()
            self.fake(answer(), port=new_port)
            return RESET
        old = self.fake(close)
        self.assertEqual(self.read(self.handover(old.port, new_port)).body, b"body")
        self.assertEqual((self.stats.failures, self.stats.resets), ([], 1))

    def test_refusal_in_normal_service_fails(self):
        self.failed(self.read(drill.Router(drill.free_port())), "refused by a process")

    def test_refusal_before_compaction_fails(self):
        router = self.handover(drill.free_port(), drill.free_port(), compacted=False)
        self.failed(self.read(router), "refused by a process")

    def test_refusal_by_the_new_process_after_it_served_fails(self):
        router = self.handover(drill.free_port(), drill.free_port())
        router.settle()
        self.failed(self.read(router), "refused by a process")

    def outage(self, seconds):
        port = drill.free_port()
        timer = threading.Timer(seconds, lambda: self.fake(answer(), port=port))
        timer.start()
        self.addCleanup(timer.cancel)
        return self.read(self.handover(drill.free_port(), port))

    def test_short_gap_is_retried_and_measured(self):
        self.assertEqual(self.outage(0.5).body, b"body")
        self.assertEqual((self.stats.failures, self.stats.gapped), ([], 1))
        self.assertGreater(self.stats.longest_read, 0.4)

    def test_outage_of_12_seconds_fails(self):
        self.failed(self.outage(12), "not answered within")

    def test_late_answer_fails(self):
        self.stats.read_limit = 0.3
        # Every part arrives within the socket timeout, the whole response does not.
        server = self.fake((TRUNCATED[:-1], b"o", b"d", b"y"))
        self.failed(self.read(drill.Router(server.port)), "not answered within")


class Writes(Case):
    def test_drain_refusal_is_retried(self):
        server = self.fake(answer(DRAINING), answer("204 No Content", b""))
        self.assertEqual(self.write(drill.Router(server.port)).status, 204)
        self.assertEqual(self.stats.failures, [])
        self.assertEqual(self.stats.total(server.port, "503"), 1)

    def test_other_outcomes_fail(self):
        for reply, reason in ((RESET, "outcome unknown"), (b"", "outcome unknown"),
                              (TRUNCATED, "outcome unknown"),
                              (answer("503 Service Unavailable"), "503 without Retry-After"),
                              (answer("412 Precondition Failed"), "412")):
            with self.subTest(reason=reason, reply=reply):
                self.setUp()
                server = self.fake(reply, answer())
                self.failed(self.write(drill.Router(server.port)), reason)
                self.assertEqual(server.hits, 1)

    def test_refusal_in_normal_service_fails(self):
        self.failed(self.write(drill.Router(drill.free_port())), "refused by a process")

    def test_held_write_must_be_admitted(self):
        for reply in (answer(DRAINING), b""):
            server = self.fake(reply)
            with self.subTest(reply=reply), self.assertRaisesRegex(drill.DrillError, "admitted"):
                drill.held_write(server.port, "/x", '"etag"', b"body")


class Loads(Case):
    def load(self, reply):
        server = self.fake(reply)
        expected = drill.Expected()
        expected.resources = {"/fixtures/f": ('"1"', b"body")}
        load = drill.Load(drill.Router(server.port), expected, 1, 1, 7.0)
        return server.port, load

    def test_idle_worker_fails_the_floor(self):
        port, load = self.load(answer())
        with self.assertRaisesRegex(drill.DrillError, "too few requests by .*reader 0 GET"):
            load.wait_served(port, [(load.readers, drill.READER_FLOOR)], "A", limit=0.2)

    def test_crashed_worker_fails(self):
        port, load = self.load(answer())
        load.writers[0].start()  # Its resources were never seeded.
        with self.assertRaisesRegex(drill.DrillError, "the load failed"):
            load.wait_served(port, [(load.writers, drill.WRITER_FLOOR)], "A", limit=5)
        self.assertIn("crashed", load.stats.failures[0])


# Stands in for the server binary: ready, then drops every other request.
STUB = """#!{python}
import http.server, os
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()
    def do_POST(self):
        print("stub dropped a request", flush=True)
        {on_post}
host, port = os.environ["SOLID_SERVER_BIND"].split(":")
print("stub", os.getpid(), os.environ["SOLID_SERVER_DATA_DIR"], flush=True)
http.server.HTTPServer((host, int(port)), Handler).serve_forever()
"""


class Process(unittest.TestCase):
    def run_stub(self, on_post):
        out = Path(self.enterContext(tempfile.TemporaryDirectory()))
        stub = out / "stub"
        stub.write_text(STUB.format(python=sys.executable, on_post=on_post))
        stub.chmod(0o755)
        proc = subprocess.Popen(
            [sys.executable, "-B", str(HERE / "flip-drill.py"), "--bin", str(stub),
             "--out", str(out)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.addCleanup(proc.kill)
        return proc, out / "seed.log"

    def assert_cleaned_up(self, log):
        _, pid, data = log.read_text().splitlines()[0].split()
        self.assertFalse(Path("/proc", pid).exists())
        self.assertFalse(Path(data).exists())

    def test_dropped_request_fails_with_the_process_logs(self):
        proc, log = self.run_stub("pass")
        output, _ = proc.communicate(timeout=60)
        self.assertEqual(proc.returncode, 1, output)
        self.assertIn("FLIP DRILL FAILED", output)
        self.assertIn("\nstub dropped a request", output)
        self.assert_cleaned_up(log)

    def test_sigterm_stops_the_servers(self):
        proc, log = self.run_stub("import time; time.sleep(60)")
        drill.poll(lambda: log.exists() and "dropped" in log.read_text(), 60, "stub not reached")
        proc.send_signal(signal.SIGTERM)
        proc.communicate(timeout=60)
        self.assertEqual(proc.returncode, 143)
        self.assert_cleaned_up(log)


if __name__ == "__main__":
    unittest.main()
