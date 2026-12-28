#!/usr/bin/env python3
"""Execute the paper corpus repeatedly, varying the SDK startup entropy.

The pinned x86-64 executor's private SysRandom handler is observed directly.
Exactly its startup request is allowed; a later request stops the executor.
No proof is produced. Missing symbols, debugger failures and incomplete corpora
are errors, never reasons to skip the check.
"""

import argparse
from concurrent.futures import FIRST_EXCEPTION, ThreadPoolExecutor, wait
import inspect
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
MANIFEST = ROOT / "zk/sparql-evaluator/Cargo.toml"
SAMPLES = (0, 1, 127, 254, 255)
CAMPAIGNS = ("main", "sweep", "determinism")
KEY = ("set", "id", "suite", "mode", "n", "statements_per_credential")


def snapshot(record):
    """Keep identities, outcomes and every executor/phase count, without timers."""
    result = {name: record[name] for name in KEY}
    for name in ("witness_sha256", "artifact_sha256"):
        result[name] = record[name]
    for name in ("admitted", "query_profile", "rejection", "result_bytes", "guest_aborted"):
        if name in record:
            result[name] = record[name]
    if "guest_error" in record:
        raise ValueError(record["guest_error"])
    if record["admitted"]:
        for name in ("execution", "phase_execution"):
            value = dict(record[name])
            value.pop("execute_ns", None)
            if "error" in value:
                raise ValueError(value["error"])
            for field in ("user_cycles", "padded_cycles", "segments", "witness_sha256", "artifact_sha256", "journal_sha256"):
                if field not in value:
                    raise ValueError(f"missing {name}.{field}")
            result[name] = value
        counts = record["phase_cycles"]
        if not counts or any(type(value) is not int for value in counts.values()):
            raise ValueError("missing or invalid phase counts")
        result["phase_cycles"] = counts
        if result["execution"]["journal_sha256"] != result["phase_execution"]["journal_sha256"]:
            raise ValueError("production and phase journals differ")
        if result["execution"]["journal_sha256"] != record.get("native_journal_sha256"):
            raise ValueError("guest and native journals differ")
        if any(result[name]["witness_sha256"] != result["witness_sha256"]
               for name in ("execution", "phase_execution")):
            raise ValueError("execution witness identities differ")
        if result["execution"]["artifact_sha256"] != result["artifact_sha256"]:
            raise ValueError("execution artifact identity differs")
    elif record.get("guest_aborted") is not True:
        raise ValueError("native rejection has no matching guest abort")
    return result


def census(records, campaign):
    keys = [tuple(record[name] for name in KEY) for record in records]
    if len(keys) != len(set(keys)):
        raise ValueError("duplicate corpus record")
    fixtures = ROOT / "zk/sparql-evaluator/fixtures/paper"
    if campaign == "main":
        ids = {path.stem for path in fixtures.glob("*.rq")}
        expected = {(campaign, name, suite, mode, n, 17) for name in ids
                    for suite in ("eddsa-rdfc-2022", "eddsa-sha256-merkle-2026")
                    for mode in ("hidden", "revealed") for n in (1, 4)}
        if len(expected) != 40:
            raise ValueError("main corpus membership changed; review the invariant")
    elif campaign == "sweep":
        ids = {case["id"] for case in json.loads((fixtures / "sweep.json").read_text())["cases"]}
        if len(ids) != 52:
            raise ValueError("sweep membership changed; review the invariant")
        expected = {(campaign, name, "eddsa-rdfc-2022", "revealed", 1, 32) for name in ids}
    else:
        ids = {case["id"] for case in json.loads((fixtures / "determinism.json").read_text())["cases"]}
        if campaign != "determinism" or len(ids) != 6:
            raise ValueError("operator guard membership changed")
        expected = {(campaign, name, "eddsa-rdfc-2022", "revealed", 1, 32) for name in ids}
    if set(keys) != expected:
        raise ValueError("incomplete or unexpected corpus grid")


def compare(expected, actual):
    if expected != actual:
        raise ValueError("same image and witness produced different outcomes, counts or journal hashes")


