#!/usr/bin/env python3
"""Check the published test vectors of the ZK SPARQL specifications (ruling X39).

Usage:
  python3 site/scripts/check-vcq-vectors.py SPECS_DIR [--vectors DIR] [--repo DIR]
                                            [--generated FILE]

SPECS_DIR contains the Typst specifications and _impl report parts. By default
the vectors are in site/public/ns/vcq/vectors and fixtures in this checkout.

Build an independent input and expected object for each published case from
the cited headings, blocks, table cells, quotations and fixtures. Compare the
whole JSON trees, including types, and check provenance, requirements and index
membership. The readers below cover the published formats only. A new case or
a change in source layout needs a corresponding reader.

Python recomputes the SHA-256 and HMAC-SHA-256 values from the vector inputs.
For Ed25519, ML-DSA-44, multibase and Poseidon2 (including the indexed tree), the literal
checks always run, but independent computation requires --generated with the
output of site/scripts/vcq-vectors-gen. Compare its inputs as well as outputs.
"""
import argparse
import hashlib
import hmac
import json
import re
import sys
from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RID = re.compile(r'rid\("([A-Z][A-Z0-9-]*-[0-9]+)"\)')
FILE_KEYS = ("set", "document", "requirements", "description", "vectors")
VECTOR_KEYS = ("id", "description", "input", "expected")
STATUS = ("published", "not yet published")

MRK = "zk-merkle-cryptosuite"
ENC = "zk-term-encodings"
ANS = "zksparql-answers"
REPORT = "zksparql-implementation-report"
MERKLE = f"{MRK}-appendix-a.json"
TERMS = f"{ENC}-appendix-a.json"
EVALUATION = f"{ANS}-evaluation.json"
FORMS = f"{ANS}-result-forms.json"
SEED_FIXTURES = [f"crates/sparq-merkle-suite/tests/{f}.rs" for f in ("sha_parity", "sha_salted")]

# The test that holds a fixture, where the cited file repeats the same value in another test.
FIXTURE_TESTS = {
    (MERKLE, "A.3", "crates/sparq-merkle-suite/tests/suites.rs"): "poseidon_vector_and_length_binding",
}

# Only these paths may use a repeat. A.4 and A.5 inherit the scalar inputs of A.3.
STATED_BYTES = {
    (MERKLE, "A.1", "input.treeSalt"): ("07", 32),
    (MERKLE, "A.1", "input.configurationDigest"): ("09", 32),
    (MERKLE, "A.2", "input.treeSalt"): ("07", 32),
    (MERKLE, "A.3", "input.configurationDigest"): ("09", 32),
    (MERKLE, "A.4", "input.configurationDigest"): ("09", 32),
    **{(MERKLE, "A.4", f"expected.indexKeys[{i}].comparisonKey"): ("00", 31)
       for i in (0, 3, 4)},
    (MERKLE, "A.5", "input.configurationDigest"): ("09", 32),
    (MERKLE, "A.5", "input.signingKeySeed"): ("03", 32),
}

errors = []


def err(msg):
    errors.append(msg)


@dataclass
class Case:
    inputs: dict
    expected: dict
    sections: dict  # required provenance path -> heading label or report table
    generated: dict  # required provenance path -> generator path
    quote: str = ""


def compare(where, actual, reference):
    """JSON equality with precise paths. In Python True == 1 == 1.0."""
    if type(actual) is not type(reference):
        err(f"{where}: expected {type(reference).__name__}, got {type(actual).__name__}")
    elif isinstance(reference, dict):
        for k in reference:
            if k not in actual:
                err(f"{where}.{k}: missing")
            else:
                compare(f"{where}.{k}", actual[k], reference[k])
        for k in actual.keys() - reference.keys():
            err(f"{where}.{k}: unexpected field")
    elif isinstance(reference, list):
        if len(actual) != len(reference):
            err(f"{where}: expected {len(reference)} items, got {len(actual)}")
        for i, (a, b) in enumerate(zip(actual, reference)):
            compare(f"{where}[{i}]", a, b)
    elif actual != reference:
        err(f"{where}: got {actual!r}, expected {reference!r}")


def get_path(obj, path):
    """Resolve a trusted path such as 'expected.indexKeys[2].comparisonKey'."""
    for part in re.findall(r"[^.\[\]]+|\[\d+\]", path):
        obj = obj[int(part[1:-1])] if part.startswith("[") else obj[part]
    return obj


