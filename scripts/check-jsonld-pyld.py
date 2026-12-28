#!/usr/bin/env python3
"""sq-oy1f.35 — check that PyLD reads sparq's JSON-LD output the way sparq does.

The input is what the JSON-LD conformance runner writes with SPARQ_JSONLD_PYLD_OUT set: one
JSON line per compacted or framed W3C suite document, with sparq's own expansion of it. PyLD
expands the same document and the two expansions must be equal.

    out=$(mktemp)
    SPARQ_JSONLD_PYLD_OUT=$out cargo test -p sparq-conformance --features jsonld-suite \
        --test jsonld_suite -- --exact gated::jsonld_conformance_ratchet
    pip install --require-hashes -r .github/requirements/jsonld-pyld.txt
    scripts/check-jsonld-pyld.py "$out"

Exit 0: every document agrees. Exit 1: a disagreement, a document that sparq cannot expand,
or a lane with no documents.
"""

import json
import sys
from pathlib import Path

from pyld import jsonld

ROOT = Path(__file__).resolve().parent.parent
SUITES = {
    "https://w3c.github.io/json-ld-api/tests/": ROOT / "tests/w3c/json-ld-api/tests",
    "https://w3c.github.io/json-ld-framing/tests/": ROOT / "tests/w3c/json-ld-framing/tests",
}


def load_local(url, _options):
    """Resolve a remote context inside the fetched suites. Nothing else is reachable."""
    for prefix, directory in SUITES.items():
        if url.startswith(prefix):
            text = (directory / url[len(prefix):]).read_text(encoding="utf-8")
            return {
                "contentType": "application/ld+json",
                "contextUrl": None,
                "documentUrl": url,
                "document": json.loads(text),
            }
    raise jsonld.JsonLdError(f"not a suite document: {url}", "jsonld.LoadDocumentError")


def canonical(node, json_literal=False):
    """Expanded arrays are sets, except the content of @list and of an @json value."""
    if isinstance(node, dict):
        json_literal = json_literal or node.get("@type") == "@json"
        return {
            key: [canonical(item) for item in value]
            if key == "@list" and isinstance(value, list) and not json_literal
            else canonical(value, json_literal)
            for key, value in node.items()
        }
    if isinstance(node, list):
        items = [canonical(item, json_literal) for item in node]
        return items if json_literal else sorted(items, key=text)
    if isinstance(node, float) and node.is_integer():
        return int(node)
    return node


def text(node):
    # Compared as JSON text because Python has True == 1.
    return json.dumps(node, sort_keys=True)


def disagreement(row):
    """None when both processors read the document alike, else the reason."""
    if not isinstance(row["expanded"], list):
        return f"sparq cannot expand its own output: {json.dumps(row['expanded'])}"
    try:
        theirs = jsonld.expand(
            row["output"],
            {
                "base": row["base"],
                "processingMode": row["mode"],
                "documentLoader": load_local,
            },
        )
    except jsonld.JsonLdError as error:
        theirs = {"error": error.code or str(error)}
    if text(canonical(theirs)) == text(canonical(row["expanded"])):
        return None
    return f"sparq: {json.dumps(row['expanded'])[:600]}\n    pyld:  {json.dumps(theirs)[:600]}"


def main(path):
    rows = [json.loads(line) for line in Path(path).read_text(encoding="utf-8").splitlines()]
    failed = False
    for lane in ("compact", "frame"):
        checked = [row for row in rows if row["id"].startswith(f"{lane}#")]
        bad = [(row["id"], why) for row in checked if (why := disagreement(row))]
        for row_id, why in bad:
            print(f"  DIFFERS {row_id}\n    {why}")
        print(f"PyLD agrees with sparq on {len(checked) - len(bad)}/{len(checked)} {lane} outputs")
        failed |= bool(bad) or not checked
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
