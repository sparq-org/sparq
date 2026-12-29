//! Reconstruct both readings of each reviewed divergence, independently of the query engines.

use std::collections::BTreeSet;

use oxigraph::io::{RdfFormat, RdfParser};
use sparq_difftest::answer::{Answer, Compared, Table};
use sparq_difftest::filter::{
    filter_equality, float_greater_than, name_matches_range, Equality, GreaterThan,
};
use sparq_difftest::term::{XSD, XSD_STRING};
use sparq_difftest::{term_equal_rdf, Solution, Term};

use crate::neutral::neutral_triple;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Class {
    CrossFamily,
    BnodeIri,
    JenaNan,
    JenaRegex,
}

const CLASSES: [Class; 4] = [
    Class::CrossFamily,
    Class::BnodeIri,
    Class::JenaNan,
    Class::JenaRegex,
];

impl Class {
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::CrossFamily => "cross-family-eq-type-error",
            Self::BnodeIri => "bnode-iri-inequality",
            Self::JenaNan => "jena-nan-greater-than",
            Self::JenaRegex => "jena-regex-omitted-flags",
        }
    }

    fn departure(self) -> (&'static str, &'static str) {
        match self {
            Self::CrossFamily => ("oxigraph", "oracle-non-conformance"),
            Self::BnodeIri => ("qlever", "spec-ambiguity"),
            Self::JenaNan | Self::JenaRegex => ("jena", "oracle-non-conformance"),
        }
    }
}

pub(super) struct DivergenceAllowlist {
    pub source: String,
    classes: BTreeSet<Class>,
}

const DEFAULT_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../bench/differential-divergences.json"
);

impl DivergenceAllowlist {
    pub(super) fn load() -> Result<Self, String> {
        let path = std::env::var("SPARQ_FUZZ_DIVERGENCES").unwrap_or_else(|_| DEFAULT_PATH.into());
        let s = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
        Self::from_json(&s, &path).map_err(|e| format!("{path}: {e}"))
    }

    fn from_json(s: &str, source: &str) -> Result<Self, String> {
        let doc: serde_json::Value = serde_json::from_str(s).map_err(|e| e.to_string())?;
        let mut classes = BTreeSet::new();
        for entry in doc["classes"].as_array().ok_or("expected classes array")? {
            let id = entry["id"].as_str().ok_or("missing class id")?;
            // This existing class has its own recogniser and tests in update_fuzz.rs.
            if id == "update-oxigraph-integer-lexical-canonicalization" {
                continue;
            }
            let class = CLASSES
                .into_iter()
                .find(|c| c.id() == id)
                .ok_or_else(|| format!("class {id:?} has no recogniser"))?;
            if !classes.insert(class) {
                return Err(format!("duplicate class {id}"));
            }
            let (engine, kind) = class.departure();
            if entry["engines"] != serde_json::json!([engine]) || entry["kind"] != kind {
                return Err(format!("{id}: recogniser expects {engine} / {kind}"));
            }
            for key in ["spec", "shape", "adjudication", "handling", "bead"] {
                if entry[key].as_str().is_none_or(|s| s.trim().is_empty()) {
                    return Err(format!("{id}: missing {key}"));
                }
            }
            if let Some(link) = entry.get("upstream") {
                if !link.as_str().is_some_and(|s| s.starts_with("https://")) {
                    return Err(format!("{id}: invalid upstream link"));
                }
            }
        }
        for class in CLASSES {
            if !classes.contains(&class) {
                return Err(format!("recogniser {} has no class", class.id()));
            }
        }
        Ok(Self {
            source: source.into(),
            classes,
        })
    }

    pub(super) fn contains(&self, class: Class) -> bool {
        self.classes.contains(&class)
    }

