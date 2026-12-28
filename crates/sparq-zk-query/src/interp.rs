//! Exact bounded table evaluation over supplied term cells.
//!
//! The credential adapter authenticates complete inputs before this reference
//! evaluator runs; the generated program checks them independently.

#[path = "interp_closed.rs"]
pub(crate) mod closed;

#[path = "interp_path.rs"]
mod path;

use crate::{plan::*, Error};
use oxrdf::Term;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

/// Canonical field word, big endian. The suite adapter owns its derivation.
pub type Word = [u8; 32];

const WIDE: crate::capacity::OpeningLimits = crate::capacity::OpeningProfile::Wide.limits();
const LEXICAL_BYTES: usize = WIDE.object as usize;
const DATATYPE_BYTES: usize = WIDE.datatype as usize;
const OPENING_BYTES: usize = LEXICAL_BYTES + DATATYPE_BYTES + WIDE.language as usize;

/// A bounded holder-side copy of the spelling used to produce an RDF identity.
/// The proof checks the preimage independently at each lexical read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Lexical {
    bytes: [u8; OPENING_BYTES],
    lengths: [u16; 3],
}

impl Default for Lexical {
    fn default() -> Self {
        Self {
            bytes: [0; OPENING_BYTES],
            lengths: [0; 3],
        }
    }
}

impl std::fmt::Debug for Lexical {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Lexical(..)")
    }
}

impl Lexical {
    pub(crate) fn spellings(term: &Term) -> [&str; 3] {
        match term {
            Term::NamedNode(n) => [n.as_str(), "", ""],
            Term::BlankNode(b) => [b.as_str(), "", ""],
            Term::Literal(l) => [l.value(), l.datatype().as_str(), l.language().unwrap_or("")],
            _ => ["", "", ""],
        }
    }

    const LIMITS: [usize; 3] = [LEXICAL_BYTES, DATATYPE_BYTES, WIDE.language as usize];

    pub(crate) fn fits(term: &Term) -> bool {
        Self::spellings(term)
            .iter()
            .zip(Self::LIMITS)
            .all(|(part, limit)| part.len() <= limit)
    }

    pub(crate) fn new(term: &Term) -> Self {
        // Keep the same bounded backing. A computed decimal can need a
        // leading zero and a sign in addition to its source's precision.
        // Its short datatype leaves room even at the widest input profile.
        let mut out = Self::default();
        let mut start = 0;
        let [text, dt, lang] = Self::spellings(term);
        for (i, text) in [dt, lang, text].into_iter().enumerate() {
            let end = start + text.len();
            if end <= OPENING_BYTES {
                out.bytes[start..end].copy_from_slice(text.as_bytes());
                out.lengths[i] = text.len() as u16;
                start = end;
            }
        }
        out
    }

    pub(crate) fn parts(&self) -> [&str; 3] {
        let mut start = 0;
        let [dt, lang, text] = self.lengths.map(|n| {
            let end = start + n as usize;
            let part = std::str::from_utf8(&self.bytes[start..end]).expect("UTF-8 term");
            start = end;
            part
        });
        [text, dt, lang]
    }

    /// A candidate only. Callers compare the re-encoding with the complete cell.
    pub(crate) fn term(&self, kind: u8) -> Option<Term> {
        use oxrdf::{Literal, NamedNode};
        let [text, datatype, language] = self.parts();
        Some(match kind {
            1 => NamedNode::new(text).ok()?.into(),
            3 if language.is_empty() => {
                Literal::new_typed_literal(text, NamedNode::new(datatype).ok()?).into()
            }
            3 => Literal::new_language_tagged_literal(text, language)
                .ok()?
                .into(),
            _ => return None,
        })
    }
}

/// The term-cell contract, including the credential scope of a blank node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub bound: bool,
    pub kind: u8,
    /// Authenticated key-independent RDF identity, or a result-local blank label.
    pub enc: Word,
    pub key_class: u8,
    pub key: Word,
    pub dt: Word,
    pub lang: Word,
    pub scope: u32,
    /// Holder-only preimage for lexical consumers. Never serialized in a table.
    pub opening: Lexical,
}

