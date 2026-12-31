//! The parts of an answer, joined in order, are the complete answer.

use sparq_core::Graph;
use sparq_engine::stream_pipeline_testing as streaming;
use sparq_engine::{
    query_json_part_prepared_with_budget, query_json_stream_prepared_with_budget, AnswerPart,
    BudgetExceeded, PartEnd, Position, PreparedQuery, QueryBudget,
};
use std::fmt::Write;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const END: &str = "<end>";

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

/// The blocks and the pool threshold belong to the thread, which the test runner may use again.
struct Blocks((usize, usize, usize), usize);

impl Blocks {
    fn of(first: usize, max: usize, parallel_rows: usize) -> Self {
        Blocks(
            streaming::set_blocks(first, max, 0),
            streaming::set_parallel_rows(parallel_rows),
        )
    }
}

impl Drop for Blocks {
    fn drop(&mut self) {
        streaming::set_blocks(self.0 .0, self.0 .1, self.0 .2);
        streaming::set_parallel_rows(self.1);
    }
}

/// Runs `test` with one and with several threads.
fn on_pools(test: impl Fn(usize) + Sync) {
    #[cfg(not(feature = "parallel"))]
    test(usize::MAX);
    #[cfg(feature = "parallel")]
    for (threads, parallel_rows) in [(1, usize::MAX), (3, 1)] {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| test(parallel_rows));
    }
}

fn prepared(q: &str) -> PreparedQuery {
    PreparedQuery::parse(&format!("PREFIX : <http://e/> {q}"))
        .unwrap_or_else(|e| panic!("{e}: {q}"))
}

fn whole(g: &Graph, q: &PreparedQuery) -> String {
    let mut out = String::new();
    query_json_stream_prepared_with_budget(g, q, &QueryBudget::unlimited(), |c| {
        out.push_str(&c);
        ControlFlow::Continue(())
    })
    .expect("complete answer");
    out
}

/// One part and the text of its rows.
fn part(
    g: &Graph,
    q: &PreparedQuery,
    budget: &QueryBudget,
    after: Position,
    max_rows: Option<usize>,
) -> Result<(AnswerPart, String), String> {
    let mut doc = String::new();
    let mut closed = None;
    let got = query_json_part_prepared_with_budget(
        g,
        q,
        budget,
        after,
        max_rows,
        |p| {
            assert_eq!(closed.replace(*p), None, "closed twice");
            END.into()
        },
        |c| {
            doc.push_str(&c);
            ControlFlow::Continue(())
        },
    )
    .inspect_err(|_| assert_eq!(doc, "", "an error may not follow output"))?;
    if got.end == PartEnd::Moved {
        assert_eq!((doc.as_str(), got.rows), ("", 0));
        return Ok((got, doc));
    }
    assert_eq!(closed, Some(got));
    let rows = doc.strip_suffix(END).expect("closed after the last row");
    let rows = &rows[rows.find("\"bindings\":[").expect("head") + 12..];
    assert_eq!(count(rows), got.rows);
    Ok((got, rows.to_string()))
}

fn rows(text: &str) -> Vec<String> {
    let rows: Vec<serde_json::Value> = serde_json::from_str(&format!("[{text}]")).expect("rows");
    rows.iter().map(|r| r.to_string()).collect()
}

fn count(text: &str) -> usize {
    rows(text).len()
}

struct Joined {
    text: String,
    parts: usize,
    /// Why the parts could not go on to the end.
    stuck: Option<String>,
}

fn assert_row_cap_before_output(got: &Joined) {
    assert_eq!(
        got.stuck.as_deref(),
        Some("query budget exceeded (max-rows)")
    );
    assert_eq!((got.parts, got.text.len()), (0, 0));
}

