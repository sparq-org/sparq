//! Reading a SPARQL Update request into the operations of the CRDT profile,
//! and refusing the rest (`CRDT-SCOPE-1/2`).

use super::{service, UpdateError};
use spargebra::algebra::GraphPattern;
use spargebra::term::{GroundQuad, GroundQuadPattern, NamedNodePattern, Quad, QuadPattern};
use spargebra::{GraphUpdateOperation, Update};
use std::borrow::Cow;
use std::collections::BTreeSet;

/// Parses `request` into `DELETE`/`INSERT … WHERE` operations. The data forms
/// become the pattern form with an empty `WHERE`, which has exactly one solution, so the engine
/// instantiates every operation the same way.
pub(super) fn parse(request: &str) -> Result<Update, UpdateError> {
    let mut update = sparq_engine::parse_update_rec2013(request)
        .map_err(|e| UpdateError::Syntax(e.to_string()))?;
    if let Some(form) = graph_copy(request) {
        return Err(refused_form(form));
    }
    for operation in &mut update.operations {
        *operation = match std::mem::replace(operation, modify(Vec::new(), Vec::new())) {
            GraphUpdateOperation::InsertData { data } => {
                modify(Vec::new(), data.into_iter().map(insert_template).collect())
            }
            GraphUpdateOperation::DeleteData { data } => {
                modify(data.into_iter().map(delete_template).collect(), Vec::new())
            }
            GraphUpdateOperation::DeleteInsert { pattern, .. } if service::in_pattern(&pattern) => {
                return Err(UpdateError::Refused(service::REASON.into()));
            }
            operation @ GraphUpdateOperation::DeleteInsert { .. } => operation,
            GraphUpdateOperation::Load { .. } => return Err(refused_form("LOAD")),
            GraphUpdateOperation::Clear { .. } => return Err(refused_form("CLEAR")),
            GraphUpdateOperation::Create { .. } => return Err(refused_form("CREATE")),
            GraphUpdateOperation::Drop { .. } => return Err(refused_form("DROP")),
        };
    }
    Ok(update)
}

/// The IRIs `operation` mentions, or a refusal when it mentions an RDF 1.2
/// term, which is outside the profile's RDF 1.1 model.
pub(super) fn iris(operation: &GraphUpdateOperation) -> Result<Vec<String>, UpdateError> {
    let text = operation.to_string();
    let mut iris = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let (token, end) = token(&text, at);
        match token {
            Token::Iri(iri) => iris.push(iri.to_owned()),
            Token::Rdf12(what) => {
                return Err(UpdateError::Refused(format!(
                    "{what} are RDF 1.2, and the replicated dataset is RDF 1.1"
                )))
            }
            Token::Other => {}
        }
        at = end;
    }
    Ok(iris)
}

fn refused_form(form: &str) -> UpdateError {
    UpdateError::Refused(format!(
        "{form} has no mapping to concrete quad deltas in this profile"
    ))
}

fn modify(delete: Vec<GroundQuadPattern>, insert: Vec<QuadPattern>) -> GraphUpdateOperation {
    GraphUpdateOperation::DeleteInsert {
        delete,
        insert,
        using: None,
        pattern: Box::new(GraphPattern::Bgp {
            patterns: Vec::new(),
        }),
    }
}

fn insert_template(quad: Quad) -> QuadPattern {
    QuadPattern {
        subject: quad.subject.into(),
        predicate: quad.predicate.into(),
        object: quad.object.into(),
        graph_name: quad.graph_name.into(),
    }
}

fn delete_template(quad: GroundQuad) -> GroundQuadPattern {
    GroundQuadPattern {
        subject: quad.subject.into(),
        predicate: NamedNodePattern::from(quad.predicate),
        object: quad.object.into(),
        graph_name: quad.graph_name.into(),
    }
}

/// `ADD`, `COPY` or `MOVE` if the valid request `text` contains such an
/// operation. The parser rewrites them into other operations, or into none, so
/// its result no longer shows them.
///
/// Only the parser can tell a keyword from the same letters in a name, a string,
/// a comment or an IRI. So this misspells the word everywhere and parses again:
/// the request stays valid unless the word was a keyword.
fn graph_copy(text: &str) -> Option<&'static str> {
    let text = plain_letters(text);
    // `ADD` may be part of `%ADD`, so its substitutes are hexadecimal digits.
    [("ADD", "EFCBA"), ("COPY", "XZQJK"), ("MOVE", "XZQJK")]
        .into_iter()
        .find(|(form, substitutes)| {
            misspelt(&text, form, substitutes)
                .is_some_and(|text| sparq_engine::parse_update_rec2013(&text).is_err())
        })
        .map(|(form, _)| form)
}

