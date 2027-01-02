"""Generate 30 tiny positive Noir tests and 30 matched assertion controls.

The expected bags come from Python lists and tuples, independently of Rust.
For scan and join, equal identity occurrences have identical metadata.
"""

import json
import random
import subprocess
from collections import Counter

from common import OUT as R
from common import dump, sha, workspace

from .cases import MASTER

HEADER = """use core::table::{Table, TermCell, unbound};
use core::ops_core;

fn iri(n: Field) -> TermCell {
    TermCell { bound: true, kind: 1, enc: n, key_class: 0, key: 0, dt: 0, lang: 0, scope: 0 }
}

"""


def cell(x):
    return "unbound()" if x == 0 else f"iri({x})"


def rows(xs):
    return "[" + ", ".join("[" + cell(x) + "]" for x in xs) + "]"


def table(xs, cap=4, bad_pad=False):
    assert len(xs) <= cap
    slots = xs + [0] * (cap - len(xs))
    if bad_pad:
        assert len(xs) < cap
        slots[-1] = 93
    return "Table { rows: " + rows(slots) + ", len: " + str(len(xs)) + " }"


def pair(op, i, seed):
    rng = random.Random(seed)
    a, b, c = sorted(rng.sample(range(1, 80), 3))
    meta = {"id": f"{op}_{i}", "seed": seed, "op": op}
    if op == "scan":
        # Two matches in noncanonical input order, repeated triple, inactive slot.
        dataset = [b, a, b, c]
        rng.shuffle(dataset)
        active = [x != c for x in dataset]
        out = sorted({x for x, flag in zip(dataset, active) if flag})
        target = [out.index(x) if flag else 0 for x, flag in zip(dataset, active)]
        source = [dataset.index(x) for x in out] + [0, 0]
        base = "ops_core::scan([" + ", ".join(f"[iri({x}), iri(90), iri(91)]" for x in dataset)
        base += "], " + dump(active) + ", [0,1,1], [unbound(), iri(90), iri(91)], "

        def call(t, s, o):
            return base + f"{o}, {t}, {s});"

        ok = call(target, source, table(out))
        meta.update(dataset=dataset, active=active, target=target, source=source)
        if i < 2:
            bad_target = target.copy()
            bad_target[dataset.index(a)] = 1 if i else 4
            bad, reason = (
                call(bad_target, source, table(out)),
                "scan completeness or capacity",
            )
        elif i < 4:
            bad, reason = (
                call(target, [4, source[1], 0, 0], table(out)),
                "scan first payload",
            )
        elif i == 4:
            bad, reason = (
                call(target, source, table([a, c])),
                "scan completeness or capacity",
            )
        else:
            bad, reason = (
                call(target, source, table(out, bad_pad=True)),
                "table padding",
            )
    elif op == "join":
        left, right = [
            ([], [a]),
            ([b], []),
            ([a, a], [a, a]),
            ([a, b], [a, c]),
            ([0, a], [a, b]),
            ([0, 0], [0, b]),
        ][i]
        # Natural join, 0 marks an unbound cell. Keep all compatible pairs.
        matches = sorted(
            (x or y, [l, r])
            for l, x in enumerate(left)
            for r, y in enumerate(right)
            if not x or not y or x == y
        )
        out = [value for value, _ in matches]
        pairs = [indices for _, indices in matches] + [[0, 0]] * (4 - len(out))
        base = f"core::ops_closed_join::join({table(left, 2)}, {table(right, 2)}, [0], [0], {pairs}, "
        ok = base + table(out) + ");"
        bad = base + table(out[:-1] if out else [a]) + ");"
        reason = "operator length"
        meta.update(left=left, right=right)
    elif op == "values":
        xs = [a, b, a, c] if i < 3 else [0, b, 0, a]
        rng.shuffle(xs)
        out = sorted(xs)
        # A second input permutation must have the very same canonical bag.
        base = f"ops_core::values({rows(xs)}, "
        twin = f"ops_core::values({rows(xs[::-1])}, {table(out)});"
        ok = base + table(out) + "); " + twin
        bad = base + table(out[:-1]) + "); " + twin
        reason = "operator length"
        meta.update(input=xs, twin=xs[::-1])
    elif op == "distinct":
        xs = [[], [a], [a, a, b], [0, 0, b, c], [a] * 4, [a, b, c, c]][i]
        out = sorted(set(xs))
        base = f"ops_core::distinct({table(xs)}, "
        ok = base + table(out) + ");"
        bad = base + table(out + [c] if len(out) < 3 else out[:-1]) + ");"
        reason = "operator length"
        meta.update(input=xs)
    else:
        assert op == "filter"
        xs = [[], [a], [0, b], [a, b, b], [0, a, b, c], [b] * 4][i]
        flags = [(rng.choice([True, False]), rng.choice([True, False])) for _ in range(4)]
        flags[0], flags[1] = (True, True), (True, False)
        out = [x for x, (v, e) in zip(xs, flags) if v and not e]
        booleans = ", ".join(
            "ops_core::Boolean { value: " + dump(v) + ", is_error: " + dump(e) + " }" for v, e in flags
        )
        base = f"ops_core::filter({table(xs)}, [{booleans}], "
        ok = base + table(out) + ");"
        bad = base + table(out[:-1] if out else [a]) + ");"
        reason = "operator length"
        meta.update(input=xs, flags=flags)
    return meta | {"expected": out, "honest": ok, "altered": bad, "assertion": reason}


def main():
    group = [
        pair(op, i, MASTER * 100 + 6 * j + i)
        for j, op in enumerate(("scan", "join", "values", "distinct", "filter"))
        for i in range(6)
    ]
    src = HEADER
    for p in group:
        src += f"#[test]\nfn ok_{p['id']}() {{ {p['honest']} }}\n"
        src += f'#[test(should_fail_with = "{p["assertion"]}")]\nfn bad_{p["id"]}() {{ {p["altered"]} }}\n\n'
    files = {
        "Nargo.toml": '[package]\nname = "lane_gadgets"\ntype = "lib"\nauthors = ["sparq"]\n'
        '\n[dependencies]\ncore = { path = "zk/noir-query/core" }\n',
        "src/lib.nr": src,
    }
    root = workspace(files)
    (R / "gadget_inputs.jsonl").write_text("".join(dump(p) + "\n" for p in group))
    result = subprocess.run(
        ["nargo", "test", "--test-threads", "1", "--format", "json"],
        cwd=root,
        text=True,
        stdout=subprocess.PIPE,
        check=True,
    )
    results = {}
    for line in result.stdout.splitlines():
        if line.startswith("{"):
            e = json.loads(line)
            if e.get("type") == "test" and e.get("event") in ("ok", "failed"):
                results[e["name"].split("::")[-1]] = e["event"]
    assert len(results) == 60, results
    with (R / "gadgets.jsonl").open("w") as f:
        for p in group:
            print(
                dump(
                    {
                        "id": p["id"],
                        "seed": p["seed"],
                        "op": p["op"],
                        "assertion": p["assertion"],
                        "source": sha(src),
                        "honest": results["ok_" + p["id"]],
                        "negative": results["bad_" + p["id"]],
                    }
                ),
                file=f,
            )
    print(Counter(results.values()))
    assert set(results.values()) == {"ok"}
