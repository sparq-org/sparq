//! Parse once, expose every BGP binding to trace the contributing facts,
//! then apply FILTER and the requested projection. On the verifier
//! side a hidden FILTER is a lookup in the verified range relation.
use crate::filters::{filters, satisfies};
use crate::patterns::{check_levels, Patterns};
use crate::range::Bounds;
use crate::{Answer, Error, Fact, Profile, Result, Selection, View};
use oxrdf::{BlankNode, Literal, Term, Variable};
use spargebra::algebra::{Expression, GraphPattern as Pattern};
use spargebra::term::TermPattern;
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::{
    query_prepared_with_budget_detailed, EbvSemantics, PreparedQuery, QueryBudget, QueryFailure,
};
use std::cell::LazyCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const MAX_ROWS: usize = 100_000;
/// Working rows with their computed terms, if a query has visible expressions.
const MAX_BYTES: usize = 1 << 28;

pub(crate) type Row = HashMap<Variable, Term>;
pub(crate) type Claims = HashSet<(BlankNode, Variable, usize)>;

#[derive(PartialEq)]
enum Evaluation {
    StrictWallet,
    AvailableWallet,
    SignedView,
}

enum Form {
    Ask,
    Construct {
        variables: Vec<Variable>,
        template: Vec<[TermPattern; 3]>,
    },
    Select {
        variables: Vec<Variable>,
        distinct: bool,
    },
}

impl Form {
    fn projection(&self) -> &[Variable] {
        match self {
            Self::Ask => &[],
            Self::Select { variables, .. } | Self::Construct { variables, .. } => variables,
        }
    }

    // A SELECT row has its whole projection. SPARQL omits a template triple
    // that is not valid RDF, so the graph can lack a term of the solution.
    fn shows(&self, row: &Row, var: &Variable) -> bool {
        let Self::Construct { template, .. } = self else {
            return true;
        };
        let term = |part: &TermPattern| match part {
            TermPattern::Variable(v) => row.get(v).cloned(),
            // The label does not matter here.
            TermPattern::BlankNode(node) => Some(node.clone().into()),
            _ => Term::try_from(part.clone()).ok(),
        };
        template.iter().any(|triple| {
            triple
                .iter()
                .any(|part| matches!(part, TermPattern::Variable(v) if v == var))
                && matches!(triple.each_ref().map(term), [Some(s), Some(p), Some(_)] if is_rdf(&s, &p))
        })
    }
}

fn is_rdf(subject: &Term, predicate: &Term) -> bool {
    !matches!(subject, Term::Literal(_)) && matches!(predicate, Term::NamedNode(_))
}

pub(crate) struct Plan {
    v1: bool,
    form: Form,
    group: Vec<Variable>,
    pub(super) limit: Option<usize>,
    prepared: PreparedQuery,
    plaintext: Option<PreparedQuery>,
    patterns: Patterns,
}

// Whether the query itself, not a subquery, groups its solutions.
fn groups_solutions(mut pattern: &Pattern) -> bool {
    if let Pattern::Slice { inner, .. } = pattern {
        pattern = inner;
    }
    if let Pattern::Project { inner, .. } = pattern {
        pattern = inner;
    }
    if let Pattern::OrderBy { inner, .. } = pattern {
        pattern = inner;
    }
    // A VALUES clause at the end is joined to the groups.
    if let Pattern::Join { left, .. } = pattern {
        pattern = left;
    }
    if let Pattern::Filter { inner, .. } = pattern {
        pattern = inner;
    }
    matches!(pattern, Pattern::Group { .. })
}

// Whether a valid ASK query has a solution modifier. The algebra does not
// tell a HAVING condition from a filter inside the pattern. Another condition
// at the end of the text stays alone only if the query has no HAVING, and it
// is no longer a query after any later modifier.
fn ask_has_modifier(text: &str) -> bool {
    let probe = SparqlParser::new().parse_query(&format!("{text}\nHAVING(true)"));
    let Ok(Query::Ask {
        pattern: Pattern::Project { inner, .. },
        ..
    }) = probe
    else {
        return true;
    };
    !matches!(&*inner, Pattern::Filter { expr: Expression::Literal(lit), .. }
        if *lit == Literal::from(true))
}

// Whether a valid query uses the keyword HAVING. The algebra shows it as a
// filter if there is no group. Another spelling renames a variable, an IRI, a
// text or a comment with this word consistently, but is not a keyword. No
// word of the query may already have the new spelling.
fn has_having(text: &str) -> bool {
    let mut bytes = text.as_bytes().to_vec();
    let lower = text.to_ascii_lowercase();
    let is_new = |c: &char| *c != 'g' && !lower.contains(&format!("havin{c}"));
    let Some(letter) = ('a'..='z').find(is_new) else {
        return true;
    };
    for (start, word) in lower.match_indices("having") {
        bytes[start + word.len() - 1] = letter as u8;
    }
    let renamed = String::from_utf8(bytes).expect("only ASCII letters change");
    SparqlParser::new().parse_query(&renamed).is_err()
}

fn can_match(pattern: &[TermPattern; 3], fact: &Fact) -> bool {
    let mut parts = pattern.iter().zip(fact).enumerate();
    parts.all(|(i, (part, term))| match (part, term) {
        (TermPattern::Variable(_), _) => (0..i).all(|j| pattern[j] != *part || fact[j] == *term),
        (TermPattern::NamedNode(a), Term::NamedNode(b)) => a == b,
        (TermPattern::Literal(a), Term::Literal(b)) => a == b,
        _ => false,
    })
}

impl Plan {
    pub fn is_ask(&self) -> bool {
        matches!(self.form, Form::Ask)
    }

    // A failed strict evaluation can involve facts absent from every
    // positive row. Keep all possible inputs to every arm, including
    // OPTIONAL, without counting unrelated padding as another choice.
    pub fn may_use(&self, fact: &Fact) -> bool {
        let mut patterns = self.patterns.scopes.iter().flat_map(|s| &s.patterns);
        patterns.any(|pattern| can_match(pattern, fact))
    }

    // The number of working rows for a query with visible expressions. The
    // longest signed term that an expression can read decides it. The engine
    // does not count the rows of a scan that a FILTER removes, so check here
    // that no triple pattern matches more facts.
    fn max_rows(&self, facts: &[Fact]) -> Result<usize> {
        let scopes = &self.patterns.scopes;
        let is_read = |part: &TermPattern| matches!(part, TermPattern::Variable(v) if scopes.iter().any(|s| s.reads(v)));
        let mut longest = 0;
        let mut most = 0;
        for pattern in scopes.iter().flat_map(|s| &s.patterns) {
            let mut count = 0;
            for fact in facts.iter().filter(|fact| can_match(pattern, fact)) {
                count += 1;
                for (_, term) in pattern.iter().zip(fact).filter(|(part, _)| is_read(part)) {
                    longest = longest.max(term.to_string().len());
                }
            }
            most = most.max(count);
        }
        let rows = self.patterns.max_rows(longest)?;
        (most <= rows).then_some(rows).ok_or(Error::Capacity)
    }

