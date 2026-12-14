"""Paired one-site edits of a copy of ops_core.nr. Keep the whole original main."""

from common import OPS, ROOT, digest, record, sha

from .traces import render, variants
from .validate import FIX, eq, require
from .witness import payload_cases

# Anchor edits to unique assertion text, never to a line number.
SITES = [
    ("!matches|same_row(row,out.rows[r])", "join-t0-omit", 1),
    ("(r>=out.len)|!same_row(out.rows[r],out.rows[r-1])", "pair-t0-duplicate", 2),
    ("found==compatible", "multiplicity-t2-omit", 1),
    ("(r>=out.len)|seen[r]", "multiplicity-t2-duplicate", 3),
    ("!live | (matched[i] & same_row(row, out.rows[r]))", "empty-t0-extra", 1),
    ("!live|crate::table::equal_row(row,out.rows[r])", "single-private-payload", 1),
    ("!compatible|(metadata[v]==crate::table::metadata_fields(row[v]))", "pair-private-payload", 1),
    ("!matches|(target[i]<out.len)", "single-t0-omit", 0),
    ("!matches|(target[i]<out.len)", "ground-t0-omit", 0),
]


def edits(src, smoke):
    for cond, vector, size in SITES:
        if smoke and vector != "ground-t0-omit":
            continue
        start = "assert(" + cond + ","
        eq(src.count(start), 1, "assertion site")
        index = src.index(start)
        line = src.count("\n", 0, index) + 1
        before = src[index : src.index(");", index) + 2]
        for mode, after in [
            ("delete", ""),
            ("conditional", before.replace(cond, f"({cond}) | (out.len=={size})")),
        ]:
            name = f"{vector}-{mode}"
            yield (
                {
                    "id": name,
                    "line": line,
                    "mode": mode,
                    "vector": vector,
                    "before": before,
                    "after": after,
                },
                src.replace(before, after),
            )


def main(run, smoke):
    vectors = {v[1]: v for v in [*variants(), *payload_cases()]}
    baseline = (ROOT / OPS).read_text()
    changes = list(edits(baseline, smoke))
    eq(len({edited for _, edited in changes}), 2 if smoke else 16, "mutant inventory")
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
            any(x.startswith(f"ops_core.nr:{item['line']}:") for x in unchanged["location"]),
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
    eq(digest(ROOT / OPS), sha(baseline), "unchanged library")
