// What the client says and does when it talks to a server: which addresses a page may connect
// to, which kind of request a SPARQL text is, how answers and live results end, and how the
// server's metrics are read.
import assert from "node:assert/strict";
import { test } from "node:test";

import {
  classifyEndpointForm,
  connectionSafetyWarnings,
  EndpointError,
  formatMetricLabels,
  hasBlockingWarning,
  isLoopbackHost,
  openSubscription,
  openSubscriptionSocket,
  parsePrometheusMetrics,
  runEndpointExplain,
  runEndpointQuery,
} from "../src/index.ts";

const LOCAL = { url: "http://127.0.0.1:3030/sparql" };

function onHttpsPage(t) {
  globalThis.window = { location: new URL("https://workbench.example/app") };
  t.after(() => {
    delete globalThis.window;
  });
}

const finding = (url, code) => connectionSafetyWarnings({ url }).find((w) => w.code === code);

// --- Which addresses a page may connect to -----------------------------------------------------

test("a page served over HTTPS may connect to a server on the same machine", (t) => {
  onHttpsPage(t);
  for (const host of ["127.0.0.1", "localhost", "[::1]", "sparq.localhost"]) {
    const url = `http://${host}:3030/sparql`;
    assert.equal(hasBlockingWarning(connectionSafetyWarnings({ url })), false, url);
    assert.equal(finding(url, "mixed-content").level, "warning", url);
    assert.match(finding(url, "mixed-content").message, /Safari blocks it/);
  }
  assert.equal(finding("https://localhost:3030/sparql", "mixed-content"), undefined);
});

test("a page served over HTTPS may not connect to plaintext http on another machine", (t) => {
  onHttpsPage(t);
  for (const url of ["http://data.example/sparql", "http://192.168.1.5:3030/sparql"]) {
    assert.equal(finding(url, "mixed-content").level, "error", url);
  }
});

test("names under localhost are loopback, names that only end in the word are not", () => {
  assert.equal(isLoopbackHost("sparq.localhost"), true);
  assert.equal(isLoopbackHost("notlocalhost"), false);
  assert.equal(isLoopbackHost("localhost.example"), false);
});

test("a URL with a user name or password in it is refused with the reason", () => {
  for (const url of ["https://alice@data.example/sparql", "http://alice:pw@127.0.0.1:3030/sparql"]) {
    assert.equal(finding(url, "credentials-in-url").level, "error", url);
    assert.doesNotMatch(JSON.stringify(connectionSafetyWarnings({ url })), /alice|pw@/);
  }
  assert.equal(finding(LOCAL.url, "credentials-in-url"), undefined);
});

// --- Which kind of request a SPARQL text is ----------------------------------------------------

test("the form is the first keyword after the prologue, whatever the prologue holds", () => {
  const cases = {
    // The `#` ends a namespace here, not the line.
    "PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> INSERT DATA { <urn:a> a <urn:b> }":
      "update",
    "PREFIX owl: <http://www.w3.org/2002/07/owl#> CONSTRUCT WHERE { ?s ?p ?o }": "graph",
    // The empty prefix, and labels that are not one run of letters.
    "PREFIX : <http://e/> DELETE WHERE { ?s ?p ?o }": "update",
    "PREFIX foo-bar: <http://e/> ASK {}": "ask",
    "PREFIX a.b1: <http://e/>DESCRIBE a.b1:x": "graph",
    "PREFIX é: <http://e/> ASK {}": "ask",
    // Labels that are keywords themselves.
    "PREFIX ask: <http://e/> SELECT * { ?s ?p ?o }": "select",
    "prefix insert: <http://e/> ask {}": "ask",
    'VERSION "1.2" ASK {}': "ask",
    "BASE <http://e/#x> BASE <y> CLEAR ALL": "update",
    // Comments, also inside a declaration and with quotes or keywords in them.
    "# don't INSERT\nPREFIX # one\n e: # two\r\n <http://e/> # SELECT\nASK {}": "ask",
    "#only a comment": "select",
    "\uFEFFASK {}": "ask",
    "": "select",
  };
  for (const [sparql, form] of Object.entries(cases)) {
    assert.equal(classifyEndpointForm(sparql), form, sparql);
  }
});

