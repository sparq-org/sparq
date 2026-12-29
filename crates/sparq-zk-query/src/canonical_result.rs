//! Canonical ASK and SELECT results: row order, blank-node labels and JCS bytes.
//! The statement carries the digest of these bytes (CIRC-25 item 7).

use crate::{
    answer::Answer,
    interp::{Cell, Row},
    interp_closed_order::OrderKey,
    plan::CommitmentHash,
    Error,
};
use oxrdf::Term;
use sha2::{Digest, Sha256};
use sparq_merkle_suite::key_class;
use std::cmp::Ordering;

const DIGEST_DOMAIN: u64 = u64::from_be_bytes(*b"VCQDIGST");

impl CommitmentHash {
    /// Digest arbitrary bytes with the hash that also forms the dataset commitment.
    pub fn digest(self, bytes: &[u8]) -> [u8; 32] {
        match self {
            Self::Sha256 => Sha256::digest(bytes).into(),
            Self::Poseidon2 => {
                use sparq_merkle_suite::poseidon as suite;
                suite::field_bytes(suite::hash_bytes(DIGEST_DOMAIN, bytes))
            }
        }
    }
}

impl Answer {
    /// The complete result as canonical bytes: JCS SPARQL results JSON for ASK
    /// and SELECT, RDFC-1.0 N-Quads for CONSTRUCT. Row order and blank-node
    /// labels are those of the answer: `encode_for_plan` checks the row order and
    /// the form `b<n>` of each label, and the circuit fixes the numbering, which
    /// follows its private table order.
    pub fn canonical_result(&self) -> Result<Vec<u8>, Error> {
        let (variables, rows) = match self {
            Self::Ask(value) => {
                return Ok(format!("{{\"boolean\":{value},\"head\":{{}}}}").into_bytes())
            }
            Self::Construct { ntriples } => return Ok(ntriples.clone().into_bytes()),
            Self::Select { variables, rows } => (variables, rows),
        };
        let mut columns: Vec<usize> = (0..variables.len()).collect();
        // JCS sorts member names by UTF-16 code unit.
        columns.sort_by(|&a, &b| variables[a].encode_utf16().cmp(variables[b].encode_utf16()));
        if columns
            .windows(2)
            .any(|c| variables[c[0]] == variables[c[1]])
        {
            return Err(Error::Invalid("result variables".into()));
        }
        let mut out = String::from("{\"head\":{\"vars\":[");
        separated(&mut out, variables, |out, v| {
            string(out, v);
            Ok(())
        })?;
        out.push_str("]},\"results\":{\"bindings\":[");
        separated(&mut out, rows, |out, row| {
            if row.len() != variables.len() {
                return Err(Error::Invalid("result row width".into()));
            }
            out.push('{');
            let bound = columns
                .iter()
                .filter_map(|&c| row[c].as_ref().map(|t| (&variables[c], t)));
            separated(out, bound, |out, (name, term)| {
                string(out, name);
                out.push(':');
                binding(out, term)
            })?;
            out.push('}');
            Ok(())
        })?;
        out.push_str("]}}");
        Ok(out.into_bytes())
    }
}

fn separated<T>(
    out: &mut String,
    items: impl IntoIterator<Item = T>,
    mut write: impl FnMut(&mut String, T) -> Result<(), Error>,
) -> Result<(), Error> {
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write(out, item)?;
    }
    Ok(())
}

fn string(out: &mut String, text: &str) {
    // serde_json escapes exactly as JCS requires.
    out.push_str(&serde_json::Value::from(text).to_string());
}

/// One SPARQL results JSON term, with members in JCS order.
fn binding(out: &mut String, term: &Term) -> Result<(), Error> {
    let (kind, value) = match term {
        Term::NamedNode(n) => ("uri", n.as_str()),
        Term::BlankNode(b) => ("bnode", b.as_str()),
        Term::Literal(l) => ("literal", l.value()),
        Term::Triple(_) => return Err(Error::Excluded("triple term".into())),
    };
    out.push('{');
    let mut language = None;
    if let Term::Literal(l) = term {
        if l.direction().is_some() {
            return Err(Error::Excluded("literal base direction".into()));
        }
        language = l.language();
        if language.is_none() && l.datatype() != oxrdf::vocab::xsd::STRING {
            out.push_str("\"datatype\":");
            string(out, l.datatype().as_str());
            out.push(',');
        }
    }
    out.push_str("\"type\":\"");
    out.push_str(kind);
    out.push_str("\",\"value\":");
    string(out, value);
    if let Some(tag) = language {
        out.push_str(",\"xml:lang\":");
        string(out, &tag.to_ascii_lowercase());
    }
    out.push('}');
    Ok(())
}

