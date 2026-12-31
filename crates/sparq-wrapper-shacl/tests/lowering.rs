//! Shapes and the Rust types made for them.

use oxrdf::{Literal, NamedNode, Term};
use sparq_core::Graph;
use sparq_wrapper::TermKind;
use sparq_wrapper_shacl::lower::schema;
use sparq_wrapper_shacl::schema::{Arity, Class, Field, Property, Type, Value, Values};
use sparq_wrapper_shacl::{Error, Options, Schema};

const PREFIXES: &str = "@prefix ex: <http://example.org/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix sh: <http://www.w3.org/ns/shacl#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

const STRICT: Options = Options { allow_unchecked: false };
const LENIENT: Options = Options { allow_unchecked: true };

fn lower(shapes: &str, options: Options) -> Result<Schema, Error> {
    let graph = Graph::load_str(&format!("{PREFIXES}{shapes}"), "turtle");
    schema(&graph.unwrap_or_else(|e| panic!("{e}: {shapes}")), options)
}

fn ex(local: &str) -> String {
    format!("http://example.org/{local}")
}

fn xsd(local: &str) -> String {
    format!("http://www.w3.org/2001/XMLSchema#{local}")
}

fn string(text: &str) -> Term {
    Literal::new_simple_literal(text).into()
}

/// Every part of the types for the shapes that the other tests use too.
#[test]
fn people_have_these_types() {
    let shapes = include_str!("fixtures/people.ttl");
    let found = schema(&Graph::load_str(shapes, "turtle").unwrap(), STRICT).unwrap();
    let text = Values {
        datatypes: Some(vec![xsd("string")]),
        ..Values::default()
    };
    let iri = Values {
        kinds: Some(vec![TermKind::NamedNode]),
        ..Values::default()
    };
    let property = |name: &str, (min, max), values: &Values, arity, value| Property {
        predicate: ex(name),
        min,
        max,
        values: values.clone(),
        has: vec![],
        default: None,
        field: Some(Field {
            name: name.to_owned(),
            arity,
            value,
        }),
        unchecked: vec![],
    };
    let any = Values::default();
    let datatypes = |names: &[&str]| Values {
        datatypes: Some(names.iter().map(|name| xsd(name)).collect()),
        ..Values::default()
    };
    let class = |name| Values {
        classes: vec![vec![ex(name)]],
        ..Values::default()
    };
    let (required, optional, many) = (Arity::Required, Arity::Optional, Arity::Many);
    let country = property("country", (0, Some(1)), &iri, optional, Value::Term("NamedNode"));
    let ty = |name: &str, shape: &str, properties| Type {
        name: name.to_owned(),
        shape: shape.to_owned(),
        classes: vec![],
        focus: Values::default(),
        properties,
        closed: None,
        unchecked: vec![],
    };
    let person = Type {
        classes: vec![ex("Person")],
        focus: iri.clone(),
        closed: Some(
            ["address", "age", "birth", "employer", "friend", "motto", "name", "retired", "role"]
                .into_iter()
                .chain(["score", "type"])
                .map(ex)
                .chain(["http://www.w3.org/1999/02/22-rdf-syntax-ns#type".to_owned()])
                .collect(),
        ),
        ..ty(
            "Person",
            "<http://example.org/PersonShape>",
            vec![
                property("address", (0, Some(2)), &any, many, Value::Nested("Address".into())),
                property("age", (0, Some(1)), &datatypes(&["unsignedByte"]), optional, Value::Scalar("u8")),
                property("birth", (0, Some(1)), &any, optional, Value::Nested("PersonBirth".into())),
                property("employer", (0, Some(1)), &class("Organization"), optional, Value::Ref("Organization".into())),
                property("friend", (0, None), &class("Person"), many, Value::Ref("Person".into())),
                property(
                    "motto",
                    (1, None),
                    &Values {
                        datatypes: Some(vec!["http://www.w3.org/1999/02/22-rdf-syntax-ns#langString".to_owned()]),
                        ..Values::default()
                    },
                    many,
                    Value::Term("LangString"),
                ),
                property("name", (1, Some(1)), &text, required, Value::Scalar("String")),
                Property {
                    field: None,
                    ..property("retired", (0, Some(0)), &any, many, Value::Term("Term"))
                },
                Property {
                    has: vec![NamedNode::new_unchecked(ex("reader")).into()],
                    ..property("role", (1, Some(3)), &any, many, Value::Term("Term"))
                },
                property("score", (0, Some(1)), &datatypes(&["decimal", "integer"]), optional, Value::Term("Literal")),
                Property {
                    default: Some(string("guest")),
                    field: Some(Field {
                        name: "type_".to_owned(),
                        arity: optional,
                        value: Value::Scalar("String"),
                    }),
                    values: Values {
                        one_of: Some(vec![string("guest"), string("member")]),
                        ..text.clone()
                    },
                    ..property("type", (0, Some(1)), &any, optional, Value::Term("Term"))
                },
            ],
        )
    };
    let address = Type {
        closed: Some(vec![ex("city"), ex("country"), ex("street")]),
        ..ty(
            "Address",
            "<http://example.org/AddressShape>",
            vec![
                property("city", (1, Some(1)), &text, required, Value::Scalar("String")),
                country.clone(),
                property("street", (1, Some(1)), &text, required, Value::Scalar("String")),
            ],
        )
    };
    let birth = ty(
        "PersonBirth",
        "the values of <http://example.org/birth> in <http://example.org/PersonShape>",
        vec![
            property("date", (1, Some(1)), &datatypes(&["date"]), required, Value::Term("Literal")),
            property("place", (1, Some(1)), &iri, required, Value::Term("NamedNode")),
        ],
    );
    let located = ty("Located", "<http://example.org/LocatedShape>", vec![country]);
    let wanted = Schema {
        types: vec![address, located, person, birth],
        classes: vec![Class {
            name: "Organization".to_owned(),
            iri: ex("Organization"),
        }],
    };
    assert_eq!(found, wanted);
}

