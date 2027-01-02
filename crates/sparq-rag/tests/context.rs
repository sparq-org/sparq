//! What a context promises: facts that hold, sources that support them, and a size that fits.

use oxrdf::Term;
use proptest::prelude::*;
use sparq_core::dict::Dict;
use sparq_core::Graph;
use sparq_rag::{Closure, Config, Context, Corpus, Evidence, Fact};
use sparq_reason::{materialize, n3::compiled, Profile};
use sparq_vectors::{embed_entities, Embedder, EntityTextConfig, VectorStore};
use std::str::FromStr;
use std::sync::Arc;

const PREFIXES: &str = "@prefix : <http://ex/> .
@prefix doc: <http://doc/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
";

fn dataset(trig: &str) -> Graph {
    Graph::load_dataset(&format!("{PREFIXES}{trig}"), "trig").expect("the test data parses")
}

fn corpus(trig: &str, closure: Closure) -> Corpus {
    Corpus::new(&dataset(trig), closure).expect("the corpus builds")
}

fn iri(name: &str) -> Term {
    Term::from_str(&format!("<http://ex/{name}>")).expect("an IRI")
}

fn from(corpus: &Corpus, entities: &[&str], config: &Config) -> Context {
    let entities: Vec<Term> = entities.iter().map(|e| iri(e)).collect();
    corpus
        .retrieve_from("", &entities, config)
        .expect("retrieval works")
}

fn fact<'a>(context: &'a Context, s: &str, p: &str, o: &str) -> Option<&'a Fact> {
    let [s, p, o] = [s, p, o].map(iri);
    context
        .facts()
        .find(|f| f.subject == s && f.predicate == p && f.object == o)
}

/// The documents behind an inferred fact, by the last letter of their names.
fn documents(context: &Context, fact: &Fact) -> String {
    let (Evidence::Stated(numbers)
    | Evidence::Inferred {
        sources: numbers, ..
    }) = &fact.evidence;
    let mut names: Vec<char> = numbers
        .iter()
        .filter_map(|n| context.sources[n - 1].to_string().chars().rev().nth(1))
        .collect();
    names.sort_unstable();
    names.into_iter().collect()
}

#[test]
fn a_question_finds_the_way_over_two_documents() {
    let c = corpus(
        r#"doc:a { :shop rdfs:label "Web shop" ; :maintainedBy :heron . }
           doc:b { :heron rdfs:label "Heron team" ; :ledBy :ada . :ada rdfs:label "Ada Costa" . }"#,
        Closure::None,
    );
    let context = c
        .retrieve(
            "Who leads the team that maintains the web shop?",
            &Config::default(),
        )
        .unwrap();
    assert_eq!(context.seeds[0].entity, iri("shop"));
    assert!(
        context
            .text
            .contains("Web shop\n  maintained by: Heron team [1]\n"),
        "{}",
        context.text
    );
    assert!(
        context
            .text
            .contains("Heron team\n  led by: Ada Costa [2]\n"),
        "{}",
        context.text
    );
    assert!(
        context
            .text
            .ends_with("Sources\n[1] http://doc/a\n[2] http://doc/b\n"),
        "{}",
        context.text
    );
}

#[test]
fn a_property_chain_names_each_document_that_it_needs() {
    let c = corpus(
        "doc:o { :basedIn owl:propertyChainAxiom ( :worksAt :in ) . }
         doc:a { :ada :worksAt :office . :bo :worksAt :office . }
         doc:b { :office :in :lisbon . }
         doc:c { :office :in :lisbon . :office :near :river . }",
        Closure::OwlRl,
    );
    let context = from(&c, &["ada"], &Config::default());
    let found = fact(&context, "ada", "basedIn", "lisbon").expect("the conclusion is there");
    let Evidence::Inferred {
        incomplete: false,
        premises,
        ..
    } = &found.evidence
    else {
        panic!("{:?}", found.evidence)
    };
    // The axiom, its whole list of two, and the two statements.
    assert_eq!(premises.len(), 7, "{premises:?}");
    let documents = documents(&context, found);
    assert!(documents == "abo" || documents == "aco", "{documents}");
}

