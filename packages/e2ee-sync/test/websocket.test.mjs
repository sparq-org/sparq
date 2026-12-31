// The transport on a socket that does what the test says.
import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";
import { WebSocketTransport } from "../src/websocket.js";

let socket;

class FakeSocket {
  bufferedAmount = 0;
  sent = [];
  constructor(url) {
    this.url = url;
    socket = this;
  }
  send(frame) {
    this.sent.push([...frame]);
  }
  close() {
    queueMicrotask(() => this.onclose({ code: 1005 }));
  }
  receive(...bytes) {
    this.onmessage({ data: new Uint8Array(bytes).buffer });
  }
}

globalThis.WebSocket = FakeSocket;
beforeEach(() => {
  mock.timers.enable({ apis: ["setTimeout", "Date"] });
});
afterEach(() => mock.reset());

async function connect(options) {
  const connecting = WebSocketTransport.connect("ws://broker/", options);
  socket.onopen();
  return connecting;
}

/** Let promises settle. */
async function settle() {
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

test("frames come in order, and one that is late is not lost", async () => {
  const link = await connect({ patience: 100 });
  assert.equal(socket.binaryType, "arraybuffer");
  const first = link.next();
  mock.timers.tick(100);
  assert.equal(await first, undefined);
  socket.receive(1);
  socket.receive(2, 3);
  assert.deepEqual([[...(await link.next())], [...(await link.next())]], [[1], [2, 3]]);
  const waiting = link.next();
  socket.receive(4);
  assert.deepEqual([...(await waiting)], [4]);
});

test("a wait can be ended", async () => {
  const link = await connect();
  link.wake();
  const waiting = link.next();
  link.wake();
  assert.equal(await waiting, undefined);
});

test("what came before the end is delivered, then the end", async () => {
  const link = await connect();
  socket.receive(1);
  socket.onclose({ code: 1006 });
  assert.deepEqual([...(await link.next())], [1]);
  await assert.rejects(link.next(), /1006/);
  await assert.rejects(link.send(new Uint8Array(1)), /1006/);
  assert.deepEqual(socket.sent, []);
});

test("a wait ends with the connection", async () => {
  const link = await connect();
  const waiting = link.next();
  link.close();
  await assert.rejects(waiting, /is closed/);
});

test("a text message or a flood ends the connection", async () => {
  let link = await connect();
  socket.onmessage({ data: "text" });
  await assert.rejects(link.next(), /protocol/);

  link = await connect();
  const chunk = new ArrayBuffer(16 << 20);
  for (let i = 0; i < 4; i++) socket.onmessage({ data: chunk });
  // What was read makes room.
  await link.next();
  socket.onmessage({ data: chunk });
  for (let i = 0; i < 4; i++) assert.equal((await link.next()).length, chunk.byteLength);
  for (let i = 0; i < 5; i++) socket.onmessage({ data: chunk });
  for (let i = 0; i < 4; i++) await link.next();
  await assert.rejects(link.next(), /protocol/);
});

test("sending waits for the network, and gives up if nothing moves", async () => {
  const link = await connect({ patience: 100 });
  let done = false;
  socket.bufferedAmount = 3 << 20;
  const sending = link.send(new Uint8Array([7])).then(() => (done = true));
  for (const left of [2.5, 2, 1.5]) {
    for (let i = 0; i < 4; i++) {
      await settle();
      mock.timers.tick(20);
    }
    assert.equal(done, false);
    socket.bufferedAmount = left * (1 << 20);
  }
  await settle();
  socket.bufferedAmount = 0;
  mock.timers.tick(20);
  await sending;
  assert.deepEqual(socket.sent, [[7]]);

  socket.bufferedAmount = 2 << 20;
  const stuck = assert.rejects(link.send(new Uint8Array([8])), /takes no more/);
  for (let i = 0; i < 10; i++) {
    await settle();
    mock.timers.tick(20);
  }
  await stuck;
});

test("connecting fails if the broker refuses or the signal aborts", async () => {
  const refused = WebSocketTransport.connect("ws://broker/");
  socket.onclose({ code: 1006 });
  await assert.rejects(refused, /1006/);

  const stop = new AbortController();
  const connecting = WebSocketTransport.connect("ws://broker/", { signal: stop.signal });
  stop.abort(new Error("stopped"));
  await assert.rejects(connecting, /stopped/);
  await assert.rejects(
    WebSocketTransport.connect("ws://broker/", { signal: stop.signal }),
    /stopped/,
  );
  const link = await connect({ signal: new AbortController().signal });
  assert.equal(await Promise.race([link.next(), settle()]), undefined);
});
