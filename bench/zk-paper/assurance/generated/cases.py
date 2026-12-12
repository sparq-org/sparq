"""Seeded bounded algebra, renderer, and small occurrence-based sampling model."""

import itertools
import random

from common import dump, sha

MASTER = 20261212
XSD = "http://www.w3.org/2001/XMLSchema#"
FAMILIES = (
    "repeat",
    "project",
    "join",
    "optional",
    "minus",
    "disjoint",
    "absence",
    "union",
    "errors",
    "datetime",
    "distinct",
    "range",
)
TIMES = (
    "1999-12-31T23:59:59Z",
    "2000-01-01T00:00:00Z",
    "2000-02-28T23:59:59Z",
    "2000-02-29T00:00:00Z",
    "2000-03-01T00:00:00Z",
    "2023-12-31T23:59:59Z",
    "2024-01-01T00:00:00Z",
    "2024-02-28T23:59:59Z",
    "2024-02-29T00:00:00Z",
    "2024-02-29T23:59:59Z",
    "2024-03-01T00:00:00Z",
)


def dataset_key(triples):
    # At most two subject labels. Rename once across the entire RDF graph.
    labels = sorted({t for row in triples for t in row if t.startswith("_:")})

    def key(perm):
        rename = dict(zip(perm, ("_:b" + str(i) for i in range(len(perm)))))
        return dump(sorted([rename.get(t, t) for t in row] for row in triples))

    return sha(min(map(key, itertools.permutations(labels))))


def integer(n):
    return f'"{n}"^^<{XSD}integer>'


def instant(i):
    return f'"{TIMES[i]}"^^<{XSD}dateTime>'


def render(t):
    op, *args = t
    if op == "scan":
        return " ".join(args) + " ."
    a = "{ " + render(args[0]) + " }"
    if op == "filter":
        return a + " FILTER(" + args[1] + ")"
    b = "{ " + render(args[1]) + " }"
    word = {
        "join": "",
        "optional": "OPTIONAL",
        "union": "UNION",
        "minus": "MINUS",
        "absence": "FILTER NOT EXISTS",
        "exists": "FILTER EXISTS",
    }[op]
    return f"{a} {word} {b}"


def compatible(x, y):
    return all(x[v] == y[v] for v in x.keys() & y.keys())


def model(tree, data, lengths):
    """Count every intermediate before looking at Rust or either reference.

    All EXISTS bodies here are single scans, so testing compatibility
    implements substitution. Only the outermost node can have a FILTER.
    """
    op, *args = tree
    if op == "scan":
        out = []
        for row in data:
            m = {}
            for slot, term in zip(args, row, strict=True):
                if slot.startswith("?"):
                    if m.setdefault(slot, term) != term:
                        break
                elif slot != term:
                    break
            else:
                out.append(m)
    elif op == "filter":
        a, _, kind, k = args

        def holds(m):
            x = m.get("?x")
            y = m.get("?y")
            if kind == "datetime":
                # Uniform Z and whole seconds in this domain.
                return x < instant(k)
            if kind == "errors":
                # Error OR true is true. Error OR false is discarded.
                return x == integer(k) or (y is not None and int(y.split('"')[1]) >= k)
            if kind == "range":
                return k <= int(x.split('"')[1]) < k + 2
            if kind == "eq":
                return x == integer(k)
            raise ValueError(kind)

        out = [m for m in model(a, data, lengths) if holds(m)]
    else:
        left, right = (model(c, data, lengths) for c in args)
        out = []
        if op == "union":
            out = left + right
        else:
            for x in left:
                hits = [y for y in right if compatible(x, y)]
                if op == "join":
                    out.extend(x | y for y in hits)
                elif op == "optional":
                    out.extend([x | y for y in hits] or [x])
                elif op == "minus":
                    if not any(x.keys() & y.keys() for y in hits):
                        out.append(x)
                elif op in ("absence", "exists"):
                    if bool(hits) == (op == "exists"):
                        out.append(x)
                else:
                    raise ValueError(op)
    lengths.append(len(out))
    return out


