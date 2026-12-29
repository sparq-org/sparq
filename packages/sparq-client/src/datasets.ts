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
function loader<T extends object>(name: string, key: string) {
  const loads = new Map<string, Promise<DatasetConstructor<T>>>();
  async function load(base: string): Promise<DatasetConstructor<T>> {
    const stem = `${name}/sparq_${name}_wasm`;
    const glue = await resolveWasmAsset(`${stem}.js`, base);
    const wasm = await resolveWasmAsset(`${stem}_bg.wasm`, base);
    const mod = await initWasm(glue, new URL(wasm, window.location.href));
    const Dataset = (mod as typeof mod & Record<string, DatasetConstructor<T>>)[key];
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
    return new Proxy(Dataset, {
      construct(target, [data, format]) {
        const dataset = invoke(() => new target(data, format));
        return new Proxy(dataset, {
          get(instance, property) {
            const value = Reflect.get(instance, property);
            if (typeof value !== "function") return value;
            return (...args: unknown[]) => {
              if (broken && property === "free") return;
              return invoke(() => value.apply(instance, args));
            };
          },
        });
      },
    });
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

export const geoDataset = loader<GeoDataset>("geo", "GeoDataset");
export const vectorDataset = loader<VectorDataset>("vectors", "VectorDataset");
