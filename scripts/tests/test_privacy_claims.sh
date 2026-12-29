#!/usr/bin/env bash
# Exercise the real check-privacy-claims.sh and its shared honesty-phrases.json
# on tracked files in an isolated repository. Never stage a working-tree edit.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
repo="$(mktemp -d)"
trap 'rm -rf "$repo"' EXIT
mkdir -p "$repo/scripts" "$repo/research/nested"
cp "$root/scripts/check-privacy-claims.sh" "$root/scripts/honesty-phrases.json" "$repo/scripts/"
cd "$repo"
git init -q
record=research/nested/record.md
touch "$record" README.md
git add -- "$record" README.md

pass=0
fail=0
check() {
  local want="$1" line="$2" name="${3:-$2}" path="${4:-$record}" code=0 output got
  : > "$record"
  : > README.md
  printf '%s\n' "$line" > "$path"
  output="$(bash scripts/check-privacy-claims.sh 2>&1)" || code=$?
  if [[ $code == 1 ]] && grep -Fxq "  $path:1:$line" <<< "$output"; then
    got=FAIL
  elif [[ $code == 0 && $output == "check-privacy-claims: OK"* ]]; then
    got=PASS
  else
    got=ERROR
  fi
  if [[ $got == "$want" ]]; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1))
    printf 'FAIL: %s (wanted %s, got %s)\n%s\n' "$name" "$want" "$got" "$output"
  fi
}

# A separate input for each phrase keeps one match from masking a missing rule.
check FAIL "The MPC protocol is fully secure and leaks nothing." research_protocol_claim
check FAIL "The MPC protocol is fully secure." fully_secure
check FAIL "This protocol leaks nothing." protocol_leakage
check FAIL "The protocol is not fully secure but leaks nothing." unqualified_leak_after_negation
check FAIL "The MPC protocol is fully secure." public_protocol_claim README.md
check PASS "The protocol is NOT maliciously secure." direct_negation
check PASS "This is **not** a soundness proof." negated_noun
check PASS "The protocol is not fully sound." negated_degree
check PASS "An unsound proof establishes nothing." unsound_word
check FAIL "It produces a sound proof." sound_word
check FAIL "The protocol is not only fully secure but also fast." not_only
check FAIL "No bugs remain. The protocol is maliciously secure." unrelated_negation
check FAIL "The protocol is not maliciously secure but it is fully secure." second_absolute
check FAIL "The proof is not sound but our verifier is sound." second_predicate
check PASS "Nothing here asserts any circuit is sound." explicit_disclaimer
check FAIL "The verifier is sound. No review is needed." unrelated_hedge
check FAIL "The verifier is sound for integrity. Our protocol is sound." second_after_scope
check PASS "The verifier is sound for integrity." scoped_predicate
check FAIL "Our scheme is sound for stated production uses." unscoped_predicate
ref='- [AB23] Example. *Privacy-Preserving Queries.* Proceedings 2023. <https://example.org/paper>'
check PASS "$ref" citation_title
check FAIL "$ref Our design is privacy-preserving." claim_after_title
check FAIL "- [AB23] Our scheme is privacy-preserving. *Queries.* Proceedings 2023. <https://example.org>" claim_before_title
check FAIL "- [AB23] Our protocol is fully secure. <https://example.org/paper>" citation_lookalike
check FAIL "- [AB23] Example. *Our protocol is fully secure.* Proceedings 2023. <https://example.org>" non_title_claim
check FAIL "The verifier is sound. <!-- privacy-claims-allow: -->" empty_marker
check PASS "The verifier is sound. <!-- privacy-claims-allow: rejected quote -->" justified_marker
check FAIL "Our protocol is fully secure. The privacy-claims-allow rule applies." marker_mention

