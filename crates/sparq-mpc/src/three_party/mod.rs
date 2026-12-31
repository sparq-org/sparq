//! Three computing parties, any number of holders: sums, counts and thresholds over joins.
//!
//! Each holder shares its rows with three computing parties and then leaves. The parties compute
//! `SUM(weight · value)` over a fact table, where the weight of a row comes from joins with register
//! tables. All tables may be split over any number of holders. The parties open the total or only
//! whether it is above a threshold, for each group if there are groups. With the totals of several
//! groups they also open which groups have a row that counts.
//!
//! [`Weight::Pairs`] sums matching register amounts. [`Weight::Once`] counts a row
//! once for any match and [`Weight::Absent`] counts it once for no match. For absence
//! both sides flip the masked match bit after the lookup. The messages are unchanged.
//! Repeats across holders count separately by default. With [`Query::distinct`] every
//! fact row carries an extra identity key. Each holder rejects local repeats and the
//! parties trust equal identities to determine the same keys, group and value.
//! With several fact holders a final `Absent` step tests each holder against earlier
//! ones. Only the first copy counts. No duplicate or absence flags are opened.
//!
//! Each key has two candidate buckets. Each bucket has four or eight bins
//! sharing one store window. [`Layout`] controls the choice of columns or individual rows.
//! With individual rows a fact holder shares one table or three smaller ones, whichever
//! spreads the work better over the parties. The plan fixes this number for all holders.
//! A fact [`Opening`] includes its private placement of keys in bins.
//! For explicit joins the parties test all fact and register holder pairs
//! except a holder against itself when the join has several register holders. A sole
//! register holder is always tested. [`Plan::tested`] lists these pairs.
//! [`Plan::shares_register`] says which holders send binary stores.
//! Each fact holder shares its chosen row per key. For `Once` and `Absent` it substitutes
//! zero for a local match when the parties skip that pair. For [`Weight::Pairs`] it
//! shares the skipped amounts per bin or their contributions to the totals.
//! The parties evaluate stores locally and test for zero in three rounds.
//! A table with no factors has constant weight one. It skips the test and maps.
//! [`store_bound`] describes the failure model.
//!
//! A SPARQL plan binds the original query bytes and the ordered list of group terms
//! through [`Plan::source`]. Holders check it before sharing. Recipients check it before
//! turning an answer into solutions. A plan built with [`Plan::new`] starts without a source.
//! [`MAX_TESTS`] limits the number of chances for an accidental match across all joins.
//!
//! - [`sparql::SumQuery`] goes from a SPARQL query to a plan and the rows of a holder.
//! - [`Plan`] is the public description of a run. Every program reads the same one.
//! - [`encode_store`] builds the binary match and amount stores without a connection.
//! - [`share_rows`] is all that a holder does.
//! - [`Party::connect`] and [`run`] are what a computing party does.
//! - [`run_in_process`] runs everything in threads of one process, for tests.
//! - [`run_in_turns`] runs everything on one thread, for demonstrations in a browser.
//!
//! The example `three_party` is one program of a real run, over TCP.
//!
//! # Security model
//!
//! Semi-honest: every program follows the protocol. One computing party may be corrupt, together
//! with any number of holders. The intended disclosure is the plan and answer. A stop is visible
//! and timing can depend on private data. Two corrupt parties learn everything.
//! Holders are trusted to share well-formed rows. The links must be private and
//! authenticated, and [`Link`] does not provide that. There has been no external review.
//!
//! A holder sends each party two parts. The missing seed hides the original
//! column, including zero rows and local amounts. The plan alone determines
//! which columns are present. A secret salt hides the missing part in the commitment list.
//! Each party knows only two of the three map stages. The missing permutation
//! or selection leaves the map hidden. Parties compare only a hash of the
//! commitments they already have.
//!
//! For a hidden reordering, A and B mask their two inputs with a random
//! split and a random mask on the sum. C knows neither. B sends A a permuted
//! mask hidden by a fresh field vector shared with C. B receives nothing.
//! A and C now hold the output. This takes one round per map. Two maps
//! bring bin weights to individual rows. Groups need one more for the ends.
//!
//! In a row product, each side sends each factor hidden by a mask it
//! shares with the dealer. The dealer receives no factors and sends only
//! shares of mask products hidden by fresh random shares at the other side.
//! Test messages use masked summands, split lookup tables, random shifts
//! and fresh bit masks. Before opening, cancelling masks hide individual
//! summands. Only the requested result survives their cancellation.
//!
//! The protocol, its costs, and the probability that a holder has to give up are in
//! `research/mpc-three-party-engine.md`.

