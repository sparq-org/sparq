#!/usr/bin/env python3
"""Turns a standard SPARQL benchmark dataset into issuer-signed per-holder credentials.

usage:
  credentialise.py lubm   DATA.nt TBOX.nt OUT_DIR
  credentialise.py watdiv DATA.nt OUT_DIR

The proof methods answer a query over the credentials one holder keeps, not
over a whole dataset. This script partitions the benchmark's data into
credentials, one per subject entity and issuer, picks one holder per holder
profile, and instantiates the per-holder query templates in
queries/<benchmark>/. See README.md for the scheme.

Issuer IRIs name the issuing office (a registrar, a library, a receipts
service), never an entity the credential describes: the selective-disclosure
suites treat statements about the issuer as mandatory and refuse a credential
whose issuer is also described elsewhere in it. Within a wallet every
credential has its own issuer (bbs-2023 and zkRDF take at most one credential
per issuer).

Writes OUT_DIR/fixture.json (read by the proof-method driver, the circuit
driver and the engine baseline), one .nt file per credential and one .rq file
per instantiated query. Needs pyoxigraph (only to evaluate the templates
while choosing holders and constants). Deterministic for a given input.
"""

import hashlib
import json
import re
import sys
import uuid
from pathlib import Path

import pyoxigraph as ox

HERE = Path(__file__).resolve().parent
RDF_TYPE = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
VC = "https://www.w3.org/2018/credentials#"
XSD = "http://www.w3.org/2001/XMLSchema#"
VALID_FROM = f'"2026-09-01T00:00:00Z"^^<{XSD}dateTime>'
UB = "http://swat.cse.lehigh.edu/onto/univ-bench.owl#"
WSDBM = "http://db.uwaterloo.ca/~galuc/wsdbm/"
GR = "http://purl.org/goodrelations/"
# The circuit method's per-credential bound in the paper's campaign; holders
# whose credentials exceed it are not chosen, so every method sees the same
# holder.
MAX_STATEMENTS = 64
PLACEHOLDER = re.compile(r"\{\{(\w+)=([^}]*)\}\}")
NS = uuid.UUID("6f1d3a52-6b0e-4a54-9c1e-5a0e8f3b2d71")


def iri(value):
    return f"<{value}>"


class Data:
    """The benchmark dataset, indexed by subject and by object."""

    def __init__(self, path):
        self.store = ox.Store()
        self.store.bulk_load(path=str(path), format=ox.RdfFormat.N_TRIPLES)

    def out(self, s, p=None):
        node = ox.NamedNode(s)
        pred = ox.NamedNode(p) if p else None
        return [(q.predicate.value, q.object) for q in self.store.quads_for_pattern(node, pred, None, None)]

    def into(self, o, p):
        return sorted(q.subject.value for q in self.store.quads_for_pattern(None, ox.NamedNode(p), ox.NamedNode(o), None))

    def objects(self, s, p):
        return sorted(o.value for _, o in self.out(s, p) if isinstance(o, ox.NamedNode))

    def subjects(self, p, o):
        return self.into(o, p)


class Credential:
    def __init__(self, holder, kind, issuer, subject):
        self.kind, self.issuer, self.subject = kind, issuer, subject
        self.id = f"urn:uuid:{uuid.uuid5(NS, f'{holder}|{kind}|{issuer}|{subject}')}"
        self.lines = set()
        self.add(self.id, RDF_TYPE, iri(VC + "VerifiableCredential"))
        self.add(self.id, RDF_TYPE, iri(kind))
        self.add(self.id, VC + "issuer", iri(issuer))
        self.add(self.id, VC + "credentialSubject", iri(subject))
        self.lines.add(f"{iri(self.id)} {iri(VC + 'validFrom')} {VALID_FROM} .")

    def add(self, s, p, o):
        """o is an already serialised term or a pyoxigraph term."""
        self.lines.add(f"{iri(s)} {iri(p)} {o} .")

    def nquads(self):
        # No blank nodes, so the canonical form is the sorted unique lines.
        return "".join(line + "\n" for line in sorted(self.lines))

    def size(self):
        return len(self.lines)

    def json(self):
        return dict(id=self.id, type=self.kind, issuer=self.issuer, subject=self.subject,
                    statements=self.size(), nquads=self.nquads())


