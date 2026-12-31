//! Out-of-range numbers, deep nesting and degenerate paths give ordinary errors or
//! answers, on a thread with a 2 MiB stack.
#![cfg(feature = "engine")]

use oxrdf::{Literal, NamedNode, Term};
use sparq_core::Graph;
use sparq_geo::{geof_registry, parse_gml_literal, parse_wkt_literal, vocab, GeoError, GeoIndex};

const SQUARE: &str = "POLYGON((0 0, 3 0, 3 3, 0 3, 0 0))";
/// Every function that takes one geometry and nothing else.
const UNARY: [&str; 13] = [
    "metricArea",
    "metricLength",
    "metricPerimeter",
    "maxX",
    "minX",
    "maxY",
    "minY",
    "isEmpty",
    "envelope",
    "boundary",
    "centroid",
    "convexHull",
    "getSRID",
];
/// Every function that takes two geometries and nothing else.
const BINARY: [&str; 28] = [
    "sfEquals",
    "sfDisjoint",
    "sfIntersects",
    "sfTouches",
    "sfCrosses",
    "sfWithin",
    "sfContains",
    "sfOverlaps",
    "ehEquals",
    "ehDisjoint",
    "ehMeet",
    "ehOverlap",
    "ehCovers",
    "ehCoveredBy",
    "ehInside",
    "ehContains",
    "rcc8eq",
    "rcc8dc",
    "rcc8ec",
    "rcc8po",
    "rcc8tppi",
    "rcc8tpp",
    "rcc8ntpp",
    "rcc8ntppi",
    "intersection",
    "union",
    "difference",
    "symDifference",
];

fn typed(value: &str, datatype: &str) -> Term {
    Term::Literal(Literal::new_typed_literal(
        value,
        NamedNode::new_unchecked(datatype),
    ))
}

fn wkt(value: &str) -> Term {
    typed(value, vocab::WKT_LITERAL)
}

fn gml(value: &str) -> Term {
    typed(value, vocab::GML_LITERAL)
}

fn number(value: &str) -> Term {
    typed(value, "http://www.w3.org/2001/XMLSchema#double")
}

fn unit(name: &str) -> Term {
    Term::NamedNode(NamedNode::new_unchecked(format!("{}{name}", vocab::UOM_NS)))
}

fn call(name: &str, args: &[Term]) -> Result<String, String> {
    let registry = geof_registry();
    let function = registry
        .get(&format!("{}{name}", vocab::GEOF_NS))
        .expect("registered");
    match function(args)? {
        Term::Literal(value) => Ok(value.value().to_string()),
        other => panic!("geof:{name} returned {other}"),
    }
}

/// Runs every registered function shape over `g`.
fn call_all(g: &Term) -> Vec<(&'static str, Result<String, String>)> {
    let square = wkt(SQUARE);
    let mut results: Vec<_> = UNARY
        .iter()
        .map(|name| (*name, call(name, std::slice::from_ref(g))))
        .collect();
    for name in BINARY {
        // The second call uses the prepared form of the operands.
        results.push((name, call(name, &[g.clone(), square.clone()])));
        results.push((name, call(name, &[square.clone(), g.clone()])));
    }
    let pattern = Term::Literal(Literal::new_simple_literal("T********"));
    results.push((
        "relate",
        call("relate", &[g.clone(), square.clone(), pattern]),
    ));
    results.push(("simplify", call("simplify", &[g.clone(), number("0.5")])));
    for unit_name in ["metre", "degree"] {
        let unit = unit(unit_name);
        results.push((
            "distance",
            call("distance", &[g.clone(), square.clone(), unit.clone()]),
        ));
        results.push((
            "distance",
            call("distance", &[square.clone(), g.clone(), unit.clone()]),
        ));
        results.push(("buffer", call("buffer", &[g.clone(), number("1"), unit])));
    }
    results
}

fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

fn arc_by_center(center: &str, start: &str, end: &str) -> String {
    format!(
        "<Curve><segments><ArcByCenterPoint><pos>{center}</pos><radius>1</radius>\
         <startAngle>{start}</startAngle><endAngle>{end}</endAngle>\
         </ArcByCenterPoint></segments></Curve>"
    )
}

