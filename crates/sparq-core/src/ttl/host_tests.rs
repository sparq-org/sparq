//! [`parse_with`] and what a [`Host`] decides.

use super::{parse_with, Host};
use crate::dict::{Dict, Id};
use std::borrow::Cow;

/// Answers everything differently from a `Graph`, and writes down what it is told.
#[derive(Default)]
struct Other {
    base: String,
    prefixes: Vec<(String, String)>,
    lists: Vec<Vec<Id>>,
    anonymous: Vec<usize>,
}

impl Host for Other {
    const RDF_12: bool = false;
    const OBJECTS_FIRST: bool = true;
    const LISTS: bool = true;

    fn resolve<'t>(&self, reference: Cow<'t, str>) -> Option<Cow<'t, str>> {
        (reference != "no").then(|| Cow::Owned(format!("{}{reference}", self.base)))
    }
    fn set_base(&mut self, iri: String) -> Option<()> {
        self.base = iri;
        (self.base != "a:bad").then_some(())
    }
    fn allows(&self, iri: &str) -> bool {
        !iri.contains('%')
    }
    fn is_open(&self, namespace: &str) -> bool {
        namespace == "a:"
    }
    fn prefix(&mut self, name: &str, iri: &str) {
        self.prefixes.push((name.into(), iri.into()));
    }
    fn number(&mut self, written: &str, datatype: &str, dict: &mut Dict) -> Id {
        let kind = datatype.rsplit('#').next().unwrap();
        dict.intern_lit(&format!("{kind} {written}"), "d:number", None)
    }
    fn boolean(&self, value: bool) -> &'static str {
        if value {
            "yes"
        } else {
            "no"
        }
    }
    fn language<'t>(&self, tag: &'t str) -> Cow<'t, str> {
        Cow::Borrowed(tag)
    }
    fn list(&mut self, items: &[Id], dict: &mut Dict) -> Id {
        self.lists.push(items.to_vec());
        dict.intern_blank(&format!("list{}", self.lists.len()))
    }
    fn anonymous(&mut self, at: usize, dict: &mut Dict) -> Id {
        self.anonymous.push(at);
        dict.intern_blank(&format!("at{at}"))
    }
}

/// Keeps every default.
struct Plain;

impl Host for Plain {
    fn resolve<'t>(&self, reference: Cow<'t, str>) -> Option<Cow<'t, str>> {
        Some(reference)
    }
    fn set_base(&mut self, _iri: String) -> Option<()> {
        Some(())
    }
}

/// The triples of `text` read for `host`, each on one line, and the dictionary.
fn read(host: &mut impl Host, text: &str) -> Option<(Vec<String>, Dict)> {
    let (mut dict, mut rows) = (Dict::new(), Vec::new());
    parse_with(text, &[("", "own:")], host, &mut dict, &mut rows)?;
    let line = |row: &[Id; 3]| row.map(|id| dict.term(id).to_string()).join(" ");
    Some((rows.iter().map(line).collect(), dict))
}

#[test]
fn a_host_decides_about_references_and_prefixes() {
    let mut host = Other {
        base: "a:".into(),
        ..Other::default()
    };
    let text = "@prefix x: <x/> . @base <b/> . PREFIX y: <y/> <s> x:p y:o, :z .";
    assert_eq!(
        read(&mut host, text).unwrap().0,
        ["<a:b/s> <a:x/p> <a:b/y/o>", "<a:b/s> <a:x/p> <own:z>"]
    );
    let prefixes = [("x", "a:x/"), ("y", "a:b/y/")].map(|(name, iri)| (name.into(), iri.into()));
    assert_eq!(host.prefixes, prefixes);

    let own = "PREFIX : <mine/> <s> :p :o .";
    let (triples, _) = read(&mut Other::default(), own).unwrap();
    assert_eq!(triples, ["<s> <mine/p> <mine/o>"]);
    // Only names in an open namespace, and those with certain escapes, are asked about.
    let encoded = read(&mut Other::default(), "<s> <p> :%41 .").unwrap().0;
    assert_eq!(encoded, ["<s> <p> <own:%41>"]);

    for declined in [
        "<s> <p> <no> .",
        "BASE <no>",
        "BASE <a:bad>",
        "<s> <p> other:z .",
        r"<s> <p> :a\%b .",
        "PREFIX a: <a:> <s> <p> a:%41 .",
    ] {
        assert!(
            read(&mut Other::default(), declined).is_none(),
            "{declined}"
        );
    }
}

