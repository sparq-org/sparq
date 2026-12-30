"""Validate Cargo output and the private result streams of bench-routing.sh."""
from collections import Counter
from hashlib import sha256
import io
import json
import math
import os
from pathlib import Path
import subprocess
import sys


LICENCE = {"age", "flag", "flag-open", "export-select", "export-construct", "name"}
DRAFT = {
    "join-absence", "payment-bag", "group-count", "age-subject", "age-trust",
    "age-validity", "age-freshness", "age-holder", "age-status", "age-agreed",
    "age-checked", "age-multiple",
}
METHODS = {
    "tee-native": {"tee-native"},
    "disclosure-zkrdf": {"full", "ecdsa-sd", "bbs", "zkrdf"},
    "exact-g16": {"exact-g16", "exact-g16-linkable-ed25519", "exact-g16-linkable-mldsa44"},
    "circuit": {"circuit"},
}
MARKER = b"SPARQ-BENCH-RESULT "


def executable(package_dir, example):
    # Cargo can put the final executable under a target triple. Do not
    # infer its path from the host or search for previously built examples.
    manifest = Path(__file__).resolve().parent / package_dir / "Cargo.toml"
    matches = []
    for line in sys.stdin:
        event = json.loads(line)
        if event["reason"] != "compiler-artifact":
            continue
        target = event["target"]
        if (target["name"] == example and "example" in target["kind"]
                and Path(event["manifest_path"]).resolve() == manifest):
            matches.append(event.get("executable"))
    if len(matches) != 1 or not matches[0]:
        sys.exit(f"Expected one Cargo executable for {manifest} example {example}")
    print(matches[0])


if __name__ == "__main__" and sys.argv[1] == "artifact":
    executable(*sys.argv[2:])
    sys.exit(0)


# Strict JSON is also used when collecting archived results.
def unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("Duplicate JSON key")
    return obj


def finite_float(token):
    value = float(token)
    if not math.isfinite(value):
        raise ValueError("Nonfinite JSON number")
    return value


def strict_json(text):
    # parse_float also catches valid JSON exponents that overflow a float.
    return json.loads(text, object_pairs_hook=unique_object,
                      parse_float=finite_float, parse_constant=finite_float)


# Record validation is shared with the standalone routing collector.
SELECT = {"payment-bag": ("v",), "group-count": ("g", "n"),
          "name": ("name",), "export-select": ("o", "p", "s")}
XSD = "http://www.w3.org/2001/XMLSchema#"
FIXTURE_PATH = Path(__file__).with_name("routing-fixtures.json")
FIXTURE_BYTES = FIXTURE_PATH.read_bytes()
FIXTURE_HASH = sha256(FIXTURE_BYTES).hexdigest()
FIXTURE = strict_json(FIXTURE_BYTES.decode("utf-8"))
SETUP_SECONDS = ("setup_s", "key_generation_s", "key_validation_s",
                 "key_check_cold_s", "key_check_cached_s", "prepare_s")
if (set(FIXTURE["select"]) != {"name", "export-select"}
        or len(FIXTURE["select"]["name"]) != 1 or len(FIXTURE["select"]["export-select"]) != 8):
    sys.exit("Incomplete licence SELECT reference")
QUERY_DIGESTS = {q: sha256(text.encode()).digest() for q, text in FIXTURE["text"].items()}
LICENCE_BAGS = {q: Counter(map(tuple, FIXTURE["select"][q])) for q in ("name", "export-select")}
LICENCE_GRAPH = frozenset(f"{s} {p} {o} ." for o, p, s in FIXTURE["select"]["export-select"])
if len(LICENCE_GRAPH) != 8:
    sys.exit("Incomplete licence graph reference")


def check_query(query, text):
    # The policy variants use the age query against different request data.
    key = "age" if query.startswith("age-") and query != "age-subject" else query
    if not isinstance(text, str) or sha256(text.encode()).digest() != QUERY_DIGESTS[key]:
        sys.exit(f"Unexpected query text for {query}")


