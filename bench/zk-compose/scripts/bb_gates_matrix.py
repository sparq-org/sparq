#!/usr/bin/env python3
# sq-ot3x: per-config bb-gates benchmark MATRIX (each commitment method x circuit).
#
# Builds bench/zk-compose/bb_gates_matrix.json — the maintainer-requested (#769)
# comparison surface: for every (commitment-method, circuit) CONFIGURATION, is the
# pair LEGAL (the resolver admits it — NOT a claim that every such config can be
# proved and verified end to end today; see the caveat below), and — for
# the circuit — what is its ultra_honk bb-gates
# `circuit_size`. So the maintainer can compare, e.g., the string-canonical
# blake3-token FILTER lane (filter_int = 17,416 gates) against the dual-leaf
# value lane (filter_value_dl_int = 3,033 gates) it unlocks, and see exactly which
# configs each method admits.
#
# TWO axes, joined from two regression-gated sources of truth — NOTHING is
# hand-typed here that could drift:
#
#   * The GATE COUNT axis (circuit_size) is JOINED from the regression-gated
#     snapshot (crates/sparq-zk-compose/tests/gate_count_snapshot.json) — the SAME
#     source of truth gate_counts.sh, the in-crate `gate_count_regression` test,
#     and sparql_catalog.py use. A gate number is NEVER written here.
#   * The LEGALITY axis ((method, circuit) legal/illegal) mirrors the FAIL-CLOSED
#     dispatch rule of crates/sparq-zk-compose/src/dispatch.rs (`resolve_circuit`,
#     sq-cfmv) — the single source of truth for which pairs the resolver
#     structurally admits. The
#     committed JSON is cross-checked against BOTH the snapshot AND (under the
#     `dual-leaf` feature) the real `resolve_circuit` resolver by the Rust gate
#     crates/sparq-zk-compose/tests/bb_gates_matrix.rs, so a divergence is a hard
#     CI failure.
#
# The legality rule (design §3.1, research/zk-configurable-commitment-design.md;
# dispatch.rs):
#   * VALUE-LANE members (the `filter_value_dl_*` family — those that bind the
#     operand via the committed `value_component`) are LEGAL only against a method
#     that committed a value handle: `dual-leaf-v2` and the `value-only` research
#     dial. V1 value members are refused by name; string-canonical has no handle.
#   * [GPT-6] Successful-result result_v1_*, result_v2_*, and result_v3_* members admit string-canonical
#     graphs only. Their complete-root authentication does not use the legacy
#     lexical-handle dispatch rule or admit dual-leaf/value-only commitments.
#     [OPUS-5.5] zkp-15.1: the version-4 public-pattern members (result_v4_*)
#     follow the same rule, and so do the method-bound version-5 members
#     (result_v5_*, sq-j506), which prove string-canonical leaves; any other
#     `result_` member fails generation.
#   * V2 component-witnessed scan/join members admit only `dual-leaf-v2`.
#     Opaque scan/join members admit string-canonical and legacy `dual-leaf` only.
#   * Other STRING-LANE members (path, revoke, issuer,
#     holder, and the blake3-token `filter_*` FILTER lanes) read the
#     string-canonical / lexical leaf, so they are LEGAL against `string-canonical`
#     and `dual-leaf` (whose `lexical_component` preserves term identity), ILLEGAL
#     against `value-only` (which dropped the lexical handle).
#
# HONESTY is load-bearing:
#   * `legal: true` means DISPATCH-COMPATIBLE, NOT end-to-end provable. A legal
#     cell records that the resolver admits the (method, circuit) pair, and nothing
#     more. `verify_manifest` does consult `resolve_circuit`, so an illegal pair is
#     refused there. Which legal pairs a test proves and verifies end to end is a
#     separate question: `string-canonical`, and with the `dual-leaf` feature the
#     V2 scan, join and value-FILTER members (the `live_v2_*_verifies_end_to_end`
#     tests in crates/sparq-zk-compose/tests/e2e.rs).
#   * NON-CANONICAL. bb-gates are measured on the work-box; they are a comparison
#     tool, NOT a canonical performance number (AGENTS.md; the bead: "NON-canonical
#     on work-box"). The circuit_size values here are exactly the snapshot's.
#   * The whole ZK estate is remediated + internally re-audited but NOT externally
#     audited (sq-qhy4, P0). `dual-leaf` and `value-only` carry the documented
#     INV-VL downgrade — value<->lexical agreement on the value-FILTER lane is
#     TRUSTED-ISSUER-HONESTY, not machine-enforced (#769 accepted at research grade;
#     gap CR-G8). `value-only` is a research/benchmark dial, never production.
#     This matrix asserts NO soundness or privacy property — only which
#     configurations are structurally legal and how many gates each circuit costs.
#   * An ILLEGAL cell carries `legal: false` + the fail-closed `reason` and NO
#     per-cell gate number (the config does not exist, so it has no cost). The
#     circuit's intrinsic `circuit_size` is recorded ONCE on the circuit row.
#
# It does NOT require live `bb`/`nargo`: every number comes off the committed
# snapshot, so the harness is deterministic and non-flaky (CI-safe).
#
# bench/zk-compose/scripts/gate_files.py calls this module and writes the file, with
# every other file that is built from the snapshot. Use that one after a change.
#
# Usage:
#   bench/zk-compose/scripts/bb_gates_matrix.py            # to stdout
#   bench/zk-compose/scripts/bb_gates_matrix.py --check    # is the committed file current?