#[test]
fn a_host_decides_about_the_short_forms() {
    let text = "<s> <p> 01, -1.50, 1E3, true, false, \"a\"@EN-gb .";
    let objects = |triples: Vec<String>| -> Vec<String> {
        let object = |line: &String| line.strip_prefix("<s> <p> ").unwrap().to_owned();
        triples.iter().map(object).collect()
    };
    let xsd = "http://www.w3.org/2001/XMLSchema#";
    assert_eq!(
        objects(read(&mut Other::default(), text).unwrap().0),
        [
            "\"integer 01\"^^<d:number>",
            "\"decimal -1.50\"^^<d:number>",
            "\"double 1E3\"^^<d:number>",
            &format!("\"yes\"^^<{xsd}boolean>"),
            &format!("\"no\"^^<{xsd}boolean>"),
            "\"a\"@EN-gb",
        ]
    );
    assert_eq!(
        objects(read(&mut Plain, text).unwrap().0),
        [
            &format!("\"01\"^^<{xsd}integer>"),
            &format!("\"-1.50\"^^<{xsd}decimal>"),
            &format!("\"1E3\"^^<{xsd}double>"),
            &format!("\"true\"^^<{xsd}boolean>"),
            &format!("\"false\"^^<{xsd}boolean>"),
            "\"a\"@en-gb",
        ]
    );
}

#[test]
fn a_host_keeps_lists_and_names_anonymous_nodes() {
    let mut host = Other::default();
    let text = "(<a> (<b>) ()) <p> [] , [ <q> (<c>) ] .";
    let (triples, dict) = read(&mut host, text).unwrap();
    let at = |nth: usize| text.match_indices('[').nth(nth).unwrap().0;
    // All objects come before the triples about them, so the one inside `[…]` is first.
    assert_eq!(
        triples,
        [
            format!("_:at{} <q> _:list4", at(1)),
            format!("_:list3 <p> _:at{}", at(0)),
            format!("_:list3 <p> _:at{}", at(1)),
        ]
    );
    assert_eq!(host.anonymous, [at(0), at(1)]);
    let names = |items: &Vec<Id>| -> Vec<String> {
        items.iter().map(|&id| dict.term(id).to_string()).collect()
    };
    let lists: Vec<_> = host.lists.iter().map(names).collect();
    let expected = [
        vec!["<b>"],
        vec![],
        vec!["<a>", "_:list1", "_:list2"],
        vec!["<c>"],
    ];
    assert_eq!(lists, expected);

    let deep = |depth: usize| format!("<s> <p> {}{} .", "(".repeat(depth), ")".repeat(depth));
    assert!(read(&mut Other::default(), &deep(super::MAX_NESTING)).is_some());
    assert!(read(&mut Other::default(), &deep(super::MAX_NESTING + 2)).is_none());
}

#[test]
fn a_host_without_rdf_12_reads_turtle_1_1_only() {
    for text in [
        "<s> <p> <<( <a> <b> <c> )>> .",
        "<< <a> <b> <c> >> <p> <o> .",
        "<s> <p> << <a> <b> <c> >> .",
        "<s> <p> <o> ~ <r> .",
        "<s> <p> <o> {| <a> <b> |} .",
        "<s> <p> \"a\"@en--ltr .",
        "VERSION \"1.2\"",
        "@version \"1.2\" .",
    ] {
        assert!(read(&mut Other::default(), text).is_none(), "{text}");
        assert!(read(&mut Plain, text).is_some(), "{text}");
    }
    // Graphs are for the loaders of this crate only.
    assert!(read(&mut Plain, "{ <a> <b> <c> }").is_none());
}
