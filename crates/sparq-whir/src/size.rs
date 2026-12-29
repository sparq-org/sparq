//! Exact NARG length and a fixed hint-length budget for a derived WHIR config.
//!
//! The NARG string is a fixed sequence of prover messages for a given config, so
//! its length is exact. Hints carry the in-domain query rows (fixed) and Merkle
//! sibling hashes, whose count depends on how the uniformly sampled query indices
//! share tree paths. The budget is the smallest count that the total exceeds with
//! probability at most 2⁻⁴⁰ per proof (indices modelled as independent uniform
//! draws, as Fiat–Shamir with a random oracle gives them), never above the
//! no-sharing worst case; the prover draws a fresh proof in the rare case it does not
//! fit. The tail bound is a Chernoff bound `P(S ≥ s) ≤ E[xˢ]/xˢ` with `E[xˢ]`
//! computed exactly by a recursion over the tree (how many indices fall into each
//! subtree is binomial), minimised over a small fixed grid of `x`. It uses only `+ − × ÷`
//! on `f64`, which IEEE 754 rounds identically on every platform, so prover and
//! verifier derive the same length. `provekit-whir` is pinned to `=0.3.0`, whose
//! transcript layout this mirrors (`whir::{commit, round, verifier}`,
//! `protocols::{sumcheck, code_switch, irs_commit, merkle_tree}`); the crate's
//! tests check the layout against real proofs and the prover refuses to emit a
//! proof outside it.

use serde_json::Value;

use crate::{Error, WhirConfig};

/// Bytes per field element and per Merkle hash in the transcript.
const ELEM: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProofSize {
    /// Exact NARG length of the WHIR part.
    pub(crate) whir_narg: usize,
    /// Hint budget of the WHIR part (exceeded with probability at most 2⁻⁴⁰).
    pub(crate) whir_hints_max: usize,
    /// Worst-case WHIR hint length (every Merkle path disjoint below saturation).
    pub(crate) whir_hints_worst: usize,
}

struct Irs {
    codeword_length: usize,
    in_domain_samples: usize,
    num_cols: usize,
    vector_size: usize,
}

fn irs(v: &Value) -> Option<Irs> {
    let int = |v: &Value| v.as_u64().and_then(|x| usize::try_from(x).ok());
    Some(Irs {
        codeword_length: int(&v["codeword_length"])?,
        in_domain_samples: int(&v["in_domain_samples"])?,
        num_cols: int(&v["matrix_commit"]["num_cols"])?,
        vector_size: int(&v["vector_size"])?,
    })
}

/// Maximum number of Merkle sibling hints for `k` (possibly repeated) leaf
/// indices in a tree over `num_leaves` leaves (`merkle_tree::opening_sibling_indices`).
fn merkle_siblings_max(k: usize, num_leaves: usize) -> usize {
    let layers = (usize::BITS - num_leaves.saturating_sub(1).leading_zeros()) as usize;
    (1..=layers).map(|l| k.min(1usize << (layers - l))).sum()
}

/// One Merkle opening: `queries` uniform indices into `leaves` leaves, its sibling
/// hints sent `copies` times (once per commitment sharing the indices).
#[derive(Clone, Copy, Debug)]
struct Opening {
    leaves: usize,
    queries: usize,
    copies: usize,
}

/// Per-proof probability with which the Merkle hints may exceed the budget.
const OVERFLOW_PROBABILITY: f64 = 1.0 / (1u64 << 40) as f64;

/// For a subtree of height `h` with `valid` leaves holding `j` uniform indices
/// (`j = 0..=k`): the most sibling hints `T` it can need and `E[y^(T − max)]`.
struct Subtree {
    max: Vec<usize>,
    mgf: Vec<f64>,
}

struct Mgf<'a> {
    k: usize,
    /// `inv_pows[n] = y⁻ⁿ`.
    inv_pows: &'a [f64],
    /// Full subtrees by height.
    full: Vec<Subtree>,
}