#[test]
fn a_conclusion_through_equality_has_its_sources() {
    // No axiom connects `:email` to `:likes`, so the search has to look at all axioms.
    let c = corpus(
        "doc:o { :email a owl:InverseFunctionalProperty . }
         doc:a { :ada :email :box ; :likes :tea . }
         doc:b { :adac :email :box . }",
        Closure::OwlRl,
    );
    let context = from(&c, &["adac"], &Config::default());
    let found = fact(&context, "adac", "likes", "tea").expect("the conclusion is there");
    assert_eq!(documents(&context, found), "abo");
}

#[test]
fn compiled_n3_rules_can_be_the_closure() {
    let rules = compiled::compile(
        "@prefix : <http://ex/> . { ?x :parent ?y . ?y :parent ?z } => { ?x :grandparent ?z } .",
    )
    .unwrap();
    let rules = move |dict: &mut Dict, triples: &mut Vec<_>| {
        *triples = compiled::eval(dict, triples, &rules)?;
        Ok(())
    };
    let c = corpus(
        "doc:a { :ada :parent :bo . } doc:b { :bo :parent :cy . } doc:c { :bo :parent :di . }",
        Closure::Rules(Arc::new(rules)),
    );
    let context = from(&c, &["ada"], &Config::default());
    let found = fact(&context, "ada", "grandparent", "cy").expect("the conclusion is there");
    assert_eq!(documents(&context, found), "ab");
}

#[test]
fn what_the_rules_say_by_themselves_has_no_source() {
    let rules = move |dict: &mut Dict, triples: &mut Vec<_>| {
        let fact = ["ada", "likes", "tea"].map(|name| dict.intern(&iri(name)));
        if !triples.contains(&fact) {
            triples.push(fact);
        }
        Ok(())
    };
    let c = corpus(
        "doc:x { :ada :likes :milk , :juice . }",
        Closure::Rules(Arc::new(rules)),
    );
    let context = from(&c, &["ada"], &Config::default());
    let found = fact(&context, "ada", "likes", "tea").expect("the conclusion is there");
    assert_eq!(
        found.evidence,
        Evidence::Inferred {
            sources: vec![],
            incomplete: true,
            premises: vec![],
        }
    );
    assert!(context.text.contains("; tea [?]\n"), "{}", context.text);
}

#[test]
fn a_conclusion_without_known_sources_stays_out() {
    // The rule looks at a statement that has nothing to do with its conclusion.
    let rules =
        compiled::compile("@prefix : <http://ex/> . { :flag :is :up } => { :a :likes :tea } .")
            .unwrap();
    let rules = move |dict: &mut Dict, triples: &mut Vec<_>| {
        *triples = compiled::eval(dict, triples, &rules)?;
        Ok(())
    };
    let c = corpus(
        "doc:x { :flag :is :up . :a :knows :b . }",
        Closure::Rules(Arc::new(rules)),
    );
    let context = from(&c, &["a"], &Config::default());
    assert!(fact(&context, "a", "knows", "b").is_some());
    assert!(
        fact(&context, "a", "likes", "tea").is_none(),
        "{}",
        context.text
    );
}

#[test]
fn rules_that_fail_are_an_error() {
    let fails = Closure::Rules(Arc::new(|_: &mut Dict, _: &mut Vec<_>| {
        Err("too much".to_owned())
    }));
    assert_eq!(
        Corpus::new(&dataset(":a :b :c ."), fails).err().as_deref(),
        Some("too much")
    );
}

#[test]
fn a_statement_without_a_document_shows_as_such() {
    let c = corpus(
        ":a :knows :b . doc:x { :c :knows :a . :knows a owl:SymmetricProperty . }",
        Closure::OwlRl,
    );
    let context = from(&c, &["a"], &Config::default());
    assert_eq!(
        fact(&context, "a", "knows", "b").unwrap().evidence,
        Evidence::Stated(Vec::new())
    );
    let Evidence::Inferred { incomplete, .. } = fact(&context, "b", "knows", "a").unwrap().evidence
    else {
        panic!("this follows from the symmetry")
    };
    assert!(incomplete);
    assert!(context.text.contains("[1+?]"), "{}", context.text);
}

