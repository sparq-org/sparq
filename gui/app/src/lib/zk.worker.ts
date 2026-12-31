// Proving blocks its thread for seconds, so the whole exchange runs here. Its state ends with
// the worker: to stop a proof, or after a WebAssembly trap, terminate it and start another.

import { initWasm } from "@sparq/client";

import { exchange, type Exchange, type ExchangeInput, type ExchangeResult, type Step, type ZkModule } from "./zk-exchange.js";

export type ZkRequest =
  | { kind: "run"; glue: string; wasm: string; input: ExchangeInput }
  | { kind: "resend" | "alter" };

export type ZkReply =
  | { kind: "step"; step: Step }
  | { kind: "result"; result: ExchangeResult }
  | { kind: "refused"; reason: string }
  | { kind: "error"; message: string };

const reply = (message: ZkReply) => postMessage(message);
type Glue = ZkModule & { default(options: { module_or_path: string | URL }): Promise<unknown> };
let last: Exchange | undefined;

addEventListener("message", async ({ data }: MessageEvent<ZkRequest>) => {
  try {
    if (data.kind === "run") {
      const api = await initWasm<Glue>(data.glue, new URL(data.wasm));
      last = await exchange(api, data.input, (step) => reply({ kind: "step", step }));
      reply({ kind: "result", result: last.result });
    } else if (last) {
      reply({ kind: "refused", reason: await last[data.kind]() });
    }
  } catch (e) {
    reply({ kind: "error", message: e instanceof Error ? e.message : String(e) });
  }
});