/// The type of the one field of a struct, as Rust writes it.
fn field(shapes: &str) -> String {
    let schema = lower(shapes, STRICT).unwrap_or_else(|e| panic!("{e}: {shapes}"));
    let ty = schema.types.iter().find(|ty| ty.name == "S").expect("a type S");
    let [Property { field: Some(field), .. }] = &ty.properties[..] else {
        panic!("{ty:?}")
    };
    let value = match &field.value {
        Value::Scalar(name) | Value::Term(name) => (*name).to_owned(),
        Value::Ref(name) => format!("Ref<{name}>"),
        Value::Nested(name) => name.clone(),
    };
    match field.arity {
        Arity::Required => format!("{}: {value}", field.name),
        Arity::Optional => format!("{}: Option<{value}>", field.name),
        Arity::Many => format!("{}: Vec<{value}>", field.name),
    }
}

#[test]
fn constraints_choose_the_type_of_a_field() {
    for (constraints, wanted) in [
        ("", "p: Vec<Term>"),
        ("sh:minCount 1", "p: Vec<Term>"),
        ("sh:minCount 2 ; sh:maxCount 2", "p: Vec<Term>"),
        ("sh:maxCount 1", "p: Option<Term>"),
        ("sh:minCount 1 ; sh:maxCount 1", "p: Term"),
        ("sh:nodeKind sh:IRI", "p: Vec<NamedNode>"),
        ("sh:nodeKind sh:BlankNode", "p: Vec<BlankNode>"),
        ("sh:nodeKind sh:Literal", "p: Vec<Literal>"),
        ("sh:nodeKind sh:BlankNodeOrIRI", "p: Vec<NamedOrBlankNode>"),
        ("sh:nodeKind sh:IRIOrLiteral", "p: Vec<Term>"),
        ("sh:nodeKind sh:TripleTerm", "p: Vec<Term>"),
        ("sh:nodeKind ( sh:IRI sh:BlankNode )", "p: Vec<NamedOrBlankNode>"),
        ("sh:datatype xsd:string", "p: Vec<String>"),
        ("sh:datatype xsd:boolean", "p: Vec<bool>"),
        ("sh:datatype xsd:integer", "p: Vec<i128>"),
        ("sh:datatype xsd:nonNegativeInteger", "p: Vec<i128>"),
        ("sh:datatype xsd:positiveInteger", "p: Vec<i128>"),
        ("sh:datatype xsd:nonPositiveInteger", "p: Vec<i128>"),
        ("sh:datatype xsd:negativeInteger", "p: Vec<i128>"),
        ("sh:datatype xsd:long", "p: Vec<i64>"),
        ("sh:datatype xsd:int", "p: Vec<i32>"),
        ("sh:datatype xsd:short", "p: Vec<i16>"),
        ("sh:datatype xsd:byte", "p: Vec<i8>"),
        ("sh:datatype xsd:unsignedLong", "p: Vec<u64>"),
        ("sh:datatype xsd:unsignedInt", "p: Vec<u32>"),
        ("sh:datatype xsd:unsignedShort", "p: Vec<u16>"),
        ("sh:datatype xsd:unsignedByte", "p: Vec<u8>"),
        ("sh:datatype xsd:float", "p: Vec<f32>"),
        ("sh:datatype xsd:double", "p: Vec<f64>"),
        ("sh:datatype xsd:decimal", "p: Vec<Literal>"),
        ("sh:datatype xsd:date", "p: Vec<Literal>"),
        ("sh:datatype ex:own", "p: Vec<Literal>"),
        ("sh:datatype rdf:langString", "p: Vec<LangString>"),
        ("sh:datatype ( xsd:int xsd:string )", "p: Vec<Literal>"),
        // Terms that are all alike.
        ("sh:in ( \"a\" \"b\" )", "p: Vec<String>"),
        ("sh:in ( 1 2 )", "p: Vec<i128>"),
        ("sh:in ( 1 2 ) ; sh:minCount 2", "p: Vec<i128>"),
        ("sh:in ( ex:a ex:b )", "p: Vec<NamedNode>"),
        ("sh:in ( 1 \"x\"^^xsd:integer )", "p: Vec<Term>"),
        ("sh:in ( 1 \"a\" )", "p: Vec<Term>"),
        ("sh:in ( ex:a \"a\" )", "p: Vec<Term>"),
        ("sh:in ( ex:a \"a\" ) ; sh:nodeKind sh:IRI", "p: Vec<NamedNode>"),
        // Classes. Only `ex:T` has a shape of its own.
        ("sh:class ex:T", "p: Vec<Ref<T>>"),
        ("sh:class ex:C , ex:T", "p: Vec<Ref<T>>"),
        ("sh:class ex:D , ex:C", "p: Vec<Ref<C>>"),
        ("sh:class ( ex:C ex:T )", "p: Vec<NamedOrBlankNode>"),
        // Nested structs.
        ("sh:node ex:TShape", "p: Vec<T>"),
        ("sh:node ex:TShape ; sh:class ex:C", "p: Vec<T>"),
        ("sh:and ( ex:TShape )", "p: Vec<T>"),
        ("sh:node ex:TShape , ex:U", "p: Vec<SP>"),
        ("sh:property [ sh:path ex:q ]", "p: Vec<SP>"),
        ("sh:closed true", "p: Vec<SP>"),
        ("sh:node [ sh:property [ sh:path ex:q ] ]", "p: Vec<SP>"),
        ("sh:and ( ex:Q )", "p: Vec<SP>"),
        // Shapes without properties are constraints on the value.
        ("sh:node ex:Plain", "p: Vec<i32>"),
        ("sh:and ( ex:Plain ex:Off )", "p: Vec<i32>"),
        ("sh:node [ sh:hasValue \"a\" ]", "p: Vec<String>"),
        ("sh:node ex:Off", "p: Vec<Term>"),
        // Names.
        ("sh:codeIdentifier \"someName\"", "some_name: Vec<Term>"),
        ("sh:codeIdentifier \"match\"", "match_: Vec<Term>"),
        ("sh:codeIdentifier \"id\"", "id_: Vec<Term>"),
    ] {
        let shapes = format!(
            "ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; {constraints} ] .
             ex:TShape a sh:NodeShape ; sh:targetClass ex:T ; sh:property [ sh:path ex:t ] .
             ex:U a sh:NodeShape ; sh:property [ sh:path ex:u ] .
             ex:Plain a sh:NodeShape ; sh:datatype xsd:int .
             ex:Q sh:path ex:q .
             ex:Off a sh:NodeShape ; sh:deactivated true ; sh:property [ sh:path ex:o ] ."
        );
        assert_eq!(field(&shapes), wanted, "{constraints}");
    }
}

