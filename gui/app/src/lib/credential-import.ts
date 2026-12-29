import type { WasmStoreCtor } from "@sparq/client";
import { contexts } from "./contexts/index.js";

const JWT = "Signed JWT credentials cannot be imported yet.";
const pairs = Array.from(contexts, ([url, context]) => [url, JSON.stringify({ "@context": context })]);

function unknown(url: string) {
  return new Error(`Unknown context <${url}>. Put the context in the document, or import the credential as Turtle or N-Quads.`);
}

function isEnvelope(node: Record<string, unknown>) {
  const id = node.id ?? node["@id"];
  const type = node.type ?? node["@type"];
  return typeof id === "string" && id.startsWith("data:") &&
    (Array.isArray(type) ? type : [type]).some((t) =>
      t === "EnvelopedVerifiableCredential" ||
      t === "https://www.w3.org/2018/credentials#EnvelopedVerifiableCredential");
}

// Only the parser knows whether a URL is needed or just data in a JSON literal.
export function loadWithContexts(Store: WasmStoreCtor, text: string, format = "jsonld") {
  const start = text.trimStart();
  if (/^eyJ[\w-]*\.[\w-]+\.[\w-]*(?:~|$)/.test(start.trimEnd())) throw new Error(JWT);
  if (!start.startsWith("{") && !start.startsWith("[")) return null;
  if (!text.includes("@context") && !text.includes("EnvelopedVerifiableCredential") && !text.includes("\\u")) return null;
  let document: unknown;
  try {
    document = JSON.parse(text);
  } catch {
    return null;
  }
  const stack: [unknown, boolean][] = [[document, false]];
  let remote = false;
  let imported: string | undefined;
  while (stack.length) {
    const [value, context] = stack.pop()!;
    if (context && typeof value === "string") {
      remote = true;
    } else if (Array.isArray(value)) {
      for (const item of value) stack.push([item, context]);
    } else if (value && typeof value === "object") {
      if (isEnvelope(value as Record<string, unknown>)) throw new Error(JWT);
      for (const [key, child] of Object.entries(value)) {
        if (context && key === "@import" && typeof child === "string") imported = child;
        stack.push([child, key === "@context"]);
      }
    }
  }
  if (format !== "jsonld" || (!remote && !imported)) return null;

  try {
    return Store.loadDatasetWithContexts(text, pairs);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    const missing = /remote @context <([^>]*)> was not supplied/.exec(message);
    if (missing) throw unknown(missing[1]);
    // The input guard rejects @import before the loader can request its URL.
    if (imported && message.includes("@import is not accepted") && !contexts.has(imported)) {
      throw unknown(imported);
    }
    throw error;
  }
}
