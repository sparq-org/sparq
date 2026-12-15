#!/usr/bin/env python3
"""LWS flip drill: hand one native data directory from a serving process to a waiting one and back.

  cargo build -p sparq-lws-core
  python3 crates/sparq-lws-core/conformance/flip-drill.py [--bin PATH] [--out DIR]

A seed boot writes fixtures to a fresh data directory and stops. Blue (A) then serves that
directory in LWS open mode under a reader/writer load. Green (B) starts with
SOLID_SERVER_WAIT_FOR_LOCK_SECS and must log that it waits for the index lock. While one
admitted write is held open on A, the drill drains A (POST /admin/drain with the operator token),
checks that a new write gets 503 with Retry-After and that reads still succeed, routes clients to
B and lets the held write finish. Clients retry refused connections across the listener gap.
The rollback flip starts A again, waiting, and drains B with SIGTERM
(SOLID_SERVER_DRAIN_ON_SIGTERM=1).

Each flip requires: no failed read; every write 2xx, or 503 then retry then 2xx, never an
unknown outcome; the drained process exits 0; the waiting process reports /readyz 200 within
--ready-bound seconds of that exit; every acknowledged write reads back on the new process
with the identical body and ETag, and every created resource is listed. A protocol subset
(read, HEAD, create, conditional writes, 304, container listing, delete) runs against A after
the seed boot and against each new process. Process logs land in --out.
"""

import argparse
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time

TEXT = "text/plain"
JSON = "application/json"
CONTAINER = '<https://www.w3.org/ns/lws#Container>; rel="type"'
# Retry budget for one request across the listener gap; far above the readiness bound.
GAP_LIMIT = 60.0


class DrillError(Exception):
    pass


def check(condition, message):
    if not condition:
        raise DrillError(message)


class Refused(Exception):
    """The connection failed before any request byte was sent: always safe to retry."""


class Lost(Exception):
    """The request was sent but no response arrived: the outcome is unknown."""


class Response:
    def __init__(self, status, headers, body):
        self.status = status
        self.headers = headers
        self.body = body

    def header(self, name):
        for key, value in self.headers:
            if key.lower() == name:
                return value
        return None

    def links(self, rel):
        out = []
        for key, value in self.headers:
            if key.lower() == "link":
                for m in re.finditer(r'<([^>]*)>\s*;\s*rel="([^"]*)"', value):
                    if m.group(2) == rel:
                        out.append(m.group(1))
        return out


def request(port, method, path, body=None, headers=None, timeout=30):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        try:
            conn.connect()
        except OSError as error:
            raise Refused(error) from error
        try:
            conn.request(method, path, body=body, headers=headers or {})
            response = conn.getresponse()
            return Response(response.status, response.getheaders(), response.read())
        except (OSError, http.client.HTTPException) as error:
            raise Lost(error) from error
    finally:
        conn.close()


