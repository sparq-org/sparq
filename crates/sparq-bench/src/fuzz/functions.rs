//! Random expressions over the SPARQL function library (#8086).
//!
//! `gen_query` hands a share of the `strfn`, `bind`, `typed` and `aggregate` seeds to
//! [`query`]. An expression is built from the kinds of value its functions take, so most
//! calls answer; the rest check that an error stays an error (an unbound `?r`).
//!
//! **Every expression has one answer.** The specifications leave some results open, and the
//! references are wrong about others. Such calls are left out here, with the reason:
//!
//! | Not generated | Why |
//! |---|---|
//! | a division that has no end, unless it is rounded to an integer | the number of digits is implementation-defined |
//! | `STR` of a computed number | `3` and `3.0` are both decimals, and `STR` shows which one an engine wrote |
//! | `=`, `IN` between a number and a string, or a plain and a tagged string | Oxigraph answers false, or Jena an error (`cross-family-eq-type-error`) |
//! | `ROUND` of a double that is infinite or NaN | Jena rounds through a 64-bit integer |
//! | `ROUND` of a negative decimal that is no multiple of a half | Oxigraph gives -1 for -1.51 |
//! | a decimal times or divided by a decimal, when one side is zero | an error in Oxigraph |
//! | a cast of a large double to an exact type | Oxigraph gives 8449 for 8450 |
//! | `DATATYPE` of a rounded `xsd:int` | Jena keeps `xsd:int`, the others give `xsd:integer` |
//! | `SUBSTR` from before the first character, or with a negative length | an error in Oxigraph |
//! | `REGEX` without flags, the flags `q` and `x` | Jena (`jena-regex-omitted-flags`) |
//! | a letter or digit right after `$1` in `REPLACE`, `\$`, `\\` | Oxigraph takes `$1c` as the name of a group |
//! | a pattern that matches the empty string in `REPLACE` | an error in XPath, not in the engines |
//! | `YEAR` and the like of an `xsd:date` | an error in SPARQL 1.1, an extension in both references |
//! | `TZ` that shows `+00:00` | Oxigraph stores it as `Z` |
//! | `LANG` that shows a region | Jena writes `en-GB`, the others `en-gb` |
//! | `isNumeric("2 "^^xsd:integer)` | true in Jena, and ill-typed in RDF 1.1 |
//! | an ill-typed literal as a condition | false in SPARQL 1.1 §17.2.2, an error in Jena |
//! | a cast of `" 12 "` or `"inf"` | an error in both references for the first, INF in Oxigraph for the second |
//! | a relative IRI, or a language tag with a space | Jena resolves the first, and stops at the second |
//! | an error as a member of an aggregate | Oxigraph leaves the whole aggregate unbound |
//! | `%` as the separator of `GROUP_CONCAT` | Jena stops with an error |
//! | integers beyond 64 bits in arithmetic | sparq and Oxigraph have a bounded range |

use super::Rng;

/// Pieces of the `ex:text` strings: both cases, characters of two, three and four bytes, one
/// that grows in upper case, and everything that a query, Turtle or a URI has to escape.
const PIECES: &[&str] = &[
    "a", "b", "ab", "A", "B", "é", "É", "ß", "日本", "😀", " ", "-", ".", "/", "?", "&", "%", "+",
    "$", "\\", "\"", "'", "1", "2",
];

/// `None` when this seed keeps one of the older shapes of `gen_query`. Other categories draw
/// nothing here, so the seeds that `case` pins keep their queries.
pub(super) fn query(rng: &mut Rng, category: &str) -> Option<String> {
    if !matches!(category, "strfn" | "bind" | "typed" | "aggregate") || !rng.chance(2, 3) {
        return None;
    }
    Some(match category {
        "strfn" => match rng.below(7) {
            0 | 1 => place(rng, TEXT, Kind::Text),
            2 | 3 => place(rng, TEXT, Kind::Plain),
            4 => place(rng, TEXT, Kind::Bool),
            5 => new_terms(rng),
            _ => directions(rng),
        },
        "bind" => match rng.below(6) {
            0 => place(rng, NUMBER, Kind::Decimal),
            1 => place(rng, NUMBER, Kind::Integer),
            2 => place(rng, NUMBER, Kind::Bool),
            3 => mixed(rng),
            4 => list(rng),
            _ => triple_terms(rng),
        },
        "typed" => match rng.below(10) {
            0..=3 => dates(rng),
            4 | 5 => casts(rng),
            6 | 7 => doubles(rng),
            8 => booleans(rng),
            _ => fresh_values(),
        },
        _ => aggregate(rng),
    })
}

