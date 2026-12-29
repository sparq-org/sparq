#!/usr/bin/env python3
"""Check the vcq vocabulary, JSON-LD context and the normative SHACL shapes (ruling X35).

Inputs, all in this repository:
  site/public/ns/vcq/v1.jsonld   the context https://w3id.org/sparq/vcq/v1
  site/public/ns/vcq/vcq.ttl     the vocabulary https://w3id.org/sparq/vcq#
  site/public/ns/vcq/shapes.ttl  SHACL shapes, normative for the structure of requests and
                                 presentations; site/scripts/gen-vcq-shape-tables.py renders
                                 the specification's property tables from them
  site/scripts/vcq-examples/     the JSON examples of zksparql-answers (section sec-examples),
                                 copied verbatim; fragments are completed from Example 1

Checks:
  1. the context is JSON-LD 1.1 that a processor accepts, with protected terms, and every vcq:
     IRI it maps is described in vcq.ttl (label, comment, isDefinedBy), and the reverse;
  2. each example expands with the two contexts (local copies, no network) to RDF whose
     vocabulary IRIs are all defined: vcq: terms in vcq.ttl, others among the reused terms of
     Table 10. Member names that no context defines are caught by expanding under a sentinel
     @vocab (the lossless test of VCQ-DOC-5);
  3. a request's reuseMode list and a presentation's reuseMode expand to vcq:freshProof, and a
     CONSTRUCT resultGraph yields one named graph linked from the root (Issue 3);
  4. every positive case conforms to shapes.ttl and every mutated copy does not; for requests,
     a fault that step 3 of Validate Query Request reports breaks vcqsh:QueryRequestShape, a
     fault inside a trust requirement breaks vcqsh:TrustRequirementShape alone (step 5), and a
     fault of the issuer policy (step 5) breaks vcqsh:IssuerPolicyShape alone. A request is
     validated as a copy without its top-level `id` (section sec-shapes), so a request whose
     `id` is the IRI of its Multikey conforms;
  5. the JSON-level rules of VCQ-DOC-13 that the shapes cannot see, read from the generated
     tables (site/specs/_generated/vcq-shapes.json): the JSON kind of each member, terms spelled
     as the tables show them, the members that each object itself must have (also each object
     of one Multikey), pairwise different list elements, the `verificationMethod` of a revealed
     signature record, which is the Multikey object under open issuers and an IRI string
     otherwise, and an `id` that is an absolute IRI. Step 3 of Validate Query Request and of
     Verify Answer Presentation leaves out the inside of each trust requirement (step 5 of
     Validate) and of each revealed signature record (Check Revealed Signature Records), apart
     from repeated elements, and the spelling of the presentation's `signatureMode` (step 10 of
     Verify). Single faults that a later step owns pass the part of these rules that step 3
     applies;
  6. the error that Validate Query Request returns for single faults of a request, with the
     order of its steps 3 and 5 (the query of step 4 is valid), equals the error type of the
     baseline: MALFORMED_REQUEST_ERROR or UNSUPPORTED_ISSUER_POLICY_ERROR;
  7. the error that step 2 of Check Revealed Signature Records returns for single faults of the
     records, from the received records alone: MALFORMED_PRESENTATION_ERROR for a member outside
     a closed shape and for `issuer` in a record under an authorization set (listed keys or a
     trust-list reference), REVEALED_SIGNATURE_ERROR for the shape, the rest of VCQ-DOC-13,
     `issuer` missing under open issuers, the index range against the received count, repeated
     messages and key or issuer disagreement. A
     record dropped from a valid presentation, or replaced by a valid record of another
     credential, passes step 2: the number of credentials and the correspondence of the records
     with them are part of S1, which the method proof shows (Verify step 13).

Usage: python3 site/scripts/check-vcq-shapes.py [--spec path/to/zksparql-answers.typ]
With --spec, the fixtures are also compared with the ```json blocks of that source.
Prints the SHA-256 of v1.jsonld. Exit status 0 when every check passes.
Requires: pip install pyld pyshacl (pulls rdflib).
"""

import copy
import hashlib
import json
import re
import sys
from pathlib import Path

import rdflib
from pyld import jsonld
from pyshacl import validate
from rdflib.graph import DATASET_DEFAULT_GRAPH_ID

ROOT = Path(__file__).resolve().parents[2]
NS = ROOT / "site" / "public" / "ns" / "vcq"
EX = Path(__file__).resolve().parent / "vcq-examples"
CRED_V2 = (
    ROOT
    / "crates"
    / "sparq-vc"
    / "tests"
    / "api-fixtures"
    / "contexts"
    / "credentials-v2.jsonld"
)
CRED_V2_SHA256 = "59955ced6697d61e03f2b2556febe5308ab16842846f5b586d7f1f7adec92734"

VCQ = "https://w3id.org/sparq/vcq#"
SEC = "https://w3id.org/security#"
CRED = "https://www.w3.org/2018/credentials#"
RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"
XSD = "http://www.w3.org/2001/XMLSchema#"
SENTINEL = "urn:undefined-term:"

# Table 10 of the specification, plus the datatypes and link property the context uses.
REUSED = {
    SEC + t
    for t in (
        "verificationMethod",
        "cryptosuite",
        "challenge",
        "domain",
        "proofValue",
        "proofPurpose",
        "proof",
        "Multikey",
        "controller",
        "publicKeyMultibase",
        "multibase",
        "cryptosuiteString",
    )
}
REUSED |= {CRED + t for t in ("validFrom", "validUntil", "VerifiablePresentation")}
REUSED |= {RDF + "type", RDF + "JSON"}

FIXTURES = [
    "ex1-request.json",
    "ex1-presentation.json",
    "ex3-open-issuers-record-fragment.json",
    "ex4-trust-list-checks-request-fragment.json",
]

failures = []


def fail(msg):
    failures.append(msg)
    print("FAIL", msg)


def ok(msg):
    print("ok  ", msg)


# ---- local document loader (VCQ-DOC-3: never retrieve a context from the network) -----------

CONTEXT_BYTES = (NS / "v1.jsonld").read_bytes()
cred_bytes = CRED_V2.read_bytes()
if hashlib.sha256(cred_bytes).hexdigest() != CRED_V2_SHA256:
    sys.exit("credentials v2 context copy has an unexpected digest")
DOCS = {
    "https://w3id.org/sparq/vcq/v1": json.loads(CONTEXT_BYTES),
    "https://www.w3.org/ns/credentials/v2": json.loads(cred_bytes),
}


def loader(url, options=None):
    if url not in DOCS:
        raise jsonld.JsonLdError(
            "no local copy of " + url,
            "jsonld.LoadDocumentError",
            code="loading document failed",
        )
    return {
        "contentType": "application/ld+json",
        "contextUrl": None,
        "documentUrl": url,
        "document": copy.deepcopy(DOCS[url]),
    }


OPTS = {"documentLoader": loader, "expandContext": {"@vocab": SENTINEL}}


def to_dataset(doc):
    nq = jsonld.to_rdf(copy.deepcopy(doc), dict(OPTS, format="application/n-quads"))
    ds = rdflib.Dataset()
    ds.parse(data=nq, format="nquads")
    return ds


def union(ds):
    """The union of the dataset's graphs except a result graph (A.6, sec-shapes)."""
    results = set(ds.objects(None, rdflib.URIRef(VCQ + "resultGraph")))
    g = rdflib.Graph()
    for s, p, o, name in ds.quads((None, None, None, None)):
        if name not in results:
            g.add((s, p, o))
    return g