    pub fn parse(text: &str, profile: Profile) -> Result<Self> {
        let v1 = profile.is_v1();
        let (query, versions) = SparqlParser::new()
            .parse_query_with_versions(text)
            .map_err(|_| Error::UnsupportedQuery)?;
        // The answers specification admits no other version. The older
        // profiles ignore the version, and their behaviour is frozen.
        if profile.has_visible_expressions() && versions.iter().any(|v| v != "1.2") {
            return Err(Error::UnsupportedQuery);
        }
        let (pattern, template, ask) = match query {
            Query::Ask {
                dataset: None,
                pattern,
                ..
            } => (pattern, None, true),
            Query::Select {
                dataset: None,
                pattern,
                ..
            } if !v1 => (pattern, None, false),
            Query::Construct {
                dataset: None,
                pattern,
                template,
                ..
            } if !v1 && !template.is_empty() => (pattern, Some(template), false),
            _ => return Err(Error::UnsupportedQuery),
        };
        if (ask || template.is_some()) && groups_solutions(&pattern) {
            return Err(Error::UnsupportedQuery);
        }
        check_levels(&pattern)?;
        // Check the legacy contract on the original algebra. Once the
        // modifiers or join structure have been removed it is too late.
        let mut legacy = BTreeMap::new();
        let pattern = if ask {
            let Pattern::Project {
                variables,
                mut inner,
            } = pattern
            else {
                return Err(Error::UnsupportedQuery);
            };
            while let Pattern::Filter { expr, inner: next } = *inner {
                filters(&expr, profile, &mut legacy)?;
                inner = next;
            }
            let triples = match inner.as_ref() {
                Pattern::Bgp { patterns } if !patterns.is_empty() => patterns,
                Pattern::Minus { .. } => return Err(Error::AbsenceDependent),
                Pattern::Group { .. } => return Err(Error::Aggregate),
                Pattern::Extend { inner, .. } if v1 => {
                    let mut input = inner.as_ref();
                    while let Pattern::Extend { inner, .. } = input {
                        input = inner;
                    }
                    return Err(if matches!(input, Pattern::Group { .. }) {
                        Error::Aggregate
                    } else {
                        Error::UnsupportedQuery
                    });
                }
                _ => return Err(Error::UnsupportedQuery),
            };
            for part in triples.iter().flat_map(|p| [&p.subject, &p.object]) {
                match part {
                    TermPattern::Variable(_) | TermPattern::NamedNode(_) => {}
                    TermPattern::Literal(lit) if profile.permits(lit) => {}
                    _ => return Err(Error::UnsupportedQuery),
                }
            }
            if ask_has_modifier(text) {
                return Err(Error::UnsupportedQuery);
            }
            Pattern::Project { variables, inner }
        } else {
            pattern
        };
        let (limit, pattern) = match pattern {
            Pattern::Slice {
                inner,
                start: 0,
                length: Some(n),
            } if n != 0 => (Some(n), *inner),
            Pattern::Slice { .. } => return Err(Error::UnsupportedQuery),
            other => (None, other),
        };
        let (distinct, pattern) = match pattern {
            Pattern::Distinct { inner } => (true, *inner),
            other => (false, other),
        };
        // Remove only the outer projection, including the implicit star for
        // CONSTRUCT and ASK. Nested projections have their own scope.
        let Pattern::Project { variables, inner } = pattern else {
            return Err(Error::UnsupportedQuery);
        };
        let form = if ask {
            Form::Ask
        } else if let Some(template) = template {
            let mut parts = Vec::new();
            for triple in template {
                let fact = [triple.subject, triple.predicate.into(), triple.object];
                if fact.iter().any(|part| match part {
                    TermPattern::Literal(lit) => !profile.permits(lit),
                    TermPattern::NamedNode(_)
                    | TermPattern::Variable(_)
                    | TermPattern::BlankNode(_) => false,
                    _ => true,
                }) {
                    return Err(Error::UnsupportedQuery);
                }
                parts.push(fact);
            }
            Form::Construct {
                variables,
                template: parts,
            }
        } else {
            Form::Select {
                variables,
                distinct,
            }
        };
        let (group, pattern) = match *inner {
            Pattern::Group {
                variables,
                aggregates,
                inner,
            } => {
                if !aggregates.is_empty() || variables.is_empty() {
                    return Err(Error::Aggregate);
                }
                (variables, *inner)
            }
            other => (Vec::new(), other),
        };
        if !group.is_empty() && form.projection().iter().any(|v| !group.contains(v)) {
            return Err(Error::UnsupportedQuery);
        }
        let mut required = form.projection().to_vec();
        required.extend_from_slice(&group);
        required.extend(legacy.keys().cloned());
        // The view of a CONSTRUCT shows all named variables, but its answer
        // has only those of the template.
        let answer: Vec<_> = match &form {
            Form::Construct { template, .. } => {
                let variable = |part: &TermPattern| match part {
                    TermPattern::Variable(v) => Some(v.clone()),
                    _ => None,
                };
                template.iter().flatten().filter_map(variable).collect()
            }
            _ => form.projection().to_vec(),
        };
        let (mut patterns, deferred) =
            Patterns::prepare(pattern.clone(), &required, &answer, profile, false)?;
        if ask {
            patterns.scopes[0].ranges = legacy;
        }
        let prepare = |pattern| {
            PreparedQuery::from_query_with_versions(
                Query::Select {
                    dataset: None,
                    base_iri: None,
                    pattern,
                },
                versions.clone(),
            )
            .map_err(|_| Error::UnsupportedQuery)
        };
        // On plaintext, retain the exact LeftJoin and FILTER scopes for
        // deciding whether a surviving solution needs absence evidence.
        let plaintext = if patterns.optional
            || (!ask && patterns.scopes.iter().any(|s| !s.ranges.is_empty()))
        {
            Some(prepare(
                Patterns::prepare(pattern, &required, &answer, profile, true)?.1,
            )?)
        } else {
            None
        };
        let prepared = prepare(deferred)?;
        if patterns.expressions {
            if has_having(text) {
                return Err(Error::UnsupportedQuery);
            }
            // A VERSION can ask for other boolean values.
            prepared
                .resolve_ebv_semantics(Some(EbvSemantics::Draft20260912))
                .map_err(|_| Error::UnsupportedQuery)?;
        }
        Ok(Self {
            form,
            group,
            limit,
            prepared,
            v1,
            plaintext,
            patterns,
        })
    }

    pub fn bounds(&self, scope: usize, var: &Variable) -> Result<Bounds> {
        self.patterns
            .scopes
            .get(scope)
            .and_then(|s| s.ranges.get(var))
            .copied()
            .ok_or(Error::InvalidProof)
    }

    pub fn wallet_rows(&self, facts: Vec<Fact>, policy: Selection) -> Result<Vec<Row>> {
        // Only single-witness ASK can skip an unprovable candidate in
        // both the wallet and signed view. The original ASK checks all.
        let omit = (self.is_ask() && !self.v1) || policy != Selection::Strict;
        let mode = if omit {
            Evaluation::AvailableWallet
        } else {
            Evaluation::StrictWallet
        };
        self.evaluate(facts, &Claims::new(), mode)
    }

    // Price alternatives with the same per-position visibility used for
    // mask compatibility. Repeated patterns may use one signed position.
    pub(crate) fn row_disclosure(&self, row: &Row) -> Result<(Vec<Fact>, Disclosure)> {
        let single = std::slice::from_ref(row);
        let facts: Vec<_> = self.origins(single).into_iter().collect();
        let origins = facts.iter().enumerate().map(|(i, f)| (f, 3 * i)).collect();
        let mut roots = HashMap::new();
        let mut links = vec![];
        for (i, fact) in facts.iter().enumerate() {
            if crate::rdf::required(fact) {
                if let Some(other) = roots.insert(&fact[0], i) {
                    links.push((other, i));
                }
            }
        }
        let local = self.disclosure(single, &facts.iter().collect::<Vec<_>>(), &origins, &links)?;
        Ok((facts, local))
    }

