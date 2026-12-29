#!/usr/bin/env python3
"""Generate site/public/ns/vcq/requirements.json from the Typst specifications.

Inputs: every site/specs/zk*.typ, the ZK-SPARQL suite, that defines a requirement with `#rid("...")`.

Output: one record per requirement identifier, in document order, with
  id        the identifier;
  document  the slug of the specification that defines it. The requirement's address is
            https://sparq.jeswr.org/specs/<document>/#req-<id in lower case>;
  section   the label of the innermost labelled heading above it, which is the section's anchor;
  classes   the conformance classes that the requirement index of the document assigns to it, with
            that document's codes. `All` and `Both` become every class that the index names.
            Absent when the index gives no classes;
  level     MUST, SHOULD or MAY, the strongest BCP 14 keyword in the requirement's text. Null when
            the text has none.
A requirement whose text has moved to another document appears once more, under its former
identifier, with `movedTo` in place of `level`.

The output depends on identifiers, headings, indexes and keywords alone, so a wording change
leaves it unchanged.

A document in NO_INDEX has no requirement index: its requirements follow its sections in number
order and bind one conformance class.

The script also compares each index with the definitions. It fails when an index names an
undefined requirement, omits a defined one or gives another section, and when two documents
define one identifier.

Usage: python3 site/scripts/gen-vcq-requirements.py [--check] [--specs DIR] [--out PATH]
  --check  compare with the existing output instead of writing it; exit 1 when it differs.
Requires: the Python standard library.
"""

import argparse
import json
import re
import sys
from pathlib import Path

from vcq_typst import RID, Source, identifiers

ROOT = Path(__file__).resolve().parents[2]
SPECS = ROOT / "site" / "specs"
OUT = ROOT / "site" / "public" / "ns" / "vcq" / "requirements.json"
LEVELS = {"MUST": "MUST", "SHALL": "MUST", "REQUIRED": "MUST", "SHOULD": "SHOULD", "RECOMMENDED": "SHOULD",
          "MAY": "MAY", "OPTIONAL": "MAY"}
KEYWORD = re.compile(rf"\b({'|'.join(LEVELS)})\b")
INDEX = r"requirement index"
ID_HEAD = r"^(ID|Identifier|Requirements?|Applicable requirements)$"
CLASS_HEAD = r"^(Class(es)?( and U roles)?|Binds|Roles)$"
EVERY = {"All", "Both"}
NO_INDEX = {"zksparql-query-plan"}

problems = []


def problem(msg):
    problems.append(msg)
    print("FAIL", msg)


def level(src, rid):
    text = re.sub(r"`[^`]*`", " ", src.requirement(rid))
    found = {LEVELS[k] for k in KEYWORD.findall(text)}
    return next((k for k in ("MUST", "SHOULD", "MAY") if k in found), None)


def class_codes(cell):
    """The codes of an index cell: `P, C, U (method author, refusals)` gives P, C and U."""
    cell = re.sub(r"\([^)]*\)", "", cell)
    return [c.strip() for c in cell.split(",") if c.strip()]


def index_of(src):
    """Requirement index: id -> (classes or None, sections, moved-to id or None), and class order."""
    if src.slug in NO_INDEX:
        return {rid: ([], [], None) for _, rid in src.rids}, []
    start, end = src.section(src.find_section(INDEX))
    entries, order = {}, []
    for table in src.tables(start, end):
        heads = table.header
        ids = [i for i, h in enumerate(heads) if re.search(ID_HEAD, h)]
        if not ids:
            continue
        # A table can repeat its columns side by side; each group starts at an identifier column,
        # or at a class column when the classes come first.
        classes = [i for i, h in enumerate(heads) if re.search(CLASS_HEAD, h)]
        class_first = bool(classes) and classes[0] < ids[0]
        for k, col in enumerate(ids):
            stop = ids[k + 1] if k + 1 < len(ids) else len(heads)
            of = classes[0] if class_first else next((c for c in classes if col < c < stop), None)
            for row in table.rows:
                names = identifiers(row[col])
                codes = class_codes(row[of]) if of is not None else []
                others = [c for i, c in enumerate(row) if i not in (col, of) and (class_first or col < i < stop)]
                sections = [s for c in others for s in re.findall(r"^@([\w-]+)", c)]
                moved = [t for c in others for t in re.findall(r"^((?:ENC|SIG)-\d+)$", c)]
                for c in codes:
                    if c not in order and c not in EVERY:
                        order.append(c)
                for name in names:
                    old = entries.get(name, ([], [], None))
                    entries[name] = (old[0] + codes, old[1] + sections, moved[0] if moved else old[2])
    return entries, order


