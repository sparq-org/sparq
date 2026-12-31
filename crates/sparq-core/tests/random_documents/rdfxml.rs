//! RDF/XML.

use crate::{check, for_each_document, Load, Random, BASE};
use oxrdf::vocab::rdf;
use oxrdf::{
    BaseDirection, BlankNode, GraphName, Literal, NamedNode, NamedOrBlankNode, Quad, Term, Triple,
};
use sparq_core::Graph;

/// Each document names its own base, so all loaders can read it.
const RDF_XML: &[(&str, Load)] = &[
    ("load_str", |d| Graph::load_str(d, "rdfxml")),
    ("load_str_with_base", |d| {
        Graph::load_str_with_base(d, "rdfxml", "http://other.org/")
    }),
    ("load_str_compressed", |d| {
        Graph::load_str_compressed(d, "rdfxml")
    }),
    ("load_reader", |d| {
        Graph::load_reader(d.as_bytes(), "rdfxml")
    }),
    ("load_dataset", |d| Graph::load_dataset(d, "rdfxml")),
];

#[test]
fn random_rdf_xml() {
    for_each_document(|seed, random| {
        let (document, end, quads, mut random) = Writer::document(random);
        check(seed, &document, &quads, RDF_XML);
        // At least one character of the outermost element is missing.
        let mut end = random.below(end);
        while !document.is_char_boundary(end) {
            end -= 1;
        }
        let part = &document[..end];
        for (loader, load) in RDF_XML {
            assert!(
                load(part).is_err(),
                "seed {seed}: {loader} reads this part of a document:\n{part}\n{part:?}"
            );
        }
    });
}

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const ITS: &str = "http://www.w3.org/2005/11/its";

/// A base IRI, with references and what they mean there, and with the values of `xml:base` that
/// lead from there to another base.
struct Base {
    iri: &'static str,
    references: &'static [(&'static str, &'static str)],
    next: &'static [(&'static str, usize)],
}

const BASES: &[Base] = &[
    Base {
        iri: BASE,
        references: &[
            ("", BASE),
            ("a", "http://example.org/dir/a"),
            ("#a", "http://example.org/dir/doc#a"),
            ("?a=1&amp;b", "http://example.org/dir/doc?a=1&b"),
            ("../a/./b/..", "http://example.org/a/"),
        ],
        next: &[("doc", 0), ("../x/y?z", 1), ("e:", 2)],
    },
    Base {
        iri: "http://example.org/x/y?z",
        references: &[
            ("", "http://example.org/x/y?z"),
            ("/a", "http://example.org/a"),
            ("./a:b", "http://example.org/x/a:b"),
            ("//c.org", "http://c.org"),
            ("é#&#xE9;", "http://example.org/x/é#é"),
        ],
        next: &[("", 1), ("../dir/doc", 0), ("e:#f", 2)],
    },
    Base {
        iri: "e:",
        references: &[
            ("e:a", "e:a"),
            ("#a", "e:#a"),
            ("http://a.org/%20'", "http://a.org/%20'"),
        ],
        next: &[
            ("http://example.org/dir/doc#f", 0),
            ("http://example.org/x/y?z", 1),
        ],
    },
];

/// The document type of the documents that use entities. The first definition of a name counts.
const DOCUMENT_TYPE: &str =
    "<!DOCTYPE rdf:RDF [\r\n<!-- <!ENTITY n 'no'> \" --><!ENTITY n \"n:/\">\
    <!ENTITY n 'no'>\n<!ENTITY % lines 'no'> <!ENTITY lines '&lt;\r\n&#10;\t&apos;' >\t]>";

/// References with an entity.
const ENTITY_REFERENCES: &[(&str, &str)] = &[("&n;", "n:/"), ("&n;a&amp;b", "n:/a&b")];

/// Only the last one needs an entity.
const NAMESPACES: &[(&str, &str)] = &[
    ("http://example.org/ns#", "http://example.org/ns#"),
    ("e:", "e:"),
    ("http://example.org/dir/&#x61;", "http://example.org/dir/a"),
    ("&n;", "n:/"),
];
const PREFIXES: [&str; 3] = ["e:", "f:", ""];

