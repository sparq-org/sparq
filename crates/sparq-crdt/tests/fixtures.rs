//! Runs the conformance fixtures in `tests/fixtures` against this crate. Their
//! format, and where the expected values come from, is in the README there.

use serde_json::{json, Value};
use sparq_crdt::{
    Admission, AppendOutcome, CausalSummary, CrdtError, DatasetId, DeltaEnvelope, Dot, Limits,
    Replica, ReplicaId,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const CLASSES: [&str; 3] = ["replica", "relay", "origin-evaluator"];

/// What `CRDT-TEST-1` and `CRDT-TEST-2` demand, as named in the fixtures.
const REQUIRED: [(&str, &str); 18] = [
    ("replica", "add round-trip"),
    ("replica", "observed removal"),
    ("replica", "concurrent add versus remove"),
    ("replica", "duplicate delivery"),
    ("replica", "permutations"),
    ("replica", "default versus named graph"),
    ("replica", "two named graphs"),
    ("replica", "state and snapshot join"),
    ("replica", "context normalisation"),
    ("replica", "dot reuse"),
    ("replica", "canonical envelope rejection"),
    ("replica", "crash and retry"),
    ("origin-evaluator", "INSERT DATA with blank nodes"),
    ("origin-evaluator", "DELETE DATA"),
    ("origin-evaluator", "DELETE/INSERT WHERE overlap"),
    ("origin-evaluator", "WITH and USING NAMED"),
    ("origin-evaluator", "several operations in one request"),
    ("origin-evaluator", "divergent origins"),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn load(path: &str) -> Value {
    let text = fs::read(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_slice(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{value} is not a string"))
}

fn list(value: &Value) -> &[Value] {
    value
        .as_array()
        .unwrap_or_else(|| panic!("{value} is not a list"))
}

fn texts(value: &Value) -> Vec<&str> {
    list(value).iter().map(text).collect()
}

fn fixtures(class: &str) -> Vec<Value> {
    texts(&load("manifest.json")["classes"][class])
        .into_iter()
        .map(load)
        .collect()
}

#[test]
fn manifest_lists_every_fixture_and_the_fixtures_cover_every_required_family() {
    let mut families = BTreeSet::new();
    for class in CLASSES {
        let mut listed = BTreeSet::new();
        for fixture in fixtures(class) {
            let id = text(&fixture["id"]).to_owned();
            for family in texts(&fixture["families"]) {
                families.insert((class, family.to_owned()));
            }
            assert!(listed.insert(format!("{id}.json")), "{id} is listed twice");
        }
        let present: BTreeSet<String> = fs::read_dir(root().join(class))
            .unwrap()
            .map(|entry| format!("{class}/{}", entry.unwrap().file_name().to_str().unwrap()))
            .collect();
        assert_eq!(listed, present);
    }
    for (class, family) in REQUIRED {
        assert!(
            families.contains(&(class, family.to_owned())),
            "{class} lacks {family:?}"
        );
    }
}

#[test]
fn replica() {
    fixtures("replica").iter().for_each(run);
}

#[test]
fn relay() {
    fixtures("relay").iter().for_each(run);
}

#[cfg(feature = "origin-update")]
#[test]
fn origin_evaluator() {
    fixtures("origin-evaluator").iter().for_each(run);
}

fn run(fixture: &Value) {
    let mut run = Run::new(fixture);
    for (index, step) in list(&fixture["steps"]).iter().enumerate() {
        run.at = format!("{} step {}", text(&fixture["id"]), index + 1);
        let (name, step) = step.as_object().unwrap().iter().next().unwrap();
        match name.as_str() {
            "receive" => run.receive(step),
            "state" => run.state(step),
            "everyOrder" => run.every_order(step),
            "restart" => run.restart(text(step)),
            "frontier" => {
                let frontier = summary_json(run.node(&step["at"]).replica().frontier());
                assert_eq!(frontier, step["frontier"], "{}", run.at);
            }
            "serve" => run.serve(step),
            "prune" => {
                let covered = summary(&step["covered"]);
                run.node(&step["at"]).plain().checkpoint(&covered).unwrap();
            }
            "join" => {
                let snapshot = run.node(&step["from"]).replica().snapshot().unwrap();
                let into = run.node(&step["into"]).plain();
                into.join_snapshot(&snapshot).unwrap();
            }
            "advance" => {
                let epoch = text(&step["epoch"]).parse().unwrap();
                run.node(&step["at"]).plain().advance_epoch(epoch).unwrap();
                run.epochs.insert(text(&step["at"]).to_owned(), epoch);
            }
            #[cfg(feature = "origin-update")]
            "update" => run.update(step),
            other => panic!("{}: unknown step {other}", run.at),
        }
    }
}

/// A replica, with or without an evaluator on top.
enum Node {
    Plain(Box<Replica>),
    #[cfg(feature = "origin-update")]
    Origin(Box<sparq_crdt::OriginEvaluator>),
}

impl Node {
    fn open(fixture: &Value, dir: &TempDir, id: &str, epoch: u64) -> Self {
        let id = ReplicaId::from_base64url(id).unwrap();
        let dataset = DatasetId::new(text(&fixture["dataset"])).unwrap();
        let (admission, limits) = (Admission::new(dataset, epoch), Limits::default());
        #[cfg(feature = "origin-update")]
        if let Some(base) = fixture["skolemBase"].as_str() {
            let base = sparq_crdt::SkolemBase::new(base).unwrap();
            let origin = sparq_crdt::OriginEvaluator::open(dir.path(), id, admission, limits, base);
            return Node::Origin(Box::new(origin.unwrap()));
        }
        let replica = Replica::open(dir.path(), id, admission, limits).unwrap();
        Node::Plain(Box::new(replica))
    }

    fn replica(&self) -> &Replica {
        match self {
            Node::Plain(replica) => replica,
            #[cfg(feature = "origin-update")]
            Node::Origin(origin) => origin.replica(),
        }
    }

    /// The replica of a node without an evaluator.
    fn plain(&mut self) -> &mut Replica {
        match self {
            Node::Plain(replica) => replica,
            #[cfg(feature = "origin-update")]
            Node::Origin(_) => panic!("the step is for replicas and relays only"),
        }
    }

    fn receive(&mut self, bytes: &[u8]) -> Result<AppendOutcome, CrdtError> {
        match self {
            Node::Plain(replica) => replica.receive(bytes),
            #[cfg(feature = "origin-update")]
            Node::Origin(origin) => origin.receive(bytes),
        }
    }

    /// The store, the causal context and the frontier.
    fn observe(&self) -> (Store, Value, Value) {
        let state = self.replica().state();
        let store = state.store().iter().map(|(quad, live)| {
            let dots = live.iter().map(dot_text).collect();
            (quad.as_str().to_owned(), dots)
        });
        (
            store.collect(),
            summary_json(state.context()),
            summary_json(self.replica().frontier()),
        )
    }
}

/// Live dots by quad. A dot is written `replica:counter`.
type Store = BTreeMap<String, BTreeSet<String>>;

fn dot_text(dot: &Dot) -> String {
    format!("{}:{}", dot.replica().to_base64url(), dot.counter())
}

fn dot(pair: &Value) -> Dot {
    let replica = ReplicaId::from_base64url(text(&pair[0])).unwrap();
    Dot::new(replica, text(&pair[1]).parse().unwrap()).unwrap()
}

fn summary(json: &Value) -> CausalSummary {
    let clock = json["clock"].as_object().unwrap().iter().map(|(id, n)| {
        let id = ReplicaId::from_base64url(id).unwrap();
        (id, text(n).parse().unwrap())
    });
    let cloud = list(&json["cloud"]).iter().map(dot).collect();
    CausalSummary::from_parts(clock.collect(), cloud).unwrap()
}

fn summary_json(summary: &CausalSummary) -> Value {
    let clock = summary.clock().iter();
    let clock: BTreeMap<_, _> = clock
        .map(|(id, n)| (id.to_base64url(), n.to_string()))
        .collect();
    let cloud = summary.cloud().iter();
    let cloud: Vec<_> = cloud
        .map(|dot| json!([dot.replica().to_base64url(), dot.counter().to_string()]))
        .collect();
    json!({"clock": clock, "cloud": cloud})
}

/// RFC 8785, for the ASCII member names and the strings that fixtures use.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(members) => {
            let sorted: BTreeMap<&String, &Value> = members.iter().collect();
            let members: Vec<String> = sorted
                .into_iter()
                .map(|(name, value)| format!("{}:{}", json!(name), canonical(value)))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        Value::String(_) => value.to_string(),
        other => panic!("{other}: envelopes hold objects, lists and strings only"),
    }
}

fn permutations<'a>(items: &[&'a str]) -> Vec<Vec<&'a str>> {
    if items.is_empty() {
        return vec![Vec::new()];
    }
    let mut all = Vec::new();
    for (index, first) in items.iter().enumerate() {
        let rest = [&items[..index], &items[index + 1..]].concat();
        for mut order in permutations(&rest) {
            order.insert(0, first);
            all.push(order);
        }
    }
    all
}

