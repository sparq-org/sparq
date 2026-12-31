//! Parameter declarations (`sh:parameter`): the names they pre-bind and the syntax
//! rules for the constraint components that carry them (SHACL 1.0 §6.2.1 and
//! "Parameter Declarations" in SHACL 1.2 SPARQL Extensions).

use crate::model::{sh, IllFormedConstruct};
use crate::report::SeverityPolicy;
use crate::view::{GraphView, RDF_TYPE};
use oxrdf::vocab::{rdf, xsd};
use oxrdf::Term;
use rustc_hash::FxHashMap;

#[derive(Debug, Clone)]
pub(crate) struct ComponentParameter {
    /// The declarations, which are also property shapes over the values of `predicate`.
    /// Well-formed components have one per parameter.
    pub nodes: Vec<Term>,
    /// The IRI value of its `sh:path`.
    pub predicate: String,
    /// The parameter name, which is the name of the pre-bound variable. `sh:name` is
    /// only a label.
    pub var: String,
    pub optional: bool,
}

/// The local name of an IRI: the longest NCName that ends it and does not directly
/// follow its first colon. Empty when there is none.
pub(crate) fn local_name(iri: &str) -> &str {
    let scheme_end = iri.find(':').map(|colon| colon + 1);
    let mut name = "";
    for (i, c) in iri.char_indices().rev() {
        if is_name_start(c) {
            if Some(i) != scheme_end {
                name = &iri[i..];
            }
        } else if !matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
        {
            break;
        }
    }
    name
}

/// NCName's first character, which is also SPARQL's `PN_CHARS_U`.
fn is_name_start(c: char) -> bool {
    matches!(c, 'A'..='Z' | '_' | 'a'..='z'
        | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}'
        | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

/// Whether `o` is a well-formed literal of the type `xsd:boolean`.
pub(crate) fn is_boolean(o: &Term) -> bool {
    matches!(o, Term::Literal(l) if l.datatype() == xsd::BOOLEAN
        && matches!(l.value(), "true" | "false" | "1" | "0"))
}

/// Whether `o` is what the SHACL documents call `true`: the term `"true"^^xsd:boolean`.
/// `"1"^^xsd:boolean` is another term.
pub(crate) fn is_true(o: &Term) -> bool {
    is_boolean(o) && matches!(o, Term::Literal(l) if l.value() == "true")
}

/// True when any `sh:optional` value reads as true.
pub(crate) fn is_optional(g: &GraphView, declaration: &Term) -> bool {
    g.objects(declaration, &sh("optional"))
        .iter()
        .any(|o| matches!(o, Term::Literal(l) if matches!(l.value(), "true" | "1")))
}

fn reserved_names(version: SeverityPolicy) -> &'static [&'static str] {
    match version {
        SeverityPolicy::Shacl10 => &[
            "this",
            "shapesGraph",
            "currentShape",
            "path",
            "PATH",
            "value",
        ],
        SeverityPolicy::Shacl12 => &["this", "path", "PATH", "value", "message", "failure"],
    }
}

/// Reads the parameters of `component` that have an IRI path, and records every syntax
/// rule the declaration breaks. A broken declaration still applies as far as it can be
/// read, because a skipped constraint would let every node conform.
pub(crate) fn parse_declaration(
    g: &GraphView,
    component: &Term,
    version: SeverityPolicy,
    ill_formed: &mut Vec<IllFormedConstruct>,
) -> Vec<ComponentParameter> {
    let mut record = |node: &Term, predicate: String, message: String| {
        ill_formed.push(IllFormedConstruct {
            node: node.clone(),
            predicate,
            message,
        });
    };
    if !component.is_named_node() {
        record(
            component,
            RDF_TYPE.into(),
            "a constraint component must be an IRI".into(),
        );
    }
    for template in g.objects(component, &sh("labelTemplate")) {
        let is_string = matches!(&template, Term::Literal(l) if l.datatype() == xsd::STRING
            || l.datatype() == rdf::LANG_STRING
            || l.datatype() == rdf::DIR_LANG_STRING);
        if !is_string {
            record(
                component,
                sh("labelTemplate"),
                "the value of sh:labelTemplate must be a string or a language-tagged string".into(),
            );
        }
    }

    let mut mandatory = false;
    let mut parameters: Vec<ComponentParameter> = Vec::new();
    let mut by_name: FxHashMap<String, usize> = FxHashMap::default();
    for node in g.objects(component, &sh("parameter")) {
        let optional = g.objects(&node, &sh("optional"));
        if optional.len() > 1 || !optional.iter().all(is_boolean) {
            record(
                &node,
                sh("optional"),
                "a parameter may have one sh:optional, which must be an xsd:boolean".into(),
            );
        }
        let is_optional = is_optional(g, &node);
        mandatory |= !is_optional;
        let paths = g.objects(&node, &sh("path"));
        if !matches!(paths.as_slice(), [Term::NamedNode(_)]) {
            record(
                &node,
                sh("path"),
                "a parameter must have exactly one sh:path, which must be an IRI".into(),
            );
        }
        let Some(predicate) = paths.iter().find_map(|path| match path {
            Term::NamedNode(path) => Some(path.as_str().to_string()),
            _ => None,
        }) else {
            continue;
        };
        let var = local_name(&predicate).to_string();
        // NCName and VARNAME differ only in these two characters.
        if var.is_empty() || var.contains(['-', '.']) {
            record(
                &node,
                sh("path"),
                format!(
                    "the parameter name \"{var}\" of <{predicate}> is not a SPARQL variable name"
                ),
            );
        } else if reserved_names(version).contains(&var.as_str()) {
            record(
                &node,
                sh("path"),
                format!("the parameter name \"{var}\" is reserved"),
            );
        }
        if let Some(&first) = by_name.get(&var) {
            record(
                component,
                sh("parameter"),
                format!("two parameters have the same parameter name \"{var}\""),
            );
            let first: &mut ComponentParameter = &mut parameters[first];
            if first.predicate == predicate {
                first.optional &= is_optional;
                first.nodes.push(node);
                continue;
            }
        } else {
            by_name.insert(var.clone(), parameters.len());
        }
        parameters.push(ComponentParameter {
            optional: is_optional,
            nodes: vec![node],
            predicate,
            var,
        });
    }
    if !mandatory {
        record(
            component,
            sh("parameter"),
            "a constraint component must have at least one non-optional parameter".into(),
        );
    }
    parameters
}