def canonical_inputs():
    root = ROOT / "crates/sparq-canon/tests/rdf-canon-testdata"
    entries = re.findall(r"(?ms)^:(test\w+) a rdfc:(RDFC10\w+);(.*?)(?=^:|\Z)",
                         (root / "manifest.ttl").read_text())
    if len(entries) != 86:
        raise ValueError("canonicalisation suite membership changed")
    inputs = []
    for name, kind, body in entries:
        action = re.search(r"mf:action <([^>]+)>", body).group(1)
        item = {"id": name, "input": (root / action).read_text(),
                "sha384": 'rdfc:hashAlgorithm "SHA384"' in body}
        if kind == "RDFC10EvalTest":
            result = re.search(r"mf:result <([^>]+)>", body).group(1)
            item["expected"] = (root / result).read_text()
        elif kind == "RDFC10NegativeEvalTest":
            item["negative"] = True
        inputs.append(item)
    for fixture in ("default.nt", "conformance/core.nt"):
        path = ROOT / "zk/sparql-evaluator/fixtures" / fixture
        inputs.append({"id": fixture, "input": path.read_text(), "sha384": False})
    return inputs


def canonical_differential(output, binary, runtime):
    inputs = output / "canonical-inputs.json"
    inputs.write_text(json.dumps(canonical_inputs()) + "\n")
    observed(output, runtime, 0, "canonical", [str(binary), str(inputs)],
             output / "canonical-differential.jsonl")


def startup_request(calls, words, guest_pc, init_range):
    """Permit only the SDK initialization request in the decoded guest image."""
    return (calls == 1 and words == 4 and type(guest_pc) is int
            and isinstance(init_range, (list, tuple)) and len(init_range) == 2
            and init_range[0] <= guest_pc < init_range[1])


