#[allow(dead_code)]
#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixture;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

use fixture::{assert_digest_refused, assert_execution_refused, assert_result_refused, Workspace};
use sparq_merkle_suite::{indexed, poseidon, Fr};
use sparq_zk::{
    field::{field_from_hex_str_strict, field_to_hex},
    poseidon2, sig,
};
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::{Bounds,OpeningProfile}, codegen,
    credential::{Credential,SuiteEncoder},
    interp::{evaluate,ResultValue,Trace},
    lower::lower,
    witness::{prover_toml_enveloped,EnvelopeInput,EnvelopeWitness},
    Error,
};

const B:Bounds=Bounds{credentials:1,quads_per_credential:8,rows_per_table:4};
const RANGE:&str="SELECT ?s WHERE { ?s <urn:p> ?v FILTER(?v >= 2 && ?v < 4) }";
const WIDE:&str="SELECT ?s WHERE { ?s <urn:p> ?v FILTER(?v >= 2 && ?v <= 4) }";
const EXACT:&str="SELECT ?s WHERE { ?s <urn:p> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> }";
const ASK:&str="ASK { ?s <urn:p> ?v FILTER(?v > 1) }";
fn profile(run:u32,presence:bool)->OpeningProfile {OpeningProfile::Indexed{run,presence}}

fn credential()->Credential {
    let source=(1..=4).map(|x| format!("<urn:s{x}> <urn:p> \"{x}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")).collect::<String>();
    indexed_credential(&source)
}

fn indexed_credential(source:&str)->Credential {
    let mut c=authenticated::canonical_sign(source,0);
    let config=c.credential.proof_config.replace(poseidon::SCHNORR_POSEIDON2_MERKLE_2026,indexed::NAME);
    c.credential=indexed::issue(&c.credential.document,&config,&sig::SecretKey::from_seed(19),7u64.into()).unwrap();
    c
}

fn quads(document:&str)->Vec<oxrdf::Quad> {
    oxttl::NQuadsParser::new().for_slice(document.as_bytes()).collect::<Result<_,_>>().unwrap()
}

#[test]
fn exact_runs_and_positive_only_admission() {
    let credential=credential();
    let data=[credential.cells(0).unwrap()];
    let eval=|query,run,presence| {
        let plan=lower(query,B).unwrap().with_opening_profile(profile(run,presence));
        evaluate(&plan,&data,&SuiteEncoder)
    };
    assert_eq!(eval(RANGE,1,false),Err(Error::Capacity("opened run".into())));
    let exact=eval(RANGE,2,false).unwrap();
    assert_eq!(exact.tables[0].rows.len(),2);
    assert_eq!(exact.result,evaluate(&lower(RANGE,B).unwrap(),&data,&SuiteEncoder).unwrap().result);
    assert!(matches!(eval(RANGE,2,true),Err(Error::Unsupported(_))));
    for q in ["ASK { ?s <urn:missing> ?o }", "ASK { ?s <urn:p> ?v FILTER(?v > 9) }"] {
        assert_eq!(eval(q,1,false).unwrap().result,ResultValue::Ask(false));
        assert!(eval(q,1,true).is_err());
    }
    assert_eq!(eval(ASK,1,true).unwrap().tables[0].rows.len(),1);
    let plan=lower(ASK,B).unwrap();
    let profiles=[OpeningProfile::Solid,profile(1,true),profile(1,false),profile(2,false)];
    let hashes=profiles.map(|p|plan.clone().with_opening_profile(p).hash());
    assert_eq!(hashes.into_iter().collect::<std::collections::HashSet<_>>().len(),4);
    assert!(codegen::generate(&plan.with_opening_profile(profile(0,false))).is_err());
    assert!(credential.cells_with_profile(0,OpeningProfile::Solid).is_err());
}