/// Every named shape with properties gets a struct, also where they come from another one.
#[test]
fn shapes_with_properties_or_a_target_become_structs() {
    let schema = lower(
        "ex:Own a sh:NodeShape ; sh:property ex:property .
         ex:property sh:path ex:p ; sh:nodeKind sh:TripleTerm .
         ex:FromNode a sh:NodeShape ; sh:node ex:Own .
         ex:FromAnd a sh:NodeShape ; sh:and ( ex:property ) .
         ex:Closed a sh:NodeShape ; sh:closed true .
         ex:Target a sh:NodeShape ; sh:targetClass ex:T .
         ex:Datatype a sh:NodeShape ; sh:datatype xsd:int .
         ex:FromOff a sh:NodeShape ; sh:node ex:Off .
         ex:Off a sh:NodeShape ; sh:deactivated true ; sh:property ex:property .
         ex:targeted sh:path ex:p ; sh:targetClass ex:U ; sh:property ex:property .
         [] a sh:NodeShape ; sh:property ex:property .",
        STRICT,
    )
    .unwrap();
    let fields = |ty: &Type| {
        let of_property = |p: &Property| {
            assert_eq!(p.values.kinds, Some(vec![TermKind::Triple]));
            p.predicate.clone()
        };
        (ty.name.clone(), ty.properties.iter().map(of_property).collect::<Vec<_>>())
    };
    let wanted = [
        ("Closed", vec![]),
        ("FromAnd", vec![ex("p")]),
        ("FromNode", vec![ex("p")]),
        ("Own", vec![ex("p")]),
        ("Target", vec![]),
    ];
    assert_eq!(
        schema.types.iter().map(fields).collect::<Vec<_>>(),
        wanted.map(|(name, fields)| (name.to_owned(), fields))
    );
}

