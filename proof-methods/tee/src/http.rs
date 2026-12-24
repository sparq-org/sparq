//! Minimal HTTP/1.1 framing for the Confidential Space workload: one request
//! per connection (`Connection: close`), to the launcher's Unix socket and to
//! the issuer's key endpoint. Only what those two servers send is understood:
//! a status line, headers, and a body framed by `Content-Length`, by chunked
//! transfer coding, or by the end of the connection.

/// Largest response read.
pub const MAX_RESPONSE_BYTES: usize = 1 << 20;

/// Encodes one request. `body` is its content type and bytes.
pub fn request(method: &str, host: &str, path: &str, body: Option<(&str, &[u8])>) -> Vec<u8> {
    let mut out = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: sparq-vcq-tee\r\n\
         Accept: application/json\r\nConnection: close\r\n"
    )
    .into_bytes();
    if let Some((content_type, bytes)) = body {
        out.extend_from_slice(
            format!(
                "Content-Type: {content_type}\r\nContent-Length: {}\r\n",
                bytes.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(bytes);
    } else {
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// Splits a complete response into its status code and decoded body.
///
/// # Errors
/// A response that is not HTTP/1.x, has a malformed header or chunk, or is
/// shorter than its framing says.
pub fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>), &'static str> {
    let end = find(raw, b"\r\n\r\n").ok_or("HTTP response has no header end")?;
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| "HTTP header is not UTF-8")?;
    let rest = &raw[end + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or("HTTP response has no status line")?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err("HTTP response is not HTTP/1.x");
    }
    let status: u16 = parts
        .next()
        .filter(|code| code.len() == 3)
        .and_then(|code| code.parse().ok())
        .ok_or("HTTP status code is malformed")?;
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or("HTTP header is malformed")?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            let parsed: usize = value
                .parse()
                .map_err(|_| "HTTP Content-Length is malformed")?;
            if length
                .replace(parsed)
                .is_some_and(|earlier| earlier != parsed)
            {
                return Err("HTTP Content-Length is repeated");
            }
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if !value.eq_ignore_ascii_case("chunked") {
                return Err("HTTP transfer coding is not chunked");
            }
            chunked = true;
        }
    }
    let body = if chunked {
        dechunk(rest)?
    } else if let Some(length) = length {
        rest.get(..length)
            .ok_or("HTTP body is shorter than its Content-Length")?
            .to_vec()
    } else {
        rest.to_vec()
    };
    Ok((status, body))
}

fn dechunk(mut rest: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut body = Vec::new();
    loop {
        let line_end = find(rest, b"\r\n").ok_or("HTTP chunk size line is incomplete")?;
        let line = std::str::from_utf8(&rest[..line_end]).map_err(|_| "HTTP chunk size")?;
        let size = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size, 16).map_err(|_| "HTTP chunk size")?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(body);
        }
        if size > MAX_RESPONSE_BYTES || rest.len() < size + 2 {
            return Err("HTTP chunk is incomplete");
        }
        body.extend_from_slice(&rest[..size]);
        if &rest[size..size + 2] != b"\r\n" {
            return Err("HTTP chunk is not terminated");
        }
        rest = &rest[size + 2..];
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