# --------------------------------------------------------------------------- #
# Direction A — these MUST be newly CAUGHT (predicate-form positive overclaims).
# --------------------------------------------------------------------------- #
check FAIL "The verifier is sound."
check FAIL "The v1 verifier is SOUND."
check FAIL "Our proofs are sound and complete."
check FAIL "The proof is sound under the BN254 assumption."
check FAIL "The protocol is sound against a malicious prover."
check FAIL "The circuit is sound."
check FAIL "These query proofs are provably sound."
check FAIL "The verifier is fully sound for production use."
check FAIL "The construction is sound; relying parties may trust it."
# The PR-#391 shape — conjoined adjectives between the copula and "sound" MUST be caught.
check FAIL "The composed verifier and proofs are COMPLETE and SOUND."
check FAIL "The recursive proof is correct, complete and sound."
# Adjacency form still caught (no regression of the original pattern).
check FAIL "Ship the sound verifier today."

# --------------------------------------------------------------------------- #
# Direction B — these MUST still PASS (negated / qualified / hedged / non-crypto).
# --------------------------------------------------------------------------- #
check PASS "The verifier is NOT-yet-sound."
check PASS "The verifier is not sound."
check PASS "The proof is not sound pending external audit."
check PASS "The verifier isn't sound yet."
check PASS "These proofs are never sound without the binding layer."
check PASS "The verifier is unsound (see the audit)."
check PASS "There is no soundness guarantee for the ZK estate."
check PASS "Whether the verifier is sound is an open question."
check PASS "Soundness is PENDING external cryptographer sign-off."
# The project's canonical hedged verdict — the load-bearing one that must survive.
check PASS 'The v1 verifier is SOUND as landed for the threat model the prior audit assumed.'
check PASS "the internal re-audit argues it is sound as landed) but the claim is unverified"
# Scoped / engineering / non-crypto "is sound" — subject anchoring keeps these clear.
check PASS "These are sound engineering choices for a ZK system."
check PASS "the GX-5 register records why each unsafe block is sound, how it is tested"
check PASS "the cache invalidation is SOUND; when in doubt it recomputes"
check PASS "MPC mismatch detection is sound; sharpening is heuristic"
check PASS "is sound or production-safe is a separate and currently open question"
# Legitimately AXIS-SCOPED hedge ("sound for integrity") still passes; an UNSCOPED
# "sound for <anything>" overclaim does NOT get the free pass.
check PASS "the Tier-A controls are sound for integrity, independent of the privacy axis"
check FAIL "the scheme is sound for production relying parties"
# Allow-marker still exempts an otherwise-forbidden line.
check PASS "The verifier is sound. <!-- privacy-claims-allow: illustrating the gate -->"
check PASS "Documents the phrase 'privacy-preserving'. privacy-claims-allow: phrase list"

# The whole script over a small tree: the scan must reach each kind of file and name the hit,
# and a clean tree must pass. The cases above only replay its per-line decision.
tree="$(mktemp -d)"
trap 'rm -rf "$tree"' EXIT
mkdir -p "$tree/scripts" "$tree/docs" "$tree/site/papers" "$tree/research"
cp "$GATE" "${ROOT}/scripts/honesty-phrases.json" "$tree/scripts/"
git -C "$tree" init -q
scan() {  # scan <expected exit> <file> <line>
  printf 'intro\n%s\n' "$3" > "$tree/$2"
  git -C "$tree" add -A
  local rc=0 out
  out="$(bash "$tree/scripts/check-privacy-claims.sh")" || rc=$?
  if [ "$rc" -eq "$1" ] && { [ "$rc" -eq 0 ] || grep -qF "  $2:2:$3" <<< "$out"; }; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1)); echo "  FAIL (tree): $2 with '$3': exit $rc, wanted $1"; echo "$out"
  fi
  printf 'intro\n' > "$tree/$2"
}
scan 1 "README.md" "The ZK verifier is sound."
scan 1 "docs/a b.md" "The ZK verifier is sound."
scan 1 "site/papers/p.typ" "The ZK verifier is sound."
scan 0 "README.md" "The ZK verifier is not sound."
scan 0 "README.md" "The ZK verifier is sound. privacy-claims-allow: an example"
scan 0 "research/r.md" "The ZK verifier is sound."

# --------------------------------------------------------------------------- #
echo ""
echo "test_privacy_claims: ${pass} passed, ${fail} failed."
[ "$fail" -eq 0 ] || exit 1
echo "test_privacy_claims: OK — both-direction soundness-claim coverage holds."
