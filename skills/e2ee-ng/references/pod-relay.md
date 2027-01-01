# A Solid pod in the place of the broker

`PodRelay` in [`sparq-e2ee-sync`](../../../crates/sparq-e2ee-sync/README.md) keeps the sealed data of
the E2EE-NG profile as files on a Solid pod. The pod needs no change and no code: it stores, lists and
guards files. The clients do the rest, and check everything as they do with a broker.

**Research-grade and not externally audited**, like the whole profile.

## Use it

`PodRelay` is an `AsyncTransport`. You supply HTTP with the user's login, and what waits for changes,
as a `Pod`:

```rust,ignore
use sparq_e2ee_sync::{Client, Connection, MemoryStore, Pod, PodRelay, PodRequest, PodResponse};
use std::cell::RefCell;

struct Http; // your HTTP client, which signs each request with the user's Solid login

impl Pod for Http {
    async fn request(&self, request: PodRequest) -> std::io::Result<PodResponse> {
        todo!("send {} {}", request.method, request.url)
    }
    async fn news(&self, containers: &[String]) -> std::io::Result<()> {
        // `notification_socket` gives a WebSocket for each container. Return at once after
        // opening one, then on every message. Or just wait for a while.
        todo!("wait for a change in {containers:?}")
    }
}

async fn follow(client: &RefCell<Client<MemoryStore>>) -> Result<(), Box<dyn std::error::Error>> {
    let relay = PodRelay::new(Http, "https://alice.example/shared/notes/")?;
    let mut link = Connection::open_async(relay, Default::default()).await?;
    loop {
        let now = 1_000; // unix time
        Client::sync_async(client, &mut link, now).await?;
        // Store this, and next time start with `PodRelay::new(..)?.with_index(&index)?`.
        let index = link.transport().index();
        while !link.wait_async().await? {}
    }
}
```

## Give the members access

The first `sync` of the administrator makes the files of a topic, and of the next topic after
`begin_epoch`. **Then the administrator gives the members access**, which this crate does not do.
`PodRelay::container` and `uploads` name the two containers. With Web Access Control, this is the
`.acl` of `uploads`. That of `container` is the same without the last rule, and with its own address:

```turtle
@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#admin> a acl:Authorization; acl:agent <https://alice.example/#me>;
    acl:accessTo <./>; acl:default <./>; acl:mode acl:Read, acl:Write, acl:Control.
<#members> a acl:Authorization; acl:agent <https://bob.example/#me>, <https://carol.example/#me>;
    acl:accessTo <./>; acl:default <./>; acl:mode acl:Read.
<#publishers> a acl:Authorization; acl:agent <https://bob.example/#me>;
    acl:accessTo <./>; acl:mode acl:Append. # no acl:default: nobody changes a file
```

- Give nobody else access to the address in `PodRelay::new`: who can list it sees the topics of
  later epochs, and so does a removed member.
- After an epoch has ended, take `acl:Append` on the old topic away. The pod does not do it, and it
  does not delete the uploads of a `HistoryRekeyed` epoch either: call `delete_uploads` when the
  others have had time to sync.
- The rules keep strangers out, but nothing is decided by them. What counts is what a publisher of
  the epoch signed, as with a broker.
- **A pod learns more than a broker**: the WebID of each member, who may read and who may publish,
  and which member reads which upload and when. Its operator can read the topics in its logs.
- **Do not claim more than for a broker**: no forward secrecy, no recovery after a key leaks, and no
  proven security.
- Each edit is a file, and a new member of an epoch reads all of them. If uploads are deleted, the next
  publisher that syncs writes those of the current epoch again.

The files, and what is asked of a client, are in the section on pods of the draft
[`e2ee-sparql`](../../../site/specs/e2ee-sparql.typ). `Bundle` and `Retirement` in
`sparq_e2ee_ng::broker_protocol` are the encodings.
