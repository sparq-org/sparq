//! Enforce the signed row invariants used by the compiler. The issuer
//! still attests the complete projection and the preimages of hashed terms.
use super::*;
use sparq_merkle_suite::columns::{DATE as BIRTH, SCHEMA};

fn require(when: &Bit, valid: Bit) -> Result<()> {
    Wire::from(!valid).require_zero_when(when)
}

// The one predicate of a page that is dedicated to it.
pub(super) fn named(page: usize) -> Option<&'static str> {
    PAGES.get(page).filter(|_| page != 0).map(|(name, _)| *name)
}

pub(super) fn row(profile: u64, page: usize, w: &[Wire], on: &Bit) -> Result<()> {
    let subject_iri = w[1].is_eq(&constant(IRI))?;
    let kind = |k| w[4].is_eq(&constant(k));
    // The kinds are distinct constants, so at most one of these bits is set
    // and their sum is again a bit.
    let numeric = Wire::from(kind(INT)?) + Wire::from(kind(DEC)?) + Wire::from(kind(DEC_ZERO)?);
    let compact = profile == SCHEMA;
    require(on, !kind(promotion::DOUBLE)?)?;
    require(on, &subject_iri | w[1].is_eq(&constant(BLANK))?)?;
    // Named pages compare the predicate with a nonzero constant below.
    for i in if named(page).is_some() { 3..5 } else { 2..5 } {
        require(on, w[i].is_neq(&constant(0))?)?;
    }
    // A strict bound on both signs. The shift must exclude zero as
    // well as carrying no bits above the signed interval.
    let width = if compact { 96 } else { 123 };
    let shifted = &numeric * &w[5] + Fr::from(1u128 << width);
    let _ = shifted.bounded_bits(width + 1)?;
    Wire::from(shifted.is_eq(&constant(0))?).require_zero()?;

    let Some(name) = named(page) else {
        require(&w[2].is_eq(&iri(BIRTH).id)?, kind(DATE)?)?;
        return require(
            &kind(OTHER)?,
            w[2].is_eq(&iri("https://w3id.org/security#publicKeyMultibase").id)?,
        );
    };
    (&w[2] - &iri(name).id).require_zero_when(on)?;
    require(on, !kind(OTHER)?)?;
    if ground(name) || ordered_subject(page, profile) {
        require(on, subject_iri)?;
        require(on, !kind(BLANK)?)?;
    }
    if quantity(name, profile) {
        (constant(1) - &numeric).require_zero_when(on)?;
    }
    if account_iri(name, profile) {
        require(on, kind(IRI)?)?;
    }
    if name == NAME {
        let short = kind(STRING)?;
        require(on, if compact { short } else { short | kind(LONG)? })?;
    } else if compact && text_limit(name).is_some() {
        require(on, !(kind(LONG)? | kind(LANG_LONG)? | kind(DURATION)?))?;
        for start in [0, 3] {
            let is_iri = w[start + 1].is_eq(&constant(IRI))?;
            let bytes = is_iri.select(&(&w[start] - iri_base()), &constant(0))?;
            let _ = bytes.bounded_bits(240)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;
    use sparq_merkle_suite::columns::{NUMERIC_SCHEMA, WIDE_SCHEMA};

    fn accepts(profile: u64, page: usize, raw: [Fr; 6]) -> bool {
        let cs = ConstraintSystem::new_ref();
        let w = raw
            .into_iter()
            .map(|v| alloc(&cs, v).unwrap())
            .collect::<Vec<_>>();
        let on = w[0].is_neq(&constant(0)).unwrap();
        let ok = row(profile, page, &w, &on).is_ok() && cs.is_satisfied().unwrap_or(false);
        let w = raw.map(Wire::Constant);
        assert_eq!(
            ok,
            row(profile, page, &w, &Bit::constant(raw[0] != Fr::from(0))).is_ok()
        );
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
            for i in [1, 2, 3, 4] {
                let mut w = values(2, INT);
                w[i] = Fr::from(0);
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
            w[i] = Fr::from(42);
            assert!(!accepts(SCHEMA, 1, w));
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
