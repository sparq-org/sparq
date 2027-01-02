#!/usr/bin/env python3
"""Check the full DBPSB queries before emitting their count-mode timings."""

import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
QUERIES = {"h01": "pairs", "h02": "n", "h03": None}


def references(path):
    if not path.is_file():
        raise ValueError(f"missing full DBPSB reference counts for h01, h02 and h03 in {path}")
    counts = {}
    for line in path.read_text().splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        name, _, count = line.partition("\t")
        if name not in QUERIES or name in counts or not count.isdecimal():
            raise ValueError(f"invalid or duplicate reference in {path}: {line!r}")
        counts[name] = int(count)
    missing = ", ".join(name for name in QUERIES if name not in counts)
    if missing:
        raise ValueError(
            f"missing reference for {missing} in {path}. Full-file counts must be verified independently."
        )
    return counts


def measure(cli, data, name, variable, expected, limit):
    deadline = time.monotonic() + limit

    def run(command, *args):
        try:
            return subprocess.run(
                [cli, command, data, "ntriples", *args], check=True, text=True,
                stdout=subprocess.PIPE, timeout=deadline - time.monotonic(),
            ).stdout
        except subprocess.TimeoutExpired:
            raise ValueError(f"{name} timed out after {limit:g}s") from None
        except subprocess.CalledProcessError as error:
            raise ValueError(f"{name} failed with exit status {error.returncode}") from None

    source = HERE / "queries-heavy" / f"{name}.rq"
    with tempfile.TemporaryDirectory() as directory:
        (Path(directory) / source.name).symlink_to(source)
        output = run("bench", directory, "1", "count")
    fields = output.rstrip("\n").split("\t")
    if (len(fields) != 3 or fields[0] != name or not fields[1].isdecimal()
            or not fields[2].replace(".", "", 1).isdecimal()):
        raise ValueError(f"{name} failed or returned invalid bench output: {output.strip()!r}")
    count = int(fields[1])
    if variable:
        # The benchmark counts the single aggregate row. Check its value separately.
        if count != 1:
            raise ValueError(f"{name} returned {count} aggregate rows, expected 1")
        answer = run("query", source.read_text(), "--format", "json")
        try:
            row, = json.loads(answer)["results"]["bindings"]
            value = row[variable]["value"]
            if not isinstance(value, str) or not value.isdecimal():
                raise ValueError
            count = int(value)
        except (ValueError, KeyError, TypeError):
            raise ValueError(f"{name} failed to return one integer COUNT") from None
    if count != expected:
        raise ValueError(f"{name} count={count} expected={expected}")
    return f"dbpsb_full_{name}_count_us\t{count}\t{fields[2]}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-references", action="store_true")
    parser.add_argument("--data", type=Path, help="local compressed fixture")
    parser.add_argument("--expected", type=Path, help="reference counts for this input")
    args = parser.parse_args()
    if args.data and not args.expected:
        parser.error("--data requires its own --expected reference file")
    counts = references(args.expected or HERE / "expected-counts-ec2.tsv")
    if args.check_references:
        return
    limit = float(os.environ.get("DBPSB_QUERY_TIMEOUT_SECONDS", "300"))
    if not math.isfinite(limit) or limit <= 0:
        parser.error("DBPSB_QUERY_TIMEOUT_SECONDS must be positive and finite")
    cli = os.environ.get("DBPSB_CLI", "target/release/sparq-cli")
    data = args.data or Path(subprocess.check_output([HERE / "fetch.sh", "--full"], text=True).strip())
    if data.suffix != ".bz2" or not data.is_file():
        raise ValueError(f"expected a compressed .bz2 file at {data}")
    rows = [measure(cli, data, name, var, counts[name], limit) for name, var in QUERIES.items()]
    print(*rows, sep="\n")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"DBPSB error: {error}") from None