struct Run<'a> {
    fixture: &'a Value,
    /// The step being run, for messages.
    at: String,
    dirs: BTreeMap<String, TempDir>,
    epochs: BTreeMap<String, u64>,
    nodes: BTreeMap<String, Node>,
    /// Canonical bytes by name: the given envelopes, and those committed on the way.
    envelopes: BTreeMap<String, Vec<u8>>,
    names: Names,
}

impl<'a> Run<'a> {
    fn new(fixture: &'a Value) -> Self {
        let envelopes = fixture["envelopes"].as_object().into_iter().flatten();
        let mut run = Run {
            fixture,
            at: String::new(),
            dirs: BTreeMap::new(),
            epochs: BTreeMap::new(),
            nodes: BTreeMap::new(),
            envelopes: envelopes
                .map(|(name, envelope)| (name.clone(), canonical(envelope).into_bytes()))
                .collect(),
            names: Names::default(),
        };
        let epoch = text(&fixture["epoch"]).parse().unwrap();
        for name in fixture["replicas"].as_object().unwrap().keys() {
            run.dirs.insert(name.clone(), TempDir::new().unwrap());
            run.epochs.insert(name.clone(), epoch);
            run.restart(name);
        }
        run
    }

    fn node(&mut self, name: &Value) -> &mut Node {
        self.nodes.get_mut(text(name)).unwrap()
    }

