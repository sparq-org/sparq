use std::collections::{BTreeMap, BTreeSet};

use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine as _,
};
use chrono::{DateTime, FixedOffset};
use oxrdf::NamedNode;
use serde_json::Value;
use sha2::{Digest as _, Sha256, Sha384, Sha512};
use tiny_keccak::{Hasher as _, Sha3};

use super::{ApiError, OfflineContexts};

pub(super) const V2: &str = "https://www.w3.org/ns/credentials/v2";
pub(super) const V1: &str = "https://www.w3.org/2018/credentials/v1";

pub(super) fn require(ok: bool, message: &str) -> Result<(), ApiError> {
    if ok {
        Ok(())
    } else {
        Err(ApiError::new(message))
    }
}

pub(super) fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str, ApiError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(format!("{field} must be a string")))
}

fn one_or_many(value: &Value) -> &[Value] {
    match value {
        Value::Array(values) => values,
        value => std::slice::from_ref(value),
    }
}

pub(super) fn domains(value: &Value) -> Result<BTreeSet<&str>, ApiError> {
    const MESSAGE: &str = "domain must be a string or a nonempty set of strings";
    let values = one_or_many(value);
    require(!values.is_empty(), MESSAGE)?;
    values
        .iter()
        .map(|value| value.as_str().ok_or_else(|| ApiError::new(MESSAGE)))
        .collect()
}

fn iri(value: &Value) -> Result<(), ApiError> {
    require(
        value.as_str().is_some_and(|s| NamedNode::new(s).is_ok()),
        "identifier must be a single absolute IRI",
    )
}

pub(super) fn objects(value: &Value) -> Result<Vec<&Value>, ApiError> {
    let values = match value.as_array() {
        Some(values) => values.iter().collect::<Vec<_>>(),
        None => vec![value],
    };
    require(
        !values.is_empty() && values.iter().all(|v| v.is_object()),
        "expected one or more objects",
    )?;
    Ok(values)
}

fn types(value: &Value) -> Result<Vec<&str>, ApiError> {
    let values = value
        .as_array()
        .map_or_else(|| vec![value], |a| a.iter().collect());
    require(!values.is_empty(), "type must not be empty")?;
    values
        .into_iter()
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::new("type must contain strings"))
        })
        .collect()
}

// The core proof validator implements XSD 1.1 calendar and timezone rules. Add the
// dateTimeStamp timezone requirement and use chrono only for temporal comparison.
pub(super) fn timestamp(value: &str) -> Result<DateTime<FixedOffset>, ApiError> {
    let config = crate::ProofConfig::new("urn:vc-api:timestamp").with_created(value);
    config
        .validate()
        .map_err(|_| ApiError::new("invalid dateTimeStamp"))?;
    DateTime::parse_from_rfc3339(value)
        .map_err(|_| ApiError::new("dateTimeStamp requires a timezone and a supported year"))
}

fn document(vc: &Value, cache: &OfflineContexts, kind: &str) -> Result<(), ApiError> {
    require(vc.is_object(), "document must be an object")?;
    let contexts = vc
        .get("@context")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::new("@context must be an ordered set"))?;
    require(
        matches!(contexts.first().and_then(Value::as_str), Some(V2 | V1)),
        "first context must be the VC v2 or v1 context",
    )?;
    let mut urls = BTreeSet::new();
    for context in contexts {
        require(
            context.is_object() || context.is_string(),
            "invalid @context item",
        )?;
        if let Some(url) = context.as_str() {
            require(urls.insert(url), "duplicate context URL")?;
            cache.bytes(url)?;
        }
    }
    require(
        types(&vc["type"])?.contains(&kind),
        &format!("type must include {kind}"),
    )?;
    if let Some(id) = vc.get("id") {
        iri(id)?;
    }
    Ok(())
}

pub(super) fn presentation(vp: &Value, cache: &OfflineContexts) -> Result<(), ApiError> {
    document(vp, cache, "VerifiablePresentation")?;
    if let Some(holder) = vp.get("holder") {
        iri(if holder.is_object() {
            &holder["id"]
        } else {
            holder
        })?;
    }
    if let Some(credentials) = vp.get("verifiableCredential") {
        require(
            objects(credentials)?.len() <= 32,
            "presentation exceeds 32 credentials",
        )?;
    }
    Ok(())
}

