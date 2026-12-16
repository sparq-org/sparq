#!/usr/bin/env python3
"""Builds the credential-sized benchmark workloads.

usage: build.py <out-dir> [--families watdiv,lubm,bsbm,sp2b,credentials]

For every family it writes

  <out>/<family>/queries/<id>.rq            the family's adapted standard queries
                                            (std-*) and one realisation of every
                                            wanted feature probe (probe-*)
  <out>/<family>/cases/<id>/cred-<i>.nt     the credentials the holder presents for
                                            that query: at most four, each at most
                                            64 statements including its envelope
  <out>/<family>/cases/<id>/dataset.trig    the same credentials as a verifier sees
                                            them (merge, one graph per credential,
                                            verified-issuer graph)
  <out>/<family>/manifest.tsv               id, kind, probe, class, source

Data. Each family's data uses that benchmark's own vocabulary. It is
generated here, deterministically, rather than sliced from the official
generator's output. A standard query's case holds two matches of it (its
constants kept, fresh entities or literals for its variables). A probe's case
holds eight "role" entities carrying the datatypes the feature probes need
(see probes.py), bound to the family's own predicates where its schema has one
of that datatype and to an `ext:` predicate otherwise. Every case is filled
with further matches of the family's standard queries up to the common
envelope that all proof methods admit, and packed by subject into credentials.
"""

import hashlib
import json
import os
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from probes import PROBES, CLASSES  # noqa: E402
from families import FAMILIES  # noqa: E402

XSD = "http://www.w3.org/2001/XMLSchema#"
RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"
RDF_TYPE = RDF + "type"
VCQ = "https://w3id.org/sparq/vcq#"
CREDS = 4

# ---------------------------------------------------------------- tokenizer

TOKEN = re.compile(
    r"""
    (?P<ws>\s+|\#[^\n]*)
  | (?P<iri><[^<>"\s]*>)
  | (?P<str>"(?:[^"\\]|\\.)*"(?:\^\^(?:<[^>]*>|[A-Za-z][\w-]*:[\w.-]*)|@[A-Za-z-]+)?)
  | (?P<sstr>'(?:[^'\\]|\\.)*'(?:\^\^(?:<[^>]*>|[A-Za-z][\w-]*:[\w.-]*)|@[A-Za-z-]+)?)
  | (?P<var>[?$][A-Za-z_][\w]*)
  | (?P<num>[+-]?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)
  | (?P<pname>[A-Za-z][\w-]*:[\w.-]*[\w-]|[A-Za-z][\w-]*:|:[\w-]+)
  | (?P<word>[A-Za-z_][\w]*)
  | (?P<punct>&&|\|\||!=|<=|>=|\^\^|[{}().;,\[\]=<>!*/+\-|^])
    """,
    re.X,
)


def tokens(text):
    pos = 0
    out = []
    while pos < len(text):
        m = TOKEN.match(text, pos)
        if not m:
            raise ValueError(f"cannot tokenize at {text[pos:pos + 40]!r}")
        pos = m.end()
        kind = m.lastgroup
        if kind == "ws":
            continue
        out.append((kind, m.group(kind)))
    return out


def prologue(text):
    prefixes = {}
    for m in re.finditer(r"PREFIX\s+([\w-]*):\s*<([^>]*)>", text, re.I):
        prefixes[m.group(1)] = m.group(2)
    return prefixes


def expand(tok, prefixes):
    kind, val = tok
    if kind == "iri":
        return ("iri", val[1:-1])
    if kind == "pname":
        p, local = val.split(":", 1)
        return ("iri", prefixes[p] + local)
    if kind == "word" and val == "a":
        return ("iri", RDF_TYPE)
    if kind == "var":
        return ("var", val[1:])
    if kind in ("str", "sstr"):
        m = re.match(r"""^(["'])(.*)\1(?:\^\^(.*)|@(.*))?$""", val, re.S)
        lex, dt, lang = m.group(2), m.group(3), m.group(4)
        if dt:
            dt = dt[1:-1] if dt.startswith("<") else prefixes[dt.split(":")[0]] + dt.split(":", 1)[1]
        return ("lit", lex, dt or (None if lang else XSD + "string"), lang)
    if kind == "num":
        dt = "integer" if re.fullmatch(r"[+-]?\d+", val) else ("double" if "e" in val.lower() else "decimal")
        return ("lit", val, XSD + dt, None)
    return None


