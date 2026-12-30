//! Calls of the built-in functions (SPARQ-PATCHES.md §27).

#![allow(clippy::tests_outside_test_module, clippy::panic, clippy::expect_used)]

use spargebra::SparqlParser;

/// Every function with ordinary arguments: its names, and how many arguments it takes.
const FUNCTIONS: [(&[&str], usize, usize); 58] = [
    (&["STR"], 1, 1),
    (&["LANG"], 1, 1),
    (&["LANGMATCHES"], 2, 2),
    (&["LANGDIR"], 1, 1),
    (&["DATATYPE"], 1, 1),
    (&["IRI", "URI"], 1, 1),
    (&["BNODE"], 0, 1),
    (&["RAND"], 0, 0),
    (&["ABS"], 1, 1),
    (&["CEIL"], 1, 1),
    (&["FLOOR"], 1, 1),
    (&["ROUND"], 1, 1),
    (&["CONCAT"], 0, usize::MAX),
    (&["SUBSTR"], 2, 3),
    (&["STRLEN"], 1, 1),
    (&["REPLACE"], 3, 4),
    (&["UCASE"], 1, 1),
    (&["LCASE"], 1, 1),
    (&["ENCODE_FOR_URI"], 1, 1),
    (&["CONTAINS"], 2, 2),
    (&["STRSTARTS"], 2, 2),
    (&["STRENDS"], 2, 2),
    (&["STRBEFORE"], 2, 2),
    (&["STRAFTER"], 2, 2),
    (&["YEAR"], 1, 1),
    (&["MONTH"], 1, 1),
    (&["DAY"], 1, 1),
    (&["HOURS"], 1, 1),
    (&["MINUTES"], 1, 1),
    (&["SECONDS"], 1, 1),
    (&["TIMEZONE"], 1, 1),
    (&["TZ"], 1, 1),
    (&["NOW"], 0, 0),
    (&["UUID"], 0, 0),
    (&["STRUUID"], 0, 0),
    (&["MD5"], 1, 1),
    (&["SHA1"], 1, 1),
    (&["SHA256"], 1, 1),
    (&["SHA384"], 1, 1),
    (&["SHA512"], 1, 1),
    (&["COALESCE"], 0, usize::MAX),
    (&["IF"], 3, 3),
    (&["STRLANG"], 2, 2),
    (&["STRLANGDIR"], 3, 3),
    (&["STRDT"], 2, 2),
    (&["sameTerm"], 2, 2),
    (&["isIRI", "isURI"], 1, 1),
    (&["isBLANK"], 1, 1),
    (&["isLITERAL"], 1, 1),
    (&["isNUMERIC"], 1, 1),
    (&["REGEX"], 2, 3),
    (&["hasLang"], 1, 1),
    (&["hasLangDir"], 1, 1),
    (&["TRIPLE"], 3, 3),
    (&["SUBJECT"], 1, 1),
    (&["PREDICATE"], 1, 1),
    (&["OBJECT"], 1, 1),
    (&["isTriple"], 1, 1),
];

/// The printed query, in lower case, or `None` if the parser rejects it.
fn printed(call: &str) -> Option<String> {
    let query = format!("SELECT ({call} AS ?z) WHERE {{ }}");
    let query = SparqlParser::new().parse_query(&query).ok()?;
    Some(query.to_string().to_lowercase())
}

fn call(name: &str, space: &str, count: usize) -> String {
    let arguments = ["?a", "?b", "?c", "?d", "?e"];
    format!("{name}{space}({})", arguments[..count].join(", "))
}

#[cfg(feature = "sparql-12")]
#[test]
fn every_function_has_its_name_and_number_of_arguments() {
    for (names, least, most) in FUNCTIONS {
        for name in names {
            for count in 0..=5 {
                let found = printed(&call(name, "", count));
                assert_eq!(
                    found.is_some(),
                    (least..=most).contains(&count),
                    "{name} {count}"
                );
                // The algebra has its own list of the names, which the printer uses.
                let Some(found) = found else { continue };
                let expected = call(names[0], "", count).to_lowercase();
                assert!(found.contains(&expected), "{found} without {expected}");
            }
        }
    }
}

#[cfg(feature = "sparql-12")]
#[test]
fn names_ignore_case_and_may_stand_apart_from_the_bracket() {
    for (names, least, _) in FUNCTIONS {
        for name in names {
            let plain = printed(&call(name, "", least));
            assert!(plain.is_some(), "{name}");
            for name in [name.to_uppercase(), name.to_lowercase()] {
                for space in ["", " ", "\t\r\n", " # (\n"] {
                    let call = call(&name, space, least);
                    assert_eq!(printed(&call), plain, "{call}");
                }
            }
        }
    }
}

#[test]
fn other_names_are_not_functions() {
    for name in [
        "", "ST", "STRx", "xSTR", "STR_", "STR1", "1STR", "STR-", "STR.", "foo", "é",
    ] {
        assert_eq!(printed(&format!("{name}(?a, ?b)")), None, "{name}");
        assert_eq!(printed(&format!("{name}(1, 2)")), None, "{name}");
    }
    for call in [
        "STR",
        "STR ?a",
        "STR(?a",
        "STR(,)",
        "STR(?a,)",
        "CONCAT(,)",
        "CONCAT(?a ?b)",
        "NOW",
        "RAND(,)",
    ] {
        assert_eq!(printed(call), None, "{call}");
    }
}

/// A list can be longer than any function needs.
#[test]
fn concat_takes_many_arguments() {
    let list = vec!["1"; 1000].join(", ");
    for name in ["CONCAT", "COALESCE"] {
        let found = printed(&format!("{name}({list})")).expect("a valid call");
        assert_eq!(found.matches("\"1\"").count(), 1000, "{name}");
    }
}

#[cfg(feature = "sep-0002")]
#[test]
fn adjust_takes_two_arguments() {
    for count in 0..=4 {
        assert_eq!(
            printed(&call("ADJUST", " ", count)).is_some(),
            count == 2,
            "{count}"
        );
    }
}

#[cfg(not(feature = "sparql-12"))]
#[test]
fn functions_of_sparql_1_2_say_what_is_missing() {
    let error = SparqlParser::new().parse_query("SELECT (isTriple(?a) AS ?z) WHERE { }");
    let error = error.expect_err("the feature is off").to_string();
    assert!(
        error.contains("isTriple function is only available in SPARQL 1.2"),
        "{error}"
    );
}
