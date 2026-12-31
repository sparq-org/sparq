import { test } from "node:test";
import { checkRepeatedAsk } from "../../test-support/public-ask.js";

test("synthetic public ASK envelopes keep the agreed result and domain across sessions", () => {
  const domain = "https://example.invalid";
  for (const answer of [true, false]) {
    const sessions = [1, 2, 3].map(session => {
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
    });
    checkRepeatedAsk(sessions, domain, answer);
  }
});
