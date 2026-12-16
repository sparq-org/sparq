#!/usr/bin/env python3
"""Check the published test vectors of the ZK SPARQL specifications (ruling X39).

Usage:
  python3 site/scripts/check-vcq-vectors.py SPECS_DIR [--vectors DIR] [--repo DIR]
                                            [--generated FILE]

SPECS_DIR is the directory of the Typst specification sources (zksparql-answers.typ and
the method and cryptosuite documents); report parts are read from SPECS_DIR/_impl.
DIR defaults to site/public/ns/vcq/vectors and the repository root to the root of this
checkout. FILE is the output of the generator named in index.json; without it the
`generated` provenance entries are not compared.

Checks (standard library only):
  1. shape: every vector file has set, document, requirements, description and a non-empty
     vectors list, each vector with a unique id, description, input and expected;
  2. every requirement identifier named in a file or in index.json is declared by a
     rid("...") call in SPECS_DIR/*.typ;
  3. index.json lists every vector file, every file it lists exists, its status is
     "published" exactly when it lists a file, and each file's set and document agree with
     its index entry;
  4. provenance: every hexadecimal or multibase string of 16 or more characters in input or
     expected is covered by a provenance entry with at least one source; a `spec` source
     means each string under that path occurs in the cited specification source (whitespace
     ignored), or, with `statedAs`, that those words occur there and that a value stated as
     "N bytes of 0xXY" is that byte repeated N times; a `fixtures` source means each listed file exists and contains the value (its
     first 24 characters for a hexadecimal value, which code may split across lines);
  5. with --generated, each value with a `generated` source equals the generator's value.
"""
import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RID = re.compile(r'rid\("([A-Z][A-Z0-9-]*-[0-9]+)"\)')
LONG = re.compile(r"^(0x)?[0-9a-f]{16,}$|^z[1-9A-HJ-NP-Za-km-z]{16,}$")
HEX = re.compile(r"^(0x)?[0-9a-f]{16,}$")
FILE_KEYS = ("set", "document", "requirements", "description", "vectors")
VECTOR_KEYS = ("id", "description", "input", "expected")
STATUS = ("published", "not yet published")

errors = []


def err(msg):
    errors.append(msg)


# Byte lengths of the fields whose values a specification states in words (Merkle Appendix A).
FIELD_BYTES = {"treeSalt": 32, "configurationDigest": 32, "comparisonKey": 31}
TABLE = re.compile(r"Table \d+")


def render(value):
    """A value as the specification's prose writes it: `true`, `["x","y"]`, or 1, 2 and 0."""
    if isinstance(value, bool):
        return f"`{str(value).lower()}`"
    if isinstance(value, list) and value and all(isinstance(x, int) for x in value):
        items = [str(x) for x in value]
        return ", ".join(items[:-1]) + " and " + items[-1] if len(items) > 1 else items[0]
    return "`" + json.dumps(value, separators=(",", ":"), ensure_ascii=False) + "`"


def squash(text):
    return re.sub(r"\s+", "", text)


def get_path(obj, path):
    """Resolve 'a.b[2].c' in nested dicts and lists."""
    for part in re.findall(r"[^.\[\]]+|\[\d+\]", path):
        if part.startswith("["):
            obj = obj[int(part[1:-1])]
        else:
            obj = obj[part]
    return obj


def strings(value, path=""):
    """Yield (path, string) for every string leaf."""
    if isinstance(value, str):
        yield path, value
    elif isinstance(value, dict):
        for k, v in value.items():
            yield from strings(v, f"{path}.{k}" if path else k)
    elif isinstance(value, list):
        for i, v in enumerate(value):
            yield from strings(v, f"{path}[{i}]")


def spec_file(specs, src):
    if src.get("part"):
        return specs / "_impl" / f"{src['part']}.typ"
    return specs / f"{src['document']}.typ"