fn joined(
    g: &Graph,
    q: &PreparedQuery,
    budget: &QueryBudget,
    mut max_rows: impl FnMut() -> Option<usize>,
) -> Joined {
    let (mut out, mut after) = (
        Joined {
            text: String::new(),
            parts: 0,
            stuck: None,
        },
        Position::default(),
    );
    loop {
        let limit = max_rows();
        let (p, text) = match part(g, q, budget, after, limit) {
            Ok(part) => part,
            Err(e) => {
                out.stuck = Some(e);
                return out;
            }
        };
        if !out.text.is_empty() && !text.is_empty() {
            out.text.push(',');
        }
        out.text.push_str(&text);
        out.parts += 1;
        assert!(limit.is_none_or(|n| p.rows <= n));
        match p.end {
            PartEnd::Complete => return out,
            PartEnd::Stopped {
                next: Some(next), ..
            } => {
                assert!(p.rows > 0, "a part without rows makes no progress");
                assert_eq!(next.rows, after.rows + p.rows);
                after = next;
            }
            PartEnd::Stopped { next: None, reason } => {
                out.stuck = Some(format!("no next part after {reason}"));
                return out;
            }
            end => panic!("{end:?} after {} rows", after.rows),
        }
    }
}

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

fn random_graph(rng: &mut Rng, triples: usize) -> Graph {
    let mut nt = String::new();
    for _ in 0..triples {
        let (s, p) = (rng.below(triples / 5 + 1), rng.below(4));
        let _ = match rng.below(4) {
            0 => writeln!(
                nt,
                "<http://e/n{s}> <http://e/p{p}> \"{}\"^^<{XSD}integer> .",
                rng.below(30)
            ),
            1 => writeln!(
                nt,
                "<http://e/n{s}> <http://e/p{p}> \"t \\\"{}\\\"\"@en .",
                rng.below(9)
            ),
            _ => writeln!(
                nt,
                "<http://e/n{s}> <http://e/p{p}> <http://e/n{}> .",
                rng.below(triples / 5 + 1)
            ),
        };
    }
    let mut g = Graph::load_str(&nt, "ntriples").unwrap();
    if rng.below(2) == 0 {
        g = g.into_compressed();
    }
    if rng.below(2) == 0 {
        let node =
            |i: usize| oxrdf::Term::from(oxrdf::NamedNode::new_unchecked(format!("http://e/n{i}")));
        let p =
            |i: usize| oxrdf::Term::from(oxrdf::NamedNode::new_unchecked(format!("http://e/p{i}")));
        let mut some = |n| {
            (0..n)
                .map(|_| [node(rng.below(50)), p(rng.below(4)), node(rng.below(50))])
                .collect::<Vec<_>>()
        };
        let (add, del) = (some(20), some(20));
        g.apply_delta(&add, &del).unwrap();
    }
    g
}

fn triple(rng: &mut Rng, s: &str, o: &str) -> String {
    match rng.below(8) {
        0 => format!("{s} ?q {o} . "),
        1 => format!(
            "{s} :p{} :n{} . {s} :p{} {o} . ",
            rng.below(4),
            rng.below(20),
            rng.below(4)
        ),
        _ => format!("{s} :p{} {o} . ", rng.below(4)),
    }
}

fn join(rng: &mut Rng) -> String {
    let mut p = triple(rng, "?a", "?b");
    if rng.below(4) > 0 {
        p += &match rng.below(3) {
            0 => triple(rng, "?a", "?c"),
            1 => triple(rng, "?b", "?c"),
            _ => triple(rng, "?c", "?b"),
        };
        if rng.below(3) == 0 {
            p += &triple(rng, "?c", "?d");
        }
    }
    p
}

