use crate::{
    codec::{err, hex, noir_numbers, witness_json, Result},
    issuance::Credential,
    presentation::PresentationWire,
    request::{self, RequestWire},
};
use serde::Deserialize;
use serde_json::{json as value, Value};
use sparq_core::Graph;
use sparq_zk_query::{
    answer::Answer,
    credential::SuiteEncoder,
    interp,
    method::Presentation,
    statement::{Layout, Statement},
    witness,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(rename = "request")]
    _request: RequestWire,
    credentials: Vec<Credential>,
    clock: u64,
    #[serde(default, rename = "presentationSaltHex")]
    presentation_salt_hex: Option<String>,
    #[serde(default, rename = "holderSecretKeyHex")]
    holder_secret_key_hex: Option<String>,
    #[serde(default, rename = "statusLists")]
    status_lists: Vec<crate::envelope::StatusList>,
}
pub(crate) fn prepare(input: &str) -> Result<Value> {
    // Request/key checks precede decoding any private credential into suite cells.
    let envelope: Value = crate::codec::parse(input)?;
    let request_wire: RequestWire =
        serde_json::from_value(envelope["request"].clone()).map_err(err)?;
    let request = request::restore(&request_wire)?;
    let plan = request.plan().map_err(err)?;
    request::checked_key(&plan, request.key())?;
    let input: Input = serde_json::from_value(envelope).map_err(err)?;
    request::freshness(&request, input.clock)?;
    let policy = request_wire.policy.envelope_policy()?;
    let mut data = vec![];
    let mut vocabulary = vec![];
    for credential in &input.credentials {
        let (credential, key) = credential.open()?;
        let graph = Graph::load_str(&credential.document, "nquads").map_err(err)?;
        for triple in graph.iter_ids() {
            for id in triple {
                vocabulary.push(graph.dict().term(id));
            }
        }
        data.push(sparq_zk_query::credential::Credential {
            credential,
            issuer: key,
            issuer_index: 0,
            issuer_siblings: vec![],
        });
    }
    let revealed_signatures = request.disclosed_signatures(&data).map_err(err)?;
    let dataset = sparq_zk_query::credential::assemble_issuer_dataset(
        &data,
        &policy.trust_members,
        request.digest(),
    )
    .map_err(err)?;
    let documents: Vec<&str> = data
        .iter()
        .map(|c| c.credential.document.as_str())
        .collect();
    let evidence = crate::envelope::evidence(
        &policy,
        &request.digest(),
        &documents,
        input.holder_secret_key_hex.as_deref(),
        &input.status_lists,
    )?;
    let trace = interp::evaluate_dataset(&plan, &dataset, &SuiteEncoder).map_err(err)?;
    vocabulary
        .push(oxrdf::NamedNode::new_unchecked(sparq_zk_query::credential::VERIFIED_ISSUER).into());
    let result = Answer::release(&trace.result, &plan, &vocabulary, &SuiteEncoder).map_err(err)?;
    let salt = if let Some(salt) = input.presentation_salt_hex {
        crate::codec::word(&salt)?
    } else {
        let mut salt = [0; 32];
        getrandom_latest::fill(&mut salt).map_err(err)?;
        salt
    };
    let commitment = sparq_zk_query::credential::dataset_commitment(&data, salt).map_err(err)?;
    request::agreement(&request, commitment)?;
    let presentation = Presentation {
        request_digest: request.digest(),
        input_commitment: commitment,
        signature_mode: request.signature_mode().word(),
        revealed_signatures,
        result,
        proof: vec![],
    };
    let revealed = request.revealed_inputs(&presentation).map_err(err)?;
    let statement = Statement {
        request_digest: request.digest(),
        input_commitment: commitment,
        signature_mode: request.signature_mode().word(),
        result: presentation.result.encode(&SuiteEncoder).map_err(err)?,
    };
    let envelope = request.envelope_inputs().map_err(err)?;
    let public = Layout::new(&plan)
        .reconstruct_authenticated_mode(&plan, &statement, &envelope, revealed.as_ref())
        .map_err(err)?;
    let toml = witness::prover_toml_enveloped(
        &plan,
        &data,
        &trace,
        request.digest(),
        salt,
        witness::EnvelopeInput {
            policy: &policy,
            evidence: &evidence,
            revealed: revealed.as_ref(),
        },
    )
    .map_err(err)?;
    let presentation = PresentationWire::from_native(&presentation);
    Ok(
        value!({"planHash":hex(&plan.hash()),"packageName":format!("query_{}",hex(&plan.hash())),
        "witnessInputs":{"json":noir_numbers(witness_json(&toml)?),"toml":toml},"presentationSkeleton":presentation,
        "publicInputs":public.into_iter().map(sparq_zk_query::statement::hex).collect::<Vec<_>>(),"result":presentation.result}),
    )
}
pub(crate) fn bind(input: &str) -> Result<Value> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Input {
        request: RequestWire,
        presentation: PresentationWire,
        public_inputs: Vec<String>,
        clock: u64,
    }
    let input: Input = crate::codec::parse(input)?;
    let request = request::restore(&input.request)?;
    request::freshness(&request, input.clock)?;
    let expected = crate::verification::statement(&request, &input.presentation)?;
    if expected["publicInputs"] != value!(input.public_inputs) {
        return Err("prover public-input mismatch".into());
    }
    if input.presentation.proof.is_empty() {
        return Err("prover returned no proof".into());
    }
    Ok(value!({"result":input.presentation.result,"presentation":input.presentation}))
}
