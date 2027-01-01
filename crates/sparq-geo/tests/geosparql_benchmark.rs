//! Fixture-gated GeoSPARQL Compliance Benchmark; not an official OGC ETS.
//! Fetch with `crates/sparq-geo/fetch-geosparql-benchmark.sh`.
//! GEOSPARQL_BENCHMARK_DIR overrides the checkout (default tests/fixtures/...);
//! SPARQ_EARL_OUT receives one query-id TAB passed|failed line per query.
//! The configuration is fixed across all queries: RDFS materialization, accessors,
//! and the opt-in query-rewrite entry point over the normal engine executor.

mod support {
    pub mod gsb;
}

use geo::{BoundingRect, Distance, Geodesic, Rect};
use geo_types::{Geometry, LineString, Point, Polygon};
use sparq_core::Graph;
use sparq_geo::parse_geometry_literal;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The benchmark's resource folder, or `None` when the default checkout is absent.
fn resources() -> Option<PathBuf> {
    let override_dir = std::env::var_os("GEOSPARQL_BENCHMARK_DIR");
    let root = override_dir.clone().map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/geosparql-benchmark")
    });
    if !root.exists() && override_dir.is_none() {
        assert!(
            std::env::var_os("SPARQ_EARL_OUT").is_none(),
            "cannot report an absent benchmark"
        );
        eprintln!(
            "SKIP: GeoSPARQL Benchmark absent; run crates/sparq-geo/fetch-geosparql-benchmark.sh"
        );
        return None;
    }
    Some(root.join("src/main/resources"))
}

#[test]
fn geosparql_benchmark() {
    let mut raw =
        std::env::var_os("SPARQ_EARL_OUT").map(|p| File::create(p).expect("create outcomes"));

    let Some(resources) = resources() else {
        return;
    };
    let queries = resources.join("gsb_queries");
    let mut tasks = Vec::new();
    for entry in fs::read_dir(&queries).expect("read benchmark query directory") {
        let path = entry.unwrap().path();
        let id = path.file_stem().unwrap().to_str().unwrap();
        // query01..query05_detail are system/illustration queries, not scored
        // tasks (GSBConstants.GSB_QUERIES enumerates only query-r*).
        if path.extension().is_some_and(|e| e == "rq") && id.starts_with("query-r") {
            let requirement: usize = id[7..].split('-').next().unwrap().parse().unwrap();
            assert!((1..=30).contains(&requirement) && requirement != 17);
            tasks.push((id.to_string(), requirement, path));
        }
    }
    tasks.sort();
    assert_eq!(
        tasks.len(),
        206,
        "incomplete or changed benchmark query inventory"
    );
    // Parse every fixture before executing: a broken answer is a harness error,
    // never an apparent engine failure that a still-green floor could hide.
    let expected: Vec<_> = tasks
        .iter()
        .map(|(id, _, _)| {
            support::gsb::expected_answers(&resources, id).unwrap_or_else(|e| panic!("{}", e))
        })
        .collect();
    let graph = support::gsb::load_dataset(&resources, true);
    let mut requirements: BTreeMap<usize, (usize, usize)> = (1..=30).map(|n| (n, (0, 0))).collect();
    for ((id, requirement, path), expected) in tasks.iter().zip(&expected) {
        let query = fs::read_to_string(path).expect("read benchmark query");
        let passed = match support::gsb::run_query(&graph, &query, true) {
            Ok(actual) => {
                let passed = expected.contains(&actual);
                if !passed {
                    eprintln!("{}: answer mismatch", id);
                    if std::env::var("GSB_DEBUG")
                        .ok()
                        .is_some_and(|d| id.starts_with(&d))
                    {
                        eprintln!("actual: {:?}\nexpected: {:?}", actual, expected);
                    }
                }
                passed
            }
            Err(e) => {
                eprintln!("{}: {}", id, e);
                false
            }
        };
        let status = if passed { "passed" } else { "failed" };
        println!("{}\t{}", id, status);
        if let Some(raw) = &mut raw {
            writeln!(raw, "{}\t{}", id, status).unwrap();
        }
        let counts = requirements.get_mut(requirement).unwrap();
        if passed {
            counts.0 += 1;
        } else {
            counts.1 += 1;
        }
    }
    let (mut passed, mut failed) = (0, 0);
    println!("requirement\tpassed\tfailed\ttotal");
    for (r, (p, f)) in requirements {
        println!("R{:02}\t{}\t{}\t{}", r, p, f, p + f);
        passed += p;
        failed += f;
    }
    println!("TOTAL\t{}\t{}\t{}", passed, failed, passed + failed);
    println!("EARL complete geosparql-benchmark");
    assert!(
        passed >= sparq_conformance_floors::geo::GEOSPARQL_BENCHMARK_FLOOR,
        "benchmark pass count regressed: {} < {}",
        passed,
        sparq_conformance_floors::geo::GEOSPARQL_BENCHMARK_FLOOR
    );
}

/// A geometry as its rings, so that neither the ring's first vertex nor its direction nor the
/// order of parts matters. Every vertex does, with its exact coordinates.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Shape {
    Line(Vec<[String; 2]>),
    Area(Vec<[String; 2]>, Vec<Vec<[String; 2]>>),
}

fn ring(line: &LineString) -> Vec<[String; 2]> {
    assert!(line.is_closed() && line.0.len() > 3, "not a ring: {line:?}");
    let open: Vec<_> = line.0[1..]
        .iter()
        .map(|c| [c.x.to_string(), c.y.to_string()])
        .collect();
    let reversed = open.iter().rev().cloned().collect::<Vec<_>>();
    [open, reversed]
        .iter()
        .flat_map(|r| (0..r.len()).map(move |i| [&r[i..], &r[..i]].concat()))
        .min()
        .unwrap()
}