def one(pattern, text):
    matches = re.findall(pattern, text, re.MULTILINE)
    if len(matches) != 1:
        raise ValueError(f"expected one match for {pattern!r}, found {len(matches)}")
    return matches[0]


def source(path):
    # Text-mode universal newlines would silently change the configuration hash input.
    return path.read_bytes().decode("utf-8")


def section(raw, label):
    """Stop at the very next heading, including a child heading."""
    return one(r"^=+ [^\n]*<" + re.escape(label) + r">\r?\n([\s\S]*?)(?=^=+ |\Z)", raw)


def blocks(body):
    return re.findall(r"^```\r?\n([\s\S]*?)^```\r?$", body, re.MULTILINE)


def labelled(block, *labels):
    """Split only at complete label lines and retain every line of each value."""
    lines = block.removesuffix("\n").split("\n")
    groups = []
    for label in labels:
        i = lines.index(label)
        groups.append(lines[:i])
        lines = lines[i + 1:]
    return [*groups, lines]


def namespace(body, prefix):
    return one(r"^ +\[`" + prefix + r":`\],\[`([^`\n]+)`\],$", body)


def output_sections(outputs, label):
    return {f"expected.{k}": label for k in outputs}


def merkle_cases(raw, repo):
    intro = section(raw, "sec-mrk-vectors")
    members = section(raw, "sec-mrk-members")
    labels = [
        "sec-mrk-vec-" + s for s in ("sha", "salted", "poseidon", "indexed", "mldsa")
    ]
    sha, salted, poseidon, indexed, mldsa = labels
    original_body, salted_body, poseidon_body, indexed_body, mldsa_body = [
        section(raw, label) for label in labels]

    def member(body):
        code = one(r"^([A-Z]+) uses ", body)
        return one(r"^ +\[`([^`\n]+)` \(" + code + r"\)\],", members)

    def repeated(vid, path):
        byte, count = STATED_BYTES[MERKLE, vid, path]
        return byte * count

    def scalar(body, name):
        return int(one(r"`" + name + r" = ([0-9]+)`", body))

    # A.1 and A.2 use the same RFC test key. The seed is fixture-only.
    (public_block,) = blocks(intro)
    public, multikey = public_block.removesuffix("\n").split("\n")
    rfc, number, test = one(r'comes from #cite\("RFC(\d+)"\) §([\d.]+) TEST (\d+)\.', intro)
    seed = one(r'^\s*let seed = "([0-9a-f]{64})";$', source(repo / SEED_FIXTURES[0]))
    signing = {
        "signingKey": {"description": f"RFC {rfc} section {number} TEST {test}", "secretKey": seed},
        "publicKey": public, "publicKeyMultibase": multikey,
    }
    public_sections = {f"input.{k}": "sec-mrk-vectors" for k in ("publicKey", "publicKeyMultibase")}
    public_gen = {"input.publicKey": "ed25519_public_key", "input.publicKeyMultibase": "ed25519_multikey"}

    (original,) = blocks(original_body)
    quads, [first], [root], [message], signature_proof = labelled(
        original, "Quad hash", "Root", "Signed message", "Ed25519 signature")
    sig1, sig2, proof1, proof2 = signature_proof
    inputs = {**signing, "member": member(original_body), "quads": quads, "n": len(quads),
              "treeSalt": repeated("A.1", "input.treeSalt"),
              "configurationDigest": repeated("A.1", "input.configurationDigest")}
    outputs = {"quadHash": first, "root": root, "signedMessage": message,
               "signature": sig1 + sig2, "proofValue": proof1 + proof2}
    a1 = Case(inputs, outputs, {
        **public_sections, "input.quads": sha, "input.treeSalt": sha,
        "input.configurationDigest": sha, **output_sections(outputs, sha),
    }, {
        **public_gen, "expected.quadHash": "mrk_a1_quad_hash", "expected.root": "mrk_a1_root",
        "expected.signedMessage": "mrk_a1_signed_message", "expected.signature": "mrk_a1_signature",
        "expected.proofValue": "mrk_a1_proof_value",
    })

    tree, config = blocks(salted_body)
    lines, hashes, [salt0, blank], leaves, [root] = labelled(
        tree, "Quad hashes", "Leaf salt at position 0", "Leaves before padding", "Root")
    if blank or hashes[-1:] != [""] or leaves[-1:] != [""]:
        raise ValueError("expected blank separators in the salted tree block")
    hashes, leaves = hashes[:-1], leaves[:-1]
    line, lf, rest = config.partition("\n")
    preamble, [digest], [message], signature = labelled(
        rest, "SHA-256 of the line", "Signed message", "Ed25519 signature")
    if not lf or preamble or len(signature) != 2:
        raise ValueError("unexpected salted configuration block")
    inputs = {**signing, "member": member(salted_body), "quads": lines, "treeSalt": repeated("A.2", "input.treeSalt"),
              "configurationLine": line + lf}
    outputs = {"quadHashes": hashes, "leafSalt0": salt0, "leaves": leaves, "root": root,
               "configurationDigest": digest, "signedMessage": message, "signature": "".join(signature)}
    a2 = Case(inputs, outputs, {
        **public_sections, "input.quads": salted, "input.treeSalt": salted,
        "input.configurationLine": salted, **output_sections(outputs, salted),
    }, {
        **public_gen, "expected.quadHashes": "mrk_a2_quad_hashes", "expected.leafSalt0": "mrk_a2_leaf_salt_0",
        "expected.leaves": "mrk_a2_leaves", "expected.root": "mrk_a2_root",
        "expected.configurationDigest": "mrk_a2_config_line_sha256",
        "expected.signedMessage": "mrk_a2_signed_message", "expected.signature": "mrk_a2_signature",
    })

    (single,) = blocks(poseidon_body)
    preamble, [suite], [qh], [root], [message] = labelled(
        single, "Suite value", "Quad hash", "Root", "Signed message")
    if preamble or "only the decimal quad from @sec-mrk-vec-sha" not in poseidon_body:
        raise ValueError("expected A.3 to cite the decimal quad of A.1")
    (decimal,) = [q for q in quads if q.endswith("#decimal> .")]
    scalars = {"sigma": scalar(poseidon_body, "sigma"), "meta": scalar(poseidon_body, "meta")}
    inputs = {**scalars, "member": member(poseidon_body), "quads": [decimal], "n": scalar(poseidon_body, "n"),
              "configurationDigest": repeated("A.3", "input.configurationDigest")}
    outputs = {"suiteValue": suite, "quadHash": qh, "root": root, "signedMessage": message}
    a3 = Case(inputs, outputs, {
        "input.quads": sha, "input.configurationDigest": poseidon, **output_sections(outputs, poseidon),
    }, {
        "expected.suiteValue": "mrk_a3_suite_value", "expected.quadHash": "mrk_a3_quad_hash",
        "expected.root": "mrk_a3_root", "expected.signedMessage": "mrk_a3_signed_message",
    })

    index, primary = blocks(indexed_body)
    lines, pairs = labelled(index, "Index key at positions 0 to 4: id(p), then k(o)")
    n = scalar(indexed_body, "n")
    if (len(lines) != n or len(pairs) != 2 * n
            or "other scalar inputs from @sec-mrk-vec-poseidon" not in indexed_body):
        raise ValueError("inconsistent A.4 index or scalar inputs")
    keys = []
    for i, (identity, key_line) in enumerate(zip(pairs[::2], pairs[1::2])):
        key = one(r"^  (0|[0-9a-f]{62})$", key_line)
        path = f"expected.indexKeys[{i}].comparisonKey"
        if (key == "0") != ((MERKLE, "A.4", path) in STATED_BYTES):
            raise ValueError(f"unexpected literal or zero at A.4 {path}")
        keys.append({"predicateIdentity": identity, "comparisonKey": repeated("A.4", path) if key == "0" else key})
    positions = one(r"^In primary tree order, the index positions are `([0-9]+(?:, [0-9]+)*)`\.$", indexed_body)
    order = [int(i) for i in positions.split(", ")]
    preamble, hashes, [suite], [root0], [root1], [issuer], [inner], [message] = labelled(
        primary, "Quad hashes in the order of the primary tree", "Suite value", "Primary root root_0",
        "Index root root_1", "Issuer digest iota", "P(root_0, root_1, iota)", "Signed message")
    if preamble or len(hashes) != n or sorted(order) != list(range(n)):
        raise ValueError("inconsistent A.4 primary tree")
    inputs = {**scalars, "member": member(indexed_body), "quads": lines, "n": n,
              "configurationDigest": repeated("A.4", "input.configurationDigest")}
    outputs = {"quadHashes": hashes, "suiteValue": suite, "root0": root0, "root1": root1,
               "issuerDigest": issuer, "innerDigest": inner, "signedMessage": message}
    sections = {"input.quads": indexed, "input.configurationDigest": poseidon,
                **output_sections(outputs, indexed),
                **{f"expected.indexKeys[{i}].{k}": indexed for i, pair in enumerate(keys) for k in pair}}
    outputs.update(indexKeys=keys, primaryOrder=order)
    a4 = Case(inputs, outputs, sections, {})

    if "ML uses the quad, the root and the scalar inputs `sigma`, `n` and `c` from @sec-mrk-vec-poseidon" not in mldsa_body:
        raise ValueError("expected A.5 to cite the inputs of A.3")
    (single,) = blocks(mldsa_body)
    preamble, *values = labelled(
        single, "SHA-256 of the raw key", "Key digest", "Multikey", "Key word", "e_key", "meta", "Suite value",
        "Signed message", "Signing input", "SHA-256 of the signature")
    if preamble or [len(value) for value in values] != [1] * 8 + [2, 1]:
        raise ValueError("unexpected A.5 block")
    inputs = {"member": member(mldsa_body), "quads": [decimal], "sigma": scalars["sigma"],
              "n": scalar(poseidon_body, "n"), "signingKeySeed": repeated("A.5", "input.signingKeySeed"),
              "verificationMethod": one(r"the verification method `<([^`\n>]+)>`", mldsa_body),
              "configurationDigest": repeated("A.5", "input.configurationDigest")}
    outputs = dict(zip(("rawKeySha256", "keyDigest", "publicKeyMultibase", "keyWord", "keyHash", "meta",
                        "suiteValue", "signedMessage", "signingInput", "signatureSha256"), map("".join, values)))
    sections = {"input.quads": sha, "input.configurationDigest": poseidon, "input.signingKeySeed": mldsa,
                "input.verificationMethod": mldsa, "expected.root": poseidon, **output_sections(outputs, mldsa)}
    outputs["root"] = a3.expected["root"]
    return {"A.1": a1, "A.2": a2, "A.3": a3, "A.4": a4, "A.5": Case(inputs, outputs, sections, {})}


