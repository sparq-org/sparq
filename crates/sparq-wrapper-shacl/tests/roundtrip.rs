//! Reading, changing and writing data with the generated types.

#[path = "fixtures/people.rs"]
#[allow(dead_code)]
mod people;
#[path = "fixtures/values.rs"]
mod values;

use oxrdf::{BlankNode, Literal, NamedNode, NamedOrBlankNode, Term};
use people::{Address, Located, Organization, Person, PersonBirth};
use values::Reading;
use sparq_core::Graph;
use sparq_shacl::view::GraphView;
use sparq_wrapper::model::{LangString, LoadError, Model, Problem, Ref, SaveError};
use sparq_wrapper::proposed::cardinality::required;
use sparq_wrapper::proposed::graph_scope::GraphScope;
use sparq_wrapper::proposed::json::JsonProjection;
use sparq_wrapper::proposed::observe::{ChangeKind, ObservableStore};
use sparq_wrapper::{Store, StoreError, TermKind};
use std::cell::RefCell;
use std::rc::Rc;

const PREFIXES: &str = "@prefix : <http://example.org/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

const DATA: &str = ":ann a :Person ; :name \"Ann\" ; :motto \"Hi\"@en , \"Hallo\"@de ;
    :role :reader , :writer ; :age \"042\"^^xsd:unsignedByte ; :score 1.50 ;
    :friend :bob ; :employer :acme ;
    :address [ :street \"Main St\" ; :city \"Oxford\" ; :country :uk ] ;
    :birth [ :date \"1980-02-29\"^^xsd:date ; :place :rome ; :note \"at night\" ] .
  :bob a :Student ; :name \"Bob\" ; :motto \"Yo\"@en ; :role :reader ; :type \"member\" .
  :Student rdfs:subClassOf :Person .
  :acme a :Organization .";

fn graph(data: &str) -> Graph {
    let graph = Graph::load_str(&format!("{PREFIXES}{data}"), "turtle");
    graph.unwrap_or_else(|e| panic!("{e}: {data}"))
}

fn store(data: &str) -> Store<'static> {
    Store::owned(graph(data))
}

fn ex(local: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("http://example.org/{local}"))
}

fn load<T: Model>(store: &Store<'_>, local: &str) -> Result<T, LoadError> {
    T::load(&store.node(ex(local)))
}

/// Every statement, with the labels of blank nodes.
fn statements(store: &Store<'_>) -> Vec<String> {
    let all = GraphView::new(store.graph()).triples(None, None, None);
    let mut all: Vec<_> = all.iter().map(|[s, p, o]| format!("{s} {p} {o}")).collect();
    all.sort();
    all
}

fn values(store: &Store<'_>, subject: impl Into<Term>, predicate: &str) -> Vec<String> {
    let values = store.node(subject).out(&ex(predicate)).values();
    let mut values: Vec<_> = values.map(|value| value.to_string()).collect();
    values.sort();
    values
}

fn conforms(store: &Store<'_>) -> bool {
    let shapes = Graph::load_str(include_str!("fixtures/people.ttl"), "turtle").unwrap();
    sparq_shacl::validate(store.graph(), &shapes).conforms
}

fn motto(value: &str, language: &str) -> LangString {
    LangString {
        value: value.to_owned(),
        language: language.to_owned(),
    }
}

#[test]
fn fields_have_the_values_of_the_node() {
    let store = store(DATA);
    let mut ann: Person = load(&store, "ann").unwrap();
    assert_eq!(ann.id, ex("ann").into());
    assert_eq!(ann.name, "Ann");
    assert_eq!(ann.age, Some(42));
    assert_eq!(ann.score.as_ref().unwrap().value(), "1.50");
    ann.motto.sort_by(|a, b| a.language.cmp(&b.language));
    assert_eq!(ann.motto, [motto("Hallo", "de"), motto("Hi", "en")]);
    ann.role.sort_by_key(Term::to_string);
    assert_eq!(ann.role, [Term::from(ex("reader")), ex("writer").into()]);
    let [address] = &ann.address[..] else { panic!("{ann:?}") };
    assert_eq!((&*address.street, &*address.city), ("Main St", "Oxford"));
    assert_eq!(address.country, Some(ex("uk")));
    let birth = ann.birth.as_ref().unwrap();
    assert_eq!((birth.date.value(), &birth.place), ("1980-02-29", &ex("rome")));
    // The value of sh:defaultValue, then one from the graph.
    assert_eq!(ann.type_.as_deref(), Some("guest"));
    let employer: &Ref<Organization> = ann.employer.as_ref().unwrap();
    assert_eq!(employer.node(), &ex("acme").into());
    // From one struct to the next.
    let bob = ann.friend[0].load(store.dataset()).unwrap();
    assert_eq!((&*bob.name, bob.type_.as_deref()), ("Bob", Some("member")));
    assert_eq!((bob.age, bob.score, bob.birth, bob.employer), (None, None, None, None));
    assert!(bob.address.is_empty() && bob.friend.is_empty());
    assert_eq!(ann.friend, [Ref::new(ex("bob"))]);
}

