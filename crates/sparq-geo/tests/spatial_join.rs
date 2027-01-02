//! Compare complete bags against the ordinary plan and observe actual provider calls.
#![cfg(feature = "engine")]

use std::collections::HashMap;
use std::fmt::Write;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oxrdf::{Literal, NamedNode, Term};
use rand::{rngs::StdRng, RngExt, SeedableRng};
use rustc_hash::FxHashSet;
use sparq_core::{dict::Id, Graph};
use sparq_engine::{
    query, query_prepared, query_with_budget, with_functions, with_spatial_index, FunctionRegistry,
    PreparedQuery, QueryBudget, QueryResult, SpatialJoinQuery, SpatialProvider, SpatialQuery,
};
use sparq_geo::{geof, geof_registry, parse_wkt_literal, vocab, GeoIndex, GeoIndexProvider};

const PREFIX: &str = "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
    PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
    PREFIX uom: <http://www.opengis.net/def/uom/OGC/1.0/>
    PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
const PATTERNS: &str = "?l <urn:left> ?a . ?r <urn:right> ?b .";
const INTERSECTS: &str = "geof:sfIntersects(?a, ?b)";
const SHARING: &[&str] = &[
    "sfEquals",
    "sfIntersects",
    "sfTouches",
    "sfCrosses",
    "sfWithin",
    "sfContains",
    "sfOverlaps",
    "ehEquals",
    "ehMeet",
    "ehOverlap",
    "ehCovers",
    "ehCoveredBy",
    "ehInside",
    "ehContains",
    "rcc8eq",
    "rcc8ec",
    "rcc8po",
    "rcc8tppi",
    "rcc8tpp",
    "rcc8ntpp",
    "rcc8ntppi",
];

fn select(filter: &str) -> String {
    format!("{PREFIX} SELECT ?l ?r WHERE {{ {PATTERNS} FILTER({filter}) }}")
}

type Bag = HashMap<Vec<Option<Term>>, usize>;

fn bag(result: Result<QueryResult, String>) -> Result<Bag, String> {
    let mut rows = Bag::new();
    for row in result?.rows {
        *rows.entry(row).or_default() += 1;
    }
    Ok(rows)
}

fn iri(s: &str) -> Term {
    NamedNode::new_unchecked(s).into()
}

fn wkt(s: &str) -> Term {
    Literal::new_typed_literal(s, NamedNode::new_unchecked(vocab::WKT_LITERAL)).into()
}

// Every row belongs to a layer. Only some rows have an indexed serialization.
fn layers(left: &[(&str, bool)], right: &[(&str, bool)]) -> Graph {
    let mut ttl = String::from("@prefix geo: <http://www.opengis.net/ont/geosparql#> .\n");
    for (side, rows) in [("left", left), ("right", right)] {
        for (i, &(text, indexed)) in rows.iter().enumerate() {
            let term = match text {
                "iri" => iri("urn:elsewhere"),
                "integer" => Literal::from(17).into(),
                "plain" => Literal::new_simple_literal("POINT(0 0)").into(),
                _ => wkt(text),
            };
            writeln!(ttl, "<urn:{side}{i}> <urn:{side}> {term} .").unwrap();
            if indexed {
                writeln!(ttl, "<urn:{side}{i}> geo:asWKT {term} .").unwrap();
            }
        }
    }
    ttl.push_str("<urn:c> <urn:third> 1, 2, 3 .");
    Graph::load_str(&ttl, "turtle").unwrap()
}

#[derive(Debug, PartialEq)]
struct Batch {
    probes: usize,
    targets: usize,
    range: Range<usize>,
}

#[derive(Default)]
enum Action {
    #[default]
    Normal,
    CompareTargets,
    Repeat,
    Decline,
    BadLength,
    DeclineAfterFirst,
    /// Report every target as a hit for the first probes.
    Dense(usize),
    Cancel(Arc<AtomicBool>),
    Expire(Instant),
}

struct Observed {
    inner: GeoIndexProvider,
    calls: Mutex<Vec<Batch>>,
    action: Action,
}

impl Observed {
    fn new(index: GeoIndex, action: Action) -> Arc<Self> {
        Arc::new(Self {
            inner: GeoIndexProvider::new(index),
            calls: Mutex::default(),
            action,
        })
    }

    fn on(g: &Graph) -> Arc<Self> {
        Self::new(GeoIndex::build(g), Action::Normal)
    }

    fn batches(&self) -> Vec<Batch> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

impl SpatialProvider for Observed {
    fn candidates(&self, query: &SpatialQuery) -> Option<Vec<Term>> {
        self.inner.candidates(query)
    }

    fn is_indexed(&self, term: &Term) -> bool {
        self.inner.is_indexed(term)
    }

    fn indexed_ids(&self, ptr: usize) -> Option<Arc<FxHashSet<Id>>> {
        self.inner.indexed_ids(ptr)
    }

    fn can_skip_geof(&self, iri: &str, function: &sparq_engine::ExtFn) -> bool {
        self.inner.can_skip_geof(iri, function)
    }

