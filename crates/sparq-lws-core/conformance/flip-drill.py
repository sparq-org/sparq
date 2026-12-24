#!/usr/bin/env python3
"""LWS flip drill: hand one native data directory from a serving process to a waiting one and back.

  cargo build -p sparq-lws-core
  python3 crates/sparq-lws-core/conformance/flip-drill.py [--bin PATH] [--out DIR]

A seed boot writes fixtures to a fresh data directory and stops. Blue (A) then serves that
directory in LWS open mode under a reader/writer load. Green (B) starts with
SOLID_SERVER_WAIT_FOR_LOCK_SECS and must log that it waits for the index lock. The drill holds
one admitted write and one partly read response open on A, then drains A (POST /admin/drain with
the operator token). It checks that a new write sent to A gets 503 with Retry-After and that
reads still succeed, routes clients to B and lets the held write finish. The held response must
then complete after A's listener has closed. The rollback flip starts A again, waiting, and
drains B with SIGTERM (SOLID_SERVER_DRAIN_ON_SIGTERM=1).

Each flip requires:
- Both processes serve every load worker: reads, updates and creates.
- No failed read. A read is retried only when its connection is refused by a process that is not
  up yet or has closed its listener after compacting, or is reset with no response bytes as that
  listener closes. Such resets are counted separately. Anything else (a truncated response, a
  reset or refusal at another time) fails the drill, as does a read that takes longer than
  --ready-bound plus READ_ALLOWANCE. The longest read is printed.
- Every write is 2xx, or 503 then retry then 2xx, never an unknown outcome.
- The drained process compacts before it closes its listener, and exits 0. The waiting process
  reports /readyz 200 within --ready-bound seconds of that exit.
- Every acknowledged write reads back on the new process with the identical body and ETag, and
  every created resource is listed.

A protocol subset (read, HEAD, create, conditional writes, 304, container listing, delete) runs
against A after the seed boot and against each new process. Process logs land in --out.
test-flip-drill.py checks these assertions against misbehaving fake servers.
"""

import argparse
from collections import Counter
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
import traceback
from typing import NamedTuple

TEXT = "text/plain"
JSON = "application/json"
CONTAINER = '<https://www.w3.org/ns/lws#Container>; rel="type"'
# Retry budget for one write across the handover; far above the readiness bound.
GAP_LIMIT = 60.0
# A read may take --ready-bound plus this: listener close to process exit, and polling.
READ_ALLOWANCE = 2.0
# A read reset at listener close is excused only if the listener is gone within this time.
CLOSE_LAG = 2.0
# Larger than the socket buffers, so an unread response is still being sent.
LARGE_BODY = 12 * 1024 * 1024
# What each load worker must get done on a process that serves alone.
READER_FLOOR = {"GET": 5}
WRITER_FLOOR = {"PUT": 3, "POST": 1}


class DrillError(Exception):
    pass


def check(condition, message):
    if not condition:
        raise DrillError(message)


class Refused(Exception):
    """The connection failed before any request byte was sent: always safe to retry."""


class Lost(Exception):
    """The request was sent but no complete response arrived: a write's outcome is unknown."""

    def __init__(self, error, reset=False):
        super().__init__(repr(error))
        self.reset = reset  # The connection was reset before any response arrived.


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
        except (OSError, http.client.HTTPException) as error:
            raise Lost(error, isinstance(error, (ConnectionResetError, BrokenPipeError))) from error
        try:
            return Response(response.status, response.getheaders(), response.read())
        except (OSError, http.client.HTTPException) as error:
            raise Lost(error) from error
    finally:
        conn.close()


def path_of(uri):
    """Request target of an absolute resource URI (the base URL's authority is not dialled)."""
    return "/" + uri.split("://", 1)[1].split("/", 1)[1] if "://" in uri else uri


def poll(condition, limit, message, interval=0.02):
    """Wait until `condition()` holds; `message` may be a callable describing the failure."""
    deadline = time.monotonic() + limit
    while not condition():
        check(time.monotonic() < deadline, message() if callable(message) else message)
        time.sleep(interval)


def refuses(port):
    """Whether nothing listens on `port`."""
    try:
        socket.create_connection(("127.0.0.1", port), timeout=2).close()
    except ConnectionRefusedError:
        return True
    except OSError:
        pass
    return False


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Server:
    """One sparq-lws-core process. The drill keeps its exact PID and never signals by name."""

    def __init__(self, name, args, data, port, base, token, wait_lock=False, sigterm_drain=False):
        self.name = name
        self.port = port
        self.index = Path(data) / "index"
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
            "SOLID_SERVER_MAX_BODY_BYTES": str(LARGE_BODY),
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

    def compaction(self):
        """A predicate that turns true once the index has been compacted: compaction swaps a new
        index directory into place."""
        before = self.index.stat().st_ino
        done = threading.Event()

        def compacted():
            try:
                if self.index.stat().st_ino != before:
                    done.set()
            except FileNotFoundError:  # Between the two renames of the swap.
                pass
            return done.is_set()
        return compacted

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


