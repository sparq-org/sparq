//! Public range analysis. Join alternatives by union, including through
//! aliases and correlated expressions. Filters never narrow a private domain.
//! A conditional plan can discharge specific bounds in the relation instead.
//! The refined domain is valid only downstream of that check.
use super::*;
use ark_bn254::Fr;
use ark_ff::{BigInteger, PrimeField};
use table::{SCALE, TEXT_BYTES};
use Condition::{NoBlankKey, ShortIri, ShortText, TotalRange};

type Domains = BTreeMap<Var, Domain>;
const UNIT: u128 = SCALE as u128;
const INPUT: u128 = (1 << 96) - 1;
pub(super) const OUTPUT_BITS: u32 = 125;
const OUTPUT: u128 = (1 << OUTPUT_BITS) - 1;

// Even before the total check, every signed summand has magnitude at
// most 2^125. A sum over all physical rows, shifted by the output bias,
// stays strictly inside the signed interval of the field.
const _: () =
    assert!(OUTPUT_BITS + (MAX_ROWS + 1).next_power_of_two().ilog2() + 1 < Fr::MODULUS_BIT_SIZE);

// Possible integer values in unscaled units. Decimal magnitude and
// precision remain independent, including for a decimal aggregate
// whose empty case is the integer zero.
#[derive(Clone, Copy)]
struct Integers {
    lo: i128,
    hi: i128,
}
impl Integers {
    const ZERO: Self = Self { lo: 0, hi: 0 };

