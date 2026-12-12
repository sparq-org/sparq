"""Synthetic cases shared by the measurement driver and the coverage inventory."""

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
BANK = "https://bank.example/vocab#"
ISSUER = "https://bank.example/issuers/1"
XSD = "http://www.w3.org/2001/XMLSchema#"
TYPE = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
VC = "https://www.w3.org/2018/credentials#"
DATE = "2026-09-01T00:00:00Z"


def typed(s, p, value, kind):
    return f'<{s}> <{p}> "{value}"^^<{XSD}{kind}> .\n'


def case(query, sources, rows, quads, **extra):
    return dict(
        query=query,
        sources=sources,
        bounds={
            "credentials": len(sources),
            "quadsPerCredential": quads,
            "rowsPerTable": rows,
        },
        **extra,
    )


def bank_document(i, returned, record=None):
    scoped = record is not None
    if scoped:
        vc = f"urn:uuid:5b0e6c1a-2f3d-4e8b-9c7a-{i:012}"
    else:
        vc = (
            f"urn:vc:payments{i}"
            if i
            else "urn:uuid:7d1c2b4e-6f0a-4c39-9a51-2b8e3f4d5a60"
        )
    subject = (
        f"https://bank.example/records/{i}"
        if scoped
        else (f"did:example:customer{i}" if i else "did:example:abcdefgh")
    )
    kind = "PaymentRecordCredential" if scoped else "PaymentHistoryCredential"
    issuer = record.get("claimed", record.get("signer", ISSUER)) if scoped else ISSUER
    doc = f"<{vc}> <{TYPE}> <{VC}VerifiableCredential> .\n<{vc}> <{VC}issuer> <{issuer}> .\n"
    doc += f"<{vc}> <{TYPE}> <{BANK}{kind}> .\n<{vc}> <{VC}credentialSubject> <{subject}> .\n"
    doc += typed(vc, VC + "validFrom", DATE, "dateTime")
    if scoped:
        account = record.get("account", "did:example:abcdefgh")
        doc += f"<{subject}> <{BANK}account> <{account}> .\n"
        if record.get("complete", True):
            doc += f"<{subject}> <{BANK}completeness> <{BANK}AllPayments> .\n"
        start, end = record.get("period", ("2026-06-01", "2026-08-31"))
        doc += typed(subject, BANK + "periodStart", start, "date")
        doc += typed(subject, BANK + "periodEnd", end, "date")
        dates = record.get("dates", ("2026-06-15", "2026-07-15", "2026-08-14"))
    returned_index = record.get("returned") if scoped else (2 if returned else None)
    for j, month in enumerate(dates if scoped else ("06", "07", "08")):
        segment = f"{i}/" if i else ""
        suffix = f"{i}/{j}" if scoped else f"{segment}2026-{month}"
        payment = f"https://bank.example/payments/{suffix}"
        status = "Returned" if j == returned_index else "Settled"
        doc += f"<{subject}> <{BANK}payment> <{payment}> .\n<{payment}> <{TYPE}> <{BANK}Payment> .\n"
        doc += f"<{payment}> <{BANK}paymentStatus> <{BANK}{status}> .\n"
        if scoped:
            doc += typed(
                payment,
                BANK + "paymentDate",
                month,
                "date",
            )
        else:
            doc += typed(
                payment, BANK + "amount", "1310.50" if j == 2 else "1250.00", "decimal"
            )
    return doc


