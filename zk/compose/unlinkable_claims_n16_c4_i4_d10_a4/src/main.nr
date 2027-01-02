// Shows up to four claims from a credential, without showing the credential, its holder or
// its issuer, or anything that is the same in the next presentation. For credentials of up to
// 16 triples, sets of up to 2^4 issuers and 2^4 status lists, and lists of up to 2^10 places.
// The statement is in sparq_zk_compose_core::unlinkable.
// Do not reorder the parameters of `main`: their order is the order of the public inputs.
use sparq_zk_compose_core::issuer::Point;
use sparq_zk_compose_core::unlinkable::{Graph, Issuer, Policy, Status, unlinkable_claims};

global N: u32 = 16;
global C: u32 = 4;
global I: u32 = 4;
global D: u32 = 10;
global A: u32 = 4;

fn main(
    // -- public --
    challenge: pub Field, // the verifier's nonce, against a second use of this proof
    policy: pub Policy, // the issuers and status lists that the verifier accepts
    epoch: pub Field, // the verifier and the period
    nullifier: pub Field, // the holder's number for this epoch
    claims: pub [[Field; 2]; C], // predicate and object of each claim
    // -- private --
    graph: Graph<N>, // the credential
    hsk: Field, // the holder's secret
    hpk: Point, // the holder's public key
    issuer: Issuer<I>, // the issuer's key and signature
    status: Status<D, A>, // the place on a status list
) {
    // Bound because it is a public input of the proof. No constraint uses it.
    let _ = challenge;
    unlinkable_claims(policy, epoch, nullifier, claims, graph, hsk, hpk, issuer, status);
}