fn random_query(rng: &mut Rng) -> String {
    let mut body = join(rng);
    match rng.below(12) {
        0 | 1 => body = format!("{{ {body} }} UNION {{ {} }}", join(rng)),
        2 => {
            body = format!(
                "{{ {body} }} UNION {{ {} }} UNION {{ {} }}",
                join(rng),
                join(rng)
            )
        }
        3 => body += &format!("OPTIONAL {{ {} }}", triple(rng, "?b", "?d")),
        4 => body += &format!("MINUS {{ {} }}", triple(rng, "?a", "?x")),
        5 => body += "BIND(CONCAT(STR(?b), \"+\", STR(?a)) AS ?e)",
        6 => body += "FILTER(?b > 7)",
        7 => body += "FILTER(ISLITERAL(?b) || STR(?a) < STR(?b))",
        8 => body = format!("VALUES ?a {{ :n1 :n2 :n3 :n1 }} {body}"),
        9 => body += "FILTER NOT EXISTS { ?b :p1 ?x }",
        10 => body += ":n1 :p0+ ?d",
        _ => {}
    }
    let vars = rng.pick(&["*", "?a ?b", "?b", "?c ?a", "?a ?e ?d ?b ?nowhere"]);
    let mut q = match rng.below(10) {
        0 => format!("SELECT ?b (COUNT(*) AS ?n) (MIN(?a) AS ?m) WHERE {{ {body} }} GROUP BY ?b"),
        1..=3 => format!("SELECT DISTINCT {vars} WHERE {{ {body} }}"),
        4 => format!("SELECT REDUCED {vars} WHERE {{ {body} }}"),
        _ => format!("SELECT {vars} WHERE {{ {body} }}"),
    };
    if rng.below(5) == 0 {
        q += rng.pick(&[" ORDER BY ?b ?a", " ORDER BY DESC(?a)"]);
    }
    if rng.below(4) == 0 {
        let _ = write!(q, " LIMIT {}", rng.below(300));
    }
    if rng.below(4) == 0 {
        let _ = write!(q, " OFFSET {}", rng.below(40));
    }
    q
}

#[test]
fn random_answers_in_parts() {
    on_pools(|parallel_rows| {
        let mut rng = Rng(0x5eed_2709);
        // Answers that were split: scans, streamed joins, others.
        let mut split = [0; 3];
        // At each row and byte limit count resumptions with streaming, and
        // refusals before output when joins must fit in memory.
        let mut capped = [0; 2];
        for round in 0..1500 {
            let size = [40, 150, 400][rng.below(3)];
            let g = random_graph(&mut rng, size);
            let text = random_query(&mut rng);
            let q = prepared(&text);
            let first = rng.below(4) + 1;
            let _blocks = Blocks::of(first, first + rng.below(60), parallel_rows);
            let full = whole(&g, &q);
            let head = &full[..full.find("\"bindings\":[").unwrap() + 12];
            let full = full[head.len()..].strip_suffix("]}}").unwrap();
            let all = rows(full);
            if all.len() > 20_000 {
                continue;
            }
            let label = format!("round {round}: {text}");

            streaming::reset_stats();
            let one = joined(&g, &q, &QueryBudget::unlimited(), || None);
            assert_eq!((one.text.as_str(), one.parts), (full, 1), "{label}");
            let streamed = streaming::stats().0 > 0;
            let step = all.len() / (rng.below(6) + 1) + 1;
            let got = joined(&g, &q, &QueryBudget::unlimited(), || {
                Some(rng.below(step) + 1)
            });
            assert_eq!(got.stuck, None, "{label}");
            assert_eq!(got.text, full, "{label}");
            if got.parts > 1 {
                let scan = !text.contains(['{', '}'].as_slice())
                    || (text.matches(" . ").count() == 1 && !streamed);
                split[if streamed {
                    1
                } else if scan {
                    0
                } else {
                    2
                }] += 1;
            }

            // Another plan may give another order under these limits, but the same rows.
            for bytes in [false, true] {
                let cap = all.len() / 4 + rng.below(all.len() + 20);
                let mut budget = QueryBudget::unlimited();
                if bytes {
                    budget.max_bytes = Some(cap * 16);
                } else {
                    budget.max_rows = Some(cap);
                }
                let got = joined(&g, &q, &budget, || None);
                let hit_limit = if cfg!(feature = "stream-joins") {
                    got.parts > 1
                } else {
                    got.parts == 0 && got.stuck.is_some()
                };
                capped[usize::from(bytes)] += usize::from(hit_limit);
                let mut have = rows(&got.text);
                if let Some(e) = &got.stuck {
                    assert!(
                        e.contains(if bytes { "max-bytes" } else { "max-rows" }),
                        "{e}: {label}"
                    );
                } else {
                    assert_eq!(have.len(), all.len(), "{label}");
                }
                if !text.contains("LIMIT") && !text.contains("OFFSET") {
                    let mut all = all.clone();
                    all.sort_unstable();
                    have.sort_unstable();
                    let mut rest = all.iter();
                    assert!(have.iter().all(|r| rest.any(|x| x == r)), "{label}");
                }
            }
        }
        if cfg!(feature = "stream-joins") {
            assert!(split.iter().all(|&n| n > 10), "{split:?}");
        } else {
            assert_eq!(split[1], 0, "{split:?}");
            assert!(split[0] > 10 && split[2] > 10, "{split:?}");
        }
        assert!(capped.iter().all(|&n| n > 10), "{capped:?}");
    });
}

