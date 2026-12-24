//! The JSON-LD options of `dump`: `--context`, `--frame`, `--jsonld-base`, `--rdf-direction`
//! and `--allow-remote-contexts`, and the out-formats that run the JSON-LD processor.

use sparq_core::Graph;
use sparq_engine::serialize::{
    self, DocumentLoader, JsonLdDocument, JsonLdOptions, JsonLdPrettyOptions, JsonLdValue,
    NoopLoader, RdfDirection,
};

/// Exits 2 (usage error) with `message`.
fn usage(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(2);
}

/// What an out-format needs from the JSON-LD processor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Expanded,
    Flattened,
    Compact,
    Framed,
}

/// The processor form of `out_fmt` and whether it is indented; `None` for the other
/// out-formats, the prefix-only `jsonld-compacted` among them.
fn form(out_fmt: &str) -> Option<(Form, bool)> {
    Some(match out_fmt {
        "jsonld" | "json-ld" | "jsonld-expanded" => (Form::Expanded, false),
        "jsonld-pretty" | "json-ld-pretty" | "jsonld-pretty-expanded" => (Form::Expanded, true),
        "jsonld-flattened" => (Form::Flattened, false),
        "jsonld-pretty-flattened" => (Form::Flattened, true),
        "jsonld-compact" | "json-ld-compact" => (Form::Compact, false),
        "jsonld-compact-pretty" | "json-ld-compact-pretty" => (Form::Compact, true),
        "jsonld-framed" | "json-ld-framed" => (Form::Framed, false),
        "jsonld-framed-pretty" | "json-ld-framed-pretty" => (Form::Framed, true),
        _ => return None,
    })
}

/// The parsed options that follow `dump`'s three positional arguments.
#[derive(Default)]
pub struct DumpOptions<'a> {
    context: Option<&'a str>,
    frame: Option<&'a str>,
    base: Option<&'a str>,
    rdf_direction: RdfDirection,
    remote_hosts: Option<&'a str>,
}