def numeric_payload(text):
    return (int(Decimal(text) * 10**18) + 2**239).to_bytes(30, "big")


def date_payload(text):
    days = (date.fromisoformat(text) - date(1970, 1, 1)).days
    return (days + 2**63).to_bytes(8, "big")


def key_hex(cls, payload=b""):
    """ENC-3 pads short payloads on the right to 30 bytes."""
    return (bytes.fromhex(cls[2:]) + payload.ljust(30, b"\0")).hex()


def term_cases(raw):
    terms = section(raw, "sec-enc-terminology")
    xsd = namespace(terms, "xsd")
    poseidon = "sec-enc-vec-poseidon"
    body = section(raw, poseidon)
    state = one(r"`pi\(([0-9]+(?:,[0-9]+){3})\)` returns these elements in order", body)
    marker = one(r"For the unnamed default graph, `g` is the ([^.\n]+)\.", terms)
    permutation, graph = blocks(body)
    inputs = {"permutationInput": [hex(int(n)) for n in state.split(",")], "term": marker}
    outputs = {"permutationOutput": permutation.removesuffix("\n").split("\n"),
               "defaultGraphTermHash": one(r"\A(0x[0-9a-f]{64})\n\Z", graph)}
    cases = {"A.1": Case(inputs, outputs, output_sections(outputs, poseidon), {
        "expected.permutationOutput": "enc_a1_pi_zero",
        "expected.defaultGraphTermHash": "enc_a1_default_graph_enc",
    })}

    label = "sec-enc-vec-keys"
    body = section(raw, label)

    def add(i, literal, classes, keys):
        lexical, dt = one(r'^"([^"]*)"\^\^xsd:(\w+)$', literal)
        inputs = {"literal": literal, "lexicalForm": lexical, "datatype": xsd + dt}
        generated = {f"expected.{key}": f"enc_a2_keys[{i - 1}].{col}"
                     for key, (col, _) in keys.items()}
        outputs = {**classes, **{k: v for k, (_, v) in keys.items()}}
        cases[f"A.2-{i}"] = Case(inputs, outputs, {
            "input.literal": label, **output_sections(classes, label),
        }, generated)

    # Table 5. Read all four cells in the same row. The payload expressions
    # and ENC-3 give the rest of the key, even without --generated.
    rows = one(r"table\.header\(\[Literal\],\[Base class\],\[Extended class\],\[Extended payload\]\),\n"
               r"([\s\S]*?)\n\),caption: \[Class bytes by profile\. All four base keys are zero\.\]", body)
    table_rows = rows.split("\n")
    if len(table_rows) != 4:
        raise ValueError("expected four comparison-key rows in Table 5")
    for i, row in enumerate(table_rows, 1):
        literal, base, extended, payload = one(
            r"^ +\[`([^`]+)`\],\[`(0x[0-9A-F]{2})`\],\[`(0x[0-9A-F]{2})`\],\[([^\]]+)\],$", row)
        if payload == "Zero":
            data = b""
        elif payload.startswith("Prefix "):
            data = bytes.fromhex(one(r"^Prefix `0x([0-9a-f]{16})`$", payload))
        else:
            number = one(r"^`(\d+)·10\^18\+2\^239` in 30 bytes$", payload)
            data = numeric_payload(number)
        add(i, literal, {"baseClass": base, "extendedClass": extended}, {
            "baseKey": ("base", key_hex(base)), "extendedKey": ("extended_legacy", key_hex(extended, data)),
        })

    literal, legacy, prefix = one(
        r"Under the legacy reading, `([^`]+)` has\s+class `(0x[0-9A-F]{2})` and the payload "
        r"begins with `0x([0-9a-f]{16})`\.", body)
    xsd_class = one(r"the all-zero key \(class `(0x[0-9A-F]{2})`\)", body)
    add(5, literal, {"legacyClass": legacy, "legacyPayloadPrefix": prefix, "xsdReadingClass": xsd_class},
        {"legacyKey": ("extended_legacy", key_hex(legacy, bytes.fromhex(prefix)))})

    literal, invalid = one(r"The date in `([^`]+)` is invalid under\s+both readings \(`(0x[0-9A-F]{2})`\)", body)
    add(6, literal, {"legacyClass": invalid, "xsdReadingClass": invalid},
        {"legacyKey": ("extended_legacy", key_hex(invalid))})

    literal = one(r"^For `([^`]+)` all legacy members preserve", body)
    table = one(r"table\.header\(\[Member\],\[Outcome\]\),\n([\s\S]*?)\n\)", body)
    legacy_members, legacy = one(r"^ +\[([^]]+)\],\[The extended profile gives `(0x[0-9A-F]{2})` "
                                 r"under the legacy reading\.\],$", table)
    base_members = one(r"^ +\[([^]]+)\],\[The base profile assigns the all-zero key\.\],$", table)
    xsd_members, invalid = one(r"^ +\[([^]]+)\],\[The form is invalid under XSD, giving `(0x[0-9A-F]{2})`\.\],$", table)
    members = {}
    for group, cls in ((legacy_members, legacy), (base_members, "0x00"), (xsd_members, invalid)):
        for member in re.split(r",\s+", group):
            members[one(r"^`([^`]+)`$", member)] = cls
    add(7, literal, {"classByMember": members}, {
        "baseKey": ("base", key_hex("0x00")), "legacyExtendedKey": ("extended_legacy", key_hex(legacy)),
    })
    return cases