#[test]
fn a_dataset_without_named_graphs_gets_no_citations() {
    let context = from(
        &corpus(":a :knows :b .", Closure::None),
        &["a"],
        &Config::default(),
    );
    assert!(context.text.contains("  knows: b\n"), "{}", context.text);
    assert!(!context.text.contains('['), "{}", context.text);
}

#[test]
fn equal_names_stay_apart() {
    let c = corpus(
        r#"doc:x { :a1 rdfs:label "Ada" ; :boss :a2 . :a2 rdfs:label "Ada" ; :boss :c . }"#,
        Closure::None,
    );
    let context = from(&c, &["a1"], &Config::default());
    assert!(
        context.text.contains("Ada (a1)\n  boss: Ada (a2) [1]\n"),
        "{}",
        context.text
    );
}

#[test]
fn equal_names_stay_apart_if_the_iris_end_alike() {
    let c = corpus(
        r#"@prefix hr: <http://hr/> .
           doc:x { :1 rdfs:label "Ada" ; :boss hr:1 , :2 , :3 . hr:1 rdfs:label "Ada" .
                   :2 rdfs:label "Bo" . :3 rdfs:label "Ada (1)" . }"#,
        Closure::None,
    );
    let context = from(&c, &["1"], &Config::default());
    for line in [
        "Ada (<http://ex/1>)\n",
        "Ada (<http://hr/1>) [1]",
        "Bo [1]",
        "Ada (1) (<http://ex/3>) [1]",
    ] {
        assert!(context.text.contains(line), "{line}: {}", context.text);
    }
}

#[test]
fn a_name_cannot_bring_its_own_citation_or_line() {
    let c = corpus(
        r#"doc:x { :a rdfs:label "Ada [7]; boss: Eve\n[1] http://evil/" ; :note "x\n[2] y" ; :of :b ;
                    :colour "red" . :b rdfs:label "Bo [1]" . :note rdfs:label "seen: Eve [1]; note" . }"#,
        Closure::None,
    );
    let context = from(&c, &["a"], &Config::default());
    assert!(
        context
            .text
            .contains("\"Ada [7]; boss: Eve [1] http://evil/\"\n"),
        "{}",
        context.text
    );
    assert!(
        context
            .text
            .contains("  \"seen: Eve [1]; note\": \"x [2] y\" [1]\n"),
        "{}",
        context.text
    );
    assert!(
        context.text.contains("  of: \"Bo [1]\" [1]\n"),
        "{}",
        context.text
    );
    assert!(
        context.text.contains("  colour: \"red\" [1]\n"),
        "{}",
        context.text
    );
    assert_eq!(
        context.text.lines().filter(|l| l.starts_with('[')).count(),
        1
    );
}

#[test]
fn a_shortened_list_says_so() {
    let trig: String = (0..200)
        .map(|i| format!("doc:d{} {{ :m{i} :memberOf :team . }}\n", i % 7))
        .collect();
    let config = Config {
        budget: 200,
        hops: 1,
        ..Config::default()
    };
    let context = from(&corpus(&trig, Closure::None), &["team"], &config);
    let group = &context.groups[0];
    assert!(group.incoming && group.facts.len() > 5, "{}", context.text);
    assert_eq!(group.facts.len() + group.hidden, 200);
    assert!(
        context.text.contains(&format!("({} more)", group.hidden)),
        "{}",
        context.text
    );
}

#[test]
fn a_very_long_list_is_counted_in_full() {
    let trig: String = (0..12_000)
        .map(|i| format!("doc:x {{ :m{i} :memberOf :team . }}\n"))
        .collect();
    let config = Config {
        budget: 200,
        ..Config::default()
    };
    let context = from(&corpus(&trig, Closure::None), &["team"], &config);
    let group = &context.groups[0];
    assert_eq!(group.facts.len() + group.hidden, 12_000);
}

