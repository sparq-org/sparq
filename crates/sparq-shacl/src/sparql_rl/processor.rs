//! Preparation and engine-backed SPARQL-RL inference.
use super::{lexer, parse, Element, Statement};
use crate::{rule_schedule, view::GraphView};
use oxrdf::{Literal, Term, Triple, Variable};
use spargebra::{
    algebra::{
        AggregateExpression, AggregateFunction, Expression, Function, GraphPattern,
        PropertyPathExpression,
    },
    term::{GroundTerm, NamedNodePattern, TermPattern, TriplePattern},
    Query, SparqlParser,
};
use sparq_core::{dict::Id, store::TripleStore, Graph};
use sparq_engine::{PreparedQuery, QueryBudget, QueryResult};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

type Vars = BTreeSet<String>;
type Result<T> = std::result::Result<T, RuleError>;

/// The processing stage that rejected a rule set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleErrorKind {
    /// Source syntax or lowering was rejected.
    Syntax,
    /// Variable inScope/inUse or blank node locality conditions do not hold.
    WellFormedness,
    /// A cycle contains a closed dependency.
    Stratification,
    /// IMPORTS is not supported by this processor.
    Imports,
    /// An operational budget was exhausted.
    Limit,
    /// Query evaluation failed.
    Evaluation,
}

/// A whole-operation failure; no partial inference is returned.
#[derive(Debug, PartialEq, Eq)]
pub struct RuleError {
    /// The processing stage.
    pub kind: RuleErrorKind,
    /// Diagnostic text.
    pub message: String,
}
impl std::fmt::Display for RuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for RuleError {}
fn err(kind: RuleErrorKind, message: impl Into<String>) -> RuleError {
    RuleError {
        kind,
        message: message.into(),
    }
}
fn syntax(e: impl ToString) -> RuleError {
    err(RuleErrorKind::Syntax, e.to_string())
}
fn limit(message: &str) -> RuleError {
    err(RuleErrorKind::Limit, message)
}

/// Operational limits for preparation and inference. See the module defaults.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Maximum rules in the source.
    pub max_rules: usize,
    /// Maximum pattern/template compatibility checks during dependency analysis.
    pub max_dependency_checks: usize,
    /// Maximum general-rule passes per stratum, including the settling pass.
    pub max_iterations: usize,
    /// Maximum engine calls across the operation.
    pub max_queries: usize,
    /// Maximum rows in an intermediate query or accumulated binding table.
    pub max_rows: usize,
    /// Maximum new inferred triples, including DATA facts.
    pub max_inferred_triples: usize,
    /// Maximum serialized bytes across new inferred triples.
    pub max_inferred_bytes: usize,
    /// Maximum template instances considered in one CONSTRUCT call.
    pub max_construct_triples: usize,
    /// Maximum conservative template-expansion byte estimate per CONSTRUCT.
    pub max_construct_bytes: usize,
    /// Engine working-set byte budget per query.
    pub max_query_bytes: usize,
    /// Deadline duration for the whole operation (native builds).
    pub timeout: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_rules: 256,
            max_dependency_checks: 1_000_000,
            max_iterations: 100,
            max_queries: 100_000,
            max_rows: 100_000,
            max_inferred_triples: 100_000,
            max_inferred_bytes: 64 * 1024 * 1024,
            max_construct_triples: 100_000,
            max_construct_bytes: 64 * 1024 * 1024,
            max_query_bytes: 64 * 1024 * 1024,
            timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Clone)]
enum Op {
    Triples(Vec<TriplePattern>, Vars),
    Filter(Expression, Vars),
    Set(Variable, Expression, Vars),
    Not(bool, Vec<Op>),
    Group {
        keys: Vec<Variable>,
        body: Vec<Op>,
        aggregates: Vec<(Variable, AggregateExpression)>,
    },
}
struct CompiledRule {
    context: Query,
    head: Vec<TriplePattern>,
    head_vars: Vars,
    body: Vec<Op>,
    localized_blanks: bool,
    base_only: bool,
    once: bool,
    volatile_filter: bool,
}
struct Program {
    rules: Vec<CompiledRule>,
    seeds: Vec<Vec<TriplePattern>>,
    imports: bool,
}

struct Compiler {
    parser: SparqlParser,
    occupied: Vars,
    blanks: HashMap<String, Variable>,
    serial: usize,
}
impl Compiler {
    fn fresh(&mut self) -> Variable {
        loop {
            let name = format!("__srl_internal_{}", self.serial);
            self.serial += 1;
            if self.occupied.insert(name.clone()) {
                return Variable::new_unchecked(name);
            }
        }
    }
    fn blank(&mut self, name: &str) -> Variable {
        if let Some(v) = self.blanks.get(name) {
            return v.clone();
        }
        let v = self.fresh();
        self.blanks.insert(name.into(), v.clone());
        v
    }
    fn query(&self, text: &str) -> Result<Query> {
        self.parser.clone().parse_query(text).map_err(syntax)
    }
    fn expression(&self, text: &str) -> Result<Expression> {
        let Query::Select { pattern, .. } =
            self.query(&format!("SELECT ({text} AS ?__srl_result) WHERE {{}}"))?
        else {
            unreachable!()
        };
        let GraphPattern::Project { inner, .. } = pattern else {
            return Err(syntax("Expected expression projection"));
        };
        let GraphPattern::Extend { expression, .. } = *inner else {
            return Err(syntax("Expected expression"));
        };
        Ok(expression)
    }
    fn template(&self, text: &str) -> Result<Vec<TriplePattern>> {
        let Query::Construct { template, .. } =
            self.query(&format!("CONSTRUCT {text} WHERE {{}}"))?
        else {
            unreachable!()
        };
        Ok(template)
    }
    fn body_text(&mut self, text: &str) -> Result<String> {
        let mut out = String::new();
        let mut start = 0;
        for token in lexer::lex(text).map_err(syntax)? {
            if token.kind == lexer::Kind::Blank {
                out.push_str(&text[start..token.start]);
                out.push_str(&self.blank(token.text).to_string());
                start = token.end;
            }
        }
        out.push_str(&text[start..]);
        Ok(out)
    }
    fn term(&mut self, term: &mut TermPattern) {
        match term {
            TermPattern::BlankNode(n) => {
                *term = TermPattern::Variable(self.blank(&format!("anon:{}", n.as_str())))
            }
            TermPattern::Triple(t) => {
                self.term(&mut t.subject);
                self.term(&mut t.object);
            }
            _ => {}
        }
    }
    fn flatten(&mut self, pattern: GraphPattern, out: &mut Vec<TriplePattern>) -> Result<()> {
        match pattern {
            GraphPattern::Bgp { mut patterns } => {
                for t in &mut patterns {
                    self.term(&mut t.subject);
                    self.term(&mut t.object);
                }
                out.extend(patterns);
            }
            GraphPattern::Join { left, right } => {
                self.flatten(*left, out)?;
                self.flatten(*right, out)?;
            }
            GraphPattern::Path {
                mut subject,
                path,
                mut object,
            } => {
                self.term(&mut subject);
                self.term(&mut object);
                self.path(subject, path, object, out)?;
            }
            _ => return Err(syntax("Unsupported triple-block lowering")),
        }
        Ok(())
    }
    fn path(
        &mut self,
        subject: TermPattern,
        path: PropertyPathExpression,
        object: TermPattern,
        out: &mut Vec<TriplePattern>,
    ) -> Result<()> {
        match path {
            PropertyPathExpression::NamedNode(predicate) => out.push(TriplePattern {
                subject,
                predicate: predicate.into(),
                object,
            }),
            PropertyPathExpression::Reverse(p) => self.path(object, *p, subject, out)?,
            PropertyPathExpression::Sequence(a, b) => {
                let middle = TermPattern::Variable(self.fresh());
                self.path(subject, *a, middle.clone(), out)?;
                self.path(middle, *b, object, out)?;
            }
            _ => return Err(syntax("SPARQL-RL allows only sequence and inverse paths")),
        }
        Ok(())
    }
    fn ops(&mut self, body: &[Element<'_>]) -> Result<Vec<Op>> {
        body.iter()
            .map(|element| {
                Ok(match element {
                    Element::Triples(text) => {
                        let names = variables(text)?;
                        let text = self.body_text(text)?;
                        let Query::Select { pattern, .. } =
                            self.query(&format!("SELECT * WHERE {{{text}}}"))?
                        else {
                            unreachable!()
                        };
                        let pattern = match pattern {
                            GraphPattern::Project { inner, .. } => *inner,
                            other => other,
                        };
                        let mut triples = Vec::new();
                        self.flatten(pattern, &mut triples)?;
                        Op::Triples(triples, names)
                    }
                    Element::Filter(text) => Op::Filter(self.expression(text)?, variables(text)?),
                    Element::Assignment {
                        variable: v,
                        expression,
                    } => Op::Set(
                        variable(v),
                        self.expression(expression)?,
                        variables(expression)?,
                    ),
                    Element::Negation { base_only, body } => Op::Not(*base_only, self.ops(body)?),
                    Element::Group {
                        keys,
                        body,
                        assignments,
                    } => {
                        let aggregates = assignments
                            .iter()
                            .map(|a| {
                                let tokens = lexer::lex(a.function).map_err(syntax)?;
                                let distinct = tokens
                                    .iter()
                                    .any(|t| t.text.eq_ignore_ascii_case("DISTINCT"));
                                let aggregate = if tokens.iter().any(|t| t.text == "*") {
                                    AggregateExpression::CountSolutions { distinct }
                                } else {
                                    let name = match tokens[0].text.to_ascii_uppercase().as_str() {
                                        "COUNT" => AggregateFunction::Count,
                                        "MIN" => AggregateFunction::Min,
                                        "MAX" => AggregateFunction::Max,
                                        "SUM" => AggregateFunction::Sum,
                                        _ => return Err(syntax("Unknown aggregate")),
                                    };
                                    let arg = tokens
                                        .iter()
                                        .find(|t| t.kind == lexer::Kind::Var)
                                        .ok_or_else(|| syntax("Missing aggregate argument"))?;
                                    AggregateExpression::FunctionCall {
                                        name,
                                        expr: Expression::Variable(variable(arg.text)),
                                        distinct,
                                    }
                                };
                                Ok((variable(a.variable), aggregate))
                            })
                            .collect::<Result<Vec<_>>>()?;
                        let mut key_vars = Vec::new();
                        for key in keys {
                            let key = variable(key);
                            if !key_vars.contains(&key) {
                                key_vars.push(key);
                            }
                        }
                        Op::Group {
                            keys: key_vars,
                            body: self.ops(body)?,
                            aggregates,
                        }
                    }
                })
            })
            .collect()
    }
}
fn variable(text: &str) -> Variable {
    Variable::new_unchecked(&text[1..])
}
fn variables(text: &str) -> Result<Vars> {
    Ok(lexer::lex(text)
        .map_err(syntax)?
        .into_iter()
        .filter(|t| t.kind == lexer::Kind::Var)
        .map(|t| t.text[1..].into())
        .collect())
}
/// The spec's "localized blank nodes" condition: no label occurs in two triple
/// pattern blocks, counting blocks nested in NOT and GROUP. The parser emits each
/// maximal block as one `Element::Triples`; `seen` holds the earlier blocks' labels.
fn localized_blank_nodes<'a>(body: &[Element<'a>], seen: &mut HashSet<&'a str>) -> Result<bool> {
    for element in body {
        let localized = match element {
            Element::Triples(text) => {
                let labels: HashSet<_> = lexer::lex(text)
                    .map_err(syntax)?
                    .into_iter()
                    .filter(|t| t.kind == lexer::Kind::Blank)
                    .map(|t| t.text)
                    .collect();
                let localized = labels.is_disjoint(seen);
                seen.extend(labels);
                localized
            }
            Element::Negation { body, .. } | Element::Group { body, .. } => {
                localized_blank_nodes(body, seen)?
            }
            Element::Filter(_) | Element::Assignment { .. } => true,
        };
        if !localized {
            return Ok(false);
        }
    }
    Ok(true)
}
fn compile(source: &str, base: &str, limits: &Limits) -> Result<Program> {
    let doc = parse(source, base).map_err(|e| {
        err(
            if e.kind == super::ErrorKind::Limit {
                RuleErrorKind::Limit
            } else {
                RuleErrorKind::Syntax
            },
            e.to_string(),
        )
    })?;
    let mut compiler = Compiler {
        parser: SparqlParser::new().with_base_iri(base).map_err(syntax)?,
        occupied: variables(source)?,
        blanks: HashMap::new(),
        serial: 0,
    };
    let mut program = Program {
        rules: Vec::new(),
        seeds: Vec::new(),
        imports: false,
    };
    for statement in doc.statements {
        match statement {
            Statement::Base(iri) | Statement::Prefix { iri, .. } => {
                let query = compiler.query(&format!("BASE {iri} SELECT * WHERE {{}}"))?;
                let resolved = query.base_iri().unwrap().as_str();
                compiler.parser = if let Statement::Prefix { prefix, .. } = statement {
                    compiler
                        .parser
                        .with_prefix(&prefix[..prefix.len() - 1], resolved)
                        .map_err(syntax)?
                } else {
                    compiler.parser.with_base_iri(resolved).map_err(syntax)?
                };
            }
            Statement::Version(text) => {
                if !matches!(compiler.expression(text)?, Expression::Literal(l) if l.value() == "1.2")
                {
                    return Err(err(
                        RuleErrorKind::Evaluation,
                        "Unsupported SPARQL-RL version",
                    ));
                }
            }
            Statement::Imports(_) => program.imports = true,
            Statement::Data(text) => program.seeds.push(compiler.template(text)?),
            Statement::Rule(rule) => {
                if program.rules.len() >= limits.max_rules {
                    return Err(limit("Rule budget exceeded"));
                }
                compiler.blanks.clear();
                let head = compiler.template(rule.head)?;
                let mut body = compiler.ops(&rule.body)?;
                let once = head.iter().any(generates_terms)
                    || body
                        .iter()
                        .any(|o| matches!(o, Op::Set(..) | Op::Group { .. }));
                let volatile_filter = !once && has_volatile_filter(&mut body);
                program.rules.push(CompiledRule {
                    context: compiler.query("SELECT * WHERE {}")?,
                    head,
                    head_vars: variables(rule.head)?,
                    body,
                    localized_blanks: localized_blank_nodes(&rule.body, &mut HashSet::new())?,
                    base_only: rule.base_only,
                    once,
                    volatile_filter,
                });
            }
        }
    }
    Ok(program)
}