def answer_cases(specs):
    report = source(specs / f"{REPORT}.typ")
    one(r'^#include "_impl/zksparql-answers\.typ"$', report)
    part = source(specs / "_impl" / f"{ANS}.typ")
    end = part.index("\nTable 12:")
    table = part[part.rindex("#table(", 0, end):part.rindex("\n)", 0, end)]
    xsd = namespace(section(source(specs / f"{ANS}.typ"), "sec-terminology"), "xsd")

    def cell(row):
        # A soft line break in report prose is a space. Keep every character
        # between backticks, including whitespace inside a query or JSON value.
        text = one(r"^  \[" + row + r"\], \[([\s\S]*?)\],\s*\[#link\(", table)
        return re.sub(r"`[^`]*`|\r?\n[ \t]*", lambda m: m[0] if m[0][0] == "`" else " ", text)

    def case(query, field, value, quote):
        inputs = {"query": query}
        if field != "vars":
            inputs["prefixes"] = {"xsd": xsd}
        return Case(inputs, {field: value}, {"input.query": "Table 12", f"expected.{field}": "Table 12"},
                    {}, quote)

    # The published Evaluation cases are the first nine queries, in order.
    # Two adjacent queries share a single result and quotation.
    evaluation = {}
    asks = re.finditer(r"`(ASK [^`]+)`(?: and `(ASK [^`]+)`, both|,) `(true|false)`", cell("Evaluation"))
    for match in asks:
        for query in match.groups()[:2]:
            if query is not None and len(evaluation) < 9:
                evaluation[f"evaluation-{len(evaluation)+1}"] = case(
                    query, "answer", match[3] == "true", match[0])

    if len(evaluation) != 9:
        raise ValueError("Table 12 must supply all nine Evaluation cases")

    forms = cell("Result forms")
    quote, query, ranks = one(r"(`(SELECT [^`]+)` in the order of the ranks "
                              r"(\d+(?:, \d+)* and \d+)), one vector", forms)
    order = [int(x) for x in re.split(r", | and ", ranks)]
    rows = one(r"VALUES\s*\([^)]*\)\s*\{([^}]*)\}", query).count("(")
    if sorted(order) != list(range(rows)):
        raise ValueError("report ranks are not a permutation of the VALUES rows")
    rank_case = case(query, "rowOrderByRank", order, quote)

    quote, query, variables = one(r"(`(SELECT [^`]+)` over one triple with `vars` `([^`]+)`)", forms)
    projection = one(r"^SELECT (.*?) WHERE\b", query)
    names = list(dict.fromkeys(re.findall(r"\?(\w+)", projection)))
    if not names or variables != json.dumps(names, separators=(",", ":"), ensure_ascii=False):
        raise ValueError("report vars differ from the query projection")
    return evaluation, {"result-forms-1": rank_case, "result-forms-2": case(query, "vars", names, quote)}


