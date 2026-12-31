// The claim that the car hire demo proves: "the age in my credential is at least 25".

export const AGE_THRESHOLD = 25;

/** The inputs of the `filter_int_d2` circuit for a two-digit age. `expected` is what the
 *  holder claims, and the claim is always "at least 25". For a younger holder it is false,
 *  so the circuit has no solution and there is no proof. */
export function ageClaimInputs(age: number, operandEnc: string) {
  return {
    challenge: "0x1", // per-presentation verifier nonce (fixed here for the demo)
    operand_enc: operandEnc,
    op: "3", // OP_GE
    bound: String(AGE_THRESHOLD),
    expected: true,
    digits: Array.from(String(age), (digit) => String(digit.charCodeAt(0))),
  };
}

/** Whether an error means that the circuit refused a false claim. Only the circuit's own
 *  message for that counts: a stale encoding, a damaged circuit or a changed prover also
 *  stop the proof, and say nothing about the holder. */
export function isFalseClaim(message: string): boolean {
  return /(^|: )filter verdict mismatch$/.test(message);
}
