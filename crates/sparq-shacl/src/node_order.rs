//! Term observations for the shared SPARQL total-order algorithm.
use oxrdf::{Literal, NamedNode, NamedOrBlankNode, Term};
use sparq_core::temporal::ExactTemporal;
use sparq_substrate::compare::{compare_terms, CompareTerm, LiteralKind, TermClass};
use sparq_substrate::numeric::{cmp_plain_decimal, f64_exact_decimal};
use std::cmp::Ordering;

#[derive(Clone, Copy)]
enum Node<'a> {
    Term(&'a Term),
    Subject(&'a NamedOrBlankNode),
    Predicate(&'a NamedNode),
}

struct Ordered<'a> {
    node: Node<'a>,
    numeric: Option<f64>,
    kind: LiteralKind,
}

impl<'a> Ordered<'a> {
    fn new(term: &'a Term) -> Self {
        let mut result = Self {
            node: Node::Term(term),
            numeric: None,
            kind: LiteralKind::Other,
        };
        if let Term::Literal(literal) = term {
            result.numeric =
                sparq_core::numeric_literal_valid(literal.value(), literal.datatype().as_str())
                    .then(|| {
                        sparq_core::numeric_lexical_f64(
                            literal.value(),
                            literal.datatype().as_str(),
                        )
                    })
                    .flatten();
            result.kind = if result.numeric.is_some() {
                LiteralKind::Numeric
            } else if boolean(literal).is_some() {
                LiteralKind::Boolean
            } else if ExactTemporal::of_lit(literal.value(), literal.datatype().as_str()).is_some()
            {
                if literal.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#date" {
                    LiteralKind::Date
                } else {
                    LiteralKind::DateTime
                }
            } else if literal.language().is_some() {
                LiteralKind::Lang
            } else if literal.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#string" {
                LiteralKind::String
            } else {
                LiteralKind::Other
            };
        }
        result
    }

    fn literal(&self) -> Option<&'a Literal> {
        match self.node {
            Node::Term(Term::Literal(l)) => Some(l),
            _ => None,
        }
    }

    fn exact_lexical(&self) -> Option<&str> {
        let literal = self.literal()?;
        (self.numeric.is_some()
            && (sparq_core::is_integer_datatype(literal.datatype().as_str())
                || literal.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#decimal"))
            .then_some(literal.value())
    }
}

fn boolean(literal: &Literal) -> Option<bool> {
    if literal.datatype().as_str() != "http://www.w3.org/2001/XMLSchema#boolean" {
        return None;
    }
    match literal.value() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn exact_float(lexical: &str, float: f64) -> Option<Ordering> {
    if float == f64::INFINITY {
        return Some(Ordering::Less);
    }
    if float == f64::NEG_INFINITY {
        return Some(Ordering::Greater);
    }
    cmp_plain_decimal(lexical, &f64_exact_decimal(float)?)
}

impl CompareTerm for Ordered<'_> {
    fn term_class(&self) -> TermClass {
        match self.node {
            Node::Term(Term::BlankNode(_)) | Node::Subject(NamedOrBlankNode::BlankNode(_)) => {
                TermClass::Blank
            }
            Node::Term(Term::NamedNode(_))
            | Node::Subject(NamedOrBlankNode::NamedNode(_))
            | Node::Predicate(_) => TermClass::Iri,
            Node::Term(Term::Literal(_)) => TermClass::Literal,
            Node::Term(Term::Triple(_)) => TermClass::Triple,
        }
    }
    fn literal_kind(&self) -> LiteralKind {
        self.kind
    }
    fn value_str(&self) -> Option<String> {
        Some(match self.node {
            Node::Term(Term::BlankNode(b)) | Node::Subject(NamedOrBlankNode::BlankNode(b)) => {
                b.as_str().to_string()
            }
            Node::Term(Term::NamedNode(n))
            | Node::Subject(NamedOrBlankNode::NamedNode(n))
            | Node::Predicate(n) => n.as_str().to_string(),
            Node::Term(Term::Literal(l)) => l.value().to_string(),
            Node::Term(Term::Triple(_)) => return None,
        })
    }
    fn as_f64(&self) -> Option<f64> {
        self.numeric
    }
    fn exact_cmp(&self, other: &Self) -> Option<Ordering> {
        match (self.exact_lexical(), other.exact_lexical()) {
            (Some(a), Some(b)) => cmp_plain_decimal(a, b),
            (Some(a), None) => exact_float(a, other.numeric?),
            (None, Some(b)) => exact_float(b, self.numeric?).map(Ordering::reverse),
            (None, None) => Some(Ordering::Equal),
        }
    }
    fn strict_cmp(&self, other: &Self) -> Option<Ordering> {
        let (a, b) = (self.literal()?, other.literal()?);
        if let (Some(a), Some(b)) = (boolean(a), boolean(b)) {
            return Some(a.cmp(&b));
        }
        let a = ExactTemporal::of_lit(a.value(), a.datatype().as_str())?;
        let b = ExactTemporal::of_lit(b.value(), b.datatype().as_str())?;
        Some(a.compare_total(b))
    }
    fn triple_parts(&self) -> Option<[Self; 3]> {
        let Node::Term(Term::Triple(triple)) = self.node else {
            return None;
        };
        Some([
            Self {
                node: Node::Subject(&triple.subject),
                numeric: None,
                kind: LiteralKind::Other,
            },
            Self {
                node: Node::Predicate(&triple.predicate),
                numeric: None,
                kind: LiteralKind::Other,
            },
            Self::new(&triple.object),
        ])
    }
}

pub(super) fn compare(a: &Term, b: &Term) -> Ordering {
    compare_terms(&Ordered::new(a), &Ordered::new(b)).unwrap_or(Ordering::Equal)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values of one type sort by value, however they are written, also inside a triple term.
    #[test]
    fn values_sort_before_their_spelling() {
        let literal = |value: &str, datatype: &str| -> Term {
            let xsd = format!("http://www.w3.org/2001/XMLSchema#{datatype}");
            Literal::new_typed_literal(value, NamedNode::new_unchecked(xsd)).into()
        };
        let within = |object: &Term| -> Term {
            let [s, p] = ["urn:s", "urn:p"].map(NamedNode::new_unchecked);
            Term::Triple(Box::new(oxrdf::Triple::new(s, p, object.clone())))
        };
        for (datatype, less, greater) in [
            ("boolean", "false", "1"),
            ("boolean", "0", "true"),
            ("boolean", "false", "true"),
            ("integer", "9", "10"),
            (
                "dateTime",
                "2024-03-15T13:00:00+02:00",
                "2024-03-15T12:00:00Z",
            ),
        ] {
            let (a, b) = (literal(less, datatype), literal(greater, datatype));
            for (a, b) in [(within(&a), within(&b)), (a, b)] {
                assert_eq!(compare(&a, &b), Ordering::Less, "{a} / {b}");
                assert_eq!(compare(&b, &a), Ordering::Greater, "{b} / {a}");
            }
        }
        // Every way to write a boolean sorts among the booleans.
        for boolean in ["true", "1", "false", "0"] {
            let (boolean, text) = (literal(boolean, "boolean"), literal("a", "string"));
            assert_eq!(compare(&boolean, &text), Ordering::Less, "{boolean}");
        }
        // Strings that look like booleans are none.
        let word = literal("false", "string");
        for digit in ["0", "1"] {
            assert_eq!(compare(&literal(digit, "string"), &word), Ordering::Less);
        }
    }

    /// `sh:orderBy` sorts with this comparator, so a cycle could make that sort panic.
    #[test]
    fn compare_is_a_total_order() {
        let mut terms: Vec<Term> = vec![NamedNode::new_unchecked("http://ex/a").into()];
        terms.push(oxrdf::BlankNode::new_unchecked("b").into());
        for (datatype, lexicals) in [
            ("boolean", "0 1 false true maybe 2 TRUE"),
            ("integer", "0 -0 +1 2 10 9007199254740993 170141183460469231731687303715884105728 abc 1.5"),
            ("decimal", "0.1 1.0 1701411834604692317316873037158841057.27 1701411834604692352734621658681180161 1e0"),
            ("double", "NaN INF -INF -0.0 0.1 1 9007199254740992 1.7014118346046924E36 inf"),
            ("float", "NaN 0.1 16777217 1E39 nan"),
            ("dateTime", "2024-03-15T12:00:00-01:00 2024-03-15T14:00:00+01:00 2024-03-15T13:00:00 2024-03-16T03:00:00 garbage"),
            ("dateTimeStamp", "2024-03-15T13:00:00Z 2024-03-15T13:00:00"),
            ("date", "2024-03-15 2024-03-15Z 2024-03-15+14:00 2024-03-14-12:00 2024-13-01"),
            ("time", "13:00:00 13:00:00Z 14:00:00+01:00 noon"),
            ("duration", "P1Y P12M P30D x"),
            ("string", "1 2 10 true a"),
        ] {
            let datatype =
                NamedNode::new_unchecked(format!("http://www.w3.org/2001/XMLSchema#{datatype}"));
            terms.extend(
                lexicals
                    .split(' ')
                    .map(|v| Literal::new_typed_literal(v, datatype.clone()).into()),
            );
        }
        for (value, tag) in [("a", "en"), ("a", "fr"), ("1", "en")] {
            terms.push(Literal::new_language_tagged_literal_unchecked(value, tag).into());
        }
        terms.push(Literal::new_typed_literal("1", NamedNode::new_unchecked("http://ex/d")).into());
        for object in terms.clone() {
            terms.push(Term::Triple(Box::new(oxrdf::Triple::new(
                NamedNode::new_unchecked("http://ex/s"),
                NamedNode::new_unchecked("http://ex/p"),
                object,
            ))));
        }
        let n = terms.len();
        let order: Vec<Vec<Ordering>> = terms
            .iter()
            .map(|a| terms.iter().map(|b| compare(a, b)).collect())
            .collect();
        for i in 0..n {
            for j in 0..n {
                let (a, b) = (&terms[i], &terms[j]);
                assert_eq!(order[i][j], order[j][i].reverse(), "{a} / {b}");
                for k in 0..n {
                    let cycle = order[i][j] != Ordering::Greater
                        && order[j][k] != Ordering::Greater
                        && order[i][k] == Ordering::Greater;
                    assert!(!cycle, "{a} <= {b} <= {}", terms[k]);
                }
            }
        }
    }
}