class Route(NamedTuple):
    active: int
    standby: int | None = None  # Reads fall back to it.
    starting: int | None = None  # Has not listened yet.
    closing: int | None = None  # May close its listener once `compacted()`.
    compacted: object = None


class Router:
    """The client side of a front proxy: writes go to the active process; reads fall back to
    the other one and are retried across the listener gap."""

    def __init__(self, active):
        self.lock = threading.Lock()
        self.route = Route(active)

    def current(self):
        with self.lock:
            return self.route

    def set(self, route):
        with self.lock:
            self.route = route

    def switch(self, green, blue):
        """Send new work to `green`, which is still waiting; `blue` keeps serving reads."""
        self.set(Route(green, standby=blue, starting=green))

    def release(self, compacted):
        """Nothing holds the old process open any more: it may compact and close."""
        route = self.current()
        self.set(route._replace(closing=route.standby, compacted=compacted))

    def settle(self):
        """The new process serves alone. The old one stays excused for requests in progress."""
        self.set(self.current()._replace(standby=None, starting=None))

    # An attempt made under `seen` is judged after it failed, when the route may have changed.
    def closed(self, seen, port):
        return any(r.closing == port and r.compacted() for r in (seen, self.current()))

    def may_refuse(self, seen, port):
        return port in (seen.starting, self.current().starting) or self.closed(seen, port)


class Stats:
    def __init__(self, read_limit):
        self.lock = threading.Lock()
        self.read_limit = read_limit
        self.failures = []
        self.longest_read = 0.0
        # Reads that no process answered at first; reads reset as the old listener closed.
        self.gapped = self.resets = 0
        self.served = Counter()  # (port, kind, thread name) -> answered requests

    def fail(self, message):
        with self.lock:
            self.failures.append(message)

    def count(self, port, kind):
        with self.lock:
            self.served[port, kind, threading.current_thread().name] += 1

    def read_done(self, port, elapsed, gapped, resets):
        self.count(port, "GET")
        with self.lock:
            self.longest_read = max(self.longest_read, elapsed)
            self.gapped += gapped
            self.resets += resets

    def total(self, port, *kinds):
        with self.lock:
            return sum(n for (p, kind, _), n in self.served.items() if p == port and kind in kinds)


def read(router, stats, path, headers=None):
    """GET from the active process or the standby. Returns None once a failure is recorded."""
    started = time.monotonic()
    passes = resets = 0
    while (elapsed := time.monotonic() - started) <= stats.read_limit:
        route = router.current()
        for port in (route.active, route.standby):
            if port is None:
                continue
            try:
                r = request(port, "GET", path, headers=headers, timeout=stats.read_limit)
            except Refused as error:
                if router.may_refuse(route, port):
                    continue
                stats.fail(f"GET {path}: refused by a process that should be serving ({error})")
                return None
            except Lost as error:
                # A connection still waiting to be served when the old process closes its listener
                # is reset. Nothing else may drop a read.
                if error.reset and router.closed(route, port):
                    try:
                        poll(lambda: refuses(port), CLOSE_LAG, "still listening")
                        resets += 1
                        continue
                    except DrillError:
                        pass
                stats.fail(f"GET {path}: response lost ({error})")
                return None
            elapsed = time.monotonic() - started
            if elapsed > stats.read_limit:
                break
            stats.read_done(port, elapsed, int(passes > 0), resets)
            return r
        passes += 1
        time.sleep(0.02)
    stats.fail(f"GET {path}: not answered within {stats.read_limit}s ({elapsed:.2f}s)")
    return None


def drain_refusal(r):
    """Whether `r` is the retryable answer of a draining process to a mutation."""
    return (r.status == 503 and r.header("retry-after") == "2"
            and r.header("content-type") == "application/problem+json")


