// Unit tests for the Ask bar's model client: what is sent where, and what an answer turns into.
//
// Run via:   npm run test:unit   (gui/app)
import { afterEach, test } from "node:test";
import assert from "node:assert/strict";

import {
  complete, isPlaintext, listModels, modelHost, serviceProblem, type ModelService,
} from "./model-client.js";

const KEY = "sk-secret-123";
const anthropic: ModelService = { kind: "anthropic", address: "", key: KEY, model: "some-model" };
const openai: ModelService = { ...anthropic, kind: "openai" };
const local: ModelService = {
  kind: "other", address: "http://localhost:11434/v1/", key: "", model: "small",
};

type Call = { url: string; init: RequestInit };
const realFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = realFetch;
});

/** Answers every request with this and records what was asked. */
function serve(body: unknown, status = 200): Call[] {
  const calls: Call[] = [];
  globalThis.fetch = async (url, init) => {
    calls.push({ url: String(url), init: init ?? {} });
    return new Response(typeof body === "string" ? body : JSON.stringify(body), { status });
  };
  return calls;
}

const says = (content: unknown, more = {}) => ({ choices: [{ message: { content }, ...more }] });
const sentBody = (call: Call) => JSON.parse(String(call.init.body));

test("a prompt to Anthropic carries the key in its own header", async () => {
  const calls = serve({
    content: [{ type: "thinking", thinking: "hm" }, { type: "text", text: "SELECT " }, { type: "text", text: "1" }],
    stop_reason: "end_turn",
  });
  assert.equal(await complete(anthropic, "Who?"), "SELECT 1");
  assert.equal(calls[0].url, "https://api.anthropic.com/v1/messages");
  assert.deepEqual(calls[0].init.headers, {
    "content-type": "application/json",
    "x-api-key": KEY,
    "anthropic-version": "2023-06-01",
    "anthropic-dangerous-direct-browser-access": "true",
  });
  const { max_tokens, ...body } = sentBody(calls[0]);
  assert.deepEqual(body, { model: "some-model", messages: [{ role: "user", content: "Who?" }] });
  assert.ok(max_tokens > 0);
});

test("other services get a chat completion, with a key only if there is one", async () => {
  const calls = serve(says("ASK {}"));
  assert.equal(await complete(openai, "Who?"), "ASK {}");
  assert.equal(await complete(local, "Who?"), "ASK {}");
  assert.deepEqual(calls.map((c) => c.url), [
    "https://api.openai.com/v1/chat/completions", "http://localhost:11434/v1/chat/completions",
  ]);
  assert.deepEqual(calls.map((c) => c.init.headers), [
    { "content-type": "application/json", authorization: `Bearer ${KEY}` },
    { "content-type": "application/json" },
  ]);
  assert.deepEqual(sentBody(calls[1]), { model: "small", messages: [{ role: "user", content: "Who?" }] });
});

test("a request follows no redirect and sends no cookies or address of the page", async () => {
  const calls = serve(says("x"));
  await complete(openai, "Who?");
  const { redirect, credentials, referrerPolicy } = calls[0].init;
  assert.deepEqual([redirect, credentials, referrerPolicy], ["error", "omit", "no-referrer"]);
});

test("the models are listed by name", async () => {
  const calls = serve({ data: [{ id: "b" }, { id: "a" }, { name: "no id" }, null] });
  assert.deepEqual(await listModels(anthropic), ["b", "a"]);
  assert.deepEqual(await listModels(local), ["b", "a"]);
  assert.deepEqual(calls.map((c) => c.url), [
    "https://api.anthropic.com/v1/models?limit=1000", "http://localhost:11434/v1/models",
  ]);
  assert.equal(calls[0].init.method, undefined);
  serve({});
  assert.deepEqual(await listModels(local), []);
});

