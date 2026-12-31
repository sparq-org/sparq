//! What a client reads from a pod besides bundles: lists and where to hear of changes.

use super::{Pod, PodRequest, PodResponse};
use oxrdf::Term;
use sparq_core::Graph;
use std::io;

const CONTAINS: &str = "http://www.w3.org/ns/ldp#contains";
const DESCRIPTION: &str = "http://www.w3.org/ns/solid/terms#storageDescription";
const CHANNEL_TYPE: &str = "http://www.w3.org/ns/solid/notifications#channelType";
const TOPIC: &str = "http://www.w3.org/ns/solid/notifications#topic";
const WEB_SOCKET: &str = "http://www.w3.org/ns/solid/notifications#WebSocketChannel2023";
/// Most octets of a description or a subscription.
const MAX_DOCUMENT: usize = 1 << 20;

/// The IRIs `?s ?o` of all triples with this predicate.
fn pairs(turtle: &[u8], base: &str, predicate: &str) -> Result<Vec<(String, String)>, String> {
    let text = std::str::from_utf8(turtle).map_err(|e| e.to_string())?;
    let (dict, triples) = Graph::parse_to_triples_with_base(text, "text/turtle", base)?;
    let iri = |id| match dict.term(id) {
        Term::NamedNode(node) => Some(node.into_string()),
        _ => None,
    };
    let matching = triples
        .into_iter()
        .filter(|[_, p, _]| iri(*p).as_deref() == Some(predicate));
    Ok(matching
        .filter_map(|[s, _, o]| Some((iri(s)?, iri(o)?)))
        .collect())
}

/// The names of the files that `container` lists. A pod may know itself by another
/// address, so only the end of the path has to agree with the last `depth` steps of ours.
/// The names are later appended to our address, so a pod cannot send us anywhere else.
pub(super) fn files(listing: &[u8], container: &str, depth: usize) -> Result<Vec<String>, String> {
    let end = container
        .rmatch_indices('/')
        .nth(depth)
        .map_or(container, |(at, _)| &container[at..]);
    let listed = pairs(listing, container, CONTAINS)?;
    Ok(listed
        .iter()
        .filter_map(|(_, member)| {
            let (parent, name) = member.split_at(member.rfind('/')? + 1);
            (parent.ends_with(end) && is_name(name)).then(|| name.to_owned())
        })
        .collect())
}

/// The validator of a list, if it will be another one after the next change.
///
/// Servers derive it from the time of the last change, some in full seconds. Then a second
/// change within that second goes unnoticed, so the last one has to be a while ago.
pub(super) fn validator(response: &PodResponse) -> Option<String> {
    let first = |name| response.all(name).next();
    if let Some(changed) = first("last-modified") {
        let changed = seconds(changed)?;
        first("date")
            .and_then(seconds)
            .filter(|now| *now >= changed + 2)?;
    }
    first("etag").map(str::to_owned)
}

/// The seconds of an HTTP date since some day.
fn seconds(date: &str) -> Option<u64> {
    let mut parts = date.split(' ').skip(1);
    let mut next = || parts.next();
    let day: u64 = next()?.parse().ok().filter(|d| *d < 100)?;
    let months = "JanFebMarAprMayJunJulAugSepOctNovDec";
    // From March on, so that a leap day is the last of a year.
    let month = (months.find(next()?)? as u64 / 3 + 10) % 12;
    let year: u64 = next()?.parse().ok().filter(|y| (1..10_000).contains(y))?;
    let year = year - u64::from(month >= 10);
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day;
    let mut time = 0;
    let clock = next().filter(|clock| clock.len() <= "hh:mm:ss".len())?;
    for part in clock.split(':') {
        time = 60 * time + part.parse::<u64>().ok().filter(|n| *n < 100)?;
    }
    Some(days * 86_400 + time)
}

/// Whether this can be the last step of a path as it is.
fn is_name(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~%".contains(&b);
    !matches!(name, "" | "." | "..") && name.len() <= 255 && name.bytes().all(plain)
}