/// Parts of a text, with their meaning in an element and in an attribute.
const CHARACTERS: &[(&str, &str, &str)] = &[
    ("a", "a", "a"),
    ("é😀", "é😀", "é😀"),
    (" ", " ", " "),
    ("\n", "\n", " "),
    ("\r\n", "\n", " "),
    ("\r ", "\n ", "  "),
    ("\t", "\t", " "),
    ("&#10;", "\n", "\n"),
    ("&#xD;", "\r", "\r"),
    ("&#9;", "\t", "\t"),
    ("&#x1F600;", "😀", "😀"),
    ("&amp;", "&", "&"),
    ("&amp;lt;", "&lt;", "&lt;"),
    ("&lt;", "<", "<"),
    ("&gt;", ">", ">"),
    (">", ">", ">"),
    ("&quot;", "\"", "\""),
    ("&apos;", "'", "'"),
    ("'", "'", "'"),
    // Entities of the document type.
    ("&n;", "n:/", "n:/"),
    ("&lines;", "<\n\n\t'", "<   '"),
];

/// Names and values as they stand in the document.
type Attributes = Vec<(String, String)>;

/// What an element inherits.
#[derive(Clone, Copy)]
struct Context {
    base: usize,
    language: &'static str,
    direction: Option<BaseDirection>,
    /// The namespaces of `PREFIXES`.
    namespaces: [Option<usize>; 3],
}

impl Context {
    fn literal(&self, value: String) -> Literal {
        match (self.language, self.direction) {
            ("", _) => Literal::new_simple_literal(value),
            (language, None) => Literal::new_language_tagged_literal(value, language).unwrap(),
            (language, Some(direction)) => {
                Literal::new_directional_language_tagged_literal(value, language, direction)
                    .unwrap()
            }
        }
    }
}

/// Writes a document of RDF/XML and collects its triples.
struct Writer {
    random: Random,
    text: String,
    quads: Vec<Quad>,
    /// Whether the document asks for RDF 1.2: without that, `its:dir` and triple terms don't count.
    version: bool,
    entities: bool,
    nodes: usize,
    ids: usize,
}

impl Writer {
    /// The document, the end of its last element, and its triples.
    fn document(mut random: Random) -> (String, usize, Vec<Quad>, Random) {
        let (version, entities) = (random.percent(80), random.percent(50));
        let mut w = Writer {
            random,
            text: String::new(),
            quads: Vec::new(),
            version,
            entities,
            nodes: 0,
            ids: 0,
        };
        w.write(&[
            "",
            "\u{feff}",
            "<?xml version=\"1.0\"?>\n",
            "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>",
        ]);
        w.write(&["", "\r\n", "<!-- <a> & -->", "<?a <b>?>\n"]);
        if entities {
            w.text.push_str(DOCUMENT_TYPE);
            w.space();
        }

        let mut context = Context {
            base: w.random.below(BASES.len()),
            language: "",
            direction: None,
            namespaces: [Some(0); 3],
        };
        let mut attributes = vec![
            ("xmlns:rdf".to_owned(), RDF.to_owned()),
            ("xmlns:its".to_owned(), ITS.to_owned()),
            (
                "xml:base".to_owned(),
                format!("{}{}", BASES[context.base].iri, w.random.pick(&["", "#f"])),
            ),
        ];
        if version {
            attributes.push(("rdf:version".to_owned(), "1.2".to_owned()));
        }
        for prefix in 0..3 {
            w.namespace(prefix, &mut context, &mut attributes);
        }
        if w.random.percent(20) {
            w.language(&mut context, &mut attributes);
            w.direction(&mut context, &mut attributes);
        }

        let depth = w.random.below(4);
        if w.random.percent(80) {
            w.element("rdf:RDF", attributes, |w| {
                w.space();
                for _ in 0..w.random.below(4) {
                    w.node(context, None, depth);
                    w.space();
                }
            });
        } else {
            w.node(context, Some(attributes), depth);
        }
        let end = w.text.len();
        w.write(&["", "\n", "<!-- end -->", " <?end?>\r\n"]);
        (w.text, end, w.quads, w.random)
    }

    fn write(&mut self, choices: &[&str]) {
        let choice = self.random.pick(choices);
        self.text.push_str(choice);
    }

