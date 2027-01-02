//! The operator table and the effective boolean value of the ZK SPARQL
//! specification, written apart from the crate. The engine reads a missing
//! timezone as an open interval and reports an error for `=` between two
//! kinds of value. It also orders tagged strings and other literals.
#![allow(dead_code)]
use oxrdf::{vocab::xsd, Literal, Term};
use std::{cmp::Ordering, str::FromStr};

#[derive(Clone, PartialEq)]
enum Kind {
    /// Sign, digits before the point and digits after it.
    Exact(bool, String, String),
    Single(f32),
    Double(f64),
    Boolean(bool),
    /// Seconds since the epoch in UTC and the fraction after them.
    Time(i128, String),
    /// The start of the day in UTC.
    Date(i128),
    Text(String),
    Tagged,
    Invalid,
}

fn digits(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit())
}

fn exact(text: &str, integer: bool) -> Option<Kind> {
    let bare = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, part) = bare.split_once('.').unwrap_or((bare, ""));
    let valid = digits(whole) && digits(part) && !(whole.is_empty() && part.is_empty());
    if !valid || (integer && bare.contains('.')) {
        return None;
    }
    let (whole, part) = (whole.trim_start_matches('0'), part.trim_end_matches('0'));
    let negative = text.starts_with('-') && !(whole.is_empty() && part.is_empty());
    Some(Kind::Exact(negative, whole.into(), part.into()))
}

fn real<F: FromStr>(text: &str, of: fn(F) -> Kind, infinite: [F; 3]) -> Option<Kind> {
    let [up, down, nan] = infinite;
    match text {
        "INF" | "+INF" => Some(of(up)),
        "-INF" => Some(of(down)),
        "NaN" => Some(of(nan)),
        _ => {
            let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
            exact(mantissa, false)?;
            exact(exponent, true)?;
            text.parse().ok().map(of)
        }
    }
}

fn day(year: i128, month: i128, day: i128) -> Option<i128> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let february = if leap { 29 } else { 28 };
    let lengths = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let length = *lengths.get(usize::try_from(month - 1).ok()?)?;
    let before: i128 = lengths[..month as usize - 1].iter().sum();
    let past = year - 1;
    let leaps = past.div_euclid(4) - past.div_euclid(100) + past.div_euclid(400);
    (1..=length)
        .contains(&day)
        .then(|| past * 365 + leaps + before + day - 1 - 719_162)
}

fn zone(text: &str) -> Option<(&str, i128, bool)> {
    if let Some(rest) = text.strip_suffix('Z') {
        return Some((rest, 0, true));
    }
    let at = text.len().checked_sub(6)?;
    let Some(offset) = text
        .get(at..)
        .filter(|z| z.starts_with(['+', '-']) && &z[3..4] == ":")
    else {
        return Some((text, 0, false));
    };
    let minutes = offset[1..3].parse::<i128>().ok()? * 60 + offset[4..].parse::<i128>().ok()?;
    let sign = if offset.starts_with('-') { -1 } else { 1 };
    (minutes <= 14 * 60).then_some((&text[..at], sign * minutes * 60, true))
}

fn date(text: &str) -> Option<i128> {
    let bare = text.strip_prefix('-').unwrap_or(text);
    let mut parts = bare.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    let shape =
        y.len() >= 4 && (y.len() == 4 || !y.starts_with('0')) && m.len() == 2 && d.len() == 2;
    if !shape || parts.next().is_some() || ![y, m, d].iter().all(|p| digits(p)) {
        return None;
    }
    let year: i128 = y.parse().ok()?;
    day(
        if bare == text { year } else { -year },
        m.parse().ok()?,
        d.parse().ok()?,
    )
}

fn time(text: &str, stamp: bool) -> Option<Kind> {
    let (local, offset, zoned) = zone(text)?;
    let (left, clock) = local.split_once('T')?;
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, "0"));
    let parts: Vec<i128> = clock
        .split(':')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [h, m, s] = parts[..] else { return None };
    let fraction = fraction.trim_end_matches('0');
    let midnight = h == 24 && m == 0 && s == 0 && fraction.is_empty();
    let valid = clock.len() == 8 && (h < 24 || midnight) && m < 60 && s < 60 && digits(fraction);
    if !valid || (stamp && !zoned) {
        return None;
    }
    let seconds = date(left)? * 86_400 + h * 3600 + m * 60 + s - offset;
    Some(Kind::Time(seconds, fraction.into()))
}