# Rust's Result return value uses a hidden result pointer on this pinned
# x86-64 binary. The final slice argument is at rsp+8 (pointer), rsp+16 (words).
# Refuse any other ABI/handler shape instead of silently observing nothing.
DEBUGGER = r'''
import gdb, hashlib, json, struct, subprocess, tempfile
calls = 0
error = None
exit_code = None
entropy_digest = None
guest_pc = None
init_range = None
artifact_digest = None

def exited(event):
    global exit_code
    exit_code = getattr(event, "exit_code", None)
gdb.events.exited.connect(exited)

class Completed(gdb.FinishBreakpoint):
    def __init__(self, pointer, size):
        super().__init__(gdb.newest_frame(), internal=True)
        self.pointer, self.size = pointer, size
    def stop(self):
        global entropy_digest
        payload = hashlib.sha256(str(SEED).encode()).digest()[:self.size]
        gdb.selected_inferior().write_memory(self.pointer, payload)
        observed = bytes(gdb.selected_inferior().read_memory(self.pointer, self.size))
        entropy_digest = hashlib.sha256(observed).hexdigest()
        return False

class Random(gdb.Breakpoint):
    def stop(self):
        global calls, error, guest_pc
        calls += 1
        words = int(gdb.parse_and_eval('*(unsigned long*)($rsp+16)'))
        # SyscallContext is passed in r8/r9. Verify the pinned get_pc accessor
        # before following its read-only pointer/field layout; never call into
        # the inferior from a breakpoint callback.
        context = int(gdb.parse_and_eval('$r8'))
        vtable = int(gdb.parse_and_eval('$r9'))
        accessor = int(gdb.parse_and_eval(f'*(unsigned long*)({vtable}+24)'))
        if bytes(gdb.selected_inferior().read_memory(accessor, 10)).hex() != '488b078b8060030000c3':
            error = "unsupported guest PC accessor"
            return True
        executor = int(gdb.parse_and_eval(f'*(unsigned long*){context}'))
        guest_pc = int(gdb.parse_and_eval(f'*(unsigned int*)({executor}+0x360)'))
        if not startup_request(calls, words, guest_pc, init_range):
            error = "unexpected guest randomness request"
            return True
        pointer = int(gdb.parse_and_eval('*(unsigned long*)($rsp+8)'))
        Completed(pointer, words * 4)
        return False

class Binary(gdb.Breakpoint):
    def stop(self):
        global error, init_range, artifact_digest
        try:
            pointer = int(gdb.parse_and_eval('$rsi'))
            size = int(gdb.parse_and_eval('$rdx'))
            if not 16 <= size <= 64 * 1024 * 1024:
                raise ValueError("unsupported program binary size")
            blob = bytes(gdb.selected_inferior().read_memory(pointer, size))
            if blob[:8] != b'R0BF\x01\x00\x00\x00':
                raise ValueError("unsupported program binary header")
            offset = 12 + struct.unpack_from('<I', blob, 8)[0]
            length = struct.unpack_from('<I', blob, offset)[0]
            user = blob[offset + 4:offset + 4 + length]
            if len(user) != length or user[:4] != b'\x7fELF':
                raise ValueError("missing user ELF")
            with tempfile.NamedTemporaryFile() as elf:
                elf.write(user)
                elf.flush()
                table = subprocess.check_output(['nm', '-S', '-C', elf.name], text=True)
            matches = [line.split() for line in table.splitlines()
                       if line.endswith(' risc0_zkvm::guest::env::init')]
            if len(matches) != 1 or len(matches[0]) != 4:
                raise ValueError("missing unique guest initialization symbol")
            start, length = (int(value, 16) for value in matches[0][:2])
            if not length:
                raise ValueError("empty guest initialization symbol")
            init_range = (start, start + length)
            artifact_digest = hashlib.sha256(blob).hexdigest()
            return False
        except Exception as failure:
            error = str(failure)
            return True

symbols = subprocess.check_output(["nm", "--defined-only", gdb.current_progspace().filename], text=True)
names = [line.split()[-1] for line in symbols.splitlines()
         if len(line.split()) == 3 and line.split()[1] in ("t", "T")
         and "SysRandom" in line and "syscall" in line and "CALLSITE" not in line]
if len(names) != 1:
    raise RuntimeError("expected the pinned executor's unique SysRandom handler")
Random("*" + names[0], internal=True)
decoders = [line.split()[-1] for line in symbols.splitlines()
            if len(line.split()) == 3 and line.split()[1] in ('t', 'T')
            and 'ProgramBinary' in line and line.split()[-1].endswith('6decode')]
if len(decoders) != 1:
    raise RuntimeError("expected the pinned program binary decoder")
Binary("*" + decoders[0], internal=True)

def finish():
    with open(COUNTERS, "a") as output:
        output.write(json.dumps({"startup_pattern": SEED, "randomness_calls": calls,
                                 "startup_entropy_sha256": entropy_digest,
                                 "guest_pc": guest_pc, "init_range": init_range,
                                 "artifact_sha256": artifact_digest,
                                 "exit_code": exit_code, "error": error}) + "\n")
    if error is not None or calls != 1 or exit_code != 0:
        gdb.execute("quit 1")
'''


