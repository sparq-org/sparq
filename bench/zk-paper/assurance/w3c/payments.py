"""Match scoped circuit fixtures to observations from the archived V6 guest."""

from answers import matches
from common import read, sha

from .compare_check import compare

IMAGE = "947714dd29bd670ccf12f9956d76abad32de3cd4c2b8467eb6610f2f4b5be1ea"
CONTROLS = (
    "covering-clean",
    "covering-returned",
    "return-outside-period",
    "no-bank-record",
    "stale-record",
    "wrong-period",
    "wrong-account",
    "no-completeness-statement",
    "wrong-issuer",
    "overlap-both",
    "overlap-returned-only",
    "forged-issuer-claim",
)


def grid(include_guest_only=False):
    for query in ("e2-q1", "e2-q1-select"):
        controls = (*CONTROLS, "shared-record") if include_guest_only else CONTROLS
        for control in controls:
            case = f"{query}-{control}-n2"
            yield {
                "id": case,
                "control": case,
                "invalid": control == "forged-issuer-claim",
                "guest": f"{query}-credential-issuer-{control}",
            }


def document(text):
    lines = text.splitlines()
    assert all(s.startswith("<") and "_:" not in s and s.endswith(" .") for s in lines)
    assert len(lines) == len(set(lines))
    return sorted(lines)


def match(folder, c, host, row, comparator):
    guest = read(folder / (c["guest"] + ".json"))
    assert guest["id"] == c["guest"] and guest["relation_version"] == 6
    if c["invalid"]:
        assert guest["guest_aborted"] and not guest["admitted"] and "issuer" in guest["rejection"]
        assert row["status"] == "refused"
        return "joint-refusal"
    ex = guest["execution"]
    journal = ex["decoded_journal"]
    request = ex["request"]
    assert (
        ex["artifact_sha256"] == IMAGE
        and ex["relation_version"] == journal["version"] == request["version"] == 6
    )
    assert sha(bytes.fromhex(ex["journal_hex"])) == ex["journal_sha256"]
    assert guest["admitted"] and guest["answer_matches"] and guest["result"] == journal["result"]
    assert guest["query"] == request["query"]
    compare(comparator, circuit_query=host["query"], guest_query=request["query"])
    policy = request["policy"]
    assert policy["signature_mode"] == "Hidden" and not journal["signed_messages"]
    assert policy["mapping"] == "ScopedCanonicalUnion" and request["authority"] == "HolderDeclared"
    assert (
        journal["provenance"] == "HolderSelectedAuthenticated"
        and policy["cryptosuite"] == "EddsaRdfc2022"
    )
    assert sorted(host["issuers"]) == sorted(k["issuer"] for k in policy["authorization"])
    assert list(map(document, host["documents"])) == list(map(document, ex["documents"]))
    result = journal["result"]
    assert matches(row["actual"], result.get("Ask", result.get("Select")))
    return "agreed"