/// Large enough for several chunks. `:p0` and `:p1` join.
fn chain(rows: usize) -> Graph {
    chain_by(rows, 7)
}

fn chain_by(rows: usize, step: usize) -> Graph {
    let mut nt = String::new();
    for i in 0..rows {
        let _ = writeln!(
            nt,
            "<http://e/n{i}> <http://e/p0> <http://e/m{}> .",
            i * step % 1000
        );
    }
    for m in 0..1000 {
        let _ = writeln!(nt, "<http://e/m{m}> <http://e/p1> \"{m}\" .");
    }
    Graph::load_str(&nt, "ntriples").unwrap()
}

/// A scan, a streamed join, an answer that is complete before its first byte, and DISTINCT.
const SHAPES: [&str; 4] = [
    "SELECT ?a ?b WHERE { ?a :p0 ?b }",
    "SELECT ?a ?c WHERE { ?a :p0 ?b . ?b :p1 ?c }",
    "SELECT ?a ?c WHERE { ?a :p0 ?b . ?b :p1 ?c } ORDER BY ?c",
    "SELECT DISTINCT ?a ?c WHERE { ?a :p0 ?b . ?b :p1 ?c }",
];

#[test]
fn a_deadline_ends_the_part() {
    let g = chain(20_000);
    on_pools(|_| {
        for text in SHAPES {
            let q = prepared(text);
            let full = whole(&g, &q);
            let (mut rows, mut after, mut parts) = (String::new(), Position::default(), 0);
            let mut time = Duration::from_millis(50);
            loop {
                let deadline = Instant::now() + time;
                let budget = QueryBudget {
                    deadline: Some(deadline),
                    ..QueryBudget::unlimited()
                };
                let mut doc = String::new();
                let sink = |c: String| {
                    doc.push_str(&c);
                    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                    ControlFlow::Continue(())
                };
                let part = query_json_part_prepared_with_budget(
                    &g,
                    &q,
                    &budget,
                    after,
                    None,
                    |_| END.into(),
                    sink,
                );
                let Ok(part) = part else {
                    assert_eq!(
                        (part, doc.as_str()),
                        (Err("query budget exceeded (timeout)".into()), "")
                    );
                    time *= 2;
                    continue;
                };
                let text = doc.strip_suffix(END).unwrap();
                let text = &text[text.find("\"bindings\":[").unwrap() + 12..];
                assert_eq!(count(text), part.rows);
                rows += if rows.is_empty() || text.is_empty() {
                    ""
                } else {
                    ","
                };
                rows += text;
                parts += 1;
                match part.end {
                    PartEnd::Complete => break,
                    PartEnd::Stopped {
                        reason: BudgetExceeded::Deadline,
                        next: Some(next),
                    } => after = next,
                    end => panic!("{end:?}"),
                }
            }
            assert!(parts > 2, "{parts}: {text}");
            assert!(full.ends_with(&format!("[{rows}]}}}}")), "{text}");
        }
    });
}

#[test]
fn cancelling_or_leaving_is_not_a_part() {
    let g = chain(5_000);
    for text in SHAPES {
        let q = prepared(text);
        let flag = Arc::new(AtomicBool::new(false));
        let budget = QueryBudget {
            cancel: Some(flag.clone()),
            ..QueryBudget::unlimited()
        };
        let mut chunks = 0;
        let got = query_json_part_prepared_with_budget(
            &g,
            &q,
            &budget,
            Position::default(),
            None,
            |_| panic!("closed a cancelled answer"),
            |_| {
                chunks += 1;
                flag.store(true, Ordering::Relaxed);
                ControlFlow::Continue(())
            },
        );
        assert_eq!(
            (got, chunks),
            (Err("query budget exceeded (cancelled)".into()), 1),
            "{text}"
        );

        let got = query_json_part_prepared_with_budget(
            &g,
            &q,
            &QueryBudget::unlimited(),
            Position::default(),
            None,
            |_| panic!("closed an abandoned answer"),
            |_| ControlFlow::Break(()),
        );
        assert_eq!(got.map(|p| p.end), Ok(PartEnd::Abandoned), "{text}");
    }
}