/// Also instances of a subclass, each of them once.
#[test]
fn all_instances_can_be_loaded() {
    let mut store = store(&format!("{DATA} :bob a :Person . :Person rdfs:subClassOf :Student ."));
    let names = |store: &Store<'_>| {
        let people = Person::load_all(store.dataset())?;
        Ok(people.into_iter().map(|person| person.name).collect::<Vec<_>>())
    };
    assert_eq!(names(&store), Ok::<_, LoadError>(vec!["Ann".to_owned(), "Bob".to_owned()]));
    assert_eq!(Address::load_all(store.dataset()), Ok(vec![]));
    store.insert(ex("bob"), ex("retired"), ex("yes")).unwrap();
    assert_eq!(names(&store).unwrap_err().node(), &ex("bob").into());
}

#[test]
fn a_node_that_does_not_conform_is_refused_with_the_reason() {
    let person = |change: &str| {
        let base = ":p a :Person ; :name \"P\" ; :motto \"M\"@en ; :role :reader .";
        format!("{base} {change} :x a :Other .")
    };
    let found = |data: &str| {
        let store = store(data);
        let error = load::<Person>(&store, "p").expect_err(data);
        assert!(!conforms(&store), "{data}");
        error
    };
    let string = "\"^^<http://www.w3.org/2001/XMLSchema#";
    for (change, predicate, wanted) in [
        (":p :name \"Q\" .", "name", "2 values, expected 1".to_owned()),
        (":p :age 7 .", "age", format!("\"7{string}integer> isn't a valid literal of the datatype")),
        (":p :age \"256\"^^xsd:unsignedByte .", "age", format!("\"256{string}unsignedByte> isn't a valid literal of the datatype")),
        (":p :friend :x .", "friend", "<http://example.org/x> isn't an instance of <http://example.org/Person>".to_owned()),
        (":p :motto \"plain\" .", "motto", "\"plain\" isn't a valid literal of the datatype".to_owned()),
        (":p :type \"admin\" .", "type", "\"admin\" isn't an allowed value".to_owned()),
        (":p :role 1 , 2 , 3 .", "role", "4 values, expected 1 to 3".to_owned()),
        (":p :retired true .", "retired", "1 values, expected 0".to_owned()),
        (":p :extra 1 .", "extra", format!("the shape is closed, but there is the value \"1{string}integer>")),
    ] {
        let error = found(&person(change));
        assert_eq!(error.node(), &ex("p").into(), "{change}");
        assert_eq!(error.predicate(), Some(&ex(predicate)), "{change}");
        let prefix = format!("<http://example.org/p>, <http://example.org/{predicate}>: ");
        assert_eq!(error.to_string(), format!("{prefix}{wanted}"));
    }
    let empty = found(":p a :Person .");
    let none = Problem::Count { min: 1, max: None, found: 0 };
    assert_eq!((empty.predicate(), empty.problem()), (Some(&ex("motto")), &none));
    assert_eq!(empty.problem().to_string(), "0 values, expected at least 1");
    let reader = found(":p a :Person ; :name \"P\" ; :motto \"M\"@en ; :role :writer .");
    assert_eq!(reader.problem(), &Problem::Missing(ex("reader").into()));
    assert!(reader.to_string().ends_with("the value <http://example.org/reader> is missing"));
    // In a nested struct, that one is named.
    let nested = found(&person(":p :address :home . :home :street \"S\" ."));
    assert_eq!((nested.node(), nested.predicate()), (&ex("home").into(), Some(&ex("city"))));
    let literal = found(&person(":p :address \"home\" ."));
    let kind = Problem::Kind(Literal::new_simple_literal("home").into());
    assert_eq!((literal.predicate(), literal.problem()), (None, &kind));
    assert_eq!(literal.to_string(), "\"home\": \"home\" is of the wrong kind");
    // The node itself.
    let store = store("[] a :Person ; :name \"P\" ; :motto \"M\"@en ; :role :reader .");
    let error = Person::load_all(store.dataset()).unwrap_err();
    assert!(matches!(error.problem(), Problem::Kind(Term::BlankNode(_))), "{error}");
}