def write(router, stats, method, path, body, headers):
    """Send a mutation honouring 503 + Retry-After. Returns the final 2xx response or None."""
    deadline = time.monotonic() + GAP_LIMIT
    saw_503 = False
    while time.monotonic() < deadline:
        route = router.current()
        port = route.active
        try:
            r = request(port, method, path, body=body, headers=headers)
        except Refused as error:
            if router.may_refuse(route, port):
                time.sleep(0.02)
                continue
            stats.fail(f"{method} {path}: refused by a process that should be serving ({error})")
            return None
        except Lost as error:  # sticky-failure-allow: records the failure itself
            stats.fail(f"{method} {path}: outcome unknown ({error})")
            return None
        if r.status == 503:
            if not drain_refusal(r):
                stats.fail(f"{method} {path}: 503 without Retry-After 2 and problem+json")
                return None
            saw_503 = True
            stats.count(port, "503")
            time.sleep(int(r.header("retry-after")))
            continue
        if not 200 <= r.status < 300:
            stats.fail(f"{method} {path}: {r.status}{' after 503' if saw_503 else ''}")
            return None
        stats.count(port, method)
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
    body = b"large body block" * (LARGE_BODY // 16)
    path, r = create(port, "/", "large", body, TEXT)
    expected.ack(path, r, body, "/")
    return path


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

    def __init__(self, router, expected, writers, per_writer, read_limit):
        self.router, self.expected = router, expected
        self.stats = Stats(read_limit)
        self.stop = threading.Event()
        fixtures = {p: v for p, v in expected.resources.items() if p.startswith("/fixtures/")}
        self.fixtures = sorted(fixtures.items())
        self.readers = [self.worker(f"reader {i}", self.reader, i) for i in range(2)]
        self.writers = [self.worker(f"writer {w}", self.writer, w, per_writer)
                        for w in range(writers)]
        self.threads = self.readers + self.writers

    def worker(self, name, body, *args):
        def run():
            try:
                body(*args)
            except Exception as error:  # A crashed worker is a failed drill, not a silent one.
                self.stats.fail(f"load worker crashed: {error!r}")
        return threading.Thread(target=run, name=name, daemon=True)

    def start(self):
        for t in self.threads:
            t.start()

    def finish(self):
        self.stop.set()
        for t in self.threads:
            t.join()
        return self.stats

    def wait_served(self, port, floors, label, limit=60):
        """Wait until each worker has had `floors[group]` more requests answered by `port`."""
        def counts():
            with self.stats.lock:
                return Counter(self.stats.served)
        start = counts()

        def missing():
            now = counts()
            keys = [((port, kind, t.name), n) for threads, floor in floors
                    for t in threads for kind, n in floor.items()]
            return [f"{key[2]} {key[1]}" for key, n in keys if now[key] - start[key] < n]
        poll(lambda: self.stats.failures or not missing(), limit,
             lambda: f"{label}: no steady load; too few requests by {missing()}")
        check(not self.stats.failures, f"{label}: the load failed")

    def reader(self, i):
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

    def writer(self, w, per_writer):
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


def held_write(port, path, etag, body):
    """Open a conditional PUT on `port` and hold it with half its body sent. The server asks for
    the body only once its drain gate has admitted the request."""
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    conn.putrequest("PUT", path)
    for key, value in (("Content-Type", TEXT), ("If-Match", etag), ("Expect", "100-continue"),
                       ("Content-Length", str(len(body)))):
        conn.putheader(key, value)
    conn.endheaders()
    interim = b""
    while not interim.endswith(b"\r\n\r\n") and (byte := conn.sock.recv(1)):
        interim += byte
    if not interim.startswith(b"HTTP/1.1 100 "):
        conn.close()
        raise DrillError(f"the held write was not admitted: {interim!r}")
    conn.send(body[: len(body) // 2])
    return conn


def held_read(port, path):
    """Start reading a response that does not fit in the socket buffers and leave the rest."""
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    conn.sock = socket.socket()
    conn.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
    conn.sock.settimeout(60)
    conn.sock.connect(("127.0.0.1", port))
    conn.request("GET", path)
    response = conn.getresponse()
    check(response.status == 200, f"held read answered {response.status}")
    return conn, response


def flip(blue, green, trigger, router, expected, large, args):
    label = f"{blue.name}->{green.name}"
    print(f"flip {label} (drain via {trigger})", flush=True)
    green.wait_for_lock_wait()
    load = Load(router, expected, args.writers, args.per_writer,
                args.ready_bound + READ_ALLOWANCE)
    load.start()
    try:
        hand_over(blue, green, trigger, router, expected, large, load, args)
    except Exception as error:
        load.finish()
        raise DrillError("; ".join([f"{label}: {error or repr(error)}",
                                    *load.stats.failures[:10]])) from error
    finally:
        load.stop.set()
    stats = load.finish()
    print(f"  reads {stats.total(blue.port, 'GET')} on {blue.name}, "
          f"{stats.total(green.port, 'GET')} on {green.name}; {stats.gapped} waited across the "
          f"gap, {stats.resets} reset at listener close; longest read {stats.longest_read:.2f}s "
          f"(limit {stats.read_limit:g}s)")
    print(f"  load writes acknowledged {stats.total(blue.port, 'PUT', 'POST')} by {blue.name}, "
          f"{stats.total(green.port, 'PUT', 'POST')} by {green.name}; "
          f"{stats.total(blue.port, '503')} drain 503s", flush=True)
    check(not stats.failures, f"{label}: " + "; ".join(stats.failures[:10]))
    count = expected.verify(green.port, label)
    print(f"  {count} acknowledged resources identical on {green.name}", flush=True)
    subset(green.port, green.name)


def hand_over(blue, green, trigger, router, expected, large, load, args):
    stats = load.stats
    floors = [(load.readers, READER_FLOOR), (load.writers, WRITER_FLOOR)]
    time.sleep(args.settle)
    load.wait_served(blue.port, floors, blue.name)
    # Admitted requests in flight across the drain: the process must let them finish.
    body = f"held across {blue.name}->{green.name}".encode()
    held_path, r = create(blue.port, "/", f"held-{green.name}", b"before", TEXT)
    held = held_write(blue.port, held_path, r.header("etag"), body)
    slow, slow_response = held_read(blue.port, large)
    blue.drain(trigger)
    poll(lambda: not blue.ready(), 30, f"{blue.name} still ready after drain")
    check(blue.alive(), f"{blue.name} exited while a request was still in flight")
    # Draining: reads continue; a new mutation gets 503 and is retried on green.
    load.wait_served(blue.port, floors[:1], f"{blue.name} while draining")
    probe_body = f"probe {blue.name}->{green.name}".encode()
    probe_headers = {"Slug": f"probe-{green.name}", "Content-Type": TEXT}
    r = request(blue.port, "POST", "/load/", body=probe_body, headers=probe_headers)
    check(drain_refusal(r), f"new write on {blue.name} during drain answered {r.status}, "
                            "not 503 with Retry-After 2 and problem+json")
    retry_at = time.monotonic() + int(r.header("retry-after"))
    load.wait_served(blue.port, [(load.writers, {"503": 1})], f"{blue.name} while draining")

    router.switch(green.port, blue.port)
    compacted = blue.compaction()
    router.release(compacted)
    held.send(body[len(body) // 2:])
    response = held.getresponse()
    response.read()
    held.close()
    check(200 <= response.status < 300,
          f"write in flight across the drain answered {response.status}")
    expected.ack(held_path, Response(response.status, response.getheaders(), b""), body, "/")

    poll(lambda: refuses(blue.port), 60, f"{blue.name} never closed its listener", 0.005)
    check(compacted(), f"{blue.name} closed its listener before compacting")
    check(blue.alive(), f"{blue.name} exited with a response still in flight")
    slow.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1 << 20)
    check(slow_response.read() == expected.resources[large][1],
          "the response in flight across the listener close changed")
    slow.close()

    exited = blue.wait_exit()
    ready = green.wait_ready()
    check(ready - exited <= args.ready_bound,
          f"{green.name} not ready within {args.ready_bound}s of {blue.name} exiting")
    router.settle()
    time.sleep(max(0, retry_at - time.monotonic()))
    r = write(router, stats, "POST", "/load/", probe_body, probe_headers)
    check(r is not None and r.status == 201, "the write refused by the drain was not acknowledged")
    expected.ack(path_of(r.header("location")), r, probe_body, "/load/")
    time.sleep(args.settle)
    load.wait_served(green.port, floors, green.name)


def main():
    # Run the cleanup below on SIGTERM too: the servers are in their own sessions.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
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
                        help="least seconds of load before each drain and after each handover")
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
        large = seed(port_a, expected, args.writers, args.per_writer)
        seeder.drain("sigterm")  # Ordinary shutdown: compact, then exit.
        seeder.wait_exit()

        blue = boot("A", port_a)
        blue.wait_ready()
        expected.verify(port_a, "seeded A")
        subset(port_a, "A")
        router = Router(port_a)

        green = boot("B", port_b, wait_lock=True, sigterm_drain=True)
        flip(blue, green, "http", router, expected, large, args)

        back = boot("A2", port_a, wait_lock=True)
        flip(green, back, "sigterm", router, expected, large, args)

        back.drain("http")
        back.wait_exit()
        print("flip drill passed: A -> B -> A", flush=True)
    except Exception as error:
        if not isinstance(error, DrillError):
            traceback.print_exc()
        print(f"FLIP DRILL FAILED: {error or repr(error)}", file=sys.stderr, flush=True)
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
