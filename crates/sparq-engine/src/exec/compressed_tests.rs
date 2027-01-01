//! Compressed indexes decode a whole block for every seek. These tests check
//! that speculative plans run on them, and that they give up after few blocks.

use super::*;
use crate::QueryBudget;
use sparq_core::compress::BLOCK;
use std::fmt::Write;

/// Results above this size are left out of the comparisons.
const MOST: usize = 20_000;

#[cfg(all(
    any(feature = "algebra-rewrite", feature = "dp-planner"),
    not(feature = "yannakakis")
))]
fn has_pso() -> bool {
    sparq_core::store::BUILT.contains(&sparq_core::store::Perm::Pso)
}

fn load(ttl: &str) -> Graph {
    Graph::load_str(ttl, "turtle").unwrap()
}

fn bag(result: crate::QueryResult) -> Vec<String> {
    assert!(result.rows.len() <= MOST, "too many rows to compare");
    let mut rows: Vec<_> = result.rows.iter().map(|r| format!("{r:?}")).collect();
    rows.sort_unstable();
    rows
}

#[cfg(feature = "value-join")]
#[test]
fn longer_ranges_allow_more_witness_probes() {
    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in 0..200_000 {
        writeln!(ttl, ":s{i} :long {i} .").unwrap();
        if i < 20_000 {
            writeln!(ttl, ":s{i} :mid {i} .").unwrap();
        }
        if i < 8192 {
            writeln!(ttl, ":s{i} :least {i} .").unwrap();
        }
        if i < 8191 {
            writeln!(ttl, ":s{i} :short {i} .").unwrap();
        }
    }
    let raw = load(&ttl);
    let zipped = raw.fork().into_compressed();
    for (body, [plain, blocks]) in [
        ("?s :long ?o", [128, 128]),
        ("?s :long ?o ; :mid ?p", [128, 19]),
        ("?s :least ?o ; :long ?p", [128, 8]),
        ("?s :long ?o ; :short ?p", [0, 0]),
    ] {
        let patterns = wcoj_tests::bgp(&format!("PREFIX : <urn:> SELECT * WHERE {{ {body} }}"));
        for (g, limit) in [(&raw, plain), (&zipped, blocks)] {
            let prepared = prepare_bgp(g, &patterns).unwrap();
            assert_eq!(eqjoin::probe_limit(g, prepared.iter()), limit, "{body}");
        }
    }
}

#[test]
fn a_bounded_scan_stops_after_the_block_that_exceeds_it() {
    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in 0..10 * BLOCK {
        writeln!(ttl, ":hub :p {i} . :s{i} :p :one .").unwrap();
    }
    let mut zipped = load(&ttl).into_compressed();
    for pending in [false, true] {
        if pending {
            zipped
                .apply_delta_nquads(
                    "<urn:hub> <urn:p> <urn:new> .",
                    "<urn:s7> <urn:p> <urn:one> .",
                )
                .unwrap();
        }
        let id = |iri: &str| zipped.dict().lookup_iri(iri);
        for pattern in [
            [Some(id("urn:hub")), Some(id("urn:p")), None],
            [None, Some(id("urn:p")), Some(id("urn:one"))],
            [Some(id("urn:s3")), Some(id("urn:p")), None],
            [Some(id("urn:one")), Some(id("urn:p")), None],
        ] {
            let all = zipped.store().scan(&pattern);
            for max in [0, 1, BLOCK - 1, BLOCK, 3 * BLOCK, 20 * BLOCK] {
                let some = wcoj::scan_at_most(zipped.store(), &pattern, max);
                assert!(some.rows.len() <= max + BLOCK + 1, "{pattern:?} {max}");
                if all.rows.len() <= max {
                    assert_eq!(some.rows, all.rows);
                } else {
                    assert!(some.rows.len() > max);
                    assert_eq!(some.rows[..], all.rows[..some.rows.len()]);
                }
                let spo = |scan: &sparq_core::store::Scan| -> Vec<_> {
                    scan.rows.iter().map(|r| scan.to_spo(r)).collect()
                };
                let (some, all) = (spo(&some), spo(&all));
                assert!(all.starts_with(&some));
            }
        }
    }
}

