const failures = new Map<string, number>();

export function forgetWasm(glue: string) {
  failures.set(glue, (failures.get(glue) ?? 0) + 1);
}

interface Glue {
  default(options: { module_or_path: string | URL }): Promise<unknown>;
}

/** A browser may remember a failed import for the lifetime of its URL. */
export async function initWasm<T extends Glue>(glue: string, wasm: string | URL): Promise<T> {
  const attempt = failures.get(glue);
  const url = attempt ? `${glue}?retry=${attempt}` : glue;
  try {
    const mod = (await import(/* webpackIgnore: true */ url)) as T;
    await mod.default({ module_or_path: wasm });
    return mod;
  } catch (e) {
    forgetWasm(glue);
    throw e;
  }
}
