//! Decides which value comparisons need the spelling of an RDF term.
//!
//! A compact comparison key orders most values. It cannot represent a
//! `dateTimeStamp`, a calendar value outside the key's range or a decimal with
//! too many digits, and it says nothing about datatypes that have no key. The
//! lowerer, the interpreter and the generator all ask this module, using only
//! the query, its public data and the shape of the plan.
use crate::{
    interp::{Cell, DECIMAL_DATATYPE, INTEGER_DATATYPES, LANGUAGE_STRING_DATATYPE, STAMP_DATATYPE},
    plan::{Compare, ConstantClass, Expr, NodeId, Operator, Parameter, Plan, Slot, TermOp, Var},
    plan_closed::{ClosedOperator as C, Predicate},
    Error,
};
use oxrdf::{vocab::xsd, Term};

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// The kinds of value a column or constant can hold, as a set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Family(u16);

impl std::ops::BitOr for Family {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitAnd for Family {
    type Output = Self;
    fn bitand(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl Family {
    const UNBOUND: Self = Self(1);
    const RESOURCE: Self = Self(1 << 1);
    const STRING: Self = Self(1 << 2);
    /// Longer than the string key, which holds only its prefix.
    const LONG_STRING: Self = Self(1 << 3);
    const LANGUAGE: Self = Self(1 << 4);
    const BOOLEAN: Self = Self(1 << 5);
    /// An exact numeric with a complete key.
    const EXACT: Self = Self(1 << 6);
    /// An exact numeric outside the compact key.
    const WIDE: Self = Self(1 << 7);
    const IEEE: Self = Self(1 << 8);
    const DATE_TIME: Self = Self(1 << 9);
    const WIDE_DATE_TIME: Self = Self(1 << 10);
    const DATE: Self = Self(1 << 11);
    const WIDE_DATE: Self = Self(1 << 12);
    /// `dateTimeStamp` has no key, whether or not the spelling is valid.
    const STAMP: Self = Self(1 << 13);
    /// An ill-typed literal, and every datatype outside the schema namespace.
    const INCOMPARABLE: Self = Self(1 << 14);
    /// Another schema datatype. Values of one datatype compare by spelling.
    const SCHEMA: Self = Self(1 << 15);
    const ANY: Self = Self(u16::MAX);
    const TERM: Self = Self(!1);

    fn meets(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    fn bound(self) -> Self {
        self & Self::TERM
    }

    fn of_term(term: &Term) -> Self {
        let Term::Literal(l) = term else {
            return Self::RESOURCE;
        };
        if l.language().is_some() {
            return Self::LANGUAGE;
        }
        let dt = l.datatype();
        if dt == xsd::DATE_TIME_STAMP {
            return Self::STAMP;
        }
        let known = [xsd::BOOLEAN, xsd::DATE, xsd::DATE_TIME, xsd::DECIMAL]
            .into_iter()
            .chain([xsd::DOUBLE, xsd::FLOAT, xsd::STRING])
            .any(|known| known == dt)
            || sparq_core::is_integer_datatype(dt.as_str());
        match crate::temporal::comparison_key(l)[0] {
            0 if !known && dt.as_str().starts_with(XSD) => Self::SCHEMA,
            0x7f if dt == xsd::DATE => Self::WIDE_DATE,
            0x7f if dt == xsd::DATE_TIME => Self::WIDE_DATE_TIME,
            0x7f if dt == xsd::DOUBLE || dt == xsd::FLOAT => Self::IEEE,
            class => Self::of_class(class),
        }
    }

    fn of_class(class: u8) -> Self {
        match class {
            1 => Self::EXACT,
            2 => Self::IEEE,
            3 | 4 => Self::DATE_TIME,
            5 => Self::BOOLEAN,
            6 => Self::STRING,
            7 => Self::LONG_STRING,
            8 => Self::DATE,
            0x7f => Self::WIDE,
            _ => Self::INCOMPARABLE,
        }
    }

    /// A cell commits to its datatype without revealing the name, so another
    /// keyless literal can belong to any datatype.
    pub(crate) fn of_cell(cell: &Cell) -> Self {
        if !cell.bound {
            Self::UNBOUND
        } else if cell.kind != 3 {
            Self::RESOURCE
        } else if cell.dt == *LANGUAGE_STRING_DATATYPE {
            Self::LANGUAGE
        } else if cell.dt == *STAMP_DATATYPE {
            Self::STAMP
        } else if cell.key_class == 0x7f {
            if cell.ieee() {
                Self::IEEE
            } else if cell.dt == *DECIMAL_DATATYPE || INTEGER_DATATYPES.contains(&cell.dt) {
                Self::WIDE
            } else if cell.dt == *crate::interp::DATE_DATATYPE {
                Self::WIDE_DATE
            } else {
                Self::WIDE_DATE_TIME
            }
        } else if cell.key_class == 0 && !cell.typed() {
            Self::SCHEMA | Self::INCOMPARABLE
        } else {
            Self::of_class(cell.key_class)
        }
    }
}

/// How much of an operand's spelling an expression can read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// Checked keys and RDF identity.
    Keys,
    /// A filter also opens its plain column operands.
    Columns,
    /// The verifier evaluates released terms itself.
    Terms,
}

/// Whether some pair drawn from the two sets cannot be compared from checked
/// keys. Every other pair has an exact result, including a type error.
pub(crate) fn needs_lexical(op: Compare, a: Family, b: Family) -> bool {
    type F = Family;
    let numeric = F::EXACT | F::WIDE | F::IEEE;
    let clock = F::DATE_TIME | F::WIDE_DATE_TIME;
    let dates = F::DATE | F::WIDE_DATE;
    // No key shows whether one of these is on the timeline. If it is not, the
    // result is an error even against a value of a kind that it cannot equal.
    let unplaced = F::STAMP | F::WIDE_DATE_TIME | F::WIDE_DATE;
    let pairs: &[(F, F)] = if op == Compare::Equal {
        &[
            (F::WIDE, F::WIDE | F::IEEE),
            (unplaced, F::STAMP | clock | dates | F::LANGUAGE),
            (F::SCHEMA, F::SCHEMA),
        ]
    } else {
        &[
            (F::WIDE, numeric),
            (F::STAMP | F::WIDE_DATE_TIME, F::STAMP | clock),
            (F::WIDE_DATE, dates),
            (F::SCHEMA, F::SCHEMA),
            (F::LANGUAGE, F::LANGUAGE),
            (F::LONG_STRING, F::LONG_STRING),
        ]
    };
    pairs
        .iter()
        .any(|&(x, y)| (a.meets(x) && b.meets(y)) || (b.meets(x) && a.meets(y)))
}

/// The same question for two distinct checked cells.
pub(crate) fn cells_need_lexical(op: Compare, a: &Cell, b: &Cell) -> bool {
    let (x, y) = (Family::of_cell(a), Family::of_cell(b));
    let same_type = a.dt == b.dt && a.lang == b.lang;
    if x == y && (x.meets(Family::SCHEMA) || x == Family::LANGUAGE) {
        return same_type && needs_lexical(op, x, y);
    }
    needs_lexical(op, x, y)
}

fn result(op: TermOp) -> Family {
    type F = Family;
    let value = match op {
        _ if op.boolean() => F::BOOLEAN,
        TermOp::Datatype | TermOp::MakeIri => F::RESOURCE,
        TermOp::StrLang => F::LANGUAGE,
        TermOp::StrLen | TermOp::Year | TermOp::Month | TermOp::Day => F::EXACT | F::WIDE,
        TermOp::Hours | TermOp::Minutes => F::EXACT,
        TermOp::Str | TermOp::Lang | TermOp::CastString | TermOp::Tz => F::STRING | F::LONG_STRING,
        _ if op.digest() => F::LONG_STRING,
        _ if op.number() => F::EXACT | F::WIDE | F::IEEE,
        _ => F::TERM,
    };
    value | F::UNBOUND
}

/// The value kinds of each output column, in schema order.
pub(crate) struct Families<'a> {
    plan: &'a Plan,
    columns: Vec<Vec<Family>>,
}

impl<'a> Families<'a> {
    pub(crate) fn of(plan: &'a Plan) -> Self {
        let mut families = Self {
            plan,
            columns: Vec::with_capacity(plan.nodes.len()),
        };
        for node in &plan.nodes {
            let columns = node
                .output
                .variables
                .iter()
                .map(|&v| families.produced(&node.operator, v))
                .collect();
            families.columns.push(columns);
        }
        families
    }