def triple_patterns(text, skip_optional=False):
    """Every triple pattern in the WHERE clause (OPTIONAL and UNION arms too).

    FILTER/BIND expressions are skipped. Good enough for the benchmarks'
    queries, which use plain triple patterns with ';' and ',' lists.
    """
    prefixes = prologue(text)
    body = text[text.upper().index("WHERE"):] if re.search(r"\bWHERE\b", text, re.I) else text[text.index("{"):]
    toks = tokens(body)
    pats = []
    i = 0
    cur = []  # current subject/predicate/object terms
    subj = pred = None
    depth = 0
    while i < len(toks):
        kind, val = toks[i]
        up = val.upper() if kind == "word" else ""
        if up in ("FILTER", "BIND") or (kind == "word" and up in ("ORDER", "LIMIT", "OFFSET", "GROUP", "HAVING", "VALUES") and depth == 0):
            if up in ("ORDER", "LIMIT", "OFFSET", "GROUP", "HAVING") and depth == 0:
                break
            # skip a balanced parenthesised expression (or a bare call)
            i += 1
            while i < len(toks) and toks[i][1] != "(":
                i += 1
            level = 0
            while i < len(toks):
                if toks[i][1] == "(":
                    level += 1
                elif toks[i][1] == ")":
                    level -= 1
                    if level == 0:
                        break
                i += 1
            i += 1
            continue
        if kind == "word" and up == "OPTIONAL" and skip_optional:
            i += 1
            level = 0
            while i < len(toks):
                if toks[i][1] == "{":
                    level += 1
                elif toks[i][1] == "}":
                    level -= 1
                    if level == 0:
                        break
                i += 1
            i += 1
            cur, subj, pred = [], None, None
            continue
        if kind == "word" and up in ("OPTIONAL", "UNION", "MINUS", "WHERE", "SELECT", "DISTINCT"):
            i += 1
            continue
        if val == "{":
            depth += 1
            cur, subj, pred = [], None, None
        elif val == "}":
            depth -= 1
            cur, subj, pred = [], None, None
        elif val == ".":
            cur, subj, pred = [], None, None
        elif val == ";":
            cur = [subj]
        elif val == ",":
            cur = [subj, pred]
        else:
            term = expand(toks[i], prefixes)
            if term is not None:
                cur.append(term)
                if len(cur) == 1:
                    subj = term
                elif len(cur) == 2:
                    pred = term
                elif len(cur) == 3:
                    pats.append(tuple(cur))
                    cur = [subj, pred]
        i += 1
    return pats


# ------------------------------------------------------------- RDF writing


def nt_escape(s):
    return s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\r", "\\r")


def term_nt(t):
    if t[0] == "iri":
        return f"<{t[1]}>"
    if t[0] == "bnode":
        return f"_:{t[1]}"
    _, lex, dt, lang = t
    if lang:
        return f'"{nt_escape(lex)}"@{lang}'
    if dt and dt != XSD + "string":
        return f'"{nt_escape(lex)}"^^<{dt}>'
    return f'"{nt_escape(lex)}"'


def lit(lex, dt="string", lang=None):
    return ("lit", str(lex), None if lang else (XSD + dt if ":" not in dt else dt), lang)


# ------------------------------------------------------------ instantiation


def instantiate(family, qid, text, k):
    """Triples giving the query `text` one match (variant k), or a CONSTRUCT
    witness for queries whose matches the generic rule cannot satisfy."""
    over = family.get("overrides", {}).get(qid, {})
    if over.get("_no_witness"):
        return []
    pats = triple_patterns(text, over.get("_skip_optional", False))
    subj_vars = {p[0][1] for p in pats if p[0][0] == "var"}
    # a variable used as an object of a link (and as a subject) is an IRI
    obj_iri_vars = {p[2][1] for p in pats if p[2][0] == "var" and p[2][1] in subj_vars}
    binding = {}

    def value(var, pred, pos):
        key = (var, k)
        if key in binding:
            return binding[key]
        if var in over:
            v = over[var]
            v = v(k) if callable(v) else v
        elif pos == "p":
            v = ("iri", pred_for_var(family, var))
        elif pos == "s" or var in obj_iri_vars or (pred and pred in family["iri_preds"]):
            v = ("iri", f"{family['inst']}{qid}/{var}{k}")
        else:
            v = family["literal"](pred, var, k)
        binding[key] = v
        return v

    out = []
    for s, p, o in pats:
        st = value(s[1], None, "s") if s[0] == "var" else s
        pt = value(p[1], None, "p") if p[0] == "var" else p
        ot = value(o[1], pt[1], "o") if o[0] == "var" else o
        if st[0] == "lit" or pt[0] != "iri":
            continue
        if k >= 2 and s[0] != "var":
            continue  # filler matches add no values to the queries' constant entities
        out.append((st, pt, ot))
    return out


