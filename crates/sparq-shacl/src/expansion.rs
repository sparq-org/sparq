//! Limits for parsing paths and node expressions into trees. A graph can
//! refer to one node from many places, and each place gets its own copy.
use crate::view::GraphView;
use oxrdf::{NamedOrBlankNode, Term};
use rustc_hash::FxHashMap;
use sparq_core::dict::TermParts;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

/// The deepest nesting of a path or node expression.
pub(crate) const MAX_DEPTH: usize = 64;

/// Copies allowed beyond one for each triple in the graph.
const EXTRA: usize = 100_000;

/// How many list triples the shapes of `g` may read. A list that one shape names is
/// read twice, so only shapes that share lists can use this up.
pub(crate) fn list_allowance(g: &GraphView) -> usize {
    let extra = if cfg!(test) { 10_000 } else { 10 * EXTRA };
    g.graph().len().saturating_mul(2).saturating_add(extra)
}

/// How many bytes of long terms may be read while parsing any graph. [`more_text`] adds to it.
const TEXT: usize = if cfg!(test) { 1 << 20 } else { 1 << 28 };

/// How many bytes of long terms may be read beyond [`TEXT`]. Each text of `g` can be read
/// several times, but not once for each of the many shapes that share its node.
fn more_text(g: &GraphView) -> usize {
    let texts = g.graph().dict().iter().map(|(_, parts)| match parts {
        TermParts::Iri { suffix, .. } => suffix.len(),
        TermParts::Lit { value, .. } => value.len(),
        TermParts::Blank(_) | TermParts::Triple(_) => 0,
    });
    texts.sum::<usize>().saturating_mul(16)
}

/// The texts that [`take_text`] counts. Shorter ones cost little more than their triples.
pub(crate) const LONG_TEXT: usize = 256;

/// How many bytes of [`TEXT`] each byte of a query costs, because its algebra is that much
/// larger. Prefix declarations cost one byte each: they are only read.
const PARSED: usize = 16;

/// The length of `term`, or 0 if it is short.
pub(crate) fn long_text(term: &Term) -> usize {
    fn length(term: &Term) -> usize {
        match term {
            Term::NamedNode(n) => n.as_str().len(),
            Term::BlankNode(n) => n.as_str().len(),
            Term::Literal(l) => l.value().len() + l.datatype().as_str().len() + l.language().map_or(0, str::len),
            Term::Triple(t) => {
                let subject = match &t.subject {
                    NamedOrBlankNode::NamedNode(n) => n.as_str().len(),
                    NamedOrBlankNode::BlankNode(n) => n.as_str().len(),
                };
                subject + t.predicate.as_str().len() + length(&t.object)
            }
        }
    }
    Some(length(term)).filter(|&n| n > LONG_TEXT).unwrap_or(0)
}

/// Whether an allowance is in force, so that [`take_text`] has to be called.
pub(crate) fn counts_text() -> bool {
    TEXT_LEFT.with(|t| t.get().is_some())
}

/// Counts the texts of a triple of `g` read while parsing, or returns false when they are
/// too much.
pub(crate) fn take_text(g: &GraphView, triple: &[Term; 3]) -> bool {
    let bytes = triple.iter().map(long_text).sum::<usize>();
    take_bytes(g, bytes, || (triple[0].clone(), triple[1].clone()))
}

/// Counts a query that `node` gives with the SHACL predicate `local`, with the length of
/// its prefix declarations, like [`take_text`].
pub(crate) fn take_query(
    g: &GraphView,
    node: &Term,
    local: &str,
    prefixes: usize,
    query: usize,
) -> bool {
    let bytes = query.saturating_mul(PARSED).saturating_add(prefixes);
    take_bytes(g, bytes, || {
        let predicate = oxrdf::NamedNode::new_unchecked(crate::model::sh(local));
        (node.clone(), predicate.into())
    })
}