impl Mgf<'_> {
    fn leaf(k: usize) -> Subtree {
        Subtree {
            max: vec![0; k + 1],
            mgf: vec![1.0; k + 1],
        }
    }

    fn full(&mut self, h: usize) -> &Subtree {
        while self.full.len() <= h {
            let next = if self.full.is_empty() {
                Self::leaf(self.k)
            } else {
                let child = self.full.last().expect("non-empty");
                combine(child, child, 0.5, self.k, self.inv_pows)
            };
            self.full.push(next);
        }
        &self.full[h]
    }

    /// The subtree of height `h` holding the first `valid` of its `2^h` leaves.
    fn node(&mut self, h: usize, valid: usize) -> Subtree {
        if valid == 1usize << h {
            let s = self.full(h);
            return Subtree {
                max: s.max.clone(),
                mgf: s.mgf.clone(),
            };
        }
        if h == 0 {
            return Self::leaf(self.k);
        }
        let half = 1usize << (h - 1);
        if valid <= half {
            // Every index is on the left; the (padding) right child is a sibling hint.
            let mut s = self.node(h - 1, valid);
            for (j, m) in s.max.iter_mut().enumerate() {
                *m += usize::from(j > 0);
            }
            return s;
        }
        let right = self.node(h - 1, valid - half);
        let left = self.full(h - 1);
        let left = Subtree {
            max: left.max.clone(),
            mgf: left.mgf.clone(),
        };
        combine(
            &left,
            &right,
            half as f64 / valid as f64,
            self.k,
            self.inv_pows,
        )
    }
}

/// Parent of `left` and `right`, with each index on the left with probability `p`.
fn combine(left: &Subtree, right: &Subtree, p: f64, k: usize, inv_pows: &[f64]) -> Subtree {
    let q = 1.0 - p;
    let mut pmf = vec![1.0f64]; // binomial(j, p) over the left count, row j
    let mut max = vec![0usize; k + 1];
    let mut mgf = vec![1.0f64; k + 1];
    for j in 1..=k {
        let mut next = vec![0.0f64; j + 1];
        for (i, &w) in pmf.iter().enumerate() {
            next[i] += w * q;
            next[i + 1] += w * p;
        }
        pmf = next;
        // T for i indices on the left: both sides, or one side plus the other's root.
        let split = |i: usize| -> (usize, f64) {
            if i == 0 {
                (right.max[j] + 1, right.mgf[j])
            } else if i == j {
                (left.max[j] + 1, left.mgf[j])
            } else {
                (
                    left.max[i] + right.max[j - i],
                    left.mgf[i] * right.mgf[j - i],
                )
            }
        };
        let m = (0..=j).map(|i| split(i).0).max().unwrap_or(0);
        let mut acc = 0.0;
        for (i, &w) in pmf.iter().enumerate() {
            let (mi, ri) = split(i);
            acc += w * ri * inv_pows[m - mi];
        }
        max[j] = m;
        mgf[j] = acc;
    }
    Subtree { max, mgf }
}

/// The sibling-hint budget (in hashes) over all `openings`.
fn merkle_hints_budget(openings: &[Opening]) -> usize {
    // The exact worst case (from the recursion) is at most the per-layer bound.
    let mut best: usize = openings
        .iter()
        .map(|o| o.copies * merkle_siblings_max(o.queries, o.leaves))
        .sum();
    // The bound is flat in x around its minimum (near 1.5 for these trees).
    for step in 3..=6u32 {
        let x = 1.0 + f64::from(step) / 8.0;
        // E[x^total] = x^worst · Π_o E[(x^copies)^(S_o − max_o)], worst = Σ copies·max_o.
        let mut product = 1.0f64;
        let mut worst = 0;
        for o in openings {
            let y = (0..o.copies).fold(1.0, |acc, _| acc * x);
            let layers = (usize::BITS - o.leaves.saturating_sub(1).leading_zeros()) as usize;
            let mut inv_pows = vec![1.0f64; o.queries * (layers + 1) + 2];
            let inv_y = 1.0 / y;
            for n in 1..inv_pows.len() {
                inv_pows[n] = inv_pows[n - 1] * inv_y;
            }
            let mut mgf = Mgf {
                k: o.queries,
                inv_pows: &inv_pows,
                full: Vec::new(),
            };
            let root = mgf.node(layers, o.leaves);
            product *= root.mgf[o.queries];
            worst += o.copies * root.max[o.queries];
        }
        best = best.min(worst);
        // Also skips a NaN product.
        if !(f64::MIN_POSITIVE..=OVERFLOW_PROBABILITY).contains(&product) {
            continue;
        }
        // P(total ≥ worst − d) ≤ x^d · product; with d the largest value keeping that
        // ≤ ε, the budget worst − d − 1 is exceeded with probability at most ε.
        let mut d = 0usize;
        let mut tail = product;
        while d < worst && tail * x <= OVERFLOW_PROBABILITY {
            tail *= x;
            d += 1;
        }
        best = best.min(worst.saturating_sub(d + 1));
    }
    best
}