#[cfg(test)]
thread_local! {
    pub(crate) static SAME_TERM_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Cell {
    pub(crate) fn lexical<'a>(&'a self, derived: &'a crate::lexical::Terms) -> &'a str {
        match derived.get(*self) {
            Some(Term::Literal(l)) => l.value(),
            Some(Term::NamedNode(n)) => n.as_str(),
            _ => self.opening.parts()[0],
        }
    }

    // Raw blank labels, including synthetic graph identities, never
    // participate in a lexical proof.
    pub(crate) fn without_label(self) -> Self {
        if self.kind == 2 {
            Self::default()
        } else {
            self
        }
    }

    /// The operands with which GROUP_CONCAT has a value.
    pub(crate) fn string_literal(&self) -> bool {
        self.bound
            && self.kind == 3
            && (self.dt == *STRING_DATATYPE || self.dt == *LANGUAGE_STRING_DATATYPE)
    }

    pub(crate) fn string_operand(self) -> Self {
        if self.bound && self.kind == 3 && self.dt == *STRING_DATATYPE {
            self
        } else {
            Self::default()
        }
    }

    // Resources and language-tagged strings compare by RDF identity even
    // when the other operand has a different supported literal family.
    pub(crate) fn identity_only(self) -> bool {
        matches!(self.kind, 1 | 2) || self.dt == *LANGUAGE_STRING_DATATYPE
    }

    fn scalar_word(self) -> u64 {
        u64::from_be_bytes(self.key[2..10].try_into().unwrap())
    }

    pub(crate) fn ieee(self) -> bool {
        FLOAT_BOOLEAN_DATATYPES[..2].contains(&self.dt)
    }

    // The suite sorts both IEEE widths by their exact binary64 image.
    // A decimal paired with binary32 must round directly to binary32.
    fn promoted(self, single: bool) -> Result<f64, Error> {
        if self.key_class == 2 {
            let word = self.scalar_word();
            let bits = if word >> 63 == 1 {
                word ^ (1 << 63)
            } else {
                !word
            };
            Ok(f64::from_bits(bits))
        } else {
            let mut payload = self.key;
            payload[1] = 0;
            let text = crate::interp_closed_group::key_lexical(payload, true)?;
            Ok(if single {
                f64::from(text.parse::<f32>().expect("decimal key"))
            } else {
                text.parse().expect("decimal key")
            })
        }
    }

    /// A `date` or `dateTime`, valid or not. A `dateTimeStamp` has no key
    /// that would separate the two.
    fn calendar(self) -> bool {
        self.dt == *DATE_DATATYPE || self.dt == *DATE_TIME_DATATYPE
    }

    fn number(self) -> bool {
        self.ieee() || self.dt == *DECIMAL_DATATYPE || INTEGER_DATATYPES.contains(&self.dt)
    }

    /// Belongs to a datatype for which the suite defines a key.
    pub(crate) fn typed(self) -> bool {
        self.number()
            || self.calendar()
            || self.dt == FLOAT_BOOLEAN_DATATYPES[2]
            || self.dt == *STRING_DATATYPE
    }

    pub fn same_term(self, other: Self) -> bool {
        #[cfg(test)]
        SAME_TERM_CHECKS.set(SAME_TERM_CHECKS.get() + 1);
        self.bound == other.bound
            && (!self.bound
                || (self.kind == other.kind && self.enc == other.enc && self.scope == other.scope))
    }

    // SCAN keeps the first position's payload and matches later positions by term identity.
    pub(crate) fn bind_scan_cell(&mut self, next: Self) -> bool {
        if self.bound {
            self.same_term(next)
        } else {
            *self = next;
            true
        }
    }

    pub(crate) fn identity(self) -> (bool, Word, u8, u32) {
        (self.bound, self.enc, self.kind, self.scope)
    }
    pub fn validate(self) -> Result<(), Error> {
        if !self.bound {
            if self != Self::default() {
                return Err(Error::Invalid("noncanonical unbound cell".into()));
            }
        } else if !(1..=3).contains(&self.kind) || (self.kind != 2 && self.scope != 0) {
            return Err(Error::Invalid("term kind or blank-node scope".into()));
        }
        // Canonical BN254 words, never host-side modular reduction.
        const MODULUS: Word = [
            0x30, 0x64, 0x4e, 0x72, 0xe1, 0x31, 0xa0, 0x29, 0xb8, 0x50, 0x45, 0xb6, 0x81, 0x81,
            0x58, 0x5d, 0x28, 0x33, 0xe8, 0x48, 0x79, 0xb9, 0x70, 0x91, 0x43, 0xe1, 0xf5, 0x93,
            0xf0, 0x00, 0x00, 0x01,
        ];
        if [self.enc, self.key, self.dt, self.lang]
            .iter()
            .any(|w| w >= &MODULUS)
        {
            return Err(Error::Invalid("noncanonical field word".into()));
        }
        Ok(())
    }
}

/// The suite supplies encodings for request constants; it never selects plan structure.
pub trait EncodeTerm {
    fn encode(&self, term: &Term) -> Result<Cell, Error>;
}

pub type Row = Vec<Cell>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultValue {
    Select {
        variables: Vec<String>,
        rows: Vec<Row>,
    },
    Ask(bool),
    Construct(Vec<Row>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    pub tables: Vec<Table>,
    pub result: ResultValue,
    /// Private label of each blank node: per released table cell, or per
    /// subject and object of a CONSTRUCT triple. Zero marks another cell.
    pub(crate) labels: Vec<Vec<u32>>,
    pub(crate) lexical: crate::lexical::Terms,
    /// Digest of the released canonical result for the authenticated statement.
    /// `Trace::release` sets it. It is zero before that.
    pub result_digest: Word,
}

impl Trace {
    /// Derive the public table for witness generation. For verification,
    /// use the released RDF answer and `Answer::encode_for_plan` instead.
    pub fn witness_result(&self, plan: &Plan) -> Result<ResultValue, Error> {
        plan.circuit_result(&self.result)
    }
}

/// A complete credential's cells, supplied in full to the opening contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialCells {
    pub quads: Vec<[Cell; 4]>,
}

/// Complete default and named views. Counts refer to signed input quads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dataset {
    pub(crate) quads: Vec<[Cell; 4]>,
    pub(crate) counts: Vec<usize>,
    pub(crate) graph_request: Option<Word>,
    pub(crate) issuer_graph: Option<Cell>,
    pub(crate) vocabulary: Vec<Term>,
}
impl Dataset {
    /// Attach the original RDF terms for functions that read lexical bytes.
    /// An opening is usable only for the cell with the matching identity.
    pub fn with_vocabulary(mut self, vocabulary: Vec<Term>) -> Self {
        self.vocabulary = vocabulary;
        self
    }

