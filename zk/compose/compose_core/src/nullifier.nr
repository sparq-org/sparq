//! One use per period: a holder of a committed set shows a number that anybody
//! can compare and nobody can trace back to a member of the set.
//!
//! # The statement
//!   PUBLIC:  `challenge` (verifier nonce), `holder_set_root`, `epoch`, `nullifier`
//!   PRIVATE: `hsk`, `hpk`, `index`, `siblings`
//!
//!   "I hold the secret of one of the keys in this set (`holder.nr`), and
//!    `nullifier == Poseidon2([ZKSIG_NF, hsk, epoch])`."
//!
//! The verifier keeps every number that it accepted and refuses it the second
//! time. A holder has one number per `epoch`, so one use per `epoch`: a second
//! number would need a second secret for the same key, and `hidden_holder_set`
//! admits one only (`hsk < L`, without which `hsk + L` would be another).
//!
//! # What `epoch` has to say
//! It names the verifier and the period (`sparq_zk::nullifier::epoch`), and the
//! verifier compares it with its own. Two verifiers with one `epoch` could put
//! their numbers side by side and see that one holder visited both.
//!
//! # What this is not
//! - Not single use of a credential. The number depends on the holder's key and
//!   not on any commitment: a holder with two credentials for one key still has
//!   one use, and a holder with two keys in the set has two.
//! - Not secret from a party that knows `hsk`: whoever learns it later can
//!   compute every number that the holder has ever shown.
//! - Not audited (sq-qhy4). It rests on the relation of `holder.nr` and on
//!   Poseidon2 as a collision-resistant, one-way function under its own tag.

use crate::holder::hidden_holder_set;
use crate::issuer::Point;
use poseidon::poseidon2::Poseidon2;

/// "ZKSIG_NF". No other hash of this repository starts with this tag.
pub global DOMAIN_NULLIFIER: Field = 0x5a4b5349475f4e46;

/// The number that a holder shows in a period. Equal to `sparq_zk::nullifier::nullifier`.
pub fn nullifier_of(hsk: Field, epoch: Field) -> Field {
    Poseidon2::hash([DOMAIN_NULLIFIER, hsk, epoch], 3)
}

/// `hidden_holder_set`, and the number of its holder for this period.
pub fn holder_set_once<let D: u32>(
    holder_set_root: Field,
    epoch: Field,
    nullifier: Field,
    hsk: Field,
    hpk: Point,
    index: Field,
    siblings: [Field; D],
) {
    hidden_holder_set::<D>(holder_set_root, hsk, hpk, index, siblings);
    assert(
        nullifier_of(hsk, epoch) == nullifier,
        "nullifier is not that of the holder in this period",
    );
}
