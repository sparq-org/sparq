//! Table pages of the registry suite.
//!
//! The words of a live slot hash to a leaf of the tree in the signed credential
//! message, so they are the words the issuer signed. A dead slot opens the page
//! of an empty table instead, which leaves the prover no choice of rows.
//!
//! An honest issuer signs only what [`registry::open`] rebuilds from the
//! document. The circuit does not check that. It fixes the predicate of a named
//! page and a single reading of the flags of each row. With several credentials
//! it also asks for a kind in the object of a used row, see [`sorts`]. It does
//! not check that
//!
//! - used rows come first and unused rows are zero,
//! - a page holds only the kinds of terms that its predicate admits,
//! - the identity, the kind and the value of a cell belong to one term, and the
//!   value is in range,
//! - the sort keys beside a row belong to it.
//!
//! Whatever such words say, they say it about the rows of their own issuer.
//! [`Database::scope`] keeps them apart from the terms of the other issuers, and
//! a released term must match its cell in word, kind and value. The sort keys
//! are the exception. With several credentials, ORDER BY over subjects in the
//! numeric profile relies on each listed issuer signing sort keys that match
//! its subjects. The import of a credential checks this for an honest holder.
//! The keys of quantities break ties between equal values and choose between
//! the decimal and the double form of a square, in rows of their own issuer.
//!
//! A computed term, such as `STR(?n)` or a sum, follows the value of its cell
//! alone. If an issuer signs a value beside the identity of another term, joins
//! and `NOT EXISTS` go by the identity and the computed term by the value.
//!
//! With a single credential there are no others, and the answer rests on the
//! word of that issuer alone. This includes a blank node in a column that
//! admits none. A release shows its signed word as it would show a literal.
//!
//! [`registry::open`]: sparq_merkle_suite::columns::registry::open
use super::*;
use ark_ff::{BigInteger, Field, PrimeField};
use sparq_merkle_suite::columns::registry;

/// One row and its signed words. `words[2]` packs both term families in bits,
/// which have a single opening since the packing is linear and below the field.
fn row(cs: &Cs, page: usize, raw: &[Fr; 6]) -> Result<(Vec<Wire>, Bit, [Cell; 3])> {
    let signed = registry::row(page, raw);
    let s = alloc(cs, signed[0])?;
    let o = alloc(cs, signed[1])?;
    let v = alloc(cs, signed[3])?;
    let bits = signed[2].into_bigint();
    let mut flags = vec![];
    for i in 0..7 {
        let bit = bits.get_bit(i);
        flags.push(if cs.is_none() {
            Bit::constant(bit)
        } else {
            Bit::new_witness(cs.clone(), || Ok(bit))?
        });
    }
    let on = flags[0].clone();
    let blank = flags[1].clone();
    let family = Bit::le_bits_to_fp(&flags[2..6])?;
    let tagged = Wire::from(flags[6].clone());
    let live = Wire::from(on.clone());
    let subject = &live + Wire::from(blank.clone());
    let kinds =
        &subject + Wire::from(blank.clone()) + (&family + &tagged * Fr::from(16)) * Fr::from(4);
    let mut words = vec![s.clone(), o.clone(), kinds, v.clone()];
    let p = match schema::named(page) {
        Some(name) => live * iri(name).id.value()?,
        None => {
            let p = alloc(cs, signed[4])?;
            words.push(p.clone());
            p
        }
    };
    // The identity of a short language-tagged string is linear in its value
    // and in the family of its tag. Its row has no other family.
    let tag = (&o - Fr::from(TEXT_BASE) - &v) * Fr::from(1u128 << 125).inverse().expect("power");
    let kind = &tagged * &tag + &family;
    let cells = [
        Cell {
            id: s,
            kind: subject,
            value: constant(0),
            sure: true,
        },
        Cell::iri(p),
        Cell {
            id: o,
            kind,
            value: v,
            sure: true,
        },
    ];
    Ok((words, on, cells))
}

/// Whether a row is used, and its cells.
type Opened = (Bit, [Cell; 3]);

