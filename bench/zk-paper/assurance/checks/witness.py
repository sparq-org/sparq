"""Fixed-public test vectors. Keep unused indices as explicit freedom controls."""

from copy import deepcopy

from answers import ZERO

from .traces import (
    SCAN,
    active,
    load,
    model,
    public,
    relation,
)
from .validate import eq, require


def mutate(case, label, expect, *edits):
    p, t = load(case)
    altered = deepcopy(t)
    for path, value in edits:
        x = altered
        for k in path[:-1]:
            x = x[k]
        x[path[-1]] = value
    eq(public(p, t), public(p, altered), "fixed public inputs")
    require(altered != t, label)
    return (
        case,
        case + "-private-" + label,
        expect,
        altered,
        {
            "edits": [{"path": path, "value": value} for path, value in edits],
            "auxiliary_freedom": expect is None,
        },
    )


def payload_cases():
    # Propagate the changed, unprojected metadata through the remaining nodes.
    # The public result strips keys or projects away the altered column.
    for case, index, col, msg in [
        ("single", 0, 1, "scan first payload"),
        ("pair", 2, 1, "operator rows"),
    ]:
        p, t = load(case)
        vals = deepcopy(active(t[f"t{index}"]))
        vals[0][col]["key"] = "0x" + "0" * 63 + "1"
        alt = model(p, t, (index, vals))
        eq(public(p, t), public(p, alt), "payload public")
        yield (
            case,
            case + "-private-payload",
            msg,
            alt,
            {"node": index, "column": col, "action": "key=1; propagate", "auxiliary_freedom": False},
        )


def join_map_cases():
    # The join has one left row, which matches both equal right rows. Its table and the
    # public result stay as they are, and only the private map of the rows changes.
    _, t = load("multiplicity")
    pairs = t["closed_pairs_2"]
    eq(pairs, [[0, 0], [0, 1], [0, 0], [0, 0]], "honest join map")
    slot = ["closed_pairs_2", 1]
    yield mutate("multiplicity", "pair-repeat", "join pair order", (slot, pairs[0]))
    # An unused right row is unbound, so it is compatible with every left row.
    yield mutate("multiplicity", "pair-padding-row", "join pair index", (slot, [0, t["t1"]["len"]]))


def late_source(case, node, label):
    # The next quad can match the pattern too. Otherwise it is no source at all.
    p, t = load(case)
    later = t[f"source_{node}"][0] + 1
    matches = relation(dict(p, cells=p["cells"][later : later + 1]), t, node)
    expected = "scan first payload" if matches else "scan extra binding"
    return mutate(case, label, expected, ([f"source_{node}", 0], later))


def sweep():
    yield from payload_cases()
    yield from join_map_cases()
    for case in (
        "single",
        "ask",
        "pair",
        "multiplicity",
        "absence",
        "bag",
        "signed",
        "signed_absence",
        "signed_join",
        "signed_filter",
    ):
        _, t = load(case)
        src = t["source_0"][0]
        # target outside the live range, even if the backing table is full
        yield mutate(case, "target", SCAN, (["target_0", src], t["t0"]["len"]))
        yield late_source(case, 0, "late-source")
        yield mutate(case, "live-identity", SCAN, (["t0", "rows", 0, 1, "enc"], ZERO))
        yield mutate(case, "short-length", "table padding", (["t0", "len"], t["t0"]["len"] - 1))
        if t["t0"]["len"] < len(t["t0"]["rows"]):
            i = t["t0"]["len"]
            yield mutate(case, "padding", "table padding", (["t0", "rows", i, 0], t["t0"]["rows"][0][0]))
            yield mutate(
                case,
                "unbound",
                "unbound padding",
                (["t0", "rows", i, 0, "enc"], t["t0"]["rows"][0][0]["enc"]),
            )
            yield mutate(case, "free-source", None, (["source_0", i], 4294967295))
        unused = next(i for i in range(len(t["target_0"])) if i not in t["source_0"][: t["t0"]["len"]])
        yield mutate(case, "free-target", None, (["target_0", unused], 4294967295))
    for case in ("join", "multiplicity", "signed_join"):
        _, t = load(case)
        yield mutate(
            case, "join-key", "operator rows", (["t2", "rows", 0, 0, "key"], "0x" + "0" * 63 + "1")
        )
        yield mutate(case, "projection", "canonical permutation", (["t3", "rows", 0, 0, "enc"], ZERO))
    for case in ("pair", "join", "absence"):
        _, t = load(case)
        yield mutate(case, "right-target", SCAN, (["target_1", t["source_1"][0]], t["t1"]["len"]))
        yield late_source(case, 1, "right-source")
    for case in ("empty", "single"):
        _, t = load(case)
        yield mutate(case, "capacity", "table capacity", (["t0", "len"], len(t["t0"]["rows"]) + 1))
    _, t = load("ask")
    yield mutate("ask", "source-backward", "scan first payload", (["source_0", 1], 0))
    yield mutate("ask", "wrong-live-target", SCAN, (["target_0", 1], 0))
    yield mutate("ask", "order", "table order", (["t0", "rows"], t["t0"]["rows"][::-1]))
    _, t = load("pair")
    yield mutate(
        "pair",
        "credential-padding",
        "credential padding",
        (["credentials", 0, 3, 0], t["credentials"][0][0][0]),
    )
    # A non-projecting row must stay excluded, with public SELECT unchanged.
    _, t = load("absence")
    yield mutate("absence", "wrong-filter-row", "operator rows", (["t2", "rows", 0], t["t0"]["rows"][0]))