#[test]
fn a_cancelled_scan_reads_no_more() {
    let g = chain(5_000);
    let _blocks = Blocks::of(16, 64, usize::MAX);
    let flag = Arc::new(AtomicBool::new(false));
    let budget = QueryBudget {
        cancel: Some(flag.clone()),
        ..QueryBudget::unlimited()
    };
    streaming::reset_stats();
    let mut read = 0;
    let sink = |_| {
        flag.store(true, Ordering::Relaxed);
        read = streaming::stats().1;
        ControlFlow::Continue(())
    };
    let got = query_json_part_prepared_with_budget(
        &g,
        &prepared(SHAPES[0]),
        &budget,
        Position::default(),
        None,
        |_| END.into(),
        sink,
    );
    assert!(got.is_err());
    assert!(read > 1);
    assert_eq!(streaming::stats().1, read);
}

#[test]
fn a_position_that_does_not_fit_writes_nothing() {
    // The large join is streamed, the small one is not.
    for rows in [3_000, 20_000] {
        positions_that_do_not_fit(rows);
    }
}

fn positions_that_do_not_fit(size: usize) {
    let g = chain(size);
    let unlimited = QueryBudget::unlimited();
    for text in SHAPES {
        let q = prepared(text);
        let PartEnd::Stopped {
            next: Some(next),
            reason: BudgetExceeded::Rows,
        } = part(&g, &q, &unlimited, Position::default(), Some(100))
            .unwrap()
            .0
            .end
        else {
            panic!("{text}")
        };
        let moved = |g: &Graph, q: &str, at| {
            part(g, &prepared(q), &unlimited, at, None).unwrap().0.end == PartEnd::Moved
        };
        assert!(!moved(&g, text, next));
        assert!(moved(
            &g,
            text,
            Position {
                digest: next.digest ^ 1,
                ..next
            }
        ));
        assert!(moved(&g, text, Position { rows: 99, ..next }));
        assert!(moved(
            &g,
            text,
            Position {
                rows: 1_000_000,
                ..next
            }
        ));
        // Other rows, and none.
        assert!(moved(&chain_by(size, 11), text, next), "{text}");
        assert!(moved(&chain(0), text, next));
        // The position after the last row.
        let all = Position {
            rows: usize::MAX,
            digest: 0,
        };
        assert!(moved(&g, text, all));
    }
    // Computed terms count by value.
    let q = "SELECT ?a (CONCAT(\"x\", ?c) AS ?d) WHERE { ?b :p1 ?c . ?a :p0 ?b }";
    let PartEnd::Stopped {
        next: Some(next), ..
    } = part(&g, &prepared(q), &unlimited, Position::default(), Some(100))
        .unwrap()
        .0
        .end
    else {
        panic!()
    };
    let same = part(&g, &prepared(q), &unlimited, next, None).unwrap().0;
    assert_eq!((same.end, same.rows), (PartEnd::Complete, size - 100));
    let other = part(
        &g,
        &prepared(&q.replace("\"x\"", "\"y\"")),
        &unlimited,
        next,
        None,
    )
    .unwrap()
    .0;
    assert_eq!(other.end, PartEnd::Moved);
}

