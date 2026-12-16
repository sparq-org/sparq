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
    roots: &[Wire],
    rows: &[Triple],
) -> Result<Vec<Wire>> {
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
        let input = &words[start..];
        images.push(if matches!(op, Transform::Unary(_)) {
            input[0].clone()
        } else {
            apply(op, input)?
        });
    }
    if !cs.is_none() {
        sponge(&words).conditional_enforce_equal(&roots[PAGES.len() + index], live)?;
    }
    Ok(images)
}

fn packed(bytes: &[Wire]) -> Wire {
    bytes.iter().fold(constant(0), |w, b| w * Fr::from(256) + b)
}

// Each compared piece fits injectively below the field modulus. Use the
// complete pattern, even when it spans several field words.
fn matches_at(bytes: &[Wire], pat: &[u8]) -> Result<Bit> {
    let mut hit = Bit::TRUE;
    for (input, pattern) in bytes.chunks(CHUNK).zip(pat.chunks(CHUNK)) {
        hit &= packed(input).is_eq(&Wire::Constant(Fr::from_be_bytes_mod_order(pattern)))?;
    }
    Ok(hit)
}

fn either_case(byte: &Wire, lower: u8) -> Result<Bit> {
    let equal = byte.is_eq(&constant(lower.into()))?;
    Ok(if lower.is_ascii_lowercase() {
        equal | byte.is_eq(&constant(lower.to_ascii_uppercase().into()))?
    } else {
        equal
    })
}

fn apply(op: &Transform, input: &[Wire]) -> Result<Wire> {
    use Transform::*;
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
        Unary(_) => unreachable!(),
        Starts(s) => return Ok(matches_at(&bytes[..s.len()], s.as_bytes())?.into()),
        Ends(s) => return Ok(matches_at(&bytes[MAX - s.len()..], s.as_bytes())?.into()),
        Language(s) => {
            if s == "*" {
                return Ok(bytes[0].is_neq(&pad)?.into());
            }
            let mut hit = Bit::TRUE;
            for (b, c) in bytes.iter().zip(s.bytes()) {
                hit &= either_case(b, c)?;
            }
            if let Some(end) = bytes.get(s.len()) {
                hit &= end.is_eq(&pad)? | end.is_eq(&constant(b'-'.into()))?;
            }
            return Ok(hit.into());
        }
        FoldAscii(lower) => {
            let mut hit = Bit::FALSE;
            for b in &bytes {
                hit |= either_case(b, *lower)?;
            }
            return Ok(hit.into());
        }
        Contains(s) | Before(s) | After(s) => {
            let mut seen = Bit::FALSE;
            let mut matches = Vec::new();
            // Empty patterns hit before the first scalar.
            for i in 0..=MAX - s.len() {
                seen |= matches_at(&bytes[i..i + s.len()], s.as_bytes())?;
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
        Prefix(n) => {
            let mut position = constant(0);
            let mut finished = Bit::FALSE;
            for (byte, lead) in bytes.iter_mut().zip(leaders) {
                position += Wire::from(lead);
                finished |= position.is_eq(&constant(*n as u64 + 1))?;
                *byte = finished.select(&pad, byte)?;
            }
        }
        Replace(from, to) => {
            for byte in &mut bytes {
                *byte = byte
                    .is_eq(&constant((*from).into()))?
                    .select(&constant((*to).into()), byte)?;
            }
        }
    }
    let mut result = vec![constant(RESULT)];
    result.extend(bytes.chunks(CHUNK).map(packed));
    Ok(sponge(&result))
}