def u32(n):
    return n.to_bytes(4, "big")


def frame(text):
    raw = text.encode("utf-8")
    return u32(len(raw)) + raw


def encode_quad(line):
    """ENC-1 and ENC-3, limited to the literal-object quads in SHA A.1/A.2."""
    subj, pred, lexical, datatype, lang, graph = one(
        r'\A(_:\w+|<[^>]+>) <([^>]+)> "([^"\\]*)"(?:\^\^<([^>]+)>|@([a-z]+))(?: <([^>]+)>)? \.\Z',
        line)
    if lang:
        datatype = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString"
        key = bytes(31)
    elif datatype == "http://www.w3.org/2001/XMLSchema#date":
        key = b"\x08" + date_payload(lexical) + bytes(22)
    elif datatype in ("http://www.w3.org/2001/XMLSchema#decimal", "http://www.w3.org/2001/XMLSchema#unsignedByte"):
        key = b"\x01" + numeric_payload(lexical)
    else:
        raise ValueError(f"unsupported SHA vector datatype {datatype!r}")
    s = b"\x02" + frame(subj[2:]) if subj.startswith("_:") else b"\x01" + frame(subj[1:-1])
    p = b"\x01" + frame(pred)
    o = b"\x03" + frame(lexical) + frame(datatype) + frame(lang) + key
    g = b"\x01" + frame(graph) if graph else b"\0"
    return s + p + o + g


