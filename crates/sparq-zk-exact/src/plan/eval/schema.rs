//! Enforce the signed row invariants used by the compiler.
//!
//! An issuer may sign any columns, so a row that breaks an invariant either
//! fails here or behaves like some row that the issuer could have signed. The
//! relations between the three words of one cell (identity, kind and value)
//! and the preimages of hashed terms stay the statement of the issuer about
//! its own rows. [`Sort`] keeps them from reaching others.
//!
//! A cut compares rows of several issuers, so its order must follow from the
//! terms. `order::key` ties the identity of a sorted short string to its value
//! and keeps every value in the interval of its family, and strings and
//! booleans in the range of their values. The identity of a date or time is a
//! hash, so a sort key that reads it, as `sameTerm` does, takes the word of
//! the issuer that it names a term with the signed value.
//!
//! The numeric profile also signs separate sort words for quantities and
//! subjects. There one issuer states that different terms have different words
//! in the right order. With several credentials these words only choose among
//! rows with equal keys, and the identities decide what they leave open.
//!
//! A string whose digits are not canonical can still lie between two real
//! ones, where a real neighbor would remove the same rows of other issuers. Or
//! it lies after the last real one, twelve bytes of the highest character, and
//! can then also remove a row with that string. The intervals of numbers, dates
//! and times also reach past their first and last values. A word out there can
//! only take the place of a row with the first or last value.
use super::*;
use ark_ff::Field;
use sparq_merkle_suite::columns::{DATE as BIRTH, SCHEMA};

const KEY: &str = "https://w3id.org/security#publicKeyMultibase";

/// Which kind of resource a signed cell names. It decides what
/// [`Database::scope`] adds to the identity of the cell.
pub(super) enum Sort {
    /// Literals keep the signed identity.
    Literal,
    /// An IRI in every used row.
    Iri,
    /// An IRI or a blank node in every used row, by the signed kind.
    Resource { iri: Wire, blank: Wire },
    /// Any term. Both words are zero for a literal. In an unused row of the
    /// registry suite they are arbitrary bits, since the subject decides.
    Mixed { iri: Wire, blank: Wire },
}

fn require(when: &Bit, valid: Bit) -> Result<()> {
    Wire::from(!valid).require_zero_when(when)
}

// The product is nonzero in a used row. One row shows the inverse.
pub(super) fn nonzero_when(on: &Bit, v: &Wire) -> Result<()> {
    let hint = || Ok(v.value()?.inverse().unwrap_or_default());
    let on = Wire::from(on.clone());
    let cs = v.cs().or(on.cs());
    if cs.is_none() {
        return (v * hint()? - on).require_zero();
    }
    // An unused row has zero words, for which zero is the inverse.
    let live = on.value().ok();
    let inverse = Wire::new_witness(cs, || {
        Ok(if live == Some(Fr::from(0)) {
            Fr::from(0)
        } else {
            hint()?
        })
    })?;
    v.mul_equals(&inverse, &on)
}

// The one predicate of a page that is dedicated to it.
pub(super) fn named(page: usize) -> Option<&'static str> {
    PAGES.get(page).filter(|_| page != 0).map(|(name, _)| *name)
}

