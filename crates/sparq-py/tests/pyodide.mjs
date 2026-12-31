// Runs the Python tests in Pyodide, against the wheel that `pyodide.sh` made:
//   node crates/sparq-py/tests/pyodide.mjs DIRECTORY [pytest arguments]
// DIRECTORY holds pytest, from `pip install --target DIRECTORY pytest`; it is pure Python.
import { readFileSync, readdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { loadPyodide } from "pyodide";

const [packages, ...args] = process.argv.slice(2);
const crate = join(import.meta.dirname, "..");
const [wheel] = readdirSync(join(crate, "pyodide")).filter((name) => name.endsWith(".whl"));

const python = await loadPyodide();
python.unpackArchive(new Uint8Array(readFileSync(join(crate, "pyodide", wheel))), "wheel");
for (const [root, here] of [[resolve(packages), "/packages"], [join(crate, "tests"), "/tests"]]) {
  python.FS.mkdirTree(here);
  python.FS.mount(python.FS.filesystems.NODEFS, { root }, here);
}
python.globals.set("args", python.toPy(args));
process.exitCode = python.runPython(`
import sys
sys.path.append("/packages")
sys.dont_write_bytecode = True
import pytest
int(pytest.main(["-q", "-p", "no:cacheprovider", "--rootdir=/tests", "/tests", *args]))
`);