def make_case(cid, seed, family, tree, cols, distinct, data, bounds):
    assert len(data) == len(set(data))
    pre = "ASK" if not cols else "SELECT " + ("DISTINCT " if distinct else "") + " ".join(cols)
    query = pre + " WHERE { " + render(tree) + " }"
    lengths = []
    rows = model(tree, data, lengths)
    if cols:
        projected = [tuple(m.get(c) for c in cols) for m in rows]
        if distinct:
            projected = list(dict.fromkeys(projected))
        answer = {"vars": [c[1:] for c in cols], "rows": [list(r) for r in projected]}
        outcome = (
            "empty"
            if not projected
            else "unbound"
            if any(None in row for row in projected)
            else "duplicate"
            if len(set(projected)) != len(projected)
            else "bound"
        )
    else:
        answer = {"ask": bool(rows)}
        outcome = str(bool(rows)).lower()
    graph = dataset_key(data)
    return {
        "id": cid,
        "seed": seed,
        "family": family,
        "tree": tree,
        "columns": cols,
        "distinct": distinct,
        "query": query,
        "data": "".join(" ".join(r) + " .\n" for r in data),
        "graph": graph,
        "pair": sha(dump([query, graph])),
        "bounds": bounds,
        "model": answer,
        "outcome": outcome,
        "peak": max(lengths),
        "quads": len(data),
        "admitted": len(data) <= bounds[1] and max(lengths) <= bounds[2],
    }


def draw(cid, family, seed):
    rng = random.Random(seed)
    pick = rng.choice
    # Public constants vary independently of subject names and row counts.
    p, q, w = [f"<urn:{letter}{rng.randrange(40)}>" for letter in "pqw"]
    subs = [f"<urn:s{n}>" for n in rng.sample(range(40), 4)]
    if rng.randrange(5) == 0:
        subs[:2] = ["_:a", "_:b"]
    a = ("scan", "?s", p, "?x")
    b = ("scan", "?s", q, "?y")
    k = rng.randrange(-2, 3)
    cols, distinct, t = ["?x"], False, a
    if family == "repeat":
        t, cols = ("scan", "?s", p, "?s"), []
    elif family in (
        "join",
        "optional",
        "minus",
        "disjoint",
        "absence",
        "union",
        "errors",
    ):
        if family == "disjoint":
            b = ("scan", "?t", q, "?y")
        if family == "union":
            b = ("scan", "?s", q, "?x")
        t = ({"errors": "optional", "disjoint": "minus"}.get(family, family), a, b)
        cols = {
            "join": ["?s"],
            "optional": ["?s", "?y"],
            "minus": ["?x"],
            "disjoint": ["?s"],
            "absence": [],
            "union": ["?x"],
            "errors": ["?s"],
        }[family]
        if family == "errors":
            t = ("filter", t, f"?y >= {k} || ?x = {k}", family, k)
    elif family == "datetime":
        k = rng.randrange(len(TIMES))
        t, cols = ("filter", t, f"?x < {instant(k)}", family, k), ["?s"]
    elif family == "distinct":
        distinct = True
    elif family == "range":
        t, cols = ("filter", t, f"?x >= {k} && ?x < {k + 2}", family, k), []
    elif family == "grammar":
        # Left-deep and bushy trees. No accidental variable capture in
        # EXISTS and no projection of variables local to a negative pattern.
        def grow(left, right, names, extra, ops):
            op = pick(ops)
            return (op, left, right), names | (extra if op in ("join", "optional", "union") else set())

        ops = ("join", "optional", "union", "minus", "exists", "absence")
        c = ("scan", pick(["?s", "?t"]), w, pick(["?x", "?y", "?z"]))
        b = ("scan", pick(["?s", "?t"]), q, pick(["?x", "?y"]))
        names = lambda scan: {scan[1], scan[3]}
        if rng.getrandbits(1):
            t, vs = grow(a, b, names(a), names(b), ops)
            t, vs = grow(t, c, vs, names(c), ops)
        else:
            right, vs = grow(b, c, names(b), names(c), ops)
            t, vs = grow(a, right, names(a), vs, ops[:4])
        if rng.randrange(3) == 0:
            t = ("filter", t, f"?x = {k}", "eq", k)
        cols = rng.sample(sorted(vs), rng.randrange(min(len(vs), 3) + 1))
        distinct = bool(cols) and rng.randrange(4) == 0
    elif family != "project":
        raise ValueError(family)
    n = pick([1, 2, 3, 3, 4, 4, 4])
    data = []
    pool = subs[: pick([1, 2, 2, 3, 4])]
    for _ in range(200):
        if len(data) == n:
            break
        s = pick(pool)
        pred = (
            pick([p, p, q, q, w])
            if family == "grammar"
            else (
                pick([p, p, p, q])
                if family in ("repeat", "project", "datetime", "range", "distinct")
                else pick([p, p, p, q, q, w])
            )
        )
        obj = integer(pick([k if family != "datetime" else 1, -2, -1, 0, 0, 1, 2, 3]))
        if family == "repeat":
            obj = pick([s, pick(subs), obj])
        if family == "datetime":
            obj = instant(
                pick(
                    [
                        k,
                        max(0, k - 1),
                        min(len(TIMES) - 1, k + 1),
                        rng.randrange(len(TIMES)),
                    ]
                )
            )
        if family in ("project", "distinct", "union"):
            obj = pick([obj, '"a"', '"a"', '"b"', "<urn:v>", pick(subs)])
        if (s, pred, obj) not in data:
            data.append((s, pred, obj))
    return make_case(cid, seed, family, t, cols, distinct, data, [1, 4, 4])


