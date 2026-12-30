//! `bench/operators`, `bench/sparql-features` and `bench/builtins` time every SPARQL construct that
//! the parser knows, and sparq answers `bench/sparql-features` with as many rows as Oxigraph.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use oxigraph::io::RdfFormat;
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::Store;
use spargebra::algebra::{
    AggregateFunction, Expression, Function, GraphPattern, GraphTarget, PropertyPathExpression,
};
use spargebra::{GraphUpdateOperation, Query, SparqlParser};

/// What no file uses, and why.
const ELSEWHERE: &[(&str, &str)] = &[
    ("Lateral {", "SEP-0006: the engine refuses it"),
    ("Service {", "needs an endpoint: bench/benchmarks.d/federation-fedshop.toml"),
    ("Load {", "reads a document: the ingest suites time that"),
    ("name: Custom", "a caller's own code"),
    ("FunctionCall(Adjust", "SEP-0002: no parser option of the engine turns it on"),
];

/// `(what the debug form of the algebra shows for a variant, whether the parser has it)`. The
/// match has no wildcard, so a variant that a new parser adds does not compile here.
macro_rules! variants {
    ($($type:ident $before:literal $after:literal: $($variant:ident $fields:tt)+;)+) => {{
        $({
            #[allow(dead_code)]
            fn complete(value: &$type) {
                match value { $($type::$variant $fields => (),)+ }
            }
        })+
        [$($(concat!($before, stringify!($variant), $after)),+),+]
    }};
}

fn constructs() -> impl Iterator<Item = &'static str> {
    variants! {
        Query "" " {": Select {..} Construct {..} Describe {..} Ask {..};
        GraphPattern "" " {": Bgp {..} Path {..} Join {..} LeftJoin {..} Lateral {..} Filter {..}
            Union {..} Graph {..} Extend {..} Minus {..} Values {..} OrderBy {..} Project {..}
            Distinct {..} Reduced {..} Slice {..} Group {..} Service {..};
        PropertyPathExpression "" "(": NamedNode (..) Reverse (..) Sequence (..) Alternative (..)
            ZeroOrMore (..) OneOrMore (..) ZeroOrOne (..) NegatedPropertySet (..);
        Expression "" "(": NamedNode (..) Literal (..) Variable (..) Or (..) And (..) Equal (..)
            SameTerm (..) Greater (..) GreaterOrEqual (..) Less (..) LessOrEqual (..) In (..)
            Add (..) Subtract (..) Multiply (..) Divide (..) UnaryPlus (..) UnaryMinus (..) Not (..)
            Exists (..) Bound (..) If (..) Coalesce (..) FunctionCall (..);
        AggregateFunction "name: " "": Count {} Sum {} Avg {} Min {} Max {} GroupConcat {..} Sample {}
            Custom {..};
        Function "FunctionCall(" "": Str {} Lang {} LangMatches {} Datatype {} Iri {} BNode {} Rand {}
            Abs {} Ceil {} Floor {} Round {} Concat {} SubStr {} StrLen {} Replace {} UCase {}
            LCase {} EncodeForUri {} Contains {} StrStarts {} StrEnds {} StrBefore {} StrAfter {}
            Year {} Month {} Day {} Hours {} Minutes {} Seconds {} Timezone {} Tz {} Now {} Uuid {}
            StrUuid {} Md5 {} Sha1 {} Sha256 {} Sha384 {} Sha512 {} StrLang {} StrDt {} IsIri {}
            IsBlank {} IsLiteral {} IsNumeric {} Regex {} Triple {} Subject {} Predicate {} Object {}
            IsTriple {} LangDir {} HasLang {} HasLangDir {} StrLangDir {} Adjust {} Custom {..};
        GraphUpdateOperation "" " {": InsertData {..} DeleteData {..} DeleteInsert {..} Load {..}
            Clear {..} Create {..} Drop {..};
        GraphTarget "graph: " "": NamedNode {..} DefaultGraph {} NamedGraphs {} AllGraphs {};
    }
    .into_iter()
}

/// The `.rq` and `.ru` files of a directory, by file name.
fn files(dir: &str) -> BTreeMap<String, String> {
    let files: BTreeMap<_, _> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{dir}: {e}"))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|x| x == "rq" || x == "ru"))
        .map(|path| {
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            (name, std::fs::read_to_string(&path).unwrap())
        })
        .collect();
    assert!(!files.is_empty(), "{dir}");
    files
}