# ---- 1. context and vocabulary ------------------------------------------------------------------

vocab = rdflib.Graph().parse(NS / "vcq.ttl", format="turtle")
RDFS = rdflib.RDFS
described = {str(s) for s in vocab.subjects(RDFS.label, None) if str(s).startswith(VCQ)}
for s in sorted(described):
    if s.endswith("#"):
        continue
    if (rdflib.URIRef(s), RDFS.comment, None) not in vocab:
        fail(f"vcq.ttl: {s} has no rdfs:comment")
ctx = DOCS["https://w3id.org/sparq/vcq/v1"]["@context"]
if ctx.get("@protected") is not True:
    fail("v1.jsonld: terms are not protected")

# Expand each term as a type, to see its IRI through a JSON-LD processor.
term_iris = {}
for term, defn in ctx.items():
    if term.startswith("@") or term in ("id", "type"):
        continue
    iri = defn if isinstance(defn, str) else defn["@id"]
    term_iris[term] = jsonld.expand(
        {"@context": "https://w3id.org/sparq/vcq/v1", "@type": term},
        {"documentLoader": loader},
    )[0]["@type"][0]
    if not term_iris[term].startswith(("http:", "https:")):
        fail(f"v1.jsonld: term {term} does not expand to an absolute IRI ({iri})")
mapped = {i for i in term_iris.values() if i.startswith(VCQ)}
# Terms defined only inside the type-scoped context of QueryAnswerProof.
scoped = ctx["QueryAnswerProof"]["@context"]
for term in scoped:
    exp = jsonld.expand(
        {
            "@context": "https://w3id.org/sparq/vcq/v1",
            "type": "QueryAnswerProof",
            term: "x",
        },
        {"documentLoader": loader},
    )[0]
    if not any(k.startswith(("http:", "https:")) for k in exp if k != "@type"):
        fail(f"v1.jsonld: scoped term {term} of QueryAnswerProof does not expand")
missing_in_ttl = sorted(i for i in mapped if i not in described)
for i in missing_in_ttl:
    fail(f"vcq.ttl lacks {i}, which the context maps")
RESERVED_TRUST = {
    VCQ + t
    for t in (
        "TrustedList",
        "FederationTrustAnchor",
        "RecognitionCredential",
        "TrustFramework",
    )
}
for i in sorted(described - mapped - RESERVED_TRUST - {VCQ}):
    fail(f"v1.jsonld lacks a term for {i}, which vcq.ttl describes")
for i in sorted(described - RESERVED_TRUST - {VCQ}):
    if (rdflib.URIRef(i), RDFS.isDefinedBy, None) not in vocab:
        fail(f"vcq.ttl: {i} has no rdfs:isDefinedBy")
if not failures:
    ok(f"context maps {len(mapped)} vcq: IRIs, all described in vcq.ttl and vice versa")

# ---- fixtures and cases ---------------------------------------------------------------------------

# FIXTURES are the published examples, in document order; the other files are test inputs.
ex = {p.name: json.loads(p.read_text()) for p in sorted(EX.glob("*.json"))}
if "--spec" in sys.argv:
    src = Path(sys.argv[sys.argv.index("--spec") + 1]).read_text()
    blocks = re.findall(r"```json\n(.*?)```", src, re.DOTALL)
    if [json.loads(b) for b in blocks] != [ex[n] for n in FIXTURES]:
        fail(
            "fixtures differ from the ```json blocks of "
            + sys.argv[sys.argv.index("--spec") + 1]
        )
    else:
        ok("fixtures equal the specification's JSON examples")

req = ex["ex1-request.json"]
pres = ex["ex1-presentation.json"]


def merged(base, **changes):
    doc = copy.deepcopy(base)
    for k, v in changes.items():
        if v is None:
            doc.pop(k, None)
        else:
            doc[k] = copy.deepcopy(v)
    return doc


def with_proof(doc, **changes):
    doc = copy.deepcopy(doc)
    for k, v in changes.items():
        if v is None:
            doc["proof"].pop(k, None)
        else:
            doc["proof"][k] = v
    return doc


open_req = merged(req, **ex["ex3-open-issuers-request-fragment.json"])
open_pres = merged(
    pres, signatureMode="revealed", **ex["ex3-open-issuers-record-fragment.json"]
)
checks_req = merged(req, **ex["ex4-trust-list-checks-request-fragment.json"])
construct_pres = merged(
    pres,
    result=None,
    resultGraph={
        "@graph": [{"@id": "https://example.org/s", "https://example.org/p": "o"}]
    },
)

POSITIVE = {
    "Example 1 request (listed keys)": req,
    "Example 1 presentation": pres,
    "Example 3 request fragment in Example 1 (open issuers)": open_req,
    "Example 3 record in Example 1 presentation (revealed)": open_pres,
    "Example 4 request fragment in Example 1 (trust list, checks)": checks_req,
    "derived: request with reuseMode": merged(req, reuseMode=["freshProof"]),
    "derived: presentation with reuseMode": merged(pres, reuseMode="freshProof"),
    "derived: CONSTRUCT presentation": construct_pres,
    "derived: trust-list URL with the scheme in upper case (RFC 9110)": merged(
        checks_req,
        trustedIssuers=[
            dict(
                ex["ex4-trust-list-checks-request-fragment.json"]["trustedIssuers"][0],
                trustListUrl="HTTPS://registry.example/issuers.bin",
            )
        ],
    ),
    "derived: one Multikey in two listed-keys requirements, two controllers": merged(
        req,
        trustedIssuers=[
            req["trustedIssuers"][0],
            dict(
                req["trustedIssuers"][0],
                securingMechanism=["DataIntegrityJcs"],
                verificationMethod=[
                    dict(
                        req["trustedIssuers"][0]["verificationMethod"][0],
                        controller="https://www.mcw.gov.cy/mcw/rtd/other",
                    )
                ],
            ),
        ],
    ),
    "derived: holderBinding with repeated issuers": merged(
        req,
        holderBinding={
            "issuer": ["https://www.mcw.gov.cy/mcw/rtd/", "https://www.mcw.gov.cy/mcw/rtd/"]
        },
    ),
    "derived: request whose id is the IRI of its Multikey": merged(
        req, id=req["trustedIssuers"][0]["verificationMethod"][0]["id"]
    ),
    "derived: open-issuers request with an absolute HTTPS id": merged(
        open_req, id="https://venue.example/requests/1"
    ),
}

listed = req["trustedIssuers"][0]
raw_key = {
    "id": listed["verificationMethod"][0]["id"],
    "type": "NativeIssuerKey",
    "controller": listed["verificationMethod"][0]["controller"],
    "publicKeyMultibase": "uAAEC",
}
registry_key = dict(
    raw_key,
    type="RegistryIssuerKey",
    registryRoot="uAAEC",
    registryEpoch=1,
    registrySize=4,
    registrySignature="uAAEC",
)


def with_key(key, *more):
    """The Example 1 request with other keys in its listed-keys requirement (VCQ-REQ-10)."""
    return merged(req, trustedIssuers=[dict(listed, verificationMethod=[key, *more])])


def without(key, member):
    return {k: v for k, v in key.items() if k != member}


POSITIVE["derived: listed NativeIssuerKey (VCQ-REQ-10)"] = with_key(raw_key)
POSITIVE["derived: listed RegistryIssuerKey (VCQ-REQ-10)"] = with_key(registry_key)