/// `text` with the last letter of every `word`, in either case, replaced by one
/// of `substitutes`. `None` if the word does not occur.
fn misspelt(text: &str, word: &str, substitutes: &str) -> Option<String> {
    let (stem, last) = word.split_at(word.len() - 1);
    let last = last.as_bytes()[0];
    // The letter at `at`, in upper case, if the stem ends there.
    let after_stem = |at: usize| {
        let found = text.as_bytes().get(at.checked_sub(stem.len())?..at)?;
        let next = text.as_bytes().get(at)?.to_ascii_uppercase();
        found.eq_ignore_ascii_case(stem.as_bytes()).then_some(next)
    };
    let taken: BTreeSet<u8> = (0..text.len()).filter_map(after_stem).collect();
    if !taken.contains(&last) {
        return None;
    }
    // A spelling that is not in the text yet keeps different names different. If
    // all are, two names may become one, and at worst a valid request is refused.
    let substitute = substitutes
        .bytes()
        .find(|letter| !taken.contains(letter))
        .unwrap_or(substitutes.as_bytes()[0]);
    let bytes = text.bytes().enumerate().map(|(at, byte)| {
        if after_stem(at) == Some(last) {
            // Keeps the case, bit 5 of an ASCII letter.
            substitute | (byte & 0x20)
        } else {
            byte
        }
    });
    Some(String::from_utf8(bytes.collect()).expect("ASCII letters replace ASCII letters"))
}

/// `text` with every `\u` or `\U` escape of an ASCII letter replaced by the
/// letter. A build of the parser that decodes such escapes everywhere would also
/// find a keyword written with them.
fn plain_letters(text: &str) -> Cow<'_, str> {
    if !text.contains(r"\u") && !text.contains(r"\U") {
        return text.into();
    }
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        plain.push_str(&rest[..at]);
        rest = &rest[at..];
        let digits = match rest.as_bytes().get(1) {
            Some(b'u') => 4,
            Some(b'U') => 8,
            _ => 0,
        };
        let letter = rest
            .get(2..2 + digits)
            .and_then(|digits| u32::from_str_radix(digits, 16).ok())
            .and_then(char::from_u32)
            .filter(char::is_ascii_alphabetic);
        let end = if let Some(letter) = letter {
            plain.push(letter);
            2 + digits
        } else {
            // The backslash and what it escapes, which may be a backslash.
            let end = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
            plain.push_str(&rest[..end]);
            end
        };
        rest = &rest[end..];
    }
    plain.push_str(rest);
    plain.into()
}

