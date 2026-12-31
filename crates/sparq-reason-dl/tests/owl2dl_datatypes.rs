//! OWL 2 Structural Specification §4 and XSD 1.1 Part 2: the lexical space, the values and the
//! facets of every datatype that the reasoner knows.

use sparq_reason_dl::owl2dl::datatypes::{
    builtin, builtin_iri, facet, in_value_space, integer_range, is_datatype_map_iri, is_facet_iri,
    parse_integer, parse_value, Builtin, DateTimeValue, Facet, Family, Rational, Value, ValueError,
};
use sparq_reason_dl::owl2dl::DatatypeMap;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";

fn read(lex: &str, local: &str) -> Result<Value, ValueError> {
    DatatypeMap::Extended.parse_value(lex, &format!("{XSD}{local}"), None)
}

fn value(lex: &str, local: &str) -> Value {
    read(lex, local).unwrap_or_else(|e| panic!("{lex:?}^^{local}: {e:?}"))
}

/// Every form in `forms` is outside the lexical space of `local`.
fn ill_typed(local: &str, forms: &[&str]) {
    for lex in forms {
        assert_eq!(
            read(lex, local),
            Err(ValueError::IllTyped),
            "{lex:?}^^{local}"
        );
    }
}

/// Every form in `forms` is in the lexical space of `local`, but its value is not represented.
fn unsupported(local: &str, forms: &[&str]) {
    for lex in forms {
        let got = read(lex, local);
        assert_eq!(got, Err(ValueError::Unsupported), "{lex:?}^^{local}");
    }
}

/// The forms of one group have one value, and different groups have different values.
fn groups(local: &str, groups: &[&[&str]]) {
    for (i, a) in groups.iter().enumerate() {
        for x in *a {
            for (j, b) in groups.iter().enumerate() {
                for y in *b {
                    let same = value(x, local) == value(y, local);
                    assert_eq!(same, i == j, "{x:?} and {y:?}, {local}");
                }
            }
        }
    }
}

/// The forms are in strictly ascending order of value.
fn ascending(local: &str, forms: &[&str]) {
    for (i, a) in forms.iter().enumerate() {
        for (j, b) in forms.iter().enumerate() {
            let order = value(a, local).cmp(&value(b, local));
            assert_eq!(order, i.cmp(&j), "{a:?} and {b:?}, {local}");
        }
    }
}

const ORDER: &[Facet] = &[
    Facet::MinInclusive,
    Facet::MaxInclusive,
    Facet::MinExclusive,
    Facet::MaxExclusive,
];
const BINARY: &[Facet] = &[Facet::Length, Facet::MinLength, Facet::MaxLength];
const TEXT: &[Facet] = &[
    Facet::Length,
    Facet::MinLength,
    Facet::MaxLength,
    Facet::Pattern,
];
const PLAIN: &[Facet] = &[
    Facet::Length,
    Facet::MinLength,
    Facet::MaxLength,
    Facet::Pattern,
    Facet::LangRange,
];