def check_policy(row, method, query):
    policy = FIXTURE["policies"][query]
    signature = FIXTURE["methods"][method]
    for key in ("credentials", "issuers"):
        if not positive(row.get(key)) or row[key] != policy[key]:
            sys.exit(f"Unexpected {key} for {method}, {query}")
    if "bounds" in row:
        bounds = row["bounds"]
        if (not isinstance(bounds, dict) or not positive(bounds.get("credentials"))
                or bounds["credentials"] != row["credentials"]):
            sys.exit(f"Unexpected credential bound for {method}, {query}")
    if (row.get("set") != "routing" or row.get("method") != signature["method"]
            or row.get("suite") != signature["suite"]):
        sys.exit(f"Unexpected method or suite for {method}, {query}")
    if row.get("variant") != policy["variant"] or row.get("question") != policy["question"]:
        sys.exit(f"Unexpected routing policy for {method}, {query}")
    # Only draft rows carry checks. Linkable age explicitly records no checks.
    checks = policy.get("checks")
    if method.startswith("exact-g16-linkable-"):
        if query not in ("age", "join-absence", "payment-bag", "group-count"):
            sys.exit(f"Unexpected linkable query {query}")
        checks = []
    if ("checks" in row) != (checks is not None) or row.get("checks") != checks:
        sys.exit(f"Unexpected policy checks for {method}, {query}")
    if row.get("fixture_sha256", FIXTURE_HASH) != FIXTURE_HASH:
        sys.exit("Unexpected routing fixture digest")


def check_measurement(row, method, query, parent=None):
    # Nested drafts inherit the comparison's metadata. Explicit fields must agree.
    inherited = parent or {}
    if row.get("unit", inherited.get("unit")) != "milliseconds":
        sys.exit(f"Expected milliseconds for {method}, {query}")
    expected = "contained" if method in ("ecdsa-sd", "bbs", "zkrdf") else "exact"
    if method == "tee-native" and "result_kind" not in row:
        return
    if row.get("result_kind", inherited.get("result_kind")) != expected:
        sys.exit(f"Unexpected result kind for {method}, {query}")


def positive(value):
    return type(value) is int and value > 0


def duration(value):
    return type(value) in (int, float) and 0 <= value < math.inf


def timings(row, *names):
    for name in names:
        stats = row.get(name)
        if not isinstance(stats, dict) or not all(duration(stats.get(k)) for k in ("q1", "median", "q3")):
            sys.exit(f"Missing or invalid {name} timing")
        if not stats["q1"] <= stats["median"] <= stats["q3"]:
            sys.exit(f"Unordered {name} quartiles")


def check_sizes(row, *names):
    for name in names:
        if not positive(row.get(name)):
            sys.exit(f"Missing or invalid {name}")


def term(cell):
    """Render the routing fixtures' SPARQL JSON terms as answers API cells."""
    if not isinstance(cell, dict) or not isinstance(cell.get("value"), str):
        sys.exit("Invalid SELECT term")
    value = cell["value"]
    if cell.get("type") == "uri" and set(cell) == {"type", "value"}:
        return f"<{value}>"
    if cell.get("type") != "literal" or set(cell) - {"type", "value", "datatype"}:
        sys.exit("Unexpected routing term")
    quoted = json.dumps(value, ensure_ascii=False)
    datatype = cell.get("datatype", XSD + "string")
    if not isinstance(datatype, str) or not datatype:
        sys.exit("Invalid literal datatype")
    return quoted if datatype == XSD + "string" else f"{quoted}^^<{datatype}>"


def select_bag(query, result, draft):
    # The fixture projections are fully bound. Keep RDF types and duplicate
    # solutions, independent of projection and row order across the two APIs.
    columns = SELECT[query]
    if draft:
        if (set(result) != {"head", "results"} or not isinstance(result["head"], dict)
                or not isinstance(result["results"], dict)):
            sys.exit(f"Expected draft SELECT for {query}")
        names = result["head"].get("vars")
        rows = result["results"].get("bindings")
    else:
        if set(result) != {"Select"} or not isinstance(result["Select"], dict):
            sys.exit(f"Expected SELECT for {query}")
        select = result["Select"]
        if set(select) - {"variables", "rows", "order"} or select.get("order", "Bag") != "Bag":
            sys.exit(f"Expected unordered SELECT for {query}")
        names = select.get("variables")
        rows = select.get("rows")
    if (not isinstance(names, list) or not all(isinstance(n, str) for n in names)
            or sorted(names) != list(columns) or not isinstance(rows, list)):
        sys.exit(f"Invalid SELECT projection or rows for {query}")
    bag = Counter()
    for row in rows:
        if draft:
            if not isinstance(row, dict) or set(row) != set(columns):
                sys.exit(f"Invalid SELECT binding for {query}")
            values = tuple(term(row[n]) for n in columns)
        else:
            if (not isinstance(row, list) or len(row) != len(names)
                    or not all(isinstance(v, str) and v for v in row)):
                sys.exit(f"Invalid SELECT row for {query}")
            values = tuple(row[names.index(n)] for n in columns)
        bag[values] += 1
    if query in ("name", "export-select") and bag != LICENCE_BAGS[query]:
        sys.exit(f"Unexpected {query} bindings")
    # Match checked.rs even when the optional linkable rows are absent.
    if query == "payment-bag":
        expected = Counter((f'"{v}"^^<{XSD}decimal>',) for v in ("1250.00", "1250.00", "1310.50"))
        if bag != expected:
            sys.exit("Unexpected payment-bag bindings")
    if query == "group-count":
        expected = Counter((f"<urn:g{i}>", f'"16"^^<{XSD}integer>') for i in range(4))
        if bag != expected:
            sys.exit("Unexpected group-count bindings")
    return bag


