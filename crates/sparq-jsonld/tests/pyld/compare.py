#!/usr/bin/env python3
"""Read sparq's compacted and framed JSON-LD back with pyld and compare the two readings.

sparq's own suites check its output with sparq's own expansion, so a mistake that compaction
and expansion share is invisible to them. Here pyld expands the same output.

Usage, from the repository root, after scripts/fetch-jsonld-tests.sh and
scripts/fetch-jsonld-framing-tests.sh:

    pip install --require-hashes -r .github/requirements/jsonld-pyld.txt
    cargo run --release -p sparq-jsonld --example jsonld_conformance -- --dump cases.jsonl
    python3 crates/sparq-jsonld/tests/pyld/compare.py cases.jsonl

known-differences.json lists the accepted differences by case id (`*` matches anything),
with how many there are and why. The run fails on a difference that is not listed, on a
listed count that changed in either direction, and on any other total number of cases.
"""

import json
import sys
from collections import Counter
from fnmatch import fnmatchcase
from pathlib import Path

from pyld import jsonld

HERE = Path(__file__).resolve().parent
SUITES = HERE.parents[3] / "tests/w3c"
PREFIXES = {
    "https://w3c.github.io/json-ld-api/tests/": SUITES / "json-ld-api/tests",
    "https://w3c.github.io/json-ld-framing/tests/": SUITES / "json-ld-framing/tests",
}


def load_from_suite(url, _options=None):
    for prefix, root in PREFIXES.items():
        if url.startswith(prefix):
            return {
                "contentType": "application/ld+json",
                "contextUrl": None,
                "documentUrl": url,
                "document": json.loads((root / url[len(prefix) :]).read_text("utf-8")),
            }
    raise jsonld.JsonLdError(f"not a suite file: {url}", "jsonld.LoadDocumentError")


def canonical(value, ordered=False):
    """A string equal for two expanded documents exactly when they mean the same.

    Arrays are sets, except directly under @list and anywhere inside a @json value.
    """
    if isinstance(value, dict):
        is_json = value.get("@type") == "@json"
        return "{%s}" % ",".join(
            json.dumps(key) + ":" + (plain(item) if is_json else canonical(item, key == "@list"))
            for key, item in sorted(value.items())
        )
    if isinstance(value, list):
        items = [canonical(item) for item in value]
        return "[%s]" % ",".join(items if ordered else sorted(items))
    return plain(value)


def plain(value):
    if isinstance(value, dict):
        return "{%s}" % ",".join(f"{json.dumps(k)}:{plain(v)}" for k, v in sorted(value.items()))
    if isinstance(value, list):
        return "[%s]" % ",".join(map(plain, value))
    if isinstance(value, float) and value.is_integer():
        value = int(value)  # 1.0 and 1 are the same JSON number
    return json.dumps(value)


def difference(case):
    """Why pyld reads this output differently from sparq, or None when it does not."""
    if "error" in case:
        return f"sparq: {case['error']}"
    options = {"base": case["base"], "processingMode": case["mode"]}
    try:
        expanded = jsonld.expand(case["output"], options)
    except Exception as error:  # pyld can also fail with a plain TypeError and the like
        return f"output: {json.dumps(case['output'], ensure_ascii=False)}\npyld: {error!r}"
    if canonical(expanded) == canonical(case["expanded"]):
        return None
    return "\n".join(
        f"{name}: {json.dumps(value, ensure_ascii=False)}"
        for name, value in [
            ("output", case["output"]),
            ("sparq", case["expanded"]),
            ("pyld", expanded),
        ]
    )


def main():
    jsonld.set_document_loader(load_from_suite)
    known = json.loads((HERE / "known-differences.json").read_text("utf-8"))
    cases, new = 0, []
    listed = Counter()
    with open(sys.argv[1], encoding="utf-8") as lines:
        for case in map(json.loads, lines):
            cases += 1
            why = difference(case)
            if why is None:
                continue
            entry = next(
                (e["cases"] for e in known["differences"] if fnmatchcase(case["id"], e["cases"])),
                None,
            )
            if entry is None:
                new.append(f"new difference: {case['id']}\n{why}")
            else:
                listed[entry] += 1

    print(f"{cases} cases, {listed.total()} known differences, {len(new)} new ones")
    # Every failure is counted, but a broken algorithm can produce thousands.
    failures = new[:20]
    if len(new) > len(failures):
        failures.append(f"{len(new) - len(failures)} more new differences")
    for entry in known["differences"]:
        if listed[entry["cases"]] != entry["count"]:
            failures.append(
                f"{entry['cases']}: listed with {entry['count']} differences,"
                f" found {listed[entry['cases']]}"
            )
    if cases != known["cases"]:
        failures.append(f"expected {known['cases']} cases, got {cases}")
    for failure in failures:
        print(f"\nFAIL {failure}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
