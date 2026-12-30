/** What the wasm-pack `--target web` glue of a bundle exports for its initialisation. */
interface Glue {
  default: () => Promise<unknown>;
  initSync: (module: { module: WebAssembly.Module }) => unknown;
}

declare const process: { versions?: { node?: string } } | undefined;

/**
 * A loader for a wasm bundle that is not part of the main one. The first call imports the glue
 * and initialises it, in Node from the bytes at `wasm()`, elsewhere by `fetch` relative to the
 * glue. Later calls share that load, except that a failed one is tried again.
 * @internal
 */
export function lazyBundle<M extends Glue>(importGlue: () => Promise<M>, wasm: () => URL): () => Promise<M> {
  let loading: Promise<M> | undefined;
  const load = async (): Promise<M> => {
    const mod = await importGlue();
    if (typeof process !== 'undefined' && process?.versions?.node) {
      const { readFile } = await import('node:fs/promises');
      mod.initSync({ module: await WebAssembly.compile(await readFile(wasm())) }); // see ./wasm.ts
    } else {
      await mod.default();
    }
    return mod;
  };
  return () => {
    if (!loading) {
      loading = load();
      loading.catch(() => {
        loading = undefined;
      });
    }
    return loading;
  };
}
