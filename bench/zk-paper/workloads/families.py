"""The five workload families: four standard RDF benchmarks plus the paper's
own credential catalogue, each scaled to credential size.

A family gives its instance namespace, the predicates bound to each probe
role (probes.py), which predicates take IRI objects, how to make a literal for
a variable of a given predicate, its standard queries, and per-query
overrides where a FILTER or OFFSET needs particular values.

Standard queries come from this repository's own benchmark folders
(bench/<name>/queries*/), which pin each benchmark's published templates.
Adaptations, all listed in `rewrite`: DESCRIBE is left out (not on the wanted
list), and OFFSETs sized for millions of triples are scaled to credential
size.
"""

import datetime
import re
from pathlib import Path

BENCH = Path(__file__).resolve().parents[2]
XSD = "http://www.w3.org/2001/XMLSchema#"
RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"
RDFS = "http://www.w3.org/2000/01/rdf-schema#"
SORG = "http://schema.org/"
WSDBM = "http://db.uwaterloo.ca/~galuc/wsdbm/"
UB = "http://swat.cse.lehigh.edu/onto/univ-bench.owl#"
BSBM = "http://www4.wiwiss.fu-berlin.de/bizer/bsbm/v01/vocabulary/"
BSBM_INST = "http://www4.wiwiss.fu-berlin.de/bizer/bsbm/v01/instances/"
SP2B = "http://localhost/vocabulary/bench/"
SWRC = "http://swrc.ontoware.org/ontology#"
DC = "http://purl.org/dc/elements/1.1/"
DCT = "http://purl.org/dc/terms/"
FOAF = "http://xmlns.com/foaf/0.1/"
GR = "http://purl.org/goodrelations/"
REV = "http://purl.org/stuff/rev#"
SCHEMA = "https://schema.org/"


def lit(lex, dt="string", lang=None):
    return ("lit", str(lex), None if lang else XSD + dt, lang)


def local(iri):
    return re.split(r"[#/]", iri)[-1]


INT_WORDS = ("numeric", "rating", "deliverydays", "hits", "totalvotes", "contentsize", "eligiblequantity",
             "userid", "issued", "contentrating", "serialnumber", "month", "age", "number", "p", "q")
DEC_WORDS = ("price", "amount", "fraction", "mass")
DT_WORDS = ("date", "validfrom", "validthrough", "validto", "pricevaliduntil", "until", "created")


def when(k):
    """A valid xsd:dateTime for match k (k = 0, 1 are the queries' witnesses)."""
    if k < 2:
        return f"202{4 - k}-0{k + 3}-1{k}T1{k}:30:00Z"
    t = datetime.datetime(2022, 5, 12, 12, 30) + datetime.timedelta(days=37 * k, hours=k % 12)
    return t.strftime("%Y-%m-%dT%H:%M:%SZ")


def generic_literal(lang_preds=()):
    def make(pred, var, k):
        name = local(pred or "").lower()
        if pred in lang_preds:
            return lit(f"{var} text {k}", lang="en")
        if name in DT_WORDS or any(w in name for w in ("date",)):
            return lit(when(k), "dateTime")
        if any(w in name for w in DEC_WORDS):
            return lit(f"{19 + k}.{k}5", "decimal")
        if name in INT_WORDS or any(w in name for w in INT_WORDS[:-3]):
            return lit(600 + k if "numeric" in name else 2 + k, "integer")
        return lit(f"{local(pred or var)} {var} {k}")
    return make


def from_dirs(name, dirs, skip=(), rewrite=None):
    rewrite = rewrite or {}

    def gen():
        for d in dirs:
            for path in sorted((BENCH / name / d).glob("*.rq")):
                qid = path.stem
                if qid in skip:
                    continue
                text = path.read_text()
                for old, new in rewrite.get(qid, []):
                    if old not in text:
                        raise SystemExit(f"{name}/{qid}: rewrite target {old!r} not found")
                    text = text.replace(old, new)
                yield qid, f"bench/{name}/{d}/{path.name}", text
    return gen


