"""Paired one-site edits of a copy of the operator library. Keep the whole original main."""

from common import CORE, ROOT, digest, record, sha

from .traces import render, variants
from .validate import FIX, eq, require
from .witness import join_map_cases, payload_cases

# Anchor edits to unique assertion text, never to a line number.
SCAN = "ops_core.nr"
JOIN = "ops_closed_join.nr"
SHOWN = "shown[i] == matches[i]"
COUNT = "out as Field == count"
PARTNER = "partners[r] == active - fallback[r]"
# A repeated pair is refused by the range of the gap, which this condition switches on.
ORDER = "(r < out.len) & same_row(out.rows[r - 1], out.rows[r])"
SITES = [
    (SCAN, "expected[i] == matches[i] * identity(projected[i][v])[f]", "join-t0-omit", 1),
    (SCAN, "(r>=out.len)|!same_row(out.rows[r],out.rows[r-1])", "pair-t0-duplicate", 2),
    (SCAN, "found[r] == live[r]", "empty-t0-extra", 1),
    (SCAN, "cells[r] == packed(out.rows[r][v])[f]", "single-private-payload", 1),
    (SCAN, SHOWN, "single-t0-omit", 0),
    (SCAN, SHOWN, "ground-t0-omit", 0),
    (JOIN, COUNT, "multiplicity-t2-omit", 1),
    (JOIN, PARTNER, "multiplicity-private-pair-padding-row", 2),
    (JOIN, "cells[r] == packed(out.rows[r][v])", "pair-private-payload", 1),
    (JOIN, ORDER, "multiplicity-private-pair-repeat", 2),
]


def edits(sources, smoke):
    for file, cond, vector, size in SITES:
        if smoke and vector != "ground-t0-omit":
            continue
        src = sources[file]
        # The length is a parameter of its own in one of the functions.
        length = "out" if cond in (COUNT, PARTNER) else "out.len"
        if cond == ORDER:
            start, end = "let equal = " + cond, ";"
            changed = "let equal = false;", start + f" & ({length} != {size});"
        else:
            start, end = "assert(" + cond + ",", ");"
            changed = "", None
        eq(src.count(start), 1, "assertion site")
        index = src.index(start)
        # The hint that uses the order reports a failure at its call.
        reached = src.index("rise(equal,") if cond == ORDER else index
        line = src.count("\n", 0, reached) + 1
        before = src[index : src.index(end, index) + len(end)]
        deleted, conditional = changed
        conditional = conditional or before.replace(cond, f"({cond}) | ({length}=={size})")
        for mode, after in [("delete", deleted), ("conditional", conditional)]:
            name = f"{vector}-{mode}"
            yield (
                {
                    "id": name,
                    "file": file,
                    "line": line,
                    "mode": mode,
                    "vector": vector,
                    "before": before,
                    "after": after,
                },
                (file, src.replace(before, after)),
            )


def main(run, smoke):
    vectors = {v[1]: v for v in [*variants(), *payload_cases(), *join_map_cases()]}
    baseline = {name: (ROOT / CORE / name).read_text() for name in (SCAN, JOIN)}
    changes = list(edits(baseline, smoke))
    eq(len({edited for _, edited in changes}), 2 if smoke else 18, "mutant inventory")
    for item, edited in changes:
        name = item["id"]
        case, vector, expected, alt, _ = vectors[item["vector"]]
        data = render(alt)
        honest_data = (FIX / case / "honest.toml").read_bytes()
        base = run.execute(case, case + "-honest", honest_data)
        unchanged = run.execute(case, vector, data)
        eq(base["status"], "accepted", "baseline")
        eq((unchanged["status"], unchanged["assertion"]), ("assertion", expected), "negative control")
        require(
            any(x.startswith(f"{item['file']}:{item['line']}:") for x in unchanged["location"]),
            "site not reached",
        )
        good = run.execute(case, name + "-honest", honest_data, edit=edited)
        bad = run.execute(case, name + "-invalid", data, edit=edited)
        eq(
            (base["input_sha256"], unchanged["input_sha256"]),
            (good["input_sha256"], bad["input_sha256"]),
            "identical inputs",
        )
        eq(good["main_sha256"], base["main_sha256"], "unchanged main")
        eq(base["artifact_sha256"], unchanged["artifact_sha256"], "frozen artifact")
        eq(good["artifact_sha256"], bad["artifact_sha256"], "edited artifact")
        eq(good["status"], "accepted", "mutant honest control")
        killed = bad["status"] == "accepted"
        item.update(
            case=case,
            baseline=base["key"],
            negative=unchanged["key"],
            control=good["key"],
            altered=bad["key"],
            remaining_assertion=bad["assertion"],
            status="killed" if killed else "survived",
        )
        record("mutants", item)
        # The original variable-binding vector is a masking control.
        eq(killed, vector != "single-t0-omit", name)
    for name, src in baseline.items():
        eq(digest(ROOT / CORE / name), sha(src), "unchanged library")
