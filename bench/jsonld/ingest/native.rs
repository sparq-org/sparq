//! Temporary replacement for the parser import in the measurement copy of sparq-core.
use sparq_jsonld::{to_rdf::to_rdf, Json, JsonLdOptions, NoopLoader};
use std::io::Read;

#[path = "quad.rs"]
mod quad;

#[derive(Default)]
pub(super) struct JsonLdParser(JsonLdOptions);

impl JsonLdParser {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn with_base_iri(mut self, base: &str) -> Result<Self, String> {
        self.0.base = Some(
            oxrdf::NamedNode::new(base)
                .map_err(|e| e.to_string())?
                .into_string(),
        );
        Ok(self)
    }

    pub(super) fn for_slice(
        self,
        bytes: &[u8],
    ) -> impl Iterator<Item = Result<oxrdf::Quad, String>> {
        self.parse(std::str::from_utf8(bytes).map_err(|e| e.to_string()))
    }

    pub(super) fn for_reader(
        self,
        mut reader: impl Read,
    ) -> impl Iterator<Item = Result<oxrdf::Quad, String>> {
        let mut text = String::new();
        self.parse(
            reader
                .read_to_string(&mut text)
                .map(|_| text.as_str())
                .map_err(|e| e.to_string()),
        )
    }

    fn parse(
        self,
        text: Result<&str, String>,
    ) -> impl Iterator<Item = Result<oxrdf::Quad, String>> {
        let result = text
            .and_then(|s| Json::parse(s).map_err(|e| e.to_string()))
            .and_then(|j| to_rdf(&j, &self.0, &NoopLoader).map_err(|e| e.to_string()));
        let (quads, error) = match result {
            Ok(quads) => (quads, None),
            Err(e) => (Vec::new(), Some(Err(e))),
        };
        error.into_iter().chain(
            quads
                .into_iter()
                .map(|q| quad::as_ox_quad(q).map_err(|e| e.to_string())),
        )
    }
}