    pub fn quads(&self) -> &[[Cell; 4]] {
        &self.quads
    }
    pub fn credential_counts(&self) -> &[usize] {
        &self.counts
    }
}

/// Evaluate cells without a private RDF dictionary. A bound operand
/// requiring lexical bytes returns a missing RDF vocabulary error.
/// Use [`evaluate_with_vocabulary`] to supply those preimages.
pub fn evaluate(
    plan: &Plan,
    credentials: &[CredentialCells],
    encoder: &impl EncodeTerm,
) -> Result<Trace, Error> {
    evaluate_with_vocabulary(plan, credentials, encoder, vec![])
}

/// Evaluate supplied cells with the RDF preimages needed by lexical functions.
pub fn evaluate_with_vocabulary(
    plan: &Plan,
    credentials: &[CredentialCells],
    encoder: &impl EncodeTerm,
    vocabulary: Vec<Term>,
) -> Result<Trace, Error> {
    let counts = credentials
        .iter()
        .map(|c| c.quads.len())
        .collect::<Vec<_>>();
    plan.check_credential_counts(&counts)?;
    let mut dataset = vec![];
    for (credential_index, credential) in credentials.iter().enumerate() {
        for quad in &credential.quads {
            for cell in quad {
                cell.validate()?;
            }
            if quad[..3].iter().any(|c| !c.bound) || quad[0].kind == 3 || quad[1].kind != 1 {
                return Err(Error::Invalid("RDF triple positions".into()));
            }
            if quad[3].bound {
                return Err(Error::Unsupported("credential named graph".into()));
            }
            for c in &quad[..3] {
                if c.kind == 2 && c.scope != credential_index as u32 + 1 {
                    return Err(Error::Invalid("credential blank-node scope".into()));
                }
            }
            dataset.push(*quad);
        }
    }
    evaluate_dataset(
        plan,
        &Dataset {
            quads: dataset,
            counts,
            graph_request: None,
            issuer_graph: None,
            vocabulary,
        },
        encoder,
    )
}

/// Evaluate for holder proof preparation, with capacity details available to a local callback.
pub fn evaluate_for_holder(
    plan: &Plan,
    dataset: &Dataset,
    encoder: &impl EncodeTerm,
    on_capacity: impl FnOnce(&str),
) -> Result<Trace, Error> {
    evaluate_dataset(plan, dataset, encoder).map_err(|error| match error {
        Error::Capacity(reason) => {
            on_capacity(&reason);
            Error::EvaluationCapacity
        }
        other => other,
    })
}

