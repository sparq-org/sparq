#![forbid(unsafe_code)]
//! Which resource names are access-control documents (`.acl`, `.acr`), in every spelling.
//!
//! One rule for the create guards of `sparq-solid` and the LWS server, with no dependencies, so
//! the server's wasm build can use it without the RDF engine.

use std::borrow::Cow;

/// The access-control document suffixes: WAC and ACP.
const CONTROL_SUFFIXES: [&str; 2] = [".acl", ".acr"];

/// How many percent-decoding rounds [`is_control_document_name`] will unwrap before it
/// gives up and refuses. A legitimate child name is at a fixpoint within one round; a
/// name still decoding after this many is a deliberately obfuscated one, and refusing it
/// is the fail-closed direction.
pub const DECODE_ROUNDS: usize = 8;

/// Whether `name`, a child name (or a path ending in one) that a create request would
/// mint, names an access-control document (`.acl` / `.acr`).
///
/// Creating a child of a container requires only `acl:Append`, but an access-control
/// document is governed by `acl:Control`, so a create guard must look at the NAME as well
/// as the mode: a child-minting create refuses these names, and a create at a
/// client-chosen name requires `acl:Control` for them.
///
/// # What it matches
///
/// The check is deliberately BROADER than the exact-case suffix an ACL resolver derives:
///
/// - case variants: `secret.ACL`, `secret.Acl`;
/// - a container child and other trailing slashes or dots: `secret.acl/`, `secret.acl.`;
/// - the bare own-ACL name: `.acl`, `.acr`;
/// - percent-encoded spellings: `secret%2Eacl`, `secret.ac%6C`, and a name that only
///   reveals the suffix after several decoding rounds. Each round re-extracts the final
///   path segment, so a smuggled `%2F` cannot hide the suffix behind a slash either.
///
/// It does NOT match a `.acl` appearing only MID-path (`x.acl/child` names `child`), nor
/// a name that merely contains `acl` (`aclremap`).
///
/// # Scope: `.acl`/`.acr` only, deliberately
///
/// These are the suffixes ACL discovery consults. `.meta` and friends are not load-bearing
/// for it. **Forward invariant:** if another auxiliary ever becomes load-bearing for
/// discovery, it must be added HERE (the discovery side and the create side must name the
/// same set).
///
/// Pass a name or a path, not an absolute IRI that may have no path: a host is not a name.
///
/// # Examples
///
/// ```
/// use sparq_control_name::is_control_document_name;
///
/// assert!(is_control_document_name("secret.acl"));
/// assert!(is_control_document_name("secret.ACL"));   // case variant
/// assert!(is_control_document_name("secret.acl/"));  // container child
/// assert!(is_control_document_name(".acl"));         // a container's own ACL
/// assert!(is_control_document_name("secret%2Eacl")); // percent-encoded dot
/// assert!(is_control_document_name("policy.acr"));   // the ACP spelling
///
/// assert!(!is_control_document_name("note.ttl"));
/// assert!(!is_control_document_name("aclremap"));
/// ```
pub fn is_control_document_name(name: &str) -> bool {
    let mut form = Cow::Borrowed(name);
    for _ in 0..DECODE_ROUNDS {
        if has_control_suffix(&form) {
            return true;
        }
        match percent_decode_once(&form) {
            // The name changed: re-check the decoded spelling.
            Some(next) => form = Cow::Owned(next),
            // A fixpoint with no match: the name is genuinely not a control document.
            None => return false,
        }
    }
    // Still decoding after the bound: obfuscated past any legitimate use, so refuse.
    true
}

/// Whether the FINAL path segment of `s` ends in a control suffix, matched
/// case-insensitively. Trailing slashes are stripped first, so a CONTAINER child
/// (`secret.acl/`) is caught, then the leaf segment's trailing dots; only the leaf segment is
/// examined, so a mid-path `.acl` cannot false-positive.
fn has_control_suffix(s: &str) -> bool {
    let trimmed = s.trim_end_matches('/');
    let segment = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let name = segment.trim_end_matches('.').as_bytes();
    CONTROL_SUFFIXES.iter().any(|suffix| {
        name.len() >= suffix.len()
            && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
    })
}

