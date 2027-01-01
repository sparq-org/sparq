//! Expected-result parsing: SPARQL XML results (`.srx`), JSON results (`.srj`),
//! TSV results (`.tsv`), and DAWG result-set graphs (`.ttl` / `.rdf` using the
//! `rs:` vocabulary). These readers are kept apart from the one `SERVICE` uses
//! (`sparq-engine-service`), so that a fault in one of them shows in the federation tests.

use crate::rdf::{as_node, MiniGraph};
use oxrdf::{Literal, NamedNode, Term};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::borrow::Cow;
use std::path::Path;

const RS: &str = "http://www.w3.org/2001/sw/DataAccess/tests/result-set#";

// Decodes `raw` and replaces its references (predefined entities and numeric character
// references). quick-xml's `normalized_value` would also fold white space, but an expected
// value must keep its exact characters: this file feeds the W3C ratchet.
fn unescape_utf8(raw: &[u8]) -> Result<String, String> {
    let s = std::str::from_utf8(raw).map_err(|e| e.to_string())?;
    quick_xml::escape::unescape(s)
        .map(Cow::into_owned)
        .map_err(|e| e.to_string())
}

/// One solution: `(variable name, bound term)` pairs.
pub type Binding = Vec<(String, Term)>;

#[derive(Debug)]
pub enum Expected {
    Bindings {
        /// Declared result variables (may be empty for `rs:` graphs that omit them).
        vars: Vec<String>,
        rows: Vec<Binding>,
        /// True when the result set carried explicit `rs:index` ordering.
        indexed: bool,
    },
    Boolean(bool),
}

pub fn parse_expected(path: &Path) -> Result<Expected, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let result = match ext {
        "srx" => parse_srx(path),
        "srj" => parse_srj(path),
        "tsv" => parse_tsv(path),
        "ttl" | "rdf" | "nt" => parse_rs_graph(path),
        ext => Err(format!("unsupported result format: .{ext}")),
    }?;
    if let Expected::Bindings { vars, rows, .. } = &result {
        if vars.iter().collect::<std::collections::HashSet<_>>().len() != vars.len() {
            return Err("duplicate result variable".into());
        }
        let implicit = vars.is_empty() && matches!(ext, "ttl" | "rdf" | "nt");
        for row in rows {
            let mut seen = std::collections::HashSet::new();
            for (var, _) in row {
                if !seen.insert(var) || (!implicit && !vars.contains(var)) {
                    return Err(format!("undeclared or duplicate binding {var}"));
                }
            }
        }
    }
    Ok(result)
}

fn boolean(text: &str) -> Result<bool, String> {
    match text.trim() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!("invalid ASK boolean {text:?}")),
    }
}

/// SPARQL Query Results TSV Format: header `?v1\t?v2…`, then one row per line,
/// each cell a Turtle-encoded term (or empty = unbound). Cells are parsed by
/// wrapping them as the object of a dummy Turtle triple, which also covers the
/// bare-number abbreviations the format allows.
fn parse_tsv(path: &Path) -> Result<Expected, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut lines = text.lines();
    let header = lines
        .next()
        .ok_or_else(|| format!("{}: empty TSV", path.display()))?;
    let vars = if header.is_empty() {
        Vec::new()
    } else {
        header
            .split('\t')
            .map(|v| {
                v.strip_prefix('?')
                    .filter(|name| !name.is_empty())
                    .map(String::from)
                    .ok_or("bad TSV variable")
            })
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut rows: Vec<Binding> = Vec::new();
    for (lineno, line) in lines.enumerate() {
        let mut binding: Binding = Vec::new();
        if line.split('\t').count() != vars.len() && !(vars.is_empty() && line.is_empty()) {
            return Err(format!("wrong TSV column count on row {}", lineno + 2));
        }
        for (var, cell) in vars.iter().zip(line.split('\t')) {
            if cell.is_empty() {
                continue;
            }
            binding.push((
                var.clone(),
                parse_tsv_term(cell)
                    .map_err(|e| format!("{}: row {}: {e}", path.display(), lineno + 2))?,
            ));
        }
        rows.push(binding);
    }
    Ok(Expected::Bindings {
        vars,
        rows,
        // `indexed` flags rs:index graphs only; TSV row order is honoured via
        // the runner's extension check (srx/srj/tsv are order-preserving).
        indexed: false,
    })
}