#[test]
fn saving_what_was_loaded_changes_nothing() {
    let mut store = store(DATA);
    let before = statements(&store);
    for person in Person::load_all(store.dataset()).unwrap() {
        person.save(&mut store).unwrap();
        assert_eq!(statements(&store), before);
    }
}

#[test]
fn changes_replace_the_values_and_keep_the_rest() {
    let mut store = store(DATA);
    let before = statements(&store);
    let mut ann: Person = load(&store, "ann").unwrap();
    let NamedOrBlankNode::BlankNode(old_home) = ann.address[0].id.clone() else {
        panic!("{ann:?}")
    };
    ann.name = "Anna".to_owned();
    ann.age = None;
    ann.score = Some(Literal::new_typed_literal("1.5", oxrdf::vocab::xsd::DECIMAL));
    ann.motto.retain(|motto| motto.language == "de");
    ann.role.push(ex("writer").into());
    ann.role.push(ex("editor").into());
    ann.type_ = Some("member".to_owned());
    ann.friend.push(Ref::to(&ann));
    ann.birth.as_mut().unwrap().place = ex("paris");
    ann.address[0].country = None;
    ann.address.push(Address {
        id: ex("office").into(),
        city: "Bath".to_owned(),
        country: None,
        street: "High St".to_owned(),
    });
    ann.save(&mut store).unwrap();
    assert!(conforms(&store));
    let ann_node = ex("ann");
    for (predicate, wanted) in [
        ("name", vec!["\"Anna\""]),
        ("age", vec![]),
        ("score", vec!["\"1.5\"^^<http://www.w3.org/2001/XMLSchema#decimal>"]),
        ("motto", vec!["\"Hallo\"@de"]),
        ("role", vec!["<http://example.org/editor>", "<http://example.org/reader>", "<http://example.org/writer>"]),
        ("type", vec!["\"member\""]),
        ("friend", vec!["<http://example.org/ann>", "<http://example.org/bob>"]),
    ] {
        assert_eq!(values(&store, ann_node.clone(), predicate), wanted, "{predicate}");
    }
    assert_eq!(values(&store, old_home.clone(), "country"), [""; 0]);
    assert_eq!(values(&store, old_home.clone(), "city"), ["\"Oxford\""]);
    // A statement that no field stands for.
    let birth = ann.birth.as_ref().unwrap().id.clone();
    assert_eq!(values(&store, birth.clone(), "note"), ["\"at night\""]);
    assert_eq!(values(&store, birth, "place"), ["<http://example.org/paris>"]);
    let mut again: Person = load(&store, "ann").unwrap();
    again.role.sort_by_key(Term::to_string);
    ann.role.sort_by_key(Term::to_string);
    ann.role.dedup();
    again.friend.sort_by_key(|friend| friend.node().to_string());
    ann.friend.sort_by_key(|friend| friend.node().to_string());
    again.address.sort_by(|a, b| b.city.cmp(&a.city));
    assert_eq!(again, ann);
    // A nested node that nobody refers to stays.
    ann.address.remove(0);
    ann.save(&mut store).unwrap();
    assert_eq!(values(&store, ann_node, "address"), ["<http://example.org/office>"]);
    assert_eq!(values(&store, old_home, "city"), ["\"Oxford\""]);
    // The other person is as before.
    let of_bob = |all: Vec<String>| {
        let bob = all.into_iter().filter(|line| line.starts_with("<http://example.org/bob>"));
        bob.collect::<Vec<_>>()
    };
    assert_eq!(of_bob(statements(&store)), of_bob(before));
}