    /// What can stand between two elements.
    fn space(&mut self) {
        self.write(&[
            "",
            "",
            "",
            " ",
            "\n  ",
            "\r\n",
            "\t",
            "<!-- <e:a> & -->",
            " <?a <e:b>?>\n",
        ]);
    }

    // ---- Elements ----

    /// Writes an element with its attributes in any order.
    fn element<T>(
        &mut self,
        name: &str,
        mut attributes: Attributes,
        content: impl FnOnce(&mut Self) -> T,
    ) -> T {
        for i in (1..attributes.len()).rev() {
            attributes.swap(i, self.random.below(i + 1));
        }
        self.element_in_order(name, &attributes, content)
    }

    fn element_in_order<T>(
        &mut self,
        name: &str,
        attributes: &[(String, String)],
        content: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.text.push('<');
        self.text.push_str(name);
        for (name, value) in attributes {
            self.write(&[" ", " ", "\n", " \t", "\r\n"]);
            self.text.push_str(name);
            self.write(&["=", "=", " = "]);
            let quote = if value.contains('\'') || self.random.percent(50) {
                '"'
            } else {
                '\''
            };
            self.text.push(quote);
            self.text.push_str(value);
            self.text.push(quote);
        }
        self.write(&["", "", " ", "\n"]);
        let end = self.text.len();
        self.text.push('>');
        let result = content(self);
        if self.text.len() == end + 1 && self.random.percent(60) {
            self.text.insert(end, '/');
        } else {
            self.text.push_str(&format!("</{name}"));
            self.write(&[">", ">", " >"]);
        }
        result
    }

    /// Changes for one element and all inside it.
    fn context(&mut self, mut context: Context) -> (Context, Attributes) {
        let mut attributes = Vec::new();
        if self.random.percent(8) {
            self.language(&mut context, &mut attributes);
        }
        if self.random.percent(6) {
            self.direction(&mut context, &mut attributes);
        }
        if self.random.percent(8) {
            let (value, base) = self.random.pick(BASES[context.base].next);
            attributes.push(("xml:base".to_owned(), value.to_owned()));
            context.base = base;
        }
        for prefix in 0..3 {
            if self.random.percent(3) {
                self.namespace(prefix, &mut context, &mut attributes);
            }
        }
        (context, attributes)
    }

    fn language(&mut self, context: &mut Context, attributes: &mut Attributes) {
        context.language = self.random.pick(&["", "en", "ar", "de-ch-1996"]);
        attributes.push(("xml:lang".to_owned(), context.language.to_owned()));
    }

    fn direction(&mut self, context: &mut Context, attributes: &mut Attributes) {
        let directions = [
            ("", None),
            ("ltr", Some(BaseDirection::Ltr)),
            ("rtl", Some(BaseDirection::Rtl)),
        ];
        let (value, direction) = self.random.pick(&directions);
        attributes.push(("its:dir".to_owned(), value.to_owned()));
        if self.version {
            context.direction = direction;
        }
    }

    fn namespace(&mut self, prefix: usize, context: &mut Context, attributes: &mut Attributes) {
        let namespace = self
            .random
            .below(NAMESPACES.len() - usize::from(!self.entities));
        // Only the namespace without a prefix can end.
        let end = prefix == 2 && self.random.percent(50);
        context.namespaces[prefix] = (!end).then_some(namespace);
        attributes.push((
            ["xmlns:e", "xmlns:f", "xmlns"][prefix].to_owned(),
            if end {
                String::new()
            } else {
                NAMESPACES[namespace].0.to_owned()
            },
        ));
    }

    // ---- Nodes ----

    /// Writes an element for a node. `attributes` are those of the first element of a document.
    fn node(
        &mut self,
        context: Context,
        attributes: Option<Attributes>,
        depth: usize,
    ) -> NamedOrBlankNode {
        let (context, mut attributes) = match attributes {
            Some(attributes) => (context, attributes),
            None => self.context(context),
        };
        let subject = self.subject(&context, &mut attributes);
        let name = if self.random.percent(50) {
            "rdf:Description".to_owned()
        } else {
            self.typed(&context, &subject)
        };
        let count = self.random.pick(&[0, 0, 0, 1, 2]);
        self.property_attributes(&context, &subject, count, &mut attributes);
        self.element(&name, attributes, |w| {
            w.properties(context, &subject, depth)
        });
        subject
    }

