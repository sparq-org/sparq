// Checks the captured car-hire presentation in the browser: each of its proofs, against the
// verification key of its circuit. Making these proofs needs the native prover
// (`crates/sparq-zk-compose/examples/site_car_hire_capture.rs`), checking them doesn't.
//
// This says that each proof fits its own public inputs. It does not say that the proofs
// belong together: the native verifier checked that before the files were written, and it is
// research-grade and not externally audited (sq-qhy4).

import type { ProofVerifier } from "./zk-prover";

/** One proof, as `sparq_zk_compose::capture::CapturedSubProof` writes it. */
export interface CapturedSubProof {
  /** The compiled circuit, such as `filter_int_d2`. */
  member: string;
  /** What the proof says about the credentials. */
  relation: string;
  proof: number[];
  publicInputs: string[];
}

/** `sparq_zk_compose::capture::CapturedCarHireManifest`, in `/zk/car-hire-manifest.json`. */
export interface CapturedManifest {
  type: string;
  note: string;
  capturedAt: string;
  subProofs: CapturedSubProof[];
}

/** From circuit to verification key, as hexadecimal digits, in `/zk/car-hire-keys.json`. */
export type VerificationKeys = Record<string, string>;

/** The native prover's transcript. Proofs made in the browser use another one, `evm`. */
const NATIVE_PROOF = { verifierTarget: "noir-recursive" } as const;

/**
 * Checks every proof, in order. `onChecked` gets the results so far after each one: `true`
 * for a proof that holds.
 */
export async function verifyCapturedProofs(
  { subProofs }: CapturedManifest,
  keys: VerificationKeys,
  verifier: ProofVerifier,
  onChecked: (results: boolean[]) => void = () => {},
): Promise<boolean[]> {
  if (subProofs.length === 0) throw new Error("the captured presentation has no proofs");
  let results: boolean[] = [];
  for (const { member, proof, publicInputs } of subProofs) {
    if (!Object.hasOwn(keys, member)) throw new Error(`no verification key for ${member}`);
    const verified = await verifier.verifyProof(
      {
        proof: Uint8Array.from(proof),
        publicInputs,
        verificationKey: fromHex(keys[member]),
      },
      NATIVE_PROOF,
    );
    results = [...results, verified];
    onChecked(results);
  }
  return results;
}

function fromHex(digits: string): Uint8Array {
  return Uint8Array.from(digits.match(/../g) ?? [], (byte) => Number.parseInt(byte, 16));
}