const OPERATORS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../bench/operators/queries");
const BUILTINS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../bench/builtins/queries");
const QUERIES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../bench/sparql-features/queries");
const UPDATES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../bench/sparql-features/updates");
const EXPECTED: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../bench/sparql-features/expected-rows.tsv");

/// The debug form of the parsed file, without the strings in it.
fn algebra(name: &str, text: &str) -> String {
    let parser = SparqlParser::new();
    let debug = if name.ends_with(".ru") {
        format!("{:?}", parser.parse_update(text).unwrap_or_else(|e| panic!("{name}: {e}")).operations)
    } else {
        format!("{:?}", parser.parse_query(text).unwrap_or_else(|e| panic!("{name}: {e}")))
    };
    debug.split('"').step_by(2).collect()
}

#[test]
fn every_construct_of_the_parser_is_timed() {
    let algebras: Vec<String> =
        [OPERATORS, QUERIES, UPDATES, BUILTINS]
            .into_iter()
            .flat_map(files)
            .map(|(name, text)| algebra(&name, &text))
            .collect();
    let used = |construct: &str| {
        // `Sha384` is no use of `Sha`, and `LeftJoin {` none of `Join {`.
        let part_of_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        algebras.iter().any(|text| {
            text.match_indices(construct).any(|(at, _)| {
                let (before, after) = (&text[..at], &text[at + construct.len()..]);
                !part_of_word(before.chars().next_back())
                    && !(construct.ends_with(char::is_alphanumeric) && part_of_word(after.chars().next()))
            })
        })
    };
    let missing: Vec<_> = constructs().filter(|c| !used(c)).collect();
    let elsewhere: Vec<_> = ELSEWHERE.iter().map(|(construct, _)| *construct).collect();
    assert_eq!(BTreeSet::from_iter(missing), BTreeSet::from_iter(elsewhere), "add a file to bench/sparql-features, or a reason to ELSEWHERE");
}

/// The rows that each file gives on the fixed dataset, from `expected-rows.tsv`.
fn expected() -> BTreeMap<String, usize> {
    std::fs::read_to_string(EXPECTED)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            let (name, rows) = line.split_once('\t').unwrap();
            (name.to_owned(), rows.parse().unwrap())
        })
        .collect()
}

#[test]
fn sparq_and_oxigraph_give_the_expected_rows() {
    let dir = std::env::temp_dir().join(format!("sparql-features-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let data = dir.join("data.nq");
    let dumped = Command::new(env!("CARGO_BIN_EXE_sparq-bench"))
        .args(["dump-quads", "2000"])
        .arg(&data)
        .status()
        .unwrap();
    assert!(dumped.success());
    let quads = std::fs::read_to_string(&data).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let graph = sparq_core::Graph::load_dataset(&quads, "nquads").unwrap();
    let store = Store::new().unwrap();
    store.load_from_slice(RdfFormat::NQuads, &quads).unwrap();

    let mut sparq = BTreeMap::new();
    let mut oxigraph = BTreeMap::new();
    for (name, text) in files(QUERIES) {
        let stem = name.trim_end_matches(".rq").to_owned();
        sparq.insert(stem.clone(), sparq_engine::count(&graph, &text).unwrap_or_else(|e| panic!("{name}: {e}")));
        let results = SparqlEvaluator::new().parse_query(&text).unwrap().on_store(&store).execute().unwrap();
        let QueryResults::Solutions(solutions) = results else { panic!("{name}: not a SELECT query") };
        oxigraph.insert(stem, solutions.map(Result::unwrap).count());
    }
    for (name, text) in files(UPDATES) {
        let stem = name.trim_end_matches(".ru").to_owned();
        let mut fork = graph.fork();
        sparq_engine::update_in_place(&mut fork, &text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let named: usize = fork.named().iter().map(|(_, named)| named.len()).sum();
        sparq.insert(stem.clone(), fork.len() + named);
        let copy = Store::new().unwrap();
        copy.extend(store.iter().map(Result::unwrap)).unwrap();
        copy.update(&text).unwrap();
        oxigraph.insert(stem, copy.len().unwrap());
    }
    assert_eq!(sparq, oxigraph);
    assert_eq!(sparq, expected());
}