def sha_values(inputs, salted):
    """MRK-15 through MRK-18. Use the actual UTF-8 line, including its LF."""
    def digest(data):
        return hashlib.sha256(data).digest()

    member = inputs["member"].encode("ascii")
    salt = bytes.fromhex(inputs["treeSalt"])
    prefix = member + b"/quad\0" if salted else b"\0"
    hashes = [digest(prefix + encode_quad(q)) for q in inputs["quads"]]
    n = len(hashes)
    if salted:
        if hashes != sorted(set(hashes)):
            raise ValueError("A.2 quads must be in strictly increasing hash order")
        salts = [hmac.digest(salt, member + b"/leaf-salt\0" + u32(i), "sha256") for i in range(n)]
        leaves = [digest(member + b"/leaf\0" + q + s) for q, s in zip(hashes, salts)]
        config = digest(inputs["configurationLine"].encode("utf-8"))
        values = {"quadHashes": [q.hex() for q in hashes], "leafSalt0": salts[0].hex(),
                  "leaves": [leaf.hex() for leaf in leaves], "configurationDigest": config.hex()}
    else:
        leaves = sorted(hashes)
        config = bytes.fromhex(inputs["configurationDigest"])
        values = {"quadHash": hashes[0].hex()}
    row = leaves + [bytes(32)] * ((1 << (n - 1).bit_length()) - n)
    while len(row) > 1:
        row = [digest(b"\x01" + left + right) for left, right in zip(row[::2], row[1::2])]
    values["root"] = row[0].hex()
    values["signedMessage"] = digest(member + b"\0" + salt + u32(n) + row[0] + config).hex()
    return values