enum Token<'a> {
    Iri(&'a str),
    Rdf12(&'static str),
    /// A string, or one character of anything else.
    Other,
}

/// The token at byte `at` of an operation that the parser's algebra wrote out,
/// and where it ends. It tells apart only what [`iris`] looks for and the
/// strings that could hide it.
fn token(text: &str, at: usize) -> (Token<'_>, usize) {
    let rest = &text[at..];
    let first = rest.chars().next().map_or(0, char::len_utf8);
    match rest.as_bytes()[0] {
        b'<' if rest.starts_with("<<") => (Token::Rdf12("triple terms"), at + 2),
        b'<' => {
            let end = rest[1..].find(|c: char| c <= ' ' || r#"<>"{}|^`"#.contains(c));
            match end.map(|end| (end, rest.as_bytes()[1 + end])) {
                Some((end, b'>')) => (Token::Iri(&rest[1..=end]), at + end + 2),
                _ => (Token::Other, at + 1),
            }
        }
        b'"' => {
            let mut end = 1;
            while let Some(&byte) = rest.as_bytes().get(end) {
                match byte {
                    b'\\' => end += 2,
                    b'"' => return (Token::Other, at + end + 1),
                    _ => end += 1,
                }
            }
            (Token::Other, text.len())
        }
        b'@' => {
            let tag = rest[1..]
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .map_or(rest, |end| &rest[..=end]);
            if tag.contains("--") {
                (Token::Rdf12("directional language strings"), at + tag.len())
            } else {
                (Token::Other, at + tag.len())
            }
        }
        _ => (Token::Other, at + first),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::strategy::ValueTree;
    use proptest::test_runner::{Config, TestRunner};

    fn refusal(request: &str) -> Option<String> {
        match parse(request) {
            Err(UpdateError::Refused(reason)) => Some(reason),
            Err(other) => panic!("{request}: {other}"),
            Ok(update) => update
                .operations
                .iter()
                .find_map(|operation| match iris(operation) {
                    Err(UpdateError::Refused(reason)) => Some(reason),
                    _ => None,
                }),
        }
    }

    #[test]
    fn graph_management_and_load_are_refused_wherever_they_stand() {
        for (form, request) in [
            ("CREATE", "CREATE GRAPH <http://e/g>"),
            ("CREATE", "CREATE SILENT GRAPH <http://e/g>"),
            ("DROP", "DROP DEFAULT"),
            ("DROP", "DROP SILENT GRAPH <http://e/g>"),
            ("CLEAR", "CLEAR ALL"),
            ("LOAD", "LOAD SILENT <http://e/doc>"),
            ("ADD", "ADD <http://e/g> TO <http://e/h>"),
            ("ADD", "add silent graph <http://e/g> to default"),
            ("ADD", "ADDDEFAULTTO<http://e/h>"),
            ("ADD", "PREFIX e: <http://e/> ADDe:g TOe:h"),
            // The parser turns a copy onto itself into no operation at all.
            ("COPY", "COPY <http://e/g> TO <http://e/g>"),
            ("MOVE", "MOVE DEFAULT TO DEFAULT"),
            ("MOVE", "# ; \nBASE <http://e/;> # <x>\nPREFIX a: #'\n<a#> MOVE a:x TO <y>"),
            ("ADD", "VERSION '1.1' ADD <http://e/g> TO <http://e/h>"),
            (
                "ADD",
                "INSERT { ?s ?p ';}' } WHERE { ?s ?p ?o FILTER(?o < 3 && ?o>1) };\n#}\nADD DEFAULT TO <http://e/h>",
            ),
            (
                "COPY",
                r#"INSERT DATA { <a:s> <a:p> """a"} \""" ;""" , 'it\'s' } ; COPY DEFAULT TO <http://e/h>"#,
            ),
            // Escaped characters in names open no string or comment, and `<` is
            // not always the start of an IRI or a triple term.
            ("ADD", r"PREFIX : <a:> INSERT DATA { :a\'b :p 1 } ; ADD :g TO :h"),
            ("ADD", r"PREFIX : <a:> INSERT DATA { :a\#b :p 1 } ; ADD :g TO :h"),
            ("MOVE", r"PREFIX : <a:> INSERT DATA { :a\'b :p 1 } ; MOVE :g TO :g"),
            (
                "ADD",
                "PREFIX : <a:> INSERT { :x :p 1 } WHERE { :s :p ?o FILTER(?o<<http://e/x#a>||true) } ; ADD :g TO :h",
            ),
            // Every other spelling is taken.
            (
                "ADD",
                "INSERT DATA { <a:s> <a:p> 'ada adb adc ade adf' } ; ADD <a:g> TO <a:h>",
            ),
            ("CLEAR", "INSERT DATA { <a:s> <a:p> 1 } ; CLEAR DEFAULT"),
        ] {
            let reason = refusal(request).unwrap_or_else(|| panic!("{request} was accepted"));
            assert!(reason.starts_with(form), "{request}: {reason}");
        }
    }

    #[test]
    fn a_service_is_refused() {
        let request = "INSERT { ?s ?p ?o } WHERE { SERVICE <http://e/> { ?s ?p ?o } }";
        assert_eq!(refusal(request).as_deref(), Some(service::REASON));
    }

    #[test]
    fn names_and_text_that_look_like_refused_forms_are_accepted() {
        for request in [
            "PREFIX add: <http://e/> PREFIX copy: <http://e/> INSERT DATA { add:ADD copy:move \"; ADD\" }",
            "INSERT { ?ADD ?p '; COPY DEFAULT TO <http://e/g>' } WHERE { ?ADD ?p ?o } # ; MOVE",
            "INSERT { GRAPH <http://e/h> { ?s ?p ?o } } WHERE { GRAPH <http://e/g> { ?s ?p ?o } }",
            "PREFIX : <http://e/> INSERT DATA { :a :b :c ; :d :e } ; DELETE DATA { :a :b :c }",
            "DELETE WHERE { ?s ?p '<<' , '@en--ltr' , '''<<( ''' }",
            "INSERT DATA { <a:s> <a:p> 'x'@en-gb , <a:o@--> }",
            r"PREFIX : <a:> INSERT DATA { :it\'s :p 1 } ; INSERT DATA { :c :p '} ; ADD ' }",
            "PREFIX : <a:> INSERT DATA { :a :p '''} ; ADD :g TO :h ; '''@en-add } # ; ADD :g TO :h",
            r"PREFIX : <a:%ADD> INSERT DATA { :%ADD <a:\u0ADD> '\u0041DD' , 'move' }",
            "INSERT { ?s <a:p> ?add , _:add } WHERE { ?s ?ade _:ade BIND(1 AS ?add) }",
            "",
        ] {
            assert_eq!(refusal(request), None, "{request}");
        }
    }

    #[test]
    fn escaped_letters_do_not_hide_a_keyword() {
        for text in [r"\u0041D\U00000044 :g", r"\u0041DD :g", r"A\U00000044D :g"] {
            assert_eq!(plain_letters(text), "ADD :g");
        }
        let unchanged = r"'\\u0041DD' \u00e9 \u00";
        assert_eq!(plain_letters(unchanged), unchanged);
        // They spell keywords only if the parser is built that way.
        match parse(r"\u0041DD <a:g> TO <a:h>") {
            Err(UpdateError::Syntax(_)) => {}
            Err(UpdateError::Refused(reason)) => assert!(reason.starts_with("ADD")),
            other => panic!("{other:?}"),
        }
    }

    /// Whether the parser takes the word at `at` for the start of an operation:
    /// then, and only then, another operation fits in before it.
    fn starts_operation(request: &str, at: usize) -> bool {
        let (before, after) = request.split_at(at);
        let longer = format!("{before}CLEAR ALL ; {after}");
        sparq_engine::parse_update_rec2013(&longer).is_ok_and(|update| {
            let clears =
                |op: &GraphUpdateOperation| matches!(op, GraphUpdateOperation::Clear { .. });
            update.operations.iter().any(clears)
        })
    }

    fn any_of(choices: &[&'static str]) -> impl Strategy<Value = String> + Clone {
        prop::sample::select(choices.to_vec()).prop_map(str::to_owned)
    }

    /// Text with refused forms and with what could hide them.
    fn junk() -> impl Strategy<Value = String> + Clone {
        let piece = any_of(&[
            "ADD :g TO :h",
            "COPY :g TO :g",
            "MOVE",
            "add",
            "Ade",
            " ; ",
            "} ",
            "{",
            "'",
            "\"",
            "''",
            "#",
            "<",
            ">",
            "<<",
            "\\",
            "\n",
            " ",
            "a",
            ":",
            ",",
        ]);
        prop::collection::vec(piece, 0..7).prop_map(|pieces| pieces.concat())
    }

    /// A term with junk in it.
    fn term() -> impl Strategy<Value = String> + Clone {
        let string = (junk(), any_of(&["'", "\"", "'''", "\"\"\""])).prop_map(|(junk, quote)| {
            let mark = &quote[..1];
            let junk = junk
                .replace('\\', "\\\\")
                .replace(mark, &format!("\\{mark}"));
            let junk = if quote == mark {
                junk.replace('\n', "\\n")
            } else {
                junk
            };
            format!("{quote}{junk}{quote}")
        });
        let name = junk().prop_map(|junk| {
            let mut name = String::from(":n");
            for c in junk.chars() {
                match c {
                    '\'' | '#' | ';' | ',' => name.extend(['\\', c]),
                    c if c.is_ascii_alphanumeric() => name.push(c),
                    _ => {}
                }
            }
            name
        });
        let iri = junk().prop_map(|junk| {
            let allowed = |c: &char| !" \n<>\"{}\\".contains(*c);
            format!(
                "<a:{}>",
                junk.replace("#", "")
                    .chars()
                    .filter(allowed)
                    .collect::<String>()
            )
        });
        let fragment = any_of(&["<a:x#ADD>", "<a:x#a'>"]);
        let other = any_of(&["1", "'>'", "'x'@en-add"]);
        prop_oneof![3 => string, 2 => name, 1 => iri, 1 => fragment, 1 => other]
    }

    /// Nothing, a space or a comment.
    fn gap() -> impl Strategy<Value = String> + Clone {
        let comment = junk().prop_map(|junk| format!("#{}\n", junk.replace('\n', " ")));
        prop_oneof![4 => any_of(&["", " "]), 1 => comment]
    }

    fn operation() -> impl Strategy<Value = String> {
        let parts = (term(), term(), gap(), gap());
        let copy = any_of(&[
            "ADD :g TO :h",
            "aDd SILENT DEFAULT TO :h",
            "COPY :g TO :g",
            "MOVE :g TO :g",
            "MOVE<a:g>TO:h",
        ]);
        let data = parts
            .clone()
            .prop_map(|(a, b, x, y)| format!("INSERT DATA {{{x}:s :p {a},{y}{b}}}"));
        let triple_term = parts
            .clone()
            .prop_map(|(a, b, x, y)| format!("INSERT DATA {{ :s :p <<({x}:s :p {a}{y})>>, {b} }}"));
        let filter = parts.clone().prop_map(|(a, b, x, y)| {
            format!("INSERT {{ :x :p {a} }} WHERE {{ :s :p ?o FILTER(?o{x}<{y}{b}||true) }}")
        });
        let values = parts.prop_map(|(a, b, x, y)| {
            format!("INSERT {{ ?s :p {a} }} WHERE {{{x}VALUES (?s ?o) {{ ({y}<a:s>{b}) }} }}")
        });
        prop_oneof![2 => copy, 2 => data, 1 => triple_term, 3 => filter, 1 => values]
    }

    #[test]
    fn copies_of_graphs_are_found_exactly_where_the_parser_finds_them() {
        let operations = prop::collection::vec((operation(), gap()), 1..4);
        let mut runner = TestRunner::new(Config::default());
        let (mut with, mut only_hidden) = (0, 0);
        for _ in 0..2_000 {
            let mut request = String::from("PREFIX : <a:>\n");
            for (operation, gap) in operations.new_tree(&mut runner).unwrap().current() {
                request.extend([&operation, &gap, ";"]);
            }
            if sparq_engine::parse_update_rec2013(&request).is_err() {
                continue;
            }
            let upper = request.to_ascii_uppercase();
            let mut words = ["ADD", "COPY", "MOVE"]
                .into_iter()
                .flat_map(|form| upper.match_indices(form))
                .peekable();
            let any = words.peek().is_some();
            let expected = words.any(|(at, _)| starts_operation(&request, at));
            assert_eq!(graph_copy(&request).is_some(), expected, "{request}");
            with += u32::from(expected);
            only_hidden += u32::from(any && !expected);
        }
        assert!(with > 250 && only_hidden > 250, "{with} {only_hidden}");
    }

    #[test]
    fn rdf_1_2_terms_are_refused_in_data_templates_and_patterns() {
        for request in [
            "INSERT DATA { <a:s> <a:p> <<( <a:x> <a:y> <a:z> )>> }",
            "DELETE DATA { <a:s> <a:p> <<( <a:x> <a:y> <a:z> )>> }",
            "DELETE { ?s ?p ?o } WHERE { ?s ?p ?o . ?o <a:p> <<( ?x <a:y> ?z )>> }",
            "INSERT { <a:s> <a:p> <a:o> ~ <a:r> } WHERE {}",
            "INSERT DATA { <a:s> <a:p> 'x'@en--ltr }",
        ] {
            let reason = refusal(request).unwrap_or_else(|| panic!("{request} was accepted"));
            assert!(reason.contains("RDF 1.2"), "{request}: {reason}");
        }
    }

    #[test]
    fn iris_are_read_from_every_part_of_an_operation() {
        let update = parse(
            "BASE <http://e/> PREFIX p: <http://e/p/> WITH <w> \
             DELETE { ?s p:d 'x<http://no/>'@en , 'x\"<http://no/>' , 'abcdefgh\"' } \
             INSERT { ?s p:i '1'^^<dt> } USING <u> USING NAMED <n> \
             WHERE { GRAPH <g> { ?s p:a/^p:b ?o FILTER(?o < 3 && ?o != <c>) } }",
        )
        .unwrap();
        let found = iris(&update.operations[0]).unwrap();
        for iri in ["w", "p/d", "p/i", "dt", "u", "n", "g", "p/a", "p/b", "c"] {
            let iri = format!("http://e/{iri}");
            assert!(found.contains(&iri), "{iri} not in {found:?}");
        }
        assert!(!found.iter().any(|iri| iri.contains("no")), "{found:?}");
    }

    #[test]
    fn syntax_errors_are_reported_as_such() {
        assert!(matches!(
            parse("INSERT DATA {"),
            Err(UpdateError::Syntax(_))
        ));
    }
}