#[test]
fn non_finite_and_huge_coordinates_are_errors() {
    on_small_stack(|| {
        for ordinate in ["-NaN", "+NaN", "-inf", "1e999", "-1e999", "1e308", "1e200"] {
            for lex in [
                format!("POINT({ordinate} 1)"),
                format!("LINESTRING(1 1, {ordinate} 2)"),
                format!("POLYGON((0 0, 4 0, {ordinate} 4, 0 0))"),
                format!("<{}> POINT(1 {ordinate})", vocab::EPSG_4326),
                format!("GEOMETRYCOLLECTION(POINT(0 0), POINT(1 {ordinate}))"),
            ] {
                assert!(
                    matches!(parse_wkt_literal(&lex), Err(GeoError::Parse(_))),
                    "{lex}"
                );
                for (name, result) in call_all(&wkt(&lex)) {
                    assert!(result.is_err(), "geof:{name} of {lex}: {result:?}");
                }
            }
        }
        for ordinate in ["NaN", "-NaN", "inf", "-infinity", "1e999", "1e308"] {
            for lex in [
                format!("<Point><pos>{ordinate} 2</pos></Point>"),
                format!("<LineString><posList>0 0 1 {ordinate}</posList></LineString>"),
                format!(
                    "<Polygon><exterior><LinearRing><posList>0 0 {ordinate} 0 4 4 0 4 0 0\
                     </posList></LinearRing></exterior></Polygon>"
                ),
                format!(
                    "<Envelope><lowerCorner>0 0</lowerCorner>\
                     <upperCorner>{ordinate} 1</upperCorner></Envelope>"
                ),
                format!(
                    "<Curve><segments><Arc><posList>0 0 {ordinate} 1 2 0</posList></Arc>\
                     </segments></Curve>"
                ),
                arc_by_center(&format!("{ordinate} 0"), "0", "90"),
            ] {
                assert!(
                    matches!(parse_gml_literal(&lex), Err(GeoError::Parse(_))),
                    "{lex}"
                );
                for (name, result) in call_all(&gml(&lex)) {
                    assert!(result.is_err(), "geof:{name} of {lex}: {result:?}");
                }
            }
        }
    });
}

#[test]
fn index_skips_non_finite_coordinates() {
    const PREFIX: &str = "@prefix geo: <http://www.opengis.net/ont/geosparql#> .\n";
    let bad = [
        ("asWKT", "POINT(-NaN 1)", "wktLiteral"),
        ("asWKT", "POINT(1e999 1)", "wktLiteral"),
        ("asWKT", "LINESTRING(1 1, -1e999 1e999)", "wktLiteral"),
        ("asGML", "<Point><pos>NaN 1</pos></Point>", "gmlLiteral"),
        ("asGML", "<Point><pos>1e999 1</pos></Point>", "gmlLiteral"),
    ];
    let mut data = PREFIX.to_string();
    let mut bad_triples = Vec::new();
    for (i, (predicate, lex, datatype)) in bad.iter().enumerate() {
        data.push_str(&format!(
            "<http://ex/bad{i}> geo:{predicate} \"{lex}\"^^geo:{datatype} .\n"
        ));
        bad_triples.push([
            Term::NamedNode(NamedNode::new_unchecked(format!("http://ex/bad{i}"))),
            Term::NamedNode(NamedNode::new_unchecked(format!(
                "{}{predicate}",
                vocab::GEO_NS
            ))),
            typed(lex, &format!("{}{datatype}", vocab::GEO_NS)),
        ]);
    }
    let mut points = PREFIX.to_string();
    for i in 0..40 {
        points.push_str(&format!(
            "<http://ex/p{i}> geo:asWKT \"POINT({i} 1)\"^^geo:wktLiteral .\n"
        ));
    }

    let mixed = Graph::load_str(&format!("{data}{points}"), "turtle").unwrap();
    let index = GeoIndex::build(&mixed);
    assert_eq!((index.len(), index.skipped()), (40, bad.len()));

    let mut graph = Graph::load_str(&points, "turtle").unwrap();
    let mut index = GeoIndex::build(&graph);
    graph.apply_delta(&bad_triples, &[]).unwrap();
    index.apply_delta(&graph, &bad_triples, &[]);
    assert_eq!((index.len(), index.skipped()), (40, bad.len()));
}

#[test]
fn numeric_arguments_are_finite_and_in_range() {
    let line = wkt("LINESTRING(0 0, 1 1, 2 0)");
    for value in ["NaN", "INF", "-INF", "inf", "1e999"] {
        assert!(
            call("simplify", &[line.clone(), number(value)]).is_err(),
            "{value}"
        );
        for unit_name in ["metre", "degree"] {
            let args = [line.clone(), number(value), unit(unit_name)];
            assert!(call("buffer", &args).is_err(), "{value} {unit_name}");
        }
    }
    assert!(call("buffer", &[line.clone(), number("1e300"), unit("degree")]).is_err());
    assert!(call("buffer", &[line, number("0.1"), unit("degree")]).is_ok());
}