def roles(**kw):
    return kw


WATDIV = {
    "inst": WSDBM + "cred/",
    "standard": from_dirs("watdiv", ["queries", "queries-heavy"]),
    "iri_preds": {WSDBM + p for p in ("likes", "friendOf", "gender", "hasGenre", "makesPurchase", "purchaseFor",
                                      "subscribes", "follows")} | {
        SORG + "nationality", SORG + "eligibleRegion", SORG + "language", SORG + "trailer", SORG + "actor",
        "http://purl.org/dc/terms/Location", GR + "includes", GR + "offers", "http://ogp.me/ns#tag",
        "http://purl.org/ontology/mo/artist", "http://purl.org/ontology/mo/conductor", FOAF + "homepage",
        FOAF + "age", "http://www.geonames.org/ontology#parentCountry", RDF + "type", REV + "hasReview",
        REV + "reviewer", SORG + "publisher", SORG + "editor", SORG + "author"},
    "literal": generic_literal(),
    "roles": roles(C=WSDBM + "User", N=WSDBM + "userId", Q=REV + "totalVotes", L=WSDBM + "friendOf",
                   A=WSDBM + "userId", S=FOAF + "givenName", LS=SORG + "jobTitle", DT=WSDBM + "purchaseDate",
                   D=SORG + "birthDate", DEC=GR + "price", SN=GR + "serialNumber", SDT=GR + "validFrom",
                   ABS="urn:absent", NS=FOAF, SL="givenName"),
}

LUBM = {
    "inst": "http://www.Department0.University0.edu/cred/",
    "standard": from_dirs("lubm", ["queries-extensional", "queries-entailed"]),
    "iri_preds": {UB + p for p in ("takesCourse", "memberOf", "subOrganizationOf", "undergraduateDegreeFrom",
                                   "publicationAuthor", "worksFor", "teacherOf", "advisor", "hasAlumnus",
                                   "headOf", "mastersDegreeFrom", "doctoralDegreeFrom")} | {RDF + "type"},
    "literal": generic_literal(),
    # LUBM's schema has no numbers or dates; the probe roles use ext: predicates for them.
    "roles": roles(C=UB + "GraduateStudent", N="http://swat.cse.lehigh.edu/onto/ext#credits",
                   Q="http://swat.cse.lehigh.edu/onto/ext#grade", L=UB + "advisor",
                   A="http://swat.cse.lehigh.edu/onto/ext#credits", S=UB + "name",
                   LS=UB + "researchInterest", DT="http://swat.cse.lehigh.edu/onto/ext#enrolledAt",
                   D="http://swat.cse.lehigh.edu/onto/ext#birthDate",
                   DEC="http://swat.cse.lehigh.edu/onto/ext#gpa", SN=UB + "telephone",
                   SDT="http://swat.cse.lehigh.edu/onto/ext#enrolledText", ABS="urn:absent", NS=UB, SL="name"),
}

BSBM_ = {
    "inst": BSBM_INST + "cred/",
    "standard": from_dirs("bsbm", ["queries", "queries-heavy"], skip=("query09",),
                          rewrite={"query04": [("OFFSET 5", "OFFSET 1")]}),
    "iri_preds": {BSBM + p for p in ("productFeature", "producer", "vendor", "product", "reviewFor", "country",
                                     "offerWebpage")} | {
        RDF + "type", DC + "publisher", REV + "reviewer", FOAF + "homepage"},
    "literal": generic_literal(lang_preds=(REV + "text",)),
    "overrides": {
        "query03": {"_skip_optional": True},
        "query04": {"p1": lambda k: lit(900 + k, "integer"), "p2": lambda k: lit(400 + k, "integer")},
        "query06": {"label": lambda k: lit(f"warping product {k}")},
        "query10": {"deliveryDays": lambda k: lit(2, "integer")},
        "query11": {"property": ("iri", BSBM + "product")},
    },
    "roles": roles(C=BSBM + "Product", N=BSBM + "productPropertyNumeric1", Q=BSBM + "productPropertyNumeric2",
                   L=BSBM + "productFeatureLink", A=BSBM + "productPropertyNumeric3",
                   S=RDFS + "label", LS=RDFS + "comment", DT=BSBM + "reviewDate", D=BSBM + "validFromDate",
                   DEC=BSBM + "price", SN=BSBM + "productPropertyTextual1", SDT=BSBM + "productPropertyTextual2",
                   ABS="urn:absent", NS=RDFS, SL="label"),
}