entry = req["proofMethod"][0]
record = ex["ex3-open-issuers-record-fragment.json"]["revealedSignature"][0]
NEGATIVE = {
    "request without query": merged(req, query=None),
    "request without challenge": merged(req, challenge=None),
    "request without proofMethod": merged(req, proofMethod=None),
    "request with an extra defined member (result)": merged(
        req, result={"boolean": True}
    ),
    "request with an undefined member": merged(req, extra=1),
    "request with query as a number": merged(req, query=42),
    "request with a negative bound": merged(req, maxResultSize=-1),
    "request with a non-time validFrom": merged(req, validFrom="yesterday"),
    "request with validFrom after validUntil": merged(
        req, validFrom="2026-12-13T11:00:00Z"
    ),
    "request with an entry without verificationKey": merged(
        req, proofMethod=[{k: v for k, v in entry.items() if k != "verificationKey"}]
    ),
    "request with an extra entry member": merged(
        req, proofMethod=[dict(entry, query="x")]
    ),
    "request with two entries for one method": merged(
        req, proofMethod=[entry, dict(entry, verificationKey="uAA")]
    ),
    "listed keys without issuer (VCQ-REQ-10)": merged(
        req,
        trustedIssuers=[
            {k: v for k, v in req["trustedIssuers"][0].items() if k != "issuer"}
        ],
    ),
    "trust requirement without securingMechanism (VCQ-REQ-11)": merged(
        open_req, trustedIssuers=[{"type": "OpenIssuers"}]
    ),
    "trust-list reference with a member of another form (VCQ-DOC-13)": merged(
        checks_req,
        trustedIssuers=[
            dict(
                ex["ex4-trust-list-checks-request-fragment.json"]["trustedIssuers"][0],
                issuer="https://www.mcw.gov.cy/mcw/rtd/",
            )
        ],
    ),
    "Multikey with two keys for one id (VCQ-REQ-10)": merged(
        req,
        trustedIssuers=[
            req["trustedIssuers"][0],
            dict(
                req["trustedIssuers"][0],
                verificationMethod=[
                    dict(
                        req["trustedIssuers"][0]["verificationMethod"][0],
                        publicKeyMultibase="z6MkOther",
                    )
                ],
            ),
        ],
    ),
    "Multikey of a listed-keys requirement with another type (VCQ-REQ-10)": merged(
        req,
        trustedIssuers=[
            dict(
                req["trustedIssuers"][0],
                verificationMethod=[
                    dict(
                        req["trustedIssuers"][0]["verificationMethod"][0],
                        type="https://example.org/OtherKey",
                    )
                ],
            )
        ],
    ),
    "Multikey with registry members (VCQ-REQ-10)": with_key(
        dict(registry_key, type="Multikey")
    ),
    "issuer key of type NativeIssuerKey with a registry member": with_key(
        dict(raw_key, registryRoot="uAAEC")
    ),
    "issuer key of type NativeIssuerKey without controller": with_key(
        without(raw_key, "controller")
    ),
    **{
        f"issuer key of type RegistryIssuerKey without {m}": with_key(
            without(registry_key, m)
        )
        for m in ("publicKeyMultibase", "registryRoot", "registryEpoch", "registrySize",
                  "registrySignature")
    },
    "issuer key of type RegistryIssuerKey with a negative epoch": with_key(
        dict(registry_key, registryEpoch=-1)
    ),
    "issuer key of type RegistryIssuerKey with a string size": with_key(
        dict(registry_key, registrySize="many")
    ),
    "issuer key of type RegistryIssuerKey with an extra defined member (issuer)": with_key(
        dict(registry_key, issuer="https://www.mcw.gov.cy/mcw/rtd/")
    ),
    "issuer key of two types": with_key(
        dict(raw_key, type=["Multikey", "NativeIssuerKey"])
    ),
    "issuer key with one id and two registry states": with_key(
        registry_key, dict(registry_key, registryEpoch=2)
    ),
    "issuer key with one id and two types": with_key(
        raw_key, dict(raw_key, type="Multikey")
    ),
    "trust requirement with an extra defined member (query)": merged(
        req, trustedIssuers=[dict(req["trustedIssuers"][0], query="ASK {}")]
    ),
    "trust-list reference made from listed keys by its type alone (VCQ-DOC-13)": merged(
        req, trustedIssuers=[dict(req["trustedIssuers"][0], type="TrustListReference")]
    ),
    "request without cryptosuite for a Data Integrity profile": merged(
        req, cryptosuite=None
    ),
    "request with the retired signatureMode disclosed": merged(
        req, signatureMode=["disclosed"]
    ),
    "request with signatureMode hidden and the retired disclosed": merged(
        req, signatureMode=["hidden", "disclosed"]
    ),
    "request with reuseMode lacking freshProof": merged(req, reuseMode=["linkedReuse"]),
    "request with a non-boolean allowMissingStatus": merged(
        checks_req,
        statusPolicy={"acceptedSnapshot": ["uJ9x1"], "allowMissingStatus": "no"},
    ),
    "presentation without proof": merged(pres, proof=None),
    "presentation without requestDigest": merged(pres, requestDigest=None),
    "presentation with an extra defined member (query)": merged(pres, query="ASK {}"),
    "presentation with an unknown signatureMode": merged(pres, signatureMode="bogus"),
    "presentation with the retired signatureMode disclosed": merged(
        pres, signatureMode="disclosed"
    ),
    "presentation with result and resultGraph": merged(
        construct_pres, result={"head": {}, "boolean": True}
    ),
    "presentation with reuseMode linkedReuse": merged(pres, reuseMode="linkedReuse"),
    "presentation with records in hidden mode": merged(
        open_pres, signatureMode="hidden"
    ),
    "record without signatureValue": merged(
        open_pres,
        revealedSignature=[{k: v for k, v in record.items() if k != "signatureValue"}],
    ),
    "record with issuer and a key IRI only": merged(
        open_pres,
        revealedSignature=[
            dict(record, verificationMethod="https://university.example/keys#1")
        ],
    ),
    "record whose Multikey has another type (VCQ-PRE-6)": merged(
        open_pres,
        revealedSignature=[
            dict(
                record,
                verificationMethod=dict(
                    record["verificationMethod"], type="https://example.org/OtherKey"
                ),
            )
        ],
    ),
    "record with an extra defined member (query)": merged(
        open_pres, revealedSignature=[dict(record, query="ASK {}")]
    ),
    "proof without proofPurpose": with_proof(pres, proofPurpose=None),
    "proof with an extra member (query)": with_proof(pres, query="x"),
    "proof with a wrong proofPurpose": with_proof(pres, proofPurpose="assertionMethod"),
}