/// `sh:and` may name a property shape, which then says something about each value.
#[test]
fn a_property_shape_of_the_values_is_a_nested_struct() {
    let shapes = "ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:and ( ex:Q ) ] .
        ex:Q sh:path ex:q ; sh:maxCount 1 ; sh:datatype xsd:int .";
    let schema = lower(shapes, STRICT).unwrap();
    let [s, sp] = &schema.types[..] else { panic!("{schema:?}") };
    assert_eq!((s.name.as_str(), sp.name.as_str()), ("S", "SP"));
    let [Property { field: Some(q), .. }] = &sp.properties[..] else { panic!("{sp:?}") };
    assert_eq!((q.name.as_str(), &q.arity, &q.value), ("q", &Arity::Optional, &Value::Scalar("i32")));
}

/// Several statements about one predicate, from one shape or from others, all hold.
#[test]
fn constraints_on_one_predicate_come_together() {
    let shapes = "ex:S a sh:NodeShape ; sh:node ex:A ; sh:and ( ex:B ex:OnlyP ) ;
        sh:closed true ; sh:ignoredProperties ( ex:p ex:q ex:r ) ;
        sh:property [ sh:path ex:p ; sh:maxCount 3 ; sh:nodeKind sh:IRIOrLiteral ] .
      ex:A a sh:NodeShape ;
        sh:property [ sh:path ex:p ; sh:minCount 1 ; sh:in ( ex:a \"1\" ex:b _:c ) ] .
      ex:B a sh:NodeShape ; sh:closed true ; sh:ignoredProperties ( ex:q ) ;
        sh:property [ sh:path ex:p ; sh:minCount 2 ; sh:maxCount 5 ; sh:nodeKind sh:IRI ] ,
                    [ sh:path ex:q ; sh:deactivated true ; sh:minCount 7 ] .
      ex:OnlyP sh:path ex:p ; sh:hasValue ex:b .";
    let error = lower(shapes, STRICT).unwrap_err().to_string();
    assert!(error.contains("sh:in with a blank node"), "{error}");
    let schema = lower(&shapes.replace("_:c", "ex:c"), STRICT).unwrap();
    let ty = schema.types.iter().find(|ty| ty.name == "S").unwrap();
    assert_eq!(ty.closed, Some(vec![ex("p"), ex("q")]));
    let [p] = &ty.properties[..] else { panic!("{ty:?}") };
    let iri = |name: &str| Term::from(NamedNode::new_unchecked(ex(name)));
    assert_eq!((p.min, p.max, &p.has), (2, Some(3), &vec![iri("b")]));
    assert_eq!(p.values.kinds, Some(vec![TermKind::NamedNode]));
    assert_eq!(p.values.one_of, Some(["a", "b", "c"].map(iri).to_vec()));
}

fn error(shapes: &str) -> String {
    match lower(shapes, STRICT) {
        Ok(schema) => panic!("{schema:?} for {shapes}"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn shapes_that_nothing_conforms_to_are_errors() {
    for (constraints, reason) in [
        ("sh:minCount 2 ; sh:maxCount 1", "sh:minCount is greater than sh:maxCount"),
        ("sh:datatype xsd:int ; sh:nodeKind sh:IRI", "sh:nodeKind excludes the other constraints"),
        ("sh:class ex:C ; sh:nodeKind sh:Literal", "sh:nodeKind excludes the other constraints"),
        ("sh:nodeKind sh:IRI ; sh:node [ sh:nodeKind sh:BlankNode ]", "sh:nodeKind excludes the other constraints"),
        ("sh:class ex:C ; sh:datatype xsd:int", "a literal is no instance of a class"),
        ("sh:datatype xsd:int ; sh:node [ sh:datatype xsd:string ]", "the datatypes exclude each other"),
        ("sh:in ( ex:a ) ; sh:datatype xsd:int", "no term of sh:in"),
        ("sh:in ( \"x\"^^xsd:int ) ; sh:datatype xsd:int", "no term of sh:in"),
        ("sh:in ( ex:a ) ; sh:node [ sh:in ( ex:b ) ]", "no term of sh:in"),
        ("sh:in ( ex:a ) ; sh:hasValue ex:b", "the term of sh:hasValue"),
        ("sh:nodeKind sh:Literal ; sh:hasValue ex:b", "the term of sh:hasValue"),
        ("sh:hasValue 1 , 2 ; sh:maxCount 1", "more terms with sh:hasValue"),
        ("sh:hasValue 1 ; sh:maxCount 0", "more terms with sh:hasValue"),
        ("sh:in ( 1 ) ; sh:minCount 2", "fewer terms than sh:minCount"),
    ] {
        let shapes = format!("ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; {constraints} ] .");
        let error = error(&shapes);
        let start = "<http://example.org/S>: no value of <http://example.org/p> can conform: ";
        assert!(error.starts_with(start) && error.contains(reason), "{constraints}: {error}");
    }
    for (shape, reason) in [
        ("sh:targetClass ex:C ; sh:closed true", "it has a target class, but it is closed"),
        ("sh:class ex:C ; sh:nodeKind sh:Literal ; sh:closed true", "sh:nodeKind excludes"),
    ] {
        let error = error(&format!("ex:S a sh:NodeShape ; {shape} ."));
        assert!(error.starts_with("<http://example.org/S>: no node can conform: "), "{error}");
        assert!(error.contains(reason), "{error}");
    }
    for needed in ["sh:minCount 1", "sh:hasValue 1"] {
        let error = error(&format!(
            "ex:S a sh:NodeShape ; sh:closed true ;
               sh:node [ sh:property [ sh:path ex:p ; {needed} ] , [ sh:path ex:q ] ] ."
        ));
        assert!(error.contains("<http://example.org/p> can conform: the shape is closed"), "{error}");
    }
    // Without a value, or with the default, a closed shape has the property.
    let closed = "ex:S a sh:NodeShape ; sh:closed true ; sh:node ex:T .
        ex:T a sh:NodeShape ; sh:property [ sh:path ex:p ] ,
          [ sh:path ex:q ; sh:minCount 1 ; sh:defaultValue 1 ] .";
    let schema = lower(closed, STRICT).unwrap();
    let fields = schema.types[0].properties.iter().map(|p| (p.max, p.field.is_some()));
    assert_eq!(fields.collect::<Vec<_>>(), [(Some(0), false), (None, true)]);
}

#[test]
fn constraints_that_a_type_cannot_check_are_errors_or_named() {
    let in_shape = "<http://example.org/S>: a Rust type can't check ";
    let on_values = " on the values of <http://example.org/p>";
    for (constraints, what) in [
        ("sh:pattern \"a\"", "sh:pattern"),
        ("sh:or ( [ sh:datatype xsd:int ] [ sh:datatype xsd:string ] )", "sh:or"),
        ("sh:node [ sh:minLength 3 ]", "sh:minLength"),
        ("sh:deactivated [ sh:sparqlExpr \"true\" ]", "sh:deactivated with an expression"),
        ("sh:defaultValue [ sh:sparqlExpr \"1\" ]", "sh:defaultValue"),
        ("sh:defaultValue 1 , 2", "sh:defaultValue"),
        ("sh:hasValue _:b", "sh:hasValue with a blank node or a triple term"),
        ("sh:in ( <<( ex:a ex:b ex:c )>> )", "sh:in with a blank node or a triple term"),
        ("ex:even true", "a constraint component of the shapes graph"),
    ] {
        let shapes = format!(
            "ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; {constraints} ] .
             ex:EvenComponent a sh:ConstraintComponent ; sh:parameter [ sh:path ex:even ] ;
               sh:validator [ a sh:SPARQLAskValidator ; sh:ask \"ASK {{ FILTER($value > 0) }}\" ] ."
        );
        assert_eq!(error(&shapes), format!("{in_shape}{what}{on_values}"), "{constraints}");
        let schema = lower(&shapes, LENIENT).unwrap();
        assert_eq!(schema.types[0].properties[0].unchecked, [what], "{constraints}");
        assert_eq!(schema.types[0].unchecked, [""; 0]);
    }
    for (shape, what) in [
        ("sh:property [ sh:path [ sh:inversePath ex:p ] ]", "the path [ <http://www.w3.org/ns/shacl#inversePath> <http://example.org/p> ]"),
        ("sh:property [ sh:path ex:p ] ; sh:not ex:T", "sh:not"),
        ("sh:property [ sh:path ex:p ] ; sh:closed sh:ByTypes", "sh:closed sh:ByTypes"),
        ("sh:property [ sh:path ex:p ] ; sh:nodeKind sh:IRI {| sh:deactivated true |}", "sh:deactivated on a single constraint"),
    ] {
        let shapes = format!("ex:S a sh:NodeShape ; {shape} . ex:T a sh:NodeShape .");
        assert_eq!(error(&shapes), format!("{in_shape}{what}"), "{shape}");
        assert_eq!(lower(&shapes, LENIENT).unwrap().types[0].unchecked, [what], "{shape}");
    }
    // A struct can't be a literal, also where the constraints are otherwise left out.
    for (shapes, on) in [
        ("ex:S a sh:NodeShape ; sh:nodeKind sh:Literal ; sh:property [ sh:path ex:p ] .", ""),
        ("ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:datatype xsd:int ; sh:closed true ] .", on_values),
    ] {
        let error = lower(shapes, LENIENT).unwrap_err().to_string();
        assert_eq!(error, format!("{in_shape}properties of literals{on}"));
    }
}

#[test]
fn shapes_that_refer_to_themselves_are_errors() {
    for shapes in [
        "ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:node ex:S ] .",
        "ex:S a sh:NodeShape ; sh:node ex:T . ex:T sh:node ex:S ; sh:property [ sh:path ex:p ] .",
        "ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:node ex:T ] .
         ex:T a sh:NodeShape ; sh:and ( [ sh:property [ sh:path ex:q ; sh:node ex:S ] ] ) .",
        "ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:node ex:T ] . ex:T sh:and ( ex:T ) .",
    ] {
        assert!(matches!(lower(shapes, LENIENT), Err(Error::Recursive { .. })), "{shapes}");
    }
}

#[test]
fn names_are_checked() {
    let names = |shapes: &str| {
        let schema = lower(shapes, STRICT).unwrap_or_else(|e| panic!("{e}: {shapes}"));
        let types = schema.types.into_iter().map(|ty| ty.name);
        types.chain(schema.classes.into_iter().map(|class| class.name)).collect::<Vec<_>>()
    };
    let p = "sh:property [ sh:path ex:p ]";
    for (shapes, wanted) in [
        (format!("ex:personShape a sh:NodeShape ; {p} ."), vec!["Person"]),
        (format!("ex:Shape a sh:NodeShape ; {p} ."), vec!["Shape"]),
        (format!("ex:S a sh:NodeShape ; sh:codeIdentifier \"other_name\" ; {p} ."), vec!["OtherName"]),
        (format!("ex:Person a rdfs:Class , sh:NodeShape ; {p} ."), vec!["Person"]),
        (format!("[] a sh:NodeShape ; sh:targetClass ex:Person ; {p} ."), vec!["Person"]),
        ("ex:S a sh:NodeShape ; sh:targetClass ex:Person .".to_owned(), vec!["S"]),
        // A class with two shapes has a type of its own.
        (
            "ex:A a sh:NodeShape ; sh:targetClass ex:C ; sh:property [ sh:path ex:p ; sh:class ex:C ] .
             ex:B a sh:NodeShape ; sh:targetClass ex:C ."
                .to_owned(),
            vec!["A", "B", "C"],
        ),
    ] {
        assert_eq!(names(&shapes), wanted, "{shapes}");
    }
    for shapes in [
        "ex:S a sh:NodeShape ; sh:nodeKind sh:IRI .".to_owned(),
        format!("ex:S a sh:NodeShape ; sh:deactivated true ; {p} ."),
        format!("[] a sh:NodeShape ; sh:targetNode ex:a ; {p} ."),
    ] {
        assert_eq!(lower(&shapes, LENIENT), Err(Error::NoShape), "{shapes}");
    }
    let rename = "; give one another name with sh:codeIdentifier";
    for (shapes, wanted) in [
        (
            format!("ex:Person a sh:NodeShape ; {p} . ex:PersonShape a sh:NodeShape ; {p} ."),
            "<http://example.org/Person> and <http://example.org/PersonShape> are both named Person",
        ),
        (
            "ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ] , [ sh:path <http://other.org/p> ] .".to_owned(),
            "<http://example.org/p> and <http://other.org/p> are both named S::p",
        ),
        (
            "ex:CShape a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:class ex:C ] .".to_owned(),
            "<http://example.org/CShape> and <http://example.org/C> are both named C",
        ),
        (format!("ex:Option a sh:NodeShape ; {p} ."), "<http://example.org/Option> has no usable Rust name"),
        (format!("ex:12 a sh:NodeShape ; {p} ."), "<http://example.org/12> has no usable Rust name"),
        (
            "ex:S a sh:NodeShape ; sh:property [ sh:path <http://example.org/> ] .".to_owned(),
            "<http://example.org/> has no usable Rust name",
        ),
    ] {
        assert_eq!(error(&shapes), format!("{wanted}{rename}"), "{shapes}");
    }
    // Which of the two classes would it be?
    let shapes = format!("[] a sh:NodeShape ; sh:targetClass ex:A , ex:B ; {p} .");
    assert!(matches!(lower(&shapes, LENIENT), Err(Error::NoName { .. })));
}

#[test]
fn ill_formed_shapes_are_errors() {
    for (shapes, node) in [
        ("ex:S a sh:NodeShape ; sh:property ex:P . ex:P sh:path ex:p ; sh:minCount \"many\" .", "<http://example.org/P>"),
        ("ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:minCount 1.5 ] .", "a blank node"),
    ] {
        let error = lower(shapes, LENIENT).unwrap_err();
        assert!(matches!(&error, Error::IllFormed { node: found, .. } if found == node), "{error}");
        assert!(error.to_string().contains("is ill-formed: <http://www.w3.org/ns/shacl#minCount>"), "{error}");
    }
}