/// Position of a term in canonical term order, with unbound first. Blank nodes
/// compare equal because their labels are empty here.
fn term_key(term: Option<&Term>) -> (u8, String) {
    match term {
        None => (0, String::new()),
        Some(Term::BlankNode(_)) => (1, String::new()),
        Some(t @ Term::NamedNode(_)) => (2, t.to_string()),
        Some(t @ Term::Literal(_)) => (3, t.to_string()),
        Some(t @ Term::Triple(_)) => (4, t.to_string()),
    }
}

/// Position of an ORDER BY value: its class, its literal group, then its order
/// within that group. Value keys come from re-encoding the released term.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct ValueKey {
    class: u8,
    group: u8,
    key: [u8; 32],
    text: String,
    tag: String,
}

impl ValueKey {
    fn new(cell: Cell, term: Option<&Term>) -> Result<Self, Error> {
        use key_class::*;
        let mut value = Self {
            class: 0,
            group: 0,
            key: [0; 32],
            text: String::new(),
            tag: String::new(),
        };
        match term {
            None => {}
            Some(Term::BlankNode(_)) => value.class = 1,
            Some(Term::NamedNode(n)) => {
                value.class = 2;
                value.text = n.as_str().into();
            }
            Some(Term::Literal(l)) => {
                value.class = 3;
                value.group = match cell.key_class {
                    DECIMAL => 1,
                    STRING | STRING_PREFIX => 2,
                    BOOLEAN => 3,
                    DATE_TIME | LOCAL_DATE_TIME => 4,
                    DATE => 5,
                    NONE if l.language().is_some() => 6,
                    UNREPRESENTABLE => {
                        return Err(Error::Capacity("ORDER BY comparison capacity".into()))
                    }
                    DOUBLE => {
                        return Err(Error::Unsupported(
                            "ORDER BY double arithmetic pending".into(),
                        ))
                    }
                    _ => {
                        return Err(Error::Unsupported(
                            "ORDER BY literal datatype or lexical form".into(),
                        ))
                    }
                };
                // Strings compare by their entire spelling, other groups by value.
                if matches!(value.group, 2 | 6) {
                    value.text = l.value().into();
                    value.tag = l.language().unwrap_or("").into();
                } else {
                    value.key = cell.key;
                }
            }
            Some(Term::Triple(_)) => return Err(Error::Unsupported("ORDER BY term".into())),
        }
        Ok(value)
    }
}

/// One row's position in canonical row order.
pub(crate) struct RowKey {
    order: Vec<(ValueKey, bool)>,
    terms: Vec<(u8, String)>,
}

impl RowKey {
    pub fn compare(&self, other: &Self) -> Ordering {
        for ((a, descending), (b, _)) in self.order.iter().zip(&other.order) {
            let order = if *descending { b.cmp(a) } else { a.cmp(b) };
            if order != Ordering::Equal {
                return order;
            }
        }
        self.terms.cmp(&other.terms)
    }
}