    fn join_candidates(
        &self,
        q: &SpatialJoinQuery<'_>,
        batch: Range<usize>,
    ) -> Option<Vec<Vec<Id>>> {
        let mut hits = self.inner.join_candidates(q, batch.clone())?;
        if batch.is_empty() {
            return Some(hits);
        }
        for row in &hits {
            assert!(row.iter().all(|id| q.targets.binary_search(id).is_ok()));
            assert_eq!(row.iter().collect::<FxHashSet<_>>().len(), row.len());
        }
        self.calls.lock().unwrap().push(Batch {
            probes: q.probes.len(),
            targets: q.targets.len(),
            range: batch.clone(),
        });
        match &self.action {
            Action::CompareTargets if q.targets.len() > 1 => {
                // An unsorted single batch takes the direct path. Compare
                // candidates before the exact predicate can hide discrepancies.
                let targets: Vec<_> = q.targets.iter().rev().copied().collect();
                assert!(!targets.is_sorted());
                let direct = SpatialJoinQuery {
                    targets: &targets,
                    ..*q
                };
                let mut expected = self
                    .inner
                    .join_candidates(&direct, 0..q.probes.len())
                    .unwrap();
                for row in hits.iter_mut().chain(expected.iter_mut()) {
                    row.sort_unstable();
                }
                assert_eq!(hits, expected[batch]);
            }
            Action::Decline => return None,
            Action::BadLength => return Some(vec![]),
            Action::Repeat => {
                for row in &mut hits {
                    row.extend_from_within(..);
                }
            }
            Action::Dense(probes) => {
                for row in hits.iter_mut().take(probes.saturating_sub(batch.start)) {
                    *row = q.targets.to_vec();
                }
            }
            Action::DeclineAfterFirst if batch.start > 0 => return None,
            Action::Cancel(flag) if batch.start > 0 => flag.store(true, Ordering::Relaxed),
            Action::Expire(deadline) if batch.start > 0 => {
                std::thread::sleep(
                    deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(1),
                );
            }
            _ => {}
        }
        Some(hits)
    }
}

fn compare(g: &Graph, index: &Arc<Observed>, q: &str, fires: bool) -> Bag {
    let rows = with_functions(&geof_registry(), || {
        let expected = bag(query(g, q)).unwrap();
        let actual = with_spatial_index(index.clone(), || bag(query(g, q))).unwrap();
        assert_eq!(actual, expected, "{q}");
        actual
    });
    let calls = index.batches();
    assert_eq!(!calls.is_empty(), fires, "{q} {calls:?}");
    rows
}

fn distance_filters(a: &str, b: &str, unit: &str, radius: &str) -> [String; 4] {
    let d = format!("geof:distance({a}, {b}, {unit})");
    [
        format!("{d} < {radius}"),
        format!("{d} <= {radius}"),
        format!("{radius} > {d}"),
        format!("{radius} >= {d}"),
    ]
}

#[test]
fn registered_mandatory_edges_only() {
    let g = layers(
        &[("POINT(0 0)", true), ("POINT(8 8)", true)],
        &[("LINESTRING(0 0,1 1)", true), ("POINT(8 8)", true)],
    );
    let index = Observed::on(&g);
    for name in SHARING {
        for args in ["?a, ?b", "?b, ?a"] {
            compare(&g, &index, &select(&format!("geof:{name}({args})")), true);
        }
    }
    for args in [("?a", "?b"), ("?b", "?a")] {
        for unit in [
            "uom:metre",
            "uom:kilometre",
            "<http://qudt.org/vocab/unit/M>",
            "<http://qudt.org/vocab/unit/KiloM>",
            "<http://qudt.org/vocab/unit/MI>",
        ] {
            for expr in distance_filters(args.0, args.1, unit, "0") {
                compare(&g, &index, &select(&expr), true);
            }
        }
    }
    for expr in [
        "geof:sfDisjoint(?a,?b)",
        "geof:ehDisjoint(?b,?a)",
        "geof:rcc8dc(?a,?b)",
        "geof:sfWithin(?a, ?a)",
        "!geof:sfIntersects(?a,?b)",
        "geof:sfIntersects(?a,?b) || true",
        "IF(geof:sfIntersects(?a,?b), false, true)",
        "COALESCE(geof:sfIntersects(?a,?b),true)",
        "geof:sfIntersects(?a,?b) = true",
        "geof:distance(?a,?b,uom:degree) < 1",
        "geof:distance(?a,?b,uom:radian) <= 1",
        "geof:distance(?a,?b,uom:metre) < -1",
        "geof:distance(?a,?b,uom:metre) > 0",
        "geof:distance(?a,?b,uom:metre) >= 0",
        "geof:distance(?a,?b,uom:metre) < ?l",
        "geof:distance(?a,?b,uom:metre) < \"INF\"^^xsd:double",
        "geof:distance(?a,?b,uom:metre) < '10'",
        "geof:distance(?a,?b,?r) < 1",
        "geof:distance(?a,?b) < 1",
        "geof:sfIntersects(?a,?b) && RAND() >= 0",
        "geof:sfIntersects(?a,?b) && EXISTS { ?c <urn:third> 1 }",
    ] {
        compare(&g, &index, &select(expr), false);
    }
    compare(
        &g,
        &index,
        &format!(
            "{PREFIX} SELECT * WHERE {{ ?l <urn:left> ?a ; geo:asWKT ?b . FILTER({INTERSECTS}) }}"
        ),
        false,
    );
    let lines = layers(
        &[("LINESTRING(0 0,1 1)", true)],
        &[("LINESTRING(0 1,1 0)", true)],
    );
    compare(
        &lines,
        &Observed::on(&lines),
        &select("geof:distance(?a,?b,uom:metre) <= 1"),
        false,
    );
}

#[test]
fn repeats_unknowns_and_box_false_positives() {
    let g = layers(
        &[
            ("POINT(0 0)", true),
            ("POINT(0 0)", true),
            ("POINT(0 1)", true),
            ("POINT(0 2)", true),
            ("POINT(1 1)", false),
            ("POINT EMPTY", true),
            ("<urn:other> POINT(9 9)", true),
            ("integer", true),
        ],
        &[
            ("LINESTRING(0 0,1 1)", true),
            ("LINESTRING(0 0,1 1)", true),
            ("POINT(0.0 0.0)", false),
            ("POINT EMPTY", true),
            ("<urn:other> POINT(9 9)", true),
            ("not wkt", true),
            ("iri", false),
        ],
    );
    let index = Observed::new(GeoIndex::build(&g), Action::Repeat);
    let mut reg = geof_registry();
    let checks = Arc::new(AtomicUsize::new(0));
    let counter = checks.clone();
    let name = format!("{}sfIntersects", vocab::GEOF_NS);
    let func = reg.get(&name).unwrap().clone();
    reg.register(name, move |args| {
        counter.fetch_add(1, Ordering::Relaxed);
        func(args)
    });
    let q = select(INTERSECTS);
    let expected = with_functions(&geof_registry(), || bag(query(&g, &q))).unwrap();
    let actual = with_spatial_index(index.clone(), || {
        with_functions(&reg, || bag(query(&g, &q)))
    })
    .unwrap();
    assert_eq!(actual, expected);
    assert_eq!(
        index.batches(),
        [Batch {
            probes: 1,
            targets: 3,
            range: 0..1
        }]
    );
    // All but the two copies of the diagonal paired with POINT(0 2).
    assert_eq!(checks.load(Ordering::Relaxed), 8 * 7 - 2);
    for (l, r) in [
        (0, 0),
        (0, 1),
        (1, 0),
        (1, 1),
        (4, 0),
        (4, 1),
        (0, 2),
        (1, 2),
        (6, 4),
    ] {
        assert_eq!(
            actual.get(&vec![
                Some(iri(&format!("urn:left{l}"))),
                Some(iri(&format!("urn:right{r}")))
            ]),
            Some(&1)
        );
    }
    assert!(!actual.contains_key(&vec![Some(iri("urn:left2")), Some(iri("urn:right0"))]));
    let equals = compare(&g, &index, &select("geof:sfEquals(?b,?a)"), true);
    assert_eq!(
        equals.get(&vec![Some(iri("urn:left5")), Some(iri("urn:right3"))]),
        Some(&1)
    );
    let projected = compare(&g, &index, &q.replace("SELECT ?l ?r", "SELECT ?a ?b"), true);
    assert_eq!(
        projected.get(&vec![
            Some(wkt("POINT(0 0)")),
            Some(wkt("LINESTRING(0 0,1 1)"))
        ]),
        Some(&4)
    );
}

#[test]
fn registration_and_filter_errors_are_observable() {
    let g = layers(&[("POINT(1 1)", true)], &[("POINT(2 2)", true)]);
    let index = Observed::on(&g);
    for expr in [
        INTERSECTS,
        "geof:distance(?a,?b,uom:metre) <= 10",
        "false && geof:sfIntersects(?a,?b)",
    ] {
        let q = select(expr);
        let expected = bag(query(&g, &q));
        assert_eq!(
            expected.is_err(),
            !expr.starts_with("false"),
            "{expected:?}"
        );
        assert_eq!(
            with_spatial_index(index.clone(), || bag(query(&g, &q))),
            expected
        );
        assert!(index.batches().is_empty());
    }
    with_functions(&geof_registry(), || {
        for expr in [
            "<urn:missing>(?a) && geof:sfIntersects(?a,?b)",
            "geof:sfIntersects(?a,?b) && <urn:missing>(?b)",
        ] {
            let q = select(expr);
            let expected = bag(query(&g, &q));
            assert_eq!(expected.is_err(), expr.starts_with('<'), "{expected:?}");
            assert_eq!(
                with_spatial_index(index.clone(), || bag(query(&g, &q))),
                expected
            );
            assert!(index.batches().is_empty());
        }
    });
    let called = Arc::new(AtomicUsize::new(0));
    let mut reg = geof_registry();
    let calls = called.clone();
    reg.register("urn:counter", move |_| {
        calls.fetch_add(1, Ordering::Relaxed);
        Err("row error".to_owned())
    });
    let q = select("<urn:counter>(?a) && geof:sfIntersects(?a,?b)");
    let actual =
        with_functions(&reg, || with_spatial_index(index.clone(), || query(&g, &q))).unwrap();
    assert!(actual.is_empty());
    assert_eq!(called.load(Ordering::Relaxed), 1);
    assert!(index.batches().is_empty());
    let q = select("geof:sfIntersects(?a,?b) && (1 / 0 > 2)");
    compare(&g, &index, &q, true);
    let budget = QueryBudget {
        strict_numeric_capacity: true,
        ..QueryBudget::unlimited()
    };
    with_functions(&geof_registry(), || {
        let run = || bag(query_with_budget(&g, &q, &budget));
        assert_eq!(run(), with_spatial_index(index.clone(), run));
        assert!(index.batches().is_empty());
    });
}

#[test]
fn stale_and_foreign_ids_never_exclude_a_pair() {
    for indexed in [false, true] {
        let g = layers(&[("POINT(1 1)", indexed)], &[("POINT(1.0 1.0)", false)]);
        assert_eq!(
            compare(&g, &Observed::on(&g), &select(INTERSECTS), false).len(),
            1
        );
    }
    let left = [("POINT(0 0)", true)];
    let right = [("POINT(1 1)", true)];
    let mut g = layers(&left, &right);
    let other = layers(&left, &right);
    let index = Observed::on(&other);
    let q = select(INTERSECTS);
    compare(&g, &index, &q, false);
    assert!(index
        .inner
        .indexed_ids(std::ptr::from_ref(g.dict()) as usize)
        .is_none());

    let old = Observed::on(&g);
    let before = g.dict().len();
    let delta = [[iri("urn:extra"), iri("urn:left"), wkt("POINT(1 1)")]];
    g.apply_delta(&delta, &[]).unwrap();
    assert!(g.dict().len() > before);
    assert!(old
        .inner
        .join_candidates(
            &SpatialJoinQuery {
                dict: g.dict(),
                relation: sparq_engine::SpatialJoinRelation::CommonPoint,
                probes: &[],
                targets: &[],
            },
            0..0
        )
        .is_none());
    assert_eq!(compare(&g, &old, &q, false).len(), 1);
    assert_eq!(compare(&g, &Observed::on(&g), &q, true).len(), 1);

    // Replacing a graph can preserve both the dictionary address and length.
    g = layers(&left, &right);
    let ptr = std::ptr::from_ref(g.dict()) as usize;
    let stale = Observed::on(&g);
    g = layers(&left, &[("POINT(0.0 0.0)", true)]);
    assert_eq!(ptr, std::ptr::from_ref(g.dict()) as usize);
    assert_eq!(g.dict().len(), before);
    assert_eq!(compare(&g, &stale, &q, false).len(), 1);
    assert_eq!(compare(&g, &Observed::on(&g), &q, true).len(), 1);

    let mut g = layers(&left, &right);
    g.add_named(iri("urn:g"), layers(&left, &[("POINT(0 0)", true)]))
        .unwrap();
    let index = Observed::on(&g);
    let named = format!(
        "{PREFIX} SELECT ?l ?r WHERE {{ GRAPH <urn:g> {{ {PATTERNS} FILTER({INTERSECTS}) }} }}"
    );
    assert_eq!(compare(&g, &index, &named, false).len(), 1);
    assert!(compare(&g, &index, &q, true).is_empty());
}

#[test]
fn explicit_layer_predicates_follow_deltas() {
    let mut g = layers(&[("POINT(0 0)", false)], &[("POINT(1 1)", false)]);
    let q = select(INTERSECTS);
    compare(&g, &Observed::on(&g), &q, false);
    let left = NamedNode::new_unchecked("urn:left");
    let right = NamedNode::new_unchecked("urn:right");
    let mut index = GeoIndex::build_with_predicates(&g, &[left.clone(), right.clone(), left]);
    assert_eq!(index.len(), 2);
    let ins = [[
        iri("urn:right1"),
        Term::from(right.clone()),
        wkt("POINT(0 0)"),
    ]];
    let del = [[iri("urn:right0"), Term::from(right), wkt("POINT(1 1)")]];
    g.apply_delta(&ins, &del).unwrap();
    index.apply_delta(&g, &ins, &del);
    assert_eq!(index.len(), 2);
    let index = Observed::new(index, Action::Normal);
    assert_eq!(compare(&g, &index, &q, true).len(), 1);
}

#[test]
fn more_components_filters_and_limits() {
    let g = layers(
        &[("POINT(0 0)", true), ("POINT(1 1)", true)],
        &[("POINT(0 0)", true), ("LINESTRING(0 0,1 1)", true)],
    );
    let index = Observed::on(&g);
    for filters in [
        "FILTER(?l != <urn:left1>) FILTER(geof:sfIntersects(?a,?b)) FILTER(?n != 2)",
        "FILTER((?n != 2 && geof:sfIntersects(?a,?b)) && (?l != <urn:left1> || ?r = <urn:right0>))",
        "FILTER(geof:sfIntersects(?a,?b)) FILTER(geof:sfWithin(?a,?b))",
        "FILTER(geof:sfIntersects(?b,?a) && (BOUND(?r) || (1/0)))",
    ] {
        let q = format!(
            "{PREFIX} SELECT ?l ?r ?n WHERE {{ ?s <urn:third> ?n . {PATTERNS} {filters} }}"
        );
        assert!(!compare(&g, &index, &q, true).is_empty());
    }
    let q = format!("{PREFIX} SELECT ?l ?r WHERE {{ ?l <urn:left> ?a ; geo:asWKT ?a . ?r <urn:right> ?b ; geo:asWKT ?b . FILTER({INTERSECTS}) }}");
    assert_eq!(compare(&g, &index, &q, true).len(), 3);
    with_functions(&geof_registry(), || {
        let q = select(INTERSECTS);
        let all = bag(query(&g, &q)).unwrap();
        for (tail, size) in [("LIMIT 1", 1), ("OFFSET 1 LIMIT 1", 1), ("LIMIT 5", 3)] {
            let limited =
                with_spatial_index(index.clone(), || query(&g, &format!("{q} {tail}"))).unwrap();
            assert_eq!(limited.len(), size);
            assert!(limited.rows.iter().all(|row| all.contains_key(row)));
            assert!(!index.batches().is_empty());
        }
        let plan =
            with_spatial_index(index.clone(), || sparq_engine::explain_analyze(&g, &q)).unwrap();
        let (dry, actual) = plan.split_once("Execution trace").unwrap();
        assert!(dry.contains("component spatial join"), "{plan}");
        assert!(actual.contains("component spatial join"), "{plan}");
        assert!(!index.batches().is_empty());
        let value_enabled = sparq_engine::explain(&g, &select("?a = ?b"))
            .unwrap()
            .contains("component value join");
        let mixed = select("?a = ?b && geof:sfIntersects(?a, ?b)");
        let expected = bag(query(&g, &mixed)).unwrap();
        assert_eq!(expected.len(), 1);
        let plan = with_spatial_index(index.clone(), || {
            assert_eq!(bag(query(&g, &mixed)).unwrap(), expected);
            sparq_engine::explain_analyze(&g, &mixed)
        })
        .unwrap();
        let (_, actual) = plan.split_once("Execution trace").unwrap();
        assert_eq!(
            actual.contains("component value join"),
            value_enabled,
            "{plan}"
        );
        if value_enabled {
            assert!(index.batches().is_empty());
        } else {
            assert!(actual.contains("component spatial join"), "{plan}");
            assert!(!index.batches().is_empty());
        }
    });
}

#[path = "spatial_join/patterns.rs"]
mod patterns;

#[test]
fn other_geof_calls_keep_the_join() {
    let g = layers(
        &[
            ("POINT(0 0)", true),
            ("POINT(1 1)", true),
            ("POINT(8 8)", true),
        ],
        &[
            ("LINESTRING(0 0,1 1)", true),
            ("POINT(8 8)", true),
            ("POINT(8 8)", false),
        ],
    );
    let index = Observed::on(&g);
    const BOX: &str = "\"POLYGON((-1 -1,2 -1,2 2,-1 2,-1 -1))\"^^geo:wktLiteral";
    for (other, matches) in [
        (format!("geof:sfIntersects(?a, {BOX})"), 2),
        (format!("geof:sfWithin(?b, {BOX})"), 2),
        (format!("geof:sfDisjoint(?a, {BOX})"), 2),
        (format!("geof:distance({BOX}, ?a, uom:metre) < 1"), 2),
        ("!geof:sfEquals(?a, ?b)".to_owned(), 2),
        (
            "geof:maxX(geof:envelope(?a)) < 0.5 || ?l = <urn:left2>".to_owned(),
            3,
        ),
        // A row on which the other call fails is no match, in either order.
        ("geof:sfDisjoint(?l, ?b)".to_owned(), 0),
    ] {
        for filter in [
            format!("{INTERSECTS} && ({other})"),
            format!("({other}) && {INTERSECTS}"),
        ] {
            let rows = compare(&g, &index, &select(&filter), true);
            assert_eq!(rows.values().sum::<usize>(), matches, "{filter}");
        }
    }
    // A call without a registration aborts the query, even if no boxes overlap.
    let apart = layers(&[("POINT(0 0)", true)], &[("POINT(8 8)", true)]);
    let index = Observed::on(&apart);
    let q = select(&format!("geof:missing(?a, ?b) && {INTERSECTS}"));
    with_functions(&geof_registry(), || {
        let expected = bag(query(&apart, &q)).unwrap_err();
        assert_eq!(
            with_spatial_index(index.clone(), || bag(query(&apart, &q))),
            Err(expected)
        );
        assert!(index.batches().is_empty());
    });
}

#[test]
fn a_bind_in_the_group_keeps_the_join() {
    let g = layers(
        &[
            ("POINT(0 0)", true),
            ("POINT(1 1)", true),
            ("POINT(8 8)", true),
        ],
        &[
            ("LINESTRING(0 0,1 1)", true),
            ("POINT(8 8)", true),
            ("POINT(8 8)", false),
        ],
    );
    let index = Observed::on(&g);
    let bind = |body: &str| format!("{PREFIX} SELECT * WHERE {{ {PATTERNS} {body} }}");
    for (body, matches, fires) in [
        (
            format!("FILTER({INTERSECTS}) BIND(geof:envelope(?b) AS ?x)"),
            4,
            true,
        ),
        // A BIND that fails leaves its variable unbound and keeps the row.
        (
            format!("FILTER({INTERSECTS}) BIND(geof:envelope(?l) AS ?x)"),
            4,
            true,
        ),
        (
            format!("BIND(STR(?a) AS ?x) BIND(STRLEN(?x) AS ?y) FILTER({INTERSECTS})"),
            4,
            true,
        ),
        // Filters on the new variable stay above it.
        (
            format!("FILTER({INTERSECTS}) BIND(geof:envelope(?a) AS ?x) FILTER(geof:maxX(?x) < 2)"),
            2,
            true,
        ),
        (
            format!("FILTER({INTERSECTS} && ?y = 10) BIND(STR(?a) AS ?x) BIND(STRLEN(?x) AS ?y)"),
            4,
            true,
        ),
        (
            format!("FILTER({INTERSECTS}) FILTER(!BOUND(?x)) BIND(geof:envelope(?l) AS ?x)"),
            4,
            true,
        ),
        // An edge on the new variable is no edge between the patterns.
        (
            "BIND(?a AS ?x) FILTER(geof:sfIntersects(?x, ?b))".to_owned(),
            4,
            false,
        ),
        // How often these run can be seen, or decides whether the query fails.
        (
            format!("FILTER({INTERSECTS}) BIND(EXISTS {{ ?l <urn:left> ?a }} AS ?x)"),
            4,
            false,
        ),
        (
            format!("FILTER({INTERSECTS}) BIND(1 AS ?x) FILTER(EXISTS {{ ?l <urn:left> ?a }})"),
            4,
            false,
        ),
    ] {
        let rows = compare(&g, &index, &bind(&body), fires);
        assert_eq!(rows.values().sum::<usize>(), matches, "{body}");
        let plan = with_functions(&geof_registry(), || {
            with_spatial_index(index.clone(), || sparq_engine::explain(&g, &bind(&body))).unwrap()
        });
        index.batches();
        assert_eq!(plan.contains("component spatial join"), fires, "{plan}");
        let line = |text: &str| plan.lines().position(|l| l.contains(text));
        assert!(
            !fires || line("BIND") < line("component spatial join"),
            "{plan}"
        );
    }
    // A call without a registration aborts the query, even if no boxes overlap.
    let apart = layers(&[("POINT(0 0)", true)], &[("POINT(8 8)", true)]);
    let index = Observed::on(&apart);
    for body in [
        format!("FILTER({INTERSECTS}) BIND(geof:missing(?a) AS ?x)"),
        format!("BIND(1 AS ?x) FILTER(geof:missing(?x)) FILTER({INTERSECTS})"),
    ] {
        with_functions(&geof_registry(), || {
            let expected = bag(query(&apart, &bind(&body))).unwrap_err();
            let actual = with_spatial_index(index.clone(), || bag(query(&apart, &bind(&body))));
            assert_eq!(actual, Err(expected), "{body}");
            assert!(index.batches().is_empty(), "{body}");
        });
    }
}

#[cfg(feature = "geosparql_rewrite")]
#[test]
fn rewritten_property_probes_the_index() {
    let g = Graph::load_str(r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        <urn:a> geo:hasDefaultGeometry <urn:ga> ; geo:hasGeometry <urn:gc> ; geo:sfIntersects <urn:asserted> .
        <urn:b> geo:hasGeometry <urn:gb> .
        <urn:c> geo:hasGeometry <urn:gc> .
        <urn:ga> geo:asWKT "POINT(0 0)"^^geo:wktLiteral .
        <urn:gb> geo:asWKT "LINESTRING(0 0,1 1)"^^geo:wktLiteral .
        <urn:gc> geo:asWKT "POINT(10 10)"^^geo:wktLiteral .
    "#,"turtle").unwrap();
    let index = Observed::on(&g);
    let q = sparq_geo::geosparql_rewrite(&format!(
        "{PREFIX} SELECT ?f ?g WHERE {{ ?f geo:sfIntersects ?g }}"
    ))
    .unwrap();
    let unregistered = || bag(query_prepared(&g, &q));
    let error = unregistered().unwrap_err();
    assert_eq!(
        with_spatial_index(index.clone(), unregistered).unwrap_err(),
        error
    );
    assert!(index.batches().is_empty());
    with_functions(&geof_registry(), || {
        let run = || bag(query_prepared(&g, &q)).unwrap();
        let expected = run();
        let actual = with_spatial_index(index.clone(), run);
        assert_eq!(actual, expected);
        for (a, b) in [
            ("urn:a", "urn:b"),
            ("urn:b", "urn:a"),
            ("urn:a", "urn:asserted"),
        ] {
            assert_eq!(actual.get(&vec![Some(iri(a)), Some(iri(b))]), Some(&1));
        }
        let decline = Observed::new(GeoIndex::build(&g), Action::Decline);
        assert_eq!(with_spatial_index(decline.clone(), run), expected);
        assert!(!decline.batches().is_empty());
        let other = layers(&[("POINT(1 1)", true)], &[("POINT(7 7)", true)]);
        let foreign = Observed::on(&other);
        assert_eq!(with_spatial_index(foreign.clone(), run), expected);
        assert!(foreign.batches().is_empty());
        assert!(!actual.contains_key(&vec![Some(iri("urn:a")), Some(iri("urn:c"))]));
        assert!(!index.batches().is_empty());
    });
}

fn dense(n: usize) -> Graph {
    // Every pair passes the box test, only a few pass the exact predicate.
    let points: Vec<_> = (0..n).map(|i| format!("POINT({i} 0)")).collect();
    let lines: Vec<_> = (0..n)
        .map(|i| format!("LINESTRING(0 -1,{n} {})", i + 1))
        .collect();
    layers(
        &points
            .iter()
            .map(|s| (s.as_str(), true))
            .collect::<Vec<_>>(),
        &lines.iter().map(|s| (s.as_str(), true)).collect::<Vec<_>>(),
    )
}

fn run_limited(g: &Graph, action: Action, budget: &QueryBudget, reason: &str) -> Vec<Batch> {
    let provider = Observed::new(GeoIndex::build(g), action);
    let result = with_spatial_index(provider.clone(), || {
        with_functions(&geof_registry(), || {
            query_with_budget(g, &select(INTERSECTS), budget)
        })
    });
    assert_eq!(
        result.err(),
        Some(format!("query budget exceeded ({reason})"))
    );
    let batches = provider.batches();
    assert!(!batches.is_empty());
    batches
}

#[test]
fn dense_groups_preserve_each_probe_and_its_own_targets() {
    // Two equal-sized groups have disjoint hits. Within a group the
    // boxes coincide, but the exact matches and row multiplicities differ.
    let lines = [
        ("LINESTRING(0 0,2 2)", true),
        ("LINESTRING(0 0,2 2)", true),
        ("LINESTRING(0 2,2 0)", true),
        ("LINESTRING(4 0,6 2)", true),
        ("LINESTRING(4 2,6 0)", true),
    ];
    let points = [
        ("POINT(0 0)", true),
        ("POINT(0 0)", true),
        ("POINT(0 2)", true),
        ("POINT(4 0)", true),
        ("POINT(4 2)", true),
        ("POINT(1 1)", false),
    ];
    for g in [layers(&lines, &points), layers(&points, &lines)] {
        let index = Observed::new(GeoIndex::build(&g), Action::Repeat);
        let pairs = compare(&g, &index, &select(INTERSECTS), true);
        assert_eq!(pairs.len(), 10);
    }
}

#[test]
fn dense_filters_reach_workers_and_limit_does_not_probe_ahead() {
    // Every point lies on every segment. All IDs in the index share a box
    // with each segment, including IDs outside the target layer.
    let points: Vec<_> = (0..1024).map(|i| format!("POINT({i} 0)")).collect();
    let lines: Vec<_> = (1..=128)
        .map(|i| format!("LINESTRING(-{i} 0,1024 0)"))
        .collect();
    let g = layers(
        &lines.iter().map(|s| (s.as_str(), true)).collect::<Vec<_>>(),
        &points
            .iter()
            .map(|s| (s.as_str(), true))
            .collect::<Vec<_>>(),
    );
    let index = Observed::on(&g);
    let caller = std::thread::current().id();
    let calls = Arc::new(AtomicUsize::new(0));
    let worker = Arc::new(AtomicUsize::new(0));
    let mut reg = geof_registry();
    let name = format!("{}sfIntersects", vocab::GEOF_NS);
    let exact = reg.get(&name).unwrap().clone();
    let count = calls.clone();
    let parallel = worker.clone();
    reg.register(name, move |args| {
        count.fetch_add(1, Ordering::Relaxed);
        if std::thread::current().id() != caller {
            parallel.fetch_add(1, Ordering::Relaxed);
        }
        exact(args)
    });
    let run = |q: &str| {
        with_spatial_index(index.clone(), || with_functions(&reg, || query(&g, q))).unwrap()
    };
    let q = select(INTERSECTS);
    assert_eq!(run(&format!("{q} LIMIT 1")).len(), 1);
    assert_eq!(calls.swap(0, Ordering::Relaxed), 1);
    assert_eq!(worker.load(Ordering::Relaxed), 0);
    let batches = index.batches();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].range, 0..1);

