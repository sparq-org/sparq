//! Private preimages for expressions consuming RDF lexical bytes.
//! The generated circuit independently opens the same cells in every row.
use crate::{
    capacity::{OpeningLimits, OpeningProfile},
    credential::SuiteEncoder,
    interp::{Cell, EncodeTerm, Word},
    plan::{Expr, Operator, Parameter, Plan, Slot, TermOp, Var},
    plan_closed::ClosedOperator,
    Error,
};
use num_bigint::BigInt;
use oxrdf::{
    vocab::{rdf, xsd},
    Literal, Quad, Term,
};
use std::{collections::BTreeMap, fmt::Write};

pub(crate) fn dimensions(value: &Term) -> [usize; 3] {
    match value {
        Term::Literal(l) => [
            l.value().len(),
            l.datatype().as_str().len(),
            l.language().unwrap_or_default().len(),
        ],
        Term::NamedNode(n) => [n.as_str().len(), 0, 0],
        _ => [0; 3],
    }
}

// A standalone term expression encodes its constant class. The class
// shared by language literals and other typed literals must have space
// for rdf:langString even when the scan profile only uses XSD terms.
fn constant_column(plan: &Plan, id: u32, mut base: OpeningLimits) -> OpeningLimits {
    use crate::plan::ConstantClass;
    if let Parameter::Term(term) = &plan.parameters[id as usize] {
        if ConstantClass::of(term) == ConstantClass::OtherLiteral {
            base.datatype = base
                .datatype
                .max(oxrdf::vocab::rdf::LANG_STRING.as_str().len() as u32);
            base.language = base.language.max(16);
        }
    }
    base
}

// Only follow inputs which can supply output bindings. In particular,
// a correlated body, an exclusion or a scan constraint cannot widen a
// variable of the same name in the result.
pub(crate) fn binding_inputs(op: &Operator) -> Vec<u32> {
    use ClosedOperator as C;
    match *op {
        Operator::Closed(
            C::Filter { input, .. }
            | C::BindBoolean { input, .. }
            | C::Substitute { input, .. }
            | C::Extend { input, .. }
            | C::Graph { input, .. }
            | C::Minus { left: input, .. },
        ) => vec![input],
        Operator::Closed(C::LeftJoin { left, right, .. }) => vec![left, right],
        Operator::Concat { groups, .. } => vec![groups],
        Operator::Closed(
            C::PathMatch { .. }
            | C::PathReach { .. }
            | C::Scan { .. }
            | C::GraphScan { .. }
            | C::Unit { .. }
            | C::PathNegated { .. },
        ) => vec![],
        _ => op.inputs(),
    }
}

