//! The content value of a credential: its quad count together with its
//! unsalted quad hashes in increasing order. No salt enters it, so two
//! issuances of the same quads have one content value.
use poseidon::poseidon2::Poseidon2;
use crate::term::TermCell;
use crate::suite::quad_hash;

/// "MS26CONT": separates content digests from every other suite hash.
global CONTENT_DOMAIN: Field = 0x4d533236434f4e54;

/// A digest of the content value of an opened credential. `quads` are in the
/// signed order, which the credential root constrains to increasing quad
/// hashes. Slots at or above `count` do not enter the digest, so the compiled
/// capacity of a slot does not change the digest of its content.
pub fn digest<let N: u32>(quads: [[TermCell; 4]; N], count: u32) -> Field {
    let mut value = Poseidon2::hash([CONTENT_DOMAIN, count as Field], 2);
    for i in 0..N {
        if i < count {
            let quad = quads[i];
            let q = quad_hash([quad[0].enc(), quad[1].enc(), quad[2].enc(), quad[3].enc()]);
            value = Poseidon2::hash([value, q], 2);
        }
    }
    value
}
