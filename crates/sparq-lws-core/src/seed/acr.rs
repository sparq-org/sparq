//! The Access Control Policy counterpart of the seeded `.acl`s.

use super::*;
use crate::authz::acp::ACR_SUFFIX;

const RESOURCE: &str = "http://www.w3.org/ns/solid/acp#resource";
const ACCESS_CONTROL: &str = "http://www.w3.org/ns/solid/acp#accessControl";
const MEMBER_ACCESS_CONTROL: &str = "http://www.w3.org/ns/solid/acp#memberAccessControl";
const APPLY: &str = "http://www.w3.org/ns/solid/acp#apply";
const ALLOW: &str = "http://www.w3.org/ns/solid/acp#allow";
const ANY_OF: &str = "http://www.w3.org/ns/solid/acp#anyOf";
const AGENT: &str = "http://www.w3.org/ns/solid/acp#agent";
const PUBLIC_AGENT: &str = "http://www.w3.org/ns/solid/acp#PublicAgent";

/// Seed what the `.acl`s of [`seed_conformance_with_identity`] grant as `.acr`s: each owner holds
/// every mode on their pod and all in it, and their profile card is public to read. They stand
/// beside the `.acl`s, which decide nothing under ACP.
pub async fn seed_conformance_acrs<S: Store>(
    store: &S,
    base_url: &str,
    identity: Option<&IdentityConfig>,
) -> ServerResult<()> {
    let base = base_url.trim_end_matches('/');
    let everything = [ACL_READ, ACL_WRITE, ACL_APPEND, ACL_CONTROL];
    let throughout = [ACCESS_CONTROL, MEMBER_ACCESS_CONTROL];
    for user in SEED_USERS {
        let pod = format!("{base}/{user}/");
        let card = format!("{pod}profile/card");
        let owner = conformance_webid(&card, user, identity);
        let documents = [
            (&pod, &throughout[..], owner.as_str(), &everything[..]),
            (&card, &[ACCESS_CONTROL][..], PUBLIC_AGENT, &[ACL_READ][..]),
        ];
        for (resource, applies, agent, modes) in documents {
            let acr = format!("{resource}{ACR_SUFFIX}");
            let body = acr_turtle(&acr, resource, applies, agent, modes)?;
            store
                .write(&acr, Bytes::from(body), RdfFormat::Turtle.media_type())
                .await?;
        }
    }
    Ok(())
}

/// The access control resource `acr` with one policy: `agent` holds `modes` on `resource`, on what
/// is in it, or both, by the properties in `applies`.
fn acr_turtle(
    acr: &str,
    resource: &str,
    applies: &[&str],
    agent: &str,
    modes: &[&str],
) -> ServerResult<Vec<u8>> {
    let control = format!("{acr}#control");
    let policy = format!("{acr}#policy");
    let matcher = format!("{acr}#matcher");
    let triple = |s: &str, p: &str, o: &str| {
        ServerResult::Ok(Triple::new(acl_nn(s)?, acl_nn(p)?, acl_nn(o)?))
    };
    let mut triples = vec![
        triple(acr, RESOURCE, resource)?,
        triple(&control, APPLY, &policy)?,
        triple(&policy, ANY_OF, &matcher)?,
        triple(&matcher, AGENT, agent)?,
    ];
    for property in applies {
        triples.push(triple(acr, property, &control)?);
    }
    for mode in modes {
        triples.push(triple(&policy, ALLOW, mode)?);
    }
    serialize_triples(RdfFormat::Turtle, &triples)
}