/// One TOML assignment, as the witness renderer emits it.
fn assignment<'a>(toml:&'a str,name:&str)->&'a str {
    let prefix=format!("{name} = ");
    toml.lines().find(|line|line.starts_with(&prefix)).unwrap_or_else(||panic!("missing {name}"))
}
fn value<'a>(toml:&'a str,name:&str)->&'a str {
    assignment(toml,name).split_once(" = ").unwrap().1
}
/// Split one rendered array or inline table into its top-level elements.
fn elements(rendered:&str)->Vec<String> {
    let inner = &rendered[1..rendered.len() - 1];
    let mut depth=0i32;
    let mut parts=vec![String::new()];
    for ch in inner.chars() {
        match ch {
            '['|'{'=>depth+=1,
            ']'|'}'=>depth-=1,
            ',' if depth==0=>{parts.push(String::new());continue}
            _=>{}
        }
        parts.last_mut().unwrap().push(ch);
    }
    parts.into_iter().map(|p|p.trim().to_owned()).filter(|p|!p.is_empty()).collect()
}
fn member(record: &str, name: &str) -> String {
    let prefix = format!("{name} = ");
    elements(record).into_iter().find_map(|v| v.strip_prefix(&prefix).map(str::to_owned)).unwrap()
}

fn leaf_witness(rendered: &str) -> (usize, Vec<Fr>) {
    let position = member(rendered, "position").parse().unwrap();
    let siblings = elements(&member(rendered, "siblings")).iter()
        .map(|hex| field_from_hex_str_strict(hex.trim_matches('"')).unwrap())
        .collect();
    (position, siblings)
}

// Decode the rendered digest openings and byte arrays independently of the
// document. Fold the actual keyed term encodings into the authenticated leaf.
fn rendered_quad_hash(rendered: &str) -> Fr {
    let raw = member(rendered, "raw");
    let kind = |record: &str| member(record, "kind").parse::<u8>().unwrap();
    let resource = |name| {
        let record = member(&raw, name);
        let framed = field_from_hex_str_strict(member(&record, "framed").trim_matches('"')).unwrap();
        poseidon2::hash(&[kind(&record).into(), framed, 0u64.into()])
    };
    let object = member(&raw, "object");
    let bytes = |name| serde_json::from_str::<Vec<u8>>(&member(&object, name)).unwrap();
    let tag = kind(&object);
    let mut encoding = vec![tag];
    for name in ["lexical", "datatype", "language"] {
        let backing = bytes(name);
        let len = member(&object, &format!("{name}_len")).parse::<u32>().unwrap();
        assert!(backing[len as usize..].iter().all(|&b| b == 0));
        if tag == 3 || name == "lexical" {
            encoding.extend(len.to_be_bytes());
            encoding.extend(&backing[..len as usize]);
        } else {
            assert_eq!(len, 0);
        }
    }
    let key = bytes("key");
    assert_eq!(key.len(), 31);
    let packed = key.into_iter().fold(Fr::from(0u64), |n, b| n * Fr::from(256u64) + Fr::from(b));
    let framed = poseidon::hash_bytes(poseidon::TERM_DOMAIN, &encoding);
    let cell = poseidon2::hash(&[tag.into(), framed, packed]);
    poseidon::hash_quad([resource("subject"), resource("predicate"), cell, poseidon::default_graph().enc])
}

/// The Merkle fold the indexed gadget performs, over the signed quad count.
fn path_root(leaf:Fr,mut position:usize,siblings:&[Fr],count:usize)->Fr {
    let mut hash=leaf;
    for (i,sibling) in siblings.iter().enumerate() {
        if count>(1usize<<i) {
            let (a,b)=if position&1==1 {(*sibling,hash)} else {(hash,*sibling)};
            hash=poseidon2::hash(&[Fr::from(poseidon::NODE_DOMAIN),a,b]);
        } else {
            assert_eq!(*sibling,Fr::from(0u64),"unused sibling must be zero");
        }
        position>>=1;
    }
    hash
}