    let result = run(&q.replace("?l ?r", "(COUNT(*) AS ?n)"));
    assert_eq!(result.rows, [vec![Some(Literal::from(131072).into())]]);
    assert_eq!(calls.swap(0, Ordering::Relaxed), 131072);
    assert_eq!(worker.swap(0, Ordering::Relaxed), 131072);
    let batches = index.batches();
    assert_eq!(batches.len(), 2, "only the target layer sets the bound");
    assert_eq!(batches.iter().map(|b| b.range.len()).sum::<usize>(), 128);
    assert!(batches.iter().all(|b| b.range.len() * b.targets <= 65536));

    // The known product splits into two full parallel blocks on refusal.
    let decline = Observed::new(GeoIndex::build(&g), Action::Decline);
    let fallback = with_spatial_index(decline.clone(), || {
        with_functions(&reg, || query(&g, &q.replace("?l ?r", "(COUNT(*) AS ?n)")))
    })
    .unwrap();
    assert_eq!(decline.batches().len(), 1);
    assert_eq!(fallback.rows, result.rows);
    assert_eq!(calls.load(Ordering::Relaxed), 131072);
    assert_eq!(worker.load(Ordering::Relaxed), 131072);
}

#[test]
fn misses_keep_the_filter_on_workers() {
    // The point is inside the box but off the diagonal. The last block
    // has fewer than 50,000 rows even without a cap.
    let g = layers(
        &[("LINESTRING(0 0,2 2)", true); 100],
        &[("POINT(0 1)", true); 1024],
    );
    let pairs = 102400;
    let caller = std::thread::current().id();
    let calls = Arc::new(AtomicUsize::new(0));
    let workers = Arc::new(AtomicUsize::new(0));
    let (all, parallel) = (calls.clone(), workers.clone());
    let mut reg = FunctionRegistry::new();
    reg.register(format!("{}sfIntersects", vocab::GEOF_NS), move |_| {
        all.fetch_add(1, Ordering::Relaxed);
        if std::thread::current().id() != caller {
            parallel.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Literal::from(false).into())
    });
    let q = select(INTERSECTS);
    let ask = format!("{PREFIX} ASK {{ {PATTERNS} FILTER({INTERSECTS}) }}");
    for action in [Action::Normal, Action::Decline] {
        let index = Observed::new(GeoIndex::build(&g), action);
        for (query, rows, bytes, capped) in [
            (q.clone(), None, None, false),
            (q.clone(), Some(pairs), None, false),
            (q.clone(), None, Some(pairs * 4 * size_of::<Id>()), false),
            (ask.clone(), None, None, true),
            (format!("{q} LIMIT 1"), None, None, true),
        ] {
            let budget = QueryBudget {
                max_rows: rows,
                max_bytes: bytes,
                ..QueryBudget::unlimited()
            };
            let result = with_functions(&reg, || {
                with_spatial_index(index.clone(), || query_with_budget(&g, &query, &budget))
            })
            .unwrap();
            assert!(result.rows.is_empty());
            assert_eq!(index.batches().len(), 1);
            assert_eq!(calls.swap(0, Ordering::Relaxed), pairs);
            let on_workers = workers.swap(0, Ordering::Relaxed);
            if capped {
                assert!(on_workers * 100 >= 98 * pairs, "{query}: {on_workers}");
            } else {
                assert_eq!(on_workers, pairs, "{query}");
            }
        }
    }
}

