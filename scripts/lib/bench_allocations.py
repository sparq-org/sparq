"""Validate alloc-track's complete operator TSV before adding any benchmark rows."""

import csv
from pathlib import Path
import sys


def operator_measurements(bench, stream):
    expected = {}
    with (bench / "alloc-track/expected-rows.tsv").open() as fixture:
        for line in fixture:
            if not line.startswith("#"):
                name, rows = line.rstrip("\n").split("\t")
                if name in expected:
                    raise ValueError(f"duplicate row count for {name}")
                expected[name] = int(rows)

    queries = {path.stem for path in (bench / "operators/queries").glob("*.rq")}
    if not queries or queries != expected.keys():
        diff = sorted(queries ^ expected.keys())
        raise ValueError(f"operator queries and expected rows differ: {diff}")

    reader = csv.reader(stream, delimiter="\t")
    if next(reader, None) != ["op", "allocs", "peak_bytes", "rows", "status"]:
        raise ValueError("missing or invalid alloc-track header")

    measured = {}
    for name, count, peak, rows, status in reader:
        if name not in expected or name in measured:
            raise ValueError(f"unexpected or duplicate operator {name}")
        if not rows.isdecimal() or int(rows) != expected[name]:
            raise ValueError(f"{name}: rows={rows}, expected={expected[name]}")
        if status != "ok" or not count.isdecimal() or not peak.isdecimal():
            raise ValueError(f"{name}: invalid allocation measurement")
        values = (int(count), int(peak))
        if min(values) <= 0:
            raise ValueError(f"{name}: invalid allocation measurement")
        measured[name] = values
    missing = expected.keys() - measured.keys()
    if missing:
        raise ValueError(f"missing allocation measurements: {sorted(missing)}")
    return measured


def emit(measured, deterministic_only):
    print("op_allocs_total", "count", sum(count for count, _ in measured.values()), sep="\t")
    if not deterministic_only:
        print("op_peak_heap_bytes", "bytes", max(peak for _, peak in measured.values()), sep="\t")
        for name, (count, peak) in measured.items():
            print(f"op_{name}_allocs", "count", count, sep="\t")
            print(f"op_{name}_peak_heap_bytes", "bytes", peak, sep="\t")


if __name__ == "__main__":
    try:
        emit(operator_measurements(Path("bench"), sys.stdin), sys.argv[1] == "1")
    except (OSError, ValueError, csv.Error) as error:
        sys.exit(f"alloc-track: {error}")