/// The witness the circuit consumes must be a contiguous run of real leaves of
/// the signed index tree, bracketed by its real neighbours or by the signed end.
#[test]
fn rendered_runs_are_contiguous_bracketed_paths_of_the_signed_index_tree() {
    let credentials=[credential()];
    let cells=[credentials[0].cells(0).unwrap()];
    let signed=&credentials[0].credential;
    let tree=indexed::Index::build(&signed.document,signed.salt).unwrap();
    let document=quads(&signed.document);
    let count=signed.count as usize;
    let policy=authenticated::canonical_policy();
    // Hand-computed answers: the index orders equal predicates by object value.
    for (query,run,expected) in [
        (RANGE,2,vec!["urn:s2","urn:s3"]),
        (WIDE,3,vec!["urn:s2","urn:s3","urn:s4"]),
        (EXACT,1,vec!["urn:s3"]),
        ("SELECT ?s WHERE { ?s <urn:p> ?v FILTER(?v > 9) }",1,vec![]),
    ] {
        let plan=lower(query,B).unwrap().with_opening_profile(profile(run,false));
        let trace=evaluate(&plan,&cells,&SuiteEncoder).unwrap();
        let toml=prover_toml_enveloped(&plan,&credentials,&trace,[7;32],[4;32],
            EnvelopeInput{policy:&policy,evidence:&EnvelopeWitness::default(),revealed:None}).unwrap();
        let start:usize=value(&toml,"start_0_0").trim().parse().unwrap();
        let length:usize=value(&toml,"length_0_0").trim().parse().unwrap();
        assert_eq!(length,expected.len(),"{query}");
        let entries=elements(value(&toml,"entries_0_0"));
        let checked=|rendered:&str,expected_position:usize| {
            let (position,siblings)=leaf_witness(rendered);
            assert_eq!(position,expected_position,"{query}: claimed position");
            let hash = rendered_quad_hash(rendered);
            let leaf = poseidon::leaf(hash, signed.salt, position as u32);
            assert_eq!(path_root(leaf,position,&siblings,count),tree.root(),
                "{query}: path at {position} must reach the signed index root");
            &document[tree.offsets()[position]]
        };
        let mut subjects=vec![];
        for (i,rendered) in entries.iter().take(length).enumerate() {
            subjects.push(checked(rendered,start+i).subject.to_string());
        }
        assert_eq!(subjects,expected.iter().map(|s|format!("<{s}>")).collect::<Vec<_>>(),"{query}");
        // `start` itself must be right, not merely consistent with the leaves
        // rendered beside it: every index position of a matching quad is inside
        // the claimed run, and every other position is outside it. Computed from
        // the document and the index order alone, never from the witness.
        for position in 0..count {
            let quad=&document[tree.offsets()[position]];
            let subject=quad.subject.to_string();
            let matching=quad.predicate.as_str()=="urn:p"
                && expected.contains(&subject.trim_matches(['<','>']));
            assert_eq!(matching,(start..start+length).contains(&position),
                "{query}: position {position} is on the wrong side of the claimed run");
        }
        // Both brackets are real neighbours, or the run touches the signed end.
        if start>0 {
            checked(value(&toml,"before_0_0"),start-1);
        }
        if start+length<count {
            checked(value(&toml,"after_0_0"),start+length);
        } else {
            assert_eq!(start+length,count,"{query}: run past the signed end");
        }
    }
}

fn corpus()->serde_json::Value {
    let mut corpus:serde_json::Value=serde_json::from_str(
        &std::fs::read_to_string(repository().join("zk/sparql-evaluator/fixtures/conformance/cases.json")).unwrap()).unwrap();
    let local:Vec<serde_json::Value>=serde_json::from_str(
        &std::fs::read_to_string(repository().join("zk/noir-query/fixtures/conformance.json")).unwrap()).unwrap();
    corpus["cases"].as_array_mut().unwrap().extend(local);
    corpus
}
fn repository()->std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../")
}

