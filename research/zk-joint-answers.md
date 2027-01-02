# Joint answers: one proof for several credential holders

**Status: implemented in `sparq-zk-exact` (`joint`), experimental, no external review.**

## Goal

A verifier can check one holder's answer against the credential issuers alone. An answer computed over the data of several holders should come with the same assurance: one answer and one proof, checked by the same code, with no trust in the parties that computed it.

## Decision

The holders' credentials fill the slots of one ordinary `exact-g16` statement. Three computing parties produce the Groth16 proof of that statement while the witness stays secret-shared. The statement, the setup, the presentation and the verifier do not change.

This is a collaborative proof in the sense of [Ozdemir and Boneh](https://www.usenix.org/system/files/sec22-ozdemir.pdf). Two facts make it fit here:

- Each holder knows its credential in full, so it computes the wires of its own slot in the clear, including the signature check, and shares the results. Nobody verifies a signature on shares.
- Few wires depend on more than one holder. The parties compute only those.

## Alternatives

| Route | Why not |
| --- | --- |
| The parties sign the result | The verifier has to trust the parties |
| Prove each holder's inputs, trust the evaluation | The evaluation is not proved |
| Prove the evaluation of a general three-party query engine by opening its input commitments in a joint proof | Keeps the engine's scale in principle, but opens a SHA-256 commitment over all rows on shares, and needs a new statement and verifier |
| An existing collaborative prover library | Unaudited, a large dependency tree and a different circuit format, while the exact circuit and prover are here already |

The chosen route inherits the capacity of the exact method. It suits a few credentials with small tables, not the table sizes that an engine for large joins on shares can handle.

## Protocol

Values are shared by replication among three parties: `x = x0 + x1 + x2`, and party `i` holds `xi` and `x(i+1)`. Bits use the same sharing with exclusive or.

1. **Agree.** The holders fix the request and an ordered list of credential digests. Everything that follows is tagged with a hash of the request, the circuit and that list.
2. **Contribute.** Each holder assigns its slot in the clear, checks every constraint that involves only its slot and public values, and sends each party two of three shares of each wire. Two of the shares are seeds. They depend on fresh random bytes and on the wires that they hide.
3. **Join.** The parties exchange the tag, seeds for pairwise random streams, and common coins. Any two parties also compare a hash of the share that both hold, over all contributions, and stop if it differs. The coins come after the contributions are fixed, and the streams depend on them.
4. **Derive.** A plan derived from the public matrices gives a rule for each wire that depends on several holders: a linear form, a product, a zero test with inverse, or a bit decomposition. Every party derives the same plan, and a circuit with a wire that has no such rule is refused before any contribution.
5. **Check.** The parties test all constraints that do not depend on the answer, in one random linear combination multiplied by a random shared factor. They stop here if any fails.
6. **Open the answer.** For SELECT this is the single row, so nothing depends on which holder supplied it. The parties open the identity, kind and value of each cell, which the released answer contains as well. The query guarantees that these name a term: every output is a constant or computed.
7. **Finish.** The parties derive the wires that depend on the opened answer, check the remaining constraints and make the proof. The third proof element is masked before it is opened. Each party verifies the proof before returning it.

Zero tests and bit decompositions use the fact that two of the three shares are known to one party. This turns them into operations on two private inputs, computed with bit-sliced circuits. They hide the value computationally, as long as the streams are pseudorandom. Chains in which each product needs the one before run by parallel prefix, which keeps the number of rounds logarithmic in their length.

## Receiving larger tables

For a wide table, the issuer chooses `columns::WIDE_SCHEMA` at issuance and
the request names that same profile for its issuers. The query and setup must
already support that shape. A receiver can use `Session::piece_bytes(id, slot)`
to size a transport frame before receiving the holder's bytes. The approved
circuit fixes the number of contributed wires, including padding. Party zero
gets the tag and two seeds. Each other party gets the tag, one seed and a
field element per contributed wire. Occupancy does not enter the calculation.

Pass one finite reader per holder in digest order to
`Session::compute_from_readers`. Each reader carries only this party's piece
from `Session::contribute` and must reach EOF at its frame boundary. The caller
provides private authenticated channels, timeouts and coordination on abort.
The adapter buffers the pieces in zeroizing storage and checks their lengths
before calling the ordinary computation, including its tag, share and
constraint checks. Caller-owned buffers remain the caller's responsibility.
This opt-in, unaudited adapter adds no headers and changes no circuit limits.

## Why the witness is checked first

[Garg, Goel, Jain, Roberts and Sekar](https://eprint.iacr.org/2025/1026) show that a collaborative proof over an invalid witness can reveal honest inputs. Step 5 checks every constraint that does not depend on the answer before the opening, and step 7 checks the rest before the proof. Until the first check passes, the parties open only products with a fresh random factor. Those are uniform if both holders of each share have the same one, which step 3 establishes.

This is requirement R-WV of the [collaborative-proof audit](mpc-cozk-reaudit.md) for this path. The tests change a contribution and require that the parties stop before the answer is opened. If only one copy of a share changes, the parties stop before they compute anything.

## Threat model

- **Soundness.** The verifier checks a Groth16 proof of the ordinary statement. All holders and parties can collude without weakening it. It rests on the issuers' keys, the setup and the proof system, as for one holder.
- **Privacy among the parties.** One semi-honest party of three. Its view consists of its shares, values that look uniform, the digests, the answer and the outcome of the checks. This is an argument, not a machine-checked proof.
- **A party that deviates.** Every wrong message that the tests inject either stops the run or leaves the evidence valid. There is no proof that a deviating party learns nothing: the derivation has no message authentication, and a party can influence whether a check passes.
- **Abort.** A failed check tells the parties one bit. A holder that contributes a malformed slot can cause it.
- **Outside the model.** Channel security, the timing of messages, who the parties are, and the holders' choice of credentials.

The composition with several credentials needs no new argument on the verifier's side, because one holder can already present up to four credentials from different issuers.

## Limits

The guide lists the [supported queries and checks](../skills/zk-answers/references/exact-joint.md#what-it-covers). Four limits come from the joint setting:

- A SELECT result that can hold a signed term, such as MIN or MAX, needs the holder of that term to name it, because the parties see only its hash.
- A SELECT result with several possible rows would show which slot filled which row. It needs an oblivious shuffle before the opening.
- Status lists, holder binding and agreements are refused. Each holder could compute most of their wires alone, but the joint path does not wire them in yet.
- The digests of the credentials are visible to the co-provers. Hiding them means hashing the ordered list on shares.
