//! Deterministic query differential. Each seed produces one Turtle graph and one query.
//! `oracle` runs the references, `triage` compares each pair via `sparq-difftest`, and
//! `review` independently reconstructs the two readings of a registered divergence.
//! `run` retains the separate sparq JSON and count checks and prints reproducible failures.
//!
//! Usage: `sparq-bench fuzz [seed_start] [count] [category] [--jena]`.
//! `all` samples one category per seed. The nightly workflow exercises each category.

mod functions;
mod jena;
mod oracle;
mod paths;
pub(crate) mod replay;
mod review;
mod run;
mod summary;
mod triage;

use sparq_difftest::answer::{Answer, Table};

use crate::neutral::{neutral_solution, neutral_triple};
pub(crate) use run::run;

/// Deterministic SplitMix64 — no clock/entropy, so every case is reproducible from
/// its seed (`Date::now`/`rand` are unavailable in the wasm sibling crate too).
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1))
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }
}

/// Seeds that `fuzz.yml` runs in `equality` and `filter` because they once found a fault. They
/// keep their first graphs and queries.
const PINNED: std::ops::Range<u64> = 4695..6895;

struct Case {
    data: String,
    query: String,
    oxigraph: Option<String>,
    jena: Option<String>,
    named: Option<&'static str>,
}

impl Case {
    fn jena_query(&self) -> &str {
        self.jena.as_deref().unwrap_or(&self.query)
    }

    fn oxi_query(&self) -> &str {
        self.oxigraph.as_deref().unwrap_or(&self.query)
    }
}

#[cfg(test)]
fn case(seed: u64, category: &str) -> (String, String) {
    let input = generate(seed, category);
    (input.data, input.query)
}

/// The graph and the query of a seed.
///
/// `Rng::new` puts all seeds on one long stream, a step apart, so `seed + 1` reads the numbers
/// of `seed` from the second one on. Graphs of neighbouring seeds then often end at the same
/// place of that stream, and give the same query: a thousand seeds of `strfn` had 95 different
/// ones. So a seed starts at a random place instead (#8086).
fn inputs(seed: u64, category: &str) -> (String, &str, Rng) {
    let mut rng = Rng::new(seed);
    if !(matches!(category, "equality" | "filter") && PINNED.contains(&seed)) {
        rng = Rng(rng.next());
    }
    // Choose the category at the same point in the stream as the original generator.
    let data = gen_graph(&mut rng);
    let cat = if category == "all" {
        CATEGORIES[rng.below(CATEGORIES.len() as u64) as usize]
    } else {
        category
    };
    (data, cat, rng)
}

fn generate(seed: u64, category: &str) -> Case {
    let (data, cat, mut rng) = inputs(seed, category);
    // Keep a fifth of the original path cases, including replay seeds 0 and 4695.
    if cat == "path" && !seed.is_multiple_of(5) {
        return paths::generate(&mut rng);
    }
    Case {
        data,
        query: gen_query(&mut rng, cat),
        oxigraph: None,
        jena: None,
        named: None,
    }
}

/// A random graph. `ex:age` is ALWAYS a canonical non-negative `xsd:integer`
/// (an all-inline column → range-pruning active). `ex:val` is deliberately MIXED
/// (xsd:int / xsd:decimal / negative / non-canonical integer / string) → the
/// range-pruning guard must fall back to a full scan and still be correct.
///
/// sq-qcnn.6 — the TYPED-LITERAL columns (`ex:when` / `ex:day` / `ex:dur` /
/// `ex:flag` / `ex:huge` / `ex:dbl`) extend the data generator past the numeric-and-string
/// space the columns above cover, into the datatype families where the two engines'
/// STORES legitimately disagree about the lexical they hand back. That disagreement is the
/// point: Oxigraph RE-CANONICALISES a literal when it loads a graph — measured on this
/// generator's own output, `"1"^^xsd:boolean` comes back as `"true"` and
/// `"1.5E3"^^xsd:double` as `"1500"` — while sparq stores the term exactly as written, so
/// a projection of one of these columns only compares EQUAL if `sparq-difftest` really is
/// canonicalising by VALUE (`canonical_lexical`: exact numeric expansion, UTC-normalised
/// instant, canonical duration, `true`/`false` — the temporal and duration families go
/// through the same rule even where the two stores happen to agree lexically today).
/// Every family below is therefore an end-to-end check on the
/// engine-independent comparator as much as on the engine, and each is pinned by
/// `typed_literal_columns_cover_every_datatype_family` /
/// `typed_columns_agree_by_value_despite_lexical_recanonicalisation`.
///
/// The families deliberately include the pairs an `f64`- or `i128`-shaped oracle would
/// wrongly equate or drop — two integers BEYOND `i128` differing only in their last digit,
/// `INF` / `-INF` / `NaN`, and (from `ex:val`) 18-significant-digit decimals — and the
/// INCOMPARABLE duration pair (`xsd:yearMonthDuration` vs `xsd:dayTimeDuration`), whose
/// value spaces have no common order. See `gen_query`'s invariants for why the duration
/// column is projected but never ORDERED or compared against a constant.
fn gen_graph(rng: &mut Rng) -> String {
    let n = 3 + rng.below(14) as usize; // 3..=16 subjects
    let mut s = String::from(
        "@prefix ex: <http://ex/> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n",
    );
    // ex:text draws from a generator of its own, so the columns below stay as they were for
    // every seed (#8086).
    let mut texts = Rng(rng.0 ^ 0x8086);
    for i in 0..n {
        let subj = format!("ex:n{i}");
        s.push_str(&functions::text_triples(&mut texts, &subj));
        if rng.chance(3, 4) {
            s.push_str(&format!("{subj} a ex:T .\n"));
        }
        // ex:age — canonical non-negative integer in a small range so FILTER
        // thresholds land on real boundaries. All-inline column.
        if rng.chance(7, 8) {
            let age = rng.below(120);
            s.push_str(&format!("{subj} ex:age {age} .\n"));
        }
        // ex:val — MIXED datatype column.
        if rng.chance(3, 4) {
            // High-precision decimals (>15 sig. digits) where two distinct values can
            // share an f64 — the decimal analogue of the >2^53 integer case.
            let hp_dec = [
                "0.123456789012345678",
                "0.123456789012345679",
                "1.000000000000000001",
                "0.299999999999999999",
            ];
            let v = match rng.below(9) {
                0 => format!("{}", rng.below(120)), // canonical integer (inline)
                1 => format!("\"{}\"^^xsd:int", rng.below(120)), // xsd:int (not inline)
                2 => format!("\"{}.5\"^^xsd:decimal", rng.below(120)), // decimal
                3 => format!("\"-{}\"^^xsd:integer", rng.below(60)), // negative integer (not inline)
                4 => format!("\"0{}\"^^xsd:integer", 1 + rng.below(9)), // non-canonical (leading zero)
                5 => format!("\"{}.0\"^^xsd:double", rng.below(120)),   // double
                6 => format!("\"{}\"^^xsd:integer", 9007199254740990u64 + rng.below(6)), // near 2^53 — f64-inexact
                7 => format!("\"{}\"^^xsd:decimal", hp_dec[rng.below(4) as usize]), // high-precision decimal
                _ => format!("\"s{}\"", rng.below(5)), // plain string (non-numeric)
            };
            s.push_str(&format!("{subj} ex:val {v} .\n"));
        }
        // ex:name — string, sometimes language-tagged.
        if rng.chance(3, 4) {
            if rng.chance(1, 3) {
                s.push_str(&format!("{subj} ex:name \"nm{}\"@en .\n", rng.below(6)));
            } else {
                s.push_str(&format!("{subj} ex:name \"nm{}\" .\n", rng.below(6)));
            }
        }
        // ── sq-qcnn.6 TYPED-LITERAL columns ──────────────────────────────────
        // ex:when — `xsd:dateTime`, ALWAYS timezoned (`Z` / `±hh:mm`). Keeping the
        // whole column timezoned is what makes it safe to COMPARE against a
        // timezoned constant: a comparison mixing a timezoned and an untimezoned
        // dateTime resolves through the IMPLICIT timezone of XPath's dynamic context,
        // which is not fixed by the query.
        if rng.chance(1, 2) {
            let tz = ["Z", "+05:30", "-08:00", "+00:00"][rng.below(4) as usize];
            let (y, mo, d) = (2000 + rng.below(40), 1 + rng.below(12), 1 + rng.below(28));
            let (h, mi) = (rng.below(24), rng.below(60));
            s.push_str(&format!(
                "{subj} ex:when \"{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:00{tz}\"^^xsd:dateTime .\n"
            ));
        }
        // ex:day — the DATE-granularity and UNTIMEZONED temporals: `xsd:date` with and
        // without a timezone, plus a BARE `xsd:dateTime`. Projected only (see above).
        if rng.chance(1, 3) {
            let tz = ["Z", "+05:30", "-08:00"][rng.below(3) as usize];
            let (y, mo, d) = (2000 + rng.below(40), 1 + rng.below(12), 1 + rng.below(28));
            let (h, mi) = (rng.below(24), rng.below(60));
            let v = match rng.below(3) {
                0 => format!("\"{y:04}-{mo:02}-{d:02}\"^^xsd:date"), // bare date
                1 => format!("\"{y:04}-{mo:02}-{d:02}{tz}\"^^xsd:date"), // timezoned date
                _ => format!("\"{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:00\"^^xsd:dateTime"),
            };
            s.push_str(&format!("{subj} ex:day {v} .\n"));
        }
        // ex:dur — the three duration datatypes, INCLUDING the incomparable pair:
        // `xsd:yearMonthDuration` and `xsd:dayTimeDuration` partition `xsd:duration`'s
        // value space into two axes with no common order (XSD 1.1 §3.4.26–28).
        if rng.chance(1, 3) {
            let v = match rng.below(6) {
                0 => format!(
                    "\"P{}Y{}M\"^^xsd:yearMonthDuration",
                    1 + rng.below(5),
                    1 + rng.below(11)
                ),
                1 => format!("\"P{}M\"^^xsd:yearMonthDuration", 1 + rng.below(30)),
                2 => format!(
                    "\"P{}DT{}H\"^^xsd:dayTimeDuration",
                    1 + rng.below(10),
                    1 + rng.below(23)
                ),
                3 => format!("\"PT{}M\"^^xsd:dayTimeDuration", 1 + rng.below(120)),
                4 => format!(
                    "\"P{}Y{}M{}DT{}H\"^^xsd:duration",
                    1 + rng.below(3),
                    1 + rng.below(11),
                    1 + rng.below(10),
                    1 + rng.below(23)
                ),
                _ => format!("\"-P{}D\"^^xsd:dayTimeDuration", 1 + rng.below(9)),
            };
            s.push_str(&format!("{subj} ex:dur {v} .\n"));
        }
        // ex:flag — `xsd:boolean` in BOTH lexical forms. `"1"`/`"0"` are the
        // non-canonical ones Oxigraph rewrites to `true`/`false` on load, so this
        // column is what pins the comparator's boolean value-canonicalisation.
        if rng.chance(1, 2) {
            let v = ["true", "false", "\"1\"^^xsd:boolean", "\"0\"^^xsd:boolean"]
                [rng.below(4) as usize];
            s.push_str(&format!("{subj} ex:flag {v} .\n"));
        }
        // ex:huge — `xsd:integer` values BEYOND `i128`, including a pair differing only
        // in their last digit: any oracle that narrows an integer to a machine word (or
        // to an `f64`) either drops these rows or equates the pair.
        if rng.chance(1, 3) {
            let v = [
                "170141183460469231731687303715884105728", // 2^127 — one past i128::MAX
                "170141183460469231731687303715884105729", // …+1, differs in the last digit
                "-170141183460469231731687303715884105729", // one past i128::MIN
                "99999999999999999999999999999999999999999", // 41 digits
            ][rng.below(4) as usize];
            s.push_str(&format!("{subj} ex:huge \"{v}\"^^xsd:integer .\n"));
        }
        // ex:dbl — `xsd:double` including the three XSD specials (`INF` / `-INF` /
        // `NaN`), signed zero, and an `xsd:float` (a DIFFERENT datatype the comparator
        // must not silently merge with double).
        if rng.chance(1, 2) {
            let v = match rng.below(8) {
                0 => "\"INF\"^^xsd:double".to_string(),
                1 => "\"-INF\"^^xsd:double".to_string(),
                2 => "\"NaN\"^^xsd:double".to_string(),
                3 => format!("\"{}.5E2\"^^xsd:double", rng.below(100)),
                4 => "\"0.0E0\"^^xsd:double".to_string(),
                5 => "\"-0.0E0\"^^xsd:double".to_string(),
                6 => format!("\"{}E-3\"^^xsd:double", 1 + rng.below(999)),
                _ => format!("\"{}\"^^xsd:float", rng.below(100)),
            };
            s.push_str(&format!("{subj} ex:dbl {v} .\n"));
        }
        // ex:p — edges (chain/star/cycle fodder).
        let edges = rng.below(4);
        for _ in 0..edges {
            s.push_str(&format!("{subj} ex:p ex:n{} .\n", rng.below(n as u64)));
        }
    }
    s
}

/// A numeric comparison operator and a threshold (chosen near the data range so the
/// boundary cases of range-pruning are exercised).
fn gen_filter(rng: &mut Rng, var: &str) -> String {
    let op = ["<", "<=", ">", ">=", "=", "!="][rng.below(6) as usize];
    // Signed threshold straddling the data range AND zero — negative thresholds are
    // non-sargable (parsed as UnaryMinus), forcing the residual compare path that a
    // non-numeric operand must turn into a type error, not a string comparison.
    // 1-in-6: a threshold near 2^53, where an f64 numeric model loses integer precision.
    if rng.chance(1, 6) {
        let t = 9007199254740990u64 + rng.below(6);
        return format!("FILTER({var} {op} {t})");
    }
    let t = rng.below(160) as i64 - 40; // -40..119
    format!("FILTER({var} {op} {t})")
}

/// Every query category the generator can emit. `all` picks one uniformly at
/// random per seed; `.github/workflows/differential.yml` runs ONE NIGHTLY SHARD PER
/// ENTRY (running only `all` hides category-dense bugs — see that workflow's header),
/// so adding a category here also requires a shard and a Jena run there.
/// `every_category_has_a_nightly_shard` checks both lists.
const CATEGORIES: &[&str] = &[
    "bgp",
    "filter",
    "equality",
    "optional",
    "union",
    "minus",
    "limit",
    "distinct",
    "order",
    // sq-j80vk: the SPARQL 1.1 surfaces that previously had ZERO standing
    // wrong-answer differential vs the Oxigraph oracle.
    "path",
    "aggregate",
    "subquery",
    "exists",
    "values",
    "bind",
    "graph",
    // sq-avd75: the `OPTIONAL … FILTER(!bound(?v))` negation idiom — the TRIGGER
    // shape of rewrite (b) of the `algebra-rewrite` pass (#1735), which this crate
    // builds ON (see Cargo.toml). Without it the pass's anti-join half had no
    // standing oracle at all.
    "antijoin",
    // sq-qcnn.6: the TYPED-LITERAL surfaces (`gen_graph`'s dateTime/date/duration/
    // boolean/beyond-i128-integer/double-with-specials columns), the SPARQL 1.1 string
    // functions (§17.4.3), and the boolean and graph result forms.
    "typed",
    "strfn",
    "ask",
    "construct",
];