/// `042` and `42` are the same number, and the text of a literal field is kept as it is.
#[test]
fn a_changed_number_is_written_and_an_equal_one_is_not() {
    let mut store = store(DATA);
    let mut ann: Person = load(&store, "ann").unwrap();
    let number = |text| vec![format!("\"{text}\"^^<http://www.w3.org/2001/XMLSchema#unsignedByte>")];
    ann.age = Some(42);
    ann.save(&mut store).unwrap();
    assert_eq!(values(&store, ex("ann"), "age"), number("042"));
    ann.age = Some(43);
    ann.save(&mut store).unwrap();
    assert_eq!(values(&store, ex("ann"), "age"), number("43"));
}

/// The same number with another datatype is another value, which a struct made anew replaces.
#[test]
fn a_number_with_a_wrong_datatype_is_replaced() {
    let ann: Person = load(&store(DATA), "ann").unwrap();
    let mut store = store(&DATA.replace("^^xsd:unsignedByte", "^^xsd:integer"));
    assert!(load::<Person>(&store, "ann").is_err());
    ann.save(&mut store).unwrap();
    let wanted = "\"42\"^^<http://www.w3.org/2001/XMLSchema#unsignedByte>";
    assert_eq!(values(&store, ex("ann"), "age"), [wanted]);
}

#[test]
fn a_new_struct_becomes_an_instance_of_its_class() {
    let mut store = store(":acme a :Organization .");
    let home = Address {
        id: BlankNode::new_unchecked("home").into(),
        city: "Oxford".to_owned(),
        country: Some(ex("uk")),
        street: "Main St".to_owned(),
    };
    let mut cleo = Person {
        id: ex("cleo").into(),
        address: vec![home],
        age: Some(30),
        birth: Some(PersonBirth {
            id: BlankNode::new_unchecked("birth").into(),
            date: Literal::new_typed_literal("1995-06-01", oxrdf::vocab::xsd::DATE),
            place: ex("rome"),
        }),
        employer: Some(Ref::new(ex("acme"))),
        friend: vec![],
        motto: vec![motto("Hé", "fr")],
        name: "Cleo".to_owned(),
        role: vec![ex("reader").into()],
        score: None,
        type_: None,
    };
    cleo.save(&mut store).unwrap();
    assert!(conforms(&store));
    let class = store.node(ex("cleo")).out(&oxrdf::vocab::rdf::TYPE.into()).values();
    assert_eq!(class.collect::<Vec<_>>(), [Term::from(ex("Person"))]);
    // Without a value the default holds, and saving it doesn't write it.
    cleo.type_ = Some("guest".to_owned());
    assert_eq!(load::<Person>(&store, "cleo").unwrap(), cleo);
    let before = statements(&store);
    cleo.save(&mut store).unwrap();
    assert_eq!(statements(&store), before);
    // A default that the graph states stays.
    store.insert(ex("cleo"), ex("type"), Literal::new_simple_literal("guest")).unwrap();
    cleo.save(&mut store).unwrap();
    assert_eq!(values(&store, ex("cleo"), "type"), ["\"guest\""]);
    cleo.type_ = None;
    cleo.save(&mut store).unwrap();
    assert_eq!(statements(&store), before);
}