def scoped_cases(name, query):
    """The paper harness uses one roster and one set of public bounds per query."""
    other = "https://otherbank.example/issuers/1"
    outside = dict(
        period=("2026-05-01", "2026-09-30"),
        returned=0,
        dates=("2026-05-15", "2026-07-15", "2026-08-14"),
    )
    overlap = dict(
        period=("2026-05-01", "2026-09-30"),
        returned=1,
        dates=("2026-06-15", "2026-08-14", "2026-09-15"),
    )
    alt = dict(signer=other)
    wrong = dict(account="did:example:customer1")
    controls = {
        "covering-clean": [{}],
        "covering-returned": [dict(returned=2)],
        "return-outside-period": [outside],
        "no-bank-record": [{**alt, **wrong}],
        "stale-record": [
            dict(
                period=("2026-03-01", "2026-05-31"),
                dates=("2026-03-13", "2026-04-15", "2026-05-15"),
            )
        ],
        "wrong-period": [
            dict(
                period=("2026-07-01", "2026-09-30"),
                dates=("2026-07-15", "2026-08-14", "2026-09-15"),
            )
        ],
        "wrong-account": [wrong],
        "no-completeness-statement": [dict(complete=False)],
        "wrong-issuer": [alt],
        "forged-issuer-claim": [dict(signer=other, claimed=ISSUER)],
        "overlap-both": [{}, overlap],
        "overlap-returned-only": [overlap],
    }
    # Hold the same bounds across both sides of each capacity boundary.
    controls["probe-records-3"] = [{}] * 3
    for k in range(4, 8):
        record = dict(dates=[f"2026-{6 + i % 3:02}-{1 + i:02}" for i in range(k)])
        if k <= 5:
            controls[f"probe-rows-2x{k}"] = [record, record]
        controls[f"probe-payments-{k}"] = [record]
    for label, records in controls.items():
        if name == "universal" and not label.startswith("overlap-"):
            continue
        docs = [bank_document(i, False, record) for i, record in enumerate(records)]
        signers = [record.get("signer", ISSUER) for record in records]
        x = case(
            query,
            docs,
            8,
            32,
            issuers=signers,
            methods=[issuer + "#key-1" for issuer in signers],
            roster={ISSUER: 19, other: 29},
            created=DATE,
            envelope={"openingProfile": "extended"},
        )
        x["bounds"]["credentials"] = 2
        yield f"e2-{name}-{label}", x


def paper():
    for path in sorted((ROOT / "zk/sparql-evaluator/fixtures/paper").glob("*.rq")):
        name = path.name[:2]
        for n, rows in [(1, 4), (2, 8), (4, 16)]:
            for variant in ["-false", "-true"] if name == "q1" else [""]:
                docs = [
                    bank_document(i, not i and variant == "-true") for i in range(n)
                ]
                yield (
                    f"paper-{name}{variant}-n{n}",
                    case(
                        path.read_text(),
                        docs,
                        rows,
                        64,
                        issuers=[ISSUER] * n,
                        methods=[ISSUER + "#key-1"] * n,
                        created=DATE,
                        envelope={"openingProfile": "extended"},
                    ),
                )
        if name == "q1":
            # The fixture builder supplies the status, validity and VC triples.
            payment = bank_document(0, False)
            source = "".join(
                line
                for line in payment.splitlines(keepends=True)
                if not line.startswith("<urn:uuid:")
            )
            yield (
                "paper-q1-false-envelope-n1",
                case(
                    path.read_text(),
                    [source],
                    4,
                    64,
                    issuers=[ISSUER],
                    methods=[ISSUER + "#key-1"],
                    created=DATE,
                    envelope={
                        "openingProfile": "extended",
                        "status": True,
                        "validity": True,
                        "freshness": True,
                    },
                ),
            )
    for name in ["ask", "select", "universal"]:
        q = Path(__file__).with_name(f"e2-{name}.rq").read_text()
        yield from scoped_cases(name, q)
        # Preserve the original single-issuer fixtures for paired reruns.
        for returned in [False, True]:
            docs = [bank_document(0, False, dict(returned=2 if returned else None))]
            if name == "universal":
                docs.append(bank_document(1, False, {}))
            x = case(
                q,
                docs,
                8,
                32,
                issuers=[ISSUER] * len(docs),
                methods=[ISSUER + "#key-1"] * len(docs),
                created=DATE,
                envelope={"openingProfile": "extended"},
            )
            x["bounds"]["credentials"] = 2
            yield f"e2-{name}-{'returned' if returned else 'clean'}", x