#[test]
fn one_probe_skips_large_postings_and_filters_in_parallel() {
    let g = layers(&[("POINT(0 0)", true)], &[("POINT(0 0)", true); 60000]);
    let index = Observed::on(&g);
    let caller = std::thread::current().id();
    let workers = Arc::new(AtomicUsize::new(0));
    let parallel = workers.clone();
    let mut reg = FunctionRegistry::new();
    reg.register(format!("{}sfIntersects", vocab::GEOF_NS), move |_| {
        if std::thread::current().id() != caller {
            parallel.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Literal::from(true).into())
    });
    let q = select(INTERSECTS).replace("?l ?r", "(COUNT(*) AS ?n)");
    let result =
        with_functions(&reg, || with_spatial_index(index.clone(), || query(&g, &q))).unwrap();
    assert_eq!(result.rows, [vec![Some(Literal::from(60000).into())]]);
    assert_eq!(workers.load(Ordering::Relaxed), 60000);
    assert!(index.batches().is_empty());
}

/// Count the exact checks. Return the rows, the checks and the batches asked for.
fn counted(g: &Graph, q: &str, action: Action) -> (Bag, usize, usize) {
    let index = Observed::new(GeoIndex::build(g), action);
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let mut reg = geof_registry();
    let name = format!("{}sfIntersects", vocab::GEOF_NS);
    let exact = reg.get(&name).unwrap().clone();
    reg.register(name, move |args| {
        count.fetch_add(1, Ordering::Relaxed);
        exact(args)
    });
    let rows = with_functions(&reg, || {
        with_spatial_index(index.clone(), || bag(query(g, q)))
    });
    let calls = calls.load(Ordering::Relaxed);
    (rows.unwrap(), calls, index.batches().len())
}