    fn column(&self, node: NodeId, v: Var) -> Family {
        self.plan.nodes[node as usize]
            .output
            .variables
            .iter()
            .position(|&x| x == v)
            .map_or(Family::UNBOUND, |i| self.columns[node as usize][i])
    }

    /// A row of `input` below an optional substitution.
    pub(crate) fn overlay(&self, input: NodeId, context: Option<NodeId>, v: Var) -> Family {
        self.substituted(self.column(input, v), context, v)
    }

    /// A compatible merge below an optional substitution.
    pub(crate) fn condition(
        &self,
        left: NodeId,
        right: NodeId,
        context: Option<NodeId>,
        v: Var,
    ) -> Family {
        self.substituted(self.merged(left, right, v), context, v)
    }

    fn substituted(&self, local: Family, context: Option<NodeId>, v: Var) -> Family {
        let Some(context) = context else { return local };
        let outer = self.column(context, v);
        if outer.meets(Family::UNBOUND) {
            outer.bound() | local
        } else {
            outer
        }
    }

    // Compatible rows agree on the RDF term wherever both bind it.
    fn merged(&self, a: NodeId, b: NodeId, v: Var) -> Family {
        let (a, b) = (self.column(a, v), self.column(b, v));
        let mut result = a & b;
        if a.meets(Family::UNBOUND) {
            result = result | b.bound();
        }
        if b.meets(Family::UNBOUND) {
            result = result | a.bound();
        }
        result
    }