// Trace the columns consumed by real opening arrays back to the public
// terms which can reach them. A pattern constant never supplies a binding.
// ORDER BY and GROUP_CONCAT bind their actual opening widths in the
// layout. Their public values can vary within that shape.
pub(crate) fn pin_dimensions(plan: &mut Plan) {
    use crate::plan_closed::ClosedOperator as C;
    use std::collections::BTreeSet;

    let mut live = vec![BTreeSet::new(); plan.nodes.len()];
    let mut candidates = BTreeMap::new();
    for (i, node) in plan.nodes.iter().enumerate().rev() {
        let schema = |id: u32| &plan.nodes[id as usize].output.variables;
        let mut read = |id: u32, columns: Vec<usize>| {
            live[id as usize].extend(columns.into_iter().map(|c| schema(id)[c]));
        };
        match &node.operator {
            Operator::Filter(input, e) => {
                read(*input, crate::codegen::read_columns(e, schema(*input)));
            }
            Operator::Closed(op) => {
                for site in crate::reads_closed::sites(plan, i, None) {
                    read(site.input, [site.columns, site.flags].concat());
                }
                if let C::Compute { input, .. } | C::Group { input, .. } = op {
                    read(*input, columns(op, schema(*input)).into_values().collect());
                }
            }
            _ => (),
        }

        let mut required = std::mem::take(&mut live[i]);
        if required.is_empty() {
            continue;
        }
        let mut source = |id: u32, slot: &Slot, standalone: bool| match *slot {
            Slot::Variable(v) => {
                live[id as usize].insert(v);
            }
            Slot::Parameter(p) => {
                candidates.insert(p, standalone);
            }
        };
        match &node.operator {
            Operator::Values(rows) => {
                for row in rows {
                    for (v, id) in node.output.variables.iter().zip(row) {
                        if let Some(p) = id.filter(|_| required.contains(v)) {
                            candidates.insert(p, false);
                        }
                    }
                }
            }
            Operator::Closed(C::PathMatch { input, ends }) => {
                for (c, end) in ends.iter().enumerate() {
                    if matches!(end, Slot::Variable(v) if required.contains(v)) {
                        live[*input as usize].insert(schema(*input)[c]);
                    }
                }
            }
            Operator::Closed(C::PathReach {
                edges,
                seed,
                origins,
                quantifier,
                ..
            }) => {
                live[*edges as usize].extend(required.iter().copied());
                if *quantifier != crate::plan_closed::PathQuantifier::OneOrMore {
                    if let Some(p) = seed {
                        candidates.insert(*p, false);
                    } else if let Some((id, c)) = origins {
                        live[*id as usize].insert(schema(*id)[*c as usize]);
                    }
                }
            }
            Operator::Closed(C::Compute { input, bindings }) => {
                for (v, e) in bindings {
                    if required.remove(v) {
                        visit_result_slots(e, &mut |slot| {
                            source(*input, slot, matches!(e, Expr::Term(_)));
                        });
                    }
                }
            }
            Operator::Closed(C::Group {
                input, aggregates, ..
            }) => {
                // SAMPLE can forward a whole RDF term without opening it at
                // the group itself. A later consumer may need all its bytes.
                for aggregate in aggregates {
                    if required.remove(&aggregate.variable) {
                        if let Some(v) = aggregate.operand {
                            source(*input, &Slot::Variable(v), false);
                        }
                    }
                }
            }
            Operator::Closed(C::BindBoolean { variable, .. }) => {
                required.remove(variable);
            }
            Operator::Closed(C::Extend {
                input,
                variable,
                value,
                context,
            }) if required.remove(variable) => {
                source(*input, value, false);
                if let Some(outer) = context {
                    source(*outer, value, false);
                }
            }
            _ => (),
        }
        let inputs = binding_inputs(&node.operator);
        // Don't lose a public width if an operator introduces an alias
        // without a known source. Conservatively follow its binding inputs.
        let unmapped = required
            .iter()
            .any(|v| !inputs.iter().any(|&id| schema(id).contains(v)));
        for input in inputs {
            live[input as usize].extend(
                schema(input)
                    .iter()
                    .filter(|v| unmapped || required.contains(v)),
            );
        }
    }
    for (id, standalone) in candidates {
        let Parameter::Term(term) = &plan.parameters[id as usize] else {
            continue;
        };
        let mut base = OpeningProfile::Solid.limits();
        if standalone {
            base = constant_column(plan, id, base);
        }
        let [l, d, g] = dimensions(term);
        if (l > base.object as usize || d > base.datatype as usize || g > base.language as usize)
            && !plan.folded_terms.contains(&id)
        {
            plan.folded_terms.push(id);
        }
    }
    for id in plan.marked_terms() {
        if !plan.folded_terms.contains(&id) {
            plan.folded_terms.push(id);
        }
    }
}

// A public ceiling on any one computed lexical, datatype or language.
// Apply it to an actual producer chain, never to the number of siblings.
pub(crate) const MAX_DERIVED_BYTES: u32 = 8192;

fn wider(mut a: OpeningLimits, b: OpeningLimits) -> OpeningLimits {
    a.object = a.object.max(b.object);
    a.datatype = a.datatype.max(b.datatype);
    a.language = a.language.max(b.language);
    a
}

pub(crate) type Widths = BTreeMap<Var, OpeningLimits>;

fn parameter(plan: &Plan, id: u32) -> OpeningLimits {
    let mut size = plan.opening_profile().limits();
    if let Parameter::Term(value) = &plan.parameters[id as usize] {
        // A selected IF or COALESCE branch can feed a private order key.
        // Its dimensions matter even when the layout alone pins the width.
        let [l, d, g] = dimensions(value).map(|x| u32::try_from(x).unwrap_or(u32::MAX));
        size.object = size.object.max(l);
        size.datatype = size.datatype.max(d);
        size.language = size.language.max(g);
    }
    size
}

fn slot_width(slot: &Slot, plan: &Plan, source: &Widths) -> OpeningLimits {
    match slot {
        Slot::Variable(v) => source
            .get(v)
            .copied()
            .unwrap_or(plan.opening_profile().limits()),
        Slot::Parameter(id) => parameter(plan, *id),
    }
}

// Only branches which can supply the returned term contribute to its
// width. A test or lookup key cannot enlarge the selected binding.
fn visit_result_slots(e: &Expr, visit: &mut impl FnMut(&Slot)) {
    match e {
        Expr::Term(slot) => visit(slot),
        Expr::Call(op @ (TermOp::If | TermOp::Coalesce), args) => {
            for arg in &args[usize::from(*op == TermOp::If)..] {
                visit_result_slots(arg, visit);
            }
        }
        _ => (),
    }
}