fn kind(l: &Literal) -> Kind {
    let text = l.value();
    if l.language().is_some() {
        return Kind::Tagged;
    }
    let dt = l.datatype();
    let valid = match dt {
        xsd::STRING => {
            let excluded = |c| matches!(c, '\0' | '\u{fffe}' | '\u{ffff}');
            (!text.contains(excluded)).then(|| Kind::Text(text.into()))
        }
        xsd::BOOLEAN => match text {
            "true" | "1" => Some(Kind::Boolean(true)),
            "false" | "0" => Some(Kind::Boolean(false)),
            _ => None,
        },
        // The colon of an offset tells it from the day.
        xsd::DATE => {
            zone(text).and_then(|(d, offset, _)| Some(Kind::Date(date(d)? * 86_400 - offset)))
        }
        xsd::DATE_TIME => time(text, false),
        xsd::DATE_TIME_STAMP => time(text, true),
        xsd::DECIMAL => exact(text, false),
        xsd::FLOAT => real(
            text,
            Kind::Single,
            [f32::INFINITY, f32::NEG_INFINITY, f32::NAN],
        ),
        xsd::DOUBLE => real(
            text,
            Kind::Double,
            [f64::INFINITY, f64::NEG_INFINITY, f64::NAN],
        ),
        _ => {
            let range = |low: i128, high: i128| {
                let value = text.parse::<i128>().ok();
                exact(text, true).filter(|_| value.is_some_and(|v| (low..=high).contains(&v)))
            };
            match dt
                .as_str()
                .strip_prefix("http://www.w3.org/2001/XMLSchema#")
            {
                Some("integer") => exact(text, true),
                Some("int") => range(i32::MIN.into(), i32::MAX.into()),
                Some("byte") => range(-128, 127),
                Some("unsignedByte") => range(0, 255),
                Some("positiveInteger") => range(1, i128::MAX),
                _ => None,
            }
        }
    };
    valid.unwrap_or(Kind::Invalid)
}

fn spelled(k: &Kind) -> String {
    match k {
        Kind::Exact(negative, whole, part) => {
            format!("{}0{whole}.{part}0", if *negative { "-" } else { "" })
        }
        _ => unreachable!("exact number"),
    }
}

fn single(k: &Kind) -> f32 {
    match k {
        Kind::Single(v) => *v,
        Kind::Double(_) => unreachable!("promotion"),
        _ => spelled(k).parse().unwrap(),
    }
}

fn double(k: &Kind) -> f64 {
    match k {
        Kind::Single(v) => f64::from(*v),
        Kind::Double(v) => *v,
        _ => spelled(k).parse().unwrap(),
    }
}

fn magnitude(a: (&str, &str), b: (&str, &str)) -> Ordering {
    (a.0.len(), a.0, a.1).cmp(&(b.0.len(), b.0, b.1))
}

/// `None` when the pair has no common value space. An order of `None` is the
/// one of a NaN.
fn order(a: &Kind, b: &Kind) -> Option<Option<Ordering>> {
    use Kind::*;
    let number = |k: &Kind| matches!(k, Exact(..) | Single(_) | Double(_));
    Some(match (a, b) {
        (Exact(n, w, p), Exact(m, v, q)) => Some(match (n, m) {
            (false, false) => magnitude((w, p), (v, q)),
            (true, true) => magnitude((v, q), (w, p)),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
        }),
        (Double(_), k) | (k, Double(_)) if number(k) => double(a).partial_cmp(&double(b)),
        (Single(_), k) | (k, Single(_)) if number(k) => single(a).partial_cmp(&single(b)),
        (Boolean(x), Boolean(y)) => Some(x.cmp(y)),
        (Date(x), Date(y)) => Some(x.cmp(y)),
        (Time(x, f), Time(y, g)) => Some((x, f).cmp(&(y, g))),
        (Text(x), Text(y)) => Some(x.chars().cmp(y.chars())),
        _ => return None,
    })
}

