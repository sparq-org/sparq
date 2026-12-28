//! Bounded hidden paths whose sequence of operations does not depend on the graph.
//!
//! [`super::eval_bounded_path_hidden`] groups the candidate chains by their endpoint terms in
//! the clear, so its number of multiplications shows how many distinct endpoint pairs there
//! are. [`eval_bounded_path_fixed_schedule`] answers the same query and groups on shares.
//!
//! # How it works
//!
//! `E` is the number of edges whose predicate the path may use. Predicates are public.
//!
//! 1. Each edge's two keys are shared bit by bit, and its two terms as limbs of a declared
//!    width, once.
//! 2. One equality test per ordered pair of edges gives the shared bit "edge `j` can follow
//!    edge `i`". Products of that matrix over AND and OR give, for each pair of edges, the
//!    shared bit "a chain of an allowed length starts with `i` and ends with `j`".
//! 3. Each pair of edges gives one row with that bit, the subject of `i` and the object of
//!    `j`. The rows are sorted by endpoint pair and then by the bit. The last row of each
//!    endpoint pair then holds the OR of the pair's bits, and only that row is kept, if its bit
//!    is 1.
//! 4. The kept rows are compacted to the public bound, shuffled and opened.
//!
//! A path that allows length zero also connects each node of the declared public domain to
//! itself. Those pairs are public, so they are added to the result directly, and step 3 drops
//! the rows whose two endpoints are the same node.
//!
//! # What is disclosed
//!
//! - Public sizes: `E`, the path form, the declared domain, the term width and the bound.
//! - The result: the connected endpoint pairs, to all parties.
//! - A refusal for a term wider than the declared width, or for more connected pairs than the
//!   bound. Each reveals only that fact.
//!
//! The number of distinct endpoint pairs, the terms of unconnected ones and the number and
//! length of the chains stay shared, except for what the result shows by itself: every edge of
//! a `{1,1}` path is a connected pair, for example. As everywhere in this crate, one process simulates all
//! parties: it reads the edges to share them and must be trusted with them. Security is
//! honest-majority and semi-honest only (sq-qhy4), as in [`crate::shared_table`].
//!
//! # Cost
//!
//! The sort has `E²` rows for paths of two or more hops, so `E` is limited by
//! [`crate::shared_table::MAX_TABLE_ROWS`]. The matrix products cost `O(E³)` multiplications
//! per hop, where [`super::eval_bounded_path_hidden`] enumerates `E^k` chains. That function
//! still needs less work for one hop and for few edges, because it does not sort.

use super::{chain_out_vars, check_form, HiddenBoundedPath, PredicatedEdge, PredicatedEdges};
use crate::compare::KEY_BITS;
use crate::field::Fp;
use crate::oblivious_join::{
    pack_term, packed_term_limbs, partial_result_from_slots, unpack_term, OutputSlot,
};
use crate::partial::{MpcError, PartialResult};
use crate::shamir::{ShamirBackend, Share};
use crate::shared_table::{
    check_rows, check_sort_work, constant, one_minus, Lane, SharedTable, Sharing, TableCircuit,
};
use oxrdf::Term;

/// Shared bits of an endpoint pair.
const PAIR_BITS: usize = 2 * KEY_BITS;

/// Evaluate `?a (step){min,max} ?b` with a sequence of operations that depends on public
/// sizes only, and return the same pairs as [`super::eval_bounded_path_hidden`].
///
/// `term_bytes` is the public width of a serialized endpoint term; a wider term is refused.
/// `bound` is the public number of output slots. It counts the pairs of the result except, for
/// a form with `min == 0`, the reflexive ones, which are public. A result with more pairs is
/// refused. See the [module docs](self) for what is disclosed.
///
/// Every key must stand for one term and every term must have one key, in all edges. Rows are
/// grouped by key, so a term with two keys can appear twice in the result, and of two terms
/// with one key only one appears.
pub fn eval_bounded_path_fixed_schedule(
    backend: &ShamirBackend,
    edges: &PredicatedEdges,
    form: &HiddenBoundedPath,
    term_bytes: usize,
    bound: usize,
) -> Result<PartialResult, MpcError> {
    let mut dealer = backend.dealer();
    let mut circuit = TableCircuit::through(&mut dealer)?;
    let pairs = connected_pairs(&mut circuit, edges, form, term_bytes, bound)?;
    let slots = pairs
        .into_iter()
        .map(|pair| OutputSlot::Row(pair.map(Some).to_vec()))
        .collect();
    Ok(partial_result_from_slots(slots, chain_out_vars()))
}

