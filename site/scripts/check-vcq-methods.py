#!/usr/bin/env python3
"""Check the machine-readable proof method declarations of the ZK SPARQL specifications.

Inputs, under site/public/ns/vcq:
  methods.json              one record per proof method IRI;
  methods.schema.json       its JSON Schema (draft 2020-12);
  parameters/*.schema.json  the schema of `parameters` in a proof method entry, one per method;
  vcq.ttl                   the vocabulary;
  vectors/index.json        the status of the test vector sets;
and the Typst sources in site/specs with the examples in site/scripts/vcq-examples.

Checks:
  1. methods.json is valid under methods.schema.json, and each IRI occurs once.
  2. The records and vcq.ttl name the same method IRIs, with equal labels, specification URLs and
     deprecation. Each method IRI that a specification names has a record.
  3. Each record equals the declaration in the method's specification: IRI, result kinds, query
     forms, supported suites with their policy forms and signature modes, credential checks,
     agreed commitments, salt, in-proof hashes and unmet requirements. A table that cannot be read is a failure.
     `reuseModes`, the targets of `supersededBy` and `assurance`, and the choice between
     `current` and `provisional` or between `superseded` and `reserved` are not compared. The
     `condition` of an unmet requirement is text and not compared either.
  4. Each parameters schema has the members, suites, hashes and limits that the parameter tables
     of the method state, and each fixed string in it occurs in the specification.
     The conditions between members are tested by check 5 alone.
  5. Each parameters schema accepts the valid objects below and refuses the invalid ones.
  6. Each `parameters` object in an example is valid under the schema of its method. An example
     that names a method outside the suite is reported and not checked further.

Expected values come from the sources, so a revision of the text changes them. The objects of
check 5 are written here, because no specification lists refused entries.

Usage: python3 site/scripts/check-vcq-methods.py [--specs DIR] [--ns DIR] [--examples DIR]
Requires: the Python standard library. The JSON Schema validator below supports the keywords that
these schemas use and fails on any other keyword.
"""

import argparse
import copy
import itertools
import json
import re
import sys
from pathlib import Path

from vcq_typst import ReadError, Source

ROOT = Path(__file__).resolve().parents[2]
SPECS = ROOT / "site" / "specs"
NS = ROOT / "site" / "public" / "ns" / "vcq"
EXAMPLES = ROOT / "site" / "scripts" / "vcq-examples"

METHOD = "urn:sparq:vcq:method:"
IRI = re.compile(r"urn:sparq:vcq:method:[A-Za-z0-9-]+(?::[A-Za-z0-9-]+)+")
SPEC_URL = "https://sparq.jeswr.org/specs/"
PARAMETERS_URL = "https://w3id.org/sparq/vcq/parameters/"
SHA256 = "urn:sparq:vcq:hash:sha-256"
HASH = re.compile(r"urn:sparq:vcq:hash:[a-z0-9-]+")
CHECKS = ["holderBinding", "statusPolicy", "validityTime", "earliestCreated"]

failures = []


def check(ok, what, detail=""):
    if ok:
        print(f"ok    {what}")
    else:
        failures.append(what)
        print(f"FAIL  {what}{': ' + detail if detail else ''}")


def equal(what, actual, expected):
    check(actual == expected, what, f"the record has {show(actual)}, the source has {show(expected)}")


def show(v):
    return str(sorted(v, key=str)) if isinstance(v, (set, frozenset)) else repr(v)


# ---- JSON Schema --------------------------------------------------------------------------------

ANNOTATIONS = {"$schema", "$id", "$comment", "$defs", "title", "description"}
TYPES = {
    "object": lambda v: isinstance(v, dict),
    "array": lambda v: isinstance(v, list),
    "string": lambda v: isinstance(v, str),
    "boolean": lambda v: isinstance(v, bool),
    "integer": lambda v: number(v) and v == int(v),
}


def number(v):
    return isinstance(v, (int, float)) and not isinstance(v, bool)


def same(a, b):
    """JSON equality: unlike Python, a boolean equals no number."""
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(same(a[k], b[k]) for k in a)
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(map(same, a, b))
    return isinstance(a, bool) == isinstance(b, bool) and a == b


def validate(value, schema, root=None, at="$"):
    """The violations of a schema by a value, as a list of messages."""
    root = schema if root is None else root
    if isinstance(schema, bool):
        return [] if schema else [f"{at}: not allowed"]
    out = []

    def sub(v, s, where=at):
        return validate(v, s, root, where)

    for key, arg in schema.items():
        if key in ANNOTATIONS or key in ("then", "else"):
            continue
        if key == "$ref":
            target = root
            if not arg.startswith("#/"):
                raise ValueError(f"unsupported reference {arg}")
            for part in arg[2:].split("/"):
                target = target[part]
            out += sub(value, target)
        elif key == "type":
            if not TYPES[arg](value):
                out.append(f"{at}: expected {arg}")
        elif key == "const":
            if not same(value, arg):
                out.append(f"{at}: expected {arg!r}")
        elif key == "enum":
            if not any(same(value, x) for x in arg):
                out.append(f"{at}: {value!r} is not one of {arg!r}")
        elif key == "allOf":
            for s in arg:
                out += sub(value, s)
        elif key == "anyOf":
            if all(sub(value, s) for s in arg):
                out.append(f"{at}: no alternative matches")
        elif key == "oneOf":
            if sum(not sub(value, s) for s in arg) != 1:
                out.append(f"{at}: not exactly one alternative matches")
        elif key == "not":
            if not sub(value, arg):
                out.append(f"{at}: matches a forbidden form")
        elif key == "if":
            branch = "else" if sub(value, arg) else "then"
            if branch in schema:
                out += sub(value, schema[branch])
        elif key in ("minimum", "maximum"):
            if number(value) and (value < arg if key == "minimum" else value > arg):
                out.append(f"{at}: {value} violates {key} {arg}")
        elif key in ("minLength", "maxLength", "pattern"):
            if isinstance(value, str):
                if key == "minLength" and len(value) < arg or key == "maxLength" and len(value) > arg:
                    out.append(f"{at}: violates {key} {arg}")
                # `$` also matches before a final line feed in Python.
                if key == "pattern" and not re.search(re.sub(r"\$$", r"\\Z", arg), value):
                    out.append(f"{at}: {value!r} does not match {arg}")
        elif key in ("minItems", "maxItems", "uniqueItems", "items"):
            if isinstance(value, list):
                if key == "minItems" and len(value) < arg or key == "maxItems" and len(value) > arg:
                    out.append(f"{at}: violates {key} {arg}")
                if key == "uniqueItems" and arg:
                    if any(same(a, b) for i, a in enumerate(value) for b in value[:i]):
                        out.append(f"{at}: repeated item")
                if key == "items":
                    for i, v in enumerate(value):
                        out += sub(v, arg, f"{at}[{i}]")
        elif key in ("required", "properties", "additionalProperties", "minProperties", "maxProperties"):
            if isinstance(value, dict):
                if key == "required":
                    out += [f"{at}: missing {k}" for k in arg if k not in value]
                elif key == "properties":
                    for k in arg.keys() & value.keys():
                        out += sub(value[k], arg[k], f"{at}.{k}")
                elif key == "additionalProperties":
                    for k in sorted(value.keys() - schema.get("properties", {}).keys()):
                        out += sub(value[k], arg, f"{at}.{k}")
                elif key == "minProperties" and len(value) < arg or key == "maxProperties" and len(value) > arg:
                    out.append(f"{at}: violates {key} {arg}")
        else:
            raise ValueError(f"unsupported keyword {key}")
    return out