/// Evaluate the complete method dataset; ordinary scans use its default merge.
pub fn evaluate_dataset(
    plan: &Plan,
    input_dataset: &Dataset,
    encoder: &impl EncodeTerm,
) -> Result<Trace, Error> {
    plan.check_credential_counts(&input_dataset.counts)?;
    plan.check_openings()?;
    let reads = plan.read_capacities()?;
    let params = parameter_cells(&plan.parameters, encoder)?;
    let mut lexical = crate::lexical::Terms::new(plan, &input_dataset.vocabulary, encoder)?;
    let mut dataset = vec![];
    for quad in &input_dataset.quads {
        for cell in quad {
            cell.validate()?;
        }
        if quad[..3].iter().any(|c| !c.bound) || quad[0].kind == 3 || quad[1].kind != 1 {
            return Err(Error::Invalid("RDF triple positions".into()));
        }
        if input_dataset
            .issuer_graph
            .is_some_and(|name| quad[3].same_term(name))
        {
            continue;
        }
        dataset.push(*quad);
    }
    let mut tables: Vec<Table> = vec![];
    for (index, node) in plan.nodes.iter().enumerate() {
        let input = |id: NodeId| &tables[id as usize].rows;
        let schema = |id: NodeId| &plan.nodes[id as usize].output.variables;
        let ceiling = if let Some(scans) = plan.member_scans.get(&index) {
            plan.quad_bound() * scans
        } else {
            plan.bounds.rows_per_table
        };
        let mut rows = match &node.operator {
            _ if reads[index].text.is_some() => reads[index]
                .text
                .as_ref()
                .unwrap()
                .evaluate(plan, &tables, &params, &lexical)?,
            Operator::Closed(op) => closed::evaluate(
                op,
                node,
                plan,
                &tables,
                &dataset,
                input_dataset,
                &params,
                &mut lexical,
            )?,
            Operator::Unit => vec![vec![]],
            Operator::Scan(pattern) => scan_rows(
                pattern,
                &node.output.variables,
                dataset.iter(),
                &params,
                None,
            ),
            Operator::Join(a, b) => {
                let mut rows = vec![];
                for left in input(*a) {
                    for right in input(*b) {
                        let mut row = vec![];
                        let mut compatible = true;
                        for v in &node.output.variables {
                            let l = lookup(schema(*a), left, *v);
                            let r = lookup(schema(*b), right, *v);
                            compatible &= !l.bound || !r.bound || l.same_term(r);
                            row.push(if l.bound { l } else { r });
                        }
                        if compatible {
                            rows.push(row);
                        }
                        if rows.len() > ceiling as usize {
                            return Err(Error::Capacity("join output".into()));
                        }
                    }
                }
                rows
            }
            Operator::Filter(a, e) => {
                let mut rows = vec![];
                for row in input(*a) {
                    let (value, error) = eval_opened(
                        e,
                        schema(*a),
                        row,
                        &params,
                        &plan.parameters,
                        Some(&lexical),
                    )?
                    .ebv()?;
                    if value && !error {
                        rows.push(row.clone());
                    }
                }
                rows
            }
            Operator::Project(a) => input(*a)
                .iter()
                .map(|r| {
                    node.output
                        .variables
                        .iter()
                        .map(|v| lookup(schema(*a), r, *v))
                        .collect()
                })
                .collect(),
            Operator::Ordered {
                input: a,
                keys,
                distinct,
                offset,
                limit,
            } => {
                let mut seen = BTreeSet::new();
                let index = |p: ParameterId| match plan.parameters[p as usize] {
                    Parameter::Index(n) => n as usize,
                    _ => unreachable!("index parameter"),
                };
                let order = crate::value_order::permutation(
                    input(*a),
                    schema(*a),
                    &node.output.variables,
                    keys,
                    &lexical,
                )?;
                order
                    .into_iter()
                    .map(|i| {
                        node.output
                            .variables
                            .iter()
                            .map(|v| lookup(schema(*a), &input(*a)[i], *v))
                            .collect::<Row>()
                    })
                    .filter(|r| !distinct || seen.insert(row_key(r)))
                    .skip(index(*offset))
                    .take(limit.map(index).unwrap_or(usize::MAX))
                    .collect()
            }
            Operator::Distinct(a) => {
                let mut seen = BTreeSet::new();
                input(*a)
                    .iter()
                    .filter(|r| seen.insert(row_key(r)))
                    .cloned()
                    .collect()
            }
            Operator::Slice {
                input: a,
                offset,
                limit,
            } => {
                let index = |p: ParameterId| match plan.parameters[p as usize] {
                    Parameter::Index(n) => n as usize,
                    _ => unreachable!("index parameter"),
                };
                input(*a)
                    .iter()
                    .skip(index(*offset))
                    .take(limit.map(index).unwrap_or(usize::MAX))
                    .cloned()
                    .collect()
            }
            Operator::Values(rows) => values(rows, &params),
            Operator::Concat {
                input: a,
                groups,
                keys,
                column,
                distinct,
                separator,
            } => {
                let (members, order) =
                    concat_members(plan, *a, input(*a), &params, *column, &lexical);
                let mut result = Vec::new();
                for group in input(*groups) {
                    let mut seen = BTreeSet::new();
                    let mut strings = Vec::new();
                    let mut invalid = false;
                    for &i in &order {
                        let row = &members[i];
                        let cell = &row[*column];
                        let mut key = keys.iter().zip(group);
                        if key.all(|(&k, g)| row[k].same_term(*g))
                            && (!distinct || seen.insert(cell.identity()))
                        {
                            // An unbound value or another term is an error.
                            invalid |= !cell.string_literal();
                            strings.push(cell.lexical(&lexical));
                        }
                    }
                    let mut row = group.clone();
                    row.push(if invalid {
                        Cell::default()
                    } else {
                        let term =
                            oxrdf::Literal::new_simple_literal(strings.join(separator)).into();
                        let cell = encoder.encode(&term)?;
                        lexical.derived.insert(cell.enc, term);
                        cell
                    });
                    result.push(row);
                }
                result
            }
        };
        if rows.len() > ceiling as usize {
            return Err(Error::Capacity("operator output".into()));
        }
        crate::plan_closed::check_row_bound(node, rows.len())?;
        if node.output.order == CanonicalOrder::TermEncoding {
            rows.sort_by_key(|r| row_key(r));
        }
        tables.push(Table { rows });
    }
    let output = tables[plan.result as usize].rows.clone();
    let mut labels = plan
        .label_shape()
        .map_or(vec![], |[rows, width]| vec![vec![0; width]; rows]);
    let result = match plan.form {
        ResultForm::Construct => crate::construct::evaluate(plan, output, &params, &mut labels),
        ResultForm::Ask => ResultValue::Ask(!output.is_empty()),
        ResultForm::Select => ResultValue::Select {
            variables: plan
                .released_variables()
                .iter()
                .map(|&v| plan.variable_names[v as usize].clone())
                .collect(),
            rows: {
                let source = match &plan.nodes[plan.result as usize].operator {
                    Operator::Distinct(input) if plan.released_set() => {
                        &tables[*input as usize].rows
                    }
                    _ => &output,
                };
                let identities = number_blanks(source, &mut labels);
                release_rows(output, &identities, plan, &params, &lexical)?
            },
        },
    };
    let mut trace = Trace {
        tables,
        result,
        labels,
        lexical,
        result_digest: [0; 32],
    };
    trace.place_released_set(plan)?;
    Ok(trace)
}

/// Number the blank nodes by first appearance and fill the label witness.
fn number_blanks(rows: &[Row], labels: &mut [Vec<u32>]) -> BTreeMap<(Word, u32), u32> {
    let mut identities = BTreeMap::new();
    for (r, row) in rows.iter().enumerate() {
        for (v, c) in row
            .iter()
            .enumerate()
            .filter(|(_, c)| c.bound && c.kind == 2)
        {
            let next = identities.len() as u32 + 1;
            let label = *identities.entry((c.enc, c.scope)).or_insert(next);
            // A sequence and a ground program have no label witness.
            if let Some(hint) = labels.get_mut(r) {
                hint[v] = label;
            }
        }
    }
    identities
}

