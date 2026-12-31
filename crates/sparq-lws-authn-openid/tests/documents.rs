//! How the RDF form of an identity document names an issuer.

use serde_json::json;
use sparq_lws_authn_openid::{names_issuer, IssuerLinks};

const ME: &str = "https://alice.example/#me";
const OP: &str = "https://op.example";
const SOLID: IssuerLinks = IssuerLinks {
    solid_oidc_issuer: true,
    open_id_provider: false,
};
const SERVICE: IssuerLinks = IssuerLinks {
    solid_oidc_issuer: false,
    open_id_provider: true,
};

/// Turtle under each of its media types, or without one.
#[test]
fn the_type_of_a_document_says_how_it_is_read() {
    let document = format!("<{ME}> <http://www.w3.org/ns/solid/terms#oidcIssuer> <{OP}/> .");
    for (kind, links) in [
        ("text/turtle", SOLID),
        ("Text/Turtle; charset=utf-8", SOLID),
        ("application/n-triples", SOLID),
        ("text/plain", SOLID),
        ("", SOLID),
        ("text/html", IssuerLinks::default()),
        ("application/rdf+xml", IssuerLinks::default()),
    ] {
        assert_eq!(
            names_issuer(kind, document.as_bytes(), ME, OP),
            links,
            "{kind}"
        );
    }
}

/// Each statement counts only with its own property, about the user or about a service of theirs.
#[test]
fn a_statement_names_the_issuer_only_with_the_right_property() {
    let none = IssuerLinks::default();
    let cases = [
        ("<#me> solid:oidcIssuer <https://op.example>", SOLID),
        ("<#me> solid:oidcIssuer <https://OP.example/>", none),
        ("<#me> solid:oidcIssuer \"https://op.example\"", none),
        ("<#me> solid:oidcIssuer <https://other.example>", none),
        ("<#me> solid:storage <https://op.example>", none),
        ("<#you> solid:oidcIssuer <https://op.example>", none),
        ("<#me> cid:service <#s> . <#s> a lws:OpenIdProvider ; cid:serviceEndpoint <https://op.example>", SERVICE),
        ("<#me> cid:service [ a lws:Other, lws:OpenIdProvider ; cid:serviceEndpoint <https://other.example>, <https://op.example/> ]", SERVICE),
        ("<#me> cid:service \"s\", [ a lws:OpenIdProvider ; cid:serviceEndpoint <https://op.example> ]", SERVICE),
        ("<#me> cid:service [ a lws:Other ; cid:serviceEndpoint <https://op.example> ]", none),
        ("<#me> cid:service [ lws:kind lws:OpenIdProvider ; cid:serviceEndpoint <https://op.example> ]", none),
        ("<#me> cid:service [ a lws:OpenIdProvider ; cid:serviceEndpoint <https://other.example> ]", none),
        ("<#me> cid:service [ a lws:OpenIdProvider ; cid:serviceEndpoint \"https://op.example\" ]", none),
        ("<#me> cid:service [ a lws:OpenIdProvider ; lws:home <https://op.example> ]", none),
        // One service has the type and another the address.
        ("<#me> cid:service [ a lws:OpenIdProvider ], [ cid:serviceEndpoint <https://op.example> ]", none),
        ("<#me> lws:friend [ a lws:OpenIdProvider ; cid:serviceEndpoint <https://op.example> ]", none),
        ("<#you> cid:service [ a lws:OpenIdProvider ; cid:serviceEndpoint <https://op.example> ]", none),
    ];
    for (statement, links) in cases {
        let document = format!(
            "@base <https://alice.example/> . @prefix solid: <http://www.w3.org/ns/solid/terms#> . \
             @prefix cid: <https://www.w3.org/ns/cid/v1#> . @prefix lws: <https://www.w3.org/ns/lws#> . \
             {statement} ."
        );
        let found = names_issuer("text/turtle", document.as_bytes(), ME, OP);
        assert_eq!(found, links, "{statement}");
    }
}

/// A JSON document can name several issuers, each by its address and not as plain text.
#[test]
fn a_json_document_names_its_issuers_as_nodes() {
    let (this, other) = (json!({"id": OP}), json!({"@id": "https://other.example"}));
    for (value, links) in [
        (this.clone(), SOLID),
        (json!([other, this]), SOLID),
        (json!([other]), IssuerLinks::default()),
        (json!(OP), IssuerLinks::default()),
        (json!([OP]), IssuerLinks::default()),
    ] {
        let document = json!({"id": ME, "http://www.w3.org/ns/solid/terms#oidcIssuer": value});
        let found = names_issuer("application/json", document.to_string().as_bytes(), ME, OP);
        assert_eq!(found, links, "{value}");
    }
}
