import { parseEndpointUrl, type FedClientModule, type FetchOutcome, type PlanNode } from "@sparq/client";

import { formatCardinality } from "./plan-view.js";

export interface SourceDraft {
  url: string;
  interface: "sparql" | "brtpf" | "tpf";
  maxBindings: string;
  serviceDescription: string;
  void: string;
}

export const EMPTY_SOURCE: SourceDraft = {
  url: "", interface: "sparql", maxBindings: "", serviceDescription: "", void: "",
};

export const SAMPLE_QUERY = `SELECT ?title ?price ?currency WHERE {
  ?book <urn:title> ?title ; <urn:year> ?year ; <urn:price> ?price .
  OPTIONAL { ?book <urn:currency> ?currency }
  FILTER (?year >= 2000 && ?price < 50)
} ORDER BY ?price LIMIT 20`;

const VOID = "@prefix void: <http://rdfs.org/ns/void#> .\n";
export const SAMPLE_SOURCES: SourceDraft[] = [
  {
    ...EMPTY_SOURCE, url: "https://catalogue.example/sparql",
    serviceDescription: `@prefix sd: <http://www.w3.org/ns/sparql-service-description#> .
<> a sd:Service ; sd:supportedLanguage sd:SPARQL11Query .`,
    void: VOID + `<> void:propertyPartition
  [ void:property <urn:title> ; void:triples 900 ],
  [ void:property <urn:year> ; void:triples 860 ] .`,
  },
  {
    ...EMPTY_SOURCE, url: "https://offers.example/fragments", interface: "brtpf", maxBindings: "12",
    void: VOID + "<> void:propertyPartition [ void:property <urn:price> ; void:triples 300 ] .",
  },
  {
    ...EMPTY_SOURCE, url: "https://currency.example/fragments", interface: "tpf",
    void: VOID + "<> void:propertyPartition [ void:property <urn:currency> ; void:triples 270 ] .",
  },
];

type Join = { estimatedRows: number | null } & (
  | { pattern: number }
  | { algorithm: string; estimatedCost: number | null; left: Join; right: Join }
);

/** Work for the client itself: the result of an earlier step, or an operator over such results. */
export type Local = { step: number } | { operator: string; parts: Local[] };

interface Request {
  source: number;
  patterns: number[];
  exclusive: boolean;
  fragment: boolean;
  query: string;
  pushedFilters: number[];
  localFilters: number[];
}

/** A step in which sources are asked. It needs only the solutions with these `values`. */
export interface AskStep {
  values: string[];
  repeated: boolean;
  selection: { text: string; kept: { source: number; estimatedRows: number | null }[]; pruned: number[] }[];
  filters: string[];
  requests: Request[];
  /** Null if each source answers the whole step. */
  plan: { root: Join; estimatedCost: number | null; joinOrder: number[] } | null;
}

export interface FederatedPlan {
  sources: { url: string; interface: SourceDraft["interface"]; bindBlockSize: number; hasPartitions: boolean }[];
  steps: (AskStep | { local: Local })[];
}

/** One operator with what it works on. Without `inputs`, that is the result of the operator before. */
export interface Operation { operator: string; inputs: (number | Operation[])[] }

/** The operators in the order in which they run. `inputs` has numbers of steps, from 0. */
export function operations(local: Local): Operation[] {
  if ("step" in local) return [{ operator: "", inputs: [local.step] }];
  const [first, ...others] = local.parts;
  if (first && !others.length && "operator" in first) {
    return [...operations(first), { operator: local.operator, inputs: [] }];
  }
  const inputs = local.parts.map((part) => "step" in part ? part.step : operations(part));
  return [{ operator: local.operator, inputs }];
}

/** Requests that differ only in the source, together. */
export function requestGroups(requests: Request[]): (Omit<Request, "source"> & { sources: number[] })[] {
  const groups = new Map<string, Omit<Request, "source"> & { sources: number[] }>();
  for (const { source, ...request } of requests) {
    const key = JSON.stringify(request);
    const group = groups.get(key);
    if (group) group.sources.push(source);
    else groups.set(key, { ...request, sources: [source] });
  }
  return [...groups.values()];
}

export function joinTree(node: Join): PlanNode {
  const leaf = "pattern" in node;
  let operator: string;
  if (leaf) {
    operator = `Pattern ${node.pattern + 1}`;
  } else {
    const cost = node.estimatedCost === null ? "No statistics" : `estimated cost ${formatCardinality(node.estimatedCost)}`;
    operator = `${node.algorithm} join · ${cost}`;
  }
  return {
    operator,
    estimated: node.estimatedRows,
    actual: null, nanos: null, qError: null,
    children: leaf ? [] : [joinTree(node.left), joinTree(node.right)],
  };
}

export function planFederation(module: FedClientModule, query: string, drafts: SourceDraft[]): FederatedPlan {
  const sources = drafts.map((draft, i) => {
    const endpoint = parseEndpointUrl(draft.url);
    if (!endpoint) throw new Error(`Source ${i + 1} needs an HTTP or HTTPS URL.`);
    const url = endpoint.href;
    const value = draft.maxBindings.trim();
    let maxBindings: number | undefined;
    if (draft.interface === "brtpf" && value) {
      maxBindings = Number(value);
      if (value.length > 10 || !/^[0-9]+$/.test(value) || maxBindings < 1 || maxBindings > 0xffffffff) {
        throw new Error(`Source ${i + 1} needs a positive 32-bit binding count.`);
      }
    }
    return { ...draft, url, maxBindings };
  });
  return JSON.parse(module.plan(JSON.stringify({ query, sources })));
}

type Documents = Record<"serviceDescription" | "void", FetchOutcome<string>>;

/** Each document can be absent independently. Keep any RDF already in the editor. */
export function mergeDescriptors(draft: SourceDraft, documents: Documents) {
  const source = { ...draft };
  const messages = [];
  for (const key of ["serviceDescription", "void"] as const) {
    const name = key === "void" ? "VoID" : "Service description";
    const result = documents[key];
    if (result.status !== "ok") {
      const reason = result.status === "not-exposed" ? "not exposed"
        : result.status === "unauthorized" ? "authentication required" : result.message;
      messages.push(`${name} · ${reason}`);
    } else if (draft[key].trim()) {
      messages.push(`${name} kept. Clear the editor to read a new copy.`);
    } else {
      source[key] = result.data;
      messages.push(`${name} loaded.`);
    }
  }
  return { source, notice: messages.join(" ") };
}
