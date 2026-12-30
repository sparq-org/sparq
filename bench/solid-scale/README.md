# Solid server at scale

A Solid server holds the documents of many users. This benchmark measures what one request of one
user costs as the number of the others, and of their documents, grows.

```sh
bash bench/solid-scale/run.sh --smoke   # two tiny servers, for a quick check
bash bench/solid-scale/run.sh           # the full grid
bash bench/solid-scale/run.sh --pods 1000 --documents 300 --requests 30
```

It fills one server with pods: folders of a hundred documents, the first folder public, the second
shared with another user, the rest private, and some documents with access rules of their own. Then
it sends the same requests to every size of server, through sign-in, access rules and store:
reading, listing, replacing and creating single documents, and SPARQL queries.

For each kind of request the report has:

- `work`: the calls to the index and to the store of bytes, and the size of the answer. They are
  counted, so they are the same on every machine.
- `micros`: the time. It depends on the machine, so compare only runs on the same one.

A request for a single document or folder must take no more calls on a larger server; the run fails
if it does. A query reads every document that the user may read before it answers, see
[the record on `/sparql`](../../research/lws-sparql-wac-scoped-dataset.md), so its calls are
reported and not limited. A query that the server gives up at its time limit is marked as such.

The index and the documents are in memory. A store on disk or in a cloud bucket adds its own time to
each call. The results go to `results/`, which is not tracked.