    fn evaluate(&self, facts: Vec<Fact>, claims: &Claims, mode: Evaluation) -> Result<Vec<Row>> {
        let mut max_rows = MAX_ROWS;
        if self.patterns.expressions {
            max_rows = max_rows.min(self.max_rows(&facts)?);
        }
        let mut graph = Graph::new();
        graph
            .apply_delta(&facts, &[])
            .map_err(|_| Error::Evaluation)?;
        let signed: HashSet<_> = facts.into_iter().collect();
        let mut budget = QueryBudget {
            max_rows: Some(max_rows),
            ..QueryBudget::unlimited()
        };
        if self.patterns.expressions {
            // The specification has no boolean value for an ill-typed or a
            // tagged literal. A number beyond the engine's range must not
            // become a double, so it refuses the whole evaluation.
            budget.ebv_semantics = Some(EbvSemantics::Draft20260912);
            budget.strict_numeric_capacity = true;
            budget.max_bytes = Some(MAX_BYTES);
        }
        // Keep the plaintext engine's original scope for a strict holder.
        // A subsequent VALUES cannot revive a mapping already filtered out.
        // For signed views evaluate bounds using the authenticated claims.
        let query = self
            .plaintext
            .as_ref()
            .filter(|_| mode == Evaluation::StrictWallet)
            .unwrap_or(&self.prepared);
        let result = query_prepared_with_budget_detailed(&graph, query, &budget).map_err(
            |error| match error {
                QueryFailure::Budget(_) | QueryFailure::Capacity(_) => Error::Capacity,
                QueryFailure::Evaluation(_) => Error::Evaluation,
            },
        )?;
        let mut rows = vec![];
        let mut unsupported = false;
        'solution: for terms in result.rows {
            let row: Row = result
                .vars
                .iter()
                .cloned()
                .zip(terms)
                .filter_map(|(var, term)| term.map(|v| (var, v)))
                .collect();
            // Recombining positive witnesses may create additional
            // left-only rows. They can never substantiate an answer.
            if self.patterns.left_only(&row) {
                if mode == Evaluation::StrictWallet {
                    return Err(Error::ResultNotProvable);
                }
                continue;
            }
            // The verifier can skip such a row too, for example one that has
            // a placeholder where another row shows its term.
            let answered = |v: &Variable| self.form.shows(&row, v);
            if let Err(error) = self.patterns.check_expressions(&row, answered) {
                if mode == Evaluation::StrictWallet {
                    return Err(error);
                }
                unsupported |= error == Error::UnsupportedComparison;
                continue;
            }
            // Validate at most once per row. A comparison can consult
            // the bindings, but only a surviving row requires them.
            let inputs = LazyCell::new(|| self.patterns.inputs(&row));
            let signed_vars = LazyCell::new(|| self.patterns.signed_variables(&row));
            let mut matches = true;
            for (index, scope) in self.patterns.active(&row) {
                for (var, bounds) in &scope.ranges {
                    let test = match row.get(var) {
                        Some(Term::BlankNode(node)) => {
                            Ok(claims.contains(&(node.clone(), var.clone(), index)))
                        }
                        Some(Term::Literal(lit)) if self.v1 => {
                            let (kind, x) =
                                crate::filters::number(lit).ok_or(Error::UnsupportedComparison)?;
                            if !matches!(
                                (bounds.kind, kind),
                                (
                                    crate::range::Kind::LegacyInteger,
                                    crate::range::Kind::Integer
                                ) | (crate::range::Kind::Date, crate::range::Kind::Date)
                            ) {
                                return Err(Error::UnsupportedComparison);
                            }
                            Ok((bounds.lo..=bounds.hi).contains(&x))
                        }
                        Some(Term::Literal(lit)) => satisfies(lit, *bounds, || {
                            // A public equality on a triple variable still
                            // needs a signed term in the active UNION arm.
                            self.patterns.profile.has_typed_constants()
                                && !signed_vars.contains(var)
                                && inputs.as_ref().is_ok_and(|vars| vars.contains(var))
                        }),
                        _ if self.v1 => return Err(Error::UnsupportedComparison),
                        _ => Ok(false),
                    };
                    matches &= match test {
                        Err(Error::UnsupportedComparison)
                            if !self.v1 && mode != Evaluation::StrictWallet =>
                        {
                            unsupported = true;
                            continue 'solution;
                        }
                        outcome => outcome?,
                    };
                }
            }
            if matches {
                inputs.as_ref().map_err(|&error| error)?;
                if self
                    .form
                    .projection()
                    .iter()
                    .chain(&self.group)
                    .any(|v| !row.contains_key(v))
                    || self.patterns.triples(&row).next().is_none()
                {
                    return Err(Error::ResultNotProvable);
                }
                for p in self.patterns.triples(&row) {
                    if p.iter()
                        .any(|part| matches!(part,TermPattern::Variable(v) if !row.contains_key(v)))
                        || !signed.contains(&substitute(p, &row))
                    {
                        return Err(Error::Evaluation);
                    }
                }
                rows.push(row);
            }
        }
        if rows.is_empty() && unsupported {
            return Err(Error::UnsupportedComparison);
        }
        Ok(rows)
    }

    // Keep the alternatives for each output row until the masked view
    // verifies. DISTINCT after grouping needs only one witness per visible
    // tuple since every projected variable must be a key.
    pub fn witnesses(&self, rows: Vec<Row>) -> Witnesses {
        self.ranked_witnesses(rows, || 0)
    }

    pub(crate) fn ranked_witnesses(&self, rows: Vec<Row>, tie: impl FnMut() -> u64) -> Witnesses {
        self.by_keys(rows, self.witness_keys(), |r| self.witness_cost(r), tie)
    }

    pub(crate) fn has_fresh_nodes(&self) -> bool {
        let Form::Construct { template, .. } = &self.form else {
            return false;
        };
        let mut terms = template.iter().flatten();
        terms.any(|t| matches!(t, TermPattern::BlankNode(_)))
    }

    pub(crate) fn witness_keys(&self) -> Option<&[Variable]> {
        match &self.form {
            Form::Ask => Some(&[][..]),
            // Equal named bindings produce the same graph triples. Retain
            // multiplicity if each solution can allocate fresh template
            // nodes, or if the verifier needs evidence of a filled slice.
            Form::Construct { variables, .. }
                if self.limit.is_none() && !self.has_fresh_nodes() =>
            {
                Some(variables.as_slice())
            }
            Form::Select {
                variables,
                distinct: true,
            } => Some(variables.as_slice()),
            _ if !self.group.is_empty() => Some(self.group.as_slice()),
            _ => None,
        }
    }

    // The holder may omit indistinguishable duplicates from an unsliced
    // SELECT bag. The verifier always uses the original query unchanged.
    pub fn bag_representatives(&self, choices: Witnesses) -> Option<Witnesses> {
        if !self.is_reducible() {
            return None;
        }
        Some(self.by_keys(
            choices.take_first(),
            Some(self.form.projection()),
            |r| self.witness_cost(r),
            || 0,
        ))
    }

    // Estimate the change from leaving each statement omitted in this
    // credential. Only the complete frame can account for cross-row reuse,
    // mandatory roots and the eventual choice of providers.
    fn witness_cost(&self, row: &Row) -> (i128, usize) {
        let Ok(terms) = self
            .row_disclosure(row)
            .and_then(|(facts, local)| self.cost_terms(row, facts, local))
        else {
            return (i128::MAX, usize::MAX);
        };
        terms.iter().fold((0, 0), |(bytes, count), (term, mask)| {
            (
                bytes + term.bytes(*mask),
                count + usize::from(term.is_fact()),
            )
        })
    }

    fn cost_terms<'r>(
        &self,
        row: &'r Row,
        facts: Vec<Fact>,
        local: Disclosure,
    ) -> Result<Vec<(Expense<'r>, usize)>> {
        let mut terms = Vec::with_capacity(facts.len() + local.ranges.len());
        for (fact, slots) in facts.into_iter().zip(local.classes.chunks_exact(3)) {
            if !crate::rdf::required(&fact) {
                let mask = slots.iter().enumerate().fold(0, |bits, (i, slot)| {
                    bits | (usize::from(slot.is_none()) << i)
                });
                terms.push((Expense::Statement(fact), mask));
            }
        }
        for (_, var, scope) in local.ranges {
            let bytes = self.range_bytes(scope, &var);
            let (var, value) = row.get_key_value(&var).ok_or(Error::Evaluation)?;
            terms.push((Expense::Range(scope, var, value, bytes), 0));
        }
        Ok(terms)
    }

    // The frame's share of one range proof, with its separator.
    pub(crate) fn range_bytes(&self, scope: usize, var: &Variable) -> usize {
        let key = crate::RangeKey {
            node: crate::placeholder(0),
            variable: var.as_str().to_owned(),
            scope,
        };
        // An aggregated proof adds a constant for each range.
        if self.patterns.profile == Profile::CompactMatches {
            return crate::aggregate::entry_bytes(key);
        }
        let header = crate::encode_presentation(&key.size_sample())
            .expect("serializable range entry")
            .len();
        header + 1 + self.patterns.scopes[scope].ranges[var].bit_bytes()
    }

    pub(crate) fn tuple(&self, row: &Row) -> Vec<Term> {
        let columns = self.form.projection().iter();
        columns.map(|v| row[v].clone()).collect()
    }

    // The triples that one solution adds to the graph of a CONSTRUCT whose
    // solutions are a set. No other form can vary its rows for one answer.
    pub(crate) fn output(&self, tuple: &[Term]) -> Option<Vec<String>> {
        self.witness_keys()?;
        self.lines(tuple)
    }

    // The triples of one solution, numbering its fresh nodes from the start.
    pub(crate) fn lines(&self, tuple: &[Term]) -> Option<Vec<String>> {
        let Form::Construct {
            variables,
            template,
        } = &self.form
        else {
            return None;
        };
        let rows = [tuple.to_vec()];
        let graph = construct(template, variables, &rows, template.len());
        Some(match graph {
            Ok(Answer::Construct { nquads }) => nquads.lines().map(str::to_owned).collect(),
            _ => Vec::new(),
        })
    }

    // Whether a holder may leave out indistinguishable duplicates.
    pub(crate) fn is_reducible(&self) -> bool {
        let bag = matches!(self.form, Form::Select { distinct, .. } if !distinct);
        bag && self.limit.is_none() && self.group.is_empty()
    }

    // The part of a result known from some of its rows, for size bounds.
    pub(crate) fn partial(&self, rows: Vec<Vec<Term>>) -> Answer {
        match &self.form {
            Form::Select { variables, .. } => Answer::Select {
                variables: variables.iter().map(|v| v.as_str().to_owned()).collect(),
                rows,
            },
            _ => Answer::Construct {
                nquads: String::new(),
            },
        }
    }

    // Retain the original signed-view order. A holder estimate must
    // never change which occurrences a verifier uses to check a bag.
    fn view_rank(&self, row: &Row) -> usize {
        let mut cost = 0usize;
        for pattern in self.patterns.triples(row) {
            let fact = substitute(pattern, row);
            if crate::rdf::required(&fact) {
                continue;
            }
            for (slot, part) in pattern.iter().enumerate() {
                let visible = slot == 1
                    || match part {
                        TermPattern::Variable(v) => self.form.projection().contains(v),
                        _ => true,
                    };
                let bytes = if visible {
                    fact[slot].to_string().len()
                } else {
                    32
                };
                cost = cost.saturating_add(bytes);
            }
        }
        for (_, scope) in self.patterns.active(row) {
            for (var, bounds) in &scope.ranges {
                if !self.form.projection().contains(var) {
                    cost = cost.saturating_add(bounds.bit_bytes());
                }
            }
        }
        cost
    }

    pub(crate) fn sort_rows<T>(&self, rows: &mut [T], first: impl Fn(&T) -> &Row) {
        rows.sort_by_cached_key(|item| {
            self.form
                .projection()
                .iter()
                .map(|v| first(item)[v].to_string())
                .collect::<Vec<_>>()
        });
    }

    fn by_keys<K: Ord>(
        &self,
        rows: Vec<Row>,
        keys: Option<&[Variable]>,
        price: impl Fn(&Row) -> K,
        mut tie: impl FnMut() -> u64,
    ) -> Witnesses {
        let mut groups: Vec<Vec<Row>> = Vec::new();
        if let Some(keys) = keys {
            let mut positions = HashMap::new();
            for row in rows {
                let key = keys.iter().map(|v| row[v].clone()).collect::<Vec<_>>();
                let index = *positions.entry(key).or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
                groups[index].push(row);
            }
        } else {
            groups = rows.into_iter().map(|row| vec![row]).collect();
        }
        let count = self.limit.unwrap_or(groups.len()).min(groups.len());
        let mut tied_from = count;
        if self.limit.is_some() {
            // Every group agrees on the projection. Keep all candidates
            // tied at the boundary before pricing the surviving groups.
            self.sort_rows(&mut groups, |group| &group[0]);
            if count > 0 && count < groups.len() {
                let same = |g: &Vec<Row>| {
                    self.form
                        .projection()
                        .iter()
                        .all(|v| g[0][v] == groups[count - 1][0][v])
                };
                let extra = groups[count..].iter().take_while(|g| same(g)).count();
                if extra > 0 {
                    tied_from -= groups[..count].iter().rev().take_while(|g| same(g)).count();
                }
                groups.truncate(count + extra);
            }
        }
        for group in groups.iter_mut().filter(|g| g.len() > 1) {
            group.sort_by_cached_key(|row| (price(row), tie()));
        }
        if tied_from < count {
            groups[tied_from..].sort_by_cached_key(|g| price(&g[0]));
        }
        Witnesses {
            groups,
            count,
            tied_from,
        }
    }

    pub fn check_result(&self, result: &Answer, max_size: usize) -> Result<()> {
        match (&self.form, result) {
            (Form::Ask, Answer::Ask(true)) => Ok(()),
            (Form::Construct { .. }, Answer::Construct { nquads }) => {
                if nquads.lines().count() > max_size {
                    return Err(Error::Capacity);
                }
                Ok(())
            }
            (
                Form::Select { variables, .. },
                Answer::Select {
                    variables: names,
                    rows,
                },
            ) if variables
                .iter()
                .map(Variable::as_str)
                .eq(names.iter().map(String::as_str)) =>
            {
                if rows.len() > max_size {
                    return Err(Error::Capacity);
                }
                Ok(())
            }
            _ => Err(Error::WrongAnswer),
        }
    }

    // The solutions over a masked view that an answer has to match. Solutions
    // of equal rank follow the inline choices and view positions they use.
    // Neither the engine's order nor a random placeholder can decide a tie.
    pub(crate) fn signed_rows(&self, view: &[View], claims: &Claims) -> Result<Vec<Row>> {
        let mut positions = HashMap::new();
        let mut facts = Vec::new();
        for fact in view.iter().flat_map(|g| g.statements.iter().flatten()) {
            positions.entry(fact).or_insert(facts.len());
            facts.push(fact.clone());
        }
        let order = |row: &Row| {
            let used: Vec<_> = self
                .patterns
                .triples(row)
                .map(|p| positions.get(&substitute(p, row)).copied())
                .collect();
            (self.view_rank(row), self.patterns.choice_order(row), used)
        };
        let rows = self.evaluate(facts, claims, Evaluation::SignedView)?;
        Ok(self
            .by_keys(rows, self.witness_keys(), order, || 0)
            .take_first())
    }

    pub fn view_answer(
        &self,
        view: &[View],
        claims: &Claims,
        max_size: usize,
        expected: &Answer,
    ) -> Result<Answer> {
        let as_verification_error = |err| match err {
            Error::ResultNotProvable => Error::WrongAnswer,
            other => other,
        };
        let rows = self
            .signed_rows(view, claims)
            .map_err(as_verification_error)?;
        if let Answer::Select { rows: claimed, .. } = expected {
            if rows.len() != claimed.len() {
                return Err(Error::WrongAnswer);
            }
        }
        self.answer(&rows, Some(view), max_size)
            .map_err(as_verification_error)
    }

    pub fn answer(&self, rows: &[Row], view: Option<&[View]>, max_size: usize) -> Result<Answer> {
        if matches!(self.form, Form::Ask) {
            return if rows.is_empty() {
                Err(Error::FalseAsk)
            } else {
                Ok(Answer::Ask(true))
            };
        }
        if rows.is_empty() {
            return Err(Error::NoSolutions);
        }
        if self.limit.is_some_and(|limit| rows.len() != limit) {
            return Err(Error::ResultNotProvable);
        }
        if matches!(self.form, Form::Select { .. }) && rows.len() > max_size {
            return Err(Error::Capacity);
        }
        let variables = self.form.projection();
        let mut projected = Vec::with_capacity(rows.len());
        for row in rows {
            let mut cells = Vec::with_capacity(variables.len());
            for var in variables {
                let value = row.get(var).ok_or(Error::WrongAnswer)?;
                if !matches!(value, Term::NamedNode(_) | Term::Literal(_)) {
                    return Err(Error::WrongAnswer);
                }
                cells.push(value.clone());
            }
            projected.push(cells);
        }
        // The two graphs can enumerate solutions in different orders.
        projected.sort_by_cached_key(|r| r.iter().map(ToString::to_string).collect::<Vec<_>>());
        // Check the actual graph size before comparing duplicate witnesses.
        // The claimed graph alone does not bound a join over the signed view.
        let graph = if let Form::Construct { template, .. } = &self.form {
            Some(construct(template, variables, &projected, max_size)?)
        } else {
            None
        };
        if let Some(view) = view {
            if !matches!(self.form, Form::Select { distinct: true, .. })
                && projected.windows(2).any(|p| p[0] == p[1])
            {
                self.check_multiplicity(rows, view, variables, max_size)?;
            }
        }
        Ok(graph.unwrap_or_else(|| Answer::Select {
            variables: variables.iter().map(|v| v.as_str().to_owned()).collect(),
            rows: projected,
        }))
    }

    pub(crate) fn can_distinguish(&self, rows: [&Row; 2], view: &[View]) -> bool {
        let rows = rows.map(Row::clone);
        self.check_multiplicity(&rows, view, self.form.projection(), 2)
            .is_ok()
    }

    // A duplicate projected tuple needs a distinction for each pair of
    // solutions. Different pairs can have different distinguishing patterns.
    // Cache the signed positions and the comparisons of repeated facts.
    fn check_multiplicity(
        &self,
        rows: &[Row],
        view: &[View],
        projected: &[Variable],
        max_size: usize,
    ) -> Result<()> {
        // UNION arms and VALUES rows are public sources of multiplicity,
        // but never evidence that two grouping keys are different.
        let mut groups = HashMap::<Vec<Option<&Term>>, Vec<&Row>>::new();
        // Public grouping terms distinguish keys directly, even if they
        // come entirely from inline data. A placeholder may alias any
        // public value, so never split a bucket on a partially hidden key.
        let public: Vec<_> = self
            .group
            .iter()
            .filter(|v| {
                rows.iter()
                    .all(|row| !matches!(row.get(*v), None | Some(Term::BlankNode(_))))
            })
            .collect();
        for row in rows {
            let mut key: Vec<_> = projected.iter().map(|v| row.get(v)).collect();
            if self.group.is_empty() {
                key.extend(self.patterns.choices.iter().map(|v| row.get(v)));
            } else {
                key.extend(public.iter().map(|v| row.get(*v)));
            }
            groups.entry(key).or_default().push(row);
        }
        let mut ids = HashMap::new();
        let mut facts = Vec::new();
        let mut sources = Vec::<u8>::new();
        for (index, graph) in view.iter().enumerate() {
            for fact in graph.statements.iter().flatten() {
                let id = *ids.entry(fact).or_insert_with(|| {
                    facts.push(fact);
                    sources.push(0);
                    facts.len() - 1
                });
                sources[id] |= 1 << index;
            }
        }
        let mut unresolved = Vec::new();
        let mut repeated = false;
        // A filled LIMIT can collapse to one triple. Invalid template triples
        // can also omit fresh nodes. Bound the total pairwise work across all
        // groups even when the graph cannot bound the number of witnesses.
        let pairs = |n: usize| (n as u128) * (n.saturating_sub(1) as u128) / 2;
        let mut remaining = pairs(max_size);
        for group in groups.values().filter(|g| g.len() > 1) {
            let mut witnesses = vec![Vec::new(); group.len()];
            for (index, scope) in self.patterns.active(group[0]) {
                if !group
                    .iter()
                    .all(|row| self.patterns.active(row).any(|(i, _)| i == index))
                {
                    continue;
                }
                for pattern in &scope.patterns {
                    // Non-key columns may differ even within the same group.
                    if !self.group.is_empty()
                        && pattern.iter().any(
                            |p| matches!(p, TermPattern::Variable(v) if !self.group.contains(v)),
                        )
                    {
                        continue;
                    }
                    for (key, row) in witnesses.iter_mut().zip(group) {
                        key.push(
                            *ids.get(&substitute(pattern, row))
                                .ok_or(Error::Evaluation)?,
                        );
                    }
                }
            }
            let mut unique = HashSet::new();
            let all_distinct = witnesses.iter().all(|key| unique.insert(key));
            if !all_distinct && public.len() == self.group.len() {
                repeated = true;
                continue;
            }
            // A subset of columns can already distinguish every pair.
            // Only use columns backed by one common deduplicated source
            // or entirely visible triples. Other columns remain available
            // for the bounded pairwise fallback.
            if all_distinct {
                let columns: Vec<_> = (0..witnesses[0].len())
                    .filter(|&i| {
                        witnesses
                            .iter()
                            .fold(u8::MAX, |mask, key| mask & sources[key[i]])
                            != 0
                            || witnesses
                                .iter()
                                .all(|key| facts[key[i]].iter().all(|t| !t.is_blank_node()))
                    })
                    .collect();
                let mut keys = HashSet::new();
                if columns.len() == witnesses[0].len()
                    || (!columns.is_empty()
                        && witnesses.iter().all(|row| {
                            keys.insert(columns.iter().map(|&c| row[c]).collect::<Vec<_>>())
                        }))
                {
                    continue;
                }
            }
            remaining = remaining
                .checked_sub(pairs(group.len()))
                .ok_or(Error::Capacity)?;
            unresolved.push((group, witnesses));
        }
        // Reserve the entire view first so hash iteration order cannot
        // decide between a capacity refusal and a failed distinction.
        if repeated {
            return Err(Error::ResultNotProvable);
        }
        let mut cache = HashMap::new();
        for (group, witnesses) in unresolved {
            for (i, a) in witnesses.iter().enumerate() {
                for (j, b) in witnesses[..i].iter().enumerate() {
                    #[cfg(test)]
                    crate::tests::PAIR_COMPARISONS.with(|n| n.set(n.get() + 1));
                    if self
                        .group
                        .iter()
                        .any(|v| visible_difference(&group[i][v], &group[j][v]))
                    {
                        continue;
                    }
                    if !a.iter().zip(b).any(|(&x, &y)| {
                        x != y
                            && *cache.entry((x.min(y), x.max(y))).or_insert_with(|| {
                                sources[x] & sources[y] != 0
                                    || facts[x]
                                        .iter()
                                        .zip(facts[y])
                                        .any(|(u, v)| visible_difference(u, v))
                            })
                    }) {
                        return Err(Error::ResultNotProvable);
                    }
                }
            }
        }
        Ok(())
    }

    // A duplicate projected tuple is easiest to authenticate when its
    // supporting triples come from the same deduplicated credential.
    pub fn origin_groups(&self, rows: &[Row]) -> Vec<HashSet<Fact>> {
        let mut groups = HashMap::new();
        for row in rows {
            let key: Vec<_> = self.form.projection().iter().map(|v| &row[v]).collect();
            groups
                .entry(key)
                .or_insert_with(HashSet::new)
                .extend(self.patterns.triples(row).map(|p| substitute(p, row)));
        }
        groups.into_values().collect()
    }

    pub fn original_ranges(&self) -> &BTreeMap<Variable, Bounds> {
        &self.patterns.scopes[0].ranges
    }

    // In the original ASK method visibility propagates to every occurrence
    // of a query constant or a disclosed predicate.
    pub fn original_visible(&self, rows: &[Row]) -> HashSet<Term> {
        let mut visible = HashSet::new();
        for row in rows {
            for pattern in self.patterns.triples(row) {
                for (slot, part) in pattern.iter().enumerate() {
                    if slot == 1 || !matches!(part, TermPattern::Variable(_)) {
                        visible.insert(substitute(pattern, row)[slot].clone());
                    }
                }
            }
        }
        visible
    }

    pub fn origins(&self, rows: &[Row]) -> HashSet<Fact> {
        rows.iter()
            .flat_map(|row| self.patterns.triples(row).map(move |p| substitute(p, row)))
            .collect()
    }

    // A signed position can occur in several matches. Propagate visibility
    // only along equalities required by those matches or by the issuer root.
    pub fn disclosure(
        &self,
        rows: &[Row],
        facts: &[&Fact],
        origins: &HashMap<&Fact, usize>,
        roots: &[(usize, usize)],
    ) -> Result<Disclosure> {
        let mut links = Positions::new(facts.len() * 3);
        let mut show = Vec::new();
        for (i, &fact) in facts.iter().enumerate() {
            show.push(3 * i + 1);
            if crate::rdf::show_object(fact) {
                show.push(3 * i + 2);
            }
        }
        for &(a, b) in roots {
            links.join(3 * a, 3 * b);
        }
        let mut filters = BTreeSet::new();
        for row in rows {
            let mut bound = HashMap::new();
            let inputs = self.patterns.inputs(row)?;
            for pattern in self.patterns.triples(row) {
                let start = *origins
                    .get(&substitute(pattern, row))
                    .ok_or(Error::Evaluation)?;
                for (i, part) in pattern.iter().enumerate() {
                    let slot = start + i;
                    if let TermPattern::Variable(v) = part {
                        if let Some(prev) = bound.insert(v, slot) {
                            links.join(prev, slot);
                        }
                        if self.form.projection().contains(v) || inputs.contains(v) {
                            show.push(slot);
                        }
                        for (index, scope) in self.patterns.active(row) {
                            if scope.ranges.contains_key(v) {
                                filters.insert((slot, v, index));
                            }
                        }
                    } else {
                        show.push(slot);
                    }
                }
            }
        }
        let visible: HashSet<_> = show.into_iter().map(|slot| links.root(slot)).collect();
        let classes = (0..facts.len() * 3)
            .map(|slot| {
                let class = links.root(slot);
                (!visible.contains(&class)).then_some(class)
            })
            .collect::<Vec<_>>();
        let ranges = filters
            .into_iter()
            .filter_map(|(slot, var, index)| classes[slot].map(|class| (class, var.clone(), index)))
            .collect();
        Ok(Disclosure { classes, ranges })
    }
}