#[test]
fn arc_keeps_one_full_turn_and_its_end() {
    let vertices = |start: &str, end: &str| {
        let parsed = parse_gml_literal(&arc_by_center("0 0", start, end)).unwrap();
        let geo_types::Geometry::LineString(line) = parsed.geometry else {
            panic!("not a line")
        };
        (line.0.len(), *line.0.last().unwrap())
    };
    let (circle, _) = vertices("0", "360");
    assert!((73..=74).contains(&circle), "{circle}");
    let (one_and_a_quarter, end) = vertices("0", "450");
    assert!((circle + 17..=circle + 19).contains(&one_and_a_quarter));
    assert!(end.x.abs() < 1e-9 && (end.y - 1.0).abs() < 1e-9, "{end:?}");
    assert_eq!(vertices("0", "3690").0, one_and_a_quarter);
    for end in ["1e10", "-1e18", "1e300"] {
        assert!(vertices("0", end).0 <= 2 * circle, "{end}");
    }
    assert_eq!(vertices("350", "370").0, 5);
    for (start, end) in [("0", "NaN"), ("inf", "0"), ("-inf", "inf"), ("0", "1e999")] {
        assert!(
            parse_gml_literal(&arc_by_center("0 0", start, end)).is_err(),
            "{start} {end}"
        );
    }
}

#[test]
fn nesting_is_limited() {
    on_small_stack(|| {
        let nested_gml = |depth: usize| {
            format!(
                "{}<Point><pos>1 2</pos></Point>{}",
                "<MultiGeometry><geometryMember>".repeat(depth),
                "</geometryMember></MultiGeometry>".repeat(depth)
            )
        };
        let nested_wkt = |depth: usize| {
            format!(
                "{}POINT(1 2){}",
                "GEOMETRYCOLLECTION(".repeat(depth),
                ")".repeat(depth)
            )
        };
        assert!(call_all(&gml(&nested_gml(60)))
            .iter()
            .any(|(_, result)| result.is_ok()));
        assert!(call_all(&wkt(&nested_wkt(100)))
            .iter()
            .any(|(_, result)| result.is_ok()));

        let depth = 200_000;
        let metadata = format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth));
        assert!(parse_wkt_literal(&nested_wkt(depth)).is_err());
        for lex in [
            nested_gml(depth),
            "<a>".repeat(depth),
            format!("<Point><pos>1 2</pos>{metadata}</Point>"),
        ] {
            assert!(parse_gml_literal(&lex).is_err());
        }
    });
}

/// The CRS IRI is shared by the elements, not copied into each of them.
#[test]
fn long_crs_iri_with_many_elements() {
    let iri = format!("http://ex/{}", "a".repeat(400_000));
    let members = "<pointMember><Point><pos>1 2</pos></Point></pointMember>".repeat(20_000);
    let parsed = parse_gml_literal(&format!(
        "<MultiPoint srsName='{iri}'>{members}</MultiPoint>"
    ))
    .unwrap();
    assert_eq!(parsed.crs.iri(), iri);
}

/// Each vertex is the farthest one from the chord that follows it.
#[test]
fn simplify_does_not_recurse_per_vertex() {
    on_small_stack(|| {
        let n = 12_000;
        let vertices: Vec<String> = (0..n)
            .map(|i| format!("{i} {}", if i % 2 == 0 { n - i } else { i - n }))
            .collect();
        let lex = format!("LINESTRING({})", vertices.join(","));
        assert_eq!(call("simplify", &[wkt(&lex), number("0.5")]).unwrap(), lex);
    });
}

#[test]
fn simplify_matches_geo() {
    use geo::Simplify;
    use rand::{RngExt, SeedableRng};
    let mut rng = rand::rngs::StdRng::seed_from_u64(7);
    for _ in 0..2_000 {
        let len = rng.random_range(0..12);
        let path: geo_types::LineString<f64> = (0..len)
            .map(|_| {
                (
                    f64::from(rng.random_range(-6..6)),
                    f64::from(rng.random_range(-6..6)),
                )
            })
            .collect();
        let polygon = geo_types::Polygon::new(path.clone(), vec![path.clone()]);
        for tolerance in [0.5, 1.5, 4.0, 20.0] {
            let simplify = |g: geo_types::Geometry<f64>| {
                sparq_geo::geof::simplify(&sparq_geo::GeoGeometry::new(g), tolerance).unwrap()
            };
            assert_eq!(
                simplify(path.clone().into()).geometry,
                path.simplify(tolerance).into()
            );
            assert_eq!(
                simplify(polygon.clone().into()).geometry,
                polygon.simplify(tolerance).into()
            );
        }
    }
}

