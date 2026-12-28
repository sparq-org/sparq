import copy
import json
import os
import socket
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path
import re
import tempfile
import unittest
from unittest.mock import patch

import guest_determinism as gate


def record():
    execution = {"user_cycles": 11, "padded_cycles": 16, "segments": 1,
                 "journal_bytes": 4, "witness_bytes": 8, "witness_sha256": "w",
                 "artifact_sha256": "a", "journal_sha256": "j", "execute_ns": 99}
    return {"set": "main", "id": "test", "suite": "eddsa-rdfc-2022", "mode": "revealed",
            "n": 1, "statements_per_credential": 17, "admitted": True,
            "query_profile": "accepted", "execution": execution,
            "phase_execution": copy.deepcopy(execution), "phase_cycles": {"Query": 7},
            "witness_sha256": "w", "artifact_sha256": "a",
            "native_journal_sha256": "j"}


class GuestDeterminismTests(unittest.TestCase):
    def test_evidence_workflow_requires_the_executor_gate(self):
        workflow = (gate.ROOT / ".github/workflows/zk-exact-evaluator.yml").read_text()
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)",
                               workflow.split("jobs:\n", 1)[1], re.M | re.S))
        self.assertIn("guest-reproducibility", jobs)
        job = jobs["guest-reproducibility"]
        self.assertNotIn("continue-on-error:", job)
        header = job.split("    steps:\n", 1)[0]
        self.assertEqual([line.strip() for line in header.splitlines()
                          if line.strip().startswith("if:")], [
            "if: github.event_name != 'pull_request' || github.event.pull_request.draft != true",
        ])
        steps = job.split("\n      - ")
        matches = [step for step in steps if step.startswith(
            "name: Guest execution reproducibility and randomness boundary\n")]
        self.assertEqual(len(matches), 1)
        lines = [line.strip() for line in matches[0].splitlines()
                 if line.strip() and not line.strip().startswith("#")]
        self.assertEqual(lines[1:3], ["timeout-minutes: 60", "if: steps.changes.outputs.required == 'true'"])
        self.assertEqual(lines[3:], [
            "run: |", "set -euo pipefail", "sudo apt-get update",
            "sudo apt-get install --yes gdb binutils",
            "python3 -m unittest discover -s zk/sparql-evaluator/scripts -p 'test_guest_determinism.py'",
            'python3 zk/sparql-evaluator/scripts/guest_determinism.py --output "$RUNNER_TEMP/sparq-guest-determinism"',
        ])

    def driver_fixture(self, directory, gdb_body, runtime_body):
        """A driver whose `gdb` and executor are small Python stand-ins."""
        tools = directory / "bin"
        tools.mkdir()
        (tools / "python3").symlink_to(sys.executable)
        if gdb_body is not None:
            (tools / "gdb").write_text("#!" + sys.executable + "\n" + gdb_body)
            (tools / "gdb").chmod(0o755)
        runtime = directory / "r0vm"
        runtime.write_text("#!" + sys.executable + "\n" + runtime_body)
        runtime.chmod(0o755)
        driver = gate.wrapper(directory, runtime, 0, directory / "counters.jsonl")
        return driver, dict(os.environ, PATH=str(tools))

    RUN_ARGS = ("import subprocess, sys\n"
                "args = sys.argv[sys.argv.index('--args') + 1:]\n"
                "raise SystemExit(subprocess.call(args))\n")

    def run_driver(self, driver, env, talk=None, inject=None):
        """Run the driver against a stand-in SDK. `inject` is Python run first, to inject faults."""
        sdk = socket.socket()
        sdk.bind(("127.0.0.1", 0))
        sdk.listen(1)
        sdk.settimeout(60)
        command = [str(driver)]
        if inject is not None:
            command = ["python3", "-c",
                       "import runpy, sys\n" + inject +
                       "\nsys.argv = sys.argv[1:]\nrunpy.run_path(sys.argv[0], run_name='__main__')\n",
                       str(driver)]
        process = subprocess.Popen(command + ["--port", str(sdk.getsockname()[1])],
                                   env=env, stderr=subprocess.PIPE, text=True)
        try:
            connection, _ = sdk.accept()
            with connection:
                connection.settimeout(60)
                if talk is not None:
                    talk(connection)
                code = process.wait(timeout=60)
            return code, process.stderr.read()
        finally:
            process.kill()
            process.wait()
            process.stderr.close()
            sdk.close()

    def test_driver_connects_before_the_executor_and_relays_large_messages(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            ready = directory / "sdk-connected"
            driver, env = self.driver_fixture(directory, self.RUN_ARGS, (
                "import os, socket, struct, sys, time\n"
                "deadline = time.monotonic() + 60\n"
                f"while not os.path.exists({str(ready)!r}):\n"
                "    if time.monotonic() > deadline:\n"
                "        raise SystemExit(6)\n"
                "    time.sleep(0.05)\n"
                "peer = socket.create_connection(('127.0.0.1', int(sys.argv[2])))\n"
                "def exact(n):\n"
                "    data = b''\n"
                "    while len(data) < n:\n"
                "        chunk = peer.recv(n - len(data))\n"
                "        if not chunk:\n"
                "            raise SystemExit(4)\n"
                "        data += chunk\n"
                "    return data\n"
                "body = exact(struct.unpack('<I', exact(4))[0])\n"
                "peer.sendall(struct.pack('<I', len(body)) + body[::-1])\n"
                "peer.close()\n"))
            payload = os.urandom(1 << 20)

            def talk(connection):
                # The executor waits for this file, so the old driver (which
                # connected only through the executor) could never reach here.
                ready.touch()
                connection.sendall(struct.pack("<I", len(payload)) + payload)
                reply = b""
                while chunk := connection.recv(65536):
                    reply += chunk
                self.assertEqual(reply, struct.pack("<I", len(payload)) + payload[::-1])

            code, _ = self.run_driver(driver, env, talk)
            self.assertEqual(code, 0)

    def test_driver_fails_when_gdb_is_missing(self):
        with tempfile.TemporaryDirectory() as tmp:
            driver, env = self.driver_fixture(Path(tmp), None, "raise SystemExit(0)\n")
            code, stderr = self.run_driver(driver, env)
            self.assertNotEqual(code, 0)
            self.assertIn("FileNotFoundError", stderr)

    def test_driver_returns_the_debugger_exit_code_without_an_executor(self):
        with tempfile.TemporaryDirectory() as tmp:
            driver, env = self.driver_fixture(Path(tmp), "raise SystemExit(3)\n",
                                              "raise SystemExit(0)\n")
            code, _ = self.run_driver(driver, env)
            self.assertEqual(code, 3)

    def test_driver_reports_an_executor_that_dies_before_replying(self):
        with tempfile.TemporaryDirectory() as tmp:
            driver, env = self.driver_fixture(Path(tmp), self.RUN_ARGS, (
                "import socket, sys\n"
                "peer = socket.create_connection(('127.0.0.1', int(sys.argv[2])))\n"
                "peer.recv(1)\n"
                "raise SystemExit(5)\n"))

            def talk(connection):
                connection.sendall(b"x")
                self.assertEqual(connection.recv(1), b"")

            code, _ = self.run_driver(driver, env, talk)
            self.assertEqual(code, 5)

    def test_driver_stops_the_debugger_when_the_executor_never_connects(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            pid_file = directory / "executor.pid"
            driver, env = self.driver_fixture(directory, self.RUN_ARGS, (
                "import os, time\n"
                "os.setpgid(0, 0)\n"
                f"open({str(pid_file)!r} + '.tmp', 'w').write(str(os.getpid()))\n"
                f"os.replace({str(pid_file)!r} + '.tmp', {str(pid_file)!r})\n"
                "time.sleep(60)\n"))
            env["SPARQ_DRIVER_STARTUP_SECONDS"] = "3"
            code, stderr = self.run_driver(driver, env)
            self.assertNotEqual(code, 0)
            self.assertIn("executor did not connect within", stderr)
            self.assertFalse(self.alive(int(pid_file.read_text())))

    @staticmethod
    def alive(pid):
        """Whether `pid` is still running after a grace period (zombies count as gone)."""
        deadline = time.monotonic() + 10
        while True:
            try:
                state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
            except FileNotFoundError:
                return False
            if state == "Z":
                return False
            if time.monotonic() > deadline:
                return True
            time.sleep(0.05)

    def test_driver_fails_when_the_debugger_exits_cleanly_without_an_executor(self):
        with tempfile.TemporaryDirectory() as tmp:
            driver, env = self.driver_fixture(Path(tmp), "raise SystemExit(0)\n",
                                              "raise SystemExit(0)\n")
            code, stderr = self.run_driver(driver, env)
            self.assertNotEqual(code, 0)
            self.assertIn("executor never connected", stderr)

    def test_driver_fails_and_stops_the_executor_when_the_sdk_resets(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            pid_file = directory / "executor.pid"
            driver, env = self.driver_fixture(directory, self.RUN_ARGS, (
                "import os, socket, sys, time\n"
                "os.setpgid(0, 0)\n"
                f"open({str(pid_file)!r} + '.tmp', 'w').write(str(os.getpid()))\n"
                f"os.replace({str(pid_file)!r} + '.tmp', {str(pid_file)!r})\n"
                "peer = socket.create_connection(('127.0.0.1', int(sys.argv[2])))\n"
                "peer.sendall(b'r')\n"
                "time.sleep(60)\n"))

            def talk(connection):
                self.assertEqual(connection.recv(1), b"r")
                connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                                      struct.pack("ii", 1, 0))
                connection.close()

            code, stderr = self.run_driver(driver, env, talk)
            self.assertNotEqual(code, 0)
            self.assertIn("relay from the SDK failed", stderr)
            self.assertFalse(self.alive(int(pid_file.read_text())))

    def test_driver_fails_when_a_write_to_the_executor_fails_after_the_debugger_exits(self):
        # The executor half-closes and exits 0, but a child that has left gdb's session keeps the
        # socket open without reading, so the SDK's write stalls until after gdb exits. The hold
        # starts once gdb has exited: 2 s makes the write fail during teardown, and 8 s outlasts
        # the driver's 5 s join.
        for hold, message in ((2, "relay from the SDK failed writing"),
                              (8, "relay from the SDK did not finish")):
            with self.subTest(hold=hold), tempfile.TemporaryDirectory() as tmp:
                driver, env = self.driver_fixture(Path(tmp), self.RUN_ARGS, (
                    "import os, socket, sys, time\n"
                    "peer = socket.create_connection(('127.0.0.1', int(sys.argv[2])))\n"
                    "peer.shutdown(socket.SHUT_WR)\n"
                    "ready, detached = os.pipe()\n"
                    "debugger = os.getppid()\n"
                    "if os.fork() == 0:\n"
                    "    os.close(ready)\n"
                    "    os.setsid()\n"
                    "    os.write(detached, b'x')\n"
                    "    os.close(detached)\n"
                    "    def running(pid):\n"
                    "        try:\n"
                    "            with open(f'/proc/{pid}/stat') as stat:\n"
                    "                return stat.read().rsplit(')', 1)[1].split()[0] != 'Z'\n"
                    "        except OSError:\n"
                    "            return False\n"
                    "    while running(debugger):\n"
                    "        time.sleep(0.01)\n"
                    f"    time.sleep({hold})\n"
                    "    os._exit(0)\n"
                    "os.close(detached)\n"
                    "if os.read(ready, 1) != b'x':\n"
                    "    raise SystemExit(7)\n"
                    "raise SystemExit(0)\n"))

                def talk(connection):
                    def flood():
                        try:
                            connection.sendall(b"a" * (32 << 20))
                        except OSError:
                            pass
                    sender = threading.Thread(target=flood, daemon=True)
                    sender.start()
                    self.assertEqual(connection.recv(1), b"")
                    sender.join(60)

                code, stderr = self.run_driver(driver, env, talk)
                self.assertNotEqual(code, 0)
                self.assertIn(message, stderr)

    def test_driver_fails_when_the_sdk_read_resets_at_teardown(self):
        # The executor exits cleanly. Teardown then wakes the SDK reader with shutdown(SHUT_RD).
        # The injected fault turns that wakeup into a reset, which must fail the run; without
        # the fault the same session passes.
        inject = ("import socket\n"
                  "shut = set()\n"
                  "shutdown, recv = socket.socket.shutdown, socket.socket.recv\n"
                  "def shutting(self, how):\n"
                  "    if how == socket.SHUT_RD:\n"
                  "        shut.add(self.fileno())\n"
                  "    return shutdown(self, how)\n"
                  "def receiving(self, *args):\n"
                  "    data = recv(self, *args)\n"
                  "    if not data and self.fileno() in shut:\n"
                  "        raise ConnectionResetError(104, 'Connection reset by peer')\n"
                  "    return data\n"
                  "socket.socket.shutdown, socket.socket.recv = shutting, receiving\n")
        for fault in (None, inject):
            with self.subTest(fault=fault is not None), tempfile.TemporaryDirectory() as tmp:
                driver, env = self.driver_fixture(Path(tmp), self.RUN_ARGS, (
                    "import socket, sys\n"
                    "peer = socket.create_connection(('127.0.0.1', int(sys.argv[2])))\n"
                    "peer.close()\n"))

                def talk(connection):
                    self.assertEqual(connection.recv(1), b"")

                code, stderr = self.run_driver(driver, env, talk, inject=fault)
                if fault is None:
                    self.assertEqual((code, stderr), (0, ""))
                else:
                    self.assertNotEqual(code, 0)
                    self.assertIn("relay from the SDK failed reading", stderr)

    # The executor stays in gdb's group here, so the group kill alone must stop it.
    SLEEPING_EXECUTOR = ("import os, socket, sys, time\n"
                         "open({pid!r} + '.tmp', 'w').write(str(os.getpid()))\n"
                         "os.replace({pid!r} + '.tmp', {pid!r})\n"
                         "{connect}"
                         "time.sleep(60)\n")

    def test_driver_still_stops_the_debugger_when_the_process_scan_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            pid_file = directory / "executor.pid"
            driver, env = self.driver_fixture(directory, self.RUN_ARGS,
                                              self.SLEEPING_EXECUTOR.format(connect="", pid=str(pid_file)))
            env["SPARQ_DRIVER_STARTUP_SECONDS"] = "3"
            inject = ("import os\n"
                      "listdir = os.listdir\n"
                      "def failing(path='.'):\n"
                      "    if path == '/proc':\n"
                      "        raise OSError(24, 'Too many open files')\n"
                      "    return listdir(path)\n"
                      "os.listdir = failing\n")
            code, stderr = self.run_driver(driver, env, inject=inject)
            self.assertNotEqual(code, 0)
            self.assertIn("executor did not connect within", stderr)
            self.assertIn("could not list the debugger's processes", stderr)
            self.assertFalse(self.alive(int(pid_file.read_text())))

    def test_driver_fails_and_stops_the_debugger_when_relay_setup_fails(self):
        faults = {
            "worker start": ("import threading\n"
                             "start = threading.Thread.start\n"
                             "calls = []\n"
                             "def failing(self):\n"
                             "    calls.append(self)\n"
                             "    if len(calls) == 2:\n"
                             "        raise RuntimeError('cannot start thread')\n"
                             "    return start(self)\n"
                             "threading.Thread.start = failing\n"),
            "listener close": ("import socket\n"
                               "close = socket.socket.close\n"
                               "def failing(self):\n"
                               "    if self.fileno() >= 0 and self.getsockopt(\n"
                               "            socket.SOL_SOCKET, socket.SO_ACCEPTCONN):\n"
                               "        close(self)\n"
                               "        raise OSError(9, 'Bad file descriptor')\n"
                               "    return close(self)\n"
                               "socket.socket.close = failing\n"),
        }
        for name, inject in faults.items():
            with self.subTest(name), tempfile.TemporaryDirectory() as tmp:
                directory = Path(tmp)
                pid_file = directory / "executor.pid"
                connect = "peer = socket.create_connection(('127.0.0.1', int(sys.argv[2])))\n"
                driver, env = self.driver_fixture(directory, self.RUN_ARGS,
                                                  self.SLEEPING_EXECUTOR.format(connect=connect,
                                                                                pid=str(pid_file)))
                code, stderr = self.run_driver(driver, env, inject=inject)
                self.assertNotEqual(code, 0)
                self.assertIn("relay setup failed", stderr)
                self.assertFalse(self.alive(int(pid_file.read_text())))

    def test_driver_refuses_an_invalid_startup_deadline_but_still_reports_its_version(self):
        with tempfile.TemporaryDirectory() as tmp:
            driver, env = self.driver_fixture(Path(tmp), None,
                                              "print('risc0-r0vm 3.0.6')\n")
            for value in ("nan", "inf", "-1", "0", "301", "soon"):
                bad = dict(env, SPARQ_DRIVER_STARTUP_SECONDS=value)
                version = subprocess.run([str(driver), "--version"], env=bad,
                                         capture_output=True, text=True, timeout=20)
                self.assertEqual(version.returncode, 0, value)
                refused = subprocess.run([str(driver), "--port", "1"], env=bad,
                                         capture_output=True, text=True, timeout=20)
                self.assertIn("invalid SPARQ_DRIVER_STARTUP_SECONDS", refused.stderr, value)

    def test_driver_passes_version_through_and_refuses_other_arguments(self):
        with tempfile.TemporaryDirectory() as tmp:
            driver, env = self.driver_fixture(Path(tmp), None,
                                              "print('risc0-r0vm 3.0.6')\n")
            version = subprocess.run([str(driver), "--version"], env=env,
                                     capture_output=True, text=True, timeout=20)
            self.assertEqual((version.returncode, version.stdout), (0, "risc0-r0vm 3.0.6\n"))
            refused = subprocess.run([str(driver), "--listen"], env=env,
                                     capture_output=True, text=True, timeout=20)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("unexpected executor arguments", refused.stderr)

    def test_canon_host_and_guest_share_the_bounded_profile(self):
        guest = (gate.ROOT / "zk/sparql-evaluator/methods/guest-canon/src/main.rs").read_text()
        host = (gate.ROOT / "zk/sparql-evaluator/host/examples/canon_differential.rs").read_text()
        self.assertIn("mod profile;", guest)
        self.assertIn("let limits = profile::limits();", guest)
        self.assertIn('#[path = "../../methods/guest-canon/src/profile.rs"]', host)
        self.assertIn("let limits = canon_check_profile::limits();", host)
        self.assertNotIn("CanonicalizationLimits {", guest)
        self.assertNotIn("CanonicalizationLimits {", host)
        oversized = []
        for case in gate.canonical_inputs():
            quads = [line for line in case["input"].splitlines()
                     if line.strip() and not line.lstrip().startswith("#")]
            if len(quads) > 64:
                oversized.append(case["id"])
                self.assertTrue(case.get("negative"))
        self.assertEqual(oversized, ["test074c"])

    def test_general_operator_paths_cannot_be_replaced_by_index_shortcuts(self):
        path = gate.ROOT / "zk/sparql-evaluator/fixtures/paper/determinism.json"
        cases = json.loads(path.read_text())["cases"]
        self.assertEqual({case["id"] for case in cases}, {
            "distinct-values", "count-distinct-values", "concat-distinct-values",
            "cyclic-variable-bgp", "canonical-blank-table", "regex-replace-captures",
        })
        self.assertIn("VALUES", next(c["query"] for c in cases if c["id"] == "distinct-values"))

    def test_startup_entropy_samples_are_distinct_and_complete(self):
        self.assertEqual(len(gate.SAMPLES), 5)
        self.assertEqual(len(set(gate.SAMPLES)), 5)
        rows = [{"startup_pattern": seed, "startup_entropy_sha256": str(seed),
                 "guest_pc": 150, "init_range": [100, 200], "artifact_sha256": "guest",
                 "randomness_calls": 1, "error": None, "exit_code": 0} for seed in gate.SAMPLES]
        gate.validate_observations(rows, 1, gate.SAMPLES)
        for field, value in (("startup_entropy_sha256", "constant"), ("randomness_calls", 2),
                             ("exit_code", None), ("error", "failed")):
            changed = copy.deepcopy(rows)
            for row in changed:
                row[field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                gate.validate_observations(changed, 1, gate.SAMPLES)
        with self.assertRaises(ValueError):
            gate.validate_observations(rows[:-1], 1, gate.SAMPLES)
        repeated = [copy.deepcopy(row) for row in rows for _ in range(2)]
        repeated[1]["startup_entropy_sha256"] = "changed-within-sample"
        with self.assertRaisesRegex(ValueError, "within a sample"):
            gate.validate_observations(repeated, 2, gate.SAMPLES)

    def test_first_randomness_request_must_come_from_guest_initialization(self):
        self.assertTrue(gate.startup_request(1, 4, 150, (100, 200)))
        for count, words, pc, bounds in ((1, 4, 99, (100, 200)),
                                        (1, 4, 200, (100, 200)),
                                        (2, 4, 150, (100, 200)),
                                        (1, 3, 150, (100, 200)),
                                        (1, 4, None, (100, 200)),
                                        (1, 4, 150, None)):
            with self.subTest(count=count, words=words, pc=pc, bounds=bounds):
                self.assertFalse(gate.startup_request(count, words, pc, bounds))

    def test_production_images_require_both_exact_entries_and_p256(self):
        for missing in (1, 2, 5):
            def incomplete(command, *, stdout, omitted=missing, **kwargs):
                for version in (1, 2, 5):
                    if version != omitted:
                        stdout.write(json.dumps({"version": version}) + "\n")

            with self.subTest(missing=missing), tempfile.TemporaryDirectory() as tmp, \
                    patch.object(gate, "wrapper", return_value=Path("unused-runtime")), \
                    patch.object(gate.subprocess, "run", side_effect=incomplete):
                with self.assertRaisesRegex(ValueError, "entry coverage"):
                    gate.exact_repeat(Path(tmp), Path("unused-example"), Path("unused-runtime"), 0)

    @staticmethod
    def corpus(campaign):
        """One passing record per configuration of a campaign."""
        fixtures = gate.ROOT / "zk/sparql-evaluator/fixtures/paper"
        if campaign == "main":
            grid = [(path.stem, suite, mode, n, 17) for path in sorted(fixtures.glob("*.rq"))
                    for suite in ("eddsa-rdfc-2022", "eddsa-sha256-merkle-2026")
                    for mode in ("hidden", "revealed") for n in (1, 4)]
        else:
            cases = json.loads((fixtures / f"{campaign}.json").read_text())["cases"]
            grid = [(case["id"], "eddsa-rdfc-2022", "revealed", 1, 32) for case in cases]
        return [dict(record(), set=campaign, id=name, suite=suite, mode=mode, n=n,
                     statements_per_credential=statements)
                for name, suite, mode, n, statements in grid]

    def repeat(self, directory, tamper=lambda part, records, observations: None):
        """Run every stage over a stand-in executor; `tamper` edits one part's evidence."""
        def observed(output, runtime, seed, part, command, raw, stderr=None):
            program = Path(command[0]).name
            if program == "canon_differential":
                records, executions = [], len(json.loads(Path(command[1]).read_text()))
            elif program == "exact_determinism":
                records, executions = [{"version": version} for version in (1, 2, 5)], 3
            else:
                records = self.corpus(command[command.index("--set") + 1])
                executions = 2 * len(records)
            observations = [{"startup_pattern": seed, "startup_entropy_sha256": str(seed),
                             "guest_pc": 150, "init_range": [100, 200], "artifact_sha256": "guest",
                             "randomness_calls": 1, "error": None, "exit_code": 0}
                            for _ in range(executions)]
            evidence = output / "parts" / part
            evidence.mkdir(parents=True)
            (evidence / "debugger.log").write_text(part + "\n")
            try:
                tamper(part, records, observations)
            finally:
                for path, rows in ((raw, records), (evidence / "randomness.jsonl", observations)):
                    path.write_text("".join(json.dumps(row) + "\n" for row in rows))

        output = directory / "output"
        with patch.object(gate, "observed", side_effect=observed):
            gate.run(output, Path("paper_sweep"), Path("runtime"), 4)
        return output

    def test_concurrent_repeats_keep_the_whole_corpus_and_evidence_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            output = self.repeat(Path(tmp))
            summary = json.loads((output / "summary.json").read_text())
            self.assertEqual(summary["result"], "passed")
            self.assertEqual(summary["canonical_differential"], "passed")
            records = {name: len(self.corpus(name)) for name in gate.CAMPAIGNS}
            self.assertEqual(summary["records"], records)
            raw = [f"{campaign}-{seed}.{kind}" for campaign in gate.CAMPAIGNS
                   for seed in gate.SAMPLES for kind in ("jsonl", "log")]
            self.assertEqual({path.name for path in output.iterdir()}, {
                *raw, *(f"exact-{seed}.jsonl" for seed in gate.SAMPLES), "summary.json", "debugger.log",
                "randomness.jsonl", "exact-randomness.jsonl", "canonical-randomness.jsonl",
                "canonical-inputs.json", "canonical-differential.jsonl"})
            for name, per_sample in (("exact-randomness.jsonl", 3), ("randomness.jsonl", 2 * sum(records.values()))):
                self.assertEqual([row["startup_pattern"] for row in gate.read_records(output / name)],
                                 [seed for seed in gate.SAMPLES for _ in range(per_sample)])
            self.assertEqual((output / "debugger.log").read_text().split(), [
                *(f"exact-{seed}" for seed in gate.SAMPLES),
                *(f"{campaign}-{seed}" for seed in gate.SAMPLES for campaign in gate.CAMPAIGNS),
                "canonical"])

    def test_any_changed_repeat_or_observation_fails_the_whole_run(self):
        last = gate.SAMPLES[-1]
        parts = ["canonical", *(f"{name}-{last}" for name in ("exact", *gate.CAMPAIGNS))]

        def extra_request(records, observations):
            observations[-1]["randomness_calls"] = 2

        def lost_observation(records, observations):
            observations.pop()

        def lost_record(records, observations):
            records.pop()

        def changed_count(records, observations):
            row = records[-1]
            if "execution" in row:
                row["execution"]["user_cycles"] += 1
            else:
                row["user_cycles"] = 1

        for part in parts:
            for change, message in ((extra_request, "randomness invariant"),
                                    (lost_observation, "syscall observations"),
                                    (lost_record, "incomplete"),
                                    (changed_count, "different outcomes")):
                if part == "canonical" and change in (lost_record, changed_count):
                    continue  # The canonical example compares its own journals.

                def tamper(current, records, observations, part=part, change=change):
                    if current == part:
                        change(records, observations)

                with self.subTest(part=part, change=change.__name__), \
                        tempfile.TemporaryDirectory() as tmp:
                    with self.assertRaisesRegex(ValueError, message) as caught:
                        self.repeat(Path(tmp), tamper)
                    if change in (lost_record, changed_count):
                        self.assertEqual(caught.exception.__notes__, [f"in {part}"])
                    self.assertFalse((Path(tmp) / "output/summary.json").exists())

    def test_a_failed_command_fails_the_run_and_keeps_its_evidence(self):
        for part in ("canonical", "exact-0", *(f"{name}-0" for name in gate.CAMPAIGNS)):
            def tamper(current, records, observations, part=part):
                if current == part:
                    raise subprocess.CalledProcessError(1, part)

            with self.subTest(part=part), tempfile.TemporaryDirectory() as tmp:
                with self.assertRaises(subprocess.CalledProcessError) as caught:
                    self.repeat(Path(tmp), tamper)
                self.assertEqual(caught.exception.__notes__, [f"in {part}"])
                output = Path(tmp) / "output"
                self.assertFalse((output / "summary.json").exists())
                self.assertIn(part, (output / "debugger.log").read_text().split())

    def test_observed_commands_get_their_own_driver_and_must_succeed(self):
        def wrapper(directory, runtime, seed, counters):
            return directory / f"{runtime}-{seed}-{counters.parent.name}"

        echo = [sys.executable, "-c",
                "import os, sys; print(os.environ['RISC0_SERVER_PATH'], *sys.argv[1:]); sys.exit(len(sys.argv) > 2)"]
        with tempfile.TemporaryDirectory() as tmp, patch.object(gate, "wrapper", side_effect=wrapper):
            output = Path(tmp)
            raw = output / "raw"
            for seed in (3, 4):
                gate.observed(output, "runtime", seed, f"part-{seed}", [*echo, "one"], raw)
                driver, argument = raw.read_text().split()
                self.assertEqual((Path(driver).name, argument), (f"runtime-{seed}-part-{seed}", "one"))
            with self.assertRaises(subprocess.CalledProcessError):
                gate.observed(output, "runtime", 5, "part-5", [*echo, "one", "two"], raw)

    def test_changed_corpus_membership_requires_review(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixtures = root / "zk/sparql-evaluator/fixtures/paper"
            fixtures.mkdir(parents=True)
            (fixtures / "only.rq").write_text("ASK {}")
            for name in ("sweep", "determinism"):
                (fixtures / f"{name}.json").write_text(json.dumps({"cases": [{"id": "only"}]}))
            canon = root / "crates/sparq-canon/tests/rdf-canon-testdata"
            canon.mkdir(parents=True)
            (canon / "manifest.ttl").write_text("")
            with patch.object(gate, "ROOT", root):
                for campaign in ("main", "sweep", "determinism"):
                    with self.subTest(campaign=campaign), self.assertRaisesRegex(ValueError, "membership changed"):
                        gate.census([], campaign)
                with self.assertRaisesRegex(ValueError, "membership changed"):
                    gate.canonical_inputs()

    def test_unsupported_runtime_fails_before_building_or_executing(self):
        with patch("sys.argv", ["guest_determinism.py", "--output", "/tmp/unused-guest-check"]), \
                patch.dict(gate.os.environ, RISC0_SERVER_PATH="/tmp/unsupported-runtime"), \
                patch.object(gate.subprocess, "check_output", return_value="unsupported runtime"), \
                patch.object(gate.subprocess, "run", side_effect=AssertionError("unexpected execution")):
            with self.assertRaisesRegex(ValueError, "pinned runtime"):
                gate.main()

    def test_canonical_corpus_includes_both_profiles_and_expected_outputs(self):
        inputs = gate.canonical_inputs()
        self.assertEqual(len(inputs), 88)
        self.assertEqual(sum("expected" in item for item in inputs), 64)
        self.assertEqual(sum(item.get("negative", False) for item in inputs), 1)
        self.assertEqual({item["id"] for item in inputs if item["sha384"]}, {"test075c", "test075m"})

    def test_every_count_and_identity_participates_in_comparison(self):
        original = record()
        for section in ("execution", "phase_execution"):
            for field in ("user_cycles", "padded_cycles", "segments", "journal_bytes", "witness_bytes",
                          "witness_sha256", "artifact_sha256", "journal_sha256"):
                changed = copy.deepcopy(original)
                value = changed[section][field]
                changed[section][field] = value + 1 if isinstance(value, int) else value + "changed"
                with self.subTest(section=section, field=field), self.assertRaises(ValueError):
                    gate.compare(gate.snapshot(original), gate.snapshot(changed))
        changed = copy.deepcopy(original)
        changed["phase_cycles"]["Query"] += 1
        with self.assertRaises(ValueError):
            gate.compare(gate.snapshot(original), gate.snapshot(changed))

    def test_timers_do_not_enter_the_count_invariant(self):
        original = record()
        changed = copy.deepcopy(original)
        changed["execution"]["execute_ns"] += 1
        changed["phase_execution"]["execute_ns"] += 1
        changed["native_evaluate_ns"] = 100
        gate.compare(gate.snapshot(original), gate.snapshot(changed))

    def test_native_journal_is_an_independent_semantic_oracle(self):
        changed = record()
        changed["native_journal_sha256"] = "different"
        with self.assertRaises(ValueError):
            gate.snapshot(changed)

    def test_rejected_records_keep_witness_and_image_identities(self):
        rejected = record()
        rejected.update(admitted=False, guest_aborted=True, rejection="not admitted")
        original = gate.snapshot(rejected)
        for field in ("witness_sha256", "artifact_sha256"):
            changed = copy.deepcopy(rejected)
            changed[field] = "different"
            with self.subTest(field=field), self.assertRaises(ValueError):
                gate.compare(original, gate.snapshot(changed))
            del changed[field]
            with self.assertRaises(KeyError):
                gate.snapshot(changed)

    def test_executor_errors_and_incomplete_phase_results_fail(self):
        for section in ("execution", "phase_execution", "phase_cycles"):
            changed = record()
            changed[section] = {"error": "execution failed", "execute_ns": 0}
            with self.subTest(section=section), self.assertRaises(ValueError):
                gate.snapshot(changed)
        changed = record()
        del changed["execution"]["artifact_sha256"]
        with self.assertRaises(ValueError):
            gate.snapshot(changed)

    def test_rejections_require_a_guest_abort_and_no_other_executor_error(self):
        rejected = record()
        rejected.update(admitted=False, guest_aborted=True, rejection="not admitted")
        gate.snapshot(rejected)
        del rejected["guest_aborted"]
        with self.assertRaises(ValueError):
            gate.snapshot(rejected)
        rejected.update(guest_aborted=True, guest_error="session limit")
        with self.assertRaises(ValueError):
            gate.snapshot(rejected)

    def test_full_census_cannot_pass_with_an_omitted_or_duplicate_record(self):
        records = self.corpus("main")
        gate.census(records, "main")
        with self.assertRaises(ValueError):
            gate.census(records[1:], "main")
        with self.assertRaises(ValueError):
            gate.census(records + records[:1], "main")


if __name__ == "__main__":
    unittest.main()