/// OWL 2 §4: every datatype with its families, its facets and one of its literals.
#[test]
fn every_datatype_has_its_name_families_and_facets() {
    use Builtin::*;
    type Row = (
        &'static str,
        &'static str,
        Builtin,
        &'static [Family],
        &'static [Facet],
        Option<&'static str>,
    );
    const REAL: &[Family] = &[Family::Real];
    const STRING: &[Family] = &[Family::String];
    let rows: &[Row] = &[
        (OWL, "real", OwlReal, REAL, ORDER, None),
        (OWL, "rational", OwlRational, REAL, ORDER, Some("1/3")),
        (XSD, "decimal", Decimal, REAL, ORDER, Some("1.5")),
        (XSD, "integer", Integer, REAL, ORDER, Some("7")),
        (
            XSD,
            "nonNegativeInteger",
            NonNegativeInteger,
            REAL,
            ORDER,
            Some("0"),
        ),
        (
            XSD,
            "nonPositiveInteger",
            NonPositiveInteger,
            REAL,
            ORDER,
            Some("0"),
        ),
        (
            XSD,
            "positiveInteger",
            PositiveInteger,
            REAL,
            ORDER,
            Some("1"),
        ),
        (
            XSD,
            "negativeInteger",
            NegativeInteger,
            REAL,
            ORDER,
            Some("-1"),
        ),
        (XSD, "long", Long, REAL, ORDER, Some("7")),
        (XSD, "int", Int, REAL, ORDER, Some("7")),
        (XSD, "short", Short, REAL, ORDER, Some("7")),
        (XSD, "byte", Byte, REAL, ORDER, Some("7")),
        (XSD, "unsignedLong", UnsignedLong, REAL, ORDER, Some("7")),
        (XSD, "unsignedInt", UnsignedInt, REAL, ORDER, Some("7")),
        (XSD, "unsignedShort", UnsignedShort, REAL, ORDER, Some("7")),
        (XSD, "unsignedByte", UnsignedByte, REAL, ORDER, Some("7")),
        (XSD, "double", Double, &[Family::Double], ORDER, Some("1e3")),
        (XSD, "float", Float, &[Family::Float], ORDER, Some("1e3")),
        (
            RDF,
            "PlainLiteral",
            PlainLiteral,
            &[Family::String, Family::LangString],
            PLAIN,
            Some("a@"),
        ),
        (
            RDF,
            "langString",
            LangString,
            &[Family::LangString],
            &[],
            None,
        ),
        (XSD, "string", String, STRING, TEXT, Some("a b")),
        (
            XSD,
            "normalizedString",
            NormalizedString,
            STRING,
            TEXT,
            Some("a b"),
        ),
        (XSD, "token", Token, STRING, TEXT, Some("a b")),
        (XSD, "language", Language, STRING, TEXT, Some("en")),
        (XSD, "Name", Name, STRING, TEXT, Some("a:b")),
        (XSD, "NCName", NcName, STRING, TEXT, Some("ab")),
        (XSD, "NMTOKEN", NmToken, STRING, TEXT, Some("1a")),
        (
            XSD,
            "boolean",
            Boolean,
            &[Family::Boolean],
            &[],
            Some("true"),
        ),
        (
            XSD,
            "hexBinary",
            HexBinary,
            &[Family::HexBinary],
            BINARY,
            Some("0A"),
        ),
        (
            XSD,
            "base64Binary",
            Base64Binary,
            &[Family::Base64Binary],
            BINARY,
            Some("aGk="),
        ),
        (
            XSD,
            "anyURI",
            AnyUri,
            &[Family::AnyUri],
            TEXT,
            Some("http://ex/"),
        ),
        (
            XSD,
            "dateTime",
            DateTime,
            &[Family::DateTime],
            ORDER,
            Some("2024-01-01T00:00:00"),
        ),
        (
            XSD,
            "dateTimeStamp",
            DateTimeStamp,
            &[Family::DateTime],
            ORDER,
            Some("2024-01-01T00:00:00Z"),
        ),
        (
            RDF,
            "XMLLiteral",
            XmlLiteral,
            &[Family::XmlLiteral],
            &[],
            Some("<b/>"),
        ),
    ];
    let temporal: &[Row] = &[
        (XSD, "date", Date, &[Family::Date], &[], Some("2024-02-29")),
        (XSD, "time", Time, &[Family::Time], &[], Some("12:00:00")),
        (XSD, "gYear", GYear, &[Family::GYear], &[], Some("2024")),
        (
            XSD,
            "gYearMonth",
            GYearMonth,
            &[Family::GYearMonth],
            &[],
            Some("2024-02"),
        ),
        (
            XSD,
            "duration",
            Duration,
            &[Family::Duration],
            &[],
            Some("P1Y"),
        ),
    ];
    let mut values = Vec::new();
    for (standard, table) in [(true, rows), (false, temporal)] {
        for &(ns, local, b, families, facets, lex) in table {
            let iri = format!("{ns}{local}");
            assert_eq!(builtin(&iri), standard.then_some(b), "{iri}");
            assert_eq!(is_datatype_map_iri(&iri), standard, "{iri}");
            assert_eq!(
                DatatypeMap::Owl2.builtin(&iri),
                standard.then_some(b),
                "{iri}"
            );
            assert_eq!(DatatypeMap::Extended.builtin(&iri), Some(b), "{iri}");
            assert_eq!(builtin_iri(b), iri);
            assert_eq!(b.families(), families, "{iri}");
            assert_eq!(b.allowed_facets(), facets, "{iri}");
            assert_eq!(builtin(local), None, "{local}");
            if let Some(lex) = lex {
                let v = DatatypeMap::Extended.parse_value(lex, &iri, None);
                let v = v.unwrap_or_else(|e| panic!("{lex:?}^^{iri}: {e:?}"));
                assert!(families.contains(&v.family()), "{iri}: {v:?}");
                assert!(in_value_space(&v, b), "{iri}: {v:?}");
                values.push((v, iri));
            }
        }
    }
    // Families share no value: a value is in the value space of a datatype of another family
    // only if that datatype is rdfs:Literal, which contains them all.
    for (v, iri) in &values {
        assert!(in_value_space(v, RdfsLiteral), "{iri}");
        for &(_, local, b, families, ..) in rows.iter().chain(temporal) {
            if !families.contains(&v.family()) {
                assert!(!in_value_space(v, b), "{iri} in {local}");
            }
        }
    }
    assert_eq!(builtin(&format!("{RDFS}Literal")), Some(RdfsLiteral));
    assert_eq!(builtin_iri(RdfsLiteral), format!("{RDFS}Literal"));
    assert_eq!(RdfsLiteral.families().len(), 16);
    assert_eq!(RdfsLiteral.allowed_facets(), &[] as &[Facet]);
    for wrong in ["", "Integer", "integers", "xinteger", "Literal", "real"] {
        let iri = format!("{XSD}{wrong}");
        assert_eq!(DatatypeMap::Extended.builtin(&iri), None, "{iri}");
        assert_eq!(
            DatatypeMap::Extended.parse_value("1", &iri, None),
            Err(ValueError::UnknownDatatype)
        );
    }
    // The right local name in the wrong namespace.
    for iri in [
        format!("{OWL}integer"),
        format!("{RDF}date"),
        format!("{XSD}/integer"),
    ] {
        assert_eq!(DatatypeMap::Extended.builtin(&iri), None, "{iri}");
    }
}