test("a refused, cut off or empty reply is an error and not a query", async () => {
  const cases: [ModelService, unknown, RegExp][] = [
    [anthropic, { content: [], stop_reason: "refusal" }, /declined/],
    [anthropic, { content: [{ type: "text", text: "SEL" }], stop_reason: "max_tokens" }, /cut off/],
    [anthropic, { content: [{ type: "thinking" }], stop_reason: "end_turn" }, /empty/],
    [anthropic, {}, /empty/],
    [openai, says("SEL", { finish_reason: "length" }), /cut off/],
    [openai, says(null, { finish_reason: "content_filter" }), /declined/],
    [openai, { choices: [{ message: { content: null, refusal: "No." } }] }, /declined/],
    [openai, says(" "), /empty/],
    [openai, { choices: [] }, /empty/],
    [openai, null, /empty/],
    [openai, "<html>", /api\.openai\.com did not answer with JSON/],
  ];
  for (const [service, body, reason] of cases) {
    serve(body);
    await assert.rejects(complete(service, "Who?"), reason, JSON.stringify(body));
  }
});

test("an error names the host and the reason, never the key", async () => {
  const error = async (service: ModelService, body: unknown, status: number) => {
    serve(body, status);
    try {
      await complete(service, "Who?");
    } catch (e) {
      return (e as Error).message;
    }
    return assert.fail("no error");
  };
  assert.equal(
    await error(openai, { error: { message: `Incorrect key:\n ${KEY}.` } }, 401),
    "api.openai.com refused the key: Incorrect key: ….",
  );
  assert.equal(
    await error(local, { error: "model not found" }, 404),
    "localhost:11434 answered 404: model not found",
  );
  assert.equal(await error(anthropic, "Bad gateway", 502), "api.anthropic.com answered 502.");
  const long = await error(anthropic, { error: { message: "x".repeat(5_000) } }, 400);
  assert.ok(long.length < 400 && long.endsWith("…"));
});

test("a failed connection says what to check, and Stop stays Stop", async () => {
  globalThis.fetch = async () => {
    throw new TypeError("Failed to fetch");
  };
  await assert.rejects(complete(local, "Who?"), /No answer from localhost:11434.*OLLAMA_ORIGINS=/);
  await assert.rejects(complete(openai, "Who?"), /No answer from api\.openai\.com.*CORS/);

  const controller = new AbortController();
  const stop = new Error("stop");
  globalThis.fetch = async (_, init) => {
    controller.abort(stop);
    throw init?.signal?.reason;
  };
  await assert.rejects(complete(openai, "Who?", controller.signal), stop);
});

test("nothing is sent before the service is complete, nor a key in the clear", async () => {
  const calls = serve(says("x"));
  const cases: [Partial<ModelService>, RegExp | null][] = [
    [{ address: "" }, /address/],
    [{ address: "ftp://models.example" }, /address/],
    [{ address: "https://me:pw@models.example/v1" }, /key field/],
    [{ kind: "anthropic", key: " " }, /key/],
    [{ kind: "openai", key: "" }, /key/],
    [{ address: "http://models.example/v1", key: KEY }, /https/],
    [{ address: "http://models.example/v1" }, null],
    [{ address: "https://models.example/v1", key: KEY }, null],
    [{ address: "http://127.0.0.1:8080/v1", key: KEY }, null],
  ];
  for (const [change, reason] of cases) {
    const service = { ...local, ...change };
    if (reason) {
      assert.match(serviceProblem(service) ?? "", reason, JSON.stringify(change));
      await assert.rejects(complete(service, "Who?"), reason);
      await assert.rejects(listModels(service), reason);
    } else {
      assert.equal(serviceProblem(service), null, JSON.stringify(change));
    }
  }
  assert.equal(calls.length, 0);
});

test("the host is shown, and whether the way there is encrypted", () => {
  assert.equal(modelHost(anthropic), "api.anthropic.com");
  assert.equal(modelHost(local), "localhost:11434");
  assert.equal(modelHost({ ...local, address: "nowhere" }), null);
  assert.equal(isPlaintext(local), false);
  assert.equal(isPlaintext(openai), false);
  assert.equal(isPlaintext({ ...local, address: "http://models.example" }), true);
});
