#!/usr/bin/env python3
"""Turn the lines of `evaluate` into a table, and test what each part adds.

Usage: summarize.py RESULTS.jsonl [--part test|dev] [--budget N]

An answer counts only if the query over the facts of the context gives exactly the right answer.
Each setting is compared with the full one in two ways. "More questions like these" counts the
questions that only one of the two gets right (exact sign test). "Other kinds of questions" flips
the sign of the difference of whole templates (all combinations), because questions from one
template are not independent. Both p-values are corrected for the number of settings after Holm.
"""

import argparse
import itertools
import json
from collections import defaultdict
from math import comb
from statistics import median, quantiles

FULL = "all"


def right(row, how="read"):
    return row[how] == row["gold"] and row[f"{how}_wrong"] == 0


def template(row):
    return row["id"].rsplit("-", 1)[0]


def p_value(p):
    return "< 0.0001" if p < 0.0001 else f"{p:.4f}"


def mean(values):
    values = list(values)
    return sum(values) / len(values) if values else float("nan")


def sign_flip(differences):
    """Two-sided p-value: how often do random signs give a mean at least as far from 0?"""
    observed = abs(sum(differences)) - 1e-12
    moved = [d for d in differences if d]
    hits = sum(
        abs(sum(s * d for s, d in zip(signs, moved, strict=True))) >= observed
        for signs in itertools.product((1, -1), repeat=len(moved))
    )
    return hits / 2 ** len(moved)


def sign_test(better, worse):
    """Two-sided exact p-value for this many changes in each direction."""
    n = better + worse
    return min(1.0, 2 * sum(comb(n, k) for k in range(min(better, worse) + 1)) / 2**n)


def holm(p_values):
    """Adjusted p-values, in the order given."""
    order = sorted(range(len(p_values)), key=p_values.__getitem__)
    adjusted, least = [0.0] * len(p_values), 0.0
    for rank, i in enumerate(order):
        least = max(least, min(1.0, (len(p_values) - rank) * p_values[i]))
        adjusted[i] = least
    return adjusted


def compare(rows, budget):
    """For each setting but the full one: its name, the questions that it gains and loses, and the
    corrected p-values for more questions like these and for other kinds of questions."""
    settings = defaultdict(dict)
    for row in rows:
        if row["budget"] == budget:
            settings[row["setting"]][row["id"]] = row
    full = settings.pop(FULL)
    results = []
    for setting, answers in settings.items():
        if answers.keys() != full.keys():
            raise ValueError(f"{setting!r} and {FULL!r} have different questions")
        change = {i: right(answers[i]) - right(full[i]) for i in full}
        gained, lost = sum(c > 0 for c in change.values()), sum(c < 0 for c in change.values())
        templates = defaultdict(list)
        for i, c in change.items():
            templates[template(full[i])].append(c)
        by_template = sign_flip([mean(changes) for changes in templates.values()])
        results.append((setting, gained, lost, sign_test(gained, lost), by_template))
    like_these, other_kinds = (holm([r[k] for r in results]) for k in (3, 4))
    return [(*r[:3], a, b) for r, a, b in zip(results, like_these, other_kinds, strict=True)]


def table(rows):
    kinds = sorted({row["kind"] for row in rows})
    cells = defaultdict(list)
    for row in rows:
        cells[row["setting"], row["budget"]].append(row)
    yield ["setting", "budget", "questions", "right", *kinds, "with the ontology", "tokens", "facts",
           "concluded", "sources right"]
    for (setting, budget), group in cells.items():
        cited = [row for row in group if row["cited"] is not None]
        sources = f"{sum(r['cited'] for r in cited)}/{sum(r['facts'] for r in cited)}" if cited else "none"
        yield [
            setting, str(budget), str(len(group)), f"{mean(map(right, group)):.2f}",
            *(f"{mean(right(r) for r in group if r['kind'] == kind):.2f}" for kind in kinds),
            f"{mean(right(r, 'reasoned') for r in group):.2f}",
            *(f"{mean(r[key] for r in group):.0f}" for key in ("tokens", "facts", "inferred")),
            sources,
        ]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("results")
    parser.add_argument("--part", choices=("dev", "test"), default="test")
    parser.add_argument("--budget", type=int, default=1000, help="budget for the comparison")
    parser.add_argument("--time", action="store_true",
                        help="also print times per question, which mean little on a busy machine")
    args = parser.parse_args()
    with open(args.results, encoding="utf-8") as lines:
        rows = [row for row in map(json.loads, lines) if row["part"] == args.part]
    if not rows:
        parser.error(f"no rows of the part {args.part}")
    for i, cells in enumerate(table(rows)):
        print("| " + " | ".join(cells) + " |")
        if i == 0:
            print("|" + " --- |" * len(cells))
    print(f"\nCompared with {FULL!r} at {args.budget} tokens:\n")
    print("| setting | gained | lost | p, more questions like these | p, other kinds of questions |")
    print("| --- | --- | --- | --- | --- |")
    for setting, gained, lost, like_these, other_kinds in compare(rows, args.budget):
        print(f"| {setting} | {gained} | {lost} | {p_value(like_these)} | {p_value(other_kinds)} |")
    if args.time:
        print("\nMilliseconds per question on this machine:\n")
        print("| setting | median | 95th percentile |\n| --- | --- | --- |")
        times = defaultdict(list)
        for row in rows:
            if row["budget"] == args.budget:
                times[row["setting"]].append(row["microseconds"] / 1000)
        for setting, values in times.items():
            print(f"| {setting} | {median(values):.1f} | {quantiles(values, n=20)[-1]:.1f} |")


if __name__ == "__main__":
    main()