// An exact result needs at most 39 mantissa digits, a sign and ".0",
// or "-0." followed by the fractional places. Arithmetic IEEE spellings
// also fit the former bound. Source::computed rejects oversized widths.
pub(crate) fn numeric_width(scale: u32) -> u32 {
    scale.saturating_add(3).max(42)
}

pub(crate) fn derived(
    e: &Expr,
    plan: &Plan,
    source: &Widths,
    base: OpeningLimits,
) -> Result<OpeningLimits, Error> {
    let overflow = || Error::Capacity("derived term width".into());
    let Some((op, variable)) = e.lexical() else {
        let mut width = base;
        visit_result_slots(e, &mut |slot| {
            width = wider(width, slot_width(slot, plan, source));
        });
        return Ok(match e {
            Expr::Term(Slot::Parameter(id)) => constant_column(plan, *id, width),
            _ => width,
        });
    };
    if matches!(op, TermOp::NumericPredicate | TermOp::LiteralComparison) {
        return Ok(base);
    }
    let input = source.get(&variable).copied().unwrap_or(base);
    let right = match e.extra_arguments().first() {
        Some(Expr::Term(slot)) if op.text_pair() || op.binary_number() => {
            slot_width(slot, plan, source)
        }
        _ => base,
    };
    let mut bound = wider(input, right);
    let l = input.object;
    let output = match op {
        TermOp::EncodeForUri | TermOp::UCase | TermOp::LCase => {
            l.checked_mul(3).ok_or_else(overflow)?
        }
        TermOp::Concat => l.checked_add(right.object).ok_or_else(overflow)?,
        TermOp::Replace => {
            let rep = crate::pattern::replacement(e.extra_arguments(), plan);
            let bytes = u32::try_from(rep.len()).map_err(|_| overflow())?;
            l.checked_add(1)
                .and_then(|count| count.checked_mul(bytes))
                .and_then(|extra| extra.checked_add(l))
                .ok_or_else(overflow)?
        }
        TermOp::Datatype => input.datatype,
        TermOp::Lang => input.language,
        TermOp::Sha384 => 96,
        TermOp::Sha512 => 128,
        // The least double has 309 digits, a sign and ".0".
        TermOp::CastDecimal => l.checked_add(3).ok_or_else(overflow)?.max(312),
        // A canonical double has at most 24 bytes, a plain one 25. A dateTime
        // can gain a digit of its year, and a decimal its leading zero.
        TermOp::CastFloat | TermOp::CastDouble | TermOp::CastString => {
            l.checked_add(1).ok_or_else(overflow)?.max(25)
        }
        // Each input's lexical width bounds its scale, including leading
        // fractional zeroes. The substrate caps division at scale 18.
        _ if op.binary_number() => {
            let scale = match op {
                TermOp::Mul => l.checked_add(right.object).ok_or_else(overflow)?,
                TermOp::Div | TermOp::ReverseDiv => 18,
                _ => l.max(right.object),
            };
            numeric_width(scale)
        }
        _ if op.number() => l.checked_add(42).ok_or_else(overflow)?,
        TermOp::MakeIri => {
            let base = base_iri(e.extra_arguments(), plan);
            let bytes = u32::try_from(base.len()).map_err(|_| overflow())?;
            l.checked_add(bytes)
                .and_then(|n| n.checked_add(1))
                .ok_or_else(overflow)?
        }
        TermOp::StrDt => {
            bound.datatype = bound.datatype.max(right.object);
            l
        }
        TermOp::StrLang => {
            bound.language = bound.language.max(right.object);
            bound.datatype = bound.datatype.max(53);
            l
        }
        TermOp::Timezone => {
            bound.datatype = bound.datatype.max(48);
            l
        }
        _ => l,
    };
    bound.object = bound.object.max(output);
    Ok(bound)
}

pub(crate) fn check_widths(plan: &Plan) -> Result<(), Error> {
    plan.read_capacities().map(|_| ())
}

impl crate::plan_reads::ReadShape {
    pub(crate) fn limits(&self, columns: &[usize]) -> OpeningLimits {
        columns
            .iter()
            .map(|&c| self.columns[c])
            .reduce(wider)
            .expect("nonempty read")
    }
}

pub(crate) fn vocabulary(
    credentials: impl Iterator<Item = Result<Vec<Quad>, Error>>,
) -> Result<Vec<Term>, Error> {
    let mut terms = vec![];
    for quads in credentials {
        for q in quads? {
            terms.extend([q.subject.into(), q.predicate.into(), q.object]);
        }
    }
    Ok(terms)
}