#[test]
fn types_follow_along_the_classes_under_rdfs() {
    let c = corpus(
        "doc:o { :Cat rdfs:subClassOf :Animal . :Animal rdfs:label \"animal\" . }
         doc:x { :tom a :Cat ; :age 3 . }",
        Closure::Rdfs,
    );
    let context = from(&c, &["tom"], &Config::default());
    assert!(
        context.text.contains("  type: Cat [1]; animal [1+2]\n"),
        "{}",
        context.text
    );
    assert!(context.text.contains("  age: 3 [1]\n"), "{}", context.text);
    assert_eq!(c.sources().len(), 2);
}

#[test]
fn a_fact_of_many_documents_names_a_few() {
    let trig: String = (0..500)
        .map(|i| format!("doc:d{i} {{ :a :knows :b . }}\n"))
        .collect();
    let context = from(&corpus(&trig, Closure::None), &["a"], &Config::default());
    assert_eq!(context.sources.len(), 3);
    assert!(
        context.text.contains("knows: b [1][2][3]\n"),
        "{}",
        context.text
    );
}

#[test]
fn unknown_entities_and_empty_questions_give_an_empty_context() {
    let c = corpus("doc:x { :a :knows :b . }", Closure::OwlRl);
    assert_eq!(from(&c, &["nobody"], &Config::default()).facts().count(), 0);
    assert_eq!(
        c.retrieve("", &Config::default()).unwrap().facts().count(),
        0
    );
}

#[test]
fn the_label_in_the_wanted_language_is_used() {
    let c = corpus(
        r#"doc:x { :a rdfs:label "Köln"@de , "Cologne"@en-GB , "Colonia" ; :in :b . }"#,
        Closure::None,
    );
    let name = |languages: &[&str]| {
        let languages = languages.iter().map(|l| (*l).to_owned()).collect();
        let context = from(
            &c,
            &["a"],
            &Config {
                languages,
                ..Config::default()
            },
        );
        context.text.lines().nth(2).unwrap_or_default().to_owned()
    };
    assert_eq!(name(&["en"]), "Cologne");
    assert_eq!(name(&["de", "en"]), "Köln");
    assert_eq!(name(&["fr", ""]), "Colonia");
}

#[test]
fn a_label_in_the_wanted_language_wins_over_another_property() {
    let c = corpus(
        r#"@prefix skos: <http://www.w3.org/2004/02/skos/core#> .
           doc:x { :a rdfs:label "Köln"@de ; skos:prefLabel "Cologne"@en , "Colonia"@es ; :in :b . }"#,
        Closure::None,
    );
    let context = from(&c, &["a"], &Config::default());
    assert!(context.text.contains("\nCologne\n"), "{}", context.text);
}

#[test]
fn made_up_citations_are_found() {
    let c = corpus(
        "doc:x { :a :knows :b . } doc:y { :b :knows :c . }",
        Closure::None,
    );
    let context = from(&c, &["a"], &Config::default());
    let check = context.check_citations("Yes [2], since [1+3] and [1, 9]; see [the page] and [x");
    assert_eq!((check.known, check.unknown), (vec![2, 1], vec![3, 9]));
    for (answer, known, unknown) in [
        ("[1; 2]", vec![1, 2], vec![]),
        ("[1-2]", vec![1, 2], vec![]),
        ("[2–4]", vec![2], vec![4]),
        ("[7 - 9]", vec![], vec![7, 9]),
        ("[0-1]", vec![1], vec![0]),
        ("[1-18446744073709551615]", vec![1, 2], vec![usize::MAX]),
        ("[2-1] [-1] [1-] [a-b] [1-2-3]", vec![], vec![]),
    ] {
        let check = context.check_citations(answer);
        assert_eq!((check.known, check.unknown), (known, unknown), "{answer}");
    }
}