test("a long prologue that leads nowhere is read in linear time", { timeout: 10_000 }, () => {
  assert.equal(classifyEndpointForm(`PREFIX ${"#".repeat(200_000)}`), "select");
  assert.equal(classifyEndpointForm(`PREFIX ${"# x\n".repeat(100_000)}`), "select");
  assert.equal(classifyEndpointForm(`${"PREFIX e: <http://e/#>\n".repeat(50_000)}ASK {}`), "ask");
});

// --- Answers that are no SPARQL answers --------------------------------------------------------

const answering = (body, type) => async () =>
  new Response(body, { headers: { "Content-Type": type } });

test("an answer that is not SPARQL JSON is reported as such", async () => {
  for (const body of ["<!doctype html><title>Welcome</title>", "null", "[]", '{"head":{"vars":[]}}', '{"results":{"bindings":[{}]}}']) {
    await assert.rejects(runEndpointQuery(LOCAL, "SELECT * {}", answering(body, "text/html")), (e) => {
      assert.ok(e instanceof EndpointError, String(e));
      assert.equal(e.status, 200);
      assert.match(e.message, /200, text\/html.*not with SPARQL results/);
      return true;
    });
  }
});

test("an answer that breaks off is an EndpointError for every kind of request", async () => {
  const broken = async () =>
    new Response(
      new ReadableStream({
        start(controller) {
          controller.enqueue(new TextEncoder().encode('{"head":'));
          controller.error(new TypeError("network error"));
        },
      }),
    );
  for (const run of [
    () => runEndpointQuery(LOCAL, "SELECT * {}", broken),
    () => runEndpointQuery(LOCAL, "CONSTRUCT WHERE { ?s ?p ?o }", broken),
    () => runEndpointExplain(LOCAL, "SELECT * {}", "plan", broken),
  ]) {
    await assert.rejects(run, (e) => {
      assert.ok(e instanceof EndpointError, String(e));
      assert.match(e.message, /broke off \(network error\)/);
      return true;
    });
  }
});

// --- How live results end ----------------------------------------------------------------------

const frame = (sequence) =>
  `data: ${JSON.stringify({
    notification: {
      id: 1,
      sequence,
      addedResults: { head: { vars: ["s"] }, results: { bindings: [] } },
      removedResults: { head: { vars: ["s"] }, results: { bindings: [] } },
    },
  })}\n\n`;

/** An event stream that sends `chunks` and then stays open, as the server's does. */
function liveStream(chunks) {
  const state = { cancelled: false };
  const encoder = new TextEncoder();
  state.fetch = async (_url, { signal }) =>
    new Response(
      new ReadableStream({
        start(controller) {
          for (const chunk of chunks) controller.enqueue(encoder.encode(chunk));
          signal.addEventListener("abort", () => {
            state.cancelled = true;
            controller.error(signal.reason);
          });
        },
      }),
    );
  return state;
}

test("no event arrives after the handler closed the subscription, at once or a moment later", async () => {
  for (const soon of [(close) => close(), queueMicrotask]) {
    const live = liveStream(soon === queueMicrotask ? [frame(0), frame(1)] : [frame(0) + frame(1), frame(2)]);
    const seen = [];
    await new Promise((closed) => {
      const handle = openSubscription(
        LOCAL,
        "SELECT * {}",
        {
          onEvent(event) {
            seen.push(event.notification.sequence);
            soon(() => handle.close());
          },
          onClose: closed,
        },
        { fetchImpl: live.fetch },
      );
    });
    assert.deepEqual(seen, [0]);
    assert.equal(live.cancelled, true);
  }
});