fn values(rows: &[Vec<Option<ParameterId>>], params: &[Option<Cell>]) -> Vec<Row> {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|p| {
                    p.map_or(Cell::default(), |p| {
                        params[p as usize].expect("term parameter")
                    })
                })
                .collect()
        })
        .collect()
}

/// Preserve direct public VALUES order. In a private bag, equal lexical
/// forms contribute identical bytes regardless of their relative order.
pub(crate) fn concat_members<'a>(
    plan: &Plan,
    input: NodeId,
    rows: &'a [Row],
    params: &[Option<Cell>],
    column: usize,
    derived: &crate::lexical::Terms,
) -> (std::borrow::Cow<'a, [Row]>, Vec<usize>) {
    let mut order: Vec<_> = (0..rows.len()).collect();
    if let Operator::Values(bindings) = &plan.nodes[input as usize].operator {
        (values(bindings, params).into(), order)
    } else {
        order.sort_by_key(|&i| {
            let cell = &rows[i][column];
            if cell.string_literal() {
                cell.lexical(derived)
            } else {
                ""
            }
        });
        (rows.into(), order)
    }
}

pub(crate) fn parameter_cells(
    parameters: &[Parameter],
    encoder: &impl EncodeTerm,
) -> Result<Vec<Option<Cell>>, Error> {
    parameters
        .iter()
        .map(|p| match p {
            Parameter::Term(t) => encoder.encode(t).and_then(|c| {
                c.validate()?;
                if !c.bound || c.scope != 0 {
                    return Err(Error::Invalid("public constant".into()));
                }
                Ok(Some(c))
            }),
            Parameter::Index(_) => Ok(None),
        })
        .collect()
}

pub(crate) fn constant_ebv(expr: &Expr, parameters: &[Parameter]) -> Result<(bool, bool), Error> {
    let cells = parameter_cells(parameters, &crate::credential::SuiteEncoder)?;
    eval(expr, &[], &[], &cells, parameters)?.ebv()
}

fn scan_rows(
    pattern: &[Slot],
    variables: &[Var],
    dataset: impl IntoIterator<Item = impl AsRef<[Cell]>>,
    parameters: &[Option<Cell>],
    context: Option<(&[Var], Option<&[Cell]>)>,
) -> Vec<Row> {
    if context.is_some_and(|(_, row)| row.is_none()) {
        return vec![];
    }
    let mut rows = vec![];
    let mut seen = BTreeSet::new();
    for cells in dataset {
        let cells = cells.as_ref();
        let mut row = vec![Cell::default(); variables.len()];
        let mut matches = true;
        for (i, slot) in pattern.iter().enumerate() {
            match slot {
                Slot::Parameter(p) => {
                    matches &= cells[i].same_term(parameters[*p as usize].expect("term parameter"));
                }
                Slot::Variable(v) => {
                    let captured = context
                        .and_then(|(schema, row)| row.map(|row| lookup(schema, row, *v)))
                        .unwrap_or_default();
                    if captured.bound {
                        matches &= cells[i].same_term(captured);
                    } else {
                        let col = variables.iter().position(|x| x == v).expect("scan schema");
                        matches &= row[col].bind_scan_cell(cells[i]);
                    }
                }
            }
        }
        // Captured and constant slots fix the RDF terms absent from the row.
        if matches && seen.insert(row_key(&row)) {
            rows.push(row);
        }
    }
    rows
}

// Result blank nodes have presentation-local identities, independent of the
// credential-local identities used by joins in private operator tables.
fn release_rows(
    mut rows: Vec<Row>,
    labels: &BTreeMap<(Word, u32), u32>,
    plan: &Plan,
    params: &[Option<Cell>],
    terms: &crate::lexical::Terms,
) -> Result<Vec<Row>, Error> {
    for row in &mut rows {
        for c in row.iter_mut().filter(|c| c.bound && c.kind == 2) {
            *c = blank_label(labels[&(c.enc, c.scope)]);
        }
        if !plan.disclosure.bindings.is_empty() {
            *row = plan.expand_row(row, params, terms)?;
        }
        for c in row {
            *c = released_cell(*c);
        }
    }
    if plan.result_schema().order == CanonicalOrder::TermEncoding {
        rows.sort_by_key(|r| row_key(r));
    }
    Ok(rows)
}

/// CIRC-13 numbers the released label b<j> as j + 1.
pub(crate) fn blank_label(label: u32) -> Cell {
    Cell {
        bound: true,
        kind: 2,
        enc: crate::statement::number(label.into()),
        ..Cell::default()
    }
}

// A released RDF term carries identity and RDF metadata, with no value-key claim.
pub(crate) fn released_cell(mut cell: Cell) -> Cell {
    cell.key_class = 0;
    cell.key = [0; 32];
    cell
}

pub(crate) fn row_key(row: &[Cell]) -> Vec<(bool, Word, u8, u32)> {
    row.iter().map(|c| c.identity()).collect()
}
pub(crate) fn lookup(schema: &[Var], row: &[Cell], v: Var) -> Cell {
    *lookup_ref(schema, row, v)
}