#[test]
fn a_struct_that_breaks_the_shape_is_not_written() {
    let mut store = store(&format!("{DATA} :shed :street \"S\" ; :city \"C\" ; :extra 1 ."));
    let before = statements(&store);
    let ann: Person = load(&store, "ann").unwrap();
    let refused = |store: &mut Store<'_>, change: &dyn Fn(&mut Person)| {
        let mut ann = ann.clone();
        ann.name = "Changed".to_owned();
        ann.motto.push(motto("Hi", "en"));
        change(&mut ann);
        let error = ann.save(store).unwrap_err();
        assert_eq!(statements(store), before, "{error}");
        error
    };
    for (predicate, change) in [
        ("motto", &(|ann: &mut Person| ann.motto.clear()) as &dyn Fn(&mut Person)),
        ("motto", &|ann| ann.motto.push(motto("x", "not a tag"))),
        ("role", &|ann| ann.role = vec![ex("writer").into()]),
        ("type", &|ann| ann.type_ = Some("admin".to_owned())),
        ("friend", &|ann| ann.friend.push(Ref::new(ex("nobody")))),
        ("score", &|ann| ann.score = Some(Literal::new_simple_literal("1"))),
        ("address", &|ann| {
            let mut other = ann.address[0].clone();
            for id in ["home", "office"] {
                other.id = ex(id).into();
                ann.address.push(other.clone());
            }
        }),
        ("date", &|ann| ann.birth.as_mut().unwrap().date = Literal::new_typed_literal("1981-02-29", oxrdf::vocab::xsd::DATE)),
        // The new address has a value that its closed shape doesn't allow.
        ("extra", &|ann| ann.address[0].id = ex("shed").into()),
    ] {
        let SaveError::Shape(error) = refused(&mut store, change) else { panic!("{predicate}") };
        assert_eq!(error.predicate(), Some(&ex(predicate)), "{error}");
    }
    let error = refused(&mut store, &|ann| ann.id = BlankNode::new_unchecked("b").into());
    let SaveError::Shape(shape) = &error else { panic!("{error}") };
    assert!(matches!(shape.problem(), Problem::Kind(_)));
    assert_eq!(error.to_string(), shape.to_string());
    assert!(std::error::Error::source(&error).is_some());
}

#[test]
fn two_structs_cannot_give_one_node_different_values() {
    let mut store = store(DATA);
    let before = statements(&store);
    let mut ann: Person = load(&store, "ann").unwrap();
    ann.address.push(Address { street: "Other St".to_owned(), ..ann.address[0].clone() });
    let node = ann.address[0].id.clone();
    let error = ann.save(&mut store).unwrap_err();
    let conflict = SaveError::Conflict { node: node.clone().into(), predicate: ex("street") };
    assert_eq!(error, conflict);
    let text = format!("{node}, <http://example.org/street>: two structs have different values");
    assert_eq!(error.to_string(), text);
    assert!(std::error::Error::source(&error).is_none());
    assert_eq!(statements(&store), before);
    // The same values twice are no conflict.
    ann.address[1] = ann.address[0].clone();
    ann.save(&mut store).unwrap();
    assert_eq!(statements(&store), before);
}

#[test]
fn a_borrowed_store_is_not_written() {
    let graph = graph(DATA);
    let mut store = Store::borrowed(&graph);
    let ann: Person = load(&store, "ann").unwrap();
    let error = ann.save(&mut store).unwrap_err();
    assert_eq!(error, SaveError::Store(StoreError::Borrowed));
    assert_eq!(error.to_string(), StoreError::Borrowed.to_string());
    assert!(std::error::Error::source(&error).is_some());
}

/// A struct of the same node for another shape writes only the properties of that shape.
#[test]
fn one_node_can_have_two_shapes() {
    let mut store = store(DATA);
    let ann: Person = load(&store, "ann").unwrap();
    let NamedOrBlankNode::BlankNode(home) = &ann.address[0].id else { panic!("{ann:?}") };
    let mut located = Located::load(&store.node(home.clone())).unwrap();
    assert_eq!(located.country, Some(ex("uk")));
    located.country = Some(ex("wales"));
    located.save(&mut store).unwrap();
    let ann: Person = load(&store, "ann").unwrap();
    assert_eq!(ann.address[0].country, Some(ex("wales")));
    assert_eq!(ann.address[0].street, "Main St");
}