def fixture_matches(path, key, value, test=None):
    text = source(path)
    if key == "input.signingKey.secretKey":
        if not isinstance(value, str) or not re.fullmatch("[0-9a-f]{64}", value):
            return False
        pattern = (r'let seed = "([0-9a-f]{64})";' if path.name == "sha_parity.rs" else
                   r'SigningKey::from_bytes\(&hex\(\s*"([0-9a-f]{64})",\s*\)\)')
        return one(pattern, text) == value
    if isinstance(value, str):
        if path.suffix == ".nr":
            return value in re.findall(r"\b0x[0-9a-f]+\b", text)
        # Join only genuine Rust concat! hex chunks, including unequal splits.
        text = re.sub(r'concat!\(\s*((?:"[0-9a-f]+",\s*)+)\)',
                      lambda m: '"' + "".join(re.findall(r'"([0-9a-f]+)"', m[1])) + '"', text)
        return value in re.findall(r'"((?:0x)?[0-9a-f]+)"', text)
    if not isinstance(value, list) or not value or not all(isinstance(x, str) for x in value):
        return False
    if key == "input.quads" and path.name == "sha_salted.rs":
        order = one(r"let ordered = \[([A-Z, ]+)\]\.concat\(\);", text)
        literals = [one(r"const " + name + r': &str =\s*(".*");$', text) for name in order.split(", ")]
        return [json.loads(x) for x in literals] == [q + "\n" for q in value]
    literals = [re.escape(json.dumps(x, ensure_ascii=False)) for x in value]
    if key == "input.quads":
        if test:
            # Another test can build the same quad, so only the body of the named one counts.
            text = one(r"(?ms)^fn " + test + r"\(\) \{$(.*?)^\}$", text)
        calls = [r"(?:parse|quad)\(\s*" + item + r",?\s*\)" for item in literals]
        return re.search(r";\s*let b = ".join(calls), text) is not None
    if key in ("expected.quadHashes", "expected.leaves"):
        literals = [r"hex\(" + item + r"\)" for item in literals]
    return re.search(r"\[\s*" + r",\s*".join(literals) + r",?\s*\]", text) is not None


def check_provenance(where, name, v, case, repo, merkle):
    vid = v["id"]
    prov = v.get("provenance")
    if not isinstance(prov, dict):
        err(f"{where}: missing provenance object")
        return
    paths = case.sections.keys() | case.generated.keys()
    seed = "input.signingKey.secretKey"
    if name == MERKLE and vid in ("A.1", "A.2"):
        paths.add(seed)
    for path in sorted(paths ^ prov.keys()):
        err(f"{where}: {'unexpected' if path in prov else 'missing'} provenance for {path}")
    for path in sorted(paths & prov.keys()):
        src = prov[path]
        if not isinstance(src, dict):
            err(f"{where}: invalid provenance for {path}")
            continue
        if path in case.sections:
            label = case.sections[path]
            if name in (EVALUATION, FORMS):
                citation = {"document": REPORT, "part": ANS, "section": label}
                if path.startswith("expected."):
                    citation["statedAs"] = case.quote
            else:
                citation = {"document": MRK if name == MERKLE else ENC, "section": label}
            repeat = STATED_BYTES.get((name, vid, path))
            if repeat:
                byte, count = repeat
                spec = src.get("spec")
                words = spec.get("statedAs") if isinstance(spec, dict) else None
                body = section(merkle, label)
                if not isinstance(words, str) or not words or words not in body:
                    err(f"{where}: {path} must quote its words in {label}")
                elif (re.findall(r"0x([0-9a-f]{2})(?![0-9a-f])", words) != [byte]
                      and not (byte == "00" and "0x" not in words and re.search(r"\bzero\b", words))):
                    err(f"{where}: {path} quotation must name the repeated byte 0x{byte}")
                widths = {int(w) for w in re.findall(r"\b(\d+)-byte keys\b", body)}
                if path.endswith(".comparisonKey") and widths != {count}:
                    err(f"{where}: {label} must state {count}-byte keys, not {sorted(widths)}")
                citation.update(statedAs=words, repeat={"byte": byte, "count": count})
            compare(f"{where} provenance.{path}.spec", src.get("spec"), citation)
        elif "spec" in src:
            err(f"{where}: unexpected spec citation for {path}")
        if src.get("generated") != case.generated.get(path):
            err(f"{where}: incorrect generator path for {path}")
        fixtures = src.get("fixtures", [])
        if path == seed and fixtures != SEED_FIXTURES:
            err(f"{where}: {seed} must cite both signing key fixtures")
        if not isinstance(fixtures, list) or not all(isinstance(f, str) for f in fixtures):
            err(f"{where}: invalid fixtures for {path}")
            continue
        try:
            value = get_path(v, path)
        except (KeyError, IndexError, TypeError):
            continue  # The complete object comparison reports the missing path.
        for fixture in fixtures:
            try:
                if not fixture_matches(repo / fixture, path, value, FIXTURE_TESTS.get((name, vid, fixture))):
                    err(f"{where}: {path} differs from fixture {fixture}")
            except (OSError, ValueError) as exc:
                err(f"{where}: {path} cannot read fixture {fixture}: {exc}")


