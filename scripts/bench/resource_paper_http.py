"""Single-request HTTP timing and untimed SPARQL result validation (Linux)."""

import hashlib
import http.client
import io
import json
import os
import re
import select
import signal
import subprocess
import tempfile
import time
import urllib.parse

SMALL = 16 * 1024 * 1024
CHUNK = 512 * 1024
XSD_STRING = "http://www.w3.org/2001/XMLSchema#string"
HEADERS = {
    "Accept": "application/sparql-results+json",
    "Content-Type": "application/x-www-form-urlencoded",
    "Connection": "keep-alive",
}


def term(binding):
    kind, value = binding["type"], binding["value"]
    if not isinstance(value, str):
        raise TypeError("expected a string RDF term value")
    if kind == "uri":
        return f"<{value}>"
    if kind == "bnode":
        return "_:b"
    if kind not in ("literal", "typed-literal"):
        raise ValueError(f"unknown term type {kind}")
    quoted = json.dumps(value, ensure_ascii=False)
    lang = binding.get("xml:lang") or binding.get("lang")
    if lang:
        return quoted + "@" + lang.lower()
    datatype = binding.get("datatype", XSD_STRING)
    return quoted if datatype == XSD_STRING else f"{quoted}^^<{datatype}>"


def canonical_row(row):
    # Include variable names, omit unbound variables and preserve duplicate rows.
    if not isinstance(row, dict):
        raise TypeError("expected a binding object")
    return ("\t".join(f"?{v}={term(row[v])}" for v in sorted(row)) + "\n").encode()


def large_bindings(stream):
    """Decode one binding at a time. Validate the surrounding document too.

    The engines put head and results.bindings in the first block. A decoder
    consumes a whole JSON object even if it contains brackets or escaped quotes.
    """
    buf = stream.read(CHUNK)
    match = re.search(r'"bindings"\s*:\s*\[', buf)
    if not match:
        raise ValueError("missing bindings array")
    prefix = buf[: match.end()]
    pos = match.end()
    decoder = json.JSONDecoder()
    first = True
    while True:
        pos = json.decoder.WHITESPACE.match(buf, pos).end()
        if pos == len(buf):
            buf, pos = stream.read(CHUNK), 0
            if not buf:
                raise ValueError("truncated bindings array")
            continue
        if buf[pos] == "]":
            tail = json.loads(prefix + buf[pos:] + stream.read())
            if tail["results"]["bindings"] != []:
                raise ValueError("invalid results document")
            return
        if not first:
            if buf[pos] != ",":
                raise ValueError("missing binding separator")
            pos += 1
        first = False
        while True:
            pos = json.decoder.WHITESPACE.match(buf, pos).end()
            try:
                row, pos = decoder.raw_decode(buf, pos)
                break
            except json.JSONDecodeError:
                chunk = stream.read(CHUNK)
                if not chunk or len(buf) - pos > SMALL:
                    raise
                buf, pos = buf[pos:] + chunk, 0
        yield row


def normalize(body, size, kind):
    """SHA-256 over byte-sorted UTF-8 lines. Spill large multisets to GNU sort."""
    body.seek(0)
    if size <= SMALL:
        obj = json.load(body)
        if kind == "ASK":
            if type(obj.get("boolean")) is not bool:
                raise ValueError("expected ASK boolean")
            return {"boolean": obj["boolean"]}
        rows = obj["results"]["bindings"]
        if not isinstance(rows, list):
            raise ValueError("expected bindings array")
        digest = hashlib.sha256()
        for line in sorted(map(canonical_row, rows)):
            digest.update(line)
        return {"rows": len(rows), "sha256": digest.hexdigest()}

    if kind != "SELECT":
        raise ValueError("oversized ASK response")
    count = 0
    with tempfile.TemporaryFile() as lines:
        with io.TextIOWrapper(body, encoding="utf-8") as stream:
            for row in large_bindings(stream):
                lines.write(canonical_row(row))
                count += 1
        lines.seek(0)
        with subprocess.Popen(
            ["sort", "-S", "512M"], env=dict(os.environ, LC_ALL="C"), stdin=lines, stdout=subprocess.PIPE
        ) as sort:
            digest = hashlib.file_digest(sort.stdout, "sha256")
            if sort.wait():
                raise RuntimeError("external multiset sort failed")
    return {"rows": count, "sha256": digest.hexdigest()}


