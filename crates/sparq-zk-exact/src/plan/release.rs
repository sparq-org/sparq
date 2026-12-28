//! Bind a canonical public bag by total cardinality and the occurrence count
//! of every distinct released row. No scan rank is part of the answer.
use super::promotion;
use super::{
    eval::{alloc, BoundedField},
    Construct, Database, Program,
};
use crate::{pq::credential::Tree, r1cs::*, relation::Slot, Error, Result};
use ark_bn254::Fr;
use ark_ff::{BigInteger, Field, PrimeField};
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::Result as Synth;
use oxrdf::{BlankNode, Literal, NamedNode, Term};
use serde_json::{json, Value};
use sparq_merkle_suite::columns::table::*;
use std::collections::BTreeMap;

const LABELS: usize = 5;
// The run word keeps its count or step below this bit position.
const KIND_SHIFT: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Select {
    pub variables: Vec<String>,
    pub rows: Vec<Vec<Option<Term>>>,
}
fn json_term(t: &Term) -> Value {
    match t {
        Term::NamedNode(i) => json!({"type":"uri","value":i.as_str()}),
        Term::BlankNode(b) => json!({"type":"bnode","value":b.as_str()}),
        Term::Literal(l) => {
            let mut obj = json!({"type":"literal","value":l.value()});
            if let Some(lang) = l.language() {
                obj["xml:lang"] = lang.into();
            } else if l.datatype() != oxrdf::vocab::xsd::STRING {
                obj["datatype"] = l.datatype().as_str().into();
            }
            obj
        }
        Term::Triple(_) => Value::Null,
    }
}
fn decode_term(v: &Value) -> Result<Term> {
    let s = v["value"].as_str().ok_or(Error::Encoding)?;
    match v["type"].as_str() {
        Some("uri") => Ok(NamedNode::new(s).map_err(|_| Error::Encoding)?.into()),
        Some("bnode") => Ok(BlankNode::new(s).map_err(|_| Error::Encoding)?.into()),
        Some("literal") => Ok(if let Some(lang) = v["xml:lang"].as_str() {
            Literal::new_language_tagged_literal(s, lang).map_err(|_| Error::Encoding)?
        } else if let Some(dt) = v["datatype"].as_str() {
            Literal::new_typed_literal(s, NamedNode::new(dt).map_err(|_| Error::Encoding)?)
        } else {
            Literal::new_simple_literal(s)
        }
        .into()),
        _ => Err(Error::Encoding),
    }
}
fn binding(names: &[String], row: &[Option<Term>]) -> Value {
    Value::Object(
        names
            .iter()
            .zip(row)
            .filter_map(|(name, t)| Some((name.clone(), json_term(t.as_ref()?))))
            .collect(),
    )
}
impl Select {
    pub fn json(&self) -> Value {
        let rows = self
            .rows
            .iter()
            .map(|row| binding(&self.variables, row))
            .collect::<Vec<_>>();
        json!({"head":{"vars":self.variables},"results":{"bindings":rows}})
    }
    pub(crate) fn read(v: &Value) -> Result<Self> {
        let variables: Vec<String> =
            serde_json::from_value(v["head"]["vars"].clone()).map_err(|_| Error::Encoding)?;
        let bindings = v["results"]["bindings"].as_array().ok_or(Error::Encoding)?;
        if variables.len() > 16 || bindings.len() > 256 {
            return Err(Error::Capacity);
        }
        let rows = bindings
            .iter()
            .map(|row| {
                variables
                    .iter()
                    .map(|key| row.get(key).map(decode_term).transpose())
                    .collect()
            })
            .collect::<Result<_>>()?;
        let s = Self { variables, rows };
        if s.json() != *v {
            return Err(Error::Encoding);
        }
        Ok(s)
    }
    // Minimize within blank-only ties. Then issue b0, b1, ... by first
    // occurrence in row/column order. The mapping stays in the witness.
    fn canonical(&self, ranks: &[Fr], tie: Tie) -> Result<(Self, Vec<BlankNode>, Vec<usize>)> {
        let mut names = vec![];
        for t in self.rows.iter().flatten().flatten() {
            if let Term::BlankNode(b) = t {
                if !names.contains(b) {
                    names.push(b.clone());
                }
            }
        }
        let mut best = None;
        // With at most one blank per row, each label is completely
        // characterized by the multiset of its remaining cells and ranks.
        // Equal signatures are interchangeable. This avoids factorial work
        // for a projected column of pairwise distinct blank nodes.
        let independent = names.len() > LABELS;
        if independent {
            if self.rows.iter().any(|row| {
                row.iter()
                    .flatten()
                    .filter(|t| matches!(t, Term::BlankNode(_)))
                    .count()
                    > 1
            }) {
                return Err(Error::Capacity);
            }
            names.sort_by_cached_key(|b| {
                let mut key = self
                    .rows
                    .iter()
                    .zip(ranks)
                    .filter(|(r, _)| {
                        r.iter()
                            .flatten()
                            .any(|t| matches!(t,Term::BlankNode(v) if v==b))
                    })
                    .map(|(r, k)| (*k, term_order(r, tie)))
                    .collect::<Vec<_>>();
                key.sort();
                key
            });
        }
        let start = if independent { names.len() } else { 0 };
        permutations(&mut names, start, &mut |perm| {
            let mut indices = (0..self.rows.len()).collect::<Vec<_>>();
            indices.sort_by_cached_key(|&i| {
                let row = &self.rows[i];
                let blanks = row
                    .iter()
                    .filter_map(|x| match x {
                        Some(Term::BlankNode(b)) => perm.iter().position(|p| p == b),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                (ranks[i], term_order(row, tie), blanks)
            });
            let mut candidate = self.clone();
            let mut labels = vec![];
            for (row, &i) in candidate.rows.iter_mut().zip(&indices) {
                row.clone_from(&self.rows[i]);
                for cell in row.iter_mut().flatten() {
                    if let Term::BlankNode(b) = cell {
                        if !labels.contains(b) {
                            labels.push(b.clone());
                        }
                        let j = labels.iter().position(|x| x == b).unwrap();
                        *b = BlankNode::new_unchecked(format!("b{j}"));
                    }
                }
            }
            let key = crate::compact_json(&candidate.json());
            if best.as_ref().is_none_or(|(k, _, _, _)| &key < k) {
                best = Some((key, candidate, labels, indices));
            }
        });
        let (_, result, map, indices) = best.unwrap();
        Ok((result, map, indices))
    }
}
#[derive(Clone, Copy)]
enum Tie {
    Spelling,
    Object(usize),
    Ranked,
}

#[derive(PartialOrd, Ord, PartialEq, Eq)]
enum OrderKey {
    Unbound,
    Blank(usize),
    Iri(String),
    Literal(Option<u32>, String),
}

fn term_order(row: &[Option<Term>], tie: Tie) -> Vec<OrderKey> {
    // Primary ties either have complete ranks, or one direct
    // object column determines their public encounter order.
    let cells = match tie {
        Tie::Ranked => return Vec::new(),
        Tie::Object(i) => &row[i..=i],
        Tie::Spelling => row,
    };
    cells
        .iter()
        .map(|cell| match cell {
            None => OrderKey::Unbound,
            Some(Term::BlankNode(_)) => OrderKey::Blank(0),
            // The compact dictionary interns raw IRIs before scanning
            // triples. A closing '>' would reverse prefix-related IRIs.
            Some(Term::NamedNode(iri)) if matches!(tie, Tie::Object(_)) => {
                OrderKey::Iri(iri.as_str().to_owned())
            }
            Some(t @ Term::NamedNode(_)) => OrderKey::Iri(t.to_string()),
            Some(Term::Literal(l)) if matches!(tie, Tie::Object(_)) => {
                // The compact predicate index visits dictionary objects
                // in spelling order, then canonical inline integers.
                let inline = l
                    .value()
                    .parse::<i64>()
                    .ok()
                    .filter(|i| {
                        l.datatype() == oxrdf::vocab::xsd::INTEGER && i.to_string() == l.value()
                    })
                    .and_then(sparq_core::dict::inline_id_of_int);
                OrderKey::Literal(inline, l.to_string())
            }
            Some(t) => OrderKey::Literal(None, t.to_string()),
        })
        .collect()
}
fn permutations(a: &mut [BlankNode], i: usize, f: &mut impl FnMut(&[BlankNode])) {
    if i == a.len() {
        f(a);
        return;
    }
    for j in i..a.len() {
        a.swap(i, j);
        permutations(a, i + 1, f);
        a.swap(i, j);
    }
}

#[derive(Clone, Default)]
pub(crate) struct Release {
    pub select: Option<Select>,
    pub graph: Option<Construct>,
    pub positions: Vec<Fr>,
    pub words: Vec<Fr>,
    pub labels: Vec<Fr>,
}
impl Program {
    fn run_width(&self) -> usize {
        if let Some(resolver) = &self.resolver {
            1 + resolver.width()
        } else if self.product.is_some() {
            4 // cardinality, result family, inclusive lower and upper bounds
        } else {
            1 + self.output.len() * self.cell_width()
        }
    }
    // The relation lines each live row up with one released row. Only a
    // resolver or a product matches many rows with one released run.
    fn aligned(&self) -> bool {
        self.resolver.is_none() && self.product.is_none()
    }
    // Whether each released identity has the kind and the value of its term
    // beside it. Over several credentials joins compare all three words, so a
    // released term has to stand for all three as well.
    fn whole(&self) -> bool {
        self.slots > 1 && self.aligned() && self.text.is_none()
    }
    fn cell_width(&self) -> usize {
        if self.whole() {
            3
        } else {
            1
        }
    }
    // Whether the first word of each run also carries one bit per column,
    // set when the released term is an IRI. Text images have one family.
    fn kinds(&self) -> bool {
        self.aligned() && self.text.is_none() && !self.whole()
    }
    fn tie(&self) -> Tie {
        if let Some(index) = self.object_tie {
            Tie::Object(index)
        } else if self.ordered {
            Tie::Ranked
        } else {
            Tie::Spelling
        }
    }
    pub fn construct(&self) -> bool {
        self.names.is_none() && !self.output.is_empty()
    }
    pub fn release(&self, select: Option<Select>) -> Result<Release> {
        self.checked(select, None)
    }
    pub fn checked(&self, select: Option<Select>, graph: Option<Construct>) -> Result<Release> {
        if graph.is_some() != self.construct() || select.is_some() != self.names.is_some() {
            return Err(Error::Encoding);
        }
        self.pack(select, graph)
    }
    // The query constants lead the released words.
    fn constants(&self) -> Vec<Fr> {
        let mut words = self
            .params
            .iter()
            .flat_map(|t| promotion::encode(t).expect("compiled"))
            .collect::<Vec<_>>();
        if let Some(op) = &self.text {
            words.extend(op.parameters());
        }
        words
    }
    fn pack(&self, select: Option<Select>, graph: Option<Construct>) -> Result<Release> {
        let mut words = self.constants();
        let triples = graph.as_ref().map(Construct::rows);
        if let Some(s) = select.as_ref().or(triples.as_ref()) {
            let names = self.names.as_ref().unwrap_or(&s.variables);
            if s.variables != *names
                || s.rows.len() > self.limit
                || s.rows.iter().any(|r| r.len() != names.len())
            {
                return Err(Error::Capacity);
            }
            if !self.ordered
                && !self.construct()
                && super::public::sort(
                    s.canonical(&vec![Fr::from(0); s.rows.len()], self.tie())?.0,
                    self.public_order,
                )? != *s
            {
                return Err(Error::Encoding);
            }
            words.push(Fr::from(s.rows.len() as u64));
            let end = words.len() + self.limit * self.run_width();
            let mut prior = None;
            let mut blanks = vec![];
            for run in s.rows.chunk_by(|a, b| !self.aligned() && a == b) {
                if self.ordered {
                    let key = term_order(&run[0], self.tie());
                    // Public adjacent descent requires a strict hidden key change.
                    words.push(Fr::from(if prior.is_some_and(|p| p > key) {
                        2u64
                    } else {
                        1
                    }));
                    prior = Some(key);
                } else {
                    words.push(Fr::from(run.len() as u64));
                }
                let head = words.len() - 1;
                let mut iris = 0u64;
                for (column, cell) in run[0].iter().enumerate() {
                    if self.kinds()
                        && self.projection.is_none()
                        && matches!(cell, Some(Term::NamedNode(_)))
                    {
                        iris |= 1 << column;
                    }
                    if let Some(resolver) = &self.resolver {
                        words.extend(resolver.candidates(cell.as_ref()).ok_or(Error::Encoding)?);
                        continue;
                    }
                    if let Some(product) = self.product {
                        words.extend(product.target(cell.as_ref())?);
                        continue;
                    }
                    if let Some(text) = &self.text {
                        words.push(text.identity(cell.as_ref())?);
                        continue;
                    }
                    if let Some(projection) = &self.projection {
                        let source = projection.recover(cell.as_ref().ok_or(Error::Encoding)?)?;
                        if self.kinds() && matches!(source, Term::NamedNode(_)) {
                            iris |= 1 << column;
                        }
                        let term = encode(&source).map_err(|_| Error::Encoding)?;
                        words.extend(&term[..self.cell_width()]);
                        continue;
                    }
                    let term = match cell {
                        None => [Fr::from(0); 3],
                        Some(Term::BlankNode(b)) => {
                            if !self.blanks[column] {
                                return Err(Error::Encoding);
                            }
                            let i = if self.construct() {
                                b.as_str()
                                    .strip_prefix("c14n")
                                    .and_then(|v| v.parse().ok())
                                    .ok_or(Error::Encoding)?
                            } else {
                                if !blanks.contains(&b) {
                                    blanks.push(b);
                                }
                                let i = blanks.iter().position(|x| *x == b).unwrap();
                                if b.as_str() != format!("b{i}") {
                                    return Err(Error::Encoding);
                                }
                                i
                            };
                            if i >= self.label_capacity {
                                return Err(Error::Capacity);
                            }
                            [Fr::from(1 + i as u64), Fr::from(BLANK), Fr::from(0)]
                        }
                        Some(t) => {
                            if matches!(t,Term::Literal(l) if l.direction().is_some()) {
                                return Err(Error::Encoding);
                            }
                            promotion::encode(t).map_err(|_| Error::Encoding)?
                        }
                    };
                    words.extend(&term[..self.cell_width()]);
                }
                words[head] += Fr::from(iris << KIND_SHIFT);
            }
            words.resize(end, Fr::from(0));
        } else if self.construct() {
            words.resize(words.len() + 1 + self.limit * self.run_width(), Fr::from(0));
        }
        Ok(Release {
            select,
            graph,
            positions: vec![Fr::from(0); self.root.bound],
            words,
            labels: vec![Fr::from(0); self.label_capacity],
        })
    }
    pub fn blank(&self) -> Release {
        self.pack(
            self.names.as_ref().map(|variables| Select {
                variables: variables.clone(),
                rows: vec![],
            }),
            None,
        )
        .expect("empty bag")
    }
    /// The result of a query that reads no signed input. Any factor does that
    /// keeps the identities of different terms apart.
    pub fn evaluate_public(&self) -> Result<(bool, Release)> {
        self.evaluate(&[], crate::pq::dataset(&[]), false)
    }
    /// `factor` is the dataset digest, as in [`Self::enforce`]. The slots are
    /// of the registry suite if `pq`, else of any other.
    pub fn evaluate(&self, slots: &[Slot], factor: Fr, pq: bool) -> Result<(bool, Release)> {
        let mut db = Database::default();
        let mut dictionary = BTreeMap::new();
        use oxrdf::vocab::{rdf, xsd};
        for dt in [
            xsd::INTEGER,
            xsd::DOUBLE,
            xsd::DECIMAL,
            xsd::BOOLEAN,
            xsd::DATE,
            xsd::DATE_TIME,
            xsd::DAY_TIME_DURATION,
            xsd::STRING,
            rdf::LANG_STRING,
        ] {
            let t = dt.into_owned().into();
            dictionary.insert(encode(&t).unwrap()[0], t);
        }
        for iri in [crate::admission::ISSUERS, crate::admission::VERIFIED] {
            let t = NamedNode::new_unchecked(iri).into();
            dictionary.insert(encode(&t).expect("reserved")[0], t);
        }
        for t in &self.params {
            dictionary.insert(promotion::encode(t).expect("parameter")[0], t.clone());
        }
        for slot in slots {
            let mut tree = pq.then(|| Tree::new(&Cs::None, slot, self.profile));
            let _ = db.open(
                &Cs::None,
                self,
                slot,
                &Bit::constant(slot.selected),
                Wire::Constant(slot.authorization[7]),
                &constant(slot.count as u64),
                tree.as_mut(),
            )?;
            for t in &slot.table.dictionary {
                dictionary.insert(encode(t).expect("imported")[0], t.clone());
            }
        }
        let constants = self.constants().into_iter().map(Wire::Constant);
        let constants = constants.collect::<Vec<_>>();
        let factor = Wire::Constant(factor);
        if self.asks() {
            return Ok((db.ask(self, &constants, &factor)?.value()?, self.blank()));
        }
        let rows = db.run(self, &constants, &factor)?;
        let answer = db.any(&rows)?.value()?;
        let mut labels = std::collections::HashMap::new();
        let mut result = Select {
            variables: self.names.clone().unwrap_or_default(),
            rows: vec![],
        };
        let mut ranks = vec![];
        let mut live = vec![];
        let operands = self
            .product
            .map(|op| db.products(op, &rows, self.output[0]))
            .transpose()?;
        for (i, row) in rows.into_iter().enumerate() {
            if !row.live.value()? {
                continue;
            }
            if result.rows.len() >= self.limit {
                return Err(Error::Capacity);
            }
            live.push(i);
            ranks.push(if self.ordered {
                row.order.value()?
            } else {
                Fr::from(0)
            });
            let mut binding = vec![];
            for &v in &self.output {
                let c = row.get(v);
                let id = db.encoded(&c)?.value()?;
                let k = c.kind.value()?;
                binding.push(if id == Fr::from(0) {
                    None
                } else if k == Fr::from(BLANK) {
                    let b = BlankNode::new_unchecked(format!("x{id}"));
                    labels.insert(b.clone(), id);
                    Some(b.into())
                } else if let Some(t) = dictionary.get(&id) {
                    Some(t.clone())
                } else if k == Fr::from(INT) || k == Fr::from(DEC) || k == Fr::from(DEC_ZERO) {
                    let bytes = (c.value.value()? + Fr::from(OFFSET))
                        .into_bigint()
                        .to_bytes_le();
                    let value = u128::from_le_bytes(bytes[..16].try_into().unwrap());
                    if value >= OFFSET * 2 {
                        return Err(Error::Capacity);
                    }
                    let kind = if k == Fr::from(INT) {
                        INT
                    } else if k == Fr::from(DEC) {
                        DEC
                    } else {
                        DEC_ZERO
                    };
                    Some(number(value as i128 - OFFSET as i128, kind))
                } else {
                    Some(computed(k, c.value.value()?)?)
                });
            }
            if let Some(resolver) = &self.resolver {
                let [Some(Term::Literal(source))] = binding.as_slice() else {
                    return Err(Error::Encoding);
                };
                binding[0] = resolver.resolve(source.value());
                let target = resolver
                    .candidates(binding[0].as_ref())
                    .ok_or(Error::Encoding)?
                    .into_iter()
                    .map(Wire::Constant)
                    .collect::<Vec<_>>();
                if !db
                    .references
                    .get(i)
                    .ok_or(Error::Encoding)?
                    .matches(&target)?
                    .value()?
                {
                    return Err(Error::Encoding);
                }
            }
            if let (Some(product), Some(operands)) = (self.product, &operands) {
                let [cell] = binding.as_mut_slice() else {
                    return Err(Error::Encoding);
                };
                *cell = Some(product.apply(cell.as_ref().ok_or(Error::Encoding)?)?);
                let target = product.target(cell.as_ref())?.map(Wire::Constant);
                if !operands[i].matches(&target)?.value()? {
                    return Err(Error::Encoding);
                }
            }
            if let Some(projection) = &self.projection {
                let [cell] = binding.as_mut_slice() else {
                    return Err(Error::Encoding);
                };
                *cell = Some(projection.apply(cell.as_ref().ok_or(Error::Encoding)?)?);
            }
            if let Some(text) = &self.text {
                let [cell] = binding.as_mut_slice() else {
                    return Err(Error::Encoding);
                };
                *cell = text.apply(cell.as_ref().ok_or(Error::Encoding)?)?;
                if text.identity(cell.as_ref())?
                    != db.images.get(i).ok_or(Error::Encoding)?.value()?
                {
                    return Err(Error::Encoding);
                }
            }
            result.rows.push(binding);
        }
        let (mut release, map) = if self.construct() {
            let (g, map) = Construct::build(result)?;
            (self.checked(None, Some(g))?, map)
        } else {
            let (select, map, indices) = result.canonical(&ranks, self.tie())?;
            let select = super::public::sort(select, self.public_order)?;
            let mut release = self.release(Some(select))?;
            if self.ordered {
                for (position, index) in indices.into_iter().enumerate() {
                    release.positions[live[index]] = Fr::from(1 + position as u64);
                }
            }
            (release, map)
        };
        for (dst, b) in release.labels.iter_mut().zip(map) {
            *dst = labels[&b];
        }
        Ok((answer, release))
    }
    pub fn enforce(
        &self,
        cs: &Cs,
        db: &mut Database,
        r: &Release,
        words: &[Wire],
        factor: &Wire,
    ) -> Synth<Bit> {
        if self.asks() {
            return db.ask(self, words, factor);
        }
        let rows = db.run(self, words, factor)?;
        if (self.text.is_some() && db.images.len() != rows.len())
            || (self.resolver.is_some() && db.references.len() != rows.len())
        {
            return Err(ark_relations::gr1cs::SynthesisError::Unsatisfiable);
        }
        if !self.asks() {
            let mut labels: Vec<Wire> = vec![];
            if r.labels.len() != self.label_capacity {
                return Err(ark_relations::gr1cs::SynthesisError::Unsatisfiable);
            }
            for &id in &r.labels {
                let wire = alloc(cs, id)?;
                for prior in &labels {
                    wire.conditional_enforce_not_equal(prior, &wire.is_neq(&constant(0))?)?;
                }
                labels.push(wire);
            }
            let patterns = self.text.as_ref().map_or(0, |op| op.parameters().len());
            let public = &words[3 * self.params.len() + patterns..];
            let total = rows
                .iter()
                .fold(constant(0), |n, r| n + Wire::from(r.live.clone()));
            total.enforce_equal(&public[0])?;
            let mut used = vec![constant(0); self.label_capacity];
            // Released labels are numbered by first occurrence, which `pack`
            // checks, so a cell never names one past its own position among
            // the cells that can hold a blank node. A
            // graph keeps its canonical identifiers instead.
            let mut seen = if self.construct() {
                self.label_capacity
            } else {
                0
            };
            let positions = if self.ordered {
                r.positions
                    .iter()
                    .map(|&v| alloc(cs, v))
                    .collect::<Synth<Vec<_>>>()?
            } else {
                vec![]
            };
            for (i, pos) in positions.iter().enumerate() {
                let active = rows.get(i).map_or(Bit::FALSE, |r| r.live.clone());
                pos.conditional_enforce_equal(&constant(0), &!active)?;
            }
            let mut previous = constant(0);
            let mut targets = vec![];
            let operands = self
                .product
                .map(|op| db.products(op, &rows, self.output[0]))
                .transpose()?;
            // The released identities of a row and one word for the kinds of
            // its cells, a base-four digit per column: one for a blank node,
            // two for an IRI and zero otherwise. A signed word of one sort may
            // equal the encoding of a term of another, so the identity alone
            // does not fix the released term. The verifier writes the kind
            // of every released term, and each digit is at most three, so
            // equal words have equal digits.
            //
            // Over several credentials the kind and the value of each released
            // term are public instead. A label is a private word for the
            // identity, so the kind beside it makes sure that it stands for a
            // blank node.
            let mut own = vec![];
            if self.aligned() {
                for (j, row) in rows.iter().enumerate() {
                    let mut ids = vec![];
                    let mut kinds = constant(0);
                    if self.text.is_some() {
                        ids.push(db.images[j].clone());
                    } else {
                        for (column, &v) in self.output.iter().enumerate() {
                            let cell = row.get(v);
                            // The identity comes first and determines the
                            // term, so the other two words of the term were
                            // fixed before the factor too.
                            if let (true, Some(halves)) = (self.whole(), db.split(&cell)) {
                                ids.extend(halves);
                                continue;
                            }
                            // Without blank nodes in a column, no released
                            // word equals a scoped identity.
                            if self.blanks[column] {
                                kinds += Wire::from(cell.is(BLANK)?) * digit(column);
                            }
                            let iri = Wire::from(cell.is(IRI)?);
                            ids.push(db.unscoped(&cell, &iri));
                            kinds += iri * (digit(column) + digit(column));
                        }
                    }
                    own.push((ids, kinds));
                }
            }
            for (i, run) in public[1..].chunks_exact(self.run_width()).enumerate() {
                // An image or a resolved IRI comes from words that the issuer
                // signed beside the row of a complete scan. A product comes
                // from the value itself, the one that a filter compares. No
                // such query sorts or chooses its rows by another word.
                if self.resolver.is_some() {
                    let mut count = constant(0);
                    for (row, reference) in rows.iter().zip(&db.references) {
                        count += Wire::from(&row.live & reference.matches(&run[1..])?);
                    }
                    count.enforce_equal(&run[0])?;
                    continue;
                }
                if let Some(operands) = &operands {
                    let mut count = constant(0);
                    for (row, operand) in rows.iter().zip(operands) {
                        count += Wire::from(&row.live & operand.matches(&run[1..])?);
                    }
                    count.enforce_equal(&run[0])?;
                    continue;
                }
                let (head, step, iris) =
                    unfold(cs, &run[0], self.kinds(), self.ordered, run.len() - 1)?;
                let width = self.cell_width();
                let mut target = vec![];
                let mut kinds = constant(0);
                for (column, term) in run[1..].chunks_exact(width).enumerate() {
                    let id = &term[0];
                    kinds += &iris[column] * (digit(column) + digit(column));
                    let rest = match term {
                        [_, kind, value] => Some(kind + value * factor),
                        _ => None,
                    };
                    if self.text.is_some() || !self.blanks[column] {
                        target.extend([Some(id.clone()), rest].into_iter().flatten());
                        continue;
                    }
                    seen += 1;
                    let mut expected = id.clone();
                    let mut blank = constant(0);
                    for (i, b) in labels.iter().enumerate().take(seen) {
                        // At most one pick is set, so sums replace the
                        // selections and disjunctions.
                        let pick = Wire::from(id.is_eq(&constant(i as u64 + 1))?);
                        expected += &pick * (b - id);
                        used[i] += &pick;
                        blank += pick;
                    }
                    if rest.is_none() {
                        kinds += blank * digit(column);
                    }
                    target.extend([Some(expected), rest].into_iter().flatten());
                }
                if !self.ordered {
                    targets.push((head, kinds, target));
                    continue;
                }
                let mut count = constant(0);
                let mut rank = constant(0);
                for (j, row) in rows.iter().enumerate() {
                    let mut hit = row.live.clone();
                    hit &= positions[j].is_eq(&constant(i as u64 + 1))?;
                    let (ids, own_kinds) = &own[j];
                    for (id, expected) in ids.iter().zip(&target) {
                        hit &= id.is_eq(expected)?;
                    }
                    hit &= own_kinds.is_eq(&kinds)?;
                    rank += hit.select(&row.order, &constant(0))?;
                    count += Wire::from(hit);
                }
                let active = head.is_neq(&constant(0))?;
                for id in &run[1..] {
                    id.require_zero_when(&!&active)?;
                }
                // Each position has exactly one preimage. A row has one
                // position and total cardinality covers the entire input.
                count.enforce_equal(&Wire::from(active.clone()))?;
                let step = Wire::from(step);
                let delta = active.select(&(&rank - previous - step), &constant(0))?;
                let _ = delta.to_bits_le_with_top_bits_zero(14)?;
                previous = rank;
            }
            if self.aligned() && !self.ordered {
                let cells = rows
                    .iter()
                    .zip(own)
                    .map(|(row, (ids, kinds))| {
                        let live = Wire::from(row.live.clone());
                        let head = if db.registry {
                            let kinds = &live * kinds;
                            vec![packed(&live, &kinds)]
                        } else {
                            vec![live, kinds]
                        };
                        head.into_iter().chain(ids).collect()
                    })
                    .collect();
                align(cs, cells, &targets, db.registry)?;
            }
            for (count, id) in used.iter().zip(labels) {
                id.is_neq(&constant(0))?
                    .enforce_equal(&count.is_neq(&constant(0))?)?;
            }
        }
        db.any(&rows)
    }
}

// The weight of a column's kind digit.
fn digit(column: usize) -> Fr {
    Fr::from(4u64).pow([column as u64])
}

// Split the first word of a released run into its count or ordered step
// below `KIND_SHIFT` and one IRI bit per column above it. The verifier writes
// a step of 0, 1 or 2, or a count that the alignment equates with a liveness
// bit. Either way the low part and the bits are small integers, so in the
// field the split of the public word is unique.
fn unfold(
    cs: &Cs,
    word: &Wire,
    kinds: bool,
    ordered: bool,
    columns: usize,
) -> Synth<(Wire, Bit, Vec<Wire>)> {
    let small = |at: u32| {
        move || -> Synth<bool> {
            let v = word.value()?.into_bigint().as_ref()[0];
            Ok(v >> at & 1 == 1)
        }
    };
    let bit = |at: u32| -> Synth<Bit> {
        if cs.is_none() {
            Ok(Bit::constant(small(at)()?))
        } else {
            Bit::new_witness(cs.clone(), small(at))
        }
    };
    if !kinds {
        let step = if ordered {
            word.is_eq(&constant(2))?
        } else {
            Bit::FALSE
        };
        return Ok((word.clone(), step, vec![constant(0); columns]));
    }
    let mut rest = word.clone();
    let mut iris = vec![];
    for column in 0..columns as u32 {
        let iri = Wire::from(bit(KIND_SHIFT + column)?);
        rest -= &iri * Fr::from(1u64 << (KIND_SHIFT + column));
        iris.push(iri);
    }
    if !ordered {
        return Ok((rest, Bit::FALSE, iris));
    }
    let (one, two) = (bit(0)?, bit(1)?);
    let head = Wire::from(one) + Wire::from(two.clone()).double()?;
    head.enforce_equal(&rest)?;
    Ok((head, two, iris))
}

// Equality of two bags. A network of private conditional swaps permutes the
// evaluated rows. Whatever the switches do, the outcome is a permutation, so
// comparing it with the released list position by position proves that the
// live rows and the released rows agree with their multiplicities. The
// verifier writes one for each released row and zero for padding. A row starts
// with its liveness and kinds, for a registry request in one word.
fn align(
    cs: &Cs,
    mut rows: Vec<Vec<Wire>>,
    targets: &[(Wire, Wire, Vec<Wire>)],
    registry: bool,
) -> Synth<()> {
    let mut order = if cs.is_in_setup_mode() {
        vec![0; rows.len()]
    } else {
        route(&rows, targets, registry)?
    };
    for (i, j) in network(rows.len()) {
        let swap = order[i] > order[j];
        if swap {
            order.swap(i, j);
        }
        let swap = Wire::from(Bit::new_witness(cs.clone(), || Ok(swap))?);
        for column in 0..rows[i].len() {
            if let (Wire::Constant(a), Wire::Constant(b)) = (&rows[i][column], &rows[j][column]) {
                if a == b {
                    continue;
                }
            }
            let shift = &swap * (&rows[j][column] - &rows[i][column]);
            rows[i][column] += &shift;
            rows[j][column] -= shift;
        }
    }
    let unused = constant(0);
    for i in 0..rows.len().max(targets.len()) {
        let row = rows.get(i);
        let target = targets.get(i);
        let head = row.map_or(&unused, |r| &r[0]);
        if !registry {
            head.enforce_equal(target.map_or(&unused, |t| &t.0))?;
            if let Some((_, kinds, ids)) = target {
                // A live row equals its released row, and padding is zero.
                for (k, word) in std::iter::once(kinds).chain(ids).enumerate() {
                    head.mul_equals(row.map_or(&unused, |r| &r[1 + k]), word)?;
                }
            }
            continue;
        }
        let word = target.map_or(constant(0), |(live, kinds, _)| packed(live, kinds));
        head.enforce_equal(&word)?;
        if let Some((live, _, ids)) = target {
            // With a bit for `live`, equal packed words have equal parts. A
            // live row equals its released row, and padding is zero.
            live.mul_equals(&(live - constant(1)), &unused)?;
            for (k, id) in ids.iter().enumerate() {
                live.mul_equals(row.map_or(&unused, |r| &r[1 + k]), id)?;
            }
        }
    }
    Ok(())
}

// The liveness bit of a row and the kinds of its cells, small numbers which
// are zero in an unused row. One word crosses the network instead of two.
fn packed(live: &Wire, kinds: &Wire) -> Wire {
    live + kinds + kinds
}

// Give each live row the first free released position with equal cells, and
// every other row the remaining positions in order.
fn route(
    rows: &[Vec<Wire>],
    targets: &[(Wire, Wire, Vec<Wire>)],
    registry: bool,
) -> Synth<Vec<usize>> {
    let mut free = std::collections::HashMap::<Vec<Fr>, Vec<usize>>::new();
    let mut taken = vec![false; rows.len()];
    for (i, (live, kinds, ids)) in targets.iter().enumerate().rev() {
        let mut key = if registry {
            vec![packed(live, kinds).value()?]
        } else {
            vec![live.value()?, kinds.value()?]
        };
        for id in ids {
            key.push(id.value()?);
        }
        if live.value()? != Fr::from(0) && i < rows.len() {
            free.entry(key).or_default().push(i);
        }
    }
    let mut order = vec![];
    for row in rows {
        let key = row.iter().map(|w| w.value()).collect::<Synth<Vec<_>>>()?;
        let position = free.get_mut(&key).and_then(Vec::pop);
        if let Some(i) = position {
            taken[i] = true;
        }
        order.push(position);
    }
    let mut rest = (0..rows.len()).filter(|&i| !taken[i]);
    Ok(order
        .into_iter()
        .map(|p| p.unwrap_or_else(|| rest.next().expect("one position per row")))
        .collect())
}

// Batcher's merge exchange (Knuth, volume 3, algorithm 5.2.2M). It sorts any
// length, so suitable switches exist for every routing.
fn network(n: usize) -> Vec<(usize, usize)> {
    let mut pairs = vec![];
    let top = n.next_power_of_two() / 2;
    let mut p = top;
    while p > 0 {
        let (mut q, mut r, mut d) = (top, 0, p);
        loop {
            pairs.extend((0..n - d).filter(|i| i & p == r).map(|i| (i, i + d)));
            if q == p {
                break;
            }
            d = q - p;
            q /= 2;
            r = p;
        }
        p /= 2;
    }
    pairs
}

// The bags of released rows that a network accepts for these rows.
#[test]
fn only_the_live_rows_align() {
    use ark_relations::gr1cs::ConstraintSystem;
    let aligned = |rows: &[(bool, u64, u64)], list: &[(u64, u64, u64)]| {
        let cs = ConstraintSystem::<Fr>::new_ref();
        let word = |v: u64| alloc(&cs, v.into()).unwrap();
        let rows = rows.iter().map(|&(live, kinds, id)| {
            let live = Wire::from(Bit::new_witness(cs.clone(), || Ok(live)).unwrap());
            let kinds = &live * word(kinds);
            vec![packed(&live, &kinds), word(id)]
        });
        let targets: Vec<_> = list
            .iter()
            .map(|&(live, kinds, id)| (word(live), word(kinds), vec![word(id)]))
            .collect();
        align(&cs, rows.collect(), &targets, true).unwrap();
        cs.is_satisfied().unwrap()
    };
    // The dead row has kinds and a cell as well.
    let rows = [(true, 2, 7), (false, 1, 8), (true, 0, 9), (true, 2, 7)];
    let list = [(1, 2, 7), (1, 2, 7), (1, 0, 9), (0, 0, 0), (0, 0, 0)];
    assert!(aligned(&rows, &list));
    assert!(aligned(&rows, &[list[2], list[0], list[1]]));
    for i in 0..list.len() {
        for part in 0..3 {
            for delta in [1, 2] {
                let mut wrong = list;
                let words = [&mut wrong[i].0, &mut wrong[i].1, &mut wrong[i].2];
                *words.into_iter().nth(part).unwrap() += delta;
                assert!(!aligned(&rows, &wrong), "{i} {part}");
            }
        }
    }
    // A missing row, a copy too many, a dead row, and a liveness word that
    // makes up for other kinds.
    assert!(!aligned(&rows, &list[..2]));
    assert!(!aligned(&rows, &[list[0], list[1], list[2], list[2]]));
    assert!(!aligned(&rows, &[list[0], list[1], (1, 1, 8)]));
    assert!(!aligned(&rows, &[list[0], (3, 1, 7), list[2]]));
}

#[test]
fn the_network_sorts_every_zero_one_input() {
    for n in 0..=13 {
        let pairs = network(n);
        for input in 0..1u32 << n {
            let mut bits = input;
            for &(i, j) in &pairs {
                if bits >> i & 1 > bits >> j & 1 {
                    bits ^= 1 << i | 1 << j;
                }
            }
            assert_eq!(
                bits.count_ones(),
                (n as u32) - bits.trailing_zeros().min(n as u32)
            );
        }
    }
}

fn computed(k: Fr, value: Fr) -> Result<Term> {
    if k == Fr::from(promotion::DOUBLE) {
        let bytes = (value + Fr::from(OFFSET)).into_bigint().to_bytes_le();
        let biased = u128::from_le_bytes(bytes[..16].try_into().unwrap());
        if biased >= 2 * OFFSET {
            return Err(Error::Capacity);
        }
        return Ok(promotion::literal(
            (biased as i128 - OFFSET as i128) / SCALE,
        ));
    }
    let small =
        |v: Fr| u128::from_le_bytes(v.into_bigint().to_bytes_le()[..16].try_into().unwrap());
    if k == Fr::from(BOOL) {
        return Ok(Literal::from(value == Fr::from(1)).into());
    }
    if k == Fr::from(DURATION) {
        return Ok(duration(small(value + Fr::from(1000)) as i32 - 1000));
    }
    fn unpack(n: u128) -> Result<String> {
        let bytes = (0..12)
            .rev()
            .map(|i| ((n >> (9 * i)) & 511) as u16)
            .take_while(|x| *x != 0)
            .map(|v| (v - 1) as u8)
            .collect();
        String::from_utf8(bytes).map_err(|_| Error::Encoding)
    }
    let s = unpack(small(value))?;
    if k == Fr::from(STRING) {
        return Ok(Literal::new_simple_literal(s).into());
    }
    if k >= Fr::from(LANG_BASE) {
        let tag = unpack(small(k - Fr::from(LANG_BASE)))?;
        return Ok(Literal::new_language_tagged_literal(s, tag)
            .map_err(|_| Error::Encoding)?
            .into());
    }
    Err(Error::Encoding)
}

#[test]
fn canonical_json_blank_node_ties_use_sorted_object_keys() {
    // Only the preserve_order CI run exposes a missing sort here.
    if std::env::var_os("SPARQ_EXPECT_ORDERED_JSON").is_some() {
        let probe = serde_json::json!({"z": 0, "a": 1});
        assert_eq!(probe.as_object().unwrap().keys().next().unwrap(), "z");
    }

    // Projection order differs from object key order. In each candidate
    // the first row is (b0, b1), so the second row's a cell breaks the tie.
    let pair = |x: &str, y: &str| {
        [x, y]
            .map(|b| Some(BlankNode::new(b).unwrap().into()))
            .to_vec()
    };
    let select = |rows| Select {
        variables: vec!["z".into(), "a".into()],
        rows,
    };
    let expected = select(vec![pair("b0", "b1"), pair("b2", "b0")]);
    for [x, y, w] in [["x", "y", "w"], ["last", "first", "middle"]] {
        let mut input = select(vec![pair(x, y), pair(y, w)]);
        for _ in 0..2 {
            let (output, _, _) = input.canonical(&[Fr::from(0); 2], Tie::Spelling).unwrap();
            assert_eq!(output, expected);
            input.rows.reverse();
        }
    }

    // Only exercise the public label check on a two-row projection here.
    // These synthetic labels are independent of the signed input, whose
    // accounts are IRIs.
    let mut program = Program::compile(
        "SELECT ?z ?a { ?z <urn:payments:account> ?a }",
        1,
        2,
        sparq_merkle_suite::columns::NUMERIC_SCHEMA,
        &mut Default::default(),
    )
    .unwrap();
    program.blanks = vec![true; 2];
    program.label_capacity = 3;
    program.release(Some(expected)).unwrap();
    let other = select(vec![pair("b0", "b1"), pair("b1", "b2")]);
    assert!(matches!(program.release(Some(other)), Err(Error::Encoding)));
}
