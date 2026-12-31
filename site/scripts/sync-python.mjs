// Puts what the notebook on /surface/python loads into public/python/: Pyodide from npm, the wheel
// that `js/`'s `build:python-wheel` makes of crates/sparq-py, and the files of src/python/.
//
// The wheel keeps its name, because installers read it, and so that other notebooks can install it
// from this address. manifest.json tells the page the names, and a hash that makes the browser
// fetch a file again when it has changed. Without a wheel there is no manifest, and the page shows
// the recorded outputs only.
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const site = join(dirname(fileURLToPath(import.meta.url)), "..");
const built = join(site, "..", "crates", "sparq-py", "pyodide");
const dest = join(site, "public", "python");

rmSync(dest, { recursive: true, force: true });
const wheels = existsSync(built) ? readdirSync(built).filter((name) => name.endsWith(".whl")) : [];
if (wheels.length !== 1) {
  console.warn(
    `[sync-python] found ${wheels.length} wheels in ${built}, not one; the notebook on /surface/python\n` +
      `              will not run. Build it:  (cd ../js && npm run build:python-wheel)`,
  );
  process.exit(0);
}

const pyodide = dirname(createRequire(import.meta.url).resolve("pyodide/package.json"));
const { version } = JSON.parse(readFileSync(join(pyodide, "package.json"), "utf8"));
const runtime = `pyodide-${version}`;
mkdirSync(join(dest, runtime), { recursive: true });

// Python packages of Pyodide come from another host. Without a list of them, none is loaded.
const { info } = JSON.parse(readFileSync(join(pyodide, "pyodide-lock.json"), "utf8"));
if (!wheels[0].endsWith(`-pyemscripten_${info.abi_version}_wasm32.whl`))
  throw new Error(`${wheels[0]} is not for Pyodide ${version}, whose platform version is ${info.abi_version}`);

const files = [
  ...["pyodide.mjs", "pyodide.asm.mjs", "pyodide.asm.wasm", "python_stdlib.zip"].map((name) => [
    join(pyodide, name),
    `${runtime}/${name}`,
  ]),
  [join(built, wheels[0]), wheels[0]],
  ...["cells.py", "worker.mjs"].map((name) => [join(site, "src", "python", name), name]),
];
const hash = createHash("sha256");
let bytes = 0;
for (const [from, to] of files) {
  copyFileSync(from, join(dest, to));
  const content = readFileSync(from);
  hash.update(content);
  bytes += gzipSync(content).length;
}
const manifest = {
  pyodide: `${runtime}/`,
  wheel: wheels[0],
  cells: "cells.py",
  worker: "worker.mjs",
  hash: hash.digest("hex").slice(0, 12),
  megabytes: Math.round(bytes / 1e6),
  lock: { info, packages: {} },
};
writeFileSync(join(dest, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
console.log(`[sync-python] copied ${files.length} files → public/python/`);