impl<'a> DumpOptions<'a> {
    /// Parses `args` (everything after the out-format). An unknown option, a missing or bad
    /// value, or an option the formats cannot use exits 2, before any input is read.
    pub fn parse(args: &'a [String], in_fmt: &str, out_fmt: &str) -> Self {
        let mut o = DumpOptions::default();
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let mut value = |what: &str| match args.next() {
                Some(v) => v.as_str(),
                None => usage(&format!("{flag} needs a value ({what})")),
            };
            match flag.as_str() {
                "--context" => o.context = Some(value("a JSON-LD @context file")),
                "--frame" => o.frame = Some(value("a JSON-LD frame file")),
                "--jsonld-base" => {
                    let base = value("an absolute IRI");
                    if let Err(e) = oxrdf::NamedNode::new(base) {
                        usage(&format!("--jsonld-base '{base}' is not an absolute IRI: {e}"));
                    }
                    o.base = Some(base);
                }
                "--rdf-direction" => {
                    o.rdf_direction = match value("i18n-datatype | compound-literal") {
                        "i18n-datatype" => RdfDirection::I18nDatatype,
                        "compound-literal" => RdfDirection::CompoundLiteral,
                        other => usage(&format!(
                            "unknown --rdf-direction '{other}' (known: i18n-datatype | compound-literal)"
                        )),
                    }
                }
                "--allow-remote-contexts" => {
                    let hosts = value("a comma-separated host[:port] list");
                    if cfg!(not(feature = "remote-contexts")) {
                        usage("--allow-remote-contexts is not compiled into this binary: rebuild with `cargo build -p sparq-cli --features remote-contexts`");
                    }
                    o.remote_hosts = Some(hosts);
                }
                other => usage(&format!("unknown dump option '{other}'")),
            }
        }
        o.check(in_fmt, out_fmt);
        o
    }

    /// Rejects a missing context or frame, and each option that would have no effect.
    fn check(&self, in_fmt: &str, out_fmt: &str) {
        let form = form(out_fmt).map(|(f, _)| f);
        if form == Some(Form::Compact) && self.context.is_none() {
            usage(&format!(
                "out-format '{out_fmt}' needs a `@context`: pass --context <file.jsonld>"
            ));
        }
        if form == Some(Form::Framed) && self.frame.is_none() {
            usage(&format!(
                "out-format '{out_fmt}' needs a frame: pass --frame <file.jsonld>"
            ));
        }
        let templated = matches!(form, Some(Form::Compact | Form::Framed));
        for (flag, given, used) in [
            (
                "--context",
                self.context.is_some(),
                form == Some(Form::Compact),
            ),
            ("--frame", self.frame.is_some(), form == Some(Form::Framed)),
            (
                "--rdf-direction",
                self.rdf_direction != RdfDirection::None,
                form.is_some(),
            ),
            (
                "--allow-remote-contexts",
                self.remote_hosts.is_some(),
                templated,
            ),
            (
                "--jsonld-base",
                self.base.is_some(),
                templated || is_jsonld(in_fmt),
            ),
        ] {
            if given && !used {
                usage(&format!(
                    "{flag} has no effect on a dump from '{in_fmt}' to '{out_fmt}'"
                ));
            }
        }
    }

    /// The base for resolving the relative IRIs of a JSON-LD input.
    pub fn input_base(&self, in_fmt: &str) -> Option<&'a str> {
        self.base.filter(|_| is_jsonld(in_fmt))
    }

    /// Serialises `g` if `out_fmt` runs the JSON-LD processor under these options. The
    /// expanded and flattened forms do so only for `--rdf-direction`; otherwise the direct
    /// writer keeps them. Exits 1 when a file or the processor fails.
    pub fn serialize(&self, g: &Graph, out_fmt: &str) -> Option<String> {
        let (form, pretty) = form(out_fmt)?;
        if matches!(form, Form::Expanded | Form::Flattened)
            && self.rdf_direction == RdfDirection::None
        {
            return None;
        }
        let template = match form {
            Form::Compact => self.context.map(|p| read_object(p, "context", "@context")),
            Form::Framed => self.frame.map(|p| read_object(p, "frame", "frame")),
            Form::Expanded | Form::Flattened => None,
        }
        .unwrap_or_default();
        let document = match form {
            Form::Expanded => JsonLdDocument::Expanded,
            Form::Flattened => JsonLdDocument::Flattened,
            Form::Compact => JsonLdDocument::Compacted(&template),
            Form::Framed => JsonLdDocument::Framed(&template),
        };
        let mut options = JsonLdOptions::default();
        options.base = self.base.map(str::to_string);
        options.rdf_direction = self.rdf_direction;
        let loader: Box<dyn DocumentLoader> = match self.remote_hosts {
            #[cfg(feature = "remote-contexts")]
            Some(hosts) => Box::new(remote::HttpLoader::new(hosts)),
            _ => Box::new(NoopLoader),
        };
        let out = serialize::graph_to_jsonld_document(g, document, &options, loader.as_ref())
            .unwrap_or_else(|e| {
                eprintln!("error writing {out_fmt}: {e}");
                std::process::exit(1);
            });
        Some(if pretty {
            serialize::pretty_jsonld(&out, &JsonLdPrettyOptions::default())
        } else {
            out
        })
    }
}

fn is_jsonld(in_fmt: &str) -> bool {
    matches!(in_fmt, "jsonld" | "json-ld" | "application/ld+json")
}

fn read_object(path: &str, kind: &str, what: &str) -> JsonLdValue {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("error reading {kind} file {path}: {e}");
        std::process::exit(1);
    });
    serialize::parse_context_json(&text).unwrap_or_else(|| {
        eprintln!("{kind} file {path} is not a JSON object (a JSON-LD {what})");
        std::process::exit(1);
    })
}

/// The HTTP loader behind `--allow-remote-contexts`.
#[cfg(feature = "remote-contexts")]
mod remote {
    use sparq_engine::serialize::{DocumentLoader, JsonLdError, JsonLdErrorCode, RemoteDocument};
    use sparq_engine_service::service::{allowlist_entry_permits, resolve_vetted, EgressRefusal};
    use std::time::Duration;

    /// Largest context document accepted.
    const MAX_BYTES: u64 = 16 << 20;
    const ACCEPT: &str = "application/ld+json, application/json;q=0.9";

    /// Fetches contexts over HTTP(S) from the listed hosts only. Every dialled host, a
    /// redirect's included, is checked before its name is resolved. A host listed only by a
    /// `.suffix` entry is not dialled at a private address; one listed by name is.
    pub struct HttpLoader(ureq::Agent);

    #[derive(Debug)]
    struct ListedHosts(Vec<String>);

