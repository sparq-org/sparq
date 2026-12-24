// AUTHORED-BY Claude Opus 4.8
//! Web Access Control access modes + the HTTP-method → required-mode mapping.
//!
//! The four WAC modes are NOT hierarchical in the data model (an ACL grants each explicitly), but
//! `Write` subsumes `Append` (an agent who may write a container may also append to it) and `Control`
//! governs the resource's own `.acl`. The handler maps each HTTP operation to the single mode it
//! requires; reading/writing an `.acl` resource always requires `Control`.
//!
//! Ported (semantics, not code) from prod-solid-server `src/authz/mode.ts` + `types.ts`.

use sparq_control_name::is_control_document_name;

/// The access modes Web Access Control distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AccessMode {
    Read,
    Write,
    Append,
    Control,
}

impl AccessMode {
    /// The `acl:` mode IRI this mode corresponds to.
    pub fn acl_iri(self) -> &'static str {
        match self {
            AccessMode::Read => "http://www.w3.org/ns/auth/acl#Read",
            AccessMode::Write => "http://www.w3.org/ns/auth/acl#Write",
            AccessMode::Append => "http://www.w3.org/ns/auth/acl#Append",
            AccessMode::Control => "http://www.w3.org/ns/auth/acl#Control",
        }
    }

    /// The lowercase token used in the `WAC-Allow` header (`read`/`write`/`append`/`control`).
    pub fn token(self) -> &'static str {
        match self {
            AccessMode::Read => "read",
            AccessMode::Write => "write",
            AccessMode::Append => "append",
            AccessMode::Control => "control",
        }
    }

    /// Map an `acl:` mode IRI to an [`AccessMode`], or `None` for an unrecognised IRI.
    pub fn from_acl_iri(iri: &str) -> Option<AccessMode> {
        match iri {
            "http://www.w3.org/ns/auth/acl#Read" => Some(AccessMode::Read),
            "http://www.w3.org/ns/auth/acl#Write" => Some(AccessMode::Write),
            "http://www.w3.org/ns/auth/acl#Append" => Some(AccessMode::Append),
            "http://www.w3.org/ns/auth/acl#Control" => Some(AccessMode::Control),
            _ => None,
        }
    }
}

/// The `.acl` auxiliary-resource suffix (`<resource>.acl`, `<container>/.acl`).
pub const ACL_SUFFIX: &str = ".acl";

/// Whether an IRI names an ACL auxiliary resource (ends in `.acl`).
///
/// This is the predicate the WAC resolver and the handler use to gate ACL access at Control; it
/// stays EXACT-CASE on purpose because the resolver only ever derives a lowercase `…/x.acl`
/// (`acl_for` = `format!("{resource}.acl")`), so an exact-case match is what governs access. The
/// broader [`names_control_document`] is what the create paths use to fail closed against any other
/// spelling.
pub fn is_acl_resource(iri: &str) -> bool {
    iri.ends_with(ACL_SUFFIX)
}

/// Whether the path of `iri` names an access-control document in any spelling
/// ([`is_control_document_name`]): `.acl` or `.acr`, in any case or percent-encoding, a container of
/// that name included.
///
/// This is the create-side guard, NOT the access-side predicate ([`is_acl_resource`]). `.meta` is not
/// covered: `ldp::target::parse_target` refuses the linkset records of that name for every method.
pub fn names_control_document(iri: &str) -> bool {
    // A host is not a name: `https://pod.acl/` is no control document.
    let path = match iri.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
        None => iri,
    };
    is_control_document_name(path)
}

/// The mode a write that can create `target` requires, given the `mode` the operation asks for: a
/// name that reads as an access-control document in any spelling takes [`AccessMode::Control`].
/// Decided on the name alone, so a create and an overwrite are refused alike.
pub fn create_mode(target: &str, mode: AccessMode) -> AccessMode {
    if names_control_document(target) {
        AccessMode::Control
    } else {
        mode
    }
}

