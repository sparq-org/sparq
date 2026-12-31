//! What the lineage of an update says that it inserted and deleted, against the graphs before
//! and after it.

use std::collections::BTreeSet;

use oxrdf::Triple;
use spargebra::{GraphUpdateOperation, Update};
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_prov::{derive_update, derive_update_with_budget, ProvConfig};

const PREFIX: &str = "PREFIX : <http://example.org/>\n";

/// Every triple of the dataset with the name of its graph.
fn quads(graph: &Graph) -> BTreeSet<(String, String)> {
    let mut quads = BTreeSet::new();
    let mut add = |name: String, graph: &Graph| {
        for ids in graph.iter_ids() {
            let [s, p, o] = ids.map(|id| graph.dict().term(id).to_string());
            quads.insert((name.clone(), format!("{s} {p} {o}")));
        }
    };
    add(String::new(), graph);
    for (name, graph) in graph.named() {
        add(name.to_string(), graph);
    }
    quads
}

fn short(text: &str) -> String {
    let text = text.replace("<http://example.org/", ":").replace('>', "");
    text.replace("\"^^<http://www.w3.org/2001/XMLSchema#integer", "")
        .replace('"', "")
}

fn sorted(triples: &[Triple]) -> Vec<String> {
    let mut texts: Vec<String> = triples.iter().map(|t| short(&t.to_string())).collect();
    texts.sort();
    texts
}

/// Runs `update` on `data` and returns what it says that it inserted and deleted.
fn changes(data: &str, update: &str) -> [Vec<String>; 2] {
    let mut graph = Graph::load_dataset(&format!("{PREFIX}{data}"), "trig").unwrap();
    let update = format!("{PREFIX}{update}");
    let derivation = derive_update(&mut graph, &update, ProvConfig::default()).unwrap();
    [sorted(derivation.inserted()), sorted(derivation.deleted())]
}

#[test]
fn only_real_changes_are_reported() {
    let data = ":a :p 1 . :g { :a :p 2 }";
    for (update, inserted, deleted) in [
        // What is there already is not inserted, and what is not there is not deleted.
        ("INSERT DATA { :a :p 1 , 2 }", vec![":a :p 2"], vec![]),
        ("DELETE DATA { :a :p 1 , 2 }", vec![], vec![":a :p 1"]),
        (
            "INSERT { ?s :p 1 , 3 } WHERE { ?s :p ?o }",
            vec![":a :p 3"],
            vec![],
        ),
        (
            "DELETE { ?s :p 1 , 3 } WHERE { ?s :p ?o }",
            vec![],
            vec![":a :p 1"],
        ),
        // Each graph counts for itself.
        (
            "INSERT DATA { GRAPH :g { :a :p 1 , 2 } GRAPH :new { :a :p 1 } }",
            vec![":a :p 1", ":a :p 1"],
            vec![],
        ),
        (
            "DELETE DATA { GRAPH :g { :a :p 1 , 2 } GRAPH :new { :a :p 1 } }",
            vec![],
            vec![":a :p 2"],
        ),
        // One operation deletes a triple and inserts it again.
        (
            "DELETE { ?s ?p ?o } INSERT { ?s ?p ?o ; :q ?o } WHERE { ?s ?p ?o }",
            vec![":a :q 1"],
            vec![],
        ),
        // It asks for the same triple twice.
        (
            "INSERT { :b :q :c } WHERE { VALUES ?x { 1 2 } }",
            vec![":b :q :c"],
            vec![],
        ),
        (
            "DELETE { :a :p 1 } WHERE { VALUES ?x { 1 2 } }",
            vec![],
            vec![":a :p 1"],
        ),
        // Later operations see what earlier ones did.
        (
            "INSERT DATA { :a :p 3 } ; INSERT DATA { :a :p 3 } ; DELETE DATA { :a :p 3 } ;
             DELETE DATA { :a :p 3 } ; CLEAR DEFAULT ; INSERT DATA { :a :p 1 }",
            vec![":a :p 1", ":a :p 3"],
            vec![":a :p 3"],
        ),
        ("COPY :g TO DEFAULT", vec![":a :p 2"], vec![]),
        (
            "ADD :g TO DEFAULT ; ADD :g TO DEFAULT",
            vec![":a :p 2"],
            vec![],
        ),
    ] {
        assert_eq!(changes(data, update), [inserted, deleted], "{update}");
    }
}