tlr = ex["ex4-trust-list-checks-request-fragment.json"]["trustedIssuers"][0]
# Single faults of the issuer policy: step 5 of Validate Query Request
# (UNSUPPORTED_ISSUER_POLICY_ERROR), so vcqsh:QueryRequestShape must accept them.
POLICY = {
    "request mixing two forms of issuer policy (VCQ-REQ-7)": merged(
        req,
        trustedIssuers=[
            req["trustedIssuers"][0],
            {"type": "OpenIssuers", "securingMechanism": ["DataIntegrityRdfc"]},
        ],
    ),
    "trust requirement with a type outside Table 2 (VCQ-REQ-7)": merged(
        open_req,
        trustedIssuers=[{"type": "IssuanceProfile", "securingMechanism": ["DataIntegrityRdfc"]}],
    ),
    "trust requirement with two types, one outside Table 2 (VCQ-REQ-7)": merged(
        open_req,
        trustedIssuers=[
            dict(
                open_req["trustedIssuers"][0],
                type=["OpenIssuers", "https://example.org/extra"],
            )
        ],
    ),
    "trust requirement without type (VCQ-REQ-7)": merged(
        open_req, trustedIssuers=[{"securingMechanism": ["DataIntegrityRdfc"]}]
    ),
    "two trust-list references (VCQ-REQ-8)": merged(
        checks_req,
        trustedIssuers=[tlr, dict(tlr, trustListUrl="https://registry.example/other.bin")],
    ),
    "trust-list reference without trustListUrl (VCQ-REQ-8)": merged(
        checks_req,
        trustedIssuers=[{k: v for k, v in tlr.items() if k != "trustListUrl"}],
    ),
    "trust-list reference without trustListDigest (VCQ-REQ-8)": merged(
        checks_req,
        trustedIssuers=[{k: v for k, v in tlr.items() if k != "trustListDigest"}],
    ),
    "trust-list reference with two different HTTPS URLs (VCQ-REQ-8)": merged(
        checks_req,
        trustedIssuers=[
            dict(
                tlr,
                trustListUrl=[
                    "https://registry.example/issuers.bin",
                    "https://registry.example/other.bin",
                ],
            )
        ],
    ),
    "trust-list URL as a number (VCQ-REQ-8)": merged(
        checks_req, trustedIssuers=[dict(tlr, trustListUrl=42)]
    ),
    "trust-list URL with the scheme ftp (VCQ-REQ-8)": merged(
        checks_req,
        trustedIssuers=[dict(tlr, trustListUrl="ftp://registry.example/issuers.bin")],
    ),
    "open issuers with signatureMode hidden (VCQ-REQ-9)": merged(
        open_req, signatureMode=["hidden"]
    ),
    "open issuers with two requirements (VCQ-REQ-9)": merged(
        open_req,
        trustedIssuers=[
            open_req["trustedIssuers"][0],
            {"type": "OpenIssuers", "securingMechanism": ["DataIntegrityJcs"]},
        ],
    ),
    "request naming a reserved profile (VCQ-ISS-3)": merged(
        req,
        trustedIssuers=[dict(req["trustedIssuers"][0], securingMechanism=["VcSdJwt"])],
    ),
}
# Faults that step 3 reports (MALFORMED_REQUEST_ERROR): vcqsh:QueryRequestShape rejects them.
STEP3 = [n for n in NEGATIVE if n.startswith("request")]
# Faults inside a trust requirement, which step 5 reports (MALFORMED_REQUEST_ERROR):
# vcqsh:QueryRequestShape accepts them and vcqsh:TrustRequirementShape rejects them.
STEP5_STRUCTURE = [
    n
    for n in NEGATIVE
    if n.startswith(("listed keys", "trust requirement", "trust-list", "Multikey", "issuer key"))
]

# ---- 2. and 3. expansion ------------------------------------------------------------------------


def check_iris(name, ds):
    result_graphs = {o for o in ds.objects(None, rdflib.URIRef(VCQ + "resultGraph"))}
    bad = set()
    for s, p, o, g in ds.quads((None, None, None, None)):
        if g in result_graphs:
            continue
        terms = [p] + (
            [o] if p == rdflib.RDF.type or isinstance(o, rdflib.URIRef) else []
        )
        if isinstance(o, rdflib.Literal) and o.datatype:
            terms.append(o.datatype)
        for t in terms:
            t = str(t)
            if (
                t.startswith(SENTINEL)
                or t.startswith(VCQ)
                and t not in described
                or t.startswith((SEC, CRED, RDF))
                and t not in REUSED
            ):
                bad.add(t)
        if not str(p).startswith((VCQ, SEC, CRED, RDF)):
            bad.add(str(p))
    return bad


datasets = {}
for name, doc in POSITIVE.items():
    try:
        ds = to_dataset(doc)
    except Exception as e:  # noqa: BLE001 - report any processor error as a failure
        fail(f"expand {name}: {e}")
        continue
    datasets[name] = ds
    bad = check_iris(name, ds)
    if bad:
        fail(f"expand {name}: undefined IRIs {sorted(bad)}")
    else:
        ok(f"expand {name}: {len(ds)} quads, all IRIs defined")

fresh = rdflib.URIRef(VCQ + "freshProof")
for name in ("derived: request with reuseMode", "derived: presentation with reuseMode"):
    if name in datasets and (
        None,
        rdflib.URIRef(VCQ + "reuseMode"),
        fresh,
    ) not in union(datasets[name]):
        fail(f"{name}: reuseMode does not expand to vcq:freshProof")
    elif name in datasets:
        ok(f"{name}: reuseMode expands to vcq:freshProof")

if "derived: CONSTRUCT presentation" in datasets:
    ds = datasets["derived: CONSTRUCT presentation"]
    links = list(ds.objects(None, rdflib.URIRef(VCQ + "resultGraph")))
    proof = list(ds.objects(None, rdflib.URIRef(SEC + "proof")))
    names = {
        str(g)
        for _, _, _, g in ds.quads((None, None, None, None))
        if g is not None and g != DATASET_DEFAULT_GRAPH_ID
    }
    target = (
        rdflib.URIRef("https://example.org/s"),
        rdflib.URIRef("https://example.org/p"),
        rdflib.Literal("o"),
    )
    if (
        len(links) == 1
        and target in ds.graph(links[0])
        and names == {str(links[0]), str(proof[0])}
    ):
        ok("resultGraph yields one named graph linked from the root (VCQ-PRE-10)")
    else:
        fail(
            f"resultGraph does not yield one linked named graph: links {links}, graphs {names}"
        )

# ---- 4. shapes ----------------------------------------------------------------------------------

shapes = rdflib.Graph().parse(NS / "shapes.ttl", format="turtle")


SH_TARGET = rdflib.URIRef("http://www.w3.org/ns/shacl#targetClass")
SHAPES_NS = "https://w3id.org/sparq/vcq/shapes#"


def shape_copy(doc):
    """The document whose RDF the shapes check (section sec-shapes): for a query request, a copy
    without its top-level `id`, so that its root is a blank node; every Multikey keeps its `id`.
    The request digest and the JSON-level rules use the request as received."""
    types = doc.get("type")
    types = types if isinstance(types, list) else [types]
    if "QueryAnswerPresentation" in types or "id" not in doc:
        return doc
    return {k: v for k, v in doc.items() if k != "id"}


def conforms(doc, only=None):
    """Validate against all shapes, or with `only` against that one target shape alone.

    `TrustRequirementShape` has no target of its own: it is then applied to every element of
    `trustedIssuers`, as vcqsh:IssuerPolicyShape applies it."""
    g = shapes
    if only is not None:
        g = rdflib.Graph()
        for t in shapes:
            if t[1] == SH_TARGET and t[0] != rdflib.URIRef(SHAPES_NS + only):
                continue
            g.add(t)
        if only == "TrustRequirementShape":
            g.add((
                rdflib.URIRef(SHAPES_NS + only),
                rdflib.URIRef("http://www.w3.org/ns/shacl#targetObjectsOf"),
                rdflib.URIRef(VCQ + "trustedIssuers"),
            ))
    conf, _, text = validate(
        union(to_dataset(shape_copy(doc))),
        shacl_graph=g,
        inference="none",
        allow_warnings=False,
    )
    return conf, text


for name, doc in POSITIVE.items():
    conf, text = conforms(doc)
    if conf:
        ok(f"shapes accept {name}")
    else:
        fail(f"shapes reject {name}:\n{text}")

