// Proves that some issuer of a key set signed a credential, without showing which one, for
// sets of up to 2^10 = 1024 keys. The same relation as hidden_issuer_d4 (up to 16 keys) with
// a longer Merkle path. The statement is in sparq_zk_compose_core::issuer.
// Do not reorder the parameters of `main`: their order is the order of the public inputs.
use sparq_zk_compose_core::issuer::{hidden_issuer_attestation, Point};

global D: u32 = 10;

fn main(
    // -- public --
    challenge: pub Field, // verifier nonce (replay binding S2.5)
    m: pub Field, // the signed commitment message (issuer-bound)
    key_set_root: pub Field, // authoritative issuer key-set Merkle root (commitment)
    // -- private --
    pk_x: Field, // issuer public-key affine x (HIDDEN)
    pk_y: Field, // issuer public-key affine y (HIDDEN)
    r_x: Field, // signature R affine x (HIDDEN)
    r_y: Field, // signature R affine y (HIDDEN)
    s: Field, // signature scalar s, canonical < L (HIDDEN)
    e: Field, // reduced challenge e = e_base mod L (HIDDEN)
    e_k: Field, // reduction quotient, e_base = e + e_k*L (HIDDEN)
    index: Field, // the issuer's hidden slot in K (HIDDEN)
    siblings: [Field; D], // key-set Merkle authentication path (HIDDEN)
) {
    // challenge is bound by the proof's public inputs; no relation constraint
    // (the verifier byte-binds its fresh nonce, mirroring the scan/filter/revoke
    // family).
    let _ = challenge;
    let pk = Point { x: pk_x, y: pk_y };
    let r = Point { x: r_x, y: r_y };
    hidden_issuer_attestation::<D>(m, key_set_root, pk, r, s, e, e_k, index, siblings);
}
