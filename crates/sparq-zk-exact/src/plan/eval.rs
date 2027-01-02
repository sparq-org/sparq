//! Run the same program with constant field elements for the holder and with
//! allocated wires for synthesis. Only shape data controls loop bounds.
pub(super) mod compact;
#[cfg(test)]
mod comparisons;
mod directory;
mod expressions;
mod filter;
mod join;
mod operands;
pub(super) mod order;
mod paths;
pub(super) mod product;
mod reference;
mod registry;
mod sample;
mod schema;
mod text;
use super::promotion;
use super::{
    compacted, page_capacity, Aggregate, Atom, Binary, Comparison, Node, Op, Program, Template,
    Test, Var, F, FEW,
};
use crate::{
    admission::{ISSUERS, VERIFIED},
    pq::credential::Tree,
    r1cs::*,
    relation::Slot,
    Condition::{self, FewRows, NoBlankKey, ShortIri, ShortText, TotalRange},
    ConditionSet,
};
use ark_bn254::Fr;
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::Result;
use oxrdf::NamedNode;
use sparq_merkle_suite::columns::table::*;
use std::collections::BTreeMap;

// The holder also evaluates without a constraint system. Apply the same
// bounds to constants before proving and to allocated fields during synthesis.
pub(super) trait BoundedField {
    fn require_zero(&self) -> Result<()>;
    fn require_zero_when(&self, on: &Bit) -> Result<()>;
    fn bounded_bits(&self, width: usize) -> Result<Vec<Bit>>;
}
impl BoundedField for Wire {
    fn require_zero(&self) -> Result<()> {
        if let Wire::Constant(v) = self {
            if *v != Fr::from(0) {
                return Err(ark_relations::gr1cs::SynthesisError::Unsatisfiable);
            }
            return Ok(());
        }
        self.enforce_equal(&constant(0))
    }
    // One row for a product, instead of one for it and one for its value.
    fn require_zero_when(&self, on: &Bit) -> Result<()> {
        let on = Wire::from(on.clone());
        if self.is_constant() || on.is_constant() {
            return (on * self).require_zero();
        }
        on.mul_equals(self, &constant(0))
    }
    fn bounded_bits(&self, width: usize) -> Result<Vec<Bit>> {
        let (bits, rest) = self.to_bits_le_with_top_bits_zero(width)?;
        if self.is_constant() {
            rest.require_zero()?;
        }
        Ok(bits)
    }
}

pub(super) fn alloc(cs: &Cs, v: Fr) -> Result<Wire> {
    if cs.is_none() {
        Ok(Wire::Constant(v))
    } else {
        Wire::new_witness(cs.clone(), || Ok(v))
    }
}
#[derive(Clone)]
pub(super) struct Cell {
    pub id: Wire,
    pub kind: Wire,
    pub value: Wire,
    /// Statically known to be bound whenever the row that holds the cell and
    /// the rows around it are live. In a dead row the cell can still be zero,
    /// where nothing may depend on it anyway.
    pub sure: bool,
}
impl Cell {
    fn empty() -> Self {
        Self {
            id: constant(0),
            kind: constant(0),
            value: constant(0),
            sure: false,
        }
    }
    fn iri(id: Wire) -> Self {
        Self {
            id,
            kind: constant(IRI),
            value: constant(0),
            sure: true,
        }
    }
    fn graph(i: usize) -> Self {
        Self {
            id: constant(i as u64 + 1),
            kind: constant(BLANK),
            value: constant(0),
            sure: true,
        }
    }
    fn bound(&self) -> Result<Bit> {
        if self.sure {
            return Ok(Bit::TRUE);
        }
        self.id.is_neq(&constant(0))
    }
    pub(super) fn is(&self, kind: u64) -> Result<Bit> {
        self.kind.is_eq(&constant(kind))
    }
    fn numeric(&self) -> Result<Bit> {
        Ok(self.is(INT)? | self.is(DEC)? | self.is(DEC_ZERO)? | self.is(promotion::DOUBLE)?)
    }
    fn textual(&self) -> Result<Bit> {
        Ok(self.is(STRING)? | self.is(LONG)? | self.is(LANG_LONG)? | self.short_language()?)
    }
    fn short_language(&self) -> Result<Bit> {
        // All other families (including unbound) have consecutive codes.
        (0..=promotion::DOUBLE)
            .fold(constant(1), |p, i| p * (&self.kind - constant(i)))
            .is_neq(&constant(0))
    }
    fn choose(bit: &Bit, a: &Self, b: &Self) -> Result<Self> {
        Ok(Self {
            id: bit.select(&a.id, &b.id)?,
            kind: bit.select(&a.kind, &b.kind)?,
            value: bit.select(&a.value, &b.value)?,
            sure: a.sure && b.sure,
        })
    }
    fn number(v: Wire, decimal: Bit, zero_scale: Bit) -> Result<Self> {
        // A bounded integral multiple of the fixed unit, including the
        // rounded quotient for AVG.
        let _ = (&v + Fr::from(1u128 << 125)).bounded_bits(126)?;
        Self::in_range(v, decimal, zero_scale)
    }
    // For a value that is in range by construction.
    fn in_range(v: Wire, decimal: Bit, zero_scale: Bit) -> Result<Self> {
        Ok(Self {
            id: &v
                + numeric_base()
                + Fr::from(OFFSET)
                + Wire::from(decimal.clone()) * Fr::from(2 * OFFSET)
                + Wire::from(zero_scale.clone()) * (Fr::from(OFFSET) * Fr::from(4)),
            kind: zero_scale.select(
                &constant(DEC_ZERO),
                &decimal.select(&constant(DEC), &constant(INT))?,
            )?,
            value: v,
            sure: true,
        })
    }
    fn date_time(&self) -> Result<Bit> {
        Ok(self.is(DATETIME)? | self.is(LOCAL_TIME)?)
    }
    fn comparable(&self, b: &Self) -> Result<Bit> {
        // Both instant keys already count milliseconds from the same epoch.
        // A missing time zone denotes UTC in expressions.
        Ok((self.numeric()? & b.numeric()?)
            | (self.date_time()? & b.date_time()?)
            | (self.kind.is_eq(&b.kind)? & (self.is(DATE)? | self.is(BOOL)? | self.is(STRING)?)))
    }
    fn lt(&self, b: &Self, live: &Bit) -> Result<Bit> {
        // Issued comparison keys have magnitude below 2^125.
        let bits = (live.select(&(&self.value - &b.value), &constant(0))? + Fr::from(1u128 << 126))
            .bounded_bits(127)?;
        Ok(!&bits[126])
    }
    fn compare(&self, cmp: &Comparison, b: &Self, live: &Bit) -> Result<Truth> {
        let both = self.bound()? & b.bound()?;
        let same = self.id.is_eq(&b.id)?;
        if matches!(cmp, Comparison::Same) {
            return Ok(Truth(both, same));
        }
        let valid = self.comparable(b)?;
        if matches!(cmp, Comparison::Eq) {
            let resource = self.is(IRI)? | self.is(BLANK)? | b.is(IRI)? | b.is(BLANK)?;
            // Only distinct literal terms involving an unrecognized datatype
            // give an error. Long and language-tagged strings use identity.
            let unknown = self.is(OTHER)? | self.is(DURATION)? | b.is(OTHER)? | b.is(DURATION)?;
            return Ok(Truth(
                both & (&same | resource | !unknown),
                same | (valid & self.value.is_eq(&b.value)?),
            ));
        }
        let active = live & &both;
        // A long string opposite another family, such as a number, is an
        // expression error. Text against text needs a lexical key, which a
        // long string does not carry, so such a pair has no accepted answer.
        let long = self.is(LONG)? | b.is(LONG)? | self.is(LANG_LONG)? | b.is(LANG_LONG)?;
        (long & self.textual()? & b.textual()?).conditional_enforce_equal(&Bit::FALSE, &active)?;
        let lt = self.lt(b, &active)?;
        let eq = self.value.is_eq(&b.value)?;
        Ok(Truth(
            both & valid,
            match cmp {
                Comparison::Lt => lt,
                Comparison::Le => lt | eq,
                Comparison::Gt => !(lt | eq),
                Comparison::Ge => !lt,
                _ => unreachable!(),
            },
        ))
    }
}

