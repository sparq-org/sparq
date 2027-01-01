//! Reading the command line of `sparq-server`.

use std::ffi::OsString;

/// The arguments, where `--option=value` reads like `--option value`.
pub struct Args {
    rest: std::vec::IntoIter<String>,
    /// The option before the `=`, and its value until something takes it.
    joined: Option<(String, String)>,
}

impl Args {
    pub fn new(args: impl Iterator<Item = OsString>) -> Result<Self, String> {
        let rest: Result<Vec<_>, _> = args.map(OsString::into_string).collect();
        let rest = rest.map_err(|arg| format!("argument {arg:?} is not valid UTF-8"))?;
        Ok(Self {
            rest: rest.into_iter(),
            joined: None,
        })
    }

    /// The next option or data file. An error if the option before it left a value behind.
    pub fn next_option(&mut self) -> Result<Option<String>, String> {
        if let Some((option, _)) = self.joined.take() {
            return Err(format!("{option} takes no value"));
        }
        let Some(arg) = self.rest.next() else {
            return Ok(None);
        };
        match arg.split_once('=') {
            Some((option, value)) if option.starts_with("--") => {
                self.joined = Some((option.to_string(), value.to_string()));
                Ok(Some(option.to_string()))
            }
            _ => Ok(Some(arg)),
        }
    }

    /// Passes over what `--option=value` gave to an option that doesn't matter here.
    pub fn skip_value(&mut self) {
        self.joined = None;
    }
}

/// The values of the option that [`Args::next_option`] returned.
impl Iterator for Args {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        match self.joined.take() {
            Some((_, value)) => Some(value),
            None => self.rest.next(),
        }
    }
}

/// What an argument that is no known option stands for: the data file, unless it looks like an
/// option or there is one already.
pub fn data_file(arg: String, before: Option<&str>) -> Result<String, String> {
    match before {
        _ if arg.is_empty() => Err("the data file has an empty name".into()),
        _ if arg.starts_with('-') => Err(format!(
            "unknown option '{arg}' (see --help; some options need a build feature)"
        )),
        Some(before) => Err(format!("two data files, '{before}' and '{arg}': give one")),
        None => Ok(arg),
    }
}

/// The RDF format that a file name stands for, Turtle if it doesn't tell.
pub fn format_of(path: &str) -> &'static str {
    let extension = std::path::Path::new(path).extension();
    let extension = extension.and_then(|e| e.to_str()).unwrap_or_default();
    match extension.to_ascii_lowercase().as_str() {
        "nt" => "ntriples",
        "nq" => "nquads",
        "trig" => "trig",
        "jsonld" => "jsonld",
        "rdf" | "owl" => "rdfxml",
        _ => "turtle",
    }
}
