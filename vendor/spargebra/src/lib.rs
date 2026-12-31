#![cfg_attr(doc, doc = include_str!("../README.md"))]
#![doc(test(attr(deny(warnings))))]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc(html_favicon_url = "https://raw.githubusercontent.com/oxigraph/oxigraph/main/logo.svg")]
#![doc(html_logo_url = "https://raw.githubusercontent.com/oxigraph/oxigraph/main/logo.svg")]

pub mod algebra;
mod built_in;
mod iri_resolution;
mod parser;
mod query;
pub mod term;
mod update;

pub use iri_resolution::resolve_iri_reference;
pub use parser::{SparqlParser, SparqlSyntaxError};
pub use query::*;
pub use update::*;