def alarm(*_):
    raise TimeoutError("HTTP wall deadline exceeded")


def check_response(response, body):
    state = response.getheader("X-SQL-State")
    if response.status in (206, 408, 504) or state == "S1TAT":
        raise TimeoutError(f"HTTP {response.status} {state or response.reason}")
    if int(response.getheader("X-SPARQL-MaxRows", "0")) > 0:
        raise ValueError("Virtuoso truncated the result set")
    if response.status != 200 or state not in (None, "00000"):
        body.seek(0)
        message = f"HTTP {response.status}: " + body.read(1024).decode(errors="replace")
        if re.search(
            r"timeout|timed out|S1TAT|QueryCancelled|operation has been cancelled", message, re.IGNORECASE
        ):
            raise TimeoutError(message)
        raise ValueError(message)


def request(conn, path, payload, deadline, kind, cache):
    # HTTPConnection.timeout alone is an idle timeout: a trickling response
    # would run forever. ITIMER_REAL covers connect, send, headers AND body.
    if conn.sock and select.select([conn.sock], [], [], 0)[0]:
        conn.close()  # idle keep-alive closed by server during validation
    result = {
        "status": "error",
        "latency_ms": None,
        "rows": None,
        "boolean": None,
        "sha256": None,
        "reused": conn.sock is not None,
    }
    with tempfile.SpooledTemporaryFile(max_size=SMALL) as body:
        start = time.monotonic()
        try:
            signal.setitimer(signal.ITIMER_REAL, deadline)
            try:
                conn.request("POST", path, body=payload, headers=HEADERS)
                response = conn.getresponse()
                result["http_status"] = response.status
                with response:
                    while chunk := response.read(CHUNK):
                        end = time.monotonic()
                        body.write(chunk)
                    if response.length:
                        raise ValueError("truncated HTTP body")
                    if not body.tell():
                        end = time.monotonic()
            finally:
                signal.setitimer(signal.ITIMER_REAL, 0)
            if end - start >= deadline:
                alarm()
            result["latency_ms"] = (end - start) * 1000
            check_response(response, body)
            # Never reuse a result based on the query. Only byte-identical
            # bodies can skip another external sort, outside the timed region.
            size = body.tell()
            body.seek(0)
            key = hashlib.file_digest(body, "sha256").digest()
            if key not in cache:
                cache[key] = normalize(body, size, kind)
            result.update(status="ok", **cache[key])
        except (
            http.client.HTTPException,
            OSError,
            ValueError,
            TypeError,
            KeyError,
            AttributeError,
            RuntimeError,
        ) as exc:
            conn.close()
            if isinstance(exc, TimeoutError):
                result["status"] = "timeout"
            result["message"] = f"{type(exc).__name__}: {exc}"
    return result


def trials(endpoint, query, deadline, params, count=4):
    url = urllib.parse.urlsplit(endpoint)
    conn = http.client.HTTPConnection(url.hostname, url.port, timeout=deadline)
    payload = urllib.parse.urlencode(dict(params, query=query["text"])).encode()
    cache = {}
    previous = signal.signal(signal.SIGALRM, alarm)
    try:
        for index in range(count):
            trial = request(conn, url.path or "/", payload, deadline, query["kind"], cache)
            yield dict(trial, phase="warmup" if index == 0 else "timed", trial=index)
    finally:
        conn.close()
        signal.signal(signal.SIGALRM, previous)
