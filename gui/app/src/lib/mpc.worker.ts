// A run blocks its thread, and a WebAssembly trap ends its module. The panel starts a new worker
// after either one.

import { initWasm } from "@sparq/client";

import { jointAnswer, type JointResult, type MpcModule } from "./mpc.js";

export interface MpcRequest { glue: string; wasm: string; query: string; graphs: [string, string][] }
export type MpcReply = { result: JointResult } | { error: string };

type Glue = MpcModule & { default(options: { module_or_path: string | URL }): Promise<unknown> };

addEventListener("message", async ({ data }: MessageEvent<MpcRequest>) => {
  let reply: MpcReply;
  try {
    const api = await initWasm<Glue>(data.glue, new URL(data.wasm));
    reply = { result: jointAnswer(api, data.query, data.graphs) };
  } catch (e) {
    reply = { error: e instanceof Error ? e.message : String(e) };
  }
  postMessage(reply);
});