def path_of(uri):
    """Request target of an absolute resource URI (the base URL's authority is not dialled)."""
    return "/" + uri.split("://", 1)[1].split("/", 1)[1] if "://" in uri else uri


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Server:
    """One sparq-lws-core process. The drill keeps its exact PID and never signals by name."""

    def __init__(self, name, args, data, port, base, token, wait_lock=False, sigterm_drain=False):
        self.name = name
        self.port = port
        self.log_path = Path(args.out) / f"{name}.log"
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(("SOLID_SERVER_", "PSS_"))}
        env.update({
            "SOLID_SERVER_PROTOCOL": "lws",
            "SOLID_SERVER_LWS_OPEN": "1",
            "SOLID_SERVER_LWS_PAGE_SIZE": "8",
            "SOLID_SERVER_DATA_DIR": str(data),
            "SOLID_SERVER_BIND": f"127.0.0.1:{port}",
            "SOLID_SERVER_BASE_URL": base,
            "SOLID_SERVER_DRAIN_TOKEN": token,
        })
        if wait_lock:
            env["SOLID_SERVER_WAIT_FOR_LOCK_SECS"] = str(int(GAP_LIMIT * 2))
        if sigterm_drain:
            env["SOLID_SERVER_DRAIN_ON_SIGTERM"] = "1"
        self.log = open(self.log_path, "wb")
        self.proc = subprocess.Popen([args.bin], env=env, stdin=subprocess.DEVNULL,
                                     stdout=self.log, stderr=subprocess.STDOUT,
                                     start_new_session=True)
        self.token = token

    def alive(self):
        return self.proc.poll() is None

    def log_text(self):
        return self.log_path.read_text(errors="replace")

    def ready(self):
        try:
            return request(self.port, "GET", "/readyz", timeout=2).status == 200
        except (Refused, Lost):
            return False

    def wait_ready(self, limit=120):
        deadline = time.monotonic() + limit
        while time.monotonic() < deadline:
            check(self.alive(), f"{self.name} exited during startup; see {self.log_path}")
            if self.ready():
                return time.monotonic()
            time.sleep(0.02)
        raise DrillError(f"{self.name} did not become ready; see {self.log_path}")

    def wait_for_lock_wait(self, limit=60):
        deadline = time.monotonic() + limit
        while time.monotonic() < deadline:
            check(self.alive(), f"{self.name} exited while waiting; see {self.log_path}")
            if "waiting for index lock" in self.log_text():
                check(not self.ready(), f"{self.name} serves without the lock")
                return
            time.sleep(0.05)
        raise DrillError(f"{self.name} never reported waiting for the index lock")

    def drain(self, trigger):
        if trigger == "http":
            for bad in ({}, {"Authorization": "Bearer " + "x" * 40}):
                r = request(self.port, "POST", "/admin/drain", headers=bad)
                check(r.status == 401, f"unauthorised drain answered {r.status}")
            r = request(self.port, "POST", "/admin/drain",
                        headers={"Authorization": "Bearer " + self.token})
            check(r.status == 202, f"drain answered {r.status}")
        else:
            self.proc.send_signal(signal.SIGTERM)

    def wait_exit(self, limit=120):
        try:
            status = self.proc.wait(timeout=limit)
        except subprocess.TimeoutExpired as error:
            raise DrillError(f"{self.name} did not exit; see {self.log_path}") from error
        check(status == 0, f"{self.name} exited {status}; see {self.log_path}")
        return time.monotonic()

    def stop(self):
        if self.alive():
            self.proc.kill()
            self.proc.wait()
        self.log.close()


class Router:
    """The client side of a front proxy: writes go to the active process; reads fall back to
    the other one and are retried across the listener gap."""

    def __init__(self, active):
        self.lock = threading.Lock()
        self.ports = (active, None)

    def route(self, active, standby):
        with self.lock:
            self.ports = (active, standby)

    def current(self):
        with self.lock:
            return self.ports


class Stats:
    def __init__(self):
        self.lock = threading.Lock()
        self.failures = []
        self.reads = self.writes = self.retried_503 = self.buffered = 0
        self.first_503 = threading.Event()

    def fail(self, message):
        with self.lock:
            self.failures.append(message)

    def add(self, **counts):
        with self.lock:
            for key, n in counts.items():
                setattr(self, key, getattr(self, key) + n)


def read(router, stats, path, headers=None):
    deadline = time.monotonic() + GAP_LIMIT
    buffered = False
    while time.monotonic() < deadline:
        for port in router.current():
            if port is None:
                continue
            try:
                r = request(port, "GET", path, headers=headers)
            except (Refused, Lost):
                buffered = True
                continue
            stats.add(reads=1, buffered=int(buffered))
            return r
        time.sleep(0.02)
    stats.fail(f"GET {path}: no process answered within the gap limit")
    return None


def write(router, stats, method, path, body, headers):
    """Send a mutation honouring 503 + Retry-After. Returns the final 2xx response or None."""
    deadline = time.monotonic() + GAP_LIMIT
    saw_503 = False
    while time.monotonic() < deadline:
        port = router.current()[0]
        try:
            r = request(port, method, path, body=body, headers=headers)
        except Refused:
            time.sleep(0.02)
            continue
        except Lost as error:  # sticky-failure-allow: records the failure itself
            stats.fail(f"{method} {path}: outcome unknown ({error})")
            return None
        if r.status == 503:
            retry_after = r.header("retry-after")
            if retry_after != "2" or r.header("content-type") != "application/problem+json":
                stats.fail(f"{method} {path}: 503 without Retry-After 2 and problem+json")
                return None
            saw_503 = True
            stats.add(retried_503=1)
            stats.first_503.set()
            time.sleep(int(retry_after))
            continue
        if not 200 <= r.status < 300:
            stats.fail(f"{method} {path}: {r.status}{' after 503' if saw_503 else ''}")
            return None
        stats.add(writes=1)
        return r
    stats.fail(f"{method} {path}: not acknowledged within the gap limit")
    return None


