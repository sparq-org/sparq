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


# A value stated in words carries `repeat` (count and one byte as two hex digits) and a
# quotation naming exactly that byte; FIELD_BYTES fixes the length of such fields. A result
# field must carry a quotation that pairs the vector's query with the whole result.
FIELD_BYTES = {"treeSalt": 32, "configurationDigest": 32, "comparisonKey": 31}
RESULT_TYPES = {"answer": bool, "rowOrderByRank": int, "vars": str}
TABLE = re.compile(r"Table \d+")
BYTE = re.compile(r"0x([0-9a-f]{2})(?![0-9a-f])")


def render(value):
    """A result as the report writes it: `true`, `["x","y"]`, or the ranks 1, 2 and 0."""
    if isinstance(value, bool):
        return f"`{str(value).lower()}`"
    if all(isinstance(x, int) for x in value):
        items = [str(x) for x in value]
        return "the ranks " + (", ".join(items[:-1]) + " and " + items[-1] if len(items) > 1 else items[0])
    return "`" + json.dumps(value, separators=(",", ":"), ensure_ascii=False) + "`"


def cited_text(f, label):
    """The text of the cited heading's section, or of the cited table of a report part."""
    raw = f.read_text(encoding="utf-8")
    if label.startswith("sec-"):
        m = re.search(r"^(=+) [^\n]*<%s>" % re.escape(label), raw, re.M)
        if not m:
            return None
        nxt = re.compile(r"^={1,%d} " % len(m.group(1)), re.M).search(raw, m.end())
        return raw[m.start() : nxt.start() if nxt else len(raw)]
    if TABLE.fullmatch(label):
        end = raw.find(f"\n{label}:")
        start = raw.rfind("#table(", 0, end) if end >= 0 else -1
        close = raw.rfind("\n)", start, end) if start >= 0 else -1
        return raw[start:close] if close >= 0 else None
    return None


# Values that Merkle Appendix A states in words: each must be cited with its own repeated byte,
# whatever the vector file says. Positions 1 and 2 of A.4 are computed keys.
STATED_BYTES = {
    ("zk-merkle-cryptosuite-appendix-a.json", "A.1", "input.treeSalt"): ("07", 32),
    ("zk-merkle-cryptosuite-appendix-a.json", "A.1", "input.configurationDigest"): ("09", 32),
    ("zk-merkle-cryptosuite-appendix-a.json", "A.2", "input.treeSalt"): ("07", 32),
    ("zk-merkle-cryptosuite-appendix-a.json", "A.3", "input.configurationDigest"): ("09", 32),
    ("zk-merkle-cryptosuite-appendix-a.json", "A.4", "input.configurationDigest"): ("09", 32),
    **{("zk-merkle-cryptosuite-appendix-a.json", "A.4", f"expected.indexKeys[{i}].comparisonKey"): ("00", 31)
       for i in (0, 3, 4)},
}


def select_vars(query):
    """The projected variables of SELECT ?a ?b ... WHERE, each once, in order of first occurrence."""
    m = re.match(r"\s*SELECT\s+(.*?)\s+WHERE\b", query, re.S | re.I)
    seen = []
    for name in re.findall(r"\?(\w+)", m.group(1)) if m else []:
        if name not in seen:
            seen.append(name)
    return seen


def values_rows(query):
    m = re.search(r"VALUES\s*\([^)]*\)\s*\{(.*)\}", query, re.S)
    return len(re.findall(r"\(", m.group(1))) if m else None


def fixed_rule_errors(name, v, prov):
    out = []
    for (fname, vid, key), (byte, count) in STATED_BYTES.items():
        if fname != name or v.get("id") != vid:
            continue
        spec = (prov.get(key) or {}).get("spec") or {}
        rep = spec.get("repeat") or {}
        if not spec.get("statedAs") or rep.get("byte") != byte or rep.get("count") != count:
            out.append(f"{key} must cite its words with repeat {count} bytes of 0x{byte}")
        try:
            value = get_path(v, key)
        except (KeyError, IndexError, TypeError):
            value = None
        if value != byte * count:
            out.append(f"{key} is not {count} bytes of 0x{byte}")
    if name.startswith("zksparql-answers-"):
        query = (v.get("input") or {}).get("query", "")
        for field, value in (v.get("expected") or {}).items():
            want = RESULT_TYPES.get(field)
            if want is None:
                out.append(f"expected.{field} is not a known result field")
                continue
            ok_type = isinstance(value, bool) if want is bool else (
                isinstance(value, list) and value and all(isinstance(x, want) and not isinstance(x, bool) for x in value))
            if not ok_type:
                out.append(f"expected.{field} has the wrong type")
            spec = (prov.get(f"expected.{field}") or {}).get("spec") or {}
            if not spec.get("statedAs") or "repeat" in spec:
                out.append(f"expected.{field} must cite the report's words for the result, without repeat")
            if field == "vars" and value != select_vars(query):
                out.append(f"expected.vars is not {select_vars(query)}, the projection of the query")
            if field == "rowOrderByRank" and isinstance(value, list) and (
                    sorted(value) != list(range(values_rows(query) or 0))):
                out.append("expected.rowOrderByRank is not a permutation of the query's VALUES rows")
    return out