fn parse_tsv_term(cell: &str) -> Result<Term, String> {
    let doc = format!("<urn:tsv:s> <urn:tsv:p> {cell} .");
    let mut triples = Vec::new();
    for t in oxttl::TurtleParser::new().for_slice(doc.as_bytes()) {
        triples.push(t.map_err(|e| format!("bad TSV term `{cell}`: {e}"))?);
    }
    match triples.len() {
        1 => Ok(triples.pop().expect("len checked").object),
        n => Err(format!("bad TSV term `{cell}`: parsed to {n} triples")),
    }
}

/// SPARQL Query Results JSON Format.
fn parse_srj(path: &Path) -> Result<Expected, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    parse_srj_text(&text)
}

pub(crate) fn parse_srj_text(text: &str) -> Result<Expected, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let head = v
        .get("head")
        .and_then(|v| v.as_object())
        .ok_or("missing JSON head")?;
    if let Some(b) = v.get("boolean") {
        if v.get("results").is_some() {
            return Err("both boolean and results".into());
        }
        return b
            .as_bool()
            .map(Expected::Boolean)
            .ok_or_else(|| "invalid JSON boolean".into());
    }
    let vars = head
        .get("vars")
        .and_then(|v| v.as_array())
        .ok_or("missing JSON variables")?
        .iter()
        .map(|v| v.as_str().map(String::from).ok_or("invalid JSON variable"))
        .collect::<Result<_, _>>()?;
    let mut rows: Vec<Binding> = Vec::new();
    for sol in v
        .pointer("/results/bindings")
        .and_then(|v| v.as_array())
        .ok_or("missing JSON bindings")?
    {
        let mut row: Binding = Vec::new();
        for (var, val) in sol.as_object().ok_or("invalid JSON solution")? {
            row.push((var.clone(), srj_term(val)?));
        }
        rows.push(row);
    }
    Ok(Expected::Bindings {
        vars,
        rows,
        indexed: false,
    })
}

/// One SRJ term object, including SPARQL 1.2 `"type": "triple"` whose value is
/// `{subject, predicate, object}` (object may nest another triple term).
fn srj_term(val: &serde_json::Value) -> Result<Term, String> {
    let get = |k: &str| val.get(k).and_then(|s| s.as_str());
    let value = || get("value").map(String::from).ok_or("missing term value");
    match get("type") {
        Some("uri") => make_term("uri", None, None, None, value()?),
        Some("bnode") => make_term("bnode", None, None, None, value()?),
        Some("triple") => {
            let v = val
                .get("value")
                .ok_or_else(|| "triple term without value".to_string())?;
            let part = |k: &str| -> Result<Term, String> {
                srj_term(v.get(k).ok_or_else(|| format!("triple term without {k}"))?)
            };
            let subject = match part("subject")? {
                Term::NamedNode(n) => oxrdf::NamedOrBlankNode::NamedNode(n),
                Term::BlankNode(b) => oxrdf::NamedOrBlankNode::BlankNode(b),
                other => return Err(format!("invalid triple-term subject: {other}")),
            };
            let predicate = match part("predicate")? {
                Term::NamedNode(n) => n,
                other => return Err(format!("invalid triple-term predicate: {other}")),
            };
            Ok(Term::Triple(Box::new(oxrdf::Triple {
                subject,
                predicate,
                object: part("object")?,
            })))
        }
        Some("literal" | "typed-literal") => make_term(
            "literal",
            get("xml:lang").map(String::from),
            get("its:dir").map(String::from),
            get("datatype").map(String::from),
            value()?,
        ),
        _ => Err("unknown JSON result term".into()),
    }
}

/// SPARQL Query Results XML Format.
fn parse_srx(path: &Path) -> Result<Expected, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    parse_srx_text(&text)
}