    fn restart(&mut self, name: &str) {
        self.nodes.remove(name);
        let id = text(&self.fixture["replicas"][name]);
        let node = Node::open(self.fixture, &self.dirs[name], id, self.epochs[name]);
        self.nodes.insert(name.to_owned(), node);
    }

    fn receive(&mut self, step: &Value) {
        let bytes = match step["envelope"].as_str() {
            Some(name) => self.envelopes[name].clone(),
            None => text(&step["bytes"]).as_bytes().to_vec(),
        };
        let node = self.nodes.get_mut(text(&step["at"])).unwrap();
        let before = node.observe();
        let outcome = match node.receive(&bytes) {
            Ok(AppendOutcome::Appended) => "applied",
            Ok(AppendOutcome::Duplicate) => "duplicate",
            Err(_) => "rejected",
        };
        assert_eq!(outcome, text(&step["outcome"]), "{}: {step}", self.at);
        if outcome != "applied" {
            assert_eq!(node.observe(), before, "{}: {step}", self.at);
        }
    }

    fn expected_store(&self, json: &Value) -> Store {
        let dot_name = |json: &Value| match json {
            Value::String(name) => self.names.fill(name),
            pair => dot_text(&dot(pair)),
        };
        let store = json.as_object().unwrap().iter().map(|(quad, dots)| {
            let dots = list(dots).iter().map(dot_name).collect();
            (self.names.fill(quad), dots)
        });
        store.collect()
    }