#[test]
fn facets_are_named_by_their_iris() {
    let table = [
        ("minInclusive", Facet::MinInclusive),
        ("maxInclusive", Facet::MaxInclusive),
        ("minExclusive", Facet::MinExclusive),
        ("maxExclusive", Facet::MaxExclusive),
        ("length", Facet::Length),
        ("minLength", Facet::MinLength),
        ("maxLength", Facet::MaxLength),
        ("pattern", Facet::Pattern),
    ];
    for (local, f) in table {
        assert_eq!(facet(&format!("{XSD}{local}")), Some(f));
        assert!(is_facet_iri(&format!("{XSD}{local}")));
        assert_eq!(facet(&format!("{RDF}{local}")), None);
        assert!(!is_facet_iri(&format!("{RDF}{local}")));
    }
    assert_eq!(facet(&format!("{RDF}langRange")), Some(Facet::LangRange));
    assert!(is_facet_iri(&format!("{RDF}langRange")));
    assert_eq!(facet(&format!("{XSD}langRange")), None);
    // Facets of XSD that OWL 2 doesn't use: names of facets, but not usable.
    for local in [
        "totalDigits",
        "fractionDigits",
        "whiteSpace",
        "enumeration",
        "assertion",
        "explicitTimezone",
    ] {
        assert_eq!(facet(&format!("{XSD}{local}")), None);
        assert!(is_facet_iri(&format!("{XSD}{local}")), "{local}");
    }
    assert!(!is_facet_iri(&format!("{XSD}integer")));
    assert!(!is_facet_iri("http://ex/totalDigits"));
}

/// Every integer type: its first and last value, and the integers next to them.
#[test]
fn integer_types_end_where_the_specification_says() {
    let int = |n: i128| Rational::int(n).unwrap();
    let rows: &[(&str, Option<i128>, Option<i128>)] = &[
        ("integer", None, None),
        ("nonNegativeInteger", Some(0), None),
        ("positiveInteger", Some(1), None),
        ("nonPositiveInteger", None, Some(0)),
        ("negativeInteger", None, Some(-1)),
        ("long", Some(-(1 << 63)), Some((1 << 63) - 1)),
        ("int", Some(-(1 << 31)), Some((1 << 31) - 1)),
        ("short", Some(-32_768), Some(32_767)),
        ("byte", Some(-128), Some(127)),
        ("unsignedLong", Some(0), Some((1 << 64) - 1)),
        ("unsignedInt", Some(0), Some((1 << 32) - 1)),
        ("unsignedShort", Some(0), Some(65_535)),
        ("unsignedByte", Some(0), Some(255)),
    ];
    for &(local, lo, hi) in rows {
        let b = builtin(&format!("{XSD}{local}")).unwrap();
        assert_eq!(integer_range(b), Some((lo, hi)), "{local}");
        let ends = [lo, hi, Some(-(1 << 70)), Some(1 << 70)];
        for n in ends.into_iter().flatten().flat_map(|n| [n - 1, n, n + 1]) {
            let inside = lo.is_none_or(|lo| n >= lo) && hi.is_none_or(|hi| n <= hi);
            let got = read(&n.to_string(), local);
            if inside {
                assert_eq!(got, read(&n.to_string(), "integer"), "{n} {local}");
            } else {
                assert_eq!(got, Err(ValueError::IllTyped), "{n} {local}");
            }
            let v = value(&n.to_string(), "integer");
            assert_eq!(in_value_space(&v, b), inside, "{n} {local}");
            let Value::Real(r) = v else { panic!("{n}") };
            assert_eq!(r.0, int(n));
        }
        // A half is no integer, whatever the bounds are.
        assert!(!in_value_space(&value("-0.5", "decimal"), b), "{local}");
        assert!(!in_value_space(&value("2.5", "decimal"), b), "{local}");
    }
    for local in ["decimal", "double", "string", "dateTime"] {
        let b = builtin(&format!("{XSD}{local}")).unwrap();
        assert_eq!(integer_range(b), None, "{local}");
    }
}

#[test]
fn integers_and_decimals_are_read_exactly() {
    let max = i128::MAX.to_string();
    let min = format!("-{max}");
    groups(
        "integer",
        &[
            &["0", "-0", "+0", "000"],
            &["12", "+12", "012"],
            &["-12", "-012"],
            &[&max],
            &[&min],
        ],
    );
    ill_typed(
        "integer",
        &[
            "", "+", "-", "+-1", "--1", "1.0", "1.", "1e3", "a", "1a", "٣", " 1", "1 ", "\t1",
        ],
    );
    let beyond = "170141183460469231731687303715884105728"; // i128::MAX + 1
    unsupported(
        "integer",
        &[beyond, &format!("-{beyond}"), &format!("{max}0")],
    );
    ill_typed("integer", &[&format!("{beyond}x"), &format!("+-{beyond}")]);

    assert_eq!(parse_integer("+42"), Some(42));
    assert_eq!(parse_integer(" -42\n"), Some(-42));
    for wrong in ["", "+", "-", "4 2", "4x", "x"] {
        assert_eq!(parse_integer(wrong), None, "{wrong:?}");
    }
    assert_eq!(parse_integer(&max), Some(i128::MAX));
    assert_eq!(parse_integer(beyond), None);

    groups(
        "decimal",
        &[
            &["0", "-0", ".0", "0.", "-.0", "+0.000"],
            &["1.5", "+1.5", "01.50", "1.5000"],
            &["-1.5", "-01.50"],
            &["0.05", ".05"],
            &["0.5", ".5", "0.50"],
            &["-0.5", "-.5"],
            &["10", "10.", "10.0"],
            &["100", "+100.00"],
        ],
    );
    ascending(
        "decimal",
        &[
            "-10.1", "-10", "-0.51", "-0.5", "0", "0.04", "0.05", "0.5", "1", "9.9", "10",
        ],
    );
    ill_typed(
        "decimal",
        &[
            "", ".", "+", "-", "-.", "1.2.3", "1,5", "1.x", "x.1", "1e3", "INF", "+-1", " 1.5",
        ],
    );
    assert_eq!(value("1.0", "decimal"), value("1", "integer"));
    // Trailing zeros cost nothing, other digits do.
    let zeros = format!("1.5{}", "0".repeat(60));
    assert_eq!(value(&zeros, "decimal"), value("1.5", "decimal"));
    unsupported(
        "decimal",
        &[
            beyond,
            &format!("0.{}1", "0".repeat(40)),
            &format!("{max}.5"),
        ],
    );
    ill_typed("decimal", &[&format!("{beyond}.x"), &format!("x.{beyond}")]);
}

