//! The version of SPARQL that a request announces next to its query or update (SPARQL 1.2
//! Protocol, "Version Announcement").

/// The version labels of SPARQL 1.2, the ones that `VERSION` takes in the text too.
const LABELS: [&str; 3] = ["1.1", "1.2-basic", "1.2"];

/// The label in the parameter `version` of the URL or the form, or of the media type. The error
/// is the message for the client.
pub(crate) fn announced(
    parameters: impl IntoIterator<Item = String>,
    content_type: &str,
) -> Result<Option<&'static str>, String> {
    let mut announced = None;
    let media_type = media_type_parameter(content_type, "version").map(str::to_owned);
    for value in parameters.into_iter().chain(media_type) {
        let label = LABELS
            .into_iter()
            .find(|label| *label == value)
            .ok_or_else(|| {
                format!(
                    "unsupported SPARQL version: the 'version' parameter is one of {}",
                    LABELS.join(", ")
                )
            })?;
        if announced.is_some_and(|other| other != label) {
            return Err("a request has at most one 'version' parameter".into());
        }
        announced = Some(label);
    }
    Ok(announced)
}

/// The value of a parameter in a `Content-Type`.
pub(crate) fn media_type_parameter<'a>(content_type: &'a str, name: &str) -> Option<&'a str> {
    content_type
        .split(';')
        .skip(1)
        .filter_map(|parameter| parameter.split_once('='))
        .find(|(found, _)| found.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim().trim_matches('"'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(parameters: &[&str], content_type: &str) -> Result<Option<&'static str>, String> {
        announced(parameters.iter().map(|p| (*p).to_string()), content_type)
    }

    #[test]
    fn a_label_comes_from_a_parameter_or_the_media_type() {
        assert_eq!(read(&[], ""), Ok(None));
        assert_eq!(
            read(&[], "application/sparql-query; charset=utf-8"),
            Ok(None)
        );
        for label in LABELS {
            assert_eq!(read(&[label], ""), Ok(Some(label)));
            for text in [
                format!("application/sparql-query;version={label}"),
                format!("application/sparql-query; charset=utf-8 ; Version = \"{label}\""),
            ] {
                assert_eq!(read(&[], &text), Ok(Some(label)), "{text}");
                assert_eq!(read(&[label], &text), Ok(Some(label)), "{text}");
            }
        }
    }

    #[test]
    fn an_unknown_label_and_two_labels_are_errors() {
        for wrong in ["", "1.0", "1.3", "2", "1.2 ", "version-1.2"] {
            let e = read(&[wrong], "").unwrap_err();
            assert!(e.ends_with("one of 1.1, 1.2-basic, 1.2"), "{e}");
        }
        assert!(read(&["1.2", "1.3"], "").is_err());
        assert!(read(&[], "application/sparql-query;version=1.3").is_err());
        let two = "a request has at most one 'version' parameter";
        assert_eq!(read(&["1.1", "1.2"], "").unwrap_err(), two);
        assert_eq!(read(&["1.1"], "a/b;version=1.2").unwrap_err(), two);
    }
}
