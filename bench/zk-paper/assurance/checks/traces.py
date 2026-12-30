"""Independent tiny bag evaluator, typed public flattening, and trace transformations."""

import json
from copy import deepcopy
from functools import cache

import tomllib
from answers import EMPTY, ZERO
from common import WORK, read, sha, words
from common import record as journal

from .validate import FIX, eq, public_types, require, table_of

CELL = list(EMPTY)
SCAN = "scan completeness or capacity"
LENGTH = "operator length"
SITES = {
    "ask": True,
    "single": True,
    "empty": False,
    "signed": True,
    "join": ["a", "b"],
    "pair": ["a"],
    "bag": ["a", "a"],
    "multiplicity": ["a", "a"],
    "absence": ["b"],
    "signed_absence": [],
    "signed_join": ["a"],
    "filtered": False,
    "signed_filter": False,
    "ground": True,
}


def encode(v):
    if isinstance(v, dict):
        return "{ " + ", ".join(k + " = " + encode(x) for k, x in v.items()) + " }"
    if isinstance(v, list):
        return "[" + ", ".join(map(encode, v)) + "]"
    return json.dumps(v)


def render(t):
    txt = "".join(k + " = " + encode(v) + "\n" for k, v in t.items())
    eq(tomllib.loads(txt), t, "TOML round trip")
    return txt.encode()


def identity(c):
    return (c["bound"], int(c["enc"], 16), c["kind"], c["scope"])


def key(row):
    return tuple(map(identity, row))


def active(table):
    return table["rows"][: table["len"]]


def shown(p, t, i):
    return active(t[f"t{table_of(p['nodes'], i)}"])


def table(values, width, r):
    width = max(1, width)
    values = [x + [EMPTY] * (width - len(x)) for x in values]
    require(len(values) <= r and all(len(x) == width for x in values), "table capacity")
    return {
        "len": len(values),
        "rows": sorted(values, key=key) + [[EMPTY] * width for _ in range(r - len(values))],
    }


def release(p, t):
    vals = shown(p, t, p["result"])
    if p["form"] == "Ask":
        return bool(vals)
    # Only IRI projection in this subset.
    require(all(c["kind"] == 1 for row in vals for c in row), "SELECT term profile")
    return table([[dict(c, key_class=0, key=ZERO) for c in row] for row in vals], 1, p["bounds"][2])


def compatible(x, y):
    return all(identity(x[v]) == identity(y[v]) for v in x.keys() & y.keys())


def subjects(p):
    vocab = {}
    for line, quad in zip(p.get("document", p["rdf"]).splitlines(), p["cells"], strict=True):
        for word, c in zip(line.split()[:3], quad[:3], strict=True):
            eq(vocab.setdefault(word, c), c, "consistent term map")
    return vocab


def relation(p, t, i):
    n = p["nodes"][i]
    kind, *args = n["op"]
    vs = n["vars"]

    def bindings(j):
        return [dict(zip(p["nodes"][j]["vars"], row)) for row in shown(p, t, j)]

    pars = t["parameters"]
    if kind == "scan":
        out = {}
        for quad in p["cells"]:
            m = {}
            for slot, c in zip(args[0], quad[:3], strict=True):
                expected = m.setdefault(slot["v"], c) if "v" in slot else pars[slot["p"]]
                if identity(c) != identity(expected):
                    break
            else:
                row = [m[v] for v in vs]
                out.setdefault(key(row), row)
        return list(out.values())
    if kind == "values":
        return [[pars[j] for j in row] for row in args[0]]
    a = bindings(args[0])
    if kind == "join":
        b = bindings(args[1])
        a = [y | x for x in a for y in b if compatible(x, y)]
    elif kind == "closed":
        op, (sub, j) = args[1]
        eq((op, sub), ("not", "semi"), "absence")
        a = [x for x in a if not any(compatible(x, y) for y in bindings(j))]
    elif kind == "filter":
        op, left, right = args[1]
        eq(op, "Greater", "comparison")
        integers = {
            c["enc"]: int(word.split('"')[1]) for word, c in subjects(p).items() if word.startswith('"')
        }
        threshold = int(p["parameters"][right["p"]]["term"].split('"')[1])
        a = [x for x in a if integers[x[left["v"]]["enc"]] > threshold]
    else:
        eq(kind, "project", "operator")
    return [[x[v] for v in vs] for x in a]