SP2B_ = {
    "inst": "http://localhost/cred/",
    "standard": from_dirs("sp2b", ["queries", "queries-heavy"],
                          rewrite={"q11": [("OFFSET 50", "OFFSET 1")]}),
    "iri_preds": {RDF + "type", DC + "creator", DCT + "references", DCT + "partOf", RDFS + "seeAlso",
                  FOAF + "homepage", SWRC + "journal", SWRC + "editor", RDFS + "subClassOf"},
    "literal": generic_literal(),
    "overrides": {
        "q03a": {"property": ("iri", SWRC + "pages")},
        "q03b": {"property": ("iri", SWRC + "month")},
        "q03c": {"property": ("iri", SWRC + "isbn")},
        "q07": {"_skip_optional": True, "member2": ("iri", RDF + "_1")},
        "q09": {"predicate": ("iri", DC + "creator")},
        "q10": {"predicate": ("iri", DC + "creator")},
        "q12c": {"_no_witness": True},
    },
    "roles": roles(C=SP2B + "Article", N=SWRC + "pages", Q=SWRC + "number", L=DCT + "references",
                   A=DCT + "issued", S=DC + "title", LS=SP2B + "abstract", DT=DCT + "modified",
                   D=DCT + "available", DEC="http://localhost/vocabulary/ext#impact", SN=SWRC + "isbn",
                   SDT=SWRC + "note", ABS="urn:absent", NS=DC, SL="title"),
}


def catalogue():
    """The generic catalogue queries of the paper's e12 corpus (the issuer-graph
    target and consumer queries stay in e12 itself)."""
    import json
    import subprocess
    keep = ["bgp", "join-one-credential", "integer-range", "date-range", "membership", "values",
            "projection-bag", "distinct", "slice", "ask-true", "ask-false", "released-bindings"]
    path = BENCH.parent / "js" / "zk-query" / "assets" / "catalogue.json"
    entries = {e["example"]["name"]: e["example"]["query"] for e in json.loads(path.read_text())["entries"]}
    for name in keep:
        if name not in entries:
            continue  # older catalogue revisions lack some entries
        yield name, "js/zk-query/assets/catalogue.json", entries[name] + "\n"


CREDENTIALS = {
    "inst": "urn:cred:",
    "standard": catalogue,
    "iri_preds": {SCHEMA + "knows", RDF + "type"},
    "literal": generic_literal(),
    "overrides": {
        "integer-range": {"x": lambda k: lit(1, "integer")},
        "date-range": {"x": lambda k: lit((datetime.date(2024, 1, 10) + datetime.timedelta(days=k)).isoformat(), "date")},
        "membership": {"x": lambda k: lit(1 + 2 * k, "integer")},
        "values": {"x": lambda k: lit(1, "integer")},
        "ask-false": {"_no_witness": True},
        "released-bindings": {"age": lambda k: lit(17 + 3 * k, "integer")},
    },
    "roles": roles(C=SCHEMA + "Person", N="urn:count", Q="urn:q", L=SCHEMA + "knows", A="urn:age",
                   S=SCHEMA + "name", LS=SCHEMA + "jobTitle", DT=SCHEMA + "validFrom", D=SCHEMA + "birthDate",
                   DEC=SCHEMA + "amount", SN=SCHEMA + "identifier", SDT=SCHEMA + "expires",
                   ABS="urn:absent", NS=SCHEMA, SL="name"),
}

FAMILIES = {
    "watdiv": WATDIV,
    "lubm": LUBM,
    "bsbm": BSBM_,
    "sp2b": SP2B_,
    "credentials": CREDENTIALS,
}