# The SDK spawns the executor and waits only ten seconds for it to connect back.
# Under gdb, startup (symbol loading, breakpoint setup) can exceed that on a busy
# runner. The driver connects to the SDK at once, then relays the connection to
# the observed executor when it is ready, within its own startup deadline. Bytes
# pass through unchanged; any relay failure makes the driver exit non-zero.
DRIVER = r'''import math, os, signal, socket, subprocess, sys, threading, time


def terminated(signum, frame):
    raise SystemExit(128 + signum)


signal.signal(signal.SIGTERM, terminated)
if sys.argv[1:] == ['--version']:
    raise SystemExit(subprocess.call([RUNTIME, '--version']))
if len(sys.argv) != 3 or sys.argv[1] != '--port':
    raise SystemExit(f"unexpected executor arguments: {sys.argv[1:]!r}")
# The executor must connect within this many seconds (default 300); tests shorten it.
setting = os.environ.get('SPARQ_DRIVER_STARTUP_SECONDS', '300')
try:
    STARTUP_SECONDS = float(setting)
except ValueError:
    STARTUP_SECONDS = math.nan
if not (math.isfinite(STARTUP_SECONDS) and 0 < STARTUP_SECONDS <= 300):
    raise SystemExit(f"invalid SPARQ_DRIVER_STARTUP_SECONDS: {setting!r}")

upstream = socket.create_connection(('127.0.0.1', int(sys.argv[2])))
listener = socket.socket()
listener.bind(('127.0.0.1', 0))
listener.listen(1)
lock = threading.Lock()
errors = []
accepted = threading.Event()
debugger_done = threading.Event()
debugger = None
downstream = None
inbound = None


def descendants(root):
    """Every live process below `root`, read from /proc (gdb keeps its inferior in another group)."""
    children = {}
    for entry in os.listdir('/proc'):
        if entry.isdigit():
            try:
                with open(f'/proc/{entry}/stat') as stat:
                    parent = int(stat.read().rsplit(')', 1)[1].split()[1])
            except (OSError, ValueError, IndexError):
                continue
            children.setdefault(parent, []).append(int(entry))
    found, pending = [], [root]
    while pending:
        for child in children.get(pending.pop(), []):
            found.append(child)
            pending.append(child)
    return found


def stop_debugger():
    if debugger is None:
        return
    # gdb runs the executor in its own process group, so kill gdb's descendants by PID as well
    # as gdb's group. The scan is best effort: if it fails, the executor still dies through
    # gdb's ptrace exit-kill (PTRACE_O_EXITKILL on Linux) or through its closed socket.
    targets = []
    if debugger.returncode is None:
        try:
            targets = descendants(debugger.pid)
        except Exception as error:
            with lock:
                errors.append(f"could not list the debugger's processes: {error!r}")
    try:
        os.killpg(debugger.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass
    for pid in targets:
        try:
            os.kill(pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass


def fail(message):
    with lock:
        errors.append(message)
    try:
        stop_debugger()
    finally:
        for connection in (upstream, downstream):
            if connection is not None:
                try:
                    connection.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass


def pump(source, sink, direction):
    try:
        while True:
            try:
                data = source.recv(65536)
            except OSError as error:
                # Teardown wakes the SDK reader with shutdown(SHUT_RD), which ends the read
                # cleanly (recv returns no data), so every read error is a failure.
                fail(f"relay {direction} failed reading: {error}")
                return
            if not data:
                return
            try:
                sink.sendall(data)
            except OSError as error:
                # Nothing in teardown explains a lost write, so it always fails the run.
                fail(f"relay {direction} failed writing: {error}")
                return
    finally:
        try:
            sink.shutdown(socket.SHUT_WR)
        except OSError:
            pass


def relay():
    global downstream, inbound
    deadline = time.monotonic() + STARTUP_SECONDS
    try:
        while True:
            if debugger_done.is_set():
                return
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                fail(f"executor did not connect within {STARTUP_SECONDS:g} s")
                return
            listener.settimeout(min(0.5, remaining))
            try:
                downstream, _ = listener.accept()
                break
            except socket.timeout:
                continue
    except OSError as error:
        fail(f"relay accept failed: {error}")
        return
    finally:
        if downstream is None:
            try:
                listener.close()
            except OSError:
                pass
    try:
        listener.close()
        downstream.settimeout(None)
        accepted.set()
        worker = threading.Thread(target=pump, daemon=True,
                                  args=(upstream, downstream, 'from the SDK'))
        worker.start()
        inbound = worker
        pump(downstream, upstream, 'from the executor')
    except Exception as error:
        fail(f"relay setup failed: {error!r}")


relaying = threading.Thread(target=relay, daemon=True)
result = 1
try:
    with open(LOG, 'a') as log:
        debugger = subprocess.Popen(
            ['gdb', '--nx', '--quiet', '--batch', '-x', COMMANDS, '--args',
             RUNTIME, '--port', str(listener.getsockname()[1])],
            stdout=log, stderr=log, env=dict(os.environ, DEBUGINFOD_URLS=''),
            start_new_session=True)
        relaying.start()
        # After the executor connects, the run itself is bounded by the CI step timeout.
        result = debugger.wait()
except KeyboardInterrupt:
    result = 130
finally:
    stop_debugger()
    if debugger is not None:
        debugger.wait()
    debugger_done.set()
    if relaying.ident is not None:
        relaying.join(30)
        if relaying.is_alive():
            errors.append("relay did not finish after the debugger exited")
    try:
        upstream.shutdown(socket.SHUT_RD)
    except OSError:
        pass
    if inbound is not None:
        inbound.join(5)
        if inbound.is_alive():
            fail("relay from the SDK did not finish")
    upstream.close()
if not accepted.is_set() and not errors:
    errors.append("executor never connected")
if errors:
    for error in errors:
        print(error, file=sys.stderr)
    if result == 0:
        result = 1
raise SystemExit(result)
'''

