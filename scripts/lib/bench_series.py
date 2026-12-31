"""Check complete, positive measurement batches before adding them to ci-bench."""

import math
from pathlib import Path
import sys


RETRIEVAL_ALLOCS = (
    "introspect_build_allocs", "sim_most_similar_allocs", "nlq_ask_allocs",
    "vectors_diskann_build_allocs", "vectors_diskann_query_allocs",
)


def expected_batch(batch):
    if batch == "retrieval":
        return {name: ("count", None) for name in RETRIEVAL_ALLOCS}
    if batch == "ring":
        return {"serve_publish_ns": ("ns/publish", None),
                "serve_ring_rebuild_ns": ("ns/rebuild", None)}
    if batch == "wasm":
        return {"wasm_load_ntriples_ns_per_triple": ("ns/triple", None),
                "wasm_load_turtle_ns_per_triple": ("ns/triple", None),
                "wasm_query_star_3_us": ("us", None), "wasm_query_filter_age_us": ("us", None)}
    if batch != "server":
        raise ValueError(f"unknown batch {batch}")
    expected = {"server_count_us_per_request": ("us/request", None)}
    # Validate the measured denominator independently of the Rust fixtures.
    sizes = {}
    with Path("bench/serialize/result-rows.tsv").open() as fixture:
        for line in fixture:
            if line.startswith("#"):
                continue
            shape, count = line.rstrip("\n").split("\t")
            if shape in sizes or not count.isdecimal() or int(count) <= 0:
                raise ValueError(f"invalid or duplicate shape: {shape}")
            sizes[shape] = count
    if sizes.keys() != {"mixed", "escaped", "sparse", "construct"}:
        raise ValueError("wrong set of writer fixtures")
    for fmt in ("ntriples", "turtle", "rdfxml", "jsonld", "nquads", "trig"):
        expected[f"write_construct_{fmt}_ns_per_triple"] = ("ns/triple", sizes["construct"])
    for shape in ("mixed", "escaped", "sparse"):
        for fmt in ("json", "xml", "csv", "tsv"):
            expected[f"write_select_{shape}_{fmt}_ns_per_row"] = ("ns/row", sizes[shape])
    return expected


def checked_batch(batch, stream):
    remaining = expected_batch(batch)
    rows = []
    for line in stream:
        name, unit, value, *counts = line.removesuffix("\n").removesuffix("\r").split("\t")
        if name not in remaining:
            raise ValueError(f"unexpected or duplicate measurement: {name}")
        expected_unit, count = remaining.pop(name)
        if unit != expected_unit:
            raise ValueError(f"wrong unit for {name}: {unit}")
        if counts != ([] if count is None else [count]):
            raise ValueError(f"wrong row count for {name}: {counts}, expected {count}")
        if unit == "count" and not value.isdecimal():
            raise ValueError(f"expected integer count for {name}: {value}")
        reading = float(value)
        if not math.isfinite(reading) or reading <= 0:
            raise ValueError(f"invalid measurement for {name}: {value}")
        rows.append(f"{name}\t{unit}\t{value}\n")
    if remaining:
        raise ValueError(f"missing measurements: {sorted(remaining)}")
    return rows


if __name__ == "__main__":
    try:
        sys.stdout.writelines(checked_batch(sys.argv[1], sys.stdin))
    except (ValueError, OSError) as err:
        sys.exit(f"ci-bench {sys.argv[1]}: {err}")