#[test]
fn rationals_are_read_and_reduced() {
    let rational = |lex: &str| parse_value(lex, &format!("{OWL}rational"), None);
    let third = Value::Real(sparq_reason_dl::owl2dl::datatypes::RationalKey(
        Rational::new(1, 3).unwrap(),
    ));
    for lex in ["1/3", "+1/3", "2/6", "010/0030"] {
        assert_eq!(rational(lex), Ok(third.clone()), "{lex}");
    }
    assert_eq!(rational("4/2"), read("2", "integer"));
    assert_eq!(rational("-1/2"), read("-0.5", "decimal"));
    for lex in [
        "1", "/", "1/", "/3", "+/3", "-/3", "1/0", "1/00", "1/-3", "1/+3", "1 / 3", " 1/3", "1/3 ",
        "1/3/2", "a/3", "1/b", "1.5/3", "1/1.5",
    ] {
        assert_eq!(rational(lex), Err(ValueError::IllTyped), "{lex:?}");
    }
    let beyond = "170141183460469231731687303715884105728";
    for lex in [format!("{beyond}/3"), format!("1/{beyond}")] {
        assert_eq!(rational(&lex), Err(ValueError::Unsupported), "{lex}");
    }
    // Ill-typed comes first, also where the other part is too large.
    for lex in [
        format!("{beyond}/0"),
        format!("x/{beyond}"),
        format!("{beyond}/-1"),
    ] {
        assert_eq!(rational(&lex), Err(ValueError::IllTyped), "{lex}");
    }

    let q = |n, d| Rational::new(n, d).unwrap();
    assert_eq!((q(6, -4).num, q(6, -4).den), (-3, 2));
    assert_eq!((q(0, -7).num, q(0, -7).den), (0, 1));
    assert_eq!(Rational::new(1, 0), None);
    assert!(q(4, 2).is_integer() && !q(1, 2).is_integer());
    for (n, d, decimal) in [
        (1, 1, true),
        (1, 2, true),
        (1, 5, true),
        (3, 40, true),
        (1, 125, true),
    ] {
        assert_eq!(q(n, d).is_decimal(), decimal, "{n}/{d}");
    }
    for (n, d) in [(1, 3), (1, 6), (1, 7), (1, 15), (1, 11), (2, 9)] {
        assert!(!q(n, d).is_decimal(), "{n}/{d}");
        let v = rational(&format!("{n}/{d}")).unwrap();
        assert!(!in_value_space(&v, Builtin::Decimal), "{n}/{d}");
        assert!(in_value_space(&v, Builtin::OwlRational), "{n}/{d}");
        assert!(in_value_space(&v, Builtin::OwlReal), "{n}/{d}");
    }
}

/// The order of all small fractions, against the order of their cross products.
#[test]
fn rationals_are_ordered_exactly() {
    let mut all = Vec::new();
    for den in 1..=13_i128 {
        for num in -30..=30_i128 {
            all.push((num, den, Rational::new(num, den).unwrap()));
        }
    }
    for &(a, b, x) in &all {
        assert!(x.floor() * b <= a && a < (x.floor() + 1) * b, "{a}/{b}");
        assert!((x.ceil() - 1) * b < a && a <= x.ceil() * b, "{a}/{b}");
        for &(c, d, y) in &all {
            assert_eq!(x.cmp(&y), (a * d).cmp(&(c * b)), "{a}/{b} and {c}/{d}");
        }
    }
    // Neighbours whose cross products don't fit 128 bits.
    let m = i128::MAX;
    let ordered = [
        Rational::new(m - 2, m).unwrap(),
        Rational::new(m - 1, m).unwrap(),
        Rational::int(1).unwrap(),
        Rational::new(m, m - 1).unwrap(),
        Rational::new(m, m - 2).unwrap(),
    ];
    for (i, x) in ordered.iter().enumerate() {
        for (j, y) in ordered.iter().enumerate() {
            assert_eq!(x.cmp(y), i.cmp(&j), "{x:?} and {y:?}");
        }
    }
}

#[test]
fn doubles_and_floats_are_read_and_rounded_once() {
    for local in ["double", "float"] {
        groups(
            local,
            &[
                &["0", "+0", "0.0", ".0", "0e5"],
                &["-0", "-0.0", "-0E1"],
                &[
                    "1500",
                    "1.5e3",
                    "+1.5E3",
                    "1.5e+3",
                    "15e2",
                    "1500.",
                    "150000e-2",
                ],
                &["-1500", "-1.5E3"],
                &["0.5", ".5", "5e-1"],
                &["INF", "+INF"],
                &["-INF"],
                &["NaN"],
            ],
        );
        ill_typed(
            local,
            &[
                "", "+", ".", "e3", ".e3", "1e", "1e+", "1e-", "1e1.5", "1e3e3", "+-1", "1 ",
                "inf", "nan", "Infinity", "infinity", "-NaN", "+NaN", "0x1", "1_000", "1.2.3",
                "1a", "a.1", "1.a", "1ea",
            ],
        );
    }
    assert_eq!(value("1.5", "double"), Value::Double(1.5_f64.to_bits()));
    assert_eq!(
        value("-INF", "double"),
        Value::Double(f64::NEG_INFINITY.to_bits())
    );
    assert_eq!(value("NaN", "double"), Value::Double(f64::NAN.to_bits()));
    assert_eq!(value("1.5", "float"), Value::Float(1.5_f32.to_bits()));
    assert_eq!(value("INF", "float"), Value::Float(f32::INFINITY.to_bits()));
    assert_eq!(value("NaN", "float"), Value::Float(f32::NAN.to_bits()));
    // 1 + 2^-24 + 2^-54 lies above the middle between two floats. Rounding to a double first
    // gives the middle itself, which then rounds down.
    let lex = "1.000000059604644830852305";
    assert_eq!(
        value(lex, "float"),
        Value::Float((1.0_f32 + f32::EPSILON).to_bits())
    );
}

