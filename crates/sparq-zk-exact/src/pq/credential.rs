//! The credential of one slot of a post-quantum statement: the choice of a
//! listed issuer, the signed message with the words that the query reads, and
//! the path of the message to the issuer's registry root.
use crate::{
    r1cs::*,
    relation::{private, scan_registry, Prior, Relation, Slot},
    statement::{Inputs, ISSUER_WORDS},
    status,
};
use ark_bn254::Fr;
use ark_ff::{BigInteger, PrimeField};
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::Result;
use sparq_merkle_suite::columns::{capacity, registry};
use std::collections::BTreeMap;

/// The choice of one listed issuer by a live slot, and of none by a dead one.
/// Every listed word is public, so a chosen word is the listed one, with the
/// range that the verifier gave it.
struct Choice<'a> {
    issuers: &'a [Wire],
    weights: Vec<Bit>,
    off: Bit,
}

impl<'a> Choice<'a> {
    fn new(cs: &Cs, issuers: &'a [Wire], slot: &Slot, live: &Bit) -> Result<Self> {
        let mut weights = vec![];
        let mut sum = constant(0);
        for i in 0..issuers.len() / ISSUER_WORDS {
            let weight = Bit::new_witness(cs.clone(), || Ok(slot.selected && slot.index == i))?;
            sum += Wire::from(weight.clone());
            weights.push(weight);
        }
        sum.enforce_equal(&Wire::from(live.clone()))?;
        Ok(Self {
            issuers,
            weights,
            off: !live,
        })
    }
    /// The position of the chosen issuer in the request, which counts from
    /// one, and zero for a dead slot. An issuer row that repeats the first one
    /// as padding has a position without any status list.
    fn position(&self) -> Wire {
        let mut position = constant(0);
        for (i, weight) in self.weights.iter().enumerate() {
            position += Wire::from(weight.clone()) * Fr::from(i as u64 + 1);
        }
        position
    }
    /// `word` is word `j` of the chosen issuer.
    fn check(&self, j: usize, word: &Wire) -> Result<()> {
        for (row, weight) in self.issuers.chunks(ISSUER_WORDS).zip(&self.weights) {
            word.conditional_enforce_equal(&row[j], weight)?;
        }
        Ok(())
    }
    /// Word `j` of the chosen issuer, zero for a dead slot.
    fn word(&self, cs: &Cs, j: usize, slot: &Slot) -> Result<Wire> {
        let word = private(cs, slot.authorization[ISSUER[j]])?;
        self.check(j, &word)?;
        word.conditional_enforce_equal(&constant(0), &self.off)?;
        Ok(word)
    }
}

/// Positions of the words of [`Inputs::issuers`] in a policy row.
pub(crate) const ISSUER: [usize; ISSUER_WORDS] = [2, 3, 7, 5, 6];

/// The [`registry::tree`] of a slot's signed digests, with the leaves that
/// the statement reads.
pub(crate) struct Tree {
    cs: Cs,
    leaves: Vec<Fr>,
    opened: BTreeMap<usize, Wire>,
}

impl Tree {
    pub fn new(cs: &Cs, slot: &Slot, schema: u64) -> Self {
        let rest = registry::rest(slot.salt, slot.header, slot.count);
        let subject = slot.subject_date.into();
        Self {
            cs: cs.clone(),
            leaves: registry::leaves(&slot.table, schema, rest, slot.date_digest, subject),
            opened: BTreeMap::new(),
        }
    }
    /// The `i`-th signed root of the table.
    pub fn root(&mut self, i: usize) -> Result<Wire> {
        let i = registry::leaf(i);
        if let Some(leaf) = self.opened.get(&i) {
            return Ok(leaf.clone());
        }
        let leaf = if self.cs.is_none() {
            Wire::Constant(self.leaves[i])
        } else {
            private(&self.cs, self.leaves[i])?
        };
        self.opened.insert(i, leaf.clone());
        Ok(leaf)
    }
    /// Fix a leaf to a digest that the circuit computed.
    fn set(&mut self, i: usize, leaf: Wire) {
        self.opened.insert(i, leaf);
    }
    /// Open page `i` with these words. A dead slot opens the empty page, which
    /// leaves the prover no choice of rows.
    pub fn page(&mut self, i: usize, words: &[Wire], live: &Bit) -> Result<()> {
        if self.cs.is_none() {
            return Ok(());
        }
        let empty = registry::chain(&vec![Fr::from(0); words.len()]);
        let root = chain(words)?;
        root.conditional_enforce_equal(&Wire::Constant(empty), &!live)?;
        self.set(registry::leaf(i), root);
        Ok(())
    }
    /// The signed root. A node has four children, so the root fixes every
    /// opened leaf at its position. An unopened node is one private word.
    fn close(self) -> Result<Wire> {
        let (mut level, mut opened) = (self.leaves, self.opened);
        while level.len() > 1 && !opened.is_empty() {
            let mut next = BTreeMap::new();
            for (i, four) in level.chunks_exact(4).enumerate() {
                if opened.range(4 * i..4 * i + 4).next().is_none() {
                    continue;
                }
                let mut children = vec![];
                for (j, &native) in four.iter().enumerate() {
                    children.push(match opened.remove(&(4 * i + j)) {
                        Some(node) => node,
                        None => private(&self.cs, native)?,
                    });
                }
                next.insert(i, compress(children.try_into().expect("four children"))?);
            }
            level = registry::above(&level);
            opened = next;
        }
        match opened.remove(&0) {
            Some(root) => Ok(root),
            None => private(&self.cs, registry::tree(level)),
        }
    }
}

