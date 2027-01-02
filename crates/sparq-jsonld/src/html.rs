//! JSON-LD 1.1 API HTML Content Algorithms, using HTML5 script-data tokenization.

mod dom;

use crate::context::iri::resolve_iri;
use crate::{Json, JsonLdError, JsonLdErrorCode as E};

#[derive(Default)]
struct Contents {
    base: Option<String>,
    scripts: Vec<Script>,
    current: Option<usize>,
    // The first matching id matters even if it is on a non-script element.
    ids: Vec<(String, Option<usize>)>,
}

/// A `script` element: the value of its `type`, and its text.
struct Script {
    media: Option<String>,
    text: String,
}

impl Script {
    fn is_json_ld(&self) -> bool {
        let media = self.media.as_deref().unwrap_or("");
        let media = media.split(';').next().unwrap_or("").trim();
        media.eq_ignore_ascii_case("application/ld+json")
    }

    /// Whether the `profile` parameter of its media type names `profile`. It can name several.
    fn has_profile(&self, profile: &str) -> bool {
        let Some(media) = self.media.as_deref() else {
            return false;
        };
        // A quoted parameter can contain semicolons in IRIs and backslash-escaped quotes.
        let mut quoted = false;
        let mut escaped = false;
        let parameters = media.split(|c| {
            if escaped {
                escaped = false;
            } else if quoted && c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = !quoted;
            }
            c == ';' && !quoted
        });
        parameters
            .skip(1)
            .filter_map(|parameter| parameter.split_once('='))
            .any(|(name, value)| {
                let mut iris = value.trim().trim_matches('"').split_ascii_whitespace();
                name.trim().eq_ignore_ascii_case("profile") && iris.any(|iri| iri == profile)
            })
    }
}

/// What to read from a page.
pub(crate) struct Page<'a> {
    /// The URL that was asked for. Its fragment names a script.
    pub(crate) url: &'a str,
    pub(crate) document_url: &'a str,
    /// Without a fragment, the first script with this profile is read if there is one.
    pub(crate) profile: Option<&'a str>,
    /// Otherwise all scripts are, or only the first.
    pub(crate) all: bool,
}

impl Page<'_> {
    pub(crate) fn extract(&self, text: &str) -> Result<(Json, String), JsonLdError> {
        self.read(dom::contents(text))
    }

    pub(crate) fn extract_xml(&self, text: &str) -> Result<(Json, String), JsonLdError> {
        self.read(xml_contents(text)?)
    }

    fn read(&self, doc: Contents) -> Result<(Json, String), JsonLdError> {
        // HTML ignores white space around a URL.
        let href = doc.base.as_deref().map(|b| b.trim_matches(|c| c <= ' '));
        let base = href.map_or_else(
            || self.document_url.to_string(),
            |b| resolve_iri(self.document_url, b),
        );
        let failed = || JsonLdError::new(E::LoadingDocumentFailed);
        let parse = |script: &Script| {
            Json::parse(&script.text)
                .map_err(|e| JsonLdError::with_detail(E::InvalidScriptElement, e.to_string()))
        };
        if let Some((_, fragment)) = self.url.split_once('#') {
            let fragment = decode_fragment(fragment);
            let target = doc.ids.iter().find(|(id, _)| *id == fragment);
            let script = target.and_then(|(_, index)| doc.scripts.get((*index)?));
            let script = script
                .filter(|script| script.is_json_ld())
                .ok_or_else(failed)?;
            return Ok((parse(script)?, base));
        }
        let mut scripts = doc.scripts.iter().filter(|script| script.is_json_ld());
        let wanted = self
            .profile
            .and_then(|profile| scripts.clone().find(|script| script.has_profile(profile)));
        if wanted.is_some() || !self.all {
            let script = wanted.or_else(|| scripts.next()).ok_or_else(failed)?;
            return Ok((parse(script)?, base));
        }
        let mut result = Vec::new();
        for script in scripts {
            match parse(script)? {
                Json::Arr(items) => result.extend(items),
                value => result.push(value),
            }
        }
        Ok((Json::Arr(result), base))
    }
}

fn xml_contents(text: &str) -> Result<Contents, JsonLdError> {
    use quick_xml::events::Event;
    use quick_xml::name::ResolveResult;
    let error = |e: String| JsonLdError::with_detail(E::LoadingDocumentFailed, e);
    let mut reader = quick_xml::NsReader::from_str(text);
    let mut doc = Contents::default();
    loop {
        let (namespace, event) = reader
            .read_resolved_event()
            .map_err(|e| error(e.to_string()))?;
        let html = matches!(namespace, ResolveResult::Unbound)
            || matches!(namespace, ResolveResult::Bound(ns) if ns.as_ref() == b"http://www.w3.org/1999/xhtml");
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let mut id = None;
                let mut media = None;
                let mut href = None;
                for attr in tag.attributes() {
                    let attr = attr.map_err(|e| error(e.to_string()))?;
                    let value = attr
                        .decoded_and_normalized_value(
                            quick_xml::XmlVersion::Implicit1_0,
                            reader.decoder(),
                        )
                        .map_err(|e| error(e.to_string()))?
                        .into_owned();
                    match attr.key.as_ref() {
                        b"id" => id = Some(value),
                        b"type" => media = Some(value),
                        b"href" => href = Some(value),
                        _ => {}
                    }
                }
                let script = html && tag.local_name().as_ref() == b"script";
                let index = script.then_some(doc.scripts.len());
                if let Some(id) = id {
                    doc.ids.push((id, index));
                }
                if html && tag.local_name().as_ref() == b"base" && doc.base.is_none() {
                    doc.base = href;
                }
                if script {
                    doc.scripts.push(Script {
                        media,
                        text: String::new(),
                    });
                    if matches!(event, Event::Start(_)) {
                        doc.current = index;
                    }
                }
            }
            Event::End(tag) if html && tag.local_name().as_ref() == b"script" => doc.current = None,
            Event::Text(text) => {
                if let Some(index) = doc.current {
                    doc.scripts[index].text.push_str(
                        &text
                            .xml_content(quick_xml::XmlVersion::Implicit1_0)
                            .map_err(|e| error(e.to_string()))?,
                    );
                }
            }
            Event::CData(text) => {
                if let Some(index) = doc.current {
                    doc.scripts[index].text.push_str(
                        &text
                            .xml_content(quick_xml::XmlVersion::Implicit1_0)
                            .map_err(|e| error(e.to_string()))?,
                    );
                }
            }
            Event::GeneralRef(reference) => {
                if let Some(index) = doc.current {
                    if let Some(ch) = reference
                        .resolve_char_ref()
                        .map_err(|e| error(e.to_string()))?
                    {
                        doc.scripts[index].text.push(ch);
                    } else {
                        let name = reference.decode().map_err(|e| error(e.to_string()))?;
                        let value = quick_xml::escape::resolve_xml_entity(&name)
                            .ok_or_else(|| error("unknown XML entity".into()))?;
                        doc.scripts[index].text.push_str(value);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(doc)
}

fn decode_fragment(fragment: &str) -> String {
    let mut bytes = Vec::new();
    let mut source = fragment.as_bytes().iter().copied();
    while let Some(b) = source.next() {
        if b == b'%' {
            let mut look = source.clone();
            if let (Some(h), Some(l)) = (look.next(), look.next()) {
                if let (Some(h), Some(l)) = ((h as char).to_digit(16), (l as char).to_digit(16)) {
                    bytes.push((h * 16 + l) as u8);
                    source = look;
                    continue;
                }
            }
        }
        bytes.push(b);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