/// `ex:text`: a string of up to five pieces, often with a language tag.
pub(super) fn text_triples(rng: &mut Rng, subject: &str) -> String {
    let mut out = String::new();
    for _ in 0..[0, 1, 1, 2][rng.below(4) as usize] {
        let string = literal(rng, 5);
        let tag = ["", "", "@en", "@fr", "@en-gb"][rng.below(5) as usize];
        out.push_str(&format!("{subject} ex:text {string}{tag} .\n"));
    }
    out
}

fn literal(rng: &mut Rng, most: u64) -> String {
    let text: String = (0..rng.below(most + 1))
        .map(|_| pick(rng, PIECES))
        .collect();
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn pick<'a>(rng: &mut Rng, from: &[&'a str]) -> &'a str {
    from[rng.below(from.len() as u64) as usize]
}

/// What an expression gives, when it is not an error.
#[derive(Clone, Copy)]
enum Kind {
    /// A string, with or without a language tag.
    Text,
    /// A string without a tag.
    Plain,
    Integer,
    Decimal,
    Bool,
}

/// A pattern that binds `?s`, and the variables that expressions over it may read.
#[derive(Clone, Copy)]
struct Source {
    pattern: &'static str,
    /// The same, with rows that leave the value unbound.
    optional: &'static str,
    text: Option<&'static str>,
    integer: Option<&'static str>,
}

const TEXT: Source = Source {
    pattern: "?s ex:text ?t",
    optional: "?s ex:name ?n OPTIONAL { ?s ex:text ?t }",
    text: Some("?t"),
    integer: None,
};
const NUMBER: Source = Source {
    pattern: "?s ex:age ?a",
    optional: "?s ex:name ?n OPTIONAL { ?s ex:age ?a }",
    text: None,
    integer: Some("?a"),
};

/// An expression of the kind, at a random place in the query: engines evaluate a projection,
/// a `BIND`, a `FILTER` and an argument of `COALESCE` in different ways.
fn place(rng: &mut Rng, from: Source, kind: Kind) -> String {
    let e = expression(rng, from, kind, 2);
    let pattern = if rng.chance(1, 4) {
        from.optional
    } else {
        from.pattern
    };
    match rng.below(5) {
        0 => format!("SELECT ?s ({e} AS ?r) WHERE {{ {pattern} }}"),
        1 => {
            let other = expression(rng, from, kind, 1);
            select(&format!(
                "{pattern} BIND(COALESCE({e}, {other}, \"none\") AS ?r)"
            ))
        }
        2 => {
            let condition = match kind {
                Kind::Bool => e,
                Kind::Text | Kind::Plain => format!("STRLEN({e}) > {}", rng.below(4)),
                Kind::Integer | Kind::Decimal => format!("{e} > {}", rng.below(60)),
            };
            select(&format!("{pattern} FILTER({condition})"))
        }
        3 => {
            // The value is used twice, by a second BIND.
            let again = match kind {
                Kind::Bool => "!?r",
                Kind::Text | Kind::Plain => "STRLEN(?r)",
                Kind::Integer | Kind::Decimal => "?r + 1",
            };
            select(&format!("{pattern} BIND({e} AS ?r) BIND({again} AS ?q)"))
        }
        _ => select(&format!("{pattern} BIND({e} AS ?r)")),
    }
}

fn select(body: &str) -> String {
    format!("SELECT * WHERE {{ {body} }}")
}

fn expression(rng: &mut Rng, from: Source, kind: Kind, depth: u8) -> String {
    match kind {
        Kind::Text => text(rng, from, depth),
        Kind::Plain => plain(rng, from, depth),
        Kind::Integer => integer(rng, from, depth),
        Kind::Decimal => decimal(rng, from, depth),
        Kind::Bool => boolean(rng, from, depth),
    }
}

fn text(rng: &mut Rng, from: Source, depth: u8) -> String {
    if depth == 0 || rng.chance(1, 8) {
        return match from.text {
            Some(var) if rng.chance(7, 8) => var.into(),
            _ => {
                let tag = pick(rng, &["", "@en"]);
                format!("{}{tag}", literal(rng, 2))
            }
        };
    }
    let d = depth - 1;
    match rng.below(9) {
        0 => format!("UCASE({})", text(rng, from, d)),
        1 => format!("LCASE({})", text(rng, from, d)),
        2 => format!("SUBSTR({}, {})", text(rng, from, d), 1 + rng.below(4)),
        3 => {
            let (start, length) = (1 + rng.below(3), rng.below(4));
            format!("SUBSTR({}, {start}, {length})", text(rng, from, d))
        }
        4 => format!("CONCAT({}, {})", text(rng, from, d), text(rng, from, d)),
        5 => {
            let f = pick(rng, &["STRBEFORE", "STRAFTER"]);
            format!("{f}({}, {})", text(rng, from, d), part(rng))
        }
        6 => replace(rng, from, d),
        7 => {
            let tag = pick(rng, &["en", "fr", "en-gb"]);
            format!("STRLANG({}, \"{tag}\")", either(rng, from, d))
        }
        _ => {
            let condition = boolean(rng, from, d);
            format!(
                "IF({condition}, {}, {})",
                text(rng, from, d),
                text(rng, from, d)
            )
        }
    }
}