test("a handler that throws ends the subscription at the server too", async () => {
  const live = liveStream([frame(0)]);
  const error = await new Promise((closed) => {
    openSubscription(
      LOCAL,
      "SELECT * {}",
      {
        onEvent() {
          throw new Error("no room");
        },
        onClose: closed,
      },
      { fetchImpl: live.fetch },
    );
  });
  assert.match(error, /no room/);
  assert.equal(live.cancelled, true);
});

test("frames are found wherever the network cuts them", async () => {
  const text = [0, 1, 2].map(frame).join(": keep-alive\n\n").replace(/\n/g, "\r\n");
  for (const size of [1, 2, 3, 7, text.length]) {
    const chunks = [];
    for (let i = 0; i < text.length; i += size) chunks.push(text.slice(i, i + size));
    const seen = [];
    await new Promise((closed) => {
      const handle = openSubscription(
        LOCAL,
        "SELECT * {}",
        {
          onEvent(event) {
            seen.push(event.notification.sequence);
            if (seen.length === 3) handle.close();
          },
          onClose: closed,
        },
        { fetchImpl: liveStream(chunks).fetch },
      );
    });
    assert.deepEqual(seen, [0, 1, 2], `chunks of ${size}`);
  }
});

test("a subscription on a socket is told of its end once", () => {
  let socket;
  class Socket {
    constructor() {
      socket = this;
      this.sent = [];
    }
    send(data) {
      this.sent.push(JSON.parse(data));
    }
    close() {}
  }
  const connection = openSubscriptionSocket(LOCAL, {}, { webSocketImpl: Socket });
  const receive = (message) => socket.onmessage({ data: JSON.stringify(message) });
  const ended = [];
  const subscribe = (name) =>
    connection.subscribe("SELECT * {}", { onEvent() {}, onClose: () => ended.push(name) });
  socket.onopen();

  const refused = subscribe("refused");
  receive({ error: { message: "only SELECT queries can be subscribed" } });
  refused.close();

  const terminated = subscribe("terminated");
  receive({ subscribed: { id: 7 } });
  receive({ error: { id: 7, message: "query timed out" } });
  terminated.close();

  assert.deepEqual(ended, ["refused", "terminated"]);
  // The server has already dropped both, so there is nothing to unsubscribe.
  assert.deepEqual(socket.sent.map((message) => Object.keys(message)[0]), ["subscribe", "subscribe"]);
});

// --- Metrics -----------------------------------------------------------------------------------

test("a label value may hold a brace, a quote and a backslash", () => {
  const line = 'http_requests{path="/a/{id}",note="say \\"}\\" or \\\\"} 5 1700000000000';
  const [family] = parsePrometheusMetrics(line).families;
  assert.equal(family.name, "http_requests");
  assert.deepEqual(family.samples[0].labels, [
    { name: "path", value: "/a/{id}" },
    { name: "note", value: 'say "}" or \\' },
  ]);
  assert.equal(family.samples[0].value, 5);
  assert.equal(
    formatMetricLabels(family.samples[0].labels),
    '{path="/a/{id}",note="say \\"}\\" or \\\\"}',
  );
});

test("only a histogram or summary takes in samples named after it", () => {
  const { families } = parsePrometheusMetrics(
    [
      "# HELP jobs Jobs\\nin all queues, C:\\\\new",
      "# TYPE jobs gauge",
      "jobs 3",
      "jobs_count 9",
      "# TYPE wait summary",
      "wait_sum 1.5",
      "wait_count 2",
    ].join("\n"),
  );
  assert.deepEqual(
    families.map((f) => [f.name, f.type, f.samples.map((s) => s.name)]),
    [
      ["jobs", "gauge", ["jobs"]],
      ["jobs_count", "untyped", ["jobs_count"]],
      ["wait", "summary", ["wait_sum", "wait_count"]],
    ],
  );
  assert.equal(families[0].help, "Jobs\nin all queues, C:\\new");
});
