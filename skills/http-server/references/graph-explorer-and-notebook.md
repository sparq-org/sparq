# graph-explorer and graph-notebook

Two open-source tools from the Amazon Neptune project take any SPARQL endpoint. Both were run
against `sparq-server`, at the versions named below. The requests they rest on are replayed in
`crates/sparq-server/tests/notebook_clients.rs`.

For a notebook without either of them, use the [`%%sparq` magic](../../python/SKILL.md#notebooks).

Neither tool can send a bearer token. They work with a write-only gate (`--auth-token`) for
reading, and not at all with `--auth-token-read`.

Start a server first:

```sh
cargo run -p sparq-server -- data.ttl        # http://127.0.0.1:3030
```

## graph-explorer (tested: 3.4.0, built from source)

It appends `sparql` to the database URL itself, so give it the server root.

```sh
git clone https://github.com/aws/graph-explorer && cd graph-explorer
pnpm install --frozen-lockfile --ignore-scripts
(cd packages/graph-explorer && pnpm run build)
cd packages/graph-explorer-proxy-server
NODE_ENV=production GRAPH_TYPE=sparql USING_PROXY_SERVER=true IAM=false \
GRAPH_CONNECTION_URL=http://127.0.0.1:3030 HOST=localhost \
PROXY_SERVER_LISTEN_ADDRESS=127.0.0.1 PROXY_SERVER_HTTPS_CONNECTION=false PROXY_SERVER_PORT=8080 \
  node src/node-server.ts                    # http://localhost:8080/explorer
```

| Part | Result |
| --- | --- |
| Schema sync, search (exact and partial), data table | Works. The Neptune statistics request gets a 404, and the schema is then read with queries. |
| Add a node, neighbor counts, expand (through blank nodes too) | Works |
| Query tab: SELECT, ASK | Works |
| Query tab: CONSTRUCT, DESCRIBE | **Does not work.** The tool asks for them as SPARQL JSON results, a Neptune extension, and shows the server's `406`. Use a SELECT, or search and expand. |

The published container image was not tested.

## graph-notebook (tested: 5.3.0)

```python
# pip install graph-notebook
%load_ext graph_notebook.magics
```

```text
%%graph_notebook_config
{"host": "127.0.0.1", "port": 3030, "ssl": false, "sparql": {"path": "sparql"}}
```

```text
%%sparql --store-to rows
SELECT ?s ?p ?o WHERE { ?s ?p ?o } LIMIT 20
```

| Part | Result |
| --- | --- |
| `%%sparql` SELECT | Works: Table, Graph and JSON tabs. The Graph tab needs the variables `?s ?p ?o`. |
| `%%sparql` ASK | Works, in the Raw tab |
| `%%sparql` CONSTRUCT, DESCRIBE | Works as N-Triples text in the Raw tab, without a graph. `-m text/turtle` gives Turtle. |
| `%%sparql` with an update | Works. It runs without asking for confirmation. |
| `%%sparql explain` | Works: shows this server's plan |
| `%status`, `%sparql_status`, `%summary` | Do not work: Neptune's own HTTP APIs |