/// The endpoint pairs of the result. The public sizes are checked before a term is packed, and
/// everything that can be refused without shares is refused before the first one.
fn connected_pairs(
    circuit: &mut TableCircuit<'_>,
    edges: &PredicatedEdges,
    form: &HiddenBoundedPath,
    term_bytes: usize,
    bound: usize,
) -> Result<Vec<[Term; 2]>, MpcError> {
    check_form(form)?;
    check_rows(bound)?;
    let reflexive = form.min == 0;
    let mut result: Vec<[Term; 2]> = if reflexive {
        let domain = edges.node_domain()?;
        domain.iter().map(|x| [x.clone(), x.clone()]).collect()
    } else {
        Vec::new()
    };
    let usable: Vec<&PredicatedEdge> = edges
        .edges
        .iter()
        .filter(|e| form.alternatives.contains(&e.predicate))
        .collect();
    let e = usable.len();
    if e == 0 || form.max == 0 {
        return Ok(result);
    }
    // A chain of one edge starts and ends with the same edge.
    let pairs: Vec<(usize, usize)> = if form.max == 1 {
        (0..e).map(|i| (i, i)).collect()
    } else {
        check_rows(e.saturating_mul(e))?;
        (0..e).flat_map(|i| (0..e).map(move |j| (i, j))).collect()
    };
    check_rows(pairs.len())?;
    let limbs = packed_term_limbs(term_bytes)?;
    let cells = 2 * limbs;
    circuit.check_size(pairs.len().max(bound), cells)?;
    let key = 1 + PAIR_BITS;
    // With at most `MAX_TABLE_CELLS` cells this also bounds the memory of the sort.
    check_sort_work(pairs.len(), key + cells, circuit.n, circuit.t)?;
    let terms: Vec<[Vec<Fp>; 2]> = usable
        .iter()
        .map(|edge| {
            Ok([
                pack_term(&edge.subject.term, term_bytes)?,
                pack_term(&edge.object.term, term_bytes)?,
            ])
        })
        .collect::<Result<_, MpcError>>()?;

    // `[object key bits | subject key bits | subject limbs | object limbs]`
    let mut nodes: Vec<Lane> = Vec::with_capacity(e);
    for (edge, [subject, object]) in usable.iter().zip(&terms) {
        let mut values: Vec<Fp> = [edge.object.key, edge.subject.key]
            .iter()
            .flat_map(|key| (0..KEY_BITS).map(|k| Fp::new((key.value() >> k) & 1)))
            .collect();
        values.extend(subject);
        values.extend(object);
        nodes.push(circuit.share_lane(&values)?);
    }
    let object = |i: usize| &nodes[i][..KEY_BITS];
    let subject = |i: usize| &nodes[i][KEY_BITS..PAIR_BITS];

    // The connected bit of each pair of edges, and whether its endpoints are one node.
    let one = constant(circuit.n, Fp::one());
    let (mut connected, same): (Vec<Sharing>, Vec<Sharing>) = if form.max == 1 {
        let same = if reflexive {
            let ends: Vec<_> = (0..e).map(|i| (object(i), subject(i))).collect();
            circuit.equal(&ends)?
        } else {
            Vec::new()
        };
        (vec![one; e], same)
    } else {
        let joints: Vec<_> = pairs
            .iter()
            .map(|&(i, j)| (object(i), subject(j)))
            .collect();
        let follows = circuit.equal(&joints)?;
        // The subject of `i` is the object of `j` exactly when `i` can follow `j`.
        let same = pairs
            .iter()
            .map(|&(i, j)| follows[j * e + i].clone())
            .collect();
        (chains(circuit, &follows, e, form)?, same)
    };
    if reflexive {
        let differ: Vec<Sharing> = same.iter().map(|s| one_minus(s)).collect();
        let factors: Vec<(&[Share], &[Share])> = connected
            .iter()
            .zip(&differ)
            .map(|(c, d)| (&c[..], &d[..]))
            .collect();
        connected = circuit.multiply(&factors)?;
    }

    // `[connected bit | object key bits | subject key bits | subject limbs | object limbs]`
    let mut lanes: Vec<Lane> = pairs
        .iter()
        .zip(connected)
        .map(|(&(i, j), bit)| {
            let mut lane = vec![bit];
            lane.extend_from_slice(object(j));
            lane.extend_from_slice(subject(i));
            lane.extend_from_slice(&nodes[i][PAIR_BITS..PAIR_BITS + limbs]);
            lane.extend_from_slice(&nodes[j][PAIR_BITS + limbs..]);
            lane
        })
        .collect();
    circuit.sort_lanes(&mut lanes, key)?;

    let neighbours: Vec<_> = lanes
        .windows(2)
        .map(|w| (&w[0][1..key], &w[1][1..key]))
        .collect();
    let mut last: Vec<Sharing> = circuit
        .equal(&neighbours)?
        .iter()
        .map(|repeats| one_minus(repeats))
        .collect();
    last.push(constant(circuit.n, Fp::one()));
    let factors: Vec<(&[Share], &[Share])> = lanes
        .iter()
        .zip(&last)
        .map(|(lane, last)| (&lane[0][..], &last[..]))
        .collect();
    let keep = circuit.multiply(&factors)?;
    let rows = keep
        .into_iter()
        .zip(&lanes)
        .map(|(keep, lane)| {
            let mut row = vec![keep];
            row.extend_from_slice(&lane[key..]);
            row
        })
        .collect();

    let table = SharedTable::new(rows, cells, pairs.len(), circuit.t);
    let compacted = circuit.compact(&table, bound)?;
    let output = circuit.accept(compacted)?;
    for cells in circuit.open_rows(&output)?.into_iter().flatten() {
        let (a, b) = cells.split_at(limbs);
        result.push([unpack_term(a)?, unpack_term(b)?]);
    }
    Ok(result)
}