    /// The name of an element that stands for its own type.
    fn typed(&mut self, context: &Context, subject: &NamedOrBlankNode) -> String {
        let (name, class) = self.name(context, false);
        self.add(subject, &rdf::TYPE.into_owned(), &class.into());
        name
    }

    fn subject(&mut self, context: &Context, attributes: &mut Attributes) -> NamedOrBlankNode {
        match self.random.below(10) {
            0..=4 => self.resource("about", context, attributes).into(),
            5..=6 => self.label("rdf:nodeID", attributes).into(),
            7 => self.id(context, attributes).into(),
            _ => self.new_node().into(),
        }
    }

    fn property_attributes(
        &mut self,
        context: &Context,
        subject: &NamedOrBlankNode,
        count: usize,
        attributes: &mut Attributes,
    ) {
        let mut used = Vec::new();
        for _ in 0..count {
            if self.random.percent(25) {
                if !used.contains(&rdf::TYPE.into_owned()) {
                    let class = self.resource("type", context, attributes);
                    self.add(subject, &rdf::TYPE.into_owned(), &class.into());
                    used.push(rdf::TYPE.into_owned());
                }
                continue;
            }
            let (name, predicate) = self.name(context, true);
            if !used.contains(&predicate) {
                let (value, meaning) = self.characters(true);
                attributes.push((name, value));
                self.add(subject, &predicate, &context.literal(meaning).into());
                used.push(predicate);
            }
        }
    }

    // ---- Properties ----

    fn properties(&mut self, context: Context, subject: &NamedOrBlankNode, depth: usize) {
        self.space();
        let mut members = 0;
        for _ in 0..self.random.below(4) {
            self.property(context, subject, &mut members, depth, false);
            self.space();
        }
    }