/// Share one opening per input column across computations and aggregates.
pub(crate) fn columns(op: &ClosedOperator, schema: &[Var]) -> BTreeMap<Var, usize> {
    let mut columns = BTreeMap::new();
    let mut add = |v| {
        columns.insert(
            v,
            schema.iter().position(|x| *x == v).expect("lexical column"),
        );
    };
    match op {
        ClosedOperator::Compute { bindings, .. } => {
            for (_, e) in bindings {
                if e.lexical().is_some() {
                    e.visit_variables(&mut add);
                }
            }
        }
        ClosedOperator::Group { aggregates, .. } => {
            for a in aggregates.iter().filter(|a| a.lexical) {
                add(a.operand.expect("numeric operand"));
            }
        }
        _ => (),
    }
    columns
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Terms {
    source: BTreeMap<Word, Term>,
    pub(crate) derived: BTreeMap<Word, Term>,
}

impl std::fmt::Debug for Terms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terms").finish_non_exhaustive()
    }
}

impl Terms {
    pub(crate) fn new(
        plan: &Plan,
        terms: &[Term],
        encoder: &impl EncodeTerm,
    ) -> Result<Self, Error> {
        let mut out = Self::default();
        if plan.needs_vocabulary() {
            let parameters = plan.parameters().iter().filter_map(|p| match p {
                Parameter::Term(t) => Some(t),
                _ => None,
            });
            // The scans of the issuer registry supply these two themselves.
            let registry = [
                crate::credential::VERIFIED_ISSUER,
                crate::credential::VERIFIED_ISSUERS,
            ]
            .map(|iri| oxrdf::NamedNode::new_unchecked(iri).into());
            for term in terms.iter().chain(parameters).chain(&registry) {
                if matches!(term, Term::NamedNode(_) | Term::Literal(_)) {
                    out.source.insert(encoder.encode(term)?.enc, term.clone());
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn get(&self, c: Cell) -> Option<&Term> {
        self.source.get(&c.enc).or_else(|| self.derived.get(&c.enc))
    }

    fn source(&self, c: Cell) -> crate::value::Source<'_> {
        crate::value::Source {
            term: self.get(c),
            blank: (c.kind == 2).then_some(c),
        }
    }

    pub(crate) fn required_source(&self, c: Cell) -> Result<crate::value::Source<'_>, Error> {
        let source = self.source(c);
        if c.bound && source.blank.is_none() && source.term.is_none() {
            return Err(Error::Invalid("missing RDF vocabulary".into()));
        }
        Ok(source)
    }

    /// The term of a cell for ordering. A blank node stands for any other,
    /// because no order compares labels.
    pub(crate) fn term(&self, cell: Cell) -> Result<Option<std::borrow::Cow<'_, Term>>, Error> {
        use std::borrow::Cow;
        let source = self.source(cell);
        Ok(if !cell.bound {
            None
        } else if source.blank.is_some() {
            Some(Cow::Owned(oxrdf::BlankNode::new_unchecked("b").into()))
        } else if let Some(term) = source.term {
            Some(Cow::Borrowed(term))
        } else {
            Some(Cow::Owned(recovered(cell)?))
        })
    }

    pub(crate) fn computed(&self) -> impl Iterator<Item = &Term> {
        self.derived.values()
    }

    fn recover(&mut self, cell: Cell) -> Result<(), Error> {
        if self.required_source(cell).is_err() {
            self.derived.insert(cell.enc, recovered(cell)?);
        }
        Ok(())
    }

    pub(crate) fn evaluate(
        &mut self,
        op: TermOp,
        cell: Cell,
        extra: &[Expr],
        plan: &Plan,
        column: impl Fn(Var) -> Cell,
    ) -> Result<Cell, Error> {
        if op == TermOp::LiteralComparison {
            let (cmp, literal) = comparison(extra, plan);
            self.recover(cell)?;
            let value = crate::value::compare(cmp, self.source(cell), literal.into())?;
            return self.store(value.map(|v| Literal::from(v).into()));
        }
        if op == TermOp::NumericPredicate {
            let mut operands = Vec::new();
            extra[0].visit_variables(&mut |v| operands.push(column(v)));
            for c in operands {
                self.recover(c)?;
            }
            let value = crate::numeric::predicate(&extra[0], &|slot| match slot {
                Slot::Variable(v) => self.source(column(*v)),
                Slot::Parameter(p) => match &plan.parameters[*p as usize] {
                    Parameter::Term(term) => term.into(),
                    _ => unreachable!("numeric constant"),
                },
            })?;
            return self.store(value.map(|v| Literal::from(v).into()));
        }
        if !cell.bound || cell.kind == 2 {
            return Ok(Cell::default());
        }
        self.recover(cell)?;
        for arg in extra {
            if let Expr::Term(Slot::Variable(v)) = arg {
                self.recover(column(*v))?;
            }
        }
        let mut args = vec![self.get(cell).expect("recovered RDF operand")];
        for arg in extra {
            let value = match arg {
                Expr::Term(Slot::Variable(v)) => self.get(column(*v)),
                parameter => Some(constant(parameter, plan)),
            };
            let Some(value) = value else {
                return Ok(Cell::default());
            };
            args.push(value);
        }
        let result = call(op, &args)?;
        self.store(result)
    }

    /// SUM, AVG, MIN or MAX of the cells of one group. An extremum is the
    /// selected cell itself, including the scope of a blank node.
    pub(crate) fn aggregate(
        &mut self,
        kind: crate::interp_closed_group::AggregateKind,
        cells: &[Cell],
    ) -> Result<Cell, Error> {
        use crate::interp_closed_group::{extremum, total, AggregateKind as K};
        for &cell in cells {
            if cell.kind != 2 {
                self.recover(cell)?;
            }
        }
        let terms = cells
            .iter()
            .map(|&c| self.term(c))
            .collect::<Result<Vec<_>, _>>()?;
        let members: Vec<_> = terms.iter().map(Option::as_deref).collect();
        if matches!(kind, K::Sum | K::Avg) {
            let value = total(kind == K::Avg, &members)?;
            return self.store(value);
        }
        let best = extremum(kind == K::Max, &members)?;
        Ok(best.map(|i| cells[i]).unwrap_or_default())
    }

    fn store(&mut self, result: Option<Term>) -> Result<Cell, Error> {
        let Some(term) = result else {
            return Ok(Cell::default());
        };
        let result = SuiteEncoder.encode(&term)?;
        self.derived.insert(result.enc, term);
        Ok(result)
    }
}

fn recovered(cell: Cell) -> Result<Term, Error> {
    crate::witness_closed::computed(cell)
        .map_err(|_| Error::Invalid("missing RDF vocabulary".into()))
}

pub(crate) fn base_iri<'a>(args: &[Expr], plan: &'a Plan) -> &'a str {
    let Term::Literal(base) = constant(&args[0], plan) else {
        unreachable!("IRI base parameter")
    };
    base.value()
}