/// A random query in the chosen category. **Every category must keep these
/// invariants** (sq-j80vk) or the comparator's oracles mis-fire:
///
/// * **Always-valid SPARQL 1.1**, restricted to the surface sparq supports —
///   Oxigraph must parse it too. (A surface sparq declines is skipped as
///   `unsupported`, which is fair; a WRONG ANSWER is not.) The triple terms and base
///   directions of [`functions`] are SPARQL 1.2, which Jena 5.2 counts as `unsupported`.
/// * **Never a `LIMIT` inside a sub-select that is then joined**, and never a top-level
///   `LIMIT`/`OFFSET` whose `ORDER BY` is absent *or* non-total unless the shape is
///   deliberately cardinality-only: SPARQL leaves the row CHOICE arbitrary there, so two
///   conformant engines may legitimately return different (equally valid) rows.
///   `Table::compare` routes such a query to the COUNTED `skipped(row-choice)` bucket, so a
///   new shape that needs a window either carries a total tiebreaker (and stays
///   value-checked, as the `limit` category's second shape does) or knowingly gives up its
///   value-level oracle.
/// * **No `=` / `!=` outside the `equality` / `filter` categories.** Those exact
///   texts are what `parse_filter` recognises as the adjudicated sq-eibog shape;
///   a look-alike elsewhere would be re-derived by a sub-oracle that does not model
///   the surrounding query.
/// * **Every `ORDER BY` must be MODELLED by `order_by_vars`** — a list of plain variables,
///   optionally `ASC(…)`/`DESC(…)`-wrapped, all of them projected. An unmodelled clause
///   silently downgrades the case to the order-INSENSITIVE multiset comparison, losing that
///   shape's ORDER oracle with no counter to show it. (`ORDER BY` is no longer confined to
///   the `order` category: the comparator derives the sort-key equivalence classes from the
///   clause itself.)
/// * **No blank nodes.** Keeping them out of the generator is exactly what keeps the
///   sq-ai2wa (bnode-vs-IRI) allowlist class INERT; introducing one makes that class
///   live (its detector is already wired) and needs its own adjudication first.
/// * **Every query's RESULT FORM must be the one `expected_form` records for its
///   category** (sq-qcnn.6). `run` dispatches on `query_form` BEFORE the cardinality
///   flow, so a category that silently changed form would change which oracle judges it.
///
/// # sq-qcnn.6: what the typed-literal columns are and are NOT queried with
///
/// The typed columns exist to be COMPARED BY VALUE, and the shapes that use them are
/// chosen so that the answer is a function of the query — never of a semantic choice
/// SPARQL leaves open. Three exclusions are deliberate, each MEASURED against Oxigraph
/// rather than assumed:
///
/// * **Durations are projected, never compared or ordered.** `<` between an
///   `xsd:yearMonthDuration` and an `xsd:dayTimeDuration` has no defined answer (their
///   value spaces share no order, and SPARQL's operator table §17.3 maps no duration
///   comparison at all). The two engines resolve it differently — sparq drops the
///   incomparable rows as type errors, Oxigraph keeps them — so generating the
///   comparison would manufacture a nightly failure for an UNADJUDICATED divergence
///   rather than find a bug. Projection still exercises the whole store → materialise →
///   canonicalise path, which is what this column is for.
/// * **`MIN`/`MAX` never run over `ex:dbl`.** `NaN`'s position in the ordering is not
///   fixed (sparq's `MAX` skips it, Oxigraph's returns it), so an extremum over a column
///   containing `NaN` is not a function of the data.
/// * **No `DISTINCT` / `COUNT(DISTINCT …)` over a typed column.** Oxigraph
///   RE-CANONICALISES literals on load, so `"1"^^xsd:boolean` and `true` are ONE term in
///   its store and TWO in sparq's — a cardinality difference that belongs to the
///   harness's storage layers, not to either engine's DISTINCT. (The same is already
///   true of `ex:val`'s non-canonical integers; the `distinct` category reads the
///   all-canonical `ex:age` column instead.)
///
/// `GROUP_CONCAT` carries the same care in the `aggregate` category: it is emitted only
/// where the group is a SINGLETON by construction, where all its members are equal, or under
/// `STRLEN`, because the ORDER of a group's members — and so the concatenation — is left
/// unspecified (§11 aggregates). `SAMPLE` only runs over the first two kinds.
/// Its argument is always `STR(…)`-wrapped: `fn:concat` takes strings, and the engines
/// disagree about coercing a non-string (sparq coerces, Oxigraph errors the aggregate to
/// UNBOUND), which is a divergence about the argument, not about the aggregate.
fn gen_query(rng: &mut Rng, cat: &str) -> String {
    let pfx = "PREFIX ex: <http://ex/>\nPREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n";
    if let Some(query) = functions::query(rng, cat) {
        return format!("{pfx}{query}");
    }

    let body = match cat {
        "bgp" => match rng.below(5) {
            0 => "?s ex:age ?a".to_string(),
            1 => "?s ex:p ?o . ?o ex:age ?a".to_string(), // chain join
            2 => "?s ex:age ?a . ?s ex:name ?n".to_string(), // star join
            3 => "?s ex:p ?o . ?o ex:p ?t . ?t ex:p ?s".to_string(), // triangle (WCOJ)
            _ => "?s ex:p ?o . ?o ex:name ?n . ?s ex:age ?a".to_string(),
        },
        "filter" => {
            let var = if rng.chance(1, 2) { "?a" } else { "?v" };
            let pat = if var == "?a" {
                "?s ex:age ?a"
            } else {
                "?s ex:val ?v"
            };
            let extra = if rng.chance(1, 2) {
                " . ?s ex:name ?n"
            } else {
                ""
            };
            format!("{pat}{extra} {}", gen_filter(rng, var))
        }
        "optional" => match rng.below(3) {
            0 => "?s ex:name ?n OPTIONAL { ?s ex:age ?a }".to_string(),
            1 => "?s ex:age ?a OPTIONAL { ?s ex:p ?o }".to_string(),
            _ => "?s ex:name ?n OPTIONAL { ?s ex:age ?a . FILTER(?a > 50) }".to_string(),
        },
        "equality" => {
            // `=` / `!=` against a constant of a possibly-different type, over the
            // MIXED column — exercises RDFterm-equal (known-different vs type error).
            let op = if rng.chance(1, 2) { "=" } else { "!=" };
            let rhs = match rng.below(8) {
                0 => format!("{}", rng.below(120)),              // integer
                1 => format!("\"s{}\"", rng.below(5)),           // plain string
                2 => "ex:n0".to_string(),                        // IRI
                3 => "\"true\"^^xsd:boolean".to_string(),        // boolean
                4 => format!("\"{}\"^^xsd:int", rng.below(120)), // xsd:int
                5 => format!("\"{}\"^^xsd:integer", 9007199254740990u64 + rng.below(6)), // near 2^53
                6 => format!(
                    "\"{}\"^^xsd:decimal",
                    [
                        "0.123456789012345678",
                        "0.123456789012345679",
                        "0.299999999999999999"
                    ][rng.below(3) as usize]
                ), // high-precision decimal
                _ => format!("\"{}.5\"^^xsd:decimal", rng.below(120)),                   // decimal
            };
            let var = if rng.chance(1, 2) {
                ("?v", "ex:val")
            } else {
                ("?a", "ex:age")
            };
            return format!(
                "{pfx}SELECT ?s WHERE {{ ?s {} {} FILTER({} {op} {rhs}) }}",
                var.1, var.0, var.0
            );
        }
        "union" => "{ ?s ex:age ?a } UNION { ?s ex:name ?a }".to_string(),
        "minus" => "?s ex:name ?n MINUS { ?s ex:age ?a }".to_string(),
        // ANTI-JOIN (sq-avd75): the `OPTIONAL { B } FILTER(!bound(?v))` negation
        // idiom. This is the TRIGGER shape of rewrite (b) of the `algebra-rewrite`
        // pass (#1735) — `Filter(!bound(?v), LeftJoin(A, B))` → `Minus(A, B)` — which
        // sparq-bench compiles ON, so a TRIGGER shape below is answered by sparq
        // through the REWRITTEN algebra while Oxigraph answers it through the plain
        // OPTIONAL+FILTER. That makes the pass's result-equivalence claim an oracle
        // check on random data rather than only a fixed-fixture assertion
        // (`sparq-engine/tests/rewrite_pass.rs`, which runs on the feature-matrix leg).
        //
        // The `minus` category is deliberately NOT this shape: it generates an
        // EXPLICIT `MINUS`, i.e. the rewrite's OUTPUT operator, and so can never
        // exercise the recogniser.
        //
        // Shapes 0..=2 MEET the rewrite's firing conditions (`?v` certain in B, absent
        // from A, A and B sharing a certain variable, and — since `rewrite_filter`
        // matches `LeftJoin { expression: None }` — an UNFILTERED `OPTIONAL`). Shapes 3
        // and 4 are the two DECLINE shapes: the pass must return the algebra verbatim
        // and the un-rewritten `LeftJoin` path stays oracle-checked. Keeping both sides
        // in ONE category is deliberate — a recogniser that got LOOSER would show up
        // here as a wrong answer, which is the failure the conservatism guards against.
        // `antijoin_category_is_the_rewrite_b_trigger` pins which shape is which.
        "antijoin" => match rng.below(5) {
            // Plain anti-join on the shared subject: named subjects with no age.
            0 => "?s ex:name ?n OPTIONAL { ?s ex:age ?a } FILTER(!bound(?a))".to_string(),
            // Same, over the edge column: named subjects with no outgoing `ex:p`.
            1 => "?s ex:name ?n OPTIONAL { ?s ex:p ?o } FILTER(!bound(?o))".to_string(),
            // Anti-join whose A side is itself a join: `ex:p` targets with no name.
            2 => "?s ex:p ?o OPTIONAL { ?o ex:name ?n } FILTER(!bound(?n))".to_string(),
            // DECLINE (theta): the OPTIONAL carries its own FILTER, which the parser
            // lifts into `LeftJoin { expression: Some(…) }`. `Minus(A, B)` is NOT
            // equivalent to that (the negation is "no age ABOVE the threshold", so the
            // condition has to move into B), and the pass matches `expression: None`
            // only — so it declines. Answering it correctly through the un-rewritten
            // path is exactly what the oracle checks here.
            3 => format!(
                "?s ex:name ?n OPTIONAL {{ ?s ex:age ?a . FILTER(?a > {}) }} FILTER(!bound(?a))",
                rng.below(120)
            ),
            // DECLINE (no shared variable): `ex:absent` is never a subject in
            // `gen_graph` (which emits only `ex:n0..ex:n15`), so B is empty AND shares
            // no variable with A — every A row survives, and a pass that fired here
            // would be WRONG, not merely unhelpful.
            _ => "?s ex:age ?a OPTIONAL { ex:absent ex:name ?n } FILTER(!bound(?n))".to_string(),
        },
        // ── sq-j80vk categories ──────────────────────────────────────────────────
        // PROPERTY PATHS (SPARQL 1.1 §9). `ex:p` is the edge predicate, so the graph
        // is a small random digraph with chains and cycles — `+`/`*` closure, inverse,
        // sequence and the negated property set all have non-trivial answers on it.
        //
        // ZERO-LENGTH forms (`*`, `?`) are emitted ONLY with their start end already
        // bound to a term that OCCURS IN THE GRAPH (`?s ex:p ?x . ?x ex:p* ?o`). The
        // zero-length match of a ground endpoint that does NOT occur in the data is a
        // REAL, currently-unadjudicated cross-engine divergence (sparq yields the
        // zero-length solution — which is what the W3C property-path tests expect,
        // cf. sparq-conformance/FINDINGS.md F11 — while Oxigraph 0.5 returns nothing);
        // absorbing it here would mean widening the allowlist without an adjudication,
        // which sq-j80vk explicitly forbids. It is filed as its own follow-up instead.
        "path" => match rng.below(9) {
            0 => "?s ex:p/ex:p ?o".to_string(),      // sequence
            1 => "?s ^ex:p ?o".to_string(),          // inverse
            2 => "?s ex:p+ ?o".to_string(),          // transitive closure
            3 => "?s (ex:p|ex:name) ?o".to_string(), // alternative
            4 => "?s ex:p/ex:age ?a".to_string(),    // sequence into a value column
            5 => "?s ex:p+/ex:name ?n".to_string(),  // closure then a value column
            6 => "?s !(ex:p|ex:age) ?o".to_string(), // negated property set
            // zero-or-more / zero-or-one from a start that is certainly a graph node.
            7 => "?s ex:p ?x . ?x ex:p* ?o".to_string(),
            _ => "?s ex:p ?x . ?x ex:p? ?o".to_string(),
        },
        // AGGREGATES / GROUP BY / HAVING (§11). The aggregate's VALUE is compared
        // directly — `Table::compare` matches the full solution multiset, so a bare
        // `COUNT(*)`'s single row is checked for the right NUMBER, not merely for being
        // one row. `HAVING` additionally makes the value visible to the CARDINALITY
        // differential (the number of surviving groups is a function of the aggregated
        // values), which keeps the two oracles independent. Numeric aggregates stay on
        // `ex:age` (an all-`xsd:integer` column) — SUM/AVG over the deliberately MIXED
        // `ex:val` column is a type error whose propagation is not what this category is
        // pinning.
        //
        // `AVG` is exercised in `HAVING` but never PROJECTED: XPath leaves the precision
        // of decimal division implementation-defined (`op:numeric-divide`, ≥18 digits),
        // and sparq rounds where Oxigraph truncates, so a projected `AVG` would differ
        // in its last digit between two CONFORMANT engines. Against an integer HAVING
        // threshold that last digit can never flip the comparison, so the value stays
        // oracle-checked without manufacturing a false mismatch.
        "aggregate" => {
            let k = rng.below(4);
            let t = rng.below(200);
            return match rng.below(9) {
                0 => format!("{pfx}SELECT (COUNT(*) AS ?c) WHERE {{ ?s ex:age ?a }}"),
                1 => format!("{pfx}SELECT ?s (COUNT(?o) AS ?c) WHERE {{ ?s ex:p ?o }} GROUP BY ?s"),
                2 => format!(
                    "{pfx}SELECT ?s (COUNT(?o) AS ?c) WHERE {{ ?s ex:p ?o }} GROUP BY ?s \
                     HAVING(COUNT(?o) > {k})"
                ),
                3 => format!(
                    "{pfx}SELECT ?s (SUM(?a) AS ?t) WHERE {{ ?s ex:age ?a }} GROUP BY ?s \
                     HAVING(SUM(?a) > {t})"
                ),
                4 => format!(
                    "{pfx}SELECT ?n (COUNT(DISTINCT ?s) AS ?c) WHERE {{ ?s ex:name ?n }} \
                     GROUP BY ?n HAVING(COUNT(DISTINCT ?s) > {k})"
                ),
                5 => format!(
                    "{pfx}SELECT (MIN(?a) AS ?mn) (MAX(?a) AS ?mx) WHERE {{ ?s ex:age ?a }} \
                     HAVING(MAX(?a) > {t})"
                ),
                6 => format!(
                    "{pfx}SELECT ?s (SUM(?a) AS ?sm) WHERE {{ ?s ex:p ?o . ?o ex:age ?a }} \
                     GROUP BY ?s HAVING(AVG(?a) > {t})"
                ),
                // sq-qcnn.6 — GROUP_CONCAT, in two shapes whose value is a function of
                // the query (see the header note): a SINGLETON group (a
                // subject carries at most one `ex:age`, so the concatenation has one
                // member and no order to be arbitrary about), and a multi-member group
                // read through `STRLEN`, which is invariant under the members' order.
                7 => format!(
                    "{pfx}SELECT ?s (GROUP_CONCAT(STR(?a)) AS ?g) WHERE {{ ?s ex:age ?a }} \
                     GROUP BY ?s"
                ),
                _ => format!(
                    "{pfx}SELECT ?s (STRLEN(GROUP_CONCAT(STR(?o))) AS ?l) \
                     WHERE {{ ?s ex:p ?o }} GROUP BY ?s \
                     HAVING(STRLEN(GROUP_CONCAT(STR(?o))) > {})",
                    10 + rng.below(30)
                ),
            };
        }
        // SUB-SELECTS (§12). No `LIMIT` inside a joined sub-select (see the
        // determinism invariant above). The aggregating shapes push the aggregate's
        // VALUE into the outer row count via an outer `FILTER`, the same trick
        // `HAVING` plays for the `aggregate` category.
        "subquery" => {
            let k = rng.below(4);
            return match rng.below(5) {
                0 => format!(
                    "{pfx}SELECT * WHERE {{ ?s ex:name ?n {{ SELECT ?s WHERE {{ ?s ex:age ?a }} }} }}"
                ),
                1 => format!(
                    "{pfx}SELECT * WHERE {{ {{ SELECT DISTINCT ?s WHERE {{ ?s ex:p ?o }} }} \
                     ?s ex:age ?a }}"
                ),
                2 => format!(
                    "{pfx}SELECT * WHERE {{ {{ SELECT ?s (COUNT(?o) AS ?c) WHERE {{ ?s ex:p ?o }} \
                     GROUP BY ?s }} FILTER(?c > {k}) }}"
                ),
                3 => format!(
                    "{pfx}SELECT * WHERE {{ ?s ex:age ?a \
                     OPTIONAL {{ {{ SELECT ?s ?n WHERE {{ ?s ex:name ?n }} }} }} }}"
                ),
                _ => format!(
                    "{pfx}SELECT * WHERE {{ ?s ex:name ?n \
                     {{ SELECT ?s WHERE {{ ?s ex:age ?a . FILTER(?a > {}) }} }} }}",
                    rng.below(120)
                ),
            };
        }
        // EXISTS / NOT EXISTS (§8.1.1, §17.4.1.4) — correlated, so the inner pattern
        // is evaluated with the outer row substituted in.
        "exists" => match rng.below(6) {
            0 => "?s ex:age ?a FILTER EXISTS { ?s ex:name ?n }".to_string(),
            1 => "?s ex:age ?a FILTER NOT EXISTS { ?s ex:p ?o }".to_string(),
            2 => "?s ex:name ?n FILTER NOT EXISTS { ?s ex:age ?a . FILTER(?a > 50) }".to_string(),
            3 => "?s ex:p ?o FILTER EXISTS { ?o ex:age ?a }".to_string(),
            4 => format!(
                "?s ex:age ?a FILTER(EXISTS {{ ?s ex:name ?n }} && ?a < {})",
                rng.below(120)
            ),
            _ => "?s ex:name ?n FILTER NOT EXISTS { ?s ex:p ?o . ?o ex:age ?a }".to_string(),
        },
        // VALUES / inline data (§10.2.1), incl. the multi-column and UNDEF forms.
        "values" => {
            let (a, b) = (rng.below(120), rng.below(120));
            match rng.below(4) {
                0 => "?s ex:age ?a VALUES ?s { ex:n0 ex:n1 ex:n2 }".to_string(),
                1 => format!("VALUES ?a {{ {a} {b} }} ?s ex:age ?a"),
                2 => format!("?s ex:age ?a VALUES (?s ?a) {{ (ex:n0 {a}) (ex:n1 UNDEF) }}"),
                _ => "?s ex:name ?n VALUES ?n { \"nm0\" \"nm1\"@en }".to_string(),
            }
        }
        // BIND (§10.2.2). A bare BIND cannot change the row count, so every shape
        // FILTERs on the bound variable — that makes the computed VALUE observable in
        // the count differential. `COALESCE` over an OPTIONAL covers the UNBOUND path.
        "bind" => {
            let t = rng.below(160) as i64 - 40;
            match rng.below(5) {
                0 => format!("?s ex:age ?a BIND(?a + 1 AS ?b) FILTER(?b > {t})"),
                1 => format!("?s ex:age ?a BIND(?a * 2 AS ?b) FILTER(?b < {t})"),
                2 => format!(
                    "?s ex:name ?n OPTIONAL {{ ?s ex:age ?a }} BIND(COALESCE(?a, 0) AS ?b) \
                     FILTER(?b > {t})"
                ),
                3 => format!("?s ex:age ?a BIND(IF(?a > {t}, 1, 0) AS ?b) FILTER(?b > 0)"),
                _ => format!(
                    "?s ex:age ?a . ?s ex:name ?n BIND(STRLEN(STR(?n)) AS ?l) FILTER(?l > {})",
                    rng.below(5)
                ),
            }
        }
        // GRAPH (§13.3). The harness loads ONE Turtle document, so the dataset has a
        // default graph and NO named graphs — every `GRAPH` block is therefore empty,
        // and what these shapes pin is that sparq agrees: a `GRAPH` block must NOT
        // leak the default graph's triples, and an empty named-graph side must still
        // COMPOSE correctly (UNION keeps the left rows; OPTIONAL keeps them with `?g`
        // / `?n` unbound). Named-graph DATA is out of scope here — the store-mode
        // shards (dict-spill) re-serialise through triples only, so quads in the
        // generated document would diverge for harness reasons, not engine ones.
        "graph" => match rng.below(4) {
            0 => "GRAPH ?g { ?s ex:age ?a }".to_string(),
            1 => "{ ?s ex:age ?a } UNION { GRAPH ?g { ?s ex:age ?a } }".to_string(),
            2 => "?s ex:age ?a OPTIONAL { GRAPH ?g { ?s ex:name ?n } }".to_string(),
            _ => "GRAPH ex:g1 { ?s ex:p ?o }".to_string(),
        },
        // LIMIT / OFFSET (§15.5). BOTH policies of §2.2 of
        // `research/differential-testing-value-level.md` are generated, because they cover
        // different ground (sq-qcnn.5):
        //
        //   * The BARE window (no `ORDER BY`) is the pure early-termination plan this category
        //     exists to exercise. WHICH rows survive it is implementation-defined, so only the
        //     CARDINALITY is a function of the query: the value-level oracle correctly declines
        //     it and counts it as `skipped(row-choice)`.
        //   * The TOTAL-TIEBREAKER window appends every projected variable to `ORDER BY`. With
        //     the order total, two rows in one sort-key-equivalence class are the SAME row, so
        //     which of them the window keeps cannot change the answer — the surviving rows ARE
        //     determined and `Table::compare` value-checks the window itself rather than merely
        //     counting it.
        //
        // Emitting only the bare form would leave every `LIMIT` shape value-unchecked forever;
        // emitting only the tiebreaker form would replace the early-termination plan with a
        // top-k sort and lose the plan this category is named for.
        "limit" => {
            let k = rng.below(8);
            let off = rng.below(5);
            if rng.chance(1, 2) {
                return format!(
                    "{pfx}SELECT * WHERE {{ ?s ex:p ?o . ?o ex:age ?a }} \
                     ORDER BY ?s ?o ?a LIMIT {k} OFFSET {off}"
                );
            }
            return format!(
                "{pfx}SELECT * WHERE {{ ?s ex:p ?o . ?o ex:age ?a }} LIMIT {k} OFFSET {off}"
            );
        }
        "distinct" => {
            return format!("{pfx}SELECT DISTINCT ?a WHERE {{ ?s ex:age ?a }}");
        }
        // ORDER BY (§15.1). Two shapes, for the two regimes `order_by_equal` distinguishes:
        //
        //   * A TOTAL sort key (`?a` is the only projected variable), so every equivalence class
        //     is a single distinct row and the comparison is exact SEQUENCE equality — and the
        //     trailing `LIMIT` window is determined.
        //   * A sort key over a STRICT SUBSET of the projected variables. `ORDER BY` is a
        //     PARTIAL order: rows tied on `?a` may present their `?o` in any relative order,
        //     and two conformant engines may legitimately disagree there. This is the shape
        //     element-for-element sequence equality would spuriously fail (premise-correction
        //     #2 of the design record) and that the sort-key-equivalence-class comparison
        //     handles. Ties are DENSE by construction — one subject with several outgoing
        //     `ex:p` edges yields several rows sharing its single `ex:age` — so the
        //     within-class path is genuinely exercised rather than nominally present. No
        //     `LIMIT`: without a total order the window's row CHOICE would be arbitrary.
        //
        // The sort key stays on `ex:age` (an all-`xsd:integer` column) in both. Ordering on
        // `ex:name` would be unsound as an oracle: SPARQL leaves the relative order of literals
        // with DIFFERENT datatypes implementation-defined, and that column is deliberately a
        // mix of plain and language-tagged strings.
        "order" => {
            let k = 1 + rng.below(10);
            let dir = if rng.chance(1, 2) { "?a" } else { "DESC(?a)" };
            if rng.chance(2, 3) {
                return format!("{pfx}SELECT ?a WHERE {{ ?s ex:age ?a }} ORDER BY {dir} LIMIT {k}");
            }
            return format!(
                "{pfx}SELECT ?a ?o WHERE {{ ?s ex:age ?a . ?s ex:p ?o }} ORDER BY {dir}"
            );
        }
        // ── sq-qcnn.6 categories ─────────────────────────────────────────────────
        // TYPED LITERALS (§17.1 + the XSD datatypes `gen_graph`'s new columns carry).
        // The projection shapes are the load-bearing ones: they put EVERY stored literal
        // of the column in front of the value comparator unfiltered, so they are what
        // proves `sparq-difftest` absorbs Oxigraph's load-time canonicalisation without
        // absorbing a value difference. The comparison shapes stay inside the families
        // where the answer is determined (all-timezoned dateTimes, doubles, boolean EBV)
        // — see the exclusions on `gen_query`'s header for the three that are not.
        "typed" => match rng.below(10) {
            0 => "?s ex:when ?w".to_string(),
            1 => "?s ex:day ?w".to_string(),
            2 => "?s ex:dur ?d".to_string(),
            3 => "?s ex:huge ?h".to_string(),
            4 => "?s ex:dbl ?d".to_string(),
            // The typed column JOINED with the integer column — the value has to survive
            // a join, not merely a scan.
            5 => "?s ex:when ?w . ?s ex:age ?a".to_string(),
            // Boolean EBV, both polarities.
            6 => {
                if rng.chance(1, 2) {
                    "?s ex:flag ?f FILTER(?f)".to_string()
                } else {
                    "?s ex:flag ?f FILTER(!?f)".to_string()
                }
            }
            // An all-timezoned dateTime column against a timezoned constant: every
            // comparison is between two instants, so the answer is determined.
            7 => format!(
                "?s ex:when ?w FILTER(?w < \"{}-01-01T00:00:00Z\"^^xsd:dateTime)",
                2000 + rng.below(40)
            ),
            // Doubles, where the constant straddles zero and the column carries
            // `INF`/`-INF`/`NaN`. The NaN filter has a reviewed ARQ departure.
            8 => format!(
                "?s ex:dbl ?d FILTER(?d > {}.0)",
                rng.below(200) as i64 - 100
            ),
            // `DATATYPE` over the duration column, which is the one column carrying three
            // DIFFERENT datatypes over a shared value space: this projects the datatype
            // IRI as a TERM, so the subtype has to survive the store round-trip and come
            // back out of a function, not merely sit on the literal.
            _ => "?s ex:dur ?d BIND(DATATYPE(?d) AS ?t)".to_string(),
        },
        // STRING FUNCTIONS (§17.4.3), over `ex:name` — the column that is deliberately a
        // mix of plain and language-tagged strings, so both readings are exercised: the
        // LANG-SENSITIVE ones (`UCASE(?n)` on the raw literal returns the argument's
        // language tag; `LANG(?n)` returns the tag itself) and the `STR(…)`-wrapped
        // forms, which drop it. Every FILTER is on a value the function COMPUTES, so the
        // computed string is visible to the cardinality differential and not merely
        // projected.
        "strfn" => {
            let k = rng.below(6);
            match rng.below(12) {
                0 => format!("?s ex:name ?n FILTER(CONTAINS(STR(?n), \"m{k}\"))"),
                1 => format!("?s ex:name ?n FILTER(STRSTARTS(STR(?n), \"nm{k}\"))"),
                2 => format!("?s ex:name ?n FILTER(STRENDS(STR(?n), \"{k}\"))"),
                3 => format!("?s ex:name ?n FILTER(REGEX(STR(?n), \"^nm[0-{k}]$\"))"),
                4 => format!("?s ex:name ?n FILTER(STRLEN(STR(?n)) > {k})"),
                5 => "?s ex:name ?n BIND(UCASE(?n) AS ?u) FILTER(STRSTARTS(STR(?u), \"NM\"))"
                    .to_string(),
                6 => format!("?s ex:name ?n BIND(LCASE(STR(?n)) AS ?u) FILTER(STRLEN(?u) > {k})"),
                7 => "?s ex:name ?n BIND(SUBSTR(STR(?n), 2, 2) AS ?u) \
                      FILTER(STRSTARTS(?u, \"m\"))"
                    .to_string(),
                8 => format!(
                    "?s ex:name ?n BIND(CONCAT(STR(?n), \"-x\") AS ?u) FILTER(STRLEN(?u) > {k})"
                ),
                9 => "?s ex:name ?n BIND(STRAFTER(STR(?n), \"nm\") AS ?u) \
                      FILTER(STRLEN(?u) > 0)"
                    .to_string(),
                10 => format!(
                    "?s ex:name ?n BIND(STRBEFORE(STR(?n), \"{k}\") AS ?u) FILTER(STRLEN(?u) > 0)"
                ),
                // `LANG` over the mixed plain/`@en` column: the empty tag of a plain
                // literal is what makes this shape select a strict subset.
                _ => "?s ex:name ?n BIND(LANG(?n) AS ?l) FILTER(STRLEN(?l) > 0)".to_string(),
            }
        }
        // ASK (§16.3) compares the returned boolean. The thresholds
        // straddle the data range so a shard sees both answers; an `ASK` category whose
        // every seed answered `true` would be a differential that cannot fail.
        "ask" => {
            let t = rng.below(120);
            return match rng.below(6) {
                0 => format!("{pfx}ASK WHERE {{ ?s ex:age ?a FILTER(?a > {t}) }}"),
                1 => format!("{pfx}ASK WHERE {{ ?s ex:p ?o . ?o ex:age ?a FILTER(?a > {t}) }}"),
                2 => format!(
                    "{pfx}ASK WHERE {{ ?s ex:name ?n \
                     FILTER NOT EXISTS {{ ?s ex:age ?a . FILTER(?a < {t}) }} }}"
                ),
                3 => format!("{pfx}ASK WHERE {{ ?s ex:p+ ?o . ?o ex:age ?a FILTER(?a > {t}) }}"),
                4 => format!("{pfx}ASK WHERE {{ ?s ex:when ?w . ?s ex:age ?a FILTER(?a > {t}) }}"),
                _ => format!(
                    "{pfx}ASK WHERE {{ {{ SELECT ?s (COUNT(?o) AS ?c) WHERE {{ ?s ex:p ?o }} \
                     GROUP BY ?s }} FILTER(?c > {}) }}",
                    rng.below(4)
                ),
            };
        }
        // CONSTRUCT / DESCRIBE (§16.2, §16.4) use graph isomorphism.
        //
        // `DESCRIBE`'s graph is explicitly left to the query service to determine, so
        // its agreement is not something the spec guarantees. It is
        // emitted anyway, and deliberately: both engines implement the outgoing-CBD
        // reading, and the generator is BNODE-FREE — which is where the two common
        // readings (with and without blank-node closure) would part company — so on this
        // data they describe the same graph. A divergence here would be an
        // implementation-CHOICE difference to adjudicate into
        // `bench/differential-divergences.json`, not a wrong answer; that is the reason
        // it is one arm out of seven rather than a category of its own.
        "construct" => {
            return match rng.below(7) {
                0 => format!("{pfx}CONSTRUCT {{ ?s ex:age ?a }} WHERE {{ ?s ex:age ?a }}"),
                1 => format!("{pfx}CONSTRUCT {{ ?s ex:knows ?o }} WHERE {{ ?s ex:p ?o }}"),
                // A two-triple template over a join — the constructed graph is bigger
                // than the solution sequence that produced it.
                2 => format!(
                    "{pfx}CONSTRUCT {{ ?o ex:reached ?s . ?o ex:age ?a }} \
                     WHERE {{ ?s ex:p ?o . ?o ex:age ?a }}"
                ),
                // The MIXED column, so a constructed object carries the non-canonical
                // numeric lexicals through the graph comparator.
                3 => format!("{pfx}CONSTRUCT {{ ?s ex:v ?v }} WHERE {{ ?s ex:val ?v }}"),
                // …and the typed columns (sq-qcnn.6).
                4 => format!("{pfx}CONSTRUCT {{ ?s ex:t ?d }} WHERE {{ ?s ex:dbl ?d }}"),
                // The short form, whose template IS its pattern.
                5 => format!("{pfx}CONSTRUCT WHERE {{ ?s ex:name ?n }}"),
                _ => format!(
                    "{pfx}DESCRIBE ?s WHERE {{ ?s ex:age ?a . FILTER(?a > {}) }}",
                    rng.below(120)
                ),
            };
        }
        _ => "?s ex:age ?a".to_string(),
    };
    format!("{pfx}SELECT * WHERE {{ {body} }}")
}