def pred_for_var(family, var):
    return family.get("var_preds", {}).get(var, family["roles"]["S"])


# ----------------------------------------------------------------- roles


ROLE_STRINGS = [
    "anna maria straße",
    "zoë élodie",
    "Abel Tasman Ågren",
    "carlos núñez",
    "Ἀριστοτέλης",
    "a" + "x" * 55 + " end",  # 60 bytes: the circuit's default opening admits 65
    "émile durkheim",
    "Ana ß",
]
ROLE_DT = [
    "2024-01-01T12:00:00Z",
    "2023-06-30T23:59:59.999+05:30",
    "2020-03-01T00:00:00",
    "2019-12-31T18:30:00.125-08:00",
    "2025-02-28T07:15:30.5Z",
    "2021-07-04T00:00:00+00:00",
    "2022-11-11T11:11:11.011",
    "2018-01-01T00:00:00-12:00",
]


def role_triples(family):
    r = family["roles"]
    ent = [("iri", f"{family['inst']}role/{i}") for i in range(8)]
    out = []
    for i, e in enumerate(ent):
        out.append((e, ("iri", RDF_TYPE), ("iri", r["C"])))
        out.append((e, ("iri", r["N"]), lit(i % 5 + 1, "integer")))
        if i % 2 == 0:
            out.append((e, ("iri", r["Q"]), lit(i + 1, "integer")))
        # link chain role/0 -> role/1 -> ... -> role/7 -> role/0 (a cycle) plus a branch
        out.append((e, ("iri", r["L"]), ent[(i + 1) % 8]))
        if i == 0:
            out.append((e, ("iri", r["L"]), ent[2]))
        if i == 5:
            out.append((e, ("iri", r["L"]), e))  # a self-loop for the repeated-variable probe
        if r["A"] != r["N"]:
            out.append((e, ("iri", r["A"]), lit(i * 3 + 1, "integer")))
        out.append((e, ("iri", r["S"]), lit(ROLE_STRINGS[i])))
        out.append((e, ("iri", r["LS"]), lit(ROLE_STRINGS[(i + 3) % 8].split()[0], lang=["en", "fr", "de", "en-GB"][i % 4])))
        out.append((e, ("iri", r["DT"]), lit(ROLE_DT[i], "dateTime")))
        out.append((e, ("iri", r["D"]), lit(f"{1990 + i * 3}-0{i % 9 + 1}-1{i % 9}", "date")))
        out.append((e, ("iri", r["DEC"]), lit(["-1.5", "2.25", "0.000000001", "-17.125", "123456789012.345678", "3.5", "-0.5", "42.0"][i], "decimal")))
        out.append((e, ("iri", r["SN"]), lit(["1", "42", "-7", "3.5", "0", "true", "12", "007"][i])))
        out.append((e, ("iri", r["SDT"]), lit(ROLE_DT[(i + 2) % 8])))
    out.append((ent[3], ("iri", r["N"]), lit(2, "integer")))  # a repeated value for GROUP BY / HAVING
    out.append((ent[7], ("iri", r["N"]), lit(0, "integer")))  # a false effective boolean value
    # a blank-node entity and an RDF collection (1 2)
    blank = ("bnode", "holder")
    out.append((blank, ("iri", RDF_TYPE), ("iri", r["C"])))
    out.append((blank, ("iri", r["N"]), lit(1, "integer")))
    first, rest, nil = (RDF + "first", RDF + "rest", RDF + "nil")
    out.append((ent[1], ("iri", r["Q"]), ("bnode", "l1")))
    out.append((("bnode", "l1"), ("iri", first), lit(1, "integer")))
    out.append((("bnode", "l1"), ("iri", rest), ("bnode", "l2")))
    out.append((("bnode", "l2"), ("iri", first), lit(2, "integer")))
    out.append((("bnode", "l2"), ("iri", rest), ("iri", nil)))
    return out