def keywords(schema):
    """Visit every subschema, so that an unsupported keyword fails even where no value reaches it."""
    if isinstance(schema, bool):
        return
    validate(None, schema if "$ref" not in schema else {}, schema)
    for key, arg in schema.items():
        if key in ("$defs", "properties"):
            for s in arg.values():
                keywords(s)
        elif key in ("allOf", "anyOf", "oneOf"):
            for s in arg:
                keywords(s)
        elif key in ("not", "if", "then", "else", "items", "additionalProperties"):
            keywords(arg)


# ---- vocabulary ---------------------------------------------------------------------------------


def vocabulary(path):
    """The method statements of vcq.ttl: IRI -> label, specification, deprecated."""
    text = re.sub(r"^\s*#.*$", "", path.read_text(encoding="utf-8"), flags=re.M)
    out = {}
    for m in re.finditer(r'^<(urn:sparq:vcq:method:[^>]+)>((?:[^".<]|"(?:[^"\\]|\\.)*"|<[^>]*>)*)\.\s*$', text, re.M):
        body = m.group(2)
        label = re.search(r'rdfs:label\s+"((?:[^"\\]|\\.)*)"', body)
        home = re.search(r"rdfs:isDefinedBy\s+<([^>]+)>", body)
        out[m.group(1)] = {
            "label": label and label.group(1),
            "specification": home and home.group(1),
            "deprecated": bool(re.search(r"owl:deprecated\s+true", body)),
        }
    missed = set(IRI.findall(text)) - out.keys()
    if missed:
        raise ReadError(f"{path.name}: no statement read for {sorted(missed)}")
    return out


# ---- cell readers -------------------------------------------------------------------------------

SUITE = re.compile(r"(?<![\w-])[a-z][a-z0-9]*(?:-[a-z0-9]+)*-(?:20\d\d|v\d+)(?![\w-])")
KINDS = {"exact": "exact", "contained": "contained", "authenticated matches": "authenticatedMatches"}
POLICY = {
    "T": "TrustListReference",
    "pinned list": "TrustListReference",
    "L": "IssuerKeys",
    "Listed": "IssuerKeys",
    "Listed keys": "IssuerKeys",
    "O": "OpenIssuers",
}
MODES = {"h": "hidden", "hidden": "hidden", "r": "revealed", "revealed": "revealed"}


def kinds(text):
    found = re.findall(r"\b(exact|contained|authenticated matches)\b", text, re.I)
    if not found:
        raise ReadError(f"no result kind in {text!r}")
    return {KINDS[k.lower()] for k in found}


def forms(text):
    found = set(re.findall(r"\b(SELECT|ASK|CONSTRUCT)\b", text))
    if not found:
        raise ReadError(f"no query form in {text!r}")
    return found


def words(text, table):
    out = []
    for w in re.split(r",| or ", text):
        if w.strip() not in table:
            raise ReadError(f"unknown entry {w.strip()!r} in {text!r}")
        out.append(table[w.strip()])
    return out


def pairs(policy, mode):
    """The (policy form, mode) pairs of two cells. Lines of one cell pair with lines of the other."""
    only = re.search(r"\((\w+) (\w+) only\)", mode)
    mode = re.sub(r"\([^)]*\)", "", mode)
    left, right = policy.split("\n"), mode.split("\n")
    if len(left) != len(right):
        left, right = [", ".join(left)], [", ".join(right)]
    out = set()
    for p, m in zip(left, right):
        ms = words(m.lower(), MODES)
        out |= {(a, b) for a in words(p, POLICY) for b in ms}
    if only:
        form, kept = POLICY[only.group(1)], MODES[only.group(2)]
        out = {(a, b) for a, b in out if a != form or b == kept}
    return out


def variant(text):
    m = re.search(r"P-256|P-384|\bbaseline\b", text)
    return m and m.group()


def compatibility(src, profile=None, method=None):
    """The compatibility table: (profile, suite, variant) -> (configurations, {(policy form, mode)}).

    With `method`, only the rows that name it in the column Method count.
    """
    for t in src.tables():
        policy, mode = t.column(r"^Policy"), t.column(r"^Modes?$")
        if policy is None or mode is None or t.column(r"[Ii]dentifier") is None or not t.rows:
            continue
        named, config = t.column(r"^Method$"), t.column(r"^Configurations$")
        out = {}
        for row in t.rows:
            if method and row[named] != method:
                continue
            name = " ".join(row[:policy])
            suite = SUITE.search(name)
            prof = re.search(r"vcq:(\w+)", name)
            if not suite or not (prof or profile):
                raise ReadError(f"{src.path.name}: no suite in the row {name!r}")
            key = (prof.group(1) if prof else profile, suite.group(), variant(name))
            out[key] = (config is not None and row[config], pairs(row[policy], row[mode]))
        return out
    raise ReadError(f"{src.path.name}: no compatibility table")


def unmet(src):
    """The requirements that the document declares unmet or does not claim, each with the adversary.

    The two forms are "X, Y and Z are unmet for ... against quantum adversaries" and "makes no claim
    under X, Y or Z" (or "make no claim"). A further case before "and for every configuration" is
    one for all adversaries. A document with neither form states "The method meets X, Y and Z" for
    exactly VCQ-STM-1, VCQ-STM-2 and VCQ-STM-4.
    """
    ref = r'#mreq\("(VCQ-STM-\d)"\)'
    listed = rf"((?:{ref}(?:, | and | or )?)+)"
    text = re.sub(r"\s+", " ", src.text)
    found = {(q, "all") for m in re.finditer(rf"makes? no claim under {listed}", text)
             for q in re.findall(ref, m.group(1))}
    for m in re.finditer(rf"{listed} (?:is|are) unmet for ([^.]*?) against quantum adversaries", text):
        found |= {(q, "quantum") for q in re.findall(ref, m.group(1))}
        if " and for every" in m.group(3):
            found |= {(q, "all") for q in re.findall(ref, m.group(1))}
    met = [set(re.findall(ref, m.group(1))) for m in re.finditer(rf"[Tt]he method meets {listed}", text)]
    if not found and {"VCQ-STM-1", "VCQ-STM-2", "VCQ-STM-4"} not in met:
        raise ReadError(f"{src.path.name}: no sentence states the unmet requirements")
    return found