/// Check the requested instant and earliest creation, and give the signed
/// time word.
///
/// Each code is read off its difference to a public code, which confines it
/// to an interval of 2^51 values. Two openings of one word would differ by
/// digits below 2^51 in absolute value, whose weighted sum is a nonzero
/// integer below the field size. The opening is therefore the signed one. All
/// signed codes and all requested ones lie below 2^50, so an honest
/// difference always fits.
fn times(cs: &Cs, codes: [Fr; 4], requested: &[Wire; 2], live: &Bit) -> Result<Wire> {
    let [at, earliest] = requested;
    let half = Fr::from(1u64 << (registry::TIME_BITS - 1));
    let codes = registry::interval(codes);
    // The difference `a - b`, and whether it is not negative.
    let compare = |value: Option<Fr>| -> Result<(Wire, Wire)> {
        let shifted = value.map(|v| (v + half).into_bigint());
        let mut sum = Wire::Constant(-half);
        let mut last = Bit::FALSE;
        for k in 0..registry::TIME_BITS {
            last = Bit::new_witness(cs.clone(), || {
                Ok(shifted.is_some_and(|v| v.get_bit(k as usize)))
            })?;
            sum += Wire::from(last.clone()) * Fr::from(1u64 << k);
        }
        Ok((sum, last.into()))
    };
    let value = |w: &Wire, code: Fr| w.value().ok().map(|w| w - code);
    let (past, started) = compare(value(at, codes[0]))?;
    let (left, open) = compare(value(at, codes[1]).map(|v| -v))?;
    let (newer, recent) = compare(value(earliest, codes[2]).map(|v| -v))?;
    // A code of zero requests nothing. Any other one scales a sum of
    // missing answers, which is at most two, so it must be zero.
    let live = Wire::from(live.clone());
    (&live * at).mul_equals(&(constant(2) - started - open), &constant(0))?;
    (&live * earliest).mul_equals(&(constant(1) - recent), &constant(0))?;
    let step = Fr::from(1u64 << registry::TIME_BITS);
    let word = ((earliest + newer) * step + at + left) * step;
    Ok(word + at - past)
}

/// Fixed-depth membership of the private message under the chosen issuer's
/// natively verified root. Each node has the previous one among its four
/// children. The position is not part of the claim, so nothing records it.
fn member(cs: &Cs, slot: &Slot, message: &Wire) -> Result<Wire> {
    let mut node = message.clone();
    for (level, siblings) in slot.registry_path.iter().enumerate() {
        let mut children = vec![];
        for i in 0..4 {
            children.push(Wire::new_witness(cs.clone(), || {
                let cur = node.value()?;
                Ok(registry::children(slot.registry_index, level, *siblings, cur)[i])
            })?);
        }
        let [a, b, c, d] = <[Wire; 4]>::try_from(children).expect("fixed node arity");
        let left = (&node - &a) * (&node - &b);
        left.mul_equals(&((&node - &c) * (&node - &d)), &constant(0))?;
        node = compress([a, b, c, d])?;
    }
    Ok(node)
}

/// The digest of the selected messages, as [`super::dataset`]. Live slots form
/// a prefix.
pub(crate) fn dataset(live: &[Bit], messages: &[Wire]) -> Result<Wire> {
    let used = |i: usize| match live.get(i) {
        Some(on) => &messages[i] * Wire::from(on.clone()),
        None => constant(0),
    };
    let first = used(0);
    let none = Wire::from(!&live[0]) * super::dataset(&[]);
    let single = &first + none;
    match live.get(1) {
        None => Ok(single),
        Some(more) => more.select(&compress([first, used(1), used(2), used(3)])?, &single),
    }
}