def answer(query, row, draft=False):
    result = row.get("result")
    if not isinstance(result, dict) or not result or "reason" in row:
        sys.exit(f"Missing or invalid result for {query}")
    if query in SELECT:
        return select_bag(query, result, draft)
    if query == "export-construct":
        graph = result.get("Graph")
        if (set(result) != {"Graph"} or not isinstance(graph, dict) or set(graph) != {"ntriples"}
                or not isinstance(graph["ntriples"], str)):
            sys.exit("Expected a CONSTRUCT graph")
        # These drivers emit one ground triple per line in the same RDF spelling.
        triples = frozenset(line.strip(" \t\r") for line in graph["ntriples"].split("\n")
                            if line.strip(" \t\r"))
        if triples != LICENCE_GRAPH:
            sys.exit("Unexpected export-construct triples")
        return triples
    if set(result) != {"Ask"} or result["Ask"] is not (query != "age-subject"):
        sys.exit(f"Unexpected ASK result for {query}")
    return result["Ask"]


def check_record(row, expected, reps):
    method, query = row["method_name"], row["query"]
    exact = method in METHODS["exact-g16"]
    answers = method == "exact-g16" and query in LICENCE
    if exact:
        if row.get("prover") != expected or row.get("api") != ("answers" if answers else "draft"):
            sys.exit(f"Unexpected exact prover or API for {query}")
        check_sizes(row, "key_bytes")
        for key in SETUP_SECONDS:
            if not duration(row.get(key)):
                sys.exit(f"Missing or invalid {key} for {query}")
    if not isinstance(row.get("admitted"), bool):
        sys.exit(f"Missing or invalid admission decision for {method}, {query}")
    check_query(query, row.get("query_text"))
    check_policy(row, method, query)
    if not row["admitted"]:
        if query == "age" and answers:
            sys.exit("Missing admitted age answer")
        reason = row.get("reason")
        # Exact setup is measured before admission, including on refusals.
        measured = {"result", "draft", "unit", "result_kind", "reps", "issuer", "holder",
                    "verifier", "evaluation", "token_sign", "constraints"}
        setup = {"key_bytes", *SETUP_SECONDS} if exact else set()
        if (not isinstance(reason, str) or not reason.strip() or measured.intersection(row)
                or any(k.endswith(("_s", "_ms", "_bytes")) and k not in setup for k in row)):
            sys.exit(f"Invalid refusal for {method}, {query}")
        return None
    if not positive(row.get("reps")) or row["reps"] != reps:
        sys.exit(f"Unexpected repetitions for {method}, {query}")
    check_measurement(row, method, query)
    timings(row, "holder", "verifier")
    check_sizes(row, "presentation_bytes")
    if method == "tee-native":
        timings(row, "evaluation", "token_sign")
        check_sizes(row, "attestation_bytes")
    else:
        timings(row, "issuer")
    if method == "circuit" and not duration(row.get("prepare_s")):
        sys.exit("Missing or invalid circuit preparation time")
    result = answer(query, row, draft=exact and not answers)
    if answers:
        timings(row, "proving_ms")
        draft = row.get("draft")
        if not isinstance(draft, dict) or draft.get("api") != "draft" or draft.get("prover") != expected:
            sys.exit(f"Missing or unexpected exact draft for {query}")
        check_query(query, draft.get("query_text", row["query_text"]))
        check_measurement(draft, method, query, row)
        timings(draft, "holder", "verifier")
        check_sizes(draft, "proof_bytes", "presentation_bytes")
        if answer(query, draft, draft=True) != result:
            sys.exit(f"Exact result and draft disagree for {query}")
    elif "draft" in row:
        sys.exit(f"Unexpected nested draft for {method}, {query}")
    elif exact:
        check_sizes(row, "proof_bytes")
    return result


def check_links(results):
    # Linkable rows can precede the ordinary proof in the driver output.
    for (method, query), value in results.items():
        if (method.startswith("exact-g16-linkable-") and value is not None
                and results.get(("exact-g16", query)) != value):
            sys.exit(f"Linkable and ordinary results disagree for {query}")


def repetitions(rows, circuit, configured):
    # A skipped, empty or entirely refused step has no observed sample count.
    observed = {row["reps"] for row in rows
                if row["admitted"] and (row["method_name"] == "circuit") == circuit}
    if not positive(configured) or (observed and observed != {configured}):
        sys.exit("Inconsistent routing repetitions")
    return next(iter(observed), configured)