# The copy rule of sec-shapes is load-bearing: validated with its `id`, the request whose `id`
# names its Multikey shares one node with the key, which then has two types and the key's
# members, and vcqsh:QueryRequestShape rejects it.
SAME_ID = "derived: request whose id is the IRI of its Multikey"
kept, _, _ = validate(
    union(to_dataset(POSITIVE[SAME_ID])),
    shacl_graph=shapes,
    inference="none",
    allow_warnings=False,
)
if kept:
    fail(f"shapes accept {SAME_ID} also with its id kept (the copy rule is untested)")
else:
    ok(f"with its id kept the shapes reject {SAME_ID}; the copy without it conforms")

for name, doc in NEGATIVE.items():
    try:
        conf, _ = conforms(doc)
    except Exception as e:  # noqa: BLE001 - a processor error also rejects the document
        ok(f"rejected {name} (processor error: {type(e).__name__})")
        continue
    if conf:
        fail(f"shapes accept the mutated case: {name}")
    else:
        ok(f"shapes reject {name}")

for name in STEP3:
    try:
        conf, _ = conforms(NEGATIVE[name], only="QueryRequestShape")
    except Exception:  # noqa: BLE001
        conf = False
    if conf:
        fail(f"vcqsh:QueryRequestShape accepts a step-3 fault: {name}")
    else:
        ok(f"step 3: vcqsh:QueryRequestShape rejects {name}")

for name in STEP5_STRUCTURE:
    req_ok, text = conforms(NEGATIVE[name], only="QueryRequestShape")
    try:
        trust_ok, _ = conforms(NEGATIVE[name], only="TrustRequirementShape")
    except Exception:  # noqa: BLE001
        trust_ok = False
    if not req_ok:
        fail(f"trust requirement fault rejected at step 3: {name}:\n{text}")
    elif trust_ok:
        fail(f"vcqsh:TrustRequirementShape accepts {name}")
    else:
        ok(f"step 5: vcqsh:TrustRequirementShape rejects {name}")

for name, doc in POLICY.items():
    req_ok, text = conforms(doc, only="QueryRequestShape")
    pol_ok, _ = conforms(doc, only="IssuerPolicyShape")
    if not req_ok:
        fail(f"step 5 fault rejected at step 3: {name}:\n{text}")
    elif pol_ok:
        fail(f"vcqsh:IssuerPolicyShape accepts {name}")
    else:
        ok(f"step 5: vcqsh:IssuerPolicyShape alone rejects {name}")

# ---- 5. JSON-level rules of VCQ-DOC-13 ------------------------------------------------------------

TABLES = {
    s["shape"]: s
    for s in json.loads(
        (ROOT / "site" / "specs" / "_generated" / "vcq-shapes.json").read_text()
    )["shapes"]
}
FORMS = {
    "IssuerKeys": "vcqsh:IssuerKeysShape",
    "TrustListReference": "vcqsh:TrustListReferenceShape",
    "OpenIssuers": "vcqsh:OpenIssuersShape",
}
NESTED = {
    "proofMethod": "vcqsh:ProofMethodEntryShape",
    "holderBinding": "vcqsh:HolderBindingShape",
    "statusPolicy": "vcqsh:StatusPolicyShape",
    "revealedSignature": "vcqsh:RevealedSignatureRecordShape",
    "proof": "vcqsh:QueryAnswerProofShape",
}
# The issuer key types of a listed-keys requirement (VCQ-REQ-10). An object of another type is
# measured as a Multikey, whose `type` it then lacks.
KEY_TYPES = {
    "NativeIssuerKey": "vcqsh:NativeIssuerKeyShape",
    "RegistryIssuerKey": "vcqsh:RegistryIssuerKeyShape",
}


ABSOLUTE_IRI = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")
# Members whose presence, count and JSON kind step 5 of Validate Query Request tests with the
# issuer policy (VCQ-REQ-8, UNSUPPORTED_ISSUER_POLICY_ERROR), after the trust requirement's
# structure.
STEP5_MEMBERS = {("vcqsh:TrustListReferenceShape", "trustListUrl"),
                 ("vcqsh:TrustListReferenceShape", "trustListDigest")}


def repeats(v, where, exempt=False):
    """Lists with an element twice (VCQ-DOC-13), in a JSON value and the values inside it."""
    errs = []
    if isinstance(v, list):
        keys = [json.dumps(x, sort_keys=True) for x in v]
        if not exempt and len(set(keys)) < len(keys):
            errs.append(f"{where}: a list repeats an element")
        for i, x in enumerate(v):
            errs += repeats(x, f"{where}[{i}]")
    elif isinstance(v, dict):
        for k, x in v.items():
            if k not in ("result", "parameters", "resultGraph"):
                errs += repeats(x, f"{where}.{k}")
    return errs


# The request terms of the issuance profiles that the vocabulary defines (Table 4).
PROFILE_TERMS = {str(p)[len(VCQ):] for p in
                 vocab.subjects(rdflib.RDF.type, rdflib.URIRef(VCQ + "IssuanceProfile"))}


# The prefixes that the context maps to a namespace. An IRI string that starts with one is a
# compact IRI, which expansion changes (VCQ-DOC-13).
CONTEXT_PREFIXES = tuple(
    term + ":" for term, defn in ctx.items()
    if isinstance(defn, str) and defn.startswith("http") and defn.endswith(("#", "/")))
if "vcq:" not in CONTEXT_PREFIXES:
    fail("v1.jsonld: the prefix vcq is not found among the context's prefixes")


def external_iri(v):
    """An absolute IRI that expansion leaves unchanged, outside the vcq namespace, whose names have
    request terms instead (VCQ-DOC-13, VCQ-REQ-11)."""
    return bool(ABSOLUTE_IRI.match(v)) and not v.startswith((VCQ, *CONTEXT_PREFIXES))


