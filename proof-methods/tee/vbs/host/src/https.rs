//! HTTPS (rustls, Mozilla roots from webpki-roots) and plain-HTTP requests
//! with extra headers, one request per connection.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use sparq_vcq_tee::http;

const TIMEOUT: Duration = Duration::from_secs(60);

// ring is the provider the rest of this binary uses.
#[allow(deprecated)]
pub fn tls_config() -> Arc<ClientConfig> {
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

fn encode(
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &[u8])>,
) -> Vec<u8> {
    let mut out = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: sparq-vcq-tee-vbs\r\nAccept: application/json\r\nConnection: close\r\n"
    );
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    let mut out = out.into_bytes();
    match body {
        Some((content_type, bytes)) => {
            out.extend_from_slice(
                format!(
                    "Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
                    bytes.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(bytes);
        }
        None => out.extend_from_slice(b"\r\n"),
    }
    out
}

fn read_all(stream: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                out.extend_from_slice(&buffer[..n]);
                if out.len() > http::MAX_RESPONSE_BYTES {
                    return Err("response too long".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !out.is_empty() => {
                return Ok(out);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("read: {e}")),
        }
    }
}

/// One HTTPS request to `url`; returns (status, body).
pub fn https(
    tls: &Arc<ClientConfig>,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &[u8])>,
) -> Result<(u16, Vec<u8>), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("{url} is not HTTPS"))?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let name = rustls::pki_types::ServerName::try_from(host.to_owned())
        .map_err(|e| format!("{host}: {e}"))?;
    let connection = ClientConnection::new(tls.clone(), name).map_err(|e| e.to_string())?;
    let tcp = TcpStream::connect((host, 443)).map_err(|e| format!("connect {host}: {e}"))?;
    tcp.set_read_timeout(Some(TIMEOUT))
        .map_err(|e| e.to_string())?;
    tcp.set_write_timeout(Some(TIMEOUT))
        .map_err(|e| e.to_string())?;
    let mut stream = StreamOwned::new(connection, tcp);
    stream
        .write_all(&encode(method, host, path, headers, body))
        .map_err(|e| format!("{method} {url}: {e}"))?;
    http::parse_response(&read_all(&mut stream)?).map_err(str::to_owned)
}

/// A managed-identity access token for `resource` from the Azure Instance
/// Metadata Service.
pub fn imds_token(resource: &str) -> Result<String, String> {
    let path =
        format!("/metadata/identity/oauth2/token?api-version=2018-02-01&resource={resource}");
    let mut tcp = TcpStream::connect(("169.254.169.254", 80)).map_err(|e| format!("IMDS: {e}"))?;
    tcp.set_read_timeout(Some(TIMEOUT))
        .map_err(|e| e.to_string())?;
    tcp.write_all(&encode(
        "GET",
        "169.254.169.254",
        &path,
        &[("Metadata", "true")],
        None,
    ))
    .map_err(|e| format!("IMDS: {e}"))?;
    let (status, body) = http::parse_response(&read_all(&mut tcp)?).map_err(str::to_owned)?;
    if status != 200 {
        return Err(format!("IMDS token: status {status}"));
    }
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    v["access_token"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "IMDS: no access_token".into())
}