    fn slot(&self, slot: &Slot, lookup: &impl Fn(Var) -> Family) -> Family {
        match slot {
            Slot::Variable(v) => lookup(*v),
            Slot::Parameter(p) => self.parameter(*p),
        }
    }

    fn parameter(&self, p: u32) -> Family {
        match &self.plan.parameters[p as usize] {
            Parameter::Term(term) => Family::of_term(term),
            Parameter::Index(_) => Family::ANY,
        }
    }

    fn value(&self, e: &Expr, lookup: &impl Fn(Var) -> Family) -> Family {
        match e {
            Expr::Term(slot) => self.slot(slot, lookup),
            Expr::Call(TermOp::If, args) => {
                self.value(&args[1], lookup) | self.value(&args[2], lookup) | Family::UNBOUND
            }
            Expr::Call(TermOp::Coalesce, args) => {
                let first = self.value(&args[0], lookup);
                if first.meets(Family::UNBOUND) {
                    first.bound() | self.value(&args[1], lookup)
                } else {
                    first
                }
            }
            Expr::Call(op, _) => result(*op),
            _ => Family::BOOLEAN | Family::UNBOUND,
        }
    }

    fn produced(&self, op: &Operator, v: Var) -> Family {
        let scan = |pattern: &[Slot]| {
            let resource = pattern
                .iter()
                .enumerate()
                .any(|(i, s)| i != 2 && *s == Slot::Variable(v));
            if resource {
                Family::RESOURCE
            } else {
                Family::TERM
            }
        };
        match op {
            Operator::Scan(pattern) | Operator::Closed(C::DatasetScan { pattern }) => scan(pattern),
            Operator::Closed(C::Scan { pattern, .. }) => scan(pattern) | Family::UNBOUND,
            Operator::Closed(C::GraphScan {
                pattern, selector, ..
            }) if *selector != Slot::Variable(v) => scan(pattern) | Family::UNBOUND,
            Operator::Closed(C::GraphScan { .. }) => Family::RESOURCE | Family::UNBOUND,
            Operator::Values(rows) => {
                let node = &self.plan.nodes[self.columns.len()];
                let column = node.output.variables.iter().position(|&x| x == v);
                let column = column.expect("VALUES column");
                rows.iter()
                    .map(|row| row[column].map_or(Family::UNBOUND, |p| self.parameter(p)))
                    .fold(Family(0), |a, b| a | b)
            }
            Operator::Join(a, b) | Operator::Closed(C::Join { left: a, right: b }) => {
                self.merged(*a, *b, v)
            }
            Operator::Closed(C::LeftJoin { left, right, .. }) => {
                self.merged(*left, *right, v) | self.column(*left, v)
            }
            Operator::Closed(C::Union { left, right }) => {
                self.column(*left, v) | self.column(*right, v)
            }
            Operator::Filter(input, _)
            | Operator::Project(input)
            | Operator::Distinct(input)
            | Operator::Slice { input, .. }
            | Operator::Ordered { input, .. }
            | Operator::Closed(C::Filter { input, .. } | C::Minus { left: input, .. }) => {
                self.column(*input, v)
            }
            Operator::Closed(C::Capture { input, parent, .. }) => self.overlay(*input, *parent, v),
            Operator::Closed(C::Substitute { input, .. }) => {
                self.column(*input, v) | Family::UNBOUND
            }
            Operator::Closed(C::GraphSeed { context, .. }) => self.column(*context, v),
            Operator::Closed(C::Graph {
                input, selector, ..
            }) => {
                let inner = self.column(*input, v);
                if *selector == Slot::Variable(v) {
                    inner | Family::RESOURCE
                } else {
                    inner
                }
            }
            Operator::Closed(C::BindBoolean { variable, .. }) if *variable == v => {
                Family::BOOLEAN | Family::UNBOUND
            }
            Operator::Closed(C::BindBoolean { input, .. }) => self.column(*input, v),
            Operator::Closed(C::Extend {
                input,
                variable,
                value,
                context,
            }) => {
                if *variable == v {
                    self.slot(value, &|v| self.overlay(*input, *context, v))
                } else {
                    self.column(*input, v)
                }
            }
            Operator::Closed(C::Compute { input, bindings }) => {
                match bindings.iter().find(|(x, _)| *x == v) {
                    Some((_, e)) => self.value(e, &|v| self.column(*input, v)),
                    None => self.column(*input, v),
                }
            }
            Operator::Closed(C::Group {
                input,
                keys,
                aggregates,
            }) => {
                use crate::interp_closed_group::AggregateKind as K;
                if keys.contains(&v) {
                    return self.column(*input, v);
                }
                match aggregates.iter().find(|a| a.variable == v) {
                    Some(a) if matches!(a.kind, K::CountAll | K::Count) => Family::EXACT,
                    Some(a) if a.total() => {
                        Family::EXACT | Family::WIDE | Family::IEEE | Family::UNBOUND
                    }
                    Some(a) => {
                        a.operand
                            .map_or(Family::ANY, |operand| self.column(*input, operand))
                            | Family::UNBOUND
                    }
                    None => Family::ANY,
                }
            }
            _ => Family::ANY,
        }
    }

