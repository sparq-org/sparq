//! Bind the total cardinality and permute live rows onto the released
//! prefix. Ordered answers carry their private ranks through the same swaps.
use super::promotion;
use super::{
    eval::{alloc, BoundedField},
    Construct, Database, Program,
};
use crate::{joint::tape::expose, pq::credential::Tree, r1cs::*, relation::Slot, Error, Result};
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
    fn canonical(&self, ranks: &[Fr], tie: Tie) -> Result<(Self, Vec<BlankNode>)> {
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
            if best.as_ref().is_none_or(|(k, _, _)| &key < k) {
                best = Some((key, candidate, labels));
            }
        });
        let (_, result, map) = best.unwrap();
        Ok((result, map))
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
    pub words: Vec<Fr>,
    pub labels: Vec<Fr>,
}
impl Program {
    pub(crate) fn run_width(&self) -> usize {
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
    // Count what the network actually switches. The kinds word is
    // identically zero on whole terms and text images. The two halves of
    // a whole term travel together even though its public encoding is wider.
    pub(super) fn release_work(&self) -> usize {
        let public = self.limit * self.run_width();
        if !self.aligned() || self.names.is_none() && !self.construct() {
            return public;
        }
        let words = 1
            + usize::from(self.kinds())
            + usize::from(self.ordered)
            + self.output.len() * if self.whole() { 2 } else { 1 };
        network(self.root.bound, self.limit).len() * words + public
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
    #[cfg(test)]
    pub fn release(&self, select: Option<Select>) -> Result<Release> {
        self.checked(select, None)
    }
    pub fn checked(&self, select: Option<Select>, graph: Option<Construct>) -> Result<Release> {
        if graph.is_some() != self.construct() || select.is_some() != self.names.is_some() {
            return Err(Error::Encoding);
        }
        if let (Some(tail), Some(answer)) = (&self.tail, &select) {
            let core = tail.recover(answer, self.limit)?;
            let (canonical, _) = core.canonical(&vec![Fr::from(0); core.rows.len()], self.tie())?;
            let release = self.finish_select(canonical)?;
            if release.select != select {
                return Err(Error::Encoding);
            }
            return Ok(release);
        }
        self.pack(select, graph)
    }
    // The relation reads only the canonical core. The statement also
    // binds the complete query and the result after native evaluation.
    fn finish_select(&self, core: Select) -> Result<Release> {
        let mut release = self.pack(Some(core), None)?;
        if let Some(tail) = &self.tail {
            let core = release.select.as_ref().expect("packed SELECT");
            let mut answer = tail.run(core)?;
            // Without ORDER BY the answer has the canonical row order over
            // all its columns, so a computed one counts as well.
            if !tail.ordered() {
                let ranks = vec![Fr::from(0); answer.rows.len()];
                answer = answer.canonical(&ranks, Tie::Spelling)?.0;
            }
            release.select = Some(answer);
        }
        Ok(release)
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
            words,
            labels: vec![Fr::from(0); self.label_capacity],
        })
    }
    pub fn blank(&self) -> Release {
        match &self.names {
            Some(variables) => self.finish_select(Select {
                variables: variables.clone(),
                rows: vec![],
            }),
            None => self.pack(None, None),
        }
        .expect("empty bag")
    }
    /// The result of a query that reads no signed input. Any factor does that
    /// keeps the identities of different terms apart.
    pub fn evaluate_public(&self) -> Result<(bool, Release)> {
        self.evaluate(&[], crate::pq::dataset(&[]), false)
    }
    /// How many released words the query alone fixes.
    pub fn fixed_words(&self) -> usize {
        self.constants().len()
    }
    pub fn ask(&self) -> bool {
        self.names.is_none() && !self.construct()
    }
    /// Whether the result is a truth value, or at most one row whose cells
    /// [`Self::opened`] can read whatever the credentials hold. It reads the
    /// released core, so no expression may be left to the verifier.
    pub fn single(&self) -> bool {
        let computed = |v: &usize| self.root.computed(*v);
        let plain = !self.construct() && self.projection.is_none() && self.tail.is_none();
        self.ask() || (plain && self.whole() && self.output.iter().all(computed))
    }
    /// The release for the released words of the only row, or for no row.
    pub fn opened(&self, row: Option<&[[Fr; 3]]>) -> Result<Release> {
        let Some(variables) = &self.names else {
            return Ok(self.blank());
        };
        let known = self.known();
        let read = |&words: &[Fr; 3]| {
            if words == [Fr::from(0); 3] {
                return Ok(None);
            }
            let term = match known.get(&words[0]) {
                Some(t) => t.clone(),
                None => computed(words[1], words[2])?,
            };
            let same = promotion::encode(&term).is_ok_and(|w| w == words);
            same.then_some(Some(term)).ok_or(Error::Encoding)
        };
        let rows = row.map(|cells| cells.iter().map(read).collect::<Result<_>>());
        let select = Select {
            variables: variables.clone(),
            rows: rows.transpose()?.into_iter().collect(),
        };
        self.checked(Some(select), None)
    }
    // The terms that the query itself or the vocabulary names, by identity.
    fn known(&self) -> BTreeMap<Fr, Term> {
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
        dictionary
    }
    /// `factor` is the dataset digest, as in [`Self::enforce`]. The slots are
    /// of the registry suite if `pq`, else of any other.
    pub fn evaluate(&self, slots: &[Slot], factor: Fr, pq: bool) -> Result<(bool, Release)> {
        let mut db = Database::default();
        let mut dictionary = self.known();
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
        if self.ask() {
            let answer = db
                .ask(self, &constants, &factor)
                .map_err(|e| db.evaluation_error(e))?;
            return Ok((answer.value()?, self.blank()));
        }
        let rows = db
            .run(self, &constants, &factor)
            .map_err(|e| db.evaluation_error(e))?;
        let answer = db.any(&rows)?.value()?;
        let mut labels = std::collections::HashMap::new();
        let mut result = Select {
            variables: self.names.clone().unwrap_or_default(),
            rows: vec![],
        };
        let mut ranks = vec![];
        let operands = self
            .product
            .map(|op| db.products(op, &rows, self.output[0]))
            .transpose()?;
        for (i, row) in rows.into_iter().enumerate() {
            if !row.live.value()? {
                continue;
            }
            if result.rows.len() >= self.limit {
                return Err(Error::TooManyRows);
            }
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
            let (select, map) = result.canonical(&ranks, self.tie())?;
            let select = super::public::sort(select, self.public_order)?;
            (self.finish_select(select)?, map)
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
        if self.ask() {
            return db.ask(self, words, factor);
        }
        let rows = db.run(self, words, factor)?;
        if (self.text.is_some() && db.images.len() != rows.len())
            || (self.resolver.is_some() && db.references.len() != rows.len())
        {
            return Err(ark_relations::gr1cs::SynthesisError::Unsatisfiable);
        }
        if !self.ask() {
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
            let mut cells = vec![];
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
                    let mut words = vec![Wire::from(row.live.clone()), kinds];
                    words.extend(ids);
                    if self.ordered {
                        words.push(row.order.clone());
                    }
                    cells.push(words);
                }
            }
            expose(cs, |out, row| {
                out.rows = rows.len();
                if let (true, [only], [words]) = (self.whole(), &rows[..], &cells[..]) {
                    let ids = words[2..].chunks_exact(2).map(|halves| &halves[0]);
                    let cells = self.output.iter().map(|&v| only.get(v)).zip(ids);
                    out.cells = cells
                        .map(|(c, id)| [id, &c.kind, &c.value].map(row))
                        .collect();
                }
            });
            for run in public[1..].chunks_exact(self.run_width()) {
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
                let (live, strict, iris) =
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
                let mut words = vec![live, kinds];
                words.extend(target);
                targets.push(Target { words, strict });
            }
            if self.aligned() {
                align(cs, cells, &targets, self.ordered)?;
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
        // Step 1 permits a tie, step 2 requires an increase.
        let live = word - Wire::from(step.clone());
        return Ok((live, step, vec![constant(0); columns]));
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
    Ok((head - Wire::from(two.clone()), two, iris))
}

struct Target {
    // Liveness, packed kinds and the released cell words, without the rank.
    words: Vec<Wire>,
    strict: Bit,
}

// Each switch has one Boolean control shared by the entire row. It cannot
// copy, omit or separate cells from their rank, whatever routing is chosen.
fn align(cs: &Cs, mut rows: Vec<Vec<Wire>>, targets: &[Target], ordered: bool) -> Synth<()> {
    let mut order = if cs.is_in_setup_mode() {
        vec![0; rows.len()]
    } else {
        route(&rows, targets, ordered)?
    };
    for (i, j) in network(rows.len(), targets.len()) {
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
    check_prefix(&rows, targets, ordered)
}

fn check_prefix(rows: &[Vec<Wire>], targets: &[Target], ordered: bool) -> Synth<()> {
    let zero = constant(0);
    let mut previous_live = constant(1);
    let mut previous_rank = constant(0);
    for i in 0..rows.len().max(targets.len()) {
        let row = rows.get(i);
        let live = row.map_or(&zero, |r| &r[0]);
        if let Some(target) = targets.get(i) {
            // The routed live flag is a bit. After padding the factor is
            // two, so the small integral head and live flag must both be
            // zero. Otherwise this is ordinary equality with the head.
            target.words[0].mul_equals(&(constant(2) - previous_live), live)?;
            previous_live = live.clone();
            for (k, word) in target.words.iter().enumerate().skip(1) {
                live.mul_equals(row.map_or(&zero, |r| &r[k]), word)?;
            }
            if ordered {
                // A public descent within the tie order needs a strictly
                // larger hidden rank. Other neighbours may have equal ranks.
                let rank = row.map_or(&zero, |r| &r[target.words.len()]);
                let delta = live * (rank - previous_rank - Wire::from(target.strict.clone()));
                delta.bounded_bits(14)?;
                previous_rank = rank.clone();
            }
        } else {
            live.require_zero()?;
        }
    }
    Ok(())
}

// Allocate equal occurrences to their released positions in increasing
// rank order. A hidden key can separate identical rows by other results.
// Unmatched rows take the remaining positions, including all padding.
fn route(rows: &[Vec<Wire>], targets: &[Target], ordered: bool) -> Synth<Vec<usize>> {
    let mut free = std::collections::HashMap::<Vec<Fr>, Vec<usize>>::new();
    let mut taken = vec![false; rows.len()];
    for (i, target) in targets.iter().enumerate().rev() {
        let key = target.words.value()?;
        if key[0] != Fr::from(0) && i < rows.len() {
            free.entry(key).or_default().push(i);
        }
    }
    let mut indices: Vec<_> = (0..rows.len()).collect();
    if ordered {
        let ranks = rows
            .iter()
            .map(|r| r.last().expect("rank").value())
            .collect::<Synth<Vec<_>>>()?;
        indices.sort_by_key(|&i| ranks[i]);
    }
    let mut order = vec![None; rows.len()];
    for i in indices {
        let cells = &rows[i][..rows[i].len() - usize::from(ordered)];
        if let Some(j) = free.get_mut(&cells.value()?).and_then(Vec::pop) {
            taken[j] = true;
            order[i] = Some(j);
        }
    }
    let mut rest = (0..rows.len()).filter(|&i| !taken[i]);
    Ok(order
        .into_iter()
        .map(|p| p.unwrap_or_else(|| rest.next().expect("one position per row")))
        .collect())
}

// Batcher's merge exchange (Knuth, volume 3, algorithm 5.2.2M). It sorts any
// length, so suitable switches exist for every routing.
fn network(n: usize, limit: usize) -> Vec<(usize, usize)> {
    let mut pairs = vec![];
    let k = limit.min(n);
    let prefix = k * n - k * (k + 1) / 2;
    let top = n.next_power_of_two() / 2;
    let mut p = top;
    'full: while p > 0 {
        let (mut q, mut r, mut d) = (top, 0, p);
        loop {
            pairs.extend((0..n - d).filter(|i| i & p == r).map(|i| (i, i + d)));
            if pairs.len() > prefix {
                break 'full;
            }
            if q == p {
                break;
            }
            d = q - p;
            q /= 2;
            r = p;
        }
        p /= 2;
    }
    // For a short prefix a sequence of minimum selections uses fewer
    // switches. Only the first limit destinations need their exact place.
    // Every other output still participates in the liveness check. Each
    // selection is a tournament. A switch adds one term to both of its
    // outputs, and a linear scan would add all of them to one row.
    if prefix < pairs.len() {
        pairs.clear();
        for i in 0..k {
            let mut d = 1;
            while i + d < n {
                pairs.extend((i..n - d).step_by(2 * d).map(|j| (j, j + d)));
                d *= 2;
            }
        }
    }
    pairs
}

#[cfg(test)]
mod tests;

fn computed(k: Fr, value: Fr) -> Result<Term> {
    if let Some(kind) = [INT, DEC, DEC_ZERO].into_iter().find(|&n| k == n.into()) {
        let bytes = (value + Fr::from(OFFSET)).into_bigint().to_bytes_le();
        let value = u128::from_le_bytes(bytes[..16].try_into().unwrap());
        if value >= OFFSET * 2 {
            return Err(Error::Capacity);
        }
        return Ok(number(value as i128 - OFFSET as i128, kind));
    }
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
        let minutes = i32::try_from(small(value + Fr::from(1000)));
        return minutes
            .map(|n| duration(n - 1000))
            .map_err(|_| Error::Encoding);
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
            let (output, _) = input.canonical(&[Fr::from(0); 2], Tie::Spelling).unwrap();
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