/// The characters at both ends of every range of XML 1.0 `NameStartChar` and `NameChar`, and
/// the characters next to them.
#[test]
fn names_take_the_characters_that_xml_allows() {
    const START: &[(u32, u32)] = &[
        (0x3A, 0x3A),
        (0x41, 0x5A),
        (0x5F, 0x5F),
        (0x61, 0x7A),
        (0xC0, 0xD6),
        (0xD8, 0xF6),
        (0xF8, 0x2FF),
        (0x370, 0x37D),
        (0x37F, 0x1FFF),
        (0x200C, 0x200D),
        (0x2070, 0x218F),
        (0x2C00, 0x2FEF),
        (0x3001, 0xD7FF),
        (0xF900, 0xFDCF),
        (0xFDF0, 0xFFFD),
        (0x10000, 0xEFFFF),
    ];
    const MORE: &[(u32, u32)] = &[
        (0x2D, 0x2E),
        (0x30, 0x39),
        (0xB7, 0xB7),
        (0x300, 0x36F),
        (0x203F, 0x2040),
    ];
    let within = |t: &[(u32, u32)], c: u32| t.iter().any(|&(a, b)| (a..=b).contains(&c));
    let ends = START
        .iter()
        .chain(MORE)
        .flat_map(|&(a, b)| [a - 1, a, b, b + 1]);
    for c in ends.filter_map(char::from_u32) {
        let start = within(START, c as u32);
        let inner = start || within(MORE, c as u32);
        // A colon is allowed in a name, but not in an NCName.
        let colon = c == ':';
        for (lex, name, nmtoken) in [
            (c.to_string(), start, inner),
            (format!("{c}a"), start, inner),
            (format!("a{c}"), inner, inner),
            (format!("a{c}b"), inner, inner),
        ] {
            for (local, b, ok) in [
                ("Name", Builtin::Name, name),
                ("NCName", Builtin::NcName, name && !colon),
                ("NMTOKEN", Builtin::NmToken, nmtoken),
            ] {
                assert_eq!(read(&lex, local).is_ok(), ok, "{lex:?}^^{local}");
                assert_eq!(
                    in_value_space(&Value::String(lex.clone()), b),
                    ok,
                    "{lex:?} {local}"
                );
            }
        }
    }
    for local in ["Name", "NCName", "NMTOKEN"] {
        ill_typed(local, &["", " a", "a ", "a b"]);
        let b = builtin(&format!("{XSD}{local}")).unwrap();
        assert!(!in_value_space(&Value::String(String::new()), b));
        assert_eq!(value("a-1", local), Value::String("a-1".into()));
    }
}

#[test]
fn strings_keep_their_space_and_refuse_what_xml_does() {
    // XML 1.0 `Char`.
    for (c, ok) in [
        ('\0', false),
        ('\u{8}', false),
        ('\t', true),
        ('\n', true),
        ('\u{B}', false),
        ('\r', true),
        ('\u{E}', false),
        ('\u{1F}', false),
        (' ', true),
        ('\u{D7FF}', true),
        ('\u{E000}', true),
        ('\u{FFFD}', true),
        ('\u{FFFE}', false),
        ('\u{FFFF}', false),
        ('\u{10000}', true),
        ('\u{10FFFF}', true),
    ] {
        let lex = format!("a{c}");
        let got = read(&lex, "string");
        assert_eq!(
            got,
            if ok {
                Ok(Value::String(lex))
            } else {
                Err(ValueError::IllTyped)
            },
            "{c:?}"
        );
    }
    let s = |t: &str| Value::String(t.into());
    // (text, normalizedString, token)
    for (text, normalized, token) in [
        ("", true, true),
        ("a b", true, true),
        ("a  b", true, false),
        (" a", true, false),
        ("a ", true, false),
        (" ", true, false),
        ("a\tb", false, false),
        ("a\nb", false, false),
        ("a\rb", false, false),
        ("a\u{A0}b", true, true),
    ] {
        assert_eq!(read(text, "string"), Ok(s(text)));
        for (local, b, ok) in [
            ("normalizedString", Builtin::NormalizedString, normalized),
            ("token", Builtin::Token, token),
        ] {
            let got = read(text, local);
            assert_eq!(
                got,
                if ok {
                    Ok(s(text))
                } else {
                    Err(ValueError::IllTyped)
                },
                "{text:?} {local}"
            );
            assert_eq!(in_value_space(&s(text), b), ok, "{text:?} {local}");
        }
    }
    for (tag, ok) in [
        ("e", true),
        ("abcdefgh", true),
        ("abcdefghi", false),
        ("en-abcdefgh-1", true),
        ("en-abcdefghi", false),
        ("en-", false),
        ("-en", false),
        ("en--gb", false),
        ("e1", false),
        ("en-g_", false),
        ("", false),
    ] {
        assert_eq!(read(tag, "language").is_ok(), ok, "{tag:?}");
        assert_eq!(in_value_space(&s(tag), Builtin::Language), ok, "{tag:?}");
    }
    // A language tag belongs to rdf:langString, which needs one.
    let lang = |lex, tag| parse_value(lex, &format!("{RDF}langString"), tag);
    assert_eq!(lang("a", None), Err(ValueError::IllTyped));
    assert_eq!(
        lang("a", Some("EN")),
        Ok(Value::LangString("a".into(), "en".into()))
    );
    let plain = |lex| parse_value(lex, &format!("{RDF}PlainLiteral"), None);
    assert_eq!(plain("a"), Err(ValueError::IllTyped));
    assert_eq!(plain("a@"), Ok(s("a")));
    assert_eq!(
        plain("a@b@en"),
        Ok(Value::LangString("a@b".into(), "en".into()))
    );
    assert_eq!(plain("a@e n"), Err(ValueError::IllTyped));
    ill_typed(
        "boolean",
        &["", "TRUE", "True", "2", "01", " true", "false "],
    );
    groups("boolean", &[&["true", "1"], &["false", "0"]]);
    assert_eq!(value("true", "boolean"), Value::Boolean(true));
}