fn lookup_ref<'a>(schema: &[Var], row: &'a [Cell], v: Var) -> &'a Cell {
    static UNBOUND: LazyLock<Cell> = LazyLock::new(Cell::default);
    schema
        .iter()
        .position(|&a| a == v)
        .map_or_else(|| &*UNBOUND, |i| &row[i])
}

// Keep recursive expression values small even for a wide lexical opening.
#[derive(Clone, Copy)]
enum Value<'a> {
    Term(&'a Cell),
    Boolean(bool, bool),
}
impl Value<'_> {
    fn cell(self) -> Result<Cell, Error> {
        match self {
            Self::Term(c) => Ok(*c),
            Self::Boolean(_, true) => Ok(Cell::default()),
            Self::Boolean(value, false) => {
                crate::credential::SuiteEncoder.encode(&oxrdf::Literal::from(value).into())
            }
        }
    }

    fn ebv(self) -> Result<(bool, bool), Error> {
        Ok(match self {
            Self::Boolean(v, e) => (v, e),
            Self::Term(c) if !c.bound || c.kind != 3 => (false, true),
            Self::Term(c) => match c.key_class {
                0 if c.dt == *LANGUAGE_STRING_DATATYPE => {
                    return Err(Error::Unsupported(
                        "language-tagged effective boolean value".into(),
                    ));
                }
                0 if INTEGER_DATATYPES.contains(&c.dt)
                    || c.dt == *DECIMAL_DATATYPE
                    || FLOAT_BOOLEAN_DATATYPES.contains(&c.dt) =>
                {
                    (false, false)
                }
                1 => {
                    // A checked key represents zero exactly at the biased origin.
                    let mut zero = [0; 32];
                    zero[1] = 1;
                    zero[2] = 0x80;
                    (c.key != zero, false)
                }
                5 | 6 => {
                    let mut zero = [0; 32];
                    zero[1] = c.key_class;
                    (c.key != zero, false)
                }
                7 => (true, false),
                2 => (c.scalar_word() != 1 << 63, false),
                0x7f if c.ieee() => (false, false),
                // An exact value without a compact key is never zero.
                0x7f if c.number() => (true, false),
                _ => (false, true),
            },
        })
    }
}

fn datatype_id(iri: &[u8]) -> Word {
    sparq_merkle_suite::poseidon::field_bytes(sparq_merkle_suite::poseidon::hash_bytes(
        sparq_merkle_suite::poseidon::DATATYPE_DOMAIN,
        iri,
    ))
}
static STRING_DATATYPE: LazyLock<Word> = LazyLock::new(|| xsd_datatype("string"));
pub(crate) static LANGUAGE_STRING_DATATYPE: LazyLock<Word> =
    LazyLock::new(|| datatype_id(b"http://www.w3.org/1999/02/22-rdf-syntax-ns#langString"));
fn xsd_datatype(name: &str) -> Word {
    datatype_id(format!("http://www.w3.org/2001/XMLSchema#{name}").as_bytes())
}
pub(crate) static DECIMAL_DATATYPE: LazyLock<Word> = LazyLock::new(|| xsd_datatype("decimal"));
pub(crate) static DATE_DATATYPE: LazyLock<Word> = LazyLock::new(|| xsd_datatype("date"));
static DATE_TIME_DATATYPE: LazyLock<Word> = LazyLock::new(|| xsd_datatype("dateTime"));
pub(crate) static STAMP_DATATYPE: LazyLock<Word> = LazyLock::new(|| xsd_datatype("dateTimeStamp"));
pub(crate) static INTEGER_DATATYPES: LazyLock<[Word; 13]> = LazyLock::new(|| {
    [
        "integer",
        "nonPositiveInteger",
        "negativeInteger",
        "long",
        "int",
        "short",
        "byte",
        "nonNegativeInteger",
        "unsignedLong",
        "unsignedInt",
        "unsignedShort",
        "unsignedByte",
        "positiveInteger",
    ]
    .map(xsd_datatype)
});
static FLOAT_BOOLEAN_DATATYPES: LazyLock<[Word; 3]> =
    LazyLock::new(|| ["double", "float", "boolean"].map(xsd_datatype));
fn string_cell(cell: Cell) -> bool {
    cell.kind == 3 && matches!(cell.key_class, 6 | 7)
}