/// Mostly a string without a tag, sometimes one that may have it. `STRLANG`, `STRDT` and the
/// hashes take only the first, so the second checks their error.
fn either(rng: &mut Rng, from: Source, depth: u8) -> String {
    if rng.chance(1, 4) {
        text(rng, from, depth)
    } else {
        plain(rng, from, depth)
    }
}

fn plain(rng: &mut Rng, from: Source, depth: u8) -> String {
    if depth == 0 || rng.chance(1, 8) {
        return format!("STR({})", text(rng, from, 0));
    }
    let d = depth - 1;
    match rng.below(6) {
        0 | 1 => format!("ENCODE_FOR_URI({})", text(rng, from, d)),
        2 | 3 => {
            let f = pick(rng, &["MD5", "SHA1", "SHA256", "SHA384", "SHA512"]);
            format!("{f}({})", either(rng, from, d))
        }
        4 => format!("LCASE(LANG({}))", text(rng, from, d)),
        _ => format!("STR({})", text(rng, from, d)),
    }
}

/// The second argument of `CONTAINS` and the like. With a tag it only goes with the same tag.
fn part(rng: &mut Rng) -> String {
    let tag = pick(rng, &["", "", "", "@en"]);
    format!("{}{tag}", literal(rng, 1))
}

/// Patterns that never match the empty string, with the number of their groups.
const PATTERNS: &[(&str, u8)] = &[
    ("a", 0),
    ("[ab]+", 0),
    ("[^a-z]", 0),
    (".", 0),
    ("b$", 0),
    ("^.", 0),
    ("É|ß", 0),
    ("(a)(b)", 2),
    ("(.)(.)", 2),
    ("(a|b)-?", 1),
    ("(é?)[12]", 1),
    ("\\\\.", 0),
    ("[$%+]", 0),
];

fn replace(rng: &mut Rng, from: Source, depth: u8) -> String {
    let (pattern, groups) = PATTERNS[rng.below(PATTERNS.len() as u64) as usize];
    let mut by = String::new();
    for _ in 0..rng.below(4) {
        match rng.below(3) {
            // A separator ends the number, see the table above.
            0 => by.push_str(&format!("${}-", rng.below(u64::from(groups) + 1))),
            _ => by.push_str(pick(rng, &["x", "日", " ", "-", ".", "&"])),
        }
    }
    let flags = pick(rng, &["", ", \"i\"", ", \"\""]);
    format!(
        "REPLACE({}, \"{pattern}\", \"{by}\"{flags})",
        text(rng, from, depth)
    )
}

fn integer(rng: &mut Rng, from: Source, depth: u8) -> String {
    if depth == 0 || rng.chance(1, 8) {
        return match (from.integer, from.text) {
            (Some(var), _) if rng.chance(5, 6) => var.into(),
            (_, Some(_)) => format!("STRLEN({})", text(rng, from, 0)),
            _ => rng.below(120).to_string(),
        };
    }
    let d = depth - 1;
    match rng.below(6) {
        0 => format!("({} + {})", integer(rng, from, d), integer(rng, from, d)),
        1 => format!("({} - {})", integer(rng, from, d), integer(rng, from, d)),
        2 => format!("({} * {})", integer(rng, from, d), 1 + rng.below(9)),
        3 => format!("xsd:integer({})", decimal(rng, from, d)),
        4 => format!("(-{})", integer(rng, from, d)),
        _ => {
            let f = pick(rng, &["ABS", "ROUND", "CEIL", "FLOOR"]);
            format!("{f}({})", integer(rng, from, d))
        }
    }
}