/// Values with the same meaning keep their spelling, and others are written in a valid one.
#[test]
fn literals_of_every_type_are_read_and_written() {
    let mut store = store(
        ":r :valid \"1\"^^xsd:boolean ; :single \"1.50\"^^xsd:float , \"-0.0\"^^xsd:float ;
           :double 2.50e0 , \"INF\"^^xsd:double , \"NaN\"^^xsd:double ; :count 007 , -3 ;
           :offset \"-05\"^^xsd:negativeInteger ; :corner :c1 , :c2 ; :source [] ; :sensor [] , :s1 ;
           :unit \"m\" , \"km\"^^:own , \"mille\"@fr , \"mil\"@ar--rtl , :mile , 1 .",
    );
    let before = statements(&store);
    let read = |store: &Store<'_>| {
        let mut reading: Reading = load(store, "r").unwrap();
        reading.single.sort_by(f32::total_cmp);
        reading.double.sort_by(f64::total_cmp);
        reading.count.sort_unstable();
        reading
    };
    let mut reading = read(&store);
    assert_eq!((reading.valid, reading.offset), (Some(true), Some(-5)));
    assert_eq!(reading.count, [-3, 7]);
    assert_eq!(reading.single.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), [-0.0_f32, 1.5].map(f32::to_bits));
    assert_eq!(reading.double[..2], [2.5, f64::INFINITY]);
    assert!(reading.double[2].is_nan());
    assert_eq!((reading.unit.len(), reading.source.len(), reading.sensor.len()), (6, 1, 2));
    reading.save(&mut store).unwrap();
    assert_eq!(statements(&store), before);

    let literals = |store: &Store<'_>, predicate: &str| {
        let values = store.node(ex("r")).out(&ex(predicate)).values();
        let mut values: Vec<_> = values
            .map(|value| match value {
                Term::Literal(value) => value.value().to_owned(),
                other => panic!("{other}"),
            })
            .collect();
        values.sort();
        values
    };
    reading.valid = Some(false);
    reading.offset = Some(-6);
    reading.count = vec![8, i128::MAX];
    reading.single = vec![0.0, f32::MIN_POSITIVE];
    reading.double = vec![f64::NEG_INFINITY, 0.1, 1e300, f64::NAN];
    reading.save(&mut store).unwrap();
    for (predicate, wanted) in [
        ("valid", vec!["false"]),
        ("offset", vec!["-6"]),
        ("count", vec!["170141183460469231731687303715884105727", "8"]),
        ("single", vec!["0E0", "1.1754944E-38"]),
        ("double", vec!["-INF", "1E-1", "1E300", "NaN"]),
    ] {
        assert_eq!(literals(&store, predicate), wanted, "{predicate}");
    }
    assert_eq!(read(&store).double[..3], [f64::NEG_INFINITY, 0.1, 1e300]);
    reading.offset = Some(1);
    assert!(matches!(reading.save(&mut store), Err(SaveError::Shape(_))));
    assert_eq!(literals(&store, "offset"), ["-6"]);

    // Rust reads these texts, but XSD doesn't have them.
    let mut store = self::store(":r :corner :c1 , :c2 ; :double \"inf\"^^xsd:double ; :single \"infinity\"^^xsd:float .");
    assert!(load::<Reading>(&store, "r").is_err());
    let reading = Reading {
        double: vec![f64::INFINITY],
        single: vec![f32::INFINITY],
        valid: None,
        offset: None,
        count: vec![],
        ..reading
    };
    reading.save(&mut store).unwrap();
    assert_eq!((literals(&store, "double"), literals(&store, "single")), (vec!["INF".to_owned()], vec!["INF".to_owned()]));
}

#[test]
fn an_integer_that_does_not_fit_is_named() {
    let long = "9".repeat(60);
    let store = store(&format!(":r :corner :c1 , :c2 ; :count {long} ."));
    assert!(sparq_core::numeric_literal_valid(&long, oxrdf::vocab::xsd::INTEGER.as_str()));
    let error = load::<Reading>(&store, "r").unwrap_err();
    assert!(matches!(error.problem(), Problem::OutOfRange(_)), "{error}");
    assert!(error.to_string().ends_with("> doesn't fit into the Rust type"), "{error}");
}

/// Two references are equal if they are to the same node.
#[test]
fn references_compare_by_their_node() {
    let [a, b] = ["a", "b"].map(|name| Ref::<Person>::new(ex(name)));
    assert!(a == a.clone() && a != b);
    let set: std::collections::HashSet<_> = [a.clone(), b.clone(), a.clone()].into();
    assert_eq!(set.len(), 2);
    let hash = |of: &Ref<Person>| std::hash::BuildHasher::hash_one(set.hasher(), of);
    assert_ne!(hash(&a), hash(&b));
    let node = NamedOrBlankNode::from(ex("a"));
    assert_eq!(format!("{a:?}"), format!("Ref({node:?})"));
}

