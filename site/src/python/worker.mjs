// Runs Python for the notebook on /surface/python. It is a worker, so that a long cell doesn't
// stop the page, and so that a cell can wait for the answer of an endpoint. Pyodide starts only in
// a module, which Next.js doesn't make of a worker; hence this file goes to public/python/ as it is.

let python;
let cells;

/** @param {import("../lib/python-session").Manifest} manifest */
async function start({ pyodide, wheel, cells: runner, hash, lock }) {
  const get = async (name) => {
    const response = await fetch(new URL(`${name}?${hash}`, import.meta.url));
    if (!response.ok) throw new Error(`${name} did not load (HTTP ${response.status})`);
    return response.arrayBuffer();
  };
  const [{ loadPyodide }, wheelFile, runnerFile] = await Promise.all([
    import(new URL(`${pyodide}pyodide.mjs`, import.meta.url).href),
    get(wheel),
    get(runner),
  ]);
  python = await loadPyodide({
    indexURL: new URL(pyodide, import.meta.url).href,
    lockFileContents: JSON.stringify(lock),
  });
  python.unpackArchive(wheelFile, "wheel");
  python.FS.writeFile("cells.py", new Uint8Array(runnerFile));
  cells = python.pyimport("cells");
}

/** @param {import("../lib/python-session").Request} request */
async function answer(request) {
  switch (request.do) {
    case "start":
      return start(request.manifest);
    case "run":
      return (await cells.run(request.source, request.count)).toJs({ dict_converter: Object.fromEntries });
    case "add file":
      return python.FS.writeFile(request.name, new Uint8Array(request.content));
  }
}

self.onmessage = async ({ data }) => {
  try {
    self.postMessage({ id: data.id, result: await answer(data) });
  } catch (error) {
    self.postMessage({ id: data.id, error: error instanceof Error ? error.message : String(error) });
  }
};