/// For each pair of edges `(i, j)`, whether a chain of `max(min, 1)..=max` edges starts with
/// `i` and ends with `j`, from the matrix `follows` of single steps. `max` is at least 2.
fn chains(
    circuit: &mut TableCircuit<'_>,
    follows: &[Sharing],
    e: usize,
    form: &HiddenBoundedPath,
) -> Result<Vec<Sharing>, MpcError> {
    // A chain of `k` edges makes `k - 1` steps. The first `min - 1` steps must happen; each
    // later one may also stay at the same edge, which covers the shorter chains.
    let mut follows_or_stays = follows.to_vec();
    for i in 0..e {
        follows_or_stays[i * e + i] = constant(circuit.n, Fp::one());
    }
    let step = |k: usize| {
        if k < form.min {
            follows
        } else {
            &follows_or_stays[..]
        }
    };
    let mut reached = step(1).to_vec();
    for k in 2..form.max {
        reached = boolean_product(circuit, &reached, step(k), e)?;
    }
    Ok(reached)
}

/// The product of two `e` by `e` matrices of shared bits, with AND for times and OR for plus.
fn boolean_product(
    circuit: &mut TableCircuit<'_>,
    a: &[Sharing],
    b: &[Sharing],
    e: usize,
) -> Result<Vec<Sharing>, MpcError> {
    let mut factors: Vec<(&[Share], &[Share])> = Vec::with_capacity(e * e * e);
    for i in 0..e {
        for j in 0..e {
            factors.extend((0..e).map(|m| (&a[i * e + m][..], &b[m * e + j][..])));
        }
    }
    let through = circuit.multiply(&factors)?;
    // OR is "not all are 0".
    let none = through
        .chunks(e)
        .map(|bits| bits.iter().map(|bit| one_minus(bit)).collect())
        .collect();
    let none = circuit.all_of(none)?;
    Ok(none.iter().map(|x| one_minus(x)).collect())
}

#[cfg(test)]
mod tests;