    /// Whether an effective Boolean value depends on a spelling that the
    /// expression cannot read. A language-tagged string has no key, so
    /// testing whether it is empty needs one as well.
    pub(crate) fn exposed_boolean(
        &self,
        e: &Expr,
        lookup: &impl Fn(Var) -> Family,
        access: Access,
    ) -> bool {
        self.value(e, lookup).meets(Family::LANGUAGE) || self.exposed_term(e, lookup, access)
    }

    /// Whether some comparison inside a term expression is undecided.
    pub(crate) fn exposed_term(
        &self,
        e: &Expr,
        lookup: &impl Fn(Var) -> Family,
        access: Access,
    ) -> bool {
        if e.lexical().is_some() {
            return false;
        }
        let nested = |e: &Expr| self.exposed_term(e, lookup, access);
        let boolean = |e: &Expr| self.exposed_boolean(e, lookup, access);
        match e {
            Expr::Term(_) => false,
            Expr::Call(TermOp::If, args) => {
                boolean(&args[0]) || nested(&args[1]) || nested(&args[2])
            }
            Expr::Call(_, args) => args.iter().any(nested),
            Expr::And(a, b) | Expr::Or(a, b) => boolean(a) || boolean(b),
            Expr::Not(a) => boolean(a),
            Expr::Compare(op, a, b) => {
                nested(a) || nested(b) || self.exposed_pair(*op, a, b, lookup, access)
            }
            Expr::In(a, list) => {
                nested(a)
                    || list.iter().any(nested)
                    || list
                        .iter()
                        .any(|b| self.exposed_pair(Compare::Equal, a, b, lookup, access))
            }
            Expr::InList {
                value,
                start,
                count,
            } => {
                let Parameter::Index(count) = self.plan.parameters[*count as usize] else {
                    return true;
                };
                nested(value)
                    || (*start..start.saturating_add(count)).any(|p| {
                        let item = Expr::Term(Slot::Parameter(p));
                        self.exposed_pair(Compare::Equal, value, &item, lookup, access)
                    })
            }
        }
    }

