use sparq_merkle_suite::{key_class as k, poseidon as p, Fr};
use sparq_zk::field::field_from_hex_str_strict;
use std::collections::BTreeMap;

#[test]
fn content_domain_matches_the_shared_noir_digest() {
    let source = include_str!("../../../zk/noir-query/core/src/credential_content.nr");
    let value = source
        .lines()
        .find_map(|line| line.strip_prefix("global CONTENT_DOMAIN: Field = "))
        .unwrap();
    assert_eq!(
        field_from_hex_str_strict(value.trim_end_matches(';')).unwrap(),
        Fr::from(p::CONTENT_DOMAIN)
    );
    // One definition: the suite constants table does not carry another one.
    assert!(!SOURCE.contains("CONTENT_DOMAIN"));
}

/// The issuer signature relation keeps its curve constants beside their use.
#[test]
fn signature_constants_equal_the_curve_and_the_signer() {
    use ark_ec::{twisted_edwards::TECurveConfig, CurveConfig};
    use ark_ed_on_bn254::EdwardsConfig as Curve;
    use ark_ff::{Field, PrimeField};
    let source = include_str!("../../../zk/noir-query/core/src/suite_signature.nr");
    let actual: BTreeMap<_, _> = source
        .lines()
        .filter_map(|line| line.strip_prefix("global ")?.split_once(": Field = "))
        .map(|(name, value)| {
            let value = value.trim_end_matches(';');
            let value = if value.starts_with("0x") {
                field_from_hex_str_strict(value).unwrap()
            } else {
                value.parse().unwrap()
            };
            (name, value)
        })
        .collect();
    type Scalar = <Curve as CurveConfig>::ScalarField;
    let embed = |n: <Scalar as PrimeField>::BigInt| Fr::from_bigint(n).unwrap();
    let eighth = Scalar::from(8u64).inverse().unwrap();
    let expected = BTreeMap::from([
        ("D", Curve::COEFF_D),
        ("ORDER", embed(Scalar::MODULUS)),
        ("EIGHTH", embed(eighth.into_bigint())),
        (
            "COMMITMENT_DOMAIN",
            Fr::from(u64::from_be_bytes(*b"ZKSIG_C1")),
        ),
    ]);
    assert_eq!(actual, expected);
}

/// Files whose globals are pinned above, or are table states and values derived
/// in Noir, instead of constants shared with the holder.
const WITH_OWN_GLOBALS: [&str; 5] = [
    "suite_signature.nr",
    "term_bytes.nr",
    "term_calendar.nr",
    "term_image.nr",
    "term_number.nr",
];

const SOURCE: &str = include_str!("../../../zk/noir-query/core/src/suite_constants.nr");

/// Whether the global that this code begins with only groups constants of
/// suite_constants, which are pinned there, and has no value of its own.
fn lists_pinned_names(code: &str) -> bool {
    let names = code.split_once('=').and_then(|(_, value)| {
        let list = value
            .split_once(';')?
            .0
            .trim()
            .strip_prefix('[')?
            .strip_suffix(']')?;
        Some(list.split(',').map(str::trim).filter(|n| !n.is_empty()))
    });
    names.is_some_and(|mut names| names.all(|name| SOURCE.contains(&format!("pub global {name}:"))))
}

#[test]
fn a_global_with_a_value_of_its_own_is_noticed() {
    assert!(lists_pinned_names(
        "A: [Field; 2] = [DT_INTEGER, DT_LONG]; fn"
    ));
    for own in [
        "A: Field = 7;",
        "A: [Field; 1] = [7];",
        "A: [Field; 2] = [DT_INTEGER, 7];",
        "A: [Field; 2] = [DT_INTEGER; 2];",
    ] {
        assert!(!lists_pinned_names(own), "{own}");
    }
}

