#!/usr/bin/env python3
"""compare.py sp2b|watdiv [base] [new]   compare two count.sh runs: instructions and answers"""
import pathlib, re, sys

out = pathlib.Path(__file__).resolve().parent / "out"


def collect(d):
    rows = [q.split() for q in (d / "query.log").read_text().splitlines() if q.startswith(("q ", "error "))]
    assert rows and len(rows) == len(list(d.glob("ir.*"))), d
    with (d / "per-query.tsv").open("w") as f:
        for i, q in enumerate(rows, 1):
            assert q[0] == "q", q
            print(q[3], re.search(r"^totals: (\d+)", (d / f"ir.{i}").read_text(), re.M)[1], sep="\t", file=f)


def read(name, ds):
    d = out / f"{name}-{ds}"
    counts = {n: int(c) for n, c in (l.split() for l in (d / "per-query.tsv").open())}
    lines = [l.split() for l in (d / "answers.txt").open()]
    return counts, {p[3]: p[-3:] for p in lines if p[0] == "q"}, [p for p in lines if p[0] == "error"]


if sys.argv[1] == "collect":
    collect(pathlib.Path(sys.argv[2]))
else:
    ds, base, new = (sys.argv[1:] + ["base", "new"][len(sys.argv) - 2 :])[:3]
    (b, ba, be), (n, na, ne) = read(base, ds), read(new, ds)
    assert b.keys() == n.keys(), b.keys() ^ n.keys()
    print(f"{len(b)} queries, total {sum(n.values()) / sum(b.values()) - 1:+.2%}")
    for q in b:
        r = n[q] / b[q] - 1
        if abs(r) > 0.004:
            print(f"{q:20}{r:+9.2%}  base {b[q]}")
    wrong = [q for q in ba if ba[q] != na.get(q)]
    print("answers differ:" if wrong or be or ne else "same answers", *wrong, *be, *ne)
