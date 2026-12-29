import type { WasmStoreCtor } from "@sparq/client";
import { contexts } from "./contexts/index.js";
import { JWT_MESSAGE } from "./rdf-format.js";

const VC = "https://www.w3.org/2018/credentials#";
const envelopes = ["EnvelopedVerifiableCredential", "EnvelopedVerifiablePresentation"];
const envelopeQuery = `ASK {
  VALUES ?type { ${envelopes.map((t) => `<${VC}${t}>`).join(" ")} }
  { ?id a ?type } UNION { GRAPH ?g { ?id a ?type } }
  FILTER(STRSTARTS(STR(?id), "data:"))
}`;
const pairs = Array.from(contexts, ([url, context]) => [url, JSON.stringify({ "@context": context })]);

function unknown(url: string) {
  return new Error(`Unknown context <${url}>. Put the context in the document, or import the credential as Turtle or N-Quads.`);
}

function isEnvelope(node: Record<string, unknown>) {
  const id = node.id ?? node["@id"];
  const type = node.type ?? node["@type"];
  return typeof id === "string" && id.startsWith("data:") &&
    (Array.isArray(type) ? type : [type]).some((t) =>
      envelopes.some((name) => t === name || t === VC + name));
}

function namesContext(document: object) {
  const stack: [unknown, boolean][] = [[document, false]];
  while (stack.length) {
    const [value, context] = stack.pop()!;
    if (context && typeof value === "string") return true;
    if (Array.isArray(value)) {
      for (const item of value) stack.push([item, context]);
    } else if (value && typeof value === "object") {
      for (const [key, child] of Object.entries(value)) stack.push([child, key === "@context"]);
    }
  }
  return false;
}

export function loadWithContexts(Store: WasmStoreCtor, text: string, format = "jsonld", preserve = true) {
  const start = text.trimStart();
  if (/^eyJ[\w-]*\.[\w-]+\.[\w-]*(?:~|$)/.test(start.trimEnd())) throw new Error(JWT_MESSAGE);
  if (!start.startsWith("{") && !start.startsWith("[")) return null;
  let document: Record<string, unknown>;
  try {
    document = JSON.parse(text);
  } catch {
    return null;
  }
  // A bare envelope would expand to no triples.
  if (!("@context" in document) && isEnvelope(document)) throw new Error(JWT_MESSAGE);
  const remote = namesContext(document);
  const possibleData = text.includes("data:") || text.includes("\\u");
  if (!possibleData && (format !== "jsonld" || (!remote && !text.includes("@import")))) return null;
  let store;
  try {
    if (remote) {
      store = preserve ? Store.loadDatasetWithContexts(text, pairs) : Store.loadJsonLdWithContexts(text, pairs);
    } else {
      store = preserve ? Store.loadDataset(text, "jsonld") : Store.load(text, "jsonld");
    }
  } catch (error) {
    if (format !== "jsonld") return null;
    const message = error instanceof Error ? error.message : String(error);
    const missing = /remote @context <([^>]*)> was not supplied/.exec(message);
    if (missing) throw unknown(missing[1]);
    // The guard rejects @import before parsing. Only attribute a URL at the root.
    const context = document["@context"];
    const imported = (context as Record<string, unknown> | null)?.["@import"];
    if (typeof imported === "string" && message.includes("@import is not accepted") && !contexts.has(imported)) {
      throw unknown(imported);
    }
    throw error;
  }
  const envelope = store.ask(envelopeQuery);
  if (!envelope && format === "jsonld") return store;
  store.free();
  if (envelope) throw new Error(JWT_MESSAGE);
  return null;
}