#[test]
fn few_probes_use_the_index_when_an_exact_check_is_dear() {
    const N: usize = 16384;
    let ring = |x: usize, vertices: usize| {
        let x = x as f64;
        let ring: Vec<_> = (0..=vertices)
            .map(|i| std::f64::consts::TAU * (i % vertices) as f64 / vertices as f64)
            .map(|t| format!("{:.6} {:.6}", x + 0.4 * t.cos(), 0.4 * t.sin()))
            .collect();
        format!("POLYGON(({}))", ring.join(","))
    };
    let points: Vec<_> = (0..N).map(|i| format!("POINT({i} 0)")).collect();
    let plots: Vec<_> = (0..N).map(|i| ring(i, 12)).collect();
    let (detailed, cheap) = (ring(5, 600), "LINESTRING(4.9 0,7.1 0)".to_owned());
    let q = select(INTERSECTS);
    // One point layer and one layer of polygons, with an index on both, on the
    // layer alone, or on the probe alone. Without an index entry for a layer
    // the join can't spare a check.
    for (probe, layer, indexed, matches, by_index) in [
        (&detailed, &points, true, 1, true),
        (&cheap, &plots, true, 3, true),
        (&cheap, &points, true, 3, false),
        (&detailed, &points, false, 1, false),
        (&cheap, &plots, false, 3, false),
    ] {
        let probe = [(probe.as_str(), true)];
        let layer: Vec<_> = layer.iter().map(|s| (s.as_str(), indexed)).collect();
        for g in [layers(&probe, &layer), layers(&layer, &probe)] {
            let (rows, checks, batches) = counted(&g, &q, Action::Normal);
            assert_eq!(rows.len(), matches);
            assert_eq!(batches, usize::from(by_index));
            assert_eq!(checks, if by_index { matches } else { N });
        }
    }
}

#[test]
fn one_dense_probe_does_not_switch_the_plan() {
    // So many targets leave one probe in each batch. Each line meets one point.
    const N: usize = 33000;
    let points: Vec<_> = (0..N).map(|i| format!("POINT({i} 0)")).collect();
    let points: Vec<_> = points.iter().map(|s| (s.as_str(), true)).collect();
    let lines: Vec<_> = (0..5)
        .map(|i| format!("LINESTRING({i} -1,{i} 1)"))
        .collect();
    let lines: Vec<_> = lines.iter().map(|s| (s.as_str(), true)).collect();
    let g = layers(&lines, &points);
    let q = select(INTERSECTS).replace("?l ?r", "(COUNT(*) AS ?n)");
    for (dense, checks, batches) in [(0, 5, 5), (1, N + 4, 5), (2, 5 * N, 2)] {
        let (rows, checked, asked) = counted(&g, &q, Action::Dense(dense));
        assert_eq!(rows, Bag::from([(vec![Some(Literal::from(5).into())], 1)]));
        assert_eq!((checked, asked), (checks, batches), "{dense} dense probes");
    }
}

#[test]
fn a_dense_first_batch_can_only_switch_to_a_product_that_fits() {
    // Four probes fill the first reply. The last one misses every point.
    let lines = [
        ("LINESTRING(-1 0,1 0)", true),
        ("LINESTRING(-2 0,1 0)", true),
        ("LINESTRING(-3 0,1 0)", true),
        ("LINESTRING(-4 0,1 0)", true),
        ("LINESTRING(-5 1,1 1)", true),
    ];
    let points: Vec<_> = (0..16384).map(|i| format!("POINT(0.{i:05} 0)")).collect();
    let g = layers(
        &lines,
        &points
            .iter()
            .map(|s| (s.as_str(), true))
            .collect::<Vec<_>>(),
    );
    let index = Observed::on(&g);
    let q = select(INTERSECTS).replace("?l ?r", "(COUNT(*) AS ?n)");
    for (limit, batches) in [(None, 1), (Some(65536), 2)] {
        let budget = QueryBudget {
            max_rows: limit,
            ..QueryBudget::unlimited()
        };
        let result = with_functions(&geof_registry(), || {
            with_spatial_index(index.clone(), || query_with_budget(&g, &q, &budget))
        })
        .unwrap();
        assert_eq!(result.rows, [vec![Some(Literal::from(65536).into())]]);
        assert_eq!(index.batches().len(), batches);
    }
}

