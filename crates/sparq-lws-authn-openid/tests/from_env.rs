//! Alone in its program, because it changes the environment.

use sparq_lws_authn_openid::{OpenId, TRUSTED_ISSUERS_VAR};

#[test]
fn the_environment_lists_the_trusted_providers() {
    let trusting = |issuers: &str| format!("OpenId {{ trusted_issuers: {issuers}, .. }}");
    let configured = || format!("{:?}", OpenId::from_env());
    std::env::remove_var(TRUSTED_ISSUERS_VAR);
    assert_eq!(configured(), trusting("[]"));
    std::env::set_var(
        TRUSTED_ISSUERS_VAR,
        " https://a.example ,, https://b.example/,",
    );
    assert_eq!(
        configured(),
        trusting(r#"["https://a.example", "https://b.example/"]"#)
    );
    let named = OpenId::new(vec!["https://op.example".into()]);
    assert_eq!(format!("{named:?}"), trusting(r#"["https://op.example"]"#));
}