/// The SPARQL result FORM of a generated query — what decides which comparator is SOUND.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// A solution sequence.
    Select,
    /// A boolean.
    Ask,
    /// An RDF graph (`CONSTRUCT` / `DESCRIBE`).
    Graph,
}

/// Classify a generated query's result form from its text.
///
/// Text-level classification is sound for THIS generator and only for it: every emitted query
/// puts its query form's keyword at the start of a line (the `PREFIX` prologue always ends in a
/// newline) and no generated literal contains one. A sub-`SELECT` sits INSIDE the outer form's
/// line, so the outer keyword is always the one found first.
fn query_form(q: &str) -> Form {
    for line in q.lines() {
        let t = line.trim_start();
        if t.starts_with("ASK") {
            return Form::Ask;
        }
        if t.starts_with("CONSTRUCT") || t.starts_with("DESCRIBE") {
            return Form::Graph;
        }
        if t.starts_with("SELECT") {
            return Form::Select;
        }
    }
    Form::Select
}

/// The `ORDER BY` sort variables of a generated query, in key order.
///
/// * `Some(vars)` — the whole clause is a list of plain variables, each optionally wrapped in
///   `ASC(…)` / `DESC(…)`, so the sort-key equivalence classes are exactly the distinct value
///   tuples of `vars` and [`sparq_difftest::order_by_equal`] applies. Sort DIRECTION is deliberately dropped:
///   the equivalence classes are the same either way, and both engines' sequences are compared
///   in the order they were produced, so a wrong direction still shows up as a mismatch.
/// * `Some(vec![])` — there is no `ORDER BY` at all (the un-ordered multiset comparison).
/// * `None` — the clause contains something this extractor does not model (an expression, a
///   function call). The caller must then fall back to the ORDER-INSENSITIVE multiset
///   comparison, which is always sound, rather than GUESS a sort key: claiming a finer
///   partition than the query's would manufacture false mismatches.
fn order_by_vars(q: &str) -> Option<Vec<String>> {
    let Some(i) = q.find("ORDER BY") else {
        return Some(Vec::new());
    };
    let rest = &q[i + "ORDER BY".len()..];
    // The clause runs to the end of the query or to the first modifier that can follow it.
    let end = ["LIMIT", "OFFSET"]
        .iter()
        .filter_map(|kw| rest.find(kw))
        .min()
        .unwrap_or(rest.len());
    let mut out = Vec::new();
    for tok in rest[..end].split_whitespace() {
        let inner = tok
            .strip_prefix("ASC(")
            .or_else(|| tok.strip_prefix("DESC("))
            .map(|s| s.trim_end_matches(')'))
            .unwrap_or(tok);
        let var = inner.strip_prefix('?')?;
        if var.is_empty() || !var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        out.push(var.to_string());
    }
    Some(out)
}