def records(src):
    entries, order = index_of(src)
    defined = [rid for _, rid in src.rids]
    if len(set(defined)) != len(defined):
        problem(f"{src.slug}: a requirement identifier is defined twice")
    if len(re.findall(r"#rid\(", src.text)) != len(src.rids):
        problem(f"{src.slug}: a #rid(...) does not start its line")
    out = []
    for pos, rid in src.rids:
        if rid not in entries:
            problem(f"{src.slug}: the requirement index omits {rid}")
        codes, sections, _ = entries.get(rid, ([], [], None))
        section = src.section_at(pos)
        if sections and section not in sections:
            problem(f"{src.slug}: the index puts {rid} in {sections[0]}, but it stands in {section}")
        rec = {"id": rid, "document": src.slug, "section": section}
        if codes:
            wanted = order if EVERY & set(codes) else codes
            rec["classes"] = [c for c in order if c in wanted]
        rec["level"] = level(src, rid)
        out.append(rec)
    for name, (codes, _, moved) in entries.items():
        if moved:
            rec = {"id": name, "document": src.slug, "section": src.find_section(INDEX)}
            if codes:
                rec["classes"] = [c for c in order if c in (order if EVERY & set(codes) else codes)]
            rec["movedTo"] = moved
            out.append(rec)
    return out, entries


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--specs", type=Path, default=SPECS)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()

    sources = [Source(p) for p in sorted(args.specs.glob("zk*.typ")) if RID.search(p.read_text(encoding="utf-8"))]
    if not sources:
        sys.exit(f"no requirements in {args.specs}")
    out, indexed = [], []
    for src in sources:
        recs, entries = records(src)
        out += recs
        indexed.append((src, entries))
    known = {}
    for rec in out:
        if rec["id"] in known:
            problem(f"{rec['id']} is defined in {known[rec['id']]} and {rec['document']}")
        known[rec["id"]] = rec["document"]
    # An index can also name a requirement of a sibling document, or one that it calls withdrawn.
    for src, entries in indexed:
        if src.slug in NO_INDEX:
            continue
        start, end = src.section(src.find_section(INDEX))
        text = src.text[start:end]
        for name in entries:
            if name not in known and re.search(rf'ref\("{name}"\)', text):
                problem(f"{src.slug}: the requirement index names {name}, which no document defines")
    for rec in out:
        if rec.get("movedTo", rec["id"]) not in known:
            problem(f"{rec['id']} moved to {rec['movedTo']}, which no document defines")

    doc = {
        "generator": "site/scripts/gen-vcq-requirements.py",
        "base": "https://sparq.jeswr.org/specs/",
        "requirements": out,
    }
    head = json.dumps({k: v for k, v in doc.items() if k != "requirements"}, indent=2)[:-2]
    rows = ",\n".join("    " + json.dumps(r, ensure_ascii=False) for r in out)
    data = f'{head},\n  "requirements": [\n{rows}\n  ]\n}}\n'
    assert json.loads(data) == doc

    if args.check:
        if not args.out.exists() or args.out.read_text(encoding="utf-8") != data:
            problem(f"stale: {args.out} (regenerate with site/scripts/gen-vcq-requirements.py)")
        else:
            print(f"up to date: {args.out}")
    else:
        args.out.write_text(data, encoding="utf-8")
        print(f"wrote {args.out}")
    print(f"{len(out)} requirement identifiers in {len(sources)} documents, {len(problems)} problems")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