class Declaration:
    """The declaration table of a method document: row number -> cells."""

    def __init__(self, src, label):
        start, end = src.section(label)
        self.src = src
        for t in src.tables(start, end):
            if t.column(r"^Row$", r"^Item$") == 0:
                self.rows = {r[0]: r[1:] for r in t.rows}
                return
        raise ReadError(f"{src.path.name}: no declaration table in <{label}>")

    def row(self, number, column=-1):
        if number not in self.rows:
            raise ReadError(f"{self.src.path.name}: no declaration row {number}")
        return self.rows[number][column]


def find_table(src, first, *members):
    """The first table that has these texts in the first column."""
    for t in src.tables():
        column = [r[0] for r in ([t.header] if t.header else []) + t.rows if r]
        if first in column and all(m in column for m in members):
            return t
    raise ReadError(f"{src.path.name}: no table with the row {first!r}")


NO_CHECKS = re.compile(
    r"rejects every credential check|rejects every request that asks for any"
    r"|fails if the request includes any credential check|without credential checks"
)


def no_checks(text):
    if not NO_CHECKS.search(text):
        raise ReadError(f"cannot read the credential checks in {text!r}")
    return set()


def agreed(src, name=None):
    """Whether Supports admits a request that has inputCommitment. VCQ-ANS-3 excludes it."""
    start, end = src.section(src.find_section(r"^Supports\b"))
    for item in re.split(r"\n\+ ", src.text[start:end]):
        if "inputCommitment" in item and "VCQ-ANS-3" in item:
            only = re.search(r"For (\w+), fail", item)
            if not only or only.group(1) == name:
                return False
    return True


def salted(text):
    """Whether a Commit section uses a salt or, for a Pedersen commitment, a random scalar."""
    if re.search(r"absent salt|unsalted", text):
        return False
    if re.search(r"\bsalt\b|uniform scalar", text):
        return True
    raise ReadError(f"cannot read whether the commitment has a salt in {text[:80]!r}")


def commit_section(src):
    start, end = src.section(src.find_section(r"^Commit(ment)?\b"))
    return src.text[start:end]


# ---- one reader per method document -------------------------------------------------------------
#
# Each reader yields (IRI, facts). `suites` maps (profile, suite, variant) to the credential checks
# and the (policy form, mode) pairs. `members` is the parameter table: member -> required, or None
# where the table does not say.


def circuit(specs):
    src = specs["zksparql-circuit-method"]
    decl = Declaration(src, "sec-circ-declaration")
    names = {
        "holder binding": "holderBinding",
        "status": "statusPolicy",
        "validity": "validityTime",
        "freshness": "earliestCreated",
    }
    checks = {}
    for m in re.finditer(r"((?:K\w+(?:, | and )?)+) supports? ([^.]*)\.", decl.row("8d")):
        what = {v for k, v in names.items() if k in m.group(2)}
        if not what and m.group(2) != "no checks":
            raise ReadError(f"cannot read the checks in {m.group()!r}")
        for k in re.findall(r"K\w+", m.group(1)):
            checks[k] = what
    suites = {}
    for key, (cell, modes) in compatibility(src).items():
        per_row = [checks[k] for k in re.findall(r"K\d\w*", cell)]
        if not per_row or any(c != per_row[0] for c in per_row):
            raise ReadError(f"the configurations of {key} differ in their checks")
        suites[key] = (per_row[0], modes)
    table = find_table(src, "inputSuite", "planHash")
    members = {r[0]: "optional" not in r[2] for r in table.rows}
    definitions = src.tables(*src.section("sec-circ-config"))
    plan = specs["zksparql-query-plan"]
    credentials, quads, rows = ([int(n) for n in re.findall(r"\d+", g)]
                                for g in re.findall(r"in \{([^}]*)\}", plan.requirement("PLAN-34"))[:3])
    document, config = map(int, re.findall(r"1…(\d+)", src.requirement("CIRC-42")))
    opening = re.search(r'^ *\[#bid\("openingProfile"\)\].*$', src.text, re.M).group()
    facts = {
        "kinds": kinds(decl.row("5")),
        "forms": forms(src.requirement("CIRC-4").split(".")[0]),
        "suites": suites,
        "agreed": agreed(src),
        "salt": salted(decl.row("12")),
        "hashes": {h for t in definitions for r in t.rows if r[0].startswith("D ") for h in HASH.findall(r[0])},
        "members": members,
        "bounds": {"credentials": max(credentials), "quadsPerCredential": max(quads), "rowsPerTable": max(rows),
                   "documentBytes": document, "configBytes": config},
        "row bounds": rows,
        "values": {"openingProfile": set(re.findall(r"`([^`]+)`", opening))},
        "sources": [src, plan],
        "unmet": unmet(src),
    }
    yield decl.row("1"), facts

    # The opened-scan extension changes parameters and adds configurations. It inherits the rest.
    ext = specs["zksparql-circuit-opened-scans"]
    start, end = ext.section("sec-os-opened")
    iri = IRI.search(ext.text[start:end])
    if not iri:
        raise ReadError(f"{ext.path.name}: no method IRI")
    if not re.search(r"lists no indexed configuration", ext.text):
        raise ReadError(f"{ext.path.name}: a configuration is registered, and this script has no reader for it")
    listed = [k for k in suites if "-pos-" in k[1]]
    if listed:
        raise ReadError(f"{src.path.name}: Table 5 supports {listed}, but the extension has no configuration")
    yield iri.group(), facts | {
        "suites": {},
        "members": members | {"openingProfile": True},
        "bounds": {k: v for k, v in facts["bounds"].items() if k not in ("documentBytes", "configBytes")}
        | {"openedRun": int(re.search(r"`1…(\d+)`", ext.requirement("CIRC-38")).group(1))},
        "values": {"openingProfile": set(re.findall(r"`(indexed[\w-]*)`", ext.requirement("CIRC-38")))},
        "sources": [src, plan, ext],
        "schema suites": {"schnorr-poseidon2-merkle-pos-2026"},
    }


def rows_as_members(table, optional):
    return {r[0]: r[0] not in optional for r in ([table.header] if table.header else []) + table.rows if r[0]}


def limit_table(src):
    t = find_table(src, "datasetBytes", "canonHashCalls")
    return {r[0]: int(r[-1]) for r in t.rows}