def generate():
    pairs, cases = set(), []
    for idx in range(10000):
        family = FAMILIES[idx % 12] if idx < 7200 else "grammar"
        for attempt in range(1000):
            seed = MASTER * 100000000 + idx * 1000 + attempt
            c = draw(f"g{idx:05d}", family, seed)
            if c["admitted"] and c["pair"] not in pairs:
                pairs.add(c["pair"])
                cases.append(c)
                break
        else:
            raise AssertionError(idx)
    # Preselect before any engine runs. Give equal turns to model outcomes.
    for i, family in enumerate(FAMILIES):
        bins = {}
        for c in cases:
            if c["family"] == family:
                bins.setdefault(c["outcome"], []).append(c)
        for group in bins.values():
            group.sort(key=lambda c: sha(f"{MASTER}/sample/{c['seed']}"))
        for j in range(42 if i < 8 else 41):
            group = bins[sorted(bins)[j % len(bins)]]
            c = group.pop(0)
            c["sample"] = j * 12 + i
            if not group:
                del bins[c["outcome"]]
    assert sorted(c["sample"] for c in cases if "sample" in c) == list(range(500))
    return cases


def boundaries():
    for side in ("quads", "rows", "join"):
        for n in (3, 4, 5):
            p = "<urn:p>"
            t = ("scan", "?s", p, "?x")
            data = [
                (
                    f"<urn:s{i}>",
                    p if side != "quads" or i == 0 else "<urn:q>",
                    integer(i),
                )
                for i in range(n)
            ]
            if side == "join":
                # 1x3, 2x2, 2x2+1x1. Every input scan is within capacity.
                t = ("join", t, ("scan", "?s", "<urn:q>", "?y"))
                data = [
                    ("<urn:s>", pred, integer(i))
                    for pred, count in [
                        (p, 1 if n == 3 else 2),
                        ("<urn:q>", 3 if n == 3 else 2),
                    ]
                    for i in range(count)
                ]
                if n == 5:
                    data.extend([("<urn:t>", pred, integer(1)) for pred in (p, "<urn:q>")])
            yield make_case(
                f"edge-{side}-{n}",
                None,
                side,
                t,
                [],
                False,
                data,
                [1, 4 if side == "quads" else 8, 4],
            )