// A member of a list uses exactly the same value relation as a binary
// comparison. Lowering supplies the spelling of every term whose key cannot
// decide the result, so a missing dictionary is a fault in the plan.
fn compare(
    op: Compare,
    a: Value<'_>,
    b: Value<'_>,
    terms: Option<&crate::lexical::Terms>,
) -> Result<Value<'static>, Error> {
    let (a, b) = match (a, b) {
        (Value::Term(a), Value::Term(b)) => (*a, *b),
        (Value::Boolean(a, ae), Value::Boolean(b, be)) => {
            return Ok(Value::Boolean(
                match op {
                    Compare::Equal => a == b,
                    Compare::Less => !a && b,
                    Compare::LessOrEqual => !a || b,
                    Compare::Greater => a && !b,
                    Compare::GreaterOrEqual => a || !b,
                },
                ae || be,
            ))
        }
        _ => (a.cell()?, b.cell()?),
    };
    if !a.bound || !b.bound {
        return Ok(Value::Boolean(false, true));
    }
    if a.kind != 3 || b.kind != 3 {
        let equal = op == Compare::Equal;
        return Ok(Value::Boolean(equal && a.same_term(b), !equal));
    }
    let nan = |c: Cell| c.key_class == 0x7f && c.ieee();
    if op == Compare::Equal && a.same_term(b) {
        return Ok(Value::Boolean(!nan(a), false));
    }
    // Plain strings are equal exactly when the terms are, whatever the key.
    if op == Compare::Equal && a.dt == *STRING_DATATYPE && b.dt == *STRING_DATATYPE {
        return Ok(Value::Boolean(false, false));
    }
    if crate::openings::cells_need_lexical(op, &a, &b) {
        let Some(terms) = terms else {
            // Without openings, the plan admits a keyless pair of one
            // datatype only outside the schema namespace. Such a pair has no
            // comparison, whatever its spelling.
            let foreign = |c: Cell| c.key_class == 0 && !c.typed();
            return if foreign(a) && a.dt != *LANGUAGE_STRING_DATATYPE && a.dt != *STAMP_DATATYPE {
                Ok(Value::Boolean(false, true))
            } else {
                Err(Error::Unsupported("lexical comparison".into()))
            };
        };
        let result =
            crate::numeric::direct(op, terms.required_source(a)?, terms.required_source(b)?)?;
        return Ok(Value::Boolean(result.unwrap_or(false), result.is_none()));
    }
    Ok(compare_keys(op, a, b)?.map_or(Value::Boolean(false, true), |v| Value::Boolean(v, false)))
}

// Distinct literals whose families are decided by the checked cells. `None`
// is a type error. Unequal families are false only where the value spaces are
// known to be disjoint: language-tagged strings, and dates against instants.
fn compare_keys(op: Compare, a: Cell, b: Cell) -> Result<Option<bool>, Error> {
    let equal = op == Compare::Equal;
    if string_cell(a) && string_cell(b) {
        // On equal payloads a prefix necessarily continues beyond the
        // short string, including when the next byte is NUL.
        let order = a.key[2..]
            .cmp(&b.key[2..])
            .then(a.key_class.cmp(&b.key_class));
        return Ok(Some(!equal && crate::numeric::relation(op, order)));
    }
    let tagged = |c: Cell| c.dt == *LANGUAGE_STRING_DATATYPE;
    if tagged(a) || tagged(b) {
        let ill_typed = |c: Cell| c.key_class == 0 && c.calendar();
        return Ok((equal && !ill_typed(a) && !ill_typed(b)).then_some(false));
    }
    if a.calendar() && b.calendar() {
        if a.key_class == 0 || b.key_class == 0 {
            return Ok(None);
        }
        if (a.dt == *DATE_DATATYPE) != (b.dt == *DATE_DATATYPE) {
            return Ok(equal.then_some(false));
        }
        if a.key_class != b.key_class {
            let (x, y) = (a.scalar_word(), b.scalar_word());
            let ambiguous = x.abs_diff(y) <= 14 * 60 * 60 * 1000;
            return Ok((!ambiguous).then(|| crate::numeric::relation(op, x.cmp(&y))));
        }
        return Ok(Some(crate::numeric::relation(op, a.key.cmp(&b.key))));
    }
    let numeric = |c: Cell| c.key_class != 0 && c.number();
    if numeric(a) && numeric(b) {
        if a.key_class == 0x7f || b.key_class == 0x7f {
            // A NaN is unordered. A distinct exact value without a compact
            // key differs from every compact one.
            return Ok(Some(false));
        }
        if a.key_class != b.key_class {
            let single = (if a.key_class == 2 { a } else { b }).dt == FLOAT_BOOLEAN_DATATYPES[1];
            let order = a.promoted(single)?.partial_cmp(&b.promoted(single)?);
            return Ok(Some(order.is_some_and(|o| crate::numeric::relation(op, o))));
        }
        return Ok(Some(crate::numeric::relation(op, a.key.cmp(&b.key))));
    }
    Ok((a.key_class == 5 && b.key_class == 5)
        .then(|| crate::numeric::relation(op, a.key.cmp(&b.key))))
}

impl crate::plan_reads::TextFilter {
    fn evaluate(
        &self,
        plan: &Plan,
        tables: &[Table],
        params: &[Option<Cell>],
        computed: &crate::lexical::Terms,
    ) -> Result<Vec<Row>, Error> {
        use crate::plan_reads::{TextOperand, TextStep as S};
        let schema = &plan.nodes[self.input as usize].output.variables;
        let mut result = Vec::new();
        for (index, row) in tables[self.input as usize].rows.iter().enumerate() {
            let cell = |operand| match self.operands[operand] {
                TextOperand::Column(c) => row.get(c).copied().unwrap_or_default(),
                TextOperand::Parameter(p) => params[p as usize].expect("term parameter"),
            };
            let mut values: Vec<(bool, bool)> = Vec::with_capacity(self.steps.len());
            for step in &self.steps {
                let test = match *step {
                    S::Ordinary(ref p) => closed::Predicates {
                        params,
                        tables,
                        plan,
                        terms: Some(computed),
                    }
                    .value(p, index, schema, row)?,
                    S::Not(a) => (!values[a].0, values[a].1),
                    S::And(a, b) | S::Or(a, b) => {
                        logical(values[a], values[b], matches!(step, S::And(..)))
                    }
                    S::Compare(op, a, b) => {
                        let x = cell(a).string_operand();
                        let y = cell(b).string_operand();
                        let cmp = x.lexical(computed).cmp(y.lexical(computed));
                        let value = match op {
                            Compare::Less => cmp.is_lt(),
                            Compare::Greater => cmp.is_gt(),
                            Compare::LessOrEqual => cmp.is_le(),
                            Compare::GreaterOrEqual => cmp.is_ge(),
                            Compare::Equal => unreachable!("equality uses RDF identity"),
                        };
                        let valid = x.bound && y.bound;
                        (valid && value, !valid)
                    }
                };
                values.push(test);
            }
            if values.last() == Some(&(true, false)) {
                result.push(row.clone());
            }
        }
        Ok(result)
    }
}