def json_errors(doc, shape, open_issuers, where="top", step3=False, step5=False):
    """Breaches of the JSON-level rules of VCQ-DOC-13 in one object and the objects inside it.

    With step3, only the part that step 3 of Validate Query Request or of Verify Answer
    Presentation applies: nothing inside a trust requirement or a revealed signature record
    apart from repeated elements. With step5, the part that step 5 of Validate Query Request
    tests as the structure of a trust requirement, without `trustListUrl` and
    `trustListDigest`."""
    errs = []
    rows = {r["member"]: r for r in TABLES[shape]["properties"]}
    for m, r in rows.items():
        if step5 and (shape, m) in STEP5_MEMBERS:
            continue
        if r["minCount"] and m not in doc:
            errs.append(f"{where}: object lacks its own {m}")
    for m, v in doc.items():
        if m == "@context" or m not in rows:
            continue  # member names: VCQ-DOC-4 and the closed shapes
        r = rows[m]
        if m in ("result", "parameters"):
            continue  # a JSON value
        if m == "resultGraph":
            continue  # exempt
        if step5 and (shape, m) in STEP5_MEMBERS:
            continue  # with the issuer policy (VCQ-REQ-8)
        record_vm = shape == "vcqsh:RevealedSignatureRecordShape" and m == "verificationMethod"
        per = r.get("maxCountPerObject") or r["maxCount"]
        terms = [r["hasValue"]] if r["hasValue"] else r["in"]
        many = (per is None or per > 1) and not r["hasValue"]
        if many and not isinstance(v, list):
            errs.append(f"{where}.{m}: a list is a JSON array")
            continue
        if many:
            exempt = shape == "vcqsh:HolderBindingShape" and m == "issuer"
            keys = [json.dumps(x, sort_keys=True) for x in v]
            if not exempt and len(set(keys)) < len(keys):
                errs.append(f"{where}.{m}: a list repeats an element")
        if step3 and m in ("trustedIssuers", "revealedSignature"):
            if not all(isinstance(x, dict) for x in v):
                errs.append(f"{where}.{m}: object expected")
            for i, x in enumerate(v):
                errs += repeats(x, f"{where}.{m}[{i}]")
            # the rest inside: step 5 of Validate Query Request (trust requirements),
            # Check Revealed Signature Records (records)
            continue
        if r["path"] == "@id":
            if not isinstance(v, str) or not ABSOLUTE_IRI.match(v):
                errs.append(f"{where}.{m}: {v!r} is not an absolute IRI")
            continue
        for x in v if many else [v]:
            if record_vm:
                want = dict if open_issuers else str
                if not isinstance(x, want):
                    errs.append(f"{where}.{m}: {want.__name__} expected")
                elif open_issuers:
                    errs += json_errors(x, "vcqsh:MultikeyShape", open_issuers, f"{where}.{m}")
                continue
            if terms is not None:
                if step3 and shape == "vcqsh:QueryAnswerPresentationShape" and m == "signatureMode":
                    if not isinstance(x, str):
                        errs.append(f"{where}.{m}: string expected")
                    continue  # spelling: step 10 of Verify Answer Presentation
                if x not in terms:
                    errs.append(f"{where}.{m}: {x!r} is not spelled as one of {terms}")
                continue
            kind = r["datatype"] or r["nodeKind"]
            if r["node"] or kind in ("sh:BlankNode", "sh:BlankNodeOrIRI"):
                if not isinstance(x, dict):
                    errs.append(f"{where}.{m}: object expected")
                    continue
                if m == "trustedIssuers":
                    t = x.get("type")
                    sub = FORMS.get(t) if isinstance(t, str) else None
                    if sub is None:
                        errs.append(f"{where}.{m}: type {t!r} is not one term of Table 2")
                elif m == "verificationMethod":
                    t = x.get("type")
                    sub = KEY_TYPES.get(t if isinstance(t, str) else None, "vcqsh:MultikeyShape")
                else:
                    sub = NESTED.get(m)
                if sub:
                    errs += json_errors(x, sub, open_issuers, f"{where}.{m}", step3)
            elif kind == "xsd:nonNegativeInteger":
                if not isinstance(x, int) or isinstance(x, bool):
                    errs.append(f"{where}.{m}: number expected")
            elif kind == "xsd:boolean":
                if not isinstance(x, bool):
                    errs.append(f"{where}.{m}: boolean expected")
            elif not isinstance(x, str):
                errs.append(f"{where}.{m}: string expected")
            elif m == "securingMechanism" and x not in PROFILE_TERMS and not external_iri(x):
                errs.append(f"{where}.{m}: {x!r} is neither a Table 4 term nor an external "
                            "profile's absolute IRI")
    return errs


def form_errors(request):
    """Step 5 of Validate Query Request, first test: the `type` of each trust requirement is
    one JSON string that is a term of Table 2, the same for all (VCQ-REQ-7)."""
    types = [t.get("type") for t in request["trustedIssuers"]]
    errs = [f"trustedIssuers[{i}].type: {t!r} is not one term of Table 2"
            for i, t in enumerate(types) if not isinstance(t, str) or t not in FORMS]
    if len({json.dumps(t) for t in types}) > 1:
        errs.append("trustedIssuers: the requirements differ in type")
    return errs


def structure_errors(request):
    """Step 5 of Validate Query Request, second test: the rest of VCQ-DOC-13 inside each trust
    requirement, without the presence, count and JSON kind of the trust-list members."""
    errs = []
    for i, t in enumerate(request["trustedIssuers"]):
        sub = FORMS.get(t.get("type")) if isinstance(t.get("type"), str) else None
        if sub:
            errs += json_errors(t, sub, False, f"top.trustedIssuers[{i}]", step5=True)
    return errs


def doc_json_errors(doc, request=None, step3=False):
    if request is None:
        return json_errors(doc, "vcqsh:QueryRequestShape", False, step3=step3)
    is_open = any(t.get("type") == "OpenIssuers" for t in request["trustedIssuers"])
    return json_errors(doc, "vcqsh:QueryAnswerPresentationShape", is_open, step3=step3)


JSON_POSITIVE = {
    "Example 1 request": (req, None),
    "securingMechanism as an external profile IRI (VCQ-REQ-11)": (
        merged(req, trustedIssuers=[dict(req["trustedIssuers"][0], securingMechanism=[
            "https://profiles.example/custom"])]), None),
    "Example 1 presentation": (pres, req),
    "Example 3 request (open issuers)": (open_req, None),
    "Example 3 record: Multikey object under open issuers": (open_pres, open_req),
    "Example 4 request (trust list, checks)": (checks_req, None),
    "two Multikey objects for one id, each with its own members": (
        POSITIVE["derived: one Multikey in two listed-keys requirements, two controllers"],
        None,
    ),
    "request with an absolute HTTPS id": (
        merged(req, id="https://venue.example/requests/1"),
        None,
    ),
    "request whose id is the IRI of its Multikey": (
        merged(req, id=req["trustedIssuers"][0]["verificationMethod"][0]["id"]),
        None,
    ),
    "record with an IRI string under listed keys": (
        merged(
            open_pres,
            revealedSignature=[
                dict(
                    {k: v for k, v in record.items() if k != "issuer"},
                    verificationMethod="https://www.mcw.gov.cy/mcw/rtd/keys#2026",
                )
            ],
        ),
        req,
    ),
}
mk = req["trustedIssuers"][0]["verificationMethod"][0]
JSON_NEGATIVE = {
    "signatureMode spelled as a compact IRI": (
        merged(req, signatureMode=["vcq:hidden"]),
        None,
    ),
    "signatureMode with one mode in two spellings": (
        merged(req, signatureMode=["hidden", "vcq:hidden"]),
        None,
    ),
    "type spelled as a compact IRI": (merged(req, type="vcq:QueryRequest"), None),
    "proofPurpose spelled as a compact IRI": (
        with_proof(pres, proofPurpose="vcq:queryAnswer"),
        req,
    ),
    "a bound as a string": (merged(req, maxResultSize="1"), None),
    "request id as a blank node identifier": (merged(req, id="_:req"), None),
    "signatureMode as a string": (merged(req, signatureMode="hidden"), None),
    "second Multikey object for one id without controller": (
        merged(
            req,
            trustedIssuers=[
                req["trustedIssuers"][0],
                dict(
                    req["trustedIssuers"][0],
                    securingMechanism=["DataIntegrityJcs"],
                    verificationMethod=[{k: v for k, v in mk.items() if k != "controller"}],
                ),
            ],
        ),
        None,
    ),
    "Multikey with two controllers in one object": (
        merged(
            req,
            trustedIssuers=[
                dict(
                    req["trustedIssuers"][0],
                    verificationMethod=[
                        dict(mk, controller=[mk["controller"], "https://www.mcw.gov.cy/mcw/rtd/x"])
                    ],
                )
            ],
        ),
        None,
    ),
    "record with a Multikey object under listed keys": (
        merged(open_pres, revealedSignature=[{k: v for k, v in record.items() if k != "issuer"}]),
        req,
    ),
    "record with an IRI string under open issuers": (
        merged(
            open_pres,
            revealedSignature=[dict(record, verificationMethod="https://university.example/keys#1")],
        ),
        open_req,
    ),
}
for name, (doc, request) in JSON_POSITIVE.items():
    errs = doc_json_errors(doc, request)
    if errs:
        fail(f"JSON rules reject {name}: {errs}")
    else:
        ok(f"JSON rules accept {name}")