    fn state(&self, step: &Value) {
        let expected = self.expected_store(&step["store"]);
        let nodes = texts(&step["at"]);
        let first = self.nodes[nodes[0]].observe();
        for name in nodes {
            let (store, context, frontier) = self.nodes[name].observe();
            assert_eq!(store, expected, "{} at {name}", self.at);
            // Without a stated context, the replicas have to agree on one.
            let expected = step.get("context").unwrap_or(&first.1);
            assert_eq!(&context, expected, "{} at {name}", self.at);
            if let Some(expected) = step.get("frontier") {
                assert_eq!(&frontier, expected, "{} at {name}", self.at);
            }
        }
    }

    fn every_order(&self, step: &Value) {
        let expected = self.expected_store(&step["store"]);
        for order in permutations(&texts(&step["envelopes"])) {
            let dir = TempDir::new().unwrap();
            let epoch = text(&self.fixture["epoch"]).parse().unwrap();
            let mut node = Node::open(self.fixture, &dir, "eg", epoch);
            for name in &order {
                let mut receive = || node.receive(&self.envelopes[*name]).unwrap();
                assert_eq!(receive(), AppendOutcome::Appended, "{order:?}");
                assert_eq!(receive(), AppendOutcome::Duplicate, "{order:?}");
            }
            let (store, context, frontier) = node.observe();
            assert_eq!(store, expected, "{} {order:?}", self.at);
            assert_eq!(context, step["context"], "{} {order:?}", self.at);
            if let Some(expected) = step.get("frontier") {
                assert_eq!(&frontier, expected, "{} {order:?}", self.at);
            }
        }
    }

    fn serve(&mut self, step: &Value) {
        let mut known = summary(&step["known"]);
        let node = self.node(&step["at"]).plain();
        let mut served = node.serve_missing(&known, usize::MAX).unwrap();
        for bytes in &served {
            let envelope = DeltaEnvelope::decode(bytes, node.admission(), &Limits::default());
            known.insert(envelope.unwrap().id());
        }
        let complete = known.includes(node.frontier());
        let names = texts(&step["envelopes"]).into_iter();
        let mut expected: Vec<_> = names.map(|name| self.envelopes[name].clone()).collect();
        served.sort();
        expected.sort();
        assert_eq!(served, expected, "{}", self.at);
        assert_eq!(json!(complete), step["complete"], "{}", self.at);
    }
}