/// In-domain row hints for opening `commitments` witnesses of one IRS config.
fn opening_rows(irs: &Irs, commitments: usize) -> usize {
    commitments * irs.in_domain_samples * irs.num_cols * ELEM
}

fn opening(irs: &Irs, copies: usize) -> Opening {
    Opening {
        leaves: irs.codeword_length,
        queries: irs.in_domain_samples,
        copies,
    }
}

struct Sumcheck {
    rounds: usize,
    /// `Some(ℓ_zk)` in zero-knowledge mode.
    zk: Option<usize>,
}

impl Sumcheck {
    /// Field elements the verifier reads (`protocols::sumcheck::Config::verify`).
    fn elements(&self) -> usize {
        let per_round = 1 + self.zk.unwrap_or(0).max(3) - 2;
        usize::from(self.zk.is_some() && self.rounds > 0) + self.rounds * per_round
    }
}

fn parse_err() -> Error {
    Error::InvalidParams("unrecognised WHIR configuration layout".into())
}

/// `size S rounds R pow P (standard | zk ℓ_zk=L)`.
fn parse_sumcheck(rest: &str) -> Result<Sumcheck, Error> {
    let t: Vec<&str> = rest.split_whitespace().collect();
    let rounds = |r: &str| r.parse::<usize>().map_err(|_| parse_err());
    match t.as_slice() {
        ["size", _, "rounds", r, "pow", "0.00", "standard"] => Ok(Sumcheck {
            rounds: rounds(r)?,
            zk: None,
        }),
        ["size", _, "rounds", r, "pow", "0.00", "zk", m] => Ok(Sumcheck {
            rounds: rounds(r)?,
            zk: Some(
                m.strip_prefix("ℓ_zk=")
                    .ok_or_else(parse_err)?
                    .parse()
                    .map_err(|_| parse_err())?,
            ),
        }),
        _ => Err(parse_err()),
    }
}

/// `ood O pow P`.
fn parse_switch(rest: &str) -> Result<usize, Error> {
    let t: Vec<&str> = rest.split_whitespace().collect();
    match t.as_slice() {
        ["ood", o, "pow", "0.00"] => o.parse().map_err(|_| parse_err()),
        _ => Err(parse_err()),
    }
}

