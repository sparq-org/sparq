//! Real proofs of `holder_set_once_d4` and `holder_set_once_d10`: somebody of a set of holders
//! comes back, and the verifier notices it without learning who it is.
//!
//! No verifier of this repository accepts these proofs yet, so the test plays both sides. The tests of the single
//! constraints are beside the circuit, in `zk/compose/compose_core/src/tests.nr`. Not
//! externally audited (sq-qhy4).

use sparq_zk::field::{field_to_be_bytes_32, field_to_hex, Fr};
use sparq_zk::nullifier::{epoch, nullifier};
use sparq_zk::sig::{PublicKey, SecretKey};
use sparq_zk_compose::driver::{DriverError, ProgramProver};
use sparq_zk_compose::holder::{
    holder_pok_witness, holder_set_membership_witness_sparse, holder_set_prover_toml,
    holder_set_root_sparse, HolderSetWitness,
};
use sparq_zk_compose::nonce::{InMemorySeenNonces, SeenNonces, VerifierNonce};
use std::path::{Path, PathBuf};

mod support;

const SHOP: &str = "https://shop.example";

/// What a holder shows: the proof, and the only public input that the holder chooses.
struct Visit {
    proof: Vec<u8>,
    nullifier: Fr,
}

/// A verifier with a set of holders. Every other public input is its own.
struct Verifier {
    root: Fr,
    prover: ProgramProver,
    dir: PathBuf,
    key: Vec<u8>,
    seen: InMemorySeenNonces,
}

impl Verifier {
    fn new(holders: &[PublicKey], depth: u32) -> Self {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let workspace = crates.parent().unwrap().join("zk").join("compose");
        let package = format!("holder_set_once_d{depth}");
        let dir = std::env::temp_dir().join(format!("sparq_{package}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prover = ProgramProver::new(workspace, &package).unwrap();
        Verifier {
            root: holder_set_root_sparse(holders, depth).unwrap(),
            key: prover.canonical_vk(&dir).unwrap(),
            prover,
            dir,
            seen: InMemorySeenNonces::new(),
        }
    }

    fn proof_holds(&self, challenge: u64, epoch: Fr, visit: &Visit) -> bool {
        let public: Vec<u8> = [Fr::from(challenge), self.root, epoch, visit.nullifier]
            .iter()
            .flat_map(field_to_be_bytes_32)
            .collect();
        self.prover
            .verify_with(&visit.proof, &public, &self.key, &self.dir)
            .unwrap()
    }

    /// First the proof, then the number: a number without a proof must not use up a holder's
    /// visit.
    fn admits(&self, challenge: u64, epoch: Fr, visit: &Visit) -> bool {
        self.proof_holds(challenge, epoch, visit)
            && self
                .seen
                .record_fresh(&VerifierNonce::from_field(visit.nullifier))
    }
}

impl Drop for Verifier {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `Prover.toml` for the holder at this place of the set.
fn inputs(
    holders: &[SecretKey],
    index: usize,
    depth: u32,
    challenge: u64,
    epoch: Fr,
    nullifier: Fr,
) -> String {
    let keys: Vec<PublicKey> = holders.iter().map(SecretKey::public_key).collect();
    let witness = HolderSetWitness {
        pok: holder_pok_witness(&holders[index]).unwrap(),
        index: index as u64,
        siblings: holder_set_membership_witness_sparse(&keys, depth, index as u64).unwrap(),
    };
    let root = holder_set_root_sparse(&keys, depth).unwrap();
    let set = holder_set_prover_toml(&Fr::from(challenge), &root, &witness);
    format!(
        "{set}epoch = {:?}\nnullifier = {:?}\n",
        field_to_hex(&epoch),
        field_to_hex(&nullifier)
    )
}

#[test]
fn a_holder_is_admitted_once_per_period() {
    let Some(live) = support::gate("a_holder_is_admitted_once_per_period", &["nargo", "bb"]) else {
        return;
    };
    // Four holders, and more than the small circuit has room for.
    for (depth, count, places) in [(4, 4, [2, 3]), (10, 20, [18, 5])] {
        let holders: Vec<SecretKey> = (0..count).map(|i| SecretKey::from_seed(100 + i)).collect();
        let keys: Vec<PublicKey> = holders.iter().map(SecretKey::public_key).collect();
        let verifier = Verifier::new(&keys, depth);
        let visit = |place: usize, challenge, epoch: Fr| {
            let nullifier = nullifier(&holders[place], &epoch).unwrap();
            let toml = inputs(&holders, place, depth, challenge, epoch, nullifier);
            let tag = format!("visit_{challenge}");
            let made = verifier.prover.prove(&toml, &verifier.dir, &tag).unwrap();
            let public = [Fr::from(challenge), verifier.root, epoch, nullifier];
            assert_eq!(
                made.public_inputs,
                public
                    .iter()
                    .flat_map(field_to_be_bytes_32)
                    .collect::<Vec<u8>>(),
                "nothing else is public"
            );
            Visit {
                proof: made.proof,
                nullifier,
            }
        };
        let [one, other] = places;
        let monday = epoch(SHOP, "2027-02-01");

        let first = visit(one, 1, monday);
        assert!(verifier.admits(1, monday, &first));

        // The same holder with a new proof for a new challenge.
        let again = visit(one, 2, monday);
        assert_ne!(again.proof, first.proof);
        assert!(verifier.proof_holds(2, monday, &again));
        assert!(!verifier.admits(2, monday, &again));

        // With another number, the proof does not hold, and nothing is recorded.
        let invented = Visit {
            proof: again.proof,
            nullifier: again.nullifier + Fr::from(1u64),
        };
        assert!(!verifier.admits(2, monday, &invented));
        assert!(verifier
            .seen
            .record_fresh(&VerifierNonce::from_field(invented.nullifier)));

        // Somebody else on the same day, and the first holder on the next day.
        assert!(verifier.admits(3, monday, &visit(other, 3, monday)));
        let tuesday = epoch(SHOP, "2027-02-02");
        let next_day = visit(one, 4, tuesday);
        assert!(!verifier.proof_holds(4, monday, &next_day));
        assert!(verifier.admits(4, tuesday, &next_day));

        // The circuit makes no proof with the number of somebody else.
        let borrowed = nullifier(&holders[other], &monday).unwrap();
        let toml = inputs(&holders, one, depth, 5, monday, borrowed);
        match verifier.prover.execute(&toml, "borrowed") {
            Err(DriverError::Tool { stderr, .. }) => assert!(
                stderr.contains("nullifier is not that of the holder in this period"),
                "{stderr}"
            ),
            other => panic!("{other:?}"),
        }
    }
    support::complete(live);
}
