export { BranchKeys } from "../wasm/sparq_e2ee_wasm.js";
export { IndexedDbStore } from "./indexeddb.js";
export { Replica } from "./replica.js";
export { WebSocketTransport } from "./websocket.js";

import load from "../wasm/sparq_e2ee_wasm.js";

let loaded;

/**
 * Load the WebAssembly module. Wait for this before you use anything else from here.
 * @param {RequestInfo | URL | BufferSource | WebAssembly.Module} [module] if it is not next to
 *   the JavaScript files
 */
export function init(module) {
  loaded ??= load(module === undefined ? undefined : { module_or_path: module }).then(
    () => undefined,
    (error) => {
      loaded = undefined;
      throw error;
    },
  );
  return loaded;
}