class Expected:
    """Every acknowledged write: path -> (ETag, body), plus the members each container must list."""

    def __init__(self):
        self.lock = threading.Lock()
        self.resources = {}
        self.members = {}

    def ack(self, path, response, body, container=None):
        etag = response.header("etag")
        check(etag, f"acknowledged write to {path} has no ETag")
        with self.lock:
            self.resources[path] = (etag, body)
            if container:
                self.members.setdefault(container, set()).add(path)

    def etag(self, path):
        with self.lock:
            return self.resources[path][0]

    def verify(self, port, label):
        with self.lock:
            resources = dict(self.resources)
            members = {k: set(v) for k, v in self.members.items()}
        for path, (etag, body) in sorted(resources.items()):
            r = request(port, "GET", path)
            check(r.status == 200, f"{label}: GET {path} answered {r.status}")
            check(r.body == body, f"{label}: {path} body differs from the acknowledged write")
            check(r.header("etag") == etag,
                  f"{label}: {path} ETag {r.header('etag')} differs from acknowledged {etag}")
        for container, paths in members.items():
            listed = list_members(port, container)
            missing = paths - listed
            check(not missing, f"{label}: {container} does not list {sorted(missing)[:5]}")
        return len(resources)


def list_members(port, container):
    """Container member paths, following rel="next" pages."""
    members, page, seen = set(), container, set()
    while page and page not in seen:
        seen.add(page)
        r = request(port, "GET", page, headers={"Accept": "application/lws+json"})
        check(r.status == 200, f"listing {page} answered {r.status}")
        doc = json.loads(r.body)
        members.update(path_of(item["id"]) for item in doc.get("items", []))
        nxt = r.links("next")
        page = path_of(nxt[0]) if nxt else None
    return members


def create(port, container, slug, body, ctype):
    r = request(port, "POST", container, body=body,
                headers={"Slug": slug, "Content-Type": ctype})
    check(r.status == 201, f"create {container}{slug} answered {r.status}")
    return path_of(r.header("location")), r


def seed(port, expected, writers, per_writer):
    for container in ("/fixtures/", "/load/"):
        r = request(port, "POST", "/", headers={"Slug": container.strip("/"), "Link": CONTAINER})
        check(r.status == 201, f"create {container} answered {r.status}")
    for i in range(12):
        body, ctype = ((json.dumps({"n": i}).encode(), JSON) if i % 3 == 0
                       else (f"fixture {i}\n".encode() * (i + 1), TEXT))
        path, r = create(port, "/fixtures/", f"f{i}", body, ctype)
        expected.ack(path, r, body, "/fixtures/")
    for w in range(writers):
        r = request(port, "POST", "/load/", headers={"Slug": f"w{w}", "Link": CONTAINER})
        check(r.status == 201, f"create /load/w{w}/ answered {r.status}")
        for k in range(per_writer):
            body = f"w{w} r{k} seed".encode()
            path, r = create(port, f"/load/w{w}/", f"r{k}", body, TEXT)
            expected.ack(path, r, body, f"/load/w{w}/")


def subset(port, label):
    """The protocol subset: read, HEAD, create, conditional writes, 304, listing, delete."""
    c = f"/subset-{label}/"
    r = request(port, "POST", "/", headers={"Slug": c.strip("/"), "Link": CONTAINER})
    check(r.status == 201, f"{label}: create container answered {r.status}")
    path, r = create(port, c, "item", b"one", TEXT)
    v1 = r.header("etag")
    r = request(port, "GET", path)
    check((r.status, r.body, r.header("etag")) == (200, b"one", v1), f"{label}: GET after create")
    check((r.header("content-type") or "").startswith(TEXT), f"{label}: content type not kept")
    r = request(port, "HEAD", path)
    check((r.status, r.body, r.header("etag")) == (200, b"", v1), f"{label}: HEAD")
    r = request(port, "GET", path, headers={"If-None-Match": v1})
    check(r.status == 304, f"{label}: If-None-Match current answered {r.status}")
    r = request(port, "PUT", path, body=b"two",
                headers={"Content-Type": TEXT, "If-Match": '"stale"'})
    check(r.status == 412, f"{label}: stale If-Match answered {r.status}")
    r = request(port, "PUT", path, body=b"two",
                headers={"Content-Type": TEXT, "If-None-Match": "*"})
    check(r.status == 412, f"{label}: If-None-Match * on existing answered {r.status}")
    r = request(port, "PUT", path, body=b"two", headers={"Content-Type": TEXT, "If-Match": v1})
    v2 = r.header("etag")
    check(200 <= r.status < 300 and v2 and v2 != v1,
          f"{label}: conditional PUT answered {r.status}")
    r = request(port, "GET", path)
    check((r.status, r.body, r.header("etag")) == (200, b"two", v2), f"{label}: GET after PUT")
    r = request(port, "PUT", path, body=b"three",
                headers={"Content-Type": TEXT, "If-Match": v1})
    check(r.status == 412, f"{label}: lost update not refused ({r.status})")
    check(list_members(port, c) == {path}, f"{label}: listing after create")
    r = request(port, "DELETE", path, headers={"If-Match": v1})
    check(r.status == 412, f"{label}: stale conditional DELETE answered {r.status}")
    r = request(port, "DELETE", path, headers={"If-Match": v2})
    check(200 <= r.status < 300, f"{label}: conditional DELETE answered {r.status}")
    check(request(port, "GET", path).status == 404, f"{label}: deleted resource still readable")
    check(list_members(port, c) == set(), f"{label}: listing after delete")