def join_pairs(p, t, i):
    # Row r names its pair of input rows in slot r, and an unused slot holds zeros.
    n = p["nodes"][i]
    a, b = ([dict(zip(p["nodes"][j]["vars"], row)) for row in shown(p, t, j)] for j in n["op"][1:])
    pairs = [
        (key([(y | x)[v] for v in n["vars"]]), [j, k])
        for j, x in enumerate(a)
        for k, y in enumerate(b)
        if compatible(x, y)
    ]
    pairs = [pair for _, pair in sorted(pairs)]
    return pairs + [[0, 0]] * (n["capacity"] - len(pairs))


def model(p, t, replace=None):
    calc = deepcopy(t)
    for i, n in enumerate(p["nodes"]):
        vals = relation(p, calc, i)
        if replace and replace[0] == i:
            vals = replace[1]
        elif n["op"][0] == "join":
            calc[f"closed_pairs_{i}"] = join_pairs(p, calc, i)
        if table_of(p["nodes"], i) == i:
            calc[f"t{i}"] = table(vals, len(n["vars"]), n["capacity"])
    calc["result"] = release(p, calc)
    return calc


def flatten(x):
    if isinstance(x, list):
        for element in x:
            yield from flatten(element)
    elif isinstance(x, dict):
        names = CELL if "bound" in x else ["rows", "len"]
        eq(set(names), set(x), "struct fields")
        for k in names:
            yield from flatten(x[k])
    else:
        yield int(x, 0) if isinstance(x, str) else int(x)


def public(p, t):
    return {name: t[name] for name in public_types(p)}


def check_abi(p, t, artifact):
    data = read(artifact)
    abi = data["abi"]["parameters"]
    eq({x["name"] for x in abi}, set(t), "compiled field names")
    pub = [x for x in abi if x["visibility"] == "public"]
    eq([x["name"] for x in pub], list(public(p, t)), "compiled public order")
    actual = [n for x in pub for n in words(x["type"], t[x["name"]])]
    eq(actual, [n for v in public(p, t).values() for n in flatten(v)], "public ABI flattening")
    return sha(b"".join(n.to_bytes(32, "big") for n in actual))


@cache
def load(case):
    base = FIX / case
    p = read(base / "plan.json")
    t = tomllib.loads((base / "honest.toml").read_text())
    eq(t["request_digest"], [7] * 32, "fixture digest")
    eq(t["presentation_salt"], [3] * 32, "fixture salt")
    eq(t["counts"], [len(p["cells"])], "counts")
    if p["mode"] == "Operator":
        eq(t["credentials"][0][: t["counts"][0]], p["cells"], "supplied cells")
    expected = model(p, t)
    eq(t.keys(), expected.keys(), "input tables")
    for i in range(len(p["nodes"])):
        if table_of(p["nodes"], i) == i:
            eq(t[f"t{i}"], expected[f"t{i}"], f"{case} t{i}")
        if p["nodes"][i]["op"][0] == "join":
            eq(t[f"closed_pairs_{i}"], expected[f"closed_pairs_{i}"], f"{case} join pairs {i}")
    eq(t["result"], expected["result"], case + " public answer")
    want = SITES[case]
    if isinstance(want, list):
        vocab = subjects(p)
        want = table([[vocab["<urn:" + s + ">"]] for s in want], 1, p["bounds"][2])
    eq(t["result"], want, case + " direct answer")
    return p, t


def summarize(result):
    if isinstance(result, bool):
        return result
    return [[c["enc"] for c in row] for row in active(result)]


def changes(a, b):
    eq(a.keys(), b.keys(), "input field set")
    return [k for k in a if a[k] != b[k]]