def validate_observations(observations, per_sample, samples):
    if len(observations) != per_sample * len(samples):
        raise ValueError("missing or extra executor syscall observations")
    digests = set()
    for seed in samples:
        observed = [row for row in observations if row["startup_pattern"] == seed]
        if len(observed) != per_sample or any(
            row["randomness_calls"] != 1 or row["error"] or row["exit_code"] != 0
            or not row.get("startup_entropy_sha256") for row in observed
        ):
            raise ValueError("guest randomness invariant failed")
        if any(not startup_request(1, 4, row.get("guest_pc"), row.get("init_range"))
               or not row.get("artifact_sha256") for row in observed):
            raise ValueError("randomness request is not in guest initialization")
        actual = {row["startup_entropy_sha256"] for row in observed}
        if len(actual) != 1:
            raise ValueError("startup reply changed within a sample")
        digests.update(actual)
    if len(digests) != len(samples):
        raise ValueError("startup replies did not vary across samples")


def wrapper(directory, runtime, seed, counters):
    observer = directory / "observer.py"
    observer.write_text(f"SEED = {seed!r}\nCOUNTERS = {str(counters)!r}\n"
                        + inspect.getsource(startup_request) + "\n" + DEBUGGER)
    commands = directory / "observer.gdb"
    commands.write_text(
        "set pagination off\nset confirm off\nset debuginfod enabled off\n"
        "set print thread-events off\nset disable-randomization off\n"
        f"python\nexec(open({str(observer)!r}).read())\nend\nrun\npython\nfinish()\nend\n"
    )
    driver = directory / "r0vm-observed"
    driver.write_text(
        "#!/usr/bin/env python3\n"
        f"RUNTIME = {str(runtime)!r}\n"
        f"COMMANDS = {str(commands)!r}\n"
        f"LOG = {str(counters.parent / 'debugger.log')!r}\n"
        + DRIVER
    )
    driver.chmod(0o755)
    return driver


def observed(output, runtime, seed, part, command, raw, stderr=None):
    """Run one corpus command; its observer and evidence are its own until `merge`."""
    evidence = output / "parts" / part
    evidence.mkdir(parents=True)
    with tempfile.TemporaryDirectory(prefix="sparq-guest-determinism-") as tmp, raw.open("w") as stdout:
        driver = wrapper(Path(tmp), runtime, seed, evidence / "randomness.jsonl")
        subprocess.run(command, stdout=stdout, stderr=stderr, check=True,
                       env=dict(os.environ, RISC0_SERVER_PATH=str(driver)))


def merge(output, parts, name):
    """Append each part's evidence to the shared files in corpus order."""
    for source, target in (("randomness.jsonl", name), ("debugger.log", "debugger.log")):
        with (output / target).open("ab") as merged:
            for part in parts:
                path = output / "parts" / part / source
                if path.exists():
                    merged.write(path.read_bytes())


def read_records(path):
    with path.open() as source:
        return [json.loads(line) for line in source]


def exact_repeat(output, binary, runtime, seed):
    raw = output / f"exact-{seed}.jsonl"
    observed(output, runtime, seed, f"exact-{seed}", [str(binary)], raw)
    records = read_records(raw)
    if sorted(row["version"] for row in records) != [1, 2, 5]:
        raise ValueError("incomplete production guest entry coverage")
    return records


def paper_repeat(output, binary, runtime, campaign, seed):
    command = [str(binary), "--set", campaign, "--execute", "--phases"]
    if campaign != "main":
        command += ["--suite", "eddsa", "--mode", "revealed", "--n", "1", "--size", "32"]
    raw = output / f"{campaign}-{seed}.jsonl"
    with raw.with_suffix(".log").open("w") as stderr:
        observed(output, runtime, seed, f"{campaign}-{seed}", command, raw, stderr)
    records = read_records(raw)
    census(records, campaign)
    return sorted((snapshot(record) for record in records), key=lambda r: tuple(r[k] for k in KEY))