def wallet_store(credentials):
    store = ox.Store()
    for c in credentials:
        store.load(c.nquads().encode(), format=ox.RdfFormat.N_TRIPLES)
    return store


def ask_form(text):
    """The ASK form of a SELECT template: same prologue and WHERE pattern."""
    return re.sub(r"SELECT\s.*?\bWHERE\s*\{", "ASK {", text, count=1, flags=re.S)


def body(text):
    return "\n".join(l for l in text.splitlines() if not l.startswith("#")) + "\n"


def run(store, text):
    result = store.query(text)
    if not hasattr(result, "variables"):
        return bool(result)
    return [tuple(str(row[i]) if row[i] is not None else None for i in range(len(result.variables))) for row in result]


def instantiate(template, store):
    """Keeps the benchmark's constants when the holder's credentials answer the
    query with them; otherwise binds each constant to the first value (in term
    order) under which the query has a solution over the holder's credentials."""
    original = PLACEHOLDER.sub(lambda m: m.group(2), template)
    names = list(dict.fromkeys(m.group(1) for m in PLACEHOLDER.finditer(template)))
    constants = {n: {"value": m.group(2), "original": True} for m in PLACEHOLDER.finditer(template) for n in [m.group(1)]}
    if not names or run(store, original):
        return original, constants
    probe = PLACEHOLDER.sub(lambda m: f"?__{m.group(1)}", template)
    probe = re.sub(r"SELECT\s.*?\bWHERE", "SELECT DISTINCT " + " ".join(f"?__{n}" for n in names) + " WHERE", probe, count=1, flags=re.S)
    rows = sorted(run(store, probe))
    if not rows:
        return original, constants
    values = dict(zip(names, rows[0]))
    for n in names:
        constants[n] = {"value": values[n], "original": False}
    return PLACEHOLDER.sub(lambda m: values[m.group(1)], template), constants


def templates(bench):
    out = []
    for path in sorted((HERE / "queries" / bench).glob("*.rq"), key=lambda p: (len(p.stem), p.stem)):
        text = path.read_text()
        meta = dict(re.findall(r"(holder|primary|tier): ([\w-]+)", text.splitlines()[0]))
        out.append(dict(query=path.stem, text=text, **meta))
    return out


def score(profile_templates, wallet):
    store = wallet_store(wallet)
    hits = originals = 0
    for t in profile_templates:
        text, constants = instantiate(t["text"], store)
        if run(store, body(text)):
            hits += 1
            originals += all(c["original"] for c in constants.values())
    return hits, originals


def choose(name, candidates, build, profile_templates, need):
    """The candidate whose wallet answers the most of its profile's queries
    (then: keeps the most original constants; then: first IRI). Only wallets
    with `need` credentials, each within MAX_STATEMENTS, qualify."""
    best = None
    for c in candidates:
        wallet = build(c)
        if (wallet is None or len(wallet) < need or any(x.size() > MAX_STATEMENTS for x in wallet)
                or len({x.issuer for x in wallet}) < len(wallet)):
            continue
        s = score(profile_templates, wallet)
        if best is None or s > best[0]:
            best = (s, c, wallet)
    if best is None:
        raise SystemExit(f"no {name} holder qualifies")
    print(f"{name}: {best[1]} answers {best[0][0]}/{len(profile_templates)} "
          f"({best[0][1]} with the benchmark's constants)", file=sys.stderr)
    return best[1], best[2]


# ---------------------------------------------------------------- LUBM