/// sparq is the engine under test. Its internal count and serialization checks stay separate.
fn sparq_answer(g: &sparq_core::Graph, q: &str) -> Result<Answer, String> {
    Ok(match query_form(q) {
        Form::Ask => Answer::Boolean(sparq_engine::ask(g, q)?),
        Form::Graph => Answer::Graph(
            sparq_engine::construct_or_describe(g, q)?
                .iter()
                .map(neutral_triple)
                .collect(),
        ),
        Form::Select => {
            let result = sparq_engine::query(g, q)?;
            let vars = result.vars.iter().map(|v| v.as_str().to_string()).collect();
            let rows = result
                .rows
                .iter()
                .map(|row| {
                    neutral_solution(
                        result
                            .vars
                            .iter()
                            .zip(row)
                            .filter_map(|(v, t)| t.as_ref().map(|t| (v.as_str(), t))),
                    )
                })
                .collect();
            Answer::Solutions(Table { vars, rows })
        }
    })
}

#[cfg(test)]
mod tests {
    //! Regression tests for the differential-oracle fix (sq-eibog): the fuzzer's
    //! `=`/`!=`-over-mixed-literals class must be adjudicated against the SPARQL 1.1
    //! spec, NOT against Oxigraph's lenient cross-family reading. Anchored on the
    //! reproducing fuzz cases AND the W3C `sparql10/expr-equals` data.
    use super::oracle::Oxigraph;
    use super::*;
    use crate::neutral::neutral_term;
    use oxigraph::model::{Literal, NamedNode, Term};
    use oxigraph::store::Store;
    use sparq_difftest::answer::{Compared, Table as Answer};
    use sparq_difftest::filter::{filter_equality, Equality};
    use sparq_difftest::multiset::rdf_multiset_equal;
    use sparq_difftest::{
        canonical_key, graph_isomorphic, multiset_equal, order_by_equal,
        solutions_have_blank_nodes, solutions_isomorphic, Solution,
    };

    type Solutions = Vec<Solution>;

    fn sparq_solutions(g: &sparq_core::Graph, q: &str) -> Option<Table> {
        match sparq_answer(g, q).ok()? {
            super::Answer::Solutions(table) => Some(table),
            _ => None,
        }
    }

    fn oxi_solutions(store: &Store, q: &str) -> Option<Table> {
        match Oxigraph::query(store, q).ok()? {
            super::Answer::Solutions(table) => Some(table),
            _ => None,
        }
    }

    fn oxi_count(store: &Store, q: &str) -> Result<usize, String> {
        oxi_solutions(store, q)
            .map(|t| t.rows.len())
            .ok_or_else(|| "expected SELECT".into())
    }

    fn compare_pair(g: &sparq_core::Graph, store: &Store, q: &str) -> Result<Compared, String> {
        let a = sparq_answer(g, q)?;
        let b = Oxigraph::query(store, q).map_err(|e| format!("{e:?}"))?;
        a.compare(
            &b,
            &order_by_vars(q).unwrap_or_default(),
            q.contains("LIMIT") || q.contains("OFFSET"),
        )
    }

    fn compare_answers(a: &Table, b: &Table, q: &str) -> Result<Compared, String> {
        a.compare(
            b,
            &order_by_vars(q).unwrap_or_default(),
            q.contains("LIMIT") || q.contains("OFFSET"),
        )
    }

    fn spec_filter_count(data: &str, q: &str) -> Option<usize> {
        Some(review::derive(data, q)?.expected.rows.len())
    }

    fn spec_eq(a: &Term, b: &Term) -> Option<bool> {
        match filter_equality(&neutral_term(a), &neutral_term(b))? {
            Equality::Value(v) => Some(v),
            Equality::CrossFamily => None,
        }
    }

    fn numeric_eq_exact(a: &str, b: &str) -> Option<bool> {
        let n = |x: &str| {
            num(
                if x.contains(['e', 'E']) {
                    "double"
                } else {
                    "decimal"
                },
                x,
            )
        };
        spec_eq(&n(a), &n(b))
    }

    fn xsd(t: &str) -> NamedNode {
        NamedNode::new(format!("http://www.w3.org/2001/XMLSchema#{t}")).unwrap()
    }
    fn num(t: &str, v: &str) -> Term {
        Term::Literal(Literal::new_typed_literal(v, xsd(t)))
    }
    fn s(v: &str) -> Term {
        Term::Literal(Literal::new_simple_literal(v))
    }
    fn iri(local: &str) -> Term {
        Term::NamedNode(NamedNode::new(format!("http://ex/{local}")).unwrap())
    }

    /// SPARQL 1.1 §17.4.1.7: cross-family literal `=` (numeric vs string, etc.) is a
    /// TYPE ERROR — `spec_eq` returns `None`, so the row is dropped from BOTH `=` and
    /// `!=`. This is the crux of the fuzz divergence.
    #[test]
    fn cross_family_equality_is_a_type_error() {
        // integer vs plain string → error (the seed=15 / seed=182 class)
        assert_eq!(spec_eq(&num("integer", "71"), &s("s2")), None);
        assert_eq!(spec_eq(&num("int", "84"), &s("s2")), None);
        assert_eq!(spec_eq(&num("double", "15.0"), &s("s2")), None);
        // string vs integer constant → error (the seed=1320 `?v != 47` class)
        assert_eq!(spec_eq(&s("s1"), &num("integer", "47")), None);
        // integer vs the near-2^53 integer used by the generator — SAME family, decided
        assert_eq!(spec_eq(&num("integer", "1"), &num("int", "1")), Some(true));
        assert_eq!(
            spec_eq(&num("integer", "9007199254740992"), &num("integer", "7")),
            Some(false)
        );
    }

    /// EXACT numeric equality (the >2^53 case the fuzzer stresses): distinct integers
    /// that share an f64 must NOT be reported equal. Cross-type int/decimal/double value
    /// equality must hold. Ill-formed lexicals are type errors.
    #[test]
    fn exact_numeric_equality_beyond_f64() {
        // These four are DISTINCT integers that all collapse to the same f64.
        assert_eq!(
            numeric_eq_exact("9007199254740992", "9007199254740993"),
            Some(false)
        );
        assert_eq!(
            numeric_eq_exact("9007199254740992", "9007199254740994"),
            Some(false)
        );
        assert_eq!(
            numeric_eq_exact("9007199254740992", "9007199254740992"),
            Some(true)
        );
        // High-precision decimals that share an f64.
        assert_eq!(
            numeric_eq_exact("0.123456789012345678", "0.123456789012345679"),
            Some(false)
        );
        // Cross-type value equality (integer vs decimal vs double), incl. leading zeros,
        // signs, and exponents.
        assert_eq!(numeric_eq_exact("1", "1.0"), Some(true));
        assert_eq!(numeric_eq_exact("01", "1"), Some(true));
        assert_eq!(numeric_eq_exact("1", "1.0e0"), Some(true));
        assert_eq!(numeric_eq_exact("100", "1.0e2"), Some(true));
        assert_eq!(numeric_eq_exact("0.5", "5.0e-1"), Some(true));
        assert_eq!(numeric_eq_exact("-0", "0"), Some(true));
        assert_eq!(numeric_eq_exact("-23", "23"), Some(false));
        assert_eq!(numeric_eq_exact("15.0", "15"), Some(true));
        // Ill-formed → error.
        assert_eq!(numeric_eq_exact("abc", "1"), None);
        assert_eq!(numeric_eq_exact("1", ""), None);
        // The same case, end to end through spec_eq (the seed=11746 class).
        assert_eq!(
            spec_eq(
                &num("integer", "9007199254740993"),
                &num("integer", "9007199254740992")
            ),
            Some(false)
        );
    }

    /// Same-family and identity cases still DECIDE (true/false), so genuine
    /// over/under-exclusion in those would still trip the fuzzer.
    #[test]
    fn same_family_and_identity_decide() {
        assert_eq!(spec_eq(&s("s3"), &s("s2")), Some(false)); // strings compare
        assert_eq!(spec_eq(&s("s2"), &s("s2")), Some(true));
        assert_eq!(spec_eq(&iri("n0"), &s("s2")), Some(false)); // IRI vs literal: identity
        assert_eq!(spec_eq(&iri("n0"), &iri("n0")), Some(true));
        // unknown-datatype literal, same term → true (sameTerm rescues); different → error
        let my = |v: &str| {
            Term::Literal(Literal::new_typed_literal(
                v,
                NamedNode::new("http://ex/myType").unwrap(),
            ))
        };
        assert_eq!(spec_eq(&my("zzz"), &my("zzz")), Some(true));
        assert_eq!(spec_eq(&my("zzz"), &my("aaa")), None);
        assert_eq!(spec_eq(&my("zzz"), &s("zzz")), None); // cross-family (unknown vs str)
    }

    /// The W3C `sparql10/expr-equals` `!=` case (`result-eq2-2.ttl`) over `data-eq.ttl`.
    /// The bead-relevant, SPEC-UNAMBIGUOUS property — on which §17.4.1.7, the W3C
    /// reference result, and sparq's evaluator all AGREE — is that **every
    /// numeric-vs-non-numeric literal pair is a TYPE ERROR** (absent from the `!=`
    /// result): no numeric literal appears anywhere in `result-eq2-2.ttl`'s 12 rows.
    ///
    /// (The DAWG `!=` reference additionally makes the plain-string-vs-UNKNOWN-datatype
    /// corner — `"zzz" != "zzz"^^:myType` — a decided TRUE, giving 12. sparq's engine
    /// treats that specific corner as an open-world TYPE ERROR instead — a defensible
    /// reading that the *approved* manifest never exercises, since `:eq-2-2` there points
    /// at the `=` query. That corner is irrelevant to this fuzzer: the generator emits no
    /// unknown-datatype literals. This oracle deliberately mirrors sparq's engine so it
    /// never wrongly flags; we assert the agreed numeric-exclusion property below.)
    #[test]
    fn w3c_expr_equals_numeric_pairs_are_type_errors() {
        let numerics = [
            num("integer", "1"),
            num("integer", "01"),
            num("double", "1.0e0"),
            num("double", "1.0"),
            num("double", "1"),
        ];
        let non_numeric_literals = [
            Term::Literal(Literal::new_typed_literal(
                "zzz",
                NamedNode::new("http://example.org/things#myType").unwrap(),
            )),
            s("zzz"),
            s("1"),
        ];
        // Numeric vs any DIFFERENT-value numeric decides; numeric vs any non-numeric
        // literal is a TYPE ERROR (absent from BOTH `=` and `!=`), matching the W3C
        // reference which contains no numeric literal in its `!=` result.
        for a in &numerics {
            for b in &non_numeric_literals {
                assert_eq!(spec_eq(a, b), None, "{a} vs {b} must be a type error");
                assert_eq!(
                    spec_eq(b, a),
                    None,
                    "{b} vs {a} must be a type error (symmetric)"
                );
            }
        }
        // Numeric value-equality still DECIDES (all these are value 1).
        assert_eq!(
            spec_eq(&num("integer", "1"), &num("double", "1.0e0")),
            Some(true)
        );
    }

    /// End-to-end: the exact reproducing case (seed=15). sparq must equal the
    /// SPEC-correct count (2 — the two plain strings), NOT Oxigraph's lenient 8. The
    /// oracle's `spec_filter_count` must AGREE with sparq (so it is NOT flagged).
    #[test]
    fn seed15_numeric_vs_string_ne_matches_spec_not_oxigraph() {
        let ttl = r#"@prefix ex: <http://ex/> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
ex:n0 ex:val "84"^^xsd:int .
ex:n1 ex:val "15.0"^^xsd:double .
ex:n3 ex:val 71 .
ex:n4 ex:val "s3" .
ex:n5 ex:val "9007199254740992"^^xsd:integer .
ex:n6 ex:val "s1" .
ex:n11 ex:val "56"^^xsd:int .
ex:n13 ex:val 7 .
"#;
        let q = "PREFIX ex: <http://ex/>\nPREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\nSELECT ?s WHERE { ?s ex:val ?v FILTER(?v != \"s2\") }";
        let g = sparq_core::Graph::load_str(ttl, "turtle").unwrap();
        let sparq_n = sparq_engine::query(&g, q).unwrap().len();
        let store = Store::new().unwrap();
        store
            .load_from_reader(oxigraph::io::RdfFormat::Turtle, ttl.as_bytes())
            .unwrap();
        let oxi = oxi_count(&store, q).unwrap();
        let spec = spec_filter_count(ttl, q).expect("recognised equality filter");
        assert_eq!(spec, 2, "only the two plain strings survive != \"s2\"");
        assert_eq!(sparq_n, 2, "sparq is spec-correct");
        assert_eq!(oxi, 8, "oxigraph is lenient (keeps the 6 numeric rows)");
        assert_eq!(sparq_n, spec, "oracle: sparq matches spec → NOT flagged");
        assert_ne!(
            sparq_n, oxi,
            "would be a false-positive under the naive oracle"
        );
    }

    /// All-`xsd:integer` column vs a string constant (`?age != "s4"`, seed=182 class):
    /// EVERY row errors → spec count 0. sparq must return 0, not Oxigraph's full count.
    #[test]
    fn all_integer_column_vs_string_constant_is_empty() {
        let ttl =
            "@prefix ex: <http://ex/> .\nex:n0 ex:age 14 .\nex:n1 ex:age 42 .\nex:n2 ex:age 39 .\n";
        let q = "PREFIX ex: <http://ex/>\nSELECT ?s WHERE { ?s ex:age ?a FILTER(?a != \"s4\") }";
        let g = sparq_core::Graph::load_str(ttl, "turtle").unwrap();
        let sparq_n = sparq_engine::query(&g, q).unwrap().len();
        let store = Store::new().unwrap();
        store
            .load_from_reader(oxigraph::io::RdfFormat::Turtle, ttl.as_bytes())
            .unwrap();
        let spec = spec_filter_count(ttl, q).unwrap();
        assert_eq!(spec, 0);
        assert_eq!(sparq_n, 0);
        assert_eq!(oxi_count(&store, q).unwrap(), 3, "oxigraph keeps all 3");
    }

