import { test } from "node:test";
import { checkAskSequence, checkRepeatedAsk } from "../../test-support/public-ask.js";

function envelope(session: number, domain: string, answer: boolean) {
  const tag = (name: string) => "u" + Buffer.from(name + session).toString("base64url");
  return JSON.stringify({
    "@context": ["https://www.w3.org/ns/credentials/v2", "https://w3id.org/sparq/vcq/v1"],
    type: ["VerifiablePresentation", "QueryAnswerPresentation"],
    requestDigest: tag("request"),
    inputCommitment: tag("input"),
    signatureMode: "hidden",
    result: { head: {}, boolean: answer },
    proof: {
      type: "QueryAnswerProof", proofPurpose: "queryAnswer",
      proofMethod: "urn:sparq:vcq:method:exact-whir:v1",
      challenge: tag("session"), domain, proofValue: tag("opaque"),
    },
  });
}

test("synthetic public ASK envelopes keep the agreed result and domain across sessions", () => {
  const domain = "https://example.invalid";
  for (const answer of [true, false]) {
    const sessions = [1, 2, 3].map(session => envelope(session, domain, answer));

    checkRepeatedAsk(sessions, domain, answer);
  }
});

test("a synthetic wallet visits two domains and repeats its first ASK on return", () => {
  const a = "https://a.invalid";
  const b = "https://b.invalid";
  // The same synthetic day answers three different threshold questions.
  const day = 18;
  const visits = [
    { domain: a, cutoff: 21, answer: true },
    { domain: b, cutoff: 7, answer: false },
    { domain: a, cutoff: 21, answer: true },
    { domain: b, cutoff: 14, answer: false },
  ];
  checkAskSequence(visits.map(({ domain, cutoff, answer }, session) => ({
    json: envelope(session, domain, day <= cutoff), domain, answer,
  })));
});