/// The name that the pod gave to a new file in `container`.
pub(super) fn name_of(location: &str) -> Option<String> {
    let name = &location[location.rfind('/').map_or(0, |at| at + 1)..];
    is_name(name).then(|| name.to_owned())
}

/// `scheme://host:port` of an address.
fn origin(url: &str) -> Option<&str> {
    let host = url.find("://")? + 3;
    let end = url[host..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |n| host + n);
    Some(&url[..end])
}

/// The target of the first link with this relation, on the same server.
fn link(response: &PodResponse, url: &str, relation: &str) -> Option<String> {
    let links = response.all("link").flat_map(|value| value.split('<'));
    let target = links
        .filter_map(|link| link.split_once('>'))
        .find(|(_, about)| {
            about
                .split(['"', ' ', ';', '='])
                .any(|word| word == relation)
        });
    same_origin(target?.0, url)
}

/// An address from a document at `url`, if it is on the same server: the application
/// sends the user's login with every request.
fn same_origin(target: &str, url: &str) -> Option<String> {
    let origin = origin(url)?;
    if target.starts_with('/') && !target.starts_with("//") {
        return Some(format!("{origin}{target}"));
    }
    (self::origin(target) == Some(origin)).then(|| target.to_owned())
}

/// Ask a pod for a WebSocket that tells about changes in `container`. Returns its
/// `wss:` address, or `None` if the pod offers no `WebSocketChannel2023` on the same
/// server.
///
/// Every message on that socket means that something changed; what it says does not
/// matter. The address is a secret of this user, and opening the socket needs no login.
pub async fn notification_socket<P: Pod>(pod: &P, container: &str) -> io::Result<Option<String>> {
    let get = |url: &str| PodRequest::get(url, "text/turtle", MAX_DOCUMENT);
    let mut head = get(container);
    head.method = "HEAD";
    let response = pod.request(head).await?;
    let Some(url) = link(&response, container, DESCRIPTION) else {
        return Ok(None);
    };
    let description = pod.request(get(&url)).await?;
    if description.status != 200 {
        return Ok(None);
    }
    let services = pairs(&description.body, &url, CHANNEL_TYPE).map_err(io::Error::other)?;
    let mut services = services.into_iter().filter(|(_, kind)| kind == WEB_SOCKET);
    let Some(service) = services.find_map(|(service, _)| same_origin(&service, container)) else {
        return Ok(None);
    };
    // Servers know different published contexts, and may not be able to load others.
    let context = serde_json::json!({
        "type": "@type",
        "topic": { "@id": TOPIC, "@type": "@id" },
    });
    let body = serde_json::json!({ "@context": context, "type": WEB_SOCKET, "topic": container });
    let answer = pod
        .request(PodRequest {
            method: "POST",
            url: service,
            headers: vec![
                ("Content-Type", "application/ld+json".to_owned()),
                ("Accept", "application/ld+json".to_owned()),
            ],
            body: body.to_string().into_bytes(),
            max_answer_bytes: MAX_DOCUMENT,
        })
        .await?;
    if !(200..300).contains(&answer.status) {
        return Ok(None);
    }
    let answer: serde_json::Value = serde_json::from_slice(&answer.body)?;
    Ok(answer["receiveFrom"].as_str().map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    #[test]
    fn dates_are_as_far_apart_as_they_are() {
        let unix =
            |date| seconds(date).unwrap() - seconds("Thu, 01 Jan 1970 00:00:00 GMT").unwrap();
        for (date, expected) in [
            ("Sun, 06 Nov 1994 08:49:37 GMT", 784_111_777),
            ("Tue, 29 Feb 2000 23:59:59 GMT", 951_868_799),
            ("Wed, 01 Mar 2000 00:00:00 GMT", 951_868_800),
            ("Sun, 28 Feb 2100 23:59:59 GMT", 4_107_542_399),
            ("Mon, 01 Mar 2100 00:00:00 GMT", 4_107_542_400),
            ("Thu, 31 Dec 2026 23:59:59 GMT", 1_798_761_599),
            ("Fri, 01 Jan 2027 00:00:00 GMT", 1_798_761_600),
        ] {
            assert_eq!(unix(date), expected, "{date}");
        }
        for wrong in [
            "",
            "Sun, 06 Nov 1994",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
            "Sun, 06 Nov 99999999999999999999 08:49:37 GMT",
            "Sun, 06 Nov 0 08:49:37 GMT",
            "Sun, 1844674407370955 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 08:49:37:00:00:00:00:00:00:00:00 GMT",
            "Sun, 06 Nov 1994 99999999999999999999:49:37 GMT",
        ] {
            assert_eq!(seconds(wrong), None, "{wrong}");
        }
    }

    fn response(headers: &[(&str, &str)]) -> PodResponse {
        let headers = headers.iter();
        PodResponse {
            status: 200,
            headers: headers.map(|(n, v)| ((*n).into(), (*v).into())).collect(),
            body: Vec::new(),
        }
    }

    #[test]
    fn a_list_that_just_changed_has_no_validator() {
        const CHANGED: (&str, &str) = ("Last-Modified", "Thu, 31 Dec 2026 23:59:59 GMT");
        let tag = ("ETag", "\"1\"");
        let with = |more: &[(&str, &str)]| validator(&response(&[&[tag], more].concat()));
        assert_eq!(validator(&response(&[])), None);
        assert_eq!(with(&[]).as_deref(), Some("\"1\""));
        assert_eq!(with(&[CHANGED]), None);
        for (date, good) in [
            ("Thu, 31 Dec 2026 23:59:59 GMT", false),
            ("Fri, 01 Jan 2027 00:00:00 GMT", false),
            ("Fri, 01 Jan 2027 00:00:01 GMT", true),
            ("Thu, 31 Dec 2026 23:59:00 GMT", false),
            ("now", false),
        ] {
            assert_eq!(with(&[CHANGED, ("Date", date)]).is_some(), good, "{date}");
        }
    }

    #[test]
    fn only_names_of_files_in_the_container_are_taken() {
        let container = "https://pod.example/a/0f/log/";
        let list = |contained: &str| {
            let text = format!("<> <{CONTAINS}> {contained}. <x> <{CONTAINS}> <{container}y>.");
            files(text.as_bytes(), container, 2)
        };
        let names = |contained| {
            let mut names = list(contained).unwrap();
            names.sort();
            names.join(" ")
        };
        // Whatever the server calls itself.
        assert_eq!(
            names("<1>, <https://inside:80/b/0f/log/2>, </0f/log/a%20b>"),
            "1 2 a%20b y"
        );
        for no in [
            "</1>",
            "<https://pod.example/a/0e/log/1>",
            "<https://pod.example/a/0f/log/1/>",
            "<https://pod.example/a/0f/log/sub/1>",
            "<https://pod.example/a/0f/log/?a>",
            "<https://pod.example/a/0f/log/1?a=/0f/log/b@c>",
            "<https://pod.example/a/0f/log/1#a>",
            "<>",
            "\"1\"",
            "[]",
        ] {
            assert_eq!(names(no), "y", "{no}");
        }
        assert_eq!(
            names(&format!("<{}>, <{}>", "a".repeat(255), "b".repeat(256))).len(),
            257
        );
        assert!(list("<1").is_err());
        assert!(files(b"\xff", container, 2).is_err());
        assert_eq!(name_of("/a/0f/log/1").as_deref(), Some("1"));
        assert_eq!(name_of("1").as_deref(), Some("1"));
        assert_eq!(name_of("https://pod.example/a/"), None);
        assert_eq!(name_of("/a/.."), None);
    }

    const TOPIC_URL: &str = "https://pod.example/a/0f/";
    const SERVICE: &str = "https://pod.example/.notifications/ws/";

    /// A server that offers sockets, if `change` leaves it that way.
    struct Server<F> {
        change: F,
        requests: RefCell<Vec<PodRequest>>,
    }

    impl<F: Fn(&str, &mut PodResponse)> Pod for Server<F> {
        async fn request(&self, request: PodRequest) -> io::Result<PodResponse> {
            assert!(
                request.url.starts_with("https://pod.example/"),
                "{}",
                request.url
            );
            let mut answer = match (request.method, request.url.as_str()) {
                ("HEAD", TOPIC_URL) => response(&[
                    ("Link", "<.meta>; rel=\"describedby\", </x>; rel=type"),
                    ("link", &format!("</well-known>; rel=\"other {DESCRIPTION}\"")),
                ]),
                ("GET", "https://pod.example/well-known") => PodResponse {
                    body: format!(
                        "<h> <{CHANNEL_TYPE}> <http://www.w3.org/ns/solid/notifications#WebhookChannel2023>.
                         <{SERVICE}> <{CHANNEL_TYPE}> <{WEB_SOCKET}>."
                    )
                    .into_bytes(),
                    ..response(&[])
                },
                ("POST", SERVICE) => PodResponse {
                    body: br#"{"receiveFrom":"wss://sockets.example/1"}"#.to_vec(),
                    ..response(&[])
                },
                other => panic!("{other:?}"),
            };
            (self.change)(request.method, &mut answer);
            self.requests.borrow_mut().push(request);
            Ok(answer)
        }

        async fn news(&self, _: &[String]) -> io::Result<()> {
            unreachable!()
        }
    }

    fn ask(
        change: impl Fn(&str, &mut PodResponse),
    ) -> (io::Result<Option<String>>, Vec<PodRequest>) {
        let server = Server {
            change,
            requests: RefCell::default(),
        };
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(socket) = pin!(notification_socket(&server, TOPIC_URL)).poll(&mut cx)
        else {
            panic!("nothing to wait for");
        };
        (socket, server.requests.into_inner())
    }

    #[test]
    fn a_socket_is_found() {
        let (socket, requests) = ask(|_, _| {});
        assert_eq!(socket.unwrap().as_deref(), Some("wss://sockets.example/1"));
        let body: serde_json::Value = serde_json::from_slice(&requests[2].body).unwrap();
        assert_eq!(body["type"], WEB_SOCKET);
        assert_eq!(body["topic"], TOPIC_URL);
        // No server has to load a context for this.
        assert!(body["@context"].is_object());
    }

    #[test]
    fn a_pod_without_sockets_is_no_error() {
        for (method, body) in [
            ("HEAD", None),
            ("GET", None),
            ("POST", None),
            ("GET", Some("")),
            ("GET", Some("<https://else.example/ws> <http://www.w3.org/ns/solid/notifications#channelType> <http://www.w3.org/ns/solid/notifications#WebSocketChannel2023>.")),
            ("POST", Some("{}")),
        ] {
            let (socket, _) = ask(|m, answer| {
                if m == method {
                    answer.headers.clear();
                    match body {
                        Some(body) => answer.body = body.into(),
                        None => answer.status = 404,
                    }
                }
            });
            assert_eq!(socket.unwrap(), None, "{method} {body:?}");
        }
        for (method, body) in [("GET", "<a"), ("POST", "<html>")] {
            let (socket, _) = ask(|m, answer| {
                if m == method {
                    answer.body = body.into();
                }
            });
            assert!(socket.is_err(), "{method}");
        }
    }

    #[test]
    fn a_login_stays_on_its_server() {
        for link in [
            "https://else.example/well-known",
            "//else.example/well-known",
            "https://pod.example.else.example/well-known",
            "https://pod.example:444/well-known",
            "https://pod.example@else.example/well-known",
            "http://pod.example/well-known",
            "well-known",
            "",
        ] {
            let (socket, requests) = ask(|method, answer| {
                if method == "HEAD" {
                    let link = format!("<{link}>; rel=\"{DESCRIPTION}\"");
                    answer.headers = vec![("Link".into(), link)];
                }
            });
            assert_eq!((socket.unwrap(), requests.len()), (None, 1), "{link}");
        }
    }
}