/// Differential: wherever a plan admits a path or sorted-range opening, the
/// restricted scan input must answer exactly as full recomputation does.
#[test]
fn admitted_corpus_plans_answer_as_full_recomputation() {
    let core=std::fs::read_to_string(
        repository().join("zk/sparql-evaluator/fixtures/conformance/core.nt")).unwrap();
    let mut compared=0;
    let mut admitted=0;
    for case in corpus()["cases"].as_array().unwrap() {
        let Some(query)=case["query"].as_str() else {continue};
        let rdf=case.get("dataset").and_then(serde_json::Value::as_str).unwrap_or(&core);
        if rdf.is_empty() {continue}
        let mut signed=authenticated::canonical_sign(rdf,0);
        let config=signed.credential.proof_config.replace(poseidon::SCHNORR_POSEIDON2_MERKLE_2026,indexed::NAME);
        // The indexed member refuses named graphs, and object literals of the
        // unrepresentable or floating-point comparison class.
        let Ok(reissued)=indexed::issue(&signed.credential.document,&config,&sig::SecretKey::from_seed(19),11u64.into()) else {continue};
        signed.credential=reissued;
        let bounds=Bounds{credentials:1,
            quads_per_credential:signed.credential.count.next_power_of_two().max(2),
            rows_per_table:8};
        let Ok(plan)=lower(query,bounds) else {continue};
        let Ok(cells)=signed.cells(0) else {continue};
        let data=[cells];
        let Ok(full)=evaluate(&plan,&data,&SuiteEncoder) else {continue};
        for (run,presence) in [(1,false),(4,false),(16,false),(1,true),(4,true)] {
            let opened=plan.clone().with_opening_profile(profile(run,presence));
            // Only plans the verifier would actually compile this way are compared.
            if !opened.opens_scans_by_index() {continue}
            admitted+=1;
            match evaluate(&opened,&data,&SuiteEncoder) {
                Ok(restricted)=>{
                    assert_eq!(restricted.result,full.result,"{}: {query}",case["id"]);
                    compared+=1;
                }
                // Over capacity and a non-positive ASK are named refusals, never answers.
                Err(Error::Capacity(_))=>{}
                Err(Error::Invalid(name))=>assert_eq!(name,"presence requires true ASK"),
                Err(e)=>panic!("{}: {query}: {e}",case["id"]),
            }
        }
    }
    assert!(compared>0 && compared*4>admitted,"the corpus admitted too few indexed openings");
}