fn decimal(rng: &mut Rng, from: Source, depth: u8) -> String {
    if depth == 0 {
        // Steps of 1/8 and 1/20 reach halves, the case that rounding differs on.
        let (value, by) = (integer(rng, from, 0), pick(rng, &["2", "8", "20", "40"]));
        return format!("({value} / {by})");
    }
    let d = depth - 1;
    match rng.below(8) {
        0 => format!("ROUND(ABS({}))", decimal(rng, from, d)),
        // A half, below zero as often as above.
        1 => format!(
            "ROUND((({} - {}) / 2))",
            integer(rng, from, d),
            rng.below(120)
        ),
        2 => {
            let f = pick(rng, &["ABS", "CEIL", "FLOOR"]);
            format!("{f}({})", decimal(rng, from, d))
        }
        3 => format!("({} - {})", decimal(rng, from, d), decimal(rng, from, d)),
        4 => format!("(({} + 1) * {}.25)", integer(rng, from, 0), rng.below(9)),
        5 => format!("(-{})", decimal(rng, from, d)),
        // No end, and an error when the divisor is zero.
        6 => {
            let (n, k) = (1 + rng.below(99), rng.below(120));
            let f = pick(rng, &["CEIL", "FLOOR"]);
            format!("{f}({n} / ({} - {k}))", integer(rng, from, 0))
        }
        _ => format!("xsd:decimal({})", integer(rng, from, d)),
    }
}

fn boolean(rng: &mut Rng, from: Source, depth: u8) -> String {
    if depth > 0 && rng.chance(1, 3) {
        let d = depth - 1;
        let (a, b) = (boolean(rng, from, d), boolean(rng, from, d));
        return match rng.below(3) {
            0 => format!("({a} && {b})"),
            1 => format!("({a} || {b})"),
            _ => format!("(!{a})"),
        };
    }
    let d = depth.saturating_sub(1);
    if from.text.is_none() {
        return match rng.below(3) {
            0 => {
                let not = pick(rng, &["", "NOT "]);
                let (a, b) = (rng.below(120), rng.below(120));
                format!("({} {not}IN ({a}, {b}.0, {b}.5))", integer(rng, from, d))
            }
            1 => format!("isNumeric({})", decimal(rng, from, d)),
            _ => {
                let op = pick(rng, &["<", "<=", ">", ">="]);
                format!("({} {op} {})", decimal(rng, from, d), integer(rng, from, d))
            }
        };
    }
    match rng.below(7) {
        0 | 1 => {
            let f = pick(rng, &["CONTAINS", "STRSTARTS", "STRENDS"]);
            format!("{f}({}, {})", text(rng, from, d), part(rng))
        }
        2 => {
            let range = pick(rng, &["*", "en", "EN", "en-gb", "en-us", "fr"]);
            format!("langMatches(LANG({}), \"{range}\")", text(rng, from, d))
        }
        3 => {
            let pattern = PATTERNS[rng.below(PATTERNS.len() as u64) as usize].0;
            let flags = pick(rng, &["", "i", "s"]);
            format!("REGEX({}, \"{pattern}\", \"{flags}\")", text(rng, from, d))
        }
        4 => {
            let not = pick(rng, &["", "NOT "]);
            let (a, b) = (literal(rng, 1), literal(rng, 1));
            format!("({} {not}IN ({a}, {b}))", plain(rng, from, 0))
        }
        5 => {
            let value = text(rng, from, d);
            format!("sameTerm({value}, {})", text(rng, from, 0))
        }
        _ => {
            let f = pick(rng, &["isLiteral", "isIRI", "isNumeric", "isBlank"]);
            format!("{f}({})", text(rng, from, d))
        }
    }
}

/// `STRDT` and `IRI`: a typed literal or an IRI from a string. Most strings are not in the
/// lexical space of the datatype, which gives an ill-typed literal and no error.
fn new_terms(rng: &mut Rng) -> String {
    let depth = rng.below(2) as u8;
    let value = either(rng, TEXT, depth);
    let term = if rng.chance(1, 4) {
        format!("IRI(CONCAT(\"http://ex/\", ENCODE_FOR_URI({value})))")
    } else {
        // Without its spaces, a string is more often a number too.
        let value = format!("REPLACE({value}, \" \", \"\")");
        match rng.below(5) {
            0 => format!("STRDT({value}, ex:dt)"),
            1 => format!("STRDT({value}, xsd:string)"),
            2 => format!("STRDT({value}, xsd:boolean)"),
            _ => format!("STRDT({value}, xsd:integer)"),
        }
    };
    let shown = match rng.below(5) {
        0 => "DATATYPE(?r)",
        1 => "LANG(?r)",
        2 => "isNumeric(?r)",
        3 => "sameTerm(?r, STR(?t))",
        _ => "(isLiteral(?r) || isIRI(?r))",
    };
    select(&format!(
        "?s ex:text ?t BIND({term} AS ?r) BIND({shown} AS ?q)"
    ))
}