#[test]
fn degenerate_paths_are_accepted() {
    for lex in [
        "POLYGON EMPTY",
        "POLYGON((1 1))",
        "POLYGON((0 0, 9 0, 9 9, 0 9, 0 0), EMPTY)",
        "POLYGON((0 0, 9 0, 9 9, 0 9, 0 0), (2 2))",
        "POLYGON((0 0, 9 0, 9 9, 0 9, 0 0), (2 154, 2 154))",
        "MULTIPOLYGON(EMPTY, ((5 5, 9 5, 9 9, 5 5)))",
        "LINESTRING(5 5)",
        "MULTILINESTRING((5 5), (6 6, 7 7))",
        "GEOMETRYCOLLECTION(LINESTRING(5 5), POLYGON EMPTY)",
    ] {
        for (name, result) in call_all(&wkt(lex)) {
            if let Ok(value) = result {
                assert!(
                    !value.contains("NaN") && !value.contains("INF"),
                    "{name} {lex}: {value}"
                );
            }
        }
        assert!(
            call("buffer", &[wkt(lex), number("1"), unit("degree")]).is_ok(),
            "{lex}"
        );
    }
    let distance = |a: &str, b: &str| {
        call("distance", &[wkt(a), wkt(b), unit("degree")])
            .unwrap()
            .parse::<f64>()
            .unwrap()
    };
    assert_eq!(distance("LINESTRING(0 0)", "LINESTRING(3 4, 9 9)"), 5.0);
    assert_eq!(distance("POLYGON((0 0))", "POINT(3 4)"), 5.0);
}

/// The overlay grid has too few steps for such a radius.
#[test]
fn buffer_radius_is_not_tiny_next_to_a_line() {
    for (lex, radius, unit_name) in [
        ("LINESTRING(15 -9, -2 -3, -8000 -3)", "3", "metre"),
        ("LINESTRING(-14 4, 13 3, -4 3, 18 -8e8)", "5", "degree"),
        (
            "GEOMETRYCOLLECTION(LINESTRING(-14 4, 13 3, -4 3, 18 -8e8))",
            "5",
            "degree",
        ),
        // The line is short, but the collection is not.
        (
            "GEOMETRYCOLLECTION(LINESTRING(14000 16000, 11000 6000, 18000 11000, 15000 3000, \
             10000 15000, 8000 2000, 17000 16000, 19000 7000, 8000 5000, 13000 10000, \
             19000 5000), POINT(92112328.38932252 0))",
            "1.4237981136569898e-2",
            "degree",
        ),
        (
            "LINESTRING(1e12 7e11, 1000000000001 7e11, 1e12 700000000001)",
            "0.0001",
            "degree",
        ),
    ] {
        let result = call("buffer", &[wkt(lex), number(radius), unit(unit_name)]);
        assert!(result.is_err(), "{lex}: {result:?}");
    }
    let tiny = "LINESTRING(-1e-320 -1e-320, 1e-320 1e-320, 1e-320 0, 0 1e-320)";
    assert!(call("buffer", &[wkt(tiny), number("1e-300"), unit("metre")]).is_ok());
    // One metre around a line of about a thousand kilometres.
    let long = wkt("LINESTRING(0 45, 4 46, 12 47)");
    assert!(call("buffer", &[long, number("1"), unit("metre")])
        .unwrap()
        .contains("MULTIPOLYGON"));
}

/// The parts of a line overlay grow with the product of the operand sizes.
#[test]
fn line_overlay_parts_are_limited() {
    let zigzag = |n: usize, swap: bool| {
        let vertices: Vec<String> = (0..n)
            .map(|i| (i, if i % 2 == 0 { 0 } else { n }))
            .map(|(x, y)| {
                if swap {
                    format!("{y} {x}.3")
                } else {
                    format!("{x} {y}")
                }
            })
            .collect();
        wkt(&format!("LINESTRING({})", vertices.join(",")))
    };
    assert!(call("intersection", &[zigzag(20, false), zigzag(20, true)]).is_ok());
    assert!(call("intersection", &[zigzag(500, false), zigzag(500, true)]).is_err());

    let back_and_forth: Vec<_> = (0..400).map(|i| format!("{} 0", (i % 2) * 1000)).collect();
    let dashes: Vec<_> = (0..500)
        .map(|i| format!("({} 0, {}.5 0)", i * 2, i * 2))
        .collect();
    let line = wkt(&format!("LINESTRING({})", back_and_forth.join(",")));
    let dashes = wkt(&format!("MULTILINESTRING({})", dashes.join(",")));
    assert!(call("difference", &[line, dashes.clone()]).is_err());
    assert!(call("difference", &[wkt("LINESTRING(0 0, 1000 0)"), dashes]).is_ok());
}

