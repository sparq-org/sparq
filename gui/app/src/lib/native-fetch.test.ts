import assert from "node:assert/strict";
import test from "node:test";

import { desktopFetch, type NativeCore } from "./native-fetch.js";

interface Call {
  command: string;
  id: string;
  request?: {
    url: string;
    method: string;
    headers: [string, string][];
    body: string | null;
    follow: boolean;
  };
}

/** A native side whose answers the test gives by hand. */
function native() {
  const calls: Call[] = [];
  let say: (message: unknown) => void = () => {};
  let settle: { resolve: (head: unknown) => void; reject: (reason: unknown) => void };
  const core = {
    Channel: class {
      constructor(onmessage: (message: unknown) => void) {
        say = onmessage;
      }
    },
    invoke(command: string, args: Omit<Call, "command">) {
      calls.push({ command, id: args.id, request: args.request });
      if (command !== "http_request") return Promise.resolve(null);
      return new Promise((resolve, reject) => (settle = { resolve, reject }));
    },
  } as unknown as NativeCore;
  return {
    calls,
    core,
    bytes: (text: string) => say(new TextEncoder().encode(text).buffer),
    end: (end: object = { done: true }) => say(end),
    head: (status = 200, headers: [string, string][] = []) =>
      settle.resolve({ status, statusText: "Text", headers, url: "https://example.org/end" }),
    fail: (reason: string) => settle.reject(reason),
  };
}

const own = (() => Promise.resolve(new Response("own"))) as typeof fetch;
const PAGE = "tauri://localhost/index.html";
/** Let the request reach the native side. */
const reached = () => new Promise((resolve) => setImmediate(resolve));

test("only requests to other servers go to the native side", async () => {
  const side = native();
  const from = (page: string) => desktopFetch(side.core, own, page);
  for (const [page, address] of [
    [PAGE, "/wasm/sparq_wasm_bg.wasm"],
    [PAGE, new URL("tauri://localhost/x.js")],
    [PAGE, "data:text/plain,x"],
    [PAGE, "blob:tauri://localhost/1"],
    [PAGE, "ipc://localhost/load_text"],
    ["http://tauri.localhost/", "http://ipc.localhost/load_text"],
    ["http://tauri.localhost/", "/wasm/sparq_wasm_bg.wasm"],
    [PAGE, "http://"],
  ] as const) {
    assert.equal(await (await from(page)(address)).text(), "own", String(address));
  }
  assert.deepEqual(side.calls, []);

  for (const address of [
    "https://example.org/a",
    new URL("http://localhost:3030/sparql"),
    new Request("https://example.org/a"),
  ]) {
    void from(PAGE)(address).catch(() => {});
  }
  await reached();
  assert.equal(side.calls.length, 3);
});

test("the native side gets the whole request, and the answer is an ordinary one", async () => {
  const side = native();
  const answer = desktopFetch(side.core, own, PAGE)("https://example.org/sparql", {
    method: "POST",
    headers: { Authorization: "Bearer k", "Content-Type": "application/sparql-query" },
    body: "ASK { ?é ?p ?o }",
    redirect: "error",
  });
  await reached();
  assert.deepEqual(side.calls[0].request, {
    url: "https://example.org/sparql",
    method: "POST",
    headers: [
      ["authorization", "Bearer k"],
      ["content-type", "application/sparql-query"],
    ],
    body: "ASK { ?é ?p ?o }",
    follow: false,
  });
  side.head(201, [["content-type", "text/turtle"]]);
  const response = await answer;
  assert.equal(response.status, 201);
  assert.equal(response.ok, true);
  assert.equal(response.headers.get("content-type"), "text/turtle");
  assert.equal(response.url, "https://example.org/end");
  side.bytes("<a:b> ");
  side.bytes("<a:b> <a:b> .");
  side.end();
  assert.equal(await response.text(), "<a:b> <a:b> <a:b> .");
});

test("a request without a body says so, and an empty answer has none", async () => {
  const side = native();
  const answer = desktopFetch(side.core, own, PAGE)("https://example.org/");
  await reached();
  assert.equal(side.calls[0].request?.body, null);
  assert.equal(side.calls[0].request?.follow, true);
  side.head(204);
  side.end();
  const response = await answer;
  assert.equal(response.status, 204);
  assert.equal(response.body, null);
});

test("a failure before the answer is a TypeError with the reason", async () => {
  const side = native();
  const answer = desktopFetch(side.core, own, PAGE)("https://example.org/");
  await reached();
  side.fail("You did not allow a connection to https://example.org.");
  await assert.rejects(answer, {
    name: "TypeError",
    message: "You did not allow a connection to https://example.org.",
  });
});

test("an answer that breaks off is an error, not a short answer", async () => {
  const side = native();
  const answer = desktopFetch(side.core, own, PAGE)("https://example.org/");
  await reached();
  side.head();
  side.bytes("half");
  side.end({ error: "The answer broke off." });
  await assert.rejects((await answer).text(), {
    name: "TypeError",
    message: "The answer broke off.",
  });
});

test("an abort reaches the native side at any time", async () => {
  const start = (signal: AbortSignal) => {
    const side = native();
    const answer = desktopFetch(side.core, own, PAGE)("https://example.org/", { signal });
    return { side, answer };
  };
  const commands = (side: ReturnType<typeof native>) => side.calls.map((c) => c.command);

  const early = start(AbortSignal.abort());
  await assert.rejects(early.answer, { name: "AbortError" });
  assert.deepEqual(commands(early.side), []);

  const waiting = new AbortController();
  const unanswered = start(waiting.signal);
  await reached();
  waiting.abort();
  await assert.rejects(unanswered.answer, { name: "AbortError" });
  assert.deepEqual(commands(unanswered.side), ["http_request", "cancel_http_request"]);
  assert.equal(unanswered.side.calls[1].id, unanswered.side.calls[0].id);

  const reading = new AbortController();
  const begun = start(reading.signal);
  await reached();
  begun.side.head();
  const response = await begun.answer;
  begun.side.bytes("half");
  reading.abort();
  begun.side.bytes("late");
  await assert.rejects(response.text(), { name: "AbortError" });
  assert.deepEqual(commands(begun.side), ["http_request", "cancel_http_request"]);

  // After the end there is nothing left to stop.
  const late = new AbortController();
  const whole = start(late.signal);
  await reached();
  whole.side.head();
  whole.side.bytes("whole");
  whole.side.end();
  const finished = await whole.answer;
  late.abort();
  assert.equal(await finished.text(), "whole");
  assert.deepEqual(commands(whole.side), ["http_request"]);
});

test("a reader that stops early stops the request", async () => {
  const side = native();
  const answer = desktopFetch(side.core, own, PAGE)("https://example.org/");
  await reached();
  side.head();
  await (await answer).body?.cancel();
  assert.equal(side.calls[1].command, "cancel_http_request");
  side.bytes("late");
  side.end();
});