/// One round of RFC 3986 percent-decoding. `None` when nothing decoded (a fixpoint), so
/// the caller can stop. Invalid escapes are left verbatim rather than rejected: this is
/// a normaliser for REFUSAL predicates, so the only effect of decoding more is refusing
/// more.
///
/// Decoding is UTF-8-lossy: a non-UTF-8 byte sequence becomes U+FFFD, which cannot end in
/// `.acl`/`.acr` any more than the bytes could, and cannot mask a suffix that follows it.
pub fn percent_decode_once(s: &str) -> Option<String> {
    if !s.contains('%') {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut decoded_any = false;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                decoded_any = true;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    if !decoded_any {
        return None;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_document_names_are_refused_in_every_spelling() {
        // Exact-case, the two suffixes the resolver consults.
        assert!(is_control_document_name("secret.acl"));
        assert!(is_control_document_name("policy.acr"));
        // A container's OWN control document (the bare suffix as the whole name).
        assert!(is_control_document_name(".acl"));
        assert!(is_control_document_name(".acr"));
        // Case variants.
        assert!(is_control_document_name("secret.ACL"));
        assert!(is_control_document_name("secret.Acl"));
        assert!(is_control_document_name("secret.AcR"));
        // A CONTAINER child minted from the slug (one trailing slash).
        assert!(is_control_document_name("secret.acl/"));
        assert!(is_control_document_name("secret.ACL/"));
        // Other trailing slashes and dots, as sent and encoded.
        assert!(is_control_document_name("secret.acl//"));
        assert!(is_control_document_name("secret.acl."));
        assert!(is_control_document_name("secret.acr%2E%2F"));
        // Percent-encoded spellings: the dot, the suffix letters, and a smuggled slash
        // that would otherwise hide the suffix behind a path separator.
        assert!(is_control_document_name("secret%2Eacl"));
        assert!(is_control_document_name("secret%2eacl"));
        assert!(is_control_document_name("secret.ac%6C"));
        assert!(is_control_document_name("secret%2Facl%2Ex.acl"));
        assert!(is_control_document_name("secret.acl%2F"));
        // Double-encoded — unwrapped over successive rounds.
        assert!(is_control_document_name("secret%252Eacl"));
    }

    #[test]
    fn benign_names_are_not_refused() {
        assert!(!is_control_document_name("note.ttl"));
        assert!(!is_control_document_name("note1"));
        assert!(!is_control_document_name("photo.jpg"));
        assert!(!is_control_document_name("child/"));
        // Merely CONTAINING "acl" is not the suffix.
        assert!(!is_control_document_name("aclremap"));
        assert!(!is_control_document_name("acl"));
        assert!(!is_control_document_name("myacl"));
        // A `.acl` only MID-path: the leaf segment (`child`) is what gets minted.
        assert!(!is_control_document_name("x.acl/child"));
        assert!(!is_control_document_name("x.acl/..."));
        // `.meta` is not load-bearing for discovery, so it is not guarded.
        assert!(!is_control_document_name("secret.meta"));
    }

    #[test]
    fn a_name_that_never_stops_decoding_is_refused() {
        // Nine rounds of encoding outlasts the eight-round bound; the fail-closed branch
        // refuses rather than giving up and allowing. Built by re-encoding `%` each round.
        let mut name = String::from("secret.acl");
        for _ in 0..DECODE_ROUNDS + 1 {
            name = name.replace('%', "%25").replace('.', "%2E");
        }
        assert!(
            is_control_document_name(&name),
            "a name still decoding past the bound must be refused, not allowed"
        );
    }

    #[test]
    fn percent_decode_once_reports_its_fixpoint() {
        // No `%` at all, and a `%` that is not a valid escape, are both fixpoints.
        assert_eq!(percent_decode_once("plain"), None);
        assert_eq!(percent_decode_once("100%"), None);
        assert_eq!(percent_decode_once("%zz"), None);
        // A valid escape decodes exactly once, leaving the rest verbatim.
        assert_eq!(percent_decode_once("a%2Fb").as_deref(), Some("a/b"));
        assert_eq!(percent_decode_once("%252E").as_deref(), Some("%2E"));
    }
}
