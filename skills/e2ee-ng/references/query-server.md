# A server that answers queries on an encrypted branch

[`sparq-e2ee-queryd`](../../../crates/sparq-e2ee-queryd/README.md) is for programs that can hold neither
the keys nor the data, such as a small web page or a tool that only speaks the SPARQL Protocol. It is
invited to a branch as a reader, keeps a replica, and answers queries from it over HTTP. NextGraph works
the same way when it runs its [verifier](https://docs.nextgraph.org/en/verifier) on a server.

**Whoever runs this server can read everything in the branch, every query and every answer, and sees who
asks and when.** No server can answer general SPARQL on data that it cannot read, unless it learns a lot
about the data in another way ([options](../../../research/e2ee-queryable-options.md)). So:

| Who | What they learn |
| --- | --- |
| The operator of this server | Everything a reader learns, and all queries and answers |
| The broker or pod | What it learns without this server. If the same people run both, everything |
| Whoever has the token | Everything, by asking for it |
| Members | Nothing in the branch shows them that this server was invited. Tell them |

If a program can hold the data, let it be a member and query its own replica instead
([Rust](../SKILL.md#sync-a-branch-and-query-it), [browser](../SKILL.md#in-a-browser)). Research-grade and
not externally audited, like the whole profile.

## Run it

1. The administrator makes an invitation that can only read, and puts its bytes in a file in a directory
   that only the server can read. The server refuses an invitation for a writer or an administrator.

   ```rust,ignore
   std::fs::write("invitations/epoch-0", keys.reader(Epoch::ZERO)?.encode())?;
   ```

2. Make a token for the callers, and start it.

   ```sh
   openssl rand -hex 32 > token
   sparq-e2ee-queryd --invitations ./invitations --store ./replica --token-file ./token \
     --broker 127.0.0.1:9425 --listen 127.0.0.1:9427
   ```

3. Ask.

   ```sh
   curl http://127.0.0.1:9427/sparql -H "Authorization: Bearer $(cat token)" \
     -H 'Accept: application/sparql-results+json' --data-urlencode 'query=SELECT * { ?s ?p ?o } LIMIT 10'
   ```

`--help` lists the limits. There is no TLS: use a proxy, in front of the endpoint and towards a broker
elsewhere. With `--allow-anyone` there is no token, and everyone who can connect can read the branch. On
your own machine that includes other users, and web pages that get your browser to connect.

## What to expect

- Every answer has a header such as
  `Sparq-Branch-State: epoch=0, synced=1767052800, missing=0, skipped=0, frontier=("5f…")`. `synced` is the
  unix time of the last complete sync, `missing` counts commits that are known to exist and are not here,
  `skipped` those that cannot be read. `frontier` is left out if it has more than 16 commits. Members can
  compare it with `client.frontier()`.
- It answers nothing (503) before its first sync, or when members began an epoch that it was not invited to
  or has not synced. While the broker cannot be reached, it answers from what it has, and `synced` stays
  behind. A broker can stop the answers by claiming that the epoch is over.
- `/health` is 200 while there are answers, and says why if there are none.
- Updates are refused with 403. Edit the branch as one of its writers.
- `SERVICE` is refused, because it would send data elsewhere.
- A caller has nothing to check the answers with: a dishonest server can leave out or invent data.

## Limit what it can read

- Put what it is meant to answer from in a branch of its own, and invite it only there.
- When the members change, put the invitation to the next epoch, `next.reader(epoch)`, in the directory. The
  server takes it in at its next sync, within `--sync-secs`. Write the file under a name that starts with a
  dot, and rename it when it is complete. Keep the old files: the store cannot be opened without them.
- To end its access, begin an epoch and do not invite it. It stops answering as soon as it hears of the
  epoch. What its operator has read by then, they keep.

## In Rust

`Endpoint` is the HTTP side, as an `axum::Router`. `Endpoint::publish(&client, synced)` hands over what a
`Client` has now, so a program that is a member already can serve queries itself. That is also the way if
the branch is on a [pod](./pod-relay.md): the daemon only connects to a broker. The queries run on the
threads of the tokio runtime: give them 8 MiB of stack, as the daemon does.