    fn exposed_pair(
        &self,
        op: Compare,
        a: &Expr,
        b: &Expr,
        lookup: &impl Fn(Var) -> Family,
        access: Access,
    ) -> bool {
        if access == Access::Terms
            || !needs_lexical(op, self.value(a, lookup), self.value(b, lookup))
        {
            return false;
        }
        let read = match (a, b) {
            (Expr::Term(Slot::Variable(_)), Expr::Term(Slot::Variable(_))) => op == Compare::Equal,
            (Expr::Term(Slot::Variable(_)), Expr::Term(Slot::Parameter(p)))
            | (Expr::Term(Slot::Parameter(p)), Expr::Term(Slot::Variable(_))) => {
                self.reads_parameter(op, *p)
            }
            _ => false,
        };
        !(access == Access::Columns && read)
    }

    // A filter compares the spelling of a column with the key of a constant.
    fn reads_parameter(&self, op: Compare, p: u32) -> bool {
        let Parameter::Term(term) = &self.plan.parameters[p as usize] else {
            return false;
        };
        let keyed = !self
            .parameter(p)
            .meets(Family::STAMP | Family::WIDE | Family::WIDE_DATE | Family::WIDE_DATE_TIME);
        keyed
            && match ConstantClass::of(term) {
                ConstantClass::Numeric | ConstantClass::Date | ConstantClass::DateTime => true,
                ConstantClass::OtherLiteral => op == Compare::Equal,
                _ => false,
            }
    }