pub(crate) struct Disclosure {
    // Only positions in the same class must share visibility.
    pub classes: Vec<Option<usize>>,
    pub ranges: BTreeSet<(usize, Variable, usize)>,
}

struct Positions(Vec<usize>);

impl Positions {
    fn new(len: usize) -> Self {
        Self((0..len).collect())
    }
    fn root(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }
    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b)] = a.min(b);
    }
}

fn visible_difference(a: &Term, b: &Term) -> bool {
    a != b && !matches!(a, Term::BlankNode(_)) && !matches!(b, Term::BlankNode(_))
}

fn substitute(pattern: &[TermPattern; 3], row: &Row) -> Fact {
    pattern.each_ref().map(|part| match part {
        TermPattern::Variable(v) => row[v].clone(),
        _ => Term::try_from(part.clone()).expect("admitted constant"),
    })
}

// Alternatives for one group compete for a single output occurrence.
// At a LIMIT boundary only the unfilled seats can share a charge.
#[derive(Default)]
struct Uses {
    last: Option<usize>,
    fixed: usize,
    tied: Vec<usize>,
    retired: usize,
}

impl Uses {
    fn observe(&mut self, group: usize, choices: &Witnesses) {
        if self.last == Some(group) {
            return;
        }
        self.last = Some(group);
        if group < choices.tied_from {
            self.fixed += 1;
        } else {
            self.tied.push(group);
        }
    }