pub(super) fn validate(vc: &Value, cache: &OfflineContexts) -> Result<(), ApiError> {
    document(vc, cache, "VerifiableCredential")?;
    let contexts = vc["@context"].as_array().expect("validated contexts");
    let issuer = vc
        .get("issuer")
        .ok_or_else(|| ApiError::new("issuer is required"))?;
    if issuer.is_object() {
        iri(&issuer["id"])?;
    } else {
        iri(issuer)?;
    }
    let subjects = objects(
        vc.get("credentialSubject")
            .ok_or_else(|| ApiError::new("credentialSubject is required"))?,
    )?;
    for subject in subjects {
        require(
            subject.as_object().is_some_and(|v| !v.is_empty()),
            "credentialSubject must contain a claim",
        )?;
        if let Some(id) = subject.get("id") {
            iri(id)?;
        }
    }
    for field in [
        "credentialStatus",
        "termsOfUse",
        "evidence",
        "refreshService",
        "credentialSchema",
    ] {
        if let Some(value) = vc.get(field) {
            for item in objects(value)? {
                types(&item["type"])?;
                if let Some(id) = item.get("id") {
                    iri(id)?;
                }
                if field == "credentialSchema" {
                    iri(&item["id"])?;
                }
            }
        }
    }
    for node in [vc, issuer] {
        for field in ["name", "description"] {
            if let Some(value) = node.get(field) {
                language_values(value)?;
            }
        }
    }
    let mut dates = Vec::new();
    for field in if contexts[0] == V2 {
        ["validFrom", "validUntil"]
    } else {
        ["issuanceDate", "expirationDate"]
    } {
        dates.push(
            vc.get(field)
                .map(|_| string(vc, field).and_then(timestamp))
                .transpose()?,
        );
    }
    if let (Some(from), Some(until)) = (dates[0], dates[1]) {
        require(from <= until, "validUntil precedes validFrom")?;
    }
    if let Some(resources) = vc.get("relatedResource") {
        let mut ids = BTreeSet::new();
        for resource in objects(resources)? {
            iri(&resource["id"])?;
            let id = string(resource, "id")?;
            require(ids.insert(id), "duplicate relatedResource id")?;
            require(
                resource.get("digestSRI").is_some() || resource.get("digestMultibase").is_some(),
                "relatedResource requires a digest",
            )?;
            if let Some(value) = resource.get("mediaType") {
                require(
                    value.as_str().is_some_and(|s| !s.is_empty()),
                    "relatedResource mediaType must be a string",
                )?;
            }
            let held = cache.held_bytes(id);
            let mut expected = BTreeMap::new();
            for field in ["digestSRI", "digestMultibase"] {
                let Some(values) = resource.get(field) else {
                    continue;
                };
                let values = one_or_many(values);
                if values.is_empty() {
                    return Err(ApiError::new(format!("invalid relatedResource {field}")));
                }
                for value in values {
                    let (hash, digest) = value
                        .as_str()
                        .and_then(if field == "digestSRI" {
                            decode_sri
                        } else {
                            decode_multibase
                        })
                        .ok_or_else(|| ApiError::new(format!("invalid relatedResource {field}")))?;
                    if let Some(held) = held {
                        let actual = expected
                            .entry(hash)
                            .or_insert_with(|| hash.digest(held.as_bytes()));
                        if digest != *actual {
                            return Err(ApiError::new(format!(
                                "relatedResource {field} mismatch for held resource"
                            )));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum ResourceHash {
    Sha256,
    Sha384,
    Sha512,
    Sha3_256,
    Sha3_384,
}

impl ResourceHash {
    fn size(self) -> usize {
        match self {
            Self::Sha256 | Self::Sha3_256 => 32,
            Self::Sha384 | Self::Sha3_384 => 48,
            Self::Sha512 => 64,
        }
    }

    fn digest(self, bytes: &[u8]) -> Vec<u8> {
        let mut sha3 = match self {
            Self::Sha256 => return Sha256::digest(bytes).to_vec(),
            Self::Sha384 => return Sha384::digest(bytes).to_vec(),
            Self::Sha512 => return Sha512::digest(bytes).to_vec(),
            Self::Sha3_256 => Sha3::v256(),
            Self::Sha3_384 => Sha3::v384(),
        };
        let mut digest = vec![0; self.size()];
        sha3.update(bytes);
        sha3.finalize(&mut digest);
        digest
    }
}

fn decode_sri(value: &str) -> Option<(ResourceHash, Vec<u8>)> {
    let (algorithm, digest) = value.split_once('-')?;
    let hash = match algorithm {
        name if name.eq_ignore_ascii_case("sha256") => ResourceHash::Sha256,
        name if name.eq_ignore_ascii_case("sha384") => ResourceHash::Sha384,
        name if name.eq_ignore_ascii_case("sha512") => ResourceHash::Sha512,
        _ => return None,
    };
    if digest.len() > hash.size().div_ceil(3) * 4 {
        return None;
    }
    let engine = match (digest.contains(['-', '_']), digest.ends_with('=')) {
        (true, true) => URL_SAFE,
        (true, false) => URL_SAFE_NO_PAD,
        (false, true) => STANDARD,
        (false, false) => STANDARD_NO_PAD,
    };
    let digest = engine.decode(digest).ok()?;
    (digest.len() == hash.size()).then_some((hash, digest))
}

fn decode_multibase(value: &str) -> Option<(ResourceHash, Vec<u8>)> {
    let digest = if let Some(encoded) = value.strip_prefix('u') {
        // Up to 66 multihash bytes, encoded as unpadded base64url.
        if encoded.len() > 88 {
            return None;
        }
        let digest = URL_SAFE_NO_PAD.decode(encoded).ok()?;
        // The pinned VC Data Model suite also uses a bare SHA-256 digest.
        if digest.len() == ResourceHash::Sha256.size() {
            return Some((ResourceHash::Sha256, digest));
        }
        digest
    } else {
        let encoded = value.strip_prefix('z')?;
        // A 66-byte multihash takes at most 91 base58btc digits.
        if encoded.len() > 91 {
            return None;
        }
        bs58::decode(encoded).into_vec().ok()?
    };
    // These multihash algorithm codes and digest sizes are single-byte varints.
    let [algorithm, size, bytes @ ..] = digest.as_slice() else {
        return None;
    };
    let hash = match algorithm {
        0x12 => ResourceHash::Sha256,
        0x20 => ResourceHash::Sha384,
        0x13 => ResourceHash::Sha512,
        0x16 => ResourceHash::Sha3_256,
        0x15 => ResourceHash::Sha3_384,
        _ => return None,
    };
    (*size as usize == hash.size() && bytes.len() == hash.size()).then(|| (hash, bytes.to_vec()))
}

fn language_values(value: &Value) -> Result<(), ApiError> {
    let values = value
        .as_array()
        .map_or_else(|| vec![value], |a| a.iter().collect());
    require(!values.is_empty(), "language value set must not be empty")?;
    for value in values {
        if value.is_string() {
            continue;
        }
        let object = value
            .as_object()
            .ok_or_else(|| ApiError::new("invalid language value"))?;
        require(
            object
                .keys()
                .all(|k| matches!(k.as_str(), "@value" | "@language" | "@direction"))
                && value["@value"].is_string(),
            "invalid language value object",
        )?;
        if let Some(language) = value.get("@language") {
            require(
                language.as_str().is_some_and(|s| !s.is_empty()),
                "invalid language",
            )?;
        }
        if let Some(direction) = value.get("@direction") {
            require(
                matches!(direction.as_str(), Some("ltr" | "rtl")),
                "invalid direction",
            )?;
        }
    }
    Ok(())
}

pub(super) fn expanded_types(value: &Value) -> Result<(), ApiError> {
    match value {
        Value::Object(object) => {
            if let Some(value) = object.get("@type") {
                for term in types(value)? {
                    iri(&Value::String(term.into()))?;
                }
            }
            for child in object.values() {
                expanded_types(child)?;
            }
        }
        Value::Array(values) => {
            for child in values {
                expanded_types(child)?;
            }
        }
        _ => (),
    }
    Ok(())
}