from __future__ import annotations

import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
SNAPSHOT_JSON = os.path.normpath(
    os.path.join(
        HERE, "..", "..", "..", "crates", "sparq-zk-compose", "tests", "gate_count_snapshot.json"
    )
)
# The committed file `--check` compares against.
MATRIX_JSON = os.path.normpath(os.path.join(HERE, "..", "bb_gates_matrix.json"))

# The commitment methods (crates/sparq-zk/src/commit.rs `CommitmentMethod` +
# registry.rs `ZK_SCHEME_*`). `value-only` is the feature-gated research dial
# (never production); it is included so the matrix is the COMPLETE (method x
# circuit) surface the maintainer compares, exactly as dispatch.rs's exhaustive
# legality sweep covers it under the `commitment-value-only` feature.
#
# `production_selectable` mirrors `CommitmentMethod::is_production_selectable()`:
# whether the method is a non-superseded, non-research member of the
# `CommitmentMethod` enum / `ZK_SCHEME_*`
# registry that a production config is allowed to name — NOT a claim that it is audited
# or that every circuit can be used with it (see the header HONESTY note). `dual-leaf`
# (v1) is SUPERSEDED and admitted only for already-issued graphs; `value-only` is a
# research dial and never selectable in production.
METHODS = [
    {
        "key": "string-canonical",
        "iri": "https://sparq.dev/ns/zk#poseidon2-rdfc10-v1",
        "production_selectable": True,
        "removes_inv_vl": False,
        "note": "Conservative default + back-compat anchor, and the only method that "
        "needs no opt-in feature. Retains the in-circuit INV-VL invariant "
        "for the value-FILTER lane.",
    },
    {
        "key": "dual-leaf",
        "iri": "https://sparq.dev/ns/zk#poseidon2-dualleaf-v1",
        "production_selectable": False,
        "removes_inv_vl": True,
        "note": "The FIRST dual-leaf version, SUPERSEDED by dual-leaf-v2. Still "
        "recognised for legacy string-lane verification; value members are refused, "
        "but no longer selectable for new issuance: its value-lane constants are "
        "plain folds of the datatype bytes and its reserved no-value sentinel lies "
        "inside the reachable value-handle band, leaving the "
        "research/zk-field-native-encoding.md section 14.1 reserved-tag requirement "
        "unmet. REMOVES INV-VL (value<->lexical agreement becomes "
        "trusted-issuer-honesty; CR-G8 / sq-qhy4). Opt-in (`dual-leaf` feature).",
    },
    {
        "key": "dual-leaf-v2",
        "iri": "https://sparq.dev/ns/zk#poseidon2-dualleaf-v2",
        "production_selectable": True,
        "removes_inv_vl": True,
        "note": "The VERSIONED dual-leaf method, and the dual-leaf version a new "
        "issuance selects: value-lane constants derived in BLAKE3 key-derivation mode "
        "over a length-framed (datatype, params) pair, a no-value sentinel asserted "
        "outside the reachable value-handle band, and a dedicated bit-domain "
        "xsd:boolean member (filter_value_dl_bool) that constrains its handle and its "
        "bound to {0, 1} in-circuit. Dedicated component-witnessed scan/join members "
        "have their own dispatch row, each compiled for one size only. REMOVES INV-VL exactly as v1 does — the versioning changes constant "
        "derivation, not the trust model (CR-G8 / sq-qhy4). Opt-in (`dual-leaf` "
        "feature).",
    },
    {
        "key": "value-only",
        "iri": "https://sparq.dev/ns/zk#poseidon2-valuehook-v1",
        "production_selectable": False,
        "removes_inv_vl": True,
        "note": "Benchmark / research dial ONLY, never production (§10 default (2)). "
        "Drops the lexical handle, losing term identity entirely — so every "
        "string-lane / identity member is illegal against it. Gated behind the "
        "OFF-by-default `commitment-value-only` feature.",
    },
]