/// RFC 4648 §10 and XSD 1.1 §3.3.16.
#[test]
fn binary_values_are_decoded() {
    let b64 = |lex| read(lex, "base64Binary");
    for (lex, bytes) in [
        ("", &b""[..]),
        ("Zg==", b"f"),
        ("Zm8=", b"fo"),
        ("Zm9v", b"foo"),
        ("Zm9vYg==", b"foob"),
        ("Zm9vYmE=", b"fooba"),
        ("Zm9vYmFy", b"foobar"),
        ("Z m 9 v", b"foo"),
        ("AZaz09+/", &[0x01, 0x96, 0xB3, 0xD3, 0xDF, 0xBF]),
        ("////", &[0xFF, 0xFF, 0xFF]),
        ("AAAA", &[0, 0, 0]),
        ("AQ==", &[1]),
        ("AAE=", &[0, 1]),
    ] {
        assert_eq!(b64(lex), Ok(Value::Base64Binary(bytes.to_vec())), "{lex:?}");
    }
    ill_typed(
        "base64Binary",
        &[
            "Z", "Zg", "Zg=", "Z===", "====", "Zg==Zg==", "Zm8=Zm9v", "Z=g=", "=Zg=", "Zm9-",
            "Zm9_", "Zm9v ", " Zm9v", "Zm  9v", "Zm\t9v", "Zm\n9v", "Zm\r9v", "Zé==",
            // Bits that the last group doesn't use must be zero.
            "Zh==", "Zi==", "Zk==", "Zo==", "Zm9=", "Zm+=",
        ],
    );
    assert_eq!(
        value("00fF10", "hexBinary"),
        Value::HexBinary(vec![0, 255, 16])
    );
    assert_eq!(value("", "hexBinary"), Value::HexBinary(vec![]));
    ill_typed("hexBinary", &["0", "0g", " 00", "00 ", "0 0", "0x00"]);
}

fn moment(lex: &str) -> DateTimeValue {
    match value(lex, "dateTime") {
        Value::DateTime(d) => d,
        v => panic!("{lex}: {v:?}"),
    }
}

/// The seconds from `a` to `b`.
fn seconds(a: &str, b: &str) -> (i128, i128) {
    let (a, b) = (moment(a).seconds.0, moment(b).seconds.0);
    assert_eq!(a.den, b.den);
    let d = Rational::new(b.num - a.num, a.den).unwrap();
    (d.num, d.den)
}

