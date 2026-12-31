//! Documents where one thing holds very many others: each takes time in proportion to its
//! size, and the many entries come out complete and in order.

use sparq_jsonld::compact::compact;
use sparq_jsonld::flatten::flatten;
use sparq_jsonld::frame::{frame, FrameOptions};
use sparq_jsonld::from_rdf::{from_rdf, FromRdfOptions, RdfQuad, RdfTerm};
use sparq_jsonld::{Json, JsonLdOptions, NoopLoader};
use std::time::{Duration, Instant};

const MANY: usize = 40_000;

/// The time that a search of all earlier entries for each new one takes is far beyond this.
const LIMIT: Duration = Duration::from_secs(10);

fn parse(text: &str) -> Json {
    Json::parse(text).expect("valid JSON fixture")
}

/// A JSON array of what `item` gives for each number.
fn array(item: impl Fn(usize) -> String) -> Json {
    parse(&format!("[{}]", (0..MANY).map(item).collect::<Vec<_>>().join(",")))
}

fn in_time<T>(work: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let result = work();
    assert!(started.elapsed() < LIMIT, "{:?}", started.elapsed());
    result
}

fn members(value: &Json) -> &[(String, Json)] {
    match value {
        Json::Obj(members) => members,
        other => panic!("not an object: {other:?}"),
    }
}

/// The items of an array; anything else is its own only item.
fn items(value: &Json) -> &[Json] {
    match value {
        Json::Arr(items) => items,
        other => std::slice::from_ref(other),
    }
}

/// The `@value` of each item.
fn values(found: Option<&Json>) -> Vec<String> {
    let number = |item: &Json| match item.get("@value").unwrap_or(item) {
        Json::Raw(text) | Json::Str(text) => text.clone(),
        other => panic!("not a scalar: {other:?}"),
    };
    items(found.expect("the property is there")).iter().map(number).collect()
}

fn numbers() -> Vec<String> {
    (0..MANY).map(|n| n.to_string()).collect()
}

#[test]
fn flattening_many_named_graphs() {
    let input = array(|n| format!(r#"{{"@id":"http://ex/g{n:05}","@graph":[{{"@id":"http://ex/s","http://ex/p":{n}}}]}}"#));
    let flat = in_time(|| flatten(&input, &JsonLdOptions::default(), &NoopLoader)).unwrap();
    assert_eq!(items(&flat).len(), MANY);
    for (n, graph) in items(&flat).iter().enumerate() {
        assert_eq!(graph.get("@id"), Some(&Json::Str(format!("http://ex/g{n:05}"))));
        let nodes = items(graph.get("@graph").expect("a named graph"));
        assert_eq!(values(nodes[0].get("http://ex/p")), [n.to_string()]);
    }
}

#[test]
fn flattening_a_node_with_many_properties() {
    // Each property on an object of its own, and each of them twice.
    let input = array(|n| format!(r#"{{"@id":"http://ex/s","http://ex/p{0:05}":[{0},{1}]}}"#, n / 2, n % 2));
    let flat = in_time(|| flatten(&input, &JsonLdOptions::default(), &NoopLoader)).unwrap();
    let [node] = items(&flat) else { panic!("one node") };
    assert_eq!(members(node).len(), 1 + MANY / 2);
    for (n, (name, found)) in members(node)[1..].iter().enumerate() {
        assert_eq!(*name, format!("http://ex/p{n:05}"));
        let expected: &[usize] = match n {
            0 => &[0, 1],
            1 => &[1, 0],
            _ => &[n, 0, 1],
        };
        assert_eq!(values(Some(found)), expected.iter().map(usize::to_string).collect::<Vec<_>>());
    }
}

#[test]
fn framing_a_node_that_many_graphs_describe() {
    let input = array(|n| {
        format!(r#"{{"@id":"http://ex/g{n:05}","@graph":[{{"@id":"http://ex/s","http://ex/p":[{n},"same"]}}]}}"#)
    });
    let pattern = parse(r#"{"@id":"http://ex/s"}"#);
    let framed =
        in_time(|| frame(&input, &pattern, &JsonLdOptions::default(), &FrameOptions::default(), &NoopLoader)).unwrap();
    let mut expected = numbers();
    expected.insert(1, "same".to_string());
    assert_eq!(values(framed.get("http://ex/p")), expected);
}

#[test]
fn compacting_into_maps_with_many_keys() {
    // Every key twice: the second value joins the first one.
    let index = |n| format!(r#"{{"@id":"http://ex/{n}","@index":"i{:05}"}}"#, n % MANY);
    let index = parse(&format!("[{}]", (0..2 * MANY).map(index).collect::<Vec<_>>().join(",")));
    let input = Json::Arr(vec![Json::Obj(vec![("http://ex/p".to_string(), index)])]);
    let context = parse(r#"{"p":{"@id":"http://ex/p","@container":"@index"}}"#);
    let compacted = in_time(|| compact(&input, &context, &JsonLdOptions::default(), &NoopLoader)).unwrap();
    let map = members(compacted.get("p").expect("the index map"));
    assert_eq!(map.len(), MANY);
    for (n, (key, nodes)) in map.iter().enumerate() {
        assert_eq!(*key, format!("i{n:05}"));
        let ids: Vec<_> = items(nodes).iter().map(|node| node.get("@id").and_then(Json::as_str).unwrap()).collect();
        assert_eq!(ids, [format!("http://ex/{n}"), format!("http://ex/{}", n + MANY)]);
    }
}

#[test]
fn reading_many_values_of_one_property_from_rdf() {
    let literal = |n: usize| RdfTerm::Literal {
        lexical: n.to_string(),
        datatype: None,
        language: None,
    };
    let quad = |predicate: String, object| RdfQuad {
        subject: RdfTerm::Iri("http://ex/s".to_string()),
        predicate: RdfTerm::Iri(predicate),
        object,
        graph: None,
    };
    // Each value twice, then many properties beside it.
    let mut quads: Vec<_> =
        (0..2 * MANY).map(|n| quad("http://ex/p".to_string(), literal(n % MANY))).collect();
    quads.extend((0..MANY).map(|n| quad(format!("http://ex/q{}", n % (MANY / 2)), literal(n))));
    let nodes = in_time(|| from_rdf(&quads, &FromRdfOptions::default())).unwrap();
    let [node] = items(&nodes) else { panic!("one node") };
    assert_eq!(values(node.get("http://ex/p")), numbers());
    assert_eq!(members(node).len(), 2 + MANY / 2);
    for n in [0, 1, 17, MANY / 2 - 1] {
        assert_eq!(values(node.get(&format!("http://ex/q{n}"))), [n.to_string(), (n + MANY / 2).to_string()]);
    }
}