/// The value of an operation on bound RDF terms, or `None` for an error.
pub(crate) fn call(op: TermOp, args: &[&Term]) -> Result<Option<Term>, Error> {
    let (input, extra) = args.split_first().expect("operand");
    Ok(if op.number() {
        crate::numeric::evaluate(op, input, extra.first().copied())?
    } else if op.text_pair() {
        pair(op, input, extra[0])?
    } else if op == TermOp::SubStr {
        substring(input, slice(extra))
    } else if op == TermOp::MakeIri {
        let base = text_literal(extra[0]).expect("IRI base");
        resolve_iri(input, base.value())
    } else if op.pattern() {
        crate::pattern::evaluate(op, input, extra)?
    } else {
        apply(op, input)?
    })
}

fn resolve_iri(input: &Term, base: &str) -> Option<Term> {
    let text = match input {
        Term::NamedNode(_) => return Some(input.clone()),
        Term::Literal(l) if l.datatype() == xsd::STRING => l.value(),
        _ => return None,
    };
    // Without a base, only an absolute IRI has a value.
    let iri = match oxiri::Iri::parse(base.to_owned()) {
        Ok(base) => sparq_core::resolve_iri_reference(&base, text)?,
        Err(_) => oxiri::Iri::parse(text.to_owned()).ok()?,
    };
    Some(oxrdf::NamedNode::new_unchecked(iri.into_inner()).into())
}

fn apply(op: TermOp, term: &Term) -> Result<Option<Term>, Error> {
    if let Term::Literal(l) = term {
        // An accessor needs a value on the timeline.
        if op.calendar() {
            let (text, dt) = calendar_source(op, l);
            if dt == xsd::DATE_TIME {
                crate::temporal::place(text, dt.as_str())?;
            }
        }
    }
    Ok(apply_total(op, term))
}

fn calendar_source(op: TermOp, l: &Literal) -> (&str, oxrdf::NamedNodeRef<'_>) {
    if op == TermOp::DateTime && l.datatype() == xsd::STRING {
        let text = l.value().trim_matches(crate::numeric::SPACE);
        (text, xsd::DATE_TIME)
    } else {
        (l.value(), l.datatype())
    }
}

