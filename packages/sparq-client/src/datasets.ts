import { resolveWasmAsset } from "./index.js";
import { forgetWasm, initWasm } from "./wasm-glue.js";

export type Position = [number, number];
export type GeoShape =
  | { type: "Point"; coordinates: Position }
  | { type: "LineString" | "MultiPoint"; coordinates: Position[] }
  | { type: "Polygon" | "MultiLineString"; coordinates: Position[][] }
  | { type: "MultiPolygon"; coordinates: Position[][][] }
  | { type: "GeometryCollection"; geometries: GeoShape[] };

export interface GeoDataset {
  query(sparql: string, topologyProperties: boolean): string;
  shape(value: string, datatype: string): GeoShape;
  free(): void;
}

export interface VectorStats {
  dimension: number;
  loaded: number;
  notInData: number;
}

export interface VectorHit {
  iri: string;
  label: string | null;
  score: number;
}

export interface VectorDataset {
  /** Compares spelling, not meaning. */
  embedLabels(dimension: number): number;
  loadVectors(json: string): VectorStats;
  nearest(iri: string, k: number): VectorHit[];
  query(sparql: string): string;
  free(): void;
}

export type DatasetConstructor<T> = new (data: string, format: string) => T;

// Share the module, never the dataset. Each tool owns and frees its own graph.
function loader<T>(name: string, key?: string): (base: string) => Promise<T> {
  const loads = new Map<string, Promise<T>>();
  async function load(base: string): Promise<T> {
    const stem = `${name}/sparq_${name}_wasm`;
    const glue = await resolveWasmAsset(`${stem}.js`, base);
    const wasm = await resolveWasmAsset(`${stem}_bg.wasm`, base);
    const mod = await initWasm(glue, new URL(wasm, window.location.href));
    // A trap invalidates every handle sharing this instance, including free().
    let broken = false;
    function invoke<R>(call: () => R): R {
      if (!broken) {
        try {
          return call();
        } catch (e) {
          if (!(e instanceof WebAssembly.RuntimeError)) throw e;
          broken = true;
          loads.delete(base);
          forgetWasm(glue);
        }
      }
      throw new Error("The WebAssembly module stopped. Reopen the tool or reload the page.");
    }
    const handle = (value: object) => new Proxy(value, {
      get(instance, property) {
        const member = Reflect.get(instance, property);
        if (typeof member !== "function") return member;
        return (...args: unknown[]) => {
          if (broken && property === "free") return;
          return invoke(() => member.apply(instance, args));
        };
      },
    });
    const guarded = Object.fromEntries(Object.entries(mod).map(([name, member]) => [
      name,
      typeof member !== "function" ? member : new Proxy(member, {
        apply: (target, self, args) => invoke(() => Reflect.apply(target, self, args)),
        construct: (target, args) => handle(invoke(() => Reflect.construct(target, args))),
      }),
    ]));
    return (key ? guarded[key] : guarded) as T;
  }
  return (base: string) => {
    let pending = loads.get(base);
    if (!pending) {
      pending = load(base).catch((error: unknown) => {
        loads.delete(base);
        throw error;
      });
      loads.set(base, pending);
    }
    return pending;
  };
}

export const geoDataset = loader<DatasetConstructor<GeoDataset>>("geo", "GeoDataset");
export const vectorDataset = loader<DatasetConstructor<VectorDataset>>("vectors", "VectorDataset");

export type Containment = "contains" | "notContained" | "unknown";

export interface PolicyRequest {
  on(target: string): void;
  by(party: string): void;
  with(operand: string, kind: string, value: string): void;
  discharge(action: string): void;
  free(): void;
}

export interface PolicyDecision {
  readonly allow: boolean;
  readonly matchedRules: string[];
  readonly unmetConstraints: string[];
  free(): void;
}

export interface Policy {
  readonly iri: string | undefined;
  rules(): string;
  detectConflicts(): string;
  conflictAdmissibility(): string | undefined;
  contains(other: Policy): Containment;
  evaluate(request: PolicyRequest): PolicyDecision;
  preview(action: string, target: string, party: string): PolicyDecision;
  previewGraph(graph: string, party: string): PolicyDecision;
  free(): void;
}

export interface PolicyModule {
  Policy: DatasetConstructor<Policy>;
  Request: new (action: string) => PolicyRequest;
  wrapForView(query: string): string;
}

export interface ProvModule {
  derive(data: string, format: string, query: string, options: string): string;
  /** `answer` is JSON: names of variables with their terms as text. Undefined if it is there. */
  explainMissing(data: string, format: string, query: string, answer: string): string | undefined;
}

export interface FedClientModule {
  plan(request: string): string;
}

export const policyModule = loader<PolicyModule>("policy");
export const provModule = loader<ProvModule>("prov");
export const fedClientModule = loader<FedClientModule>("fedclient");