    fn bounded(magnitude: u128) -> Self {
        let hi = (magnitude / UNIT) as i128;
        Self { lo: -hi, hi }
    }
    fn union(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }
    fn signed(self) -> Option<Self> {
        let lo = self.lo.max(i128::from(i64::MIN));
        let hi = self.hi.min(i128::from(i64::MAX));
        (lo <= hi).then_some(Self { lo, hi })
    }
    fn outside(self) -> bool {
        self.lo < i128::from(i64::MIN) || self.hi > i128::from(i64::MAX)
    }
    fn arithmetic(self, op: char, other: Self) -> Self {
        match op {
            '+' => Self {
                lo: self.lo + other.lo,
                hi: self.hi + other.hi,
            },
            '-' => Self {
                lo: self.lo - other.hi,
                hi: self.hi - other.lo,
            },
            '*' => {
                let ends = [
                    self.lo * other.lo,
                    self.lo * other.hi,
                    self.hi * other.lo,
                    self.hi * other.hi,
                ];
                Self {
                    lo: *ends.iter().min().unwrap(),
                    hi: *ends.iter().max().unwrap(),
                }
            }
            _ => unreachable!(),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Domain {
    // True only with positive evidence of absence. Missing analysis
    // and the default domain must never discharge a tie.
    unbound: bool,
    // Maximum scaled magnitude and maximum written fractional digits.
    magnitude: u128,
    // An integer operand may trigger promotion on signed overflow.
    integer: Option<Integers>,
    // Keep decimal truncation separate from the signed integer interval.
    // Otherwise casting i64::MIN invents a positive endpoint of 2^63.
    decimal: Option<u128>,
    // Nonzero if this expression can return an integral binary64. Track
    // the longest chain of operations since integer overflow.
    promoted: u8,
    boolean: bool,
    scale: u32,
    text: usize,
    string: bool,
    iri: usize,
    blank: bool,
    unicode: bool,
    tagged: bool,
    opaque: bool,
    duration: bool,
    // Can be a literal whose lexical form isn't a string key.
    typed: bool,
    // The bytes of a typed literal that the query spells out. Signed and
    // computed ones have at most 128.
    spelled: usize,
}

// The rounded AVG remainder is strictly below twice the divisor.
// Both it and its complement use fourteen bits in eval::average.
const MAX_AVG_COUNT: usize = 1 << 13;
fn require(ok: bool) -> Result<()> {
    ok.then_some(()).ok_or(NO)
}
impl Domain {
    fn unbound() -> Self {
        Self {
            unbound: true,
            ..Self::default()
        }
    }

    fn union(self, b: Self) -> Self {
        Self {
            unbound: self.unbound && b.unbound,
            magnitude: self.magnitude.max(b.magnitude),
            integer: match (self.integer, b.integer) {
                (Some(x), Some(y)) => Some(x.union(y)),
                (a, b) => a.or(b),
            },
            decimal: self.decimal.max(b.decimal),
            promoted: self.promoted.max(b.promoted),
            boolean: self.boolean || b.boolean,
            scale: self.scale.max(b.scale),
            text: self.text.max(b.text),
            string: self.string || b.string,
            iri: self.iri.max(b.iri),
            blank: self.blank || b.blank,
            unicode: self.unicode || b.unicode,
            tagged: self.tagged || b.tagged,
            opaque: self.opaque || b.opaque,
            duration: self.duration || b.duration,
            typed: self.typed || b.typed,
            spelled: self.spelled.max(b.spelled),
        }
    }
    fn typed() -> Self {
        Self {
            typed: true,
            ..Self::default()
        }
    }
    fn boolean() -> Self {
        Self {
            boolean: true,
            ..Self::typed()
        }
    }
    fn with_decimal(mut self, possible: bool) -> Self {
        self.decimal = possible.then_some(self.magnitude);
        self
    }
    fn in_tier(self) -> Option<Integers> {
        self.integer.and_then(Integers::signed)
    }
    fn decimal_tier(self) -> bool {
        self.decimal.is_some() || self.integer.is_some_and(Integers::outside)
    }
    fn exact_binary64(self) -> bool {
        self.scale == 0 && self.magnitude <= (1 << 53) * UNIT
    }
    fn cast_range(self) -> Option<Integers> {
        [
            self.integer,
            self.decimal.map(Integers::bounded),
            (self.promoted != 0).then(|| Integers::bounded(self.magnitude)),
            self.boolean.then_some(Integers { lo: 0, hi: 1 }),
        ]
        .into_iter()
        .flatten()
        .reduce(Integers::union)
        .and_then(Integers::signed)
    }
    fn numeric(magnitude: u128, scale: u32) -> Result<Self> {
        require(magnitude <= OUTPUT && scale <= 18)?;
        Ok(Self {
            magnitude,
            integer: Some(Integers::bounded(magnitude)),
            decimal: (scale != 0).then_some(magnitude),
            scale,
            ..Self::typed()
        })
    }
    fn text(text: usize, unicode: bool) -> Self {
        Self {
            text,
            unicode,
            string: true,
            ..Self::default()
        }
    }
    fn iri(iri: usize) -> Self {
        Self {
            iri,
            ..Self::default()
        }
    }
    fn any() -> Self {
        Self {
            unbound: false,
            magnitude: INPUT,
            integer: Some(Integers::bounded(INPUT)),
            decimal: Some(INPUT),
            promoted: 0,
            boolean: true,
            scale: 18,
            text: usize::MAX,
            string: true,
            iri: usize::MAX,
            blank: true,
            unicode: true,
            tagged: true,
            opaque: true,
            duration: true,
            typed: true,
            spelled: 0,
        }
    }
    fn term(t: &Term) -> Result<Self> {
        let [_, k, v] = table::encode(t).map_err(|_| NO)?;
        Ok(match t {
            Term::NamedNode(i) => Self::iri(i.as_str().len()),
            Term::Literal(l)
                if l.language().is_some() || l.datatype() == oxrdf::vocab::xsd::STRING =>
            {
                let len = l.value().len().max(l.language().map_or(0, str::len));
                Self {
                    tagged: l.language().is_some(),
                    ..Self::text(len, !l.value().is_ascii())
                }
            }
            Term::Literal(l)
                if [table::INT, table::DEC, table::DEC_ZERO]
                    .iter()
                    .any(|&i| k == Fr::from(i)) =>
            {
                let m = v.min(-v).into_bigint().to_bytes_le();
                let mut number = Self::numeric(
                    u128::from_le_bytes(m[..16].try_into().unwrap()),
                    l.value().split_once('.').map_or(0, |(_, f)| f.len() as u32),
                )?;
                number.integer = (k == Fr::from(table::INT)).then(|| {
                    let n = (number.magnitude / UNIT) as i128;
                    let n = if v > -v { -n } else { n };
                    Integers { lo: n, hi: n }
                });
                number.spelled = l.value().len();
                number.with_decimal(k != Fr::from(table::INT))
            }
            Term::Literal(l) => {
                let opaque = k == Fr::from(table::OTHER);
                require(
                    !opaque
                        || !l
                            .datatype()
                            .as_str()
                            .starts_with("http://www.w3.org/2001/XMLSchema#"),
                )?;
                Self {
                    opaque,
                    boolean: k == Fr::from(table::BOOL),
                    duration: k == Fr::from(table::DURATION),
                    spelled: l.value().len() + l.datatype().as_str().len(),
                    ..Self::typed()
                }
            }
            _ => Self::default(),
        })
    }
    fn math(self, op: char, b: Self) -> (u128, u32) {
        let a = self.magnitude;
        let scale = self.scale.max(b.scale);
        match op {
            '+' | '-' => (a + b.magnitude, scale),
            '*' => {
                // Bound the product using a rounded-up whole factor. The
                // sum of written scales also bounds the engine mantissa.
                let m = a
                    .saturating_mul(b.magnitude.div_ceil(UNIT))
                    .min(b.magnitude.saturating_mul(a.div_ceil(UNIT)));
                (m, self.scale + b.scale)
            }
            '/' => {
                // The smallest nonzero divisor is 10^-scale. This also
                // bounds the shifted dividend for the engine's division.
                (a.saturating_mul(10u128.pow(b.scale)), 18)
            }
            _ => unreachable!(),
        }
    }
}
fn merge(mut a: Domains, b: &Domains) -> Domains {
    for (&v, &d) in b {
        a.entry(v)
            .and_modify(|old| *old = old.union(d))
            .or_insert(d);
    }
    a
}
struct Analysis<'a> {
    params: &'a [Term],
    root: &'a Node,
    profile: u64,
    report: std::cell::RefCell<&'a mut ResourceReport>,
    conditional: bool,
    subject_condition: bool,
}
// What the consumer of this node needs. A projection can hide a sort
// operand without erasing its rank. A predicate can observe its input
// even if the final result is just a count.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    Cardinality,
    Rows,
    Ordered,
}

// Static guarantees used when a released column becomes a VALUES input.
#[derive(Clone, Copy)]
pub(super) struct Column {
    pub blank: bool,
    pub unbound: bool,
    pub unique_key: bool,
    pub bytes: usize,
    pub annotation: usize,
    pub scale: usize,
    pub unicode: bool,
}

impl Domain {
    fn column(self, count: bool) -> Column {
        let text = if self.text == usize::MAX {
            128
        } else {
            self.text
        };
        let iri = if self.iri == usize::MAX {
            256
        } else {
            self.iri
        };
        Column {
            blank: self.blank,
            unbound: self.unbound,
            unique_key: count || (!self.blank && !self.typed && !self.tagged),
            bytes: text
                .max(iri)
                .max(self.spelled)
                .max(if self.typed { 128 } else { 0 }),
            annotation: if self.opaque {
                256
            } else if self.tagged {
                text.max(64)
            } else {
                64
            },
            scale: self.scale as usize,
            unicode: self.unicode || iri > 0,
        }
    }
}

// COUNT emits a canonical integer in the row range. Unlike a signed
// numeric input, two equal counts always have the same RDF spelling.
fn count_column(node: &Node, v: Var) -> bool {
    match &node.op {
        Op::Project(a) | Op::Filter(_, a) => count_column(a, v),
        Op::Extend(out, expr, a) if *out == v => {
            matches!(expr, Expr::Term(Atom::Var(src)) if count_column(a, *src))
        }
        Op::Extend(_, _, a) => count_column(a, v),
        Op::Group(_, aggs, _) => aggs.iter().any(|agg| agg.out == v && agg.name == F::Count),
        _ => false,
    }
}

pub(super) fn check(
    program: &mut Program,
    report: &mut ResourceReport,
    folded: bool,
    conditional: bool,
    subject_condition: bool,
) -> Result<(Vec<bool>, Option<usize>)> {
    let need = if program.names.is_none() && !program.construct() {
        Need::Cardinality
    } else if program.ordered {
        Need::Ordered
    } else {
        Need::Rows
    };
    let analysis = Analysis {
        params: &program.params,
        root: &program.root,
        profile: program.profile,
        report: std::cell::RefCell::new(report),
        conditional,
        subject_condition,
    };
    let mut vars = if folded {
        Domains::new()
    } else {
        analysis.node(&program.root, &Domains::new(), need)?
    };
    if let Some(tail) = &mut program.tail {
        let columns = program
            .output
            .iter()
            .map(|v| {
                vars.get(v)
                    .map(|d| d.column(count_column(&program.root, *v)))
                    .ok_or(NO)
            })
            .collect::<Result<Vec<_>>>()?;
        program.requires_selection |=
            tail.check(&columns, program.limit, &mut analysis.report.borrow_mut())?;
    }
    if program.public_order.is_some() && program.private && program.limit > 1 {
        analysis.ground_columns(
            &program.root,
            &program.output,
            &mut vars,
            "order key may distinguish blank nodes",
        )?;
    }
    let tie = if program.ordered || program.public_order.is_some() {
        let (source, key) = match &program.root.op {
            Op::Slice(_, _, scan, a) => (a.as_ref(), *scan),
            _ => (&program.root, None),
        };
        analysis.complete_order(
            source,
            &vars,
            program.release_scan.or(key),
            Some(program),
            &program.output,
        )?
    } else {
        None
    };
    Ok((
        program
            .output
            .iter()
            .map(|v| vars.get(v).is_some_and(|d| d.blank))
            .collect(),
        tie,
    ))
}
impl Analysis<'_> {
    fn need(&self, condition: Condition) {
        let mut report = self.report.borrow_mut();
        if let Err(i) = report.conditions.binary_search(&condition) {
            report.conditions.insert(i, condition);
        }
    }

