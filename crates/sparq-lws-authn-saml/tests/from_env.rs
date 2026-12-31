//! Alone in its program, because it changes the environment.

use serde_json::json;
use sparq_lws_authn::jose::EcKey;
use sparq_lws_authn::Suite;
use sparq_lws_authn_saml::{Saml, IDPS_FILE_VAR, SAML2_TOKEN_TYPE};

#[test]
fn a_file_lists_the_identity_providers() {
    let configured = |path: Option<&str>| {
        match path {
            Some(path) => std::env::set_var(IDPS_FILE_VAR, path),
            None => std::env::remove_var(IDPS_FILE_VAR),
        }
        Saml::from_env()
    };
    assert!(configured(None).unwrap().is_none());
    assert!(configured(Some("")).unwrap().is_none());

    let name = format!("sparq-saml-idps-{}.json", std::process::id());
    let file = std::env::temp_dir().join(name);
    let path = file.to_str().unwrap();
    let missing = configured(Some(path)).unwrap_err();
    assert!(missing.starts_with(IDPS_FILE_VAR), "{missing}");
    let with = |text: String| {
        std::fs::write(&file, text).unwrap();
        configured(Some(path))
    };
    assert!(with("[]".into()).unwrap_err().starts_with(IDPS_FILE_VAR));
    assert!(with("{}".into()).unwrap().is_none());
    let bad = with(json!({"https://idp.example/": "a key"}).to_string());
    assert_eq!(
        bad.unwrap_err(),
        "the key of SAML identity provider https://idp.example/: not PEM"
    );
    let key = EcKey::generate("k").public_jwk().to_string();
    let good = with(json!({"https://idp.example/": key}).to_string());
    let suite = good.unwrap().unwrap();
    assert_eq!(
        (suite.name(), suite.token_types()),
        ("saml", &[SAML2_TOKEN_TYPE][..])
    );
    assert!(format!("{suite:?}").contains("https://idp.example/"));
    std::fs::remove_file(&file).unwrap();
}
