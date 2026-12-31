import assert from "node:assert/strict";

// For synthetic, hidden-signature ASK exchanges only. Compare the public
// envelope from service.rs, never wallet state, timing or decoded proof bytes.
// Whole-field variation is a regression check, not evidence of unlinkability.
export function checkRepeatedAsk(presentations: readonly string[], domain: string, answer: boolean) {
  checkAskSequence(presentations.map(json => ({ json, domain, answer })));
}

// Keep one comparison set across domain changes and return visits.
export function checkAskSequence(
  sessions: readonly { json: string; domain: string; answer: boolean }[],
) {
  assert.ok(sessions.length >= 2);
  const seen = new Map<string, Set<string>>();
  for (const { json, domain, answer } of sessions) {
    const { requestDigest, inputCommitment, proof, ...open } = JSON.parse(json);
    const { challenge, proofValue, ...metadata } = proof;
    // Account for every public field, including intentionally shared values.
    assert.deepEqual(open, {
      "@context": ["https://www.w3.org/ns/credentials/v2", "https://w3id.org/sparq/vcq/v1"],
      type: ["VerifiablePresentation", "QueryAnswerPresentation"],
      signatureMode: "hidden",
      result: { head: {}, boolean: answer },
    });
    assert.deepEqual(metadata, {
      type: "QueryAnswerProof",
      proofPurpose: "queryAnswer",
      proofMethod: "urn:sparq:vcq:method:exact-whir:v1",
      domain,
    });
    for (const [field, value] of Object.entries({ requestDigest, inputCommitment, challenge, proofValue })) {
      assert.ok(typeof value === "string" && value.length > 1, field);
      const previous = seen.get(field) ?? new Set<string>();
      assert.ok(!previous.has(value), `Expected a fresh ${field}`);
      previous.add(value);
      seen.set(field, previous);
    }
  }
}
