// Shows up to four claims from a credential of somebody else, who has allowed it. Shows neither
// the credential, its holder, its issuer or the one who acts for the holder, nor anything that
// is the same in the next period. For credentials of up to 16 triples, sets of up to 2^4
// issuers and 2^4 status lists, and lists of up to 2^10 places.
// The statement is in sparq_zk_compose_core::delegated.
// Do not reorder the parameters of `main`: their order is the order of the public inputs.
use sparq_zk_compose_core::delegated::{delegated_claims, Delegation};
use sparq_zk_compose_core::issuer::Point;
use sparq_zk_compose_core::unlinkable::{Graph, Issuer, Policy, Status};

global N: u32 = 16;
global C: u32 = 4;
global I: u32 = 4;
global D: u32 = 10;
global A: u32 = 4;

fn main(
    // -- public --
    challenge: pub Field, // the verifier's nonce, against a second use of this proof
    policy: pub Policy, // the issuers and status lists that the verifier accepts
    verifier: pub Field, // the verifier's name
    now: pub Field, // the verifier's clock, in seconds since 1970
    epoch: pub Field, // the verifier and the period
    nullifier: pub Field, // the credential's number for this epoch
    claims: pub [[Field; 2]; C], // predicate and object of each claim
    // -- private --
    graph: Graph<N>, // the credential
    issuer: Issuer<I>, // the issuer's key and signature
    status: Status<D, A>, // the place on a status list
    delegation: Delegation, // what the holder allows, with their key and signature
    dsk: Field, // the delegate's secret
    dpk: Point, // the delegate's public key
) {
    // Bound because it is a public input of the proof. No constraint uses it.
    let _ = challenge;
    delegated_claims(
        policy,
        verifier,
        now,
        epoch,
        nullifier,
        claims,
        graph,
        issuer,
        status,
        delegation,
        dsk,
        dpk,
    );
}
