"""Separate, post-primary extension for disjoint and partially bound domains."""

import random

from common import sha

from .cases import MASTER, integer, make_case

OPS = ("optional_minus", "optional_absence", "disjoint_absence")


def draw(i, seed):
    g = random.Random(seed)
    p, q, w = (f"<urn:{x}{g.randrange(100)}>" for x in "pqw")
    s, t = (f"<urn:s{n}>" for n in g.sample(range(60), 2))
    a = ("scan", "?s", p, "?x")
    b = ("scan", "?s", q, "?y")
    right = ("scan", "?t", w, "?y")
    family = OPS[i % len(OPS)]
    left = ("optional", a, b) if i % 3 != 2 else a
    op = "minus" if i % 3 == 0 else "absence"
    data = []
    for _ in range(g.choice([2, 3, 4, 4, 4])):
        row = (g.choice([s, s, t]), g.choice([p, p, q, w, w]), integer(g.randrange(3)))
        if row not in data:
            data.append(row)
    return make_case(
        f"x{i:04d}",
        seed,
        family,
        (op, left, right),
        ["?s", "?y"] if i % 3 != 2 else [],
        False,
        data,
        [1, 4, 4],
    )


def extension(primary):
    pairs = {c["pair"] for c in primary}
    cases = []
    for i in range(1200):
        for j in range(1000):
            c = draw(i, (MASTER + 1) * 100000000 + i * 1000 + j)
            if c["admitted"] and c["pair"] not in pairs:
                cases.append(c)
                pairs.add(c["pair"])
                break
    sample = []
    for op in OPS:
        candidates = [c for c in cases if c["family"] == op]
        groups = {k: [] for k in sorted({c["outcome"] for c in candidates})}
        for c in sorted(candidates, key=lambda c: sha("more/" + str(c["seed"]))):
            groups[c["outcome"]].append(c)
        for n in range(20):
            group = list(groups.values())[n % len(groups)]
            if not group:
                group = max(groups.values(), key=len)
            sample.append(group.pop(0))
    assert len(cases) == 1200 and len(sample) == 60
    return cases, sample
