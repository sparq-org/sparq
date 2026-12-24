//! Exact NARG length and a tight hint-length bound for a derived WHIR config.
//!
//! The NARG string is a fixed sequence of prover messages for a given config, so
//! its length is exact. Hints carry the in-domain query rows (fixed) and Merkle
//! sibling hashes, whose count depends on how the sampled query indices collide;
//! the bound below assumes no collisions below the point where a Merkle layer is
//! saturated. `provekit-whir` is pinned to `=0.3.0`, whose transcript layout this
//! mirrors (`whir::{commit, round, verifier}`, `protocols::{sumcheck, code_switch,
//! irs_commit, merkle_tree}`); the crate's tests check the formula against real
//! proofs and the prover refuses to emit a proof outside the bound.

use serde_json::Value;

use crate::{Error, WhirConfig};

/// Bytes per field element and per Merkle hash in the transcript.
const ELEM: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProofSize {
    /// Exact NARG length of the WHIR part.
    pub(crate) whir_narg: usize,
    /// Upper bound on the WHIR hint length.
    pub(crate) whir_hints_max: usize,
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

/// Hint bytes for opening `commitments` witnesses of one IRS config.
fn opening_hints_max(irs: &Irs, commitments: usize) -> usize {
    let k = irs.in_domain_samples;
    commitments * (k * irs.num_cols + merkle_siblings_max(k, irs.codeword_length)) * ELEM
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

    let mut whir_hints_max = 0;
    let sources = first.iter().chain(&targets[..targets.len() - 1]);
    for source in sources {
        whir_hints_max += opening_hints_max(source, 1);
    }
    whir_hints_max += opening_hints_max(final_commit, 2);
    whir_hints_max += opening_hints_max(&masks, 1);
    Ok(ProofSize {
        whir_narg,
        whir_hints_max,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merkle_bound_saturates() {
        assert_eq!(merkle_siblings_max(1, 8), 3);
        assert_eq!(merkle_siblings_max(8, 8), 4 + 2 + 1);
        assert_eq!(merkle_siblings_max(3, 5), 3 + 2 + 1);
    }
}