#[test]
fn capped_join_checks_pending_rows_at_the_budget_boundary() {
    let g = layers(
        &[("POINT(0 0)", true); 2],
        &[
            ("POINT(1 1)", true),
            ("POINT(1 1)", true),
            ("POINT(1 1)", true),
            ("POINT(0 0)", true),
        ],
    );
    let q = format!("{} LIMIT 1", select(INTERSECTS));
    let index = Observed::new(GeoIndex::build(&g), Action::Decline);
    // The fourth pair matches, and the fifth is over the budget. Four rows also leave room for
    // the two geometries that the filter holds.
    for limit in [
        QueryBudget {
            max_rows: Some(4),
            ..QueryBudget::unlimited()
        },
        QueryBudget {
            max_bytes: Some(4 * size_of::<[Id; 4]>()),
            ..QueryBudget::unlimited()
        },
    ] {
        let result = with_functions(&geof_registry(), || {
            with_spatial_index(index.clone(), || query_with_budget(&g, &q, &limit))
        })
        .unwrap();
        assert_eq!(
            result.rows,
            [vec![Some(iri("urn:left0")), Some(iri("urn:right3"))]]
        );
        assert_eq!(index.batches().len(), 1);
    }
}

#[test]
fn declined_join_prunes_with_the_third_component_first() {
    let mut g = layers(&[("POINT(0 0)", true); 9], &[("POINT(0 0)", true); 9]);
    let scores: Vec<_> = (0..9)
        .map(|i| {
            [
                iri(&format!("urn:left{i}")),
                iri("urn:score"),
                Literal::from(i).into(),
            ]
        })
        .collect();
    g.apply_delta(&scores, &[]).unwrap();
    let q = format!(
        "{PREFIX} SELECT ?l ?r ?n WHERE {{ {PATTERNS} ?l <urn:score> ?v . ?s <urn:third> ?n .
        FILTER({INTERSECTS}) FILTER(?v < ?n) }}"
    );
    let expected = with_functions(&geof_registry(), || bag(query(&g, &q))).unwrap();
    let index = Observed::new(GeoIndex::build(&g), Action::Decline);
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let mut reg = geof_registry();
    let name = format!("{}sfIntersects", vocab::GEOF_NS);
    let exact = reg.get(&name).unwrap().clone();
    reg.register(name, move |args| {
        count.fetch_add(1, Ordering::Relaxed);
        exact(args)
    });
    let actual = with_functions(&reg, || {
        with_spatial_index(index.clone(), || bag(query(&g, &q)))
    })
    .unwrap();
    assert_eq!(actual, expected);
    assert_eq!(index.batches().len(), 1);
    assert_eq!(calls.load(Ordering::Relaxed), (1 + 2 + 3) * 9);
}

#[test]
fn each_filter_runs_as_soon_as_its_parts_are_joined() {
    // Nine spatial pairs, three values of ?n and five of ?m. The part with ?m
    // comes first, but only the one with ?n can reject rows on its own.
    let mut g = layers(&[("POINT(0 0)", true); 3], &[("POINT(0 0)", true); 3]);
    let fourth: Vec<_> = (0..5)
        .map(|i| [iri("urn:d"), iri("urn:fourth"), Literal::from(i).into()])
        .collect();
    g.apply_delta(&fourth, &[]).unwrap();
    let q = format!(
        "{PREFIX} SELECT ?l ?r ?n ?m WHERE {{ ?t <urn:fourth> ?m . {PATTERNS} ?s <urn:third> ?n .
        FILTER({INTERSECTS} && geof:sfTouches(?n, ?m) && geof:sfWithin(?l, ?n)) }}"
    );
    // The join takes no calls but these relations. Give the last two another
    // meaning, and count the pairs that reach them.
    let calls = [(); 2].map(|_| Arc::new(AtomicUsize::new(0)));
    let mut reg = geof_registry();
    let [late, early] = calls.clone();
    reg.register(format!("{}sfTouches", vocab::GEOF_NS), move |args| {
        late.fetch_add(1, Ordering::Relaxed);
        Ok(Literal::from(args[0] == args[1]).into())
    });
    reg.register(format!("{}sfWithin", vocab::GEOF_NS), move |args| {
        early.fetch_add(1, Ordering::Relaxed);
        let keep = args[0] == iri("urn:left1") && args[1] == Literal::from(2).into();
        Ok(Literal::from(keep).into())
    });
    let run = |action| {
        let index = Observed::new(GeoIndex::build(&g), action);
        let rows = with_functions(&reg, || {
            with_spatial_index(index.clone(), || bag(query(&g, &q)))
        });
        assert_eq!(index.batches().len(), 1);
        (
            rows.unwrap(),
            calls.each_ref().map(|n| n.swap(0, Ordering::Relaxed)),
        )
    };
    let expected = with_functions(&reg, || bag(query(&g, &q))).unwrap();
    assert_eq!(expected.len(), 3);
    calls.iter().for_each(|n| n.store(0, Ordering::Relaxed));
    for action in [Action::Normal, Action::Decline] {
        let (rows, [late, early]) = run(action);
        assert_eq!(rows, expected);
        assert_eq!(early, 9 * 3, "pairs with ?n");
        assert_eq!(late, 3 * 5, "pairs with ?m, for the rows that are left");
    }
}

#[test]
fn rows_and_bytes_count_rejected_pairs_across_batches() {
    let n = 70;
    let g = dense(n);
    let pairs = n * n;
    let width = 4 * std::mem::size_of::<Id>();
    for limit in [
        QueryBudget {
            max_rows: Some(pairs - 1),
            ..QueryBudget::unlimited()
        },
        QueryBudget {
            max_bytes: Some(pairs * width - 1),
            ..QueryBudget::unlimited()
        },
    ] {
        let reason = if limit.max_rows.is_some() {
            "max-rows"
        } else {
            "max-bytes"
        };
        let batches = run_limited(&g, Action::Normal, &limit, reason);
        assert_eq!(batches.len(), 2);
    }
    let exact = QueryBudget {
        max_rows: Some(pairs),
        max_bytes: Some(pairs * width),
        ..QueryBudget::unlimited()
    };
    let q = select(INTERSECTS);
    let index = Observed::on(&g);
    with_functions(&geof_registry(), || {
        let expected = bag(query(&g, &q)).unwrap();
        assert!(!expected.is_empty());
        let actual =
            with_spatial_index(index.clone(), || bag(query_with_budget(&g, &q, &exact))).unwrap();
        assert_eq!(actual, expected);
    });
    assert_eq!(
        index.batches(),
        [
            Batch {
                probes: n,
                targets: n,
                range: 0..64
            },
            Batch {
                probes: n,
                targets: n,
                range: 64..70
            },
        ]
    );
}

