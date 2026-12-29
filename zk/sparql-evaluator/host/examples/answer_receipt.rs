//! Local stdin/stdout bridge to the detached answers workspace. Trusted callers
//! supply the approved image ID independently of the presentation.
use sparq_proved_evaluator::{
    AcceptedGuest, Error, Nonces, Presentation, authenticated_rdf, embedded_authrdf_artifact,
    embedded_authrdf_pin,
};
use sparq_proved_evaluator_model::authenticated_rdf::{Journal, Request, Witness};
use std::io;

// A single invocation checks one inner nonce. The parent verifies the journal
// and atomically consumes the original challenge across all proof methods.
struct InnerNonce(Option<[u8; 32]>);
impl Nonces for InnerNonce {
    fn consume(&mut self, nonce: [u8; 32]) -> Result<bool, Error> {
        Ok(self.0.take() == Some(nonce))
    }
}

fn guest(image: [u32; 8]) -> Result<AcceptedGuest, Error> {
    let pin = embedded_authrdf_pin();
    if image != pin.image_id {
        return Err(Error("unapproved V5 image"));
    }
    AcceptedGuest::from_artifact(embedded_authrdf_artifact().to_vec(), &pin)
}

fn check_receipt(
    image: [u32; 8],
    request: &Request,
    proof: &str,
) -> Result<Journal, Box<dyn std::error::Error>> {
    let presentation: Presentation = serde_json::from_str(proof)?;
    let journal = authenticated_rdf::verify_with_artifact(
        &presentation,
        request,
        &mut InnerNonce(Some(request.nonce)),
        &guest(image)?,
    )?;
    Ok(journal)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::args().nth(1).as_deref() {
        Some("prove") => {
            let (image, witness): ([u32; 8], Witness) = serde_json::from_reader(io::stdin())?;
            let runner = std::env::var_os("RISC0_SERVER_PATH").ok_or("missing local r0vm path")?;
            let proof =
                authenticated_rdf::prove_with_artifact(&witness, runner.as_ref(), &guest(image)?)?;
            serde_json::to_writer(io::stdout(), &proof)?;
        }
        Some("verify") => {
            let (image, (request, proof)): ([u32; 8], (Request, String)) =
                serde_json::from_reader(io::stdin())?;
            let journal = check_receipt(image, &request, &proof)?;
            serde_json::to_writer(io::stdout(), &journal)?;
        }
        _ => return Err("expected prove or verify".into()),
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/support/authenticated_rdf.rs"]
mod fixture;

#[test]
fn refuses_substituted_image_and_development_receipt() {
    use sparq_proved_evaluator_model::DatasetAuthority;
    let image = embedded_authrdf_pin().image_id;
    let mut other = image;
    other[0] ^= 1;
    assert_eq!(guest(other).unwrap_err(), Error("unapproved V5 image"));
    let request = fixture::request(
        fixture::ASK_ISSUER,
        DatasetAuthority::HolderDeclared,
        [1; 32],
    );
    let fake = serde_json::to_string(&fixture::fake_receipt(image, vec![])).unwrap();
    let error = check_receipt(image, &request, &fake).unwrap_err();
    assert!(error.to_string().contains("receipt"), "{error}");
}

/// The pin records the guest image of a release, so it matches the image this commit
/// builds only until the engine moves again. CI sets `SPARQ_ANSWER_PIN_DRIFT_OK=released`
/// once the workspace version's `v<version>` tag exists on the remote, which means the pin
/// has become the record of a shipped release rather than a claim about this commit.
/// Anything else — unset, another value, an unreadable tag list — enforces; the decision
/// is `scripts/answer_pin_release_state.py` and nothing else reads this variable.
/// This example is not an input of any guest image: `methods/build.rs` lists the guest
/// sources, and `zk/sparql-evaluator/host` is not among them.
#[test]
fn answer_fixture_matches_the_embedded_guest() {
    let approved: sparq_proved_evaluator::ArtifactPin =
        serde_json::from_str(include_str!("../../fixtures/answers-authrdf-pin.json")).unwrap();
    if std::env::var("SPARQ_ANSWER_PIN_DRIFT_OK").is_ok_and(|value| value == "released") {
        println!(
            "answers-authrdf-pin.json records the released image {:?}; this commit's guest \
             is expected to differ. Refresh the pin before the next release — the check is \
             enforced again as soon as the workspace version has no tag on the remote.",
            approved.image_id
        );
        return;
    }
    assert_eq!(embedded_authrdf_pin(), approved);
    assert_eq!(
        guest(approved.image_id).unwrap().image_id(),
        approved.image_id
    );
}