class Load:
    """Readers over the immutable fixtures and writers over their own resources."""

    def __init__(self, router, expected, writers, per_writer):
        self.router, self.expected = router, expected
        self.stats = Stats()
        self.stop = threading.Event()
        fixtures = {p: v for p, v in expected.resources.items() if p.startswith("/fixtures/")}
        self.fixtures = sorted(fixtures.items())
        self.threads = [threading.Thread(target=self.reader, args=(i,)) for i in range(2)]
        self.threads += [threading.Thread(target=self.writer, args=(w, per_writer))
                         for w in range(writers)]

    def start(self):
        for t in self.threads:
            t.start()

    def finish(self):
        self.stop.set()
        for t in self.threads:
            t.join()
        return self.stats

    def guard(self, body):
        try:
            body()
        except Exception as error:  # A crashed worker is a failed drill, not a silent one.
            self.stats.fail(f"load worker crashed: {error!r}")

    def reader(self, i):
        def run():
            n = i
            while not self.stop.is_set():
                if n % 7 == 0:
                    r = read(self.router, self.stats, "/fixtures/",
                             {"Accept": "application/lws+json"})
                    if r and r.status != 200:
                        self.stats.fail(f"listing /fixtures/ answered {r.status}")
                else:
                    path, (etag, body) = self.fixtures[n % len(self.fixtures)]
                    r = read(self.router, self.stats, path)
                    if r and (r.status, r.body, r.header("etag")) != (200, body, etag):
                        self.stats.fail(f"GET {path} answered {r.status} or changed")
                n += 1
                time.sleep(0.005)
        self.guard(run)

    def writer(self, w, per_writer):
        def run():
            n = 0
            container = f"/load/w{w}/"
            while not self.stop.is_set():
                if n % 4 == 3:
                    body = f"w{w} created {n}".encode()
                    r = write(self.router, self.stats, "POST", container, body,
                              {"Slug": f"c{n}-{secrets.token_hex(3)}", "Content-Type": TEXT})
                    if r:
                        if r.status != 201:
                            self.stats.fail(f"POST {container} answered {r.status}")
                        else:
                            self.expected.ack(path_of(r.header("location")), r, body, container)
                else:
                    path = f"{container}r{n % per_writer}"
                    body = f"w{w} write {n}".encode()
                    r = write(self.router, self.stats, "PUT", path, body,
                              {"Content-Type": TEXT, "If-Match": self.expected.etag(path)})
                    if r:
                        self.expected.ack(path, r, body)
                n += 1
                time.sleep(0.01)
        self.guard(run)


