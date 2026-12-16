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
use oxrdf::{vocab::xsd, Literal, Quad, Term};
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

// A public term from VALUES or another branch can reach a private read.
// Pin any parameter whose shape can enlarge the smallest opening profile.
pub(crate) fn pin_dimensions(plan: &mut Plan) {
    if !plan.lexical_reads() {
        return;
    }
    let base = OpeningProfile::Solid.limits();
    for (id, parameter) in plan.parameters.iter().enumerate() {
        if let Parameter::Term(term) = parameter {
            let [l, d, g] = dimensions(term);
            if (l > base.object as usize
                || d > base.datatype as usize
                || g > base.language as usize)
                && !plan.folded_terms.contains(&(id as u32))
            {
                plan.folded_terms.push(id as u32);
            }
        }
    }
}

// A public ceiling on any one computed lexical, datatype or language.
// Apply it to an actual producer chain, never to the number of siblings.
const MAX_DERIVED_BYTES: u32 = 8192;

fn wider(mut a: OpeningLimits, b: OpeningLimits) -> OpeningLimits {
    a.object = a.object.max(b.object);
    a.datatype = a.datatype.max(b.datatype);
    a.language = a.language.max(b.language);
    a
}

type Widths = BTreeMap<Var, OpeningLimits>;

fn derived(
    e: &Expr,
    plan: &Plan,
    source: &Widths,
    base: OpeningLimits,
) -> Result<OpeningLimits, Error> {
    let overflow = || Error::Capacity("derived term width".into());
    let lookup = |v: Var| source.get(&v).copied().unwrap_or(base);
    let Some((op, variable)) = e.lexical() else {
        let mut bound = base;
        e.visit_variables(&mut |v| bound = wider(bound, lookup(v)));
        return Ok(bound);
    };
    let input = lookup(variable);
    let right = match e.extra_arguments().first() {
        Some(Expr::Term(Slot::Variable(v))) => lookup(*v),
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
        TermOp::CastDecimal | TermOp::CastFloat | TermOp::CastDouble | TermOp::CastString => {
            l.checked_add(3).ok_or_else(overflow)?.max(328)
        }
        // The substrate keeps the written scale of a decimal.
        // A product adds scales, even for tiny one-digit factors.
        TermOp::Mul => l
            .checked_add(right.object)
            .and_then(|n| n.checked_add(42))
            .ok_or_else(overflow)?,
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

// Propagate each output variable across aliases, projections, joins and
// unions. A heterogeneous opening array needs a common width only for
// the columns read together at that particular site.
fn widths(
    plan: &Plan,
    profile: OpeningProfile,
    upto: usize,
) -> Result<(OpeningLimits, Widths), Error> {
    use ClosedOperator as C;
    let mut base = profile.limits();
    let overflow = || Error::Capacity("derived term width".into());
    for &p in &plan.folded_terms {
        if let Parameter::Term(value) = &plan.parameters[p as usize] {
            let [l, d, g] = dimensions(value);
            base.object = base.object.max(u32::try_from(l).map_err(|_| overflow())?);
            base.datatype = base.datatype.max(u32::try_from(d).map_err(|_| overflow())?);
            base.language = base.language.max(u32::try_from(g).map_err(|_| overflow())?);
        }
    }
    let mut tables: Vec<Widths> = Vec::new();
    for node in &plan.nodes[..=upto] {
        let mut source = Widths::new();
        for input in node.operator.inputs() {
            for (&v, &size) in &tables[input as usize] {
                let entry = source.entry(v).or_insert(base);
                *entry = wider(*entry, size);
            }
        }
        let mut out = source.clone();
        if let Operator::Closed(op) = &node.operator {
            match op {
                C::Compute { bindings, .. } => {
                    for (v, e) in bindings {
                        out.insert(*v, derived(e, plan, &source, base)?);
                    }
                }
                C::Extend {
                    variable,
                    value: Slot::Variable(v),
                    ..
                } => {
                    out.insert(*variable, source.get(v).copied().unwrap_or(base));
                }
                C::Group { aggregates, .. } => {
                    for a in aggregates {
                        let mut size = a
                            .operand
                            .and_then(|v| source.get(&v))
                            .copied()
                            .unwrap_or(base);
                        if a.total() {
                            size.object = size.object.checked_add(42).ok_or_else(overflow)?;
                        }
                        out.insert(a.variable, size);
                    }
                }
                _ => (),
            }
        }
        out.retain(|v, _| node.output.variables.contains(v));
        for size in out.values().chain([&base]) {
            if size.object.max(size.datatype).max(size.language) > MAX_DERIVED_BYTES {
                return Err(overflow());
            }
        }
        tables.push(out);
    }
    Ok((base, tables.pop().expect("producer node")))
}

pub(crate) fn check_widths(plan: &Plan) -> Result<(), Error> {
    if plan.lexical_reads() {
        widths(plan, plan.opening_profile(), plan.nodes.len() - 1)?;
    }
    Ok(())
}

pub(crate) fn limits(plan: &Plan, input: u32, columns: &[usize]) -> Result<OpeningLimits, Error> {
    if !plan.lexical_reads() {
        return Ok(plan.opening_profile().limits());
    }
    let input = input as usize;
    let (base, sizes) = widths(plan, plan.opening_profile(), input)?;
    let schema = &plan.nodes[input].output.variables;
    Ok(columns
        .iter()
        .filter_map(|&i| sizes.get(&schema[i]))
        .copied()
        .fold(base, wider))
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
    derived: BTreeMap<Word, Term>,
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
        if plan.lexical_reads() {
            let parameters = plan.parameters().iter().filter_map(|p| match p {
                Parameter::Term(t) => Some(t),
                _ => None,
            });
            for term in terms.iter().chain(parameters) {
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

    pub(crate) fn computed(&self) -> impl Iterator<Item = &Term> {
        self.derived.values()
    }

    fn recover(&mut self, cell: Cell) -> Result<(), Error> {
        if cell.bound && cell.kind != 2 && self.get(cell).is_none() {
            let term = crate::witness_closed::computed(cell)
                .map_err(|_| Error::Invalid("missing RDF vocabulary".into()))?;
            self.derived.insert(cell.enc, term);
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
            let value =
                crate::numeric::against_literal(cmp, self.get(cell), cell.identity_only(), literal);
            return self.store(value.map(|v| Literal::from(v).into()));
        }
        if op == TermOp::NumericPredicate {
            let mut operands = Vec::new();
            extra[0].visit_variables(&mut |v| operands.push(column(v)));
            for c in operands {
                self.recover(c)?;
            }
            let value = crate::numeric::predicate(&extra[0], &|slot| {
                use crate::numeric::Operand;
                match slot {
                    Slot::Variable(v) => {
                        let c = column(*v);
                        Operand::read(self.get(c), c.identity_only())
                    }
                    Slot::Parameter(p) => match &plan.parameters[*p as usize] {
                        Parameter::Term(term) => Operand::constant(term),
                        _ => unreachable!("numeric constant"),
                    },
                }
            });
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
        let input = self.get(cell).expect("recovered RDF operand");
        let right = || match &extra[0] {
            Expr::Term(Slot::Variable(v)) => self.get(column(*v)),
            parameter => Some(constant(parameter, plan)),
        };
        let result = if op.number() {
            crate::numeric::evaluate(op, input, op.binary_number().then(right).flatten())
        } else if op.text_pair() {
            right().and_then(|right| pair(op, input, right))
        } else if op == TermOp::SubStr {
            substring(input, slice(extra, plan))
        } else if op == TermOp::MakeIri {
            resolve_iri(input, base_iri(extra, plan))
        } else if op.pattern() {
            crate::pattern::evaluate(op, input, extra, plan)
        } else {
            apply(op, input)
        };
        self.store(result)
    }

    pub(crate) fn aggregate(
        &mut self,
        spec: &crate::plan_closed::GroupAggregate,
        cells: impl Iterator<Item = Cell>,
    ) -> Result<Cell, Error> {
        use crate::interp_closed_group::AggregateKind as K;
        use sparq_substrate::numeric::{as_numeric, ArithOp, Num};
        if !spec.total() {
            let mut best = Cell::default();
            for c in cells.filter(|c| c.bound) {
                self.recover(c)?;
                if !best.bound
                    || crate::answer::aggregate_less(c, self.get(c), best, self.get(best))
                        == (spec.kind == K::Min)
                {
                    best = c;
                }
            }
            return Ok(best);
        }
        let mut sum = Num::Int(0);
        let mut count = 0;
        for cell in cells {
            if !cell.bound {
                continue;
            }
            self.recover(cell)?;
            let Some(Term::Literal(l)) = self.get(cell) else {
                return Ok(Cell::default());
            };
            let Some(n) = as_numeric(l).and_then(|v| sum.binop(v, ArithOp::Add)) else {
                return Ok(Cell::default());
            };
            sum = n;
            count += 1;
        }
        let average = spec.kind == K::Avg;
        let value = if average && count != 0 {
            sum.binop(Num::Int(count), ArithOp::Div)
        } else {
            Some(sum)
        };
        self.store(value.map(|n| crate::numeric::result(n, !average)))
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

pub(crate) fn base_iri<'a>(args: &[Expr], plan: &'a Plan) -> &'a str {
    let Term::Literal(base) = constant(&args[0], plan) else {
        unreachable!("IRI base parameter")
    };
    base.value()
}

fn resolve_iri(input: &Term, base: &str) -> Option<Term> {
    let text = match input {
        Term::NamedNode(_) => return Some(input.clone()),
        Term::Literal(l) if l.datatype() == xsd::STRING => l.value(),
        _ => return None,
    };
    let iri = oxrdf::NamedNode::new(text).ok().or_else(|| {
        let relative = oxiri::Iri::parse(base).ok()?.resolve(text).ok()?;
        Some(oxrdf::NamedNode::new_unchecked(relative.into_inner()))
    })?;
    Some(iri.into())
}

fn apply(op: TermOp, term: &Term) -> Option<Term> {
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

pub(crate) fn comparison<'a>(
    extra: &[Expr],
    plan: &'a Plan,
) -> (crate::plan::Compare, &'a Literal) {
    let Expr::Compare(op, _, arg) = &extra[0] else {
        unreachable!()
    };
    let Term::Literal(l) = constant(arg, plan) else {
        unreachable!()
    };
    (*op, l)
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

/// Lower constant XPath positions once. Clamp the end after adding the
/// signed length so that a start before position one cannot extend a slice.
pub(crate) fn slice(args: &[Expr], plan: &Plan) -> Option<(u32, u32)> {
    let integer = |arg: &Expr| {
        let Term::Literal(l) = constant(arg, plan) else {
            return None;
        };
        integer_argument(l)
    };
    let start = integer(&args[0])?;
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

fn pair(op: TermOp, left: &Term, right: &Term) -> Option<Term> {
    let a = text_literal(left)?;
    if op == TermOp::StrDt {
        let Term::NamedNode(dt) = right else {
            return None;
        };
        return a
            .language()
            .is_none()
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
        TermOp::StrLang if lang.is_none() && other.is_none() => {
            Literal::new_language_tagged_literal(text, needle)
                .ok()
                .map(Term::Literal)
        }
        TermOp::StrLang => None,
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

fn calendar(op: TermOp, literal: &Literal) -> Option<Term> {
    let dt = literal.datatype();
    let text = if op == TermOp::DateTime && dt == xsd::STRING {
        literal.value().trim_matches([' ', '\t', '\r', '\n'])
    } else if dt == xsd::DATE_TIME || dt == xsd::DATE_TIME_STAMP {
        literal.value()
    } else {
        return None;
    };
    sparq_core::temporal::ExactTimeline::parse_datetime(text)?;
    let (date, time) = text.split_once('T')?;
    let (time, zone) = time.split_at(time.find(['Z', '+', '-']).unwrap_or(time.len()));
    if dt == xsd::DATE_TIME_STAMP && zone.is_empty() {
        return None;
    }
    let (date_prefix, day) = date.rsplit_once('-')?;
    let (year, month) = date_prefix.rsplit_once('-')?;
    let mut year = year.parse::<i64>().ok()?;
    let mut month = month.parse::<i64>().ok()?;
    let mut day = day.parse::<i64>().ok()?;
    let mut hour = time[..2].parse::<i64>().ok()?;
    if hour == 24 {
        hour = 0;
        day += 1;
        if sparq_core::temporal::parse_civil_date(&format!("{date_prefix}-{day:02}")).is_none() {
            day = 1;
            month += 1;
            if month == 13 {
                month = 1;
                year += 1;
            }
        }
    }
    Some(Term::Literal(match op {
        TermOp::DateTime => Literal::new_typed_literal(text, xsd::DATE_TIME),
        TermOp::Year => year.into(),
        TermOp::Month => month.into(),
        TermOp::Day => day.into(),
        TermOp::Hours => hour.into(),
        TermOp::Minutes => time[3..5].parse::<i64>().ok()?.into(),
        TermOp::Seconds => {
            let (whole, fraction) = time[6..].split_once('.').unwrap_or((&time[6..], ""));
            let mut digits = whole.parse::<u8>().ok()?.to_string();
            if !fraction.is_empty() {
                let end = fraction.trim_end_matches('0').len().max(1);
                write!(digits, ".{}", &fraction[..end]).unwrap();
            }
            Literal::new_typed_literal(digits, xsd::DECIMAL)
        }
        TermOp::Tz => Literal::new_simple_literal(zone),
        TermOp::Timezone => Literal::new_typed_literal(duration(zone)?, xsd::DAY_TIME_DURATION),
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
        let width = |i| limits(&plan, plan.result, &[i]).unwrap().object;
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
            assert_eq!(limits(&plan, plan.result, &[0]).unwrap().object, bytes);
            input = output;
        }
    }
}
