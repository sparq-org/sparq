//! Bind a canonical public bag by total cardinality and the occurrence count
//! of every distinct released row. No scan rank is part of the answer.
use super::{
    eval::{alloc, any},
    Database, Program,
};
use crate::{r1cs::*, relation::Slot, Error, Result};
use ark_bn254::Fr;
use ark_ff::{BigInteger, PrimeField};
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::Result as Synth;
use oxrdf::{BlankNode, Literal, NamedNode, Term};
use serde_json::{json, Value};
use sparq_merkle_suite::columns::table::*;
use std::collections::BTreeMap;

const LABELS: usize = 5;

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
    // Minimize over result-local bijections. A tie can change the private
    // opening but never the released bytes.
    fn canonical(&self) -> Result<(Self, Vec<BlankNode>)> {
        let mut names = vec![];
        for t in self.rows.iter().flatten().flatten() {
            if let Term::BlankNode(b) = t {
                if !names.contains(b) {
                    names.push(b.clone());
                }
                if names.len() > LABELS {
                    return Err(Error::Capacity);
                }
            }
        }
        let mut best = None;
        let mut order = names.clone();
        permutations(&mut order, 0, &mut |perm| {
            let mut candidate = self.clone();
            for t in candidate.rows.iter_mut().flatten().flatten() {
                if let Term::BlankNode(b) = t {
                    let i = perm.iter().position(|x| x == b).expect("complete mapping");
                    *b = BlankNode::new_unchecked(format!("b{i}"));
                }
            }
            candidate
                .rows
                .sort_by_cached_key(|r| binding(&self.variables, r).to_string());
            let key = candidate.json().to_string();
            if best.as_ref().is_none_or(|(k, _, _)| &key < k) {
                best = Some((key, candidate, perm.to_vec()));
            }
        });
        let (_, s, map) = best.expect("at least one bijection");
        Ok((s, map))
    }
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
    pub words: Vec<Fr>,
    pub labels: [Fr; LABELS],
}
impl Program {
    pub fn release(&self, select: Option<Select>) -> Result<Release> {
        let mut words = self
            .params
            .iter()
            .flat_map(|t| encode(t).expect("compiled"))
            .collect::<Vec<_>>();
        if let Some(names) = &self.names {
            let s = select.as_ref().ok_or(Error::Encoding)?;
            if s.variables != *names
                || s.rows.len() > self.limit
                || s.rows.iter().any(|r| r.len() != names.len())
            {
                return Err(Error::Capacity);
            }
            if s.canonical()?.0 != *s {
                return Err(Error::Encoding);
            }
            words.push(Fr::from(s.rows.len() as u64));
            let end = words.len() + self.limit * (1 + names.len());
            for run in s.rows.chunk_by(|a, b| a == b) {
                words.push(Fr::from(run.len() as u64));
                for cell in &run[0] {
                    words.push(match cell {
                        None => Fr::from(0),
                        Some(Term::BlankNode(b)) => {
                            Fr::from(1 + u64::from(b.as_str().as_bytes()[1] - b'0'))
                        }
                        Some(t) => {
                            if matches!(t,Term::Literal(l) if l.direction().is_some()) {
                                return Err(Error::Encoding);
                            }
                            encode(t).map_err(|_| Error::Encoding)?[0]
                        }
                    });
                }
            }
            words.resize(end, Fr::from(0));
        } else if select.is_some() {
            return Err(Error::Encoding);
        }
        Ok(Release {
            select,
            words,
            ..Default::default()
        })
    }
    pub fn blank(&self) -> Release {
        self.release(self.names.as_ref().map(|variables| Select {
            variables: variables.clone(),
            rows: vec![],
        }))
        .expect("empty bag")
    }
    pub fn evaluate(&self, slots: &[Slot]) -> Result<(bool, Release)> {
        let mut db = Database::default();
        let mut dictionary = BTreeMap::new();
        for iri in [crate::admission::ISSUERS, crate::admission::VERIFIED] {
            let t = NamedNode::new_unchecked(iri).into();
            dictionary.insert(encode(&t).expect("reserved")[0], t);
        }
        for t in &self.params {
            dictionary.insert(encode(t).expect("parameter")[0], t.clone());
        }
        for slot in slots {
            let _ = db.open(
                &Cs::None,
                self,
                slot,
                &Bit::constant(slot.selected),
                Wire::Constant(slot.authorization[7]),
                &constant(slot.count as u64),
            )?;
            for t in &slot.table.dictionary {
                dictionary.insert(encode(t).expect("imported")[0], t.clone());
            }
        }
        let rows = db.run(&Cs::None, self, &mut vec![])?;
        let answer = any(&rows).value()?;
        let Some(names) = &self.names else {
            return Ok((answer, self.blank()));
        };
        let mut labels = std::collections::HashMap::new();
        let mut result = Select {
            variables: names.clone(),
            rows: vec![],
        };
        for row in rows {
            if !row.live.value()? {
                continue;
            }
            if result.rows.len() >= self.limit {
                return Err(Error::Capacity);
            }
            let mut binding = vec![];
            for &v in &self.output {
                let c = row.get(v);
                let id = c.id.value()?;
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
                    return Err(Error::Encoding);
                });
            }
            result.rows.push(binding);
        }
        let (select, map) = result.canonical()?;
        let mut release = self.release(Some(select))?;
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
        words: &mut Vec<Wire>,
    ) -> Synth<Bit> {
        let rows = db.run(cs, self, words)?;
        if self.names.is_some() {
            let mut labels: Vec<Wire> = vec![];
            for id in r.labels {
                let wire = alloc(cs, id)?;
                for prior in &labels {
                    wire.conditional_enforce_not_equal(prior, &wire.is_neq(&constant(0))?)?;
                }
                labels.push(wire);
            }
            let public = r.words[3 * self.params.len()..]
                .iter()
                .map(|&x| alloc(cs, x))
                .collect::<Synth<Vec<_>>>()?;
            let total = rows
                .iter()
                .fold(constant(0), |n, r| n + Wire::from(r.live.clone()));
            total.enforce_equal(&public[0])?;
            let mut used = vec![Bit::FALSE; LABELS];
            for run in public[1..].chunks_exact(self.output.len() + 1) {
                let mut target = vec![];
                for id in &run[1..] {
                    let mut expected = id.clone();
                    let mut blank = Bit::FALSE;
                    for (i, b) in labels.iter().enumerate() {
                        let pick = id.is_eq(&constant(i as u64 + 1))?;
                        expected = pick.select(b, &expected)?;
                        used[i] |= &pick;
                        blank |= pick;
                    }
                    target.push((expected, blank));
                }
                let mut count = constant(0);
                for row in &rows {
                    let mut hit = row.live.clone();
                    for (&v, (expected, blank)) in self.output.iter().zip(&target) {
                        let cell = row.get(v);
                        hit &= cell.id.is_eq(expected)?
                            & cell.kind.is_eq(&constant(BLANK))?.is_eq(blank)?;
                    }
                    count += Wire::from(hit);
                }
                count.conditional_enforce_equal(&run[0], &run[0].is_neq(&constant(0))?)?;
            }
            for (on, id) in used.iter().zip(labels) {
                id.is_neq(&constant(0))?.enforce_equal(on)?;
            }
            words.extend(public);
        }
        Ok(any(&rows))
    }
}