// Defined, Boolean result. The second bit is immaterial on errors.
struct Truth(Bit, Bit);
impl Truth {
    fn yes(&self) -> Bit {
        &self.0 & &self.1
    }
    fn no(&self) -> Bit {
        &self.0 & !&self.1
    }
}
#[derive(Clone)]
pub(super) struct Row {
    pub live: Bit,
    pub order: Wire,
    cells: BTreeMap<Var, Cell>,
}
impl Row {
    fn unit() -> Self {
        Self {
            live: Bit::TRUE,
            order: constant(0),
            cells: BTreeMap::new(),
        }
    }
    pub fn get(&self, v: Var) -> Cell {
        self.cells.get(&v).cloned().unwrap_or_else(Cell::empty)
    }
    fn bind(&mut self, v: Var, x: Cell) -> Result<()> {
        if let Some(y) = self.cells.get(&v) {
            let bound = y.bound()?;
            self.live &= !(&bound & x.bound()?) | y.id.is_eq(&x.id)?;
            // Equal identities are the same term, so the cell that is known
            // to be bound stands for both.
            if x.sure {
                self.cells.insert(v, x);
            } else if !y.sure {
                self.cells.insert(v, Cell::choose(&bound, y, &x)?);
            }
        } else {
            self.cells.insert(v, x);
        }
        Ok(())
    }
    fn merge(&self, b: &Self) -> Result<Self> {
        let mut out = self.clone();
        out.live &= &b.live;
        for (&v, x) in &b.cells {
            out.bind(v, x.clone())?;
        }
        Ok(out)
    }
    fn overlap(&self, b: &Self, outer: &Self) -> Result<Bit> {
        let mut common = Bit::FALSE;
        for (&v, x) in &self.cells {
            if let Some(y) = b.cells.get(&v) {
                // A substituted outer binding is a constant in both
                // operands, so it contributes no MINUS domain overlap.
                common |= x.bound()? & y.bound()? & !outer.get(v).bound()?;
            }
        }
        Ok(common)
    }
    fn same(&self, b: &Self, keys: impl Iterator<Item = Var>) -> Result<Bit> {
        let mut same = Bit::TRUE;
        for v in keys {
            same &= self.get(v).id.is_eq(&b.get(v).id)?;
        }
        Ok(same)
    }
}
struct Triple {
    live: Bit,
    unique: Bit,
    cells: [Cell; 3],
    slot: usize,
}
impl Triple {
    // A row of any suite but the registry one, from its six signed words.
    fn signed(w: &[Wire], on: Bit, slot: usize) -> Self {
        Self {
            live: on.clone(),
            unique: on,
            cells: [
                Cell {
                    id: w[0].clone(),
                    kind: w[1].clone(),
                    value: constant(0),
                    sure: false,
                },
                Cell {
                    sure: false,
                    ..Cell::iri(w[2].clone())
                },
                Cell {
                    id: w[3].clone(),
                    kind: w[4].clone(),
                    value: w[5].clone(),
                    sure: false,
                },
            ],
            slot,
        }
    }
    // A row of the registry suite from the same words. Its page fixes the kind
    // of every term.
    fn registry(w: &[Wire], on: Bit, slot: usize) -> Self {
        let mut row = Self::signed(w, on, slot);
        for cell in &mut row.cells {
            cell.sure = true;
        }
        row
    }
}
#[derive(Default)]
pub(crate) struct Database {
    conditions: ConditionSet,
    // Only the constant evaluator reports the failed check to the holder.
    // Synthesis uses the same operations on allocated wires.
    outside: std::cell::Cell<Option<Condition>>,
    pages: BTreeMap<usize, Vec<Triple>>,
    // Page 0 of each credential, for the predicates whose rows are compacted.
    sources: Vec<compact::Source>,
    // The scope factor, once the data is fixed.
    factor: Option<Wire>,
    // The factor and its next two powers, if several credentials can meet.
    // An identity then covers its whole cell, see [`Self::scope`].
    powers: Option<[Wire; 3]>,
    // Whether the tables are of the registry suite. The keys of the classic
    // backend are pinned, so its circuits keep the gadgets they were made for:
    // no cell is known to be bound, and the joins, filters and scans below
    // that rely on it or on the registry pages take the general way.
    pub(super) registry: bool,
    // The only credential of a registry request.
    sole: bool,
    // The sorts of the rows that wait for the factor.
    sorts: BTreeMap<usize, Vec<[schema::Sort; 2]>>,
    subject_keys: BTreeMap<usize, Vec<Vec<Wire>>>,
    quantity_keys: BTreeMap<usize, Vec<Vec<Wire>>>,
    // The signed words beside the cells of each row, for several credentials.
    attached: BTreeMap<usize, Vec<Vec<Wire>>>,
    issuers: Vec<Triple>,
    params: Vec<Cell>,
    lookup_keys: Vec<(usize, Wire)>,
    needles: expressions::text::Needles,
    pub(super) images: Vec<Wire>,
    name_words: Vec<Vec<Wire>>,
    pub(super) references: Vec<reference::Reference>,
}
// Append the complete issuer projection to this page's preimage. Even
// empty slots occupy their full number of rows and key words.
//
// Nothing here relates a key to the term of its row. With several credentials
// the keys of subjects and quantities only break ties, and those of quantities
// also choose the decimal or double form of a square. The import of
// a credential rebuilds the keys, so an honest holder never presents others.
fn open_keys<const N: usize>(
    cs: &Cs,
    raw: &[[Fr; N]],
    rows: &[Triple],
    words: &mut Vec<Wire>,
    keys: &mut Vec<Vec<Wire>>,
    pq: bool,
) -> Result<()> {
    for (i, row) in rows.iter().enumerate() {
        let values = raw.get(i).copied().unwrap_or([Fr::from(0); N]);
        let mut key = Vec::with_capacity(N);
        for v in values {
            let word = alloc(cs, v)?;
            // The page root of a registry credential settles unused rows.
            if !pq {
                word.conditional_enforce_equal(&constant(0), &!&row.live)?;
            }
            words.push(word.clone());
            key.push(word);
        }
        keys.push(key);
    }
    Ok(())
}
// Scopes. A blank node takes its credential number, from one to four.
const IRI_SCOPE: u64 = 64;
const _: () = assert!((crate::admission::slot_limit(true) as u64) < IRI_SCOPE);
// The scope of a blank node minted by a CONSTRUCT template.
const FRESH_SCOPE: u64 = 65;
// The scope of the names of the credential graphs.
const GRAPH_SCOPE: u64 = 66;
// The scopes of unused rows in the keys of groups and joins start here.
const DEAD_SCOPE: u64 = 128;

// The `i`-th signed root of a table, from the list or the tree of its suite.
fn signed_root(registry: &mut Option<&mut Tree>, roots: &[Wire], i: usize) -> Result<Wire> {
    match registry {
        Some(tree) => tree.root(i),
        None => Ok(roots[i].clone()),
    }
}

fn iri(s: &str) -> Cell {
    Cell::iri(Wire::Constant(
        encode(&NamedNode::new_unchecked(s).into()).expect("IRI")[0],
    ))
}
impl Database {
    fn checked<T>(&self, condition: Condition, result: Result<T>) -> Result<T> {
        result.inspect_err(|_| {
            if self.conditions.contains(condition) {
                self.outside.set(Some(condition));
            }
        })
    }

