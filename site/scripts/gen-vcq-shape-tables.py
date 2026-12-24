#!/usr/bin/env python3
"""Generate site/specs/_generated/vcq-shapes.json from the vcq SHACL shapes.

The SHACL shapes (site/public/ns/vcq/shapes.ttl) are normative for the structure of a query
request, an answer presentation and its proof (ruling X35). The property tables of
zksparql-answers (Table 1, Table 3 and the tables of the objects inside them) are rendered from
the JSON this script writes, by the `shape-table` function in the specification's preamble.

Inputs, all in this repository:
  site/public/ns/vcq/shapes.ttl   node shapes and their property shapes
  site/public/ns/vcq/vcq.ttl      rdfs:label and rdfs:comment of classes and properties
  site/public/ns/vcq/v1.jsonld    the context: maps each property IRI to its JSON member name
  crates/sparq-vc/tests/api-fixtures/contexts/credentials-v2.jsonld
                                  the credentials v2 context, for `proof` and
                                  `VerifiablePresentation`

Output: one record per node shape (sorted by shape name) with its target class, closed flag,
node kind and, per property shape (in sh:order), the compact JSON member name, min and max
count, the count per JSON object (vcqsh:maxCountPerObject), datatype, class, node kind, sh:in
list, sh:hasValue, sh:node, pattern with flags, sh:description, the section that rdfs:seeAlso
names, and `requiredWhen`: the requirement (rdfs:isDefinedBy of an alternative of a shape-level
sh:or) under which a property without sh:minCount becomes required. Constraints on the same path
are merged in from shapes that the shape requires by sh:node and from named shapes that require
it by sh:node (the policy shape of a trust-list reference). A shape whose node kind admits an IRI
gets an `id` row.
The output is deterministic: it depends on the bytes of the inputs alone.

Usage: python3 site/scripts/gen-vcq-shape-tables.py [--check] [--out PATH ...]
  --check  compare with the existing output instead of writing it; exit 1 when it differs.
  --out    write (or check) these paths instead of the default.
Requires: rdflib (pip install rdflib).
"""

import hashlib
import json
import sys
from pathlib import Path

import rdflib
from rdflib import RDF, RDFS, Literal, Namespace, URIRef
from rdflib.collection import Collection

ROOT = Path(__file__).resolve().parents[2]
NS_DIR = ROOT / "site" / "public" / "ns" / "vcq"
SHAPES = NS_DIR / "shapes.ttl"
VOCAB = NS_DIR / "vcq.ttl"
CONTEXT = NS_DIR / "v1.jsonld"
CRED_V2 = ROOT / "crates" / "sparq-vc" / "tests" / "api-fixtures" / "contexts" / "credentials-v2.jsonld"
DEFAULT_OUT = ROOT / "site" / "specs" / "_generated" / "vcq-shapes.json"

SH = Namespace("http://www.w3.org/ns/shacl#")
VCQSH = Namespace("https://w3id.org/sparq/vcq/shapes#")
SPEC = "https://sparq.jeswr.org/specs/zksparql-answers/#"
PREFIXES = {
    "vcqsh": "https://w3id.org/sparq/vcq/shapes#",
    "vcq": "https://w3id.org/sparq/vcq#",
    "sec": "https://w3id.org/security#",
    "cred": "https://www.w3.org/2018/credentials#",
    "rdf": "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
    "rdfs": "http://www.w3.org/2000/01/rdf-schema#",
    "xsd": "http://www.w3.org/2001/XMLSchema#",
    "sh": "http://www.w3.org/ns/shacl#",
}


def curie(iri):
    s = str(iri)
    for p, ns in PREFIXES.items():
        if s.startswith(ns):
            return f"{p}:{s[len(ns):]}"
    return s