/// The signed words of each row of one page, and its table entries.
pub(super) fn rows(
    cs: &Cs,
    page: usize,
    capacity: usize,
    raw: &[[Fr; 6]],
) -> Result<(Vec<Vec<Wire>>, Vec<Opened>)> {
    let mut words = vec![];
    let mut rows = vec![];
    for i in 0..capacity {
        let raw = raw.get(i).copied().unwrap_or_default();
        let (signed, on, cells) = row(cs, page, &raw)?;
        words.push(signed);
        rows.push((on, cells));
    }
    Ok((words, rows))
}

/// The sorts of the subject and object of a row, for several credentials. A
/// used object must have a kind. Otherwise it could be all zero and pass for
/// an unbound cell. An honest kind is never zero. The two bits of the subject
/// are independent in an unused row. With the blank bit alone, the subject has
/// the kind of an IRI and the scope of a blank node, and so equals no other.
pub(super) fn sorts(on: &Bit, [s, _, o]: &[Cell; 3]) -> Result<[schema::Sort; 2]> {
    let used = Wire::from(on.clone());
    let blank = &s.kind - &used;
    let iri = &used - &blank;
    let subject = schema::Sort::Resource { iri, blank };
    schema::nonzero_when(on, &o.kind)?;
    // Several credentials tell an IRI by its kind alone.
    let (iri, blank) = (constant(0), o.is(BLANK)?.into());
    Ok([subject, schema::Sort::Mixed { iri, blank }])
}

