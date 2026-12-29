//! Open the signed column entry with the same private issuer choice as the
//! credential. List layout changes only the public inputs.
use super::*;

const ROW: usize = 5; // owner and range, then the column sponge state
const LIGHT_WORDS: usize = ROW * LIGHT_LISTS + ROOTS;
const ROOT_BITS: usize = ROOTS.ilog2() as usize + 1;

// The first word of a row is issuer + RADIX * first + RADIX^2 * last. Issuer
// positions and the subtree ordinals of the list both count from one. The
// roots themselves are whatever the issuer signed, so only this range decides
// which of them a list may use.
const RADIX: u64 = 256;
// A subtree number has LEVELS - DEPTH trits. In the relation first ranges over
// ordinal - number and last over ordinal plus ROOT_BITS bits. Both spans are
// below the radix, so equal words have equal parts.
const _: () = assert!(
    ROOTS + ARITY.pow((LEVELS - DEPTH) as u32) < RADIX as usize
        && ROOTS + (1 << ROOT_BITS) < RADIX as usize
);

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
        let (rows, roots) = words.split_at_mut(ROW * LIGHT_LISTS);
        let mut offset = 0;
        for (out, list) in rows.chunks_exact_mut(ROW).zip(&self.lists) {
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
            let end = offset + cert.roots.len();
            let [issuer, first, last] = [list.issuer + 1, offset + 1, end].map(|n| n as u64);
            out[0] = Fr::from(issuer + RADIX * first + RADIX * RADIX * last);
            out[1..].copy_from_slice(&state);
            roots[offset..end].copy_from_slice(&cert.roots);
            offset = end;
        }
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
    let (rows, roots) = inputs.split_at(ROW * LIGHT_LISTS);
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

    let mut row: [Wire; ROW] = std::array::from_fn(|_| constant(0));
    let mut count = constant(0);
    for (i, words) in rows.chunks_exact(ROW).enumerate() {
        let bit = Wire::from(Bit::new_witness(cs.clone(), || {
            Ok(slot.selected && slot.status_list == i)
        })?);
        count += &bit;
        for (v, w) in row.iter_mut().zip(words) {
            *v += &bit * w;
        }
    }
    count.enforce_equal(&enabled)?;
    let [owner, a, b, c, d] = row;

    // Use the same digits in the signed index and the subtree opening.
    let index = slot.entries[0].map_or(0, |e| e.index);
    let (position, digits) = digits(cs, index, LEVELS)?;
    let (path, high) = digits.split_at(DIGITS + DEPTH);
    let j = high.iter().rev().fold(constant(0), |n, digit| {
        n * Fr::from(ARITY as u64) + digit.value()
    });
    let node = super::super::open(cs, path, &slot.paths[0], live)?;
    node.conditional_enforce_equal(&chosen, live)?;

    // The chosen root is number j of the chosen list, which has at least that
    // many, and the list belongs to the credential's issuer. All parts are
    // zero for padding.
    let mut rest = constant(0);
    for i in 0..ROOT_BITS {
        let bit = Bit::new_witness(cs.clone(), || Ok(slot.status_rest >> i & 1 == 1))?;
        rest += Wire::from(bit) * Fr::from(1u64 << i);
    }
    let first = &ordinal - j;
    let last = ordinal + rest;
    (issuer + (first + last * Fr::from(RADIX)) * Fr::from(RADIX)).enforce_equal(&owner)?;

    // The last occupied subtree is filled with set bits after the end.
    // Finish the index block and all the column digest's zero padding.
    let mut state = [a, b, c + position, d];
    for _ in 1..(2 + 4 * MAX_ENTRIES) / ARITY {
        absorb(&mut state, &[]);
    }
    Ok(state[0].clone())
}