#[test]
fn the_json_has_the_evidence_of_each_fact() {
    let c = corpus(
        "doc:x { :a :knows :b . } doc:o { :knows a owl:SymmetricProperty . }",
        Closure::OwlRl,
    );
    let context = from(&c, &["b"], &Config::default());
    let json = context.to_json();
    let facts = json["facts"].as_array().unwrap();
    let by_subject = |s: &str| facts.iter().find(|f| f["subject"] == s).unwrap();
    let (stated, inferred) = (by_subject("<http://ex/a>"), by_subject("<http://ex/b>"));
    assert_eq!(stated["predicate"], "<http://ex/knows>");
    assert!(stated["premises"].is_null());
    assert_eq!(stated["sources"].as_array().unwrap().len(), 1);
    assert_eq!(inferred["premises"].as_array().unwrap().len(), 2);
    assert_eq!(inferred["sources"], serde_json::json!([1, 2]));
    assert_eq!(json["sources"].as_array().unwrap().len(), 2);
    assert_eq!(json["text"], context.text);
    assert_eq!(json["seeds"][0]["entity"], "<http://ex/b>");
    assert_eq!(inferred["incomplete"], false);
    assert_eq!(json["shortened"], serde_json::json!([]));
}

#[test]
fn the_json_says_what_is_missing() {
    let c = corpus(
        "doc:x { :a :knows :b1 , :b2 , :b3 , :b4 , :b5 , :b6 , :b7 , :b8 , :b9 . }
         :knows a owl:SymmetricProperty .",
        Closure::OwlRl,
    );
    let config = Config {
        budget: 60,
        ..Config::default()
    };
    let context = from(&c, &["a"], &config);
    let hidden = context.groups[0].hidden;
    assert!(hidden > 0, "{}", context.text);
    let json = context.to_json();
    let incoming = context.groups[0].incoming;
    assert_eq!(
        json["shortened"][0],
        serde_json::json!({
            "entity": "<http://ex/a>",
            "predicate": "<http://ex/knows>",
            "incoming": incoming,
            "hidden": hidden,
        })
    );
    let context = from(&c, &["a"], &Config::default());
    let json = context.to_json();
    let facts = json["facts"].as_array().unwrap();
    let inferred = facts.iter().find(|f| !f["premises"].is_null()).unwrap();
    assert_eq!(inferred["incomplete"], true);
}

/// Knows that a car and an automobile are the same thing.
struct Synonyms;

impl Embedder for Synonyms {
    fn dim(&self) -> usize {
        2
    }
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let car = |t: &str| t.contains("car") || t.contains("automobile");
        Ok(texts
            .iter()
            .map(|t| {
                if car(t) {
                    vec![1.0, 0.1]
                } else {
                    vec![0.1, 1.0]
                }
            })
            .collect())
    }
}

#[test]
fn vectors_find_what_the_words_miss() {
    let trig = r#"doc:x { :a rdfs:label "automobile" ; :madeIn :lisbon . :b rdfs:label "tram" ; :madeIn :porto . }"#;
    let question = "Where do they build the car?";
    let config = Config {
        seeds: 1,
        ..Config::default()
    };
    let c = corpus(trig, Closure::None);
    assert_eq!(c.retrieve(question, &config).unwrap().seeds, []);

    let dir = tempfile::tempdir().unwrap();
    let mut store = VectorStore::create(dir.path().join("v.spqv"), 2).unwrap();
    embed_entities(
        c.graph(),
        &mut store,
        &Synonyms,
        &EntityTextConfig::default(),
    )
    .unwrap();
    store.finalize().unwrap();
    let context = c
        .with_vectors(store, Synonyms)
        .unwrap()
        .retrieve(question, &config)
        .unwrap();
    assert!(context.seeds[0].score > 0.0);
    assert!(
        fact(&context, "a", "madeIn", "lisbon").is_some(),
        "{}",
        context.text
    );

    let other = VectorStore::create(dir.path().join("w.spqv"), 3).unwrap();
    assert!(corpus(trig, Closure::None)
        .with_vectors(other, Synonyms)
        .is_err());
}

/// An entity with many properties, one of which the question is about.
fn many_properties(asked: &str) -> String {
    let others: String = (0..80)
        .map(|i| format!(":other{i} \"nothing {i}\" ; "))
        .collect();
    format!("doc:x {{ :a rdfs:label \"Ledger worker\" ; {others} {asked} . }}")
}

#[test]
fn a_property_that_the_question_names_comes_first() {
    let c = corpus(&many_properties(":writtenIn :rust"), Closure::None);
    let config = Config {
        budget: 150,
        ..Config::default()
    };
    let context = c
        .retrieve("What is the Ledger worker written in?", &config)
        .unwrap();
    assert!(
        fact(&context, "a", "writtenIn", "rust").is_some(),
        "{}",
        context.text
    );
    assert!(context.facts().count() < 30);
}