fn logical((a, ae): (bool, bool), (b, be): (bool, bool), and: bool) -> (bool, bool) {
    if and {
        (a && b, (ae || be) && !(!a && !ae || !b && !be))
    } else {
        (a || b, (ae || be) && !(a && !ae || b && !be))
    }
}

fn eval<'a>(
    e: &Expr,
    schema: &[Var],
    row: &'a [Cell],
    params: &'a [Option<Cell>],
    public: &[Parameter],
) -> Result<Value<'a>, Error> {
    eval_opened(e, schema, row, params, public, None)
}

fn eval_opened<'a>(
    e: &Expr,
    schema: &[Var],
    row: &'a [Cell],
    params: &'a [Option<Cell>],
    public: &[Parameter],
    terms: Option<&crate::lexical::Terms>,
) -> Result<Value<'a>, Error> {
    let operand = |e| eval_opened(e, schema, row, params, public, terms);
    let compare = |op, a, b| compare(op, a, b, terms);
    Ok(match e {
        Expr::Term(slot) => Value::Term(match slot {
            Slot::Variable(v) => lookup_ref(schema, row, *v),
            Slot::Parameter(p) => params[*p as usize].as_ref().expect("term parameter"),
        }),
        Expr::Call(op, args) => {
            let a = operand(&args[0])?;
            let b = || operand(&args[1])?.cell();
            if *op == TermOp::If {
                let (yes, error) = a.ebv()?;
                if error {
                    Value::Boolean(false, true)
                } else {
                    operand(&args[if yes { 1 } else { 2 }])?
                }
            } else {
                let c = a.cell()?;
                match op {
                    TermOp::Bound => Value::Boolean(c.bound, false),
                    TermOp::Iri => Value::Boolean(c.kind == 1, !c.bound),
                    TermOp::Blank => Value::Boolean(c.kind == 2, !c.bound),
                    TermOp::Literal => Value::Boolean(c.kind == 3, !c.bound),
                    TermOp::Numeric => Value::Boolean(
                        c.kind == 3
                            && c.key_class != 0
                            && (INTEGER_DATATYPES.contains(&c.dt)
                                || c.dt == *DECIMAL_DATATYPE
                                || FLOAT_BOOLEAN_DATATYPES[..2].contains(&c.dt)),
                        !c.bound,
                    ),
                    TermOp::SameTerm | TermOp::Matches => {
                        let d = b()?;
                        Value::Boolean(
                            c.same_term(d),
                            *op == TermOp::SameTerm && !(c.bound && d.bound),
                        )
                    }
                    TermOp::Coalesce => {
                        if c.bound {
                            a
                        } else {
                            operand(&args[1])?
                        }
                    }
                    TermOp::If => unreachable!(),
                    _ => unreachable!("lexical operation outside Compute"),
                }
            }
        }
        Expr::Compare(op, a, b) => compare(*op, operand(a)?, operand(b)?)?,
        Expr::Not(a) => {
            let (v, e) = operand(a)?.ebv()?;
            Value::Boolean(!v, e)
        }
        Expr::And(a, b) | Expr::Or(a, b) => {
            let (a, ae) = operand(a)?.ebv()?;
            let (b, be) = operand(b)?.ebv()?;
            if matches!(e, Expr::And(..)) {
                Value::Boolean(a && b, (ae || be) && !(!a && !ae || !b && !be))
            } else {
                Value::Boolean(a || b, (ae || be) && !(a && !ae || b && !be))
            }
        }
        Expr::InList {
            value,
            start,
            count,
        } => {
            let Parameter::Index(count) = public[*count as usize] else {
                return Err(Error::Invalid("IN list length parameter".into()));
            };
            if count as usize > crate::plan::IN_CAPACITY {
                return Err(Error::Capacity("IN list".into()));
            }
            let a = operand(value)?;
            let mut matched = false;
            let mut error = false;
            for i in 0..count {
                let b = params[(*start + i) as usize]
                    .as_ref()
                    .ok_or_else(|| Error::Invalid("IN term parameter".into()))?;
                let (v, e) = compare(Compare::Equal, a, Value::Term(b))?.ebv()?;
                matched |= v && !e;
                error |= e;
            }
            Value::Boolean(matched, error && !matched)
        }
        Expr::In(a, bs) => {
            let a = operand(a)?;
            let mut matched = false;
            let mut error = false;
            for b in bs {
                let (v, e) = compare(Compare::Equal, a, operand(b)?)?.ebv()?;
                matched |= v && !e;
                error |= e;
            }
            Value::Boolean(matched, error && !matched)
        }
    })
}