fn apply_total(op: TermOp, term: &Term) -> Option<Term> {
    let string = |s: &str| Some(Term::Literal(Literal::new_simple_literal(s)));
    let Term::Literal(literal) = term else {
        if let (TermOp::Str, Term::NamedNode(iri)) = (op, term) {
            return string(iri.as_str());
        }
        return None;
    };
    let text = literal.value();
    if op.calendar() {
        return calendar(op, literal);
    }
    if op.digest() {
        use sha2::{Digest, Sha256, Sha384, Sha512};
        if literal.datatype() != xsd::STRING {
            return None;
        }
        let hex = match op {
            TermOp::Sha256 => format!("{:x}", Sha256::digest(text)),
            TermOp::Sha384 => format!("{:x}", Sha384::digest(text)),
            TermOp::Sha512 => format!("{:x}", Sha512::digest(text)),
            _ => unreachable!("digest function"),
        };
        return string(&hex);
    }
    match op {
        TermOp::Str => string(text),
        TermOp::Lang => string(literal.language().unwrap_or_default()),
        TermOp::Datatype => Some(literal.datatype().into_owned().into()),
        _ if literal.datatype() != xsd::STRING && literal.language().is_none() => None,
        TermOp::UCase => Some(tagged(&text.to_uppercase(), literal.language())),
        TermOp::LCase => Some(tagged(&text.to_lowercase(), literal.language())),
        TermOp::StrLen => Some(Literal::from(text.chars().count() as i64).into()),
        TermOp::EncodeForUri => {
            let mut escaped = String::new();
            for byte in text.bytes() {
                if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                    escaped.push(byte as char);
                } else {
                    write!(escaped, "%{byte:02X}").unwrap();
                }
            }
            string(&escaped)
        }
        _ => unreachable!("lexical operation"),
    }
}

pub(crate) fn comparison<'a>(extra: &[Expr], plan: &'a Plan) -> (crate::plan::Compare, &'a Term) {
    let Expr::Compare(op, _, arg) = &extra[0] else {
        unreachable!()
    };
    (*op, constant(arg, plan))
}

pub(crate) fn constant<'a>(expr: &Expr, plan: &'a Plan) -> &'a Term {
    let Expr::Term(Slot::Parameter(id)) = expr else {
        unreachable!("literal argument")
    };
    let Parameter::Term(value) = &plan.parameters()[*id as usize] else {
        unreachable!("term")
    };
    value
}

pub(crate) fn constants<'a>(args: &[Expr], plan: &'a Plan) -> Vec<&'a Term> {
    args.iter().map(|arg| constant(arg, plan)).collect()
}

/// Lower constant XPath positions once. Clamp the end after adding the
/// signed length so that a start before position one cannot extend a slice.
pub(crate) fn slice(args: &[&Term]) -> Option<(u32, u32)> {
    let integer = |arg: &Term| {
        let Term::Literal(l) = arg else {
            return None;
        };
        integer_argument(l)
    };
    let start = integer(args[0])?;
    let end = match args.get(1) {
        Some(len) => start.saturating_add(integer(len)?.max(0)),
        None => i128::MAX,
    };
    let clip = |n: i128| n.clamp(1, u32::MAX as i128) as u32;
    Some((clip(start), clip(end)))
}

pub(crate) fn integer_argument(l: &Literal) -> Option<i128> {
    let dt = l.datatype().as_str();
    if !sparq_core::is_integer_datatype(dt) || !sparq_core::numeric_literal_valid(l.value(), dt) {
        return None;
    }
    l.value().parse().ok()
}

pub(crate) fn text_literal(term: &Term) -> Option<&Literal> {
    match term {
        Term::Literal(l) if l.datatype() == xsd::STRING || l.language().is_some() => Some(l),
        _ => None,
    }
}

pub(crate) fn tagged(s: &str, language: Option<&str>) -> Term {
    if let Some(language) = language {
        Literal::new_language_tagged_literal_unchecked(s, language).into()
    } else {
        Literal::new_simple_literal(s).into()
    }
}

fn substring(input: &Term, range: Option<(u32, u32)>) -> Option<Term> {
    let a = text_literal(input)?;
    let (first, end) = range?;
    let result: String = a
        .value()
        .chars()
        .skip((first - 1) as usize)
        .take((end - first) as usize)
        .collect();
    Some(tagged(&result, a.language()))
}

fn pair(op: TermOp, left: &Term, right: &Term) -> Result<Option<Term>, Error> {
    if let (TermOp::StrDt, Some(text), Term::NamedNode(dt)) = (op, text_literal(left), right) {
        // The circuit reads the new literal for its comparison key.
        crate::numeric::check_digits(text.value(), dt.as_str())?;
    }
    Ok(joined(op, left, right))
}