/// Canonical row order keys: ORDER BY conditions in request order, then the
/// released columns by canonical term order. Equal keys differ only in blanks.
pub(crate) fn row_keys(
    terms: &[Vec<Option<Term>>],
    cells: &[Row],
    keys: &[OrderKey],
) -> Result<Vec<RowKey>, Error> {
    let mut timezones = vec![None; keys.len()];
    terms
        .iter()
        .zip(cells)
        .map(|(row, cells)| {
            let order = keys
                .iter()
                .zip(&mut timezones)
                .map(|(key, timezone)| {
                    let (Some(cell), Some(term)) = (cells.get(key.column), row.get(key.column))
                    else {
                        return Err(Error::Invalid("ORDER BY column".into()));
                    };
                    let value = ValueKey::new(*cell, term.as_ref())?;
                    if value.group == 4
                        && timezone
                            .replace(cell.key_class)
                            .is_some_and(|old| old != cell.key_class)
                    {
                        return Err(Error::Unsupported(
                            "ORDER BY mixed timezone comparison pending".into(),
                        ));
                    }
                    Ok((value, key.descending))
                })
                .collect::<Result<_, _>>()?;
            Ok(RowKey {
                order,
                terms: row.iter().map(|t| term_key(t.as_ref())).collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{BlankNode, Literal, NamedNode};

    fn text(answer: &Answer) -> String {
        String::from_utf8(answer.canonical_result().unwrap()).unwrap()
    }

    #[test]
    fn ask_and_construct_bytes_are_canonical() {
        assert_eq!(text(&Answer::Ask(true)), r#"{"boolean":true,"head":{}}"#);
        assert_eq!(text(&Answer::Ask(false)), r#"{"boolean":false,"head":{}}"#);
        let ntriples = "<urn:s> <urn:p> _:c14n0 .\n".to_string();
        assert_eq!(
            text(&Answer::Construct {
                ntriples: ntriples.clone()
            }),
            ntriples
        );
    }

    #[test]
    fn select_bytes_follow_the_results_format_in_jcs_order() {
        let answer = Answer::Select {
            variables: vec!["z".into(), "a".into(), "\u{e9}".into()],
            rows: vec![
                vec![
                    Some(BlankNode::new("b0").unwrap().into()),
                    None,
                    Some(NamedNode::new("urn:x").unwrap().into()),
                ],
                vec![
                    Some(Literal::from(7).into()),
                    Some(Literal::new_simple_literal("a\"\n\u{1}").into()),
                    Some(Literal::new_language_tagged_literal_unchecked("hi", "EN-gb").into()),
                ],
            ],
        };
        assert_eq!(
            text(&answer),
            concat!(
                r#"{"head":{"vars":["z","a","é"]},"results":{"bindings":["#,
                r#"{"z":{"type":"bnode","value":"b0"},"é":{"type":"uri","value":"urn:x"}},"#,
                r#"{"a":{"type":"literal","value":"a\"\n\u0001"},"#,
                r#""z":{"datatype":"http://www.w3.org/2001/XMLSchema#integer","type":"literal","value":"7"},"#,
                r#""é":{"type":"literal","value":"hi","xml:lang":"en-gb"}}]}}"#
            )
        );
        // The bytes parse to the same members under an independent reader.
        let json: serde_json::Value = serde_json::from_str(&text(&answer)).unwrap();
        assert_eq!(json["results"]["bindings"][1]["a"]["value"], "a\"\n\u{1}");
    }

    #[test]
    fn member_names_sort_by_utf16_code_unit() {
        // U+FFFD is one code unit above the surrogates that spell U+10000.
        let answer = Answer::Select {
            variables: vec!["\u{fffd}".into(), "\u{10000}".into()],
            rows: vec![vec![
                Some(NamedNode::new("urn:1").unwrap().into()),
                Some(NamedNode::new("urn:2").unwrap().into()),
            ]],
        };
        let text = text(&answer);
        assert!(text.find("urn:2") < text.find("urn:1"));
    }

    #[test]
    fn repeated_variables_have_no_canonical_result() {
        let answer = Answer::Select {
            variables: vec!["x".into(), "x".into()],
            rows: vec![],
        };
        assert!(answer.canonical_result().is_err());
    }

    #[test]
    fn digests_follow_the_selected_hash() {
        assert_eq!(
            CommitmentHash::Sha256.digest(b"abc")[..4],
            [0xba, 0x78, 0x16, 0xbf]
        );
        let poseidon = CommitmentHash::Poseidon2.digest(b"abc");
        assert_ne!(poseidon, CommitmentHash::Sha256.digest(b"abc"));
        assert_ne!(poseidon, CommitmentHash::Poseidon2.digest(b"abd"));
    }

    #[test]
    fn rows_without_conditions_follow_canonical_term_order() {
        let iri = |s: &str| Some(Term::from(NamedNode::new(s).unwrap()));
        let rows = [
            vec![None],
            vec![Some(BlankNode::new("b7").unwrap().into())],
            vec![iri("urn:a")],
            vec![iri("urn:b")],
            vec![Some(Literal::new_simple_literal("1").into())],
            vec![Some(Literal::from(1).into())],
            vec![Some(Literal::from(10).into())],
        ];
        let cells = vec![vec![Cell::default()]; rows.len()];
        let keys = row_keys(&rows, &cells, &[]).unwrap();
        assert!(keys
            .windows(2)
            .all(|k| k[0].compare(&k[1]) == Ordering::Less));
        let blanks = [
            vec![Some(Term::from(BlankNode::new("b0").unwrap()))],
            vec![Some(BlankNode::new("b1").unwrap().into())],
        ];
        let keys = row_keys(&blanks, &cells[..2], &[]).unwrap();
        assert_eq!(keys[0].compare(&keys[1]), Ordering::Equal);
    }
}