def queries():
    selection = os.environ.get("ROUTING_QUERIES")
    requested = {q.strip() for q in selection.split(",")} if selection else LICENCE | DRAFT
    if requested - (LICENCE | DRAFT):
        sys.exit("Unknown routing query")
    return requested


def results(stream, step, expected, build_id, requested):
    selected = LICENCE if step == "tee-native" else requested & LICENCE
    if step == "exact-g16":
        selected = requested
    # The optional linkable suites cannot fill an ordinary exact result slot.
    methods = {"exact-g16"} if step == "exact-g16" else METHODS[step]
    required = {(method, query) for method in methods for query in selected}
    tag = build_id.encode("ascii") + b" "
    seen = {}
    rows = []
    reps = int(os.environ["CIRCUIT_REPS" if step == "circuit" else "REPS"])
    for line in stream:
        if not line.startswith(MARKER):
            continue
        if not line.endswith(b"\n"):
            sys.exit("Unterminated routing result")
        payload = line[len(MARKER):]
        if not payload.startswith(tag):
            sys.exit("Routing result came from another build")
        row = strict_json(payload[len(tag):].decode("utf-8"))
        method, query = row.get("method_name"), row.get("query")
        if method not in METHODS[step] or query not in selected:
            sys.exit(f"Unexpected method or query for {step}: {method}, {query}")
        if (method, query) in seen:
            sys.exit(f"Duplicate result for {method}, {query}")
        seen[method, query] = check_record(row, expected, reps)
        row["fixture_sha256"] = FIXTURE_HASH
        rows.append(row)
    if missing := required - seen.keys():
        sys.exit(f"Missing routing results for {sorted(missing)}")
    check_links(seen)
    return rows


def encode(record):
    return json.dumps(record, sort_keys=True, allow_nan=False, separators=(",", ":")).encode("ascii")


def run(prover, directory, fixture_hash, tee_path, tee_hash, answers_path, answers_hash):
    # One checker owns the reference and the parsed rows until publication.
    # Only the step name is written to disk, for the shell's error record.
    directory = Path(directory)
    progress = directory / "step"
    build_id = os.environ.pop("SPARQ_ROUTING_BUILD_ID", None)
    if not build_id:
        sys.exit("Missing routing build ID")
    if fixture_hash != FIXTURE_HASH:
        sys.exit("Routing fixture changed during build")
    requested = queries()
    reps, circuit_reps = os.environ["REPS"], os.environ["CIRCUIT_REPS"]
    skip = os.environ.get("SKIP_CIRCUIT") == "1"
    rows = []

    def measure(step, name, source, digest, *args):
        progress.write_text(step)
        binary = directory / name
        for path in (binary, Path(source)):
            if sha256(path.read_bytes()).hexdigest() != digest:
                sys.exit(f"Routing driver changed during the run: {path}")
        env = dict(os.environ, SPARQ_ROUTING_FRAMED="1")
        if step == "exact-g16":
            env["EXACT_PROVER"] = prover
        output = subprocess.check_output([binary, reps, *args], env=env)
        rows.extend(results(io.BytesIO(output), step, prover, build_id, requested))

    measure("tee-native", "measure_routing_native", tee_path, tee_hash)
    measure("disclosure-zkrdf", "measure_routing", answers_path, answers_hash, "full,ecdsa-sd,bbs,zkrdf")
    measure("exact-g16", "measure_routing", answers_path, answers_hash, "exact-g16")
    if not skip:
        progress.write_text("circuit-tools")
        for tool in ("nargo", "bb"):
            subprocess.run([tool, "--version"], stdout=sys.stderr, check=True)
        measure("circuit", "measure_routing", answers_path, answers_hash, "circuit", circuit_reps)

    progress.write_text("summary")
    # A checkout change cannot mix references. Also refuse to label such a run
    # successful, even if both versions would have accepted every answer.
    if sha256(FIXTURE_PATH.read_bytes()).hexdigest() != FIXTURE_HASH:
        sys.exit("Routing fixture changed during the run")
    done = dict(status="ok", reps=repetitions(rows, False, int(reps)),
                circuit_reps=repetitions(rows, True, int(circuit_reps)),
                routing_queries=sorted(requested), skip_circuit=skip, fixture_sha256=FIXTURE_HASH)
    output = b"".join(MARKER + encode(row) + b"\n" for row in rows)
    output += b"SPARQ-BENCH-DONE " + encode(done) + b"\n"
    progress.write_text("publish")
    sys.stdout.buffer.write(output)
    sys.stdout.buffer.flush()


if __name__ == "__main__":
    run(*sys.argv[1:])