fn joined(op: TermOp, left: &Term, right: &Term) -> Option<Term> {
    let a = text_literal(left)?;
    if op == TermOp::StrDt {
        let Term::NamedNode(dt) = right else {
            return None;
        };
        // Both datatypes need the language that this function cannot give.
        let tagged = [rdf::LANG_STRING, rdf::DIR_LANG_STRING].contains(&dt.as_ref());
        return (a.language().is_none() && !tagged)
            .then(|| Literal::new_typed_literal(a.value(), dt.clone()).into());
    }
    let b = text_literal(right)?;
    let (text, needle) = (a.value(), b.value());
    let (lang, other) = (a.language(), b.language());
    let boolean = |b: bool| Some(Term::Literal(Literal::from(b)));
    match op {
        TermOp::Concat => Some(tagged(
            &format!("{text}{needle}"),
            lang.filter(|_| lang == other),
        )),
        TermOp::StrLang | TermOp::LangMatches if lang.is_some() || other.is_some() => None,
        TermOp::StrLang => Literal::new_language_tagged_literal(text, needle)
            .ok()
            .map(Term::Literal),
        TermOp::LangMatches => {
            let tag = text.to_ascii_lowercase();
            let range = needle.to_ascii_lowercase();
            boolean(if range == "*" {
                !tag.is_empty()
            } else {
                tag == range || tag.starts_with(&format!("{range}-"))
            })
        }
        _ if other.is_some() && other != lang => None,
        TermOp::StrStarts => boolean(text.starts_with(needle)),
        TermOp::StrEnds => boolean(text.ends_with(needle)),
        TermOp::Contains => boolean(text.contains(needle)),
        TermOp::StrBefore | TermOp::StrAfter => Some(match text.split_once(needle) {
            Some((before, after)) => tagged(
                if op == TermOp::StrBefore {
                    before
                } else {
                    after
                },
                lang,
            ),
            None => tagged("", None),
        }),
        _ => unreachable!("binary string operation"),
    }
}

/// The components of a valid dateTime of any year, with `24:00:00` as
/// midnight of the next day.
struct DateTime<'a> {
    year: BigInt,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    /// Two digits, and the fraction without its trailing zeros.
    second: &'a str,
    fraction: &'a str,
    zone: &'a str,
}

fn date_time(text: &str) -> Option<DateTime<'_>> {
    if !crate::temporal::well_formed(text, xsd::DATE_TIME.as_str()) {
        return None;
    }
    let (date, time) = text.split_once('T')?;
    let (time, zone) = time.split_at(time.find(['Z', '+', '-']).unwrap_or(time.len()));
    let (rest, day) = date.rsplit_once('-')?;
    let (year, month) = rest.rsplit_once('-')?;
    let (second, fraction) = time[6..].split_once('.').unwrap_or((&time[6..], ""));
    let mut value = DateTime {
        year: year.parse().ok()?,
        month: month.parse().ok()?,
        day: day.parse().ok()?,
        hour: time[..2].parse().ok()?,
        minute: time[3..5].parse().ok()?,
        second,
        fraction: fraction.trim_end_matches('0'),
        zone,
    };
    if value.hour == 24 {
        value.hour = 0;
        value.day += 1;
        // The calendar repeats after 400 years.
        let cycle = ((&value.year % 400) + 400) % 400 + 2000;
        let next = format!("{cycle}-{:02}-{:02}", value.month, value.day);
        if sparq_core::temporal::parse_civil_date(&next).is_none() {
            value.day = 1;
            value.month += 1;
            if value.month == 13 {
                value.month = 1;
                value.year += 1;
            }
        }
    }
    Some(value)
}

/// The canonical form of a valid dateTime. It keeps the timezone.
pub(crate) fn date_time_text(text: &str) -> Option<String> {
    let t = date_time(text)?;
    let sign = if t.year < BigInt::from(0) { "-" } else { "" };
    let year = t.year.magnitude();
    let point = if t.fraction.is_empty() { "" } else { "." };
    let zone = match t.zone {
        "+00:00" | "-00:00" => "Z",
        zone => zone,
    };
    Some(format!(
        "{sign}{year:0>4}-{:02}-{:02}T{:02}:{:02}:{}{point}{}{zone}",
        t.month, t.day, t.hour, t.minute, t.second, t.fraction
    ))
}

fn calendar(op: TermOp, literal: &Literal) -> Option<Term> {
    let (text, dt) = calendar_source(op, literal);
    if dt != xsd::DATE_TIME {
        return None;
    }
    let t = date_time(text)?;
    let integer = |n: u8| Literal::from(i64::from(n));
    Some(Term::Literal(match op {
        TermOp::DateTime => Literal::new_typed_literal(text, xsd::DATE_TIME),
        TermOp::Year => Literal::new_typed_literal(t.year.to_string(), xsd::INTEGER),
        TermOp::Month => integer(t.month),
        TermOp::Day => integer(t.day),
        TermOp::Hours => integer(t.hour),
        TermOp::Minutes => integer(t.minute),
        TermOp::Seconds => {
            let fraction = if t.fraction.is_empty() {
                "0"
            } else {
                t.fraction
            };
            let whole = t.second.strip_prefix('0').unwrap_or(t.second);
            Literal::new_typed_literal(format!("{whole}.{fraction}"), xsd::DECIMAL)
        }
        TermOp::Tz => Literal::new_simple_literal(t.zone),
        TermOp::Timezone => Literal::new_typed_literal(duration(t.zone)?, xsd::DAY_TIME_DURATION),
        _ => unreachable!("calendar operation"),
    }))
}