pub(crate) struct Opened {
    pub message: Wire,
    pub answer: Bit,
    pub prior: Prior,
}

/// Open the message of one slot, check its policy, and read its table.
/// [`registry::open`] rebuilds every signed word, so what an honest issuer
/// signs has the stated ranges.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open(
    cs: &Cs,
    relation: &Relation,
    public: &Inputs<Wire>,
    slot: &Slot,
    live: Bit,
    prior: &[Prior],
    [allow, issuer_only]: [&Bit; 2],
    shared: Option<&Wire>,
    db: &mut crate::plan::Database,
) -> Result<Opened> {
    let shape = &relation.statement.shape;
    let choice = Choice::new(cs, &public.issuers, slot, &live)?;
    let key = private(cs, slot.authorization[ISSUER[0]])?;
    choice.check(0, &key)?;
    let eligible = choice.word(cs, 2, slot)?;
    // Only two slots can present one graph twice.
    let class = if shape.slots > 1 {
        choice.word(cs, 3, slot)?
    } else {
        constant(0)
    };
    let bound = if shape.holder {
        let bound = Bit::new_witness(cs.clone(), || {
            Ok(slot.authorization[ISSUER[4]] == Fr::from(1))
        })?;
        let word = Wire::from(bound.clone());
        choice.check(4, &word)?;
        word.conditional_enforce_equal(&constant(0), &choice.off)?;
        bound
    } else {
        Bit::FALSE
    };
    let mut tree = Tree::new(cs, slot, shape.schema);
    let mut answer = Bit::FALSE;
    if let Some(plan) = &shape.program {
        db.open(
            cs,
            plan,
            slot,
            &live,
            eligible,
            &constant(0),
            Some(&mut tree),
        )?;
    } else if shape.subject {
        // Without a credential there is no date to compare.
        live.enforce_equal(&Bit::TRUE)?;
        let date = calendar(cs, slot.subject_date.max(10101))?;
        answer = at_most(&date, public.cutoff.as_ref().expect("subject layout"))?;
        tree.set(registry::SUBJECT, date);
    } else {
        let dates = &slot.dates[..capacity(shape.schema).expect("admitted")];
        let cutoff = public.cutoff.as_ref().expect("scan layout");
        let (column, hit) = scan_registry(cs, dates, cutoff)?;
        answer = eligible.is_eq(&constant(1))? & (issuer_only | hit);
        tree.set(registry::DATES, column);
    }
    let graph = private(cs, registry::graph_word(slot.graph))?;
    let holder = private(cs, slot.holder[0])?;
    if let Some(shared) = shared {
        holder.conditional_enforce_equal(shared, &live)?;
    }
    let status = if shape.signed {
        status::signed::check(
            cs,
            slot,
            &live,
            &choice.position(),
            &public.snapshots,
            shape,
        )?
    } else if shape.status {
        status::check(
            cs.clone(),
            &slot.entries,
            &slot.paths,
            &live,
            allow,
            &public.snapshots,
            None,
        )?
    } else {
        private(cs, slot.status_digest)?
    };
    let mut signed = registry::head(shape.schema).map(Wire::Constant).to_vec();
    signed.extend([
        key,
        times(cs, slot.times, &public.times, &live)?,
        tree.close()?,
        graph.clone(),
        holder.clone(),
        status,
    ]);
    let message = sponge(&signed)?;
    choice.check(1, &member(cs, slot, &message)?)?;
    let mut first = bound.clone();
    for prev in prior {
        let same = class.is_eq(&prev.class)? & graph.is_eq(&prev.graph[0])?;
        same.conditional_enforce_equal(&Bit::FALSE, &(&live & &prev.live))?;
        if shape.holder {
            first &= !(&prev.bound & holder.is_eq(&prev.holder[0])?);
        }
    }
    if shape.holder {
        // The holder value is (P2(HOLDER, s), 0). Knowledge of s is proved
        // for this statement, which carries the request digest.
        let secret = private(cs, slot.holder_secret)?;
        sponge(&[constant(registry::HOLDER), secret])?
            .conditional_enforce_equal(&holder, &first)?;
    }
    Ok(Opened {
        message,
        answer,
        prior: Prior {
            live,
            class,
            graph: [graph, constant(0)],
            bound,
            holder: [holder, constant(0)],
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts::holds_with;
    use ark_relations::gr1cs::ConstraintSystem;
    use sparq_merkle_suite::columns::{SCHEMA, TEXT_SCHEMA};

    // The code of 1970, and the last instant after it that is ever signed.
    const EPOCH: u128 = (1 << 63) + 1;
    const TOP: u128 = (1 << 48) - 2;

    // The definition that the classic suites compute from the four codes.
    fn valid([from, until, created, expires]: [u128; 4], [at, earliest]: [u128; 2]) -> bool {
        let start = if from == 0 { created } else { from };
        let now = at == 0
            || start != 0
                && start <= at
                && (until == 0 || at <= until)
                && (expires == 0 || at < expires);
        now && (earliest == 0 || created >= earliest)
    }

    #[test]
    fn time_words_are_signed_and_decide_validity() {
        let codes = [0, 5, 7, 8, TOP - 1, TOP].map(|t| if t == 0 { 0 } else { EPOCH + t });
        // An eleventh of all combinations, which covers every pair of codes.
        for n in (0..6usize.pow(6)).step_by(11) {
            let pick = |i: u32| codes[n / 6usize.pow(i) % 6];
            let signed = [pick(0), pick(1), pick(2), pick(3)];
            let asked = [pick(4), pick(5)];
            for live in [true, false] {
                let cs = ConstraintSystem::<Fr>::new_ref();
                let public = asked.map(|t| private(&cs, registry::instant(t.into())).unwrap());
                let bit = Bit::new_witness(cs.clone(), || Ok(live)).unwrap();
                let codes = signed.map(Fr::from);
                let word = times(&cs, codes, &public, &bit).unwrap();
                let own = registry::time_word(registry::interval(codes));
                assert_eq!(word.value().unwrap(), own);
                let expected = !live || valid(signed, asked);
                assert_eq!(cs.is_satisfied().unwrap(), expected, "{signed:?} {asked:?}");
            }
        }
    }

    // Two intervals have one word only if every request treats them alike.
    #[test]
    fn time_words_tell_intervals_apart() {
        let word = |codes: [u128; 4]| {
            let codes = codes.map(|t| Fr::from(if t == 0 { 0 } else { EPOCH + t }));
            registry::time_word(registry::interval(codes))
        };
        let words = [
            [0; 4],
            [1, 0, 0, 0],
            [0, 0, 1, 0],
            [0, 1, 0, 0],
            [TOP, 0, 0, 0],
            [0, TOP, 0, 0],
            [1, TOP, 1, 0],
            [1, TOP, TOP, 0],
        ]
        .map(word);
        for (i, a) in words.iter().enumerate() {
            assert!(!words[..i].contains(a), "{i}");
        }
        // An expiry excludes its own instant.
        assert_eq!(word([1, 6, 0, 0]), word([1, 0, 0, 7]));
        assert_eq!(word([1, 6, 0, 0]), word([1, 6, 0, 9]));
    }

    #[test]
    fn tree_openings_are_exact() {
        for schema in [SCHEMA, TEXT_SCHEMA] {
            let mut slot = Slot::blank();
            for (i, root) in slot.table.roots.iter_mut().enumerate() {
                *root = Fr::from(100 + i as u64);
            }
            slot.date_digest = Fr::from(3);
            slot.subject_date = 5;
            slot.salt[0] = Fr::from(9);
            let leaves = |slot: &Slot| Tree::new(&Cs::None, slot, schema).leaves;
            let root = registry::tree(leaves(&slot));
            for read in [vec![], vec![0], vec![2, 4], vec![1, 6, 10], vec![0, 5, 9]] {
                let cs = ConstraintSystem::<Fr>::new_ref();
                let mut tree = Tree::new(&cs, &slot, schema);
                for &i in &read {
                    let leaf = tree.root(i).unwrap();
                    assert_eq!(leaf.value().unwrap(), slot.table.roots[i]);
                    // A second read names the same wire.
                    let before = cs.num_witness_variables();
                    let _ = tree.root(i).unwrap();
                    assert_eq!(cs.num_witness_variables(), before);
                }
                assert_eq!(tree.close().unwrap().value().unwrap(), root);
                assert!(cs.is_satisfied().unwrap());
                // Another digest at a read position gives another root.
                for &i in &read {
                    let mut tree = Tree::new(&cs, &slot, schema);
                    for &j in &read {
                        let _ = tree.root(j).unwrap();
                    }
                    tree.set(registry::leaf(i), constant(77));
                    assert_ne!(tree.close().unwrap().value().unwrap(), root);
                }
            }
            // Every signed word has a leaf of its own.
            for change in [
                |s: &mut Slot| s.salt[1] += Fr::from(1),
                |s: &mut Slot| s.header[0] += Fr::from(1),
                |s: &mut Slot| s.count += 1,
                |s: &mut Slot| s.date_digest += Fr::from(1),
                |s: &mut Slot| s.subject_date += 1,
                |s: &mut Slot| s.table.roots.swap(3, 4),
            ] {
                let mut other = slot.clone();
                change(&mut other);
                assert_ne!(registry::tree(leaves(&other)), root);
            }
        }
    }

    #[test]
    fn list_and_dataset_digests_are_the_native_ones() {
        let cs = ConstraintSystem::<Fr>::new_ref();
        let words: Vec<_> = (1..=11u64).map(Fr::from).collect();
        let wires = |n: usize| -> Vec<_> {
            words[..n]
                .iter()
                .map(|w| private(&cs, *w).unwrap())
                .collect()
        };
        for n in 1..=words.len() {
            let digest = chain(&wires(n)).unwrap().value().unwrap();
            assert_eq!(digest, registry::chain(&words[..n]));
            let mut other = words[..n].to_vec();
            other[n - 1] += Fr::from(1);
            assert_ne!(digest, registry::chain(&other));
        }
        let mut digests = vec![];
        for slots in 1..=4 {
            for n in 0..=slots {
                let live: Vec<_> = (0..slots)
                    .map(|i| Bit::new_witness(cs.clone(), || Ok(i < n)).unwrap())
                    .collect();
                let digest = dataset(&live, &wires(slots)).unwrap().value().unwrap();
                // The digest does not depend on the unused slots.
                assert_eq!(digest, crate::pq::dataset(&words[..n]), "{slots} {n}");
                if slots == 4 {
                    assert!(!digests.contains(&digest));
                    digests.push(digest);
                }
            }
        }
        // The absence of a credential is not a list of unused slots.
        assert_ne!(crate::pq::dataset(&[]), registry::node([Fr::from(0); 4]));
        assert!(cs.is_satisfied().unwrap());
    }

    #[test]
    fn a_member_is_one_of_four_children_at_each_level() {
        let last = u32::MAX >> (32 - 2 * registry::DEPTH);
        for index in [0, 1, 2, 3, 0b00_01_10_11, 0b11_10_01_00, last] {
            let mut slot = Slot::blank();
            slot.registry_index = index;
            slot.registry_path = std::array::from_fn(|level| {
                std::array::from_fn(|i| Fr::from((100 + 10 * level + i) as u64))
            });
            let cs = ConstraintSystem::<Fr>::new_ref();
            let message = Wire::new_witness(cs.clone(), || Ok(Fr::from(7))).unwrap();
            let root = member(&cs, &slot, &message).unwrap();
            let path = registry::Membership {
                index,
                siblings: slot.registry_path,
            };
            assert_eq!(root.value().unwrap(), path.root(Fr::from(7)));
            assert!(cs.is_satisfied().unwrap(), "{index}");
            // Every child stays as it was, so only the membership at the lowest level can fail.
            let holds = |message: u64| holds_with(cs.clone(), &[Fr::from(message)]);
            assert!(holds(7) && !holds(8), "{index}");
        }
    }

    #[test]
    fn a_choice_is_one_listed_issuer() {
        let rows: Vec<_> = (0..4 * ISSUER_WORDS as u64).map(constant).collect();
        let valid = |index: usize, selected: bool, live: bool, row: usize| {
            let cs = ConstraintSystem::<Fr>::new_ref();
            let mut slot = Slot::blank();
            slot.selected = selected;
            slot.index = index;
            if live {
                for (j, at) in ISSUER.into_iter().enumerate() {
                    slot.authorization[at] = rows[row * ISSUER_WORDS + j].value().unwrap();
                }
            }
            let bit = Bit::new_witness(cs.clone(), || Ok(live)).unwrap();
            let choice = Choice::new(&cs, &rows, &slot, &bit).unwrap();
            for j in 0..ISSUER_WORDS {
                let _ = choice.word(&cs, j, &slot).unwrap();
            }
            cs.is_satisfied().unwrap()
        };
        assert!(valid(2, true, true, 2));
        assert!(valid(2, false, false, 0));
        // The words of another issuer, no issuer, and one for a dead slot.
        assert!(!valid(2, true, true, 1));
        assert!(!valid(9, true, true, 2));
        assert!(!valid(2, true, false, 0));
    }
}