/// Rounding to the overlay grid leaves a hole outside every outer ring.
#[test]
fn holes_without_a_parent_are_dropped() {
    let a = "((999.98 10000.003, 3000.016 2999.987, 3568.881 10395.192, 3568.884 10395.234, \
             3999.99 16000.018, 3568.843 10395.227, 999.98 10000.003), (1000.026 9999.983, \
             3568.84 10395.186, 2999.988 3000.114, 1000.026 9999.983))";
    let far = "((64690258.114647634 0, 64691258.114647634 0, 64691258.114647634 1000, \
               64690258.114647634 0))";
    let polygon = |rings: &str| wkt(&format!("POLYGON{rings}"));
    let area = |value: &str| {
        let geometry = parse_wkt_literal(value).unwrap().geometry;
        geo::Area::unsigned_area(&geometry)
    };
    let expected = area(&format!("POLYGON{a}")) + area(&format!("POLYGON{far}"));
    for name in ["union", "symDifference"] {
        let result = call(name, &[polygon(a), polygon(far)]).unwrap();
        assert!((area(&result) - expected).abs() < 1e-3 * expected, "{name}");
    }
    for parts in [
        format!("MULTIPOLYGON({a}, {far})"),
        format!("GEOMETRYCOLLECTION(POLYGON{a}, POLYGON{far})"),
    ] {
        for radius in ["0", "0.001", "10"] {
            let args = [wkt(&parts), number(radius), unit("degree")];
            assert!(call("buffer", &args).is_ok(), "{parts} {radius}");
        }
    }
}

/// A ring with `n` teeth, over the whole height of the square of side `n`.
fn comb(n: usize, swap: bool) -> String {
    let n_f = n as f64;
    let mut ring = vec![(-1.0, -2.0), (-1.0, -1.0)];
    for i in 0..n {
        let x = i as f64;
        ring.extend([
            (x + 0.1, -1.0),
            (x + 0.2, n_f),
            (x + 0.7, n_f),
            (x + 0.8, -1.0),
        ]);
    }
    ring.extend([(n_f + 1.0, -1.0), (n_f + 1.0, -2.0), (-1.0, -2.0)]);
    vertices(
        ring.into_iter()
            .map(|(x, y)| if swap { (y, x) } else { (x, y) }),
    )
}

/// A ring where each side crosses almost every other one.
fn star(n: usize) -> String {
    vertices((0..=n).map(|i| {
        let angle = ((i * ((n - 1) / 2)) % n) as f64 / n as f64 * std::f64::consts::TAU;
        (100.0 * angle.cos(), 100.0 * angle.sin())
    }))
}

fn vertices(coords: impl Iterator<Item = (f64, f64)>) -> String {
    coords
        .map(|(x, y)| format!("{x} {y}"))
        .collect::<Vec<_>>()
        .join(",")
}

#[test]
fn overlay_crossings_are_limited() {
    let polygon = |ring: String| wkt(&format!("POLYGON(({ring}))"));
    let line = |path: String| wkt(&format!("LINESTRING({path})"));
    let buffer = |g: Term| call("buffer", &[g, number("1"), unit("degree")]);
    let limited = |result: Result<String, String>| {
        let error = result.unwrap_err();
        assert!(error.contains("meet this often"), "{error}");
    };
    let start = std::time::Instant::now();
    for name in ["intersection", "union", "difference", "symDifference"] {
        limited(call(
            name,
            &[polygon(comb(1_000, false)), polygon(comb(1_000, true))],
        ));
        limited(call(name, &[polygon(star(1_001)), wkt(SQUARE)]));
        if name != "union" {
            limited(call(
                name,
                &[line(comb(1_000, false)), polygon(comb(1_000, true))],
            ));
        }
        assert!(call(name, &[polygon(comb(20, false)), polygon(comb(20, true))]).is_ok());
        assert!(call(name, &[line(comb(20, false)), polygon(comb(20, true))]).is_ok());
        assert!(call(name, &[polygon(star(51)), wkt(SQUARE)]).is_ok());
    }
    // Many lines, each clipped to a polygon with many vertices.
    let short = vec!["(0 0, 1 1)"; 20_000].join(",");
    let lines = wkt(&format!("MULTILINESTRING({short})"));
    limited(call("intersection", &[lines, polygon(comb(1_000, false))]));
    limited(buffer(line(star(1_001))));
    limited(buffer(polygon(star(1_001))));
    let points = vec!["0 0"; 30_000].join(",");
    limited(buffer(wkt(&format!("MULTIPOINT({points})"))));
    assert!(buffer(line(star(51))).is_ok());
    assert!(buffer(polygon(star(51))).is_ok());
    assert!(start.elapsed().as_secs() < 90, "{:?}", start.elapsed());
}