/// Counts `bytes` of text read or copied for the subject and predicate that `value` gives, like [`take_text`].
pub(crate) fn take_bytes(g: &GraphView, bytes: usize, value: impl FnOnce() -> (Term, Term)) -> bool {
    if bytes == 0 {
        return true;
    }
    let Some((mut left, mut all)) = TEXT_LEFT.with(Cell::get) else {
        return true;
    };
    if bytes > left && !all {
        left = left.saturating_add(more_text(g));
        all = true;
    }
    let fits = bytes <= left;
    TEXT_LEFT.with(|t| t.set(Some((if fits { left - bytes } else { 0 }, all))));
    if !fits {
        exceed();
        LEFT_OUT.with_borrow_mut(|at| {
            at.get_or_insert_with(value);
        });
    }
    fits
}

/// The prefix declarations of the resources `roots` of `g`, which `assemble` puts together.
/// Within [`shared`] this happens once for each list of resources.
pub(crate) fn prefixes(g: &GraphView, roots: &[Term], assemble: impl FnOnce() -> String) -> Arc<str> {
    let graph = std::ptr::from_ref(g.graph()) as usize;
    let known = PREFIXES.with_borrow(|p| {
        let (of, blocks) = p.as_ref()?;
        (*of == graph).then(|| blocks.get(roots).cloned())
    });
    if let Some(Some(block)) = known {
        return block;
    }
    let block: Arc<str> = assemble().into();
    if known.is_some() {
        PREFIXES.with_borrow_mut(|p| {
            if let Some((_, blocks)) = p {
                blocks.insert(roots.to_vec(), block.clone());
            }
        });
    }
    block
}

/// Notes while parsing within [`shared`] that a statement of `node` with the SHACL predicate
/// `local` breaks a syntax rule. The same note counts once.
pub(crate) fn note(node: &Term, local: &'static str, message: &'static str) {
    if counts_text() {
        NOTES.with_borrow_mut(|notes| {
            let next = notes.len();
            notes.entry((node.clone(), local, message)).or_insert(next);
        });
    }
}

/// The notes since the last call, in their order.
pub(crate) fn take_notes() -> Vec<Note> {
    let mut notes: Vec<_> = NOTES.take().into_iter().collect();
    notes.sort_unstable_by_key(|(_, at)| *at);
    notes.into_iter().map(|(note, _)| note).collect()
}

/// The subject and predicate of the first value that [`take_text`] refused since the last call.
pub(crate) fn take_left_out() -> Option<(Term, Term)> {
    LEFT_OUT.take()
}

/// A node, the local name of a SHACL predicate, and the rule that its statement breaks.
type Note = (Term, &'static str, &'static str);

/// The prefix declarations for each list of resources.
type PrefixBlocks = FxHashMap<Vec<Term>, Arc<str>>;

thread_local! {
    /// The bytes that [`take_text`] has left, and whether they include [`more_text`].
    static TEXT_LEFT: Cell<Option<(usize, bool)>> = const { Cell::new(None) };
    /// The graph that [`shared`] runs for, and the results of [`prefixes`] for it.
    static PREFIXES: RefCell<Option<(usize, PrefixBlocks)>> = const { RefCell::new(None) };
    /// What [`note`] got, with the order.
    static NOTES: RefCell<FxHashMap<Note, usize>> = RefCell::default();
    static LEFT_OUT: RefCell<Option<(Term, Term)>> = const { RefCell::new(None) };
    static REMAINING: Cell<Option<usize>> = const { Cell::new(None) };
    static EXCEEDED: Cell<bool> = const { Cell::new(false) };
}

/// Notes that an expression was left out because of a limit.
pub(crate) fn exceed() {
    EXCEEDED.with(|e| e.set(true));
}

/// Whether an expression was left out since the last call.
pub(crate) fn take_exceeded() -> bool {
    EXCEEDED.with(|e| e.replace(false))
}