def realise(family, template):
    r = dict(family["roles"])
    sub = {k: f"<{v}>" for k, v in r.items() if k not in ("NS", "SL")}
    sub["E"] = f"<{family['inst']}role/0>"
    sub["NS"] = r["NS"]
    sub["SL"] = r["SL"]
    # a relative reference resolves against the base's path, not its fragment
    sub["NSB"], sub["SLR"] = (r["NS"][:-1], "#" + r["SL"]) if r["NS"].endswith("#") else (r["NS"], r["SL"])
    q = template.format(**sub)
    if "xsd:" in q:
        q = f"PREFIX xsd: <{XSD}>\n" + q
    return q


# ------------------------------------------------------------------ packing

# The common envelope every proof method admits: four credentials of at most
# 64 statements each (the circuit's largest per-credential bucket; the shared
# authenticated-RDF layer allows 128 per credential and 256 in total) and at
# most 8 KiB of canonical N-Quads per credential. Each credential spends five
# statements on its envelope (VC root, profile type, subject, issuer, date).
CRED_STATEMENTS = 64
ENVELOPE = 5
CRED_BYTES = 7800
# filler stops here, leaving slack for packing whole subjects
CASE_BYTES = CREDS * (CRED_BYTES - 600) - 4000
# Each credential has its own issuer, so methods that select credentials by
# issuer have more than one to choose from.
def issuer(i):
    return f"https://licensing.example/issuers/{i}"


CRED_NS = "https://www.w3.org/2018/credentials#"
PROFILE_TYPE = "https://licensing.example/vocab#DrivingLicence"
# Probes whose realisation needs blank nodes in the data. Only their cases
# carry them, because a blank node is outside some methods' credential profile.
BLANK_PROBES = {"collection", "isBlank"}
# SCALE=small fill per standard query (default 16 statements): queries whose
# matches come from joins across fill matches need more.
# Queries whose answer is empty or false by design. Their filler leaves out
# every predicate the query names, so it cannot add a match.
EMPTY_STANDARD = {"credentials/std-ask-false", "sp2b/std-q12c"}
EMPTY_BY_DESIGN = {"empty-global", "empty-template", "empty-graph", "ask-offset", "absent-star", "nullable",
                   "in-list", "not-exists", "minus"}
SMALL_FILL = {"sp2b/std-q05a": 48, "sp2b/std-q12a": 48}


def line_bytes(t):
    return len(f"{term_nt(t[0])} {term_nt(t[1])} {term_nt(t[2])} .\n".encode())


def pack(triples):
    by_subject = {}
    for t in triples:
        by_subject.setdefault(t[0], []).append(t)
    groups = sorted(by_subject.values(), key=lambda g: (-len(g), term_nt(g[0][0])))
    creds = [[] for _ in range(CREDS)]
    size = [0] * CREDS
    room_n = CRED_STATEMENTS - ENVELOPE
    # Blank nodes are local to a credential: every statement that mentions
    # one goes into the first credential, so a blank node (an RDF list, say)
    # is one node to every method.
    blank = [t for t in triples if t[0][0] == "bnode" or t[2][0] == "bnode"]
    blank_subjects = {t[0] for t in blank}
    for t in blank + [t for t in triples if t[0] in blank_subjects and t not in blank]:
        creds[0].append(t)
        size[0] += line_bytes(t)
    groups = [[t for t in g if t not in creds[0]] for g in groups]
    groups = [g for g in groups if g]
    for g in groups:
        for t in g:
            # keep a subject's statements together where they fit
            order = sorted(range(CREDS), key=lambda c: (len(creds[c]), c))
            same = [c for c in order if creds[c] and creds[c][-1][0] == t[0]]
            for c in same + order:
                if len(creds[c]) < room_n and size[c] + line_bytes(t) <= CRED_BYTES - 600:
                    creds[c].append(t)
                    size[c] += line_bytes(t)
                    break
            else:
                raise SystemExit(f"case exceeds the common credential envelope: {len(triples)} statements, {sum(map(line_bytes, triples))} bytes")
    return [c for c in creds if c]


