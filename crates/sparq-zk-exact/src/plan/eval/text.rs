//! Open one complete signed name view. A raw UTF-8 column has fixed-size
//! words and FF padding at one end. Byte equality cannot match across that
//! boundary, including when a literal pattern contains a NUL.
use super::*;
use crate::plan::text::{Transform, RESULT};
use ark_ff::PrimeField;
use sparq_merkle_suite::columns::{text::*, WIDE_TEXT_BYTES as MAX};

pub(super) fn open(
    cs: &Cs,
    op: &Transform,
    columns: &Columns,
    live: &Bit,
    root: &Wire,
    registry: bool,
    rows: &[Triple],
) -> Result<Vec<Vec<Wire>>> {
    let view = op.view();
    let index = view as usize;
    let count = rows
        .iter()
        .fold(constant(0), |n, row| n + Wire::from(row.live.clone()));
    let mut words = vec![constant(DOMAIN), constant(index as u64), count];
    let mut images = Vec::with_capacity(ROWS);
    for (i, row) in rows.iter().enumerate() {
        let start = words.len();
        for j in 0..view.width() {
            let raw = columns.data[index]
                .get(i * view.width() + j)
                .copied()
                .unwrap_or_default();
            let w = alloc(cs, raw)?;
            w.conditional_enforce_equal(&constant(0), &!&row.live)?;
            words.push(w);
        }
        images.push(words[start..].to_vec());
    }
    if !cs.is_none() {
        let digest = if registry {
            chain(&words[3..])?
        } else {
            sponge(&words)?
        };
        digest.conditional_enforce_equal(root, live)?;
    }
    Ok(images)
}

fn packed(bytes: &[Wire]) -> Wire {
    bytes.iter().fold(constant(0), |w, b| w * Fr::from(256) + b)
}

// Each compared piece fits injectively below the field modulus. Use the
// complete pattern, even when it spans several field words.
fn matches_at(bytes: &[Wire], pat: &[Wire]) -> Result<Bit> {
    let mut hit = Bit::TRUE;
    for (input, pattern) in bytes.chunks(CHUNK).zip(pat) {
        hit &= packed(input).is_eq(pattern)?;
    }
    Ok(hit)
}

fn unpack(input: &[Wire], length: usize) -> Result<Vec<Wire>> {
    let mut out = Vec::with_capacity(length);
    for w in input {
        let n = CHUNK.min(length - out.len());
        for b in w.bounded_bits(n * 8)?.chunks_exact(8).rev() {
            out.push(Bit::le_bits_to_fp(b)?);
        }
    }
    Ok(out)
}

// Full chunks are already injective. For the single boundary chunk
// constrain its entire decomposition before discarding the unused bytes.
fn anchored(input: &[Wire], params: &[Wire], len: usize, tail: bool) -> Result<Bit> {
    if len == 0 {
        return Ok(Bit::TRUE);
    }
    let start = if tail { MAX - len } else { 0 };
    let end = start + len;
    let mut hit = Bit::TRUE;
    for (n, pattern) in params.iter().enumerate() {
        let i = start / CHUNK + n;
        let first = i * CHUNK;
        let stop = (first + CHUNK).min(MAX);
        let mut source = input[i].clone();
        let mut expected = pattern.clone();
        if first < start {
            let bits = source.bounded_bits((stop - first) * 8)?;
            let width = (stop - start) * 8;
            source = Bit::le_bits_to_fp(&bits[..width])?;
            // Suffix parameter words are left-padded with FF.
            let pad = Fr::from_be_bytes_mod_order(&vec![255; stop - first])
                - Fr::from_be_bytes_mod_order(&vec![255; stop - start]);
            expected -= pad;
        } else if stop > end {
            let bits = source.bounded_bits((stop - first) * 8)?;
            source = Bit::le_bits_to_fp(&bits[(stop - end) * 8..])?;
        }
        hit &= source.is_eq(&expected)?;
    }
    Ok(hit)
}