mod checked;
mod holder;
mod math;
mod net;
mod party;
mod plan;
mod proof;
mod query;
mod reorder;
pub mod sparql;
mod store;
mod tables;
#[cfg(test)]
mod tests;
mod turns;

pub use holder::{
    share_rows, share_rows_with_openings, Commitment, FactRow, HolderRows, JoinKey, Opening,
    RegisterRow, TableCommitment,
};
pub use net::{connect_holder, connect_party, Link, PartyLinks};
pub use party::{Party, Traffic};
pub use plan::{
    digest_hex, placement_bound, store_bound, Join, Layout, Output, Plan, Query, Sizes, Weight,
    FAILURE_BITS, MAX_TESTS,
};
pub use query::{run, Answer, Outcome, Phase};
pub use store::{encode_store, store_key, StoreKey};
pub use turns::{run_in_turns, Turns};

use crate::partial::MpcError;

/// Runs a plan with every holder and party as a thread of this process. Returns the outcome at each
/// party.
pub fn run_in_process(plan: &Plan, holders: &[HolderRows]) -> Result<[Outcome; 3], MpcError> {
    run_local(plan, holders, false)
}

/// Like [run_in_process], opting each party into [Party::with_parallel_columns].
/// Only affects local scheduling for checked plans with reshared column weights.
pub fn run_in_process_with_parallel_columns(
    plan: &Plan,
    holders: &[HolderRows],
) -> Result<[Outcome; 3], MpcError> {
    run_local(plan, holders, true)
}

fn run_local(
    plan: &Plan,
    holders: &[HolderRows],
    parallel_columns: bool,
) -> Result<[Outcome; 3], MpcError> {
    if holders.len() != plan.holders() {
        return Err(MpcError::Protocol(
            "the plan has another number of holders".into(),
        ));
    }
    let digest = plan.digest();
    let [(next0, previous1), (next1, previous2), (next2, previous0)] =
        std::array::from_fn(|_| Link::pair());
    let ring = [(next0, previous0), (next1, previous1), (next2, previous2)];
    let mut party_links: [Vec<Link>; 3] = Default::default();
    let mut holder_links = vec![];
    for _ in holders {
        holder_links.push(std::array::from_fn(|party| {
            let (holder, end) = Link::pair();
            party_links[party].push(end);
            holder
        }));
    }
    let lost = || MpcError::Protocol("a thread of the run panicked".into());
    std::thread::scope(|scope| {
        let sending: Vec<_> = holders
            .iter()
            .zip(holder_links)
            .enumerate()
            .map(|(h, (rows, mut links))| {
                scope.spawn(move || share_rows(plan, h, rows, &mut links))
            })
            .collect();
        let computing: Vec<_> = ring
            .into_iter()
            .zip(party_links)
            .enumerate()
            .map(|(id, ((next, previous), mut links))| {
                scope.spawn(move || {
                    let mut party = Party::connect(id, next, previous, digest)?;
                    if parallel_columns {
                        party = party.with_parallel_columns();
                    }
                    run(&mut party, plan, &mut links)
                })
            })
            .collect();
        // The error of a holder says more than the lost link that a party sees.
        for thread in sending {
            thread.join().map_err(|_| lost())??;
        }
        let mut outcomes = vec![];
        for thread in computing {
            outcomes.push(thread.join().map_err(|_| lost())??);
        }
        if outcomes.iter().any(|o| o.answer != outcomes[0].answer) {
            return Err(MpcError::Protocol(
                "the parties got different answers".into(),
            ));
        }
        Ok(outcomes.try_into().expect("three parties"))
    })
}