#[test]
fn cancellation_and_expiry_discard_earlier_batches() {
    let g = dense(70);
    let flag = Arc::new(AtomicBool::new(false));
    let budget = QueryBudget::cancelled_by(flag.clone());
    assert_eq!(
        run_limited(&g, Action::Cancel(flag), &budget, "cancelled").len(),
        2
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    let budget = QueryBudget {
        deadline: Some(deadline),
        ..QueryBudget::unlimited()
    };
    assert_eq!(
        run_limited(&g, Action::Expire(deadline), &budget, "timeout").len(),
        2
    );
}

#[test]
fn sparse_join_fits_and_late_decline_keeps_the_whole_bag() {
    let points: Vec<_> = (0..140).map(|i| format!("POINT({i} 0)")).collect();
    let rows: Vec<_> = points.iter().map(|s| (s.as_str(), true)).collect();
    let g = layers(&rows, &rows);
    let index = Observed::on(&g);
    let q = select(INTERSECTS);
    let budget = QueryBudget {
        max_rows: Some(140),
        max_bytes: Some(140 * 4 * std::mem::size_of::<Id>()),
        ..QueryBudget::unlimited()
    };
    let actual = with_functions(&geof_registry(), || {
        with_spatial_index(index.clone(), || query_with_budget(&g, &q, &budget))
    })
    .unwrap();
    assert_eq!(actual.len(), 140);
    assert_eq!(index.batches().len(), 3);
    let index = Observed::new(GeoIndex::build(&g), Action::DeclineAfterFirst);
    assert_eq!(compare(&g, &index, &q, true).len(), 140);
}

fn boundary(a: &str, b: &str, unit: geof::Unit) -> String {
    let a = parse_wkt_literal(a).unwrap();
    let b = parse_wkt_literal(b).unwrap();
    format!("{:e}", geof::distance(&a, &b, unit).unwrap())
}

#[test]
fn inclusive_boundaries_and_spherical_windows() {
    for (a, b) in [
        ("POINT(0 0)", "POINT(0 1)"),
        // Converting the distance to miles and back rounds down.
        ("POINT(0 0)", "POINT(0 65)"),
        ("POINT(179.99 5)", "POINT(-179.99 5)"),
        ("POINT(179.999 5)", "LINESTRING(-179.999 5,-179.998 5)"),
        ("POINT(180 0)", "POINT(-180 0)"),
        ("POINT(181 0)", "POINT(-179 0)"),
        ("POINT(-178.999 0)", "LINESTRING(181 0,181.001 0)"),
        ("POINT(-123 90)", "POINT(52 90)"),
        ("POINT(0 -89.999)", "POINT(120 -89.999)"),
        ("POINT(180 0)", "LINESTRING(179 0,-179 0)"),
        ("POINT(0 80)", "LINESTRING(-60 70,60 70)"),
        ("POINT(0 70.001)", "LINESTRING(-0.5 70,0.5 70)"),
        ("POINT(0 0)", "POLYGON((-1 -1,1 -1,1 1,-1 1,-1 -1))"),
        // The parser accepts this misplaced ring and distance reads it.
        (
            "POINT(20 20)",
            "POLYGON((0 0,1 0,1 1,0 1,0 0),(20 20,21 20,21 21,20 21,20 20))",
        ),
        // Near the antipode the haversine can round below the latitude gap.
        ("POINT(0 90)", "POINT(0 -89.999)"),
        ("POINT(0 1)", "MULTIPOINT((0 1),(2 2))"),
    ] {
        for reverse in [true, false] {
            let l = [(a, true), ("POINT(11 47)", true)];
            let r = [(b, true), ("POINT(92 37)", true)];
            // Force each direction of probing for a point vs an extended shape.
            let g = if reverse {
                layers(&l, &r[..1])
            } else {
                layers(&l[..1], &r)
            };
            let index = Observed::on(&g);
            for (unit, name) in [
                (geof::Unit::Metre, "uom:metre"),
                (geof::Unit::Kilometre, "uom:kilometre"),
                (geof::Unit::Mile, "<http://qudt.org/vocab/unit/MI>"),
            ] {
                let radius = boundary(a, b, unit);
                let (x, y) = if reverse { ("?b", "?a") } else { ("?a", "?b") };
                for (i, expr) in distance_filters(x, y, name, &radius).iter().enumerate() {
                    let rows = compare(&g, &index, &select(expr), true);
                    assert_eq!(
                        rows.contains_key(&vec![Some(iri("urn:left0")), Some(iri("urn:right0"))]),
                        i % 2 == 1,
                        "{a} {b} {expr}"
                    );
                }
            }
        }
    }
}

// Include parsed and unparseable terms, identical literals from distinct
// subjects, and indexed and unindexed representations of the same location.
const TERMS: &[&str] = &[
    "POINT(0 0)",
    "POINT(1 0)",
    "POINT(0 1)",
    "POINT(-180 0)",
    "POINT(180 0)",
    "POINT(0 90)",
    "POINT(179.99 -89.9)",
    "POINT(-179.99 -89.9)",
    "<http://www.opengis.net/def/crs/EPSG/0/4326> POINT(0 1)",
    "LINESTRING(-1 0,2 0)",
    "LINESTRING(179 0,-179 0)",
    "POLYGON((0 0,1 0,1 1,0 1,0 0))",
    "MULTIPOINT((0 0),(1 1))",
    "MULTILINESTRING((0 0,1 0),(1 0,1 1))",
    "MULTIPOLYGON(((0 0,2 0,2 2,0 2,0 0)))",
    "GEOMETRYCOLLECTION(POINT(0 0),LINESTRING(0 0,0 1))",
    "POINT EMPTY",
    "POLYGON EMPTY",
    "GEOMETRYCOLLECTION EMPTY",
    "<http://www.opengis.net/def/crs/EPSG/0/3857> POINT(3 4)",
    "POINT(broken)",
    "iri",
    "integer",
    "plain",
];

#[test]
fn randomized_bags_and_errors() {
    let mut rng = StdRng::seed_from_u64(0x2756_2026);
    let other = layers(&[("POINT(0 0)", true)], &[("POINT(9 9)", true)]);
    let foreign = Observed::on(&other);
    let reg = geof_registry();
    for trial in 0..TERMS.len() {
        // A point layer for distance. Topology also sees mixed vs mixed.
        let points = trial % 3 != 2;
        let mut left = vec![(TERMS[trial % 9], true)];
        let mut right = vec![(TERMS[(trial + 1) % 9], true), (TERMS[trial], true)];
        if trial % 2 == 0 {
            right.push(right[0]);
        }
        for (rows, end) in [
            (&mut left, if points { 9 } else { TERMS.len() }),
            (&mut right, TERMS.len()),
        ] {
            for _ in 0..rng.random_range(2..=4) {
                rows.push((TERMS[rng.random_range(0..end)], rng.random_bool(0.7)));
            }
        }
        let mut g = if trial % 2 == 0 {
            layers(&left, &right)
        } else {
            layers(&right, &left)
        };
        let old = Observed::on(&g);
        g.apply_delta(
            &[[iri("urn:later"), iri("urn:right"), wkt(TERMS[trial % 9])]],
            &[],
        )
        .unwrap();
        let fresh = Observed::new(GeoIndex::build(&g), Action::CompareTargets);
        let mut filters = Vec::new();
        for (x, y) in [("?a", "?b"), ("?b", "?a")] {
            for name in SHARING {
                filters.push(format!("geof:{name}({x},{y})"));
            }
            let (unit, name) = if trial % 2 == 0 {
                (geof::Unit::Metre, "uom:metre")
            } else {
                (geof::Unit::Kilometre, "uom:kilometre")
            };
            let radius = boundary(left[0].0, right[0].0, unit);
            filters.extend(distance_filters(x, y, name, &radius));
        }
        for (i, filter) in filters.iter().enumerate() {
            let q = match (i + trial) % 4 {
                0 => select(filter),
                1 => format!("{PREFIX} SELECT ?a ?b WHERE {{ {PATTERNS} FILTER(?l != <urn:left3>) FILTER({filter}) }}"),
                2 => format!("{PREFIX} SELECT ?l ?b ?n WHERE {{ {PATTERNS} ?s <urn:third> ?n . FILTER(({filter}) && ?n < 3) }}"),
                _ => format!("{PREFIX} SELECT ?a ?b WHERE {{ ?s <urn:third> ?n . {PATTERNS} FILTER({filter}) FILTER(?r != <urn:right3> && ?n != 2) }}"),
            };
            let parsed = PreparedQuery::parse(&q).unwrap();
            let compare_all = |registry: &FunctionRegistry| {
                with_functions(registry, || {
                    let run = || bag(query_prepared(&g, &parsed));
                    let expected = run();
                    for index in [&fresh, &foreign, &old] {
                        assert_eq!(
                            with_spatial_index(index.clone(), run),
                            expected,
                            "trial {trial}, {q}\n{left:?}\n{right:?}"
                        );
                    }
                    expected
                })
            };
            let result = compare_all(&reg);
            assert!(result.is_ok(), "{q}: {result:?}");
            assert!(old.batches().is_empty() && foreign.batches().is_empty());
            let served = !fresh.batches().is_empty();
            if points || !filter.contains("distance") {
                assert!(served, "{q}");
            }
            if i % 12 == 0 {
                assert!(compare_all(&FunctionRegistry::new()).is_err());
                assert!(fresh.batches().is_empty());
            }
        }
    }
}

#[test]
fn mandatory_errors_survive_an_empty_window() {
    let g = layers(&[("POINT(1 1)", true)], &[("POINT(2 2)", true)]);
    let index = Observed::on(&g);
    for (expr, budget) in [
        (
            "(9223372036854775807 + 1 > 0)",
            QueryBudget {
                strict_numeric_capacity: true,
                ..QueryBudget::unlimited()
            },
        ),
        (
            "YEAR(\"2200-01-01\"^^xsd:date) > 0",
            QueryBudget {
                temporal_year_range: Some((1900, 2100)),
                ..QueryBudget::unlimited()
            },
        ),
    ] {
        let q = select(&format!("{expr} && {INTERSECTS}"));
        with_functions(&geof_registry(), || {
            let run = || bag(query_with_budget(&g, &q, &budget));
            let expected = run().unwrap_err();
            assert!(expected.contains("capacity"), "{expected}");
            assert_eq!(with_spatial_index(index.clone(), run), Err(expected));
            assert!(index.batches().is_empty());
        });
    }
}

#[test]
fn declines_caps_and_empty_components() {
    let g = layers(&[("POINT(1 1)", true)], &[("POINT(1 1)", true)]);
    let q = select(INTERSECTS);
    for action in [Action::Decline, Action::BadLength] {
        let provider = Observed::new(GeoIndex::build(&g), action);
        let limited = format!("{q} LIMIT 1");
        let result = with_functions(&geof_registry(), || {
            with_spatial_index(provider.clone(), || query(&g, &limited))
        })
        .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(provider.batches().len(), 1);
    }
    let index = Observed::on(&g);
    for extra in ["?s <urn:missing> 1 .", "?s <urn:third> <urn:left0> ."] {
        let empty =
            format!("{PREFIX} SELECT * WHERE {{ {PATTERNS} {extra} FILTER({INTERSECTS}) }}");
        assert!(compare(&g, &index, &empty, false).is_empty());
    }
    // Algebra rewriting can substitute the absent IRI before planning.
    let filtered = select(&format!("?l = <urn:absent> && {INTERSECTS}"));
    with_functions(&geof_registry(), || {
        let run = || bag(query(&g, &filtered)).unwrap();
        let expected = run();
        assert!(expected.is_empty());
        assert_eq!(with_spatial_index(Observed::on(&g), run), expected);
    });
    let four = format!(
        "{PREFIX} SELECT ?l ?r ?m ?n WHERE {{ {PATTERNS}
        ?s <urn:third> ?n . ?t <urn:third> ?m .
        FILTER({INTERSECTS}) FILTER(?m != ?n) }}"
    );
    assert_eq!(compare(&g, &index, &four, true).len(), 6);
    let capped = format!("{four} LIMIT 2");
    let rows = with_functions(&geof_registry(), || {
        with_spatial_index(index.clone(), || query(&g, &capped))
    })
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.rows.iter().all(|r| r[2] != r[3]));
    assert_eq!(index.batches().len(), 1);

    let unindexed = layers(&[("POINT(1.0 1.0)", false)], &[("POINT(1 1)", true)]);
    assert_eq!(
        compare(&unindexed, &Observed::on(&unindexed), &q, false).len(),
        1
    );
}