    // Mark the input, so the check precedes the cut even when it discards
    // every offending row. The same rule covers a sort of released terms.
    fn ground_columns(
        &self,
        input: &Node,
        projection: &[Var],
        vars: &mut Domains,
        reason: &str,
    ) -> Result<()> {
        let mut check = Vec::new();
        for v in projection {
            if let Some(d) = vars.get_mut(v).filter(|d| d.blank) {
                self.guard(self.conditional, reason)?;
                check.push(*v);
                d.blank = false;
            }
        }
        if !check.is_empty() {
            self.need(NoBlankKey);
            input.ground_columns.set(check).map_err(|_| NO)?;
        }
        Ok(())
    }

    // Every ordered release and every observable cut needs a complete
    // rank on distinct output tuples. A cut cannot consult hidden rows
    // on the verifier. Only a full release can use a visible object.
    fn complete_order(
        &self,
        input: &Node,
        vars: &Domains,
        scan: Option<ScanOrder>,
        release: Option<&Program>,
        projection: &[Var],
    ) -> Result<Option<usize>> {
        let public_sort = release.is_some_and(|p| p.public_order.is_some());
        if let Some(p) = release {
            if p.limit <= 1 || (public_sort && !p.private) {
                // A checked closed SELECT is compared to the original
                // query in full. Its public sort also checks key identity.
                return Ok(None);
            }
            if public_sort && (p.projection.is_some() || p.text.is_some()) {
                // A reversible image ordered by that image alone.
                return Ok(None);
            }
        }
        if input.inline_window() || scan.is_some_and(|k| k.refine || release.is_none()) {
            return Ok(None);
        }
        if release.is_some() {
            if let Some(i) = input.object_column() {
                if vars.get(&projection[i]).is_some_and(|d| !d.blank) {
                    return Ok(Some(i));
                }
            }
        }
        let covered = projection.iter().all(|v| {
            vars.get(v).is_some_and(|d| {
                d.unbound
                    || ((public_sort || input.projects_order_key(*v))
                        && !d.typed
                        && !d.blank
                        && !d.tagged)
            })
        });
        let reason = if release.is_some() {
            "ordered result has no complete tie order"
        } else {
            "slice input order is not determined"
        };
        self.guard(covered, reason)?;
        Ok(None)
    }