/// `None` is a type error.
pub fn compare(op: &str, a: &Term, b: &Term) -> Option<bool> {
    if op == "!=" {
        return compare("=", a, b).map(|v| !v);
    }
    let equal = op == "=";
    let (Term::Literal(x), Term::Literal(y)) = (a, b) else {
        return equal.then_some(a == b);
    };
    let (k, l) = (kind(x), kind(y));
    let nan =
        matches!(k, Kind::Single(v) if v.is_nan()) || matches!(k, Kind::Double(v) if v.is_nan());
    if equal && a == b {
        return Some(!nan);
    }
    if let Some(order) = order(&k, &l) {
        return Some(order.is_some_and(|o| match op {
            "=" => o.is_eq(),
            "<" => o.is_lt(),
            "<=" => o.is_le(),
            ">" => o.is_gt(),
            ">=" => o.is_ge(),
            _ => panic!("operator {op}"),
        }));
    }
    (equal && k != Kind::Invalid && l != Kind::Invalid).then_some(false)
}

/// `None` is a type error.
pub fn truth(a: &Term) -> Option<bool> {
    let Term::Literal(l) = a else { return None };
    match kind(l) {
        Kind::Boolean(v) => Some(v),
        Kind::Text(text) => Some(!text.is_empty()),
        Kind::Exact(_, whole, part) => Some(!(whole.is_empty() && part.is_empty())),
        Kind::Single(v) => Some(v != 0.0 && !v.is_nan()),
        Kind::Double(v) => Some(v != 0.0 && !v.is_nan()),
        _ => None,
    }
}

fn member(a: &Term, list: &[Term]) -> Option<bool> {
    let mut failed = false;
    for item in list {
        match compare("=", a, item) {
            Some(true) => return Some(true),
            None => failed = true,
            _ => (),
        }
    }
    (!failed).then_some(false)
}

/// The variables of one solution.
pub type Row = Vec<(&'static str, String)>;

fn atom(text: &str, row: &Row) -> Option<bool> {
    let term = |name: &str| {
        let spelling = match name.strip_prefix('?') {
            Some(v) => &row.iter().find(|(x, _)| *x == v).expect(name).1,
            None => name,
        };
        Term::from_str(spelling).unwrap_or_else(|_| panic!("term {spelling}"))
    };
    if let Some((needle, list)) = text.split_once(" IN (") {
        let (needle, negated) = match needle.strip_suffix(" NOT") {
            Some(needle) => (needle, true),
            None => (needle, false),
        };
        let list = list.strip_suffix(')').expect("list");
        let items: Vec<_> = list.split(", ").map(term).collect();
        return member(&term(needle), &items).map(|v| v != negated);
    }
    for op in ["!=", "<=", ">=", "=", "<", ">"] {
        if let Some((a, b)) = text.split_once(&format!(" {op} ")) {
            return compare(op, &term(a), &term(b));
        }
    }
    truth(&term(text))
}

/// A query with every comparison of terms written `⟦a op b⟧`, `⟦a IN (b)⟧` or
/// `⟦a⟧`. `⟦e ≡ a op b⟧` stands for an expression e with that value. The first result is the query itself. In the second one, for the
/// engine, a table of the rows gives each result: `?s` is the subject of the
/// row, and a comparison without variables needs no row. A variable of a
/// comparison that is not written with `≡` can be unbound.
pub fn split(query: &str, rows: &[(String, Row)]) -> (String, String) {
    let (mut plain, mut table) = (String::new(), String::new());
    let mut rest = query;
    while let Some((before, after)) = rest.split_once('⟦') {
        let (text, after) = after.split_once('⟧').expect("atom");
        for out in [&mut plain, &mut table] {
            out.push_str(before);
        }
        let direct = !text.contains(" ≡ ");
        let (written, text) = text.split_once(" ≡ ").unwrap_or((text, text));
        plain += &format!("({written})");
        let constant = !text.contains('?');
        table += &if constant {
            atom(text, &vec![]).map_or("(1/0)".into(), |v| v.to_string())
        } else {
            let (mut held, mut failed) = (vec!["<urn:none>"], vec!["<urn:none>"]);
            for (subject, row) in rows {
                match atom(text, row) {
                    Some(true) => held.push(subject),
                    None => failed.push(subject),
                    _ => (),
                }
            }
            let (held, failed) = (held.join(", "), failed.join(", "));
            let bound: String = ["?x", "?y"]
                .iter()
                .filter(|v| direct && text.contains(*v))
                .map(|v| format!("!BOUND({v}) || "))
                .collect();
            format!("IF({bound}?s IN ({failed}), 1/0, ?s IN ({held}))")
        };
        rest = after;
    }
    (plain + rest, table + rest)
}