class Lubm:
    """Univ-Bench records. The issuer of a record asserts what the record
    implies under the Univ-Bench ontology (precomputed entailment): named
    superclasses, the defined classes Student, Employee, Chair and
    TeachingAssistant, super-properties and hasAlumnus (inverse of degreeFrom)."""

    DEGREES = {"undergraduateDegreeFrom": "UndergraduateDegreeCredential",
               "mastersDegreeFrom": "MastersDegreeCredential",
               "doctoralDegreeFrom": "DoctoralDegreeCredential"}

    def __init__(self, data, tbox):
        self.d = data
        self.sup = {}
        self.superprop = {}
        for line in Path(tbox).read_text().splitlines():
            m = re.match(r"<([^>]+)> <http://www.w3.org/2000/01/rdf-schema#(subClassOf|subPropertyOf)> <([^>]+)> \.", line)
            if m:
                (self.sup if m.group(2) == "subClassOf" else self.superprop).setdefault(m.group(1), set()).add(m.group(3))

    def closure(self, classes):
        seen, todo = set(), list(classes)
        while todo:
            c = todo.pop()
            if c not in seen:
                seen.add(c)
                todo.extend(self.sup.get(c, ()))
        return seen

    def types(self, e):
        return {o.value for p, o in self.d.out(e, RDF_TYPE)}

    def add_types(self, cred, e, extra=()):
        for c in sorted(self.closure(self.types(e) | set(extra))):
            cred.add(e, RDF_TYPE, iri(c))

    def defined(self, e, props):
        extra = set()
        if UB + "takesCourse" in props:
            extra |= {UB + "Student", UB + "Person"}
        if UB + "worksFor" in props or UB + "headOf" in props:
            extra |= {UB + "Employee", UB + "Person"}
        if UB + "headOf" in props:
            extra.add(UB + "Chair")
        if UB + "teachingAssistantOf" in props:
            extra |= {UB + "TeachingAssistant", UB + "Person"}
        return extra

    def organisation(self, cred, dept):
        self.add_types(cred, dept)
        for u in self.d.objects(dept, UB + "subOrganizationOf"):
            cred.add(dept, UB + "subOrganizationOf", iri(u))
            self.add_types(cred, u)

    def record(self, holder, person, kind, dept, skip_types=()):
        """The department's record of `person`: every statement about them
        except degrees and assistantships, with the department, each course's
        type and teacher and the advisor's type."""
        cred = Credential(holder, UB + kind, dept + "/registrar", person)
        props = set()
        for p, o in self.d.out(person):
            if p in (RDF_TYPE,) or p.endswith("DegreeFrom") or p == UB + "teachingAssistantOf":
                continue
            props.add(p)
            cred.add(person, p, o)
            for sp in self.superprop.get(p, ()):
                cred.add(person, sp, o)
                for ssp in self.superprop.get(sp, ()):
                    cred.add(person, ssp, o)
        types = self.types(person) - set(skip_types)
        for c in sorted(self.closure(types | self.defined(person, props))):
            cred.add(person, RDF_TYPE, iri(c))
        self.organisation(cred, dept)
        if kind == "StudentRecordCredential":
            for course in self.d.objects(person, UB + "takesCourse"):
                self.add_types(cred, course)
                for teacher in self.d.subjects(UB + "teacherOf", course):
                    cred.add(teacher, UB + "teacherOf", iri(course))
            for adv in self.d.objects(person, UB + "advisor"):
                self.add_types(cred, adv)
        return cred

    def degree(self, holder, person, prop):
        unis = self.d.objects(person, UB + prop)
        if not unis:
            return None
        u = unis[0]
        cred = Credential(holder, UB + self.DEGREES[prop], u + "/registrar", person)
        cred.add(person, UB + prop, iri(u))
        cred.add(person, UB + "degreeFrom", iri(u))
        cred.add(u, UB + "hasAlumnus", iri(person))
        cred.add(person, RDF_TYPE, iri(UB + "Person"))
        self.add_types(cred, u)
        return cred

    def publications(self, holder, person, univ):
        papers = self.d.subjects(UB + "publicationAuthor", person)
        if not papers:
            return None
        cred = Credential(holder, UB + "PublicationRecordCredential", univ + "/library", person)
        for paper in papers:
            for p, o in self.d.out(paper):
                if p != RDF_TYPE:
                    cred.add(paper, p, o)
            self.add_types(cred, paper)
        return cred

    def assistantship(self, holder, person, univ):
        roles = self.types(person) & {UB + "TeachingAssistant", UB + "ResearchAssistant"}
        if not roles:
            return None
        cred = Credential(holder, UB + "AssistantshipCredential", univ + "/graduate-school", person)
        props = set()
        for course in self.d.objects(person, UB + "teachingAssistantOf"):
            props.add(UB + "teachingAssistantOf")
            cred.add(person, UB + "teachingAssistantOf", iri(course))
            self.add_types(cred, course)
        for c in sorted(self.closure(roles | self.defined(person, props))):
            cred.add(person, RDF_TYPE, iri(c))
        return cred

    def dept_of(self, person, prop):
        depts = self.d.objects(person, prop)
        return depts[0] if depts else None

    def univ_of(self, dept):
        u = self.d.objects(dept, UB + "subOrganizationOf")
        return u[0] if u else None

    def wallets(self):
        """Holder profiles: name -> (candidates, wallet builder, credentials needed)."""
        def grad(p):
            dept = self.dept_of(p, UB + "memberOf")
            univ = self.univ_of(dept)
            w = [self.record("grad", p, "StudentRecordCredential", dept, {UB + "TeachingAssistant", UB + "ResearchAssistant"}),
                 self.degree("grad", p, "undergraduateDegreeFrom"),
                 self.publications("grad", p, univ), self.assistantship("grad", p, univ)]
            return None if None in w else w

        def faculty(p, extra):
            dept = self.dept_of(p, UB + "worksFor") or self.dept_of(p, UB + "headOf")
            univ = self.univ_of(dept)
            w = [self.record(p, p, "EmploymentCredential", dept)]
            for e in extra:
                w.append(self.publications(p, p, univ) if e == "publication" else self.degree(p, p, e))
            return None if None in w else w

        def undergrad(p):
            return [self.record("undergrad", p, "StudentRecordCredential", self.dept_of(p, UB + "memberOf"))]

        persons = lambda c: sorted(self.d.subjects(RDF_TYPE, UB + c))
        return {
            "grad": (persons("GraduateStudent"), grad, 4),
            "chair": ([s for s in persons("FullProfessor") if self.d.objects(s, UB + "headOf")],
                      lambda p: faculty(p, ["doctoralDegreeFrom", "mastersDegreeFrom", "undergraduateDegreeFrom"]), 4),
            "asstprof": (persons("AssistantProfessor"),
                         lambda p: faculty(p, ["publication", "doctoralDegreeFrom", "mastersDegreeFrom"]), 4),
            "undergrad": (persons("UndergraduateStudent")[:400], undergrad, 1),
        }


