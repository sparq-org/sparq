//! Canonical ASK and SELECT results: row order, blank-node labels and JCS bytes.
//! The statement carries the digest of these bytes (CIRC-25 item 7).

use crate::{answer::Answer, plan::CommitmentHash, Error};
use oxrdf::Term;
use sha2::{Digest, Sha256};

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
    /// labels are those of the answer, which `encode_for_plan` checks.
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
pub(crate) fn term_key(term: Option<&Term>) -> (u8, String) {
    match term {
        None => (0, String::new()),
        Some(Term::BlankNode(_)) => (1, String::new()),
        Some(t @ Term::NamedNode(_)) => (2, t.to_string()),
        Some(t @ Term::Literal(_)) => (3, t.to_string()),
        Some(t @ Term::Triple(_)) => (4, t.to_string()),
    }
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
        let terms = [
            None,
            Some(BlankNode::new("b7").unwrap().into()),
            iri("urn:a"),
            iri("urn:b"),
            Some(Literal::new_simple_literal("1").into()),
            Some(Literal::from(1).into()),
            Some(Literal::from(10).into()),
        ];
        assert!(terms
            .windows(2)
            .all(|t| term_key(t[0].as_ref()) < term_key(t[1].as_ref())));
        let blank = |s: &str| Term::from(BlankNode::new(s).unwrap());
        assert_eq!(term_key(Some(&blank("b0"))), term_key(Some(&blank("b1"))));
    }
}