def held_write(port, path, etag, body):
    """Admit a conditional PUT on `port` and hold it open with half its body sent."""
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    conn.putrequest("PUT", path)
    for key, value in (("Content-Type", TEXT), ("If-Match", etag),
                       ("Content-Length", str(len(body)))):
        conn.putheader(key, value)
    conn.endheaders()
    conn.send(body[: len(body) // 2])
    return conn




def flip(blue, green, trigger, router, expected, args):
    label = f"{blue.name}->{green.name}"
    print(f"flip {label} (drain via {trigger})", flush=True)
    green.wait_for_lock_wait()
    load = Load(router, expected, args.writers, args.per_writer)
    load.start()
    probe = {}
    try:
        time.sleep(args.settle)
        # An admitted write in flight across the drain: the barrier must let it finish.
        body = f"held across {label}".encode()
        held_path, r = create(blue.port, "/", f"held-{green.name}", b"before", TEXT)
        held = held_write(blue.port, held_path, r.header("etag"), body)
        time.sleep(1)  # Let the server read the headers and admit the request.
        blue.drain(trigger)
        deadline = time.monotonic() + 30
        while blue.ready():
            check(time.monotonic() < deadline, f"{blue.name} still ready after drain")
            time.sleep(0.02)
        check(blue.alive(), f"{blue.name} exited while a request was still in flight")
        # Draining: reads continue; a new mutation gets 503 and is retried on green.
        r = request(blue.port, "GET", load.fixtures[0][0])
        check(r.status == 200, f"read on {blue.name} during drain answered {r.status}")
        probe_body = f"probe {label}".encode()

        def probe_write():
            probe["response"] = write(router, load.stats, "POST", "/load/", probe_body,
                                      {"Slug": f"probe-{green.name}", "Content-Type": TEXT})

        prober = threading.Thread(target=probe_write)
        prober.start()
        check(load.stats.first_503.wait(10), f"no write saw 503 while {blue.name} drained")
        router.route(green.port, blue.port)
        held.send(body[len(body) // 2:])
        response = held.getresponse()
        response.read()
        held.close()
        check(200 <= response.status < 300,
              f"write in flight across the drain answered {response.status}")
        expected.ack(held_path, Response(response.status, response.getheaders(), b""), body, "/")
        exited = blue.wait_exit()
        ready = green.wait_ready()
        check(ready - exited <= args.ready_bound,
              f"{green.name} not ready within {args.ready_bound}s of {blue.name} exiting")
        prober.join()
        time.sleep(args.settle)
    finally:
        stats = load.finish()
    print(f"  reads {stats.reads} ({stats.buffered} retried across the gap), writes "
          f"{stats.writes}, 503 retries {stats.retried_503}", flush=True)
    check(not stats.failures, f"{label}: " + "; ".join(stats.failures[:10]))
    r = probe.get("response")
    check(r is not None and r.status == 201, f"{label}: probe write not acknowledged")
    expected.ack(path_of(r.header("location")), r, probe_body, "/load/")
    count = expected.verify(green.port, label)
    print(f"  {count} acknowledged resources identical on {green.name}", flush=True)
    subset(green.port, green.name)


def main():
    here = Path(__file__).resolve().parent
    root = here.parents[2]
    target = Path(os.environ.get("CARGO_TARGET_DIR", root / "target"))
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--bin", default=str(target / "debug" / "sparq-lws-core"))
    parser.add_argument("--out", default=str(root / "target" / "lws-flip-drill"))
    parser.add_argument("--ready-bound", type=float, default=5.0,
                        help="seconds from the drained process exiting to green /readyz 200")
    parser.add_argument("--writers", type=int, default=2)
    parser.add_argument("--per-writer", type=int, default=4)
    parser.add_argument("--settle", type=float, default=1.0,
                        help="seconds of load before each drain and after each handover")
    args = parser.parse_args()
    check(os.access(args.bin, os.X_OK), f"no server binary at {args.bin}")
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("*.log"):
        old.unlink()
    data = Path(tempfile.mkdtemp(prefix="sparq-flip-drill."))
    token = secrets.token_hex(24)
    port_a, port_b = free_port(), free_port()
    # One public base URL for every process; each listens on its own loopback port.
    base = f"http://localhost:{port_a}"
    servers = []

    def boot(name, port, **kw):
        server = Server(name, args, data, port, base, token, **kw)
        servers.append(server)
        return server

    try:
        expected = Expected()
        seeder = boot("seed", port_a)
        seeder.wait_ready()
        seed(port_a, expected, args.writers, args.per_writer)
        seeder.drain("sigterm")  # Ordinary shutdown: compact, then exit.
        seeder.wait_exit()

        blue = boot("A", port_a)
        blue.wait_ready()
        expected.verify(port_a, "seeded A")
        subset(port_a, "A")
        router = Router(port_a)

        green = boot("B", port_b, wait_lock=True, sigterm_drain=True)
        flip(blue, green, "http", router, expected, args)

        back = boot("A2", port_a, wait_lock=True)
        flip(green, back, "sigterm", router, expected, args)

        back.drain("http")
        back.wait_exit()
        print("flip drill passed: A -> B -> A", flush=True)
    except DrillError as error:
        print(f"FLIP DRILL FAILED: {error}", file=sys.stderr, flush=True)
        for server in servers:
            print(f"--- tail of {server.log_path}", file=sys.stderr)
            print("\n".join(server.log_text().splitlines()[-15:]), file=sys.stderr)
        return 1
    finally:
        for server in servers:
            server.stop()
        shutil.rmtree(data, ignore_errors=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
