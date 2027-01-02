//! Splits a `multipart/form-data` body (RFC 7578) into its parts.

/// One request can hold at most this many parts, since each costs a parse of its own.
const MAX_PARTS: usize = 1000;

pub(crate) struct Part<'a> {
    /// In lower case, and empty where the part names no type.
    pub(crate) content_type: String,
    pub(crate) body: &'a [u8],
}

/// The parts of `body`, given the `Content-Type` of the request.
pub(crate) fn parts<'a>(content_type: &str, body: &'a [u8]) -> Result<Vec<Part<'a>>, &'static str> {
    const MALFORMED: &str = "malformed multipart/form-data body";
    let boundary = boundary(content_type).ok_or("multipart/form-data without a boundary")?;
    let delimiter = format!("\r\n--{boundary}").into_bytes();
    // The first delimiter may open the body, with no line break before it.
    let mut rest = match body.strip_prefix(&delimiter[2..]) {
        Some(rest) => rest,
        None => split(body, &delimiter).ok_or(MALFORMED)?.1,
    };
    let mut parts = Vec::new();
    while !rest.starts_with(b"--") {
        if parts.len() == MAX_PARTS {
            return Err("multipart/form-data body with too many parts");
        }
        let (padding, _) = split(rest, b"\r\n").ok_or(MALFORMED)?;
        if !padding.iter().all(|b| matches!(b, b' ' | b'\t')) {
            return Err(MALFORMED);
        }
        let (head, content) = split(&rest[padding.len()..], b"\r\n\r\n").ok_or(MALFORMED)?;
        let (body, next) = split(content, &delimiter).ok_or(MALFORMED)?;
        parts.push(Part {
            content_type: part_type(head),
            body,
        });
        rest = next;
    }
    Ok(parts)
}

fn boundary(content_type: &str) -> Option<&str> {
    content_type
        .split(';')
        .filter_map(|parameter| parameter.split_once('='))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("boundary"))
        .map(|(_, value)| value.trim().trim_matches('"'))
        .filter(|value| !value.is_empty())
}

fn part_type(head: &[u8]) -> String {
    String::from_utf8_lossy(head)
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// What stands before and after the first `separator`.
fn split<'a>(text: &'a [u8], separator: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    let at = text
        .windows(separator.len())
        .position(|window| window[0] == separator[0] && window == separator)?;
    Some((&text[..at], &text[at + separator.len()..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(content_type: &str, body: &str) -> Result<Vec<(String, String)>, &'static str> {
        let text = |body: &[u8]| String::from_utf8(body.to_vec()).unwrap();
        Ok(parts(content_type, body.as_bytes())?
            .into_iter()
            .map(|part| (part.content_type, text(part.body)))
            .collect())
    }

    fn part(content_type: &str, body: &str) -> (String, String) {
        (content_type.into(), body.into())
    }

    #[test]
    fn splits_the_parts() {
        let two = "--B\r\ncontent-TYPE: Text/Turtle\r\nX: y\r\n\r\none\r\n\r\n--B \t\r\n\r\ntwo --B\r\n--B--\r\n";
        let expected = vec![part("text/turtle", "one\r\n"), part("", "two --B")];
        for body in [two.to_owned(), format!("a preamble\r\n{two}an epilogue")] {
            for boundary in ["boundary=B", "charset=x; Boundary=\"B\""] {
                let content_type = format!("multipart/form-data; {boundary}");
                assert_eq!(
                    read(&content_type, &body).as_ref(),
                    Ok(&expected),
                    "{body:?}"
                );
            }
        }
        let empty = "--B\r\nA: b\r\n\r\n\r\n--B--";
        assert_eq!(
            read("multipart/form-data; boundary=B", empty),
            Ok(vec![part("", "")])
        );
        assert_eq!(read("multipart/form-data; boundary=B", "--B--"), Ok(vec![]));
    }

    #[test]
    fn refuses_what_it_cannot_split() {
        let content_type = "multipart/form-data; boundary=B";
        for body in [
            "",
            "--C--",
            "--Bx\r\n\r\na\r\n--B--",
            "--B\r\nA: b\r\n--B--",
            "--B\r\n\r\na",
            "--B\r\n\r\na\r\n--B",
        ] {
            assert!(read(content_type, body).is_err(), "{body:?}");
        }
        for content_type in [
            "multipart/form-data",
            "multipart/form-data; boundary=",
            "multipart/form-data; x=B",
        ] {
            assert!(read(content_type, "--B--").is_err(), "{content_type}");
        }
    }

    #[test]
    fn refuses_too_many_parts() {
        let body = |count| format!("{}--B--", "--B\r\n\r\na\r\n".repeat(count));
        let count = |body: String| read("multipart/form-data; boundary=B", &body).map(|p| p.len());
        assert_eq!(count(body(MAX_PARTS)), Ok(MAX_PARTS));
        assert!(count(body(MAX_PARTS + 1)).is_err());
    }
}
