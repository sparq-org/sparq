//! Compare every pair. Neither a majority vote nor transitive closure is sound for ties.

use sparq_difftest::answer::{Answer, Compared};

use super::review::{DivergenceAllowlist, Review};
use super::{order_by_vars, query_form, Form};

type Comparison = Result<Compared, String>;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    NoOracle,
    Agree(Compared),
    SparqMismatch,
    Reviewed(Review),
    UnreviewedSplit,
    TriageIso(String),
}

#[derive(Debug)]
pub(super) struct Pairs {
    // In the order the references answered, followed by all distinct oracle pairs.
    sparq: Vec<Comparison>,
    oracles: Vec<Comparison>,
}

/// Compares two answers to a query, each from an engine or an entry point of sparq.
pub(super) fn compare(a: &Answer, b: &Answer, query: &str) -> Comparison {
    let order = order_by_vars(query).unwrap_or_default();
    let window = query.contains("LIMIT") || query.contains("OFFSET");
    a.compare(b, &order, window)
}

impl Pairs {
    pub(super) fn compare(sparq: &Answer, references: &[(&str, &Answer)], query: &str) -> Self {
        let compare = |a: &Answer, b: &Answer| compare(a, b, query);
        let mut native = Vec::new();
        let mut oracles = Vec::new();
        for (i, &(_, answer)) in references.iter().enumerate() {
            native.push(compare(sparq, answer));
            for &(_, other) in &references[..i] {
                oracles.push(compare(other, answer));
            }
        }
        Self {
            sparq: native,
            oracles,
        }
    }

    pub(super) fn split(&self) -> bool {
        self.oracles.iter().any(Result::is_err)
    }

    fn needs_review(&self) -> bool {
        self.split() || matches!(&self.sparq[..], [Err(_)])
    }

    fn classify(&self, review: Option<Review>) -> Verdict {
        if self.split() {
            return review.map_or(Verdict::UnreviewedSplit, Verdict::Reviewed);
        }
        let Some(first) = self.sparq.first() else {
            return Verdict::NoOracle;
        };
        if self.sparq.iter().any(Result::is_err) {
            if self.sparq.len() == 1 {
                if let Some(r) = review {
                    return Verdict::Reviewed(r);
                }
            }
            return Verdict::SparqMismatch;
        }
        for pair in self.sparq.iter().chain(&self.oracles) {
            if let Ok(Compared::TriageIso(why)) = pair {
                return Verdict::TriageIso(why.clone());
            }
        }
        Verdict::Agree(first.as_ref().unwrap().clone())
    }
}