/// Constrain one signed row and return the sorts of its subject and object.
/// `values` tells whether the query reads comparison values at all.
pub(super) fn row(
    profile: u64,
    page: usize,
    w: &[Wire],
    on: &Bit,
    slots: usize,
    values: bool,
) -> Result<[Sort; 2]> {
    let used = Wire::from(on.clone());
    let is = |field: &Wire, n: u64| (field - &used * Fr::from(n)).require_zero();
    let kind = |k| w[4].is_eq(&constant(k));
    let compact = profile == SCHEMA;
    let name = named(page);
    let iris = name.is_some_and(ground) || ordered_subject(page, profile);
    let quantities = name.is_some_and(|name| quantity(name, profile));

    // Each equation below also clears the field of an unused row.
    let subject = if iris {
        is(&w[1], IRI)?;
        Sort::Iri
    } else {
        let iri = w[1].is_eq(&constant(IRI))?;
        let blank = &used - Wire::from(iri.clone());
        (&w[1] - &used * Fr::from(IRI) - &blank * Fr::from(BLANK - IRI)).require_zero()?;
        let iri = iri.into();
        Sort::Resource { iri, blank }
    };
    if let Some(name) = name {
        (&w[2] - &used * iri(name).id.value()?).require_zero()?;
    } else {
        w[2].require_zero_when(&!on)?;
        nonzero_when(on, &w[2])?;
    }
    for field in &w[3..] {
        field.require_zero_when(&!on)?;
    }
    // Zero is unbound, and the next words name the credential graphs.
    let object = (1..=slots as u64).fold(w[3].clone(), |p, k| p * (&w[3] - constant(k)));
    nonzero_when(on, &object)?;

    // Name the permitted kinds where they are few, else exclude the others.
    let mut excluded = vec![0, promotion::DOUBLE];
    let mut object = None;
    if quantities {
        object = Some(Sort::Literal);
        excluded.clear();
    } else if name.is_some_and(|name| account_iri(name, profile)) {
        object = Some(Sort::Iri);
        is(&w[4], IRI)?;
        excluded.clear();
    } else if name == Some(NAME) {
        object = Some(Sort::Literal);
        if compact {
            is(&w[4], STRING)?;
        } else {
            ((&w[4] - constant(STRING)) * (&w[4] - constant(LONG))).require_zero_when(on)?;
        }
        excluded.clear();
    } else if let Some(name) = name {
        excluded.push(OTHER);
        if iris {
            excluded.push(BLANK);
        }
        if compact && text_limit(name).is_some() {
            excluded.extend([LONG, LANG_LONG, DURATION]);
        }
    } else {
        require(&w[2].is_eq(&iri(BIRTH).id)?, kind(DATE)?)?;
        require(&kind(OTHER)?, w[2].is_eq(&iri(KEY).id)?)?;
    }
    if !excluded.is_empty() {
        let product = excluded
            .iter()
            .fold(constant(1), |p, &k| p * (&w[4] - constant(k)));
        nonzero_when(on, &product)?;
    }

    if values || quantities {
        // The kinds are distinct constants, so at most one of these bits is
        // set and their sum is again a bit.
        let numeric = Wire::from(kind(INT)?) + Wire::from(kind(DEC)?) + Wire::from(kind(DEC_ZERO)?);
        if quantities {
            (constant(1) - &numeric).require_zero_when(on)?;
        }
        if values {
            // A strict bound on both signs. The shift must exclude zero as
            // well as carrying no bits above the signed interval.
            let width = if compact { 96 } else { 123 };
            let shifted = &numeric * &w[5] + Fr::from(1u128 << width);
            let _ = shifted.bounded_bits(width + 1)?;
            Wire::from(shifted.is_eq(&constant(0))?).require_zero()?;
        }
    }
    let object = match object {
        Some(sort) => sort,
        None => {
            let blank = if iris {
                constant(0)
            } else {
                kind(BLANK)?.into()
            };
            // Several credentials tell an IRI by its kind alone.
            let iri = if slots > 1 {
                constant(0)
            } else {
                kind(IRI)?.into()
            };
            Sort::Mixed { iri, blank }
        }
    };
    Ok([subject, object])
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;
    use sparq_merkle_suite::columns::{NUMERIC_SCHEMA, WIDE_SCHEMA};

    fn accepts(profile: u64, page: usize, raw: [Fr; 6]) -> bool {
        let run = |w: &[Wire], on: &Bit| row(profile, page, w, on, 4, true).is_ok();
        let cs = ConstraintSystem::new_ref();
        let w = raw
            .into_iter()
            .map(|v| alloc(&cs, v).unwrap())
            .collect::<Vec<_>>();
        let on = w[0].is_neq(&constant(0)).unwrap();
        let ok = run(&w, &on) && cs.is_satisfied().unwrap_or(false);
        let w = raw.map(Wire::Constant);
        assert_eq!(ok, run(&w, &Bit::constant(raw[0] != Fr::from(0))));
        ok
    }
    fn values(page: usize, kind: u64) -> [Fr; 6] {
        [
            iri_base() + Fr::from(1),
            Fr::from(IRI),
            iri(PAGES[page].0).id.value().unwrap(),
            iri_base() + Fr::from(2),
            Fr::from(kind),
            Fr::from(1),
        ]
    }

    #[test]
    fn page_families_and_range() {
        for (profile, bits) in [(SCHEMA, 96), (WIDE_SCHEMA, 123), (NUMERIC_SCHEMA, 123)] {
            let mut w = values(2, INT);
            for sign in [Fr::from(1), -Fr::from(1)] {
                w[5] = sign * Fr::from((1u128 << bits) - 1);
                assert!(accepts(profile, 2, w));
                w[5] = sign * Fr::from(1u128 << bits);
                assert!(!accepts(profile, 2, w));
            }
            assert!(accepts(profile, 2, [Fr::from(0); 6]));
            for i in 1..6 {
                let mut w = [Fr::from(0); 6];
                for v in 1..=16 {
                    w[i] = Fr::from(v);
                    assert!(!accepts(profile, 2, w), "{i} {v}");
                }
            }
            for i in [1, 2, 3, 4] {
                let mut w = values(2, INT);
                w[i] = Fr::from(0);
                assert!(!accepts(profile, 2, w));
            }
            for k in 1..=4 {
                let mut w = values(2, INT);
                w[3] = Fr::from(k);
                assert!(!accepts(profile, 2, w));
            }
            for i in [1, 4] {
                let mut w = values(2, INT);
                w[i] = Fr::from(BLANK);
                assert!(!accepts(profile, 2, w));
            }
            assert!(!accepts(profile, 2, values(3, INT)));
            assert!(accepts(profile, 5, values(5, STRING)));
            assert!(!accepts(profile, 5, values(5, INT)));
        }
        for family in [LONG, LANG_LONG, DURATION, OTHER] {
            assert!(!accepts(SCHEMA, 1, values(1, family)));
        }
        assert!(!accepts(SCHEMA, 5, values(5, LONG)));
        assert!(accepts(WIDE_SCHEMA, 5, values(5, LONG)));
        assert!(!accepts(NUMERIC_SCHEMA, 1, values(1, INT)));
        assert!(!accepts(NUMERIC_SCHEMA, 6, values(6, IRI)));
        assert!(accepts(NUMERIC_SCHEMA, 6, values(6, DEC_ZERO)));
        for i in [0, 3] {
            let mut w = values(1, IRI);
            assert!(accepts(SCHEMA, 1, w));
            // Any identity works. The scope keeps it apart from other sorts.
            w[i] = Fr::from(42);
            assert!(accepts(SCHEMA, 1, w));
            assert!(accepts(WIDE_SCHEMA, 1, w));
        }
        let mut w = values(2, INT);
        w[2] = iri(BIRTH).id.value().unwrap();
        assert!(!accepts(SCHEMA, 0, w));
        w[4] = Fr::from(DATE);
        assert!(accepts(SCHEMA, 0, w));
        w[4] = Fr::from(OTHER);
        assert!(!accepts(WIDE_SCHEMA, 0, w));
        w[2] = iri("https://w3id.org/security#publicKeyMultibase")
            .id
            .value()
            .unwrap();
        assert!(accepts(WIDE_SCHEMA, 0, w));
    }
}
