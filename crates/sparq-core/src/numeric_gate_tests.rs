//! The numeric gates are known without a scan on every construction route, and always equal
//! a brute-force pass over the dictionary.

use super::*;

const HUGE: &str = "340282366920938463463374607431768211456001";

/// A literal's lexical form and XSD datatype name.
type Object = (&'static str, &'static str);

/// Object literals grouped by the gate they set.
const PLAIN: [Object; 16] = [
    ("1.5", "decimal"),
    ("-7", "integer"),
    ("9007199254740993", "integer"),
    ("127", "byte"),
    ("1200", "byte"),
    (" 1 ", "integer"),
    ("1.0", "integer"),
    ("abc", "decimal"),
    ("-3", "unsignedInt"),
    ("NaN", "float"),
    ("inf", "float"),
    ("NaN", "double"),
    ("INF", "double"),
    ("1.000000000000000001", "double"),
    ("1.000000000000000001", "string"),
    ("2024-01-01T00:00:00Z", "dateTime"),
];
const FLOATS: [Object; 3] = [("0.1", "float"), ("-INF", "float"), ("007", "float")];
const UNCACHED: [Object; 5] = [
    ("1.000000000000000001", "decimal"),
    ("0.1234567890123456789", "decimal"),
    (HUGE, "integer"),
    (HUGE, "positiveInteger"),
    (HUGE, "nonNegativeInteger"),
];

fn triple(n: usize, (value, datatype): (&str, &str)) -> [Term; 3] {
    let iri = |s: String| Term::NamedNode(NamedNode::new_unchecked(s));
    let datatype = NamedNode::new_unchecked(format!("http://www.w3.org/2001/XMLSchema#{datatype}"));
    [
        iri(format!("urn:s{n}")),
        iri("urn:p".to_owned()),
        Literal::new_typed_literal(value, datatype).into(),
    ]
}

fn ntriples<'a>(objects: impl IntoIterator<Item = &'a (&'a str, &'a str)>) -> String {
    let line = |(n, &o): (usize, _)| {
        let [s, p, o] = triple(n, o);
        format!("{s} {p} {o} .\n")
    };
    objects.into_iter().enumerate().map(line).collect()
}

/// (uncached exact numeric, cached float) by a pass over the whole dictionary.
fn brute_force(g: &Graph) -> (bool, bool) {
    let (mut uncached, mut float) = (false, false);
    for id in 1..=g.dict.len() as Id {
        let Term::Literal(l) = g.dict.term(id) else {
            continue;
        };
        let cached = g.numeric_value(id).is_some();
        uncached |= !cached && g.exact_numeric_lexical(id).is_some();
        float |= cached && l.datatype() == xsd::FLOAT;
    }
    (uncached, float)
}

/// Both gates, and how many terms reading them scanned.
fn gates(g: &Graph) -> ((bool, bool), usize) {
    precision_gate_cost::SCANNED.with(|count| count.set(0));
    let found = (
        g.has_decimal_needing_exact_comparison(),
        g.has_float_literal(),
    );
    (
        found,
        precision_gate_cost::SCANNED.with(|count| count.get()),
    )
}

fn assert_known(g: &Graph, expected: (bool, bool), route: &str) {
    assert_eq!(gates(g), (expected, 0), "{route}");
    assert_eq!(brute_force(g), expected, "{route}");
}

/// Each combination of gates with data that sets exactly those.
fn fixtures() -> [((bool, bool), Vec<Object>); 4] {
    [(false, false), (false, true), (true, false), (true, true)].map(|(uncached, float)| {
        let mut objects = PLAIN.to_vec();
        if uncached {
            objects.extend(UNCACHED);
        }
        if float {
            objects.extend(FLOATS);
        }
        ((uncached, float), objects)
    })
}

