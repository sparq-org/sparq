#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixture_support;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

use serde_json::{json, Value};
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::{Bounds, OpeningProfile},
    credential::SuiteEncoder,
    interp::{evaluate, CredentialCells},
    lower::lower,
    statement::{Layout, Statement},
    witness::{prover_toml, prover_toml_suite_fixture as prover_toml_authenticated},
};

#[path = "support/witness.rs"]
mod witness;
use witness::parse;

fn value_toml(v: &Value) -> String {
    match v {
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(value_toml).collect::<Vec<_>>().join(",")
        ),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{k}={}", value_toml(v)))
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => v.to_string(),
    }
}
fn render(input: &serde_json::Map<String, Value>) -> String {
    input
        .iter()
        .map(|(k, v)| format!("{k}={}\n", value_toml(v)))
        .collect()
}
fn change_field(value: &mut Value) {
    if let Some(text) = value.as_str() {
        let mut bytes = text.as_bytes().to_vec();
        let last = bytes.last_mut().unwrap();
        *last = if *last == b'1' { b'2' } else { b'1' };
        *value = json!(String::from_utf8(bytes).unwrap());
    } else {
        *value = json!(value.as_u64().unwrap() + 1);
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn suite_program_checks_authentication_membership_keys_and_credential_limits() {
    let Some(gate) = support::gate(
        "suite_program_checks_authentication_membership_keys_and_credential_limits",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let query = "ASK {?s <urn:p> ?x FILTER(?x >= 1 && ?x < 2)}";
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 4,
    };
    let plan = lower(query, bounds).unwrap();
    let data = authenticated::fixture();
    let cells = vec![data[0].cells(0).unwrap()];
    let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    let input = prover_toml_authenticated(
        &plan,
        &data,
        &trace,
        [7; 32],
        [3; 32],
        authenticated::issuer_root(),
    )
    .unwrap();
    let parsed = parse(&input);
    let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let artifact = driver.compile().unwrap();
    Layout::new(&plan)
        .audit_authenticated_artifact(
            &serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap(),
        )
        .unwrap();
    driver.execute(&render(&parsed), "suite_honest").unwrap();
    for field in ["s", "e", "e_k", "salt", "issuer_index"] {
        let mut changed = parsed.clone();
        change_field(&mut changed["credential_proof_0"][field]);
        assert!(
            driver
                .execute(&render(&changed), "altered_authentication")
                .is_err(),
            "altered authentication field accepted: {field}"
        );
    }
    for field in ["salts", "issuer_siblings", "config"] {
        let mut changed = parsed.clone();
        change_field(&mut changed["credential_proof_0"][field][0]);
        assert!(
            driver
                .execute(&render(&changed), "altered_membership")
                .is_err(),
            "altered membership field accepted: {field}"
        );
    }
    for field in ["pk", "r"] {
        let mut changed = parsed.clone();
        change_field(&mut changed["credential_proof_0"][field]["x"]);
        assert!(
            driver
                .execute(&render(&changed), "altered_signature_point")
                .is_err(),
            "{field}"
        );
    }
    let mut changed = parsed.clone();
    change_field(&mut changed["credential_0"][0]["subject"]["framed"]);
    assert!(driver
        .execute(&render(&changed), "altered_resource_digest")
        .is_err());
    for field in ["framed", "key"] {
        let mut changed = parsed.clone();
        change_field(&mut changed["credential_0"][0]["object"][field]);
        assert!(
            driver
                .execute(&render(&changed), "altered_object_digest")
                .is_err(),
            "altered object {field} accepted"
        );
    }
    let mut changed = parsed.clone();
    let padding = data[0].credential.count as usize;
    change_field(&mut changed["credential_0"][padding]["subject"]["framed"]);
    assert!(driver
        .execute(&render(&changed), "altered_opening_padding")
        .is_err());
    let mut changed = parsed.clone();
    changed["counts"][0] = json!(1);
    assert!(driver
        .execute(&render(&changed), "omitted_signed_quad")
        .is_err());
    let narrow = plan.clone().with_credential_quad_bounds(&[1]).unwrap();
    let statement = Statement {
        request_digest: [7; 32],
        input_commitment: sparq_zk_query::credential::dataset_commitment(&data, [3; 32]).unwrap(),
        signature_mode: 1,
        result: trace.result.clone(),
        result_digest: [0; 32],
    };
    let words = Layout::new(&narrow)
        .reconstruct_authenticated(&narrow, &statement, authenticated::issuer_root())
        .unwrap();
    let mut changed = parsed.clone();
    changed["credential_quad_bounds"] = json!([1]);
    changed["statement_binding"] = json!(sparq_zk_query::statement::hex(*words.last().unwrap()));
    assert!(
        driver
            .execute(&render(&changed), "credential_limit_exceeded")
            .is_err(),
        "altered credential limit accepted"
    );
    let forged = incorrect_key_signed_witness(&plan, &data[0], &parsed, &trace.result);
    assert!(
        driver
            .execute(&render(&forged), "issuer_key_disagrees_with_lexical_form")
            .is_err(),
        "altered signed value key accepted"
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn suite_constant_scan_preserves_literal_identity() {
    let Some(gate) = support::gate(
        "suite_constant_scan_preserves_literal_identity",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let plan = lower(
        "ASK {?s <urn:p> 1}",
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap();
    let data = authenticated::fixture();
    let cells = vec![data[0].cells(0).unwrap()];
    let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    assert_eq!(trace.result, sparq_zk_query::interp::ResultValue::Ask(true));
    let honest = parse(
        &prover_toml_authenticated(
            &plan,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap(),
    );
    let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver.compile().unwrap();
    driver
        .execute(&render(&honest), "constant_scan_honest")
        .unwrap();
    let altered = incorrect_key_signed_witness(&plan, &data[0], &honest, &trace.result);
    fixture_support::assert_engine(
        "ASK {?s <urn:p> 1}",
        &data[0].credential.document,
        &sparq_zk_query::interp::ResultValue::Ask(true),
    );
    assert_eq!(altered["result"], json!(true));
    driver
        .execute(&render(&altered), "constant_scan_identity_statement")
        .unwrap();
    // A released literal is RDF identity, without an unused value-key claim.
    let plan = lower(
        "SELECT ?x WHERE {?s <urn:p> ?x}",
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap();
    let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    let honest = parse(
        &prover_toml_authenticated(
            &plan,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap(),
    );
    let altered = incorrect_key_signed_witness(&plan, &data[0], &honest, &trace.result);
    assert_eq!(altered["result"], honest["result"]);
    let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver.compile().unwrap();
    driver
        .execute(&render(&honest), "released_literal_honest")
        .unwrap();
    driver
        .execute(&render(&altered), "released_literal_identity")
        .unwrap();
    let plan = lower(
        "ASK {?s <urn:p> ?x FILTER(?x IN (\"alpha\",\"other\"))}",
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap();
    let data = vec![authenticated::sign("<urn:s> <urn:p> \"alpha\" .", 0)];
    let cells = vec![data[0].cells(0).unwrap()];
    let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    assert_eq!(trace.result, sparq_zk_query::interp::ResultValue::Ask(true));
    let honest = parse(
        &prover_toml_authenticated(
            &plan,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap(),
    );
    let altered = signed_key_witness(
        &plan,
        &data[0],
        &honest,
        "alpha",
        oxrdf::Literal::new_simple_literal("beta"),
    );
    assert_eq!(altered["result"], json!(true));
    let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver.compile().unwrap();
    driver
        .execute(&render(&honest), "plain_string_membership_honest")
        .unwrap();
    driver
        .execute(&render(&altered), "plain_string_membership_identity")
        .unwrap();
    long_object_profile_executes_a_suite_multikey_opening();
    support::complete(gate);
}

fn long_object_profile_executes_a_suite_multikey_opening() {
    use sparq_zk_query::capacity::OpeningProfile;
    let lexical = sparq_merkle_suite::metadata::multikey(
        &sparq_zk::sig::SecretKey::from_seed(23).public_key(),
    )
    .unwrap();
    let data = vec![authenticated::sign(
        &format!("<urn:s> <urn:key> \"{lexical}\" ."),
        0,
    )];
    let compact = lower(
        "ASK {?s <urn:key> ?key}",
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap();
    let plan = compact
        .clone()
        .with_opening_profile(OpeningProfile::LongObjects);
    let cells = vec![data[0]
        .cells_with_profile(0, OpeningProfile::LongObjects)
        .unwrap()];
    let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    assert!(prover_toml_authenticated(
        &compact,
        &data,
        &trace,
        [7; 32],
        [3; 32],
        authenticated::issuer_root()
    )
    .is_err());
    let input = prover_toml_authenticated(
        &plan,
        &data,
        &trace,
        [7; 32],
        [3; 32],
        authenticated::issuer_root(),
    )
    .unwrap();
    check_signed_object(
        &plan,
        &input,
        &oxrdf::Literal::new_simple_literal("other").into(),
    );
}

/// The object of a credential quad as its signed leaf and its readers see it.
fn object_digest(term: &oxrdf::Term) -> Value {
    use sparq_merkle_suite::poseidon as suite;
    use sparq_zk::field::field_to_hex;
    let cell = suite::term_cell(term, 0).unwrap();
    json!({
        "kind": cell.kind,
        "framed": field_to_hex(&suite::hash_bytes(suite::TERM_DOMAIN, &cell.bytes)),
        "key": field_to_hex(&cell.key),
        "key_class": cell.key_class,
        "datatype": field_to_hex(&cell.dt),
        "language": field_to_hex(&cell.lang),
    })
}

/// The program refuses another object under the original signature.
fn check_signed_object(plan: &sparq_zk_query::plan::Plan, input: &str, other: &oxrdf::Term) {
    let package = sparq_zk_query::codegen::generate_suite_fixture(plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let artifact = driver.compile().unwrap();
    Layout::new(plan)
        .audit_authenticated_artifact(
            &serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap(),
        )
        .unwrap();
    driver.execute(input, "signed_object_honest").unwrap();
    let mut altered = parse(input);
    altered["credential_0"][0]["object"] = object_digest(other);
    assert!(
        driver
            .execute(&render(&altered), "signed_object_changed")
            .is_err(),
        "altered signed object accepted"
    );
}

fn wide_iri_witness() -> (sparq_zk_query::plan::Plan, String) {
    use sparq_zk_query::interp::ResultValue;
    let iri = format!("<urn:{}>", "r".repeat(252));
    let source = format!("{iri} {iri} {iri} .");
    let credential = authenticated::sign(&source, 0);
    let cells = credential
        .cells_with_profile(0, OpeningProfile::Wide)
        .unwrap();
    let query = "ASK { ?s ?p ?o FILTER(isIRI(?o)) }";
    let plan = lower(
        query,
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap()
    .with_opening_profile(OpeningProfile::Wide);
    let trace = evaluate(&plan, &[cells], &SuiteEncoder).unwrap();
    assert_eq!(trace.result, ResultValue::Ask(true));
    fixture_support::assert_engine(query, &source, &trace.result);
    let input = prover_toml_authenticated(
        &plan,
        &[credential],
        &trace,
        [7; 32],
        [3; 32],
        authenticated::issuer_root(),
    )
    .unwrap();
    (plan, input)
}

#[test]
fn wide_profile_authenticates_full_length_iris_in_all_positions() {
    wide_iri_witness();
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn wide_profile_checks_the_last_signed_iri_byte() {
    let Some(gate) = support::gate(
        "wide_profile_checks_the_last_signed_iri_byte",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let (plan, input) = wide_iri_witness();
    let other = format!("urn:{}s", "r".repeat(251));
    check_signed_object(
        &plan,
        &input,
        &oxrdf::NamedNode::new_unchecked(other).into(),
    );
    support::complete(gate);
}

const NUMERIC_FILTER: &str = "ASK { ?s <urn:p> ?x FILTER(isNumeric(?x)) }";
const NUMERIC_BIND: &str =
    "ASK { ?s <urn:p> ?x BIND(isNumeric(?x) AS ?n) FILTER(sameTerm(?n, true)) }";

fn wide_numeric_witnesses(query: &str, suffix: char) -> (sparq_zk_query::plan::Plan, Vec<String>) {
    let tag = format!("x{}-abcd-abc{suffix}", "-abcdefgh".repeat(13));
    assert_eq!(tag.len(), 128);
    let datatype = format!("urn:{}{suffix}", "d".repeat(251));
    let unsigned = "http://www.w3.org/2001/XMLSchema#unsignedLong";
    let mut witnesses = vec![];
    let mut plans = vec![];
    for (object, expected) in [
        (format!(r#""{}"@{tag}"#, "λ".repeat(64)), false),
        (format!(r#""1"^^<{datatype}>"#), false),
        (format!(r#""18446744073709551615"^^<{unsigned}>"#), true),
        (format!(r#""18446744073709551616"^^<{unsigned}>"#), false),
    ] {
        let (plan, input) = issuer_ask_with_profile(
            query,
            &format!("<urn:s> <urn:p> {object} ."),
            2,
            expected,
            OpeningProfile::Wide,
        )
        .unwrap();
        plans.push(plan);
        witnesses.push(input);
    }
    let plan = plans.pop().unwrap();
    assert!(plans.iter().all(|p| p.hash() == plan.hash()));
    (plan, witnesses)
}

#[test]
fn wide_numeric_test_uses_one_plan_across_signed_datatypes() {
    for query in [NUMERIC_FILTER, NUMERIC_BIND] {
        wide_numeric_witnesses(query, 'd');
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn wide_numeric_test_binds_signed_literal_metadata() {
    let Some(gate) = support::gate(
        "wide_numeric_test_binds_signed_literal_metadata",
        &["nargo", "bb"],
    ) else {
        return;
    };
    for (query, read_prefix) in [(NUMERIC_FILTER, "reads_"), (NUMERIC_BIND, "closed_reads_")] {
        check_numeric_metadata(query, read_prefix);
    }
    support::complete(gate);
}

fn check_numeric_metadata(query: &str, read_prefix: &str) {
    let (plan, witnesses) = wide_numeric_witnesses(query, 'd');
    let (other, changed) = wide_numeric_witnesses(query, 'e');
    assert_eq!(plan.hash(), other.hash());
    let package = sparq_zk_query::codegen::generate(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    for input in &witnesses {
        driver.execute(input, "literal_metadata").unwrap();
    }
    for (i, field, last) in [(0, "language", 127), (1, "datatype", 255)] {
        let mut forged = parse(&witnesses[i]);
        let reads = forged
            .iter_mut()
            .find(|(k, _)| k.starts_with(read_prefix))
            .unwrap()
            .1;
        change_field(&mut reads[0][0][field][last]);
        fixture_support::assert_execution_refused(
            &driver,
            &render(&forged),
            "altered_read_metadata",
            "read opening differs from input cell",
        );

        // Changing one byte can reorder the signed quad hashes. Use the
        // canonical order of the altered document with the original signature.
        let mut forged = parse(&witnesses[i]);
        forged["credential_0"] = parse(&changed[i]).remove("credential_0").unwrap();
        fixture_support::assert_execution_refused(
            &driver,
            &render(&forged),
            "altered_signed_metadata",
            "challenge reduction not bound to its preimage",
        );
    }
    // The signed leaf does not bind the metadata of a literal by itself. Claim
    // another value in the credential and in every table that carries the cell.
    let integer = object_digest(&oxrdf::Literal::from(1).into());
    for (i, field, column) in [
        (0, "language", "lang"),
        (1, "datatype", "dt"),
        (3, "key_class", "key_class"),
    ] {
        let mut forged = parse(&witnesses[i]);
        let object = &mut forged["credential_0"][0]["object"];
        let honest = object[field].clone();
        assert_ne!(honest, integer[field]);
        object[field] = integer[field].clone();
        let mut cells = 0;
        for (_, table) in forged.iter_mut().filter(|(name, _)| {
            name.strip_prefix('t')
                .is_some_and(|n| n.parse::<usize>().is_ok())
        }) {
            for cell in table["rows"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .flat_map(|row| row.as_array_mut().unwrap())
                .filter(|cell| cell["kind"] == json!(3) && cell[column] == honest)
            {
                cell[column] = integer[field].clone();
                cells += 1;
            }
        }
        assert!(cells > 0, "no table carries the claimed {field}");
        fixture_support::assert_execution_refused(
            &driver,
            &render(&forged),
            "claimed_object_metadata",
            "read opening differs from input cell",
        );
    }
}

/// Overwrite a read opening, keeping the widths of its arrays.
fn write_opening(opening: &mut Value, source: Option<(&oxrdf::Term, &Vec<u8>)>) {
    let (value, datatype, language, key) = match source {
        Some((oxrdf::Term::Literal(l), key)) => (
            l.value(),
            l.datatype().as_str(),
            l.language().unwrap_or(""),
            key.as_slice(),
        ),
        Some(_) => panic!("only literals are read"),
        None => ("", "", "", &[][..]),
    };
    opening["bound"] = json!(source.is_some());
    opening["kind"] = json!(if source.is_some() { 3 } else { 0 });
    for (field, bytes) in [
        ("lexical", value.as_bytes()),
        ("datatype", datatype.as_bytes()),
        ("language", language.as_bytes()),
        ("key", key),
    ] {
        let target = opening[field].as_array_mut().unwrap();
        assert!(bytes.len() <= target.len());
        for (i, byte) in target.iter_mut().enumerate() {
            *byte = json!(bytes.get(i).copied().unwrap_or(0));
        }
        if field != "key" {
            opening[format!("{field}_len")] = json!(bytes.len());
        }
    }
}

fn incorrect_key_signed_witness(
    plan: &sparq_zk_query::plan::Plan,
    credential: &sparq_zk_query::credential::Credential,
    honest: &serde_json::Map<String, Value>,
    _original: &sparq_zk_query::interp::ResultValue,
) -> serde_json::Map<String, Value> {
    let replacement = oxrdf::Literal::new_typed_literal(
        "0",
        oxrdf::NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#integer"),
    );
    signed_key_witness(plan, credential, honest, "1", replacement)
}

fn signed_key_witness(
    plan: &sparq_zk_query::plan::Plan,
    credential: &sparq_zk_query::credential::Credential,
    honest: &serde_json::Map<String, Value>,
    target: &str,
    replacement: oxrdf::Literal,
) -> serde_json::Map<String, Value> {
    use sha2::{Digest, Sha256};
    use sparq_merkle_suite::poseidon as suite;
    use sparq_zk::{
        field::{field_from_hex_str_strict, field_to_hex},
        poseidon2, sig,
    };
    let mut rows = vec![];
    let mut changed = honest.clone();
    for (i, quad) in oxttl::NQuadsParser::new()
        .for_slice(credential.credential.document.as_bytes())
        .enumerate()
    {
        let quad = quad.unwrap();
        let mut cells = suite::quad_cells(&quad, 1).unwrap();
        let mut raw = changed["credential_0"][i].clone();
        let mut key = suite::field_bytes(cells[2].key)[1..].to_vec();
        if matches!(&quad.object,oxrdf::Term::Literal(l) if l.value()==target) {
            key = sparq_merkle_suite::comparison_key(&replacement).to_vec();
            let key_hex = key.iter().map(|b| format!("{b:02x}")).collect::<String>();
            cells[2].key = field_from_hex_str_strict(&key_hex).unwrap();
            cells[2].key_class = key[0];
            cells[2].enc = poseidon2::hash(&[
                sparq_merkle_suite::Fr::from(3u64),
                suite::hash_bytes(suite::TERM_DOMAIN, &cells[2].bytes),
                cells[2].key,
            ]);
            raw["object"]["key"] = json!(field_to_hex(&cells[2].key));
            raw["object"]["key_class"] = json!(key[0]);
        }
        let hash = suite::hash_quad(cells.clone().map(|c| c.enc));
        rows.push((
            suite::field_bytes(hash),
            hash,
            cells,
            raw,
            (quad.object, key),
        ));
    }
    rows.sort_by_key(|r| r.0);
    let hash_root = suite::root(
        &rows.iter().map(|r| r.1).collect::<Vec<_>>(),
        credential.credential.salt,
    )
    .unwrap();
    let config: [u8; 32] = Sha256::digest(credential.credential.proof_config.as_bytes()).into();
    let message = suite::signed_message(
        credential.credential.salt,
        credential.credential.count,
        hash_root,
        &config,
        credential.metadata().unwrap().digest,
    );
    let key = sig::SecretKey::from_seed(19);
    let signature = sig::sign_deterministic(&key, &message);
    assert!(sig::verify(&key.public_key(), &message, &signature));
    let w = sig::in_circuit_witness(&key.public_key(), &message, &signature).unwrap();
    for (field, v) in [("s", w.s), ("e", w.e), ("e_k", w.e_k)] {
        changed["credential_proof_0"][field] = json!(field_to_hex(&v));
    }
    changed["credential_proof_0"]["r"] = json!({"x":field_to_hex(&w.r_x),"y":field_to_hex(&w.r_y)});
    let mut operator_rows = vec![];
    let mut read_sources = vec![];
    for (i, (_, _, cells, raw, literal)) in rows.into_iter().enumerate() {
        changed["credential_0"][i] = raw.clone();
        let convert = |c: suite::TermCell| sparq_zk_query::interp::Cell {
            bound: c.bound,
            kind: c.kind,
            enc: suite::field_bytes(c.identity),
            key_class: c.key_class,
            key: suite::field_bytes(c.key),
            dt: suite::field_bytes(c.dt),
            lang: suite::field_bytes(c.lang),
            scope: c.credential,
            opening: Default::default(),
        };
        let object = convert(cells[2].clone());
        read_sources.push((object, literal));
        operator_rows.push([
            convert(cells[0].clone()),
            convert(cells[1].clone()),
            convert(cells[2].clone()),
            Default::default(),
        ]);
    }
    let bad_cells = vec![CredentialCells {
        quads: operator_rows,
    }];
    let trace = evaluate(plan, &bad_cells, &SuiteEncoder).unwrap();
    for (i, node) in plan.nodes().iter().enumerate() {
        if let sparq_zk_query::plan::Operator::Filter(input, _) = node.operator {
            let reads = changed
                .get_mut(&format!("reads_{i}"))
                .unwrap()
                .as_array_mut()
                .unwrap();
            // These fixtures have one value variable; preserve padding beyond its complete input.
            assert!(reads.iter().all(|r| r.as_array().unwrap().len() == 1));
            for (r, row) in trace.tables[input as usize].rows.iter().enumerate() {
                let value = *row.iter().find(|c| c.bound && c.kind == 3).unwrap();
                use sparq_zk_query::interp::EncodeTerm;
                let public = plan.parameters().iter().any(|p| {
                    if let sparq_zk_query::plan::Parameter::Term(t) = p {
                        SuiteEncoder.encode(t).unwrap() == value
                    } else {
                        false
                    }
                });
                let (_, (term, key)) = read_sources.iter().find(|(c, _)| *c == value).unwrap();
                write_opening(&mut reads[r][0], (!public).then_some((term, key)));
            }
        }
    }
    let raw =
        parse(&prover_toml(plan, &bad_cells, &SuiteEncoder, &trace, [7; 32], [3; 32]).unwrap());
    for (key, value) in raw {
        // Re-signing reorders the leaves, so the SCAN index hints follow the altered rows.
        if key == "result"
            || key.starts_with("target_")
            || key.starts_with("source_")
            || key
                .strip_prefix('t')
                .is_some_and(|n| n.parse::<usize>().is_ok())
        {
            changed.insert(key, value);
        }
    }
    let mut commitment = b"NQ/SUITE/V1\0\0\0\0\0".to_vec();
    commitment.extend([3; 32]);
    commitment.extend(suite::field_bytes(message));
    let commitment: [u8; 32] = Sha256::digest(commitment).into();
    let statement = Statement {
        request_digest: [7; 32],
        input_commitment: commitment,
        signature_mode: 1,
        result: trace.result,
        result_digest: [0; 32],
    };
    let words = Layout::new(plan)
        .reconstruct_authenticated(plan, &statement, authenticated::issuer_root())
        .unwrap();
    changed["input_commitment"] = json!(commitment);
    changed["statement_binding"] = json!(sparq_zk_query::statement::hex(*words.last().unwrap()));
    changed
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn read_site_keys_bind_complete_consumer_inputs_and_lexical_openings() {
    let Some(gate) = support::gate(
        "read_site_keys_bind_complete_consumer_inputs_and_lexical_openings",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 4,
    };
    let cases = [
        // Closest N0 form for the claims subquery: the old claim is rejected by FILTER.
        (
            "date",
            "2010-01-01",
            "2024-01-01",
            "2000-01-01",
            "2020-01-01",
        ),
        // Closest N0 form for MIN inputs: the larger figure still enters the consumer.
        ("integer", "2", "1", "3", "0"),
    ];
    for (datatype, target, other, replacement, threshold) in cases {
        let dt = format!("http://www.w3.org/2001/XMLSchema#{datatype}");
        let source = format!(
            "<urn:a> <urn:p> \"{target}\"^^<{dt}> .\n<urn:b> <urn:p> \"{other}\"^^<{dt}> ."
        );
        let query =
            format!("SELECT ?s WHERE {{?s <urn:p> ?x FILTER(?x >= \"{threshold}\"^^<{dt}>)}}");
        let plan = lower(&query, bounds).unwrap();
        let data = vec![authenticated::sign(&source, 0)];
        let cells = vec![data[0].cells(0).unwrap()];
        let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
        let honest = parse(
            &prover_toml_authenticated(
                &plan,
                &data,
                &trace,
                [7; 32],
                [3; 32],
                authenticated::issuer_root(),
            )
            .unwrap(),
        );
        // The constant's datatype class is part of the program identity, so each case compiles.
        let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
        let workspace = fixture_support::Workspace::new(&package);
        ProgramProver::new(&workspace.0, &package.name)
            .unwrap()
            .compile()
            .unwrap();
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        driver
            .execute(&render(&honest), "complete_read_input")
            .unwrap();
        let (filter, input) = plan
            .nodes()
            .iter()
            .enumerate()
            .find_map(|(i, n)| {
                if let sparq_zk_query::plan::Operator::Filter(input, _) = n.operator {
                    Some((i, input as usize))
                } else {
                    None
                }
            })
            .unwrap();
        let reads = format!("reads_{filter}");
        for field in ["lexical", "datatype"] {
            let mut altered = honest.clone();
            altered[&reads][0][0][field][0] = json!(88);
            assert!(
                driver
                    .execute(&render(&altered), "swapped_read_bytes")
                    .is_err(),
                "swapped read bytes accepted: {field}"
            );
        }
        let mut altered = honest.clone();
        altered[&reads][0][0] = honest[&reads][1][0].clone();
        assert!(driver
            .execute(&render(&altered), "different_quad_read")
            .is_err());
        let forged = signed_key_witness(
            &plan,
            &data[0],
            &honest,
            target,
            oxrdf::Literal::new_typed_literal(replacement, oxrdf::NamedNode::new_unchecked(&dt)),
        );
        // The hidden claim remains rejected; this is not a check on final output alone.
        if datatype == "date" {
            assert_eq!(forged["result"], honest["result"]);
        }
        let error = driver
            .execute(&render(&forged), "forged_key_in_complete_input")
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("key disagrees with lexical form"),
            "{error}"
        );
        let mut incomplete = cells.clone();
        incomplete[0].quads.remove(0);
        let incomplete_trace = evaluate(&plan, &incomplete, &SuiteEncoder).unwrap();
        assert!(incomplete_trace.tables[input].rows.len() < trace.tables[input].rows.len());
        let incomplete_input = prover_toml_authenticated(
            &plan,
            &data,
            &incomplete_trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap();
        assert!(driver
            .execute(&incomplete_input, "omitted_matching_scan_row")
            .is_err());
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn numeric_validity_checks_the_signed_lexical_form() {
    let Some(gate) = support::gate(
        "numeric_validity_checks_the_signed_lexical_form",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let witness = |value: &str, expected| {
        let source =
            format!(r#"<urn:s> <urn:p> "{value}"^^<http://www.w3.org/2001/XMLSchema#integer> ."#);
        issuer_ask_witness(NUMERIC_FILTER, &source, 2, expected).unwrap()
    };
    let (plan, valid) = witness(&"9".repeat(65), true);
    let (other, invalid) = witness("x", false);
    assert_eq!(plan.hash(), other.hash());
    let package = sparq_zk_query::codegen::generate(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver.execute(&valid, "valid_numeric").unwrap();
    driver.execute(&invalid, "invalid_numeric").unwrap();
    let mut forged = parse(&valid);
    let (_, reads) = forged
        .iter_mut()
        .find(|(name, _)| name.starts_with("reads_"))
        .unwrap();
    reads[0][0]["lexical"][0] = json!(120);
    let error = driver
        .execute(&render(&forged), "forged_numeric")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("numeric class disagrees with lexical form"),
        "{error}"
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn mixed_arithmetic_predicate_executes_with_authenticated_reads() {
    let Some(gate) = support::gate(
        "mixed_arithmetic_predicate_executes_with_authenticated_reads",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let fixtures: Vec<Value> = serde_json::from_str(include_str!(
        "../../../zk/noir-query/fixtures/conformance.json"
    ))
    .unwrap();
    let fixture = fixtures
        .iter()
        .find(|fixture| fixture["id"] == "exists-mixed-arithmetic-boolean")
        .unwrap();
    let query = fixture["query"].as_str().unwrap();
    let source = fixture["dataset"].as_str().unwrap();
    let (plan, input) = arithmetic_witness(query, source).unwrap();
    execute_issuer_ask(&plan, &input, true);
    support::complete(gate);
}

fn execute_issuer_ask(plan: &sparq_zk_query::plan::Plan, input: &str, check_controls: bool) {
    let package = sparq_zk_query::codegen::generate(plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver.execute(input, "ask_honest").unwrap();
    if !check_controls {
        return;
    }

    let honest = parse(input);
    let reject = |witness, tag, reason| {
        let error = driver
            .execute(&render(witness), tag)
            .unwrap_err()
            .to_string();
        assert!(error.contains(reason), "{tag}: {error}");
    };
    let mut altered = honest.clone();
    let result_table = format!("t{}", plan.result_node());
    altered[&result_table]["rows"][0][0]["enc"] = json!("0x01");
    reject(&altered, "ask_table", "canonical permutation");
    let mut altered = honest.clone();
    altered["result"] = json!(!honest["result"].as_bool().unwrap());
    reject(&altered, "ask_result", "ASK result");
    let mut altered = honest;
    altered["request_digest"][0] = json!(8);
    // The issuer scan checks the request-scoped graph name before the
    // final statement check. Default graph queries reach the latter.
    use sparq_zk_query::{plan::Operator, plan_closed::ClosedOperator};
    let reason = if plan.nodes().iter().any(|node| {
        matches!(
            node.operator,
            Operator::Closed(ClosedOperator::GraphSeed { .. })
        )
    }) {
        "operator rows"
    } else {
        "authenticated statement binding"
    };
    reject(&altered, "ask_request", reason);
}

fn arithmetic_witness(
    query: &str,
    source: &str,
) -> Result<(sparq_zk_query::plan::Plan, String), sparq_zk_query::Error> {
    issuer_ask_witness(query, source, 2, true)
}

fn issuer_graph(document: &str) -> sparq_core::Graph {
    use sparq_zk_query::credential::{VERIFIED_ISSUER, VERIFIED_ISSUERS};

    let mut nquads = document.to_owned();
    for line in document.lines() {
        nquads.push_str(&format!(
            "{} _:credential .\n",
            line.strip_suffix(" .").unwrap()
        ));
    }
    nquads.push_str(&format!(
        "_:credential <{VERIFIED_ISSUER}> <urn:issuer> <{VERIFIED_ISSUERS}> .\n"
    ));
    sparq_core::Graph::load_dataset(&nquads, "nquads").unwrap()
}

fn issuer_ask_witness(
    query: &str,
    source: &str,
    rows_per_table: u32,
    expected: bool,
) -> Result<(sparq_zk_query::plan::Plan, String), sparq_zk_query::Error> {
    issuer_witness(query, source, rows_per_table, Some(expected))
}

fn issuer_witness(
    query: &str,
    source: &str,
    rows_per_table: u32,
    expected: Option<bool>,
) -> Result<(sparq_zk_query::plan::Plan, String), sparq_zk_query::Error> {
    issuer_with_profile(
        query,
        source,
        rows_per_table,
        expected,
        OpeningProfile::default(),
    )
}

fn issuer_ask_with_profile(
    query: &str,
    source: &str,
    rows_per_table: u32,
    expected: bool,
    profile: OpeningProfile,
) -> Result<(sparq_zk_query::plan::Plan, String), sparq_zk_query::Error> {
    issuer_with_profile(query, source, rows_per_table, Some(expected), profile)
}

fn issuer_with_profile(
    query: &str,
    source: &str,
    rows_per_table: u32,
    expected: Option<bool>,
    profile: OpeningProfile,
) -> Result<(sparq_zk_query::plan::Plan, String), sparq_zk_query::Error> {
    use sparq_zk_query::{
        credential::assemble_issuer_dataset,
        interp::{evaluate_dataset, ResultValue},
        witness::{prover_toml_enveloped, EnvelopeInput},
    };

    let data = [authenticated::canonical_sign(source, 0)];
    let graph = issuer_graph(&data[0].credential.document);
    let plan = lower(
        query,
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table,
        },
    )?
    .with_opening_profile(profile);
    let digest = [7; 32];
    let policy = authenticated::canonical_policy();
    let dataset = assemble_issuer_dataset(&data, &policy.trust_members, digest)?;
    let mut trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder)?;
    if let Some(expected) = expected {
        assert_eq!(trace.result, ResultValue::Ask(expected), "{query}");
        fixture_support::assert_engine_on_graph(query, &graph, &trace.result, &SuiteEncoder);
    } else {
        let (_, terms) = fixture_support::dataset(&data[0].credential.document);
        let answer = trace.release(&plan, &terms, &SuiteEncoder)?;
        if query.contains("GROUP_CONCAT") {
            // A graph name is no string literal. The engine joins its spelling.
            let sparq_zk_query::answer::Answer::Select { rows, .. } = &answer else {
                unreachable!()
            };
            assert_eq!(rows, &[vec![None]], "{query}");
        } else {
            fixture_support::assert_engine_sequence_on_graph(query, &graph, &answer);
        }
    }

    let input = prover_toml_enveloped(
        &plan,
        &data,
        &trace,
        digest,
        [3; 32],
        EnvelopeInput {
            policy: &policy,
            evidence: &Default::default(),
            revealed: None,
        },
    )?;
    Ok((plan, input))
}

const ISSUER_PREFIX: &str = "PREFIX vcq: <https://w3id.org/sparq/vcq#>";

#[test]
fn synthetic_subjects_are_rejected_before_ordering() {
    for body in [
        "GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?issuer }",
        "GRAPH ?view { ?g ?predicate ?issuer }",
        "GRAPH vcq:verifiedIssuers { OPTIONAL { ?g ?p ?issuer } }",
        "GRAPH vcq:verifiedIssuers { ?issuer ^vcq:verifiedIssuer+ ?g }",
        "GRAPH vcq:verifiedIssuers { ?g !<urn:excluded> ?issuer }",
        "GRAPH vcq:verifiedIssuers { ?issuer <urn:absent>* ?g }",
    ] {
        for (key, bind) in [("?g", ""), ("?k", "BIND(?g AS ?k)")] {
            let query = format!(
                "{ISSUER_PREFIX} SELECT ?issuer {{ {body} {bind} }} ORDER BY {key} LIMIT 1"
            );
            assert!(
                matches!(issuer_witness(&query, OUTSIDE, 4, None),
                    Err(sparq_zk_query::Error::Unsupported(reason)) if reason == "graph name as lexical operand"
                ),
                "{query}"
            );
        }
    }
}

fn issuer_lexical_queries() -> [&'static str; 6] {
    [
        "SELECT ?issuer { GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?issuer } } ORDER BY ?issuer LIMIT 1",
        "SELECT (GROUP_CONCAT(?g) AS ?s) { GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?issuer } }",
        "SELECT (GROUP_CONCAT(?k) AS ?s) { GRAPH vcq:verifiedIssuers { ?g ?p ?issuer } BIND(?g AS ?k) }",
        "SELECT (GROUP_CONCAT(?g) AS ?s) { GRAPH ?g { ?s1 <urn:p> ?o } }",
        "SELECT (GROUP_CONCAT(?k) AS ?s) { GRAPH ?g { ?s1 <urn:p> ?o } BIND(?g AS ?k) }",
        "SELECT (GROUP_CONCAT(?k) AS ?s) { { SELECT (?g AS ?k) { GRAPH ?g { ?s1 <urn:p> ?o } } } }",
    ]
}

fn issuer_lexical_inputs() -> impl Iterator<Item = (sparq_zk_query::plan::Plan, String)> {
    issuer_lexical_queries()
        .map(|query| {
            let full = format!("{ISSUER_PREFIX} {query}");
            let (plan, input) =
                issuer_witness(&full, OUTSIDE, 4, None).unwrap_or_else(|e| panic!("{full}: {e}"));
            let parsed = parse(&input);
            if query.contains("GROUP_CONCAT") {
                let members = parsed
                    .iter()
                    .find(|(k, _)| k.starts_with("members_"))
                    .unwrap();
                assert_eq!(members.1[0]["bound"], false, "{query}");
                assert_eq!(members.1[0]["lexical_len"], 0);
            } else {
                let keys = parsed
                    .iter()
                    .find(|(k, _)| k.starts_with("ordered_"))
                    .unwrap();
                assert_eq!(keys.1[0][0]["lexical_len"], "urn:issuer".len());
            }
            (plan, input)
        })
        .into_iter()
}

#[test]
fn issuer_lexical_inputs_open_only_what_is_read() {
    assert_eq!(
        issuer_lexical_inputs().count(),
        issuer_lexical_queries().len()
    );
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn signed_issuer_lexical_inputs_and_unused_blank_reads() {
    let Some(gate) = support::gate(
        "signed_issuer_lexical_inputs_and_unused_blank_reads",
        &["nargo", "bb"],
    ) else {
        return;
    };
    for (plan, input) in issuer_lexical_inputs() {
        let package = sparq_zk_query::codegen::generate(&plan).unwrap();
        let workspace = fixture_support::Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        driver.execute(&input, "issuer_lexical").unwrap();
        let mut changed = parse(&input);
        let reason =
            if let Some((_, reads)) = changed.iter_mut().find(|(k, _)| k.starts_with("members_")) {
                reads[0]["lexical_len"] = json!(1);
                "non-zero padding"
            } else {
                let keys = changed
                    .iter_mut()
                    .find(|(k, _)| k.starts_with("ordered_"))
                    .unwrap();
                keys.1[0][0]["lexical"][0] = json!(120);
                "lexical opening differs from input cell"
            };
        fixture_support::assert_execution_refused(
            &driver,
            &render(&changed),
            "changed_issuer",
            reason,
        );
    }
    support::complete(gate);
}

const OUTSIDE: &str = "<urn:a> <urn:p> <urn:yes> .";
const BOOLEAN: &str = r#"<urn:a> <urn:p> "true"^^<http://www.w3.org/2001/XMLSchema#boolean> ."#;
const NEGATIVE: &str = r#"<urn:a> <urn:p> "-1"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;

fn scoped_optional(modifier: &str, order: &str) -> String {
    use sparq_zk_query::credential::VERIFIED_ISSUERS;
    format!(
        "ASK {{ GRAPH <{VERIFIED_ISSUERS}> {{
            SELECT {modifier} ?x ?y WHERE {{
                VALUES ?x {{ <urn:a> <urn:b> }}
                OPTIONAL {{ VALUES ?y {{ <urn:yes> }} FILTER EXISTS {{ ?x <urn:p> ?y }} }}
                FILTER (?y = <urn:yes>)
            }} {order}
        }} }}"
    )
}

fn bound_optional(expression: &str) -> String {
    format!(
        "ASK {{ VALUES ?x {{ <urn:a> <urn:b> }} BIND({expression} AS ?n)
            OPTIONAL {{ VALUES ?y {{ <urn:ok> }} FILTER EXISTS {{ ?x <urn:p> ?n }} }}
            FILTER (?y = <urn:ok>) }}"
    )
}

fn issuer_optional() -> String {
    use sparq_zk_query::credential::{VERIFIED_ISSUER, VERIFIED_ISSUERS};
    format!(
        "ASK {{ GRAPH <{VERIFIED_ISSUERS}> {{
            SELECT REDUCED ?x (?y AS ?alias) WHERE {{
                VALUES ?x {{ <urn:a> <urn:b> }}
                OPTIONAL {{ VALUES ?y {{ <urn:issuer> }}
                    FILTER EXISTS {{ ?g <{VERIFIED_ISSUER}> ?y }} }}
                FILTER (?y = <urn:issuer>)
            }} LIMIT 1
        }} }}"
    )
}

fn graph_cases() -> [(String, &'static str, bool); 3] {
    [
        (scoped_optional("REDUCED", ""), OUTSIDE, false),
        (scoped_optional("DISTINCT", ""), OUTSIDE, false),
        (issuer_optional(), OUTSIDE, true),
    ]
}

fn bind_cases() -> [(String, &'static str, bool); 3] {
    [
        (bound_optional("- 1"), BOOLEAN, false),
        (bound_optional("- 1"), NEGATIVE, true),
        (bound_optional("1 = 1"), BOOLEAN, true),
    ]
}

const SCORES: &str = r#"<urn:a> <urn:p> <urn:issuer> .
<urn:a> <urn:score> "4"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:trusted> <urn:issuer> ."#;
const ISSUER_GROUP: &str = "{ SELECT ?i (MAX(?score) AS ?best) WHERE {
    ?s <urn:p> ?i ; <urn:score> ?score
} GROUP BY ?i }";

#[test]
fn joined_group_key_can_supply_a_capture_without_the_aggregate() {
    use sparq_zk_query::{credential::assemble_issuer_dataset, interp::evaluate_dataset};
    let data = [authenticated::canonical_sign(SCORES, 0)];
    let graph = issuer_graph(&data[0].credential.document);
    let policy = authenticated::canonical_policy();
    let dataset = assemble_issuer_dataset(&data, &policy.trust_members, [7; 32]).unwrap();
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 8,
        rows_per_table: 2,
    };
    let scan = "GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?i }";
    for join in [
        format!("{scan} {ISSUER_GROUP}"),
        format!("{ISSUER_GROUP} {scan}"),
    ] {
        let query = |form, condition| {
            format!(
                "PREFIX vcq: <https://w3id.org/sparq/vcq#>
                {form} WHERE {{ {condition} {join} FILTER EXISTS {{ ?x <urn:trusted> ?i }} }}"
            )
        };
        for form in ["SELECT ?i ?best", "ASK"] {
            let query = query(form, "");
            let plan = lower(&query, bounds).unwrap();
            let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
            fixture_support::assert_engine_on_graph(&query, &graph, &trace.result, &SuiteEncoder);
            if form == "ASK" {
                assert_eq!(sparq_engine::ask(&graph, &query), Ok(true));
            } else {
                let rows = sparq_engine::query(&graph, &query).unwrap().rows;
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0][0].as_ref().unwrap().to_string(), "<urn:issuer>");
                assert_eq!(rows[0][1], Some(oxrdf::Literal::from(4).into()));
            }
        }
        for condition in [
            "VALUES ?best { 4 }",
            "FILTER(?best = 4)",
            "FILTER EXISTS { ?x <urn:score> ?best }",
        ] {
            let query = query("ASK", condition);
            assert_eq!(
                lower(&query, bounds).err(),
                Some(sparq_zk_query::Error::Unsupported(
                    "SAMPLE/MIN/MAX with observable bindings in EXISTS".into()
                )),
                "{query}"
            );
        }
    }
}

#[test]
fn optional_subqueries_keep_the_active_graph() {
    for (query, source, expected) in graph_cases() {
        issuer_ask_witness(&query, source, 16, expected).unwrap();
    }
    let ordered = scoped_optional("REDUCED", "ORDER BY ?x");
    assert_eq!(
        issuer_ask_witness(&ordered, OUTSIDE, 16, false).unwrap_err(),
        sparq_zk_query::Error::Unsupported("ORDER BY".into())
    );
    // Duplicate occurrences still need their own captures before projection.
    let wide = scoped_optional("REDUCED", "")
        .replace("<urn:a> <urn:b>", &"<urn:a> ".repeat(16))
        .replace(
            "VALUES ?y { <urn:yes> }",
            &format!("VALUES ?y {{ {} }}", "<urn:yes> ".repeat(16)),
        );
    assert_eq!(
        issuer_ask_witness(&wide, OUTSIDE, 16, false).unwrap_err(),
        sparq_zk_query::Error::Capacity("plan structure".into())
    );
}

#[test]
fn optional_exists_matches_the_bound_rdf_term() {
    for (query, source, expected) in bind_cases() {
        issuer_ask_witness(&query, source, 16, expected).unwrap();
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn optional_graph_and_binding_witnesses() {
    let Some(gate) = support::gate("optional_graph_and_binding_witnesses", &["nargo", "bb"]) else {
        return;
    };
    for (query, source, expected) in graph_cases().into_iter().chain(bind_cases()) {
        let (plan, input) = issuer_ask_witness(&query, source, 16, expected).unwrap();
        execute_issuer_ask(&plan, &input, expected);
    }
    support::complete(gate);
}

const SCOPED_POSITIVE_OBJECT: &str = "ASK {
    GRAPH ?g {
        SELECT DISTINCT ?x WHERE {
            VALUES ?x { <urn:a> <urn:b> }
            OPTIONAL {
                VALUES ?y { <urn:ok> }
                FILTER EXISTS { ?x <urn:p> ?o }
            }
            ?x <urn:p> +1
            FILTER (?y = <urn:ok>)
        }
    }
}";

fn positive_object_claims() -> [(String, bool); 2] {
    [("1", false), ("+1", true)].map(|(lexical, expected)| {
        let source =
            format!(r#"<urn:a> <urn:p> "{lexical}"^^<http://www.w3.org/2001/XMLSchema#integer> ."#);
        (source, expected)
    })
}

#[test]
fn scoped_positive_object_matches_the_signed_claim_only() {
    for (source, expected) in positive_object_claims() {
        issuer_ask_witness(SCOPED_POSITIVE_OBJECT, &source, 16, expected).unwrap();
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn scoped_positive_object_witnesses() {
    let Some(gate) = support::gate("scoped_positive_object_witnesses", &["nargo", "bb"]) else {
        return;
    };
    for (source, expected) in positive_object_claims() {
        let (plan, input) =
            issuer_ask_witness(SCOPED_POSITIVE_OBJECT, &source, 16, expected).unwrap();
        execute_issuer_ask(&plan, &input, expected);
    }
    support::complete(gate);
}

const PRIVATE_INT: &str = r#"<urn:s> <urn:p> "1"^^<http://www.w3.org/2001/XMLSchema#int> ."#;
const ADD_ONE: &str = "ASK { <urn:s> <urn:p> ?n FILTER (?n + 1 = 2) }";
const ADD_PUBLIC_INT: &str = r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
    ASK { <urn:s> <urn:p> ?n FILTER (?n + "1"^^xsd:int = 2) }"#;

const OPTIONAL_ADD: &str = "ASK { <urn:s> <urn:p> ?n OPTIONAL { VALUES ?y { <urn:ok> }
    FILTER (EXISTS {} && (?n + 1 = 2)) } FILTER(BOUND(?y)) }";

#[test]
fn mixed_predicates_check_private_arithmetic_in_every_boolean_position() {
    let captured = "ASK { <urn:s> <urn:p> ?n FILTER EXISTS {
        VALUES ?flag { true } FILTER (?flag && !(?n + 1 < 2)) } }";
    let bound = "ASK { <urn:s> <urn:p> ?n BIND((?n + 1 >= 2 || false) AS ?ok) FILTER(?ok) }";
    let double = PRIVATE_INT.replace("#int>", "#double>");
    let small = double.replace(r#""1""#, r#""0.5""#);
    let invalid = PRIVATE_INT.replace(r#""1""#, r#""invalid""#);
    for query in [OPTIONAL_ADD, captured, bound] {
        let mut previous = None;
        for (data, expected) in [
            (PRIVATE_INT, true),
            (&double, true),
            (&small, false),
            (&invalid, false),
        ] {
            let (plan, _) = issuer_ask_witness(query, data, 2, expected).unwrap();
            if let Some(hash) = previous.replace(plan.hash()) {
                assert_eq!(hash, plan.hash());
            }
        }
    }
}

#[test]
fn closed_arithmetic_checks_private_reads_before_proving() {
    let different = PRIVATE_INT.replace(r#""1""#, r#""01""#);
    let long = format!(
        r#"<urn:s> <urn:p> "{}1"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
        "0".repeat(
            sparq_zk_query::capacity::OpeningProfile::default()
                .limits()
                .object as usize
                - 1
        )
    );
    let float = PRIVATE_INT.replace("#int>", "#float>");
    let invalid = PRIVATE_INT.replace(r#""1""#, r#""wrong""#);
    for query in [ADD_ONE, ADD_PUBLIC_INT] {
        let plan = lower(
            query,
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap();
        for source in [PRIVATE_INT, &different, &long, &float, &invalid] {
            let (actual, input) = issuer_ask_witness(query, source, 2, source != invalid).unwrap();
            assert_eq!(actual.hash(), plan.hash());
            let openings = parse(&input);
            let value = openings
                .iter()
                .find(|(name, _)| name.starts_with("lexical_"))
                .unwrap();
            let spelling = source.split('"').nth(1).unwrap();
            assert_eq!(value.1[0]["lexical_len"], json!(spelling.len()));
            assert_eq!(
                &value.1[0]["lexical"].as_array().unwrap()[..spelling.len()],
                json!(spelling.as_bytes()).as_array().unwrap()
            );
        }
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn closed_arithmetic_executes_exact_public_subtype_read() {
    let Some(gate) = support::gate(
        "closed_arithmetic_executes_exact_public_subtype_read",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let (optional, witness) = arithmetic_witness(OPTIONAL_ADD, PRIVATE_INT).unwrap();
    execute_issuer_ask(&optional, &witness, true);
    let (plan, input) = arithmetic_witness(ADD_PUBLIC_INT, PRIVATE_INT).unwrap();
    let package = sparq_zk_query::codegen::generate(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver.execute(&input, "exact_public_subtype").unwrap();
    // A signed operand still needs a private opening even if its RDF
    // identity also occurs as a public constant in the same expression.
    let mut altered = parse(&input);
    let (_, reads) = altered
        .iter_mut()
        .find(|(name, _)| name.starts_with("lexical_"))
        .unwrap();
    assert_eq!(reads[0]["lexical"][0], json!(49));
    reads[0]["lexical"][0] = json!(50);
    let error = driver
        .execute(&render(&altered), "altered_numeric_lexical")
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("lexical opening differs from input cell"),
        "{error}"
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn request_values_use_exact_verifier_encoded_keys_without_private_openings() {
    let Some(gate) = support::gate(
        "request_values_use_exact_verifier_encoded_keys_without_private_openings",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let data = vec![authenticated::sign("<urn:s> <urn:p> <urn:o> .", 0)];
    let cells = vec![data[0].cells(0).unwrap()];
    // A language string has no comparison key, so its row still opens the literal.
    for (literal, opened) in [
        (format!("\"{}\"", "a".repeat(100)), false),
        ("\"hello\"@en".into(), true),
    ] {
        let query = format!("SELECT ?x WHERE {{VALUES ?x {{{literal}}} FILTER(?x = {literal})}}");
        let plan = lower(
            &query,
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap();
        let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
        let input = prover_toml_authenticated(
            &plan,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap();
        // The constant's datatype class is part of the program identity, so each case compiles.
        let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
        let workspace = fixture_support::Workspace::new(&package);
        ProgramProver::new(&workspace.0, &package.name)
            .unwrap()
            .compile()
            .unwrap();
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        driver.execute(&input, "verifier_values_honest").unwrap();
        let mut changed = parse(&input);
        let reads = changed
            .keys()
            .find(|k| k.starts_with("reads_"))
            .unwrap()
            .clone();
        assert_eq!(changed[&reads][0][0]["bound"], json!(opened));
        changed[&reads][0][0]["lexical"][0] = json!(1);
        assert!(driver
            .execute(&render(&changed), "verifier_values_changed_opening")
            .is_err());
    }
    support::complete(gate);
}

#[test]
fn authenticated_mixed_temporal_ordering_preserves_expression_errors() {
    let Some(gate) = support::gate(
        "authenticated_mixed_temporal_ordering_preserves_expression_errors",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let date = r#""1970-01-01"^^<http://www.w3.org/2001/XMLSchema#date>"#;
    let time = r#""1970-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime>"#;
    for (object, comparison) in [
        (time, format!("?x < {date}")),
        (date, format!("{time} > ?x")),
    ] {
        let query = format!("ASK {{ ?s <urn:p> ?x FILTER(!({comparison})) }}");
        let source = format!("<urn:s> <urn:p> {object} .");
        let plan = lower(&query, bounds).unwrap();
        let credential = authenticated::sign(&source, 0);
        let cells = [credential.cells(0).unwrap()];
        let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
        assert_eq!(
            trace.result,
            sparq_zk_query::interp::ResultValue::Ask(false)
        );
        let input = prover_toml_authenticated(
            &plan,
            &[credential],
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap();
        let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
        let workspace = fixture_support::Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let mut changed = parse(&input);
        driver
            .execute(&render(&changed), "temporal_honest")
            .unwrap();
        let (_, rows) = changed
            .iter_mut()
            .find(|(name, _)| name.starts_with("reads_"))
            .unwrap();
        let opening = &mut rows[0][0];
        assert_eq!(opening["bound"], json!(true));
        assert_eq!(opening["key"][0], json!(if object == date { 8 } else { 3 }));
        opening["key"] = json!(vec![0; 31]);
        assert!(driver
            .execute(&render(&changed), "temporal_changed")
            .is_err());
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn authenticated_temporal_ranges_use_the_checked_scalar_payload() {
    let Some(gate) = support::gate(
        "authenticated_temporal_ranges_use_the_checked_scalar_payload",
        &["nargo", "bb"],
    ) else {
        return;
    };
    for (datatype, lo, hi) in [
        ("date", "2024-01-01", "2024-02-01"),
        ("date", "1969-12-31", "1970-01-01"),
        (
            "dateTime",
            "1969-12-31T23:59:59.999Z",
            "1970-01-01T00:00:00.000Z",
        ),
        (
            "dateTime",
            "1969-12-31T23:59:59.999",
            "1970-01-01T00:00:00.000",
        ),
    ] {
        let query=format!("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?s WHERE {{?s <urn:p> ?d FILTER(?d >= \"{lo}\"^^xsd:{datatype} && ?d < \"{hi}\"^^xsd:{datatype})}}");
        let source=format!("<urn:a> <urn:p> \"{lo}\"^^<http://www.w3.org/2001/XMLSchema#{datatype}> .\n<urn:b> <urn:p> \"{hi}\"^^<http://www.w3.org/2001/XMLSchema#{datatype}> .\n");
        let plan = lower(
            &query,
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap();
        let data = vec![authenticated::sign(&source, 0)];
        let cells = vec![data[0]
            .cells_with_profile(0, plan.opening_profile())
            .unwrap()];
        let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
        fixture_support::assert_engine_with_encoder(&query, &source, &trace.result, &SuiteEncoder);
        let input = prover_toml_authenticated(
            &plan,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap();
        let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
        let workspace = fixture_support::Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let artifact = driver.compile().unwrap();
        Layout::new(&plan)
            .audit_authenticated_artifact(
                &serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap(),
            )
            .unwrap();
        driver
            .execute(&input, "temporal_range_honest")
            .unwrap_or_else(|e| panic!("{datatype} {lo}: {e}"));
        let mut changed = trace.clone();
        changed.tables[plan.result_node() as usize].rows.clear();
        let input = prover_toml_authenticated(
            &plan,
            &data,
            &changed,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap();
        assert!(driver
            .execute(&input, "temporal_range_missing_row")
            .is_err());
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn revealed_messages_keys_and_count_are_public_and_bound_to_the_opening() {
    use authenticated::record;
    use sparq_zk::sig;
    use sparq_zk_query::{
        envelope_policy::{issuer_encoding, TrustMember},
        issuer_policy::IssuerPolicy,
        statement::{EnvelopeInputs, RevealedInputs, RevealedSignature},
    };
    // One key signs for two issuers under two verification methods. The
    // single-credential envelope of this fixture lists only that key.
    const IDS: [(&str, &str); 2] = [
        ("urn:issuer:a", "urn:method:a"),
        ("urn:issuer:b", "urn:method:b"),
    ];
    let issue = |source: &str, slot: usize| {
        let key = sig::SecretKey::from_seed(19);
        let (issuer, method) = IDS[slot];
        let mut c =
            authenticated::canonical_sign_with_key(source, slot as u64, issuer, method, &key);
        c.issuer_siblings = authenticated::sign(source, 0).issuer_siblings;
        c
    };
    let member = |(issuer, method): (&str, &str), key: &sig::SecretKey| TrustMember {
        issuer: oxrdf::NamedNode::new(issuer).unwrap(),
        verification_method: oxrdf::NamedNode::new(method).unwrap(),
        key: key.public_key(),
    };
    let admit = |records: &[RevealedSignature], members: &[TrustMember]| {
        RevealedInputs::verify(records, &IssuerPolicy::Listed, members).unwrap()
    };
    let Some(gate) = support::gate(
        "revealed_messages_keys_and_count_are_public_and_bound_to_the_opening",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let plan = lower(
        "ASK {?s <urn:p> ?o}",
        Bounds {
            credentials: 2,
            quads_per_credential: 8,
            rows_per_table: 2,
        },
    )
    .unwrap();
    let data = vec![issue("<urn:a> <urn:p> <urn:o> .", 0)];
    let cells = vec![data[0]
        .cells_with_profile(0, plan.opening_profile())
        .unwrap()];
    let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    let envelope = EnvelopeInputs::issuer_only(authenticated::issuer_root());
    let input = sparq_zk_query::witness::prover_toml_suite_fixture_revealed(
        &plan, &data, &trace, [7; 32], [3; 32], &envelope,
    )
    .unwrap();
    let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let artifact = driver.compile().unwrap();
    let artifact: Value = serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap();
    let layout = Layout::new(&plan);
    layout.audit_authenticated_artifact(&artifact).unwrap();
    for name in [
        "result_digest",
        "revealed_messages",
        "revealed_keys",
        "revealed_methods",
        "revealed_issuers",
        "revealed_count",
    ] {
        let mut changed = artifact.clone();
        changed["abi"]["parameters"]
            .as_array_mut()
            .unwrap()
            .retain(|p| p["name"] != name);
        assert!(
            layout.audit_authenticated_artifact(&changed).is_err(),
            "missing {name}"
        );
    }
    let mut changed = artifact.clone();
    let messages = changed["abi"]["parameters"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|p| p["name"] == "revealed_messages")
        .unwrap();
    messages["type"]["length"] = json!(1);
    assert!(
        layout.audit_authenticated_artifact(&changed).is_err(),
        "missing one credential message"
    );
    driver.execute(&input, "revealed_honest").unwrap();
    let message = data[0].signed_message().unwrap();
    let statement = Statement {
        request_digest: [7; 32],
        input_commitment: sparq_zk_query::credential::dataset_commitment(&data, [3; 32]).unwrap(),
        signature_mode: 0,
        result: trace.result,
        result_digest: [0; 32],
    };
    for (label, key, message) in [
        (
            "message",
            sig::SecretKey::from_seed(19),
            message + sparq_merkle_suite::Fr::from(1u64),
        ),
        ("key", sig::SecretKey::from_seed(20), message),
    ] {
        let evidence = admit(&[record(&key, &message, IDS[0].1)], &[member(IDS[0], &key)]);
        let words = layout
            .reconstruct_revealed(&plan, &statement, &envelope, &evidence)
            .unwrap();
        let mut changed = parse(&input);
        if label == "message" {
            changed["revealed_messages"][0] = json!(sparq_zk::field::field_to_hex(&message));
        } else {
            changed["revealed_keys"][0] = json!(sparq_zk::field::field_to_hex(
                &sparq_merkle_suite::metadata::key_cell(&key.public_key())
                    .unwrap()
                    .enc
            ));
        }
        changed["statement_binding"] =
            json!(sparq_zk_query::statement::hex(*words.last().unwrap()));
        assert!(
            driver
                .execute(&render(&changed), "revealed_changed")
                .is_err(),
            "altered revealed {label} accepted"
        );
    }
    // Keep the valid public message/key while changing only the evidence count.
    let key = sig::SecretKey::from_seed(19);
    let admitted = admit(&[record(&key, &message, IDS[0].1)], &[member(IDS[0], &key)]);
    let mut words = layout
        .reconstruct_revealed(&plan, &statement, &envelope, &admitted)
        .unwrap();
    let count_word = words.len() - 10;
    words[count_word] = [0; 32];
    let rebound = sparq_zk_query::statement::binding(&words[..words.len() - 1]).unwrap();
    let mut changed = parse(&input);
    changed["revealed_count"] = json!(0);
    changed["statement_binding"] = json!(sparq_zk_query::statement::hex(rebound));
    assert!(
        driver
            .execute(&render(&changed), "revealed_changed_count")
            .is_err(),
        "altered revealed count accepted"
    );
    for field in ["r.x", "r.y", "s", "e", "e_k"] {
        let mut changed = parse(&input);
        let proof = &mut changed["credential_proof_0"];
        if let Some(coordinate) = field.strip_prefix("r.") {
            proof["r"][coordinate] = json!("1");
        } else {
            proof[field] = json!("1");
        }
        assert!(
            driver
                .execute(&render(&changed), "revealed_signature_padding")
                .is_err(),
            "altered revealed signature padding accepted: {field}"
        );
    }
    let two = vec![data[0].clone(), issue("<urn:b> <urn:p> <urn:o> .", 1)];
    let cells = two
        .iter()
        .enumerate()
        .map(|(i, c)| {
            c.cells_with_profile(i as u32, plan.opening_profile())
                .unwrap()
        })
        .collect::<Vec<_>>();
    let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    let input = sparq_zk_query::witness::prover_toml_suite_fixture_revealed(
        &plan, &two, &trace, [7; 32], [3; 32], &envelope,
    )
    .unwrap();
    driver.execute(&input, "revealed_two_honest").unwrap();
    let evidence = RevealedSignature::collect(&two, &IssuerPolicy::Listed).unwrap();
    let statement = Statement {
        request_digest: [7; 32],
        input_commitment: sparq_zk_query::credential::dataset_commitment(&two, [3; 32]).unwrap(),
        signature_mode: 0,
        result: trace.result,
        result_digest: [0; 32],
    };
    let trusted = sig::SecretKey::from_seed(19);
    for (label, diagnostic) in [
        ("message", None),
        ("key", None),
        ("order", None),
        // Both records hold the same key, so only the identifiers differ.
        ("identifiers", Some("revealed credential method")),
        ("issuers", Some("revealed credential issuer")),
    ] {
        let mut signatures = evidence.clone();
        let mut members = IDS.map(|ids| member(ids, &trusted));
        match label {
            "message" => {
                let message = two[1].signed_message().unwrap() + sparq_merkle_suite::Fr::from(1u64);
                signatures[1] = record(&trusted, &message, IDS[1].1);
            }
            "key" => {
                let key = sig::SecretKey::from_seed(20);
                members[1] = member(IDS[1], &key);
                signatures[1] = record(&key, &two[1].signed_message().unwrap(), IDS[1].1);
            }
            "order" => signatures.swap(0, 1),
            "identifiers" => {
                let [first, second] = &mut signatures[..] else {
                    unreachable!()
                };
                std::mem::swap(&mut first.identifiers, &mut second.identifiers);
            }
            _ => {
                let [first, second] = &mut members;
                std::mem::swap(&mut first.issuer, &mut second.issuer);
            }
        }
        let admitted = admit(&signatures, &members);
        let words = layout
            .reconstruct_revealed(&plan, &statement, &envelope, &admitted)
            .unwrap();
        let mut changed = parse(&input);
        // The four blocks precede the binding, two slots each.
        let blocks = &words[words.len() - 9..words.len() - 1];
        for (name, block) in [
            "revealed_messages",
            "revealed_keys",
            "revealed_methods",
            "revealed_issuers",
        ]
        .into_iter()
        .zip(blocks.chunks(2))
        {
            let block: Vec<_> = block
                .iter()
                .map(|w| sparq_zk_query::statement::hex(*w))
                .collect();
            changed[name] = json!(block);
        }
        for (slot, (issuer, _)) in IDS.iter().enumerate() {
            if label == "issuers" {
                let own = issuer_encoding(&oxrdf::NamedNode::new(*issuer).unwrap()).unwrap();
                assert_ne!(blocks[6 + slot], own);
            }
        }
        changed["statement_binding"] =
            json!(sparq_zk_query::statement::hex(*words.last().unwrap()));
        let error = driver
            .execute(&render(&changed), "revealed_later_slot")
            .expect_err(label)
            .to_string();
        if let Some(diagnostic) = diagnostic {
            assert!(error.contains(diagnostic), "{label}: {error}");
        }
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn canonical_envelope_program_keeps_raw_evidence_outside_sealed_views() {
    let Some(gate) = support::gate(
        "canonical_envelope_program_keeps_raw_evidence_outside_sealed_views",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let plan = lower(
        "ASK {?s <urn:p> ?x}",
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap()
    .with_opening_profile(sparq_zk_query::capacity::OpeningProfile::LongObjects);
    let package = sparq_zk_query::codegen::generate_enveloped(&plan).unwrap();
    assert_eq!(
        package.files,
        sparq_zk_query::codegen::generate_enveloped(&plan)
            .unwrap()
            .files
    );
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let artifact = driver.compile().unwrap();
    let artifact: Value = serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap();
    Layout::new(&plan)
        .audit_authenticated_artifact(&artifact)
        .unwrap();
    let inputs = artifact["abi"]["parameters"].as_array().unwrap();
    assert!(inputs
        .iter()
        .any(|p| p["name"] == "holder_evidence" && p["visibility"] == "private"));
    assert!(inputs
        .iter()
        .any(|p| p["name"] == "envelope_0" && p["visibility"] == "private"));
    let mut missing = artifact.clone();
    missing["abi"]["parameters"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["name"] != "revealed_messages");
    assert!(Layout::new(&plan)
        .audit_authenticated_artifact(&missing)
        .is_err());
    let policy = authenticated::canonical_policy();
    for property in [
        "<urn:credential> <https://www.w3.org/2018/credentials#validFrom> <urn:not-a-time> ."
            .to_string(),
        format!(
            "<urn:credential> <https://www.w3.org/2018/credentials#validUntil> \"{}\" .",
            "x".repeat(80)
        ),
    ] {
        let data = [authenticated::canonical_sign(&property, 0)];
        let dataset = sparq_zk_query::credential::assemble_issuer_dataset(
            &data,
            &policy.trust_members,
            [7; 32],
        )
        .unwrap();
        let trace =
            sparq_zk_query::interp::evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        let input = sparq_zk_query::witness::prover_toml_enveloped(
            &plan,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            sparq_zk_query::witness::EnvelopeInput {
                policy: &policy,
                evidence: &Default::default(),
                revealed: None,
            },
        )
        .unwrap();
        driver.execute(&input, "unrequested_validity").unwrap();
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn canonical_status_depth_binds_the_snapshot_and_padding() {
    let Some(gate) = support::gate(
        "canonical_status_depth_binds_the_snapshot_and_padding",
        &["nargo", "bb"],
    ) else {
        return;
    };
    use sparq_zk_query::{
        credential::assemble_issuer_dataset,
        interp::evaluate_dataset,
        witness::{prover_toml_enveloped, EnvelopeInput},
    };
    let plan = lower(
        "ASK {}",
        Bounds {
            credentials: 1,
            quads_per_credential: 16,
            rows_per_table: 2,
        },
    )
    .unwrap()
    .with_envelope_features(sparq_zk_query::plan::EnvelopeFeatures {
        status: true,
        ..Default::default()
    });
    let package = sparq_zk_query::codegen::generate(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    for depth in [0, 1, 32] {
        let (data, policy, evidence) = authenticated::canonical_status_fixture(depth);
        let dataset = assemble_issuer_dataset(&data, &policy.trust_members, [7; 32]).unwrap();
        let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        let input = prover_toml_enveloped(
            &plan,
            &data,
            &trace,
            [7; 32],
            [3; 32],
            EnvelopeInput {
                policy: &policy,
                evidence: &evidence,
                revealed: None,
            },
        )
        .unwrap();
        let row = evidence.credentials[0].statuses[0].quad_index;
        let parsed = parse(&input);
        assert_eq!(parsed["envelope_0"]["status"][0]["row"], json!(row));
        assert_eq!(parsed["envelope_0"]["status"][0]["depth"], json!(depth));
        driver
            .execute(&input, &format!("status_depth_{depth}"))
            .unwrap();
        for changed_depth in [if depth == 0 { 1 } else { depth - 1 }, 33] {
            let mut altered = parsed.clone();
            altered["envelope_0"]["status"][0]["depth"] = json!(changed_depth);
            assert!(driver
                .execute(
                    &render(&altered),
                    &format!("changed_depth_{depth}_{changed_depth}")
                )
                .is_err());
        }
        if depth == 1 {
            let mut altered = parsed.clone();
            altered["envelope_0"]["status"][0]["path"]["siblings"][1] = json!("1");
            assert!(driver.execute(&render(&altered), "status_padding").is_err());
        }
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn correlated_issuer_exists_executes_projection_and_optional_controls() {
    let Some(gate) = support::gate(
        "correlated_issuer_exists_executes_projection_and_optional_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    use sparq_zk_query::{
        credential::{assemble_issuer_dataset, VERIFIED_ISSUER, VERIFIED_ISSUERS},
        interp::{evaluate_dataset, Cell, ResultValue, Trace},
        plan::Operator,
        plan_closed::ClosedOperator,
        witness::{prover_toml_enveloped, EnvelopeInput, EnvelopeWitness},
    };
    #[derive(Clone, Copy)]
    enum Target {
        Projection,
        Group,
        Fallback,
        Minus,
        Optional,
    }
    let policy = authenticated::canonical_policy();
    let claim = "<urn:a> <urn:p> <urn:issuer> .";
    let plain = [authenticated::canonical_sign(claim, 0)];
    let scored = [authenticated::canonical_sign(SCORES, 0)];
    let labelled = [authenticated::canonical_sign(
        &format!("{claim}\n<urn:a> <urn:label> \"A\" .\n<urn:b> <urn:label> \"B\" ."),
        0,
    )];
    let [digest, alternate_digest] = [[7; 32], [8; 32]];
    let scan = format!("GRAPH <{VERIFIED_ISSUERS}> {{ ?g <{VERIFIED_ISSUER}> ?i }}");
    let optional =
        format!("GRAPH <{VERIFIED_ISSUERS}> {{ OPTIONAL {{ ?g <{VERIFIED_ISSUER}> ?i }} }}");
    let nested_projection = format!(
        "{{ SELECT ?s WHERE {{ ?s <urn:p> ?o FILTER EXISTS {{
        GRAPH <{VERIFIED_ISSUERS}> {{ ?g <{VERIFIED_ISSUER}> ?o }} MINUS {{ {scan} }}
    }} }} }}"
    );
    let nested_optional = format!(
        "OPTIONAL {{ ?g <urn:p> ?i }} FILTER EXISTS {{
        ?x <urn:p> ?i MINUS {{ GRAPH <{VERIFIED_ISSUERS}> {{ ?c <{VERIFIED_ISSUER}> ?i }} }}
    }}"
    );
    let minus_first = format!(
        "?s <urn:p> ?x MINUS {{ ?s <urn:p> ?i }}
         FILTER NOT EXISTS {{ {{ SELECT ?g WHERE {{ {scan} }} }} }}"
    );
    let local_test = format!("FILTER EXISTS {{ {scan} MINUS {{ ?a <urn:p> ?i }} }}");
    let local_projection = format!("{{ SELECT ?s WHERE {{ ?s <urn:p> ?i {local_test} }} }}");
    let local_optional = format!("OPTIONAL {{ ?s <urn:p> ?i }} {local_test}");
    let optional_condition = "OPTIONAL {
        VALUES ?s { <urn:a> } FILTER EXISTS { ?s <urn:p> ?i }
    } FILTER(?s = <urn:a>)";
    let labels = format!(
        "{scan} OPTIONAL {{
            {{ SELECT ?g ?label WHERE {{ GRAPH ?g {{ ?s <urn:label> ?label }} }} LIMIT 1 }}
        }}"
    );
    let joined_group = format!("{scan} {ISSUER_GROUP}");
    let other = "VALUES ?i { <urn:other> }";
    let issuer = "VALUES ?i { <urn:issuer> }";
    let unbound = "VALUES ?i { UNDEF }";
    // ASK with EXISTS and NOT EXISTS can both succeed for a mixed input.
    let matched = [true, false];
    let missed = [false, true];
    for (body, outer, [positive, negative], target) in [
        (
            "?x <urn:trusted> ?i".into(),
            joined_group.as_str(),
            matched,
            Target::Group,
        ),
        (
            "{ SELECT REDUCED ?g WHERE { ?g <urn:p> ?i VALUES ?x { 1 2 } } OFFSET 1 }".into(),
            issuer,
            matched,
            Target::Projection,
        ),
        (minus_first.clone(), other, matched, Target::Minus),
        (minus_first, issuer, missed, Target::Minus),
        (local_projection.clone(), unbound, matched, Target::Minus),
        (
            local_projection,
            "VALUES ?i { <urn:other> UNDEF }",
            [true, true],
            Target::Minus,
        ),
        (local_optional.clone(), unbound, matched, Target::Minus),
        (
            local_optional,
            "OPTIONAL { ?u <urn:absent> ?i }",
            matched,
            Target::Minus,
        ),
        ("?x <urn:p> ?i".into(), labels.as_str(), matched, Target::Optional),
        (format!("{{ SELECT ?g WHERE {{ {scan} }} }}"), other, missed, Target::Projection),
        (format!("{{ SELECT ?g ?i WHERE {{ {scan} }} }}"), other, missed, Target::Projection),
        (format!("{{ SELECT ?g WHERE {{ {scan} }} }}"), issuer, matched, Target::Projection),
        (format!("{{ SELECT DISTINCT ?g WHERE {{ {scan} }} }}"), other, missed, Target::Projection),
        (optional_condition.into(), other, missed, Target::Fallback),
        (optional_condition.into(), issuer, matched, Target::Optional),
        (optional, other, matched, Target::Fallback),
        (
            format!("OPTIONAL {{ {{ SELECT ?g ?i WHERE {{ {scan} }} }} }}"),
            other,
            matched,
            Target::Fallback,
        ),
        (nested_projection.clone(), other, matched, Target::Minus),
        (nested_projection, issuer, missed, Target::Minus),
        (nested_optional.clone(), issuer, matched, Target::Minus),
        (nested_optional, other, missed, Target::Minus),
        (
            "?g <urn:p> ?i OPTIONAL { { SELECT ?g ?label WHERE { ?g <urn:label> ?label } LIMIT 1 } }".into(),
            issuer,
            matched,
            Target::Optional,
        ),
    ] {
        let (data, quads_per_credential) = match target {
            Target::Optional => (&labelled, 8),
            Target::Group => (&scored, 8),
            _ => (&plain, 4),
        };
        let graph = issuer_graph(&data[0].credential.document);
        let [dataset, alternate_dataset] = [digest, alternate_digest]
            .map(|digest| assemble_issuer_dataset(data, &policy.trust_members, digest).unwrap());
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential,
            rows_per_table: 2,
        };
        for (exists, expected) in [("EXISTS", positive), ("NOT EXISTS", negative)] {
            let query = format!("ASK {{ {outer} FILTER {exists} {{ {body} }} }}");
            let plan = lower(&query, bounds).unwrap();
            let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
            assert_eq!(trace.result, ResultValue::Ask(expected), "{query}");
            assert_eq!(sparq_engine::ask(&graph, &query), Ok(expected), "{query}");
            fixture_support::assert_engine_on_graph(&query, &graph, &trace.result, &SuiteEncoder);
            let package = sparq_zk_query::codegen::generate(&plan).unwrap();
            let workspace = fixture_support::Workspace::new(&package);
            let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
            let render = |trace: &Trace, digest| {
                prover_toml_enveloped(
                    &plan,
                    data,
                    trace,
                    digest,
                    [3; 32],
                    EnvelopeInput {
                        policy: &policy,
                        evidence: &EnvelopeWitness::default(),
                        revealed: None,
                    },
                )
                .unwrap()
            };
            let input = render(&trace, digest);
            driver
                .execute(&input, "correlated_issuer")
                .unwrap_or_else(|error| panic!("{query}: {error}"));

            let (node, table) = plan
                .nodes()
                .iter()
                .enumerate()
                .find(|(_, node)| match (target, &node.operator) {
                    (Target::Projection, Operator::Project(_))
                    | (Target::Group, Operator::Closed(ClosedOperator::Group { .. }))
                    | (Target::Minus, Operator::Closed(ClosedOperator::Minus { .. })) => true,
                    (
                        Target::Fallback | Target::Optional,
                        Operator::Closed(ClosedOperator::LeftJoin { left, .. }),
                    ) => !trace.tables[*left as usize].rows.is_empty(),
                    _ => false,
                })
                .unwrap();
            if let (Target::Fallback, Operator::Closed(ClosedOperator::LeftJoin { right, .. })) =
                (target, &table.operator)
            {
                assert!(trace.tables[*right as usize].rows.is_empty(), "{query}");
                assert_eq!(
                    trace.tables[node].rows,
                    [vec![Cell::default(); table.output.variables.len()]],
                    "expected the unmatched left row for {query}"
                );
            }
            let mut altered = trace.clone();
            let rows = &mut altered.tables[node].rows;
            if rows.pop().is_none() {
                rows.push(vec![Cell::default(); table.output.variables.len()]);
            }
            fixture_support::assert_execution_refused(
                &driver,
                &render(&altered, digest),
                "altered_correlated_table",
                "operator length",
            );
            fixture_support::assert_result_refused(&driver, &trace, |changed| {
                render(changed, digest)
            });

            let alternate = evaluate_dataset(&plan, &alternate_dataset, &SuiteEncoder).unwrap();
            fixture_support::assert_digest_refused(
                &driver,
                &input,
                &render(&alternate, alternate_digest),
            );
        }
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn canonical_default_and_issuer_graphs_match_the_engine_and_bind_proof_inputs() {
    let Some(gate) = support::gate(
        "canonical_default_and_issuer_graphs_match_the_engine_and_bind_proof_inputs",
        &["nargo", "bb"],
    ) else {
        return;
    };
    use sparq_zk_query::{
        answer::Answer,
        credential::{
            assemble_issuer_dataset, credential_graph, VERIFIED_ISSUER, VERIFIED_ISSUERS,
        },
        interp::{evaluate_dataset, ResultValue},
        plan::{Operator, Parameter, Slot},
        plan_closed::ClosedOperator,
        witness::{prover_toml_enveloped, EnvelopeInput, EnvelopeWitness},
    };
    let policy = authenticated::canonical_policy();
    let data = [authenticated::canonical_sign(
        "<urn:a> <urn:p> <urn:o> .",
        0,
    )];
    let revealed = authenticated::admit(&data);
    let digest = [7; 32];
    let dataset = assemble_issuer_dataset(&data, &policy.trust_members, digest).unwrap();
    let document = &data[0].credential.document;
    let graph = issuer_graph(document);
    let (_, vocabulary) = fixture_support::dataset(document);
    let issuer_scan = format!("GRAPH <{VERIFIED_ISSUERS}> {{?g <{VERIFIED_ISSUER}> ?issuer}}");
    let select_all_query = "SELECT * { ?s ?p ?o }";
    let count_query = "SELECT (COUNT(*) AS ?n) { ?s ?p ?o }";
    let issuer_query = format!("SELECT ?issuer {{?s <urn:p> ?o . {issuer_scan}}}");
    let overlay_queries = ["?b ?a ?issuer", "?a ?b ?issuer"].map(|projection| {
        format!("ASK {{VALUES ?issuer {{<urn:issuer>}} FILTER EXISTS {{ {{SELECT {projection} WHERE {{{issuer_scan} VALUES (?a ?b) {{(<urn:x> <urn:y>) (<urn:y> <urn:x>)}}}}}} FILTER(?issuer = <urn:issuer>)}}}}")
    });
    let arithmetic_overlay = format!("ASK {{VALUES ?n {{1}} FILTER EXISTS {{ {{SELECT ?b ?a ?n WHERE {{{issuer_scan} VALUES (?a ?b ?n) {{(<urn:x> <urn:y> 1) (<urn:y> <urn:x> 1)}}}}}} FILTER(?n + 1 = 2)}}}}");
    for (query, count, ask) in [
        (select_all_query.to_owned(), 4, None),
        (count_query.to_owned(), 1, None),
        (format!("ASK {{?g <{VERIFIED_ISSUER}> ?issuer}}"), 0, Some(false)),
        (format!("SELECT ?scope ?issuer {{GRAPH ?scope {{?g <{VERIFIED_ISSUER}> ?issuer}}}}"), 1, None),
        (issuer_query.clone(), 1, None),
        (format!("ASK {{GRAPH ?g {{?s <urn:p> ?o}} GRAPH <{VERIFIED_ISSUERS}> {{?g <{VERIFIED_ISSUER}> <urn:issuer>}}}}"), 0, Some(true)),
        (format!("ASK {{VALUES ?issuer {{<urn:issuer>}} FILTER EXISTS {{{issuer_scan}}}}}"), 0, Some(true)),
        (format!("ASK {{VALUES ?issuer {{<urn:other>}} FILTER EXISTS {{{issuer_scan}}}}}"), 0, Some(false)),
        (format!("ASK {{GRAPH ?scope {{?g <{VERIFIED_ISSUER}> ?issuer FILTER(?scope = <{VERIFIED_ISSUERS}>)}}}}"), 0, Some(false)),
        (format!("ASK {{GRAPH ?scope {{?g <{VERIFIED_ISSUER}> ?issuer}} FILTER(?scope = <{VERIFIED_ISSUERS}>)}}"), 0, Some(true)),
        (format!("ASK {{GRAPH ?scope {{?g <{VERIFIED_ISSUER}> ?issuer}} FILTER EXISTS {{GRAPH ?scope {{?other <{VERIFIED_ISSUER}> ?signer FILTER(?scope = <{VERIFIED_ISSUERS}>)}}}}}}"), 0, Some(true)),
        (format!("ASK {{VALUES ?issuer {{<urn:issuer>}} FILTER EXISTS {{GRAPH <{VERIFIED_ISSUERS}> {{?g <{VERIFIED_ISSUER}> ?issuer FILTER(?issuer = <urn:issuer>)}}}}}}"), 0, Some(true)),
        (format!("ASK {{VALUES ?issuer {{<urn:issuer>}} FILTER EXISTS {{GRAPH <{VERIFIED_ISSUERS}> {{?g <{VERIFIED_ISSUER}> ?issuer FILTER(?issuer IN (<urn:other>))}}}}}}"), 0, Some(false)),
        (overlay_queries[0].clone(), 0, Some(true)),
        (overlay_queries[1].clone(), 0, Some(true)),
        (arithmetic_overlay.clone(), 0, Some(true)),
        (format!("ASK {{VALUES ?issuer {{<urn:other>}} FILTER EXISTS {{ {{SELECT ?g ?issuer WHERE {{{issuer_scan}}}}} }}}}"), 0, Some(false)),
        (format!("ASK {{VALUES ?i {{<urn:other>}} FILTER EXISTS {{ {{SELECT ?g WHERE {{{issuer_scan}}}}} }}}}"), 0, Some(true)),
        (format!("ASK {{VALUES ?i {{<urn:other>}} FILTER EXISTS {{GRAPH <{VERIFIED_ISSUERS}> {{OPTIONAL {{?g <{VERIFIED_ISSUER}> ?issuer}}}}}}}}"), 0, Some(true)),
        ("SELECT ?g {GRAPH ?g {}}".into(), 2, None),
        (format!("SELECT ?g (?g AS ?again) {{GRAPH ?g {{?s <urn:p> ?o}} {issuer_scan}}}"), 1, None),
        (format!("SELECT ?g {{GRAPH ?g {{}} VALUES ?g {{<{VERIFIED_ISSUERS}>}}}}"), 1, None),
        (format!("SELECT ?issuer {{GRAPH <{VERIFIED_ISSUERS}> {{OPTIONAL {{?g <{VERIFIED_ISSUER}> ?issuer}}}}}}"), 1, None),
    ] {
        let rows_per_table = if query == select_all_query || query == count_query {
            4
        } else {
            2
        };
        let plan = lower(
            &query,
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table,
            },
        )
        .unwrap();
        let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
        fixture_support::assert_engine_on_graph(&query, &graph, &trace.result, &SuiteEncoder);
        let answer = Answer::release(&trace.result, &plan, &vocabulary, &SuiteEncoder).unwrap();
        assert_eq!(
            answer.encode_for_plan(&plan).unwrap(),
            trace.witness_result(&plan).unwrap(),
            "{query}"
        );
        match answer {
            Answer::Construct { .. } => panic!("expected SELECT or ASK"),
            Answer::Ask(value) => assert_eq!(Some(value), ask, "{query}"),
            Answer::Select { rows, .. } => {
                assert_eq!(rows.len(), count, "{query}");
                if query == count_query {
                    assert_eq!(rows, vec![vec![Some(oxrdf::Literal::from(4).into())]]);
                }
            }
        }
        let render_trace = |trace, digest| {
            prover_toml_enveloped(
                &plan,
                &data,
                trace,
                digest,
                [3; 32],
                EnvelopeInput {
                    policy: &policy,
                    evidence: &EnvelopeWitness::default(),
                    revealed: (query == issuer_query).then_some(&revealed),
                },
            )
            .unwrap()
        };
        let input = render_trace(&trace, digest);
        let package = sparq_zk_query::codegen::generate(&plan).unwrap();
        let workspace = fixture_support::Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        driver
            .execute(&input, "canonical_graph")
            .unwrap_or_else(|error| panic!("{query}: {error}"));
        let reject = |input: &str, tag, reason| {
            let error = driver.execute(input, tag).unwrap_err().to_string();
            assert!(error.contains(reason), "{query}, {tag}: {error}");
        };
        let mut altered = trace.clone();
        let reason = match &mut altered.result {
            ResultValue::Construct(_) => panic!("expected SELECT or ASK"),
            ResultValue::Ask(value) => {
                *value = !*value;
                "ASK result"
            }
            ResultValue::Select { rows, .. } => {
                rows.pop().unwrap();
                "operator length"
            }
        };
        reject(&render_trace(&altered, digest), "altered_graph_result", reason);

        if query == issuer_query || overlay_queries.contains(&query) || query == arithmetic_overlay {
            let parameter_is_iri = |id: u32, iri: &str| {
                matches!(&plan.parameters()[id as usize],
                    Parameter::Term(oxrdf::Term::NamedNode(n)) if n.as_str() == iri)
            };
            let scan = plan
                .nodes()
                .iter()
                .position(|n| {
                    matches!(
                        &n.operator,
                        Operator::Closed(ClosedOperator::GraphScan {
                            selector: Slot::Parameter(graph),
                            pattern: [_, Slot::Parameter(predicate), _],
                            ..
                        }) if parameter_is_iri(*graph, VERIFIED_ISSUERS)
                            && parameter_is_iri(*predicate, VERIFIED_ISSUER)
                    )
                })
                .unwrap();
            let variable = plan.nodes()[scan]
                .output
                .variables
                .iter()
                .position(|&v| plan.variable_names()[v as usize] == "g")
                .unwrap();
            let different_digest = [8; 32];
            let mut altered = trace.clone();
            let cell = &mut altered.tables[scan].rows[0][variable];
            assert_eq!(*cell, credential_graph(digest, 0).unwrap());
            *cell = credential_graph(different_digest, 0).unwrap();
            // The result projects only ?issuer, so downstream relations still
            // accept the table with a different private ?g binding.
            reject(
                &render_trace(&altered, digest),
                "altered_issuer_scan",
                "operator rows",
            );
            let altered_request = render_trace(&trace, different_digest);
            reject(&altered_request, "rebound_graph_request", "operator rows");

            let mut stale = parse(&input);
            stale["statement_binding"] = parse(&altered_request)["statement_binding"].clone();
            reject(
                &render(&stale),
                "stale_graph_request_binding",
                "authenticated statement binding",
            );
        }
        eprintln!("Issuer dataset controls passed for {query}");
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn canonical_envelope_executes_complete_private_evidence_and_policy_controls() {
    let Some(gate) = support::gate(
        "canonical_envelope_executes_complete_private_evidence_and_policy_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    use oxrdf::{Literal, NamedNode, Term};
    use sparq_merkle_suite::poseidon as suite;
    use sparq_zk::{field::field_to_be_bytes_32, sig};
    use sparq_zk_query::{
        capacity::OpeningProfile,
        credential::{assemble_issuer_dataset, Credential},
        envelope_policy::{self, AcceptedSnapshots, HolderBinding, PolicyInput, TrustMember},
        interp::evaluate_dataset,
        statement::EnvelopeInputs,
        witness::{
            prover_toml_enveloped, CredentialEvidence, EnvelopeInput, EnvelopeWitness,
            HolderWitness, StatusWitness,
        },
    };
    let key = sig::SecretKey::from_seed(19);
    let holder = sig::SecretKey::from_seed(23);
    let multikey = sparq_merkle_suite::metadata::multikey(&holder.public_key()).unwrap();
    let source=format!("<urn:credential> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:credential> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n<urn:credential> <https://www.w3.org/2018/credentials#credentialSubject> <urn:s> .\n<urn:s> <urn:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n<urn:s> <https://www.w3.org/2018/credentials#confidenceMethod> <urn:key> .\n<urn:key> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#Multikey> .\n<urn:key> <https://w3id.org/security#publicKeyMultibase> \"{multikey}\" .\n<urn:credential> <https://www.w3.org/2018/credentials#validFrom> \"2020-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n<urn:credential> <https://www.w3.org/2018/credentials#validUntil> \"2030-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n<urn:credential> <https://www.w3.org/2018/credentials#credentialStatus> <urn:entry> .\n<urn:entry> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/ns/credentials/status#BitstringStatusListEntry> .\n<urn:entry> <https://www.w3.org/ns/credentials/status#statusListCredential> <urn:list> .\n<urn:entry> <https://www.w3.org/ns/credentials/status#statusPurpose> \"revocation\" .\n<urn:entry> <https://www.w3.org/ns/credentials/status#statusListIndex> \"0\" .\n");
    // Equal-valued distractions still belong to different signed properties.
    let source=source+"<urn:unrelated> <urn:wrong-list> <urn:list> .\n<urn:unrelated> <urn:wrong-purpose> \"revocation\" .\n";
    let config="<urn:proof> <https://w3id.org/security#cryptosuite> \"schnorr-poseidon2-merkle-2026\" .\n<urn:proof> <https://w3id.org/security#verificationMethod> <urn:method> .\n<urn:proof> <http://purl.org/dc/terms/created> \"2026-11-13T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n";
    let credential = Credential {
        credential: suite::issue(&source, config, &key, sparq_merkle_suite::Fr::from(101u64))
            .unwrap(),
        issuer: key.public_key(),
        issuer_index: 0,
        issuer_siblings: vec![],
    };
    let mut status_root = envelope_policy::status_leaf(false);
    let mut empty = sparq_merkle_suite::Fr::from(0u64);
    let mut path = vec![];
    for _ in 0..32 {
        path.push(field_to_be_bytes_32(&empty));
        status_root = sparq_zk::poseidon2::hash(&[status_root, empty]);
        empty = sparq_zk::poseidon2::hash(&[empty, empty]);
    }
    let list = suite::term_cell(&Term::NamedNode(NamedNode::new_unchecked("urn:list")), 0).unwrap();
    let purpose = suite::term_cell(&Literal::new_simple_literal("revocation").into(), 0).unwrap();
    let snapshot = envelope_policy::snapshot_digest(
        field_to_be_bytes_32(&list.enc),
        field_to_be_bytes_32(&purpose.enc),
        1,
        32,
        field_to_be_bytes_32(&status_root),
    )
    .unwrap();
    let created = Literal::new_typed_literal(
        "2026-11-13T00:00:00Z",
        NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#dateTime"),
    );
    let key_word = sparq_merkle_suite::comparison_key(&created);
    let now = u64::from_be_bytes(key_word[1..9].try_into().unwrap()) ^ 0x8000000000000000;
    let policy = PolicyInput {
        trust_members: vec![TrustMember {
            issuer: NamedNode::new_unchecked("urn:issuer"),
            verification_method: NamedNode::new_unchecked("urn:method"),
            key: key.public_key(),
        }],
        holder_binding: Some(HolderBinding { issuers: None }),
        accepted_snapshots: Some(AcceptedSnapshots {
            digests: vec![snapshot],
            allow_missing: false,
        }),
        validity_time: Some(now),
        earliest_created: Some(now),
    };
    let quad_index = oxttl::NQuadsParser::new()
        .for_slice(credential.credential.document.as_bytes())
        .map(Result::unwrap)
        .position(|q| {
            q.predicate.as_str() == "https://www.w3.org/2018/credentials#credentialStatus"
        })
        .unwrap();
    let digest = [7; 32];
    let evidence = EnvelopeWitness {
        holders: vec![HolderWitness {
            key: holder.public_key(),
            signature: sig::sign_deterministic(&holder, &envelope_policy::holder_message(&digest)),
        }],
        credentials: vec![CredentialEvidence {
            holder_slot: 0,
            statuses: vec![StatusWitness {
                quad_index,
                bit_len: 1,
                depth: 32,
                root: field_to_be_bytes_32(&status_root),
                accepted_index: 0,
                accepted_siblings: vec![],
                bit: false,
                path_index: 0,
                path,
            }],
        }],
    };
    let plan = lower(
        "ASK {?s <urn:p> ?x}",
        Bounds {
            credentials: 1,
            quads_per_credential: 16,
            rows_per_table: 2,
        },
    )
    .unwrap()
    .with_opening_profile(OpeningProfile::LongObjects)
    .with_envelope_features(sparq_zk_query::plan::EnvelopeFeatures::ALL);
    let data = [credential];
    let dataset = assemble_issuer_dataset(&data, &policy.trust_members, digest).unwrap();
    let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
    let input = prover_toml_enveloped(
        &plan,
        &data,
        &trace,
        digest,
        [3; 32],
        EnvelopeInput {
            policy: &policy,
            evidence: &evidence,
            revealed: None,
        },
    )
    .unwrap();
    let package = sparq_zk_query::codegen::generate_enveloped(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver.execute(&input, "canonical_honest").unwrap();
    let revealed = authenticated::admit(&data);
    let revealed_input = prover_toml_enveloped(
        &plan,
        &data,
        &trace,
        digest,
        [3; 32],
        EnvelopeInput {
            policy: &policy,
            evidence: &evidence,
            revealed: Some(&revealed),
        },
    )
    .unwrap();
    driver
        .execute(&revealed_input, "canonical_revealed")
        .unwrap();
    let honest = parse(&revealed_input);
    let statement = Statement {
        request_digest: digest,
        input_commitment: sparq_zk_query::credential::dataset_commitment(&data, [3; 32]).unwrap(),
        signature_mode: 0,
        result: trace.result.clone(),
        result_digest: [0; 32],
    };
    let envelope = envelope_policy::derive(&policy).unwrap().into();
    let reject = |tag,
                  mut changed: serde_json::Map<String, Value>,
                  statement: &Statement,
                  envelope: &EnvelopeInputs,
                  diagnostic| {
        let words = Layout::new(&plan)
            .reconstruct_revealed(&plan, statement, envelope, &revealed)
            .unwrap();
        changed["statement_binding"] =
            json!(sparq_zk_query::statement::hex(*words.last().unwrap()));
        let error = driver.execute(&render(&changed), tag).expect_err(tag);
        assert!(
            error
                .to_string()
                .contains(&format!("Assertion failed: {diagnostic}")),
            "{tag}: {error}"
        );
    };
    let mut changed = honest.clone();
    change_field(&mut changed["t0"]["rows"][0][0]["enc"]);
    reject(
        "revealed_table",
        changed,
        &statement,
        &envelope,
        "scan completeness or capacity",
    );

    let mut changed = honest.clone();
    changed["result"] = json!(false);
    let wrong_result = Statement {
        result: sparq_zk_query::interp::ResultValue::Ask(false),
        ..statement.clone()
    };
    reject(
        "revealed_result",
        changed,
        &wrong_result,
        &envelope,
        "ASK result",
    );

    let mut changed = honest.clone();
    let mut wrong_request = statement.clone();
    wrong_request.request_digest[0] = 8;
    changed["request_digest"] = json!(wrong_request.request_digest);
    reject(
        "revealed_request",
        changed,
        &wrong_request,
        &envelope,
        "challenge reduction not bound to its preimage",
    );

    // Change only the public policy root and its binding. The signed opening and
    // genuine disclosure still agree, so this isolates the circuit's membership check.
    let mut excluding_policy = policy.clone();
    excluding_policy.trust_members[0].key = sig::SecretKey::from_seed(20).public_key();
    let excluding_envelope: EnvelopeInputs =
        envelope_policy::derive(&excluding_policy).unwrap().into();
    let mut changed = honest;
    changed["issuer_root"] = json!(sparq_zk_query::statement::hex(
        excluding_envelope.issuer_root
    ));
    reject(
        "revealed_issuer_root",
        changed,
        &statement,
        &excluding_envelope,
        "issuer authorization set",
    );
    let quads = oxttl::NQuadsParser::new()
        .for_slice(data[0].credential.document.as_bytes())
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    let unrelated_list = quads
        .iter()
        .position(|q| q.predicate.as_str() == "urn:wrong-list")
        .unwrap();
    let unrelated_purpose = quads
        .iter()
        .position(|q| q.predicate.as_str() == "urn:wrong-purpose")
        .unwrap();
    let parsed = parse(&input);
    let mut controls = vec![
        ("holder signature", {
            let mut p = parsed.clone();
            p["holder_evidence"][0]["sig"]["s"] = json!("0");
            p
        }),
        ("status bit", {
            let mut p = parsed.clone();
            p["envelope_0"]["status"][0]["bit"] = json!(true);
            p
        }),
        ("status coverage", {
            let mut p = parsed.clone();
            // A well-formed empty slot: the remaining signed entry is uncovered.
            let slot = &mut p["envelope_0"]["status"][0];
            slot["present"] = json!(false);
            slot["row"] = json!(0);
            slot["depth"] = json!(0);
            p
        }),
        ("status slot row", {
            let mut p = parsed.clone();
            p["envelope_0"]["status"][0]["row"] = json!(unrelated_list);
            p
        }),
        ("issuer path", {
            let mut p = parsed.clone();
            p["credential_proof_0"]["issuer_siblings"][0] = json!("1");
            p
        }),
        ("validity lexical", {
            let mut p = parsed.clone();
            p["envelope_0"]["validity"]["from"][0] = json!(49);
            p
        }),
        ("required holder absent", {
            let mut p = parsed.clone();
            p["holder_evidence"][0] = json!({"pk":{"x":"0","y":"0"},
                "sig":{"present":false,"r":{"x":"0","y":"0"},"s":"0","e":"0","e_k":"0"}});
            p
        }),
    ];
    for (name, field, row) in [
        ("status list row", "list_row", unrelated_list),
        ("status purpose row", "purpose_row", unrelated_purpose),
        ("status property capacity", "list_row", 16),
    ] {
        let mut changed = parsed.clone();
        changed["envelope_0"]["status"][0][field] = json!(row);
        controls.push((name, changed));
    }
    let other_holder = sig::SecretKey::from_seed(29);
    let mut other_evidence = evidence.clone();
    other_evidence.holders[0] = HolderWitness {
        key: other_holder.public_key(),
        signature: sig::sign_deterministic(
            &other_holder,
            &envelope_policy::holder_message(&digest),
        ),
    };
    controls.push((
        "holder key",
        parse(
            &prover_toml_enveloped(
                &plan,
                &data,
                &trace,
                digest,
                [3; 32],
                EnvelopeInput {
                    policy: &policy,
                    evidence: &other_evidence,
                    revealed: None,
                },
            )
            .unwrap(),
        ),
    ));
    for (name, validity_time, earliest_created) in [
        ("freshness", now, now + 1),
        ("validity time", now + 10 * 366 * 24 * 60 * 60 * 1000, now),
    ] {
        let mut changed = policy.clone();
        changed.validity_time = Some(validity_time);
        changed.earliest_created = Some(earliest_created);
        controls.push((
            name,
            parse(
                &prover_toml_enveloped(
                    &plan,
                    &data,
                    &trace,
                    digest,
                    [3; 32],
                    EnvelopeInput {
                        policy: &changed,
                        evidence: &evidence,
                        revealed: None,
                    },
                )
                .unwrap(),
            ),
        ));
    }
    for (name, changed) in controls {
        assert!(
            driver
                .execute(&render(&changed), "canonical_altered")
                .is_err(),
            "{name}"
        );
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn converted_credential_view_cannot_be_witnessed_or_constructed() {
    let Some(gate) = support::gate(
        "converted_credential_view_cannot_be_witnessed_or_constructed",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let plan = lower(
        "ASK {}",
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap();
    for (source, expected) in [
        ("fn main(view:core::ops_core_suite::OpenedCredential<1>)->pub Field{view.message()}",
            "Invalid type found in the entry point"),
        ("fn main()->pub Field{let view=core::ops_core_suite::OpenedCredential{constructed:[],rows:[[core::table::unbound();3]],active:[false],message:0,graph:core::table::unbound()};view.message()}",
            "constructed is private"),
    ] {
        let mut package = sparq_zk_query::codegen::generate(&plan).unwrap();
        package.files.insert(format!("{}/src/main.nr",package.name), source.into());
        let workspace = fixture_support::Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let diagnostic = format!("{}",driver.compile().unwrap_err());
        assert!(diagnostic.contains(expected),"{diagnostic}");
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn wide_private_order_checks_signed_language_and_permutation() {
    use sparq_zk_query::capacity::OpeningProfile;
    let Some(gate) = support::gate(
        "wide_private_order_checks_signed_language_and_permutation",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prefix = "é".repeat(63);
    let rdf = format!("<urn:a> <urn:p> \"{prefix}zz\"@fr .\n<urn:b> <urn:p> \"{prefix}aa\"@fr .");
    let query = "SELECT ?s { ?s <urn:p> ?v } ORDER BY ?v LIMIT 1";
    let plan = lower(
        query,
        Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        },
    )
    .unwrap()
    .with_opening_profile(OpeningProfile::Wide);
    let render_case = |rdf: &str| {
        let credentials = [authenticated::sign(rdf, 0)];
        let cells = [credentials[0]
            .cells_with_profile(0, plan.opening_profile())
            .unwrap()];
        let mut trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
        let (_, terms) = fixture_support::dataset(rdf);
        let answer = trace.release(&plan, &terms, &SuiteEncoder).unwrap();
        fixture_support::assert_engine_sequence(query, rdf, &answer);
        prover_toml_authenticated(
            &plan,
            &credentials,
            &trace,
            [7; 32],
            [3; 32],
            authenticated::issuer_root(),
        )
        .unwrap()
    };
    let input = render_case(&rdf);
    let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver.execute(&input, "private_order").unwrap();
    let mut altered = parse(&input);
    let permutation = &mut altered[&format!("permutation_{}", plan.result_node())];
    permutation[1] = permutation[0].clone();
    fixture_support::assert_execution_refused(
        &driver,
        &render(&altered),
        "duplicate_index",
        "sequence duplicate index",
    );
    let mut altered = parse(&input);
    altered[&format!("ordered_{}", plan.result_node())][0][0]["lexical"][127] = json!(122);
    fixture_support::assert_execution_refused(
        &driver,
        &render(&altered),
        "changed_key",
        "lexical opening differs from input cell",
    );

    // The same public program reads a full-width datatype IRI and an
    // end-of-day instant. The custom literal sorts after the instant.
    let dt = format!("urn:{}", "x".repeat(252));
    let other = render_case(&format!(
        r#"<urn:a> <urn:p> "a"^^<{dt}> .
           <urn:b> <urn:p> "2024-01-31T24:00:00.000+00:00"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp> ."#
    ));
    driver.execute(&other, "full_datatype").unwrap();
    let mut changed = parse(&other);
    let opening = &mut changed[&format!("ordered_{}", plan.result_node())][1][0];
    assert_eq!(opening["datatype_len"], json!(256));
    opening["datatype"][255] = json!(121);
    fixture_support::assert_execution_refused(
        &driver,
        &render(&changed),
        "changed_datatype",
        "lexical opening differs from input cell",
    );
    support::complete(gate);
}

#[test]
fn wide_order_witness_opens_four_full_signed_credentials() {
    use sparq_zk_query::capacity::OpeningProfile;
    use std::fmt::Write;

    let bounds = Bounds {
        credentials: 4,
        quads_per_credential: 256,
        rows_per_table: 64,
    };
    let query = "SELECT ?v { ?key <urn:ordered> ?v } ORDER BY ?key LIMIT 64 OFFSET 1";
    let plan = lower(query, bounds)
        .unwrap()
        .with_opening_profile(OpeningProfile::Wide);
    let mut credentials = Vec::new();
    let mut cells = Vec::new();
    let mut vocabulary = Vec::new();
    let mut dataset = String::new();
    for i in 0..bounds.credentials {
        let mut rdf = String::new();
        for j in 0..bounds.quads_per_credential {
            let key = format!("urn:{}{}{:03}", "k".repeat(248), bounds.credentials - i, j);
            assert_eq!(key.len(), 256);
            let value = format!("urn:answer:{i}:{j}");
            writeln!(rdf, "<{key}> <urn:ordered> <{value}> .").unwrap();
            vocabulary.push(fixture_support::iri(&value));
        }
        dataset.push_str(&rdf);
        let credential = authenticated::sign(&rdf, u64::from(i));
        let opened = credential
            .cells_with_profile(i, plan.opening_profile())
            .unwrap();
        assert_eq!(opened.quads.len(), bounds.quads_per_credential as usize);
        cells.push(opened);
        credentials.push(credential);
    }
    let mut trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    assert_eq!(trace.tables[0].rows.len(), 1024);
    assert_eq!(trace.tables[plan.result_node() as usize].rows.len(), 64);
    let answer = trace.release(&plan, &vocabulary, &SuiteEncoder).unwrap();
    fixture_support::assert_engine_sequence(query, &dataset, &answer);
    let input = prover_toml_authenticated(
        &plan,
        &credentials,
        &trace,
        [7; 32],
        [3; 32],
        authenticated::issuer_root(),
    )
    .unwrap();
    assert_eq!(parse(&input)["counts"], json!([256, 256, 256, 256]));
}

fn signed_concat_input(query: &str, part: &str) -> (sparq_zk_query::plan::Plan, String) {
    let rdf = format!("<urn:a> <urn:p> \"{part}\" .\n<urn:b> <urn:p> \"{part}\" .\n");
    signed_pair_input(query, &rdf, sparq_zk_query::capacity::OpeningProfile::Solid)
}

fn signed_numeric_input(query: &str, rdf: &str) -> (sparq_zk_query::plan::Plan, String) {
    signed_pair_input(query, rdf, sparq_zk_query::capacity::OpeningProfile::Wide)
}

fn signed_pair_input(
    query: &str,
    rdf: &str,
    profile: sparq_zk_query::capacity::OpeningProfile,
) -> (sparq_zk_query::plan::Plan, String) {
    let credentials = [authenticated::sign(rdf, 0)];
    let plan = lower(
        query,
        Bounds {
            credentials: 1,
            quads_per_credential: 2,
            rows_per_table: 2,
        },
    )
    .unwrap()
    .with_opening_profile(profile);
    let cells = [credentials[0].cells_with_profile(0, profile).unwrap()];
    let mut trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
    let (_, terms) = fixture_support::dataset(rdf);
    let answer = trace.release(&plan, &terms, &SuiteEncoder).unwrap();
    fixture_support::assert_engine_sequence(query, rdf, &answer);
    assert_eq!(
        answer.encode_for_plan(&plan).unwrap(),
        trace.witness_result(&plan).unwrap()
    );
    let witness = prover_toml_authenticated(
        &plan,
        &credentials,
        &trace,
        [7; 32],
        [3; 32],
        authenticated::issuer_root(),
    )
    .unwrap();
    (plan, witness)
}

fn concat_predicates() -> Vec<String> {
    let threshold = format!("{} {}c", "b".repeat(40), "b".repeat(39));
    vec![
        r#"SELECT ?s { { SELECT (GROUP_CONCAT(?p) AS ?s) { ?x <urn:p> ?p } }
            FILTER (?s < "z") }"#
            .into(),
        r#"SELECT (GROUP_CONCAT(?p) AS ?s) { ?x <urn:p> ?p }
            HAVING ("z" > GROUP_CONCAT(?p))"#
            .into(),
        r#"SELECT ?s { { SELECT (GROUP_CONCAT(?p) AS ?s) { ?x <urn:p> ?p } }
            FILTER (?s > "a" && ?s < "z") }"#
            .into(),
        r#"SELECT (GROUP_CONCAT(?p) AS ?s) { ?x <urn:p> ?p }
            HAVING (GROUP_CONCAT(?p) > "a" && GROUP_CONCAT(?p) < "z" && COUNT(?p) = 2)"#
            .into(),
        format!(
            r#"SELECT (GROUP_CONCAT(?p) AS ?s)
            {{ ?x <urn:p> ?p VALUES ?m {{ "{threshold}" }} }}
            HAVING (GROUP_CONCAT(?p) < SAMPLE(?m))"#
        ),
        // On the second input the first disjunct errors and the second
        // is false, so the FILTER must reject the row even under NOT.
        r#"SELECT ?s { { SELECT (GROUP_CONCAT(?p) AS ?s) { ?x <urn:p> ?p } }
            VALUES ?m { <urn:wrong-type> } FILTER (!(?s < ?m) || ?s < "z") }"#
            .into(),
    ]
}

#[test]
fn recovered_concat_literals_feed_compound_predicates() {
    for query in &concat_predicates() {
        for part in ["abc".to_owned(), "b".repeat(40), "z".repeat(40)] {
            let (_, witness) = signed_concat_input(query, &part);
            let parsed = parse(&witness);
            let reads: Vec<_> = parsed
                .iter()
                .filter(|(k, _)| k.starts_with("texts_"))
                .collect();
            assert!(
                reads
                    .iter()
                    .any(|(_, v)| v[0]["lexical_len"] == 2 * part.len() + 1),
                "{query}"
            );
            // Repeated uses of ?s share one opening. Only a second variable
            // adds another private spelling, and COUNT stays on its own lane.
            assert_eq!(
                reads.len(),
                if query.contains("?m") { 2 } else { 1 },
                "{query}"
            );
        }
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn signed_concat_feeds_filter_and_having() {
    let Some(gate) = support::gate("signed_concat_feeds_filter_and_having", &["nargo", "bb"])
    else {
        return;
    };
    for query in &concat_predicates() {
        let (plan, input) = signed_concat_input(query, &"b".repeat(40));
        let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
        let workspace = fixture_support::Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        driver
            .execute(&input, "kept")
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        let parsed = parse(&input);
        let mut checked = 0;
        for (key, value) in &parsed {
            if key.starts_with("texts_") && value[0]["lexical_len"] == 81 {
                let mut changed = parsed.clone();
                changed[key][0]["lexical"][80] = json!(120);
                fixture_support::assert_execution_refused(
                    &driver,
                    &render(&changed),
                    "changed_concat",
                    "lexical opening differs from input cell",
                );
                checked += 1;
            }
        }
        assert_eq!(checked, if query.contains("SAMPLE") { 2 } else { 1 });
        let (_, rejected) = signed_concat_input(query, &"z".repeat(40));
        driver.execute(&rejected, "dropped").unwrap();
    }
    support::complete(gate);
}

fn numeric_pair(x: &str, tx: &str, y: &str, ty: &str) -> String {
    let typed =
        |value: &str, dt: &str| format!(r#""{value}"^^<http://www.w3.org/2001/XMLSchema#{dt}>"#);
    format!(
        "<urn:a> <urn:p> {} .\n<urn:b> <urn:p> {} .\n",
        typed(x, tx),
        typed(y, ty)
    )
}

const EXACT_SUM: &str = "SELECT (SUM(DISTINCT ?v) AS ?s) (AVG(?v) AS ?a) WHERE { ?x <urn:p> ?v }";

#[test]
fn numeric_operand_openings_cover_integer_subtypes() {
    for dt in [
        "integer",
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
        let x = if matches!(dt, "nonPositiveInteger" | "negativeInteger") {
            "-2"
        } else {
            "2"
        };
        let (_, witness) = signed_numeric_input(
            EXACT_SUM,
            &numeric_pair(x, dt, "0.0000000000000000007", "decimal"),
        );
        assert_eq!(
            parse(&witness)
                .keys()
                .filter(|key| key.starts_with("lexical_"))
                .count(),
            1
        );
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn signed_totals_preserve_scale_and_integer_range() {
    let Some(gate) = support::gate(
        "signed_totals_preserve_scale_and_integer_range",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let (plan, input) = signed_numeric_input(
        EXACT_SUM,
        &numeric_pair("2", "int", "0.0000000000000000007", "decimal"),
    );
    let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    driver.execute(&input, "exact").unwrap();
    let mut parsed = parse(&input);
    let operands = parsed
        .iter_mut()
        .find(|(k, _)| k.starts_with("lexical_"))
        .unwrap()
        .1;
    let tiny = operands
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|v| v["lexical_len"] == 21)
        .unwrap();
    tiny["lexical"][20] = json!(56);
    fixture_support::assert_execution_refused(
        &driver,
        &render(&parsed),
        "changed_number",
        "lexical opening differs from input cell",
    );
    for (name, rdf) in [
        ("double", numeric_pair("1.5E0", "double", "0", "integer")),
        (
            "overflow",
            numeric_pair("9223372036854775807", "integer", "1.0", "decimal"),
        ),
        (
            "invalid",
            numeric_pair("128", "byte", "1", "positiveInteger"),
        ),
        (
            "duplicate",
            numeric_pair(
                "340282366920938463464",
                "integer",
                "340282366920938463464",
                "integer",
            ),
        ),
        (
            "negative",
            numeric_pair("-7", "negativeInteger", "4", "unsignedInt"),
        ),
    ] {
        let (_, input) = signed_numeric_input(EXACT_SUM, &rdf);
        driver.execute(&input, name).unwrap();
    }
    let sum = "SELECT (SUM(?v) AS ?s) { ?x <urn:p> ?v }";
    let plan = lower(sum, plan.bounds())
        .unwrap()
        .with_opening_profile(plan.opening_profile());
    let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    // Exercise the original grouped decimal spelling and key boundaries
    // through the signed accumulator, including scale beyond a comparison key.
    for (name, value, datatype) in [
        ("min", i128::MIN.to_string(), "integer"),
        ("max", i128::MAX.to_string(), "integer"),
        ("scaled_zero", format!("0.{}", "0".repeat(32)), "decimal"),
        ("whole", "-123.00".into(), "decimal"),
        ("fraction", "1.203".into(), "decimal"),
        ("trim", "-0.0000000000000000010".into(), "decimal"),
        ("beyond", "0.0000000000000000001".into(), "decimal"),
        ("decimal_min", i128::MIN.to_string(), "decimal"),
        ("negative", format!("-0.{}1", "0".repeat(63)), "decimal"),
        ("full_width", format!(".{}1", "0".repeat(254)), "decimal"),
    ] {
        let rdf = numeric_pair(&value, datatype, "0", "integer");
        let (actual, input) = signed_numeric_input(sum, &rdf);
        assert_eq!(actual.hash(), plan.hash(), "{name}");
        driver.execute(&input, name).unwrap();
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn signed_joined_numeric_operands_preserve_occurrences() {
    let Some(gate) = support::gate(
        "signed_joined_numeric_operands_preserve_occurrences",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let rdf = numeric_pair("2", "integer", "3", "integer");
    for (query, columns, slots) in [
        (
            "SELECT (SUM(?v) AS ?s) (SUM(?w) AS ?t) {
                ?x <urn:p> ?v . ?y <urn:p> ?w
            }",
            2,
            2,
        ),
        (
            "SELECT (SUM(?v) AS ?s) { VALUES ?v { UNDEF 2 } ?x <urn:p> ?v }",
            1,
            4,
        ),
    ] {
        let (plan, input) =
            signed_pair_input(query, &rdf, sparq_zk_query::capacity::OpeningProfile::Solid);
        let parsed = parse(&input);
        assert!(parsed.keys().any(|key| key.starts_with("closed_pairs_")));
        let package = sparq_zk_query::codegen::generate_suite_fixture(&plan).unwrap();
        let workspace = fixture_support::Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        driver.execute(&input, "joined").unwrap();
        let mut checked = 0;
        for (key, reads) in &parsed {
            if key.starts_with("lexical_") {
                assert_eq!(reads.as_array().unwrap().len(), slots);
                let mut changed = parsed.clone();
                changed[key][0]["lexical"][0] = json!(55);
                fixture_support::assert_execution_refused(
                    &driver,
                    &render(&changed),
                    "changed_source",
                    "lexical opening differs from input cell",
                );
                checked += 1;
            }
        }
        assert_eq!(checked, columns);
    }
    support::complete(gate);
}

const OPTIONAL_COUNT: &str = "SELECT (COUNT(*) AS ?n) { ?a <urn:p> ?b OPTIONAL { ?c <urn:p> ?d } }";
const MIXED_FILTER: &str = r#"SELECT ?v WHERE {
    { SELECT (GROUP_CONCAT(?x) AS ?v) { VALUES ?x { "a" } } }
    UNION { VALUES ?v { 1 } } FILTER (?v < 2) }"#;
const EXTREMA: &str = "SELECT (MIN(?v) AS ?m) (MAX(?v) AS ?n) { ?s <urn:p> ?v }";
const BLANK_ORDER: &str = "SELECT ?s { ?s <urn:p> ?v } ORDER BY ?v LIMIT 2";
const BLANK_KEYS: &str = "<urn:later> <urn:p> _:z .\n<urn:earlier> <urn:p> _:a .\n";
const BLANK_SELECT: &str = "SELECT ?s ?v { ?s <urn:p> ?v }";
const BLANK_SET: &str = "SELECT DISTINCT ?v { ?s <urn:p> ?v }";
const SMALL_GROUP: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 2,
    rows_per_table: 2,
};

fn mixed_pairs() -> Vec<String> {
    let lit = |v: &str, dt: &str| format!(r#""{v}"^^<http://www.w3.org/2001/XMLSchema#{dt}>"#);
    let one = lit("1", "integer");
    [
        (one.clone(), lit("2.5E0", "double")),
        (one.clone(), "<urn:a>".into()),
        (one.clone(), r#""a""#.into()),
        (one.clone(), lit("true", "boolean")),
        (one.clone(), lit("2026-01-01T12:23:04Z", "dateTime")),
        (r#""b""#.into(), r#""a"@en"#.into()),
        (one, lit("2026-01-01", "date")),
        (r#""x"^^<urn:t>"#.into(), lit("5", "integer")),
    ]
    .map(|(a, b)| format!("<urn:a> <urn:p> {a} .\n<urn:b> <urn:p> {b} .\n"))
    .into()
}

type Evaluated = (
    sparq_zk_query::plan::Plan,
    Vec<CredentialCells>,
    sparq_zk_query::interp::Trace,
);

fn group(query: &str, rdf: &str) -> Evaluated {
    let plan = lower(query, SMALL_GROUP).unwrap_or_else(|e| panic!("{query}: {e}"));
    let (data, _) = fixture_support::dataset(rdf);
    let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap_or_else(|e| panic!("{query}: {e}"));
    (plan, data, trace)
}

fn engine_group(query: &str, rdf: &str) -> Evaluated {
    let (plan, data, mut trace) = group(query, rdf);
    let (_, terms) = fixture_support::dataset(rdf);
    fixture_support::assert_engine(query, rdf, &trace.result);
    let answer = trace.release(&plan, &terms, &SuiteEncoder).unwrap();
    fixture_support::assert_engine_sequence(query, rdf, &answer);
    assert_eq!(
        answer.encode_for_plan(&plan).unwrap(),
        trace.witness_result(&plan).unwrap()
    );
    prover_toml(&plan, &data, &SuiteEncoder, &trace, [7; 32], [3; 32]).unwrap();
    (plan, data, trace)
}

#[test]
fn totals_promote_doubles_like_the_engine() {
    for members in [
        "1.5e0",
        "9223372036854775807 1e0",
        "-9223372036854775808 -1.0",
    ] {
        let query =
            format!("SELECT (SUM(?x) AS ?s) (AVG(?x) AS ?a) {{ VALUES ?x {{ {members} }} }}");
        engine_group(&query, "");
    }
}

#[test]
fn mixed_concat_sources_compare_each_bound_rdf_value() {
    for comparison in [
        "?v < 2",
        "2 > ?v",
        "!(?v >= 2)",
        r#"?v < "b""#,
        "?v = 1",
        "?v IN (1, 2)",
        r#"COALESCE(?v, "z") IN (1, 2)"#,
        r#"?v IN (IF(BOUND(?v), "a", "b"))"#,
    ] {
        engine_group(&MIXED_FILTER.replace("?v < 2", comparison), "");
    }
    engine_group(
        &MIXED_FILTER.replace("FILTER (?v < 2)", "VALUES ?w { 2 } FILTER (?v < ?w)"),
        "",
    );
    let prefix = "x".repeat(45);
    let query = MIXED_FILTER
        .replace("\"a\"", &format!(r#""{prefix}b""#))
        .replace("?v < 2", &format!(r#"?v < "{prefix}c""#));
    engine_group(&query, "");
}

#[test]
fn mixed_extrema_return_the_original_terms_in_engine_order() {
    for rdf in mixed_pairs() {
        engine_group(EXTREMA, &rdf);
    }
}

#[test]
fn private_blank_keys_tie_whatever_their_labels() {
    // The engine orders blank nodes by label. Here the subjects settle the tie.
    for query in [BLANK_ORDER, &BLANK_ORDER.replace("BY ?v", "BY DESC(?v)")] {
        let (plan, data, mut trace) = group(query, BLANK_KEYS);
        let (_, terms) = fixture_support::dataset(BLANK_KEYS);
        let answer = trace.release(&plan, &terms, &SuiteEncoder).unwrap();
        let subject = |name: &str| vec![Some(oxrdf::NamedNode::new_unchecked(name).into())];
        let sparq_zk_query::answer::Answer::Select { rows, .. } = &answer else {
            unreachable!()
        };
        assert_eq!(rows, &[subject("urn:earlier"), subject("urn:later")]);
        prover_toml(&plan, &data, &SuiteEncoder, &trace, [7; 32], [3; 32]).unwrap();
    }
}

#[test]
fn optional_work_is_checked_before_cells_and_credentials() {
    use sparq_zk_query::{
        credential_graphs, statement::EnvelopeInputs, witness as renderer, witness_closed, Error,
    };
    let rdf = "<urn:a> <urn:p> <urn:b> .\n<urn:c> <urn:p> <urn:d> .\n";
    let (small, mut cells, trace) = engine_group(OPTIONAL_COUNT, rdf);
    engine_group(&OPTIONAL_COUNT.replace("?c <urn:p>", "?c <urn:q>"), rdf);
    let large = lower(
        OPTIONAL_COUNT,
        Bounds {
            quads_per_credential: 128,
            ..SMALL_GROUP
        },
    )
    .unwrap();
    let mut bad = authenticated::sign(rdf, 0);
    bad.credential.document = "invalid RDF".into();
    let credentials = [bad];
    cells[0].quads[0][3] = cells[0].quads[0][0];
    cells[0].quads[0][3].kind = 0;
    let digest = [7; 32];
    let salt = [3; 32];
    let root = authenticated::issuer_root();
    let envelope = EnvelopeInputs::issuer_only(root);
    let failures = |plan| {
        [
            credential_graphs::evaluate_cells_for_request(plan, &cells, &SuiteEncoder, digest)
                .unwrap_err(),
            credential_graphs::evaluate_for_request(plan, &credentials, digest).unwrap_err(),
            prover_toml(plan, &cells, &SuiteEncoder, &trace, digest, salt).unwrap_err(),
            witness_closed::prover_toml(plan, &credentials, &trace, digest, salt, root)
                .unwrap_err(),
            renderer::prover_toml_authenticated(plan, &credentials, &trace, digest, salt, root)
                .unwrap_err(),
            renderer::prover_toml_suite_fixture(plan, &credentials, &trace, digest, salt, root)
                .unwrap_err(),
            renderer::prover_toml_revealed(plan, &credentials, &trace, digest, salt, &envelope)
                .unwrap_err(),
            renderer::prover_toml_suite_fixture_revealed(
                plan,
                &credentials,
                &trace,
                digest,
                salt,
                &envelope,
            )
            .unwrap_err(),
        ]
    };
    for (earlier, ordinary) in failures(&large).into_iter().zip(failures(&small)) {
        assert_eq!(earlier, Error::Capacity("join work".into()));
        assert_ne!(ordinary, earlier);
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn mixed_group_and_private_order_witness_controls() {
    let Some(gate) = support::gate(
        "mixed_group_and_private_order_witness_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    for (query, inputs) in [
        (MIXED_FILTER, vec![String::new()]),
        (BLANK_ORDER, vec![BLANK_KEYS.into()]),
        (BLANK_SELECT, vec![BLANK_KEYS.into()]),
        (BLANK_SET, vec![BLANK_KEYS.into()]),
        (EXTREMA, mixed_pairs()),
    ] {
        let plan = lower(query, SMALL_GROUP).unwrap();
        let package = sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
        let workspace = fixture_support::Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        for (i, rdf) in inputs.into_iter().enumerate() {
            let (actual, data, mut trace) = group(query, &rdf);
            assert_eq!(actual.hash(), plan.hash());
            let (_, terms) = fixture_support::dataset(&rdf);
            trace.release(&plan, &terms, &SuiteEncoder).unwrap();
            let render = |t: &sparq_zk_query::interp::Trace| {
                prover_toml(&plan, &data, &SuiteEncoder, t, [7; 32], [3; 32]).unwrap()
            };
            driver
                .execute(&render(&trace), &format!("case_{i}"))
                .unwrap();
            fixture_support::assert_result_refused(&driver, &trace, render);
            // Two blank nodes cannot share a released label.
            let input = render(&trace);
            let labels = input.lines().find(|line| line.starts_with("labels = "));
            if let Some(line) = labels.filter(|line| line.contains('2')) {
                fixture_support::assert_execution_refused(
                    &driver,
                    &input.replacen(line, &line.replace('2', "1"), 1),
                    "merged_labels",
                    "released blank label",
                );
            }
        }
    }
    support::complete(gate);
}
