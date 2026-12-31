use sparq_core::Graph;
use sparq_introspect::{BuildOptions, Introspection};

fn graph(data: &str) -> Graph {
    Graph::load_str(&format!("@prefix : <http://e/> . {data}"), "turtle").unwrap()
}

#[test]
fn inline_numbers_respect_sample_limit() {
    let g = graph(":s a :T ; :p 12345 .");
    let ix = Introspection::build_with(
        &g,
        &BuildOptions {
            max_sample_chars: 3,
            ..Default::default()
        },
    );
    let p = ix
        .predicates
        .iter()
        .find(|p| p.predicate == "http://e/p")
        .unwrap();
    assert_eq!(p.samples, ["\"1…"]);
    let cp = ix.classes[0]
        .predicates
        .iter()
        .find(|p| p.predicate == "http://e/p")
        .unwrap();
    assert_eq!(cp.samples, p.samples);
}

#[test]
fn distinct_labels_survive_truncation() {
    let g = graph(r#":s :p "A1", "A2", "B" ."#);
    let ix = Introspection::build_with(
        &g,
        &BuildOptions {
            max_sample_chars: 3,
            samples_per_predicate: 2,
            ..Default::default()
        },
    );
    assert_eq!(ix.predicates[0].samples, ["\"A…", "\"B\""]);
}

#[test]
fn seed_in_two_roles_counts_once() {
    let ix = Introspection::build(&graph(":s a :P ; :P :x ."));
    let card = ix.schema_summary_for(&["http://e/P", "http://e/Missing"], 1000);
    assert!(card.starts_with("# Schema for 1/2 seeds\n"), "{card}");
    assert!(card.contains("1 instances") && card.contains("1 triples"));
    assert!(card.contains("no schema for 1 seed(s)"));
}

#[test]
fn budget_stops_at_first_omitted_line() {
    let ix = Introspection::build(&graph(":s a <http://xmlns.com/foaf/0.1/Person> ."));
    assert_eq!(ix.to_text_summary(50), "…\n");
    let header = "# Schema for 1/1 seeds\n## Prefixes\n";
    assert_eq!(
        ix.schema_summary_for(&["http://xmlns.com/foaf/0.1/Person"], header.len() + 40),
        format!("{header}…\n")
    );
}

#[test]
fn schema_namespaces_get_distinct_prefixes() {
    let ix = Introspection::build(&graph(
        ":s a <http://schema.org/Thing>, <https://schema.org/Thing> .",
    ));
    let card = ix.to_text_summary(2000);
    let prefixes: Vec<_> = card
        .lines()
        .filter(|l| l.contains("schema.org/"))
        .map(|l| l.split_once(' ').unwrap().0)
        .collect();
    assert_eq!(prefixes.len(), 2);
    assert_ne!(prefixes[0], prefixes[1], "{card}");
    for prefix in prefixes {
        assert!(card.contains(&format!("### {prefix}Thing ")));
    }
}

#[test]
fn blank_objects_are_not_iri_joins() {
    let ix = Introspection::build(&graph(":s a :Person ; :knows [ a :Friend ] ."));
    assert_eq!(ix.join_hints.distinct, 0);
    let p = ix
        .predicates
        .iter()
        .find(|p| p.predicate == "http://e/knows")
        .unwrap();
    assert_eq!(p.objects.blank, 1);
    assert!(p.inferred_ranges.is_empty());
}

#[test]
fn summaries_identify_blank_objects() {
    let ix = Introspection::build(&graph(":s :knows _:friend ."));
    for card in [
        ix.to_text_summary(2000),
        ix.schema_summary_for(&["http://e/knows"], 1000),
    ] {
        assert!(card.contains("1 obj (blank nodes"), "{card}");
    }
}

#[test]
fn quoted_samples_stay_on_one_line() {
    let ix = Introspection::build(&graph(r#":s :p "a\n\"b\"\\c"@en ."#));
    assert_eq!(ix.predicates[0].samples, [r#""a\n\"b\"\\c"@en"#]);
}

#[test]
fn triple_term_samples_keep_their_iris() {
    let g = graph(":s :claim <<( :a :p :b )>> .");
    let ix = Introspection::build(&g);
    assert_eq!(ix.predicates[0].objects.triple_term, 1);
    let card = ix.to_text_summary(2000);
    assert!(
        card.contains("triple terms, e.g. <<( <http://e/a> <http://e/p> <http://e/b> )>>"),
        "{card}"
    );
}

#[test]
fn histogram_ties_are_stable_across_input_order() {
    let opts = BuildOptions {
        max_classes_per_histogram: 1,
        ..Default::default()
    };
    let build = |data| Introspection::build_with(&graph(data), &opts);
    let a = build(":s a :Z, :A ; :p :s .");
    let b = build(":s a :A, :Z ; :p :s .");
    assert_eq!(a.to_text_summary(2000), b.to_text_summary(2000));
    assert_eq!(a.to_shacl(), b.to_shacl());
}

#[test]
fn sidecar_preserves_fractional_coverage() {
    let mut data = String::new();
    for i in 1..=23 {
        data.push_str(&format!(":s{i} a :T . "));
        if i <= 21 {
            data.push_str(&format!(":s{i} :p :x . "));
        }
    }
    let ix = Introspection::build(&graph(&data));
    let loaded = Introspection::from_json(&ix.to_json()).unwrap();
    let p = loaded.classes[0]
        .predicates
        .iter()
        .find(|p| p.predicate == "http://e/p")
        .unwrap();
    assert_eq!(p.coverage, 21.0 / 23.0);
}

#[test]
fn mixed_objects_are_not_all_iris() {
    let ix = Introspection::build(&graph(":s :knows _:friend, :person ."));
    let card = ix.schema_summary_for(&["http://e/knows"], 1000);
    assert!(card.contains("2 obj (mixed"), "{card}");
}

#[test]
fn declared_classes_are_stable_across_input_order() {
    let build = |classes: &str| {
        Introspection::build(&graph(&format!(
            ":s :p :o . :p <http://www.w3.org/2000/01/rdf-schema#range> {classes} ."
        )))
    };
    let ranges = |ix: Introspection| {
        ix.predicates
            .into_iter()
            .find(|p| p.predicate == "http://e/p")
            .unwrap()
            .declared_ranges
    };
    assert_eq!(ranges(build(":Z, :A")), ranges(build(":A, :Z")));
}

#[test]
fn predicate_labels_describe_each_distribution() {
    let ix = Introspection::build(&graph(r#":s :link :x ; :name "Ada" ; :value :x, :y, 42 ."#));
    let overview = ix.to_text_summary(2000);
    for (name, expected) in [
        ("link", "1 obj (IRIs, e.g. ns1:x)"),
        ("name", r#"1 obj (literals, e.g. "Ada")"#),
        ("value", r#"3 obj (33% literals, e.g. "42")"#),
    ] {
        let detail = ix.schema_summary_for(&[&format!("http://e/{name}")], 1000);
        assert!(detail.starts_with("# Schema for 1/1 seeds\n"), "{detail}");
        for card in [&overview, &detail] {
            assert!(card.lines().any(|line| line.contains(&format!("ns1:{name} —")) && line.ends_with(expected)), "{card}");
        }
    }
}

#[test]
fn namespace_cap_retains_counts_and_glossary() {
    let g = graph(
        r#":s a <http://xmlns.com/foaf/0.1/Person> ;
        <http://xmlns.com/foaf/0.1/name> "Ada" ; :knows :o ."#,
    );
    let ix = Introspection::build_with(
        &g,
        &BuildOptions {
            max_namespaces: 1,
            ..Default::default()
        },
    );
    let vocab = &ix.vocabularies;
    assert_eq!(vocab.distinct, 3);
    assert_eq!(vocab.namespaces.len(), 1);
    assert_eq!(vocab.namespaces[0].namespace, "http://e/");
    assert_eq!((vocab.elided_namespaces, vocab.elided_terms), (2, 3));
    let card = ix.to_text_summary(2000);
    assert!(card.contains("ns1: http://e/ (3 terms)\n"), "{card}");
    assert!(
        card.contains("foaf: http://xmlns.com/foaf/0.1/ — FOAF (people & agents)\n"),
        "{card}"
    );
}

#[test]
fn void_partitions_have_separate_nodes() {
    let ix = Introspection::build(&graph(":a a :A ; :p :x . :b a :B ; :q :y ."));
    let nt = ix.to_void("urn:dataset");
    let triples: Vec<_> = oxttl::NTriplesParser::new()
        .for_slice(nt.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap();
    let partitions = |predicate: &str| {
        triples
            .iter()
            .filter(|t| t.predicate.as_str() == predicate)
            .map(|t| &t.object)
            .collect::<std::collections::HashSet<_>>()
    };
    let classes = partitions("http://rdfs.org/ns/void#classPartition");
    let properties = partitions("http://rdfs.org/ns/void#propertyPartition");
    assert_eq!(classes.len(), 2);
    assert_eq!(properties.len(), 3);
    assert!(classes.is_disjoint(&properties));
}

#[test]
fn summary_shows_only_elided_patterns_in_the_tail_count() {
    let g = graph("<urn:a> <urn:p> 1 . <urn:b> <urn:p> 2 . <urn:c> <urn:q> 3 .");
    let ix = Introspection::build_with(
        &g,
        &BuildOptions {
            max_char_sets: 1,
            ..Default::default()
        },
    );
    let card = ix.to_text_summary(1000);
    assert!(
        card.contains("- {urn:p} × 2 subjects\n… and 1 rarer patterns\n"),
        "{card}"
    );
    assert!(!card.contains("## Prefixes"));
    let full = Introspection::build(&g);
    assert!(!full.to_text_summary(1000).contains("rarer patterns"));
    assert_eq!(
        full.schema_summary_for(&[], 100),
        "# Schema for 0/0 seeds\n"
    );
}

#[test]
fn summary_omits_near_single_valued_average() {
    let mut data = String::from(":s1 :p :y . ");
    for i in 1..=20 {
        data.push_str(&format!(":s{i} a :T ; :p :x . "));
    }
    let card = Introspection::build(&graph(&data)).to_text_summary(1000);
    assert!(card.contains(":p — 20/20 subjects (100%)"), "{card}");
}

#[test]
fn class_seed_shows_range_coverage_and_only_incident_joins() {
    let ix = Introspection::build(&graph(
        ":a a :A ; :p :b . :b a :B ; :q :c . :c a :C ; :r :a . :d a :B .",
    ));
    let card = ix.schema_summary_for(&["http://e/B"], 2000);
    assert!(card.contains("ns1: http://e/\n"), "{card}");
    assert!(
        card.contains("- ns1:q — 1/2 subjects (50%) → ns1:C, e.g. ns1:c"),
        "{card}"
    );
    let joins: Vec<_> = card.lines().filter(|line| line.contains("join:")).collect();
    assert_eq!(
        joins,
        [
            "  join: ns1:A --ns1:p--> ns1:B (1 triples)",
            "  join: ns1:B --ns1:q--> ns1:C (1 triples)",
        ]
    );
}

#[test]
fn seed_glossary_defines_every_used_prefix() {
    let ix = Introspection::build(&graph(
        ":s a <http://xmlns.com/foaf/0.1/Person> ; :city :Paris .",
    ));
    let card = ix.schema_summary_for(&["http://xmlns.com/foaf/0.1/Person"], 1000);
    assert!(
        card.contains("foaf: http://xmlns.com/foaf/0.1/ — FOAF (people & agents)\n"),
        "{card}"
    );
    assert!(card.contains("ns1: http://e/\n"), "{card}");
    assert!(card.contains("### foaf:Person") && card.contains("- ns1:city"));
}

#[test]
fn type_minimalization_follows_only_iri_chains() {
    let g = graph(
        "@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        :s a :Child, :Ancestor, :Other .
        :Child rdfs:subClassOf :Parent, _:anon .
        :Parent rdfs:subClassOf :Ancestor .
        _:anon rdfs:subClassOf :Other .",
    );
    let ix = Introspection::build_with(
        &g,
        &BuildOptions {
            minimalize_types: true,
            ..Default::default()
        },
    );
    let classes: Vec<_> = ix.classes.iter().map(|c| c.class.as_str()).collect();
    assert_eq!(classes, ["http://e/Child", "http://e/Other"]);
}