/// Runs `f` with one allowance for all the expressions it parses from `g`.
/// A nested call shares the allowance of the outer one.
pub(crate) fn shared<T>(g: &GraphView, f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            REMAINING.with(|r| r.set(None));
            TEXT_LEFT.with(|t| t.set(None));
            PREFIXES.take();
            NOTES.take();
        }
    }
    if REMAINING.with(Cell::get).is_some() {
        return f();
    }
    REMAINING.with(|r| r.set(Some(g.graph().len().saturating_add(EXTRA))));
    TEXT_LEFT.with(|t| t.set(Some((TEXT, false))));
    PREFIXES.set(Some((std::ptr::from_ref(g.graph()) as usize, FxHashMap::default())));
    let _reset = Reset;
    f()
}

/// Adds `parts` to `used`, a count with an allowance of its own, or returns false when that
/// would exceed it.
pub(crate) fn count(used: &mut usize, parts: usize, g: &GraphView) -> bool {
    let total = used.saturating_add(parts);
    let fits = total <= g.graph().len().saturating_add(EXTRA);
    if fits {
        *used = total;
    } else {
        exceed();
    }
    fits
}

/// Takes `parts` from the allowance, or returns false when it is used up.
pub(crate) fn take(parts: usize) -> bool {
    REMAINING.with(|r| {
        let left = r.get().and_then(|left| left.checked_sub(parts));
        r.set(r.get().map(|_| left.unwrap_or(0)));
        if left.is_none() {
            exceed();
        }
        left.is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::LONG_TEXT;
    use crate::validate_strict;
    use crate::view::GraphView;
    use oxrdf::Term;
    use sparq_core::Graph;
    use std::cell::Cell;

    /// `shapes` shapes that all name one list of `members` with `predicate`.
    fn sharing(predicate: &str, member: &str, shapes: usize, members: usize) -> Graph {
        let mut out = String::from(
            "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <http://example.org/> .
             @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> . ex:c a sh:NodeShape . ",
        );
        for i in 0..shapes {
            out += &format!("ex:s{i} a sh:NodeShape ; sh:closed false ; sh:{predicate} _:l0 . ");
        }
        for i in 0..members {
            let rest = if i + 1 == members { "()".into() } else { format!("_:l{}", i + 1) };
            out += &format!("_:l{i} rdf:first {member} ; rdf:rest {rest} . ");
        }
        Graph::load_str(&out, "turtle").unwrap()
    }

    #[test]
    fn a_long_text_that_very_many_shapes_share_is_read_a_limited_number_of_times() {
        let long = format!("\"{}\"", "x".repeat(50_000));
        let few = sharing("in", &long, 5, 1);
        assert!(validate_strict(&few, &few).is_ok());

        let many = sharing("in", &long, 500, 1);
        let failure = validate_strict(&many, &many).unwrap_err();
        assert!(failure.ill_formed.iter().any(|i| i.message.contains("long texts")));
        // The lenient report has no result, but it doesn't vouch for the data either.
        let report = crate::validate(&many, &many);
        assert!(!report.conforms && report.results.is_empty() && !report.diagnostics.is_empty());
        assert!(crate::validate(&few, &few).conforms);

        // Many long texts are no problem when each has its own shape.
        let mut own = String::from("@prefix sh: <http://www.w3.org/ns/shacl#> . ");
        let text = "x".repeat(50_000);
        for i in 0..100 {
            own += &format!("<http://example.org/{i}> a sh:NodeShape ; sh:in ( '{i}{text}' ) . ");
        }
        let own = Graph::load_str(&own, "turtle").unwrap();
        assert!(validate_strict(&own, &own).is_ok());
    }

    const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <http://example.org/> . \
        @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> . ";

    /// Checks that `few` is read, and that `many` stops at the limit for texts and is on record.
    fn only_many_are_too_much(few: &str, many: &str) {
        let parse = |shapes: &str| Graph::load_str(&format!("{PREFIXES}{shapes}"), "turtle").unwrap();
        let few = parse(few);
        let failure = validate_strict(&few, &few).err().map(|f| f.ill_formed);
        assert!(failure.is_none(), "{failure:?}");
        let many = parse(many);
        let failure = validate_strict(&many, &many).unwrap_err();
        assert!(failure.ill_formed.iter().any(|i| i.message.contains("long texts")));
        assert!(!crate::ShapesModel::parse(&few).is_incomplete());
        assert!(crate::ShapesModel::parse(&many).is_incomplete());
    }

    #[test]
    fn the_length_of_a_term_counts_all_its_texts() {
        use oxrdf::{BlankNode, Literal, NamedNode, Triple};
        let text = |n: usize| "x".repeat(n);
        let iri = |n: usize| NamedNode::new_unchecked(text(n));
        let counted = |term: Term| super::long_text(&term);
        let string = NamedNode::from(oxrdf::vocab::xsd::STRING).as_str().len();
        let lang_string = NamedNode::from(oxrdf::vocab::rdf::LANG_STRING)
            .as_str()
            .len();

        assert_eq!(counted(iri(LONG_TEXT).into()), 0);
        assert_eq!(counted(iri(LONG_TEXT + 1).into()), LONG_TEXT + 1);
        assert_eq!(counted(BlankNode::new_unchecked(text(300)).into()), 300);
        assert_eq!(
            counted(Literal::new_simple_literal(text(300)).into()),
            300 + string
        );
        let tagged = Literal::new_language_tagged_literal(text(300), "en-GB").unwrap();
        assert_eq!(counted(tagged.into()), 300 + lang_string + 5);
        let object = Literal::new_typed_literal(text(30), iri(4));
        let triple = Triple::new(iri(300), iri(2_000), object.clone());
        assert_eq!(counted(triple.into()), 2_334);
        let triple = Triple::new(BlankNode::new_unchecked(text(1)), iri(300), object);
        assert_eq!(counted(triple.into()), 335);
    }

    #[test]
    fn texts_count_only_while_a_shapes_graph_is_read() {
        let long = "x".repeat(1_000);
        let g = Graph::load_str(&format!("<urn:s> <urn:p> '{long}', 1 ."), "turtle").unwrap();
        let g = GraphView::new(&g);
        let left = || super::TEXT_LEFT.with(Cell::get).map(|(left, _)| left);
        assert!(!super::counts_text());
        super::shared(&g, || {
            assert!(super::counts_text());
            let before = left().unwrap();
            // A scan of the whole graph reads each text once, so it is free.
            assert_eq!(g.triples(None, None, None).len(), 2);
            assert_eq!(left(), Some(before));
            // Different shapes can look up the same node.
            let s = oxrdf::NamedNode::new_unchecked("urn:s").into();
            assert_eq!(g.triples(Some(&s), None, None).len(), 2);
            assert!(left().unwrap() <= before - long.len());
        });
        assert!(!super::counts_text());
    }

    #[test]
    fn the_prefixes_of_a_resource_are_put_together_once_for_each_graph() {
        let load = |text: &str| Graph::load_str(text, "turtle").unwrap();
        let (a, b) = (load("<urn:s> <urn:p> 1 ."), load("<urn:s> <urn:p> 2 ."));
        let (a, b) = (GraphView::new(&a), GraphView::new(&b));
        let root = [oxrdf::NamedNode::new_unchecked("urn:s").into()];
        let assembled = Cell::new(0);
        let block = |g: &GraphView, roots: &[Term], text: &str| {
            let assemble = || {
                assembled.set(assembled.get() + 1);
                text.to_string()
            };
            super::prefixes(g, roots, assemble).to_string()
        };
        super::shared(&a, || {
            assert_eq!(block(&a, &root, "one"), "one");
            assert_eq!(block(&a, &root, "new"), "one");
            assert_eq!(assembled.get(), 1);
            assert_eq!(block(&a, &[], "two"), "two");
            // Another graph can declare other prefixes for the same resource.
            assert_eq!(block(&b, &root, "three"), "three");
            assert_eq!(block(&a, &root, "new"), "one");
        });
        assert_eq!(assembled.get(), 3);
        assert_eq!(block(&a, &root, "four"), "four");
    }

    /// Queries are parsed, which costs more than reading their prefixes. Long prefixes
    /// alone don't use up the allowance.
    #[test]
    fn long_prefix_declarations_cost_no_more_than_their_length() {
        let declare = |resource: &str, prefix: &str| {
            let (prefix, namespace) = (prefix.repeat(20_000), "n".repeat(80_000));
            format!(
                "ex:{resource} sh:declare [ sh:prefix '{prefix}' ; sh:namespace 'http://{namespace}/' ] ."
            )
        };
        let validator = "sh:prefixes ex:Own ; sh:select 'SELECT $this { $this $PATH $max }'";
        let shapes = format!(
            "{PREFIXES} {} {}
            ex:C a sh:ConstraintComponent ; sh:prefixes ex:Shared ; sh:parameter [ sh:path ex:max ] ;
              sh:nodeValidator [ sh:prefixes ex:Own ; sh:select 'SELECT $this {{ $this ?p $max }}' ] ;
              sh:propertyValidator [ {validator} ] .
            ex:S sh:targetNode ex:x ; ex:max 1 ; sh:property ex:P .
            ex:P sh:path ex:p ; ex:max 1 ; sh:sparql [ sh:prefixes ex:Own, ex:Shared ;
              sh:select 'SELECT $this {{ $this $PATH 1 }}' ] .",
            declare("Shared", "s"),
            declare("Own", "o"),
        );
        let shapes = Graph::load_str(&shapes, "turtle").unwrap();
        let model = crate::ShapesModel::parse(&shapes);
        assert!(!model.is_incomplete(), "{:?}", model.ill_formed());
        let data = Graph::load_str(&format!("{PREFIXES} ex:x ex:p 1 ."), "turtle").unwrap();
        assert_eq!(crate::validate(&data, &shapes).results.len(), 3);
    }

    /// A shape whose list of classes was left out has no class constraint.
    #[test]
    fn a_class_list_that_was_left_out_constrains_nothing() {
        let shapes = 500;
        let mut graph = sharing("class", "ex:c", shapes, 100);
        let targets: String = (0..shapes)
            .map(|i| {
                format!(
                    "<http://example.org/s{i}> <{}> <urn:x> .\n",
                    crate::model::sh("targetNode")
                )
            })
            .collect();
        graph.apply_delta_nquads(&targets, "").unwrap();
        let left_out = validate_strict(&graph, &graph)
            .unwrap_err()
            .ill_formed
            .len();
        assert!((400..500).contains(&left_out), "{left_out}");
        let data = Graph::load_str("<urn:x> <urn:p> 1 .", "turtle").unwrap();
        assert_eq!(
            crate::validate(&data, &graph).results.len(),
            shapes - left_out
        );
    }

    #[test]
    fn queries_and_prefixes_that_very_many_shapes_share_are_parsed_a_limited_number_of_times() {
        let long = "x".repeat(2_000);
        // A constraint that shapes share.
        let constraint = |shapes: usize| {
            let shapes = (0..shapes).map(|i| format!("ex:s{i} a sh:NodeShape ; sh:sparql ex:c . "));
            let select = format!("SELECT $this WHERE {{ $this ex:p '{long}' }}");
            let prefix = "sh:declare [ sh:prefix 'ex' ; sh:namespace 'http://example.org/' ]";
            shapes.collect::<String>()
                + &format!("ex:c sh:select \"{select}\" ; sh:prefixes ex: . ex: {prefix} . ")
        };
        only_many_are_too_much(&constraint(5), &constraint(5_000));

        // A component that property shapes with a path of their own use.
        let component = |shapes: usize| {
            let shapes = (0..shapes)
                .map(|i| format!("ex:s{i} a sh:PropertyShape ; sh:path ex:p{i} ; ex:max {i} . "));
            let select = format!("SELECT $this WHERE {{ $this $PATH '{long}' }}");
            shapes.collect::<String>()
                + "ex:c a sh:ConstraintComponent ; sh:parameter [ sh:path ex:max ] ; "
                + &format!("sh:propertyValidator [ a sh:SPARQLSelectValidator ; sh:select \"{select}\" ] . ")
        };
        only_many_are_too_much(&component(5), &component(5_000));

        // Many declarations that each constraint reads.
        let declarations = |constraints: usize, own: bool| {
            let mut out = String::new();
            for i in 0..200 {
                out += &format!("ex: sh:declare [ sh:prefix 'p{i}' ; sh:namespace 'http://example.org/{i}/' ] . ");
            }
            for i in 0..constraints {
                let prefixes = if own { format!("ex:, ex:o{i}") } else { "ex:".into() };
                out += &format!("ex:s{i} a sh:NodeShape ; sh:sparql [ sh:prefixes {prefixes} ; ");
                out += "sh:select 'SELECT $this WHERE { $this p7:x p8:y }' ] . ";
            }
            out
        };
        only_many_are_too_much(&declarations(5, false), &declarations(5_000, false));
        only_many_are_too_much(&declarations(5, true), &declarations(500, true));
    }

    #[test]
    fn a_path_or_value_that_is_copied_very_often_is_copied_a_limited_number_of_times() {
        // A query with very many `$PATH`.
        let path = |times: usize| {
            let long = "x".repeat(200);
            let select = "$this $PATH ?v . ".repeat(times);
            format!("ex:s a sh:PropertyShape ; sh:path ( ex:{long} ex:q ) ; ")
                + &format!("sh:sparql [ sh:select 'SELECT $this ?v WHERE {{ {select} }}' ] . ")
        };
        only_many_are_too_much(&path(5), &path(20_000));

        // One value for the parameter of many components.
        let components = |components: usize| {
            let long = "x".repeat(50_000);
            let mut out = format!("ex:s a sh:NodeShape ; ex:p '{long}' . ");
            for i in 0..components {
                out += &format!("ex:c{i} a sh:ConstraintComponent ; sh:parameter [ sh:path ex:p ] ; ");
                out += "sh:validator [ a sh:SPARQLAskValidator ; sh:ask 'ASK { }' ] . ";
            }
            out
        };
        only_many_are_too_much(&components(5), &components(100));
    }

    #[test]
    fn a_validator_is_parsed_once_for_each_path() {
        let mut out = String::from(PREFIXES);
        for i in 0..100 {
            out += &format!("ex:s{i} a sh:PropertyShape ; sh:path ex:p{} ; ex:max {i} . ", i % 3);
        }
        out += "ex:c a sh:ConstraintComponent ; sh:parameter [ sh:path ex:max ] ; sh:propertyValidator \
            [ a sh:SPARQLSelectValidator ; sh:select 'SELECT $this WHERE { $this $PATH $max }' ] . ";
        let shapes = Graph::load_str(&out, "turtle").unwrap();
        assert_eq!(crate::ShapesModel::parse(&shapes).path_validators.len(), 3);
    }

    #[test]
    fn a_list_that_very_many_shapes_share_is_read_a_limited_number_of_times() {
        for (predicate, member) in [
            ("in", "ex:c"),
            ("languageIn", "\"en\""),
            ("class", "ex:c"),
            ("datatype", "ex:c"),
            ("nodeKind", "sh:IRI"),
            ("uniqueValuesFor", "ex:c"),
            ("ignoredProperties", "ex:c"),
            ("and", "ex:c"),
            ("or", "ex:c"),
            ("xone", "ex:c"),
        ] {
            let few = sharing(predicate, member, 20, 20);
            assert!(validate_strict(&few, &few).is_ok(), "{predicate}");

            let many = sharing(predicate, member, 500, 100);
            let failure = validate_strict(&many, &many).unwrap_err();
            // The first ones are read; each of the others is on record.
            let left_out = failure.ill_formed.len();
            assert!((400..500).contains(&left_out), "{predicate}: {left_out}");
            for construct in &failure.ill_formed {
                assert_eq!(construct.predicate, crate::model::sh(predicate));
                assert!(construct.message.contains("too often"), "{}", construct.message);
            }
        }
    }
}