    /// Writes an element for a property. `single` asks for one that stands for one triple only, and
    /// `members` counts the `rdf:li` around it.
    fn property(
        &mut self,
        context: Context,
        subject: &NamedOrBlankNode,
        members: &mut usize,
        depth: usize,
        single: bool,
    ) {
        let (context, mut attributes) = self.context(context);
        let (name, predicate) = if self.random.percent(15) {
            *members += 1;
            (
                "rdf:li".to_owned(),
                NamedNode::new(format!("{RDF}_{members}")).unwrap(),
            )
        } else {
            self.name(&context, false)
        };
        let (mut statement, mut reifiers) = (None, Vec::<NamedOrBlankNode>::new());
        if !single {
            if self.random.percent(10) {
                statement = Some(self.id(&context, &mut attributes).into());
            }
            if self.random.percent(8) {
                let (value, reifier) = self.reference(&context);
                attributes.push(("rdf:annotation".to_owned(), value));
                reifiers.push(reifier.into());
            }
            if self.random.percent(8) {
                reifiers.push(self.label("rdf:annotationNodeID", &mut attributes).into());
            }
        }

        let forms = match (single, depth) {
            (true, 0) => 5,
            (true, _) => 6,
            (false, 0) => 7,
            (false, _) => 11,
        };
        let object: Term = match self.random.below(forms) {
            0..=1 => {
                let datatype = self.random.percent(30).then(|| {
                    let (value, datatype) = self.reference(&context);
                    attributes.push(("rdf:datatype".to_owned(), value));
                    datatype
                });
                let text = self.element(&name, attributes, Self::characters_in_parts);
                match datatype {
                    Some(datatype) => Literal::new_typed_literal(text, datatype).into(),
                    None => context.literal(text).into(),
                }
            }
            form @ (2 | 3 | 6) => {
                let object: NamedOrBlankNode = match form {
                    2 => self.resource("resource", &context, &mut attributes).into(),
                    3 => self.label("rdf:nodeID", &mut attributes).into(),
                    _ => self.new_node().into(),
                };
                let count = match form {
                    6 => 1 + self.random.below(2),
                    _ if single => 0,
                    _ => self.random.pick(&[0, 0, 1, 2]),
                };
                self.property_attributes(&context, &object, count, &mut attributes);
                self.element(&name, attributes, Self::space);
                object.into()
            }
            4 => {
                let kind = self
                    .random
                    .pick(&["Literal", "Literal", "literal", "other", ""]);
                attributes.push((self.rdf_name("parseType"), kind.to_owned()));
                let depth = depth.min(2);
                let xml = self.element(&name, attributes, |w| {
                    let namespaces = context
                        .namespaces
                        .map(|namespace| namespace.map_or("", |n| NAMESPACES[n].1));
                    w.xml(namespaces, [""; 4], depth)
                });
                Literal::new_typed_literal(xml, rdf::XML_LITERAL).into()
            }
            5 if depth == 0 || !self.version => {
                self.element(&name, attributes, |_| ());
                context.literal(String::new()).into()
            }
            5 => {
                attributes.push((self.rdf_name("parseType"), "Triple".to_owned()));
                self.element(&name, attributes, |w| w.triple_term(context, depth - 1))
                    .into()
            }
            7..=8 => self.element(&name, attributes, |w| {
                w.space();
                let object = w.node(context, None, depth - 1);
                w.space();
                object.into()
            }),
            9 => {
                attributes.push((self.rdf_name("parseType"), "Resource".to_owned()));
                let object = self.new_node().into();
                self.element(&name, attributes, |w| {
                    w.properties(context, &object, depth - 1)
                });
                object.into()
            }
            _ => {
                attributes.push((self.rdf_name("parseType"), "Collection".to_owned()));
                self.element(&name, attributes, |w| w.collection(context, depth - 1))
                    .into()
            }
        };

        self.add(subject, &predicate, &object);
        if let Some(statement) = statement {
            self.add(
                &statement,
                &rdf::TYPE.into_owned(),
                &rdf::STATEMENT.into_owned().into(),
            );
            self.add(
                &statement,
                &rdf::SUBJECT.into_owned(),
                &subject.clone().into(),
            );
            self.add(
                &statement,
                &rdf::PREDICATE.into_owned(),
                &predicate.clone().into(),
            );
            self.add(&statement, &rdf::OBJECT.into_owned(), &object);
        }
        for reifier in reifiers {
            let triple = Triple::new(subject.clone(), predicate.clone(), object.clone());
            self.add(&reifier, &rdf::REIFIES.into_owned(), &triple.into());
        }
    }

    fn collection(&mut self, context: Context, depth: usize) -> NamedOrBlankNode {
        self.space();
        let mut items = Vec::new();
        for _ in 0..self.random.below(4) {
            items.push(self.node(context, None, depth));
            self.space();
        }
        let mut list: NamedOrBlankNode = rdf::NIL.into_owned().into();
        for item in items.into_iter().rev() {
            let cell = self.new_node().into();
            self.add(&cell, &rdf::FIRST.into_owned(), &item.into());
            self.add(&cell, &rdf::REST.into_owned(), &list.into());
            list = cell;
        }
        list
    }

    /// Writes one node with one triple, which isn't a triple of the document.
    fn triple_term(&mut self, context: Context, depth: usize) -> Triple {
        let outside = std::mem::take(&mut self.quads);
        self.space();
        let (context, mut attributes) = self.context(context);
        let subject = self.subject(&context, &mut attributes);
        let form = self.random.below(4);
        let name = if form == 0 {
            self.typed(&context, &subject)
        } else {
            "rdf:Description".to_owned()
        };
        self.property_attributes(&context, &subject, usize::from(form == 1), &mut attributes);
        self.element(&name, attributes, |w| {
            w.space();
            if form > 1 {
                w.property(context, &subject, &mut 0, depth, true);
                w.space();
            }
        });
        self.space();
        let mut inside = std::mem::replace(&mut self.quads, outside);
        assert_eq!(inside.len(), 1);
        inside.remove(0).into()
    }

    fn add(&mut self, subject: &NamedOrBlankNode, predicate: &NamedNode, object: &Term) {
        self.quads.push(Quad::new(
            subject.clone(),
            predicate.clone(),
            object.clone(),
            GraphName::DefaultGraph,
        ));
    }