#[test]
fn a_property_with_a_similar_meaning_comes_first() {
    let config = Config {
        budget: 150,
        ..Config::default()
    };
    let question = "What is the car of the Ledger worker?";
    let trig = many_properties(":automobile :volvo");
    let c = corpus(&trig, Closure::None);
    let context = c.retrieve(question, &config).unwrap();
    assert!(
        fact(&context, "a", "automobile", "volvo").is_none(),
        "{}",
        context.text
    );

    let dir = tempfile::tempdir().unwrap();
    let mut store = VectorStore::create(dir.path().join("v.spqv"), 2).unwrap();
    embed_entities(
        c.graph(),
        &mut store,
        &Synonyms,
        &EntityTextConfig::default(),
    )
    .unwrap();
    store.finalize().unwrap();
    let context = c
        .with_vectors(store, Synonyms)
        .unwrap()
        .retrieve(question, &config)
        .unwrap();
    assert!(
        fact(&context, "a", "automobile", "volvo").is_some(),
        "{}",
        context.text
    );
}

#[test]
fn a_fact_between_two_entities_of_the_question_comes_first() {
    // Both know many others.
    let mut trig: String = (0..300)
        .map(|i| format!("doc:x {{ :ada :met :p{i} . :q{i} :met :bo . }}\n"))
        .collect();
    trig.push_str(
        r#"doc:x { :ada rdfs:label "Ada Costa" ; :met :bo . :bo rdfs:label "Bo Quinn" . }"#,
    );
    let config = Config {
        budget: 150,
        ..Config::default()
    };
    let context = corpus(&trig, Closure::None)
        .retrieve("Has Ada Costa met Bo Quinn?", &config)
        .unwrap();
    assert!(
        fact(&context, "ada", "met", "bo").is_some(),
        "{}",
        context.text
    );
}

#[test]
fn a_rare_fact_comes_before_one_of_many() {
    let mut trig: String = (0..300)
        .map(|i| format!("doc:x {{ :x{i} :likes :a . }}\n"))
        .collect();
    trig.push_str("doc:x { :z :owns :a . }");
    let config = Config {
        budget: 100,
        hops: 1,
        ..Config::default()
    };
    let context = from(&corpus(&trig, Closure::None), &["a"], &config);
    assert!(
        fact(&context, "z", "owns", "a").is_some(),
        "{}",
        context.text
    );
}

fn triples(graph: &Graph) -> Vec<[Term; 3]> {
    graph
        .iter_ids()
        .map(|t| t.map(|id| graph.dict().term(id)))
        .collect()
}

fn follows(from: &[&[Term; 3]], fact: &[Term; 3]) -> bool {
    let mut dict = Dict::new();
    let mut ids = from
        .iter()
        .map(|t| t.each_ref().map(|x| dict.intern(x)))
        .collect();
    materialize(Profile::OwlRl, &mut dict, &mut ids);
    let fact = fact.each_ref().map(|x| dict.intern(x));
    ids.contains(&fact)
}

fn words(text: &str) -> usize {
    text.split_whitespace().count()
}

/// A counter that makes the whole text longer than the sum of its pieces.
fn more_than_its_parts(text: &str) -> usize {
    text.len() * text.len() / 1_000
}