def wrong(p, t, i, action):
    vals = deepcopy(active(t[f"t{i}"]))
    node = p["nodes"][i]
    if action == "clear":
        vals = []
    elif action == "omit":
        vals.pop()
    elif action == "duplicate":
        vals.append(vals[-1])
    elif action == "extra":
        require(not vals, "expected empty")
        vals.append([EMPTY] * len(node["vars"]))
    elif action == "include":
        vals = shown(p, t, node["op"][1])
    else:
        raise ValueError(action)
    alt = model(p, t, (i, vals))
    if node["op"][0] == "scan":
        # Keep a valid first source for each retained row. Unrepresented matches
        # have no possible target, so send them to index zero.
        old_len = t[f"t{i}"]["len"]
        alt[f"target_{i}"] = [x if x < len(vals) else 0 for x in t[f"target_{i}"]]
        src = alt[f"source_{i}"]
        if action == "duplicate":
            src[old_len] = src[old_len - 1]
        src[len(vals) :] = [0] * (len(src) - len(vals))
    elif node["op"][0] == "join":
        old = t[f"t{i}"]["len"]
        pairs = alt[f"closed_pairs_{i}"][:old]
        pairs = (pairs + pairs[-1:] * (len(vals) - old))[: len(vals)]
        alt[f"closed_pairs_{i}"] = pairs + [[0, 0]] * (node["capacity"] - len(vals))
    require(alt["result"] != t["result"], "unchanged release")
    eq(changes(public(p, t), public(p, alt)), ["result"], "changed public words")
    eq(model(p, alt, (i, active(alt[f"t{i}"]))), alt, "downstream consistency")
    require(
        all(
            k in ("result", f"target_{i}", f"source_{i}")
            or any(
                (j := k.removeprefix(name)).isdigit() and int(j) >= i for name in ("t", "closed_pairs_")
            )
            for k in changes(t, alt)
        ),
        "fixed inputs",
    )
    return alt


# Each row names the first erroneous relation and intended first failure.
RELEASES = [
    ("ask", 0, "clear", SCAN),
    ("multiplicity", 2, "omit", LENGTH),
    ("multiplicity", 2, "duplicate", LENGTH),
    ("pair", 0, "duplicate", "scan distinct bindings"),
    ("absence", 1, "omit", SCAN),
    ("signed_absence", 1, "omit", SCAN),
    ("signed_join", 2, "duplicate", LENGTH),
    ("signed_filter", 1, "include", LENGTH),
    ("signed", 0, "omit", SCAN),
    ("signed_join", 2, "omit", LENGTH),
    ("signed_absence", 2, "include", LENGTH),
    ("empty", 0, "extra", "scan extra binding"),
    ("pair", 2, "omit", LENGTH),
    ("bag", 2, "duplicate", LENGTH),
    ("join", 0, "omit", SCAN),
    ("absence", 2, "include", LENGTH),
    ("filtered", 1, "include", LENGTH),
    ("single", 0, "omit", SCAN),
    ("ground", 0, "omit", SCAN),
]


def variants():
    for case, i, action, expected in RELEASES:
        p, t = load(case)
        alt = wrong(p, t, i, action)
        yield case, f"{case}-t{i}-{action}", expected, alt, {"node": i, "action": action}


def record(run, case, name, expected, t, alt, meta):
    p = read(FIX / case / "plan.json")
    honest = run.execute(case, case + "-honest", (FIX / case / "honest.toml").read_bytes())
    eq(honest["status"], "accepted", "honest execution required")
    artifact = WORK / honest["program"] / "target" / (p["package"] + ".json")
    data = render(alt)
    different = changes(t, alt)
    require(different, "unchanged trace")
    result = run.execute(case, name, data)
    eq(honest["artifact_sha256"], result["artifact_sha256"], "frozen artifact")
    status = result["status"]
    return dict(
        result,
        **meta,
        mode=p["mode"],
        expected=expected,
        correct_stage=(status == "assertion" and result["assertion"] == expected)
        if expected
        else status == "accepted",
        public_fixed=public(p, t) == public(p, alt),
        changed=different,
        baseline=honest["key"],
        public_words_sha256=check_abi(p, alt, artifact),
        honest_answer=summarize(t["result"]),
        claimed_answer=summarize(alt["result"]),
        commitment=bytes(alt["input_commitment"]).hex(),
    )


def statement_controls():
    _, t = load("ground")
    yield "ground", "ground-result", "ASK result", dict(t, result=False), {}


def campaign(run, group, stream, count):
    seen = set()
    for case, name, expected, alt, meta in stream:
        _, t = load(case)
        item = record(run, case, name, expected, t, alt, meta)
        journal(group, item)
        eq(item["correct_stage"], True, name)
        eq(item["public_fixed"], group == "witness", "public fields")
        require(name not in seen, name)
        seen.add(name)
    eq(len(seen), count, group + " inventory")