def zkvm(specs):
    src = specs["zksparql-zkvm-method"]
    decl = Declaration(src, "sec-zkvm-declaration")
    checks = no_checks(decl.row("8d"))
    start, end = src.section("sec-zkvm-backends")
    backends = set(re.findall(r"urn:sparq:vcq:backend:[\w.:-]+", src.text[start:end]))
    optional = set(re.findall(r"`(\w+)`", src.requirement("ZKVM-11").split("except optional")[1].split(".")[0]))
    yield decl.row("1"), {
        "kinds": kinds(decl.row("5")),
        "forms": forms(decl.row("4")),
        "suites": {k: (checks, m) for k, (_, m) in compatibility(src).items()},
        "agreed": agreed(src),
        "salt": salted(commit_section(src)),
        "hashes": set(HASH.findall(src.requirement("ZKVM-34").split(".")[0])),
        "members": rows_as_members(find_table(src, "artifactDigest", "backend"), optional),
        "limits": limit_table(src),
        "unmet": unmet(src),
        "values": {"backend": backends},
        "sources": [src],
    }


def tee(specs):
    src, base = specs["zksparql-tee-method"], specs["zksparql-zkvm-method"]
    decl = Declaration(src, "sec-tee-declaration")
    checks = no_checks(decl.row("8d"))
    if "`inProofHash` is forbidden" not in src.requirement("TEE-8"):
        raise ReadError("TEE-8 no longer forbids inProofHash")
    table = find_table(src, "platform", "maxAge")
    age = next(r[2] for r in table.rows if r[0] == "maxAge")
    low, high = re.search(r"\((\d+)–(\d+)\)", age).groups()
    yield decl.row("1"), {
        "kinds": kinds(decl.row("5")),
        "forms": forms(decl.row("4")),
        "suites": {k: (checks, m) for k, (_, m) in compatibility(src).items()},
        "agreed": agreed(src),
        "salt": salted(base.requirement(re.search(r"ZKVM-\d+", decl.row("12")).group())),
        "hashes": {SHA256},
        "members": {r[0]: "required" in r[2] for r in table.rows},
        "limits": limit_table(base),
        "unmet": unmet(src),
        "ranges": {"maxAge": (int(low), int(high))},
        "sources": [src, base],
    }


def disclosure(specs):
    src = specs["zksparql-disclosure-methods"]
    decl = Declaration(src, "sec-disc-declaration")
    grammar = find_table(src, "Query", "Triple patterns")
    table = find_table(src, "disclosure", "inProofHash", "suite")
    iris = dict(re.findall(r"(FD|SD) (urn:[\w:-]+)", decl.row("1")))
    for column, name in ((1, "FD"), (2, "SD")):
        rows = compatibility(src, method=name)
        checks = no_checks(decl.row("8d", column))
        cells = {r[0]: r[column] for r in table.rows}
        yield iris[name], {
            "kinds": kinds(decl.row("5", column)),
            "forms": forms(next(r[column] for r in grammar.rows if r[0] == "Query")),
            "suites": {k: (checks, m) for k, (_, m) in rows.items()},
            "agreed": agreed(src, name),
            "salt": salted(commit_section(src)),
            "hashes": set(HASH.findall(cells["inProofHash"])),
            "unmet": unmet(src),
            "members": {m: m != "inProofHash" for m in cells if m != "Member"},
            "values": {m: set(re.findall(r'"([^"]+)"', cells[m])) for m in ("disclosure", "mode", "profile")},
            "sources": [src],
        }


def zkrdf(specs):
    src = specs["zksparql-zkrdf-method"]
    decl = Declaration(src, "sec-zkrdf-declaration")
    if "in hidden mode" not in decl.row("4", 0) or "Listed keys only" not in decl.row("9", 0):
        raise ReadError(f"{src.path.name}: cannot read the policy form and mode")
    checks = no_checks(decl.row("9", 0))
    methods = find_table(src, "ASK v1", "ASK v3")
    names = find_table(src, "Suite", "Result kind string")
    table = find_table(src, "disclosure", "resultKind")
    cells = {r[0]: r[1] for r in table.rows}
    string = {r[0].split(",")[0]: r for r in names.rows}
    for row in methods.rows:
        name, iri, query, kind = row[:4]
        if query == "Superseded":
            continue
        col = names.column(rf"^{re.escape(name)}$")
        profile = "urn:sparq:vcq:" + string["Profile IRI and HEADER"][col]
        if kinds(kind) != {string["Result kind string"][col]}:
            raise ReadError(f"{src.path.name}: two result kinds for {name}")
        yield iri, {
            "kinds": kinds(kind),
            "forms": forms(query),
            "suites": {(profile, string["Suite"][col], None): (checks, {("IssuerKeys", "hidden")})},
            "agreed": agreed(src),
            "salt": salted(commit_section(src)),
            "hashes": {SHA256},
            "unmet": unmet(src),
            "members": {m: True for m in cells},
            "values": {m: set(re.findall(r'"([^"]+)"', cells[m])) for m in ("disclosure", "profile")}
            | {"mode": {string["Fixed mode token (not the signature mode)"][col]}, "resultKind": kinds(kind)},
            "sources": [src],
        }


def required(facts):
    """The members without the optional ones."""
    return {m: need for m, need in facts["members"].items() if need}


def exact(specs):
    src, col = specs["zksparql-exact-method"], specs["zk-columnar-credentials"]
    entry = src.requirement("EXACT-2")
    profile = re.search(r"over whole `vcq:(\w+)`", entry).group(1)
    absent = find_table(src, "validityTime, earliestCreated", "holderBinding", "statusPolicy")
    checks = {n for r in absent.rows for n in r[0].split(", ") if n in CHECKS}
    table = find_table(src, "columnSchema", "minCredentials")
    rows = compatibility(src, profile)
    capacity = next(r[1] for r in table.rows if r[0] == "maxCredentials")
    low, high = map(int, re.search(r"\((\d+)–(\d+)\)", capacity).groups())
    schema_words = [r[0] for r in find_table(col, "LICENCE3").rows]
    if "Reject entries with `parameters.inProofHash`" not in entry:
        raise ReadError("EXACT-2 no longer refuses inProofHash")
    facts = {
        "kinds": kinds(re.search(r"MUST return `(\w+)`", entry).group(1)),
        "forms": forms(src.requirement("EXACT-9").split("Allow only")[1].split(".")[0]),
        "suites": {k: (checks, m) for k, (_, m) in rows.items()},
        "agreed": "For an agreed k" in src.requirement("EXACT-28"),
        "salt": salted(src.requirement("EXACT-28")),
        "unmet": unmet(src),
        "hashes": {SHA256},
        "members": {r[0]: "Omitted if" not in r[1] for r in table.rows},
        "ranges": {"maxCredentials": (low, high)},
        "values": {"profile": {next(r[1] for r in table.rows if r[0] == "profile")}},
        "conditions": [r[0] for r in find_table(src, "no-blank-key").rows],
        "words": schema_words,
        "sources": [src, col],
    }
    for iri in dict.fromkeys(IRI.findall(entry)):
        yield iri, facts

    # The linkable method: COL-42 to COL-47 state the differences.
    request = col.requirement("COL-44")
    if "omits trust lists" not in request or "mode `revealed`" not in request or "pins one issuer" not in request:
        raise ReadError("cannot read the policy form and mode in COL-44")
    suites = find_table(col, "ed25519-columns-link-v3")
    linkable_words = re.search(r"[Tt]he linkable method \([^)]*\) requires? `(\w+)`", src.text).group(1)
    for iri in dict.fromkeys(IRI.findall(request)):
        yield iri, facts | {
            "suites": {(profile, r[0], None): (checks, {("IssuerKeys", "revealed")}) for r in suites.rows},
            "words": [linkable_words],
            "members": required(facts) | {"dataConditions": False},
            "unmet": unmet(col),
            "sources": [src, col],
        }