# ---------------------------------------------------------------- WatDiv

class WatDiv:
    """WSDBM users. The platform issues each user a profile (their own
    statements, minus purchases, plus the country of their location); a
    retailer that offers the purchased product issues a receipt per purchase
    (the purchase, the offer and the product's catalogue entry)."""

    PLATFORM = WSDBM + "Platform"
    PRODUCT_SKIP = {"http://purl.org/stuff/rev#hasReview"}

    def __init__(self, data):
        self.d = data

    def profile(self, user):
        cred = Credential(user, WSDBM + "UserProfileCredential", self.PLATFORM, user)
        for p, o in self.d.out(user):
            if p != WSDBM + "makesPurchase":
                cred.add(user, p, o)
        for city in self.d.objects(user, "http://purl.org/dc/terms/Location"):
            for country in self.d.objects(city, "http://www.geonames.org/ontology#parentCountry"):
                cred.add(city, "http://www.geonames.org/ontology#parentCountry", iri(country))
        return cred

    def receipt(self, user, purchase):
        products = self.d.objects(purchase, WSDBM + "purchaseFor")
        if not products:
            return None
        product = products[0]
        offers = self.d.subjects(GR + "includes", product)
        sellers = sorted((r, o) for o in offers for r in self.d.subjects(GR + "offers", o))
        if not sellers:
            return None
        retailer, offer = sellers[0]
        cred = Credential(user, WSDBM + "PurchaseReceiptCredential", retailer + "/receipts", user)
        cred.add(user, WSDBM + "makesPurchase", iri(purchase))
        for p, o in self.d.out(purchase):
            cred.add(purchase, p, o)
        cred.add(retailer, GR + "offers", iri(offer))
        for p, o in self.d.out(offer):
            cred.add(offer, p, o)
        for p, o in self.d.out(product):
            if p not in self.PRODUCT_SKIP:
                cred.add(product, p, o)
        return cred

    def wallets(self):
        def user(u):
            receipts = []
            issuers = set()
            for purchase in self.d.objects(u, WSDBM + "makesPurchase"):
                r = self.receipt(u, purchase)
                if r is not None and r.issuer not in issuers and r.size() <= MAX_STATEMENTS:
                    receipts.append(r)
                    issuers.add(r.issuer)
                if len(receipts) == 3:
                    break
            return [self.profile(u), *receipts] if len(receipts) == 3 else None

        users = sorted({q.subject.value for q in self.d.store.quads_for_pattern(
            None, ox.NamedNode(WSDBM + "makesPurchase"), None, None)})
        return {"user": (users, user, 4)}