    /// Integer CONSTANT vs the mixed column (`?v != 47`, seed=1320 class): numeric rows
    /// compare numerically (decided), string/unknown rows error (dropped).
    #[test]
    fn integer_constant_vs_mixed_column() {
        let ttl = r#"@prefix ex: <http://ex/> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
ex:n0 ex:val 47 .
ex:n1 ex:val 7 .
ex:n2 ex:val "47"^^xsd:int .
ex:n3 ex:val "s1" .
ex:n4 ex:val "s2" .
"#;
        let q = "PREFIX ex: <http://ex/>\nPREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\nSELECT ?s WHERE { ?s ex:val ?v FILTER(?v != 47) }";
        let g = sparq_core::Graph::load_str(ttl, "turtle").unwrap();
        let sparq_n = sparq_engine::query(&g, q).unwrap().len();
        let store = Store::new().unwrap();
        store
            .load_from_reader(oxigraph::io::RdfFormat::Turtle, ttl.as_bytes())
            .unwrap();
        let spec = spec_filter_count(ttl, q).unwrap();
        // 47 == 47 (int) and 47 == "47"^^xsd:int → those two are FALSE for !=; 7 → TRUE;
        // "s1"/"s2" → type error (dropped). So exactly 1 row survives (the `7`).
        assert_eq!(spec, 1);
        assert_eq!(sparq_n, 1);
    }

    /// GUARD: the oracle must NOT be a blanket "trust sparq". A genuine over-exclusion
    /// on a SAME-FAMILY comparison (where the spec DOES decide) is still caught: if
    /// sparq under-counted here, `spec_filter_count` (which errs only cross-family)
    /// would disagree and the case would be flagged.
    #[test]
    fn same_family_string_filter_stays_strict() {
        let ttl = "@prefix ex: <http://ex/> .\nex:n0 ex:val \"s1\" .\nex:n1 ex:val \"s2\" .\nex:n2 ex:val \"s3\" .\n";
        let q = "PREFIX ex: <http://ex/>\nSELECT ?s WHERE { ?s ex:val ?v FILTER(?v != \"s2\") }";
        let store = Store::new().unwrap();
        store
            .load_from_reader(oxigraph::io::RdfFormat::Turtle, ttl.as_bytes())
            .unwrap();
        // Pure-string column: spec and oxigraph AGREE (2), so no leniency to absorb.
        assert_eq!(spec_filter_count(ttl, q).unwrap(), 2);
        assert_eq!(oxi_count(&store, q).unwrap(), 2);
    }

    // ── sq-j80vk: invariants of the EXPANDED generator surface ──────────────────

    fn oxi_store(ttl: &str) -> Store {
        let store = Store::new().unwrap();
        store
            .load_from_reader(oxigraph::io::RdfFormat::Turtle, ttl.as_bytes())
            .unwrap();
        store
    }

    /// The RESULT FORM each category is contracted to emit — the same dispatch `run`
    /// makes on `query_form` before choosing a comparator. Written as data rather than
    /// derived from a generated query, so a category that CHANGED form (and so changed
    /// which oracle judges it) fails `generator_invariants_hold_for_every_category`
    /// instead of silently moving to another comparator. sq-qcnn.6
    fn expected_form(cat: &str) -> Form {
        match cat {
            "ask" => Form::Ask,
            "construct" => Form::Graph,
            _ => Form::Select,
        }
    }

    /// EVERY category must emit SPARQL 1.1 that the INDEPENDENT oracle (Oxigraph)
    /// parses AND evaluates — a query only sparq understands is not a differential at
    /// all. Pinning that sparq answers it too is what keeps a category from silently
    /// degrading into an all-`skipped(unsupported)` shard that reports green while
    /// comparing nothing.
    ///
    /// Each form is checked through the entry point `run` actually uses for it: a
    /// `CONSTRUCT` is NOT evaluable through `sparq_engine::query` at all (that entry
    /// point answers `SELECT`/`ASK` only), so asking it there would report a category
    /// as broken that the fuzzer answers correctly.
    #[test]
    fn every_category_is_evaluable_by_both_engines() {
        for cat in CATEGORIES {
            for seed in 0..60u64 {
                let input = generate(seed, cat);
                let store = Oxigraph::store(&input.data, input.named).unwrap();
                let g = input
                    .dataset(sparq_core::Graph::load_str(&input.data, "turtle").unwrap())
                    .unwrap();
                let q = input.query;
                match expected_form(cat) {
                    Form::Select => {
                        oxi_count(&store, &q).unwrap_or_else(|e| {
                            panic!("category {cat} seed {seed}: oxigraph rejected\n{q}\n{e}")
                        });
                        sparq_engine::query(&g, &q).unwrap_or_else(|e| {
                            panic!("category {cat} seed {seed}: sparq rejected\n{q}\n{e}")
                        });
                    }
                    Form::Ask => {
                        sparq_engine::ask(&g, &q).unwrap_or_else(|e| {
                            panic!("category {cat} seed {seed}: sparq rejected\n{q}\n{e}")
                        });
                        assert_eq!(
                            compare_pair(&g, &store, &q),
                            Ok(Compared::AskBoolean),
                            "category {cat} seed {seed}: not compared as a boolean\n{q}"
                        );
                    }
                    Form::Graph => {
                        sparq_engine::construct_or_describe(&g, &q).unwrap_or_else(|e| {
                            panic!("category {cat} seed {seed}: sparq rejected\n{q}\n{e}")
                        });
                        assert_eq!(
                            compare_pair(&g, &store, &q),
                            Ok(Compared::GraphIsomorphic),
                            "category {cat} seed {seed}: not compared as a triple set\n{q}"
                        );
                    }
                }
            }
        }
    }

    /// NON-VACUITY: a category whose queries always return ZERO rows compares 0 to 0
    /// forever. Every category must bind rows on a healthy share of seeds. (`graph`
    /// is the deliberate floor — the harness's dataset has no named graphs, so its
    /// two bare-`GRAPH` shapes are empty BY DESIGN and only the UNION / OPTIONAL
    /// compositions bind rows.)
    ///
    /// For the non-`SELECT` forms "binds a row" is read as "the answer is not the empty
    /// one": a non-empty constructed graph, and — the strictly stronger reading, because
    /// an `ASK` has only two possible answers — an `ASK` category that produces BOTH
    /// booleans. An `ASK` shard answering `true` on every seed would agree with any
    /// oracle that also always said `true`, which is exactly the blindness sq-qcnn.5
    /// removed from the comparator and that this keeps out of the generator.
    #[test]
    fn every_category_binds_rows_on_a_healthy_share_of_seeds() {
        const SEEDS: u64 = 120;
        for cat in CATEGORIES {
            let mut non_empty = 0u64;
            let (mut asked_true, mut asked_false) = (0u64, 0u64);
            for seed in 0..SEEDS {
                let input = generate(seed, cat);
                let g = input
                    .dataset(sparq_core::Graph::load_str(&input.data, "turtle").unwrap())
                    .unwrap();
                let q = input.query;
                match expected_form(cat) {
                    Form::Select => {
                        if sparq_engine::query(&g, &q).map(|r| r.len()).unwrap_or(0) > 0 {
                            non_empty += 1;
                        }
                    }
                    Form::Ask => match sparq_engine::ask(&g, &q) {
                        Ok(true) => {
                            asked_true += 1;
                            non_empty += 1;
                        }
                        Ok(false) => asked_false += 1,
                        Err(_) => {}
                    },
                    Form::Graph => {
                        if sparq_engine::construct_or_describe(&g, &q)
                            .map(|t| t.len())
                            .unwrap_or(0)
                            > 0
                        {
                            non_empty += 1;
                        }
                    }
                }
            }
            assert!(
                non_empty * 4 >= SEEDS,
                "category {cat}: only {non_empty}/{SEEDS} seeds bind ANY row — that \
                 shard's differential is near-vacuous"
            );
            if expected_form(cat) == Form::Ask {
                assert!(
                    asked_true > 0 && asked_false > 0,
                    "category {cat}: {asked_true} true / {asked_false} false over {SEEDS} \
                     seeds — an ASK shard that never changes its answer cannot catch a \
                     comparator that always agrees"
                );
            }
        }
    }

    /// Seeds that share a stream of random numbers run into the same queries (see `case`).
    #[test]
    fn neighbouring_seeds_give_different_queries() {
        for cat in ["strfn", "bind", "typed", "aggregate", "equality", "filter"] {
            let queries: std::collections::BTreeSet<_> =
                (0..1000).map(|seed| case(seed, cat).1).collect();
            assert!(queries.len() > 300, "{cat}: {} queries", queries.len());
        }
    }

    #[test]
    fn path_seeds_exercise_nested_graph_patterns() {
        let queries: std::collections::BTreeSet<_> =
            (0..1024).map(|seed| case(seed, "path").1).collect();
        for shape in [
            "ex:q",
            "!(ex:p|^ex:q)",
            "/^(",
            ")?/",
            "?s (",
            " ?s }",
            "ex:n0",
            "ex:n3",
            "?anchor ex:p ?o",
            "?s ex:p ?anchor",
            "OPTIONAL",
            " UNION ",
            " MINUS ",
            "FILTER EXISTS",
            "{ SELECT",
            "GRAPH ?g",
            "GRAPH <http://ex/routes>",
        ] {
            assert!(queries.iter().any(|q| q.contains(shape)), "{shape}");
        }
        assert!(queries.len() > 300, "{} distinct queries", queries.len());
        assert!((0..1024).any(|seed| generate(seed, "all").query.contains("ex:q")));
    }

    /// The oracle-safety invariants documented on `gen_query`. They are what keeps
    /// each adjudicated-divergence sub-oracle (`parse_filter` / `spec_filter_count`
    /// for sq-eibog, `order_by_vars`, the sq-ai2wa bnode detector) applicable ONLY to
    /// the shapes it actually models — a category that broke one would manufacture
    /// FALSE mismatches rather than find real ones.
    #[test]
    fn generator_invariants_hold_for_every_category() {
        for cat in CATEGORIES {
            for seed in 0..300u64 {
                let (_, q) = case(seed, cat);
                if !matches!(*cat, "equality" | "filter") {
                    assert!(
                        !q.contains("!=") && !q.contains(" = "),
                        "category {cat}: an `=`/`!=` text outside equality/filter is \
                         re-derived by the sq-eibog sub-oracle, which does not model \
                         this query\n{q}"
                    );
                }
                // sq-qcnn.5: `ORDER BY` is no longer confined to the `order`
                // category — `Table::compare` derives the sort-key equivalence classes from
                // the clause itself. What must hold instead is that `order_by_vars` MODELS
                // every clause the generator emits: an unmodelled clause silently downgrades
                // the case to the order-INSENSITIVE multiset comparison, so that shape would
                // lose its ORDER oracle with no counter to show it.
                assert!(
                    order_by_vars(&q).is_some(),
                    "category {cat}: `order_by_vars` does not model this ORDER BY, so the \
                     case would silently lose its ORDER oracle\n{q}"
                );
                // sq-qcnn.6: the RESULT FORM decides which comparator judges
                // the case (`run` dispatches on `query_form` before the cardinality flow),
                // so each category must keep emitting the form `expected_form` records for
                // it. A category that drifted — an `ask` shape that came out a `SELECT`,
                // say — would be counted rather than compared as a boolean, with nothing
                // in the summary line to show it.
                assert_eq!(
                    query_form(&q),
                    expected_form(cat),
                    "category {cat}: unexpected result form\n{q}"
                );
                assert!(
                    !q.contains("_:"),
                    "category {cat}: a blank node makes the sq-ai2wa allowlist class \
                     LIVE — that needs its own adjudication first\n{q}"
                );
                if *cat == "subquery" {
                    assert!(
                        !q.contains("LIMIT"),
                        "category {cat}: a LIMIT inside a joined sub-select makes the \
                         row CHOICE arbitrary, so two conformant engines may return \
                         different (equally valid) counts\n{q}"
                    );
                }
            }
        }
    }