def envelope(family, i, cred):
    node = ("iri", f"urn:vc:{i}")  # short: the circuit's default opening admits 64-byte IRIs
    subject = next((s for s, _p, _o in cred if s[0] == "iri"), cred[0][0])
    return [
        (node, ("iri", RDF_TYPE), ("iri", CRED_NS + "VerifiableCredential")),
        (node, ("iri", RDF_TYPE), ("iri", PROFILE_TYPE)),
        (node, ("iri", CRED_NS + "credentialSubject"), subject),
        (node, ("iri", CRED_NS + "issuer"), ("iri", issuer(i))),
        (node, ("iri", CRED_NS + "validFrom"), lit("2026-01-01T00:00:00Z", "dateTime")),
    ]


def dedupe(triples):
    seen = set()
    out = []
    for t in triples:
        key = tuple(term_nt(x) for x in t)
        if key not in seen:
            seen.add(key)
            out.append(t)
    return out


def fill(family, triples, budget, texts, avoid=None):
    """Adds further matches of the family's standard queries (variable
    subjects only) until the case holds `budget` statements, leaving out
    statements whose predicate is named by `avoid` (a query text)."""
    named = set(re.findall(r"<([^<>\s]+)>", avoid)) if avoid else set()
    named |= {p + l for p, l in ((prologue(avoid).get(a), b) for a, b in re.findall(r"\b([A-Za-z][\w-]*):([\w-]+)", avoid or "")) if p}
    k = 2
    while len(triples) < budget and k < 200:
        grew = False
        for qid, text in texts:
            extra = [t for t in instantiate(family, qid, text, k) if t[1][1] not in named]
            more = dedupe(triples + extra)
            if len(more) > budget or sum(map(line_bytes, more)) > CASE_BYTES:
                return triples
            grew |= len(more) > len(triples)
            triples = more
        if not grew:
            break
        k += 1
    return triples


def write_case(root, family, cid, triples):
    case = root / "cases" / cid
    case.mkdir(parents=True, exist_ok=True)
    creds = pack(triples)
    full = [envelope(family, i, c) + c for i, c in enumerate(creds, 1)]
    for i, cred in enumerate(full, 1):
        lines = sorted(f"{term_nt(s)} {term_nt(p)} {term_nt(o)} ." for s, p, o in cred)
        (case / f"cred-{i}.nt").write_text("\n".join(lines) + "\n")
    # As every method's verifier sees it: the default graph is the merge of
    # the presented credentials, each credential is also a named graph (a
    # blank node: its name is not chosen by the holder), and the
    # verified-issuer graph names each credential's issuer.
    trig = [f"{term_nt(s)} {term_nt(p)} {term_nt(o)} ." for cred in full for s, p, o in cred]
    for i, cred in enumerate(full, 1):
        trig.append(f"_:cred{i} {{")
        trig += [f"  {term_nt(s)} {term_nt(p)} {term_nt(o)} ." for s, p, o in cred]
        trig.append("}")
    trig.append(f"<{VCQ}verifiedIssuers> {{")
    trig += [f"  _:cred{i} <{VCQ}verifiedIssuer> <{issuer(i)}> ." for i in range(1, len(full) + 1)]
    trig.append("}")
    (case / "dataset.trig").write_text("\n".join(trig) + "\n")
    return [len(c) for c in full]


def trim(triples, query, family):
    """The statements a probe query can touch: those whose predicate it names
    (rdf:type also for `a`), or two role entities' statements when it has a
    variable predicate. List and blank-node statements stay."""
    named = set(re.findall(r"<([^<>\s]+)>", query))
    if re.search(r"\ba\b", query):
        named.add(RDF_TYPE)
    keep_list = {RDF + "first", RDF + "rest"}
    variable_predicate = re.search(r"[?$]\w+\s+[?$]\w+\s+[?$]\w+|[?$]p\b|!\s*[<(^]", query) is not None
    two = {("iri", f"{family['inst']}role/{i}") for i in range(2)}
    out = [t for t in triples
           if t[1][1] in named or t[1][1] in keep_list or t[0][0] == "bnode"
           or (variable_predicate and t[0] in two)]
    return out or triples[:8]


# -------------------------------------------------------------------- main


