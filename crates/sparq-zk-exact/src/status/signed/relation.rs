//! Open the signed column entry with the same private issuer choice as the
//! credential. List layout changes only the public inputs.
use super::*;

const ROW: usize = 5; // issuer position plus the column sponge state
const LIGHT_WORDS: usize = 1 + ROW * LIGHT_LISTS + ROOTS;

const SPAN: usize = ARITY.pow((LEVELS - DEPTH) as u32);

// A one-hot list position and the high trits bound the tag to SPAN * LIGHT_LISTS
// possibilities. A different opening needs a sponge preimage for one of at
// most ROOTS * SPAN * LIGHT_LISTS targets fixed by the public words.
const K: u64 = u64::from_be_bytes(*b"EXACTSW1");

pub(crate) fn blank(shape: &crate::admission::Shape) -> Vec<Fr> {
    let n = if !shape.signed {
        0
    } else if shape.status {
        2 * LISTS
    } else {
        LIGHT_WORDS
    };
    vec![Fr::zero(); n]
}

impl SignedStatus {
    pub(crate) fn inputs(&self) -> Vec<Fr> {
        if self.requires_full_paths() {
            let mut words = vec![Fr::zero(); LISTS * 2];
            for (out, list) in words.chunks_exact_mut(2).zip(&self.lists) {
                out[0] = Fr::from((list.issuer + 1) as u64);
                out[1] = list.snapshot.digest;
            }
            return words;
        }
        let mut words = vec![Fr::zero(); LIGHT_WORDS];
        let (rows, roots) = words[1..].split_at_mut(ROW * LIGHT_LISTS);
        let mut offset = 0;
        for (i, (out, list)) in rows.chunks_exact_mut(ROW).zip(&self.lists).enumerate() {
            let cert = &list.snapshot;
            let [a, b] = url_id(&cert.url).expect("checked list URL");
            // columns::entries_digest starts with [domain, count, url_hi].
            // Add the known part of its next block before private selection.
            let length = 2 + 4 * MAX_ENTRIES;
            let mut state = permutation(&[
                STATUS_DOMAIN.into(),
                1u64.into(),
                a,
                Fr::from((length as u128) << 64),
            ]);
            state[0] += b;
            state[1] += Fr::from(Purpose::Revocation as u8);
            out[0] = Fr::from((list.issuer + 1) as u64);
            out[1..].copy_from_slice(&state);
            for (j, root) in cert.roots.iter().enumerate() {
                let tag = (i + 1) * SPAN + j;
                roots[offset] = *root + Fr::from(K) * Fr::from(tag as u64);
                offset += 1;
            }
        }
        words[0] = Fr::from(offset as u64);
        words
    }
}

pub(crate) fn check(
    cs: &Cs,
    slot: &crate::relation::Slot,
    live: &Bit,
    issuer: &Wire,
    inputs: &[Wire],
    shape: &crate::admission::Shape,
) -> Synthesis<Wire> {
    if shape.status {
        return super::super::check(
            cs.clone(),
            &slot.entries,
            &slot.paths,
            live,
            &Bit::FALSE,
            inputs,
            Some(issuer),
        );
    }
    let (rows, roots) = inputs[1..].split_at(ROW * LIGHT_LISTS);
    let enabled = Wire::from(live.clone());
    let mut chosen = constant(0);
    let mut count = constant(0);
    let mut ordinal = constant(0);
    for (i, word) in roots.iter().enumerate() {
        let bit = Wire::from(Bit::new_witness(cs.clone(), || {
            Ok(slot.selected && slot.status_root == i)
        })?);
        chosen += &bit * word;
        count += &bit;
        ordinal += bit * Fr::from((i + 1) as u64);
    }
    count.enforce_equal(&enabled)?;
    // The one-based ordinal (zero for padding) cannot exceed the verifier's
    // live count. Range-check the difference even if a padded word is copied.
    let _ = (&inputs[0] - ordinal).to_bits_le_with_top_bits_zero(ROOTS.ilog2() as usize + 1)?;

    let mut row: [Wire; ROW] = std::array::from_fn(|_| constant(0));
    let mut count = constant(0);
    let mut list = constant(0);
    for (i, words) in rows.chunks_exact(ROW).enumerate() {
        let bit = Wire::from(Bit::new_witness(cs.clone(), || {
            Ok(slot.selected && slot.status_list == i)
        })?);
        count += &bit;
        list += &bit * Fr::from((i + 1) as u64);
        for (v, w) in row.iter_mut().zip(words) {
            *v += &bit * w;
        }
    }
    count.enforce_equal(&enabled)?;
    let [owner, a, b, c, d] = row;
    owner.enforce_equal(issuer)?;

    // Use the same digits in the signed index and the tagged subtree opening.
    let index = slot.entries[0].map_or(0, |e| e.index);
    let (position, digits) = digits(cs, index, LEVELS)?;
    let (path, high) = digits.split_at(DIGITS + DEPTH);
    let j = high.iter().rev().fold(constant(0), |n, digit| {
        n * Fr::from(ARITY as u64) + digit.value()
    });
    let node = super::super::open(cs, path, &slot.paths[0], live)?;
    let tag = list * Fr::from(SPAN as u64) + j;
    (node + tag * Fr::from(K)).conditional_enforce_equal(&chosen, live)?;

    // The last occupied subtree is filled with set bits after the end.
    // Finish the index block and all the column digest's zero padding.
    let mut state = [a, b, c + position, d];
    for _ in 1..(2 + 4 * MAX_ENTRIES) / ARITY {
        absorb(&mut state, &[]);
    }
    Ok(state[0].clone())
}