#[test]
#[ignore="live indexed credentials with the pinned nargo"]
fn indexed_execution_and_controls() {
    let Some(gate) = support::gate("indexed_execution_and_controls", &["nargo", "bb"]) else {
        return;
    };
    let credentials=[credential()];
    let cells=[credentials[0].cells(0).unwrap()];
    let count=credentials[0].credential.count as usize;
    let policy=authenticated::canonical_policy();
    // RANGE is opened with one spare slot so an added leaf is not merely a
    // capacity refusal.
    for (query,run,presence) in [(ASK,1,true),(RANGE,3,false),(WIDE,3,false),("ASK { <urn:s2> ?p ?v }",1,false)] {
        let plan=lower(query,B).unwrap().with_opening_profile(profile(run,presence));
        let opened=plan.opens_scans_by_index();
        let trace=evaluate(&plan,&cells,&SuiteEncoder).unwrap();
        let render=|t:&Trace,d| prover_toml_enveloped(&plan,&credentials,t,[d;32],[4;32],
            EnvelopeInput{policy:&policy,evidence:&EnvelopeWitness::default(),revealed:None}).unwrap();
        let honest=render(&trace,7);
        let package=codegen::generate(&plan).unwrap();
        let workspace=Workspace::new(&package);
        let prover=ProgramProver::new(&workspace.0,&package.name).unwrap();
        eprintln!("executing {query}");
        prover.execute(&honest,"honest").unwrap();
        let mut changed=trace.clone();
        changed.tables[0].rows.pop().unwrap();
        assert_execution_refused(&prover,&render(&changed,7),"table","scan completeness");
        if presence {
            let mut changed=trace.clone();
            changed.result=ResultValue::Ask(false);
            assert_execution_refused(&prover,&render(&changed,7),"result","presence requires true ASK");
        } else {
            assert_result_refused(&prover,&trace,|t|render(t,7));
        }
        assert_digest_refused(&prover,&honest,&render(&trace,8));
        // The index root and the signed count are both inside the signed message,
        // so changing either leaves no proof. The refusal names the first
        // assertion a tampered witness reaches. For an index-opened program that
        // is the Schnorr challenge hint the renderer derived, no longer bound to
        // the changed message's preimage; for the full fallback, which decodes
        // every signed quad, a raised count first offers the quad decoder a
        // padding slot as though the issuer had signed it.
        let header=value(&honest,"header_0");
        let header_field=|name:&str| header.split_once(&format!("{name} = \""))
            .unwrap().1.split('"').next().unwrap().to_owned();
        let other_root=format!("header_0 = {}",
            header.replacen(&format!("pos = \"{}\"",header_field("pos")),
                &format!("pos = \"{}\"",header_field("root")),1));
        for (label,to) in [("root",other_root),("count","counts = [8]".to_owned())] {
            let from=assignment(&honest,if label=="root" {"header_0"} else {"counts"});
            let changed=honest.replacen(from,&to,1);
            assert_ne!(changed,honest,"{label}");
            assert_execution_refused(&prover,&changed,label,
                if label=="count" && !opened { "subject kind" }
                else { "challenge reduction not bound to its preimage" });
        }
        if !opened {
            continue;
        }
        let entries=elements(value(&honest,"entries_0_0"));
        let length:usize=value(&honest,"length_0_0").trim().parse().unwrap();
        // A path that does not reach the signed index root has no proof. Without
        // adjacency this is also how a presented position is pinned to its leaf.
        let broken=value(&honest,"entries_0_0").replacen(
            &field_to_hex(&leaf_witness(&entries[0]).1[0]),"0x2",1);
        let changed=honest.replacen(assignment(&honest,"entries_0_0"),&format!("entries_0_0 = {broken}"),1);
        assert_ne!(changed,honest);
        assert_execution_refused(&prover,&changed,"path","indexed path root");
        // A run one leaf longer than the compiled capacity is a named refusal.
        let changed=honest.replacen(
            assignment(&honest,"length_0_0"),&format!("length_0_0 = {}",run as usize+1),1);
        assert_ne!(changed,honest);
        assert_execution_refused(&prover,&changed,"added","opened run capacity");
        if presence {
            // Presence has no run, so a moved leaf is caught by its path alone.
            let (first,_)=leaf_witness(&entries[0]);
            assert!(first+1<count);
            let moved=value(&honest,"entries_0_0")
                .replacen(&format!("position = {first}"),&format!("position = {}",first+1),1);
            let changed=honest.replacen(assignment(&honest,"entries_0_0"),&format!("entries_0_0 = {moved}"),1);
            assert_ne!(changed,honest);
            assert_execution_refused(&prover,&changed,"position","indexed path root");
            continue;
        }
        let start:usize=value(&honest,"start_0_0").trim().parse().unwrap();
        assert!(length>1 && start+length<=count,"{query}: expected a bracketed run");
        // A run one leaf short no longer reaches its bracketing neighbour.
        let changed=honest.replacen(
            assignment(&honest,"length_0_0"),&format!("length_0_0 = {}",length-1),1);
        assert_ne!(changed,honest);
        assert_execution_refused(&prover,&changed,"dropped","indexed adjacency");
        // A leaf of the run offered as its own bracketing neighbour: the quad is
        // dropped from the answer while its real path still verifies.
        let changed=honest
            .replacen(assignment(&honest,"length_0_0"),&format!("length_0_0 = {}",length-1),1)
            .replacen(assignment(&honest,"after_0_0"),&format!("after_0_0 = {}",entries[length-1]),1);
        assert_ne!(changed,honest);
        assert_execution_refused(&prover,&changed,"inside","indexed range side");
        // A leaf added to the run must itself be a real leaf of the signed index
        // tree at the position it claims. The run's last leaf presented a second
        // time one position further on decodes, brackets and matches, and is
        // still refused: its path reconstructs the signed root only at the
        // position it was opened at.
        if (length as u32)<run {
            let mut parts=entries.clone();
            parts[length]=entries[length-1].replacen(
                &format!("position = {}",start+length-1),
                &format!("position = {}",start+length),1);
            assert_ne!(parts[length],entries[length-1]);
            let changed=honest
                .replacen(assignment(&honest,"entries_0_0"),
                    &format!("entries_0_0 = [{}]",parts.join(",")),1)
                .replacen(assignment(&honest,"length_0_0"),
                    &format!("length_0_0 = {}",length+1),1);
            assert_ne!(changed,honest);
            assert_execution_refused(&prover,&changed,"added_leaf","indexed path root");
        }
        // A bracketing neighbour must stand next to the run, not away from it.
        if start>0 {
            let changed=honest.replacen(
                assignment(&honest,"before_0_0"),
                &format!("before_0_0 = {}",value(&honest,"before_0_0")
                    .replacen(&format!("position = {}",start-1),&format!("position = {start}"),1)),1);
            assert_ne!(changed,honest);
            assert_execution_refused(&prover,&changed,"non_adjacent","indexed adjacency");
        }
        // A run that claims to pass the signed end has no proof.
        let changed=honest.replacen(
            assignment(&honest,"start_0_0"),&format!("start_0_0 = {count}"),1);
        assert_ne!(changed,honest);
        assert_execution_refused(&prover,&changed,"boundary","indexed boundary");
    }
    support::complete(gate);
}