#[test]
fn in_memory_routes_know_the_gates() {
    assert_known(&Graph::new(), (false, false), "empty");
    for (expected, objects) in fixtures() {
        let nt = ntriples(&objects);
        let load = || Graph::load_str(&nt, "ntriples").unwrap();
        assert_known(&load(), expected, "load_str");
        let g = Graph::load_reader(nt.as_bytes(), "ntriples").unwrap();
        assert_known(&g, expected, "load_reader");
        #[cfg(feature = "parallel")]
        {
            let g = Graph::load_reader_parallel(nt.as_bytes(), "ntriples").unwrap();
            assert_known(&g, expected, "load_reader_parallel");
            let g = Graph::load_ntriples_pipelined(nt.as_bytes(), 64).unwrap();
            assert_known(&g, expected, "small pipelined blocks");
        }
        let quads = nt.replace(" .\n", " <urn:g> .\n");
        let g = Graph::load_dataset(&quads, "nquads").unwrap();
        assert_known(&g.named[0].1, expected, "named graph");
        assert_known(&load().into_compressed(), expected, "into_compressed");
        let mut fork = load().fork();
        assert_known(&fork, expected, "fork");
        assert_known(&fork.snapshot(), expected, "snapshot");
        fork.compact().unwrap();
        assert_known(&fork, expected, "compacted fork");

        let mut grown = Graph::new();
        for (n, &object) in objects.iter().enumerate() {
            grown.apply_delta(&[triple(n, object)], &[]).unwrap();
            assert_known(&grown, brute_force(&grown), "growth");
        }
        assert_known(&grown, expected, "grown");
        assert_known(&grown.into_compressed(), expected, "grown, compressed");
    }
}