pub(super) fn images(op: &Transform, inputs: &[Vec<Wire>], words: &[Wire]) -> Result<Vec<Wire>> {
    let mut bytes = Vec::new();
    let params = if let Transform::Language(s) = op {
        if s != "*" {
            for part in [&words[..words.len() / 2], &words[words.len() / 2..]] {
                bytes.extend(unpack(part, s.len())?);
            }
        }
        bytes.as_slice()
    } else {
        words
    };
    inputs
        .iter()
        .map(|input| apply(op, input, params))
        .collect()
}

fn apply(op: &Transform, input: &[Wire], params: &[Wire]) -> Result<Wire> {
    use Transform::*;
    match op {
        Unary(_) => return Ok(input[0].clone()),
        Starts(s) => return Ok(anchored(input, params, s.len(), false)?.into()),
        Ends(s) => return Ok(anchored(input, params, s.len(), true)?.into()),
        _ => (),
    }
    let mut bytes = Vec::with_capacity(MAX);
    let mut leaders = Vec::new();
    for word in input {
        let len = CHUNK.min(MAX - bytes.len());
        let bits = word.bounded_bits(len * 8)?;
        for b in bits.chunks_exact(8).rev() {
            bytes.push(Bit::le_bits_to_fp(b)?);
            if matches!(op, Prefix(_)) {
                // A UTF-8 continuation byte begins with 10. Padding is FF
                // and remains FF whether or not the prefix includes it.
                leaders.push(!&b[7] | &b[6]);
            }
        }
    }
    let pad = constant(255);
    match op {
        Unary(_) | Starts(_) | Ends(_) => unreachable!(),
        Language(s) => {
            if s == "*" {
                return Ok(bytes[0].is_neq(&pad)?.into());
            }
            let mut hit = Bit::TRUE;
            for (i, b) in bytes.iter().take(s.len()).enumerate() {
                hit &= b.is_eq(&params[i])? | b.is_eq(&params[i + s.len()])?;
            }
            if let Some(end) = bytes.get(s.len()) {
                hit &= end.is_eq(&pad)? | end.is_eq(&constant(b'-'.into()))?;
            }
            return Ok(hit.into());
        }
        FoldAscii(_) => {
            let mut hit = Bit::FALSE;
            for b in &bytes {
                hit |= b.is_eq(&params[0])? | b.is_eq(&params[1])?;
            }
            return Ok(hit.into());
        }
        Contains(s) | Before(s) | After(s) => {
            let mut seen = Bit::FALSE;
            let mut matches = Vec::new();
            // Empty patterns hit before the first scalar.
            for i in 0..=MAX - s.len() {
                seen |= matches_at(&bytes[i..i + s.len()], params)?;
                matches.push(seen.clone());
            }
            if matches!(op, Contains(_)) {
                return Ok(seen.into());
            }
            for (i, byte) in bytes.iter_mut().enumerate() {
                let keep = if matches!(op, Before(_)) {
                    &seen & !matches.get(i).unwrap_or(&seen)
                } else {
                    // This column is right aligned. The surviving suffix
                    // stays right aligned even when a match starts late.
                    i.checked_sub(s.len())
                        .map_or(Bit::FALSE, |j| matches[j].clone())
                };
                *byte = keep.select(byte, &pad)?;
            }
        }
        Prefix(_) => {
            let mut position = constant(0);
            let mut finished = Bit::FALSE;
            for (byte, lead) in bytes.iter_mut().zip(leaders) {
                position += Wire::from(lead);
                finished |= position.is_eq(&params[0])?;
                *byte = finished.select(&pad, byte)?;
            }
        }
        Replace(..) => {
            for byte in &mut bytes {
                *byte = byte.is_eq(&params[0])?.select(&params[1], byte)?;
            }
        }
    }
    let mut result = vec![constant(RESULT)];
    result.extend(bytes.chunks(CHUNK).map(packed));
    sponge(&result)
}