/// Casts and rounding over `ex:val`, which mixes integers, decimals, doubles and strings.
fn mixed(rng: &mut Rng) -> String {
    let e = match rng.below(6) {
        0 => format!("{}(?v)", pick(rng, &["ABS", "CEIL", "FLOOR"])),
        1 => format!("DATATYPE({}(?v))", pick(rng, &["ABS", "-"])),
        2 => format!("(-?v {} {})", pick(rng, &["+", "-"]), rng.below(9)),
        3 => "isNumeric(?v)".into(),
        _ => {
            let to = pick(rng, &["integer", "decimal", "double", "float", "boolean"]);
            format!("xsd:{to}(?v)")
        }
    };
    let logic = match rng.below(4) {
        // `?v < k` is an error for a string, and one side of `||` can still decide.
        0 => format!(
            " BIND((?v < {} || ?a < {}) AS ?q)",
            rng.below(120),
            rng.below(120)
        ),
        1 => format!(
            " BIND((?v < {} && ?a < {}) AS ?q)",
            rng.below(120),
            rng.below(120)
        ),
        2 => format!(
            " FILTER(!(?v < {} && ?a < {}))",
            rng.below(120),
            rng.below(120)
        ),
        _ => String::new(),
    };
    let age = if logic.is_empty() {
        ""
    } else {
        " . ?s ex:age ?a"
    };
    select(&format!("?s ex:val ?v{age} BIND({e} AS ?r){logic}"))
}

/// `IN` and `NOT IN` over terms, with a member that is an error: it only matters when no
/// other member decides.
fn list(rng: &mut Rng) -> String {
    let not = pick(rng, &["", "NOT "]);
    let error = pick(rng, &["", ", 1/0", ", ?none"]);
    let (i, j, k) = (rng.below(8), rng.below(8), rng.below(120));
    let members = match rng.below(3) {
        0 => format!("?o {not}IN (ex:n{i}, ex:n{j}{error})"),
        1 => format!("?a {not}IN ({k}, {}, {}.0{error})", k / 2, k / 3),
        _ => format!("?o {not}IN (?s, ex:n{i}{error})"),
    };
    let body = "?s ex:p ?o . ?s ex:age ?a";
    if rng.chance(1, 2) {
        select(&format!("{body} FILTER({members})"))
    } else {
        select(&format!("{body} BIND(({members}) AS ?r)"))
    }
}

/// The accessors and casts of `xsd:dateTime`. `ex:when` has whole minutes and always a zone,
/// so a second source lists instants with seconds, fractions and no zone.
fn dates(rng: &mut Rng) -> String {
    let pattern = if rng.chance(1, 2) {
        "?s ex:when ?w".to_string()
    } else {
        let values: Vec<_> = (0..1 + rng.below(4)).map(|_| instant(rng)).collect();
        format!("VALUES ?w {{ {} }}", values.join(" "))
    };
    let accessors = [
        "YEAR", "MONTH", "DAY", "HOURS", "MINUTES", "SECONDS", "TIMEZONE",
    ];
    let f = pick(rng, &accessors);
    let body = match rng.below(6) {
        0 => {
            let g = pick(rng, &accessors[..6]);
            format!("BIND({f}(?w) AS ?r) BIND({g}(?w) AS ?q)")
        }
        // The spelling of a zero offset is hidden.
        1 => "BIND(IF(TZ(?w) IN (\"Z\", \"+00:00\"), \"zero\", TZ(?w)) AS ?r)".into(),
        2 => format!(
            "FILTER(MONTH(?w) {}IN (1, 2, 3, 12))",
            pick(rng, &["", "NOT "])
        ),
        3 => "BIND((YEAR(?w) * 10000 + MONTH(?w) * 100 + DAY(?w)) AS ?r)".into(),
        4 => "BIND(xsd:date(?w) AS ?r) BIND(xsd:dateTime(STR(?w)) AS ?q)".into(),
        _ => format!("BIND(COALESCE({f}(?w), \"none\") AS ?r)"),
    };
    select(&format!("{pattern} {body}"))
}

fn instant(rng: &mut Rng) -> String {
    let year = pick(
        rng,
        &[
            "0001", "1582", "1900", "1970", "2000", "2024", "9999", "12024",
        ],
    );
    // 29 February in the leap years.
    let day = if matches!(year, "2000" | "2024" | "12024") && rng.chance(1, 4) {
        "02-29".to_string()
    } else {
        format!("{:02}-{:02}", 1 + rng.below(12), 1 + rng.below(28))
    };
    let time = format!("{:02}:{:02}", rng.below(24), rng.below(60));
    let seconds = pick(rng, &["00", "07", "59", "30.5", "59.999", "00.000001"]);
    let zone = pick(rng, &["", "Z", "+05:30", "-08:00", "+14:00", "-00:30"]);
    format!("\"{year}-{day}T{time}:{seconds}{zone}\"^^xsd:dateTime")
}