#[test]
#[ignore = "live integer subtype openings with the pinned nargo"]
fn indexed_integer_boundaries_and_interval() {
    let Some(gate) = support::gate("indexed_integer_boundaries_and_interval", &["nargo", "bb"]) else {
        return;
    };
    let credentials = [indexed_credential(
        r#"<urn:s> <urn:p> "1"^^<http://www.w3.org/2001/XMLSchema#int> .
<urn:t> <urn:p> "2"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:u> <urn:p> "3"^^<http://www.w3.org/2001/XMLSchema#int> .
"#,
    )];
    let data = [credentials[0].cells(0).unwrap()];
    let policy = authenticated::canonical_policy();
    for query in ["ASK { ?s <urn:p> 2 }", "ASK { ?s <urn:p> ?o FILTER(?o >= 3 && ?o < 4) }"] {
        let plan = lower(query, B).unwrap().with_opening_profile(profile(1, false));
        assert!(plan.opens_scans_by_index());
        let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(true));
        let witness = prover_toml_enveloped(
            &plan, &credentials, &trace, [7; 32], [4; 32],
            EnvelopeInput { policy: &policy, evidence: &EnvelopeWitness::default(), revealed: None },
        ).unwrap();
        let package = codegen::generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let prover = ProgramProver::new(&workspace.0, &package.name).unwrap();
        prover.execute(&witness, "integer_subtypes").unwrap();
    }
    support::complete(gate);
}