def build(out, name):
    fam = FAMILIES[name]
    # SCALE=small: no fill, and a probe's case keeps only the role statements
    # whose predicate the query names (two role entities when the query has a
    # variable predicate), for provers whose per-table row bucket is smaller
    # than the common envelope's intermediate results.
    small = os.environ.get("SCALE") == "small"
    root = out / (f"{name}-small" if small else name)
    (root / "queries").mkdir(parents=True, exist_ok=True)
    manifest = [("id", "kind", "probe", "class", "source")]
    budget = int(os.environ.get("CASE_TRIPLES", CREDS * (CRED_STATEMENTS - ENVELOPE) - 16))
    std = list(fam["standard"]())
    texts = [(qid, text) for qid, _src, text in std]
    sizes = []
    # Per-case caps (written by check.py --fit) keep every reference answer
    # within the request profile's 64 rows: a smaller fill budget, or a single
    # match when the query's own two matches already multiply past it.
    limits = json.loads(Path(os.environ.get("CASE_LIMITS", HERE / "limits.json")).read_text())
    for qid, src, text in std:
        (root / "queries" / f"std-{qid}.rq").write_text(text)
        manifest.append((f"std-{qid}", "standard", "", "", src))
        cap = limits.get(f"{name}/std-{qid}", budget)
        own = []
        for k in range(1 if cap == 0 else 2):
            own += instantiate(fam, qid, text, k)
        own += fam.get("extra", lambda: [])()
        own = dedupe(own)
        avoid = text if f"{name}/std-{qid}" in EMPTY_STANDARD else None
        sizes.append(write_case(root, fam, f"std-{qid}", fill(fam, own, min(cap, len(own) + SMALL_FILL.get(f"{name}/std-{qid}", 16)) if small else cap, texts, avoid)))
    plain = [t for t in role_triples(fam) if t[0][0] != "bnode" and t[2][0] != "bnode"]
    blank = role_triples(fam)
    for probe, cls, sig, template in PROBES:
        q = realise(fam, template)
        if not re.search(sig, q, re.M):
            raise SystemExit(f"{name}/{probe}: realised query lost its feature ({sig!r}):\n{q}")
        fid = "probe-" + slug(probe)
        (root / "queries" / f"{fid}.rq").write_text(q + "\n")
        manifest.append((fid, "probe", probe, cls, "probes.py"))
        base = dedupe(blank if probe in BLANK_PROBES else plain)
        if small:
            base = trim(base, q, fam)
            sizes.append(write_case(root, fam, fid, base))
        else:
            avoid = q if probe in EMPTY_BY_DESIGN else None
            sizes.append(write_case(root, fam, fid, fill(fam, base, limits.get(f"{name}/{fid}", budget), texts, avoid)))
    (root / "manifest.tsv").write_text("\n".join("\t".join(r) for r in manifest) + "\n")
    flat = [n for s in sizes for n in s]
    return {"family": name, "queries": len(manifest) - 1, "cases": len(sizes),
            "statements_per_credential": [min(flat), max(flat)],
            "statements_per_case": [min(map(sum, sizes)), max(map(sum, sizes))]}


def slug(probe):
    named = {"=": "eq", "!=": "ne", "<": "lt", "<=": "le", ">": "gt", ">=": "ge", "&&": "and",
             "||": "or", "!": "not", "+": "plus-op", "-": "minus-op", "*": "times", "/": "div",
             "unary+": "unary-plus", "unary-": "unary-minus", "NOT IN": "not-in"}
    s = named.get(probe, probe)
    return re.sub(r"[^A-Za-z0-9-]+", "-", s.replace(":", "-")).strip("-").lower() + (
        "" if s == s.lower() or probe in named else "-fn")


def main(argv):
    if len(argv) < 2:
        raise SystemExit(__doc__)
    out = Path(argv[1])
    if out.exists() and any(out.iterdir()):
        raise SystemExit(f"{out}: output directory is not empty")
    names = list(FAMILIES)
    if len(argv) > 3 and argv[2] == "--families":
        names = argv[3].split(",")
    report = [build(out, n) for n in names]
    digest = hashlib.sha256()
    for path in sorted(out.rglob("*")):
        if path.is_file() and path.name != "build.json":
            digest.update(str(path.relative_to(out)).encode() + b"\0" + path.read_bytes())
    (out / "build.json").write_text(json.dumps({"families": report, "sha256": digest.hexdigest()}, indent=1) + "\n")
    print(json.dumps(report))


if __name__ == "__main__":
    main(sys.argv)