/// Rounding and arithmetic over `ex:dbl`, with infinities and NaN. A result that is compared
/// or rounded with `ROUND` stays within the range where all engines agree.
fn doubles(rng: &mut Rng) -> String {
    match rng.below(4) {
        0 => {
            let f = pick(rng, &["ABS", "CEIL", "FLOOR"]);
            select(&format!("?s ex:dbl ?d BIND({f}(?d) AS ?r)"))
        }
        1 => {
            let op = pick(rng, &["+", "-", "*", "/"]);
            select(&format!(
                "?s ex:dbl ?d BIND((?d {op} {}.5E0) AS ?r)",
                rng.below(9)
            ))
        }
        2 => select("?s ex:dbl ?d FILTER(?d < 1.0E9 && ?d > -1.0E9) BIND(ROUND(?d) AS ?r)"),
        _ => {
            let to = pick(rng, &["double", "float", "boolean"]);
            select(&format!(
                "?s ex:dbl ?d FILTER(?d < 1.0E9 && ?d > -1.0E9) BIND(xsd:{to}(?d) AS ?r)"
            ))
        }
    }
}

/// Casts of strings: most of them are in the lexical space of one type and an error for the
/// others.
fn casts(rng: &mut Rng) -> String {
    const STRINGS: &[&str] = &[
        "12",
        "+5",
        "-0",
        "007",
        "1e3",
        "1E-7",
        "1.50",
        ".5",
        "5.",
        "",
        "abc",
        "12a",
        "0x1",
        "INF",
        "-INF",
        "NaN",
        "1e400",
        "true",
        "TRUE",
        "1",
        "0",
        "2024-02-29",
        "2024-02-30",
        "2024-1-1",
        "2024-01-01Z",
        "2024-02-29T00:00:00Z",
        "2023-02-29T00:00:00",
        "2024-13-01T00:00:00",
        "2024-01-01T10:00",
        "2024-01-01T10:00:60",
        "2024-01-01T10:00:00+05:30",
        "2024-01-01T10:00:00.5+14:01",
    ];
    let types = [
        "integer", "decimal", "double", "float", "boolean", "dateTime", "date",
    ];
    let values: Vec<_> = (0..3)
        .map(|_| format!("\"{}\"", pick(rng, STRINGS)))
        .collect();
    let (one, two) = (pick(rng, &types), pick(rng, &types));
    select(&format!(
        "VALUES ?v {{ {} }} BIND(xsd:{one}(?v) AS ?r) BIND(COALESCE(xsd:{two}(?v), \"none\") AS ?q)",
        values.join(" ")
    ))
}

fn booleans(rng: &mut Rng) -> String {
    let to = pick(rng, &["integer", "decimal", "double", "string", "boolean"]);
    let e = match rng.below(4) {
        0 => "IF(?f, ?a, -?a)".into(),
        1 => format!("(?f || ?a > {})", rng.below(120)),
        2 => format!("(?f && ?a > {})", rng.below(120)),
        _ => format!("xsd:{to}(?f)"),
    };
    select(&format!("?s ex:flag ?f . ?s ex:age ?a BIND({e} AS ?r)"))
}

/// Functions with a new value for every call. The query shows only what must hold for it.
fn fresh_values() -> String {
    "SELECT ?s (STRLEN(STRUUID()) AS ?a) (isIRI(UUID()) AS ?b) \
     (STRSTARTS(STR(UUID()), \"urn:uuid:\") AS ?c) (sameTerm(UUID(), UUID()) AS ?d) \
     (RAND() >= 0 && RAND() < 1 AS ?e) (DATATYPE(RAND()) AS ?f) \
     (sameTerm(NOW(), NOW()) AS ?g) (DATATYPE(NOW()) AS ?h) (isBlank(BNODE()) AS ?i) \
     (sameTerm(BNODE(\"x\"), BNODE(\"x\")) AS ?j) (sameTerm(BNODE(), BNODE()) AS ?k) \
     (isIRI(IRI(CONCAT(\"http://ex/\", STRUUID()))) AS ?l) WHERE { ?s ex:age ?age }"
        .into()
}