#[test]
fn no_next_part_where_it_could_differ_or_stop_again() {
    let g = chain(3_000);
    let end = |text: &str, budget: &QueryBudget, max_rows| {
        part(&g, &prepared(text), budget, Position::default(), max_rows)
            .unwrap()
            .0
            .end
    };
    let stopped = |next| PartEnd::Stopped {
        reason: BudgetExceeded::Rows,
        next,
    };
    for text in [
        "SELECT ?a (RAND() AS ?r) WHERE { ?a :p0 ?b }",
        "SELECT ?a WHERE { ?a :p0 ?b FILTER(RAND() < 0.9) }",
        "SELECT ?a (UUID() AS ?r) WHERE { ?a :p0 ?b }",
        "SELECT ?a (BNODE() AS ?r) WHERE { ?a :p0 ?b }",
        "SELECT ?a (NOW() AS ?r) WHERE { ?a :p0 ?b }",
        "SELECT ?a WHERE { ?a :p0 ?b FILTER EXISTS { ?b :p1 ?c FILTER(RAND() < 2) } }",
    ] {
        assert_eq!(
            end(text, &QueryBudget::unlimited(), Some(10)),
            stopped(None),
            "{text}"
        );
    }
    let casts = "SELECT ?a (<http://www.w3.org/2001/XMLSchema#string>(STRLEN(STR(?b))) AS ?r) WHERE { ?a :p0 ?b }";
    assert!(matches!(
        end(casts, &QueryBudget::unlimited(), Some(10)),
        PartEnd::Stopped { next: Some(_), .. }
    ));

    // DISTINCT keeps the rows it has seen, so it stops at the same place again.
    let _blocks = Blocks::of(16, 64, usize::MAX);
    let budget = QueryBudget {
        max_rows: Some(1_000),
        ..QueryBudget::unlimited()
    };
    let mut nt = String::new();
    for i in 0..600 {
        let _ = writeln!(nt, "<http://e/n{i}> <http://e/p0> <http://e/m{}> .", i % 10);
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let end = |text: &str, budget: &QueryBudget, max_rows| {
        part(&g, &prepared(text), budget, Position::default(), max_rows)
            .unwrap()
            .0
            .end
    };
    let distinct = "SELECT DISTINCT ?a ?b WHERE { ?a :p0 ?m . ?b :p0 ?m }";
    if !cfg!(feature = "stream-joins") {
        // A buffered join must fit before it can deliver even a small part.
        for limit in [None, Some(10), Some(300)] {
            let got = joined(&g, &prepared(distinct), &budget, || limit);
            assert_row_cap_before_output(&got);
        }
        let got = joined(&g, &prepared(distinct), &QueryBudget::unlimited(), || {
            Some(5000)
        });
        assert_eq!(got.stuck, None);
        assert_eq!((got.parts, count(&got.text)), (8, 36_000));
    } else {
        assert_eq!(end(distinct, &budget, None), stopped(None));
        assert!(matches!(
            end(distinct, &budget, Some(10)),
            PartEnd::Stopped { next: Some(_), .. }
        ));
        let some = joined(&g, &prepared(distinct), &budget, || Some(300));
        assert!(some.stuck.is_some() && some.parts > 1);
        assert!(
            (500..=1_000).contains(&count(&some.text)),
            "{}",
            count(&some.text)
        );
        // The join goes on after a LIMIT below the cap, but the answer is complete.
        assert_eq!(
            end(&format!("{distinct} LIMIT 500"), &budget, None),
            PartEnd::Complete
        );
    }
    let all = distinct.replace("DISTINCT", "");
    // A LIMIT above the cap.
    let few = QueryBudget {
        max_rows: Some(100),
        ..QueryBudget::unlimited()
    };
    for (text, limit, budget) in [
        (all.as_str(), 5_000, &budget),
        ("SELECT ?a ?b WHERE { ?a :p0 ?b }", 560, &few),
    ] {
        let q = prepared(&format!("{text} LIMIT {limit} OFFSET 20"));
        let some = joined(&g, &q, budget, || None);
        if !cfg!(feature = "stream-joins") && text == all {
            assert_row_cap_before_output(&some);
            continue;
        }
        assert_eq!((count(&some.text), some.stuck), (limit, None), "{text}");
        assert!(some.parts > 4 && whole(&g, &q).ends_with(&format!("[{}]}}}}", some.text)));
    }
    let all = prepared(&all);
    let all = joined(&g, &all, &budget, || None);
    if cfg!(feature = "stream-joins") {
        assert_eq!((count(&all.text), all.stuck), (36_000, None));
        assert!(all.parts > 30);
    } else {
        assert_row_cap_before_output(&all);
    }
}

#[test]
fn a_part_needs_rows_and_a_select() {
    let g = chain(3_000);
    let run = |text: &str, budget: &QueryBudget, max_rows| {
        part(&g, &prepared(text), budget, Position::default(), max_rows).map(|p| p.0)
    };
    let unlimited = QueryBudget::unlimited();
    let few = QueryBudget {
        max_rows: Some(10),
        ..QueryBudget::unlimited()
    };
    let (first, rows) = part(&g, &prepared(SHAPES[0]), &few, Position::default(), None).unwrap();
    assert_eq!(
        (first.rows, count(&rows)),
        (10, 10),
        "the budget limits a part of a scan"
    );
    let scan = joined(&g, &prepared(SHAPES[0]), &few, || None);
    assert_eq!(
        (count(&scan.text), scan.parts, scan.stuck),
        (3_000, 300, None)
    );
    let past = QueryBudget {
        deadline: Some(Instant::now()),
        ..QueryBudget::unlimited()
    };
    for text in SHAPES {
        assert_eq!(
            run(text, &unlimited, Some(0)),
            Err("query budget exceeded (max-rows)".into())
        );
        assert_eq!(
            run(text, &past, None),
            Err("query budget exceeded (timeout)".into())
        );
    }
    assert_eq!(
        run(SHAPES[2], &few, None),
        Err("query budget exceeded (max-rows)".into())
    );
    assert_eq!(
        run(SHAPES[0], &unlimited, Some(3_000)),
        Ok(AnswerPart {
            rows: 3_000,
            end: PartEnd::Complete
        })
    );
    assert_eq!(
        run("SELECT ?a WHERE { ?a :p9 ?b }", &few, Some(0)),
        Ok(AnswerPart {
            rows: 0,
            end: PartEnd::Complete
        })
    );
    for text in ["ASK { ?a :p0 ?b }", "CONSTRUCT WHERE { ?a :p0 ?b }"] {
        assert_eq!(
            run(text, &unlimited, None),
            Err("only SELECT queries can be answered in parts".into())
        );
    }
}

/// A part is refused like the complete answer if it would copy too many long strings.
#[test]
fn long_computed_strings_are_refused() {
    let g = Graph::load_str("<urn:s> <urn:p> 1 .", "turtle").unwrap();
    let long = "x".repeat(20 << 20);
    let rows = "0 ".repeat(60);
    let q = prepared(&format!(
        "SELECT ?x ?i {{ BIND('{long}' AS ?x) VALUES ?i {{ {rows} }} }}"
    ));
    let budget = QueryBudget::unlimited();
    let sink = |_| ControlFlow::Continue(());
    let refused = "query budget exceeded (max-bytes)";
    let whole = query_json_stream_prepared_with_budget(&g, &q, &budget, sink);
    assert_eq!(whole.unwrap_err(), refused);
    let close = |_: &AnswerPart| END.into();
    let part = query_json_part_prepared_with_budget(
        &g,
        &q,
        &budget,
        Position::default(),
        None,
        close,
        sink,
    );
    assert_eq!(part.unwrap_err(), refused);
}

/// The matches of one key pass the row cap, but a part never holds them together.
#[test]
fn an_index_join_reads_a_large_key_in_parts() {
    let mut nt = String::new();
    for i in 0..40 {
        let _ = writeln!(nt, "<http://e/n{i}> <http://e/p0> <http://e/hub> .");
    }
    for i in 0..30_000 {
        let from = if i < 300 {
            "hub".into()
        } else {
            format!("m{i}")
        };
        let _ = writeln!(nt, "<http://e/{from}> <http://e/p1> <http://e/o{i}> .");
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let q = prepared("SELECT ?a ?c WHERE { ?a :p0 ?b . ?b :p1 ?c }");
    let _blocks = Blocks::of(16, 64, usize::MAX);
    let budget = QueryBudget {
        max_rows: Some(1_000),
        ..QueryBudget::unlimited()
    };
    streaming::reset_stats();
    let all = joined(&g, &q, &budget, || Some(5_000));
    let all = if cfg!(feature = "stream-joins") {
        assert!(streaming::stats().0 > 0);
        all
    } else {
        assert_eq!(streaming::stats().0, 0);
        assert_row_cap_before_output(&all);
        joined(&g, &q, &QueryBudget::unlimited(), || Some(5_000))
    };
    assert!(all.stuck.is_none());
    assert_eq!(count(&all.text), 12_000);
}