// A volatile FILTER (including one inside NOT) can change the result of a
// previously seen binding. NOW is stable for the whole inference operation.
fn has_volatile_filter(ops: &mut [Op]) -> bool {
    struct Volatile(bool);
    impl crate::sparql::AlgebraVisitor for Volatile {
        fn expression(&mut self, expr: &mut Expression) {
            match expr {
                Expression::FunctionCall(
                    Function::BNode | Function::Uuid | Function::StrUuid | Function::Rand,
                    _,
                ) => self.0 = true,
                // Unary constructors take precedence over extensions. Their
                // arguments still need the same volatility walk as builtins.
                Expression::FunctionCall(Function::Custom(iri), args)
                    if args.len() != 1 || !sparq_engine::is_builtin_cast(iri.as_str()) =>
                {
                    self.0 = true
                }
                _ if !self.0 => crate::sparql::walk_expr(expr, self),
                _ => {}
            }
        }
    }
    ops.iter_mut().any(|op| match op {
        Op::Filter(expr, _) => {
            let mut volatile = Volatile(false);
            crate::sparql::AlgebraVisitor::expression(&mut volatile, expr);
            volatile.0
        }
        Op::Not(_, body) => has_volatile_filter(body),
        _ => false,
    })
}

fn term_vars(t: &TermPattern, vars: &mut Vars) {
    match t {
        TermPattern::Variable(v) => {
            vars.insert(v.as_str().into());
        }
        TermPattern::Triple(t) => {
            term_vars(&t.subject, vars);
            term_vars(&t.object, vars);
            if let NamedNodePattern::Variable(v) = &t.predicate {
                vars.insert(v.as_str().into());
            }
        }
        _ => {}
    }
}
fn generates_terms(t: &TriplePattern) -> bool {
    fn generates(t: &TermPattern) -> bool {
        match t {
            TermPattern::BlankNode(_) => true,
            TermPattern::Triple(triple) => {
                let mut vars = Vars::new();
                term_vars(t, &mut vars);
                !vars.is_empty() || generates(&triple.subject) || generates(&triple.object)
            }
            _ => false,
        }
    }
    generates(&t.subject) || generates(&t.object)
}
fn well_formed_ops(ops: &[Op], mut scope: Vars, mut used: Vars) -> Result<(Vars, Vars)> {
    let failure = || {
        err(
            RuleErrorKind::WellFormedness,
            "Variable inScope/inUse condition violated",
        )
    };
    for op in ops {
        match op {
            Op::Triples(_, vars) => {
                if !vars.is_disjoint(&used) {
                    return Err(failure());
                }
                scope.extend(vars.iter().cloned());
            }
            Op::Filter(_, vars) => {
                if !vars.is_subset(&scope) {
                    return Err(failure());
                }
            }
            Op::Set(target, _, vars) => {
                if !vars.is_subset(&scope)
                    || scope.contains(target.as_str())
                    || used.contains(target.as_str())
                {
                    return Err(failure());
                }
                scope.insert(target.as_str().into());
            }
            Op::Not(_, inner) => {
                let (v, u) = well_formed_ops(inner, scope.clone(), used.clone())?;
                used.extend(v.union(&u).filter(|v| !scope.contains(*v)).cloned());
            }
            Op::Group {
                keys,
                body,
                aggregates,
            } => {
                let keys: Vars = keys.iter().map(|v| v.as_str().into()).collect();
                let initial = scope.intersection(&keys).cloned().collect();
                let mut inner_used = used.clone();
                inner_used.extend(scope.difference(&keys).cloned());
                let (v, u) = well_formed_ops(body, initial, inner_used)?;
                if !keys.is_subset(&v) {
                    return Err(failure());
                }
                let mut assigned = Vars::new();
                for (target, aggregate) in aggregates {
                    let name = target.as_str();
                    if scope.contains(name)
                        || used.contains(name)
                        || v.contains(name)
                        || u.contains(name)
                        || !assigned.insert(name.into())
                    {
                        return Err(failure());
                    }
                    if let AggregateExpression::FunctionCall {
                        expr: Expression::Variable(arg),
                        ..
                    } = aggregate
                    {
                        if !v.contains(arg.as_str()) {
                            return Err(failure());
                        }
                    }
                }
                scope.extend(keys);
                scope.extend(assigned);
                used.extend(v.union(&u).filter(|v| !scope.contains(*v)).cloned());
            }
        }
    }
    Ok((scope, used))
}
fn reject_imports(program: &Program) -> Result<()> {
    if program.imports {
        Err(err(RuleErrorKind::Imports, "IMPORTS is unsupported"))
    } else {
        Ok(())
    }
}
fn well_formed(program: &Program) -> Result<()> {
    for rule in &program.rules {
        let (scope, _) = well_formed_ops(&rule.body, Vars::new(), Vars::new())?;
        if !rule.head_vars.is_subset(&scope) {
            return Err(err(
                RuleErrorKind::WellFormedness,
                "Head variable is not in scope",
            ));
        }
        if !rule.localized_blanks {
            return Err(err(
                RuleErrorKind::WellFormedness,
                "Blank node label occurs in more than one triple pattern block",
            ));
        }
    }
    Ok(())
}