    impl ureq::unversioned::resolver::Resolver for ListedHosts {
        fn resolve(
            &self,
            uri: &ureq::http::Uri,
            _config: &ureq::config::Config,
            _timeout: ureq::unversioned::transport::NextTimeout,
        ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
            let default_port = if uri.scheme_str() == Some("https") {
                443
            } else {
                80
            };
            let by_suffix = uri.host().is_some_and(|host| {
                let port = uri.port_u16().unwrap_or(default_port);
                self.0
                    .iter()
                    .any(|e| e.starts_with('.') && allowlist_entry_permits(e, host, port))
            });
            let by_name = |host: &str, port| {
                self.0
                    .iter()
                    .any(|e| !e.starts_with('.') && allowlist_entry_permits(e, host, port))
            };
            resolve_vetted(uri, by_name, !by_suffix, |refusal| {
                match refusal {
                EgressRefusal::PrivateOnly { host_port } => format!(
                    "{host_port} has a private address: list the host itself in --allow-remote-contexts"
                ),
                _ => format!("the host of {uri} is not in --allow-remote-contexts"),
            }
            })
        }
    }

    impl HttpLoader {
        /// `hosts` is the flag's comma-separated `host[:port]` list.
        pub fn new(hosts: &str) -> Self {
            let hosts = hosts
                .split(',')
                .map(|h| h.trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty())
                .collect();
            let config = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(30)))
                .max_redirects(5)
                .user_agent(concat!("sparq-cli/", env!("CARGO_PKG_VERSION")))
                // A proxy would resolve the destination itself, past the host check.
                .proxy(None)
                .build();
            HttpLoader(ureq::Agent::with_parts(
                config,
                ureq::unversioned::transport::DefaultConnector::new(),
                ListedHosts(hosts),
            ))
        }

        fn get(&self, url: &str) -> Result<(RemoteDocument, Option<String>), String> {
            use ureq::ResponseExt;
            let mut response = self
                .0
                .get(url)
                .header("Accept", ACCEPT)
                .call()
                .map_err(|e| e.to_string())?;
            let header = |name: &str| {
                let value = response.headers().get(name)?;
                value.to_str().ok().map(str::to_string)
            };
            let content_type = header("content-type");
            let alternates: Vec<&str> = response
                .headers()
                .get_all("link")
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect();
            let alternate = jsonld_alternate(&alternates.join(","));
            let final_url = response.get_uri().to_string();
            let body = response
                .body_mut()
                .with_config()
                .limit(MAX_BYTES)
                .read_to_string()
                .map_err(|e| e.to_string())?;
            let mut document = RemoteDocument::new(body, final_url);
            document.content_type = content_type;
            Ok((document, alternate))
        }
    }

    impl DocumentLoader for HttpLoader {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            let failed = |e: String| {
                JsonLdError::with_detail(
                    JsonLdErrorCode::LoadingDocumentFailed,
                    format!("{url}: {e}"),
                )
            };
            let (document, alternate) = self.get(url).map_err(failed)?;
            let json = document.content_type.as_deref().is_some_and(|t| {
                let media = t
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                media == "application/json" || media.ends_with("+json")
            });
            // A page that is not JSON may name its JSON-LD form in a `Link` header, as
            // schema.org's does. One hop only.
            match alternate {
                Some(target) if !json => {
                    let target = oxiri::Iri::parse(document.document_url.as_str())
                        .and_then(|base| base.resolve(&target))
                        .map_err(|e| failed(e.to_string()))?;
                    Ok(self.get(target.as_str()).map_err(failed)?.0)
                }
                _ => Ok(document),
            }
        }
    }

    /// The target of the first `rel="alternate"; type="application/ld+json"` in a `Link` header.
    fn jsonld_alternate(header: &str) -> Option<String> {
        header.split('<').skip(1).find_map(|link| {
            let (target, params) = link.split_once('>')?;
            let has = |name: &str, wanted: &str| {
                params.split([';', ',']).any(|p| {
                    p.split_once('=').is_some_and(|(k, v)| {
                        k.trim().eq_ignore_ascii_case(name)
                            && v.trim().trim_matches('"').eq_ignore_ascii_case(wanted)
                    })
                })
            };
            (has("rel", "alternate") && has("type", "application/ld+json"))
                .then(|| target.to_string())
        })
    }

    #[cfg(test)]
    mod tests {
        use super::jsonld_alternate;

        #[test]
        fn reads_the_jsonld_alternate_link() {
            let header = r#"</style.css>; rel="preload", </docs/ctx.jsonld>; rel="alternate"; type="application/ld+json""#;
            assert_eq!(
                jsonld_alternate(header).as_deref(),
                Some("/docs/ctx.jsonld")
            );
            assert_eq!(
                jsonld_alternate(r#"</a>; rel="alternate"; type="text/html""#),
                None
            );
            assert_eq!(jsonld_alternate(""), None);
        }
    }
}