fn duration(zone: &str) -> Option<String> {
    if zone.is_empty() {
        return None;
    }
    if matches!(zone, "Z" | "+00:00" | "-00:00") {
        return Some("PT0S".into());
    }
    let mut value = if zone.starts_with('-') { "-PT" } else { "PT" }.to_owned();
    for (digits, unit) in [(&zone[1..3], 'H'), (&zone[4..], 'M')] {
        let n = digits.parse::<u8>().ok()?;
        if n != 0 {
            write!(value, "{n}{unit}").unwrap();
        }
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capacity::Bounds, lower::lower};

    #[test]
    fn required_source_distinguishes_missing_vocabulary_from_blank_and_unbound() {
        let mut terms = Terms::default();
        let literal = Term::Literal(Literal::new_typed_literal("1.25", xsd::DECIMAL));
        let cell = SuiteEncoder.encode(&literal).unwrap();
        assert!(matches!(
            terms.required_source(cell),
            Err(Error::Invalid(message)) if message == "missing RDF vocabulary"
        ));
        let derived = terms.store(Some(literal.clone())).unwrap();
        assert_eq!(terms.required_source(derived).unwrap().term, Some(&literal));
        let blank = SuiteEncoder
            .encode(&Term::BlankNode(oxrdf::BlankNode::new("member").unwrap()))
            .unwrap();
        assert_eq!(terms.required_source(blank).unwrap().blank, Some(blank));
        let absent = terms.required_source(Cell::default()).unwrap();
        assert!(absent.term.is_none() && absent.blank.is_none());
    }

    #[test]
    fn replacement_width_uses_the_scan_and_its_own_argument() {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 2,
            rows_per_table: 2,
        };
        let query = format!(
            r#"SELECT ?x ?output ?other ?text {{ ?s <urn:p> ?x
               BIND(REPLACE(?x, "a", "{}") AS ?output)
               BIND(CONCAT(?x, "{}") AS ?other)
               BIND(UCASE(?x) AS ?text) }}"#,
            "b".repeat(100),
            "c".repeat(200)
        );
        let plan = lower(&query, bounds).unwrap();
        let base = plan.opening_profile().limits().object;
        let width =
            |i: usize| plan.read_capacities().unwrap()[plan.result as usize].columns[i].object;
        assert_eq!(width(0), base);
        assert_eq!(width(1), base + (base + 1) * 100);
        assert_eq!(width(2), base + 200);
        assert_eq!(width(3), base * 3);
        let wide = plan.with_opening_profile(OpeningProfile::Wide);
        assert!(check_widths(&wide).is_err());
    }

    #[test]
    fn case_mapping_width_follows_only_the_selected_producer_chain() {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 2,
            rows_per_table: 2,
        };
        let scan = "?s <urn:p> ?x";
        let siblings = "BIND(UCASE(?x) AS ?a) BIND(LCASE(?x) AS ?b)
                        BIND(UCASE(?x) AS ?c) BIND(LCASE(?x) AS ?d)";
        let query = format!("SELECT ?x ?a ?b ?c ?d {{ {scan} {siblings} }}");
        let plan = lower(&query, bounds).unwrap();
        let base = plan.opening_profile().limits().object;
        let width =
            |i: usize| plan.read_capacities().unwrap()[plan.result as usize].columns[i].object;
        assert_eq!(width(0), base);
        for i in 1..5 {
            assert_eq!(width(i), 3 * base);
        }
        let mut chain = scan.to_string();
        let mut input = "?x".to_string();
        let mut bytes = base;
        loop {
            let output = format!("?v{bytes}");
            write!(chain, " BIND(UCASE({input}) AS {output})").unwrap();
            let query = format!("SELECT {output} {{ {chain} }}");
            let plan = lower(&query, bounds);
            bytes *= 3;
            if bytes > MAX_DERIVED_BYTES {
                assert!(
                    matches!(plan, Err(Error::Capacity(reason)) if reason == "derived term width")
                );
                break;
            }
            let plan = plan.unwrap();
            assert_eq!(
                plan.read_capacities().unwrap()[plan.result as usize].columns[0].object,
                bytes
            );
            input = output;
        }
    }
}
