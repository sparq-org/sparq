// Proves that the prover holds one of the keys of a set, without showing which one, and shows
// a number that a verifier can use to allow each holder once per period. For sets of up to
// 2^10 = 1024 holders. The statement is in sparq_zk_compose_core::nullifier.
// Do not reorder the parameters of `main`: their order is the order of the public inputs.
use sparq_zk_compose_core::issuer::Point;
use sparq_zk_compose_core::nullifier::holder_set_once;

global D: u32 = 10;

fn main(
    // -- public --
    challenge: pub Field, // the verifier's nonce, against a second use of this proof
    holder_set_root: pub Field, // Merkle root of the set, from the verifier's own registry
    epoch: pub Field, // the verifier and the period, computed by the verifier
    nullifier: pub Field, // the holder's number for this epoch
    // -- private --
    hsk: Field, // the holder's secret
    hpk_x: Field, // the holder's public key
    hpk_y: Field,
    index: Field, // the holder's place in the set
    siblings: [Field; D], // the Merkle path to that place
) {
    // Bound because it is a public input of the proof. No constraint uses it.
    let _ = challenge;
    let hpk = Point { x: hpk_x, y: hpk_y };
    holder_set_once::<D>(holder_set_root, epoch, nullifier, hsk, hpk, index, siblings);
}
