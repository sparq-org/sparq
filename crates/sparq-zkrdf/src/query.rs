//! Parse once, expose every BGP binding to trace the contributing facts,
//! then apply FILTER and the requested projection. On the verifier
//! side a hidden FILTER is a lookup in the verified range relation.
use crate::filters::{filters, satisfies};
use crate::patterns::Patterns;
use crate::range::Bounds;
use crate::{Answer, Error, Fact, Result, View};
use oxrdf::{BlankNode, Term, Variable};
use spargebra::algebra::GraphPattern as Pattern;
use spargebra::term::TermPattern;
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::{query_prepared_with_budget, PreparedQuery, QueryBudget};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(crate) type Row = HashMap<Variable, Term>;
pub(crate) type Claims = HashSet<(BlankNode, Variable, usize)>;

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
}

pub(crate) struct Plan {
    form: Form,
    group: Vec<Variable>,
    limit: Option<usize>,
    prepared: PreparedQuery,
    optional: Option<PreparedQuery>,
    patterns: Patterns,
}

impl Plan {
    pub fn is_ask(&self) -> bool {
        matches!(self.form, Form::Ask)
    }
    pub fn parse(text: &str) -> Result<Self> {
        let (query, versions) = SparqlParser::new()
            .parse_query_with_versions(text)
            .map_err(|_| Error::UnsupportedQuery)?;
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
            } => (pattern, None, false),
            Query::Construct {
                dataset: None,
                pattern,
                template,
                ..
            } if !template.is_empty() => (pattern, Some(template), false),
            _ => return Err(Error::UnsupportedQuery),
        };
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
                filters(&expr, true, &mut legacy)?;
                inner = next;
            }
            let triples = match inner.as_ref() {
                Pattern::Bgp { patterns } if !patterns.is_empty() => patterns,
                Pattern::Minus { .. } => return Err(Error::AbsenceDependent),
                Pattern::Group { .. } => return Err(Error::Aggregate),
                _ => return Err(Error::UnsupportedQuery),
            };
            for part in triples.iter().flat_map(|p| [&p.subject, &p.object]) {
                match part {
                    TermPattern::Variable(_) | TermPattern::NamedNode(_) => {}
                    TermPattern::Literal(lit) if lit.direction().is_none() => {}
                    _ => return Err(Error::UnsupportedQuery),
                }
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
                if fact.iter().any(|p| {
                    !matches!(
                        p,
                        TermPattern::NamedNode(_)
                            | TermPattern::Literal(_)
                            | TermPattern::Variable(_)
                            | TermPattern::BlankNode(_)
                    )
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
        let (mut patterns, deferred) = Patterns::prepare(pattern.clone(), &required, false)?;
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
        let optional = if patterns.optional {
            Some(prepare(Patterns::prepare(pattern, &required, true)?.1)?)
        } else {
            None
        };
        let prepared = prepare(deferred)?;
        Ok(Self {
            form,
            group,
            limit,
            prepared,
            optional,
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

    pub fn wallet_rows(&self, facts: Vec<Fact>, omit_unprovable: bool) -> Result<Vec<Row>> {
        self.evaluate(facts, &Claims::new(), omit_unprovable)
    }

    fn evaluate(
        &self,
        facts: Vec<Fact>,
        claims: &Claims,
        omit_unprovable: bool,
    ) -> Result<Vec<Row>> {
        let mut graph = Graph::new();
        graph
            .apply_delta(&facts, &[])
            .map_err(|_| Error::Evaluation)?;
        let signed: HashSet<_> = facts.into_iter().collect();
        let budget = QueryBudget {
            max_rows: Some(100_000),
            ..QueryBudget::unlimited()
        };
        // A holder opting into omissions keeps only positive right-side
        // witnesses. All other callers must check unmatched survivors too.
        if let Some(guard) = self.optional.as_ref().filter(|_| !omit_unprovable) {
            // Placeholders must be checked using the signed range claims,
            // never evaluated as real FILTER operands by the engine.
            if !signed
                .iter()
                .flatten()
                .any(|t| matches!(t, Term::BlankNode(_)))
            {
                let original = query_prepared_with_budget(&graph, guard, &budget)
                    .map_err(|_| Error::Evaluation)?;
                for terms in original.rows {
                    let row = original
                        .vars
                        .iter()
                        .cloned()
                        .zip(terms)
                        .filter_map(|(v, t)| t.map(|t| (v, t)))
                        .collect();
                    self.patterns.inputs(&row)?;
                }
            }
        }
        let result = query_prepared_with_budget(&graph, &self.prepared, &budget)
            .map_err(|_| Error::Evaluation)?;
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
            let mut matches = true;
            for (index, scope) in self.patterns.active(&row) {
                for (var, bounds) in &scope.ranges {
                    matches &= match row.get(var) {
                        Some(Term::BlankNode(node)) => {
                            claims.contains(&(node.clone(), var.clone(), index))
                        }
                        Some(Term::Literal(lit)) => match satisfies(lit, *bounds) {
                            Err(Error::UnsupportedComparison) if omit_unprovable => {
                                unsupported = true;
                                continue 'solution;
                            }
                            outcome => outcome?,
                        },
                        _ => false,
                    };
                }
            }
            if matches {
                match self.patterns.inputs(&row) {
                    Err(Error::ResultNotProvable) if omit_unprovable => continue,
                    other => {
                        other?;
                    }
                }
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
        let keys = match &self.form {
            Form::Ask => Some(&[][..]),
            // Equal named bindings produce the same graph triples. Retain
            // multiplicity if each solution can allocate fresh template
            // nodes, or if the verifier needs evidence of a filled slice.
            Form::Construct {
                variables,
                template,
            } if self.limit.is_none()
                && !template
                    .iter()
                    .flatten()
                    .any(|t| matches!(t, TermPattern::BlankNode(_))) =>
            {
                Some(variables.as_slice())
            }
            Form::Select {
                variables,
                distinct: true,
            } => Some(variables.as_slice()),
            _ if !self.group.is_empty() => Some(self.group.as_slice()),
            _ => None,
        };
        self.by_keys(rows, keys)
    }

    // The holder may omit indistinguishable duplicates from an unsliced
    // SELECT bag. The verifier always uses the original query unchanged.
    pub fn bag_representatives(&self, choices: Witnesses) -> Option<Witnesses> {
        let Form::Select {
            variables,
            distinct: false,
        } = &self.form
        else {
            return None;
        };
        if self.limit.is_some() || !self.group.is_empty() {
            return None;
        }
        let count = choices.0.len();
        let groups = self.by_keys(choices.take_first(), Some(variables));
        (groups.0.len() < count).then_some(groups)
    }

    fn by_keys(&self, rows: Vec<Row>, keys: Option<&[Variable]>) -> Witnesses {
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
            // A mandatory statement is already in every participating view.
            // Prefer it over adding a statement with a different mask.
            for group in groups.iter_mut().filter(|g| g.len() > 1) {
                group.sort_by_cached_key(|row| {
                    self.patterns
                        .triples(row)
                        .filter(|p| !crate::rdf::required(&substitute(p, row)))
                        .count()
                });
            }
        } else {
            groups = rows.into_iter().map(|row| vec![row]).collect();
        }
        if let Some(limit) = self.limit {
            // Without ORDER BY, select a saturated prefix by public columns.
            groups.sort_by_cached_key(|group| {
                self.form
                    .projection()
                    .iter()
                    .map(|v| group[0][v].to_string())
                    .collect::<Vec<_>>()
            });
            groups.truncate(limit);
        }
        Witnesses(groups)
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

    pub fn view_answer(
        &self,
        view: &[View],
        claims: &Claims,
        max_size: usize,
        expected: &Answer,
    ) -> Result<Answer> {
        let facts = view
            .iter()
            .flat_map(|g| g.statements.iter().flatten().cloned())
            .collect();
        let as_verification_error = |err| match err {
            Error::ResultNotProvable => Error::WrongAnswer,
            other => other,
        };
        let rows = self
            .witnesses(
                self.evaluate(facts, claims, false)
                    .map_err(as_verification_error)?,
            )
            .take_first();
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
        if let Some(view) = view {
            if !matches!(self.form, Form::Select { distinct: true, .. })
                && projected.windows(2).any(|p| p[0] == p[1])
            {
                self.check_multiplicity(rows, view, variables)?;
            }
        }
        if let Form::Construct { template, .. } = &self.form {
            return construct(template, variables, &projected, max_size);
        }
        Ok(Answer::Select {
            variables: variables.iter().map(|v| v.as_str().to_owned()).collect(),
            rows: projected,
        })
    }

    // A duplicate projected tuple needs a distinction for each pair of
    // solutions. Different pairs can have different distinguishing patterns.
    // Cache the signed positions and the comparisons of repeated facts.
    fn check_multiplicity(
        &self,
        rows: &[Row],
        view: &[View],
        projected: &[Variable],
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
        let mut cache = HashMap::new();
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
                return Err(Error::ResultNotProvable);
            }
            // With one signed source per column, distinct position tuples
            // already distinguish all solutions, even for a large product.
            if all_distinct
                && (0..witnesses[0].len()).all(|i| {
                    witnesses
                        .iter()
                        .fold(u8::MAX, |mask, key| mask & sources[key[i]])
                        != 0
                })
            {
                continue;
            }
            for (i, a) in witnesses.iter().enumerate() {
                for (j, b) in witnesses[..i].iter().enumerate() {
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

pub(crate) struct Witnesses(pub Vec<Vec<Row>>);

impl Witnesses {
    fn take_first(self) -> Vec<Row> {
        self.0
            .into_iter()
            .map(|mut group| group.swap_remove(0))
            .collect()
    }

    pub fn select(&self, indices: &[usize]) -> Vec<Row> {
        self.0
            .iter()
            .zip(indices)
            .map(|(group, &i)| group[i].clone())
            .collect()
    }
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
            if !matches!(s, Term::Literal(_)) && matches!(p, Term::NamedNode(_)) {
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