    fn exposed_predicate(
        &self,
        p: &Predicate,
        lookup: &impl Fn(Var) -> Family,
        access: Access,
    ) -> bool {
        match p {
            Predicate::Expression(e) => self.exposed_boolean(e, lookup, access),
            // This evaluator reads keys alone. An exact value without one
            // has to use a computed column.
            Predicate::Arithmetic(_) => {
                let mut wide = false;
                p.visit_variables(&mut |v| wide |= lookup(v).meets(Family::WIDE));
                wide
            }
            Predicate::Not(a) => self.exposed_predicate(a, lookup, access),
            Predicate::And(a, b) | Predicate::Or(a, b) => {
                self.exposed_predicate(a, lookup, access)
                    || self.exposed_predicate(b, lookup, access)
            }
            Predicate::Exists(_) | Predicate::SemiJoin(_) | Predicate::Membership { .. } => false,
        }
    }
}

fn unread() -> Error {
    Error::Unsupported("comparison needs the spelling of a value it cannot read".into())
}

impl Plan {
    /// Refuse a plan in which a comparison could meet a value that its keys
    /// cannot decide without reading the authenticated spelling. This depends
    /// on public information alone, so it runs before any private input.
    pub(crate) fn check_openings(&self) -> Result<(), Error> {
        let families = Families::of(self);
        let shapes = self.read_capacities()?;
        for (i, node) in self.nodes.iter().enumerate() {
            let text = shapes[i].text.as_ref();
            let exposed = match &node.operator {
                Operator::Filter(..) | Operator::Closed(C::Filter { .. }) if text.is_some() => text
                    .is_some_and(|text| {
                        text.steps.iter().any(|step| match step {
                            crate::plan_reads::TextStep::Ordinary(p) => families.exposed_predicate(
                                p,
                                &|v| families.column(text.input, v),
                                Access::Columns,
                            ),
                            _ => false,
                        })
                    }),
                Operator::Filter(input, e) => {
                    families.exposed_boolean(e, &|v| families.column(*input, v), Access::Columns)
                }
                Operator::Closed(
                    C::Filter {
                        input,
                        predicate,
                        context,
                    }
                    | C::BindBoolean {
                        input,
                        predicate,
                        context,
                        ..
                    },
                ) => families.exposed_predicate(
                    predicate,
                    &|v| families.overlay(*input, *context, v),
                    if context.is_none() {
                        Access::Columns
                    } else {
                        Access::Keys
                    },
                ),
                Operator::Closed(C::LeftJoin {
                    left,
                    right,
                    condition: Some(e),
                    context,
                }) => families.exposed_boolean(
                    e,
                    &|v| families.condition(*left, *right, *context, v),
                    Access::Keys,
                ),
                Operator::Closed(C::Compute { input, bindings }) => {
                    bindings.iter().any(|(_, e)| {
                        families.exposed_term(e, &|v| families.column(*input, v), Access::Keys)
                    })
                }
                _ => false,
            };
            if exposed {
                return Err(unread());
            }
        }
        // Computed answer columns only see released terms and one another.
        let mut released: Vec<_> = self
            .result_schema()
            .variables
            .iter()
            .map(|&v| (v, families.column(self.result, v)))
            .collect();
        for op in &self.disclosure.bindings {
            let lookup = |v| {
                let found = released.iter().rev().find(|(x, _)| *x == v);
                found.map_or(Family::UNBOUND, |(_, family)| *family)
            };
            let column = match op {
                C::Extend {
                    variable, value, ..
                } => (*variable, families.slot(value, &lookup)),
                C::BindBoolean {
                    variable,
                    predicate,
                    ..
                } => {
                    if families.exposed_predicate(predicate, &lookup, Access::Terms) {
                        return Err(unread());
                    }
                    (*variable, Family::BOOLEAN | Family::UNBOUND)
                }
                _ => continue,
            };
            released.push(column);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capacity::Bounds, interp::EncodeTerm, lower::lower};
    use oxrdf::{Literal, NamedNode};

    fn terms() -> Vec<Term> {
        let typed = |value: &str, datatype: &str| {
            let name = if datatype.contains(':') {
                datatype.to_owned()
            } else {
                format!("{XSD}{datatype}")
            };
            Term::from(Literal::new_typed_literal(
                value,
                NamedNode::new(name).unwrap(),
            ))
        };
        let tagged = |value: &str, tag: &str| {
            Term::from(Literal::new_language_tagged_literal(value, tag).unwrap())
        };
        let mut terms = vec![
            NamedNode::new("urn:a").unwrap().into(),
            tagged("a", "en"),
            tagged("b", "en"),
            tagged("a", "fr"),
        ];
        for (datatype, values) in [
            (
                "dateTimeStamp",
                &["2024-01-01T00:00:00Z", "2024-01-01T01:00:00+01:00", "bad"][..],
            ),
            (
                "dateTime",
                &[
                    "2024-01-01T00:00:00Z",
                    "2024-01-01T00:00:00",
                    "2024-01-01T00:00:00.0001Z",
                    "bad",
                ],
            ),
            (
                "date",
                &["2024-01-01", "123456-01-01", "999999999999-01-01", "bad"],
            ),
            ("integer", &["1", "2", "bad"]),
            ("byte", &["1", "1000"]),
            (
                "decimal",
                &["1.0", "1.0000000000000000001", "01.00000000000000000010"],
            ),
            ("double", &["1", "2e0", "NaN", "bad"]),
            ("float", &["1", "NaN"]),
            ("boolean", &["true", "1", "false", "bad"]),
            (
                "string",
                &[
                    "a",
                    "",
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab",
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaac",
                ],
            ),
            ("time", &["10:00:00", "11:00:00"]),
            ("urn:datatype", &["x", "y"]),
        ] {
            terms.extend(values.iter().map(|value| typed(value, datatype)));
        }
        terms
    }

    #[test]
    fn keys_decide_exactly_the_pairs_that_need_no_spelling() {
        let source = |term| crate::numeric::Source {
            term: Some(term),
            blank: None,
        };
        let terms = terms();
        for a in &terms {
            for b in &terms {
                let parameters = [a.clone(), b.clone()].map(Parameter::Term);
                let cells =
                    [a, b].map(|term| crate::credential::SuiteEncoder.encode(term).unwrap());
                let term = |p| Box::new(Expr::Term(Slot::Parameter(p)));
                for op in [
                    Compare::Equal,
                    Compare::Less,
                    Compare::LessOrEqual,
                    Compare::Greater,
                    Compare::GreaterOrEqual,
                ] {
                    let needed = needs_lexical(op, Family::of_term(a), Family::of_term(b));
                    // A cell can hide a datatype but never understates a need.
                    let distinct = !cells[0].same_term(cells[1]);
                    assert!(
                        !cells_need_lexical(op, &cells[0], &cells[1]) || needed || {
                            let foreign = Family::SCHEMA | Family::INCOMPARABLE;
                            Family::of_cell(&cells[0]) == foreign
                        }
                    );
                    if needed && distinct {
                        continue;
                    }
                    let expr = Expr::Compare(op, term(0), term(1));
                    let folded = crate::interp::constant_ebv(&expr, &parameters);
                    let Ok(expected) = crate::numeric::direct(op, source(a), source(b)) else {
                        // A date without an instant has no order, even with itself.
                        assert!(
                            needed && !matches!(folded, Ok((_, false))),
                            "{a} {op:?} {b}"
                        );
                        continue;
                    };
                    match folded {
                        Ok((value, error)) if !needed => {
                            assert_eq!((!error).then_some(value), expected, "{a} {op:?} {b}")
                        }
                        // Folding keeps an error as an expression.
                        Ok((value, false)) => assert_eq!(Some(value), expected, "{a} {op:?} {b}"),
                        Ok((_, true)) | Err(_) => assert!(needed, "{a} {op:?} {b}"),
                    }
                }
            }
        }
    }

    // Lowering refuses these comparisons on its own. A plan from any other
    // source must not reach the generator or a private input either.
    #[test]
    fn every_consumer_refuses_a_comparison_without_an_opening() {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 2,
            rows_per_table: 2,
        };
        let query = "SELECT ?s ?y { ?s <urn:p> ?x OPTIONAL { ?s <urn:q> ?y } }";
        let plan = lower(query, bounds).unwrap();
        let x = plan.variable_names.iter().position(|v| v == "x").unwrap() as Var;
        for (constant, admitted) in [
            (Literal::new_simple_literal("abc"), true),
            (Literal::from(1), true),
            (
                Literal::new_language_tagged_literal("abc", "en").unwrap(),
                false,
            ),
            (Literal::from(1.0), false),
            (
                Literal::new_typed_literal("2024-01-01", xsd::DATE.into_owned()),
                false,
            ),
        ] {
            let mut plan = plan.clone();
            let p = plan.parameters.len() as u32;
            plan.parameters.push(Parameter::Term(constant.into()));
            let test = Expr::Not(Box::new(Expr::Compare(
                Compare::Equal,
                Box::new(Expr::Term(Slot::Parameter(p))),
                Box::new(Expr::Term(Slot::Variable(x))),
            )));
            for node in &mut plan.nodes {
                if let Operator::Closed(C::LeftJoin { condition, .. }) = &mut node.operator {
                    *condition = Some(test.clone());
                }
            }
            assert_eq!(plan.check_openings().is_ok(), admitted);
            assert_eq!(
                crate::codegen::generate_suite_fixture(&plan).is_ok(),
                admitted
            );
            let empty = crate::interp::Dataset {
                quads: vec![],
                counts: vec![],
                graph_request: None,
                issuer_graph: None,
                vocabulary: vec![],
            };
            let result =
                crate::interp::evaluate_dataset(&plan, &empty, &crate::credential::SuiteEncoder);
            assert_eq!(result.is_ok(), admitted);
        }
    }
}