pub(super) fn assess(
    allow: &DivergenceAllowlist,
    data: &str,
    query: &str,
    sparq: &Answer,
    references: &[(&str, &Answer)],
) -> (Pairs, Verdict) {
    let pairs = Pairs::compare(sparq, references, query);
    let review = if pairs.needs_review() && query_form(query) == Form::Select {
        allow.recognise(data, query, sparq, references)
    } else {
        None
    };
    let verdict = pairs.classify(review);
    (pairs, verdict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::oracle::{Oracle, Oxigraph};
    use crate::fuzz::review::Class;
    use crate::fuzz::summary::Summary;
    use sparq_difftest::answer::Table;
    use sparq_difftest::{Solution, Term};

    fn values(xs: &[&str]) -> Answer {
        Answer::Solutions(Table {
            vars: vec!["s".into()],
            rows: xs
                .iter()
                .map(|x| Solution::from([("s".into(), Term::Iri(format!("http://ex/{x}")))]))
                .collect(),
        })
    }

    const Q: &str = "SELECT ?s WHERE { ?s ?p ?o }";
    const DATA: &str = "@prefix ex: <http://ex/> . ex:a ex:val 1 . ex:b ex:val \"hi\" .";
    const FILTER: &str =
        "PREFIX ex: <http://ex/>\nSELECT ?s WHERE { ?s ex:val ?v FILTER(?v != 2) }";

    #[test]
    fn agreement_wrong_value_and_unreviewed_split() {
        let same = values(&["a"]);
        let wrong = values(&["b"]);
        let both = [("oxigraph", &same), ("jena", &same)];
        assert_eq!(
            Pairs::compare(&same, &both, Q).classify(None),
            Verdict::Agree(Compared::Multiset)
        );
        assert_eq!(
            Pairs::compare(&wrong, &both, Q).classify(None),
            Verdict::SparqMismatch
        );
        let split = [("oxigraph", &same), ("jena", &wrong)];
        for answer in [&same, &wrong, &values(&["c"])] {
            assert_eq!(
                Pairs::compare(answer, &split, Q).classify(None),
                Verdict::UnreviewedSplit
            );
        }
    }

    #[test]
    fn missing_answers_and_cardinality_only_windows() {
        let a = values(&["a"]);
        let b = values(&["b"]);
        assert_eq!(Pairs::compare(&a, &[], Q).classify(None), Verdict::NoOracle);
        for oracle in ["jena", "oxigraph"] {
            assert_eq!(
                Pairs::compare(&a, &[(oracle, &a)], Q).classify(None),
                Verdict::Agree(Compared::Multiset)
            );
            assert_eq!(
                Pairs::compare(&a, &[(oracle, &b)], Q).classify(None),
                Verdict::SparqMismatch
            );
        }
        let window = format!("{Q} LIMIT 1");
        let refs = [("oxigraph", &a), ("jena", &b)];
        assert_eq!(
            Pairs::compare(&a, &refs, &window).classify(None),
            Verdict::Agree(Compared::SkippedRowChoice)
        );
        assert_eq!(
            Pairs::compare(&values(&[]), &refs, &window).classify(None),
            Verdict::SparqMismatch
        );
    }

    #[test]
    fn neither_pairwise_disagreement_nor_iso_triage_is_transitive_agreement() {
        let ok = Ok(Compared::Ordered);
        let mismatch = Err("different order".to_string());
        let mut pairs = Pairs {
            sparq: vec![ok.clone(), ok.clone()],
            oracles: vec![mismatch.clone()],
        };
        assert_eq!(pairs.classify(None), Verdict::UnreviewedSplit);
        pairs.oracles[0] = Ok(Compared::TriageIso("budget".into()));
        assert_eq!(pairs.classify(None), Verdict::TriageIso("budget".into()));
        pairs.oracles[0] = ok;
        pairs.sparq[1] = mismatch;
        let review = Review {
            class: Class::CrossFamily,
            correct: true,
        };
        assert_eq!(pairs.classify(Some(review)), Verdict::SparqMismatch);
    }

    #[test]
    fn class_checks_sparq_and_both_oracles_even_at_the_right_count() {
        let allow = DivergenceAllowlist::load().unwrap();
        let oxi = Oxigraph.eval(DATA, FILTER).unwrap();
        let strict = values(&["a"]);
        let wrong = values(&["b"]);
        let refs = [("oxigraph", &oxi), ("jena", &strict)];
        for (oracles, answer, correct) in [
            (&refs[..], &strict, true),
            (&refs[..], &wrong, false),
            (&refs[..], &oxi, false),
            (&refs[..1], &strict, true),
            (&refs[..1], &wrong, false),
        ] {
            let (_, v) = assess(&allow, DATA, FILTER, answer, oracles);
            assert_eq!(
                v,
                Verdict::Reviewed(Review {
                    class: Class::CrossFamily,
                    correct
                })
            );
            let mut summary = Summary::default();
            summary.record(&v, oracles.len(), false);
            assert_eq!(summary.failed(), !correct);
        }
        for unrecognised in [
            [("oxigraph", &strict), ("jena", &oxi)],
            [("oxigraph", &oxi), ("jena", &wrong)],
            [("oxigraph", &values(&["a", "c"])), ("jena", &strict)],
        ] {
            let (_, v) = assess(&allow, DATA, FILTER, &strict, &unrecognised);
            assert_eq!(v, Verdict::UnreviewedSplit);
        }
    }

    #[test]
    fn jena_classes_require_the_exact_departure_and_the_correct_bindings() {
        let data = r#"@prefix ex: <http://ex/> .
            @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            ex:a ex:dbl 6e0 ; ex:name "nm1"@en .
            ex:b ex:dbl "NaN"^^xsd:double ; ex:name "nm2" .
            ex:c ex:dbl 5e0 ; ex:name "nm3" ."#;
        let allow = DivergenceAllowlist::load().unwrap();
        for (class, pattern, alternative) in [
            (
                Class::JenaNan,
                "?s ex:dbl ?d FILTER(?d > 5.0)",
                "?s ex:dbl ?d FILTER(?s != ex:c)",
            ),
            (
                Class::JenaRegex,
                r#"?s ex:name ?n FILTER(REGEX(STR(?n), "^nm[0-2]$"))"#,
                "?s ex:name ?n FILTER(false)",
            ),
        ] {
            let query = |body| format!("PREFIX ex: <http://ex/>\nSELECT * WHERE {{ {body} }}");
            let q = query(pattern);
            let strict = Oxigraph.eval(data, &q).unwrap();
            let departing = Oxigraph.eval(data, &query(alternative)).unwrap();
            let mut wrong = strict.clone();
            let Answer::Solutions(t) = &mut wrong else {
                unreachable!()
            };
            t.rows[0].insert("s".into(), Term::Iri("http://ex/wrong".into()));
            let refs = [("oxigraph", &strict), ("jena", &departing)];
            for (a, correct) in [(&strict, true), (&wrong, false), (&departing, false)] {
                let (_, verdict) = assess(&allow, data, &q, a, &refs);
                assert_eq!(verdict, Verdict::Reviewed(Review { class, correct }));
            }
            for refs in [
                [("oxigraph", &strict), ("jena", &wrong)],
                [("oxigraph", &wrong), ("jena", &departing)],
                [("oxigraph", &departing), ("jena", &strict)],
            ] {
                assert_eq!(
                    assess(&allow, data, &q, &strict, &refs).1,
                    Verdict::UnreviewedSplit
                );
            }
            let changed = q.replace("FILTER(", "FILTER(true) FILTER(");
            assert_eq!(
                assess(&allow, data, &changed, &strict, &refs).1,
                Verdict::UnreviewedSplit
            );
        }
    }
}