pub(crate) fn parse_srx_text(text: &str) -> Result<Expected, String> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().expand_empty_elements = true;
    let mut has_results = false;
    let mut has_head = false;
    let mut depth = 0usize;
    let mut vars: Vec<String> = Vec::new();
    let mut rows: Vec<Binding> = Vec::new();
    let mut cur_row: Binding = Vec::new();
    let mut cur_var: Option<String> = None;
    let mut bound_names = std::collections::HashSet::new();
    let mut has_value = false;
    // Value element currently open: (kind, lang, its:dir, datatype, text).
    #[allow(clippy::type_complexity)]
    let mut cur_val: Option<(
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
    )> = None;
    // SPARQL 1.2 `<triple>` nesting: each frame is (active slot, [s, p, o]).
    let mut triple_stack: Vec<(usize, [Option<Term>; 3])> = Vec::new();
    let mut answer = None;
    let mut bool_text = String::new();
    let mut in_boolean = false;

    // Routes a finished term either into the enclosing `<triple>` frame's
    // active slot or, at top level, into the current row binding.
    fn commit(
        term: Term,
        triple_stack: &mut [(usize, [Option<Term>; 3])],
        cur_row: &mut Binding,
        cur_var: &Option<String>,
    ) {
        if let Some((slot, parts)) = triple_stack.last_mut() {
            parts[*slot] = Some(term);
        } else if let Some(var) = cur_var.clone() {
            cur_row.push((var, term));
        }
    }

    fn set_slot(triple_stack: &mut [(usize, [Option<Term>; 3])], slot: usize) {
        if let Some((s, _)) = triple_stack.last_mut() {
            *s = slot;
        }
    }

    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Eof => break,
            Event::Start(e) => {
                depth += 1;
                let name = e.local_name();
                let name = std::str::from_utf8(name.as_ref()).unwrap_or("").to_string();
                let attr = |key: &str| -> Option<String> {
                    e.attributes().filter_map(|a| a.ok()).find_map(|a| {
                        let k = std::str::from_utf8(a.key.as_ref()).ok()?;
                        // Matches both `datatype` and `xml:lang`-style keys.
                        if k == key || k.ends_with(&format!(":{key}")) {
                            Some(unescape_utf8(&a.value).ok()?)
                        } else {
                            None
                        }
                    })
                };
                if cur_var.is_some() && triple_stack.is_empty() {
                    if has_value || !matches!(name.as_str(), "uri" | "bnode" | "literal" | "triple")
                    {
                        return Err("unexpected XML binding child".into());
                    }
                    has_value = true;
                }
                match name.as_str() {
                    "head" if has_head => return Err("duplicate XML head".into()),
                    "head" => has_head = true,
                    "results" if has_results => return Err("duplicate XML results".into()),
                    "results" => has_results = true,
                    "variable" => vars.push(attr("name").ok_or("missing variable name")?),
                    "binding" => {
                        let var = attr("name").ok_or("missing binding name")?;
                        if !vars.contains(&var) || !bound_names.insert(var.clone()) {
                            return Err(format!("undeclared or duplicate binding {var}"));
                        }
                        cur_var = Some(var);
                        has_value = false;
                    }
                    "uri" | "bnode" => cur_val = Some((name, None, None, None, String::new())),
                    "literal" => {
                        cur_val = Some((
                            name,
                            attr("lang"),
                            attr("dir"),
                            attr("datatype"),
                            String::new(),
                        ))
                    }
                    "triple" => triple_stack.push((0, [None, None, None])),
                    "subject" => set_slot(&mut triple_stack, 0),
                    "predicate" => set_slot(&mut triple_stack, 1),
                    "object" => set_slot(&mut triple_stack, 2),
                    "boolean" => in_boolean = true,
                    _ => {}
                }
            }
            ev @ (Event::Text(_) | Event::GeneralRef(_) | Event::CData(_)) => {
                let s = match ev {
                    Event::Text(t) => t.decode().map_err(|e| e.to_string())?.into_owned(),
                    Event::CData(t) => t.decode().map_err(|e| e.to_string())?.into_owned(),
                    Event::GeneralRef(r) => {
                        let name = r.decode().map_err(|e| e.to_string())?;
                        unescape_utf8(format!("&{name};").as_bytes())?
                    }
                    _ => unreachable!(),
                };
                if in_boolean {
                    bool_text.push_str(&s);
                } else if let Some(v) = cur_val.as_mut() {
                    v.4.push_str(&s);
                } else if cur_var.is_some() && !s.trim().is_empty() {
                    return Err("unexpected text in XML binding".into());
                }
            }
            Event::End(e) => {
                depth -= 1;
                let name = e.local_name();
                match name.as_ref() {
                    b"uri" | b"bnode" | b"literal" => {
                        if let Some((kind, lang, dir, dt, text)) = cur_val.take() {
                            commit(
                                make_term(&kind, lang, dir, dt, text)?,
                                &mut triple_stack,
                                &mut cur_row,
                                &cur_var,
                            );
                        }
                    }
                    b"triple" => {
                        let Some((_, [s, p, o])) = triple_stack.pop() else {
                            return Err("stray </triple>".into());
                        };
                        let subject = match s {
                            Some(Term::NamedNode(n)) => oxrdf::NamedOrBlankNode::NamedNode(n),
                            Some(Term::BlankNode(b)) => oxrdf::NamedOrBlankNode::BlankNode(b),
                            other => return Err(format!("invalid triple-term subject: {other:?}")),
                        };
                        let predicate = match p {
                            Some(Term::NamedNode(n)) => n,
                            other => {
                                return Err(format!("invalid triple-term predicate: {other:?}"))
                            }
                        };
                        let object = o.ok_or("triple term without object")?;
                        commit(
                            Term::Triple(Box::new(oxrdf::Triple {
                                subject,
                                predicate,
                                object,
                            })),
                            &mut triple_stack,
                            &mut cur_row,
                            &cur_var,
                        );
                    }
                    // Empty bindings leave the declared variable unbound.
                    b"binding" => cur_var = None,
                    b"result" => {
                        bound_names.clear();
                        rows.push(std::mem::take(&mut cur_row));
                    }
                    b"boolean" => {
                        in_boolean = false;
                        if answer.replace(boolean(&bool_text)?).is_some() {
                            return Err("multiple ASK booleans".into());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if depth != 0 || !has_head || has_results == answer.is_some() {
        return Err("incomplete or ambiguous XML results".into());
    }
    if let Some(b) = answer {
        return Ok(Expected::Boolean(b));
    }
    Ok(Expected::Bindings {
        vars,
        rows,
        indexed: false,
    })
}

fn make_term(
    kind: &str,
    lang: Option<String>,
    dir: Option<String>,
    dt: Option<String>,
    text: String,
) -> Result<Term, String> {
    if dir.is_some() && lang.is_none() {
        return Err("base direction without a language".into());
    }
    Ok(match kind {
        "uri" => Term::NamedNode(NamedNode::new(text).map_err(|e| e.to_string())?),
        "bnode" => Term::BlankNode(oxrdf::BlankNode::new(text).map_err(|e| e.to_string())?),
        _ => {
            if let Some(lang) = lang {
                // SPARQL 1.2: `its:dir` makes this an rdf:dirLangString literal —
                // direction is part of the term and must survive into comparison.
                if let Some(dir) = dir {
                    let direction = match dir.as_str() {
                        "ltr" => oxrdf::BaseDirection::Ltr,
                        "rtl" => oxrdf::BaseDirection::Rtl,
                        other => return Err(format!("invalid base direction: {other}")),
                    };
                    Term::Literal(
                        Literal::new_directional_language_tagged_literal(text, lang, direction)
                            .map_err(|e| e.to_string())?,
                    )
                } else {
                    Term::Literal(
                        Literal::new_language_tagged_literal(text, lang)
                            .map_err(|e| e.to_string())?,
                    )
                }
            } else if let Some(dt) = dt {
                Term::Literal(Literal::new_typed_literal(
                    text,
                    NamedNode::new(dt).map_err(|e| e.to_string())?,
                ))
            } else {
                Term::Literal(Literal::new_simple_literal(text))
            }
        }
    })
}

/// DAWG result-set graph (`rs:` vocabulary) in Turtle or RDF/XML.
fn parse_rs_graph(path: &Path) -> Result<Expected, String> {
    let g = MiniGraph::load(path)?;
    let sets = g.subjects_with_type(&format!("{RS}ResultSet"));
    let [set] = sets.as_slice() else {
        return Err(format!("{}: expected one rs:ResultSet", path.display()));
    };
    let solutions = g.objects(set, &format!("{RS}solution"));
    let booleans = g.objects(set, &format!("{RS}boolean"));
    if !booleans.is_empty() {
        let [Term::Literal(l)] = booleans.as_slice() else {
            return Err("invalid rs:boolean".into());
        };
        if !solutions.is_empty() {
            return Err("both rs:boolean and rs:solution".into());
        }
        return boolean(l.value()).map(Expected::Boolean);
    }
    let vars = g
        .objects(set, &format!("{RS}resultVariable"))
        .into_iter()
        .map(|t| match t {
            Term::Literal(l) => Ok(l.value().to_string()),
            _ => Err("invalid rs:resultVariable"),
        })
        .collect::<Result<Vec<_>, _>>()?;

    // Each rs:solution is a node with rs:binding [rs:variable; rs:value] and optional rs:index.
    let mut rows: Vec<(Option<u128>, Binding)> = Vec::new();
    for sol in solutions {
        let sol = as_node(sol).ok_or("invalid rs:solution")?;
        let mut row: Binding = Vec::new();
        for b in g.objects(&sol, &format!("{RS}binding")) {
            let b = as_node(b).ok_or("invalid rs:binding")?;
            let variables = g.objects(&b, &format!("{RS}variable"));
            let values = g.objects(&b, &format!("{RS}value"));
            let ([Term::Literal(var)], [value]) = (variables.as_slice(), values.as_slice()) else {
                return Err("expected one rs:variable and rs:value per binding".into());
            };
            row.push((var.value().to_string(), (*value).clone()));
        }
        let index = match g.objects(&sol, &format!("{RS}index")).as_slice() {
            [Term::Literal(l)] => Some(l.value().parse().map_err(|_| "invalid rs:index")?),
            [] => None,
            _ => return Err("invalid rs:index".into()),
        };
        rows.push((index, row));
    }
    let indexed = rows.iter().any(|(i, _)| i.is_some());
    if indexed {
        rows.sort_by_key(|(i, _)| *i);
        if rows[0].0.is_none() || rows.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err("missing or duplicate rs:index".into());
        }
    }
    Ok(Expected::Bindings {
        vars,
        rows: rows.into_iter().map(|(_, r)| r).collect(),
        indexed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax_suite::tests::Fixture;

    #[test]
    fn ambiguous_result_graphs_cannot_supply_a_verdict() {
        let f = Fixture::new();
        let mut accepted = Vec::new();
        for body in [
            "rs:boolean true, false",
            "rs:boolean true; rs:solution []",
            "rs:boolean true. [] a rs:ResultSet; rs:boolean false",
            "rs:resultVariable <urn:x>",
            "rs:solution [rs:binding [rs:variable 'x'; rs:value 1, 2]]",
            "rs:solution [rs:binding [rs:variable 'x'; rs:value 1], [rs:variable 'x'; rs:value 2]]",
            "rs:solution [rs:index 1, 2]",
        ] {
            let path = f.write(
                "answer.ttl",
                format!("@prefix rs: <{RS}>. [] a rs:ResultSet; {body}."),
            );
            if parse_expected(&path).is_ok() {
                accepted.push(body);
            }
        }
        assert!(accepted.is_empty(), "{accepted:?}");
    }

    #[test]
    fn empty_xml_bindings_are_unbound_but_invalid_children_fail() {
        let parse = |binding: &str| {
            parse_srx_text(&format!(
                "<sparql><head><variable name='x'/></head><results><result>{binding}</result></results></sparql>"
            ))
        };
        for binding in ["<binding name='x'/>", "<binding name='x'> </binding>"] {
            let Expected::Bindings { vars, rows, .. } = parse(binding).unwrap() else {
                panic!()
            };
            assert_eq!(vars, ["x"]);
            assert_eq!(rows, [Binding::new()]);
        }
        for binding in [
            "<binding name='x'><unknown/></binding>",
            "<binding name='x'><literal/><literal/></binding>",
            "<binding name='x'><uri>urn:a</uri><unknown/></binding>",
            "<binding name='x'>oops</binding>",
            "<binding name='x'/><binding name='x'/>",
            "<binding name='y'/>",
        ] {
            assert!(parse(binding).is_err(), "{binding}");
        }
    }

    #[test]
    fn xml_requires_one_head_and_one_answer() {
        let f = Fixture::new();
        let mut accepted = Vec::new();
        for body in [
            "<head/><results/><results/>",
            "<head/><head/><results/>",
            "<head/><results/><boolean>false</boolean>",
            "<head/><boolean>true</boolean><boolean>false</boolean>",
            "<results/>",
            "<head/>",
        ] {
            if parse_expected(&f.write("answer.srx", format!("<sparql>{body}</sparql>"))).is_ok() {
                accepted.push(body);
            }
        }
        assert!(accepted.is_empty(), "{accepted:?}");
    }

    #[test]
    fn xml_and_json_preserve_nested_terms_and_literal_metadata() {
        let f = Fixture::new();
        let json = f.write(
            "terms.srj",
            r#"{"head":{"vars":["t","n"]},"results":{"bindings":[{
            "t":{"type":"triple","value":{
                "subject":{"type":"bnode","value":"a"},
                "predicate":{"type":"uri","value":"urn:p"},
                "object":{"type":"literal","xml:lang":"EN","its:dir":"rtl","value":"a&b"}}},
            "n":{"type":"literal","datatype":"urn:dt","value":"001"}
        }]}}"#,
        );
        let xml = f.write(
            "terms.srx",
            r#"<sparql><head><variable name="t"/><variable name="n"/></head>
            <results><result><binding name="t"><triple>
            <subject><bnode>a</bnode></subject>
            <predicate><uri>urn:p</uri></predicate>
            <object><literal xml:lang="en" its:dir="rtl">a&amp;b</literal></object>
            </triple></binding><binding name="n"><literal datatype="urn:dt">001</literal></binding>
            </result></results></sparql>"#,
        );
        let expected = [
            (
                "t".to_string(),
                r#"<<( _:a <urn:p> "a&b"@en--rtl )>>"#.parse::<Term>().unwrap(),
            ),
            (
                "n".to_string(),
                r#""001"^^<urn:dt>"#.parse::<Term>().unwrap(),
            ),
        ];
        for path in [json, xml] {
            let Expected::Bindings { rows, vars, .. } = parse_expected(&path).unwrap() else {
                panic!()
            };
            assert_eq!(vars, ["t", "n"]);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].len(), 2);
            for pair in &expected {
                assert!(rows[0].contains(pair), "{rows:?}");
            }
        }
    }

    #[test]
    fn implicit_graph_variables_do_not_relax_explicit_headers() {
        let f = Fixture::new();
        let binding = "rs:solution [rs:binding [rs:variable 'x'; rs:value 1]]";
        for (header, ok) in [("", true), ("rs:resultVariable 'y';", false)] {
            let path = f.write(
                "result.ttl",
                format!("@prefix rs: <{RS}>. [] a rs:ResultSet; {header} {binding}."),
            );
            assert_eq!(parse_expected(&path).is_ok(), ok);
        }
        let json =
            r#"{"head":{"vars":[]},"results":{"bindings":[{"x":{"type":"uri","value":"urn:a"}}]}}"#;
        assert!(parse_expected(&f.write("result.srj", json)).is_err());
    }

    #[test]
    fn tsv_distinguishes_empty_cells_from_missing_columns() {
        let f = Fixture::new();
        for doc in ["?x\n\n", "\n\n", "?x\t?y\n\t\n"] {
            let Expected::Bindings { rows, .. } =
                parse_expected(&f.write("result.tsv", doc)).unwrap()
            else {
                panic!()
            };
            assert_eq!(rows, [Binding::new()]);
        }
        for doc in ["?\n\n", "\n1\n", "?x\t?y\n\n"] {
            assert!(parse_expected(&f.write("result.tsv", doc)).is_err());
        }
    }

    fn srx_rows(name: &str, results: &str) -> Vec<Binding> {
        let path = std::env::temp_dir().join(format!("sparq-{name}-{}.srx", std::process::id()));
        let body = format!(
            "<sparql><head><variable name=\"v\"/></head><results>{results}</results></sparql>"
        );
        std::fs::write(&path, body).unwrap();
        let parsed = parse_expected(&path);
        std::fs::remove_file(&path).unwrap();
        match parsed.unwrap() {
            Expected::Bindings { rows, .. } => rows,
            Expected::Boolean(_) => panic!("a SELECT result"),
        }
    }

    #[test]
    fn srx_references_are_part_of_the_value() {
        let rows = srx_rows(
            "references",
            "<result><binding name=\"v\"><literal>a &lt; b &amp;&#38; c&#x20;</literal></binding>\
             </result><result><binding name=\"v\"><uri>http://ex/?a=1&amp;b=2</uri></binding>\
             </result>",
        );
        let literal = Literal::new_simple_literal("a < b && c ");
        let iri = NamedNode::new_unchecked("http://ex/?a=1&b=2");
        assert_eq!(
            rows,
            [
                [("v".to_string(), literal.into())],
                [("v".to_string(), iri.into())]
            ]
        );
    }

    #[test]
    fn srx_self_closing_result_is_a_row() {
        assert_eq!(
            srx_rows("empty-result", "<result/><result></result>").len(),
            2
        );
    }
}