/// The blank nodes of an `INSERT DATA` are new, whatever they are called.
#[test]
fn blank_nodes_in_data_are_new() {
    let [inserted, deleted] = changes("_:x :p 1 .", "INSERT DATA { _:x :p 1 . _:y :p 1 }");
    assert_eq!((inserted.len(), deleted.len()), (2, 0));
    assert!(inserted.iter().all(|triple| triple != "_:x :p 1"));
    assert_eq!(
        changes("_:x :p 1 .", "DELETE { ?s :p 1 } WHERE { ?s :p 1 }")[1].len(),
        1
    );
}

#[test]
fn a_relative_iri_follows_the_base_of_its_operation() {
    let update = "BASE <http://example.org/> INSERT DATA { <a> <p> 1 } ;
         BASE <http://example.org/b/> DELETE { ?s ?p ?o } INSERT { ?s ?p ?i }
         WHERE { ?s ?p ?o BIND(IRI('c') AS ?i) }";
    let inserted = vec![":a :p 1".to_owned(), ":a :p :b/c".to_owned()];
    assert_eq!(changes("", update), [inserted, vec![":a :p 1".to_owned()]]);
}

/// A document may hold triples that the graph has already.
#[test]
fn a_loaded_document_inserts_what_is_new() {
    let folder = folder("load");
    std::fs::write(folder.join("new.ttl"), format!("{PREFIX}:a :p 1 , 2 .")).unwrap();
    for (into, inserted) in [
        ("", vec![":a :p 2"]),
        ("INTO GRAPH :g", vec![":a :p 1"]),
        ("INTO GRAPH :new", vec![":a :p 1", ":a :p 2"]),
    ] {
        let update = format!("LOAD <file://new.ttl> {into}");
        let changes =
            sparq_engine::with_load_base(&folder, || changes(":a :p 1 . :g { :a :p 2 }", &update));
        assert_eq!(changes, [inserted, vec![]], "{update}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// The changes of a graph that lives in a folder are there when it is opened again.
#[test]
fn a_stored_graph_keeps_its_changes() {
    let folder = folder("store");
    let data = format!("{PREFIX}:a :p 1 . :g {{ :a :p 2 }}");
    Graph::load_dataset(&data, "trig")
        .unwrap()
        .save(&folder)
        .unwrap();
    let mut graph = Graph::open(&folder).unwrap();
    let update = format!(
        "{PREFIX}INSERT DATA {{ :b :p 1 }} ;
         DELETE {{ GRAPH :g {{ :a :p 2 }} }} INSERT {{ GRAPH :h {{ ?s :p 1 }} }} WHERE {{ ?s :p 1 }}"
    );
    let derivation = derive_update(&mut graph, &update, ProvConfig::default()).unwrap();
    assert_eq!(
        sorted(derivation.inserted()),
        [":a :p 1", ":b :p 1", ":b :p 1"]
    );
    assert_eq!(sorted(derivation.deleted()), [":a :p 2"]);
    let changed = quads(&graph);
    drop(graph);
    assert_eq!(quads(&Graph::open(&folder).unwrap()), changed);
    assert_eq!(changed.len(), 4);
    std::fs::remove_dir_all(folder).unwrap();
}

/// A LOAD needs only the graph that it writes to.
#[test]
fn a_damaged_graph_does_not_stop_a_load_into_another_one() {
    let folder = folder("damaged");
    std::fs::write(folder.join("new.ttl"), format!("{PREFIX}:a :p 1 , 2 .")).unwrap();
    let store = folder.join("store");
    let data = format!("{PREFIX}:a :p 1 . :g {{ :a :p 2 }}");
    let data = Graph::load_dataset(&data, "trig").unwrap();
    data.save(&store).unwrap();
    let mut cut = 0;
    for file in walk(&store.join("named")) {
        if file.file_name().is_some_and(|name| name == "dict-meta.bin") {
            std::fs::write(file, "").unwrap();
            cut += 1;
        }
    }
    assert_eq!(cut, 1);

    let mut graph = Graph::open(&store).unwrap();
    let mut load = |into: &str| {
        let update = format!("{PREFIX}LOAD <file://new.ttl> {into}");
        sparq_engine::with_load_base(&folder, || {
            derive_update(&mut graph, &update, ProvConfig::default())
        })
    };
    assert_eq!(sorted(load("").unwrap().inserted()), [":a :p 2"]);
    let new = load("INTO GRAPH :new").unwrap();
    assert_eq!(sorted(new.inserted()), [":a :p 1", ":a :p 2"]);
    assert!(load("INTO GRAPH :g").is_err());
    drop(graph);
    std::fs::remove_dir_all(folder).unwrap();
}

/// All files in a folder and in the folders in it.
fn walk(folder: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

/// The limit holds for the operations of a request together, as in the engine.
#[test]
fn the_bytes_of_all_operations_count_together() {
    let long = "x".repeat(6000);
    let insert = |subject: &str| format!("INSERT {{ :{subject} :p \"{long}\" }} WHERE {{}}");
    let delete = format!("DELETE {{ :a :p \"{long}\" }} WHERE {{ :a :p \"{long}\" }}");
    // Every kind of term, often enough for the size of each one to matter.
    let small: String = (0..40)
        .map(|i| format!("_:b{i} :p {i} , \"{i}\"@en-GB , <<( :a :p :b{i} )>> . "))
        .collect();
    let small = format!("INSERT {{ GRAPH :g {{ {small} }} }} WHERE {{}}");
    let mut refused = 0;
    for update in [
        [small.clone(), small].join(" ; "),
        insert("a"),
        [insert("a"), insert("b")].join(" ; "),
        [
            insert("a"),
            delete,
            "INSERT DATA { :a :p 1 }".into(),
            insert("a"),
        ]
        .join(" ; "),
    ] {
        let update = format!("{PREFIX}{update}");
        for max in (0..400).map(|i| i * 100 + if i < 200 { 0 } else { 40_000 }) {
            let budget = QueryBudget {
                max_bytes: Some(max),
                ..Default::default()
            };
            let mut graph = Graph::load_str("", "turtle").unwrap();
            let parsed = sparq_engine::parse_update_rec2013(&update).unwrap();
            let expected = sparq_engine::update_in_place_algebra_with_budget(
                &mut graph, &parsed, None, None, &budget,
            );
            let mut other = Graph::load_str("", "turtle").unwrap();
            let config = ProvConfig::default();
            let derived = derive_update_with_budget(&mut other, &update, config, &budget);
            assert_eq!(derived.map(|_| ()), expected, "{max}");
            assert_eq!(quads(&graph).len(), quads(&other).len(), "{max}");
            refused += usize::from(expected.is_err());
        }
    }
    assert!((200..1400).contains(&refused), "{refused}");
}

/// A new folder for one test.
fn folder(name: &str) -> std::path::PathBuf {
    let name = format!("sparq-prov-{name}-{}", oxrdf::BlankNode::default().as_str());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir(&folder).unwrap();
    folder
}

/// Small numbers from a fixed sequence, so that a failure can be repeated.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.roll(from.len())]
    }
}

fn random_data(dice: &mut Dice) -> String {
    let subject = dice.pick(&[":a", ":b"]);
    let predicate = dice.pick(&[":p", ":q"]);
    let object = dice.pick(&[":a", ":b", "1", "'x'@en-GB", "<<( :a :p 1 )>>"]);
    format!("{subject} {predicate} {object} .")
}

fn random_pattern(dice: &mut Dice) -> String {
    let subject = dice.pick(&["?x", "?y", ":a"]);
    let predicate = dice.pick(&[":p", ":q"]);
    let object = dice.pick(&["?x", "?y", "1"]);
    format!("{subject} {predicate} {object} .")
}

fn random_block(dice: &mut Dice, part: fn(&mut Dice) -> String) -> String {
    let mut block = String::from("{ ");
    for _ in 0..=dice.roll(3) {
        let part = part(dice);
        block += &match dice.roll(3) {
            0 => format!("GRAPH {} {{ {part} }} ", dice.pick(&[":g", ":h"])),
            _ => part + " ",
        };
    }
    block + "}"
}

fn random_operation(dice: &mut Dice) -> String {
    let graphs = ["DEFAULT", ":g", ":h"];
    match dice.roll(9) {
        0 | 1 => format!("INSERT DATA {}", random_block(dice, random_data)),
        2 | 3 => format!("DELETE DATA {}", random_block(dice, random_data)),
        4 => format!("DELETE WHERE {}", random_block(dice, random_pattern)),
        5 | 6 => format!(
            "{} DELETE {} INSERT {} WHERE {}",
            dice.pick(&["", "WITH :g"]),
            random_block(dice, random_pattern),
            random_block(dice, random_pattern),
            random_block(dice, random_pattern)
        ),
        7 => {
            let verb = dice.pick(&["ADD SILENT", "COPY SILENT", "MOVE SILENT"]);
            format!("{verb} {} TO {}", dice.pick(&graphs), dice.pick(&graphs))
        }
        _ => format!(
            "{} {}",
            dice.pick(&["CLEAR SILENT", "DROP SILENT"]),
            dice.pick(&["DEFAULT", "GRAPH :g", "NAMED", "ALL"])
        ),
    }
}

/// Compares with the whole dataset before and after each operation.
#[test]
fn random_updates_report_what_they_changed() {
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let mut counts = [0; 2];
    for _ in 0..2000 {
        let mut data = String::from(PREFIX);
        for _ in 0..dice.roll(16) {
            let triple = random_data(&mut dice);
            data += &match dice.roll(3) {
                0 => format!("{} {{ {triple} }}\n", dice.pick(&[":g", ":h"])),
                _ => triple + "\n",
            };
        }
        let operations: Vec<_> = (0..=dice.roll(3))
            .map(|_| random_operation(&mut dice))
            .collect();
        let text = format!("{PREFIX}{}", operations.join(" ;\n"));

        let mut graph = Graph::load_dataset(&data, "trig").unwrap();
        let mut expected = [Vec::new(), Vec::new()];
        for operation in sparq_engine::parse_update_rec2013(&text)
            .unwrap()
            .operations
        {
            let listed = !matches!(
                operation,
                GraphUpdateOperation::Clear { .. } | GraphUpdateOperation::Drop { .. }
            );
            let update = Update {
                base_iri: None,
                operations: vec![operation],
                operation_bases: Vec::new(),
            };
            let before = quads(&graph);
            let budget = QueryBudget::unlimited();
            sparq_engine::update_in_place_algebra_with_budget(
                &mut graph, &update, None, None, &budget,
            )
            .unwrap();
            let after = quads(&graph);
            for (list, triples) in expected
                .iter_mut()
                .zip([after.difference(&before), before.difference(&after)])
            {
                list.extend(triples.filter(|_| listed).map(|(_, triple)| short(triple)));
            }
        }
        expected.iter_mut().for_each(|list| list.sort());

        let mut changed = Graph::load_dataset(&data, "trig").unwrap();
        let derivation = derive_update(&mut changed, &text, ProvConfig::default()).unwrap();
        let reported = [sorted(derivation.inserted()), sorted(derivation.deleted())];
        assert_eq!(reported, expected, "{data}{text}");
        assert_eq!(quads(&changed), quads(&graph), "{data}{text}");
        for (count, list) in counts.iter_mut().zip(&expected) {
            *count += list.len();
        }
    }
    assert!(counts.iter().all(|&count| count > 400), "{counts:?}");
}
