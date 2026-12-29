//! Open the complete reference projection. Each signed selector picks
//! exactly one prefix of a possible resolved IRI. All selectors that
//! share that prefix test the same public suffix digest.
use super::*;
use sparq_merkle_suite::columns::reference::{Columns, Resolver, DOMAIN};

pub(in crate::plan) struct Reference {
    selectors: Vec<Wire>,
    suffix: Wire,
}

impl Reference {
    /// Words that fix the resolved IRI. Tags whose prefixes share a selector
    /// resolve to the same one.
    pub(super) fn words(&self) -> Vec<Wire> {
        let suffix = std::iter::once(&self.suffix);
        self.selectors.iter().chain(suffix).cloned().collect()
    }
    pub(in crate::plan) fn matches(&self, candidates: &[Wire]) -> Result<Bit> {
        let expected = self
            .selectors
            .iter()
            .zip(candidates)
            .fold(constant(0), |sum, (flag, word)| sum + flag * word);
        expected.is_eq(&self.suffix)
    }
}

pub(super) fn open(
    cs: &Cs,
    op: &Resolver,
    columns: &Columns,
    live: &Bit,
    root: &Wire,
    rows: &[Triple],
) -> Result<Vec<Reference>> {
    let view = op.view();
    let count = rows
        .iter()
        .fold(constant(0), |n, row| n + Wire::from(row.live.clone()));
    let mut words = vec![constant(DOMAIN), constant(view as u64), count];
    let mut references = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let [kind, digest] = columns.data[view].get(i).copied().unwrap_or_default();
        let tag = alloc(cs, kind)?;
        let suffix = alloc(cs, digest)?;
        tag.conditional_enforce_equal(&constant(0), &!&row.live)?;
        suffix.is_neq(&constant(0))?.enforce_equal(&row.live)?;
        let mut selectors = vec![constant(0); op.width()];
        for (k, &slot) in op.choices().iter().enumerate() {
            selectors[slot] += Wire::from(tag.is_eq(&constant(k as u64))?);
        }
        selectors
            .iter()
            .fold(constant(0), |sum, b| sum + b)
            .enforce_equal(&constant(1))?;
        words.extend([tag, suffix.clone()]);
        references.push(Reference { selectors, suffix });
    }
    if !cs.is_none() {
        sponge(&words)?.conditional_enforce_equal(root, live)?;
    }
    Ok(references)
}