/// Triple terms (SPARQL 1.2). Jena 5.2 can't parse them, so Oxigraph alone checks these.
fn triple_terms(rng: &mut Rng) -> String {
    let object = pick(
        rng,
        &["?o", "?a", "\"x\"@en", "TRIPLE(?o, ex:q, ?a)", "1/0"],
    );
    let term = match (object, rng.chance(1, 2)) {
        ("?o" | "?a" | "\"x\"@en", true) => format!("<<( ?s ex:p {object} )>>"),
        _ => format!("TRIPLE(?s, ex:p, {object})"),
    };
    let rest = match rng.below(5) {
        0 => "BIND(SUBJECT(?t) AS ?x) BIND(PREDICATE(?t) AS ?y) BIND(OBJECT(?t) AS ?z)".into(),
        1 => format!(
            "BIND(isTRIPLE({}) AS ?x)",
            pick(rng, &["?t", "OBJECT(?t)", "?s"])
        ),
        2 => format!("FILTER(sameTerm(OBJECT(?t), {}))", pick(rng, &["?o", "?a"])),
        3 => format!(
            "BIND((isIRI(?t) || isLiteral(?t) || ?a > {}) AS ?x)",
            rng.below(120)
        ),
        _ => String::new(),
    };
    let body = format!("?s ex:p ?o . ?o ex:age ?a BIND({term} AS ?t) {rest}");
    if rest.is_empty() && rng.chance(1, 2) {
        return format!(
            "SELECT (COUNT(DISTINCT ?t) AS ?c) (COUNT(*) AS ?n) WHERE {{ {body}}} GROUP BY ?a"
        );
    }
    select(&body)
}

/// Strings with a language and a base direction (SPARQL 1.2). Jena 5.2 can't parse them.
fn directions(rng: &mut Rng) -> String {
    let (tag, way) = (
        pick(rng, &["en", "fr", ""]),
        pick(rng, &["ltr", "rtl", "up"]),
    );
    let value = format!("STRLANGDIR({}, \"{tag}\", \"{way}\")", either(rng, TEXT, 0));
    let changed = match rng.below(6) {
        0 => format!("UCASE({value})"),
        1 => format!("SUBSTR({value}, 2)"),
        2 => format!("CONCAT({value}, {value})"),
        3 => format!("CONCAT({value}, \"a\"@en--ltr)"),
        4 => format!("STRBEFORE({value}, \"a\")"),
        _ => value,
    };
    let shown = match rng.below(4) {
        0 => "LANGDIR(?r)",
        1 => "hasLANGDIR(?r)",
        2 => "hasLANG(?t)",
        _ => "DATATYPE(?r)",
    };
    select(&format!(
        "?s ex:text ?t BIND({changed} AS ?r) BIND({shown} AS ?q)"
    ))
}