def term_map():
    """IRI -> JSON member name, from the vcq context first, then the credentials v2 context."""
    out = {str(RDF.type): "type"}

    def walk(ctx, prefixes):
        if not isinstance(ctx, dict):
            return
        local = dict(prefixes)
        for k, v in ctx.items():
            if isinstance(v, str) and not k.startswith("@") and (v.endswith("#") or v.endswith("/")):
                local[k] = v

        def expand(v):
            if ":" in v:
                p, rest = v.split(":", 1)
                if p in local:
                    return local[p] + rest
            return v

        for k, v in ctx.items():
            if k.startswith("@"):
                continue
            iri = v if isinstance(v, str) else (v.get("@id") if isinstance(v, dict) else None)
            if iri and not iri.startswith("@") and k not in local:
                out.setdefault(expand(iri), k)
            if isinstance(v, dict) and isinstance(v.get("@context"), dict):
                walk(v["@context"], local)

    walk(json.loads(CONTEXT.read_text())["@context"], {})
    walk(json.loads(CRED_V2.read_text())["@context"], {})
    return out


def text(g, s, p):
    """The single literal value of s p, preferring @en; None when absent."""
    vals = sorted((o for o in g.objects(s, p) if isinstance(o, Literal)), key=lambda o: (o.language != "en", str(o)))
    return str(vals[0]) if vals else None


def one(g, s, p):
    vals = sorted(g.objects(s, p), key=str)
    return vals[0] if vals else None


def integer(g, s, p):
    v = one(g, s, p)
    return int(v) if v is not None else None


def section(iri):
    if iri is None:
        return None
    s = str(iri)
    return s[len(SPEC):] if s.startswith(SPEC) else s


def requirement(iri):
    """spec:req-vcq-req-12 -> VCQ-REQ-12; None for anything else."""
    s = section(iri)
    return s[len("req-"):].upper() if s and s.startswith("req-") else None


def lower_label(label):
    return label[0].lower() + label[1:] if label and " " in label else label