/// Check the rule-set well-formedness conditions (variables and blank nodes), without evaluating it.
pub fn check_well_formed(source: &str, base: &str) -> Result<()> {
    let program = compile(source, base, &Limits::default())?;
    reject_imports(&program)?;
    well_formed(&program)
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct UVar {
    side: u8,
    name: String,
    blank: bool,
}
#[derive(Clone)]
enum UTerm {
    Variable(UVar),
    Constant(Term),
    Triple(Box<[UTerm; 3]>),
}
fn unify_term(t: &TermPattern, side: u8) -> UTerm {
    match t {
        TermPattern::Variable(v) => UTerm::Variable(UVar {
            side,
            name: v.as_str().into(),
            blank: false,
        }),
        TermPattern::BlankNode(b) => UTerm::Variable(UVar {
            side,
            name: b.as_str().into(),
            blank: true,
        }),
        TermPattern::NamedNode(n) => UTerm::Constant(n.clone().into()),
        TermPattern::Literal(l) => UTerm::Constant(l.clone().into()),
        TermPattern::Triple(t) => UTerm::Triple(Box::new(unify_triple(t, side))),
    }
}
fn unify_triple(t: &TriplePattern, side: u8) -> [UTerm; 3] {
    [
        unify_term(&t.subject, side),
        unify_term(&TermPattern::from(t.predicate.clone()), side),
        unify_term(&t.object, side),
    ]
}
fn resolve(t: UTerm, bindings: &HashMap<UVar, UTerm>) -> UTerm {
    if let UTerm::Variable(v) = &t {
        if let Some(t) = bindings.get(v) {
            return resolve(t.clone(), bindings);
        }
    }
    t
}
fn occurs(v: &UVar, t: UTerm, bindings: &HashMap<UVar, UTerm>) -> bool {
    match resolve(t, bindings) {
        UTerm::Variable(w) => *v == w,
        UTerm::Triple(t) => t.iter().any(|t| occurs(v, t.clone(), bindings)),
        _ => false,
    }
}
fn unify(a: UTerm, b: UTerm, bindings: &mut HashMap<UVar, UTerm>) -> bool {
    let a = resolve(a, bindings);
    let b = resolve(b, bindings);
    match (a, b) {
        (UTerm::Variable(a), UTerm::Variable(b)) if a == b => true,
        (UTerm::Variable(a), UTerm::Variable(b)) => {
            // Preserve the more restrictive blank-node domain through aliases.
            if a.blank {
                bindings.insert(b, UTerm::Variable(a));
            } else {
                bindings.insert(a, UTerm::Variable(b));
            }
            true
        }
        (UTerm::Variable(v), t) | (t, UTerm::Variable(v)) => {
            if v.blank && !matches!(&t, UTerm::Constant(Term::BlankNode(_)))
                || occurs(&v, t.clone(), bindings)
            {
                return false;
            }
            bindings.insert(v, t);
            true
        }
        (UTerm::Constant(a), UTerm::Constant(b)) => a == b,
        (UTerm::Triple(a), UTerm::Triple(b)) => a
            .iter()
            .zip(b.iter())
            .all(|(a, b)| unify(a.clone(), b.clone(), bindings)),
        _ => false,
    }
}
fn possible_triple(triple: [UTerm; 3], bindings: &HashMap<UVar, UTerm>) -> bool {
    let [subject, predicate, object] = triple.map(|t| resolve(t, bindings));
    let subject_ok = matches!(
        subject,
        UTerm::Variable(_) | UTerm::Constant(Term::NamedNode(_) | Term::BlankNode(_))
    );
    let predicate_ok = match predicate {
        UTerm::Variable(v) => !v.blank,
        UTerm::Constant(Term::NamedNode(_)) => true,
        _ => false,
    };
    let object_ok = match object {
        UTerm::Triple(t) => possible_triple(*t, bindings),
        _ => true,
    };
    subject_ok && predicate_ok && object_ok
}
fn compatible(a: &TriplePattern, b: &TriplePattern) -> bool {
    let mut bindings = HashMap::new();
    let left = unify_triple(a, 0);
    let right = unify_triple(b, 1);
    left.iter()
        .cloned()
        .zip(right.iter().cloned())
        .all(|(a, b)| unify(a, b, &mut bindings))
        // A common substitution must still describe an RDF triple. Repeated
        // variables can otherwise force a literal into subject/predicate position.
        && possible_triple(left, &bindings)
        && possible_triple(right, &bindings)
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Occurrence {
    op: usize,
    triple: usize,
}

struct Dependency<'a> {
    pattern: &'a TriplePattern,
    closed: bool,
    positive: Option<Occurrence>,
}

fn dependencies<'a>(ops: &'a [Op], closed: bool, out: &mut Vec<Dependency<'a>>) {
    for (i, op) in ops.iter().enumerate() {
        match op {
            Op::Triples(triples, _) => {
                out.extend(triples.iter().enumerate().map(|(j, pattern)| Dependency {
                    pattern,
                    closed,
                    positive: (!closed).then_some(Occurrence { op: i, triple: j }),
                }));
            }
            Op::Not(false, inner) => dependencies(inner, true, out),
            Op::Group { body, .. } => dependencies(body, true, out),
            _ => {}
        }
    }
}

struct Schedule {
    levels: Vec<usize>,
    recursive: Vec<Vec<Occurrence>>,
}

fn schedule(program: &Program, limits: &Limits, prepare_delta: bool) -> Result<Schedule> {
    let n = program.rules.len();
    let mut edges = Vec::new();
    let mut candidates = Vec::new();
    let mut checks = 0;
    for (i, rule) in program.rules.iter().enumerate() {
        if rule.base_only {
            continue;
        }
        let mut patterns = Vec::new();
        dependencies(&rule.body, rule.once, &mut patterns);
        for (j, producer) in program.rules.iter().enumerate() {
            let mut label = None;
            for dependency in &patterns {
                let mut matched = false;
                for head in &producer.head {
                    checks += 1;
                    if checks > limits.max_dependency_checks {
                        return Err(limit("Dependency analysis budget exceeded"));
                    }
                    matched |= compatible(dependency.pattern, head);
                }
                if matched {
                    label = Some(label.unwrap_or(false) || dependency.closed);
                    if prepare_delta && !producer.once && !rule.volatile_filter {
                        candidates.extend(dependency.positive.map(|occurrence| (i, j, occurrence)));
                    }
                }
            }
            if let Some(closed) = label {
                edges.push((i, j, usize::from(closed)));
            }
        }
    }
    let mut levels = vec![0; n];
    for _ in 0..=n {
        let mut changed = false;
        for &(from, to, weight) in &edges {
            let required = levels[to] + weight;
            if levels[from] < required {
                if required >= n {
                    return Err(err(
                        RuleErrorKind::Stratification,
                        "Closed dependency cycle",
                    ));
                }
                levels[from] = required;
                changed = true;
            }
        }
        if !changed {
            let mut recursive = vec![Vec::new(); n];
            for (consumer, producer, occurrence) in candidates {
                if levels[consumer] == levels[producer] {
                    recursive[consumer].push(occurrence);
                }
            }
            for occurrences in &mut recursive {
                occurrences.sort_unstable();
                occurrences.dedup();
            }
            return Ok(Schedule { levels, recursive });
        }
    }
    Err(err(
        RuleErrorKind::Stratification,
        "Closed dependency cycle",
    ))
}

/// Compute a stratum number for each rule in source order, without evaluating it.
/// This stage is independent of the variable well-formedness check.
pub fn stratify(source: &str, base: &str) -> Result<Vec<usize>> {
    let limits = Limits::default();
    let program = compile(source, base, &limits)?;
    reject_imports(&program)?;
    Ok(schedule(&program, &limits, false)?.levels)
}