    // ---- Names ----

    /// A name for an element or an attribute.
    fn name(&mut self, context: &Context, attribute: bool) -> (String, NamedNode) {
        if self.random.percent(20) {
            let name = self.random.pick(&["value", "_1", "Seq", "first"]);
            return (
                format!("rdf:{name}"),
                NamedNode::new(format!("{RDF}{name}")).unwrap(),
            );
        }
        // An attribute without a prefix has no namespace.
        let prefix = self.random.below(if attribute { 2 } else { 3 });
        let (prefix, namespace) = match context.namespaces[prefix] {
            Some(namespace) => (prefix, namespace),
            None => (0, context.namespaces[0].unwrap()),
        };
        let name = self.random.pick(&["a", "p", "é-1", "a.b", "_"]);
        let iri = format!("{}{name}", NAMESPACES[namespace].1);
        (
            format!("{}{name}", PREFIXES[prefix]),
            NamedNode::new(iri).unwrap(),
        )
    }

    /// Some attributes of RDF can stand without a prefix, as in the first version of RDF/XML.
    fn rdf_name(&mut self, name: &str) -> String {
        format!(
            "{}{name}",
            if self.random.percent(90) { "rdf:" } else { "" }
        )
    }

    /// A reference to an IRI, as it stands in an attribute.
    fn reference(&mut self, context: &Context) -> (String, NamedNode) {
        let entity = self.entities && self.random.percent(20);
        let references = if entity {
            ENTITY_REFERENCES
        } else {
            BASES[context.base].references
        };
        let (value, iri) = self.random.pick(references);
        (value.to_owned(), NamedNode::new(iri).unwrap())
    }

    fn resource(
        &mut self,
        name: &str,
        context: &Context,
        attributes: &mut Attributes,
    ) -> NamedNode {
        let (value, iri) = self.reference(context);
        attributes.push((self.rdf_name(name), value));
        iri
    }

    fn id(&mut self, context: &Context, attributes: &mut Attributes) -> NamedNode {
        self.ids += 1;
        attributes.push((self.rdf_name("ID"), format!("é{}", self.ids)));
        NamedNode::new(format!("{}#é{}", BASES[context.base].iri, self.ids)).unwrap()
    }

    fn label(&mut self, name: &str, attributes: &mut Attributes) -> BlankNode {
        let label = self.random.pick(&["a", "_", "b.c", "é_1", "a-b"]);
        attributes.push((name.to_owned(), label.to_owned()));
        BlankNode::new(format!("label{label}")).unwrap()
    }

    fn new_node(&mut self) -> BlankNode {
        self.nodes += 1;
        BlankNode::new(format!("new{}", self.nodes)).unwrap()
    }

    // ---- Text ----

    /// Characters as they stand in an element or in an attribute, and what they mean there.
    fn characters(&mut self, attribute: bool) -> (String, String) {
        let characters = &CHARACTERS[..CHARACTERS.len() - if self.entities { 0 } else { 2 }];
        let (mut text, mut meaning) = (String::new(), String::new());
        for _ in 0..self.random.below(5) {
            let (written, in_element, in_attribute) = self.random.pick(characters);
            text.push_str(written);
            meaning.push_str(if attribute { in_attribute } else { in_element });
        }
        (text, meaning)
    }

    /// Writes one text, divided by comments and the like, and returns its meaning.
    fn characters_in_parts(&mut self) -> String {
        let mut meaning = String::new();
        for _ in 0..self.random.pick(&[0, 1, 1, 2, 4]) {
            match self.random.below(8) {
                0 => self.text.push_str("<!-- <a>&b -->"),
                1 => self.text.push_str("<?a <b>&c?>"),
                2 => {
                    self.text.push_str("<![CDATA[<a> &amp;\r\n]]]>");
                    meaning.push_str("<a> &amp;\n]");
                }
                _ => {
                    let (text, its_meaning) = self.characters(false);
                    self.text.push_str(&text);
                    meaning.push_str(&its_meaning);
                }
            }
        }
        meaning
    }

