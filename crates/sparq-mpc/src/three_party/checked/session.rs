//! Input agreement, fresh pairwise seeds and domain separation. The
//! ordinary connection greeting negotiates the plan. None of its
//! one-sided seeds is used for the checked computation.

use super::super::math::Stream;
use super::super::party::{random_seed, Party, Round};
use super::super::proof::{hash, Coins, Element, Hash, Hashing};
use super::wire::{edge, exchange, next, prev, Board};
use crate::partial::MpcError;

pub(super) struct Session {
    pub(super) id: usize,
    pub(super) digest: Hash,
    pub(super) commitments: Vec<u64>,
    seeds: [Hash; 3],
}

impl Session {
    pub(super) fn start(
        party: &mut Party,
        digest: Hash,
        commitments: Vec<u64>,
    ) -> Result<(Self, Board), MpcError> {
        let id = party.id;
        let peers = [next(id), prev(id)];
        let local = [random_seed()?, random_seed()?];
        let commit = |a: usize, b: usize, seed: &Hash| {
            hash(b"contribution", &[&digest, &[a as u64, b as u64], seed])
        };
        let mut links = peers.map(|peer| {
            let mut h = Hashing::new(b"link");
            h.append(&digest);
            h.append(&[edge(id, peer) as u64]);
            h
        });
        let [a, b] = [0, 1].map(|j| commit(id, peers[j], &local[j]));
        // receive_inputs queued the comparison of holder commitments.
        // The first exchange completes it before releasing any contribution.
        let known = party.comparison_hash();
        if let Some(c) = known {
            for h in &mut links {
                h.append(&c);
                h.append(&c);
            }
        }
        let mut heard = exchange(
            party,
            &mut links,
            Round {
                to_next: a.to_vec(),
                to_previous: b.to_vec(),
                from_next: 4,
                from_previous: 4,
            },
        )?;
        let fixed = [heard.next(4), heard.previous(4)];
        let mut heard = exchange(
            party,
            &mut links,
            Round {
                to_next: local[0].to_vec(),
                to_previous: local[1].to_vec(),
                from_next: 4,
                from_previous: 4,
            },
        )?;
        let remote = [heard.next(4), heard.previous(4)];
        let mut seeds = [[0; 4]; 3];
        for (j, peer) in peers.into_iter().enumerate() {
            let other = remote[j]
                .as_slice()
                .try_into()
                .expect("fixed contribution length");
            if commit(peer, id, &other) != fixed[j][..] {
                return Err(MpcError::Protocol(
                    "checked seed commitment mismatch".into(),
                ));
            }
            let e = edge(id, peer);
            let parts = if id == e {
                [local[j], other]
            } else {
                [other, local[j]]
            };
            seeds[e] = hash(b"seed", &[&digest, &[e as u64], &parts[0], &parts[1]]);
        }
        let session = Self {
            id,
            digest,
            commitments,
            seeds,
        };
        let board = Board::new(id, seeds.map(|seed| Stream::new(seed, &digest)), links);
        Ok((session, board))
    }

    /// Each endpoint derives independent streams for each direction and
    /// field. A verifier uses only its own stream.
    pub(super) fn coins<F: Element>(&self, prover: usize, salt: Hash) -> Coins {
        let streams = [next(prover), prev(prover)].map(|peer| {
            let seed = hash(
                F::NAME,
                &[
                    &self.seeds[edge(peer, prover)],
                    &[prover as u64, peer as u64],
                ],
            );
            Stream::new(seed, &self.digest)
        });
        // One salt per proof. The streams above are already separate.
        Coins {
            streams,
            salt: hash(F::NAME, &[&salt]),
        }
    }

    pub(super) fn salts(&self) -> [Hash; 2] {
        [next(self.id), prev(self.id)].map(|peer| {
            hash(
                b"link-salt",
                &[
                    &self.seeds[edge(self.id, peer)],
                    &[self.id as u64, peer as u64],
                ],
            )
        })
    }
}