/// Map an HTTP method + target to the single WAC [`AccessMode`] the operation requires.
///
///  - **Any operation on an `.acl` resource requires [`AccessMode::Control`]** — reading or writing
///    access rules is the `acl:Control` privilege, regardless of the HTTP method.
///  - `GET`/`HEAD`/`OPTIONS` → [`AccessMode::Read`].
///  - `POST` to a **container** → [`AccessMode::Append`] (adding a member is appending; `Write`
///    subsumes `Append`, so a writer also satisfies it). `POST` to a non-container → `Write` (the
///    handler rejects it on other grounds anyway).
///  - `PUT`/`PATCH` → [`AccessMode::Write`], or [`AccessMode::Control`] where the name reads as an
///    access-control document in any spelling ([`create_mode`]).
///  - `DELETE` (and anything else that mutates) → [`AccessMode::Write`].
///
/// `is_container` is whether the target IRI names a container (trailing slash); it only affects POST.
pub fn mode_for_operation(method: &str, target: &str, is_container: bool) -> AccessMode {
    if is_acl_resource(target) {
        return AccessMode::Control;
    }
    match method {
        "GET" | "HEAD" | "OPTIONS" => AccessMode::Read,
        "POST" => {
            if is_container {
                AccessMode::Append
            } else {
                AccessMode::Write
            }
        }
        "PUT" | "PATCH" => create_mode(target, AccessMode::Write),
        // DELETE and any other mutating verb.
        _ => AccessMode::Write,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acl_iris_round_trip() {
        for m in [
            AccessMode::Read,
            AccessMode::Write,
            AccessMode::Append,
            AccessMode::Control,
        ] {
            assert_eq!(AccessMode::from_acl_iri(m.acl_iri()), Some(m));
        }
        assert_eq!(AccessMode::from_acl_iri("http://example.org/Other"), None);
    }

    #[test]
    fn is_acl_resource_matches_dot_acl() {
        assert!(is_acl_resource("https://pod.example/a/b.acl"));
        assert!(is_acl_resource("https://pod.example/a/.acl"));
        assert!(!is_acl_resource("https://pod.example/a/b"));
        assert!(!is_acl_resource("https://pod.example/a/"));
    }

    #[test]
    fn control_documents_are_named_by_the_path_alone() {
        for iri in [
            "https://pod.example/a/secret.acl",
            "https://pod.example/.ACR",
            "https://pod.example/a/secret%252Eacl/",
        ] {
            assert!(names_control_document(iri), "{iri}");
        }
        for iri in [
            "https://pod.acl",
            "https://pod.acl/",
            "https://pod.acl/note",
            "https://pod.example/x.acl/child",
            "https://pod.example/a/secret.meta",
        ] {
            assert!(!names_control_document(iri), "{iri}");
        }
    }

    #[test]
    fn a_write_that_can_create_a_control_document_requires_control() {
        for target in [
            "https://pod.example/a/secret.acr",
            "https://pod.example/a/secret.ACL",
            "https://pod.example/a/secret%2Eacl",
            "https://pod.example/a/secret.acl/",
        ] {
            for method in ["PUT", "PATCH"] {
                assert_eq!(
                    mode_for_operation(method, target, false),
                    AccessMode::Control,
                    "{method} {target}"
                );
            }
            // Only `.acl` itself governs access, so what is stored under the other names is read
            // and deleted like any resource.
            assert_eq!(mode_for_operation("GET", target, false), AccessMode::Read);
            assert_eq!(
                mode_for_operation("DELETE", target, false),
                AccessMode::Write
            );
        }
    }

    #[test]
    fn reading_an_acl_requires_control_regardless_of_method() {
        let acl = "https://pod.example/a/.acl";
        assert_eq!(mode_for_operation("GET", acl, false), AccessMode::Control);
        assert_eq!(mode_for_operation("HEAD", acl, false), AccessMode::Control);
        assert_eq!(mode_for_operation("PUT", acl, false), AccessMode::Control);
        assert_eq!(
            mode_for_operation("DELETE", acl, false),
            AccessMode::Control
        );
        assert_eq!(mode_for_operation("PATCH", acl, false), AccessMode::Control);
    }

    #[test]
    fn read_methods_require_read() {
        let r = "https://pod.example/a/b";
        assert_eq!(mode_for_operation("GET", r, false), AccessMode::Read);
        assert_eq!(mode_for_operation("HEAD", r, false), AccessMode::Read);
        assert_eq!(mode_for_operation("OPTIONS", r, false), AccessMode::Read);
    }

    #[test]
    fn post_to_container_is_append_else_write() {
        let c = "https://pod.example/a/";
        let r = "https://pod.example/a/b";
        assert_eq!(mode_for_operation("POST", c, true), AccessMode::Append);
        assert_eq!(mode_for_operation("POST", r, false), AccessMode::Write);
    }

    #[test]
    fn mutating_methods_require_write() {
        let r = "https://pod.example/a/b";
        assert_eq!(mode_for_operation("PUT", r, false), AccessMode::Write);
        assert_eq!(mode_for_operation("PATCH", r, false), AccessMode::Write);
        assert_eq!(mode_for_operation("DELETE", r, false), AccessMode::Write);
    }
}