#[test]
fn date_times_count_seconds() {
    let start = "2000-01-01T00:00:00";
    for (end, s) in [
        ("2000-01-01T00:00:01", 1),
        ("2000-01-01T00:01:00", 60),
        ("2000-01-01T01:00:00", 3_600),
        ("2000-01-01T23:59:59", 86_399),
        ("2000-01-01T24:00:00", 86_400),
        ("2000-01-02T00:00:00", 86_400),
        ("2000-02-01T00:00:00", 31 * 86_400),
        ("2000-03-01T00:00:00", 60 * 86_400),
        ("2001-01-01T00:00:00", 366 * 86_400),
        ("2002-01-01T00:00:00", 731 * 86_400),
        ("2400-01-01T00:00:00", 146_097 * 86_400),
        ("1999-12-31T23:59:59", -1),
        ("-0001-01-01T00:00:00", -(730_485 + 365) * 86_400),
        ("0000-01-01T00:00:00", -730_485 * 86_400),
    ] {
        assert_eq!(seconds(start, end), (s, 1), "{end}");
    }
    assert_eq!(
        seconds("2000-01-01T00:00:00.25", "2000-01-01T00:00:01.75"),
        (3, 2)
    );
    assert_eq!(
        value("2000-01-01T24:00:00.000", "dateTime"),
        value("2000-01-02T00:00:00", "dateTime")
    );
    assert_eq!(
        value("2000-01-01T00:00:00.50", "dateTime"),
        value("2000-01-01T00:00:00.5", "dateTime")
    );
    assert_ne!(
        value("2000-01-01T00:00:00.05", "dateTime"),
        value("2000-01-01T00:00:00.5", "dateTime")
    );

    // The offset is subtracted, and it stays part of the value.
    for (lex, tz, s) in [
        ("2000-01-01T00:00:00Z", 0, 0),
        ("2000-01-01T00:00:00+00:00", 0, 0),
        ("2000-01-01T00:00:00-00:00", 0, 0),
        ("2000-01-01T00:00:00+05:30", 330, -19_800),
        ("2000-01-01T00:00:00-05:30", -330, 19_800),
        ("2000-01-01T00:00:00+14:00", 840, -50_400),
        ("2000-01-01T00:00:00-14:00", -840, 50_400),
        ("2000-01-01T00:00:00+13:59", 839, -50_340),
    ] {
        assert_eq!(moment(lex).tz, Some(tz), "{lex}");
        assert_eq!(seconds(start, lex), (s, 1), "{lex}");
        assert_eq!(read(lex, "dateTimeStamp"), read(lex, "dateTime"), "{lex}");
        assert!(
            in_value_space(&value(lex, "dateTime"), Builtin::DateTimeStamp),
            "{lex}"
        );
    }
    assert_eq!(moment(start).tz, None);
    ill_typed("dateTimeStamp", &[start]);
    assert!(!in_value_space(
        &value(start, "dateTime"),
        Builtin::DateTimeStamp
    ));
    assert!(in_value_space(&value(start, "dateTime"), Builtin::DateTime));

    // A year too large to compute with, and a fraction too fine to represent.
    unsupported(
        "dateTime",
        &[
            "10000000000000000000-02-29T00:00:00",
            "-10000000000000000000-01-01T00:00:00Z",
            &format!("2000-01-01T00:00:00.{}1", "0".repeat(40)),
        ],
    );
    ill_typed(
        "dateTime",
        &[
            "10000000000000000001-02-29T00:00:00",
            "10000000000000000000-02-30T00:00:00",
            "10000000000000000000-01-01T25:00:00",
        ],
    );
    assert_eq!(
        seconds(
            "9223372036854775806-01-01T00:00:00",
            "9223372036854775807-01-01T00:00:00"
        )
        .0 % 86_400,
        0
    );
}

/// Whether a year with a hundred digits is a leap year depends on its last four.
#[test]
fn the_length_of_february_needs_only_the_end_of_the_year() {
    for (end, leap) in [
        ("2024", true),
        ("2023", false),
        ("2100", false),
        ("2000", true),
    ] {
        let date = format!("{}{end}-02-29", "9".repeat(96));
        assert_eq!(read(&date, "date").is_ok(), leap, "{end}");
        let error = if leap {
            ValueError::Unsupported
        } else {
            ValueError::IllTyped
        };
        for sign in ["", "-"] {
            assert_eq!(
                read(&format!("{sign}{date}T00:00:00"), "dateTime"),
                Err(error.clone()),
                "{end}"
            );
        }
    }
}

/// Dates and times that no calendar or clock has, in every datatype that contains them.
#[test]
fn dates_times_and_timezones_have_limits() {
    for (year, month, last) in [
        (2023, 1, 31),
        (2023, 2, 28),
        (2024, 2, 29),
        (2000, 2, 29),
        (1900, 2, 28),
        (2100, 2, 28),
        (2023, 3, 31),
        (2023, 4, 30),
        (2023, 5, 31),
        (2023, 6, 30),
        (2023, 7, 31),
        (2023, 8, 31),
        (2023, 9, 30),
        (2023, 10, 31),
        (2023, 11, 30),
        (2023, 12, 31),
        (12_000, 2, 29),
        (12_100, 2, 28),
    ] {
        for day in [0, 1, last, last + 1] {
            let date = format!("{year}-{month:02}-{day:02}");
            let ok = day >= 1 && day <= last;
            assert_eq!(read(&date, "date").is_ok(), ok, "{date}");
            assert_eq!(
                read(&format!("{date}T00:00:00"), "dateTime").is_ok(),
                ok,
                "{date}"
            );
        }
    }
    for (month, ok) in [
        ("00", false),
        ("01", true),
        ("12", true),
        ("13", false),
        ("1", false),
        ("001", false),
    ] {
        assert_eq!(
            read(&format!("2023-{month}"), "gYearMonth").is_ok(),
            ok,
            "{month}"
        );
        assert_eq!(
            read(&format!("2023-{month}-01"), "date").is_ok(),
            ok,
            "{month}"
        );
        assert_eq!(
            read(&format!("2023-{month}-01T00:00:00"), "dateTime").is_ok(),
            ok,
            "{month}"
        );
    }
    for (year, ok) in [
        ("2023", true),
        ("0000", true),
        ("0001", true),
        ("-0001", true),
        ("10000", true),
        ("-10000", true),
        ("023", false),
        ("02023", false),
        ("00000", false),
        ("+2023", false),
        ("--2023", false),
        ("20a3", false),
        ("", false),
        ("-", false),
    ] {
        assert_eq!(read(year, "gYear").is_ok(), ok, "{year:?}");
        assert_eq!(
            read(&format!("{year}-01"), "gYearMonth").is_ok(),
            ok,
            "{year:?}"
        );
        assert_eq!(
            read(&format!("{year}-01-01"), "date").is_ok(),
            ok,
            "{year:?}"
        );
        assert_eq!(
            read(&format!("{year}-01-01T00:00:00"), "dateTime").is_ok(),
            ok,
            "{year:?}"
        );
    }
    for (clock, ok) in [
        ("00:00:00", true),
        ("23:59:59", true),
        ("23:59:59.999", true),
        ("24:00:00", true),
        ("24:00:00.00", true),
        ("24:00:00.01", false),
        ("24:00:01", false),
        ("24:01:00", false),
        ("25:00:00", false),
        ("23:60:00", false),
        ("23:59:60", false),
        ("1:00:00", false),
        ("01:0:00", false),
        ("01:00:0", false),
        ("01:00", false),
        ("01:00:00:00", false),
        ("01:00:00.", false),
        ("01:00:00.x", false),
        ("0x:00:00", false),
        ("00:0x:00", false),
        ("00:00:0x", false),
        ("", false),
    ] {
        assert_eq!(read(clock, "time").is_ok(), ok, "{clock:?}");
        assert_eq!(
            read(&format!("2023-01-01T{clock}"), "dateTime").is_ok(),
            ok,
            "{clock:?}"
        );
    }
    for (zone, ok) in [
        ("", true),
        ("Z", true),
        ("+00:00", true),
        ("-13:59", true),
        ("+14:00", true),
        ("+14:01", false),
        ("-14:01", false),
        ("+15:00", false),
        ("+01:59", true),
        ("+01:60", false),
        ("+1:00", false),
        ("+01:0", false),
        ("+0100", false),
        ("+01", false),
        ("+0a:00", false),
        ("+00:0a", false),
        ("z", false),
        ("ZZ", false),
        ("*01:00", false),
        ("+01-00", false),
    ] {
        for (local, body) in [
            ("dateTime", "2023-01-01T00:00:00"),
            ("time", "00:00:00"),
            ("date", "2023-01-01"),
            ("gYearMonth", "2023-01"),
            ("gYear", "2023"),
        ] {
            let lex = format!("{body}{zone}");
            assert_eq!(read(&lex, local).is_ok(), ok, "{lex:?}^^{local}");
        }
    }
    ill_typed(
        "dateTime",
        &[
            "2023-01-01",
            "2023-01-01 00:00:00",
            "2023-01T00:00:00",
            "2023T00:00:00",
            "T00:00:00",
            "2023-01-01T",
            "2023-01-01T00:00:00 ",
        ],
    );
    ill_typed(
        "date",
        &[
            "2023-01",
            "2023-01-01-01",
            "2023-1-01",
            "2023-01-1",
            "2023-01-01T00:00:00",
        ],
    );
    ill_typed("gYearMonth", &["2023", "2023-01-01"]);
    ill_typed("gYear", &["2023-01", "2023-"]);
}