for name, (doc, request) in JSON_NEGATIVE.items():
    if doc_json_errors(doc, request):
        ok(f"JSON rules reject {name}")
    else:
        fail(f"JSON rules accept the mutated case: {name}")
# Single faults that a step after step 3 owns: the part of the JSON rules that step 3 applies
# accepts them, and the full rules (or the shapes, for the policy) reject them.
LATER = {
    "trust-list reference without trustListUrl (step 5)": (
        POLICY["trust-list reference without trustListUrl (VCQ-REQ-8)"], None),
    "trust-list reference without trustListDigest (step 5)": (
        POLICY["trust-list reference without trustListDigest (VCQ-REQ-8)"], None),
    "trust-list reference with two different HTTPS URLs (step 5)": (
        POLICY["trust-list reference with two different HTTPS URLs (VCQ-REQ-8)"], None),
    "record without signatureValue (Check Revealed Signature Records)": (
        merged(open_pres, revealedSignature=[
            {k: v for k, v in record.items() if k != "signatureValue"}]), open_req),
    "record without credentialIndex (Check Revealed Signature Records)": (
        merged(open_pres, revealedSignature=[
            {k: v for k, v in record.items() if k != "credentialIndex"}]), open_req),
    "record whose Multikey lacks controller (Check Revealed Signature Records)": (
        merged(open_pres, revealedSignature=[dict(record, verificationMethod={
            k: v for k, v in record["verificationMethod"].items() if k != "controller"})]),
        open_req),
    "presentation signatureMode an unlisted absolute IRI (step 10)": (
        merged(pres, signatureMode="https://example.com/other"), req),
    "record whose Multikey has another type (Check Revealed Signature Records)": (
        NEGATIVE["record whose Multikey has another type (VCQ-PRE-6)"], open_req),
    "trust requirement with two types, one outside Table 2 (step 5)": (
        POLICY["trust requirement with two types, one outside Table 2 (VCQ-REQ-7)"], None),
    "Multikey of a listed-keys requirement with another type (step 5)": (
        NEGATIVE["Multikey of a listed-keys requirement with another type (VCQ-REQ-10)"], None),
}
for name, (doc, request) in LATER.items():
    at3 = doc_json_errors(doc, request, step3=True)
    full = doc_json_errors(doc, request)
    if at3:
        fail(f"step 3 JSON rules reject a later step's fault: {name}: {at3}")
    elif not full:
        fail(f"full JSON rules accept {name}")
    else:
        ok(f"step 3 JSON rules accept, later step rejects: {name}")
# Faults inside a trust requirement: step 5 tests them (structure_errors).
INSIDE_TRUST = ("second Multikey object for one id without controller",
                "Multikey with two controllers in one object")
for name, (doc, request) in JSON_NEGATIVE.items():
    if name.startswith("record with"):
        continue  # inside records: Check Revealed Signature Records
    if name in INSIDE_TRUST:
        if doc_json_errors(doc, request, step3=True):
            fail(f"step 3 JSON rules reject a fault inside a trust requirement: {name}")
        elif not structure_errors(doc):
            fail(f"step 5 JSON rules accept {name}")
        else:
            ok(f"step 5 JSON rules reject, step 3 accepts: {name}")
        continue
    if not doc_json_errors(doc, request, step3=True):
        fail(f"step 3 JSON rules accept the step-3 fault: {name}")
    else:
        ok(f"step 3 JSON rules reject {name}")
# The shapes alone accept the spelling variants, the second Multikey object without
# controller and a blank node identifier as `id`: these rules are JSON-level (VCQ-DOC-13),
# as the specification states.
for name in (
    "signatureMode spelled as a compact IRI",
    "signatureMode with one mode in two spellings",
    "second Multikey object for one id without controller",
    "request id as a blank node identifier",
):
    conf, _ = conforms(JSON_NEGATIVE[name][0])
    if conf:
        ok(f"shapes accept, JSON rules reject: {name}")
    else:
        fail(f"expected the shapes to accept (JSON-level rule only): {name}")

# ---- 6. error of Validate Query Request for single faults ------------------------------------------

MALFORMED = "MALFORMED_REQUEST_ERROR"
UNSUPPORTED = "UNSUPPORTED_ISSUER_POLICY_ERROR"


def shape_ok(doc, only):
    try:
        return conforms(doc, only=only)[0]
    except Exception:  # noqa: BLE001 - a processor error also rejects the document
        return False


def validate_error(doc):
    """The error of steps 3 and 5 of Validate Query Request, in their order (step 4 passes)."""
    if doc_json_errors(doc, step3=True) or not shape_ok(doc, "QueryRequestShape"):
        return MALFORMED
    if form_errors(doc):
        return UNSUPPORTED
    if structure_errors(doc) or not shape_ok(doc, "TrustRequirementShape"):
        return MALFORMED
    if not shape_ok(doc, "IssuerPolicyShape"):
        return UNSUPPORTED
    return None


# Each single fault with the error type of the baseline (merge-2026-12-15): VCQ-REQ-7 to
# VCQ-REQ-9 and VCQ-ISS-3 at step 5 (UNSUPPORTED); VCQ-DOC-13, VCQ-REQ-10 and VCQ-REQ-11 at
# step 3 (MALFORMED), which step 5 now tests inside a trust requirement. The JSON kind and
# spelling of a requirement's `type`, which the baseline left open, go with VCQ-REQ-7.
open_tr = open_req["trustedIssuers"][0]
SINGLE = {
    "request without query": (NEGATIVE["request without query"], MALFORMED),
    "trust requirement whose type is repeated (VCQ-DOC-13, step 3)": (
        merged(open_req, trustedIssuers=[dict(open_tr, type=["OpenIssuers", "OpenIssuers"])]),
        MALFORMED),
    "type spelled as a compact IRI (VCQ-REQ-7)": (
        merged(open_req, trustedIssuers=[dict(open_tr, type="vcq:OpenIssuers")]), UNSUPPORTED),
    "type as a one-element list (VCQ-REQ-7)": (
        merged(open_req, trustedIssuers=[dict(open_tr, type=["OpenIssuers"])]), UNSUPPORTED),
    "second Multikey object for one id without controller (VCQ-DOC-13)": (
        JSON_NEGATIVE["second Multikey object for one id without controller"][0], MALFORMED),
    "securingMechanism as the full IRI of a Table 4 profile (VCQ-REQ-11)": (
        merged(open_req, trustedIssuers=[dict(open_tr, securingMechanism=[
            VCQ + "DataIntegrityRdfc"])]), MALFORMED),
    "securingMechanism as a compact IRI (VCQ-REQ-11)": (
        merged(open_req, trustedIssuers=[dict(open_tr, securingMechanism=["vcq:Columns"])]),
        MALFORMED),
    "securingMechanism as a compact IRI of another context prefix (VCQ-DOC-13)": (
        merged(open_req, trustedIssuers=[dict(open_tr, securingMechanism=["sec:Foo"])]),
        MALFORMED),
    "listed-keys Multikey id as a blank node identifier (VCQ-DOC-13)": (
        merged(req, trustedIssuers=[dict(req["trustedIssuers"][0], verificationMethod=[
            dict(mk, id="_:k")])]), MALFORMED),
}
SINGLE.update({n: (POLICY[n], UNSUPPORTED) for n in POLICY})
SINGLE.update({n: (NEGATIVE[n], MALFORMED) for n in STEP5_STRUCTURE})
SINGLE.update({n: (NEGATIVE[n], MALFORMED) for n in STEP3})
for name, (doc, want) in SINGLE.items():
    got = validate_error(doc)
    if got != want:
        fail(f"Validate Query Request returns {got} for {name}, the baseline {want}")
    else:
        ok(f"Validate Query Request: {name}: {got}")