def exact_pq(specs):
    """The post-quantum method states its differences from the exact method, whose facts it keeps."""
    src = specs["zksparql-exact-pq-method"]
    base = next(exact(specs))[1]
    entry, commit = src.requirement("PQX-10"), src.requirement("PQX-25")
    if "MUST follow" not in entry or "`parameters.inProofHash`" not in entry:
        raise ReadError("PQX-10 no longer takes over the result kind of EXACT-2")
    if "the `parameters` of" not in src.requirement("PQX-11"):
        raise ReadError("PQX-11 no longer takes over the parameters of EXACT-3")
    checks = next(iter(base["suites"].values()))[0]
    yield IRI.search(entry).group(), base | {
        "suites": {k: (checks, m) for k, (_, m) in compatibility(src, "Columns").items()},
        "agreed": "For an agreed k" in commit,
        "salt": "fresh uniform field element b" in commit,
        "unmet": unmet(src),
        "sources": [src, *base["sources"]],
    }


READERS = {
    "zksparql-circuit-method": circuit,
    "zksparql-zkvm-method": zkvm,
    "zksparql-tee-method": tee,
    "zksparql-disclosure-methods": disclosure,
    "zksparql-zkrdf-method": zkrdf,
    "zksparql-exact-method": exact,
    "zksparql-exact-pq-method": exact_pq,
}


def registered_suites(specs):
    """The suite names of Table 4 of Answers and of the Merkle-root registry."""
    src = specs["zksparql-answers"]
    out = set()
    for t in src.tables(*src.section("sec-profile-registry")):
        out |= {s for r in t.rows for s in SUITE.findall(r[1])}
    merkle = specs["zk-merkle-cryptosuite"]
    return out | {s for s in SUITE.findall(merkle.text) if "-merkle-" in s}


# ---- comparison of a record with the facts ------------------------------------------------------


def record_suites(rec):
    return {
        (i["profile"], i.get("cryptosuite", i.get("suite")), i.get("variant")): (
            set(i["credentialChecks"]),
            {(form, mode) for form, modes in i["policies"].items() for mode in modes},
        )
        for i in rec["issuance"]
    }


def compare(name, rec, facts):
    equal(f"{name}: result kinds", set(rec["resultKinds"]), facts["kinds"])
    equal(f"{name}: query forms", set(rec["queryForms"]), facts["forms"])
    equal(f"{name}: agreed commitment", rec["agreedCommitment"], facts["agreed"])
    equal(f"{name}: commitment salt", rec["commitmentSalt"], facts["salt"])
    equal(f"{name}: in-proof hashes", set(rec["inProofHashes"]), facts["hashes"])
    equal(f"{name}: unmet requirements", {(u["requirement"], u["adversary"]) for u in rec["unmet"]}, facts["unmet"])
    ours, theirs = record_suites(rec), facts["suites"]
    check(len(ours) == len(rec["issuance"]), f"{name}: one issuance item per suite")
    equal(f"{name}: suites", set(ours), set(theirs))
    for key in sorted(set(ours) & set(theirs), key=str):
        equal(f"{name}: {key[1]}: credential checks", ours[key][0], theirs[key][0])
        equal(f"{name}: {key[1]}: policy forms and modes", ours[key][1], theirs[key][1])


def strings(schema):
    """The strings that const and enum fix, alone or in an array."""
    if isinstance(schema, list):
        for s in schema:
            yield from strings(s)
    if not isinstance(schema, dict):
        return
    for key, arg in schema.items():
        if key in ("const", "enum"):
            for v in arg if key == "enum" else [arg]:
                yield from (x for x in (v if isinstance(v, list) else [v]) if isinstance(x, str))
        elif key not in ANNOTATIONS:
            yield from strings(arg)


def allowed(prop):
    return [prop["const"]] if "const" in prop else prop["enum"]


def compare_schema(name, rec, schema, facts):
    props = schema["properties"]
    equal(f"{name}: parameters members", set(props), set(facts["members"]))
    if set(props) == set(facts["members"]):
        always = set(schema["required"])
        equal(f"{name}: required parameters", always, {m for m, need in facts["members"].items() if need})
    check(schema.get("additionalProperties") is False, f"{name}: parameters is closed")
    suite = next((props[k] for k in ("inputSuite", "cryptosuite", "suite") if k in props), None)
    if suite:
        expected = facts.get("schema suites", {k[1] for k in facts["suites"]})
        equal(f"{name}: suites in the schema", set(allowed(suite)), expected)
    if "inProofHash" in props:
        equal(f"{name}: hashes in the schema", set(allowed(props["inProofHash"])), facts["hashes"])
    else:
        equal(f"{name}: default hash", set(rec["inProofHashes"]), {SHA256})
    for member, values in facts.get("values", {}).items():
        equal(f"{name}: values of {member}", set(allowed(props[member])), values)
    for member, (low, high) in facts.get("ranges", {}).items():
        equal(f"{name}: range of {member}", (props[member]["minimum"], props[member]["maximum"]), (low, high))
    if "bounds" in facts:
        bounds = props["bounds"]["properties"]
        equal(f"{name}: bounds", {k: (v["minimum"], v["maximum"]) for k, v in bounds.items()},
              {k: (1, v) for k, v in facts["bounds"].items()})
        equal(f"{name}: row bounds", props["tableRowBounds"]["items"]["enum"], facts["row bounds"])
    if "limits" in facts:
        limits = props["limits"]["properties"]
        equal(f"{name}: limits", {k: (v["minimum"], v["maximum"]) for k, v in limits.items()},
              {k: (1, v) for k, v in facts["limits"].items()})
        equal(f"{name}: limits has every member", set(props["limits"]["required"]), set(facts["limits"]))
    if "dataConditions" in props:
        names = facts["conditions"]
        lists = [list(c) for n in range(1, len(names) + 1) for c in itertools.combinations(names, n)]
        equal(f"{name}: data conditions", allowed(props["dataConditions"]), lists)
    if "words" in facts:
        spelt = [bytes(v).decode("ascii") for v in allowed(props["columnSchema"])]
        equal(f"{name}: schema words", spelt, facts["words"])
    # Table cells can break a long string over lines. The comparisons above cover those values.
    read = {key[1] for key in facts["suites"]}.union(*facts.get("values", {}).values())
    text = "\n".join(s.text for s in facts["sources"])
    absent = sorted({s for s in strings(schema) if s not in text and s not in read})
    check(not absent, f"{name}: the specification has each fixed string", str(absent))