    pub(super) fn ids(&self) -> Vec<&'static str> {
        self.classes.iter().map(|class| class.id()).collect()
    }

    /// A split matches only if the departing engine gives precisely the alternative answer
    /// and every other reference gives precisely the expected answer. Check sparq separately.
    pub(super) fn recognise(
        &self,
        data: &str,
        query: &str,
        sparq: &Answer,
        references: &[(&str, &Answer)],
    ) -> Option<Review> {
        let models = derive(data, query)?;
        let class = models.class?;
        let (departing, _) = class.departure();
        if !self.contains(class) || !references.iter().any(|(name, _)| *name == departing) {
            return None;
        }
        let matches = |a: &Answer, b: &Table| {
            matches!(a, Answer::Solutions(t) if matches!(t.compare(b,&[],false),
                Ok(Compared::Multiset | Compared::Isomorphic)))
        };
        for &(name, answer) in references {
            let target = if name == departing {
                &models.alternative
            } else {
                &models.expected
            };
            if !matches(answer, target) {
                return None;
            }
        }
        Some(Review {
            class,
            correct: matches(sparq, &models.expected),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Review {
    pub class: Class,
    pub correct: bool,
}

struct Filter {
    var: &'static str,
    predicate: Term,
    join_name: bool,
    project_all: bool,
    condition: Condition,
}

enum Condition {
    Equality { negated: bool, rhs: Term },
    Greater(i16),
    Regex(u8),
}

impl Condition {
    /// Return the specified and alternative FILTER results, and the reason for any difference.
    fn readings(&self, value: &Term) -> Option<(bool, bool, Option<Class>)> {
        let same = |keep| (keep, keep, None);
        Some(match self {
            Self::Equality { negated, rhs } => match filter_equality(value, rhs)? {
                Equality::CrossFamily if *negated => (false, true, Some(Class::CrossFamily)),
                Equality::CrossFamily => same(false),
                Equality::Value(_)
                    if *negated && matches!((value, rhs), (Term::Blank(_), Term::Iri(_))) =>
                {
                    (true, false, Some(Class::BnodeIri))
                }
                Equality::Value(eq) => same(eq != *negated),
            },
            Self::Greater(n) => match float_greater_than(value, *n)? {
                GreaterThan::NaN => (false, true, Some(Class::JenaNan)),
                GreaterThan::Value(keep) => same(keep),
            },
            Self::Regex(k) => match name_matches_range(value, *k)? {
                true => (true, false, Some(Class::JenaRegex)),
                false => same(false),
            },
        })
    }
}

// Match the entire generator shape. An extra filter, projection or modifier invalidates the model.
fn parse_filter(query: &str) -> Option<Filter> {
    let q = query.strip_prefix("PREFIX ex: <http://ex/>\n")?;
    let q = q
        .strip_prefix("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n")
        .unwrap_or(q);
    let (projection, body) = q.strip_prefix("SELECT ")?.split_once(" WHERE { ?s ")?;
    let project_all = match projection {
        "*" => true,
        "?s" => false,
        _ => return None,
    };
    let (pattern, expression) = body.strip_suffix(") }")?.split_once(" FILTER(")?;
    if project_all && pattern == "ex:dbl ?d" {
        let n = expression
            .strip_prefix("?d > ")?
            .strip_suffix(".0")?
            .parse::<i16>()
            .ok()?;
        if !(-100..100).contains(&n) || expression != format!("?d > {n}.0") {
            return None;
        }
        return Some(Filter {
            var: "d",
            predicate: Term::Iri("http://ex/dbl".into()),
            join_name: false,
            project_all,
            condition: Condition::Greater(n),
        });
    }
    if project_all && pattern == "ex:name ?n" {
        let k = expression
            .strip_prefix("REGEX(STR(?n), \"^nm[0-")?
            .strip_suffix("]$\")")?;
        let [digit @ b'0'..=b'5'] = k.as_bytes() else {
            return None;
        };
        return Some(Filter {
            var: "n",
            predicate: Term::Iri("http://ex/name".into()),
            join_name: false,
            project_all,
            condition: Condition::Regex(digit - b'0'),
        });
    }
    let joined = pattern.strip_suffix(" . ?s ex:name ?n");
    let (predicate, var) = match joined.unwrap_or(pattern) {
        "ex:val ?v" => ("val", "v"),
        "ex:age ?a" => ("age", "a"),
        _ => return None,
    };
    let tail = expression.strip_prefix('?')?.strip_prefix(var)?;
    let (negated, rhs) = if let Some(constant) = tail.strip_prefix(" != ") {
        (true, constant)
    } else {
        (false, tail.strip_prefix(" = ")?)
    };
    Some(Filter {
        var,
        predicate: Term::Iri(format!("http://ex/{predicate}")),
        join_name: joined.is_some(),
        project_all,
        condition: Condition::Equality {
            negated,
            rhs: constant(rhs)?,
        },
    })
}

fn constant(rhs: &str) -> Option<Term> {
    if rhs == "ex:n0" {
        return Some(Term::Iri("http://ex/n0".into()));
    }
    let (lexical, datatype) = if let Some(lit) = rhs.strip_prefix('"') {
        let (lex, suffix) = lit.split_once('"')?;
        if lex.contains('\\') {
            return None;
        }
        let datatype = if suffix.is_empty() {
            XSD_STRING.into()
        } else {
            let local = suffix.strip_prefix("^^xsd:")?;
            if !matches!(local, "int" | "integer" | "decimal" | "boolean") {
                return None;
            }
            format!("{XSD}{local}")
        };
        (lex, datatype)
    } else {
        rhs.parse::<i64>().ok()?;
        (rhs, format!("{XSD}integer"))
    };
    Some(Term::Literal {
        lexical: lexical.into(),
        datatype,
        lang: None,
    })
}

pub(super) struct Models {
    pub class: Option<Class>,
    pub expected: Table,
    alternative: Table,
}

/// Read the input triples, without asking either query evaluator to execute even the join.
pub(super) fn derive(data: &str, query: &str) -> Option<Models> {
    let f = parse_filter(query)?;
    let name = Term::Iri("http://ex/name".into());
    let mut triples: Vec<[Term; 3]> = Vec::new();
    for quad in RdfParser::from_format(RdfFormat::Turtle).for_reader(data.as_bytes()) {
        let t = neutral_triple(&quad.ok()?.into());
        if !term_equal_rdf(&t[1], &f.predicate) && !(f.join_name && term_equal_rdf(&t[1], &name)) {
            continue;
        }
        if !triples
            .iter()
            .any(|x| x.iter().zip(&t).all(|(a, b)| term_equal_rdf(a, b)))
        {
            triples.push(t);
        }
    }
    let mut vars = vec!["s".to_string()];
    if f.project_all {
        vars.push(f.var.into());
        if f.join_name {
            vars.push("n".into());
        }
    }
    let table = Table { vars, rows: vec![] };
    let mut models = Models {
        class: None,
        expected: table.clone(),
        alternative: table,
    };
    for [s, p, v] in &triples {
        if !term_equal_rdf(p, &f.predicate) {
            continue;
        }
        let (strict, other, class) = f.condition.readings(v)?;
        let mut emit = |n: Option<&Term>| {
            let mut row = Solution::from([("s".into(), s.clone())]);
            if f.project_all {
                row.insert(f.var.into(), v.clone());
                if let Some(n) = n {
                    row.insert("n".into(), n.clone());
                }
            }
            models.class = models.class.or(class);
            if strict {
                models.expected.rows.push(row.clone());
            }
            if other {
                models.alternative.rows.push(row);
            }
        };
        if f.join_name {
            for [subject, predicate, n] in &triples {
                if term_equal_rdf(subject, s) && term_equal_rdf(predicate, &name) {
                    emit(Some(n));
                }
            }
        } else {
            emit(None);
        }
    }
    Some(models)
}

#[cfg(test)]
mod tests;
