//! Public range analysis. Join alternatives by union, including through
//! aliases and correlated expressions. Filters never narrow a private domain.
//! Any expression outside the guaranteed representation fails admission.
use super::*;
use ark_bn254::Fr;
use ark_ff::{BigInteger, PrimeField};
use table::{SCALE, TEXT_BYTES};

type Domains = BTreeMap<Var, Domain>;
const UNIT: u128 = SCALE as u128;
const INPUT: u128 = (1 << 96) - 1;
const INTEGER: u128 = i64::MAX as u128 * UNIT;
const OUTPUT: u128 = (1 << 125) - 1;

#[derive(Clone, Copy, Default)]
struct Domain {
    // Maximum scaled magnitude and maximum written fractional digits.
    magnitude: u128,
    // An integer operand may trigger promotion on signed overflow.
    integer: bool,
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
}

// The rounded AVG remainder is strictly below twice the divisor.
// Both it and its complement use fourteen bits in eval::average.
fn average_divisor(count: usize) -> Result<()> {
    require(count <= 1 << 13)
}
fn require(ok: bool) -> Result<()> {
    ok.then_some(()).ok_or(NO)
}
impl Domain {
    fn union(self, b: Self) -> Self {
        Self {
            magnitude: self.magnitude.max(b.magnitude),
            integer: self.integer || b.integer,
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
        }
    }
    fn typed() -> Self {
        Self {
            typed: true,
            ..Self::default()
        }
    }
    fn numeric(magnitude: u128, scale: u32) -> Result<Self> {
        require(magnitude <= OUTPUT && scale <= 18)?;
        Ok(Self {
            magnitude,
            integer: true,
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
            magnitude: INPUT,
            integer: true,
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
        }
    }
    fn short(self) -> Result<()> {
        require(self.text <= TEXT_BYTES && !self.opaque)
    }
    fn order(self) -> Result<()> {
        self.short()?;
        require(self.iri <= 30 && !self.duration)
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
                number.integer = k == Fr::from(table::INT);
                number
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
                    duration: k == Fr::from(table::DURATION),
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
        let old = a.entry(v).or_default();
        *old = old.union(d);
    }
    a
}
struct Analysis<'a>(
    &'a [Term],
    &'a Node,
    u64,
    std::cell::RefCell<&'a mut ResourceReport>,
);
pub(super) fn check(program: &Program, report: &mut ResourceReport) -> Result<usize> {
    let vars = Analysis(
        &program.params,
        &program.root,
        program.profile,
        std::cell::RefCell::new(report),
    )
    .node(&program.root, &Domains::new())?;
    Ok(program
        .output
        .iter()
        .filter(|v| vars.get(v).is_some_and(|d| d.blank))
        .count())
}
impl Analysis<'_> {
    fn bound(&self, name: &str, actual: u128, limit: u128) -> Result<()> {
        if actual > limit {
            self.3
                .borrow_mut()
                .first_failure
                .get_or_insert_with(|| format!("{name} {actual} > {limit}"));
            return Err(NO);
        }
        Ok(())
    }
    fn short(&self, operand: &str, x: Domain) -> Result<()> {
        let bytes = if x.text == usize::MAX { 128 } else { x.text };
        self.bound(operand, bytes as u128, TEXT_BYTES as u128)?;
        x.short()
    }
    fn result(&self, name: &str, m: u128, scale: u32, integer: bool) -> Result<Domain> {
        self.bound(&format!("{name} scaled magnitude"), m, OUTPUT)?;
        self.bound(&format!("{name} fractional digits"), scale as u128, 18)?;
        if integer {
            self.bound(
                &format!("{name} signed integer magnitude"),
                m.div_ceil(UNIT),
                i64::MAX as u128,
            )?;
        }
        let mut d = Domain::numeric(m, scale)?;
        d.integer = integer;
        Ok(d)
    }
    fn input(&self) -> Domain {
        if self.2 == sparq_merkle_suite::columns::SCHEMA {
            Domain::any()
        } else {
            Domain {
                magnitude: (1 << 123) - 1,
                text: 128,
                iri: 256,
                ..Domain::any()
            }
        }
    }
    fn atom(&self, a: &Atom, vars: &Domains) -> Result<Domain> {
        match a {
            Atom::Var(v) => Ok(vars.get(v).copied().unwrap_or_default()),
            Atom::Param(i) => Domain::term(&self.0[*i]),
        }
    }
    fn test(&self, t: &Test, vars: &Domains) -> Result<()> {
        match t {
            Test::Not(t) => self.test(t, vars)?,
            Test::And(a, b) | Test::Or(a, b) => {
                self.test(a, vars)?;
                self.test(b, vars)?;
            }
            Test::Exists(n) => {
                self.node(n, vars)?;
            }
            Test::Compare(c, a, b) => {
                let (left, right) = (self.expr(a, vars)?, self.expr(b, vars)?);
                if !matches!(c, Comparison::Same | Comparison::Eq) {
                    if left.string && right.string {
                        self.short("comparison left text bytes", left)?;
                        self.short("comparison right text bytes", right)?;
                    }
                    require(!left.duration || !right.duration)?;
                }
            }
            Test::Ebv(x) => {
                self.expr(x, vars)?;
            }
            Test::In(x, items) => {
                self.expr(x, vars)?;
                for item in items {
                    self.expr(item, vars)?;
                }
            }
            Test::Bound(_) => (),
        }
        Ok(())
    }
    fn expr(&self, e: &Expr, vars: &Domains) -> Result<Domain> {
        let d = self.domain(e, vars)?;
        self.3.borrow_mut().expressions.push(Width {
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
                Ok(Domain::typed())
            }
            Expr::If(t, a, b) => {
                self.test(t, vars)?;
                Ok(eval(a)?.union(eval(b)?))
            }
            Expr::Plus(a) => eval(a),
            Expr::Math(op, a, b) => {
                let (x, y) = (eval(a)?, eval(b)?);
                let (m, scale) = x.math(*op, y);
                let integer = *op != '/' && x.integer && y.integer;
                if integer {
                    self.bound(
                        &format!("{op} left integer magnitude"),
                        x.magnitude.div_ceil(UNIT),
                        INTEGER / UNIT,
                    )?;
                    self.bound(
                        &format!("{op} right integer magnitude"),
                        y.magnitude.div_ceil(UNIT),
                        INTEGER / UNIT,
                    )?;
                }
                self.result(&format!("{op} result"), m, scale, integer)
            }
            Expr::Coalesce(args) => args
                .iter()
                .try_fold(Domain::default(), |d, a| Ok(d.union(eval(a)?))),
            Expr::Call(f, args) => {
                use Function::*;
                let ds = args.iter().map(eval).collect::<Result<Vec<_>>>()?;
                let x = ds[0];
                match f {
                    IsIri | IsLiteral | IsNumeric | IsBlank => Ok(Domain::typed()),
                    Abs => self.result("ABS", x.magnitude, x.scale, x.integer),
                    Round | Ceil | Floor => {
                        self.result("rounding", x.magnitude.div_ceil(UNIT) * UNIT, 0, x.integer)
                    }
                    Custom(_) => {
                        require(!x.opaque && !x.string)?;
                        self.result("integer cast", x.magnitude.max(UNIT), 0, true)
                    }
                    Seconds => self.result("SECONDS", 60 * UNIT, 3, false),
                    Year | Month | Day | Hours | Minutes => Domain::numeric(9999 * UNIT, 0),
                    Timezone => Ok(Domain {
                        duration: true,
                        ..Domain::typed()
                    }),
                    Tz => Ok(Domain::text(6, false)),
                    Datatype => {
                        require(!x.opaque)?;
                        Ok(Domain::iri(usize::MAX))
                    }
                    Lang => {
                        self.short("LANG input bytes", x)?;
                        Ok(Domain::text(if x.tagged { TEXT_BYTES } else { 0 }, false))
                    }
                    _ => {
                        for (i, d) in ds.iter().enumerate() {
                            self.short(&format!("{f:?} argument {} bytes", i + 1), *d)?;
                        }
                        let mut text = Domain {
                            tagged: x.tagged,
                            ..Domain::text(x.text, x.unicode)
                        };
                        match f {
                            StrLen => return Domain::numeric(TEXT_BYTES as u128 * UNIT, 0),
                            LangMatches | Contains | StrStarts | StrEnds => {
                                return Ok(Domain::typed())
                            }
                            UCase | LCase => require(!x.unicode)?,
                            Str => {
                                require(!x.typed)?;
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
                        self.short(&format!("{f:?} result bytes"), text)?;
                        Ok(text)
                    }
                }
            }
        }
    }
    fn node(&self, n: &Node, outer: &Domains) -> Result<Domains> {
        let child = |a| self.node(a, outer);
        let mut out = Domains::new();
        match &n.op {
            Op::Scan(page, atoms) => {
                let name = match atoms[1] {
                    Atom::Param(i) => match &self.0[i] {
                        Term::NamedNode(i) => i.as_str(),
                        _ => return Err(NO),
                    },
                    _ => "",
                };
                let (mut subject, mut object) = if self.2 != sparq_merkle_suite::columns::SCHEMA {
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
                if table::quantity(name, self.2) {
                    object = Domain::numeric((1 << 123) - 1, 18)?;
                }
                if table::account_iri(name, self.2) {
                    object = Domain::iri(256);
                }
                subject.blank = !table::ground(name)
                    && !table::quantity(name, self.2)
                    && !table::account_iri(name, self.2);
                object.blank = subject.blank
                    && name != table::NAME
                    && name != sparq_merkle_suite::columns::DATE;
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
            }
            Op::Binary(op, a, b) => {
                if matches!(op, Binary::Minus)
                    && a.schema
                        .intersection(&b.schema)
                        .any(|v| outer.contains_key(v))
                {
                    require(
                        a.schema
                            .union(&b.schema)
                            .all(|v| !outer.get(v).is_some_and(|d| d.blank)),
                    )?;
                }
                out = merge(child(a)?, &child(b)?);
                if let Binary::Optional(Some(t)) = op {
                    self.test(t, &merge(out.clone(), outer))?;
                }
            }
            Op::Filter(t, a) => {
                out = child(a)?;
                self.test(t, &merge(out.clone(), outer))?;
            }
            Op::Order(keys, a) => {
                out = child(a)?;
                let vars = merge(out.clone(), outer);
                for (e, _) in keys {
                    // ABS(i64::MIN) promotes to exactly 2^63 in binary64.
                    // Total numeric order compares its exact rational value.
                    // Only a bare rank can discard that datatype distinction.
                    let value = if let Expr::Call(Function::Abs, args) = e {
                        let x = self.expr(&args[0], &vars)?;
                        Domain::numeric(x.magnitude, x.scale)?
                    } else {
                        self.expr(e, &vars)?
                    };
                    if a.subject_page(e)
                        .is_some_and(|page| table::ordered_subject(page, self.2))
                    {
                        continue;
                    }
                    if value.iri > 30 {
                        self.3.borrow_mut().first_failure.get_or_insert_with(|| {
                            format!("private IRI order bytes {} > 30", value.iri.min(256))
                        });
                    } else if value.text > TEXT_BYTES {
                        self.3.borrow_mut().first_failure.get_or_insert_with(|| {
                            format!(
                                "private text order bytes {} > {}",
                                value.text.min(128),
                                TEXT_BYTES
                            )
                        });
                    }
                    value.order()?;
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
            Op::Project(a) => out = self.node(a, &Domains::new())?,
            Op::Slice(start, end, _, a) => {
                out = child(a)?;
                // A single final tuple can label blanks by first occurrence
                // within that tuple. For larger cuts, or a subquery reused in
                // a join, require ground keys to avoid private label choices.
                if end > start
                    && (*start != 0 || *end < a.bound)
                    && !(std::ptr::eq(n, self.1) && end - start == 1)
                {
                    require(
                        n.projection
                            .iter()
                            .all(|v| !out.get(v).is_some_and(|d| d.blank)),
                    )?;
                }
            }
            Op::Distinct(a) | Op::Hide(_, _, a) => out = child(a)?,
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
                out = child(a)?;
                out.insert(*v, self.expr(e, &merge(out.clone(), outer))?);
            }
            Op::Closure(s, o, x, y, zero, _, edge) => {
                let endpoints = self.node(edge, &Domains::new())?;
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
                let vars = child(a)?;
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
                    let d = match &agg.name {
                        F::Count => Domain::numeric(count as u128 * UNIT, 0)?,
                        F::Sum | F::Avg => {
                            let sum = self.result(
                                "aggregate sum",
                                x.magnitude.saturating_mul(count as u128),
                                x.scale,
                                x.integer,
                            )?;
                            if agg.name == F::Avg {
                                average_divisor(count)?;
                                self.result("AVG", x.magnitude, 18, false)?
                            } else {
                                sum
                            }
                        }
                        F::Min | F::Max => {
                            x.order()?;
                            require(!x.blank)?;
                            x
                        }
                        F::Sample => {
                            require(!x.blank)?;
                            x
                        }
                        F::GroupConcat { separator } => {
                            self.short("GROUP_CONCAT input bytes", x)?;
                            require(!x.typed && x.iri == 0)?;
                            let sep = separator.as_deref().unwrap_or(" ");
                            let size = count * x.text + count.saturating_sub(1) * sep.len();
                            self.bound(
                                "GROUP_CONCAT result bytes",
                                size as u128,
                                TEXT_BYTES as u128,
                            )?;
                            Domain::text(size, x.unicode || !sep.is_ascii())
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
    assert!(average_divisor(8192).is_ok());
    assert!(average_divisor(8193).is_err());
}