#[test]
fn temporal_values_are_equal_where_xsd_says() {
    groups(
        "time",
        &[
            &["00:00:00", "24:00:00", "00:00:00.0", "24:00:00.000"],
            &["00:00:00Z", "24:00:00Z", "00:00:00+00:00", "00:00:00-00:00"],
            &["00:00:00+01:00"],
            &["01:02:03", "01:02:03.000"],
            &["01:02:03.5", "01:02:03.50"],
            &["01:02:03.05"],
            &["10:02:03"],
            &["01:20:03"],
        ],
    );
    groups(
        "date",
        &[
            &["2024-01-02"],
            &["2024-02-01"],
            &["-2024-01-02"],
            &["2024-01-02Z"],
            &["2024-01-02-01:00"],
            &["2024-01-02+01:00"],
            &["0000-01-01", "-0000-01-01"],
        ],
    );
    groups(
        "gYear",
        &[
            &["0000", "-0000"],
            &["0001"],
            &["-0001"],
            &["0001Z", "0001+00:00"],
        ],
    );
    groups(
        "gYearMonth",
        &[
            &["0000-01", "-0000-01"],
            &["0001-01"],
            &["-0001-01"],
            &["0001-02"],
        ],
    );
    groups(
        "duration",
        &[
            &[
                "P0Y",
                "-P0Y",
                "PT0S",
                "-PT0.0S",
                "P0M",
                "P0D",
                "PT0H",
                "PT0M",
                "P0Y0M0DT0H0M0S",
            ],
            &["P1Y", "P12M", "P0Y12M", "P1Y0D"],
            &["-P1Y", "-P12M"],
            &["P1Y1M", "P13M"],
            &["P1M"],
            &[
                "P1D",
                "PT24H",
                "PT1440M",
                "PT86400S",
                "PT23H59M60S",
                "P1DT0.S",
            ],
            &["-P1D", "-PT24H"],
            &["PT1H", "PT60M", "PT3600S"],
            &["PT1M", "PT60S"],
            &["PT1S", "PT1.S", "PT1.0S"],
            &["PT.5S", "PT0.5S", "PT0.50S"],
            &["-PT.5S"],
            &["PT.05S"],
            &["P1M30D"],
            &["P1Y2M3DT4H5M6.7S", "P14M3DT4H5M6.70S"],
            &[
                "P99999999999999999999999999Y",
                "P1199999999999999999999999988M",
            ],
        ],
    );
    ill_typed(
        "duration",
        &[
            "", "P", "-P", "PT", "P1YT", "1Y", "+P1Y", "--P1Y", "P-1Y", "P1", "P1S", "PT1D",
            "PT1Y", "P1H", "P1M1Y", "P1D1M", "PT1S1M", "PT1M1H", "P1Y1Y", "P1.5Y", "P1.5D",
            "PT1.5H", "PT1.5M", "PT.S", "PT1.5", "PT1.2.3S", "PTS", "PY", "P1W", "P1YT1S ", "P 1Y",
            "p1Y", "P1y", "P1Y2MT", "T1S",
        ],
    );
}