#[derive(Clone)]
struct Rows {
    vars: Vec<Variable>,
    rows: Vec<Vec<Option<Term>>>,
}
impl Rows {
    fn unit() -> Self {
        Self {
            vars: Vec::new(),
            rows: vec![Vec::new()],
        }
    }
    fn table(&self) -> GraphPattern {
        let mut ground = Vec::new();
        let mut tables = Vec::new();
        for row in &self.rows {
            let converted = row
                .iter()
                .map(|t| t.clone().map(GroundTerm::try_from).transpose())
                .collect::<std::result::Result<Vec<_>, _>>();
            if let Ok(row) = converted {
                ground.push(row);
            } else {
                let bindings: Vec<_> = self
                    .vars
                    .iter()
                    .zip(row)
                    .filter_map(|(v, t)| t.as_ref().map(|t| (v.as_str(), t)))
                    .collect();
                tables.push(crate::sparql::pre_bind_values(&bindings).expect("RDF binding table"));
            }
        }
        if !ground.is_empty() || tables.is_empty() {
            tables.push(GraphPattern::Values {
                variables: self.vars.clone(),
                bindings: ground,
            });
        }
        // Balance unions so a large blank-node table does not create linear AST depth.
        while tables.len() > 1 {
            let mut next = Vec::new();
            let mut iter = tables.into_iter();
            while let Some(left) = iter.next() {
                next.push(if let Some(right) = iter.next() {
                    GraphPattern::Union {
                        left: Box::new(left),
                        right: Box::new(right),
                    }
                } else {
                    left
                });
            }
            tables = next;
        }
        tables.pop().unwrap()
    }
    fn one(&self, row: &[Option<Term>]) -> Self {
        Self {
            vars: self.vars.clone(),
            rows: vec![row.to_vec()],
        }
    }
    fn keys(&self, row: &[Option<Term>], keys: &[Variable]) -> Self {
        let mut vars = Vec::new();
        let mut values = Vec::new();
        for key in keys {
            if let Some(i) = self.vars.iter().position(|v| v == key) {
                vars.push(key.clone());
                values.push(row[i].clone());
            }
        }
        Self {
            vars,
            rows: vec![values],
        }
    }
    fn append(&mut self, other: Self, max_rows: usize) -> Result<()> {
        if self.rows.len().saturating_add(other.rows.len()) > max_rows {
            return Err(limit("Solution row budget exceeded"));
        }
        for row in other.rows {
            self.rows.push(
                self.vars
                    .iter()
                    .map(|v| {
                        other
                            .vars
                            .iter()
                            .position(|w| w == v)
                            .and_then(|i| row[i].clone())
                    })
                    .collect(),
            );
        }
        Ok(())
    }
}
fn join(left: GraphPattern, right: GraphPattern) -> GraphPattern {
    GraphPattern::Join {
        left: Box::new(left),
        right: Box::new(right),
    }
}
fn select(pattern: GraphPattern) -> Query {
    Query::Select {
        dataset: None,
        pattern,
        base_iri: None,
    }
}
fn construct(head: &[TriplePattern], pattern: GraphPattern) -> Query {
    Query::Construct {
        template: head.to_vec(),
        dataset: None,
        pattern,
        base_iri: None,
    }
}
fn filter(expr: Expression, pattern: GraphPattern) -> GraphPattern {
    GraphPattern::Filter {
        expr,
        inner: Box::new(pattern),
    }
}
fn simple(ops: &[Op], mut pattern: GraphPattern) -> GraphPattern {
    for op in ops {
        pattern = match op {
            Op::Triples(triples, _) => join(
                pattern,
                GraphPattern::Bgp {
                    patterns: triples.clone(),
                },
            ),
            Op::Filter(expr, _) => filter(expr.clone(), pattern),
            Op::Set(variable, expression, _) => filter(
                Expression::Bound(variable.clone()),
                GraphPattern::Extend {
                    inner: Box::new(pattern),
                    variable: variable.clone(),
                    expression: expression.clone(),
                },
            ),
            _ => unreachable!("Restricted inner pattern"),
        };
    }
    pattern
}
// Resource estimation only; actual substitution and blank allocation stay in
// the engine's CONSTRUCT implementation. Include ample fresh-label/punctuation
// allowance, and count every candidate before deduplication.
fn iri_bytes(node: &oxrdf::NamedNode) -> usize {
    node.as_str().len().saturating_mul(6).saturating_add(16)
}
fn literal_bytes(literal: &Literal) -> usize {
    literal
        .value()
        .len()
        .saturating_add(literal.datatype().as_str().len())
        .saturating_add(literal.language().map_or(0, str::len))
        .saturating_mul(6)
        .saturating_add(64)
}
fn value_bytes(term: &Term) -> usize {
    match term {
        Term::NamedNode(n) => iri_bytes(n),
        Term::BlankNode(n) => n.as_str().len().saturating_mul(6).saturating_add(16),
        Term::Literal(l) => literal_bytes(l),
        Term::Triple(t) => {
            let subject = match &t.subject {
                oxrdf::NamedOrBlankNode::NamedNode(n) => iri_bytes(n),
                oxrdf::NamedOrBlankNode::BlankNode(n) => {
                    n.as_str().len().saturating_mul(6).saturating_add(16)
                }
            };
            subject
                .saturating_add(iri_bytes(&t.predicate))
                .saturating_add(value_bytes(&t.object))
                .saturating_add(32)
        }
    }
}
fn template_variable_bytes(
    variable: &Variable,
    columns: &HashMap<&str, usize>,
    row: &[Option<Term>],
) -> usize {
    columns
        .get(variable.as_str())
        .and_then(|&i| row[i].as_ref())
        .map_or(0, value_bytes)
}
fn template_predicate_bytes(
    term: &NamedNodePattern,
    columns: &HashMap<&str, usize>,
    row: &[Option<Term>],
) -> usize {
    match term {
        NamedNodePattern::NamedNode(n) => iri_bytes(n),
        NamedNodePattern::Variable(v) => template_variable_bytes(v, columns, row),
    }
}
fn template_term_bytes(
    term: &TermPattern,
    columns: &HashMap<&str, usize>,
    row: &[Option<Term>],
) -> usize {
    match term {
        TermPattern::Variable(v) => template_variable_bytes(v, columns, row),
        TermPattern::BlankNode(n) => n.as_str().len().saturating_mul(6).saturating_add(128),
        TermPattern::Triple(t) => 32_usize
            .saturating_add(template_term_bytes(&t.subject, columns, row))
            .saturating_add(template_predicate_bytes(&t.predicate, columns, row))
            .saturating_add(template_term_bytes(&t.object, columns, row)),
        TermPattern::NamedNode(n) => iri_bytes(n),
        TermPattern::Literal(l) => literal_bytes(l),
    }
}
struct Runtime<'a> {
    limits: &'a Limits,
    queries: usize,
    budget: QueryBudget,
    now: Literal,
    context: Option<Query>,
}
impl<'a> Runtime<'a> {
    fn new(limits: &'a Limits) -> Result<Self> {
        let budget = QueryBudget {
            #[cfg(not(target_arch = "wasm32"))]
            deadline: Some(
                std::time::Instant::now()
                    .checked_add(limits.timeout)
                    .ok_or_else(|| limit("Deadline duration exceeds clock range"))?,
            ),
            max_rows: Some(limits.max_rows),
            max_bytes: Some(limits.max_query_bytes),
            ..QueryBudget::default()
        };
        let mut runtime = Self {
            limits,
            queries: 0,
            budget,
            now: Literal::new_simple_literal(""),
            context: None,
        };
        Ok({
            let result = runtime.query(
                &Graph::default(),
                SparqlParser::new()
                    .parse_query("SELECT (NOW() AS ?now) WHERE {}")
                    .map_err(syntax)?,
            )?;
            let Some(Some(Term::Literal(now))) = result.rows.first().and_then(|r| r.first()) else {
                return Err(err(RuleErrorKind::Evaluation, "NOW unavailable"));
            };
            runtime.now = now.clone();
            runtime
        })
    }
    fn check_deadline(&self) -> Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        if self
            .budget
            .deadline
            .is_some_and(|d| std::time::Instant::now() >= d)
        {
            return Err(limit("Inference deadline exceeded"));
        }
        Ok(())
    }
    fn charge_query(&mut self) -> Result<()> {
        self.queries += 1;
        if self.queries > self.limits.max_queries {
            return Err(limit("Query count budget exceeded"));
        }
        self.check_deadline()
    }
    fn prepared(&mut self, mut query: Query) -> Result<PreparedQuery> {
        self.charge_query()?;
        if let Some(context) = &self.context {
            let base = context.base_iri().cloned();
            match &mut query {
                Query::Select { base_iri, .. }
                | Query::Construct { base_iri, .. }
                | Query::Ask { base_iri, .. }
                | Query::Describe { base_iri, .. } => *base_iri = base,
            }
        }
        // The clock probe itself must evaluate NOW rather than the placeholder.
        if self.queries > 1 {
            rule_schedule::clock::freeze(&mut query, &self.now);
        }
        PreparedQuery::from_query_with_versions(query, vec!["1.2".into()])
            .map_err(|e| err(RuleErrorKind::Evaluation, e))
    }
    fn failure(error: sparq_engine::QueryFailure) -> RuleError {
        let kind = match &error {
            sparq_engine::QueryFailure::Budget(_) | sparq_engine::QueryFailure::Capacity(_) => {
                RuleErrorKind::Limit
            }
            sparq_engine::QueryFailure::Evaluation(_) => RuleErrorKind::Evaluation,
        };
        err(kind, error.to_string())
    }
    fn query(&mut self, graph: &Graph, query: Query) -> Result<QueryResult> {
        let prepared = self.prepared(query)?;
        sparq_engine::query_prepared_with_budget_detailed(graph, &prepared, &self.budget)
            .map_err(Self::failure)
    }
    fn rows(&mut self, graph: &Graph, pattern: GraphPattern) -> Result<Rows> {
        let result = self.query(graph, select(pattern))?;
        if result.rows.len() > self.limits.max_rows {
            return Err(limit("Solution row budget exceeded"));
        }
        Ok(Rows {
            vars: result.vars,
            rows: result.rows,
        })
    }
    fn template_work(&self, head: &[TriplePattern], rows: &Rows) -> Result<()> {
        let instances = head
            .len()
            .checked_mul(rows.rows.len())
            .ok_or_else(|| limit("Template instance capacity exceeded"))?;
        if instances > self.limits.max_construct_triples {
            return Err(limit("Template instance budget exceeded"));
        }
        let columns: HashMap<_, _> = rows
            .vars
            .iter()
            .enumerate()
            .map(|(i, v)| (v.as_str(), i))
            .collect();
        let mut bytes = 0_usize;
        for row in &rows.rows {
            self.check_deadline()?;
            for triple in head {
                bytes = bytes
                    .saturating_add(64)
                    .saturating_add(template_term_bytes(&triple.subject, &columns, row))
                    .saturating_add(template_predicate_bytes(&triple.predicate, &columns, row))
                    .saturating_add(template_term_bytes(&triple.object, &columns, row));
                if bytes > self.limits.max_construct_bytes {
                    return Err(limit("Template expansion byte budget exceeded"));
                }
            }
        }
        Ok(())
    }
    fn construct(
        &mut self,
        graph: &Graph,
        head: &[TriplePattern],
        rows: &Rows,
    ) -> Result<Vec<Triple>> {
        // Bound candidate allocation before the engine instantiates a template.
        // This conservative admission can reject work that would later deduplicate.
        self.template_work(head, rows)?;
        let prepared = self.prepared(construct(head, rows.table()))?;
        sparq_engine::construct_prepared_with_budget_detailed(graph, &prepared, &self.budget)
            .map_err(Self::failure)
    }
    fn delta_block(
        &mut self,
        graph: &Graph,
        triples: &[TriplePattern],
        delta: &DeltaOccurrence<'_>,
        rows: &Rows,
    ) -> Result<Rows> {
        self.charge_query()?;
        let input = (!rows.vars.is_empty() || rows.rows.len() != 1).then(|| rows.table());
        let result = sparq_engine::query_bgp_with_pattern_source(
            graph,
            triples,
            (delta.position.triple, delta.store),
            input.as_ref(),
            &self.budget,
        )
        .map_err(Self::failure)?;
        Ok(Rows {
            vars: result.vars,
            rows: result.rows,
        })
    }

    fn body(
        &mut self,
        graph: &Graph,
        base: &Graph,
        ops: &[Op],
        mut rows: Rows,
        delta: Option<&DeltaOccurrence<'_>>,
    ) -> Result<Rows> {
        for (i, op) in ops.iter().enumerate() {
            if rows.rows.is_empty() {
                break;
            }
            rows = match op {
                Op::Triples(triples, _) => {
                    if let Some(delta) = delta.filter(|delta| delta.position.op == i) {
                        self.delta_block(graph, triples, delta, &rows)?
                    } else {
                        self.rows(graph, simple(std::slice::from_ref(op), rows.table()))?
                    }
                }
                Op::Filter(expr, _) => {
                    if let Some(delta) = delta.filter(|delta| i < delta.position.op) {
                        delta.restrict_prefix(graph, &mut rows, self)?;
                    }
                    if rows.rows.is_empty() {
                        break;
                    }
                    #[cfg(test)]
                    FILTER_ROWS.with(|c| c.set(c.get() + rows.rows.len()));
                    self.rows(graph, filter(expr.clone(), rows.table()))?
                }
                Op::Set(..) => self.rows(graph, simple(std::slice::from_ref(op), rows.table()))?,
                Op::Not(base_only, inner) => {
                    let expr = Expression::Not(Box::new(Expression::Exists(Box::new(simple(
                        inner,
                        GraphPattern::default(),
                    )))));
                    self.rows(
                        if *base_only { base } else { graph },
                        filter(expr, rows.table()),
                    )?
                }
                Op::Group {
                    keys,
                    body,
                    aggregates,
                } => {
                    let mut vars = rows.vars.clone();
                    for v in keys.iter().chain(aggregates.iter().map(|(v, _)| v)) {
                        if !vars.contains(v) {
                            vars.push(v.clone());
                        }
                    }
                    let mut output = Rows {
                        vars,
                        rows: Vec::new(),
                    };
                    for row in &rows.rows {
                        let inner = self.body(graph, base, body, rows.keys(row, keys), None)?;
                        let mut group = GraphPattern::Group {
                            inner: Box::new(inner.table()),
                            variables: keys.clone(),
                            aggregates: aggregates.clone(),
                        };
                        for (target, _) in aggregates {
                            group = filter(Expression::Bound(target.clone()), group);
                        }
                        let grouped = self.rows(graph, group)?;
                        let merged =
                            self.rows(graph, join(rows.one(row).table(), grouped.table()))?;
                        output.append(merged, self.limits.max_rows)?;
                    }
                    output
                }
            };
        }
        Ok(rows)
    }

    fn rule_triples(
        &mut self,
        working: &Graph,
        base: &Graph,
        rule: &CompiledRule,
        delta: Option<&DeltaOccurrence<'_>>,
    ) -> Result<Vec<Triple>> {
        let graph = if rule.base_only { base } else { working };
        let delta_driven = delta.is_some();
        let rows = self.body(graph, base, &rule.body, Rows::unit(), delta)?;
        #[cfg(test)]
        EVALUATED_ROWS.with(|c| c.set(c.get() + rows.rows.len()));
        if delta_driven && rows.rows.is_empty() {
            return Ok(Vec::new());
        }
        self.construct(working, &rule.head, &rows)
    }

    fn delta_rule(
        &mut self,
        (working, base): (&Graph, &Graph),
        rule: &CompiledRule,
        (index, start): (&mut DeltaIndex, usize),
        occurrences: &[Occurrence],
        output: &mut Output,
    ) -> Result<()> {
        let mut pending = HashSet::new();
        // All variants read the same full graph and publication window.
        let end = output.triples.len();
        for &position in occurrences {
            let Op::Triples(triples, _) = &rule.body[position.op] else {
                unreachable!("Delta occurrence must be a positive triple pattern");
            };
            let pattern = &triples[position.triple];
            let Some(store) = index.store(working, start..end, &pattern.predicate, self)? else {
                continue;
            };
            let delta = DeltaOccurrence {
                position,
                pattern,
                store,
            };
            let triples = self.rule_triples(working, base, rule, Some(&delta))?;
            output.stage(working, triples, self.limits, Some(&mut pending))?;
        }
        Ok(())
    }
}