/// The words of a whole page, as [`registry::page`] without its keys. The
/// flags of up to [`registry::KINDS`] rows share one word. They are bits, so
/// this sum below the field size has one opening.
pub(super) fn page(rows: Vec<Vec<Wire>>) -> Vec<Wire> {
    let mut words = vec![constant(0); rows.len().div_ceil(registry::KINDS)];
    for (i, mut row) in rows.into_iter().enumerate() {
        let place = Fr::from(128).pow([(i % registry::KINDS) as u64]);
        words[i / registry::KINDS] += row.remove(2) * place;
        words.extend(row);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;
    use sparq_merkle_suite::columns::table::PAGES;
    use std::str::FromStr;

    const X: &str = "http://www.w3.org/2001/XMLSchema#";

    fn raw(subject: &str, object: &str) -> [Fr; 6] {
        let term = |text: &str| oxrdf::Term::from_str(text).unwrap();
        let [s, k, _] = encode(&term(subject)).unwrap();
        let [p, ..] = encode(&term("<urn:p>")).unwrap();
        let [o, t, v] = encode(&term(object)).unwrap();
        [s, k, p, o, t, v]
    }

    fn sample() -> Vec<[Fr; 6]> {
        let long = "x".repeat(40);
        [
            "<urn:o>".into(),
            "_:b".into(),
            format!("<urn:{long}>"),
            "\"\"".into(),
            "\"text\"".into(),
            format!("\"{long}\""),
            "\"text\"@en".into(),
            "\"text\"@de-CH".into(),
            "\"\"@fr".into(),
            format!("\"{long}\"@en"),
            format!("\"7\"^^<{X}integer>"),
            format!("\"-7.5\"^^<{X}decimal>"),
            format!("\"7.0\"^^<{X}decimal>"),
            format!("\"true\"^^<{X}boolean>"),
            format!("\"2009-05-23\"^^<{X}date>"),
            format!("\"2009-05-23T01:02:03Z\"^^<{X}dateTime>"),
            format!("\"2009-05-23T01:02:03\"^^<{X}dateTime>"),
            format!("\"PT1H\"^^<{X}dayTimeDuration>"),
            "\"y\"^^<urn:type>".into(),
        ]
        .iter()
        .flat_map(|o| [raw("<urn:s>", o), raw("_:a", o)])
        .collect()
    }

    #[test]
    fn a_used_object_has_a_kind() {
        let accepts = |object: [Fr; 3]| {
            let mut raw = sample()[0];
            raw[3..].copy_from_slice(&object);
            let cs = ConstraintSystem::new_ref();
            let (_, opened) = super::rows(&cs, 0, 2, &[raw]).unwrap();
            for (on, cells) in &opened {
                super::sorts(on, cells).unwrap();
            }
            cs.is_satisfied().unwrap()
        };
        let [zero, word] = [0, 9].map(Fr::from);
        assert!(accepts([zero, Fr::from(STRING), zero]));
        assert!(!accepts([zero; 3]) && !accepts([word, zero, word]));
    }

    // The packed words lose nothing that a query can observe.
    #[test]
    fn packed_rows_give_back_every_term() {
        let rows = sample();
        let cs = ConstraintSystem::new_ref();
        let (_, opened) = super::rows(&cs, 0, rows.len() + 1, &rows).unwrap();
        let blanks = |on: &Bit, cells: &[Cell; 3]| {
            super::sorts(on, cells).unwrap().map(|sort| match sort {
                schema::Sort::Resource { blank, .. } | schema::Sort::Mixed { blank, .. } => {
                    blank.value().unwrap()
                }
                _ => unreachable!(),
            })
        };
        for (raw, (on, cells)) in rows.iter().zip(&opened) {
            assert!(on.value().unwrap());
            let term = |c: &Cell| [&c.id, &c.kind, &c.value].map(|w| w.value().unwrap());
            let &[s, k, p, o, t, v] = raw;
            assert_eq!(term(&cells[0]), [s, k, Fr::from(0)]);
            assert_eq!(term(&cells[1])[0], p);
            assert_eq!(term(&cells[2]), [o, t, v]);
            let expected = [k, t].map(|kind| Fr::from(kind == Fr::from(BLANK)));
            assert_eq!(blanks(on, cells), expected);
        }
        let (on, cells) = opened.last().unwrap();
        assert!(!on.value().unwrap());
        for cell in cells {
            assert_eq!(cell.id.value().unwrap(), Fr::from(0));
        }
        assert_eq!(blanks(on, cells), [Fr::from(0); 2]);
        assert!(cs.is_satisfied().unwrap());
    }

    #[test]
    fn page_words_are_the_signed_ones() {
        const ROWS: usize = 3;
        let all = sample();
        // The rows a prover opens against the root of the signed ones.
        let valid = |page: usize, signed: &[[Fr; 6]], opened: &[[Fr; 6]], live: bool| {
            let mut slot = crate::relation::Slot::blank();
            if live {
                let mut rows = signed.to_vec();
                rows.resize(ROWS, Default::default());
                let words = registry::page(page, &rows, [].iter());
                slot.table.roots[page] = registry::chain(&words);
            }
            let cs = ConstraintSystem::new_ref();
            let bit = Bit::new_witness(cs.clone(), || Ok(live)).unwrap();
            let mut tree = Tree::new(&cs, &slot, sparq_merkle_suite::columns::SCHEMA);
            let root = tree.root(page).unwrap();
            let (words, _) = super::rows(&cs, page, ROWS, opened).unwrap();
            tree.page(page, &super::page(words), &bit).unwrap();
            // The leaf that the slot now presents, against the signed one.
            let own = tree.root(page).unwrap();
            own.conditional_enforce_equal(&root, &bit).unwrap();
            cs.is_satisfied().unwrap()
        };
        for page in 0..PAGES.len() {
            let signed = [all[0], all[21]];
            assert!(valid(page, &signed, &signed, true));
            assert!(valid(page, &[], &[], true));
            // A dead slot opens no rows, whatever its table holds.
            assert!(valid(page, &signed, &[], false));
            assert!(!valid(page, &signed, &signed, false));
            assert!(!valid(page, &signed, &signed[..1], true));
            assert!(!valid(page, &signed, &[signed[1], signed[0]], true));
            assert!(!valid(page, &signed, &[signed[0]; 3], true));
            // The predicate of a named page is not a word of its own.
            for word in (0..6).filter(|w| *w != 2 || schema::named(page).is_none()) {
                let mut wrong = signed;
                wrong[1][word] += Fr::from(1);
                assert!(!valid(page, &signed, &wrong, true), "{page} {word}");
            }
        }
    }
}