#[cfg(feature = "origin-update")]
impl Run<'_> {
    fn update(&mut self, step: &Value) {
        use sparq_crdt::UpdateError;
        let request = self.names.fill(text(&step["request"]));
        let at = format!("{}: {request}", self.at);
        let node = self.nodes.get_mut(text(&step["at"])).unwrap();
        let before = node.observe();
        let Node::Origin(origin) = node else {
            panic!("{at}: an update needs a skolem base");
        };
        let basis = origin.replica().state().context().clone();
        let budget = sparq_engine::QueryBudget::unlimited();
        let result = origin.update(&request, step["key"].as_str(), &budget);
        if step["outcome"] == "refused" {
            let refused = matches!(
                result,
                Err(UpdateError::Refused(_) | UpdateError::KeyReused)
            );
            assert!(refused, "{at}: {result:?}");
            assert_eq!(node.observe(), before, "{at}");
            return;
        }
        let envelope = result.unwrap_or_else(|e| panic!("{at}: {e}"));
        if let Some(first) = step["retryOf"].as_str() {
            assert_eq!(envelope.unwrap().encode(), self.envelopes[first], "{at}");
            assert_eq!(node.observe(), before, "{at}");
            return;
        }
        if step["envelope"].is_null() {
            assert_eq!(envelope, None, "{at}");
            assert_eq!(node.observe(), before, "{at}");
            return;
        }
        let envelope = envelope.unwrap_or_else(|| panic!("{at}: no effect"));
        assert_eq!(envelope.basis(), &basis, "{at}");

        let adds = envelope.adds().iter();
        let adds: Vec<_> = adds
            .map(|add| format!("{} {}", add.quad.as_str(), dot_text(&add.dot)))
            .collect();
        let expected = list(&step["envelope"]["adds"]).iter();
        let expected: Vec<_> = expected
            .map(|add| format!("{} {}", text(&add["quad"]), text(&add["dot"])))
            .collect();
        let base = text(&self.fixture["skolemBase"]);
        assert!(
            self.names.bind(base, &expected, &adds),
            "{at}: expected {expected:#?}, got {adds:#?}"
        );

        let removes = envelope.removes().iter().map(|remove| {
            let dots = remove.dots.iter().map(dot_text).collect();
            (remove.quad.as_str().to_owned(), dots)
        });
        let expected = list(&step["envelope"]["removes"]).iter().map(|remove| {
            let dots = texts(&remove["dots"]).into_iter();
            let dots = dots.map(|dot| self.names.fill(dot)).collect();
            (self.names.fill(text(&remove["quad"])), dots)
        });
        assert_eq!(
            removes.collect::<Store>(),
            expected.collect::<Store>(),
            "{at}"
        );
        if let Some(name) = step["as"].as_str() {
            self.envelopes.insert(name.to_owned(), envelope.encode());
        }
    }
}

/// What the `{{name}}` placeholders of a fixture stand for: skolem IRIs and
/// dots that the origin chose.
#[derive(Clone, Default)]
struct Names(BTreeMap<String, String>);

impl Names {
    /// `pattern` with every placeholder replaced.
    fn fill(&self, pattern: &str) -> String {
        let mut text = pattern.to_owned();
        for (name, value) in &self.0 {
            text = text.replace(&format!("{{{{{name}}}}}"), value);
        }
        assert!(!text.contains("{{"), "{text} has an unknown placeholder");
        text
    }

    /// Pairs every line of `patterns` with one of `lines`, giving each new
    /// placeholder a value of its own, or changes nothing.
    #[cfg(feature = "origin-update")]
    fn bind(&mut self, base: &str, patterns: &[String], lines: &[String]) -> bool {
        let Some((pattern, patterns)) = patterns.split_first() else {
            return lines.is_empty();
        };
        for index in 0..lines.len() {
            let mut attempt = self.clone();
            let mut rest = lines.to_vec();
            if attempt.bind_line(base, pattern, &rest.remove(index))
                && attempt.bind(base, patterns, &rest)
            {
                *self = attempt;
                return true;
            }
        }
        false
    }

    #[cfg(feature = "origin-update")]
    fn bind_line(&mut self, base: &str, pattern: &str, line: &str) -> bool {
        let patterns: Vec<_> = pattern.split(' ').collect();
        let words: Vec<_> = line.split(' ').collect();
        let last = words.len() - 1;
        let mut pairs = patterns.iter().zip(&words).enumerate();
        patterns.len() == words.len()
            && pairs.all(|(index, (pattern, word))| {
                let name = pattern.strip_prefix("{{");
                let Some(name) = name.and_then(|rest| rest.strip_suffix("}}")) else {
                    return pattern == word;
                };
                if let Some(value) = self.0.get(name) {
                    return value == word;
                }
                // The dot ends the line; any other placeholder is a skolem IRI.
                (index == last || word.starts_with(&format!("<{base}")))
                    && !self.0.values().any(|value| value == word)
                    && self.0.insert(name.to_owned(), (*word).to_owned()).is_none()
            })
    }
}