def main(argv):
    check = "--check" in argv
    outs = [Path(a) for i, a in enumerate(argv) if i > 0 and argv[i - 1] == "--out"]
    outs = outs or [DEFAULT_OUT]

    shapes = rdflib.Graph().parse(SHAPES, format="turtle")
    vocab = rdflib.Graph().parse(VOCAB, format="turtle")
    terms = term_map()

    def member(iri):
        return terms.get(str(iri), curie(iri))

    def prop_record(ps):
        path = one(shapes, ps, SH.path)
        rec = {
            "member": member(path),
            "path": curie(path),
            "order": integer(shapes, ps, SH.order),
            "minCount": integer(shapes, ps, SH.minCount),
            "maxCount": integer(shapes, ps, SH.maxCount),
            "maxCountPerObject": integer(shapes, ps, VCQSH.maxCountPerObject),
            "datatype": curie(one(shapes, ps, SH.datatype)) if one(shapes, ps, SH.datatype) else None,
            "class": curie(one(shapes, ps, SH["class"])) if one(shapes, ps, SH["class"]) else None,
            "nodeKind": curie(one(shapes, ps, SH.nodeKind)) if one(shapes, ps, SH.nodeKind) else None,
            "in": None,
            "hasValue": member(one(shapes, ps, SH.hasValue)) if one(shapes, ps, SH.hasValue) else None,
            "node": curie(one(shapes, ps, SH.node)) if one(shapes, ps, SH.node) else None,
            "pattern": text(shapes, ps, SH.pattern),
            "flags": text(shapes, ps, SH.flags),
            "minLength": integer(shapes, ps, SH.minLength),
            "description": text(shapes, ps, SH.description),
            "seeAlso": section(one(shapes, ps, RDFS.seeAlso)),
            "requiredWhen": None,
            "label": text(vocab, path, RDFS.label),
            "comment": text(vocab, path, RDFS.comment),
        }
        lst = one(shapes, ps, SH["in"])
        if lst is not None:
            rec["in"] = [member(x) for x in Collection(shapes, lst)]
        return rec

    def merge(rec, extra):
        for k, v in extra.items():
            if rec.get(k) is None and v is not None:
                rec[k] = v
        return rec

    records = []
    node_shapes = sorted(set(shapes.subjects(RDF.type, SH.NodeShape)), key=curie)
    for ns in node_shapes:
        if not isinstance(ns, URIRef):
            continue
        target = one(shapes, ns, SH.targetClass)
        label = text(shapes, ns, RDFS.label) or (text(vocab, target, RDFS.label) if target else None)
        props = [prop_record(ps) for ps in shapes.objects(ns, SH.property)]
        # Constraints of shapes that this shape requires by sh:node, on the same paths.
        refs = list(shapes.objects(ns, SH.node))
        refs += [r for r in shapes.subjects(SH.node, ns) if isinstance(r, URIRef)]
        for ref in sorted(refs, key=str):
            extra = {r["path"]: r for r in (prop_record(ps) for ps in shapes.objects(ref, SH.property))}
            for r in props:
                if r["path"] in extra:
                    merge(r, {k: v for k, v in extra[r["path"]].items() if k not in ("order", "description", "seeAlso")})
        # Conditional presence: an alternative of a shape-level sh:or that requires the path.
        for lst in shapes.objects(ns, SH["or"]):
            for alt in Collection(shapes, lst):
                req = requirement(one(shapes, alt, RDFS.isDefinedBy))
                if req and integer(shapes, alt, SH.minCount):
                    for r in props:
                        if r["path"] == curie(one(shapes, alt, SH.path)) and not r["minCount"]:
                            r["requiredWhen"] = req
        props.sort(key=lambda r: (r["order"] if r["order"] is not None else 1 << 30, r["member"]))
        node_kind = one(shapes, ns, SH.nodeKind)
        if node_kind in (SH.IRI, SH.BlankNodeOrIRI, SH.IRIOrLiteral):
            id_row = {
                "member": "id",
                "path": "@id",
                "order": None,
                "minCount": 1 if node_kind == SH.IRI else 0,
                "maxCount": 1,
                "maxCountPerObject": None,
                "datatype": None,
                "class": None,
                "nodeKind": "sh:IRI",
                "in": None,
                "hasValue": None,
                "node": None,
                "pattern": None,
                "flags": None,
                "minLength": None,
                "description": f"An absolute IRI that identifies the {lower_label(label)}." if label else None,
                "seeAlso": None,
                "requiredWhen": None,
                "label": None,
                "comment": None,
            }
            at = 1 if props and props[0]["path"] == "rdf:type" else 0
            props.insert(at, id_row)
        records.append({
            "shape": curie(ns),
            "label": label,
            "comment": text(vocab, target, RDFS.comment) if target else None,
            "targetClass": curie(target) if target else None,
            "targetTerm": member(target) if target else None,
            "definedBy": section(one(shapes, ns, RDFS.isDefinedBy)),
            "closed": bool(one(shapes, ns, SH.closed) and one(shapes, ns, SH.closed).toPython()),
            "nodeKind": curie(node_kind) if node_kind else None,
            "properties": props,
        })

    digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
    doc = {
        "generator": "site/scripts/gen-vcq-shape-tables.py",
        "sources": {
            "shapes": {"path": "site/public/ns/vcq/shapes.ttl", "sha256": digest(SHAPES)},
            "vocabulary": {"path": "site/public/ns/vcq/vcq.ttl", "sha256": digest(VOCAB)},
            "context": {"path": "site/public/ns/vcq/v1.jsonld", "sha256": digest(CONTEXT)},
        },
        "shapes": records,
    }
    data = json.dumps(doc, indent=2, ensure_ascii=False) + "\n"

    status = 0
    for out in outs:
        if check:
            if not out.exists() or out.read_text() != data:
                print(f"stale: {out} (regenerate with site/scripts/gen-vcq-shape-tables.py)")
                status = 1
            else:
                print(f"up to date: {out}")
        else:
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(data)
            print(f"wrote {out} ({len(records)} shapes)")
    return status


if __name__ == "__main__":
    sys.exit(main(sys.argv))