    /// A mention in a comment or in the other job must not count as a shard.
    #[test]
    fn every_category_has_a_nightly_shard() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../.github/workflows/differential.yml"
        );
        let wf = std::fs::read_to_string(path).expect("differential.yml readable");
        let (matrix, jena) = wf.split_once("\n  jena:\n").expect("Jena job");
        let mut expected = CATEGORIES.to_vec();
        expected.sort_unstable();
        let mut shards: Vec<_> = matrix
            .lines()
            .filter_map(|line| {
                let entry = line.trim().strip_prefix("- { name: ")?;
                let (name, rest) = entry.split_once(", category: ")?;
                let (cat, options) = rest.split_once(',')?;
                if !options.contains("mode: \"\"") {
                    return None;
                }
                assert_eq!(name, cat, "category shard name in {path}");
                Some(cat)
            })
            .collect();
        shards.sort_unstable();
        assert_eq!(shards, expected, "Oxigraph matrix in {path}");
        let (_, list) = jena
            .split_once("\n          categories=(")
            .expect("serial categories");
        let (list, _) = list.split_once(')').unwrap();
        let mut serial: Vec<_> = list.split_whitespace().collect();
        serial.sort_unstable();
        assert_eq!(serial, expected, "two-oracle categories in {path}");
    }

    /// sq-avd75: the `antijoin` category exists for ONE reason — to put rewrite (b)
    /// of the `algebra-rewrite` pass (#1735) under the nightly Oxigraph oracle. It
    /// only does that if the shapes it emits are shapes the recogniser ACTUALLY
    /// fires on: a grammar that merely *looks* like the `OPTIONAL … FILTER(!bound)`
    /// idiom but that the (deliberately conservative) pass declines would fuzz the
    /// un-rewritten path forever while reporting a green `antijoin` shard.
    ///
    /// So this asserts the split directly, on the PLAN: the three trigger shapes must
    /// reach an anti-join (`Minus` in `EXPLAIN`), and the two shapes the pass is
    /// documented to DECLINE — a theta `OPTIONAL` (its FILTER is lifted into
    /// `LeftJoin { expression: Some(…) }`, where `Minus(A, B)` is not equivalent) and
    /// an `A`/`B` pair sharing no variable — must NOT. Firing on either would be
    /// unsound, not merely unhelpful, so both directions are pinned.
    ///
    /// MUTATION GUARD: weaken a trigger shape so a firing condition fails (drop the
    /// shared `?s`, bind the `!bound` variable in A, put a FILTER in its OPTIONAL) and
    /// the `fired` half goes red; drop either decline shape and the `declined` half
    /// loses its case — assert the counts separately so neither can silently vanish.
    #[test]
    fn antijoin_category_is_the_rewrite_b_trigger() {
        let (mut fired, mut declined_theta, mut declined_disjoint) = (0u64, 0u64, 0u64);
        for seed in 0..200u64 {
            let (ttl, q) = case(seed, "antijoin");
            assert!(
                q.contains("OPTIONAL {") && q.contains("FILTER(!bound(?"),
                "seed {seed}: not the OPTIONAL+!bound idiom\n{q}"
            );
            let g = sparq_core::Graph::load_str(&ttl, "turtle").unwrap();
            let ex = sparq_engine::explain(&g, &q)
                .unwrap_or_else(|e| panic!("seed {seed}: EXPLAIN failed: {e}\n{q}"));
            // The two DECLINE shapes, by their markers: a SECOND `FILTER` (the one
            // inside the OPTIONAL — the theta shape) and the `ex:absent` subject (the
            // no-shared-variable shape).
            let theta = q.matches("FILTER").count() == 2;
            let disjoint = q.contains("ex:absent");
            if theta || disjoint {
                assert!(
                    !ex.contains("Minus"),
                    "seed {seed}: the pass must DECLINE this shape — `Minus(A, B)` is \
                     not equivalent to it\n{q}\n{ex}"
                );
                if theta {
                    declined_theta += 1;
                } else {
                    declined_disjoint += 1;
                }
            } else {
                assert!(
                    ex.contains("Minus"),
                    "seed {seed}: the trigger shape did NOT reach an anti-join, so this \
                     shard fuzzes the un-rewritten path and rewrite (b) stays \
                     oracle-less\n{q}\n{ex}"
                );
                fired += 1;
            }
        }
        assert!(fired > 0, "no seed exercised the REWRITTEN anti-join path");
        assert!(
            declined_theta > 0,
            "no seed exercised the theta DECLINE path"
        );
        assert!(
            declined_disjoint > 0,
            "no seed exercised the no-shared-variable DECLINE path"
        );
    }

    // ── sq-qcnn.6: the TYPED-LITERAL data surface ───────────────────────────────

    /// The typed columns are only worth their cost if the generator actually REACHES
    /// every datatype family the bead names. Each probe below is a distinct family (and,
    /// for the ones whose point is a specific hazard, a distinct HAZARD: the two
    /// beyond-`i128` integers that differ only in their last digit; the three doubles XSD
    /// spells specially; the boolean lexical Oxigraph rewrites on load).
    ///
    /// MUTATION GUARD: delete any arm from `gen_graph`'s typed columns — or narrow one,
    /// e.g. drop `NaN` from the double arm or the `+1` twin from the huge-integer array —
    /// and exactly that probe goes red. The probes are matched on the emitted Turtle, so
    /// they cannot be satisfied by anything but the generator emitting that literal.
    ///
    /// Each probe is a set of fragments that must ALL appear on ONE triple line — a
    /// whole-document `contains` is too weak here, because `^^xsd:date` is a PREFIX of
    /// `^^xsd:dateTime`. The `ex:day` column, whose whole point is the UNTIMEZONED forms,
    /// is not probed by substring at all: a `+00:00` timezone ends in the same `:00"` a
    /// bare dateTime does, and a `+05:30`-timezoned date ends in the same `"^^xsd:date .`
    /// a bare one does, so that column's lexicals are CLASSIFIED (below) instead.
    #[test]
    fn typed_literal_columns_cover_every_datatype_family() {
        const PROBES: &[(&str, &[&str])] = &[
            ("timezoned dateTime (Z)", &[":00Z\"^^xsd:dateTime"]),
            ("offset-timezoned dateTime", &[":00+05:30\"^^xsd:dateTime"]),
            ("negative-offset dateTime", &[":00-08:00\"^^xsd:dateTime"]),
            ("xsd:yearMonthDuration", &["\"^^xsd:yearMonthDuration"]),
            ("xsd:dayTimeDuration", &["\"^^xsd:dayTimeDuration"]),
            ("negative dayTimeDuration", &["\"-P"]),
            ("xsd:duration", &["\"^^xsd:duration ."]),
            ("boolean (canonical true)", &["ex:flag true"]),
            ("boolean (canonical false)", &["ex:flag false"]),
            ("boolean (non-canonical 1)", &["ex:flag \"1\"^^xsd:boolean"]),
            ("boolean (non-canonical 0)", &["ex:flag \"0\"^^xsd:boolean"]),
            (
                "integer beyond i128::MAX",
                &["\"170141183460469231731687303715884105728\""],
            ),
            (
                "its last-digit twin",
                &["\"170141183460469231731687303715884105729\""],
            ),
            (
                "integer beyond i128::MIN",
                &["\"-170141183460469231731687303715884105729\""],
            ),
            (
                "41-digit integer",
                &["\"99999999999999999999999999999999999999999\""],
            ),
            ("double INF", &["\"INF\"^^xsd:double"]),
            ("double -INF", &["\"-INF\"^^xsd:double"]),
            ("double NaN", &["\"NaN\"^^xsd:double"]),
            ("negative zero double", &["\"-0.0E0\"^^xsd:double"]),
            ("xsd:float", &["\"^^xsd:float"]),
        ];
        let mut seen = vec![0u64; PROBES.len()];
        for seed in 0..400u64 {
            let ttl = gen_graph(&mut Rng::new(seed));
            for (i, (_, parts)) in PROBES.iter().enumerate() {
                if ttl
                    .lines()
                    .any(|line| parts.iter().all(|p| line.contains(p)))
                {
                    seen[i] += 1;
                }
            }
        }
        for (i, (what, parts)) in PROBES.iter().enumerate() {
            assert!(
                seen[i] > 0,
                "the generator never emitted {what} ({parts:?}) in 400 seeds — that \
                 datatype family has no standing differential"
            );
        }

        // `ex:day`, classified on the LEXICAL rather than by substring. Its three arms
        // differ only in what follows the `YYYY-MM-DD` date: nothing (bare date), a
        // timezone (`Z` / `±hh:mm`), or a `T`-prefixed time (bare dateTime).
        let (mut bare_date, mut tz_date, mut bare_datetime) = (0u64, 0u64, 0u64);
        for seed in 0..400u64 {
            let ttl = gen_graph(&mut Rng::new(seed));
            for line in ttl.lines() {
                let Some(rest) = line.split_once(" ex:day \"").map(|(_, r)| r) else {
                    continue;
                };
                let lex = rest.split('"').next().expect("a closing quote");
                assert!(
                    lex.len() >= 10,
                    "an ex:day lexical starts with a date: {lex}"
                );
                match &lex[10..] {
                    "" => bare_date += 1,
                    tail if tail.starts_with('T') => bare_datetime += 1,
                    _ => tz_date += 1,
                }
            }
        }
        assert!(
            bare_date > 0,
            "no BARE (untimezoned) xsd:date was generated"
        );
        assert!(tz_date > 0, "no TIMEZONED xsd:date was generated");
        assert!(
            bare_datetime > 0,
            "no BARE (untimezoned) xsd:dateTime was generated — the untimezoned temporal \
             is exactly what `ex:day` exists for"
        );
    }

    /// The load-bearing property of the typed columns: the two engines' STORES hand back
    /// DIFFERENT lexicals for the same RDF value (Oxigraph re-canonicalises on load,
    /// sparq does not), and the answers must still compare EQUAL — by value, through
    /// `sparq-difftest`, not by string.
    ///
    /// Both halves are asserted, and the first is what stops this from being vacuous: if
    /// no case ever differed lexically the comparison would be proving nothing about
    /// canonicalisation. The mutation guard runs the other way — a changed VALUE must
    /// still fail — so "compares equal" cannot degrade into "compares everything equal".
    #[test]
    fn typed_columns_agree_by_value_despite_lexical_recanonicalisation() {
        const COLUMNS: &[&str] = &["when", "day", "dur", "flag", "huge", "dbl"];
        const SEEDS: u64 = 150;
        let mut bound = vec![0u64; COLUMNS.len()];
        let mut lexically_differed = 0u64;
        for seed in 0..SEEDS {
            let ttl = gen_graph(&mut Rng::new(seed));
            let g = sparq_core::Graph::load_str(&ttl, "turtle").unwrap();
            let store = oxi_store(&ttl);
            for (i, col) in COLUMNS.iter().enumerate() {
                let q = format!("PREFIX ex: <http://ex/>\nSELECT ?s ?v WHERE {{ ?s ex:{col} ?v }}");
                let sparq = sparq_solutions(&g, &q).expect("sparq answers the projection");
                let oxi = oxi_solutions(&store, &q).expect("oxigraph answers the projection");
                if !sparq.rows.is_empty() {
                    bound[i] += 1;
                }
                if !rdf_multiset_equal(&sparq.rows, &oxi.rows) {
                    lexically_differed += 1;
                }
                assert_eq!(
                    compare_pair(&g, &store, &q),
                    Ok(Compared::Multiset),
                    "seed {seed}: ex:{col} does not compare equal by VALUE\n{ttl}"
                );
            }
        }
        for (i, col) in COLUMNS.iter().enumerate() {
            assert!(
                bound[i] * 4 >= SEEDS,
                "ex:{col} bound rows on only {}/{SEEDS} seeds — that column is too sparse \
                 to be a standing differential",
                bound[i]
            );
        }
        assert!(
            lexically_differed > 0,
            "no generated case ever differed LEXICALLY between the two stores, so this \
             test proved nothing about value-canonicalisation"
        );
        // MUTATION GUARD: equality here is by value, not a blanket pass. Change one bound
        // VALUE and the multiset comparison must fail.
        let ttl =
            "@prefix ex: <http://ex/> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
                   ex:n0 ex:flag \"1\"^^xsd:boolean .\n";
        let g = sparq_core::Graph::load_str(ttl, "turtle").unwrap();
        let store = oxi_store(ttl);
        let q = "PREFIX ex: <http://ex/>\nSELECT ?v WHERE { ?s ex:flag ?v }";
        let sparq = sparq_solutions(&g, q).unwrap();
        let oxi = oxi_solutions(&store, q).unwrap();
        assert!(
            !rdf_multiset_equal(&sparq.rows, &oxi.rows),
            "the fixture must be one the two stores spell differently (\"1\" vs \"true\")"
        );
        assert!(multiset_equal(&sparq.rows, &oxi.rows));
        let mut wrong = sparq.rows.clone();
        wrong[0].insert(
            "v".to_string(),
            sparq_difftest::Term::Literal {
                lexical: "false".to_string(),
                datatype: "http://www.w3.org/2001/XMLSchema#boolean".to_string(),
                lang: None,
            },
        );
        assert!(
            !multiset_equal(&wrong, &oxi.rows),
            "`true` and `false` are different VALUES — the comparator must not absorb that"
        );
    }

    /// Every `GROUP_CONCAT` a generated query contains is either over a SINGLETON group or
    /// read through an order-invariant operation. The order of a group's members is left
    /// unspecified (§11), so a projected multi-member concatenation is not a function of
    /// the query — it is excluded from the generator rather than compared and hoped for.
    ///
    /// The positive half runs on a fixture that really does contain a MULTI-MEMBER group
    /// (`ex:n0` has three outgoing `ex:p` edges — `BINDING_TTL`'s chain gives every subject
    /// exactly one, which would have made the `STRLEN` case vacuous), so "the generator's
    /// shapes agree across engines" is asserted where order could have bitten.
    ///
    /// The exclusion itself is pinned STRUCTURALLY, on [`group_concat_is_order_invariant`]:
    /// the excluded raw multi-member projection must classify as unsafe, and no category
    /// may emit a query that does. Asserting instead that the excluded shape actually
    /// DISAGREES across the two engines would be asserting a nondeterminism — both engines
    /// may legitimately pick the same unspecified order — so it is not asserted here.
    #[test]
    fn group_concat_is_generated_only_in_order_independent_shapes() {
        const TTL: &str = r#"@prefix ex: <http://ex/> .
ex:n0 ex:p ex:n1 . ex:n0 ex:p ex:n2 . ex:n0 ex:p ex:n3 .
ex:n1 ex:p ex:n2 .
ex:n0 ex:age 10 . ex:n1 ex:age 20 . ex:n2 ex:age 30 .
"#;
        let g = sparq_core::Graph::load_str(TTL, "turtle").unwrap();
        let store = oxi_store(TTL);
        // Precondition: the `ex:p` grouping really is multi-member, so the `STRLEN` shape
        // below is exercising order-independence and not a one-element concatenation.
        let members = "PREFIX ex: <http://ex/>\n\
             SELECT ?s (COUNT(?o) AS ?c) WHERE { ?s ex:p ?o } GROUP BY ?s";
        let biggest = sparq_engine::query(&g, members)
            .unwrap()
            .rows
            .iter()
            .filter_map(|r| r[1].as_ref().map(|t| t.to_string()))
            .filter(|c| c.starts_with("\"3\""))
            .count();
        assert_eq!(biggest, 1, "the fixture must contain a three-member group");

        let singleton = "PREFIX ex: <http://ex/>\n\
             SELECT ?s (GROUP_CONCAT(STR(?a)) AS ?g) WHERE { ?s ex:age ?a } GROUP BY ?s";
        let strlen = "PREFIX ex: <http://ex/>\n\
             SELECT ?s (STRLEN(GROUP_CONCAT(STR(?o))) AS ?l) WHERE { ?s ex:p ?o } GROUP BY ?s";
        // Every member of a group is the age of its one subject.
        let equal = "PREFIX ex: <http://ex/>\n\
             SELECT ?s (GROUP_CONCAT(STR(?a); SEPARATOR=\"-\") AS ?r) \
             WHERE { ?s ex:age ?a . ?s ex:p ?o } GROUP BY ?s";
        for q in [singleton, strlen, equal] {
            assert_eq!(
                compare_pair(&g, &store, q),
                Ok(Compared::Multiset),
                "an order-independent GROUP_CONCAT shape must compare equal\n{q}"
            );
        }
        // The classifier is red on the shape the generator deliberately does NOT emit:
        // the same multi-member group, projected raw.
        let multi = "PREFIX ex: <http://ex/>\n\
             SELECT ?s (GROUP_CONCAT(STR(?o)) AS ?g) WHERE { ?s ex:p ?o } GROUP BY ?s";
        assert!(
            !group_concat_is_order_invariant(multi),
            "a raw multi-member GROUP_CONCAT projection must classify as order-dependent"
        );
        assert!(
            [singleton, strlen, equal]
                .into_iter()
                .all(group_concat_is_order_invariant),
            "the three emitted shapes must classify as order-invariant"
        );
        // …and no category may emit an unsafe one.
        for cat in CATEGORIES {
            for seed in 0..300u64 {
                let (_, q) = case(seed, cat);
                assert!(
                    group_concat_is_order_invariant(&q),
                    "category {cat} seed {seed}: a GROUP_CONCAT that is neither \
                     order-independent nor over a singleton group\n{q}"
                );
            }
        }
    }

    /// True when EVERY `GROUP_CONCAT` in `q` (a query may carry one in `SELECT` and another
    /// in `HAVING`) sits in a shape whose value is a function of the query rather than of
    /// the members' unspecified order: read through `STRLEN`, over the singleton `ex:age`
    /// group, or over a group whose members are all the one `ex:age` of its subject.
    /// Vacuously true for a query with no `GROUP_CONCAT` at all.
    fn group_concat_is_order_invariant(q: &str) -> bool {
        let singleton_group = q.contains("WHERE { ?s ex:age ?a } GROUP BY ?s");
        let one_age = q.contains("WHERE { ?s ex:age ?a . ?s ex:p ?o } GROUP BY ?s");
        q.match_indices("GROUP_CONCAT").all(|(i, _)| {
            singleton_group
                || (one_age && q[i..].starts_with("GROUP_CONCAT(STR(?a);"))
                || q[..i].ends_with("STRLEN(")
        })
    }

    // The value-level differential (sq-qcnn.5).

    /// A graph with chains (`ex:p`), a value column and names — enough for the
    /// path / aggregate / subquery / values / bind shapes to bind real rows.
    ///
    /// sq-qcnn.6: it also carries at least one literal from each typed family the
    /// generator emits, including the lexicals Oxigraph re-canonicalises on load
    /// (`"1"^^xsd:boolean`, `"1.5E3"^^xsd:double`) and the specials, so the `typed`
    /// category is value-compared against real rows here rather than against an
    /// accidentally-empty answer.
    const BINDING_TTL: &str = r#"@prefix ex: <http://ex/> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