    fn count(&self, seats: usize) -> usize {
        self.fixed + (self.tied.len() - self.retired).min(seats)
    }

    fn retire(&mut self, tied: bool) {
        if tied {
            self.retired += 1;
        } else {
            self.fixed -= 1;
        }
    }
}

// Compute each row's disclosure once. Identical statement masks and range
// entries reuse their byte delta throughout the selection and revision passes.
#[derive(Clone, Eq, Hash, PartialEq)]
enum Expense<'r> {
    Statement(Fact),
    Range(usize, &'r Variable, &'r Term, usize),
}

impl Expense<'_> {
    fn is_fact(&self) -> bool {
        matches!(self, Self::Statement(_))
    }
    fn bytes(&self, mask: usize) -> i128 {
        match self {
            Self::Range(_, _, _, bytes) => *bytes as i128,
            Self::Statement(fact) => crate::rdf::statement_delta(&std::array::from_fn(|i| {
                if mask & (1 << i) == 0 {
                    Term::BlankNode(crate::placeholder(0))
                } else {
                    fact[i].clone()
                }
            })),
        }
    }
}

struct Charge<'r> {
    item: Expense<'r>,
    uses: Uses,
    selected: usize,
    visible: [usize; 3],
    deltas: [std::cell::OnceCell<i128>; 8],
}