#[test]
fn indexed_holder_binding_is_refused_at_preparation() {
    use sparq_zk_query::{envelope_policy, plan::EnvelopeFeatures, statement::EnvelopeInputs};

    let key = sig::SecretKey::from_seed(27).public_key();
    let multikey = sparq_merkle_suite::metadata::multikey(&key).unwrap();
    let credential = indexed_credential(&format!(r#"
<urn:subject> <https://www.w3.org/2018/credentials#confidenceMethod> <urn:key> .
<urn:key> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#Multikey> .
<urn:key> <https://w3id.org/security#publicKeyMultibase> "{multikey}" .
"#));
    let mut policy = authenticated::canonical_policy();
    assert_eq!(credential.issuer, policy.trust_members[0].key);
    policy.holder_binding = Some(envelope_policy::HolderBinding {
        issuers: Some(vec![policy.trust_members[0].issuer.clone()]),
    });
    let inputs = EnvelopeInputs::from(envelope_policy::derive(&policy).unwrap());
    let features = EnvelopeFeatures::from_policy(&inputs);
    credential.cells(0).unwrap();
    assert!(multikey.len() > profile(1, false).limits().object as usize);

    let temp = tempfile::tempdir().unwrap();
    let compiler = sparq_zk_query::method::Compiler::native(temp.path(), Absent).unwrap();
    for presence in [false, true] {
        let result = compiler.prepare_with_envelope_features(ASK, B, None, profile(1, presence), features);
        assert_eq!(result.err(), Some(Error::Unsupported("indexed holder binding".into())));
    }
}

/// An indexed opening admits one credential per issuer across its occupied
/// slots. Removing `indexed::check_one_credential_per_issuer` from
/// `witness_envelope::render_authorized` makes the first assertion below fail.
#[test]
fn an_indexed_opening_admits_one_credential_per_issuer() {
    const TWO:Bounds=Bounds{credentials:2,quads_per_credential:8,rows_per_table:4};
    let quad=|s:&str,v:u32| format!("<{s}> <urn:p> \"{v}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n");
    let indexed_with_key=|source:&str,index:u64,issuer:&str,method:&str,key:&sig::SecretKey| {
        let mut c=authenticated::canonical_sign_with_key(source,index,issuer,method,key);
        let config=c.credential.proof_config.replace(poseidon::SCHNORR_POSEIDON2_MERKLE_2026,indexed::NAME);
        c.credential=indexed::issue(&c.credential.document,&config,key,Fr::from(index+7)).unwrap();
        c
    };
    let first=sig::SecretKey::from_seed(19);
    let second=sig::SecretKey::from_seed(21);
    let one=indexed_with_key(&quad("urn:s1",1),0,"urn:issuer","urn:method",&first);
    // The same issuer IRI and key in a second slot: one issuer, two credentials.
    let same=indexed_with_key(&quad("urn:s2",2),1,"urn:issuer","urn:method",&first);
    let other=indexed_with_key(&quad("urn:s2",2),1,"urn:issuer:2","urn:method:2",&second);
    assert_eq!(one.issuer,same.issuer);
    assert_ne!(one.issuer,other.issuer);

    let mut policy=authenticated::canonical_policy();
    policy.trust_members.push(sparq_zk_query::envelope_policy::TrustMember {
        issuer:oxrdf::NamedNode::new("urn:issuer:2").unwrap(),
        verification_method:oxrdf::NamedNode::new("urn:method:2").unwrap(),
        key:second.public_key(),
    });
    let plan=lower(ASK,TWO).unwrap().with_opening_profile(profile(1,false));
    let render=|pair:[&Credential;2]| {
        let data=[pair[0].cells(0).unwrap(),pair[1].cells(1).unwrap()];
        let trace=evaluate(&plan,&data,&SuiteEncoder).unwrap();
        prover_toml_enveloped(&plan,&[pair[0].clone(),pair[1].clone()],&trace,[7;32],[4;32],
            EnvelopeInput{policy:&policy,evidence:&EnvelopeWitness::default(),revealed:None})
    };
    assert_eq!(render([&one,&same]).err(),Some(Error::Invalid("indexed issuer repeated".into())));
    // Two issuers over the same two documents render, so the refusal is about
    // the issuer and not about the slots or the documents.
    assert!(render([&one,&other]).is_ok());
}

/// A backend that compiles nothing. Only its presence matters here.
struct Absent;
impl sparq_zk_query::driver::NativeBackend for Absent {
    fn compile(&self,_:&sparq_zk_query::plan::Plan,_:&std::path::Path)
        ->Result<(serde_json::Value,Vec<u8>),Error> {Ok((serde_json::Value::Null,vec![]))}
    fn prove(&self,_:&sparq_zk_query::plan::Plan,_:sparq_zk_query::driver::BackendWitness<'_>,
        _:&std::path::Path)->Result<sparq_zk_compose::driver::ProofArtifacts,Error> {
        Err(Error::Unsupported("stub".into()))
    }
    fn verify(&self,_:&[u8],_:&[u8],_:&[u8],_:&std::path::Path)->Result<bool,Error> {Ok(false)}
}

/// The indexed openings are generated Noir programs, so a compiler configured
/// with a native backend must refuse them by name instead of compiling a program
/// that would silently drop the index checks.
#[test]
fn a_native_backend_refuses_an_indexed_opening() {
    let temp=tempfile::tempdir().unwrap();
    let compiler=sparq_zk_query::method::Compiler::native(temp.path(),Absent).unwrap();
    let indexed=compiler.prepare_with_opening_profile(ASK,B,None,profile(1,true));
    assert!(matches!(&indexed,Err(Error::Unsupported(name)) if name=="indexed opening requires Noir"),
        "{:?}",indexed.err());
}