#[test]
fn large_ordinary_overlays_are_accepted() {
    // An outline of 40,000 vertices with bays of several sizes.
    let outline = |shift: f64| {
        let n = 40_000;
        vertices((0..=n).map(|i| {
            let t = f64::from(i % n) / f64::from(n) * std::f64::consts::TAU;
            let bays = (7.0 * t).sin() + 0.3 * (151.0 * t).sin() + 0.02 * (4_001.0 * t).sin();
            let radius = 20.0 + bays;
            (shift + radius * t.cos(), radius * t.sin())
        }))
    };
    let [a, b] = [0.0, 0.01].map(|shift| wkt(&format!("POLYGON(({}))", outline(shift))));
    let line = wkt(&format!("LINESTRING({})", outline(0.0)));
    for name in ["intersection", "union", "difference", "symDifference"] {
        for (x, y) in [
            (&a, &b),
            (&a, &a),
            (&line, &b),
            (&line, &line),
            (&a, &wkt(SQUARE)),
        ] {
            assert!(call(name, &[x.clone(), y.clone()]).is_ok(), "{name}");
        }
    }
    for g in [a, line] {
        assert!(call("buffer", &[g, number("0.001"), unit("degree")]).is_ok());
    }
}

/// A wavy line of `n` vertices around the height `y`.
fn wave(n: usize, y: f64) -> String {
    vertices((0..n).map(|i| {
        let x = i as f64 * 10.0 / n as f64;
        (x, y + 0.3 * (x * 20.0).sin())
    }))
}

/// A line of `n` long slanted strokes next to each other.
fn strokes(n: usize, shift: f64) -> String {
    vertices((0..n).map(|i| {
        let (step, end) = (i as f64 / n as f64, (i % 2) as f64 * 10.0);
        (shift + end + step, end - step)
    }))
}

fn assert_limited(result: Result<String, String>) {
    let error = result.unwrap_err();
    assert!(error.contains("meet this often"), "{error}");
}

#[test]
fn distance_work_is_limited() {
    let line = |n, y| wkt(&format!("LINESTRING({})", wave(n, y)));
    let distance = |a: &Term, b: &Term, name: &str| {
        let result = call("distance", &[a.clone(), b.clone(), unit(name)])?;
        Ok::<f64, String>(result.parse().unwrap())
    };
    let start = std::time::Instant::now();
    let detailed = line(15_000, 0.0);
    for (name, n, scale) in [("metre", 10_001, 111_000.0), ("degree", 7_100, 1.0)] {
        // Two detailed lines, apart or with overlapping boxes, in both orders.
        for y in [1.0, 0.01] {
            let (a, b) = (line(n, 0.0), line(n, y));
            for result in [distance(&a, &b, name), distance(&b, &a, name)] {
                if name == "metre" {
                    assert_limited(result.map(|d| d.to_string()));
                } else {
                    let d = result.unwrap();
                    assert!(d > 0.0 && d < y, "{d}");
                }
            }
        }
        // They are at distance 0 if they meet.
        assert_eq!(distance(&detailed, &detailed, name), Ok(0.0));
        assert_eq!(distance(&line(n, 0.0), &detailed, name), Ok(0.0));
        // A small geometry against a detailed one, and two ordinary ones.
        for small in ["POINT(5 2)", "LINESTRING(4 2, 5 2)", SQUARE] {
            let d = distance(&wkt(small), &detailed, name).unwrap();
            assert_eq!(d == 0.0, small == SQUARE, "{small} {name}: {d}");
        }
        let d = distance(&line(600, 0.0), &line(600, 1.0), name).unwrap();
        assert!((0.3 * scale..1.1 * scale).contains(&d), "{name}: {d}");
    }
    assert!(start.elapsed().as_secs() < 90, "{:?}", start.elapsed());
}

#[test]
fn relation_work_is_limited() {
    let line = |path: String| wkt(&format!("LINESTRING({path})"));
    let polygon = |ring: String| wkt(&format!("POLYGON(({ring}))"));
    let relate = |a: &Term, b: &Term| {
        let pattern = Term::Literal(Literal::new_simple_literal("T********"));
        call("relate", &[a.clone(), b.clone(), pattern])
    };
    let short = |n: usize, y: f64| {
        let paths: Vec<_> = (0..n)
            .map(|i| i as f64 / n as f64)
            .map(|x| format!("({x} {y}, {x} {})", 1.0 - y))
            .collect();
        wkt(&format!("MULTILINESTRING({})", paths.join(",")))
    };
    let across: Vec<_> = (0..800)
        .map(|i| f64::from(i) + 0.5)
        .flat_map(|t| [format!("({t} -1, {t} 801)"), format!("(-1 {t}, 801 {t})")])
        .collect();
    let start = std::time::Instant::now();
    let across = wkt(&format!("MULTILINESTRING({})", across.join(",")));
    for name in &BINARY[..16] {
        assert_limited(call(name, &[across.clone(), wkt("POINT(1 1)")]));
    }
    // Parallel strokes, where every pair of bounding boxes touches.
    let (a, b) = (line(strokes(7_000, 0.0)), line(strokes(7_000, 3.0)));
    assert_limited(call("sfDisjoint", &[a, b]));
    for (a, b) in [
        // One operand that crosses itself too often.
        (polygon(star(1_001)), wkt(SQUARE)),
        // Many parts, each located in a detailed geometry.
        (short(20_000, 0.3), line(wave(40_000, 0.5))),
    ] {
        // The second and third calls would use a prepared form.
        for name in ["sfWithin", "ehCovers", "sfIntersects"] {
            assert_limited(call(name, &[a.clone(), b.clone()]));
        }
        assert_limited(relate(&b, &a));
    }
    assert!(start.elapsed().as_secs() < 90, "{:?}", start.elapsed());
}