# ---- valid and invalid parameters ---------------------------------------------------------------

DIGEST = "u" + "A" * 43
LIMITS = ["datasetBytes", "datasetQuads", "resultRows", "canonQuads", "canonInputBytes", "canonHashCalls",
          "canonPermutationSteps", "canonOutputBytes"]
DROP = object()


def change(base, **changes):
    """A copy of base. `a__b` names member b of member a, and DROP removes the member."""
    out = copy.deepcopy(base)
    for path, value in changes.items():
        *way, last = path.split("__")
        at = out
        for p in way:
            at = at[p]
        if value is DROP:
            del at[last]
        else:
            at[last] = value
    return out


def samples():
    """Family of the IRI -> (valid objects, invalid objects). A family is the IRI without version."""
    noir, acir = (f"urn:sparq:{b}bb:5.0.0-nightly.20260324" for b in ("noir:beta.21:", "acir:"))
    poseidon = "urn:sparq:vcq:hash:poseidon2-bn254"
    schnorr = {
        "inputSuite": "schnorr-poseidon2-merkle-2026",
        "hash": "urn:sparq:vcq:noir-query:poseidon2-cells:v1",
        "backend": noir,
        "generator": "https://example.org/generator#" + "0123456789abcdef" * 2 + "01234567",
        "planHash": DIGEST,
        "bounds": {"credentials": 2, "quadsPerCredential": 16, "rowsPerTable": 8},
        "credentialQuadBounds": [16, 9],
        "envelopeFeatures": 15,
    }
    ecdsa = change(schnorr, inputSuite="ecdsa-rdfc-2019", openingProfile="ecdsa-rdfc-2019", envelopeFeatures=0,
                   bounds__documentBytes=16384, bounds__configBytes=1024)
    lms = change(schnorr, inputSuite="lms-poseidon2-merkle-2026", envelopeFeatures=8)
    mldsa = change(lms, inputSuite="mldsa44-poseidon2-merkle-2026")
    yield "noir-query", (
        [
            schnorr,
            change(schnorr, backend=acir, inProofHash=poseidon),
            change(schnorr, inProofHash=SHA256, tableRowBounds=[2, 8], openingProfile="extended"),
            ecdsa,
            lms,
            change(lms, envelopeFeatures=0),
            mldsa,
            change(schnorr, openingProfile="wide", tableRowBounds=[64], bounds__rowsPerTable=64,
                   bounds__quadsPerCredential=256, credentialQuadBounds=[256, 1]),
            change(schnorr, generator="https://example.org/generator#" + "0123456789abcdef" * 4),
        ],
        [
            change(schnorr, inProofHash=poseidon),
            change(ecdsa, inProofHash=poseidon),
            change(lms, backend=acir),
            change(lms, envelopeFeatures=9),
            change(lms, envelopeFeatures=1),
            change(mldsa, backend=acir),
            change(mldsa, envelopeFeatures=4),
            change(ecdsa, envelopeFeatures=1),
            change(ecdsa, backend=acir),
            change(ecdsa, openingProfile=DROP),
            change(ecdsa, openingProfile="solid"),
            change(ecdsa, bounds__configBytes=DROP),
            change(ecdsa, bounds__documentBytes=16385),
            change(schnorr, bounds__documentBytes=1),
            change(schnorr, openingProfile="ecdsa-rdfc-2019"),
            change(schnorr, bounds__credentials=5),
            change(schnorr, bounds__credentials=1),
            change(schnorr, bounds__openedRun=1),
            change(schnorr, bounds__quadsPerCredential=0),
            change(schnorr, credentialQuadBounds=[16]),
            change(schnorr, credentialQuadBounds=[16, 0]),
            change(schnorr, tableRowBounds=[16]),
            change(schnorr, tableRowBounds=[2], bounds__rowsPerTable=1),
            change(schnorr, tableRowBounds=[3]),
            change(schnorr, envelopeFeatures=16),
            change(schnorr, envelopeFeatures=True),
            change(schnorr, bounds__quadsPerCredential=257),
            change(schnorr, bounds__rowsPerTable=65),
            change(schnorr, tableRowBounds=[64], bounds__rowsPerTable=63),
            change(schnorr, generator="0123456789abcdef" * 2 + "01234567"),
            change(schnorr, generator="https://example.org/generator#" + "0123456789ABCDEF" * 2 + "01234567"),
            change(schnorr, generator="https://example.org/generator#" + "0123456789abcdef" * 2),
            change(schnorr, generator="http://example.org/generator#" + "0123456789abcdef" * 2 + "01234567"),
            change(schnorr, generator="https://user@example.org/generator#" + "0123456789abcdef" * 2 + "01234567"),
            change(schnorr, generator="https://example.org/generator?a#" + "0123456789abcdef" * 2 + "01234567"),
            change(schnorr, planHash="A" * 43),
            change(schnorr, planHash="u" + "A" * 42 + "B"),
            change(schnorr, planHash=DIGEST + "\n"),
        ],
    )
    pos = change(schnorr, inputSuite="schnorr-poseidon2-merkle-pos-2026", openingProfile="indexed",
                 envelopeFeatures=14, bounds__openedRun=64)
    yield "noir-query-pos", (
        [pos, change(pos, openingProfile="indexed-presence", envelopeFeatures=0)]
        + [change(pos, envelopeFeatures=n) for n in range(2, 14, 2)],
        [
            change(pos, bounds__openedRun=DROP),
            change(pos, bounds__openedRun=65),
            change(pos, envelopeFeatures=15),
            change(pos, openingProfile="solid"),
            change(pos, inputSuite="schnorr-poseidon2-merkle-2026"),
        ],
    )
    receipt = {
        "backend": "urn:sparq:vcq:backend:risc0-zkvm:3.2.0:succinct",
        "artifactDigest": DIGEST,
        "cryptosuite": "eddsa-sha256-merkle-2026",
    }
    ones = {k: 1 for k in LIMITS}
    bad_limits = [change(ones, canonHashCalls=65), change(ones, datasetQuads=0), change(ones, resultRows=DROP),
                  change(ones, other=1), {}]
    yield "risc0-authenticated-rdf", (
        [receipt, change(receipt, inProofHash=SHA256, limits=ones)],
        [change(receipt, inProofHash=poseidon), change(receipt, cryptosuite="ecdsa-sd-2023")]
        + [change(receipt, limits=x) for x in bad_limits],
    )
    nitro = {"platform": "aws-nitro", "cryptosuite": "eddsa-rdfc-2022", "maxAge": 600000}
    google = change(nitro, platform="gcp-confidential-space", audience="https://verifier.example")
    yield "tee-attestation", (
        [nitro, google, change(google, limits=ones)],
        [
            change(nitro, audience="https://verifier.example"),
            change(google, audience=DROP),
            change(google, audience=""),
            change(google, audience="https://sts.googleapis.com"),
            change(google, audience="https://sts.google.com"),
            change(google, audience="a" * 513),
            change(nitro, maxAge=0),
            change(nitro, maxAge=600001),
            change(nitro, maxAge=1.5),
            change(nitro, inProofHash=SHA256),
        ]
        + [change(nitro, limits=x) for x in bad_limits],
    )
    full = {"disclosure": "credentials", "mode": "revealed", "parameters": {}, "profile": "credentialGraphs",
            "suite": "eddsa-rdfc-2022"}
    yield "full-disclosure", (
        [full, change(full, suite="ecdsa-rdfc-2019", inProofHash=poseidon)],
        [change(full, mode="hidden"), change(full, suite="ecdsa-sd-2023"), change(full, parameters={"a": 1})],
    )
    views = change(full, disclosure="matchingStatements", profile="positiveDisclosed", suite="ecdsa-sd-2023")
    yield "selective-disclosure", (
        [views, change(views, suite="bbs-2023", mode="hidden", inProofHash=SHA256)],
        [change(views, mode="hidden"), change(views, suite="bbs-2023"), change(views, suite="eddsa-rdfc-2022")],
    )
    masked = {"disclosure": "maskedStatements", "parameters": {}, "profile": "positiveDisclosed"}
    for name, kind, suite, mode, other in (
        ("zkrdf:v1", "contained", "zkrdf-bbs-sha256-v1", "disclosed", "hidden"),
        ("zkrdf:v3", "contained", "zkrdf-bbs-sha256-v2", "disclosed", "hidden"),
        ("zkrdf-matches:ordered-v1", "authenticatedMatches", "zkrdf-matches-bbs-sha256-ordered-v1", "disclosed", "hidden"),
        ("zkrdf-matches:typed-v1", "authenticatedMatches", "zkrdf-matches-bbs-sha256-typed-v1", "hidden", "disclosed"),
        ("zkrdf-matches:compact-v1", "authenticatedMatches", "zkrdf-matches-bbs-sha256-compact-v1", "hidden", "disclosed"),
    ):
        good = change(masked, resultKind=kind, suite=suite, mode=mode)
        yield name, ([good], [change(good, mode=other), change(good, resultKind="exact"),
                              change(good, suite="bbs-2023"), change(good, inProofHash=SHA256)])
    kind_iri = "https://licensing.example/vocab#DrivingLicence"
    columns = {"profile": "algebra-bn254-v16", "schema": kind_iri, "columnSchema": list(b"LICENCE3"),
               "allowedTypes": [kind_iri], "maxCredentials": 2, "minCredentials": 1}
    common = [
        change(columns, maxCredentials=5),
        change(columns, minCredentials=3),
        change(columns, columnSchema="LICENCE3"),
        change(columns, columnSchema=list(b"LICENCE4")),
        change(columns, allowedTypes=[]),
        change(columns, allowedTypes=[kind_iri, kind_iri]),
        change(columns, profile="algebra-bn254-v12"),
        change(columns, profile="algebra-bn254-v13"),
        change(columns, profile="algebra-bn254-v14"),
        change(columns, profile="algebra-bn254-v15"),
        change(columns, inProofHash=SHA256),
        change(columns, pseudonym={"label": "", "uses": 1}),
        change(columns, signedStatus={"maxAgeSeconds": 60, "lists": []}),
        change(columns, dataConditions=[]),
        change(columns, dataConditions=["short-text", "short-iri"]),
        change(columns, dataConditions=["short-iri", "short-iri"]),
        change(columns, dataConditions=["no-blank-key", "few-rows"]),
    ]
    status = {"issuer": 0, "url": "https://issuer.example/status/1", "purpose": "revocation", "bits": 131072,
              "asOf": 0, "expires": 1, "roots": "A" * 299, "signature": "0" * 128}
    registry = change(status, signature="u" + "A" * 3227)
    pseudonym = {"label": "vote 2027-03", "uses": 1}
    yield "exact-g16", (
        [columns, change(columns, minCredentials=0, columnSchema=list(b"TEXTMAP1")), change(columns, maxCredentials=1),
         change(columns, pseudonym=pseudonym, signedStatus={"maxAgeSeconds": 60, "lists": [status]}),
         change(columns, dataConditions=["short-iri", "total-range"]),
         change(columns, dataConditions=["few-rows", "short-iri"])],
        common + [change(columns, signedStatus={"maxAgeSeconds": 60, "lists": [registry]}),
                  change(columns, pseudonym=change(pseudonym, uses=256)),
                  change(columns, signedStatus={"maxAgeSeconds": 60, "lists": [change(status, purpose="message")]}),
                  change(columns, maxCredentials=0, minCredentials=0),
                  change(columns, maxCredentials=3, minCredentials=4)],
    )
    yield "exact-whir", (
        [columns, change(columns, minCredentials=0, columnSchema=list(b"IRIPATH2")), change(columns, maxCredentials=4),
         change(columns, pseudonym=pseudonym, signedStatus={"maxAgeSeconds": 60, "lists": [registry]}),
         change(columns, dataConditions=["few-rows", "total-range"])],
        common + [change(columns, signedStatus={"maxAgeSeconds": 60, "lists": [status]}),
                  change(columns, maxCredentials=0, minCredentials=0),
                  change(columns, maxCredentials=3, minCredentials=4)],
    )
    yield "exact-g16-linkable:compact", (
        [change(columns, minCredentials=2)],
        common
        + [columns, change(columns, minCredentials=0), change(columns, maxCredentials=3, minCredentials=2)]
        + [change(columns, minCredentials=2, columnSchema=list(b"LICWIDE3")),
           change(columns, minCredentials=2, profile="algebra-bn254-v15")],
    )