struct DeltaOccurrence<'a> {
    position: Occurrence,
    pattern: &'a TriplePattern,
    store: &'a TripleStore,
}

impl DeltaOccurrence<'_> {
    fn restrict_prefix(&self, graph: &Graph, rows: &mut Rows, runtime: &Runtime<'_>) -> Result<()> {
        let column = |term: &TermPattern| match term {
            TermPattern::Variable(v) => rows.vars.iter().position(|var| var == v),
            _ => None,
        };
        let columns = [
            column(&self.pattern.subject),
            match &self.pattern.predicate {
                NamedNodePattern::Variable(v) => rows.vars.iter().position(|var| var == v),
                _ => None,
            },
            column(&self.pattern.object),
        ];
        if columns.iter().all(Option::is_none) {
            return Ok(());
        }
        // Probe only already-bound variables. A missing key cannot survive the
        // later positive join. Other constraints (including nested triple terms)
        // are checked at the authored occurrence.
        let constant = |term: &TermPattern| {
            Term::try_from(term.clone())
                .ok()
                .and_then(|term| graph.id_of(&term))
        };
        let fixed = [
            constant(&self.pattern.subject),
            match &self.pattern.predicate {
                NamedNodePattern::NamedNode(p) => graph.id_of(&Term::NamedNode(p.clone())),
                _ => None,
            },
            constant(&self.pattern.object),
        ];
        let mut deadline = Ok(());
        let mut visited = 0_usize;
        rows.rows.retain(|row| {
            if visited.is_multiple_of(1024) && deadline.is_ok() {
                deadline = runtime.check_deadline();
            }
            visited += 1;
            if deadline.is_err() {
                return false;
            }
            let mut key = fixed;
            for (slot, col) in columns.iter().enumerate() {
                if let Some(term) = col.and_then(|col| row[col].as_ref()) {
                    let Some(id) = graph.id_of(term) else {
                        return false;
                    };
                    key[slot] = Some(id);
                }
            }
            !self.store.scan(&key).rows.is_empty()
        });
        deadline
    }
}

/// Publication positions are relative to the start of the stratum. Predicate
/// postings narrow a window before building its permutation indexes.
struct DeltaIndex {
    offset: usize,
    triples: Vec<[Id; 3]>,
    by_predicate: HashMap<Id, Vec<usize>>,
    cached: HashMap<Option<Id>, TripleStore>,
    window: std::ops::Range<usize>,
}

impl DeltaIndex {
    fn new(offset: usize) -> Self {
        Self {
            offset,
            triples: Vec::new(),
            by_predicate: HashMap::new(),
            cached: HashMap::new(),
            window: 0..0,
        }
    }

    fn extend(&mut self, graph: &Graph, triples: &[Triple], runtime: &Runtime<'_>) -> Result<()> {
        for triple in &triples[self.offset + self.triples.len()..] {
            runtime.check_deadline()?;
            let [s, p, o] = [
                triple.subject.clone().into(),
                triple.predicate.clone().into(),
                triple.object.clone(),
            ]
            .map(|term| {
                graph
                    .id_of(&term)
                    .expect("Published triple uses working dictionary")
            });
            self.by_predicate
                .entry(p)
                .or_default()
                .push(self.triples.len());
            self.triples.push([s, p, o]);
        }
        Ok(())
    }

    fn store(
        &mut self,
        graph: &Graph,
        window: std::ops::Range<usize>,
        predicate: &NamedNodePattern,
        runtime: &Runtime<'_>,
    ) -> Result<Option<&TripleStore>> {
        let window = (window.start - self.offset)..(window.end - self.offset);
        if window != self.window {
            self.cached.clear();
            self.window = window;
        }
        let id = match predicate {
            NamedNodePattern::NamedNode(p) => {
                let Some(id) = graph.id_of(&Term::NamedNode(p.clone())) else {
                    return Ok(None);
                };
                Some(id)
            }
            NamedNodePattern::Variable(_) => None,
        };
        let store = match self.cached.entry(id) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                runtime.check_deadline()?;
                let triples = if let Some(id) = id {
                    let Some(positions) = self.by_predicate.get(&id) else {
                        return Ok(None);
                    };
                    let start = positions.partition_point(|&pos| pos < self.window.start);
                    let end = positions.partition_point(|&pos| pos < self.window.end);
                    positions[start..end]
                        .iter()
                        .map(|&pos| self.triples[pos])
                        .collect()
                } else {
                    self.triples[self.window.clone()].to_vec()
                };
                if triples.is_empty() {
                    return Ok(None);
                }
                #[cfg(test)]
                DELTA_INDEXED.with(|c| c.set(c.get() + triples.len()));
                entry.insert(TripleStore::from_triples(triples))
            }
        };
        Ok(Some(store))
    }
}

