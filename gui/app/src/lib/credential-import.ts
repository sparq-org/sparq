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
const literalQuery = `ASK {
  { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } }
  FILTER(DATATYPE(?o) = <http://www.w3.org/1999/02/22-rdf-syntax-ns#JSON>)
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

function hasEnvelope(document: object) {
  const stack: unknown[] = [document];
  while (stack.length) {
    const value = stack.pop();
    if (!value || typeof value !== "object") continue;
    if (!Array.isArray(value) && isEnvelope(value as Record<string, unknown>)) return true;
    for (const child of Object.values(value)) stack.push(child);
  }
  return false;
}

function namesContext(document: object) {
  const stack: [unknown, boolean][] = [[document, false]];
  while (stack.length) {
    const [value, context] = stack.pop()!;
    if (context && typeof value === "string") return true;
    if (Array.isArray(value)) {
      for (const item of value) stack.push([item, context]);
    } else if (value && typeof value === "object") {
      for (const [key, child] of Object.entries(value)) stack.push([child, key === "@context" || key === "@import"]);
    }
  }
  return false;
}

export function loadWithContexts(Store: WasmStoreCtor, text: string, format = "jsonld", preserve = true) {
  // A paste can keep the byte order mark that reading a file removes.
  text = text.replace(/^\uFEFF/, "");
  const start = text.trimStart();
  if (/^eyJ[\w-]*\.[\w-]+\.[\w-]*(?:~|$)/.test(start.trimEnd())) throw new Error(JWT_MESSAGE);
  if (!start.startsWith("{") && !start.startsWith("[")) return null;
  let document: Record<string, unknown>;
  try {
    document = JSON.parse(text);
  } catch {
    return null;
  }
  const possibleData = text.includes("data:") || text.includes("\\u");
  if (!possibleData && (format !== "jsonld" || !namesContext(document))) return null;
  let store;
  try {
    store = preserve ? Store.loadDatasetWithContexts(text, pairs) : Store.loadJsonLdWithContexts(text, pairs);
  } catch (error) {
    if (format !== "jsonld") return null;
    const message = error instanceof Error ? error.message : String(error);
    const missing = /remote @context <(.*)> was not supplied/s.exec(message);
    if (missing) throw unknown(missing[1]);
    throw error;
  }
  // An envelope whose terms no context defines leaves no statements. In a JSON literal it is data.
  const envelope = store.ask(envelopeQuery) || (hasEnvelope(document) && !store.ask(literalQuery));
  if (!envelope && format === "jsonld") return store;
  store.free();
  if (envelope) throw new Error(JWT_MESSAGE);
  return null;
}