def try_samples(name, schema, good, bad):
    for i, value in enumerate(good, 1):
        errors = validate(value, schema)
        check(not errors, f"{name}: valid parameters {i}", "; ".join(errors))
    first = good[0]
    derived = [change(first, unknown=1), [], None]
    derived += [change(first, **{m: DROP}) for m in schema["required"]]
    derived += [change(first, **{m: v}) for m in first for v in ("x", None)]
    taken = [str(v)[:160] for v in bad + derived if not validate(v, schema)]
    check(not taken, f"{name}: refuses {len(bad) + len(derived)} invalid parameters", "; ".join(taken))


# ---- examples -----------------------------------------------------------------------------------


def entries(value):
    """Every proof method entry, at any depth: an object with `method`."""
    if isinstance(value, dict):
        if isinstance(value.get("method"), str) and ("parameters" in value or "verificationKey" in value):
            yield value
        for v in value.values():
            yield from entries(v)
    elif isinstance(value, list):
        for v in value:
            yield from entries(v)


def examples(sources, folder):
    """(place, text) of each JSON example."""
    for path in sorted(folder.glob("*.json")):
        yield path.name, path.read_text(encoding="utf-8")
    for src in sources:
        for m in re.finditer(r"```json\n(.*?)```", src.text, re.S):
            yield f"{src.path.name}:{src.line(m.start())}", m.group(1)


