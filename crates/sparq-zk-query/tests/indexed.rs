#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixture;

use fixture::{assert_digest_refused, assert_execution_refused, assert_result_refused, Workspace};
use sparq_merkle_suite::{indexed, poseidon};
use sparq_zk::sig;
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
const ASK:&str="ASK { ?s <urn:p> ?v FILTER(?v > 1) }";
fn profile(run:u32,presence:bool)->OpeningProfile {OpeningProfile::Indexed{run,presence}}

fn credential()->Credential {
    let source=(1..=4).map(|x| format!("<urn:s{x}> <urn:p> \"{x}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")).collect::<String>();
    let mut c=authenticated::canonical_sign(&source,0);
    let config=c.credential.proof_config.replace(poseidon::SCHNORR_POSEIDON2_MERKLE_2026,indexed::NAME);
    c.credential=indexed::issue(&c.credential.document,&config,&sig::SecretKey::from_seed(19),7u64.into()).unwrap();
    c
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

#[test]
#[ignore="live indexed credentials with the pinned nargo"]
fn indexed_execution_and_controls() {
    let credentials=[credential()];
    let cells=[credentials[0].cells(0).unwrap()];
    let policy=authenticated::canonical_policy();
    for (query,run,presence) in [(ASK,1,true),(RANGE,2,false),("ASK { <urn:s2> ?p ?v }",1,false)] {
        let plan=lower(query,B).unwrap().with_opening_profile(profile(run,presence));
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
        if query==RANGE {
            for (label,from,to,why) in [
                ("dropped","length_0_0 = 2","length_0_0 = 1","indexed adjacency"),
                ("added","length_0_0 = 2","length_0_0 = 3","opened run capacity"),
                ("count","counts = [7]","counts = [8]","signature"),
            ] {
                let changed=honest.replacen(from,to,1);
                assert_ne!(changed,honest);
                assert_execution_refused(&prover,&changed,label,why);
            }
        }
    }
}