    fn bound(&self, name: &str, actual: u128, limit: u128) -> Result<()> {
        if actual > limit {
            self.report
                .borrow_mut()
                .first_failure
                .get_or_insert_with(|| format!("{name} {actual} > {limit}"));
            return Err(NO);
        }
        Ok(())
    }
    fn guard(&self, allowed: bool, reason: &str) -> Result<()> {
        if !allowed {
            self.report
                .borrow_mut()
                .first_failure
                .get_or_insert_with(|| reason.to_owned());
            return Err(NO);
        }
        Ok(())
    }
    fn order(&self, mut x: Domain) -> Result<Domain> {
        let len = if x.iri == usize::MAX {
            sparq_merkle_suite::columns::WIDE_IRI_BYTES
        } else {
            x.iri
        };
        if len > 30 {
            if !self.conditional {
                self.bound("private IRI order bytes", len as u128, 30)?;
            }
            self.need(ShortIri);
            x.iri = 30;
        }
        let x = self.short("private text order bytes", x)?;
        self.guard(!x.duration, "private order key may contain a duration")?;
        Ok(x)
    }
    fn average_divisor(&self, count: usize) -> Result<()> {
        self.bound("AVG divisor", count as u128, MAX_AVG_COUNT as u128)
    }
    fn choice(&self, agg: &Aggregate, mut x: Domain) -> Result<Domain> {
        if x.blank {
            self.guard(
                self.conditional,
                "aggregate choice may contain a blank node",
            )?;
            self.need(NoBlankKey);
            agg.condition.set(NoBlankKey).map_err(|_| NO)?;
            x.blank = false;
        }
        Ok(x)
    }
    fn short(&self, operand: &str, mut x: Domain) -> Result<Domain> {
        if x.text > TEXT_BYTES || x.opaque {
            if !self.conditional {
                let bytes = if x.text == usize::MAX { 128 } else { x.text };
                self.bound(operand, bytes as u128, TEXT_BYTES as u128)?;
                self.guard(!x.opaque, "text operand may contain an opaque literal")?;
            }
            self.need(ShortText);
            x.text = x.text.min(TEXT_BYTES);
            x.opaque = false;
        }
        Ok(x)
    }
    fn signed(&self, name: &str, x: Integers) -> Result<()> {
        self.bound(
            &format!("{name} positive integer magnitude"),
            x.hi.max(0) as u128,
            i64::MAX as u128,
        )?;
        self.bound(
            &format!("{name} negative integer magnitude"),
            x.lo.min(0).unsigned_abs(),
            i64::MIN.unsigned_abs() as u128,
        )
    }
    fn result(&self, name: &str, m: u128, scale: u32, integer: Option<Integers>) -> Result<Domain> {
        self.bound(&format!("{name} scaled magnitude"), m, OUTPUT)?;
        self.bound(&format!("{name} fractional digits"), scale as u128, 18)?;
        if let Some(range) = integer {
            self.signed(name, range)?;
        }
        let mut d = Domain::numeric(m, scale)?;
        d.integer = integer;
        Ok(d)
    }
    fn input(&self) -> Domain {
        if self.profile == sparq_merkle_suite::columns::SCHEMA {
            Domain::any()
        } else {
            Domain {
                magnitude: (1 << 123) - 1,
                integer: Some(Integers::bounded((1 << 123) - 1)),
                decimal: Some((1 << 123) - 1),
                text: 128,
                iri: 256,
                ..Domain::any()
            }
        }
    }
    fn atom(&self, a: &Atom, vars: &Domains) -> Result<Domain> {
        match a {
            Atom::Var(v) => Ok(vars.get(v).copied().unwrap_or_default()),
            Atom::Param(i) => Domain::term(&self.params[*i]),
        }
    }
    fn compatible(&self, left: Domain, right: Domain) -> Result<()> {
        self.guard(
            (left.promoted == 0 || right.exact_binary64())
                && (right.promoted == 0 || left.exact_binary64()),
            "binary64 promotion requires an exactly representable integral peer",
        )
    }
    fn test(&self, t: &Test, vars: &Domains) -> Result<()> {
        match t {
            Test::Not(t) => self.test(t, vars)?,
            Test::And(a, b) | Test::Or(a, b) => {
                self.test(a, vars)?;
                self.test(b, vars)?;
            }
            Test::Exists(n) => {
                self.node(n, vars, Need::Cardinality)?;
            }
            Test::Compare(c, a, b, check_opaque) => {
                let (left, right) = (self.expr(a, vars)?, self.expr(b, vars)?);
                if !matches!(c, Comparison::Same) {
                    self.compatible(left, right)?;
                }
                if !matches!(c, Comparison::Same | Comparison::Eq) {
                    if left.string && right.string {
                        self.short("comparison left text bytes", left)?;
                        self.short("comparison right text bytes", right)?;
                        if left.opaque || right.opaque {
                            check_opaque.set(()).map_err(|_| NO)?;
                        }
                    }
                    self.guard(
                        !left.duration || !right.duration,
                        "comparison may order two durations",
                    )?;
                }
            }
            Test::Ebv(x) => {
                self.expr(x, vars)?;
            }
            Test::In(x, items) => {
                let left = self.expr(x, vars)?;
                for item in items {
                    self.compatible(left, self.expr(item, vars)?)?;
                }
            }
            Test::Bound(_) => (),
        }
        Ok(())
    }
    fn expr(&self, e: &Expr, vars: &Domains) -> Result<Domain> {
        let d = self.domain(e, vars)?;
        self.report.borrow_mut().expressions.push(Width {
            encoding: WidthEncoding::Term,
            magnitude_scaled: d.magnitude,
            fractional_digits: d.scale,
            lexical_bytes: if d.text == usize::MAX { 128 } else { d.text },
            iri_bytes: if d.iri == usize::MAX { 256 } else { d.iri },
        });
        Ok(d)
    }
    fn domain(&self, e: &Expr, vars: &Domains) -> Result<Domain> {
        let eval = |x| self.expr(x, vars);
        match e {
            Expr::Term(a) => self.atom(a, vars),
            Expr::Truth(t) => {
                self.test(t, vars)?;
                Ok(Domain::boolean())
            }
            Expr::If(t, a, b) => {
                self.test(t, vars)?;
                Ok(eval(a)?.union(eval(b)?))
            }
            Expr::Plus(a) => eval(a),
            Expr::Math(op, a, b, fixed) => {
                let (x, y) = (eval(a)?, eval(b)?);
                let mut promoted = x.promoted.max(y.promoted);
                if promoted != 0 {
                    self.guard(
                        matches!(op, '+' | '-') && promoted < 32,
                        "unsupported arithmetic on a promoted binary64",
                    )?;
                    self.compatible(x, y)?;
                    promoted += 1;
                }
                // The engine parses integer spellings outside i64 into
                // scale-zero decimals. Only pairs inside i64 can overflow
                // to a double. Each such endpoint product fits i128.
                let integer = match (op, x.in_tier(), y.in_tier()) {
                    ('/', _, _) => None,
                    (_, Some(a), Some(b)) => {
                        let range = a.arithmetic(*op, b);
                        if range.outside() {
                            promoted = promoted.max(1);
                        }
                        range.signed()
                    }
                    _ => None,
                };
                let (mut m, scale) = x.math(*op, y);
                if promoted != 0 {
                    // Each of the two integral conversions and one binary
                    // operation incurs relative error <= 2^-53. For sums
                    // use the sum of magnitudes, including cancellation.
                    // Even 2^-50 of OUTPUT / UNIT is below 65536. Overflow
                    // starts near 2^63. At most 31 additions of at most
                    // 2^53 cannot reach zero (including negative zero).
                    m = m.saturating_add(65536 * UNIT);
                }
                let mut d = self
                    .result(&format!("{op} result"), m, scale, integer)?
                    .with_decimal(*op == '/' || x.decimal_tier() || y.decimal_tier());
                d.promoted = promoted;
                let in_range = promoted == 0
                    && !x.integer.is_some_and(Integers::outside)
                    && !y.integer.is_some_and(Integers::outside);
                require(*fixed.get_or_init(|| in_range) == in_range)?;
                Ok(d)
            }
            Expr::Coalesce(args) => args
                .iter()
                .try_fold(Domain::default(), |d, a| Ok(d.union(eval(a)?))),
            Expr::Call(f, args) => {
                use Function::*;
                let mut ds = args.iter().map(eval).collect::<Result<Vec<_>>>()?;
                let x = ds[0];
                match f {
                    IsIri | IsLiteral | IsNumeric | IsBlank => Ok(Domain::boolean()),
                    Abs | Round | Ceil | Floor => {
                        let mut d = if *f == Abs {
                            let range = x.in_tier().and_then(|r| {
                                Integers {
                                    lo: 0,
                                    hi: r.lo.abs().max(r.hi.abs()),
                                }
                                .signed()
                            });
                            self.result("ABS", x.magnitude, x.scale, range)?
                        } else {
                            self.result(
                                "rounding",
                                x.magnitude.div_ceil(UNIT) * UNIT,
                                0,
                                x.in_tier(),
                            )?
                        }
                        .with_decimal(x.decimal_tier());
                        let min = x.in_tier().is_some_and(|r| r.lo == i128::from(i64::MIN));
                        d.promoted = x.promoted.max(u8::from(*f == Abs && min));
                        Ok(d)
                    }
                    Custom(dt) => {
                        self.guard(
                            !x.opaque && !x.string,
                            "numeric cast input may be a string or opaque literal",
                        )?;
                        if dt.as_str().ends_with("#boolean") {
                            return Ok(Domain::boolean());
                        }
                        let range = x.cast_range();
                        let magnitude = range
                            .map_or(0, |r| r.lo.unsigned_abs().max(r.hi.unsigned_abs()) * UNIT);
                        self.result("integer cast", magnitude, 0, range)
                    }
                    Seconds => self.result("SECONDS", 60 * UNIT, 3, None),
                    Year | Month | Day | Hours | Minutes => Domain::numeric(9999 * UNIT, 0),
                    Timezone => Ok(Domain {
                        duration: true,
                        ..Domain::typed()
                    }),
                    Tz => Ok(Domain::text(6, false)),
                    Datatype => {
                        self.guard(!x.opaque, "DATATYPE input may contain an opaque literal")?;
                        Ok(Domain::iri(usize::MAX))
                    }
                    Lang => {
                        self.short("LANG input bytes", x)?;
                        Ok(Domain::text(if x.tagged { TEXT_BYTES } else { 0 }, false))
                    }
                    _ => {
                        for (i, d) in ds.iter_mut().enumerate() {
                            // SUBSTR reads its indices as integers only.
                            if i != 0 && *f == SubStr {
                                require(d.text <= TEXT_BYTES && !d.opaque)?;
                            }
                            *d = self.short(&format!("{f:?} argument {} bytes", i + 1), *d)?;
                        }
                        let x = ds[0];
                        let mut text = Domain {
                            tagged: x.tagged,
                            ..Domain::text(x.text, x.unicode)
                        };
                        match f {
                            StrLen => return Domain::numeric(TEXT_BYTES as u128 * UNIT, 0),
                            LangMatches | Contains | StrStarts | StrEnds => {
                                return Ok(Domain::boolean())
                            }
                            UCase | LCase => {
                                self.guard(!x.unicode, "private case mapping may require Unicode")?
                            }
                            Str => {
                                self.guard(!x.typed, "STR input may contain a typed literal")?;
                                text = Domain::text(x.text.max(x.iri), x.unicode || x.iri > 0);
                            }
                            StrLang => text.tagged = true,
                            EncodeForUri => text = Domain::text(x.text * 3, false),
                            Concat => {
                                text.text = ds.iter().map(|d| d.text).sum();
                                text.unicode = ds.iter().any(|d| d.unicode);
                            }
                            Replace | SubStr | StrBefore | StrAfter => (),
                            _ => return Err(NO),
                        }
                        self.short(&format!("{f:?} result bytes"), text)
                    }
                }
            }
        }
    }
    fn node(&self, n: &Node, outer: &Domains, need: Need) -> Result<Domains> {
        let child = |a| self.node(a, outer, Need::Rows);
        let ranked = |a| {
            let input = if need == Need::Ordered {
                Need::Ordered
            } else {
                Need::Rows
            };
            self.node(a, outer, input)
        };
        let mut out = Domains::new();
        match &n.op {
            Op::Scan(page, atoms) => {
                let name = match atoms[1] {
                    Atom::Param(i) => match &self.params[i] {
                        Term::NamedNode(i) => i.as_str(),
                        _ => return Err(NO),
                    },
                    _ => "",
                };
                let wide = self.profile != sparq_merkle_suite::columns::SCHEMA;
                let (mut subject, mut object) = if wide {
                    (
                        Domain::iri(256),
                        if name == table::NAME {
                            Domain::text(128, true)
                        } else {
                            self.input()
                        },
                    )
                } else {
                    match table::text_limit(name) {
                        Some(len) if *page != 0 && name != table::NAME => (
                            Domain::iri(30),
                            Domain {
                                text: len,
                                iri: 30,
                                opaque: false,
                                duration: false,
                                ..Domain::any()
                            },
                        ),
                        Some(len) => (Domain::iri(usize::MAX), Domain::text(len, true)),
                        None => (Domain::iri(usize::MAX), Domain::any()),
                    }
                };
                if name == sparq_merkle_suite::columns::DATE {
                    object = Domain::typed();
                }
                if table::quantity(name, self.profile) {
                    object = Domain::numeric((1 << 123) - 1, 18)?;
                }
                if table::account_iri(name, self.profile) {
                    object = Domain::iri(256);
                }
                (subject.blank, object.blank) = scan_blanks(name, self.profile);
                for (a, d) in atoms.iter().zip([subject, Domain::iri(usize::MAX), object]) {
                    if let Atom::Var(v) = a {
                        out.insert(*v, d);
                    }
                }
            }
            Op::Values(rows) => {
                for (v, a) in rows.iter().flatten() {
                    let d = out.entry(*v).or_default();
                    *d = d.union(self.atom(a, outer)?);
                }
                // No supplied cell in any row, including an empty table.
                for v in &n.schema {
                    out.entry(*v).or_insert_with(Domain::unbound);
                }
            }
            Op::Binary(op, a, b) => {
                if matches!(op, Binary::Minus)
                    && a.schema
                        .intersection(&b.schema)
                        .any(|v| outer.contains_key(v))
                {
                    self.guard(
                        a.schema
                            .union(&b.schema)
                            .all(|v| !outer.get(v).is_some_and(|d| d.blank)),
                        "correlated MINUS may capture a blank node",
                    )?;
                }
                out = merge(child(a)?, &child(b)?);
                if let Binary::Optional(Some(t)) = op {
                    self.test(t, &merge(out.clone(), outer))?;
                }
            }
            Op::Filter(t, a) => {
                out = ranked(a)?;
                self.test(t, &merge(out.clone(), outer))?;
            }
            Op::Order(keys, a) => {
                out = child(a)?;
                let vars = merge(out.clone(), outer);
                for (e, _) in keys {
                    let mut value = self.expr(e, &vars)?;
                    // The circuit encodes the blank family but no private
                    // lexical labels. Check even keys hidden by projection.
                    if need == Need::Ordered && a.live > 1 && value.blank {
                        self.guard(self.conditional, "order key may distinguish blank nodes")?;
                        self.need(NoBlankKey);
                        a.ground_order.get_or_init(|| ());
                        value.blank = false;
                    }
                    // Nothing to declare for these keys, see `compile_once`.
                    if !self.subject_condition
                        && a.subject_page(e)
                            .is_some_and(|page| table::ordered_subject(page, self.profile))
                    {
                        continue;
                    }
                    let checked = self.order(value)?;
                    if self.conditional {
                        if let Expr::Term(Atom::Var(v)) = e {
                            for (&column, d) in &mut out {
                                if !a.same_order_operand(*v, column) {
                                    continue;
                                }
                                d.blank &= checked.blank;
                                d.text = d.text.min(checked.text);
                                d.iri = d.iri.min(checked.iri);
                                d.opaque = false;
                            }
                        }
                    }
                }
            }
            Op::Graph(atom, a) => {
                out = child(a)?;
                if let Atom::Var(v) = atom {
                    out.insert(
                        *v,
                        Domain {
                            blank: true,
                            ..Domain::iri(usize::MAX)
                        },
                    );
                }
            }
            Op::Project(a) => {
                out = self.node(a, &Domains::new(), need)?;
                for v in n.schema.difference(&a.schema) {
                    out.insert(*v, Domain::unbound());
                }
            }
            Op::Slice(start, end, scan_order, a) => {
                // Independently validate the consumer before accepting a
                // matrix that discards row identities.
                if matches!(
                    n.multiplicity,
                    Multiplicity::Window {
                        count_only: true,
                        ..
                    }
                ) {
                    self.guard(need == Need::Cardinality, "slice requires row identities")?;
                }
                let cut = end > start && *start < a.live && (*start != 0 || *end < a.live);
                let chooses = cut && need != Need::Cardinality;
                out = self.node(a, outer, if chooses { Need::Ordered } else { need })?;
                // A single final tuple can label blanks by first occurrence
                // within that tuple. For larger cuts, or a subquery reused in
                // a join, require ground keys to avoid private label choices.
                if need != Need::Cardinality
                    && end > start
                    && (*start != 0 || *end < a.bound)
                    && !(std::ptr::eq(n, self.root) && end - start == 1)
                {
                    self.ground_columns(
                        a,
                        &n.projection,
                        &mut out,
                        "slice key may contain a blank node",
                    )?;
                }
                // A cut is observable only if it can separate occurrences.
                // A direct key over an IRI or plain string identifies the
                // original term. Numeric or temporal value equality cannot.
                if chooses {
                    self.complete_order(a, &out, *scan_order, None, &n.projection)?;
                    // A deterministic private first member can still expose
                    // the absence of earlier members in an unordered bag.
                    if !matches!(
                        n.multiplicity,
                        Multiplicity::Window {
                            public_input: true,
                            ..
                        }
                    ) {
                        if let Err(reason) = a.row_order(self.params, self.profile) {
                            self.guard(false, reason)?;
                        }
                    }
                }
            }
            Op::Distinct(_, a) => out = ranked(a)?,
            Op::Hide(_, _, a) => out = child(a)?,
            Op::Construct(items, a) => {
                let vars = child(a)?;
                for item in items {
                    for (i, part) in item.iter().enumerate() {
                        let blank = match part {
                            Template::Fresh(_) => true,
                            Template::Value(x) => self.atom(x, &vars)?.blank,
                        };
                        out.entry(i).or_default().blank |= blank;
                    }
                }
            }
            Op::Extend(v, e, a) => {
                out = if matches!(e, Expr::Term(Atom::Var(_))) {
                    self.node(a, outer, need)?
                } else {
                    ranked(a)?
                };
                out.insert(*v, self.expr(e, &merge(out.clone(), outer))?);
            }
            Op::Closure(s, o, x, y, zero, _, edge) => {
                let endpoints = self.node(edge, &Domains::new(), Need::Rows)?;
                // A nonempty path starts and ends on actual edge rows.
                // At depth zero either the fixed endpoint or any node
                // in the active graph can additionally occur on both sides.
                let identity = if !zero {
                    Domain::default()
                } else if s.variable().is_none() {
                    self.atom(s, outer)?
                } else if o.variable().is_none() {
                    self.atom(o, outer)?
                } else {
                    self.input()
                        .union(self.atom(s, outer)?)
                        .union(self.atom(o, outer)?)
                };
                for (atom, endpoint) in [(s, x), (o, y)] {
                    if let Some(v) = atom.variable() {
                        let edge_domain = endpoints
                            .get(endpoint)
                            .copied()
                            .unwrap_or_else(|| self.input());
                        let d = out.entry(v).or_default();
                        *d = d.union(identity).union(edge_domain);
                    }
                }
            }
            Op::Group(keys, aggs, a) => {
                let counts = keys.is_empty()
                    && !aggs.is_empty()
                    && aggs
                        .iter()
                        .all(|agg| agg.name == F::Count && agg.arg.is_none() && !agg.distinct);
                let vars = if counts {
                    self.node(a, outer, Need::Cardinality)?
                } else {
                    child(a)?
                };
                for v in keys {
                    out.insert(*v, vars.get(v).copied().unwrap_or_default());
                }
                let count = a.live;
                for agg in aggs {
                    let x = agg
                        .arg
                        .as_ref()
                        .map(|e| self.expr(e, &vars))
                        .transpose()?
                        .unwrap_or_default();
                    let single_choice = || {
                        a.live <= 1
                            || matches!(&agg.arg, Some(Expr::Term(Atom::Param(_))))
                            || matches!(&agg.arg, Some(Expr::Term(Atom::Var(v))) if keys.contains(v))
                    };
                    let d = match &agg.name {
                        F::Count => Domain::numeric(count as u128 * UNIT, 0)?,
                        F::Sum | F::Avg => {
                            self.guard(
                                x.promoted == 0,
                                "aggregate may consume a promoted binary64",
                            )?;
                            // An empty group, and AVG over a wholly unbound one,
                            // gives integer zero, even for decimal inputs.
                            let range = x.integer.unwrap_or(Integers::ZERO).union(Integers::ZERO);
                            let mut integers = Integers {
                                lo: range.lo * count as i128,
                                hi: range.hi * count as i128,
                            };
                            let mut magnitude = x.magnitude.saturating_mul(count as u128);
                            if self.conditional && (magnitude > OUTPUT || integers.outside()) {
                                self.need(TotalRange);
                                agg.condition.set(TotalRange).map_err(|_| NO)?;
                                integers = integers.signed().ok_or(NO)?;
                                magnitude = magnitude.min(OUTPUT);
                                if x.decimal.is_none() {
                                    magnitude = magnitude.min(
                                        integers.lo.unsigned_abs().max(integers.hi.unsigned_abs())
                                            * UNIT,
                                    );
                                }
                            }
                            let sum = self.result(
                                &format!("{:?} sum ({} rows × {})", agg.name, count, x.magnitude),
                                magnitude,
                                x.scale,
                                Some(integers),
                            )?;
                            if agg.name == F::Avg {
                                self.average_divisor(count)?;
                                self.result("AVG", x.magnitude, 18, Some(Integers::ZERO))?
                            } else {
                                sum.with_decimal(x.decimal_tier())
                            }
                        }
                        F::Min | F::Max => {
                            self.guard(
                                x.promoted == 0,
                                "aggregate may consume a promoted binary64",
                            )?;
                            self.choice(agg, self.order(x)?)?
                        }
                        F::Sample => {
                            let x = self.choice(agg, x)?;
                            self.guard(
                                single_choice() || agg.public_sample,
                                "SAMPLE may distinguish private members",
                            )?;
                            x
                        }
                        F::GroupConcat { separator } => {
                            let x = self.short("GROUP_CONCAT input bytes", x)?;
                            self.guard(
                                !x.typed && x.iri == 0,
                                "GROUP_CONCAT requires string arguments",
                            )?;
                            let sep = separator.as_deref().unwrap_or(" ");
                            let size = count * x.text + count.saturating_sub(1) * sep.len();
                            let result = self.short(
                                "GROUP_CONCAT result bytes",
                                Domain::text(size, x.unicode || !sep.is_ascii()),
                            )?;
                            self.guard(
                                single_choice() || a.inline_order(),
                                "GROUP_CONCAT input order is not determined",
                            )?;
                            result
                        }
                        _ => return Err(NO),
                    };
                    out.insert(agg.out, d);
                }
            }
        }
        out.retain(|v, _| n.schema.contains(v));
        Ok(out)
    }
}