#[cfg(all(feature = "algebra-rewrite", not(feature = "yannakakis")))]
#[test]
fn a_filtered_predicate_opens_one_range_instead_of_a_block_for_each_subject() {
    for (n, seeks) in [(BLOCK - 1, false), (BLOCK, true), (3000, true)] {
        let mut ttl = String::from("@prefix : <urn:> . :other :p 1, 2 .\n");
        for i in 0..n {
            writeln!(ttl, ":s{i} a :T ; :q {i}, :x, :y .").unwrap();
            if i % 3 > 0 {
                writeln!(ttl, ":s{i} :p {i}, :z .").unwrap();
            }
        }
        // Too long to be cheaper than the probes.
        for i in 0..8 * n + 1 {
            writeln!(ttl, ":u{} :wide {i} .", i / 2).unwrap();
        }
        writeln!(ttl, ":s1 :wide :hit .").unwrap();
        let g = load(&ttl).into_compressed();
        for (p, rows, ranged) in [("p", (n - n.div_ceil(3)) * 2, seeks), ("wide", 1, false)] {
            let q = format!(
                "PREFIX : <urn:> SELECT ?s ?p ?o WHERE {{ ?s a :T . ?s ?p ?o FILTER(?p = :{p}) }}"
            );
            let query = entry::prepare_without_rewrite(&q);
            let run = || crate::query_prepared(&g, &query).unwrap();
            let ordinary = crate::with_ordinary_plans(run);
            bind_join_run_grouping::take_observed();
            let got = run();
            let scans = bind_join_run_grouping::take_observed().1;
            let one = ranged && has_pso();
            assert_eq!(scans, if one { 1 } else { n }, "{q} {n}");
            assert_eq!(got.rows.len(), rows, "{q} {n}");
            assert_eq!(bag(got), bag(ordinary));
        }
    }
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

/// Large, middle-sized and small predicates over the same nodes. Low node
/// numbers have many edges, so that some trials start well and then fail.
fn skewed(rng: &mut Rng) -> String {
    let mut ttl = String::from("@prefix : <urn:> .\n");
    for (p, edges) in [
        ("big", 70_000),
        ("wide", 60_000),
        ("mid", 9_000),
        ("few", 700),
    ] {
        for i in 0..edges {
            let hot = i % 8 == 0;
            let s = if hot {
                rng.below(40)
            } else {
                rng.below(30_000)
            };
            let o = if i % 5 == 0 {
                rng.below(60)
            } else {
                rng.below(30_000)
            };
            writeln!(ttl, ":n{s} :{p} :n{o} .").unwrap();
        }
    }
    for i in 0..400 {
        let (n, tag) = (rng.below(30_000), rng.below(4));
        writeln!(
            ttl,
            ":n{n} a :T{tag} . :n{} a :T{} .",
            rng.below(200),
            i % 4
        )
        .unwrap();
        writeln!(ttl, ":n{} :pick :n{} .", i % 5, rng.below(500)).unwrap();
    }
    for tag in 0..8 {
        for _ in 0..=tag {
            writeln!(ttl, ":n{} :tag :t{tag} .", rng.below(30_000)).unwrap();
        }
    }
    ttl
}

/// Every pattern after the first shares a variable with an earlier one.
fn random_query(rng: &mut Rng) -> String {
    const PREDICATES: &[&str] = &[":big", ":big", ":wide", ":wide", ":mid", ":few"];
    let mut body = match rng.below(8) {
        0 => format!(":n{} :pick ?a . ", rng.below(5)),
        1 => format!("?a :mid :n{} . ", rng.below(60)),
        2 => format!("?a a :T{} . ", rng.below(4)),
        3 => "?a :few ?f . ".to_string(),
        _ => format!("?a :tag :t{} . ", rng.below(8)),
    };
    let names = ["?a", "?b", "?c", "?d", "?e"];
    let star = rng.below(2) == 0;
    let n = 1 + rng.below(4);
    for i in 0..n {
        let old = names[if star { 0 } else { i - rng.below(2).min(i) }];
        let p = rng.pick(PREDICATES);
        if rng.below(3) > 0 {
            write!(body, "{old} {p} {} . ", names[i + 1]).unwrap();
        } else {
            write!(body, "{} {p} {old} . ", names[i + 1]).unwrap();
        }
    }
    if rng.below(4) == 0 {
        write!(body, "{} a :T{} . ", names[n], rng.below(4)).unwrap();
    }
    match rng.below(8) {
        0 => write!(body, "?a ?p ?z FILTER(?p = {})", rng.pick(PREDICATES)).unwrap(),
        1 => write!(body, "FILTER({} != ?a)", names[n]).unwrap(),
        _ => {}
    }
    let vars = match rng.below(3) {
        0 => "*".to_string(),
        1 => format!("{} ?a", names[n]),
        _ => names[..=n].join(" "),
    };
    if rng.below(5) == 0 {
        format!("PREFIX : <urn:> ASK {{ {body} }}")
    } else {
        format!("PREFIX : <urn:> SELECT {vars} WHERE {{ {body} }}")
    }
}

/// Run more queries with COMPRESSED_QUERIES, from another COMPRESSED_SEED.
#[test]
fn random_joins_match_the_ordinary_plan_on_a_raw_store() {
    let env = |k, d| {
        std::env::var(k)
            .ok()
            .map_or(d, |v: String| v.parse().unwrap())
    };
    let queries = env("COMPRESSED_QUERIES", 60);
    let mut rng = Rng(env("COMPRESSED_SEED", 0x5eed_c0de) | 1);
    let raw = load(&skewed(&mut rng));
    let mut changed = raw.fork();
    changed
        .apply_delta_nquads(
            "<urn:n1> <urn:big> <urn:n2> .\n<urn:n3> <urn:few> <urn:new> .\n<urn:new> <urn:wide> <urn:n1> .",
            "<urn:n0> <urn:pick> <urn:n1> .",
        )
        .unwrap();
    let mut fresh = changed.fork();
    fresh.compact().unwrap();
    let mut zipped_change = raw.fork().into_compressed();
    zipped_change
        .apply_delta_nquads(
            "<urn:n1> <urn:big> <urn:n2> .\n<urn:n3> <urn:few> <urn:new> .\n<urn:new> <urn:wide> <urn:n1> .",
            "<urn:n0> <urn:pick> <urn:n1> .",
        )
        .unwrap();
    let zipped = raw.fork().into_compressed();
    let live = QueryBudget::cancelled_by(Default::default());
    let capped = QueryBudget {
        max_rows: Some(150_000),
        ..live.clone()
    };
    let (mut compared, mut nonempty) = (0u64, 0u64);
    #[cfg(all(
        feature = "dp-planner",
        feature = "parallel",
        not(target_arch = "wasm32")
    ))]
    // The unified planner replaces the sparse and sibling plans. Count DP plans,
    // index probes and directly merged scans on compressed stores.
    let mut used = [0; 3];
    for i in 0..queries {
        let q = random_query(&mut rng);
        for (model, zipped) in [(&raw, &zipped), (&fresh, &zipped_change)] {
            // Leave out results that are too large to compare many of.
            let Ok(expected) =
                crate::with_ordinary_plans(|| crate::query_with_budget(model, &q, &capped))
            else {
                continue;
            };
            if expected.rows.len() > MOST {
                continue;
            }
            compared += 1;
            nonempty += u64::from(!expected.rows.is_empty());
            let expected = bag(expected);
            for budget in [&live, &QueryBudget::unlimited()] {
                #[cfg(all(
                    feature = "dp-planner",
                    feature = "parallel",
                    not(target_arch = "wasm32")
                ))]
                {
                    bind_join_run_grouping::DP_PLAN.take();
                    bind_join_run_grouping::take_observed();
                    wcoj_tests::MERGED_SCANS.take();
                }
                let got = crate::query_with_budget(zipped, &q, budget).unwrap();
                #[cfg(all(
                    feature = "dp-planner",
                    feature = "parallel",
                    not(target_arch = "wasm32")
                ))]
                {
                    used[0] += usize::from(bind_join_run_grouping::DP_PLAN.take().is_some());
                    used[1] += usize::from(bind_join_run_grouping::take_observed().1 > 0);
                    used[2] += usize::from(wcoj_tests::MERGED_SCANS.take() > 0);
                }
                assert!(bag(got) == expected, "query {i}: {q}");
            }
            // A row limit may stop the query, but may not change its answer.
            if let Ok(got) = crate::query_with_budget(zipped, &q, &capped) {
                assert!(bag(got) == expected, "query {i}, with a row limit: {q}");
            }
        }
    }
    assert!(
        compared > queries && nonempty > compared / 4,
        "{compared} {nonempty}"
    );
    #[cfg(all(
        feature = "dp-planner",
        feature = "parallel",
        not(feature = "yannakakis"),
        not(target_arch = "wasm32")
    ))]
    {
        println!("{compared} compared, {nonempty} with answers, plans used {used:?}");
        assert!(used[0] > 0 && used[1] > 0, "{used:?}");
        assert!(used[2] > 0 || !has_pso(), "{used:?}");
    }
}
