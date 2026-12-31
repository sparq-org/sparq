"""Prepare an unaudited synthetic SELECT COUNT example for two MP-SPDZ parties.

Requires optional pyoxigraph and a trusted MP-SPDZ checkout. Runs its Python
compiler, never a party. OUTPUT must be new. Both plain inputs and the answer
are public fixtures. This is not a sparq execution backend or a data importer.
"""

import argparse
import json
import subprocess
from pathlib import Path

from mpc_mascot_preflight import compile_in, inventory

LOCAL = "SELECT (COUNT(*) AS ?n) WHERE { ?s <urn:demo:score> ?v }"
REFERENCE = "SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?g { ?s <urn:demo:score> ?v } }"
HOLDERS = (
    b"""<urn:a> <urn:demo:score> "5" .
<urn:a> <urn:demo:score> "5" .
<urn:b> <urn:demo:score> "5" .
<urn:b> <urn:demo:name> "B" .
""",
    b"""<urn:a> <urn:demo:score> "5" .
<urn:c> <urn:demo:score> "7" .
<urn:c> <urn:demo:score> "8" .
""",
)


def count(store, query):
    (row,) = store.query(query)
    return int(row["n"].value)


def map_counts(left: bytes, right: bytes) -> tuple[int, int]:
    """Count graph matches, preserving multiplicity across holders only."""
    from pyoxigraph import NamedNode, RdfFormat, Store

    dataset = Store()
    counts = []
    for player, triples in enumerate((left, right)):
        local = Store()
        local.load(triples, format=RdfFormat.N_TRIPLES)
        counts.append(count(local, LOCAL))
        dataset.load(triples, format=RdfFormat.N_TRIPLES,
                     to_graph=NamedNode(f"urn:holder:{player}"))

    # Two nonnegative 31-bit counts sum to at most 2**32 - 2, within
    # the existing program's 64 usable bits. No truncation or reduction.
    if any(not 0 <= n < 2**31 for n in counts):
        raise ValueError("fixture count outside supported range")
    if sum(counts) != count(dataset, REFERENCE):
        raise ValueError("local counts disagree with the named-graph SELECT")
    return counts[0], counts[1]


def prepare(root: Path, output: Path) -> int:
    if not all(inventory(root).values()):
        raise ValueError("MP-SPDZ compiler and mascot-party.x required")
    counts = map_counts(*HOLDERS)
    output.mkdir(mode=0o700)
    if not compile_in(root, output):
        raise ValueError("incomplete compiler output")
    players = output / "Player-Data"
    players.mkdir(exist_ok=True)
    for player, n in enumerate(counts):
        with (players / f"Input-P{player}-0").open("xb") as stream:
            stream.write(f"{n}\n".encode("ascii"))
    return sum(counts)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        expected = prepare(args.root, args.output)
    except (ImportError, OSError, ValueError, subprocess.SubprocessError) as error:
        parser.error(str(error))
    print(json.dumps({"expected_count": expected, "sparq_execution_supported": False}))


if __name__ == "__main__":
    main()