/// Aggregates over expressions. Several edges of a subject give its group several members
/// with the same `?a`, so `SAMPLE` and `GROUP_CONCAT` still have one answer.
fn aggregate(rng: &mut Rng) -> String {
    let e = integer(rng, NUMBER, 1);
    let same = "WHERE { ?s ex:age ?a . ?s ex:p ?o } GROUP BY ?s";
    match rng.below(9) {
        0 => format!("SELECT ?s (SAMPLE({e}) AS ?r) (COUNT(*) AS ?c) {same}"),
        1 => format!("SELECT ?s (SAMPLE(STR(?a)) AS ?r) (SUM(DISTINCT {e}) AS ?c) {same}"),
        2 => {
            let separator = pick(rng, &["", " ", "-", "日", "\\\"", "\\\\", "$"]);
            format!("SELECT ?s (GROUP_CONCAT(STR(?a); SEPARATOR=\"{separator}\") AS ?r) {same}")
        }
        3 => format!(
            "SELECT ?o ({}(AVG({e})) AS ?r) WHERE {{ ?s ex:p ?o . ?s ex:age ?a }} GROUP BY ?o",
            pick(rng, &["FLOOR", "CEIL"])
        ),
        4 => "SELECT ?y (COUNT(?w) AS ?c) (MIN(MONTH(?w)) AS ?m) (MAX(DAY(?w)) AS ?d) \
              WHERE { ?s ex:when ?w } GROUP BY (FLOOR(YEAR(?w) / 10) AS ?y)"
            .into(),
        5 => {
            let f = pick(rng, &["ENCODE_FOR_URI", "LCASE", "MD5", "SHA256"]);
            let e = format!("{f}(STR(?t))");
            format!("SELECT (MIN({e}) AS ?r) (MAX({e}) AS ?q) WHERE {{ ?s ex:text ?t }}")
        }
        6 => {
            let e = match rng.below(4) {
                0 => replace(rng, TEXT, 0),
                1 => "STRLANG(STR(?t), \"en\")".into(),
                2 => "SUBSTR(?t, 2)".into(),
                _ => "ENCODE_FOR_URI(?t)".into(),
            };
            format!("SELECT (COUNT(DISTINCT {e}) AS ?r) (COUNT(*) AS ?q) WHERE {{ ?s ex:text ?t }}")
        }
        7 => format!(
            "SELECT ?l (COUNT(*) AS ?r) (SUM(STRLEN(?t)) AS ?q) WHERE {{ ?s ex:text ?t }} \
             GROUP BY (LCASE(LANG(?t)) AS ?l) HAVING(SUM(STRLEN(?t)) > {})",
            rng.below(5)
        ),
        // No GROUP BY, so an empty pattern still gives one row.
        _ => format!(
            "SELECT (SAMPLE(?a) AS ?r) (COUNT({e}) AS ?c) WHERE {{ ex:n{} ex:age ?a }}",
            rng.below(20)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{case, sparq_answer, CATEGORIES};
    use sparq_difftest::answer::Answer;

    /// The function calls of the SPARQL 1.2 grammar, the aggregates and the casts. `URI` and
    /// `isURI` are other names of `IRI` and `isIRI`.
    const CALLS: &[&str] = &[
        "STR",
        "LANG",
        "langMatches",
        "LANGDIR",
        "DATATYPE",
        "BOUND",
        "IRI",
        "BNODE",
        "RAND",
        "ABS",
        "CEIL",
        "FLOOR",
        "ROUND",
        "CONCAT",
        "SUBSTR",
        "STRLEN",
        "REPLACE",
        "UCASE",
        "LCASE",
        "ENCODE_FOR_URI",
        "CONTAINS",
        "STRSTARTS",
        "STRENDS",
        "STRBEFORE",
        "STRAFTER",
        "YEAR",
        "MONTH",
        "DAY",
        "HOURS",
        "MINUTES",
        "SECONDS",
        "TIMEZONE",
        "TZ",
        "NOW",
        "UUID",
        "STRUUID",
        "MD5",
        "SHA1",
        "SHA256",
        "SHA384",
        "SHA512",
        "COALESCE",
        "IF",
        "STRLANG",
        "STRLANGDIR",
        "STRDT",
        "sameTerm",
        "isIRI",
        "isBlank",
        "isLiteral",
        "isNumeric",
        "hasLANG",
        "hasLANGDIR",
        "REGEX",
        "isTRIPLE",
        "TRIPLE",
        "SUBJECT",
        "PREDICATE",
        "OBJECT",
        "IN ",
        "NOT IN ",
        "COUNT",
        "SUM",
        "MIN",
        "MAX",
        "AVG",
        "SAMPLE",
        "GROUP_CONCAT",
        "xsd:boolean",
        "xsd:double",
        "xsd:float",
        "xsd:decimal",
        "xsd:integer",
        "xsd:string",
        "xsd:dateTime",
        "xsd:date",
    ];

    fn calls(query: &str, name: &str) -> bool {
        let (query, name) = (query.to_lowercase(), name.to_lowercase());
        query.match_indices(&format!("{name}(")).any(|(at, _)| {
            !query[..at].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | ':'))
        })
    }

    #[test]
    fn every_function_is_generated() {
        assert!(!calls("SUBSTR(?t, 1)", "STR") && calls("LCASE(STR(?t))", "STR"));
        let mut missing = CALLS.to_vec();
        for cat in CATEGORIES {
            for seed in 0..1000 {
                let (_, query) = case(seed, cat);
                missing.retain(|name| !calls(&query, name));
            }
        }
        assert_eq!(missing, Vec::<&str>::new());
    }

    /// An expression that is always an error compares nothing with nothing, and one that never
    /// is leaves the error paths out.
    #[test]
    fn most_calls_answer_and_some_are_errors() {
        for cat in ["strfn", "bind", "typed", "aggregate"] {
            let (mut bound, mut cells) = (0, 0);
            for seed in 0..400 {
                let (data, query) = case(seed, cat);
                let graph = sparq_core::Graph::load_str(&data, "turtle").unwrap();
                let Answer::Solutions(table) = sparq_answer(&graph, &query).unwrap() else {
                    panic!("{query}");
                };
                cells += table.rows.len() * table.vars.len();
                bound += table.rows.iter().map(|row| row.len()).sum::<usize>();
            }
            assert!(
                bound * 4 > cells * 3,
                "{cat}: {bound} of {cells} values are bound"
            );
            assert!(bound < cells, "{cat}: no call was an error");
        }
    }
}