def covering(prov, path):
    """The provenance entry whose key is `path` or a prefix of it."""
    best = None
    for key in prov:
        if path == key or path.startswith(key + ".") or path.startswith(key + "["):
            if best is None or len(key) > len(best):
                best = key
    return best


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("specs", type=Path)
    ap.add_argument("--vectors", type=Path, default=ROOT / "site/public/ns/vcq/vectors")
    ap.add_argument("--repo", type=Path, default=ROOT)
    ap.add_argument("--generated", type=Path)
    a = ap.parse_args()

    typ = sorted(a.specs.glob("*.typ"))
    if not typ:
        sys.exit(f"no .typ files in {a.specs}")
    rids = set()
    for f in typ:
        rids.update(RID.findall(f.read_text(encoding="utf-8")))
    slugs = {f.stem for f in typ}
    gen = json.loads(a.generated.read_text(encoding="utf-8")) if a.generated else None

    def check_rids(where, ids):
        if not isinstance(ids, list) or not all(isinstance(i, str) and i for i in ids):
            err(f"{where}: requirements must be a list of identifiers")
            return
        for i in ids:
            if i not in rids:
                err(f"{where}: requirement {i} is not declared by rid() in the specifications")

    files = sorted(p for p in a.vectors.glob("*.json") if p.name != "index.json")
    by_name = {}
    counted = 0
    for path in files:
        name = path.name
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as e:
            err(f"{name}: not JSON ({e})")
            continue
        by_name[name] = data
        missing = [k for k in FILE_KEYS if k not in data]
        if missing:
            err(f"{name}: missing {missing}")
            continue
        if data["document"] not in slugs:
            err(f"{name}: document {data['document']!r} is not a specification slug")
        check_rids(name, data["requirements"])
        vecs = data["vectors"]
        if not isinstance(vecs, list) or not vecs:
            err(f"{name}: vectors must be a non-empty list")
            continue
        seen = set()
        for v in vecs:
            vid = v.get("id")
            where = f"{name} {vid}"
            for k in VECTOR_KEYS:
                if k not in v:
                    err(f"{where}: missing {k}")
            if vid in seen:
                err(f"{where}: repeated id")
            seen.add(vid)
            if "requirements" in v:
                check_rids(where, v["requirements"])
                extra = set(v["requirements"]) - set(data["requirements"])
                if extra:
                    err(f"{where}: requirements {sorted(extra)} missing from the file's list")
            prov = v.get("provenance", {})
            for key, src in prov.items():
                try:
                    get_path(v, key)
                except (KeyError, IndexError, TypeError):
                    err(f"{where}: provenance path {key} names no value")
                    continue
                if not (src.get("spec") or src.get("fixtures") or src.get("generated")):
                    err(f"{where}: provenance {key} has no source")
            for p_, s in strings({"input": v.get("input"), "expected": v.get("expected")}):
                if LONG.match(s) and covering(prov, p_) is None:
                    err(f"{where}: value at {p_} has no provenance")
            for key, src in prov.items():
                try:
                    value = get_path(v, key)
                except (KeyError, IndexError, TypeError):
                    continue
                leaves = [s for _, s in strings(value)]
                if src.get("spec"):
                    f = spec_file(a.specs, src["spec"])
                    label = src["spec"].get("section", "")
                    if not f.exists():
                        err(f"{where}: cited specification source {f} does not exist")
                    elif not (label.startswith("sec-") or TABLE.fullmatch(label)):
                        err(f"{where}: {key} cites no section label or table ({label!r})")
                    else:
                        raw = f.read_text(encoding="utf-8")
                        text = squash(raw)
                        if label.startswith("sec-"):
                            # Restrict the lookup to the declared section: from its label to
                            # the next heading of the same or a higher level.
                            at = raw.find(f"<{label}>")
                            start = raw.rfind("\n", 0, at) + 1
                            if at < 0 or not raw.startswith("=", start):
                                err(f"{where}: {key} heading {label} not found in {f.name}")
                                continue
                            level = len(raw[start:].split(" ", 1)[0])
                            nxt = re.search(r"^={1,%d} " % level, raw[at:], re.M)
                            text = squash(raw[start : at + nxt.start()] if nxt else raw[start:])
                        stated = src["spec"].get("statedAs")
                        spec_leaves = leaves
                        if not leaves and stated is None:
                            err(f"{where}: {key} has no string to find; cite it with statedAs")
                        if stated is not None and not isinstance(value, str):
                            # A boolean, number or list: the quotation must pair the vector's
                            # query with the value as the specification writes it.
                            words = squash(stated)
                            if squash(render(value)) not in words:
                                err(f"{where}: {key} statedAs does not state {render(value)}")
                            query = (v.get("input") or {}).get("query")
                            if query and squash(f"`{query}`") not in words:
                                err(f"{where}: {key} statedAs does not name the vector's query")
                        if stated is not None:
                            # The specification states the value in words, such as
                            # "32 bytes of `0x07`": the words must occur, and the value must
                            # be the repeated byte that the words name, at the field's length.
                            if squash(stated) not in text:
                                err(f"{where}: {key} statedAs {stated!r} not found in {f.name}")
                            rep = src["spec"].get("repeat")
                            if rep is None:
                                m = re.fullmatch(r"(\d+) bytes of `?0x([0-9a-f]{2})`?", stated)
                                rep = m and {"count": int(m.group(1)), "byte": m.group(2)}
                            field = re.split(r"[.\]]", key.rstrip("]"))[-1]
                            if field in FIELD_BYTES and not rep:
                                err(f"{where}: {key} is stated in words but names no repeated byte")
                            if rep:
                                named = f"0x{rep['byte']}" in stated or (
                                    rep["byte"] == "00" and re.search(r"\bzero\b", stated)
                                )
                                if not named:
                                    err(f"{where}: {key} repeat 0x{rep['byte']} is not the byte of {stated!r}")
                                if field in FIELD_BYTES and rep["count"] != FIELD_BYTES[field]:
                                    err(f"{where}: {key} has {FIELD_BYTES[field]} bytes, not {rep['count']}")
                                if value != rep["byte"] * rep["count"]:
                                    err(f"{where}: {key} is not {rep['count']} bytes of 0x{rep['byte']}")
                            spec_leaves = []
                        for s in spec_leaves:
                            if squash(s) not in text:
                                err(f"{where}: {key} value {s[:40]!r} not found in {f.name}")
                for fx in src.get("fixtures", []):
                    fp = a.repo / fx
                    if not fp.exists():
                        err(f"{where}: fixture {fx} does not exist")
                        continue
                    text = squash(fp.read_text(encoding="utf-8").replace('\\"', '"'))
                    for s in leaves:
                        probe = s.removeprefix("0x")[:24] if HEX.match(s) else squash(s)
                        if probe not in text:
                            err(f"{where}: {key} value {s[:40]!r} not found in fixture {fx}")
                if src.get("generated") and gen is not None:
                    try:
                        g = get_path(gen, src["generated"])
                    except (KeyError, IndexError, TypeError):
                        err(f"{where}: generator output has no {src['generated']}")
                        continue
                    if g != value:
                        err(f"{where}: {key} differs from generator value {src['generated']}")
                    else:
                        counted += 1

    index_path = a.vectors / "index.json"
    if not index_path.exists():
        err("index.json is missing")
    else:
        index = json.loads(index_path.read_text(encoding="utf-8"))
        listed = {}
        for e in index.get("sets", []):
            where = f"index.json {e.get('document')} / {e.get('set')}"
            for k in ("set", "document", "requirements", "files", "status"):
                if k not in e:
                    err(f"{where}: missing {k}")
            if e.get("document") not in slugs:
                err(f"{where}: document is not a specification slug")
            check_rids(where, e.get("requirements", []))
            if e.get("status") not in STATUS:
                err(f"{where}: status must be one of {STATUS}")
            fl = e.get("files", [])
            if (e.get("status") == "published") != bool(fl):
                err(f"{where}: status {e.get('status')!r} does not match files {fl}")
            for fn in fl:
                if fn in listed:
                    err(f"{where}: {fn} is listed twice")
                listed[fn] = e
                d = by_name.get(fn)
                if d is None:
                    err(f"{where}: listed file {fn} does not exist")
                    continue
                if d.get("document") != e.get("document"):
                    err(f"{where}: {fn} has document {d.get('document')!r}")
                if d.get("set") != e.get("set"):
                    err(f"{where}: {fn} has set {d.get('set')!r}")
                extra = set(d.get("requirements", [])) - set(e.get("requirements", []))
                if extra and e.get("requirements"):
                    err(f"{where}: {fn} names requirements {sorted(extra)} outside the entry")
        for fn in by_name:
            if fn not in listed:
                err(f"index.json does not list {fn}")

    for m in errors:
        print("FAIL", m)
    nvec = sum(len(d.get("vectors", [])) for d in by_name.values())
    print(f"{len(by_name)} files, {nvec} vectors, {len(rids)} requirement ids in {len(typ)} sources"
          + (f", {counted} values equal to the generator's" if gen is not None else ""))
    sys.exit(1 if errors else 0)


if __name__ == "__main__":
    main()
