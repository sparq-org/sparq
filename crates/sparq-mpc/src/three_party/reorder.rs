//! A holder gives A and B permutation s1, B and C permutation s2,
//! and A and C the selection s3. Each party misses one random stage.
//! In one round the input split over A and B becomes an output split over A and C.
//!
//! C sees the sum masked by rho and a split masked by z. Both masks
//! come from the seed of A and B. A sees permuted rho hidden by m
//! from the seed of B and C. B receives nothing. Each column uses fresh
//! masks, even when the marker map is used on both sums. Holders do
//! not know the seeds between computing parties.

use super::math::{add, sub, Stream};
use super::party::{Heard, Party, Round};
use crate::partial::MpcError;

/// Empty vectors stand for the stage this party does not know.
pub(crate) struct SplitMap {
    pub(crate) roles: [usize; 3],
    pub(crate) stages: [Vec<u32>; 3],
    pub(crate) from: usize,
    pub(crate) len: usize,
}

/// Only the last stage travels over a link. The other two are permutations by construction.
pub(crate) fn validate(from: usize, last: &[u32]) -> Result<(), MpcError> {
    let mut seen = vec![false; from];
    for &place in last {
        let i = place as usize;
        if i >= from {
            return Err(MpcError::Protocol(
                "a holder sent a place outside its table".into(),
            ));
        }
        if seen[i] {
            return Err(MpcError::Protocol(
                "a holder sent the same place twice".into(),
            ));
        }
        seen[i] = true;
    }
    Ok(())
}

pub(crate) struct Reordering<'a> {
    id: usize,
    map: &'a SplitMap,
    m: Vec<u64>,
}

impl Party {
    fn shared(&mut self, other: usize) -> &mut Stream {
        if other == (self.id + 1) % 3 {
            &mut self.after
        } else {
            &mut self.own
        }
    }

    pub(crate) fn start_reorder<'a>(
        &mut self,
        x: &[u64],
        map: &'a SplitMap,
        round: &mut Round,
    ) -> Reordering<'a> {
        let [a, b, c] = map.roles;
        let [s1, s2, _] = &map.stages;
        let n = map.from;
        let id = self.id;
        let next = |to| to == (id + 1) % 3;
        let mut m = Vec::new();
        if id == c {
            m = self.shared(b).field(n);
            round.from_next += n;
            round.from_previous += n;
        } else {
            let ab = self.shared(if id == a { b } else { a });
            let rho = ab.field(n);
            let z = ab.field(n);
            let to_c = if next(c) {
                &mut round.to_next
            } else {
                &mut round.to_previous
            };
            if id == a {
                to_c.extend(
                    s1.iter()
                        .enumerate()
                        .map(|(i, &j)| add(sub(x[j as usize], rho[i]), z[i])),
                );
                if next(b) {
                    round.from_next += n;
                } else {
                    round.from_previous += n;
                }
            } else {
                to_c.extend(s1.iter().zip(z).map(|(&j, z)| sub(x[j as usize], z)));
                let mask = self.shared(c).field(n);
                let to_a = if next(a) {
                    &mut round.to_next
                } else {
                    &mut round.to_previous
                };
                to_a.extend(s2.iter().zip(mask).map(|(&j, m)| sub(rho[j as usize], m)));
            }
        }
        Reordering { id, map, m }
    }
}

impl Reordering<'_> {
    pub(crate) fn finish(self, heard: &mut Heard) -> Vec<u64> {
        let [a, b, _] = self.map.roles;
        let [_, s2, s3] = &self.map.stages;
        let n = self.map.from;
        if self.id == b {
            return vec![0; self.map.len];
        }
        if self.id == a {
            let masked = if b == (a + 1) % 3 {
                heard.next(n)
            } else {
                heard.previous(n)
            };
            return s3.iter().map(|&j| masked[j as usize]).collect();
        }
        let (x, y) = (heard.next(n), heard.previous(n));
        s3.iter()
            .map(|&j| {
                let j = j as usize;
                let i = s2[j] as usize;
                add(add(x[i], y[i]), self.m[j])
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::with_shares;
    use super::*;

    #[test]
    fn one_round_for_every_role_order() {
        let mut rng = Stream::for_test(52);
        for (n, len) in [(1, 1), (12, 1), (12, 5), (12, 6), (12, 9), (12, 12)] {
            let [s1, s2, mut s3] = std::array::from_fn(|_| rng.permutation(n));
            s3.truncate(len);
            let x = rng.field(n);
            let split = rng.field(n);
            for mut roles in [[0, 1, 2], [0, 2, 1]] {
                for _ in 0..3 {
                    let [a, b, c] = roles;
                    let parts = with_shares(&[], |party, _| {
                        let mut stages = [s1.clone(), s2.clone(), s3.clone()];
                        let id = party.id;
                        stages[if id == c {
                            0
                        } else if id == a {
                            1
                        } else {
                            2
                        }]
                        .clear();
                        let map = SplitMap {
                            roles,
                            stages,
                            from: n,
                            len,
                        };
                        let input = if id == a {
                            split.clone()
                        } else if id == b {
                            x.iter().zip(&split).map(|(&v, &r)| sub(v, r)).collect()
                        } else {
                            vec![]
                        };
                        let mut round = Round::default();
                        let step = party.start_reorder(&input, &map, &mut round);
                        assert_eq!(
                            round.from_next + round.from_previous,
                            if id == b {
                                0
                            } else if id == c {
                                2 * n
                            } else {
                                n
                            }
                        );
                        let answer = step.finish(&mut party.exchange(round)?);
                        assert_eq!(party.traffic().rounds, 1);
                        Ok(answer)
                    });
                    assert_eq!(parts[b], vec![0; len]);
                    for (j, &at) in s3.iter().enumerate() {
                        let i = s1[s2[at as usize] as usize] as usize;
                        assert_eq!(add(parts[a][j], parts[c][j]), x[i]);
                    }
                    roles.rotate_left(1);
                }
            }
        }
    }
}