def check_examples(sources, folder, schemas):
    seen = 0
    for place, text in examples(sources, folder):
        value = None
        for candidate in (text, "{" + text.strip().rstrip(",") + "}"):
            try:
                value = json.loads(candidate)
                break
            except json.JSONDecodeError:
                pass
        if value is None:
            # A shortened example is not JSON. It must then hold no parameters of a suite method.
            unread = '"parameters"' in text and METHOD in text
            check(not unread, f"{place}: not JSON, and it has no parameters of a suite method")
            continue
        for entry in entries(value):
            seen += 1
            iri = entry["method"]
            if iri in schemas:
                errors = validate(entry.get("parameters"), schemas[iri])
                check(not errors, f"{place}: parameters of {iri}", "; ".join(errors))
            else:
                check(not iri.startswith(METHOD), f"{place}: {iri} is outside the suite, no schema applies",
                      "the suite has no current method with this IRI")
    check(seen > 0, f"examples: {seen} proof method entries read")


# ---- main ---------------------------------------------------------------------------------------


def vector_status(index, document):
    sets = [s for s in index["sets"] if s["document"] == document]
    if not sets:
        raise ReadError(f"vectors/index.json: no set for {document}")
    done = [s for s in sets if s["status"] == "published"]
    if len(done) == len(sets) and not any(s.get("coverage") == "partial" for s in sets):
        return "published"
    return "partial" if done else "none"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--specs", type=Path, default=SPECS)
    ap.add_argument("--ns", type=Path, default=NS)
    ap.add_argument("--examples", type=Path, default=EXAMPLES)
    args = ap.parse_args()

    def load(name):
        return json.loads((args.ns / name).read_text(encoding="utf-8"))

    methods, method_schema = load("methods.json"), load("methods.schema.json")
    keywords(method_schema)
    errors = validate(methods, method_schema)
    check(not errors, "methods.json is valid under methods.schema.json", "; ".join(errors[:8]))
    if errors:
        return 1
    records = {m["iri"]: m for m in methods["methods"]}
    check(len(records) == len(methods["methods"]), "methods.json has one record per IRI")

    specs = {p.stem: Source(p) for p in sorted(args.specs.glob("zk*.typ"))}
    vocab = vocabulary(args.ns / "vcq.ttl")
    equal("methods.json and vcq.ttl name the same methods", set(records), set(vocab))
    named = {iri for s in specs.values() for iri in IRI.findall(s.text)}
    missing = sorted(named - set(records))
    check(not missing, "each method IRI in the specifications has a record", str(missing))

    live = {iri for iri, r in records.items() if r["status"] in ("current", "provisional")}
    for iri, rec in records.items():
        name = iri[len(METHOD) :]
        term = vocab.get(iri)
        if term:
            equal(f"{name}: label", rec["label"], term["label"])
            equal(f"{name}: specification", rec["specification"], term["specification"])
            check(term["deprecated"] == (iri not in live), f"{name}: status agrees with owl:deprecated")
        for field in ("specification", "assurance"):
            if field in rec:
                slug, anchor = rec[field][len(SPEC_URL) :].split("/#")
                found = slug in specs and anchor in specs[slug].labels
                check(found, f"{name}: {field} anchor exists", rec[field])
                if found and field == "specification" and iri not in live:
                    # A revision history can name a retired IRI by its version alone.
                    start, end = specs[slug].section(anchor)
                    text = specs[slug].text[start:end]
                    check(iri in text or f"`{iri.rpartition(':')[2]}`" in text, f"{name}: the section retires the IRI")
        unknown = [s for s in rec.get("supersededBy", []) if s not in records or s == iri]
        check(not unknown, f"{name}: supersededBy names other records", str(unknown))

    declared = {}
    for slug, reader in READERS.items():
        try:
            for iri, facts in reader(specs):
                declared[iri] = facts
        except (ReadError, KeyError, AttributeError, IndexError, ValueError, StopIteration, TypeError) as e:
            check(False, f"{slug}: read the declaration", f"{type(e).__name__}: {e}")
    equal("the records in use are the declared methods", live, set(declared))

    registry = registered_suites(specs)
    index = load("vectors/index.json")
    tries = dict(samples())
    schemas, used = {}, set()
    for iri in sorted(live & set(declared)):
        rec, facts, name = records[iri], declared[iri], iri[len(METHOD) :]
        compare(name, rec, facts)
        for item in rec["issuance"]:
            suite = item.get("cryptosuite", item.get("suite"))
            check(("cryptosuite" in item) == (suite in registry), f"{name}: {suite} is under the right member",
                  "`cryptosuite` is for the suites that Table 4 registers")
        document = rec["specification"][len(SPEC_URL) :].split("/")[0]
        equal(f"{name}: vectors", rec["vectors"], vector_status(index, document))
        file = f"{name.replace(':', '-')}.schema.json"
        equal(f"{name}: parametersSchema", rec["parametersSchema"], PARAMETERS_URL + file)
        path = args.ns / "parameters" / file
        used.add(path)
        if not path.exists():
            check(False, f"{name}: {file} exists")
            continue
        schema = schemas[iri] = json.loads(path.read_text(encoding="utf-8"))
        equal(f"{name}: $id of the schema", schema["$id"], rec["parametersSchema"])
        try:
            keywords(schema)
        except ValueError as e:
            check(False, f"{name}: {file} uses the supported keywords", str(e))
            continue
        compare_schema(name, rec, schema, facts)
        family = name if name in tries else name.rpartition(":")[0]
        check(family in tries, f"{name}: this script has sample parameters")
        if family in tries:
            try_samples(name, schema, *tries[family])
    extra = sorted(p.name for p in set((args.ns / "parameters").iterdir()) - used)
    check(not extra, "each file in parameters/ belongs to a method in use", str(extra))

    check_examples(specs.values(), args.examples, schemas)
    print(f"{len(records)} methods, {len(schemas)} parameters schemas, {len(failures)} failure(s)")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