#[cfg(test)]
thread_local! {
    static WORKING_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EVALUATED_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FILTER_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DELTA_INDEXED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
fn working_copy(base: &Graph) -> Graph {
    #[cfg(test)]
    WORKING_COPIES.with(|c| c.set(c.get() + 1));
    base.fork_scoped(&[])
}
#[derive(Default)]
struct Output {
    triples: Vec<Triple>,
    bytes: usize,
}

impl Output {
    fn stage(
        &mut self,
        graph: &Graph,
        triples: Vec<Triple>,
        limits: &Limits,
        mut pending: Option<&mut HashSet<Triple>>,
    ) -> Result<()> {
        let view = GraphView::new(graph);
        for triple in triples {
            let subject = triple.subject.clone().into();
            if view.contains(&subject, triple.predicate.as_str(), &triple.object)
                || pending
                    .as_mut()
                    .is_some_and(|seen| !seen.insert(triple.clone()))
            {
                continue;
            }
            if self.triples.len() >= limits.max_inferred_triples {
                return Err(limit("Inferred triple budget exceeded"));
            }
            let bytes = self.bytes.saturating_add(triple.to_string().len());
            if bytes > limits.max_inferred_bytes {
                return Err(limit("Inferred byte budget exceeded"));
            }
            self.bytes = bytes;
            self.triples.push(triple);
        }
        Ok(())
    }

    fn publish(&self, graph: &mut Graph, start: usize) -> Result<()> {
        for triple in &self.triples[start..] {
            graph
                .insert_triple(
                    triple.subject.clone(),
                    triple.predicate.clone(),
                    triple.object.clone(),
                )
                .map_err(|e| err(RuleErrorKind::Evaluation, e))?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Evaluation {
    Delta,
    #[cfg(test)]
    Naive,
}

fn evaluate_rules(
    base: &Graph,
    program: &Program,
    schedule: &Schedule,
    runtime: &mut Runtime<'_>,
    evaluation: Evaluation,
) -> Result<Vec<Triple>> {
    let limits = runtime.limits;
    let mut working = working_copy(base);
    let mut output = Output::default();
    for seed in &program.seeds {
        let start = output.triples.len();
        let triples = runtime.construct(&working, seed, &Rows::unit())?;
        output.stage(&working, triples, limits, None)?;
        output.publish(&mut working, start)?;
    }
    // Each rule first sees the full graph, including DATA and lower strata.
    // Its cursor then marks exactly what it saw before publishing its own head.
    let mut cursors = vec![None; program.rules.len()];
    for layer in 0..=schedule.levels.iter().copied().max().unwrap_or(0) {
        for (i, rule) in program.rules.iter().enumerate() {
            if schedule.levels[i] != layer || !rule.once {
                continue;
            }
            runtime.context = Some(rule.context.clone());
            let start = output.triples.len();
            let triples = runtime.rule_triples(&working, base, rule, None)?;
            output.stage(&working, triples, limits, None)?;
            output.publish(&mut working, start)?;
        }

        let mut delta = DeltaIndex::new(output.triples.len());
        let mut failure = None;
        let settled = rule_schedule::saturate(
            limits.max_iterations,
            "SPARQL-RL iteration budget exceeded",
            || {
                let result = (|| {
                    runtime.check_deadline()?;
                    let pass_start = output.triples.len();
                    for (i, rule) in program.rules.iter().enumerate() {
                        if schedule.levels[i] != layer || rule.once {
                            continue;
                        }
                        let start = output.triples.len();
                        let previous = cursors[i].replace(start);
                        let delta_start = match evaluation {
                            Evaluation::Delta if !rule.volatile_filter => previous,
                            _ => None,
                        };
                        let occurrences = &schedule.recursive[i];
                        if delta_start
                            .is_some_and(|previous| previous == start || occurrences.is_empty())
                        {
                            continue;
                        }
                        runtime.context = Some(rule.context.clone());
                        if let Some(previous) = delta_start {
                            delta.extend(&working, &output.triples, runtime)?;
                            runtime.delta_rule(
                                (&working, base),
                                rule,
                                (&mut delta, previous),
                                occurrences,
                                &mut output,
                            )?;
                        } else {
                            let triples = runtime.rule_triples(&working, base, rule, None)?;
                            output.stage(&working, triples, limits, None)?;
                        }
                        output.publish(&mut working, start)?;
                    }
                    Ok(output.triples.len() != pass_start)
                })();
                result.map_err(|e: RuleError| {
                    let message = e.to_string();
                    failure = Some(e);
                    message
                })
            },
        );
        if let Err(message) = settled {
            return Err(failure.unwrap_or_else(|| limit(&message)));
        }
    }
    output.triples.sort_by_key(ToString::to_string);
    runtime.check_deadline()?;
    Ok(output.triples)
}

/// Infer only triples absent from the immutable base graph, using default limits.
/// IMPORTS is refused. Preparation/evaluation exhaustion returns an error.
pub fn infer(base: &Graph, source: &str, base_iri: &str) -> Result<Vec<Triple>> {
    infer_with_limits(base, source, base_iri, &Limits::default())
}

/// Infer with explicit operational limits and no successful partial result.
pub fn infer_with_limits(
    base: &Graph,
    source: &str,
    base_iri: &str,
    limits: &Limits,
) -> Result<Vec<Triple>> {
    infer_using(base, source, base_iri, limits, Evaluation::Delta)
}

fn infer_using(
    base: &Graph,
    source: &str,
    base_iri: &str,
    limits: &Limits,
    evaluation: Evaluation,
) -> Result<Vec<Triple>> {
    crate::functions::with_rule_bindings(|| {
        let mut runtime = Runtime::new(limits)?;
        let program = compile(source, base_iri, limits)?;
        reject_imports(&program)?;
        well_formed(&program)?;
        let schedule = schedule(&program, limits, matches!(evaluation, Evaluation::Delta))?;
        runtime.check_deadline()?;
        evaluate_rules(base, &program, &schedule, &mut runtime, evaluation)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "urn:rules:";

    fn graph(text: &str) -> Graph {
        Graph::load_str(&format!("@prefix : <urn:test:> . {text}"), "turtle").unwrap()
    }

    fn triples(graph: &Graph) -> HashSet<Triple> {
        GraphView::new(graph)
            .triples(None, None, None)
            .into_iter()
            .map(|[s, p, o]| {
                Triple::new(
                    oxrdf::NamedOrBlankNode::try_from(s).unwrap(),
                    oxrdf::NamedNode::try_from(p).unwrap(),
                    o,
                )
            })
            .collect()
    }

    fn compare(base: &Graph, source: &str, limits: &Limits) -> Vec<Triple> {
        let naive = infer_using(base, source, BASE, limits, Evaluation::Naive).unwrap();
        let delta = infer_with_limits(base, source, BASE, limits).unwrap();
        assert_eq!(delta, naive);
        delta
    }

    #[test]
    fn nonlinear_recursion_uses_both_occurrences_and_publishes_duplicate_heads_once() {
        let base = graph(":b :edge :c. :d :edge :e. :g :edge :h, :j. :h :edge :i. :j :edge :i.");
        let source = "PREFIX : <urn:test:>
            DATA { :a :reach :b. :e :reach :f }
            RULE { ?s :reach ?o } WHERE { ?s :reach ?m FILTER(?s != ?m) ?m :reach ?o }
            RULE { ?s :reach ?o } WHERE GROUND { ?s :edge ?o }";
        let expected = triples(&graph(
            ":a :reach :b, :c. :b :reach :c. :d :reach :e, :f. :e :reach :f.
             :g :reach :h, :j, :i. :h :reach :i. :j :reach :i.",
        ));
        let limits = Limits {
            max_inferred_triples: expected.len(),
            ..Limits::default()
        };
        let actual = compare(&base, source, &limits);
        assert_eq!(actual.len(), expected.len());
        assert_eq!(actual.into_iter().collect::<HashSet<_>>(), expected);
    }

    #[test]
    fn delta_preserves_base_blank_nodes_triple_terms_and_closed_rule_semantics() {
        let base = graph(
            "_:a :start <<(_:b :rel :one)>>, <<(_:c :rel :two)>>; :edge _:b .
             _:b :edge _:c; :blocked true . _:c :edge _:d, :excluded . :excluded :stop true .",
        );
        let original = triples(&base);
        let source = "PREFIX : <urn:test:>
            DATA { :seed :edge :tail. :seed :initial true }
            RULE { ?s :value ?v } WHERE { ?s :item <<(?name :rel ?v)>> FILTER(isBlank(?name)) }
            RULE { ?end :item ?t } WHERE {
                ?s :item ?t. ?s :edge ?end FILTER(isTRIPLE(?t))
                ?s :item <<(?name :rel ?v)>> FILTER(isBlank(?name))
                NOT GROUND { ?end :stop true }
            }
            RULE { ?s :item ?t } WHERE GROUND { ?s :start ?t }
            RULE { ?s :stop true } WHERE GROUND { ?s :blocked true }
            RULE { ?s :allData true } WHERE { ?s :initial true }
            RULE { ?s :baseData true } WHERE GROUND { ?s :initial true }
            RULE { ?s :allowed ?t } WHERE { ?s :item ?t NOT { ?other :stop true FILTER(?other = ?s) } }
            RULE { ?s :summary ?n } WHERE { ?s :count ?n }
            RULE { ?s :unblocked ?v; :count ?n } WHERE {
                ?s :item ?t NOT { ?other :blocked true FILTER(?other = ?s) }
                SET(?v := OBJECT(?t)) FILTER(isIRI(?v))
                GROUP BY ?s { ?s :item ?g } [?n := COUNT(*)]
            }";
        let actual = compare(&base, source, &Limits::default());
        assert_eq!(triples(&base), original);
        let merged = crate::graph_from_triples(original.into_iter().chain(actual));
        assert!(sparq_engine::ask(
            &merged,
            "PREFIX : <urn:test:> ASK {
                ?a :start <<(?b :rel :one)>>; :edge ?b; :count 2; :unblocked :one, :two .
                ?b :item <<(?b :rel :one)>>, <<(?c :rel :two)>>; :value :one, :two .
                ?b :edge ?c . ?c :edge ?d .
                ?d :item <<(?c :rel :two)>>; :allowed <<(?c :rel :two)>>; :count 2; :summary 2 .
                :seed :allData true .
                FILTER NOT EXISTS { :seed :baseData true }
                FILTER NOT EXISTS { :excluded :item ?t }
                FILTER NOT EXISTS { ?b :unblocked ?v }
                FILTER NOT EXISTS { ?b :allowed ?t }
            }",
        )
        .unwrap());
    }

    #[test]
    fn each_rule_sees_immediate_publication_and_the_unchanged_input_for_its_variants() {
        let base = graph(":b :reach :c .");
        let source = "PREFIX : <urn:test:>
            RULE { ?s :reach ?o } WHERE { ?s :reach ?m. ?m :reach ?o }
            RULE { :a :reach :b. :c :reach :d } WHERE {}
            RULE { ?s :seen ?o } WHERE { ?s :reach ?o }";
        // Each rule sees earlier rules' output in the same pass. The two delta
        // variants of the first rule must both use its pre-publication graph.
        for evaluation in [Evaluation::Delta, Evaluation::Naive] {
            let limits = Limits {
                max_iterations: 3,
                ..Limits::default()
            };
            let error = infer_using(&base, source, BASE, &limits, evaluation).unwrap_err();
            assert_eq!(error.kind, RuleErrorKind::Limit);
            assert!(error.message.contains("iteration"));
        }
        let actual = compare(
            &base,
            source,
            &Limits {
                max_iterations: 4,
                ..Limits::default()
            },
        );
        let actual = crate::graph_from_triples(actual);
        assert!(sparq_engine::ask(
            &actual,
            "PREFIX : <urn:test:> ASK { :a :reach :d; :seen :d . :b :seen :c }",
        )
        .unwrap());
    }

    #[test]
    fn only_new_recursive_matches_reach_the_template() {
        let length = 8;
        let mut text = String::from(":root :reach :n0 .");
        for i in 0..length {
            use std::fmt::Write;
            write!(text, " :n{i} :step :n{} .", i + 1).unwrap();
        }
        let base = graph(&text);
        let source = "PREFIX : <urn:test:>
            RULE { ?s :reach ?to } WHERE { ?s :reach ?from. ?from :step ?to FILTER(NOW() = NOW()) }
            RULE { ?from :settled ?to } WHERE { ?from :step ?to }";
        let run = |evaluation| {
            EVALUATED_ROWS.with(|c| c.set(0));
            let result = match evaluation {
                Evaluation::Delta => infer(&base, source, BASE),
                Evaluation::Naive => {
                    infer_using(&base, source, BASE, &Limits::default(), evaluation)
                }
            }
            .unwrap();
            (result, EVALUATED_ROWS.with(std::cell::Cell::get))
        };
        let (delta, delta_rows) = run(Evaluation::Delta);
        let (naive, naive_rows) = run(Evaluation::Naive);
        assert_eq!(delta, naive);
        assert_eq!(delta.len(), 2 * length);
        assert_eq!(delta_rows, 2 * length);
        assert_eq!(
            naive_rows,
            length * (length + 1) + (1..=length).sum::<usize>() + length
        );
    }

    #[test]
    fn selective_delta_block_fits_the_joined_row_budget() {
        let base = graph(":a :gate true .");
        let source = "PREFIX : <urn:test:>
            RULE { ?s :out ?o } WHERE { ?s :gate true . ?s :p ?o }
            RULE { :a :p :one } WHERE {}
            RULE { :b :p :two } WHERE {}";
        let limits = Limits {
            max_rows: 1,
            ..Limits::default()
        };
        let actual = compare(&base, source, &limits);
        assert_eq!(
            actual.into_iter().collect::<HashSet<_>>(),
            triples(&graph(":a :out :one; :p :one . :b :p :two ."))
        );
    }

    #[test]
    fn selective_delta_can_precede_the_join_with_earlier_bindings() {
        let base = graph(
            ":s :member :x0, :x1, :x2 ; :link :p0, :p1, :p2 .
             :p0 :member :v ; :link :z . :z :end true .
             :outside :link :p0 .",
        );
        let limits = Limits {
            max_rows: 4,
            ..Limits::default()
        };
        for condition in ["FILTER(isIRI(?x))", "NOT { ?x :blocked true }"] {
            let source = format!(
                "PREFIX : <urn:test:> RULE {{ ?s :end true }} WHERE {{
                    ?s :member ?x {condition}
                    ?s :link ?t . ?t :end true
                }}"
            );
            let actual = compare(&base, &source, &limits);
            assert_eq!(
                actual.into_iter().collect::<HashSet<_>>(),
                triples(&graph(":s :end true . :p0 :end true ."))
            );
        }
    }

    #[test]
    fn delta_joins_on_a_key_inside_a_triple_term() {
        let base = graph(
            ":s0 :in true . :r0 :src <<(:s0 :p :o)>> .
             :s1 :in true . :r1 :src <<(:s1 :p :o)>> .
             :s2 :in true . :r2 :src <<(:s2 :p :o)>> .",
        );
        let source = "PREFIX : <urn:test:>
            RULE { ?x :seen ?r } WHERE {
                ?x :in true FILTER(isIRI(?x))
                ?r :claim <<(?x :p ?o)>>
            }
            RULE { ?r :claim ?t } WHERE { ?r :src ?t }";
        let limits = Limits {
            max_rows: 3,
            ..Limits::default()
        };
        let actual = compare(&base, source, &limits);
        assert_eq!(
            actual.into_iter().collect::<HashSet<_>>(),
            triples(&graph(
                ":s0 :seen :r0 . :r0 :claim <<(:s0 :p :o)>> .
                 :s1 :seen :r1 . :r1 :claim <<(:s1 :p :o)>> .
                 :s2 :seen :r2 . :r2 :claim <<(:s2 :p :o)>> ."
            ))
        );
    }

    #[test]
    fn delta_joins_on_both_input_keys_in_either_pattern_order() {
        let base = graph(
            ":s :in :x0, :x1, :x2 ; :src :r0, :r1, :r2 .
             :r0 :about :x0 . :r1 :about :x1 . :r2 :about :x2 .",
        );
        let expected = triples(&graph(
            ":s :claim :r0, :r1, :r2 .
             :x0 :seen :r0 . :x1 :seen :r1 . :x2 :seen :r2 .",
        ));
        let limits = Limits {
            max_rows: 3,
            ..Limits::default()
        };
        for block in ["?s :claim ?r . ?r :about ?x", "?r :about ?x . ?s :claim ?r"] {
            let source = format!(
                "PREFIX : <urn:test:>
                 RULE {{ ?x :seen ?r }} WHERE {{ ?s :in ?x FILTER(isIRI(?x)) {block} }}
                 RULE {{ ?s :claim ?r }} WHERE {{ ?s :src ?r }}"
            );
            let actual = compare(&base, &source, &limits);
            assert_eq!(actual.into_iter().collect::<HashSet<_>>(), expected);
        }
    }

    #[test]
    fn cyclic_delta_block_restricts_enumeration_to_the_input() {
        let base = graph(
            ":keep :gate true ; :edge :m ; :r :z . :m :q :z .
             :other0 :edge :m0, :m1 ; :r :z0, :z1 .
             :other1 :edge :m0, :m1 ; :r :z0, :z1 .
             :m0 :q :z0, :z1 . :m1 :q :z0, :z1 .",
        );
        let source = "PREFIX : <urn:test:>
            RULE { ?s :seen ?z } WHERE {
                ?s :gate true FILTER(isIRI(?s))
                ?s :p ?m . ?m :q ?z . ?s :r ?z
            }
            RULE { ?s :p ?m } WHERE { ?s :edge ?m }";
        let limits = Limits {
            max_rows: 5,
            ..Limits::default()
        };
        let actual = compare(&base, source, &limits);
        assert_eq!(
            actual.into_iter().collect::<HashSet<_>>(),
            triples(&graph(
                ":keep :p :m ; :seen :z . :other0 :p :m0, :m1 . :other1 :p :m0, :m1 ."
            ))
        );
    }

    #[test]
    fn cyclic_delta_block_avoids_pairwise_fanout_in_either_order() {
        let base = graph(
            ":a0 :edge :hub ; :r :z0 . :a1 :edge :hub ; :r :z1 . :a2 :edge :hub ; :r :z2 .
             :hub :q :z0, :z1, :z2 . :b :edge :h2 ; :r :y . :h2 :q :y .",
        );
        let expected = triples(&graph(
            ":a0 :p :hub ; :out :z0 . :a1 :p :hub ; :out :z1 . :a2 :p :hub ; :out :z2 .
             :b :p :h2 ; :out :y .",
        ));
        let limits = Limits {
            max_rows: 4,
            ..Limits::default()
        };
        for tail in ["?m :q ?z . ?x :r ?z", "?x :r ?z . ?m :q ?z"] {
            let source = format!(
                "PREFIX : <urn:test:>
                 RULE {{ ?x :out ?z }} WHERE {{ ?x :p ?m . {tail} }}
                 RULE {{ ?x :p ?m }} WHERE {{ ?x :edge ?m }}"
            );
            let actual = compare(&base, &source, &limits);
            assert_eq!(actual.into_iter().collect::<HashSet<_>>(), expected);
        }
    }

    #[test]
    fn deterministic_cast_filters_only_visit_new_matches() {
        let base = graph(r#":s :reach :a . :a :step :b ; :cost "1" . :b :step :c ; :cost "2" ."#);
        let source = "PREFIX : <urn:test:> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
            RULE { ?s :reach ?to } WHERE {
                ?s :reach ?from . ?from :step ?to ; :cost ?c
                FILTER(xsd:integer(?c) > 0)
            }";
        let naive =
            infer_using(&base, source, BASE, &Limits::default(), Evaluation::Naive).unwrap();
        let limits = Limits {
            max_construct_triples: 1,
            ..Limits::default()
        };
        FILTER_ROWS.with(|c| c.set(0));
        EVALUATED_ROWS.with(|c| c.set(0));
        let delta = infer_with_limits(&base, source, BASE, &limits).unwrap();
        assert_eq!(delta, naive);
        assert_eq!(
            delta.into_iter().collect::<HashSet<_>>(),
            triples(&graph(":s :reach :b, :c ."))
        );
        assert_eq!(FILTER_ROWS.with(std::cell::Cell::get), 2);
        assert_eq!(EVALUATED_ROWS.with(std::cell::Cell::get), 2);
    }

    #[test]
    fn delta_keys_reduce_inputs_to_the_filter_before_a_recursive_occurrence() {
        use std::fmt::Write;
        let mut text = String::new();
        for i in 0..16 {
            write!(text, ":n{i} :p :n{} . ", i + 1).unwrap();
        }
        let base = graph(&text);
        let source = "PREFIX : <urn:test:>
            RULE { ?s :p ?o } WHERE {
                ?s :p ?m FILTER(STRLEN(STR(?m)) > 0)
                ?m :p ?o
            }";
        let run = |mode| {
            FILTER_ROWS.with(|c| c.set(0));
            let result = infer_using(&base, source, BASE, &Limits::default(), mode).unwrap();
            (result, FILTER_ROWS.with(std::cell::Cell::get))
        };
        let (delta, delta_rows) = run(Evaluation::Delta);
        let (naive, naive_rows) = run(Evaluation::Naive);
        assert_eq!(delta, naive);
        assert_eq!(delta.len(), 120);
        assert!(
            delta_rows < naive_rows,
            "{delta_rows} vs {naive_rows} FILTER inputs"
        );
    }

    #[test]
    fn disjoint_rules_only_index_publications_for_their_delta_predicates() {
        use std::fmt::Write;
        let count = 24;
        let mut text = String::from(":a :step :b .");
        let mut source = String::from("PREFIX : <urn:test:>");
        let mut expected = String::new();
        for i in 0..count {
            write!(text, " :s :r{i} :a .").unwrap();
            write!(
                source,
                " RULE {{ ?s :r{i} ?to }} WHERE {{ ?s :r{i} ?from . ?from :step ?to }}"
            )
            .unwrap();
            write!(expected, " :s :r{i} :b .").unwrap();
        }
        DELTA_INDEXED.with(|c| c.set(0));
        let actual = compare(&graph(&text), &source, &Limits::default());
        assert_eq!(
            actual.into_iter().collect::<HashSet<_>>(),
            triples(&graph(&expected))
        );
        assert_eq!(DELTA_INDEXED.with(std::cell::Cell::get), count);
    }

    #[test]
    fn a_variable_predicate_reads_the_whole_publication_window() {
        let base = graph(":a :gate true . :b :gate true .");
        let source = "PREFIX : <urn:test:>
            RULE { ?s :out ?p } WHERE { ?s :gate true FILTER(isIRI(?s)) ?s ?p :value }
            RULE { :a :one :value } WHERE {}
            RULE { :b :two :value } WHERE {}";
        let actual = compare(&base, source, &Limits::default());
        assert_eq!(
            actual.into_iter().collect::<HashSet<_>>(),
            triples(&graph(
                ":a :out :one; :one :value . :b :out :two; :two :value ."
            ))
        );
    }

    #[test]
    fn volatile_filters_keep_the_full_pass_evaluation() {
        let base = graph(":a :p :b .");
        for filter in [
            "FILTER(IF(true, isBlank(BNODE()), false))",
            "FILTER(<http://www.w3.org/2001/XMLSchema#boolean>(isBlank(BNODE())))",
            "FILTER(IF(true, true, :opaque(?s)))",
            "FILTER(IF(true, true, <http://www.w3.org/2001/XMLSchema#integer>(?s, ?o)))",
            "NOT { FILTER(!isBlank(BNODE())) }",
        ] {
            let source =
                format!("PREFIX : <urn:test:> RULE {{ ?s :q ?o }} WHERE {{ ?s :p ?o {filter} }}");
            let mut work = Vec::new();
            for mode in [Evaluation::Delta, Evaluation::Naive] {
                EVALUATED_ROWS.with(|c| c.set(0));
                let actual = infer_using(&base, &source, BASE, &Limits::default(), mode).unwrap();
                assert_eq!(
                    actual.into_iter().collect::<HashSet<_>>(),
                    triples(&graph(":a :q :b ."))
                );
                work.push(EVALUATED_ROWS.with(std::cell::Cell::get));
            }
            assert_eq!(work, [2, 2]);
        }
    }

    #[test]
    fn delta_passes_share_operation_budgets_and_the_base_stays_immutable() {
        let base = graph(":s :reach :a . :a :step :b . :b :step :c . :c :step :d .");
        let source = "PREFIX : <urn:test:>
            RULE { ?s :reach ?to } WHERE { ?s :reach ?from. ?from :step ?to }";
        let original = triples(&base);
        assert_eq!(compare(&base, source, &Limits::default()).len(), 3);
        // The cap allows all productive passes. The joined scan in the
        // settling pass must still use the same counter.
        for (limits, message) in [
            (
                Limits {
                    max_queries: 7,
                    ..Limits::default()
                },
                "Query count",
            ),
            (
                Limits {
                    max_inferred_triples: 1,
                    ..Limits::default()
                },
                "Inferred triple",
            ),
        ] {
            let error = infer_with_limits(&base, source, BASE, &limits).unwrap_err();
            assert_eq!(error.kind, RuleErrorKind::Limit);
            assert!(error.message.contains(message), "{error}");
            assert_eq!(triples(&base), original);
        }
        // The last permitted query reads both new triples. No later FILTER
        // or CONSTRUCT can mask a missing row budget on the delta scan.
        let source = "PREFIX : <urn:test:>
            RULE { ?s :out ?o } WHERE { ?s :p ?o }
            RULE { :a :p :one } WHERE {}
            RULE { :b :p :two } WHERE {}";
        assert_eq!(compare(&base, source, &Limits::default()).len(), 4);
        EVALUATED_ROWS.with(|c| c.set(0));
        let error = infer_with_limits(
            &base,
            source,
            BASE,
            &Limits {
                max_rows: 1,
                max_queries: 6,
                ..Limits::default()
            },
        )
        .unwrap_err();
        assert_eq!(error.kind, RuleErrorKind::Limit);
        assert!(error.message.contains("max-rows"), "{error}");
        assert_eq!(EVALUATED_ROWS.with(std::cell::Cell::get), 2);
        assert_eq!(triples(&base), original);

        let closed = "PREFIX : <urn:test:>
            RULE { ?s :reach ?o } WHERE { ?s :reach ?from. ?from :step ?o NOT { ?s :reach ?o } }";
        for mode in [Evaluation::Delta, Evaluation::Naive] {
            let before = WORKING_COPIES.with(std::cell::Cell::get);
            let error = infer_using(&base, closed, BASE, &Limits::default(), mode).unwrap_err();
            assert_eq!(error.kind, RuleErrorKind::Stratification);
            assert_eq!(before, WORKING_COPIES.with(std::cell::Cell::get));
        }
    }

    #[test]
    fn one_working_copy_for_many_rules_and_iterations() {
        let base = Graph::load_str(
            "<urn:a> <urn:p> <urn:b>. <urn:b> <urn:p> <urn:c>. <urn:c> <urn:p> <urn:d>.",
            "turtle",
        )
        .unwrap();
        let source = "RULE {?a <urn:q> ?b} WHERE {?a <urn:p> ?b} RULE {?a <urn:q> ?c} WHERE {?a <urn:q> ?b. ?b <urn:p> ?c} RULE {?a <urn:r> ?b} WHERE {?a <urn:q> ?b}";
        for repeats in [1, 4, 12] {
            let source = source.repeat(repeats);
            for mode in [Evaluation::Delta, Evaluation::Naive] {
                let before = WORKING_COPIES.with(std::cell::Cell::get);
                let out = infer_using(&base, &source, BASE, &Limits::default(), mode).unwrap();
                assert_eq!(out.len(), 12);
                assert_eq!(WORKING_COPIES.with(std::cell::Cell::get) - before, 1);
            }
            assert_eq!(base.len(), 3);
        }
    }
    #[test]
    fn query_error_categories_use_typed_causes() {
        use sparq_engine::{BudgetExceeded, QueryFailure};
        assert_eq!(
            Runtime::failure(QueryFailure::Budget(BudgetExceeded::Rows)).kind,
            RuleErrorKind::Limit
        );
        assert_eq!(
            Runtime::failure(QueryFailure::Evaluation(
                "query budget exceeded (max-rows)".into()
            ))
            .kind,
            RuleErrorKind::Evaluation
        );
    }
}