ex:n0 ex:p ex:n1 . ex:n0 ex:age 10 . ex:n0 ex:name "nm0" .
ex:n1 ex:p ex:n2 . ex:n1 ex:age 20 . ex:n1 ex:name "nm1" .
ex:n2 ex:p ex:n3 . ex:n2 ex:age 30 . ex:n2 ex:name "nm2" .
ex:n3 ex:age 40 . ex:n3 ex:name "nm3" .
ex:n0 ex:when "2024-03-05T12:30:00Z"^^xsd:dateTime .
ex:n1 ex:when "2011-07-02T01:02:00+05:30"^^xsd:dateTime .
ex:n0 ex:day "2024-03-05"^^xsd:date .
ex:n1 ex:day "2019-11-30T23:59:00"^^xsd:dateTime .
ex:n0 ex:dur "P1Y2M"^^xsd:yearMonthDuration .
ex:n1 ex:dur "P3DT4H"^^xsd:dayTimeDuration .
ex:n2 ex:dur "P1Y2M3DT4H"^^xsd:duration .
ex:n0 ex:flag true . ex:n1 ex:flag "0"^^xsd:boolean . ex:n2 ex:flag "1"^^xsd:boolean .
ex:n0 ex:huge "170141183460469231731687303715884105728"^^xsd:integer .
ex:n1 ex:huge "170141183460469231731687303715884105729"^^xsd:integer .
ex:n0 ex:dbl "INF"^^xsd:double . ex:n1 ex:dbl "-INF"^^xsd:double .
ex:n2 ex:dbl "NaN"^^xsd:double . ex:n3 ex:dbl "1.5E3"^^xsd:double .
"#;

    fn binding_case(q: &str) -> (Solutions, Solutions) {
        let g = sparq_core::Graph::load_str(BINDING_TTL, "turtle").unwrap();
        let store = oxi_store(BINDING_TTL);
        (
            sparq_solutions(&g, q).expect("sparq solutions").rows,
            oxi_solutions(&store, q).expect("oxigraph solutions").rows,
        )
    }

    /// One neutral solution, from `(variable, N-Triples-ish term)` pairs.
    fn nsol(pairs: &[(&str, Term)]) -> Solution {
        neutral_solution(pairs.iter().map(|(v, t)| (*v, t)))
    }
    fn nint(v: &str) -> Term {
        Term::Literal(Literal::new_typed_literal(v, xsd("integer")))
    }
    fn niri(local: &str) -> Term {
        Term::NamedNode(NamedNode::new(format!("http://ex/{local}")).unwrap())
    }

    /// MUTATION PROOF that the oracle is not vacuous: a bare `COUNT(*)` returns ONE
    /// row whatever the count is, so the cardinality differential cannot see a wrong
    /// count at all. Perturbing only the VALUE — same row, same variable, same
    /// cardinality — must make the comparator fail. Were the cross-check still
    /// count-only, this assertion would not hold.
    #[test]
    fn same_cardinality_wrong_aggregate_value_is_caught() {
        let q = "PREFIX ex: <http://ex/>\nSELECT (COUNT(*) AS ?c) WHERE { ?s ex:age ?a }";
        let (sparq, oxi) = binding_case(q);
        assert_eq!(sparq.len(), 1, "a bare aggregate is always exactly one row");
        assert!(
            multiset_equal(&sparq, &oxi),
            "both engines agree on the real answer"
        );

        // sparq "returns" 3 where the fixture's answer is 4 — one row either way.
        let wrong = vec![nsol(&[("c", nint("3"))])];
        assert!(
            !multiset_equal(&wrong, &sparq),
            "the mutation must change the VALUE"
        );
        assert_eq!(
            wrong.len(),
            sparq.len(),
            "the mutation preserves cardinality"
        );
        assert!(
            !multiset_equal(&wrong, &oxi),
            "a wrong aggregate VALUE at the right cardinality must fail the oracle"
        );
    }

    /// The same mutation proof for a BINDING rather than an aggregate: a property path
    /// that lands on the wrong endpoint keeps the row count and changes only `?o`.
    #[test]
    fn same_cardinality_wrong_path_endpoint_is_caught() {
        let q = "PREFIX ex: <http://ex/>\nSELECT * WHERE { ?s ex:p/ex:p ?o }";
        let (sparq, oxi) = binding_case(q);
        assert!(!sparq.is_empty(), "the fixture must bind rows");
        assert!(
            multiset_equal(&sparq, &oxi),
            "both engines agree on the real answer"
        );

        // Redirect one endpoint to a node that IS in the graph (so only the VALUE is
        // wrong, not the shape of the answer).
        let mut wrong = sparq.clone();
        let redirected = niri("n0");
        assert_ne!(
            canonical_key(wrong[0].get("o").expect("?o is projected")),
            canonical_key(&neutral_term(&redirected)),
            "the mutation must change the VALUE"
        );
        wrong[0].insert("o".to_string(), neutral_term(&redirected));
        assert_eq!(
            wrong.len(),
            sparq.len(),
            "the mutation preserves cardinality"
        );
        assert!(
            !multiset_equal(&wrong, &oxi),
            "a wrong path ENDPOINT at the right cardinality must fail the oracle"
        );
    }

    /// SPARQL is bag semantics: same cardinality, same DISTINCT rows, different
    /// multiplicities is still a wrong answer, so the comparator must not degrade
    /// into set comparison.
    #[test]
    fn duplicate_multiplicity_is_significant() {
        let row = |local: &str| nsol(&[("x", niri(local))]);
        let a = vec![row("n0"), row("n0"), row("n1")];
        let b = vec![row("n0"), row("n1"), row("n1")];
        assert_eq!(a.len(), b.len());
        assert!(!multiset_equal(&a, &b));
        // ...and the repro diff names a row unique to each side rather than shrugging.
        let table = |rows| Table {
            vars: vec!["x".into()],
            rows,
        };
        let detail = table(a).compare(&table(b), &[], false).unwrap_err();
        assert!(detail.contains("only on left"), "{detail}");
        assert!(detail.contains("only on right"), "{detail}");
    }

    /// `order_by_vars` must MODEL exactly the clause shapes the generator emits — plain
    /// variables, `ASC(…)`, `DESC(…)`, in key order — and DECLINE (return `None`) anything
    /// else, because a guessed sort key that is FINER than the query's would manufacture
    /// false mismatches on legitimately-permuted tie runs.
    #[test]
    fn order_by_vars_models_the_generated_clauses_and_declines_the_rest() {
        let q = |suffix: &str| format!("SELECT ?a ?o WHERE {{ ?s ex:age ?a }} {suffix}");
        assert_eq!(order_by_vars(&q("")).unwrap(), Vec::<String>::new());
        assert_eq!(order_by_vars(&q("ORDER BY ?a")).unwrap(), vec!["a"]);
        assert_eq!(order_by_vars(&q("ORDER BY DESC(?a)")).unwrap(), vec!["a"]);
        assert_eq!(order_by_vars(&q("ORDER BY ASC(?a)")).unwrap(), vec!["a"]);
        // Key ORDER is significant and preserved; modifiers after the clause are excluded.
        assert_eq!(
            order_by_vars(&q("ORDER BY ?o DESC(?a) LIMIT 3 OFFSET 1")).unwrap(),
            vec!["o", "a"]
        );
        assert_eq!(
            order_by_vars(&q("ORDER BY ?a ?o OFFSET 2")).unwrap(),
            vec!["a", "o"]
        );
        // Unmodelled: an expression, a function call, a bare constant.
        assert!(order_by_vars(&q("ORDER BY (?a + 1)")).is_none());
        assert!(order_by_vars(&q("ORDER BY STRLEN(STR(?o))")).is_none());
        assert!(order_by_vars(&q("ORDER BY 3")).is_none());
    }

    /// PREMISE-CORRECTION #2 of `research/differential-testing-value-level.md`, as a mutation
    /// guard. `ORDER BY` is a PARTIAL order: two conformant engines may permute rows that are
    /// tied on every sort key, so element-for-element sequence equality — what the previous
    /// `check_ordered` demanded — is WRONG in general and would flag a spurious mismatch.
    /// `order_by_equal` must accept a within-tie-run permutation and still reject a CROSS-run
    /// reordering (a real order violation) and a changed VALUE.
    #[test]
    fn order_by_compares_up_to_within_tie_run_permutation() {
        let row = |a: &str, o: &str| nsol(&[("a", nint(a)), ("o", niri(o))]);
        let sparq = vec![row("10", "n1"), row("10", "n2"), row("20", "n3")];
        // Tied on ?a=10, ?o permuted: EQUAL (this is the case the old check would have failed).
        let oxi = vec![row("10", "n2"), row("10", "n1"), row("20", "n3")];
        assert!(order_by_equal(&sparq, &oxi, &["a"]));
        // Cross-run reordering: a genuine ORDER violation.
        let reordered = vec![row("20", "n3"), row("10", "n1"), row("10", "n2")];
        assert!(!order_by_equal(&sparq, &reordered, &["a"]));
        // A changed VALUE inside a tie run is still caught (the run must match as a multiset).
        let wrong_value = vec![row("10", "n1"), row("10", "n9"), row("20", "n3")];
        assert!(!order_by_equal(&sparq, &wrong_value, &["a"]));
        // With the sort key made TOTAL, the comparison is exact sequence equality: the very
        // same permutation that was legal above is now a mismatch.
        assert!(!order_by_equal(&sparq, &oxi, &["a", "o"]));
        assert!(order_by_equal(&sparq, &sparq, &["a", "o"]));
        // The repro message names the sort key and the first differing row.
        let table = |rows| Table {
            vars: vec!["a".into(), "o".into()],
            rows,
        };
        let detail = table(sparq)
            .compare(&table(reordered), &["a".into()], false)
            .unwrap_err();
        assert!(
            detail.contains("first differing sort key at row 0"),
            "{detail}"
        );
    }

    /// End-to-end on both `order` shapes over a real pair of engines: the total-sort-key shape
    /// and the SUBSET-sort-key shape must BOTH be compared (not skipped), and the subset shape
    /// must actually contain tie runs — otherwise the equivalence-class path is nominal.
    #[test]
    fn both_order_shapes_are_value_compared_and_the_subset_shape_has_ties() {
        let g = sparq_core::Graph::load_str(BINDING_TTL, "turtle").unwrap();
        let store = oxi_store(BINDING_TTL);
        // Total sort key over the projection (+ LIMIT): compared, and windowed.
        let total = "PREFIX ex: <http://ex/>\nSELECT ?a WHERE { ?s ex:age ?a } ORDER BY ?a LIMIT 2";
        assert_eq!(compare_pair(&g, &store, total), Ok(Compared::Ordered));
        // Subset sort key: `?o` is projected but NOT sorted on, so tie runs on `?a` may
        // permute their `?o` across engines. This fixture happens to give each subject one
        // `ex:p` edge (hence no ties), so the presence of real tie runs is asserted below on
        // the generator's own random graphs, where a subject can have several edges.
        let subset =
            "PREFIX ex: <http://ex/>\nSELECT ?a ?o WHERE { ?s ex:age ?a . ?s ex:p ?o } ORDER BY ?a";
        assert_eq!(compare_pair(&g, &store, subset), Ok(Compared::Ordered));

        // The GENERATOR's `order` category must produce both shapes, and the subset one must
        // exhibit a real tie run (two rows sharing a sort key) on a healthy share of seeds.
        let (mut total_shapes, mut subset_shapes, mut with_ties) = (0u64, 0u64, 0u64);
        for seed in 0..120u64 {
            let (ttl, q) = case(seed, "order");
            if q.contains("?o") {
                subset_shapes += 1;
                let g = sparq_core::Graph::load_str(&ttl, "turtle").unwrap();
                let rows = sparq_solutions(&g, &q)
                    .expect("sparq answers the order shape")
                    .rows;
                let keys: Vec<Option<String>> =
                    rows.iter().map(|r| r.get("a").map(canonical_key)).collect();
                if keys.windows(2).any(|w| w[0] == w[1]) {
                    with_ties += 1;
                }
            } else {
                total_shapes += 1;
            }
        }
        assert!(
            total_shapes > 0,
            "the total-sort-key shape is never generated"
        );
        assert!(
            subset_shapes > 0,
            "the subset-sort-key shape is never generated"
        );
        assert!(
            with_ties * 4 >= subset_shapes,
            "only {with_ties}/{subset_shapes} subset-sort seeds contain a TIE RUN — the \
             sort-key-equivalence-class path is barely exercised"
        );
    }

    /// `LIMIT` policy (§2.2 of the design record), both halves. The BARE window is
    /// cardinality-only and lands in the COUNTED row-choice bucket; the same window WITH a
    /// total tiebreaker is fully value-compared. The generator must emit both.
    #[test]
    fn a_limit_window_is_value_compared_only_with_a_total_tiebreaker() {
        let g = sparq_core::Graph::load_str(BINDING_TTL, "turtle").unwrap();
        let store = oxi_store(BINDING_TTL);
        let bare = "PREFIX ex: <http://ex/>\nSELECT * WHERE { ?s ex:p ?o . ?o ex:age ?a } \
                    LIMIT 2 OFFSET 1";
        assert_eq!(
            compare_pair(&g, &store, bare),
            Ok(Compared::SkippedRowChoice),
            "without a total order the surviving rows are not a function of the query"
        );
        let tiebroken = "PREFIX ex: <http://ex/>\nSELECT * WHERE { ?s ex:p ?o . ?o ex:age ?a } \
                         ORDER BY ?s ?o ?a LIMIT 2 OFFSET 1";
        assert_eq!(
            compare_pair(&g, &store, tiebroken),
            Ok(Compared::Ordered),
            "a total tiebreaker determines the window, so the VALUES are comparable"
        );
        // A NON-total order plus a window stays a row-choice skip (the tie run could straddle
        // the window boundary), which is what makes the tiebreaker load-bearing rather than
        // decorative.
        let partial = "PREFIX ex: <http://ex/>\nSELECT * WHERE { ?s ex:p ?o . ?o ex:age ?a } \
                       ORDER BY ?a LIMIT 2";
        assert_eq!(
            compare_pair(&g, &store, partial),
            Ok(Compared::SkippedRowChoice)
        );
        // The generator emits BOTH shapes for the `limit` category.
        let (mut bare_n, mut tiebroken_n) = (0u64, 0u64);
        for seed in 0..120u64 {
            let (_, q) = case(seed, "limit");
            if q.contains("ORDER BY") {
                tiebroken_n += 1;
            } else {
                bare_n += 1;
            }
        }
        assert!(
            bare_n > 0,
            "the bare early-termination window is never generated"
        );
        assert!(
            tiebroken_n > 0,
            "the total-tiebreaker window is never generated, so no LIMIT shape is ever \
             value-checked"
        );
    }

    /// A window's TOTALITY must be read off the result HEADER, never off the
    /// bindings of the ALREADY-SLICED rows.
    ///
    /// A projected variable unbound in every SURVIVING row has vanished from those rows — even
    /// though it may have been bound, to a different value, on a tied candidate row the window
    /// chose against. Reading coverage off the sliced rows loses it, calls the sort key TOTAL
    /// over a projection it does not cover, and value-compares a window whose row choice
    /// SPARQL leaves to the implementation.
    ///
    /// Both halves are asserted: the hand-built pair states that hazard exactly (a surviving
    /// row that dropped the discriminator beside a tied candidate that kept it), and the
    /// end-to-end fixture then pins the classification `Table::compare` actually reaches, on a
    /// real pair of engines, for a query whose surviving rows leave `?o` unbound.
    #[test]
    fn window_totality_comes_from_the_header_not_the_sliced_rows() {
        // The exact hazard, stated on the two views of one answer: a `SELECT ?a ?o` whose
        // surviving row binds only `?a`, next to a tied candidate row binding `?o` that the
        // window could equally well have kept.
        let header = || vec!["a".to_string(), "o".to_string()];
        let survivor = Answer {
            vars: header(),
            rows: vec![nsol(&[("a", nint("7"))])],
        };
        let tied_candidate = Answer {
            vars: header(),
            rows: vec![nsol(&[("a", nint("7")), ("o", niri("m2"))])],
        };
        assert_eq!(survivor.rows[0].len(), 1);
        assert_eq!(tied_candidate.rows[0].len(), 2);
        assert_eq!(
            survivor.compare(&tied_candidate, &["a".into()], true),
            Ok(Compared::SkippedRowChoice)
        );

        // End to end. Both candidate rows tie on `?a`; `?o` is projected and unbound in every
        // surviving row, so the window must land in the COUNTED row-choice bucket.
        let ttl = "@prefix ex: <http://ex/> .\nex:m0 ex:age 7 .\nex:m1 ex:age 7 .\n";
        let g = sparq_core::Graph::load_str(ttl, "turtle").unwrap();
        let store = oxi_store(ttl);
        let windowed = "PREFIX ex: <http://ex/>\nSELECT ?a ?o \
                        WHERE { ?s ex:age ?a OPTIONAL { ?s ex:p ?o } } ORDER BY ?a LIMIT 1";
        // Precondition: nothing in the compared rows records that `?o` was projected at all,
        // so a bound-pair coverage set would have called `ORDER BY ?a` total here.
        for answer in [
            sparq_solutions(&g, windowed).expect("sparq answers"),
            oxi_solutions(&store, windowed).expect("oxigraph answers"),
        ] {
            assert!(answer.vars.contains(&"o".to_string()), "`?o` is projected");
            assert!(
                answer.rows.iter().all(|r| !r.contains_key("o")),
                "no surviving row binds `?o`"
            );
        }
        assert_eq!(
            compare_pair(&g, &store, windowed),
            Ok(Compared::SkippedRowChoice),
            "the sort key does not cover the projection, so the row choice is arbitrary"
        );
        // The rule bites ONLY on the window: drop `LIMIT` and the same query is still fully
        // value-compared, so this is not a blanket skip.
        let unwindowed = "PREFIX ex: <http://ex/>\nSELECT ?a ?o \
                          WHERE { ?s ex:age ?a OPTIONAL { ?s ex:p ?o } } ORDER BY ?a";
        assert_eq!(compare_pair(&g, &store, unwindowed), Ok(Compared::Ordered));
    }

    /// #5038: a bnode-bearing `ORDER BY` answer is compared up to isomorphism AND in order. A
    /// pure reordering of the sort key used to pass, because RDFC-1.0 canonicalisation
    /// discards row order.
    #[test]
    fn an_ordered_bnode_answer_has_its_order_checked() {
        let row = |b: &str, a: &str| {
            nsol(&[
                ("s", Term::BlankNode(oxrdf::BlankNode::new_unchecked(b))),
                ("a", nint(a)),
            ])
        };
        let answer = |rows| Answer {
            vars: vec!["s".to_string(), "a".to_string()],
            rows,
        };
        let sparq = answer(vec![row("x", "1"), row("y", "2")]);
        let q = "SELECT ?s ?a WHERE { ?s <http://ex/age> ?a } ORDER BY ?a";
        // Relabelled blank nodes, same order: a pass.
        let relabelled = answer(vec![row("p", "1"), row("q", "2")]);
        assert_eq!(
            compare_answers(&sparq, &relabelled, q),
            Ok(Compared::Isomorphic)
        );
        // Same table, rows swapped: isomorphic, but out of ORDER BY order.
        let swapped = answer(vec![row("q", "2"), row("p", "1")]);
        assert!(solutions_isomorphic(&sparq.rows, &swapped.rows).unwrap());
        assert!(
            compare_answers(&sparq, &swapped, q).is_err(),
            "a reordering must not pass"
        );
        // Without ORDER BY the order is free.
        let unordered = "SELECT ?s ?a WHERE { ?s <http://ex/age> ?a }";
        assert_eq!(
            compare_answers(&sparq, &swapped, unordered),
            Ok(Compared::Isomorphic)
        );
        // Two blank-node sort keys tie: their relative order is undefined in SPARQL.
        let by_s = "SELECT ?s ?a WHERE { ?s <http://ex/age> ?a } ORDER BY ?s";
        assert_eq!(
            compare_answers(&sparq, &swapped, by_s),
            Ok(Compared::Isomorphic)
        );
        // ...and a later key does not order rows whose distinct blank-node keys tie.
        let by_s_a = "SELECT ?s ?a WHERE { ?s <http://ex/age> ?a } ORDER BY ?s ?a";
        assert_eq!(
            compare_answers(&sparq, &swapped, by_s_a),
            Ok(Compared::Isomorphic)
        );
        // A key BEFORE the blank-node key is still checked.
        let by_a_s = "SELECT ?s ?a WHERE { ?s <http://ex/age> ?a } ORDER BY ?a ?s";
        assert!(compare_answers(&sparq, &swapped, by_a_s).is_err());
        // A repeated earlier key keeps its value after the blank-node key.
        let by_a_s_a = "SELECT ?s ?a WHERE { ?s <http://ex/age> ?a } ORDER BY ?a ?s ?a";
        assert!(compare_answers(&sparq, &swapped, by_a_s_a).is_err());
    }

    /// A HEADER-only disagreement is a MISMATCH, not a pass and not a skip.
    ///
    /// A projected-but-unbound variable exists ONLY in the result header — `rows` records bound
    /// pairs — so an engine that omits (or invents) a projected variable can produce row maps
    /// identical to the other engine's. Every comparator downstream of the header sees only
    /// those rows: the multiset and `ORDER BY` paths would return a passing verdict, and the
    /// window path would return the `skipped(row-choice)` bucket. All three read as "no defect
    /// here", so the headers must be compared BEFORE any of them.
    ///
    /// The mutation is stated directly: one `Answer` drops `?o` from its header while both row
    /// maps stay byte-identical.
    #[test]
    fn a_header_only_projection_difference_is_a_mismatch() {
        // `?o` is projected; no row binds it (the `OPTIONAL` never matched). The rows below are
        // therefore identical on both sides — the header is the ONLY difference.
        let rows = || vec![nsol(&[("a", nint("7"))]), nsol(&[("a", nint("7"))])];
        let full = Answer {
            vars: vec!["a".to_string(), "o".to_string()],
            rows: rows(),
        };
        let dropped = Answer {
            vars: vec!["a".to_string()],
            rows: rows(),
        };
        assert!(
            multiset_equal(&full.rows, &dropped.rows),
            "premise: the ROWS agree, so only a header comparison can see this defect"
        );

        let where_ = "WHERE { ?s ex:age ?a OPTIONAL { ?s ex:p ?o } }";
        for (path, q) in [
            ("multiset", format!("SELECT ?a ?o {where_}")),
            ("ordered", format!("SELECT ?a ?o {where_} ORDER BY ?a")),
            // Without the header check this one reaches `skipped(row-choice)` — a COUNTED
            // non-testable case, which is exactly as wrong as a pass.
            (
                "window",
                format!("SELECT ?a ?o {where_} ORDER BY ?a LIMIT 1"),
            ),
        ] {
            for (a, b) in [(&full, &dropped), (&dropped, &full)] {
                let err = compare_answers(a, b, &q).expect_err(&format!(
                    "{path}: a dropped projected variable must not pass"
                ));
                assert!(err.contains("result HEADER differs"), "{path}: {err}");
                assert!(
                    err.contains("\"o\""),
                    "{path}: the repro must name the dropped variable: {err}"
                );
            }
        }

        // Not a blanket `Err`: agreeing headers over the same rows still compare normally, and
        // projection ORDER alone is not a mismatch (`SELECT *` leaves it implementation-defined,
        // and the compared row maps are keyed by variable name).
        let permuted = Answer {
            vars: vec!["o".to_string(), "a".to_string()],
            rows: rows(),
        };
        for other in [&full, &permuted] {
            assert_eq!(
                compare_answers(&full, other, &format!("SELECT ?a ?o {where_}")),
                Ok(Compared::Multiset)
            );
        }
    }

    /// The value-level oracle must actually RUN on every category rather than skip it — a
    /// comparator that returned `SkippedRowChoice` for everything would be a silently green
    /// differential. This is the per-category counterpart of `run`'s value-vacuity guard.
    #[test]
    fn every_category_is_value_compared() {
        use super::triage::{assess, Verdict};
        let allow = review::DivergenceAllowlist::load().unwrap();
        let g = sparq_core::Graph::load_str(BINDING_TTL, "turtle").unwrap();
        let store = oxi_store(BINDING_TTL);
        for cat in CATEGORIES {
            let mut compared = 0;
            for seed in 0..60u64 {
                // Keep all the original query shapes on the typed fixture. Random
                // paths additionally run with their own edges and graph scope.
                let (_, category, mut rng) = inputs(seed, cat);
                let q = gen_query(&mut rng, category);
                let native = sparq_answer(&g, &q).unwrap();
                let oxi = Oxigraph::query(&store, &q).unwrap();
                let (pairs, verdict) =
                    assess(&allow, BINDING_TTL, &q, &native, &[("oxigraph", &oxi)]);
                match (expected_form(cat), verdict) {
                    (Form::Ask, Verdict::Agree(Compared::AskBoolean))
                    | (Form::Graph, Verdict::Agree(Compared::GraphIsomorphic))
                    | (Form::Select, Verdict::Agree(Compared::Multiset | Compared::Ordered)) => {
                        compared += 1;
                    }
                    (Form::Select, Verdict::Agree(Compared::SkippedRowChoice))
                    | (Form::Select, Verdict::Reviewed(review::Review { correct: true, .. })) => {}
                    (_, other) => panic!("category {cat} seed {seed}: {other:?} {pairs:?}\n{q}"),
                }
            }
            assert!(
                compared > 0,
                "category {cat}: NOTHING was value-compared — the value-level differential \
                 is vacuous for that shard"
            );
        }
    }

    /// sq-qcnn.5: a blank-node answer is no longer routed to a bare triage bucket —
    /// it is COMPARED, up to blank-node ISOMORPHISM (RDFC-1.0 canonical labelling via
    /// `sparq-difftest`), because bnode labels are engine-local and only a bijection is well
    /// defined. Both directions are pinned: agreeing answers with DIFFERENT labels must
    /// compare equal, and a genuinely different answer must still fail.
    #[test]
    fn a_blank_node_answer_is_compared_up_to_isomorphism() {
        // The generator is bnode-free, so this shape is written by hand: `_:b` is a real
        // blank node in BOTH engines' answers, with engine-local labels.
        let ttl = "@prefix ex: <http://ex/> .\n_:b ex:age 5 .\nex:n0 ex:age 6 .\n";
        let g = sparq_core::Graph::load_str(ttl, "turtle").unwrap();
        let store = oxi_store(ttl);
        let bnode_q = "PREFIX ex: <http://ex/>\nSELECT ?s ?a WHERE { ?s ex:age ?a }";
        // Precondition: both engines really do bind a blank node here, so the assertion
        // below is about the routing and not about an accidentally-empty answer.
        let sparq = sparq_solutions(&g, bnode_q).unwrap().rows;
        let oxi = oxi_solutions(&store, bnode_q).unwrap().rows;
        assert!(solutions_have_blank_nodes(&sparq));
        assert!(solutions_have_blank_nodes(&oxi));
        assert_eq!(
            compare_pair(&g, &store, bnode_q),
            Ok(Compared::Isomorphic),
            "a bnode answer must be COMPARED up to a bijection, not merely counted"
        );
        // MUTATION GUARD: isomorphism is not a blanket pass. Change the bnode row's VALUE and
        // no bijection can match the two tables any more.
        let mut wrong = sparq.clone();
        let row = wrong
            .iter_mut()
            .find(|r| matches!(r.get("s"), Some(sparq_difftest::Term::Blank(_))))
            .expect("one row binds the blank node");
        row.insert("a".to_string(), neutral_term(&nint("99")));
        assert_eq!(
            solutions_isomorphic(&wrong, &oxi),
            Ok(false),
            "a wrong value on the blank-node row must NOT be absorbed by relabelling"
        );

        // A ground answer over the same graph is compared as a plain multiset — so the
        // isomorphism path is reached by the blank node, not by anything else about the case.
        let ground_q = "PREFIX ex: <http://ex/>\nSELECT ?a WHERE { ex:n0 ex:age ?a }";
        assert_eq!(compare_pair(&g, &store, ground_q), Ok(Compared::Multiset));
        // ...and a bare `LIMIT` still lands in the DISTINCT row-choice bucket.
        let limit_q = "PREFIX ex: <http://ex/>\nSELECT ?a WHERE { ?s ex:age ?a } LIMIT 1";
        assert_eq!(
            compare_pair(&g, &store, limit_q),
            Ok(Compared::SkippedRowChoice)
        );
    }

    /// `query_form` must route each result form to the comparator that is sound for it. A
    /// misclassified `ASK` would be counted instead of compared, which is the exact blindness
    /// this bead removes.
    #[test]
    fn query_form_classifies_every_result_form() {
        let pfx = "PREFIX ex: <http://ex/>\n";
        assert_eq!(
            query_form(&format!("{pfx}SELECT * WHERE {{ ?s ?p ?o }}")),
            Form::Select
        );
        assert_eq!(
            query_form(&format!("{pfx}ASK WHERE {{ ?s ex:age ?a }}")),
            Form::Ask
        );
        assert_eq!(
            query_form(&format!(
                "{pfx}CONSTRUCT {{ ?s ex:age ?a }} WHERE {{ ?s ex:age ?a }}"
            )),
            Form::Graph
        );
        assert_eq!(query_form(&format!("{pfx}DESCRIBE ex:n0")), Form::Graph);
        // A sub-SELECT sits inside the outer form's line, so the OUTER keyword wins.
        assert_eq!(
            query_form(&format!(
                "{pfx}ASK WHERE {{ {{ SELECT ?s WHERE {{ ?s ex:age ?a }} }} }}"
            )),
            Form::Ask
        );
    }

    /// `ASK` was DOUBLY blind under the old cardinality oracle: `oxi_count` mapped
    /// `Boolean(_)` to `1`, so `ASK` false and `ASK` true were indistinguishable. Pinned two
    /// ways — the boolean comparison decides both answers, and `oxi_count` now REFUSES the
    /// form rather than quietly returning a count.
    #[test]
    fn ask_is_compared_by_its_boolean_not_a_count() {
        let g = sparq_core::Graph::load_str(BINDING_TTL, "turtle").unwrap();
        let store = oxi_store(BINDING_TTL);
        let yes = "PREFIX ex: <http://ex/>\nASK WHERE { ?s ex:age ?a }";
        let no = "PREFIX ex: <http://ex/>\nASK WHERE { ?s ex:missing ?a }";
        // Both engines agree, and they agree on DIFFERENT booleans for the two queries.
        assert!(sparq_engine::ask(&g, yes).unwrap());
        assert!(!sparq_engine::ask(&g, no).unwrap());
        assert_eq!(compare_pair(&g, &store, yes), Ok(Compared::AskBoolean));
        assert_eq!(compare_pair(&g, &store, no), Ok(Compared::AskBoolean));
        // MUTATION GUARD on the blindness itself: a count-based oracle cannot tell these two
        // apart, so it must not be reachable. `oxi_count` refuses the form.
        assert!(
            oxi_count(&store, yes).is_err(),
            "an ASK must never be reduced to a count (that made false look like true)"
        );
        assert!(oxi_count(&store, no).is_err());
    }

    /// `CONSTRUCT` was triple-COUNT-only, which cannot see a graph landing on the WRONG
    /// triples. It is now compared as a canonical triple SET (up to blank-node isomorphism).
    /// The mutation is deliberately count-preserving so only the set comparison can catch it.
    #[test]
    fn construct_is_compared_by_its_triple_set_not_a_count() {
        let g = sparq_core::Graph::load_str(BINDING_TTL, "turtle").unwrap();
        let store = oxi_store(BINDING_TTL);
        let q = "PREFIX ex: <http://ex/>\n\
                 CONSTRUCT { ?s ex:age ?a } WHERE { ?s ex:age ?a }";
        assert_eq!(
            compare_pair(&g, &store, q),
            Ok(Compared::GraphIsomorphic),
            "both engines construct the same graph"
        );
        assert!(
            oxi_count(&store, q).is_err(),
            "a graph result must never be reduced to a triple count"
        );

        // MUTATION GUARD: swap one object for another that is already in the graph. The triple
        // COUNT is unchanged, so only the SET comparison can see it.
        let truth: Vec<[sparq_difftest::Term; 3]> = sparq_engine::construct_or_describe(&g, q)
            .unwrap()
            .iter()
            .map(neutral_triple)
            .collect();
        assert!(!truth.is_empty(), "the fixture must construct triples");
        let mut wrong = truth.clone();
        wrong[0][2] = neutral_term(&nint("999"));
        assert_eq!(
            wrong.len(),
            truth.len(),
            "the mutation preserves the triple COUNT"
        );
        assert_eq!(
            graph_isomorphic(&wrong, &truth),
            Ok(false),
            "a wrong constructed TRIPLE at the right count must fail the oracle"
        );
    }

    /// Non-equality shapes are not recognised → the strict Oxigraph differential is
    /// kept (`spec_filter_count` returns `None`), so ordering / join / range-pruning
    /// bugs are unaffected by this fix.
    #[test]
    fn non_equality_shapes_keep_strict_differential() {
        let data = "@prefix ex: <http://ex/> .\nex:n0 ex:age 5 .\n";
        assert!(spec_filter_count(
            data,
            "PREFIX ex: <http://ex/>\nSELECT * WHERE { ?s ex:age ?a FILTER(?a > 3) }"
        )
        .is_none());
        assert!(spec_filter_count(
            data,
            "PREFIX ex: <http://ex/>\nSELECT * WHERE { ?s ex:age ?a }"
        )
        .is_none());
    }
}