#[test]
fn provider_declines_bad_ids_units_and_radii() {
    use sparq_engine::SpatialJoinRelation::{CommonPoint, DistanceWithin};
    let g = layers(&[("POINT(0 0)", true)], &[("POINT(1 1)", true)]);
    let foreign = layers(&[("POINT(0 0)", true)], &[("POINT(1 1)", true)]);
    let provider = GeoIndexProvider::new(GeoIndex::build(&g));
    let a = g.dict().lookup(&wkt("POINT(0 0)"));
    let b = g.dict().lookup(&wkt("POINT(1 1)"));
    let request = SpatialJoinQuery {
        dict: g.dict(),
        relation: CommonPoint,
        probes: &[a],
        targets: &[b],
    };
    assert!(provider.join_candidates(&request, 0..1).is_some());
    assert!(provider.join_candidates(&request, 0..2).is_none());
    assert!(provider
        .join_candidates(
            &SpatialJoinQuery {
                dict: foreign.dict(),
                ..request
            },
            0..1
        )
        .is_none());
    let missing = g.dict().lookup(&iri("urn:left0"));
    assert!(provider
        .join_candidates(
            &SpatialJoinQuery {
                targets: &[missing],
                ..request
            },
            0..1
        )
        .is_none());
    let metre = "http://www.opengis.net/def/uom/OGC/1.0/metre";
    for (radius, unit_iri) in [
        (f64::NAN, metre),
        (-1.0, metre),
        (f64::INFINITY, metre),
        (1.0, "urn:unknown"),
    ] {
        let request = SpatialJoinQuery {
            relation: DistanceWithin { radius, unit_iri },
            ..request
        };
        assert!(provider.join_candidates(&request, 0..1).is_none());
        let empty = SpatialJoinQuery {
            probes: &[],
            targets: &[],
            ..request
        };
        assert!(provider.join_candidates(&empty, 0..0).is_none());
    }
}

#[test]
fn named_entries_do_not_supply_default_ids() {
    let mut g = layers(
        &[("POINT(1 1)", true), ("POINT(2 2)", false)],
        &[("POINT(1 1)", true)],
    );
    g.add_named(
        iri("urn:g"),
        layers(
            &[("POINT(3 3)", true), ("POINT(4 4)", true)],
            &[("POINT(5 5)", true)],
        ),
    )
    .unwrap();
    let provider = Observed::on(&g);
    let indexed = provider
        .indexed_ids(std::ptr::from_ref(g.dict()) as usize)
        .unwrap();
    let expected = g.dict().lookup(&wkt("POINT(1 1)"));
    assert_eq!(*indexed, FxHashSet::from_iter([expected]));
    assert_eq!(compare(&g, &provider, &select(INTERSECTS), true).len(), 1);
}

#[test]
fn point_radius_prunes_extended_targets_and_respects_float_rounding() {
    let reg = geof_registry();
    let g = layers(&[("POINT(0 0)", true)], &[("POINT(0 3)", true)]);
    let q = select("geof:distance(?a, ?b, uom:metre) <= \"333585.24\"^^xsd:float");
    assert_eq!(compare(&g, &Observed::on(&g), &q, true).len(), 1);

    // A short arc that bows north of its endpoints and a distant off-axis line.
    let point = "POINT(0 70.001)";
    let line = "LINESTRING(-0.5 70,0.5 70)";
    let radius = boundary(point, line, geof::Unit::Metre);
    for probe_point in [true, false] {
        let points = [(point, true), ("POINT(10 0)", true)];
        let lines = [(line, true), ("LINESTRING(30 40,30 41)", true)];
        let g = if probe_point {
            layers(&points[..1], &lines)
        } else {
            layers(&points, &lines[..1])
        };
        let index = Observed::on(&g);
        let q = select(&format!("geof:distance(?a,?b,uom:metre) <= {radius}"));
        let expected = with_functions(&reg, || bag(query(&g, &q))).unwrap();
        assert_eq!(expected.len(), 1);
        let checks = Arc::new(AtomicUsize::new(0));
        let counter = checks.clone();
        let mut counted = geof_registry();
        let name = format!("{}distance", vocab::GEOF_NS);
        let exact = reg.get(&name).unwrap().clone();
        counted.register(name, move |args| {
            counter.fetch_add(1, Ordering::Relaxed);
            exact(args)
        });
        let actual = with_functions(&counted, || {
            with_spatial_index(index.clone(), || bag(query(&g, &q)))
        })
        .unwrap();
        assert_eq!(actual, expected);
        assert_eq!(checks.load(Ordering::Relaxed), 1);
        assert_eq!(index.batches().len(), 1);
    }
}

#[test]
fn equality_keys_still_need_the_spatial_filter() {
    // One pair passes only equality, another passes only intersection.
    let mut g = layers(
        &[("POINT(0 0)", true), ("POINT(9 8)", true)],
        &[("POINT(0 0)", true), ("POINT(9 8)", true)],
    );
    let keys = [
        ("urn:left0", 1),
        ("urn:left1", 1),
        ("urn:right0", 1),
        ("urn:right1", 2),
    ]
    .map(|(s, key)| [iri(s), iri("urn:key"), Literal::from(key).into()]);
    g.apply_delta(&keys, &[]).unwrap();
    let index = Observed::on(&g);
    let q = format!(
        "{PREFIX} SELECT ?l ?r WHERE {{
        {PATTERNS} ?l <urn:key> ?i . ?r <urn:key> ?j .
        FILTER(?i = ?j && {INTERSECTS}) }}"
    );
    let value = sparq_engine::explain(&g, &select("?a = ?b"))
        .unwrap()
        .contains("component value join");
    let pairs = compare(&g, &index, &q, !value);
    assert_eq!(
        pairs,
        HashMap::from([(vec![Some(iri("urn:left0")), Some(iri("urn:right0"))], 1)])
    );
    // A capped query with a registered function gets one attempt.
    let limit = QueryBudget {
        max_rows: Some(4),
        ..QueryBudget::unlimited()
    };
    let limited = with_functions(&geof_registry(), || {
        with_spatial_index(index.clone(), || bag(query_with_budget(&g, &q, &limit)))
    });
    assert_eq!(limited.unwrap(), pairs);
    assert_eq!(index.batches().len(), 1);
}

#[test]
fn limits_count_matches_in_either_unindexed_bucket() {
    for (left, right) in [
        (
            vec![("POINT(1 1)", true), ("POINT(0.0 0)", false)],
            vec![("POINT(0 0)", true)],
        ),
        (
            vec![("POINT(0 0)", true)],
            vec![("POINT(1 1)", true), ("POINT(0.0 0)", false)],
        ),
    ] {
        let g = layers(&left, &right);
        let index = Observed::on(&g);
        let limited = format!("{} LIMIT 1", select(INTERSECTS));
        assert_eq!(compare(&g, &index, &limited, true).len(), 1);
    }
}

#[test]
fn dense_matching_rows_cannot_return_a_partial_answer() {
    let rows = [("POINT(0 0)", true); 40];
    let g = layers(&rows, &rows);
    for (reason, query_budget) in [
        (
            "max-rows",
            QueryBudget {
                max_rows: Some(1599),
                ..QueryBudget::unlimited()
            },
        ),
        (
            "max-bytes",
            QueryBudget {
                max_bytes: Some(1600 * 4 * std::mem::size_of::<Id>() - 1),
                ..QueryBudget::unlimited()
            },
        ),
    ] {
        assert_eq!(
            run_limited(&g, Action::Normal, &query_budget, reason).len(),
            1
        );
    }
}