#[test]
fn every_noir_constant_equals_its_rust_source() {
    let directory =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk/noir-query/core/src");
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        // Scope: the credential suite's own files. Other lanes pin their own constants.
        let name = path.file_name().unwrap().to_string_lossy();
        if path.extension().is_some_and(|e| e == "nr")
            && (name.starts_with("suite") || name.starts_with("term"))
            && name != "suite_constants.nr"
            && !WITH_OWN_GLOBALS.contains(&&*name)
        {
            let source = std::fs::read_to_string(&path).unwrap();
            let code = source.lines().map(|line| line.split("//").next().unwrap());
            let words: Vec<_> = code.flat_map(str::split_whitespace).collect();
            for declaration in words.join(" ").split("global ").skip(1) {
                assert!(
                    lists_pinned_names(declaration),
                    "declare every protocol constant in suite_constants: {}",
                    path.display()
                );
            }
        }
    }
    let mut actual = BTreeMap::new();
    assert!(!SOURCE.contains("/*"));
    for declaration in SOURCE.split("pub global ").skip(1) {
        let (name, rest) = declaration.split_once(':').unwrap();
        let (_, rest) = rest.split_once('=').unwrap();
        let value = rest.split_once(';').unwrap().0.trim();
        let value = if value.starts_with("0x") {
            field_from_hex_str_strict(value).unwrap()
        } else {
            Fr::from(value.parse::<u64>().unwrap())
        };
        assert!(actual.insert(name.to_owned(), value).is_none());
    }
    assert_eq!(
        SOURCE
            .lines()
            .map(|l| l.split("//").next().unwrap())
            .flat_map(str::split_whitespace)
            .filter(|w| *w == "global")
            .count(),
        actual.len()
    );
    let mut expected = BTreeMap::new();
    for (name, value) in [
        ("TERM_DOMAIN", p::TERM_DOMAIN),
        ("QUAD_DOMAIN", p::QUAD_DOMAIN),
        ("SALT_DOMAIN", p::SALT_DOMAIN),
        ("LEAF_DOMAIN", p::LEAF_DOMAIN),
        ("NODE_DOMAIN", p::NODE_DOMAIN),
        ("MESSAGE_DOMAIN", p::MESSAGE_DOMAIN),
        ("DATATYPE_DOMAIN", p::DATATYPE_DOMAIN),
        ("LANGUAGE_DOMAIN", p::LANGUAGE_DOMAIN),
        ("SUITE_DOMAIN", p::SUITE_DOMAIN),
        ("PACK_BYTES", p::PACK_BYTES as u64),
        ("KEY_BYTES", sparq_merkle_suite::KEY_BYTES as u64),
    ] {
        expected.insert(name.to_owned(), Fr::from(value));
    }
    for (name, value) in [
        ("NONE", k::NONE),
        ("DECIMAL", k::DECIMAL),
        ("DOUBLE", k::DOUBLE),
        ("DATE_TIME", k::DATE_TIME),
        ("LOCAL_DATE_TIME", k::LOCAL_DATE_TIME),
        ("BOOLEAN", k::BOOLEAN),
        ("STRING", k::STRING),
        ("STRING_PREFIX", k::STRING_PREFIX),
        ("DATE", k::DATE),
        ("UNREPRESENTABLE", k::UNREPRESENTABLE),
    ] {
        expected.insert(format!("CLASS_{name}"), Fr::from(value));
    }
    for dt in [
        "integer",
        "decimal",
        "double",
        "float",
        "dateTime",
        "dateTimeStamp",
        "dayTimeDuration",
        "boolean",
        "string",
        "date",
        "nonPositiveInteger",
        "negativeInteger",
        "long",
        "int",
        "short",
        "byte",
        "nonNegativeInteger",
        "unsignedLong",
        "unsignedInt",
        "unsignedShort",
        "unsignedByte",
        "positiveInteger",
    ] {
        expected.insert(
            format!("DT_{}", dt.to_ascii_uppercase()),
            p::hash_bytes(
                p::DATATYPE_DOMAIN,
                format!("http://www.w3.org/2001/XMLSchema#{dt}").as_bytes(),
            ),
        );
    }
    for (name, value) in [
        (
            "KIND_DEFAULT_GRAPH",
            sparq_merkle_suite::term_kind::DEFAULT_GRAPH,
        ),
        ("KIND_IRI", sparq_merkle_suite::term_kind::IRI),
        ("KIND_BLANK_NODE", sparq_merkle_suite::term_kind::BLANK_NODE),
        ("KIND_LITERAL", sparq_merkle_suite::term_kind::LITERAL),
    ] {
        expected.insert(name.to_owned(), Fr::from(value));
    }
    expected.insert(
        "DT_LANGSTRING".to_owned(),
        p::hash_bytes(
            p::DATATYPE_DOMAIN,
            b"http://www.w3.org/1999/02/22-rdf-syntax-ns#langString",
        ),
    );
    for (name, value) in [
        (
            "METADATA_DOMAIN",
            sparq_merkle_suite::metadata::METADATA_DOMAIN,
        ),
        ("GRAPH_DOMAIN", sparq_merkle_suite::metadata::GRAPH_DOMAIN),
        (
            "MULTIKEY_CODEC",
            sparq_merkle_suite::metadata::MULTIKEY_CODEC as u64,
        ),
        (
            "MULTIKEY_LENGTH",
            sparq_merkle_suite::metadata::MULTIKEY_LENGTH as u64,
        ),
        (
            "LEXICAL_SHORT",
            sparq_merkle_suite::metadata::LEXICAL_BUCKETS[0] as u64,
        ),
        (
            "LEXICAL_MEDIUM",
            sparq_merkle_suite::metadata::LEXICAL_BUCKETS[1] as u64,
        ),
        (
            "LEXICAL_LONG",
            sparq_merkle_suite::metadata::LEXICAL_BUCKETS[2] as u64,
        ),
        (
            "DATATYPE_CAPACITY",
            sparq_merkle_suite::metadata::DATATYPE_CAPACITY as u64,
        ),
        (
            "LANGUAGE_CAPACITY",
            sparq_merkle_suite::metadata::LANGUAGE_CAPACITY as u64,
        ),
    ] {
        expected.insert(name.to_owned(), Fr::from(value));
    }
    for (i, b) in sparq_merkle_suite::metadata::MULTIKEY_PREFIX
        .iter()
        .enumerate()
    {
        expected.insert(format!("MULTIKEY_PREFIX_{i}"), Fr::from(*b));
    }
    for (name, value) in [
        ("LANG_EMPTY", p::hash_bytes(p::LANGUAGE_DOMAIN, b"")),
        ("LANG_EN", p::hash_bytes(p::LANGUAGE_DOMAIN, b"en")),
        ("DEFAULT_GRAPH_ENC", p::default_graph().enc),
        (
            "DT_OTHER",
            p::hash_bytes(
                p::DATATYPE_DOMAIN,
                b"http://www.w3.org/2001/XMLSchema#other",
            ),
        ),
    ] {
        expected.insert(name.to_owned(), value);
    }
    for (name, iri) in sparq_merkle_suite::metadata::VOCABULARY {
        let term = oxrdf::Term::NamedNode(oxrdf::NamedNode::new_unchecked(*iri));
        expected.insert(
            format!("IRI_{name}_IDENTITY"),
            p::term_identity(&term).unwrap(),
        );
        expected.insert(
            format!("IRI_{name}"),
            p::term_cell(
                &oxrdf::Term::NamedNode(oxrdf::NamedNode::new_unchecked(*iri)),
                0,
            )
            .unwrap()
            .enc,
        );
    }
    expected.insert(
        "GRAPH_VECTOR".to_owned(),
        sparq_merkle_suite::metadata::graph_name([11, 13], 1)
            .unwrap()
            .enc,
    );
    expected.insert("SUITE_ID".to_owned(), p::suite_id());
    expected.insert(
        "INDEXED_SUITE_ID".to_owned(),
        sparq_merkle_suite::indexed::suite_id(),
    );
    expected.insert(
        "HBS_SUITE_ID".to_owned(),
        sparq_merkle_suite::hbs::suite_id(),
    );
    expected.insert(
        "MLDSA_SUITE_ID".to_owned(),
        sparq_merkle_suite::mldsa::suite_id(),
    );
    assert_eq!(actual, expected);
    let members = [
        "SUITE_ID",
        "INDEXED_SUITE_ID",
        "HBS_SUITE_ID",
        "MLDSA_SUITE_ID",
    ];
    for (i, a) in members.iter().enumerate() {
        for b in &members[i + 1..] {
            assert_ne!(actual[*a], actual[*b], "{a} and {b} share a suite word");
        }
    }
    let tags = [
        p::TERM_DOMAIN,
        p::QUAD_DOMAIN,
        p::SALT_DOMAIN,
        p::LEAF_DOMAIN,
        p::NODE_DOMAIN,
        p::MESSAGE_DOMAIN,
        p::DATATYPE_DOMAIN,
        p::LANGUAGE_DOMAIN,
        p::SUITE_DOMAIN,
        p::CONTENT_DOMAIN,
        sparq_merkle_suite::metadata::METADATA_DOMAIN,
        sparq_merkle_suite::metadata::GRAPH_DOMAIN,
    ];
    for (i, a) in tags.iter().enumerate() {
        for b in &tags[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

#[test]
fn noir_identity_vectors_equal_native() {
    use oxrdf::{BlankNode, Literal, NamedNode, Term};
    let vectors = include_str!("../../../zk/noir-query/core/src/term_identity_tests.nr");
    let terms = [
        (
            "iri",
            Term::NamedNode(NamedNode::new_unchecked("urn:identity")),
        ),
        (
            "blank",
            Term::BlankNode(BlankNode::new_unchecked("urn:identity")),
        ),
        (
            "plain",
            Term::Literal(Literal::new_simple_literal("example")),
        ),
        (
            "typed",
            Term::Literal(Literal::new_typed_literal(
                "7",
                NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#decimal"),
            )),
        ),
        (
            "lang",
            Term::Literal(Literal::new_language_tagged_literal("example", "en").unwrap()),
        ),
    ];
    let mut expected: Vec<_> = terms
        .iter()
        .map(|(name, term)| (*name, p::term_identity(term).unwrap()))
        .collect();
    expected.push(("default", p::default_graph().identity));
    for (name, native) in expected {
        let marker = format!("assert({name}.identity() == ");
        let literal = vectors
            .split_once(&marker)
            .unwrap()
            .1
            .split_once(')')
            .unwrap()
            .0;
        assert_eq!(
            field_from_hex_str_strict(literal).unwrap(),
            native,
            "{name}"
        );
    }
}