def named(task, *name):
    """Say which corpus command or comparison an error belongs to."""
    try:
        return task()
    except Exception as error:
        error.add_note(f"in {'-'.join(map(str, name))}")
        raise


def run(output, binary, runtime, workers):
    """Run every corpus under every startup reply, `workers` independent commands at a time."""
    output.mkdir(parents=True, exist_ok=False)
    exact, canonical = (binary.with_name(name) for name in ("exact_determinism", "canon_differential"))
    try:
        with ThreadPoolExecutor(workers) as pool:
            # One short command first to fail early, then the longest, so that none is
            # left to run alone at the end.
            tasks = {("exact", SAMPLES[0]): pool.submit(exact_repeat, output, exact, runtime, SAMPLES[0])}
            tasks |= {(campaign, seed): pool.submit(paper_repeat, output, binary, runtime, campaign, seed)
                      for campaign in ("main", "sweep") for seed in SAMPLES}
            tasks["canonical",] = pool.submit(canonical_differential, output, canonical, runtime)
            for seed in SAMPLES:
                tasks["determinism", seed] = pool.submit(paper_repeat, output, binary, runtime,
                                                         "determinism", seed)
            for seed in SAMPLES[1:]:
                tasks["exact", seed] = pool.submit(exact_repeat, output, exact, runtime, seed)
            finished, _ = wait(tasks.values(), return_when=FIRST_EXCEPTION)
            pool.shutdown(wait=False, cancel_futures=True)
            for name, task in tasks.items():
                if task in finished:
                    named(task.result, *name)
    finally:
        merge(output, [f"exact-{seed}" for seed in SAMPLES], "exact-randomness.jsonl")
        merge(output, [f"{campaign}-{seed}" for seed in SAMPLES for campaign in CAMPAIGNS],
              "randomness.jsonl")
        merge(output, ["canonical"], "canonical-randomness.jsonl")
        shutil.rmtree(output / "parts", ignore_errors=True)
    first = {name: tasks[name, SAMPLES[0]].result() for name in ("exact", *CAMPAIGNS)}
    for name, expected in first.items():
        for seed in SAMPLES[1:]:
            named(lambda: compare(expected, tasks[name, seed].result()), name, seed)
    validate_observations(read_records(output / "exact-randomness.jsonl"), 3, SAMPLES)
    per_sample = sum(2 if row["admitted"] else 1 for name in CAMPAIGNS for row in first[name])
    validate_observations(read_records(output / "randomness.jsonl"), per_sample, SAMPLES)
    validate_observations(read_records(output / "canonical-randomness.jsonl"), len(canonical_inputs()), (0,))
    (output / "summary.json").write_text(json.dumps({
        "samples": len(SAMPLES), "records": {name: len(first[name]) for name in CAMPAIGNS},
        "randomness_calls_per_execution": 1, "application_randomness_calls": 0,
        "startup_entropy_varied": True, "result": "passed",
        "production_exact_versions": [1, 2],
        "production_authrdf_vector": "ecdsa-rdfc-2019",
        "rejected_cases": "identical aborts; the SDK returns no session counts or journal",
        "canonical_differential": "passed",
    }, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--binary", type=Path, help="already built paper_sweep executable")
    args = parser.parse_args()
    runtime = Path(os.environ["RISC0_SERVER_PATH"]).resolve()
    version = subprocess.check_output([str(runtime), "--version"], text=True).strip()
    if version != "risc0-r0vm 3.0.6":
        raise ValueError("the syscall observer requires the pinned runtime")
    binary = args.binary
    workers = os.cpu_count() or 1
    if binary is None:
        subprocess.run(["cargo", "build", "--locked", "--jobs", str(workers), "--manifest-path", str(MANIFEST),
                        "-p", "sparq-proved-evaluator", "--features", "phase-cycles",
                        "--example", "paper_sweep", "--example", "canon_differential",
                        "--example", "exact_determinism"], check=True)
        metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path", str(MANIFEST)]))
        binary = Path(metadata["target_directory"]) / "debug/examples/paper_sweep"
    # Preserve the caller's writable mount path rather than resolving it to a
    # potentially read-only backing-store alias.
    output = args.output.absolute()
    run(output, binary.resolve(), runtime, workers)
    print("guest execution repeatability passed")


if __name__ == "__main__":
    main()