#[cfg(feature = "mmap")]
struct TempDir(std::path::PathBuf);
#[cfg(feature = "mmap")]
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("sparq-numeric-gates-{}", random_id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
#[cfg(feature = "mmap")]
impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Opens `dir` with every file owned, then with every file mapped.
#[cfg(feature = "mmap")]
fn assert_opens_known(dir: &std::path::Path, expected: (bool, bool), route: &str) {
    for threshold in [usize::MAX, 0] {
        let g = backing::with_threshold(threshold, || Graph::open(dir)).unwrap();
        assert_known(&g, expected, route);
        assert_known(&g.fork(), expected, route);
    }
}

#[cfg(feature = "mmap")]
#[test]
fn directory_routes_know_the_gates() {
    for (expected, objects) in fixtures() {
        let nt = ntriples(&objects);
        let tmp = TempDir::new();
        let dir = |name: &str| tmp.0.join(name);
        let g = Graph::load_str(&nt, "ntriples").unwrap();
        g.save(&dir("save")).unwrap();
        assert_opens_known(&dir("save"), expected, "save");
        g.save_compressed(&dir("compressed")).unwrap();
        assert_opens_known(&dir("compressed"), expected, "save_compressed");
        for sharded in [false, true] {
            let out = dir(&format!("external-{sharded}"));
            Graph::build_external_opts(nt.as_bytes(), "ntriples", &out, 8, sharded).unwrap();
            assert_opens_known(&out, expected, "build_external");
        }
        let quads = nt.replace(" .\n", " <urn:g> .\n");
        Graph::build_external_quads(quads.as_bytes(), "nquads", &dir("quads"), 8).unwrap();
        let quads = Graph::open(&dir("quads")).unwrap();
        assert_known(&quads.named[0].1, expected, "build_external_quads");
        #[cfg(feature = "dict-spill")]
        {
            let cfg = dictspill::SpillConfig {
                mem_budget: 1,
                disk_floor: 0,
            };
            // A triple term's cells are appended after the leaf terms.
            let nt = format!("{nt}<urn:r> <urn:q> <<( <urn:s> <urn:p> <urn:o> )>> .\n");
            Graph::build_external_spill(nt.as_bytes(), "ntriples", &dir("spill"), 8, &cfg).unwrap();
            assert_opens_known(&dir("spill"), expected, "build_external_spill");
        }

        // The log replays into a base without the gated literals.
        Graph::load_str(&ntriples(&PLAIN[..4]), "ntriples")
            .unwrap()
            .save(&dir("wal"))
            .unwrap();
        let mut g = Graph::open(&dir("wal")).unwrap();
        let logged: Vec<_> = objects
            .iter()
            .enumerate()
            .map(|(n, &o)| triple(n, o))
            .collect();
        g.apply_delta(&logged, &[]).unwrap();
        assert_known(&g, expected, "logged");
        drop(g);
        assert_opens_known(&dir("wal"), expected, "log replay");
        let mut g = Graph::open(&dir("wal")).unwrap();
        g.apply_delta(&[], &logged).unwrap();
        g.compact().unwrap();
        assert_known(&g, expected, "compacted, orphans kept");
        drop(g);
        assert_opens_known(&dir("wal"), expected, "compacted directory");
        let mut g = Graph::open(&dir("wal")).unwrap();
        g.vacuum().unwrap();
        assert_known(&g, (false, false), "vacuumed");
        drop(g);
        assert_opens_known(&dir("wal"), (false, false), "vacuumed directory");
    }
}

/// A cache written before the header recorded the gates is still used, never trusted for
/// them, and gains them on the next save.
#[cfg(feature = "mmap")]
#[test]
fn a_cache_without_recorded_gates_is_scanned_once() {
    for (expected, objects) in fixtures() {
        let tmp = TempDir::new();
        let dir = tmp.0.join("store");
        let g = Graph::load_str(&ntriples(&objects), "ntriples").unwrap();
        g.save(&dir).unwrap();
        let cache = dir.join(NUMERIC_CACHE_FILE);
        let mut old = std::fs::read(&cache).unwrap();
        old[..8].copy_from_slice(&NUMERICS_MAGIC);
        std::fs::write(&cache, &old).unwrap();

        for threshold in [usize::MAX, 0] {
            let mut g = backing::with_threshold(threshold, || Graph::open(&dir)).unwrap();
            assert_eq!(
                matches!(g.numerics, NumData::Mapped(..)),
                threshold == 0,
                "the old cells are used"
            );
            assert_eq!(gates(&g), (expected, 2 * g.dict.len()));
            assert_known(&g, expected, "memoised");
            assert_eq!(
                std::fs::read(&cache).unwrap(),
                old,
                "opening rewrites nothing"
            );
            drop(g);
            // Growth before the first use must not turn an unknown gate into a safe one.
            g = Graph::open(&dir).unwrap();
            let add = triple(999, ("2.5", "decimal"));
            g.apply_delta(std::slice::from_ref(&add), &[]).unwrap();
            assert_eq!(gates(&g.fork()).0, expected);
            assert_eq!(gates(&g).0, expected);
            drop(g);
            std::fs::remove_file(dir.join("wal.log")).unwrap();
        }
        let g = Graph::open(&dir).unwrap();
        g.save(&tmp.0.join("resaved")).unwrap();
        assert_opens_known(&tmp.0.join("resaved"), expected, "resaved");

        // An unknown header is no evidence of current cells: everything is recomputed.
        drop(g);
        for header in [b"SPQNUM02", b"SPQNUM3e", b"SPQNUM3`"] {
            old[..8].copy_from_slice(header);
            old[8..].fill(0);
            std::fs::write(&cache, &old).unwrap();
            assert_opens_known(&dir, expected, "recomputed");
        }
    }
}

/// Two stores with dictionaries of the same length, so the first one's caches fit the second.
#[cfg(feature = "mmap")]
fn same_sized() -> (String, String) {
    let strings = [("a", "string"), ("b", "string"), ("c", "string")];
    let values = [UNCACHED[0], FLOATS[0], ("2024-01-01T00:00:00Z", "dateTime")];
    (ntriples(&strings), ntriples(&values))
}

#[cfg(feature = "mmap")]
fn cache_len(dir: &std::path::Path, name: &str) -> u64 {
    std::fs::metadata(dir.join(name)).unwrap().len()
}

/// Overwrites a store, stopping once the new dictionary is written and before the numeric
/// cache is, then checks that the old caches are not read beside the new dictionary.
#[cfg(feature = "mmap")]
fn assert_stopped_overwrite_rebuilds(
    route: &str,
    overwrite: impl Fn(&str, &std::path::Path) -> Result<(), String>,
) {
    let (old, new) = same_sized();
    let tmp = TempDir::new();
    let dir = tmp.0.join("store");
    let old = Graph::load_str(&old, "ntriples").unwrap();
    old.save(&dir).unwrap();
    // The first rename of this name empties the old cache.
    fault::crash_at(|step, path| {
        step == "rename"
            && path.ends_with("numerics-v3.bin.tmp")
            && std::fs::metadata(path).unwrap().len() > 0
    });
    // The external build writes this file on another thread, where no plan is armed: a
    // directory in the way of the temporary file stops it at the same place, if there is no
    // old numeric cache to empty first. The old temporal cache still is.
    let blocker = dir.join("numerics-v3.bin.tmp");
    let blocked = route == "build_external";
    if blocked {
        std::fs::remove_file(dir.join(NUMERIC_CACHE_FILE)).unwrap();
        std::fs::create_dir(&blocker).unwrap();
    }
    let stopped = overwrite(&new, &dir);
    let fired = fault::disarm();
    assert!(
        stopped.is_err() && (blocked || fired > 0),
        "{route}: {stopped:?}"
    );
    if blocked {
        std::fs::remove_dir(&blocker).unwrap();
    }

    if !blocked {
        assert_eq!(cache_len(&dir, NUMERIC_CACHE_FILE), 0, "{route}");
    }
    assert_eq!(cache_len(&dir, TEMPORAL_CACHE_FILE), 0, "{route}");
    let g = Graph::open(&dir).unwrap();
    assert_eq!(
        g.dict.len(),
        old.dict.len(),
        "{route}: the old caches would fit"
    );
    assert_known(&g, (true, true), route);
    let value = |n, object| g.id_of(&triple(n, object)[2]).unwrap();
    let float = value(1, FLOATS[0]);
    assert_eq!(g.numeric_value(float), Some(f64::from(0.1_f32)), "{route}");
    let date = value(2, ("2024-01-01T00:00:00Z", "dateTime"));
    assert!(g.temporal_value(date).is_some(), "{route}");
    drop(g);
    overwrite(&new, &dir).unwrap();
    assert_opens_known(&dir, (true, true), route);
}

#[cfg(feature = "mmap")]
#[test]
fn a_stopped_overwrite_never_pairs_old_caches_with_a_new_dictionary() {
    let load = |nt: &str| Graph::load_str(nt, "ntriples").unwrap();
    assert_stopped_overwrite_rebuilds("save", |nt, dir| {
        load(nt).save(dir).map_err(|e| e.to_string())
    });
    assert_stopped_overwrite_rebuilds("save_compressed", |nt, dir| {
        load(nt).save_compressed(dir).map_err(|e| e.to_string())
    });
    assert_stopped_overwrite_rebuilds("build_external", |nt, dir| {
        Graph::build_external(nt.as_bytes(), "ntriples", dir, 8)
    });
    #[cfg(feature = "dict-spill")]
    assert_stopped_overwrite_rebuilds("build_external_spill", |nt, dir| {
        Graph::build_external_spill(nt.as_bytes(), "ntriples", dir, 8, &SPILL)
    });
}

#[cfg(feature = "dict-spill")]
const SPILL: dictspill::SpillConfig = dictspill::SpillConfig {
    mem_budget: 1,
    disk_floor: 0,
};

/// The spilled build holds no usable cache, old or new, until its dictionary is complete.
#[cfg(feature = "dict-spill")]
#[test]
fn a_spilled_build_publishes_its_caches_after_the_dictionary() {
    let (old, new) = same_sized();
    for file in ["terms", "offs", "meta", "hash", "hid"] {
        let tmp = TempDir::new();
        Graph::load_str(&old, "ntriples")
            .unwrap()
            .save(&tmp.0)
            .unwrap();
        fault::crash_at(move |step, path| {
            step == "rename" && path.ends_with(format!("dict-{file}.bin.tmp"))
        });
        let stopped = Graph::build_external_spill(new.as_bytes(), "ntriples", &tmp.0, 8, &SPILL);
        assert!(
            fault::disarm() > 0 && stopped.is_err(),
            "{file}: {stopped:?}"
        );
        for name in [NUMERIC_CACHE_FILE, TEMPORAL_CACHE_FILE] {
            assert_eq!(cache_len(&tmp.0, name), 0, "stopped at {file}: {name}");
        }
    }
}

/// Every way of overwriting a store leaves its files with the permissions they had.
#[cfg(all(feature = "mmap", unix))]
#[test]
fn an_overwritten_store_keeps_the_permissions_of_its_files() {
    use std::os::unix::fs::PermissionsExt;
    type Overwrite = fn(&str, &std::path::Path);
    let routes: &[(&str, Overwrite)] = &[
        ("save", |nt, dir| {
            Graph::load_str(nt, "ntriples").unwrap().save(dir).unwrap()
        }),
        ("save_compressed", |nt, dir| {
            Graph::load_str(nt, "ntriples")
                .unwrap()
                .save_compressed(dir)
                .unwrap()
        }),
        ("build_external", |nt, dir| {
            Graph::build_external(nt.as_bytes(), "ntriples", dir, 8).unwrap()
        }),
        #[cfg(feature = "dict-spill")]
        ("build_external_spill", |nt, dir| {
            Graph::build_external_spill(nt.as_bytes(), "ntriples", dir, 8, &SPILL).unwrap()
        }),
    ];
    let (old, new) = same_sized();
    for (route, overwrite) in routes {
        for mode in [0o600, 0o660] {
            let tmp = TempDir::new();
            overwrite(&old, &tmp.0);
            let caches = [NUMERIC_CACHE_FILE, TEMPORAL_CACHE_FILE, "dict-terms.bin"];
            for name in caches {
                let mode = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(tmp.0.join(name), mode).unwrap();
            }
            overwrite(&new, &tmp.0);
            for name in caches {
                let meta = std::fs::metadata(tmp.0.join(name)).unwrap();
                assert!(meta.len() > 0, "{route}: {name}");
                assert_eq!(meta.permissions().mode() & 0o777, mode, "{route}: {name}");
            }
        }
    }
}

/// A cache that cannot be emptied stops the save before the dictionary changes.
#[cfg(feature = "mmap")]
#[test]
fn a_cache_that_cannot_be_emptied_fails_the_save() {
    let (old, new) = same_sized();
    let new = Graph::load_str(&new, "ntriples").unwrap();
    for name in [NUMERIC_CACHE_FILE, TEMPORAL_CACHE_FILE] {
        let tmp = TempDir::new();
        Graph::load_str(&old, "ntriples")
            .unwrap()
            .save(&tmp.0)
            .unwrap();
        let terms = || std::fs::read(tmp.0.join("dict-terms.bin")).unwrap();
        let before = terms();
        fault::fail_when(move |step, path| {
            step == "rename" && path.ends_with(format!("{name}.tmp"))
        });
        let failed = new.save(&tmp.0);
        assert_eq!(fault::disarm(), 1, "{name}");
        assert!(failed.is_err(), "{name}");
        assert_eq!(terms(), before, "{name}: the old dictionary stays");
        assert_opens_known(&tmp.0, (false, false), name);
    }
}

/// Mapped caches are untouched by a refused save over their own store, and survive being
/// replaced by a compaction or a save over another store.
#[cfg(feature = "mmap")]
#[test]
fn a_mapped_store_is_not_overwritten_under_itself() {
    let (old, new) = same_sized();
    let tmp = TempDir::new();
    let (own, other) = (tmp.0.join("own"), tmp.0.join("other"));
    for (nt, dir) in [(&new, &own), (&old, &other)] {
        Graph::load_str(nt, "ntriples").unwrap().save(dir).unwrap();
    }
    let mut g = backing::with_threshold(0, || Graph::open(&own)).unwrap();
    assert!(matches!(g.numerics, NumData::Mapped(..)));
    assert!(g.save(&own).is_err());
    assert!(g.fork().save(&own).is_err());
    for name in [NUMERIC_CACHE_FILE, TEMPORAL_CACHE_FILE] {
        assert!(cache_len(&own, name) > 0, "{name}");
    }
    assert_known(&g, (true, true), "refused save");
    g.save(&other).unwrap();
    assert_opens_known(&other, (true, true), "mapped store saved over another");
    g.apply_delta(&[triple(9, PLAIN[0])], &[]).unwrap();
    g.compact().unwrap();
    assert_known(&g, (true, true), "compacted while mapped");
    drop(g);
    assert_opens_known(&own, (true, true), "compacted in place");
}

/// The datatype table rules a gate out without reading a term.
#[cfg(feature = "mmap")]
#[test]
fn a_dictionary_without_the_datatypes_is_never_scanned() {
    let tmp = TempDir::new();
    let nt: String = (0..50)
        .map(|n| {
            format!(
                "<urn:s{n}> <urn:p> \"{n}.5\"^^<{}> .\n",
                xsd::DOUBLE.as_str()
            )
        })
        .collect();
    Graph::load_str(&nt, "ntriples")
        .unwrap()
        .save(&tmp.0)
        .unwrap();
    let cache = tmp.0.join(NUMERIC_CACHE_FILE);
    let mut old = std::fs::read(&cache).unwrap();
    old[..8].copy_from_slice(&NUMERICS_MAGIC);
    std::fs::write(&cache, &old).unwrap();
    assert_opens_known(&tmp.0, (false, false), "doubles only");
}

/// The parallel scan over a large dictionary, with the only gated term first, in the middle,
/// last, or absent.
#[test]
fn a_large_scan_finds_a_single_term() {
    const N: usize = 20_000;
    for (at, gated) in [(0, true), (N / 2, true), (N - 1, true), (0, false)] {
        for (gate, literal) in [(0, UNCACHED[0]), (1, FLOATS[0])] {
            let mut dict = Dict::new();
            dict.intern(&triple(0, ("0.5", "decimal"))[2]);
            dict.intern(&triple(0, ("NaN", "float"))[2]);
            for n in 0..N {
                dict.intern(&Term::NamedNode(NamedNode::new_unchecked(format!(
                    "urn:t{n}"
                ))));
                if gated && n == at {
                    dict.intern(&triple(0, literal)[2]);
                }
            }
            let g = Graph::from_parts(dict, Vec::new());
            let expected = (gated && gate == 0, gated && gate == 1);
            assert_known(&g, expected, "built");
            let mut unknown = g;
            unknown.decimal_needs_exact_comparison = gate_memo(None, GATE_UNCACHED_EXACT);
            unknown.float_literal = gate_memo(None, GATE_FLOAT);
            assert_eq!(
                gates(&unknown),
                (expected, 2 * unknown.dict.len()),
                "at {at}"
            );
        }
    }
}

#[test]
fn random_dictionaries_match_a_brute_force_scan() {
    // xorshift64: fixed seed, so a failure repeats.
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 16) as usize % below
    };
    let datatypes = [
        "integer",
        "decimal",
        "float",
        "double",
        "byte",
        "unsignedLong",
        "negativeInteger",
        "positiveInteger",
        "short",
        "string",
        "date",
    ];
    let mut seen = [[false; 2]; 2];
    for round in 0..400 {
        // A round draws from few datatypes, so every combination of gates occurs.
        let kinds: Vec<_> = (0..1 + random(3))
            .map(|_| datatypes[random(datatypes.len())])
            .collect();
        let long = random(4) == 0;
        let mut literal = || {
            let digits = 1 + random(if long { 45 } else { 9 });
            let mut value = ["", "", "-", "+", " "][random(5)].to_owned();
            let point = random(2 * digits);
            for i in 0..digits {
                if i == point {
                    value.push('.');
                }
                value.push(char::from(b'0' + random(10) as u8));
            }
            match random(12) {
                0 => {
                    value = ["NaN", "INF", "-INF", "+INF", "inf", "", "1e400", "1e-400"][random(8)]
                        .to_owned()
                }
                1 => value.push_str("e3"),
                2 => value.push('x'),
                _ => {}
            }
            (value, kinds[random(kinds.len())])
        };
        let mut batch = |start: usize, len: usize| -> Vec<[Term; 3]> {
            (start..start + len)
                .map(|n| {
                    let (value, datatype) = literal();
                    triple(n, (&value, datatype))
                })
                .collect()
        };
        let mut dict = Dict::new();
        let ids = batch(0, 12)
            .iter()
            .map(|t| [dict.intern(&t[0]), dict.intern(&t[1]), dict.intern(&t[2])])
            .collect();
        let mut g = Graph::from_parts(dict, ids);
        if round % 3 == 1 {
            g = g.into_compressed();
        }
        for step in 0..4 {
            let expected = brute_force(&g);
            seen[usize::from(expected.0)][usize::from(expected.1)] = true;
            assert_known(&g, expected, &format!("round {round}, step {step}"));
            let mut next = if step % 2 == 0 { g.fork() } else { g };
            next.apply_delta(&batch(100 * (step + 1), 3), &[]).unwrap();
            if step == 2 {
                next.compact().unwrap();
            }
            g = next;
        }
    }
    assert_eq!(seen, [[true; 2]; 2], "every combination of gates was drawn");
}