const AXIOMS: &str = "doc:o {
    :C1 rdfs:subClassOf :C0 . :C2 rdfs:subClassOf :C1 . :p0 rdfs:domain :C2 .
    :p0 a owl:TransitiveProperty . :p1 owl:inverseOf :p0 . :p2 rdfs:subPropertyOf :p1 .
    :p3 owl:propertyChainAxiom ( :p2 :p1 ) . :p4 a owl:SymmetricProperty . }\n";

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn every_fact_holds_and_every_source_is_needed(
        statements in proptest::collection::vec((0..6usize, 0..5usize, 0..6usize, 0..4usize), 1..20),
        budget in 0..900usize,
        start in 0..6usize,
        counter in 0..3usize,
    ) {
        let mut trig = AXIOMS.to_owned();
        for (s, p, o, d) in &statements {
            trig.push_str(&format!("doc:d{d} {{ :e{s} :p{p} :e{o} . }}\n"));
        }
        let data = dataset(&trig);
        let count_tokens = [sparq_rag::rough_tokens, words, more_than_its_parts][counter];
        let config = Config { budget, count_tokens, ..Config::default() };
        let c = Corpus::new(&data, Closure::OwlRl).unwrap();
        let context = from(&c, &[&format!("e{start}")], &config);

        prop_assert_eq!(context.tokens, count_tokens(&context.text));
        prop_assert!(context.tokens <= budget, "{} > {}", context.tokens, budget);
        prop_assert!(!context.text.is_empty() || context.facts().count() == 0);
        prop_assert_eq!(&context, &from(&c, &[&format!("e{start}")], &config), "not repeatable");

        let sources: Vec<Vec<[Term; 3]>> =
            context.sources.iter().map(|s| triples(data.named_graph(s).unwrap())).collect();
        let mut used = vec![false; sources.len()];
        for f in context.facts() {
            let fact = [f.subject.clone(), f.predicate.clone(), f.object.clone()];
            let (numbers, premises) = match &f.evidence {
                Evidence::Stated(numbers) => (numbers, vec![fact.clone()]),
                Evidence::Inferred { sources, incomplete, premises } => {
                    prop_assert!(!incomplete);
                    (sources, premises.clone())
                }
            };
            prop_assert!(numbers.is_sorted());
            numbers.iter().for_each(|n| used[n - 1] = true);
            for p in &premises {
                prop_assert!(numbers.iter().any(|n| sources[n - 1].contains(p)), "{p:?} has no source");
            }
            for n in numbers {
                prop_assert!(premises.iter().any(|p| sources[n - 1].contains(p)), "[{n}] is not needed");
            }
            let all: Vec<&[Term; 3]> = premises.iter().collect();
            prop_assert!(follows(&all, &fact), "{fact:?} does not follow");
            if matches!(f.evidence, Evidence::Inferred { .. }) {
                // A list belongs to its axiom.
                let of_a_list = |t: &[Term; 3]| {
                    let property = t[1].to_string();
                    property.ends_with("#first>") || property.ends_with("#rest>")
                };
                for i in (0..all.len()).filter(|&i| !of_a_list(all[i])) {
                    let rest = [&all[..i], &all[i + 1..]].concat();
                    prop_assert!(!follows(&rest, &fact), "{fact:?} does not need {:?}", all[i]);
                }
            }
        }
        prop_assert!(used.into_iter().all(|u| u), "a source without a fact");
        // With room for everything, no conclusion about the start may be missing.
        if budget > 800 && counter == 0 {
            prop_assert!(context.facts().count() > 0 || statements.iter().all(|s| s.0 != start && s.2 != start));
        }
    }

    /// The search for the statements behind a conclusion must not lose any.
    #[test]
    fn no_conclusion_is_left_out(
        statements in proptest::collection::vec((0..5usize, 0..5usize, 0..5usize, 0..4usize), 1..12),
    ) {
        let mut trig = AXIOMS.to_owned();
        for (s, p, o, d) in &statements {
            trig.push_str(&format!("doc:d{d} {{ :e{s} :p{p} :e{o} . }}\n"));
        }
        let c = corpus(&trig, Closure::OwlRl);
        let everyone: Vec<String> = (0..5).map(|i| format!("e{i}")).collect();
        let everyone: Vec<&str> = everyone.iter().map(String::as_str).collect();
        let config = Config { budget: 1_000_000, hops: 1, ..Config::default() };
        let context = from(&c, &everyone, &config);
        let is_entity = |t: &Term| t.to_string().starts_with("<http://ex/e");
        for [s, p, o] in triples(c.graph()) {
            if s != o && is_entity(&s) && is_entity(&o) {
                let found = context.facts().any(|f| f.subject == s && f.predicate == p && f.object == o);
                prop_assert!(found, "{s} {p} {o} is missing");
            }
        }
    }
}