# Requests that the baseline accepts: Validate Query Request returns them.
for name in (SAME_ID, "derived: open-issuers request with an absolute HTTPS id",
             "Example 1 request (listed keys)",
             "derived: listed NativeIssuerKey (VCQ-REQ-10)",
             "derived: listed RegistryIssuerKey (VCQ-REQ-10)",
             "Example 3 request fragment in Example 1 (open issuers)",
             "Example 4 request fragment in Example 1 (trust list, checks)"):
    got = validate_error(POSITIVE[name])
    if got is not None:
        fail(f"Validate Query Request returns {got} for the valid {name}")
    else:
        ok(f"Validate Query Request accepts {name}")

# ---- 7. error of Check Revealed Signature Records, step 2, for single faults ------------------------

MALFORMED_P = "MALFORMED_PRESENTATION_ERROR"
REVEALED = "REVEALED_SIGNATURE_ERROR"
RECORD_MEMBERS = {r["member"] for r in TABLES["vcqsh:RevealedSignatureRecordShape"]["properties"]}
MULTIKEY_MEMBERS = {r["member"] for r in TABLES["vcqsh:MultikeyShape"]["properties"]}


def records_error(doc, request):
    """Step 2 of Check Revealed Signature Records, from the m received records alone; None
    when it passes. The number of credentials and the credential that each record describes
    are part of S1 (Verify step 13), which this step cannot see."""
    recs = doc.get("revealedSignature")
    if recs is None:
        return None
    is_open = any(t.get("type") == "OpenIssuers" for t in request["trustedIssuers"])
    for x in recs:
        vm = x.get("verificationMethod")
        if set(x) - RECORD_MEMBERS or isinstance(vm, dict) and set(vm) - MULTIKEY_MEMBERS:
            return MALFORMED_P
        if not is_open and "issuer" in x:
            return MALFORMED_P  # an authorization set: `issuer` is outside the record's members
    if not shape_ok(doc, "QueryAnswerPresentationShape"):
        return REVEALED  # vcqsh:RevealedSignatureRecordShape, through the presentation shape
    for i, x in enumerate(recs):
        if json_errors(x, "vcqsh:RevealedSignatureRecordShape", is_open, f"record[{i}]"):
            return REVEALED  # the rest of VCQ-DOC-13, VCQ-PRE-5 and VCQ-PRE-6
        if is_open and "issuer" not in x:
            return REVEALED  # VCQ-PRE-6: under open issuers each record has `issuer`
    if sorted(x["credentialIndex"] for x in recs) != list(range(len(recs))):
        return REVEALED
    if len({x["signedMessage"] for x in recs}) < len(recs):
        return REVEALED
    if is_open:
        seen = {}
        for x in recs:
            vm = x["verificationMethod"]
            val = (vm["publicKeyMultibase"], x["issuer"])
            if seen.setdefault(vm["id"], val) != val:
                return REVEALED
    return None


rec0 = dict(record)
rec1 = dict(record, credentialIndex=1, signedMessage="uBX…", signatureValue="uR8…")
two_pres = merged(open_pres, revealedSignature=[rec0, rec1])
RECORDS = {
    "two records for two credentials": (two_pres, None),
    # H1 of the m5 review: Verify step 13 owns both (METHOD_PROOF_ERROR in the baseline).
    "the last of two records removed, receipt unchanged (S1, Verify step 13)": (
        merged(two_pres, revealedSignature=[rec0]), None),
    "a valid record of another credential under the same key, index 0 (S1, Verify step 13)": (
        merged(open_pres, revealedSignature=[
            dict(record, signedMessage="uCY…", signatureValue="uS9…")]), None),
    "indices 0 and 2 for two records": (
        merged(two_pres, revealedSignature=[rec0, dict(rec1, credentialIndex=2)]), REVEALED),
    "index 1 for the only record": (
        merged(open_pres, revealedSignature=[dict(record, credentialIndex=1)]), REVEALED),
    "two records with one signedMessage": (
        merged(two_pres, revealedSignature=[rec0, dict(rec1, signedMessage=rec0["signedMessage"])]),
        REVEALED),
    "two records with one key id and different keys": (
        merged(two_pres, revealedSignature=[rec0, dict(rec1, verificationMethod=dict(
            rec0["verificationMethod"], publicKeyMultibase="z6MkOther"))]), REVEALED),
    "two records with one key id and different issuers": (
        merged(two_pres, revealedSignature=[rec0, dict(rec1, issuer="https://other.example/")]),
        REVEALED),
    "record without signatureValue": (NEGATIVE["record without signatureValue"], REVEALED),
    "record whose securingMechanism is the full IRI of a Table 4 profile": (
        merged(open_pres, revealedSignature=[dict(record, securingMechanism=VCQ + "Columns")]),
        REVEALED),
    "record whose Multikey has another type": (
        NEGATIVE["record whose Multikey has another type (VCQ-PRE-6)"], REVEALED),
    "record whose Multikey type is spelled as a compact IRI": (
        merged(open_pres, revealedSignature=[dict(record, verificationMethod=dict(
            record["verificationMethod"], type="sec:Multikey"))]), REVEALED),
    "record with an extra defined member (query)": (
        NEGATIVE["record with an extra defined member (query)"], MALFORMED_P),
    "record whose Multikey has an extra defined member (issuer)": (
        merged(open_pres, revealedSignature=[dict(record, verificationMethod=dict(
            record["verificationMethod"], issuer="https://university.example/"))]), MALFORMED_P),
}
# Under an authorization set (listed keys or a trust-list reference) a record has the IRI of its
# key and no `issuer`; an added `issuer` is a member outside the record's members (m6 M1).
listed_rec = dict({k: v for k, v in record.items() if k != "issuer"},
                  verificationMethod="https://www.mcw.gov.cy/mcw/rtd/keys#2026")
listed_pres = merged(open_pres, revealedSignature=[listed_rec])
RECORDS.update({
    "open issuers: record without issuer": (
        merged(open_pres, revealedSignature=[{k: v for k, v in record.items() if k != "issuer"}]),
        REVEALED),
    "listed keys: record with the IRI of a listed key": (listed_pres, None, req),
    "listed keys: record with an extra issuer": (
        merged(listed_pres, revealedSignature=[dict(listed_rec, issuer="https://www.mcw.gov.cy/mcw/rtd/")]),
        MALFORMED_P, req),
    "trust-list reference: record with an extra issuer": (
        merged(listed_pres, revealedSignature=[dict(listed_rec, issuer="https://www.mcw.gov.cy/mcw/rtd/")]),
        MALFORMED_P, checks_req),
})
for name, (doc, want, *request) in RECORDS.items():
    got = records_error(doc, request[0] if request else open_req)
    if got != want:
        fail(f"Check Revealed Signature Records step 2 returns {got} for {name}, expected {want}")
    else:
        ok(f"Check Revealed Signature Records step 2: {name}: {got or 'passes'}")

print("SHA-256 of v1.jsonld:", hashlib.sha256(CONTEXT_BYTES).hexdigest())
print(f"{len(failures)} failure(s)")
sys.exit(1 if failures else 0)