    /// Writes the content of an XML literal and returns its canonical form. `namespaces` are those
    /// of `PREFIXES` in the document, `declared` those in the canonical form, with `rdf:` last.
    fn xml(&mut self, namespaces: [&str; 3], declared: [&str; 4], depth: usize) -> String {
        let mut canonical = String::new();
        for _ in 0..self.random.pick(&[0, 1, 1, 2, 4]) {
            match self.random.below(if depth == 0 { 4 } else { 6 }) {
                0 => {
                    self.text.push_str("<!-- <a>&b \r\n-->");
                    canonical.push_str("<!-- <a>&b \n-->");
                }
                1 => {
                    self.text.push_str("<?a <b>&c?>");
                    canonical.push_str("<?a <b>&c?>");
                }
                2 => {
                    self.text.push_str("<![CDATA[<a> &amp;\r\n]]]>");
                    canonical.push_str("&lt;a&gt; &amp;amp;\n]");
                }
                3 => {
                    let (text, meaning) = self.characters(false);
                    self.text.push_str(&text);
                    canonical.push_str(&escape(&meaning, false));
                }
                _ => {
                    let name = self.random.pick(&["a", "a", "e:a", "f:a", "rdf:li"]);
                    let (mut namespaces, mut declared) = (namespaces, declared);
                    let mut attributes = Vec::new();
                    for (prefix, namespace) in namespaces.iter_mut().enumerate() {
                        if self.random.percent(20) {
                            let (text, meaning) = self.random.pick(&[
                                ("e:", "e:"),
                                ("http://example.org/ns#", "http://example.org/ns#"),
                                ("x:&amp;", "x:&"),
                                ("x:&#38;", "x:&"),
                                ("", ""),
                            ]);
                            // Only the namespace without a prefix can end.
                            if prefix == 2 || !text.is_empty() {
                                *namespace = meaning;
                                let name = ["xmlns:e", "xmlns:f", "xmlns"][prefix];
                                attributes.push((name.to_owned(), text.to_owned()));
                            }
                        }
                    }
                    let place = |name: &str| match name.split_once(':') {
                        None => Some(2),
                        Some(("e", _)) => Some(0),
                        Some(("f", _)) => Some(1),
                        Some(("rdf", _)) => Some(3),
                        Some(_) => None,
                    };
                    let [e, f, default] = namespaces;
                    let all = [e, f, default, RDF];
                    let mut used = vec![place(name)];
                    // By namespace, then by name.
                    let mut ordered = std::collections::BTreeMap::new();
                    for name in ["k", "b", "e:k", "e:b", "f:j", "rdf:c", "xml:lang"] {
                        if self.random.percent(20) {
                            let (value, meaning) = self.characters(true);
                            attributes.push((name.to_owned(), value));
                            let namespace = match place(name) {
                                Some(2) => "",
                                Some(place) => all[place],
                                None => "http://www.w3.org/XML/1998/namespace",
                            };
                            if place(name) != Some(2) {
                                used.push(place(name));
                            }
                            let local = name.rsplit(':').next().unwrap();
                            let attribute = format!(" {name}=\"{}\"", escape(&meaning, true));
                            ordered.insert((namespace, local), attribute);
                        }
                    }
                    canonical.push_str(&format!("<{name}"));
                    for (place, name) in [(2, ""), (0, ":e"), (1, ":f"), (3, ":rdf")] {
                        if used.contains(&Some(place)) && declared[place] != all[place] {
                            declared[place] = all[place];
                            let namespace = escape(all[place], true);
                            canonical.push_str(&format!(" xmlns{name}=\"{namespace}\""));
                        }
                    }
                    canonical.extend(ordered.into_values());
                    let content =
                        self.element(name, attributes, |w| w.xml(namespaces, declared, depth - 1));
                    canonical.push_str(&format!(">{content}</{name}>"));
                }
            }
        }
        canonical
    }
}

/// Canonical XML escapes these characters.
fn escape(text: &str, attribute: bool) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' if !attribute => escaped.push_str("&gt;"),
            '"' if attribute => escaped.push_str("&quot;"),
            '\t' if attribute => escaped.push_str("&#x9;"),
            '\n' if attribute => escaped.push_str("&#xA;"),
            '\r' => escaped.push_str("&#xD;"),
            _ => escaped.push(c),
        }
    }
    escaped
}
