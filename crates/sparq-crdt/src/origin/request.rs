//! Reading a SPARQL Update request into the operations of the CRDT profile,
//! and refusing the rest (`CRDT-SCOPE-1/2`).

use super::UpdateError;
use spargebra::algebra::GraphPattern;
use spargebra::term::{GroundQuad, GroundQuadPattern, NamedNodePattern, Quad, QuadPattern};
use spargebra::{GraphUpdateOperation, Update};

/// Parses `request` into its operations, in source order, each one a request
/// of a single `DELETE`/`INSERT … WHERE`. The data forms become the pattern
/// form with an empty `WHERE`, which has exactly one solution, so the engine
/// instantiates every operation the same way.
pub(super) fn parse(request: &str) -> Result<Vec<Update>, UpdateError> {
    let update = sparq_engine::parse_update_rec2013(request)
        .map_err(|e| UpdateError::Syntax(e.to_string()))?;
    if let Some(form) = graph_copy(request) {
        return Err(refused_form(form));
    }
    let mut operations = Vec::with_capacity(update.operations.len());
    for operation in update.operations {
        let operation = match operation {
            GraphUpdateOperation::InsertData { data } => {
                modify(Vec::new(), data.into_iter().map(insert_template).collect())
            }
            GraphUpdateOperation::DeleteData { data } => {
                modify(data.into_iter().map(delete_template).collect(), Vec::new())
            }
            GraphUpdateOperation::DeleteInsert { .. } => operation,
            GraphUpdateOperation::Load { .. } => return Err(refused_form("LOAD")),
            GraphUpdateOperation::Clear { .. } => return Err(refused_form("CLEAR")),
            GraphUpdateOperation::Create { .. } => return Err(refused_form("CREATE")),
            GraphUpdateOperation::Drop { .. } => return Err(refused_form("DROP")),
        };
        operations.push(Update {
            base_iri: None,
            operations: vec![operation],
        });
    }
    Ok(operations)
}

/// The IRIs `operation` mentions, or a refusal when it mentions an RDF 1.2
/// term, which is outside the profile's RDF 1.1 model.
pub(super) fn iris(operation: &Update) -> Result<Vec<String>, UpdateError> {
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

/// `ADD`, `COPY` or `MOVE` if one of those starts an operation of the valid
/// request `text`. The parser rewrites them into other operations, or into
/// none, so its result no longer shows them.
fn graph_copy(text: &str) -> Option<&'static str> {
    let mut at = skip_blank(text, 0);
    loop {
        // Keywords need no delimiter after them.
        let starts = |keyword: &str| {
            text.as_bytes()
                .get(at..at + keyword.len())
                .is_some_and(|word| word.eq_ignore_ascii_case(keyword.as_bytes()))
        };
        if let Some(form) = ["ADD", "COPY", "MOVE"]
            .into_iter()
            .find(|form| starts(form))
        {
            return Some(form);
        }
        if ["BASE", "PREFIX", "VERSION"].into_iter().any(starts) {
            // The declaration ends with its IRI or label.
            while !text.get(at..)?.starts_with(['<', '"', '\'']) {
                text.as_bytes().get(at)?;
                at = token(text, at).1;
            }
            at = skip_blank(text, token(text, at).1);
            continue;
        }
        // To the `;` that ends this operation: the next one outside braces.
        let mut depth = 0usize;
        loop {
            match text.as_bytes().get(at)? {
                b'{' => depth += 1,
                b'}' => depth = depth.saturating_sub(1),
                b';' if depth == 0 => break,
                _ => {}
            }
            at = token(text, at).1;
        }
        at = skip_blank(text, at + 1);
    }
}

fn skip_blank(text: &str, mut at: usize) -> usize {
    while let Some(byte) = text.as_bytes().get(at) {
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => at += 1,
            b'#' => at = token(text, at).1,
            _ => break,
        }
    }
    at
}

enum Token<'a> {
    Iri(&'a str),
    Rdf12(&'static str),
    /// A string, a comment, or one character of anything else.
    Other,
}

/// The SPARQL token at byte `at`, and where it ends. It tells apart only what
/// this module looks for and the tokens that could hide it.
fn token(text: &str, at: usize) -> (Token<'_>, usize) {
    let rest = &text[at..];
    let first = rest.chars().next().map_or(0, char::len_utf8);
    match rest.as_bytes()[0] {
        b'<' => {
            let end = rest[1..].find(|c: char| c <= ' ' || r#"<>"{}|^`"#.contains(c));
            match end.map(|end| (end, rest.as_bytes()[1 + end])) {
                Some((end, b'>')) => (Token::Iri(&rest[1..=end]), at + end + 2),
                Some((0, b'<')) => (Token::Rdf12("triple terms"), at + 2),
                _ => (Token::Other, at + 1),
            }
        }
        quote @ (b'"' | b'\'') => {
            let long = rest.as_bytes()[1..].starts_with(&[quote, quote]);
            let width = if long { 3 } else { 1 };
            let mut end = width;
            while let Some(&byte) = rest.as_bytes().get(end) {
                if byte == b'\\' {
                    end += 2;
                } else if rest.as_bytes()[end..].starts_with(&[quote; 3][..width]) {
                    return (Token::Other, at + end + width);
                } else {
                    end += 1;
                }
            }
            (Token::Other, text.len())
        }
        b'#' => {
            let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
            (Token::Other, at + end)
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

    fn refusal(request: &str) -> Option<String> {
        match parse(request) {
            Err(UpdateError::Refused(reason)) => Some(reason),
            Err(other) => panic!("{request}: {other}"),
            Ok(operations) => operations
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
            ("CLEAR", "INSERT DATA { <a:s> <a:p> 1 } ; CLEAR DEFAULT"),
        ] {
            let reason = refusal(request).unwrap_or_else(|| panic!("{request} was accepted"));
            assert!(reason.starts_with(form), "{request}: {reason}");
        }
    }

    #[test]
    fn names_and_text_that_look_like_refused_forms_are_accepted() {
        for request in [
            "PREFIX add: <http://e/> PREFIX copy: <http://e/> INSERT DATA { add:ADD copy:move \"; ADD\" }",
            "INSERT { ?ADD ?p '; COPY DEFAULT TO <http://e/g>' } WHERE { ?ADD ?p ?o } # ; MOVE",
            "INSERT { GRAPH <http://e/h> { ?s ?p ?o } } WHERE { GRAPH <http://e/g> { ?s ?p ?o } }",
            "PREFIX : <http://e/> INSERT DATA { :a :b :c ; :d :e } ; DELETE DATA { :a :b :c }",
            "DELETE WHERE { ?s ?p '<<' , '@en--ltr' , '''<<( ''' }",
            "INSERT DATA { <a:s> <a:p> 'x'@en-gb }",
            "",
        ] {
            assert_eq!(refusal(request), None, "{request}");
        }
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
        let operations = parse(
            "BASE <http://e/> PREFIX p: <http://e/p/> WITH <w> DELETE { ?s p:d 'x<http://no/>' } \
             INSERT { ?s p:i '1'^^<dt> } USING <u> USING NAMED <n> \
             WHERE { GRAPH <g> { ?s p:a/^p:b ?o FILTER(?o < 3 && ?o != <c>) } }",
        )
        .unwrap();
        let found = iris(&operations[0]).unwrap();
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