def spec_errors(specs, spec, key, value, leaves, vector):
    f = spec_file(specs, spec)
    if not f.exists():
        return [f"cited specification source {f} does not exist"]
    if spec.get("part"):
        report = specs / f"{spec.get('document')}.typ"
        if not report.exists() or f"_impl/{spec['part']}.typ" not in report.read_text(encoding="utf-8"):
            return [f"{key}: report {spec.get('document')!r} does not include part {spec['part']!r}"]
    label = spec.get("section", "")
    body = cited_text(f, label)
    if body is None:
        return [f"{key} cites no heading label or table of {f.name} ({label!r})"]
    text, out = squash(body), []
    field = re.split(r"[.\]\[]", key.rstrip("]"))[-1]
    stated = spec.get("statedAs")
    if stated is not None and squash(stated) not in text:
        out.append(f"{key} statedAs {stated!r} not found in {label} of {f.name}")
    if stated is not None and "repeat" not in spec and field not in RESULT_TYPES:
        return out + [f"{key} is stated in words but carries no repeat"]
    if "repeat" in spec and field in RESULT_TYPES:
        return out + [f"{key} is a result and cannot carry repeat"]
    if "repeat" in spec:
        rep = spec.get("repeat") or {}
        byte, count = rep.get("byte"), rep.get("count")
        if not (isinstance(byte, str) and re.fullmatch(r"[0-9a-f]{2}", byte)):
            return out + [f"{key} needs repeat.byte as two hex digits"]
        if field in FIELD_BYTES and count != FIELD_BYTES[field]:
            out.append(f"{key} has {FIELD_BYTES[field]} bytes, not {count}")
        if not isinstance(count, int) or value != byte * count:
            out.append(f"{key} is not {count} bytes of 0x{byte}")
        named = BYTE.findall(stated or "")
        if named != [byte] and not (byte == "00" and not named and re.search(r"\bzero\b", stated or "")):
            out.append(f"{key} statedAs must name exactly the byte 0x{byte}")
        return out
    if field in RESULT_TYPES:
        want = RESULT_TYPES[field]
        typed = isinstance(value, bool) if want is bool else (
            isinstance(value, list) and value and all(isinstance(x, want) and not isinstance(x, bool) for x in value))
        if not typed:
            return out + [f"{key} must be {'a JSON boolean' if want is bool else 'a nonempty array of ' + want.__name__}"]
        query = (vector.get("input") or {}).get("query", "")
        # The quotation is the vector's query, then optionally further queries joined by
        # "and" that share the result, then the whole result, and nothing after it.
        other = r"`(?:ASK|SELECT)[^`]*`"
        pat = (rf"({other}and)*" + re.escape(squash(f"`{query}`")) + rf"(and{other})*"
               + r"(,both|,|overonetriplewith`vars`|intheorderof)" + re.escape(squash(render(value))))
        if stated is None or not re.fullmatch(pat, squash(stated)):
            out.append(f"{key} statedAs must pair the vector's query with its whole result {render(value)}")
        return out
    if stated is None:
        if not leaves:
            out.append(f"{key} has no string to find; cite it with statedAs")
        for s in leaves:
            if squash(s) not in text:
                out.append(f"{key} value {s[:40]!r} not found in {label} of {f.name}")
    return out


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
            for e in fixed_rule_errors(name, v, prov):
                err(f"{where}: {e}")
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
                    for e in spec_errors(a.specs, src["spec"], key, value, leaves, v):
                        err(f"{where}: {e}")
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