#[test]
fn large_ordinary_relations_are_accepted() {
    let line = |n, y| wkt(&format!("LINESTRING({})", wave(n, y)));
    let within = |a: &Term, b: &Term| call("sfWithin", &[a.clone(), b.clone()]);
    let (a, b) = (line(20_000, 0.0), line(20_000, 0.01));
    for _ in 0..2 {
        assert_eq!(within(&a, &a).as_deref(), Ok("true"));
        assert_eq!(within(&a, &b).as_deref(), Ok("false"));
    }
    let crossed = |swap| wkt(&format!("POLYGON(({}))", comb(200, swap)));
    let overlaps = call("sfOverlaps", &[crossed(false), crossed(true)]);
    assert_eq!(overlaps.as_deref(), Ok("true"));
    let points = wkt(&format!("MULTIPOINT({})", wave(2_000, 0.0)));
    let area = wkt(&format!(
        "POLYGON(({}, 10 -9, 0 -9, 0 0.5))",
        wave(2_000, 0.5)
    ));
    assert_eq!(within(&points, &area).as_deref(), Ok("true"));
}

#[test]
fn overlays_of_long_segments_are_fast_or_limited() {
    // Teeth with long parallel sides, then `n` short segments, closed around a corner.
    let teeth = |teeth: usize, n: usize| {
        let sides = (0..teeth).flat_map(|i| {
            let x = i as f64 * 0.02;
            [(x, 1000.0), (x + 618.0, 0.0)]
        });
        let right = teeth as f64 * 0.02 + 640.0;
        let short = (0..n).map(move |i| (right + i as f64 / n as f64, -10.0 - (i % 2) as f64));
        let corner = [(right + 9.0, 1010.0), (0.0, 1010.0), (0.0, 1000.0)];
        let ring = vertices(sides.chain(short).chain(corner));
        wkt(&format!("POLYGON(({ring}))"))
    };
    let start = std::time::Instant::now();
    assert!(call("union", &[teeth(9, 16_100), wkt(SQUARE)]).is_ok());
    assert!(call("union", &[teeth(500, 10), wkt(SQUARE)]).is_ok());
    assert_limited(call("union", &[teeth(16_000, 10), wkt(SQUARE)]));
    // Crossings that have to be rounded repeat the work for the long segments.
    let crossed = wkt("POLYGON((-9 -9, -5 -5.3, -5.1 -9, -9.2 -5, -9 -9))");
    assert!(call("union", &[teeth(500, 10), crossed.clone()]).is_ok());
    assert_limited(call("union", &[teeth(8_000, 10), crossed]));
    // Each line is clipped on its own, and repeats the work for the polygon.
    let lines = |n: usize| {
        let paths: Vec<_> = (0..n).map(|i| format!("(500{i} 0, 500{i} 1)")).collect();
        wkt(&format!("MULTILINESTRING({})", paths.join(",")))
    };
    let polygon = |n| wkt(&format!("POLYGON(({}))", star(n)));
    for name in ["intersection", "difference"] {
        assert!(call(name, &[lines(100), polygon(51)]).is_ok());
        assert_limited(call(name, &[lines(100), polygon(501)]));
    }
    assert!(start.elapsed().as_secs() < 90, "{:?}", start.elapsed());
}

#[test]
fn overlays_that_split_without_end_are_limited() {
    // Rings of long strokes that nearly coincide. They cross only a few times, but every
    // rounding of a crossing makes them cross again.
    let ring = |n: usize, mut seed: u64| {
        let extent = f64::from(1 << 30);
        let (sin, cos) = 1.2_f64.sin_cos();
        // Offsets from 0 to 12 without a pattern.
        let mut offset = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            12.0 * (seed >> 40) as f64 / f64::from(1 << 24)
        };
        let path: Vec<_> = (0..n)
            .map(|i| {
                let x = extent * ((i % 2) as f64 * 1.2 - 0.6) + offset();
                let y = offset() * 2.0 - 2.0;
                (x * cos - y * sin, x * sin + y * cos)
            })
            .collect();
        vertices(path.iter().copied().chain([path[0]]))
    };
    let start = std::time::Instant::now();
    let [a, b] = [1, 2].map(|seed| wkt(&format!("POLYGON(({}))", ring(101, seed))));
    assert_limited(call("union", &[a, b]));
    // One of these lines stays below the limit. They share it, or each would cost as much.
    let lines: Vec<_> = (0..40).map(|y| format!("(0 {y}, 1 {y})")).collect();
    let lines = wkt(&format!("MULTILINESTRING({})", lines.join(", ")));
    let polygon = wkt(&format!("POLYGON(({}))", ring(21, 2)));
    assert_limited(call("intersection", &[lines, polygon]));
    assert!(start.elapsed().as_secs() < 120, "{:?}", start.elapsed());
    // The limit is per overlay, so the next one is not affected.
    assert!(call("union", &[wkt(SQUARE), wkt(SQUARE)]).is_ok());
}