    pub(super) fn evaluation_error(
        &self,
        error: ark_relations::gr1cs::SynthesisError,
    ) -> crate::Error {
        self.outside
            .get()
            .map_or_else(|| error.into(), crate::Error::OutsideConditions)
    }

    fn ground(&self, x: &Cell, on: &Bit) -> Result<()> {
        self.checked(NoBlankKey, Wire::from(x.is(BLANK)?).require_zero_when(on))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &mut self,
        cs: &Cs,
        plan: &Program,
        slot: &Slot,
        live: &Bit,
        issuer: Wire,
        count: &Wire,
        mut registry: Option<&mut Tree>,
    ) -> Result<Vec<Wire>> {
        let index = self.issuers.len();
        let pq = registry.is_some();
        self.registry = pq;
        self.sole = pq && plan.slots == 1;
        self.issuers.push(Triple {
            live: live.clone(),
            unique: live.clone(),
            cells: [Cell::graph(index), iri(VERIFIED), Cell::iri(issuer)],
            slot: index,
        });
        // A registry credential signs one tree of these roots, which opens
        // the ones that are read.
        let roots = match registry {
            Some(_) => vec![],
            None => slot
                .table
                .signed_roots(plan.profile)
                .map(|r| alloc(cs, r))
                .collect::<Result<Vec<_>>>()?,
        };
        for root in &roots {
            root.conditional_enforce_equal(&constant(0), &!live)?;
        }
        let compacts = plan.compacts();
        if compacts && !plan.reads_whole() {
            // No scan reads all of page 0. The compaction checks the rows
            // that it keeps.
            let capacity = page_capacity(0, plan.profile);
            let raw = &slot.table.pages[0];
            let source = if let Some(tree) = &mut registry {
                let (signed, opened) = registry::rows(cs, 0, capacity, raw)?;
                tree.page(0, &registry::page(signed), live)?;
                let row = |(on, cells): &(Bit, _)| compact::Row::registry(on, cells);
                opened.iter().map(row).collect()
            } else {
                let mut words = vec![constant(TAG), constant(0), count.clone()];
                let mut source = vec![];
                for i in 0..capacity {
                    let row = raw.get(i).copied().unwrap_or_default();
                    let row = row.into_iter().map(|x| alloc(cs, x));
                    source.push(row.collect::<Result<Vec<_>>>()?);
                }
                if !cs.is_none() {
                    words.extend(source.iter().flatten().cloned());
                    sponge(&words)?.conditional_enforce_equal(&roots[0], live)?;
                }
                source.into_iter().map(compact::Row::signed).collect()
            };
            self.sources
                .push(compact::Source::new(cs, index, live, source));
        }
        let pages = &plan.root.reads;
        for &page in pages.iter().filter(|page| compacted(**page).is_none()) {
            let capacity = page_capacity(page, plan.profile);
            let window = if let Some(code) = page.checked_sub(PAGES.len()) {
                let (param, which) = (code / 2, code % 2);
                let id = encode(&plan.params[param]).expect("checked lookup key")[0];
                let key = alloc(cs, id)?;
                self.lookup_keys.push((param, key.clone()));
                Some((which, slot.table.directories[which].lookup(id), key))
            } else {
                None
            };
            let rows = self.pages.entry(page).or_default();
            let sorts = self.sorts.entry(page).or_default();
            let prior = rows.len();
            let raw = match &window {
                Some((_, w, _)) => &w.rows,
                None => &slot.table.pages[page],
            };
            let mut source = vec![];
            let mut prev = live.clone();
            let mut n = constant(0);
            let mut words = vec![constant(TAG), constant(page as u64), constant(0)];
            if pq {
                let (signed, opened) = registry::rows(cs, page, capacity, raw)?;
                if window.is_some() {
                    // The root of a directory binds only a live slot.
                    for word in signed.iter().flatten() {
                        word.require_zero_when(&!live)?;
                    }
                    words.extend(signed.into_iter().flatten());
                } else {
                    words = registry::page(signed);
                }
                for (on, cells) in opened {
                    n += Wire::from(on.clone());
                    if !self.sole {
                        sorts.push(registry::sorts(&on, &cells)?);
                    }
                    if page == 0 && compacts {
                        source.push(compact::Row::registry(&on, &cells));
                    }
                    rows.push(Triple {
                        live: on.clone(),
                        unique: on,
                        cells,
                        slot: index,
                    });
                }
            }
            // The rows of every other suite.
            for i in rows.len() - prior..capacity {
                let raw = raw.get(i).copied().unwrap_or_default();
                let w = raw
                    .into_iter()
                    .map(|x| alloc(cs, x))
                    .collect::<Result<Vec<_>>>()?;
                words.extend(w.iter().cloned());
                let on = w[0].is_neq(&constant(0))?;
                on.conditional_enforce_equal(&Bit::FALSE, &!prev)?;
                sorts.push(schema::row(
                    plan.profile,
                    page,
                    &w,
                    &on,
                    plan.slots,
                    plan.reads_values(),
                )?);
                if page == 0 && compacts {
                    source.push(compact::Row::signed(w.clone()));
                }
                prev = on.clone();
                n += Wire::from(on.clone());
                rows.push(Triple::signed(&w, on, index));
            }
            if page == 0 && !pq {
                n.enforce_equal(count)?;
            }
            if !source.is_empty() {
                self.sources
                    .push(compact::Source::new(cs, index, live, source));
            }
            let mut attached = vec![vec![]; rows.len() - prior];
            let mut attach = |words: &[Vec<Wire>]| {
                for (row, words) in attached.iter_mut().zip(words) {
                    row.extend_from_slice(words);
                }
            };
            if let Some(resolver) = &plan.resolver {
                let references = reference::open(
                    cs,
                    resolver,
                    &slot.table.references,
                    live,
                    &signed_root(&mut registry, &roots, PAGES.len() + resolver.view())?,
                    &rows[prior..],
                )?;
                attach(&references.iter().map(|r| r.words()).collect::<Vec<_>>());
                self.references.extend(references);
            }
            if let Some(op) = &plan.text {
                let words = text::open(
                    cs,
                    op,
                    &slot.table.text,
                    live,
                    &signed_root(&mut registry, &roots, PAGES.len() + op.view() as usize)?,
                    pq,
                    &rows[prior..],
                )?;
                attach(&words);
                self.name_words.extend(words);
            }
            if !pq || window.is_some() {
                words[2] = n;
            }
            if ordered_subject(page, plan.profile) {
                open_keys(
                    cs,
                    &slot.table.subject_keys[page],
                    &rows[prior..],
                    &mut words,
                    self.subject_keys.entry(page).or_default(),
                    pq,
                )?;
                attach(&self.subject_keys[&page][prior..]);
            }
            if PAGES
                .get(page)
                .is_some_and(|(name, _)| quantity(name, plan.profile))
            {
                open_keys(
                    cs,
                    &slot.table.quantity_keys[page],
                    &rows[prior..],
                    &mut words,
                    self.quantity_keys.entry(page).or_default(),
                    pq,
                )?;
                attach(&self.quantity_keys[&page][prior..]);
            }
            if plan.slots > 1 {
                self.attached.entry(page).or_default().extend(attached);
            }
            if let Some((which, w, key)) = window {
                directory::authenticate(
                    cs,
                    &signed_root(&mut registry, &roots, PAGES.len() + which)?,
                    live,
                    which,
                    &w,
                    &key,
                    words,
                )?;
            } else if let Some(tree) = &mut registry {
                tree.page(page, &words, live)?;
            } else if !cs.is_none() {
                sponge(&words)?.conditional_enforce_equal(&roots[page], live)?;
            }
        }
        Ok(roots)
    }
    // Every selected credential takes part, also if no live row of the query
    // depends on the predicate.
    fn compact(&mut self, plan: &Program, params: &[Wire]) -> Result<()> {
        for &page in &plan.root.reads {
            let Some(param) = compacted(page) else {
                continue;
            };
            for source in &self.sources {
                let kept = compact::compact(source, &params[3 * param]);
                for (w, on) in self.checked(FewRows, kept)? {
                    let row = if self.registry {
                        Triple::registry(&w, on, source.slot)
                    } else {
                        Triple::signed(&w, on, source.slot)
                    };
                    let sorts = if !self.registry {
                        schema::nonzero_when(&row.live, &w[0])?;
                        let values = plan.reads_values();
                        let sorts =
                            schema::row(plan.profile, 0, &w, &row.live, plan.slots, values)?;
                        Some(sorts)
                    } else if self.sole {
                        None
                    } else {
                        Some(registry::sorts(&row.live, &row.cells)?)
                    };
                    self.sorts.entry(page).or_default().extend(sorts);
                    self.pages.entry(page).or_default().push(row);
                    if plan.slots > 1 {
                        self.attached.entry(page).or_default().push(vec![]);
                    }
                }
            }
        }
        Ok(())
    }
    /// What an IRI adds to its encoded identity. The analysis of public
    /// operands has no factor and compares plain encodings.
    pub(super) fn iri_scope(&self) -> Wire {
        if let Some([r, ..]) = &self.powers {
            return r * Fr::from(IRI);
        }
        // One registry credential has no scopes.
        let factor = self.factor.as_ref().filter(|_| !self.sole);
        factor.map_or_else(|| constant(0), |r| r * Fr::from(IRI_SCOPE))
    }
    /// A blank node that a CONSTRUCT template mints. Its multiple of the
    /// scope factor differs from those of every signed sort, see
    /// [`Self::scope`], so no signed word, not even a literal, equals it.
    fn fresh(&self, label: usize) -> Cell {
        let mut cell = Cell::graph(label);
        if self.powers.is_some() {
            cell.id += self.node_scope(FRESH_SCOPE);
        } else if let Some(r) = &self.factor {
            cell.id += r * Fr::from(FRESH_SCOPE);
        }
        self.settle(cell)
    }
    /// The name of a credential graph.
    fn graph_name(&self, i: usize) -> Cell {
        let mut cell = Cell::graph(i);
        cell.id += self.node_scope(GRAPH_SCOPE);
        cell
    }
    // What a blank node of a scope adds, for several credentials.
    fn node_scope(&self, scope: u64) -> Wire {
        self.powers.as_ref().map_or_else(
            || constant(0),
            |[r, _, cube]| r * Fr::from(BLANK) + cube * Fr::from(scope),
        )
    }
    /// The key of the `k`-th unused row, which no cell has.
    fn dead(&self, k: u64) -> Wire {
        if let Some([.., cube]) = &self.powers {
            return cube * Fr::from(DEAD_SCOPE + k);
        }
        let factor = self.factor.clone().unwrap_or_else(|| constant(1));
        &factor * -Fr::from(k)
    }
    /// A literal, or no cell at all, that the circuit computed or encoded.
    fn literal(&self, mut cell: Cell) -> Cell {
        if let Some([r, square, _]) = &self.powers {
            cell.id += &cell.kind * r + &cell.value * square;
        }
        cell
    }
    /// An identity without its kind and value.
    fn bare(&self, x: &Cell) -> Wire {
        self.split(x)
            .map_or_else(|| x.id.clone(), |[encoded, _]| encoded)
    }
    /// The two halves of an identity `x + (kind + value * r) * r` over several
    /// credentials: x, with the scope of a blank node, and the bracket.
    pub(super) fn split(&self, x: &Cell) -> Option<[Wire; 2]> {
        let [r, ..] = self.powers.as_ref()?;
        let rest = &x.kind + &x.value * r;
        Some([&x.id - &rest * r, rest])
    }
    fn iri(&self, s: &str) -> Cell {
        let mut cell = iri(s);
        cell.id += self.iri_scope();
        cell
    }
    /// The encoded identity of an IRI or a literal. A blank node keeps its
    /// scoped identity.
    pub(super) fn encoded(&self, x: &Cell) -> Result<Wire> {
        Ok(self.unscoped(x, &x.is(IRI)?.into()))
    }
    /// As [`Self::encoded`], where `iri` tells whether the cell is an IRI.
    pub(super) fn unscoped(&self, x: &Cell, iri: &Wire) -> Wire {
        if self.powers.is_some() {
            return self.bare(x);
        }
        &x.id - iri * self.iri_scope()
    }
    // Rows and joins compare identities alone. With one classic credential, an
    // identity that its table opens is `x + k * r` for a signed word x and the
    // multiple k of its sort. The factor r is a hash that covers all signed
    // tables. Equal identities with different multiples would make r a fixed
    // linear function of words under that hash, which nobody can find. No word
    // that an issuer signs can thus pass for an unbound cell (zero), for an
    // unused row, for a minted node or for a term of another sort. Within one
    // sort it is one more statement of the only issuer about its own rows.
    // The names of the credential graphs have no multiple, like literals, so
    // the schema check refuses them as signed objects.
    //
    // With several credentials the identity covers the kind and the value as
    // well: `x + kind * r + value * r^2 + scope * r^3`, where only blank nodes
    // have a scope. All four words of a cell are fixed under the hash. If two
    // identities are equal, r is a root of the difference of two polynomials
    // that were fixed before it. So the difference is zero, and the cells
    // agree in all four words, although nothing else relates the identity,
    // the kind and the value of a signed cell. Every bound cell has a kind
    // other than zero, so none passes for an unbound one, which is all zero.
    // Minted nodes, graph names and unused rows have scopes of their own.
    fn scope(&mut self, plan: &Program, r: &Wire) -> Result<()> {
        // One credential has no others to keep apart. Whatever its issuer
        // makes a word pass for, it says about its own rows, as it could
        // have in regular form. Its tables then need no sorts. Only the blank
        // nodes that the query mints and the keys of dead rows are multiples
        // of the factor, which no signed word can equal either.
        self.factor = Some(r.clone());
        if self.sole {
            return Ok(());
        }
        let mut fourth = None;
        if plan.slots > 1 {
            let square = r.square()?;
            let cube = &square * r;
            if self
                .attached
                .values()
                .flatten()
                .any(|words| !words.is_empty())
            {
                fourth = Some(square.square()?);
            }
            self.powers = Some([r.clone(), square, cube]);
        }
        let counted = self.registry.then(|| plan.counted());
        let iris = self.iri_scope();
        let name = self.node_scope(GRAPH_SCOPE);
        for row in &mut self.issuers {
            row.cells[0].id += &name;
            for cell in &mut row.cells[1..] {
                cell.id += &iris;
            }
        }
        for (page, sorts) in std::mem::take(&mut self.sorts) {
            let rows = self.pages.get_mut(&page).expect("opened page");
            for (row, sorts) in rows.iter_mut().zip(sorts) {
                let used = Wire::from(row.live.clone()) * &iris;
                let [subject, predicate, object] = &mut row.cells;
                predicate.id += &used;
                let own = Fr::from(row.slot as u64 + 1);
                for (cell, sort) in [subject, object].into_iter().zip(sorts) {
                    use schema::Sort::*;
                    let Some([_, square, cube]) = &self.powers else {
                        match sort {
                            Literal => (),
                            Iri => cell.id += &used,
                            Resource { iri, blank } | Mixed { iri, blank } => {
                                cell.id += (iri * Fr::from(IRI_SCOPE) + blank * own) * r
                            }
                        }
                        continue;
                    };
                    cell.id += match sort {
                        Literal => &cell.kind * r,
                        Iri => used.clone(),
                        // The kind of a blank node is one more than that of
                        // an IRI, so `used` is the rest.
                        Resource { blank, .. } => &used + blank * (cube * own + r),
                        Mixed { blank, .. } => &cell.kind * r + blank * (cube * own),
                    };
                    cell.id += &cell.value * square;
                }
            }
            // Each canonical credential is already a set. Only earlier
            // credentials can duplicate a triple in the default merge.
            // An unused row never equals a used one. It is zero in the classic
            // suites. In the registry suite its subject has no kind, or the
            // kind of an IRI with the scope of a blank node, which no used
            // cell has, see [`registry::sorts`].
            // The schema fixes the predicate of a named page, and a compacted
            // page has only one. No other page than the counted ones needs to
            // know its copies.
            let positions: &[usize] = if schema::named(page).is_some() || compacted(page).is_some()
            {
                &[0]
            } else {
                &[0, 1]
            };
            if counted.as_ref().is_some_and(|c| !c.contains(&page)) {
                continue;
            }
            // A copy also agrees in the words beside its cells. They are the
            // coefficients of the next powers of the factor.
            let mut last = rows
                .iter()
                .map(|r| r.cells[2].id.clone())
                .collect::<Vec<_>>();
            if let Some(fourth) = &fourth {
                for (id, words) in last.iter_mut().zip(&self.attached[&page]) {
                    let sum = words.iter().rev().fold(constant(0), |sum, w| sum * r + w);
                    *id += sum * fourth;
                }
            }
            for i in 0..rows.len() {
                let (before, rest) = rows.split_at_mut(i);
                let row = &mut rest[0];
                let mut copies = None;
                for (j, other) in before.iter().enumerate() {
                    if other.slot == row.slot {
                        continue;
                    }
                    let mut same = Bit::TRUE;
                    for &k in positions {
                        same &= other.cells[k].id.is_eq(&row.cells[k].id)?;
                    }
                    same &= last[j].is_eq(&last[i])?;
                    *copies.get_or_insert_with(|| constant(0)) += Wire::from(same);
                }
                if let Some(copies) = copies {
                    row.unique &= copies.is_eq(&constant(0))?;
                }
            }
        }
        Ok(())
    }
    /// Evaluate over the opened tables. The public words start with the
    /// query constants and the text parameters. The factor is a hash over all
    /// data that the tables come from, see [`Self::scope`].
    pub(super) fn run(&mut self, p: &Program, public: &[Wire], factor: &Wire) -> Result<Vec<Row>> {
        self.enter(p, public, factor)?;
        if let Some(key) = p.release_scan {
            if let Some((rows, _)) = self.refined(&p.root, key, true, &Row::unit(), None)? {
                self.check_columns(&p.root, &rows)?;
                return Ok(rows);
            }
        }
        let mut rows = self.eval(&p.root, &Row::unit(), None)?;
        if let Some(key) = p.release_scan {
            self.rank_scan(&mut rows, key)?;
        }
        Ok(rows)
    }
    /// As [`Self::run`] for a query that only asks for a solution.
    pub(super) fn ask(&mut self, p: &Program, public: &[Wire], factor: &Wire) -> Result<Bit> {
        self.enter(p, public, factor)?;
        if !self.registry {
            let rows = self.eval(&p.root, &Row::unit(), None)?;
            return self.any(&rows);
        }
        self.exists(&p.root, &Row::unit(), None)
    }
    fn enter(&mut self, p: &Program, public: &[Wire], factor: &Wire) -> Result<()> {
        self.conditions = ConditionSet::new(&p.conditions);
        let (params, public) = public.split_at(3 * p.params.len());
        self.compact(p, params)?;
        self.scope(p, factor)?;
        let iris = self.iri_scope();
        for (i, key) in &self.lookup_keys {
            key.enforce_equal(&params[3 * i])?;
        }
        for (x, term) in params.chunks_exact(3).zip(&p.params) {
            let mut cell = Cell {
                id: x[0].clone(),
                kind: x[1].clone(),
                value: x[2].clone(),
                sure: self.registry,
            };
            if matches!(term, oxrdf::Term::NamedNode(_)) {
                cell.id += &iris;
            } else {
                cell = self.literal(cell);
            }
            self.params.push(cell);
        }
        if let Some(op) = &p.text {
            let params = &public[..op.parameters().len()];
            self.images = text::images(op, &self.name_words, params)?;
        }
        Ok(())
    }
    /// A cell as this backend may use it, see [`Self::registry`].
    fn settle(&self, mut cell: Cell) -> Cell {
        cell.sure &= self.registry;
        cell
    }
    fn atom(&self, a: &Atom, row: &Row) -> Cell {
        match a {
            Atom::Var(v) => row.get(*v),
            Atom::Param(i) => self.params[*i].clone(),
        }
    }
    fn match_atom(&self, row: &mut Row, atom: &Atom, x: &Cell, outer: &Row) -> Result<()> {
        match atom {
            Atom::Var(v) => {
                if let Some(y) = outer.cells.get(v) {
                    row.live &= !y.bound()? | y.id.is_eq(&x.id)?;
                }
                row.bind(*v, self.settle(x.clone()))?;
            }
            Atom::Param(i) => row.live &= self.params[*i].id.is_eq(&x.id)?,
        }
        Ok(())
    }
    fn test(&self, t: &Test, row: &Row, graph: Option<usize>) -> Result<Truth> {
        Ok(match t {
            Test::Exists(n) => Truth(Bit::TRUE, self.exists(n, row, graph)?),
            Test::Not(t) => {
                let Truth(ok, v) = self.test(t, row, graph)?;
                Truth(ok, !v)
            }
            Test::And(a, b) | Test::Or(a, b) => {
                let x = self.test(a, row, graph)?;
                let mut rhs = row.clone();
                rhs.live &= if matches!(t, Test::And(..)) {
                    !x.no()
                } else {
                    !x.yes()
                };
                let y = self.test(b, &rhs, graph)?;
                let both = &x.0 & &y.0;
                if matches!(t, Test::And(..)) {
                    Truth(both | x.no() | y.no(), x.yes() & y.yes())
                } else {
                    let yes = x.yes() | y.yes();
                    Truth(both | &yes, yes)
                }
            }
            Test::In(a, items) => {
                let x = self.expr(a, row, graph)?;
                let mut all_defined = Bit::TRUE;
                let mut hit = Bit::FALSE;
                for item in items {
                    let mut rhs = row.clone();
                    rhs.live &= !&hit & x.bound()?;
                    let test =
                        x.compare(&Comparison::Eq, &self.expr(item, &rhs, graph)?, &rhs.live)?;
                    hit |= test.yes();
                    all_defined &= test.0;
                }
                Truth(all_defined | &hit, hit)
            }
            Test::Bound(v) => Truth(Bit::TRUE, row.get(*v).bound()?),
            // SPARQL 1.2 gives a language-tagged string no Boolean value.
            Test::Ebv(a) => {
                let x = self.expr(a, row, graph)?;
                Truth(
                    x.numeric()? | x.is(BOOL)? | x.is(STRING)? | x.is(LONG)?,
                    x.value.is_neq(&constant(0))?,
                )
            }
            Test::Compare(cmp, a, b, check_opaque) => {
                let x = self.expr(a, row, graph)?;
                let y = self.expr(b, row, graph)?;
                if check_opaque.get().is_some() {
                    let active = &row.live & x.bound()? & y.bound()?;
                    self.checked(
                        ShortText,
                        Wire::from(x.is(OTHER)? | y.is(OTHER)?).require_zero_when(&active),
                    )?;
                }
                self.checked(ShortText, x.compare(cmp, &y, &row.live))?
            }
        })
    }
    fn triples(&self, page: usize, graph: Option<usize>) -> impl Iterator<Item = (&Triple, &Bit)> {
        let triples = if graph == Some(self.issuers.len()) {
            &self.issuers
        } else {
            &self.pages[&page]
        };
        triples
            .iter()
            .filter(move |t| graph.is_none_or(|i| i >= self.issuers.len() || i == t.slot))
            .map(move |t| (t, if graph.is_none() { &t.unique } else { &t.live }))
    }
    fn rank_scan(&self, rows: &mut [Row], key: super::ScanOrder) -> Result<()> {
        let ranks = order::ranks(rows, true, &self.scan_keys(key), 250)?;
        for (row, rank) in rows.iter_mut().zip(ranks) {
            row.order = rank;
        }
        Ok(())
    }
    /// The identity of a term without its scope, which breaks a tie between
    /// different terms of several issuers. One issuer signs different words.
    fn tie(&self, x: &Cell) -> Option<Wire> {
        self.powers.as_ref().map(|_| self.bare(x))
    }
    fn scan_keys(&self, key: super::ScanOrder) -> Vec<Vec<Wire>> {
        let mut rows = self.quantity_keys[&key.page].clone();
        let terms = self.pages[&key.page].iter();
        for (i, (row, t)) in rows.iter_mut().zip(terms).enumerate() {
            row.extend(self.tie(&t.cells[2]));
            if key.subject {
                row.extend_from_slice(&self.subject_keys[&key.page][i]);
                row.extend(self.tie(&t.cells[0]));
            }
        }
        rows
    }
    // A subquery only sees whether the outer row is live. Its result then
    // joins the outer bindings.
    fn inner(outer: &Row) -> Row {
        let mut local = Row::unit();
        local.live = outer.live.clone();
        local
    }
    fn project(mut rows: Vec<Row>, n: &Node, outer: &Row) -> Result<Vec<Row>> {
        for row in &mut rows {
            row.cells.retain(|v, _| n.schema.contains(v));
            row.live = row.merge(outer)?.live;
        }
        Ok(rows)
    }
    fn eval(&self, n: &Node, outer: &Row, graph: Option<usize>) -> Result<Vec<Row>> {
        let mut rows = self.rows(n, outer, graph)?;
        if !self.registry {
            for cell in rows.iter_mut().flat_map(|r| r.cells.values_mut()) {
                cell.sure = false;
            }
        }
        Ok(rows)
    }
    fn rows(&self, n: &Node, outer: &Row, graph: Option<usize>) -> Result<Vec<Row>> {
        let mut out = vec![];
        match &n.op {
            Op::Scan(page, atoms) => {
                // The compiler reads the page of a single predicate only for a
                // pattern with that predicate, and every used row of the page
                // has it. One check of the constant stands for all rows.
                let named = match (schema::named(*page), &atoms[1]) {
                    (Some(name), Atom::Param(i))
                        if self.registry && graph != Some(self.issuers.len()) =>
                    {
                        self.params[*i].id.enforce_equal(&self.iri(name).id)?;
                        true
                    }
                    // The compaction compared the predicate already.
                    _ => compacted(*page).is_some() && graph != Some(self.issuers.len()),
                };
                for (t, on) in self.triples(*page, graph) {
                    let mut row = Row::unit();
                    row.live = on.clone();
                    for (k, (a, x)) in atoms.iter().zip(&t.cells).enumerate() {
                        if k == 1 && named {
                            continue;
                        }
                        self.match_atom(&mut row, a, x, outer)?;
                    }
                    out.push(row);
                }
            }
            Op::Values(rows) => {
                for data in rows {
                    let mut row = Row::unit();
                    for (v, a) in data {
                        self.match_atom(&mut row, &Atom::Var(*v), &self.atom(a, outer), outer)?;
                    }
                    out.push(row);
                }
            }
            Op::Graph(name, child) => {
                let start = if matches!(name, Atom::Param(_)) {
                    self.issuers.len()
                } else {
                    0
                };
                for i in start..=self.issuers.len() {
                    let (live, x) = if let Some(slot) = self.issuers.get(i) {
                        (slot.live.clone(), self.graph_name(i))
                    } else {
                        (Bit::TRUE, self.iri(ISSUERS))
                    };
                    // A condition inside GRAPH applies only to matching, live graphs.
                    let mut masked;
                    let context = if self.conditions.on_operands() {
                        let mut candidate = Row::unit();
                        candidate.live = live.clone();
                        self.match_atom(&mut candidate, name, &x, outer)?;
                        masked = outer.clone();
                        masked.live &= &candidate.live;
                        &masked
                    } else {
                        outer
                    };
                    for mut row in self.eval(child, context, Some(i))? {
                        row.live &= &live;
                        self.match_atom(&mut row, name, &x, outer)?;
                        out.push(row);
                    }
                }
            }
            Op::Binary(op, a, b) => {
                let left = self.eval(a, outer, graph)?;
                let right = self.eval(b, outer, graph)?;
                if matches!(op, Binary::Union) {
                    let rows: Vec<_> = left.into_iter().chain(right).collect();
                    self.check_columns(n, &rows)?;
                    return Ok(rows);
                }
                out = self.join(op, left, &right, outer, graph)?;
            }
            Op::Filter(t, child) => {
                out = self.eval(child, outer, graph)?;
                self.filter(&mut out, t, outer, graph)?;
            }
            Op::Hide(v, excluded, child) => {
                out = self.eval(child, outer, graph)?;
                for row in &mut out {
                    let x = row.get(*v);
                    for p in excluded {
                        row.live &= x.id.is_neq(&self.atom(p, outer).id)?;
                    }
                    row.cells.remove(v);
                }
            }
            Op::Closure(..) => out = self.closure(n, outer, graph)?,
            Op::Order(keys, child) => {
                out = self.eval(child, outer, graph)?;
                self.order(&mut out, keys, child, outer, graph)?;
            }
            Op::Slice(start, end, quantity_page, child) => {
                let counted = matches!(
                    n.multiplicity,
                    super::Multiplicity::Window {
                        count_only: true,
                        ..
                    }
                );
                // Fuse the slice with the sort below it.
                let fused = match quantity_page {
                    // A projected cut guard checks all live candidates
                    // before discarding any, including hidden subqueries.
                    _ if counted || start >= end || child.ground_columns.get().is_some() => None,
                    scan if (*start, *end) == (0, 1) => self.first(child, *scan, outer, graph)?,
                    Some(scan) if *start != 0 || *end < child.bound => self
                        .refined(child, *scan, scan.refine, outer, graph)?
                        .map(|(mut rows, ranks)| {
                            for (row, rank) in rows.iter_mut().zip(ranks) {
                                order::window(row, &rank, *start, *end)?;
                            }
                            Ok(rows)
                        })
                        .transpose()?,
                    _ => None,
                };
                if let Some(rows) = fused {
                    out = rows;
                } else if counted {
                    out = self.eval(child, outer, graph)?;
                    order::count_slice(&mut out, *start, *end)?;
                } else {
                    out = self.eval(child, outer, graph)?;
                    // For inline input or identical tuples the rank pass
                    // already keeps the earlier occurrence. No term id
                    // supplies an ordering witness.
                    let keys = quantity_page
                        .map_or_else(|| vec![vec![]; out.len()], |key| self.scan_keys(key));
                    order::slice(
                        &mut out,
                        *start,
                        *end,
                        child.order().is_some(),
                        &keys,
                        250,
                        quantity_page.is_some_and(|key| key.refine),
                    )?;
                }
            }
            Op::Distinct(scan, child) => {
                // DISTINCT follows ORDER BY. A projected tuple inherits
                // its best rank even if a later projection dropped or
                // rebound the variable supplying the original key.
                let ordered = child.order().is_some();
                let mut rows = self.eval(child, outer, graph)?;
                if let Some(key) = scan {
                    self.rank_scan(&mut rows, *key)?;
                }
                for mut row in rows {
                    for prior in &mut out {
                        let duplicate =
                            &row.live & &prior.live & row.same(prior, n.schema.iter().copied())?;
                        if ordered {
                            let earlier = &duplicate & order::small_lt(&row.order, &prior.order)?;
                            prior.order = earlier.select(&row.order, &prior.order)?;
                        }
                        row.live &= !duplicate;
                    }
                    out.push(row);
                }
            }
            Op::Construct(items, child) => {
                // Slice solutions before deduplication. Only successful
                // template triples contribute tie keys. Fresh blank labels
                // are template constants here, never physical row indices.
                let (source, window) = match &child.op {
                    Op::Slice(start, end, key, a) => (a, Some((*start, *end, *key))),
                    _ => (child, None),
                };
                let mut solutions = self.eval(source, outer, graph)?;
                for (i, r) in solutions.iter().enumerate() {
                    for triple in items {
                        let mut row = Row::unit();
                        row.live = r.live.clone();
                        for (j, part) in triple.iter().enumerate() {
                            let x = match part {
                                Template::Value(a) => self.atom(a, r),
                                Template::Fresh(b) => self.fresh(32 + i * 128 + b),
                            };
                            row.live &= match j {
                                0 => x.is(IRI)? | x.is(BLANK)?,
                                1 => x.is(IRI)?,
                                _ => x.bound()?,
                            };
                            row.cells.insert(j, x);
                        }
                        out.push(row);
                    }
                }
                if let Some((start, end, key)) = window {
                    let keys = key
                        .map_or_else(|| vec![vec![]; solutions.len()], |key| self.scan_keys(key));
                    order::slice(
                        &mut solutions,
                        start,
                        end,
                        source.order().is_some(),
                        &keys,
                        250,
                        false,
                    )?;
                    for (i, row) in out.iter_mut().enumerate() {
                        row.live &= &solutions[i / items.len()].live;
                    }
                }
            }
            Op::Project(child) => {
                out = Self::project(self.eval(child, &Self::inner(outer), graph)?, n, outer)?;
            }
            Op::Extend(v, a, child) => {
                out = self.eval(child, outer, graph)?;
                for row in &mut out {
                    row.cells
                        .insert(*v, self.expr(a, &row.merge(outer)?, graph)?);
                }
            }
            Op::Group(keys, aggs, child) => {
                let rows = self.eval(child, outer, graph)?;
                let mut keep = vec![];
                for agg in aggs {
                    let mut errors = Vec::new();
                    let values = agg
                        .arg
                        .as_ref()
                        .map(|arg| {
                            rows.iter()
                                .map(|r| {
                                    if matches!(agg.name, F::Sum | F::Avg) {
                                        let (cell, error) =
                                            self.aggregate_operand(arg, r, graph)?;
                                        errors.push(error);
                                        Ok(cell)
                                    } else {
                                        self.expr(arg, r, graph)
                                    }
                                })
                                .collect::<Result<Vec<_>>>()
                        })
                        .transpose()?;
                    // A literal outside i64 is still an xsd:integer input
                    // for the total check, but gives SUM a decimal result.
                    let wide = if agg.name == F::Sum && agg.condition.get() == Some(&TotalRange) {
                        rows.iter()
                            .zip(values.as_deref().unwrap())
                            .map(|(r, x)| expressions::wide_integer(x, &r.live))
                            .collect::<Result<Vec<_>>>()?
                    } else {
                        vec![]
                    };
                    let mut distinct = vec![];
                    for (i, r) in rows.iter().enumerate() {
                        let mut first = Bit::TRUE;
                        if agg.distinct {
                            for (j, prior) in rows[..i].iter().enumerate() {
                                let same = if let Some(values) = &values {
                                    values[i].id.is_eq(&values[j].id)?
                                } else {
                                    r.same(prior, agg.solution.iter().copied())?
                                };
                                first &=
                                    !(&prior.live & same & r.same(prior, keys.iter().copied())?);
                            }
                        }
                        distinct.push(first);
                    }
                    keep.push((distinct, values, errors, wide));
                }
                // Rows i and j share a group when both are live and agree on
                // the keys. The relation is symmetric, so visit each pair
                // once. A dead row takes a first key that no cell can have.
                let first = keys
                    .iter()
                    .take(1)
                    .flat_map(|&v| rows.iter().enumerate().map(move |(i, r)| (i, r, v)))
                    .map(|(i, r, v)| r.live.select(&r.get(v).id, &self.dead(i as u64 + 1)))
                    .collect::<Result<Vec<_>>>()?;
                let mut pairs = vec![];
                for (i, key) in first.iter().enumerate() {
                    let mut line = vec![];
                    for j in 0..i {
                        let rest = rows[i].same(&rows[j], keys.iter().skip(1).copied())?;
                        line.push(key.is_eq(&first[j])? & rest);
                    }
                    pairs.push(line);
                }
                for i in 0..if keys.is_empty() { 1 } else { rows.len() } {
                    let mut row = Row::unit();
                    if !keys.is_empty() {
                        row.live = rows[i].live.clone();
                        for &v in keys {
                            row.cells.insert(v, rows[i].get(v));
                        }
                    }
                    let group = rows
                        .iter()
                        .enumerate()
                        .map(|(j, r)| {
                            if keys.is_empty() || i == j {
                                r.live.clone()
                            } else {
                                pairs[i.max(j)][i.min(j)].clone()
                            }
                        })
                        .collect::<Vec<_>>();
                    if i > 0 {
                        let earlier = group[..i]
                            .iter()
                            .fold(constant(0), |n, member| n + Wire::from(member.clone()));
                        row.live &= earlier.is_eq(&constant(0))?;
                    }
                    for (agg, (first, values, errors, wide)) in aggs.iter().zip(&keep) {
                        let cell =
                            self.aggregate(agg, values.as_deref(), &group, first, errors, wide)?;
                        row.cells.insert(agg.out, cell);
                    }
                    out.push(row);
                }
            }
        }
        // Propagate the evaluation mask through nested EXISTS plans.
        for row in &mut out {
            row.live &= &outer.live;
        }
        self.check_columns(n, &out)?;
        debug_assert!(out.len() <= n.bound);
        Ok(out)
    }
    fn check_columns(&self, n: &Node, rows: &[Row]) -> Result<()> {
        if let Some(columns) = n.ground_columns.get() {
            for row in rows {
                for &v in columns {
                    self.ground(&row.get(v), &row.live)?;
                }
            }
        }
        Ok(())
    }
    fn aggregate(
        &self,
        agg: &Aggregate,
        values: Option<&[Cell]>,
        group: &[Bit],
        first: &[Bit],
        errors: &[Bit],
        wide: &[Bit],
    ) -> Result<Cell> {
        let mut count = constant(0);
        let mut sum = constant(0);
        // Errors are fatal for SUM/AVG even when a preceding unbound
        // cell has the same empty identity under DISTINCT.
        let mut bad = errors
            .iter()
            .zip(group)
            .fold(Bit::FALSE, |bad, (error, member)| bad | (member & error));
        let mut decimal = Bit::FALSE;
        let mut integral_decimal = Bit::FALSE;
        let mut wide_integer = Bit::FALSE;
        if agg.name == F::Sample {
            let chosen = sample::first(group, first, values.expect("sample operand"))?;
            if agg.condition.get() == Some(&NoBlankKey) {
                self.ground(&chosen, &Bit::TRUE)?;
            }
            return Ok(chosen);
        }
        if let F::GroupConcat { separator } = &agg.name {
            let text = self.checked(
                ShortText,
                expressions::text::group(
                    values.expect("required operand"),
                    group,
                    first,
                    separator.as_deref().unwrap_or(" "),
                ),
            )?;
            return Ok(self.literal(text));
        }
        for (i, (in_group, unique)) in group.iter().zip(first).enumerate() {
            let mut on = in_group & unique;
            if let Some(values) = values {
                let x = values[i].clone();
                on &= x.bound()?;
                match agg.name {
                    F::Sum | F::Avg => {
                        bad |= &on & !x.numeric()?;
                        decimal |= &on & x.is(DEC)?;
                        integral_decimal |= &on & x.is(DEC_ZERO)?;
                        if let Some(w) = wide.get(i) {
                            wide_integer |= &on & w;
                        }
                        sum += (&on & x.numeric()?).select(&x.value, &constant(0))?;
                    }
                    _ => (),
                }
            }
            count += Wire::from(on);
        }
        match agg.name {
            // A sum of one bit for each row needs no range check.
            F::Count => Ok(self.literal(Cell::in_range(
                count * Fr::from(SCALE),
                Bit::FALSE,
                Bit::FALSE,
            )?)),
            F::Min | F::Max => self.extreme(agg, values.expect("extreme operand"), group, first),
            F::Sum | F::Avg => {
                let mut v = bad.select(&constant(0), &sum)?;
                let conditional = agg.condition.get() == Some(&TotalRange);
                if conditional {
                    let integer = !(&decimal | &integral_decimal);
                    self.checked(TotalRange, total(&v, &integer))?;
                    integral_decimal |= wide_integer;
                }
                if agg.name == F::Avg {
                    decimal = count.is_neq(&constant(0))?;
                    // AVG checks COUNT first. Even an all-error group
                    // contributes integer zero when no operand succeeded.
                    bad &= &decimal;
                    v = average(&v, &decimal.select(&count, &constant(1))?)?;
                }
                let zero_scale = integral_decimal & !&decimal;
                let number = if conditional && agg.name == F::Sum {
                    Cell::in_range(v, decimal, zero_scale)?
                } else {
                    Cell::number(v, decimal, zero_scale)?
                };
                Ok(self.literal(Cell::choose(&bad, &Cell::empty(), &number)?))
            }
            _ => unreachable!(),
        }
    }
    /// MIN or MAX. Among equal values a signed scan order or the order of the
    /// input decides, or else the identity of the term.
    fn extreme(
        &self,
        agg: &Aggregate,
        values: &[Cell],
        group: &[Bit],
        first: &[Bit],
    ) -> Result<Cell> {
        let keys = agg.quantity_page.map(|p| self.quantity_keys[&p].as_slice());
        let max = agg.name == F::Max;
        let mut live = vec![];
        let mut tuples = vec![];
        for (i, x) in values.iter().enumerate() {
            let on = &group[i] & &first[i] & x.bound()?;
            if agg.condition.get() == Some(&NoBlankKey) {
                self.ground(x, &on)?;
            }
            let mut tuple = vec![self.sort_key(x, &on)?];
            if let Some(keys) = keys {
                tuple.extend(keys[i].iter().cloned());
            }
            if keys.is_none() && !agg.encounter_ties || keys.is_some() && self.powers.is_some() {
                tuple.push(on.select(&self.bare(x), &constant(0))?);
            }
            if max {
                tuple.iter_mut().for_each(|w| *w = constant(0) - &*w);
            }
            live.push(on);
            tuples.push(tuple);
        }
        let mut best = Cell::empty();
        for (pick, x) in order::top(&live, &tuples, 250, max)?
            .into_iter()
            .zip(values)
        {
            let pick = Wire::from(pick);
            best.id += &pick * &x.id;
            best.kind += &pick * &x.kind;
            best.value += pick * &x.value;
        }
        Ok(best)
    }
}
// Check once per group, after applying liveness, binding and DISTINCT and
// before any AVG division. The physical row cap rules out field wraparound.
fn total(sum: &Wire, integer: &Bit) -> Result<()> {
    use super::bounds::OUTPUT_BITS;
    use ark_ff::Field;
    // Strict magnitude below 2^125. The biased lower endpoint is excluded.
    let shifted = sum + Fr::from(1u128 << OUTPUT_BITS);
    shifted.bounded_bits((OUTPUT_BITS + 1) as usize)?;
    Wire::from(shifted.is_eq(&constant(0))?).require_zero()?;
    // The unscaled integer must be exact and fit [-2^63, 2^63).
    let n = integer.select(sum, &constant(0))? * Fr::from(SCALE).inverse().expect("nonzero scale");
    (n + Fr::from(1u64 << 63)).bounded_bits(64)?;
    Ok(())
}
// Round to nearest at the fixed scale, ties away from zero. The divisor is
// a nonzero row count at most 8192. For m = abs(sum), constrain
// 0 <= 2m + d - 2qd < 2d, with bounded q and a bounded signed input.
fn average(sum: &Wire, d: &Wire) -> Result<Wire> {
    use ark_ff::{BigInteger, PrimeField};
    let bits = (sum + Fr::from(1u128 << 126)).bounded_bits(127)?;
    let positive = &bits[126];
    let m = positive.select(sum, &(constant(0) - sum))?;
    let small =
        |v: Fr| u128::from_le_bytes(v.into_bigint().to_bytes_le()[..16].try_into().unwrap());
    let quotient = || {
        let n = small(m.value()?);
        // An out-of-range witness has already failed the decomposition.
        // Still allow synthesis to finish without overflowing the hint.
        if n > 1 << 126 {
            return Ok(Fr::from(0));
        }
        let den = small(d.value()?).max(1);
        Ok(Fr::from((2 * n + den) / (2 * den)))
    };
    let cs = sum.cs().or(d.cs());
    let q = if cs.is_none() {
        Wire::Constant(quotient()?)
    } else {
        Wire::new_witness(cs, quotient)?
    };
    let _ = q.bounded_bits(126)?;
    let remainder = (&m + &m) + d - (&q + &q) * d;
    let _ = remainder.bounded_bits(14)?;
    let _ = (d + d - constant(1) - remainder).bounded_bits(14)?;
    positive.select(&q, &(constant(0) - &q))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;

    // Whether each evaluator accepts `a < b`, and what it then answers.
    fn less(a: [u64; 3], b: [u64; 3], live: bool) -> Option<bool> {
        let run = |cs: &Cs| -> Result<bool> {
            let cell = |raw: [u64; 3]| -> Result<Cell> {
                Ok(Cell {
                    id: alloc(cs, raw[0].into())?,
                    kind: alloc(cs, raw[1].into())?,
                    value: alloc(cs, raw[2].into())?,
                    sure: false,
                })
            };
            let live = alloc(cs, Fr::from(live))?.is_eq(&constant(1))?;
            cell(a)?
                .compare(&Comparison::Lt, &cell(b)?, &live)?
                .yes()
                .value()
        };
        let cs = ConstraintSystem::new_ref();
        let proved = run(&cs).ok().filter(|_| cs.is_satisfied().unwrap_or(false));
        assert_eq!(proved, run(&Cs::None).ok());
        proved
    }

    #[test]
    fn an_order_that_needs_the_rest_of_a_long_string_is_refused() {
        let [short, other] = [[100, STRING, 1], [101, STRING, 2]];
        assert_eq!(less(short, other, true), Some(true));
        let tagged = [104, LANG_BASE + 1, 1];
        for long in [[102, LONG, 0], [103, LANG_LONG, 0]] {
            for text in [short, tagged, [105, LONG, 0], [106, LANG_LONG, 0]] {
                for [a, b] in [[long, text], [text, long]] {
                    assert_eq!(less(a, b, true), None);
                    assert_eq!(less(a, b, false), Some(false));
                }
            }
            // An expression error, or an unbound operand.
            for free in [[107, INT, 3], [108, DATE, 3], [0, 0, 0]] {
                for [a, b] in [[long, free], [free, long]] {
                    assert_eq!(less(a, b, true), Some(false));
                }
            }
        }
    }
}