impl<'r> Charge<'r> {
    fn new(item: Expense<'r>) -> Self {
        Self {
            item,
            uses: Uses::default(),
            selected: 0,
            visible: [0; 3],
            deltas: Default::default(),
        }
    }
    fn mask(&self) -> usize {
        self.visible
            .iter()
            .enumerate()
            .fold(0, |bits, (i, &count)| bits | (usize::from(count > 0) << i))
    }
    fn bytes(&self, mask: usize) -> i128 {
        *self.deltas[mask].get_or_init(|| self.item.bytes(mask))
    }
    fn update(&mut self, mask: usize, add: bool) -> bool {
        let paid = self.selected != 0;
        let old = self.mask();
        let adjust = |n: &mut usize| if add { *n += 1 } else { *n -= 1 };
        adjust(&mut self.selected);
        for (i, n) in self.visible.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                adjust(n);
            }
        }
        paid != (self.selected != 0) || old != self.mask()
    }
}

#[derive(Default, Hash, Eq, PartialEq)]
struct RowCost {
    fixed: (i128, usize),
    shared: Vec<(usize, usize)>,
}

impl RowCost {
    fn price(&self, charges: &[Charge<'_>], seats: usize) -> (i128, usize) {
        #[cfg(test)]
        PRICES.set(PRICES.get() + 1);
        let (mut bytes, mut count) = self.fixed;
        for &(id, mask) in &self.shared {
            let c = &charges[id];
            if c.selected != 0 {
                let old = c.mask();
                bytes += c.bytes(old | mask) - c.bytes(old);
            } else {
                let delta = c.bytes(mask);
                let uses = c.uses.count(seats);
                bytes += if delta > 0 && uses > 1 {
                    (delta as usize).div_ceil(uses) as i128
                } else {
                    delta
                };
                count += usize::from(c.item.is_fact());
            }
        }
        (bytes, count)
    }
    fn select(
        &self,
        charges: &mut [Charge<'_>],
        add: bool,
        mut changed: Option<&mut BTreeSet<usize>>,
    ) {
        for &(id, mask) in &self.shared {
            if charges[id].update(mask, add) {
                if let Some(groups) = &mut changed {
                    groups.extend(&charges[id].uses.tied);
                }
            }
        }
    }
}

#[cfg(test)]
thread_local! {static PRICES:std::cell::Cell<usize>=const {std::cell::Cell::new(0)};}

fn retire(group: &[RowCost], charges: &mut [Charge<'_>], tied: bool) {
    let mut seen = HashSet::new();
    for &(id, _) in group.iter().flat_map(|row| &row.shared) {
        if seen.insert(id) {
            charges[id].uses.retire(tied);
        }
    }
}

// Group identical cost functions, retaining each occurrence in input order.
// Losing a seat can only increase an unpaid positive cost. Recalculate a
// stale lower bound at the front. A newly paid cost can lower a price,
// so refresh the affected queues immediately.
fn choose_tied(
    costs: &[Vec<RowCost>],
    charges: &mut [Charge<'_>],
    first: usize,
    mut seats: usize,
    picks: &mut Vec<(usize, usize)>,
) {
    let mut classes = HashMap::new();
    let mut queues = Vec::<std::collections::VecDeque<usize>>::new();
    let mut owner = vec![0; costs.len()];
    for (i, group) in costs.iter().enumerate().skip(first) {
        let class = *classes.entry(group).or_insert_with(|| {
            queues.push(Default::default());
            queues.len() - 1
        });
        owner[i] = class;
        queues[class].push_back(i);
    }
    let price = |i: usize, charges: &[Charge<'_>], seats| {
        costs[i]
            .iter()
            .enumerate()
            .map(|(j, r)| (r.price(charges, seats), i, j))
            .min()
            .expect("nonempty witness group")
    };
    let mut prices: Vec<_> = queues.iter().map(|q| price(q[0], charges, seats)).collect();
    let mut queue: BTreeSet<_> = prices.iter().copied().collect();
    let mut changed = BTreeSet::new();
    while seats > 0 {
        let entry @ (_, i, j) = queue.pop_first().expect("remaining seat");
        let class = owner[i];
        let current = price(i, charges, seats);
        if entry != current {
            prices[class] = current;
            queue.insert(current);
            continue;
        }
        picks.push((i, j));
        queues[class].pop_front();
        changed.clear();
        costs[i][j].select(charges, true, Some(&mut changed));
        retire(&costs[i], charges, true);
        seats -= 1;
        if seats == 0 {
            break;
        }
        let mut refresh = BTreeSet::from([class]);
        refresh.extend(changed.iter().map(|&i| owner[i]));
        for c in refresh {
            queue.remove(&prices[c]);
            if let Some(&next) = queues[c].front() {
                prices[c] = price(next, charges, seats);
                queue.insert(prices[c]);
            }
        }
    }
}

pub(crate) struct Witnesses {
    pub groups: Vec<Vec<Row>>,
    pub count: usize,
    tied_from: usize,
}

// Uniform independent choices without modulo bias.
pub(crate) fn draw_index(len: usize) -> usize {
    use rand_core::{OsRng, RngCore};
    #[cfg(test)]
    if let Some(i) = crate::tests::scripted_index(len) {
        return i;
    }
    if len == 1 {
        return 0;
    }
    let n = len as u64;
    let threshold = n.wrapping_neg() % n;
    loop {
        let r = OsRng.next_u64();
        if r >= threshold {
            return (r % n) as usize;
        }
    }
}

impl Witnesses {
    fn take_first(self) -> Vec<Row> {
        self.groups
            .into_iter()
            .take(self.count)
            .map(|mut group| group.swap_remove(0))
            .collect()
    }

    pub fn first(&self) -> Vec<Row> {
        self.groups[..self.count]
            .iter()
            .map(|group| group[0].clone())
            .collect()
    }

    // Price a combination across the answer. A short ground fact
    // saves hidden responses only the first time it is disclosed.
    // A range can be cheaper across many groups than in any one row.
    pub fn marginal(&self, plan: &Plan) -> Option<Vec<Picks>> {
        if self.count < 2 {
            return None;
        }
        let mut charges = Vec::new();
        let mut index = HashMap::new();
        let mut costs = Vec::with_capacity(self.groups.len());
        for (i, group) in self.groups.iter().enumerate() {
            let mut alternatives = Vec::with_capacity(group.len());
            for row in group {
                let mut cost = RowCost::default();
                let (facts, local) = plan.row_disclosure(row).ok()?;
                for (item, mask) in plan.cost_terms(row, facts, local).ok()? {
                    let id = *index.entry(item).or_insert_with_key(|item| {
                        charges.push(Charge::new(item.clone()));
                        charges.len() - 1
                    });
                    charges[id].uses.observe(i, self);
                    cost.shared.push((id, mask));
                }
                alternatives.push(cost);
            }
            costs.push(alternatives);
        }
        // Private costs never interact with another group. Folding them
        // into the base price lets interchangeable LIMIT rows share work.
        for price in costs.iter_mut().flatten() {
            price.shared.retain(|&(id, mask)| {
                let c = &charges[id];
                if c.uses.count(usize::MAX) > 1 {
                    return true;
                }
                price.fixed.0 += c.bytes(mask);
                price.fixed.1 += usize::from(c.item.is_fact());
                false
            });
            price.shared.sort_unstable();
        }
        let mut picks = Vec::with_capacity(self.count);
        let seats = self.count - self.tied_from;
        for (i, group) in costs[..self.tied_from].iter().enumerate() {
            let (j, row) = group
                .iter()
                .enumerate()
                .min_by_key(|(_, r)| r.price(&charges, seats))?;
            row.select(&mut charges, true, None);
            retire(group, &mut charges, false);
            picks.push((i, j));
        }
        if seats > 0 {
            choose_tied(&costs, &mut charges, self.tied_from, seats, &mut picks);
        }
        // Local estimates miss visibility propagated along joins. Keep
        // the forward choice for exact sizing even if repricing changes it.
        let forward = picks.clone();
        // Later selections can pay a cost passed over by an earlier
        // choice. Remove that choice and its unique visibility first.
        // With no seats left every unpaid cost counts in full.
        for (i, j) in picks.iter_mut().rev() {
            let group = &costs[*i];
            if group.len() == 1 {
                continue;
            }
            group[*j].select(&mut charges, false, None);
            *j = (0..group.len()).min_by_key(|&k| (group[k].price(&charges, 0), k != *j))?;
            group[*j].select(&mut charges, true, None);
        }
        let mut proposals = Vec::new();
        for mut choice in [forward, picks] {
            // Align tied LIMIT seats with the enumeration order. Keep
            // indices so a priced choice can be removed before sampling.
            choice[self.tied_from..].sort_unstable();
            if choice
                .iter()
                .enumerate()
                .any(|(at, &(i, j))| i != at || j != 0)
            {
                let pick = choice.into_iter().unzip();
                if !proposals.contains(&pick) {
                    proposals.push(pick);
                }
            }
        }
        (!proposals.is_empty()).then_some(proposals)
    }

    pub fn rows(&self, (seats, indices): Picks) -> Vec<Row> {
        seats
            .into_iter()
            .zip(indices)
            .map(|(seat, i)| self.groups[seat][i].clone())
            .collect()
    }

    fn combinations(&self) -> Combinations {
        Combinations {
            widths: self.groups.iter().map(Vec::len).collect(),
            count: self.count,
            fixed: self.tied_from,
        }
    }

    pub fn exceeds(&self, allowance: usize) -> bool {
        self.combinations().size() > allowance as u64
    }

    pub fn selections(&self) -> impl Iterator<Item = Vec<Row>> + '_ {
        self.combinations().picks().map(|pick| self.rows(pick))
    }

    // Sample the unvisited part of the tied group. Each represented
    // assignment uses the first provider for each fact. Other provider
    // assignments already have their own entries in the reservoir.
    pub fn draw(
        &self,
        plan: &Plan,
        tried: usize,
        priced: &[Picks],
        mut choose: impl FnMut(usize) -> usize,
    ) -> Option<(Vec<Row>, u64)> {
        let mut ties = self.combinations();
        if self.tied_from < self.count {
            let price = |i: usize| plan.witness_cost(&self.groups[i][0]);
            let boundary = price(self.count - 1);
            let tied = &self.groups[self.tied_from..];
            ties.fixed += tied.partition_point(|g| plan.witness_cost(&g[0]) < boundary);
            let end =
                self.tied_from + tied.partition_point(|g| plan.witness_cost(&g[0]) <= boundary);
            ties.widths.truncate(end);
        }
        for (width, group) in ties.widths.iter_mut().zip(&self.groups) {
            if *width > 1 {
                let first = plan.witness_cost(&group[0]);
                *width = group.partition_point(|row| plan.witness_cost(row) == first);
            }
        }
        // Give every subset of interchangeable LIMIT seats the same
        // number of combinations. Further alternatives still compete
        // individually in the deterministic search.
        let boundary = &mut ties.widths[ties.fixed..];
        if let Some(&width) = boundary.iter().min() {
            boundary.fill(width);
        }
        let mut visited = 0;
        let mut last = None;
        for pick in self.combinations().picks().take(tried) {
            if ties.contains(&pick) {
                visited += 1;
                last = Some(pick);
            }
        }
        // The tied part of the prefix is also a prefix among the ties.
        // Extra prices are unique, but can fall inside that prefix or
        // outside the tied domain. Only remove the remaining ones.
        let after_prefix = |pick: &Picks| last.as_ref().is_none_or(|prefix| pick > prefix);
        let extras = priced
            .iter()
            .filter(|p| after_prefix(p) && ties.contains(p))
            .count();
        let omitted = visited + extras as u64;
        let remaining = ties.size().checked_sub(omitted).filter(|&n| n > 0)?;
        if remaining <= omitted {
            let at = choose(remaining as usize);
            let pick = ties
                .picks()
                .skip(visited as usize)
                .filter(|p| !priced.contains(p))
                .nth(at)?;
            return Some((self.rows(pick), remaining));
        }
        // More than half of all draws qualify. Bound rejection sampling
        // even for a broken source of randomness.
        for _ in 0..128 {
            let pick = ties.sample(&mut choose);
            if after_prefix(&pick) && !priced.contains(&pick) {
                return Some((self.rows(pick), remaining));
            }
        }
        None
    }
}

// First choose the output occurrences, then a witness for each of them.
pub(crate) type Picks = (Vec<usize>, Vec<usize>);

struct Combinations {
    widths: Vec<usize>,
    count: usize,
    fixed: usize,
}

impl Combinations {
    // Exact for equal-width boundary groups. For mixed widths this
    // estimates only whether a marginal trial could be worthwhile.
    fn size(&self) -> u64 {
        let mut n = 1;
        let available = self.widths.len() - self.fixed;
        let needed = self.count - self.fixed;
        for i in 0..needed.min(available - needed) {
            n = (n * (available - i) as u128 / (i + 1) as u128).min(u64::MAX as u128);
        }
        self.widths[..self.count]
            .iter()
            .fold(n as u64, |a, &b| a.saturating_mul(b as u64))
    }

    fn contains(&self, (seats, indices): &Picks) -> bool {
        seats[..self.fixed].iter().copied().eq(0..self.fixed)
            && seats
                .iter()
                .zip(indices)
                .all(|(&seat, &i)| self.widths.get(seat).is_some_and(|&n| i < n))
    }

    fn sample(&self, choose: &mut impl FnMut(usize) -> usize) -> Picks {
        let mut seats: Vec<_> = (0..self.widths.len()).collect();
        for i in self.fixed..self.count {
            let j = i + choose(seats.len() - i);
            seats.swap(i, j);
        }
        seats.truncate(self.count);
        seats[self.fixed..].sort_unstable();
        let indices = seats
            .iter()
            .map(|&i| match self.widths[i] {
                1 => 0,
                n => choose(n),
            })
            .collect();
        (seats, indices)
    }

    fn picks(self) -> impl Iterator<Item = Picks> {
        let mut seats: Vec<_> = (0..self.count).collect();
        let mut indices = vec![0; self.count];
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let pick = (seats.clone(), indices.clone());
            for (&seat, index) in seats.iter().zip(&mut indices).rev() {
                *index += 1;
                if *index < self.widths[seat] {
                    return Some(pick);
                }
                *index = 0;
            }
            done = !next_combination(&mut seats[self.fixed..], self.widths.len());
            Some(pick)
        })
    }
}

// Advance a sorted subset without replacement. A fixed prefix of smaller
// indices may have been omitted by the caller.
pub(crate) fn next_combination(indices: &mut [usize], end: usize) -> bool {
    let Some(i) = (0..indices.len())
        .rev()
        .find(|&i| indices[i] < end - indices.len() + i)
    else {
        return false;
    };
    indices[i] += 1;
    for j in i + 1..indices.len() {
        indices[j] = indices[j - 1] + 1;
    }
    true
}

// CONSTRUCT uses the complete named projection. Assign template blank nodes
// by first occurrence within each solution, independently of parser labels.
fn construct(
    template: &[[TermPattern; 3]],
    variables: &[Variable],
    rows: &[Vec<Term>],
    max_size: usize,
) -> Result<Answer> {
    let mut graph = BTreeSet::new();
    for (index, cells) in rows.iter().enumerate() {
        let bindings: HashMap<_, _> = variables.iter().zip(cells).collect();
        let mut labels = HashMap::new();
        for triple in template {
            let [Some(s), Some(p), Some(o)] = triple.each_ref().map(|part| match part {
                TermPattern::Variable(v) => bindings.get(v).copied().cloned(),
                TermPattern::BlankNode(b) => {
                    let next = labels.len();
                    let node = labels
                        .entry(b)
                        .or_insert_with(|| BlankNode::new_unchecked(format!("c{index}t{next}")));
                    Some(Term::BlankNode(node.clone()))
                }
                _ => Term::try_from(part.clone()).ok(),
            }) else {
                continue;
            };
            // SPARQL omits unbound or invalid RDF triples from the template.
            if is_rdf(&s, &p) {
                graph.insert(format!("{s} {p} {o} .\n"));
                if graph.len() > max_size {
                    return Err(Error::Capacity);
                }
            }
        }
    }
    if graph.is_empty() {
        return Err(Error::NoSolutions);
    }
    Ok(Answer::Construct {
        nquads: graph.into_iter().collect(),
    })
}

#[test]
fn shared_charges_count_distinct_groups_and_only_available_limit_seats() {
    let choices = Witnesses {
        groups: vec![vec![Row::new()]; 6],
        count: 4,
        tied_from: 2,
    };
    let mut uses = Uses::default();
    // One fixed group and four interchangeable ones. Only two of the
    // latter can contribute. The other fixed group never uses the fact.
    for (group, total) in [(0, 1), (0, 1), (2, 2), (2, 2), (3, 3), (4, 3), (5, 3)] {
        uses.observe(group, &choices);
        assert_eq!(uses.count(2), total);
    }
    uses.retire(false);
    assert_eq!(uses.count(2), 2);
    uses.retire(true);
    assert_eq!(uses.count(1), 1);
    assert_eq!(uses.count(4), 3);
    assert_eq!(uses.count(0), 0);
}

#[test]
fn limit_reprices_a_shared_losing_cost_once_per_seat() {
    let var = Variable::new("value").unwrap();
    let value = Term::Literal(oxrdf::Literal::from(8));
    let mut charge = Charge::new(Expense::Range(0, &var, &value, 512));
    charge.uses.tied = (0..1024).collect();
    let mut costs: Vec<_> = (0..1024)
        .map(|_| {
            vec![RowCost {
                fixed: (-178, 1),
                shared: vec![(0, 0)],
            }]
        })
        .collect();
    for n in [
        -147, -145, -142, -140, -137, -134, -130, -125, -120, -113, -103, -91, -74, -49, -6, 62,
    ] {
        costs.push(vec![RowCost {
            fixed: (n, 1),
            shared: Vec::new(),
        }]);
    }
    PRICES.set(0);
    let mut picks = Vec::new();
    choose_tied(&costs, &mut [charge], 0, 16, &mut picks);
    assert_eq!(picks, (1024..1040).map(|i| (i, 0)).collect::<Vec<_>>());
    assert!(PRICES.get() <= 64, "{} prices", PRICES.get());

    // Equal cost functions still denote separate SPARQL occurrences.
    let mut repeated = Vec::new();
    let mut charge = Charge::new(Expense::Range(0, &var, &value, 512));
    charge.uses.tied = (0..1024).collect();
    choose_tied(&costs[..1024], &mut [charge], 0, 16, &mut repeated);
    assert_eq!(repeated, (0..16).map(|i| (i, 0)).collect::<Vec<_>>());
}

#[test]
fn typed_filter_inputs_are_checked_once_per_surviving_row() {
    use crate::tests::{INPUT_CHECKS, SIGNED_SCANS};
    let end = r#""2024-02-29T24:00:00Z"^^xsd:dateTime"#;
    let next = r#""2024-03-01T00:00:00Z"^^xsd:dateTime"#;
    let query = format!(
        "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        SELECT ?s {{ ?s <urn:p> <urn:o>
          VALUES (?a ?b ?c) {{ ({end} {end} {end}) ({end} {end} {end}) }}
          FILTER(?a = {next} && ?b = {next} && ?c = {next})
        }}"
    );
    let facts =
        vec![["urn:s", "urn:p", "urn:o"].map(|s| Term::from(oxrdf::NamedNode::new(s).unwrap()))];
    let plan = Plan::parse(&query, Profile::TypedMatches).unwrap();
    for mode in [
        Evaluation::StrictWallet,
        Evaluation::AvailableWallet,
        Evaluation::SignedView,
    ] {
        INPUT_CHECKS.set(0);
        SIGNED_SCANS.set(0);
        assert_eq!(
            plan.evaluate(facts.clone(), &Claims::new(), mode)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(INPUT_CHECKS.get(), 2);
        assert_eq!(SIGNED_SCANS.get(), 2);
    }

    // Canonical operands need no query-only check. A discarded row
    // must not trigger final public binding validation.
    let dropped = query.replace(end, next).replace("?a =", "?a >");
    let plan = Plan::parse(&dropped, Profile::TypedMatches).unwrap();
    INPUT_CHECKS.set(0);
    SIGNED_SCANS.set(0);
    assert!(plan
        .evaluate(facts, &Claims::new(), Evaluation::SignedView)
        .unwrap()
        .is_empty());
    assert_eq!(INPUT_CHECKS.get(), 0);
    assert_eq!(SIGNED_SCANS.get(), 0);
}
