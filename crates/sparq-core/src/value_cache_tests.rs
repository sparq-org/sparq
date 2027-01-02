//! The caches of numbers and dates answer the same in both layouts, and take room for the values
//! only where those are rare.

use super::*;

/// `subjects` things with `labels` strings, a number and a date each. The last term is a date.
fn triples(subjects: std::ops::Range<usize>, labels: usize) -> Vec<[Term; 3]> {
    let iri = |s: String| Term::NamedNode(NamedNode::new_unchecked(s));
    let typed = |value: String, datatype: oxrdf::NamedNodeRef| Literal::new_typed_literal(value, datatype).into();
    subjects
        .flat_map(|n| {
            let number = typed(format!("{n}.25"), xsd::DECIMAL);
            let date = typed(format!("20{:02}-01-{:02}T00:00:00Z", n / 28, n % 28 + 1), xsd::DATE_TIME);
            let label = move |l| Literal::new_simple_literal(format!("label {l} of {n}")).into();
            let objects = (0..labels).map(label).chain([number, date]);
            objects.enumerate().map(move |(p, o)| [iri(format!("urn:s{n}")), iri(format!("urn:p{p}")), o])
        })
        .collect()
}

fn graph(subjects: usize, labels: usize) -> Graph {
    let nt: String = triples(0..subjects, labels).iter().map(|[s, p, o]| format!("{s} {p} {o} .\n")).collect();
    Graph::load_str(&nt, "ntriples").unwrap()
}

/// Every cached value is the one the dictionary gives. Returns how many numbers and dates there are.
fn check(g: &Graph, what: &str) -> [usize; 2] {
    let mut dates = Vec::new();
    g.temporals.for_each_id(&mut |id| dates.push(id));
    dates.sort_unstable();
    let ids = || 1..=g.dict.len() as Id;
    for id in ids() {
        let number = numeric_of(&g.dict.term(id));
        assert_eq!(g.numeric_value(id), (!number.is_nan()).then_some(number), "{what}, id {id}");
        let date = |t: Option<Temporal>| t.map(|t| (temp_flag(t), t.instant));
        assert_eq!(date(g.temporal_value(id)), date(temporal_of_id(&g.dict, id)), "{what}, id {id}");
    }
    assert!(ids().filter(|&id| temporal_of_id(&g.dict, id).is_some()).eq(dates.iter().copied()), "{what}");
    assert_eq!(g.numeric_value(g.dict.len() as Id + 1), None, "{what}");
    [ids().filter(|&id| g.numeric_value(id).is_some()).count(), dates.len()]
}

fn sparse(g: &Graph) -> [bool; 2] {
    [matches!(g.numerics, NumData::Sparse(_)), matches!(g.temporals, TempData::Sparse(_))]
}

fn cache_bytes(g: &Graph) -> usize {
    g.numerics.heap_bytes() + g.temporals.heap_bytes()
}

#[test]
fn both_layouts_keep_every_value_as_a_graph_grows() {
    for (labels, few) in [(0, false), (10, true)] {
        let mut g = graph(100, labels);
        assert_eq!(sparse(&g), [few; 2], "{labels} labels");
        assert_eq!(check(&g, "built"), [100, 100]);

        let mut fork = g.fork();
        fork.apply_delta(&triples(100..150, labels), &[]).unwrap();
        assert_eq!(check(&fork, "a changed fork"), [150, 150]);
        // Compacting a graph that was forked again folds its shared caches.
        let _reader = fork.fork();
        fork.compact().unwrap();
        assert_eq!(check(&fork, "a compacted fork"), [150, 150]);

        g.apply_delta(&triples(150..190, labels), &[]).unwrap();
        assert_eq!(check(&g, "changed"), [140, 140]);
        g.compact().unwrap();
        assert_eq!(check(&g, "compacted"), [140, 140]);
    }
}

#[test]
fn rare_values_take_no_cell_for_every_term() {
    // One bit and its share of a running count per term, and only the 100 numbers and 100 dates.
    let g = graph(100, 10);
    let values = 100 * (std::mem::size_of::<f64>() + std::mem::size_of::<TempCell>());
    let bits = 2 * 8 * g.dict.len().div_ceil(32);
    assert_eq!(cache_bytes(&g), values + bits);
}

#[cfg(feature = "mmap")]
#[test]
fn a_small_store_opens_with_the_caches_it_was_saved_with() {
    let dir = std::env::temp_dir().join(format!("sparq_value_caches_{}", std::process::id()));
    for labels in [0, 10] {
        let g = graph(20, labels);
        g.save(&dir).unwrap();
        let mapped = backing::with_threshold(0, || Graph::open(&dir)).unwrap();
        assert_eq!(check(&mapped, "mapped"), [20, 20]);
        assert_eq!(cache_bytes(&mapped), 0, "{labels} labels");
        drop(mapped);
        // A small store's files are read rather than mapped.
        let opened = backing::with_threshold(usize::MAX, || Graph::open(&dir)).unwrap();
        assert_eq!(check(&opened, "opened"), [20, 20]);
        assert_eq!((sparse(&opened), cache_bytes(&opened)), (sparse(&g), cache_bytes(&g)), "{labels} labels");
        drop(opened);
        // Stores from before these files existed: the values come from the dictionary.
        for name in [NUMERIC_CACHE_FILE, TEMPORAL_CACHE_FILE] {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        let opened = Graph::open(&dir).unwrap();
        assert_eq!(check(&opened, "opened without its cache files"), [20, 20]);
        assert_eq!(sparse(&opened), sparse(&g), "{labels} labels");
        drop(opened);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