pub(crate) fn proof_size(config: &WhirConfig) -> Result<ProofSize, Error> {
    if !config.params().mode.is_zk() {
        return Err(parse_err());
    }
    let json = serde_json::to_value(config).map_err(|_| parse_err())?;
    let first = match &json["first"] {
        Value::Null => None,
        v => Some(irs(v).ok_or_else(parse_err)?),
    };
    let targets: Vec<Irs> = json["targets"]
        .as_array()
        .ok_or_else(parse_err)?
        .iter()
        .map(irs)
        .collect::<Option<_>>()
        .ok_or_else(parse_err)?;
    let masks = irs(&json["joint_masks"]["commit"]).ok_or_else(parse_err)?;
    let final_commit = targets.last().ok_or_else(parse_err)?;
    let num_rounds = targets.len() - 1 + usize::from(first.is_some());

    // Round and final sumcheck / code-switch shapes from the config's Display.
    let rendered = config.to_string();
    let mut sumchecks = Vec::new();
    let mut oods = Vec::new();
    for line in rendered.lines() {
        if let Some(rest) = line.strip_prefix("  sumcheck ") {
            sumchecks.push(parse_sumcheck(rest)?);
        } else if let Some(rest) = line.strip_prefix("  switch   ") {
            oods.push(parse_switch(rest)?);
        } else if let Some(rest) = line.strip_prefix("  commit   ") {
            if !rest.contains(" samples ") {
                return Err(parse_err());
            }
        }
    }
    if sumchecks.len() != num_rounds + 1 || oods.len() != num_rounds {
        return Err(parse_err());
    }

    // Roots: joint masks, the witness, one target per round, the final blinding commit.
    let roots = 1 + 1 + num_rounds + 1;
    let mut elems = 2; // mask binding: evaluation and membership.
    for (sumcheck, ood) in sumchecks.iter().zip(&oods) {
        elems += sumcheck.elements() + ood;
    }
    // Final opening: blind sum, three binding blinds, the revealed final and mask
    // messages, then the terminal sumcheck.
    elems += 1 + 3 + final_commit.vector_size + masks.vector_size;
    elems += sumchecks[num_rounds].elements();
    let whir_narg = (roots + elems) * ELEM;

    let mut rows = 0;
    let mut openings = Vec::new();
    let sources = first.iter().chain(&targets[..targets.len() - 1]);
    for source in sources {
        rows += opening_rows(source, 1);
        openings.push(opening(source, 1));
    }
    rows += opening_rows(final_commit, 2);
    openings.push(opening(final_commit, 2));
    rows += opening_rows(&masks, 1);
    openings.push(opening(&masks, 1));
    let worst: usize = openings
        .iter()
        .map(|o| o.copies * merkle_siblings_max(o.queries, o.leaves))
        .sum();
    Ok(ProofSize {
        whir_narg,
        whir_hints_max: rows + merkle_hints_budget(&openings) * ELEM,
        whir_hints_worst: rows + worst * ELEM,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exact sibling count for a set of indices, as `opening_sibling_indices` sends.
    fn siblings(num_leaves: usize, indices: &[usize]) -> usize {
        let layers = (usize::BITS - num_leaves.saturating_sub(1).leading_zeros()) as usize;
        let mut cur: Vec<usize> = indices.to_vec();
        let mut total = 0;
        for _ in 0..layers {
            cur.sort_unstable();
            cur.dedup();
            let parents: std::collections::BTreeSet<usize> = cur.iter().map(|i| i >> 1).collect();
            total += 2 * parents.len() - cur.len();
            cur = parents.into_iter().collect();
        }
        total
    }

    #[test]
    fn mgf_recursion_matches_brute_force() {
        // All 6³ placements of 3 indices among 6 leaves (a padded tree of 8).
        let (leaves, k, y) = (6usize, 3usize, 1.5f64);
        let mut want = 0.0;
        let mut worst = 0;
        for a in 0..leaves {
            for b in 0..leaves {
                for c in 0..leaves {
                    let s = siblings(leaves, &[a, b, c]);
                    worst = worst.max(s);
                    want += y.powi(s as i32);
                }
            }
        }
        want /= (leaves * leaves * leaves) as f64;
        let inv_pows: Vec<f64> = (0..32).map(|n| y.powi(-n)).collect();
        let mut mgf = Mgf {
            k,
            inv_pows: &inv_pows,
            full: Vec::new(),
        };
        let root = mgf.node(3, leaves);
        assert_eq!(root.max[k], worst);
        assert!(worst <= merkle_siblings_max(k, leaves));
        let got = root.mgf[k] * y.powi(worst as i32);
        assert!((got - want).abs() < 1e-9 * want, "{got} vs {want}");
    }

    #[test]
    fn budget_is_below_worst_case_and_rarely_exceeded() {
        let openings = [
            Opening {
                leaves: 1 << 15,
                queries: 91,
                copies: 1,
            },
            Opening {
                leaves: 1 << 12,
                queries: 45,
                copies: 2,
            },
        ];
        let worst: usize = openings
            .iter()
            .map(|o| o.copies * merkle_siblings_max(o.queries, o.leaves))
            .sum();
        let budget = merkle_hints_budget(&openings);
        assert!(budget < worst);
        // Simulate: the budget sits far in the tail of the actual distribution.
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let mut max_seen = 0;
        for _ in 0..2000 {
            let mut total = 0;
            for o in &openings {
                let idx: Vec<usize> = (0..o.queries).map(|_| next(o.leaves)).collect();
                total += o.copies * siblings(o.leaves, &idx);
            }
            max_seen = max_seen.max(total);
        }
        assert!(max_seen < budget, "{max_seen} >= {budget}");
    }

    #[test]
    fn merkle_bound_saturates() {
        assert_eq!(merkle_siblings_max(1, 8), 3);
        assert_eq!(merkle_siblings_max(8, 8), 4 + 2 + 1);
        assert_eq!(merkle_siblings_max(3, 5), 3 + 2 + 1);
    }
}
