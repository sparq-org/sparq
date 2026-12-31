import { withBasePath } from "./base-path.js";

interface Workspace {
  deriveForm(focus: string, options: string, shapes?: string): string;
  reviewForm(request: string): string;
  free(): void;
}

type Constructor = new (data: string, format: string) => Workspace;

let attempt = 0;
async function loadForms(): Promise<Constructor> {
  const base = withBasePath("/wasm/forms/sparq_forms_wasm");
  // Browsers remember failed imports by URL. A retry needs a fresh one.
  const glue = base + ".js" + (attempt ? "?retry=" + attempt : "");
  try {
    const mod = await import(/* webpackIgnore: true */ glue);
    await mod.default({ module_or_path: base + "_bg.wasm" });
    return mod.FormWorkspace;
  } catch (cause) {
    attempt++;
    throw new Error("Could not load the forms bundle. Try again.", { cause });
  }
}

/** One tool owns one parsed snapshot. A review can recover it after a trap. */
export function createFormCache(load = loadForms) {
  let loading: Promise<Constructor> | undefined;
  let current: { data: string; format: string; workspace: Workspace } | undefined;
  let generation = 0;
  let opening = false;
  // Only a derivation opens the tool's workspace. A review can still be queued when the tool
  // closes, and nobody would free what it opened then.
  let snapshot: string | undefined;

  function invalidate() {
    current = undefined;
    loading = undefined;
    attempt++; // The glue caches the wasm instance by module URL.
  }

  function release() {
    const old = current;
    current = undefined;
    try {
      old?.workspace.free();
    } catch {
      invalidate();
    }
  }

  function invoke<T>(call: () => T): T {
    try {
      return call();
    } catch (cause) {
      if (cause instanceof WebAssembly.RuntimeError) invalidate();
      throw cause;
    }
  }

  async function open(data: string, format: string, run: (workspace: Workspace) => string) {
    const ticket = ++generation;
    if (current?.data !== data || current.format !== format) release();
    loading ??= load().catch((cause) => {
      loading = undefined;
      throw cause;
    });
    opening = true;
    let FormWorkspace: Constructor;
    try {
      FormWorkspace = await loading;
    } finally {
      if (ticket === generation) opening = false;
    }
    if (ticket !== generation) throw new Error("Form request superseded.");
    return invoke(() => {
      current ??= { data, format, workspace: new FormWorkspace(data, format) };
      return run(current.workspace);
    });
  }

  return {
    derive(data: string, shapes: string, focus: string, format: string, options: string) {
      snapshot = data;
      return open(data, format, (workspace) =>
        workspace.deriveForm(focus, options, shapes === data ? undefined : shapes));
    },
    review(request: string, data: string) {
      if (snapshot === undefined) throw new Error("The form workspace is closed.");
      if (snapshot !== data) throw new Error("The form workspace changed.");
      if (!current && opening) throw new Error("The form workspace is opening.");
      // Reviews use the workspace N-Quads for both data and shapes.
      if (!current) return open(data, "nquads", (workspace) => workspace.reviewForm(request));
      const { workspace } = current;
      return invoke(() => workspace.reviewForm(request));
    },
    free() {
      snapshot = undefined;
      opening = false;
      generation++;
      release();
    },
  };
}