def check_generated(where, name, v, case, gen):
    """Check the original per-field citations and the inputs used by the generator."""
    mappings = case.generated.copy()
    vid = v["id"]
    if name == MERKLE:
        mappings["input"] = f"mrk_a{vid[-1]}_input"
        if vid in ("A.4", "A.5"):
            mappings["expected"] = f"mrk_a{vid[-1]}_expected"
    elif name == TERMS:
        if vid == "A.1":
            mappings["input"] = "enc_a1_input"
        else:
            row = f"enc_a2_keys[{int(vid.split('-')[1]) - 1}]"
            mappings["input.lexicalForm"] = row + ".literal"
            mappings["input.datatype"] = row + ".datatype"
    counted = 0
    for key, generated in mappings.items():
        try:
            value = get_path(v, key)
            result = get_path(gen, generated)
        except (KeyError, IndexError, TypeError):
            err(f"{where}: missing {key} or generator value {generated}")
            continue
        before = len(errors)
        compare(f"{where} {key} vs generator {generated}", value, result)
        if len(errors) == before:
            counted += 1
    return counted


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

    try:
        gen = json.loads(source(a.generated)) if a.generated else None
        if a.generated and not isinstance(gen, dict):
            raise ValueError("generator output must be a JSON object")
        merkle = source(a.specs / f"{MRK}.typ")
        evaluation, forms = answer_cases(a.specs)
        references = {
            MERKLE: merkle_cases(merkle, a.repo),
            TERMS: term_cases(source(a.specs / f"{ENC}.typ")),
            EVALUATION: evaluation,
            FORMS: forms,
        }
    except (OSError, ValueError, ArithmeticError) as exc:
        sys.exit(f"FAIL cannot read vector sources: {exc}")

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
        cases = references.get(name, {})
        for v in vecs:
            if not isinstance(v, dict) or not isinstance(v.get("id"), str):
                err(f"{name}: expected a vector with a string id")
                continue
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

            case = cases.get(vid)
            if case is None:
                err(f"{where}: no comparison rule for this case")
                continue
            compare(f"{where} input", v.get("input"), case.inputs)
            compare(f"{where} expected", v.get("expected"), case.expected)
            check_provenance(where, name, v, case, a.repo, merkle)
            if name == MERKLE and vid in ("A.1", "A.2"):
                try:
                    computed = sha_values(v["input"], vid == "A.2")
                    for key, value in computed.items():
                        compare(f"{where} expected.{key} vs SHA-256", v["expected"][key], value)
                except (KeyError, TypeError, AttributeError, IndexError, ValueError, ArithmeticError) as exc:
                    err(f"{where}: invalid SHA-256 inputs or outputs ({exc})")
            if gen is not None:
                counted += check_generated(where, name, v, case, gen)
        for vid in cases.keys() - seen:
            err(f"{name}: missing published case {vid}")

    for name in references.keys() - by_name.keys():
        err(f"missing published file {name}")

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