/// The other features of the wrapper read and write the same graph.
#[test]
fn the_types_work_with_the_other_features() {
    let mut store = store(DATA);
    let mut bob: Person = load(&store, "bob").unwrap();
    bob.age = Some(20);
    bob.save(&mut store).unwrap();
    let age = |store: &Store<'_>| {
        let node = store.node(ex("bob"));
        required(&node, &ex("age"), |node| node.as_typed_literal().map(|age| age.lexical_form.to_owned()))
    };
    assert_eq!(age(&store).unwrap(), "20");
    let json = JsonProjection::new().project(&store.node(ex("bob")));
    assert!(json.contains("Bob") && json.contains("20"), "{json}");

    let mut observed = ObservableStore::from_graph(store.into_graph().unwrap());
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&events);
    observed.subscribe(move |event, graph| {
        let bob = Person::load(&Store::borrowed(graph).node(ex("bob")));
        seen.borrow_mut().push((event.kind, bob.map(|bob| bob.age)));
    });
    let twenty = Literal::new_typed_literal("20", oxrdf::vocab::xsd::UNSIGNED_BYTE);
    let thirty = Literal::new_typed_literal("30", oxrdf::vocab::xsd::UNSIGNED_BYTE);
    let mut ages = observed.live_values(ex("bob"), ex("age"));
    assert!(ages.remove(twenty).unwrap() && ages.insert(thirty).unwrap());
    let wanted = [(ChangeKind::Delete, Ok(None)), (ChangeKind::Add, Ok(Some(30)))];
    assert_eq!(*events.borrow(), wanted);

    let mut graph = observed.into_graph();
    let mut scope = GraphScope::new(&mut graph, [ex("notes")], ex("notes")).with_default_graph();
    scope.insert(ex("bob"), ex("remark"), Literal::new_simple_literal("quiet")).unwrap();
    assert_eq!(scope.node(ex("bob")).out(&ex("remark")).values().count(), 1);
    // The closed shape is about the default graph.
    let mut store = Store::owned(graph);
    let mut bob: Person = load(&store, "bob").unwrap();
    assert_eq!(bob.age, Some(30));
    bob.name = "Robert".to_owned();
    bob.save(&mut store).unwrap();
    assert_eq!(load::<Person>(&store, "bob"), Ok(bob));
    assert_eq!(age(&store).unwrap(), "30");
}

/// The table that is compiled is the one for the shapes.
#[test]
fn the_compiled_table_is_the_schema() {
    let shapes = Graph::load_str(include_str!("fixtures/people.ttl"), "turtle").unwrap();
    let schema = sparq_wrapper_shacl::lower::schema(&shapes, Default::default()).unwrap();
    let kinds = |kinds: Option<&[TermKind]>| kinds.map(<[_]>::to_vec);
    let strings = |texts: Option<&[&str]>| -> Option<Vec<String>> {
        texts.map(|texts| texts.iter().map(|text| (*text).to_owned()).collect())
    };
    let shapes = [Address::SHAPE, Located::SHAPE, Person::SHAPE, PersonBirth::SHAPE];
    assert_eq!(schema.types.len(), shapes.len());
    for (ty, shape) in schema.types.iter().zip(shapes) {
        assert_eq!(ty.shape, shape.node);
        assert_eq!(strings(Some(shape.classes)).as_ref(), Some(&ty.classes));
        assert_eq!(strings(shape.closed), ty.closed);
        assert_eq!(kinds(shape.focus.kinds), ty.focus.kinds);
        assert_eq!(ty.properties.len(), shape.properties.len());
        for (wanted, found) in ty.properties.iter().zip(shape.properties) {
            assert_eq!(wanted.predicate, found.predicate);
            assert_eq!((wanted.min, wanted.max), (found.min, found.max));
            assert_eq!(wanted.values.kinds, kinds(found.values.kinds));
            assert_eq!(wanted.values.datatypes, strings(found.values.datatypes));
            let classes = found.values.classes.iter().filter_map(|classes| strings(Some(classes)));
            assert_eq!(wanted.values.classes, classes.collect::<Vec<_>>());
            let one_of = found.values.one_of.map(|terms| terms.iter().map(|term| term.term()).collect());
            assert_eq!(wanted.values.one_of, one_of);
            assert_eq!(wanted.has, found.has.iter().map(|term| term.term()).collect::<Vec<_>>());
            assert_eq!(wanted.default, found.default.map(|term| term.term()));
        }
    }
}