#[test]
fn planar_distance_does_not_depend_on_the_size() {
    // Degenerate and ordinary parts, all within 2 units of (x, 0).
    let parts = |x: i32| {
        let c = |dx: i32, y: i32| format!("{} {y}", x + dx);
        let (o, p, q) = (c(0, 0), c(1, 1), c(2, 0));
        [
            format!("POINT({o})"),
            format!("LINESTRING({o})"),
            format!("LINESTRING({p}, {o})"),
            format!("LINESTRING({o}, {o})"),
            format!("LINESTRING({p}, {p}, {o}, {o}, {q})"),
            format!("MULTILINESTRING(({o}), ({p}, {q}), ({p}))"),
            format!("MULTIPOINT({p}, {o}, {o})"),
            format!("POLYGON(({o}))"),
            format!("POLYGON(({o}, {o}))"),
            format!("POLYGON(({o}, {p}, {o}))"),
            format!("POLYGON(({o}, {p}, {q}, {o}), ({p}))"),
            format!("MULTIPOLYGON((({o})), (({p}, {q}, {o}, {p})))"),
            format!("GEOMETRYCOLLECTION(LINESTRING({p}), LINESTRING({o}, {q}))"),
        ]
    };
    // Each part goes with a circle of `n` points, far away on its own side.
    let with_circle = |part: &str, n: usize, x: f64| {
        let circle = vertices((0..n).map(|i| {
            let angle = i as f64 / n as f64 * std::f64::consts::TAU;
            (x + angle.cos(), angle.sin())
        }));
        wkt(&format!("GEOMETRYCOLLECTION({part}, LINESTRING({circle}))"))
    };
    let distance = |a: &Term, b: &Term| {
        let d = call("distance", &[a.clone(), b.clone(), unit("degree")]).unwrap();
        d.parse::<f64>().unwrap()
    };
    let start = std::time::Instant::now();
    for (i, a) in parts(0).iter().enumerate() {
        for (j, b) in parts(9).iter().enumerate() {
            // The line with one coordinate goes with every part, the others with themselves.
            if i != 1 && i != j {
                continue;
            }
            let [small, large] =
                [30, 7_100].map(|n| distance(&with_circle(a, n, -50.0), &with_circle(b, n, 60.0)));
            assert!((5.0..=9.0).contains(&small), "{a} {b}: {small}");
            assert_eq!(large, small, "{a} {b}");
            // An empty part does not count.
            if i == 1 && j == 1 {
                let empty = format!("LINESTRING EMPTY, POLYGON EMPTY, {a}");
                let (a, b) = (
                    with_circle(&empty, 7_100, -50.0),
                    with_circle(b, 7_100, 60.0),
                );
                assert_eq!((distance(&a, &b), distance(&b, &a)), (small, small));
            }
        }
    }
    // Two sets of points.
    let points = |n, x| wkt(&format!("MULTIPOINT({})", wave(n, x)));
    let [small, large] = [100, 7_100].map(|n| distance(&points(n, 0.0), &points(n, 5.0)));
    assert!((small - large).abs() < 0.1, "{small} {large}");
    assert!(start.elapsed().as_secs() < 90, "{:?}", start.elapsed());
}

/// A detailed outline keeps its buffer when the radius is many times its segment length.
#[test]
fn a_detailed_outline_has_a_buffer() {
    let n = 5_000;
    let outline = vertices((0..=n).map(|i| {
        let i = i % n;
        let angle = i as f64 / n as f64 * std::f64::consts::TAU;
        // Bays of several sizes, down to a few vertices.
        let r = [(3.0, 0.1), (17.0, 0.04), (101.0, 0.01), (911.0, 0.002)]
            .iter()
            .fold(1.0, |r, (k, size)| r + size * (k * angle).sin());
        (r * angle.cos(), r * angle.sin())
    }));
    let outline = wkt(&format!("POLYGON(({outline}))"));
    let buffer = call("buffer", &[outline, number("0.08"), unit("degree")]);
    assert!(buffer.is_ok(), "{buffer:?}");
}