fn shapes(geometry: &Geometry) -> Vec<Shape> {
    let area = |p: &Polygon| {
        let mut holes: Vec<_> = p.interiors().iter().map(ring).collect();
        holes.sort();
        Shape::Area(ring(p.exterior()), holes)
    };
    let mut shapes = match geometry {
        Geometry::LineString(l) => vec![Shape::Line(ring(l))],
        Geometry::Polygon(p) => vec![area(p)],
        Geometry::MultiPolygon(m) => m.iter().map(area).collect(),
        other => panic!("unexpected geometry: {other:?}"),
    };
    shapes.sort();
    shapes
}

fn answer(resources: &Path, graph: &Graph, id: &str) -> support::gsb::ResultSet {
    let query = fs::read_to_string(resources.join(format!("gsb_queries/{id}.rq"))).unwrap();
    support::gsb::raw_query(graph, &query, true).unwrap_or_else(|e| panic!("{id}: {e}"))
}

fn geometry(value: &str, datatype: &str) -> Result<Geometry, String> {
    let parsed = parse_geometry_literal(value, datatype).map_err(|e| e.to_string())?;
    Ok(parsed.geometry)
}

/// The queries of requirement R19 call the geometry functions. Most of them fail above, because
/// the benchmark compares the text of the answers. This test compares what the text says.
#[test]
fn geometry_functions_give_the_published_shapes() {
    let Some(resources) = resources() else {
        return;
    };
    let graph = support::gsb::load_dataset(&resources, true);

    // convexHull, intersection, union, difference, symDifference, envelope and boundary. The
    // first published answer has to be the same shape. Not any of them: an alternative answer
    // for the intersection of A and B is A. For the envelope (8) it is any of them, because the
    // first ones are a `BOX`, which is not WKT, and a ring that doesn't close.
    for (group, queries) in [(3, 2), (4, 4), (5, 4), (6, 4), (7, 4), (8, 2), (9, 2)] {
        for query in 1..=queries {
            let id = format!("query-r19-{group}-{query}");
            let result = answer(&resources, &graph, &id);
            let [(value, datatype)] = result.literals()[..] else {
                panic!("{id}: expected one geometry: {result:?}");
            };
            let actual = shapes(&geometry(value, datatype).unwrap());
            let published = support::gsb::raw_answers(&resources, &id).unwrap();
            let considered = if group == 8 { published.len() } else { 1 };
            let same = published[..considered]
                .iter()
                .flat_map(|r| r.literals())
                .filter_map(|(value, datatype)| geometry(value, datatype).ok())
                .any(|g| shapes(&g) == actual);
            assert!(same, "{id}: {value} is not the published shape");
        }
    }

    // distance, in metres. C and G share the latitude 34.4, C and E the latitude 34.3, each
    // with 0.1 degrees between them, so these two pairs of points are an upper bound on any
    // earth model. The published distances are larger than that. sparq uses a sphere, which
    // differs from the ellipsoid by less than 0.5 %.
    let apart = |y| Geodesic.distance(Point::new(-83.2, y), Point::new(-83.3, y));
    let bounds = [("0", 0.0), ("G", apart(34.4)), ("E", apart(34.3))];
    for query in 1..=4 {
        let id = format!("query-r19-1-{query}");
        let metres = |r: &support::gsb::ResultSet| -> Vec<f64> {
            r.literals().iter().map(|l| l.0.parse().unwrap()).collect()
        };
        let actual = metres(&answer(&resources, &graph, &id));
        let published = metres(&support::gsb::raw_answers(&resources, &id).unwrap()[0]);
        assert_eq!((actual.len(), published.len()), (3, 3), "{id}");
        for (((to, bound), actual), published) in bounds.iter().zip(actual).zip(published) {
            assert!(
                (0.995 * bound..=*bound).contains(&actual),
                "{id}: {actual} m to {to}, but the points are {bound} m apart"
            );
            assert!(published == 0.0 || published > 1.02 * bound, "{id}: {to}");
        }
    }

    // buffer, by ten metres around A. The published answers extend ten degrees.
    let bounds = |g: &Geometry| g.bounding_rect().unwrap();
    let a = Rect::new((-83.6, 34.1), (-83.2, 34.5));
    for query in 1..=2 {
        let id = format!("query-r19-2-{query}");
        let result = answer(&resources, &graph, &id);
        let (value, datatype) = result.literals()[0];
        let actual = bounds(&geometry(value, datatype).unwrap());
        for (inner, outer) in [
            ((-83.6, 34.3), (actual.min().x, 34.3)),
            ((-83.2, 34.3), (actual.max().x, 34.3)),
            ((-83.4, 34.1), (-83.4, actual.min().y)),
            ((-83.4, 34.5), (-83.4, actual.max().y)),
        ] {
            let metres = Geodesic.distance(Point::from(inner), Point::from(outer));
            assert!((metres - 10.0).abs() < 0.1, "{id}: {metres} m, not 10 m");
        }
        assert!(actual.min().x < a.min().x && actual.min().y < a.min().y, "{id}");
        assert!(actual.max().x > a.max().x && actual.max().y > a.max().y, "{id}");
        let published = support::gsb::raw_answers(&resources, &id).unwrap();
        let (value, datatype) = published[0].literals()[0];
        let published = bounds(&geometry(value, datatype).unwrap());
        assert!((published.max().y - a.max().y - 10.0).abs() < 1e-9, "{id}");
    }
}
