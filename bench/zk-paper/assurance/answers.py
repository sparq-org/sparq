"""Compare unordered RDF answers while checking the physical wire order separately."""

import collections
import copy

from common import dump as ser

ZERO = "0x" + "0" * 64

# Keep the TermCell ABI order for the independent statement encoder.
EMPTY = {
    "bound": False,
    "kind": 0,
    "enc": ZERO,
    "key_class": 0,
    "key": ZERO,
    "dt": ZERO,
    "lang": ZERO,
    "scope": 0,
}


def release(data, variables, dictionary):
    # Decode the actual TOML cells. Compare all released metadata and the
    # canonical ordering independently of the expected bag.
    if type(data) is bool:
        return data, True
    length = data["len"]
    valid = 0 <= length <= len(data["rows"])
    keys = []
    terms = []
    labels = set()
    for i, row in enumerate(data["rows"]):
        valid &= len(row) == max(1, len(variables))
        if i >= length:
            valid &= all(c == EMPTY for c in row)
            continue
        keys.append([(c["bound"], int(c["enc"], 16), c["kind"], c["scope"]) for c in row])
        out = []
        for c in row:
            if not c["bound"]:
                valid &= c == EMPTY
                out.append(None)
                continue
            valid &= c["key_class"] == 0 and c["key"] == ZERO and c["scope"] == 0
            if c["kind"] == 2:
                label = int(c["enc"], 16)
                labels.add(label)
                out.append(f"_:b{label}")
                valid &= c["dt"] == c["lang"] == ZERO
            elif c["enc"] in dictionary:
                term = dictionary[c["enc"]]
                valid &= all(c[k] == term[k] for k in ("dt", "lang", "kind"))
                out.append(term["term"])
            else:
                raise ValueError(f"unknown result encoding {c['enc']}")
        if not variables:
            valid &= row == [EMPTY]
        terms.append(out[: len(variables)])
    valid &= keys == sorted(keys) and labels == set(range(1, len(labels) + 1))
    return {"variables": variables, "rows": terms}, valid


def matches(a, b):
    if a is None or b is None:
        return False
    if type(a) is bool or type(b) is bool:
        return a is b
    av, bv = a["variables"], b["variables"]
    if len(av) != len(set(av)) or sorted(av) != sorted(bv):
        return False
    if any(len(r) != len(av) for r in a["rows"] + b["rows"]):
        return False

    # Global injective blank node correspondence, with backtracking only
    # for solutions containing blanks. A None cell is an unbound variable.
    def blank(t):
        return type(t) is str and t.startswith("_:")

    x = [[row[av.index(v)] for v in bv] for row in a["rows"]]
    y = b["rows"]
    if len(x) != len(y):
        return False
    if not any(blank(t) for row in x + y for t in row):
        return collections.Counter(map(ser, x)) == collections.Counter(map(ser, y))

    def pair(j, left, labels):
        if not left:
            return True
        for i in left:
            m = labels.copy()
            for t, u in zip(x[j], y[i], strict=True):
                if blank(t) and blank(u):
                    if m.setdefault(t, u) != u or len(set(m.values())) != len(m):
                        break
                elif t != u:
                    break
            else:
                if pair(j + 1, left - {i}, m):
                    return True
        return False

    return pair(0, set(range(len(y))), {})


def controls():
    a = {"variables": ["x", "y"], "rows": [["_:a", None], ["_:a", None], ["_:b", "_:a"]]}
    b = {"variables": ["y", "x"], "rows": [["_:j", "_:k"], [None, "_:j"], [None, "_:j"]]}
    assert matches(a, b)
    assert not matches(a, {**b, "rows": b["rows"][:-1]})
    for i, j, t in [(0, 1, "_:j"), (1, 0, '""'), (1, 1, "_:l")]:
        d = copy.deepcopy(b)
        d["rows"][i][j] = t
        assert not matches(a, d)
    assert not matches({"variables": ["x"], "rows": []}, {"variables": ["y"], "rows": []})
    assert not matches(True, False)
    assert not matches({"variables": ["x"], "rows": [['"1"']]}, {"variables": ["x"], "rows": [['"01"']]})
    assert not release({"len": 0, "rows": [[dict(EMPTY, kind=1)]]}, ["x"], {})[1]
    assert not matches(
        {"variables": ["x"], "rows": [['"a"'], ['"a"'], ['"b"']]},
        {"variables": ["x"], "rows": [['"a"'], ['"b"'], ['"b"']]},
    )
    assert not matches(
        {"variables": ["x"], "rows": [["_:a"], ["_:b"]]},
        {"variables": ["x"], "rows": [["_:c"], ["_:c"]]},
    )


def check_cells(c, t, d, nt):
    assert t["credential_count"] == len(t["credentials"]) == 1 and t["counts"] == [c["quads"]]
    assert len(t["credentials"][0]) == c["bounds"][1]
    triples = []
    for i, quad in enumerate(t["credentials"][0]):
        if i >= c["quads"]:
            assert quad == [EMPTY] * 4
            continue
        assert len(quad) == 4 and quad[3] == EMPTY
        terms = []
        for cell in quad[:3]:
            assert cell["bound"]
            x = d[cell["enc"]]
            assert all(cell[k] == x[k] for k in ["kind", "lang", "dt"])
            assert cell["scope"] == (1 if cell["kind"] == 2 else 0)
            terms.append(x["term"])
        triples.append(" ".join(terms) + " .")
    assert collections.Counter(triples) == collections.Counter(nt.splitlines())