#[test]
fn divisor_at_the_remainder_boundary() {
    let mut report = ResourceReport::default();
    let program = Program::compile(
        "SELECT ?x { VALUES ?x { 1 } }",
        1,
        1,
        sparq_merkle_suite::columns::SCHEMA,
        &mut report,
    )
    .unwrap();
    let analysis = Analysis {
        params: &program.params,
        root: &program.root,
        profile: program.profile,
        report: std::cell::RefCell::new(&mut report),
        conditional: false,
        subject_condition: false,
    };
    assert!(analysis.average_divisor(8192).is_ok());
    assert!(analysis.average_divisor(8193).is_err());
    assert_eq!(
        report.first_failure.as_deref(),
        Some("AVG divisor 8193 > 8192")
    );
}

#[test]
fn a_missing_domain_cannot_establish_tie_order() {
    let mut report = ResourceReport::default();
    let program = Program::compile(
        "SELECT ?x { ?s <urn:payments:p> ?x }",
        1,
        64,
        sparq_merkle_suite::columns::NUMERIC_SCHEMA,
        &mut report,
    )
    .unwrap();
    let analysis = Analysis {
        params: &program.params,
        root: &program.root,
        profile: program.profile,
        report: std::cell::RefCell::new(&mut report),
        conditional: false,
        subject_condition: false,
    };
    assert!(!program.output.is_empty());
    assert!(analysis
        .complete_order(&program.root, &Domains::new(), None, None, &program.output)
        .is_err());
    assert_eq!(
        report.first_failure.as_deref(),
        Some("slice input order is not determined")
    );
}