# ---------------------------------------------------------------- driver

def main():
    if len(sys.argv) < 2 or sys.argv[1] not in ("lubm", "watdiv"):
        raise SystemExit(__doc__)
    bench = sys.argv[1]
    data_path = Path(sys.argv[2])
    out = Path(sys.argv[-1])
    data = Data(data_path)
    model = Lubm(data, sys.argv[3]) if bench == "lubm" else WatDiv(data)
    profiles = model.wallets()
    tmpl = templates(bench)
    holders, queries = {}, []
    for name, (candidates, build, need) in profiles.items():
        mine = [t for t in tmpl if t["holder"] == name]
        if not mine:
            continue
        iri_, wallet = choose(f"{bench}/{name}", candidates, build, mine, need)
        holders[name] = dict(iri=iri_, credentials=[c.json() for c in wallet])
        full = wallet_store(wallet)
        for t in mine:
            text, constants = instantiate(t["text"], full)
            primary = None
            if t["primary"] != "none":
                for i, c in enumerate(wallet):
                    if c.kind.endswith(t["primary"]) and run(wallet_store([c]), body(text)):
                        primary = i
                        break
            for form in ("select", "ask"):
                q = text if form == "select" else ask_form(text)
                answers = {}
                sets = {"n4": list(range(len(wallet))) if len(wallet) == 4 else None,
                        "n1": [primary] if primary is not None else None}
                for n, idx in sets.items():
                    if idx is not None:
                        r = run(wallet_store([wallet[i] for i in idx]), body(q))
                        answers[n] = r if isinstance(r, bool) else len(r)
                queries.append(dict(
                    id=f"{bench}-{t['query']}" + ("-ask" if form == "ask" else ""),
                    benchmark=bench, query=t["query"], form=form, tier=t.get("tier"),
                    holder=name, text=body(q), constants=constants,
                    credentials={n: idx for n, idx in sets.items() if idx is not None},
                    answers=answers))
    out.mkdir(parents=True, exist_ok=True)
    sha = hashlib.sha256(data_path.read_bytes()).hexdigest()
    fixture = dict(benchmark=bench, data=data_path.name, data_sha256=sha,
                   max_statements=MAX_STATEMENTS, holders=holders, queries=queries)
    (out / "fixture.json").write_text(json.dumps(fixture, indent=1, sort_keys=True) + "\n")
    for name, h in holders.items():
        for i, c in enumerate(h["credentials"]):
            (out / f"{bench}-{name}-{i}.nt").write_text(c["nquads"])
    for q in queries:
        (out / f"{q['id']}.rq").write_text(q["text"])
    print(f"{bench}: {len(holders)} holders, {len(queries)} queries -> {out}/fixture.json", file=sys.stderr)


if __name__ == "__main__":
    main()
