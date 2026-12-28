//! Open the signed column entry with the same private issuer choice as the
//! credential. Only the public list partition determines the wiring.
use super::*;

const ROW: usize = 5; // issuer position plus the column sponge state
const LIGHT_WORDS: usize = 1 + ROW * LIGHT_LISTS + ROOTS;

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
            out[0] = Fr::from((list.issuer + 1) as u64);
            out[1..].copy_from_slice(&state);
            let end = offset + cert.roots.len();
            roots[offset..end].copy_from_slice(&cert.roots);
            offset = end;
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
    let mut chosen = constant(0);
    let mut choice = Vec::with_capacity(ROOTS);
    for (i, root) in roots.iter().enumerate() {
        let bit = Wire::from(Bit::new_witness(cs.clone(), || {
            Ok(slot.selected && slot.status_root == i)
        })?);
        chosen += &bit * root;
        choice.push(bit);
    }

    // One choice selects the subtree, its list and its within-list position.
    // The sums partition the same Boolean wires, including on dummy slots.
    let mut row: [Wire; ROW] = std::array::from_fn(|_| constant(0));
    let mut total = constant(0);
    let mut position = constant(0);
    let mut start = 0;
    for (&count, words) in shape.root_counts.iter().zip(rows.chunks_exact(ROW)) {
        let end = start + count as usize;
        let mut weight = constant(0);
        for (j, bit) in choice[start..end].iter().enumerate() {
            weight += bit;
            position += bit * Fr::from((j * BLOCK) as u64);
        }
        total += &weight;
        for (v, w) in row.iter_mut().zip(words) {
            *v += &weight * w;
        }
        start = end;
    }
    inputs[0].enforce_equal(&constant(start as u64))?;
    choice[start..]
        .iter()
        .fold(constant(0), |a, b| a + b)
        .enforce_equal(&constant(0))?;
    total.enforce_equal(&Wire::from(live.clone()))?;
    let [owner, a, b, c, d] = row;
    owner.enforce_equal(issuer)?;
    let index = slot.entries[0].map_or(0, |e| e.index);
    let (low, digits) = digits(cs, index, DEPTH)?;
    let node = super::super::open(cs, &digits, &slot.paths[0], live)?;
    node.conditional_enforce_equal(&chosen, live)?;

    // The last occupied subtree is filled with set bits after the end.
    // Finish the index block and all the column digest's zero padding.
    let mut state = [a, b, c + position + low, d];
    for _ in 1..(2 + 4 * MAX_ENTRIES) / ARITY {
        absorb(&mut state, &[]);
    }
    Ok(state[0].clone())
}