# Mirrors dispatch.rs `is_value_lane_member`: the value-lane members are exactly
# the dual-leaf `filter_value_dl_*` family (they bind the operand via the
# committed `value_component`). Classifying by this prefix is faithful AND
# forward-compatible with future `filter_value_dl_*` datatype-class siblings.
VALUE_LANE_PREFIX = "filter_value_dl_"

# The fail-closed reject reason names for illegal cells — kept in lockstep with
# dispatch.rs `DispatchError`. Today no member is BOTH value-lane and an identity
# op, so only IllegalPair arises among the committed members.
REASON_ILLEGAL_PAIR = "IllegalPair"
REASON_LEGACY_VALUE_MEMBER = "LegacyV1ValueMember"

# [OPUS-5.5] zkp-15.1: successful-result versions admitted against string-canonical
# only. Another `result_` member must not fall through to the string-lane rule,
# which would silently admit it for dual-leaf.
RESULT_PREFIXES = ("result_v1_", "result_v2_", "result_v3_", "result_v4_", "result_v5_")

# sq-j506: the V2 DUAL-LEAF component-witnessed members. Their relation recomputes
# each leaf from witnessed V2 components, so only a V2 dual-leaf commitment has the
# leaf shape they prove over — the string-lane rule below would wrongly admit them
# for string-canonical and for V1 dual-leaf. `CircuitId::ScanV2Dl` and
# `CircuitId::JoinEqV2Dl` name them, and `resolve_circuit` applies the same rule.
V2_DUAL_LEAF_PREFIXES = ("scan_v2dl_", "join_eq_v2dl_")

# Members that recompute the commitment of a whole graph from opaque term encodings. The
# leaves of a V2 dual-leaf graph have another form, so these members don't fit it.
WHOLE_GRAPH_PREFIXES = ("scan_k", "join_eq_na", "derivation_k", "sameas_k", "n3_k")


def lane_of(member: str) -> str:
    return "value" if member.startswith(VALUE_LANE_PREFIX) else "string"


def legality(method_key: str, lane: str, member: str = "") -> dict:
    """Admit the result contract or mirror the legacy lane dispatch rule."""
    if member.startswith(RESULT_PREFIXES):
        # [GPT-6] Additive successful-result relation uses complete signed
        # string-canonical graphs; lexical-handle reuse is not its contract.
        legal = method_key == "string-canonical"
    elif member.startswith("result_"):
        raise ValueError(
            f"successful-result member {member!r} has no legality rule — add its "
            "version to RESULT_PREFIXES only once its commitment contract is reviewed"
        )
    elif member.startswith(V2_DUAL_LEAF_PREFIXES):
        legal = method_key == "dual-leaf-v2"
    elif member.startswith(WHOLE_GRAPH_PREFIXES):
        legal = method_key in ("string-canonical", "dual-leaf")
    elif lane == "value":
        # The V1 string-lane compatibility policy never admits value members.
        if method_key == "dual-leaf":
            return {"legal": False, "reason": REASON_LEGACY_VALUE_MEMBER}
        legal = method_key in ("dual-leaf-v2", "value-only")
    else:
        # string-lane: legal where the string-canonical / lexical leaf is present.
        legal = method_key in ("string-canonical", "dual-leaf", "dual-leaf-v2")
    if legal:
        return {"legal": True}
    return {"legal": False, "reason": REASON_ILLEGAL_PAIR}