def solid(name, query):
    s = (
        "urn:fictional:"
        + ("trial-eligibility" if "trial" in name else "insurance-quote")
        + ":owner"
    )
    period = "https://w3id.org/jeswr/awp#period"
    if "insurance" in name:
        licensee = typed(s, "urn:claim:licence.years", "12", "integer")
        licensee += typed(s, "urn:claim:licence.points", "0", "integer")
        if name.endswith(("1a", "count")):
            claims = typed(s, "urn:claim:claims.five-year-count", "0", "integer")
            claims += typed(s, "urn:claim:claims.five-year-complete", "true", "boolean")
        else:
            claims = typed(s, period + "Start", "2021-11-13", "date")
            claims += typed(s, period + "End", "2026-11-13", "date")
        return case(
            query,
            [licensee, claims],
            2,
            8,
            issuers=[
                "urn:fictional:insurance-quote:licensing",
                "urn:fictional:insurance-quote:claims-register",
            ],
        )
    if "trial" in name:
        doc = typed(s, "urn:claim:trial.age", "45", "integer")
        doc += f'<{s}> <urn:claim:trial.diagnosis> "condition-a" .\n'
        doc += typed(s, period + "Start", "2026-11-01", "date")
        doc += typed(s, period + "End", "2026-11-13", "date")
        if "consumer" in name:
            doc += typed(s, "urn:claim:trial.medication-complete", "true", "boolean")
        else:
            doc += f'<{s}> <urn:claim:trial.medications> "medicine-a" .\n'
        return case(
            query, [doc], 2, 8, issuers=["urn:fictional:trial-eligibility:practice"]
        )
    fraction = name.endswith("min")
    p = "urn:claim:material.recycled-" + ("fraction" if fraction else "mass")
    values = ["0.35", "0.40", "0.38"] if fraction else ["200.0", "180.0", "150.0"]
    prefix = "urn:fictional:recycled-content:"
    result = case(
        query,
        [typed(prefix + "lot", p, value, "decimal") for value in values],
        4,
        8,
        issuers=[prefix + "tier" + suffix for suffix in ["", "-2", "-3"]],
    )
    result["bounds"]["credentials"] = 4
    return result


def cases():
    for entry in json.loads((ROOT / "js/zk-query/assets/catalogue.json").read_text())[
        "entries"
    ]:
        x = entry["example"]
        name = x["name"]
        if "degree" in name:
            x["issuers"] = ["urn:fictional:degree-recognition:university"]
            x["sources"] = [
                (
                    typed("urn:subject", "urn:claim:degree.level", "2", "integer")
                    if "typed" in name
                    else '<urn:subject> <urn:claim:degree.level> "BSc" .'
                )
            ]
        if "envelope" in x:
            sample = solid(name, x["query"])
            yield "solid-" + name, sample
            x.update(sources=sample["sources"], issuers=sample["issuers"], created=DATE)
        yield name, x if "sources" in x or "envelope" in x else name
    yield from paper()
    # The corpus SAMPLE case repeats one term. Also exercise the ordering rule.
    yield "sample-distinct-candidates", case(
        "SELECT (SAMPLE(?x) AS ?v) { VALUES ?x { 7 8 } }",
        ["<urn:s> <urn:p> <urn:o> ."],
        2,
        4,
    )
    base = ROOT / "zk/sparql-evaluator/fixtures/conformance"
    corpus = json.loads((base / "cases.json").read_text())
    local = json.loads((ROOT / "zk/noir-query/fixtures/conformance.json").read_text())
    for row in corpus["cases"] + local:
        doc = row.get("dataset", (base / corpus["default_dataset"]).read_text())
        # Computed literals can be absent from both the source and the plan.
        # Supply only a vocabulary. The trace still determines every binding.
        result = row["expected"].get("result", {}).get("Select", {})
        terms = sorted({t for r in result.get("rows", []) for t in r if t})
        yield "corpus-" + row["id"], case(row["query"], [doc], 4, 16, resultTerms=terms)