def build_matrix(snapshot: dict) -> dict:
    members: dict[str, int] = snapshot["members"]

    matrix: dict[str, dict] = {}
    for member in sorted(members):
        size = members[member]
        lane = lane_of(member)
        configs = {m["key"]: legality(m["key"], lane, member) for m in METHODS}
        matrix[member] = {
            "circuit_size": size,
            "lane": lane,
            "configs": configs,
        }

    legal_configs = sum(
        1 for row in matrix.values() for c in row["configs"].values() if c["legal"]
    )
    illegal_configs = sum(
        1 for row in matrix.values() for c in row["configs"].values() if not c["legal"]
    )

    # A small COMPARISON surface (#769): the headline value-lane reduction vs the
    # blake3-token string lane, per datatype class, with BOTH numbers JOINED from
    # the snapshot (never hand-typed). Only pairs whose BOTH members exist in the
    # snapshot are emitted, so this can never fabricate a comparison.
    string_lane_ref = {
        "integer": "filter_int_d2",
        "double": "filter_f64_d2",
    }
    value_lane_ref = {
        "integer": "filter_value_dl_int",
        "double": "filter_value_dl_f64",
        "decimal": "filter_value_dl_decimal",
        # [OPUS-5] sq-wz99x: the dateTime/date lane. Like decimal it has NO
        # blake3-token string-lane counterpart (there is no filter_datetime_d*
        # member), so the entry carries the value-lane cost alone — no ratio is
        # emitted, and none is fabricated.
        "datetime": "filter_value_dl_datetime",
        # [OPUS-5] The DUAL-LEAF BIT-DOMAIN xsd:boolean lane. Like decimal and
        # datetime it has NO blake3-token string-lane counterpart (there is no
        # filter_boolean_d* member), so this entry carries the value-lane cost alone
        # and no ratio is emitted.
        "boolean": "filter_value_dl_bool",
    }
    comparison = {}
    for datatype, value_member in value_lane_ref.items():
        string_member = string_lane_ref.get(datatype)
        if value_member not in members:
            continue
        entry = {
            "value_lane_member": value_member,
            "value_lane_circuit_size": members[value_member],
            "value_lane_method": "dual-leaf-v2",
        }
        if string_member and string_member in members:
            entry["string_lane_member"] = string_member
            entry["string_lane_circuit_size"] = members[string_member]
            entry["string_lane_method"] = "string-canonical"
            entry["gate_reduction_x"] = round(
                members[string_member] / members[value_member], 2
            )
        comparison[datatype] = entry

    return {
        "_comment": "sq-ot3x per-config bb-gates benchmark matrix "
        "(commitment method x circuit). GENERATED by "
        "bench/zk-compose/scripts/bb_gates_matrix.py; gated by "
        "crates/sparq-zk-compose/tests/bb_gates_matrix.rs. circuit_size is JOINED "
        "from the regression-gated snapshot "
        "(crates/sparq-zk-compose/tests/gate_count_snapshot.json); legality mirrors "
        "the fail-closed legacy dispatch rule (crates/sparq-zk-compose/src/dispatch.rs, "
        "sq-cfmv). After an intentional circuit change run "
        "bench/zk-compose/scripts/gate_files.py. Do NOT hand-edit.",
        "_honesty": "NON-CANONICAL bb-gates measured on the work-box — a comparison "
        "tool, not a canonical performance number. The whole ZK estate is NOT "
        "externally audited (sq-qhy4). dual-leaf / value-only carry the documented "
        "INV-VL downgrade (value<->lexical agreement is trusted-issuer-honesty, "
        "CR-G8 / #769). value-only is a research dial, never production. This "
        "matrix asserts NO soundness or privacy property — only structural "
        "(method, circuit) legality and per-circuit gate cost.",
        "tool": "bb gates -s ultra_honk",
        "source_snapshot": "crates/sparq-zk-compose/tests/gate_count_snapshot.json",
        "dispatch_source": "crates/sparq-zk-compose/src/dispatch.rs",
        "non_canonical": True,
        "methods": METHODS,
        "value_lane_prefix": VALUE_LANE_PREFIX,
        "matrix": matrix,
        "comparison": comparison,
        "summary": {
            "circuits": len(matrix),
            "methods": len(METHODS),
            "configs": len(matrix) * len(METHODS),
            "legal_configs": legal_configs,
            "illegal_configs": illegal_configs,
        },
    }


def render(matrix: dict) -> str:
    return json.dumps(matrix, indent=2) + "\n"


def main(argv: list[str]) -> int:
    with open(SNAPSHOT_JSON, encoding="utf-8") as fh:
        text = render(build_matrix(json.load(fh)))
    if argv[1:] == ["--check"]:
        try:
            with open(MATRIX_JSON, encoding="utf-8") as fh:
                current = fh.read() == text
        except FileNotFoundError:
            current = False
        print(f"bb_gates_matrix --check: {MATRIX_JSON} is {'current' if current else 'OUT OF DATE'}",
              file=sys.stdout if current else sys.stderr)
        return 0 if current else 1
    if argv[1:]:
        print(f"usage: {argv[0]} [--check]", file=sys.stderr)
        return 2
    sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
