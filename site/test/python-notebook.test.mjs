// The parts of the notebook on /surface/python that need no wheel: notebook files, the tables in
// them, and the cell runner in the Pyodide that the page ships.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { before, describe, test } from "node:test";
import { loadPyodide } from "pyodide";

import { readNotebook, readTable, writeNotebook } from "../src/lib/notebook.ts";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const EXAMPLE = read("../../crates/sparq-py/examples/rivers.ipynb");

test("a notebook keeps its cells when it is written and read again", () => {
  const cells = readNotebook(EXAMPLE);
  assert.deepEqual(cells.slice(0, 2).map(({ kind }) => kind), ["markdown", "code"]);
  assert.match(cells[1].source, /^import sparq\n\ng = /);
  assert.deepEqual(cells[1].outputs[0].data, { "text/plain": "16" });
  assert.deepEqual(readNotebook(writeNotebook(cells)), cells);

  const [cell] = JSON.parse(writeNotebook([{ id: "a", kind: "code", source: "x\n\ny", count: null, outputs: [] }])).cells;
  assert.deepEqual(cell, { cell_type: "code", execution_count: null, outputs: [], id: "a", metadata: {}, source: ["x\n", "\n", "y"] });
});

test("a result table is read as text, and other HTML is not read at all", () => {
  const html =
    "<table class='tex2jax_ignore mathjax_ignore'><caption>2 solutions</caption>" +
    "<thead><tr><th scope='col' style='text-align:start'>?a&lt;b</th></tr></thead><tbody>" +
    "<tr><td dir='auto' style='text-align:start'>&lt;b&gt; &amp;amp; &#x27;q&quot;\nnext<small>@en</small></td></tr>" +
    "<tr><td dir='auto' style='text-align:start'></td></tr></tbody></table>";
  assert.deepEqual(readTable(html), {
    caption: "2 solutions",
    head: ["?a<b"],
    rows: [[{ value: "<b> &amp; 'q\"\nnext", tag: "@en" }], [{ value: "", tag: "" }]],
  });
  assert.equal(readTable("<img src=x onerror=alert(1)>"), null);
  assert.equal(readTable(""), null);
});

describe("the cell runner", () => {
  let cells;
  let count = 0;
  const run = async (source) => (await cells.run(source, ++count)).toJs({ dict_converter: Object.fromEntries });
  const value = (text) => ({ output_type: "execute_result", execution_count: count, data: { "text/plain": text }, metadata: {} });
  const printed = (text, name = "stdout") => ({ output_type: "stream", name, text });

  before(async () => {
    const python = await loadPyodide();
    python.FS.writeFile("cells.py", read("../src/python/cells.py"));
    // Stands for the real package: a magic that says what it was called with.
    python.FS.writeFile(
      "sparq.py",
      `from IPython.core.error import UsageError
def sparq(line, cell=None):
    if line == "wrong":
        raise UsageError("not like this")
    return [line, cell]
def load_ipython_extension(ipython):
    ipython.register_magic_function(sparq, "line_cell")
`,
    );
    cells = python.pyimport("cells");
  });

  test("shows the last value, what was printed, and keeps variables", async () => {
    assert.deepEqual(await run("x = 40"), []);
    const outputs = await run('import sys\nprint("a")\nprint("b", end="")\nprint("c", file=sys.stderr)\nx + 2');
    assert.deepEqual(outputs, [printed("a\nb"), printed("c\n", "stderr"), value("42")]);
    assert.deepEqual(await run("x;"), []);
    assert.deepEqual(await run("_"), [value("42")]);
    assert.deepEqual(await run('import asyncio\nawait asyncio.sleep(0)\n"later"'), [value("'later'")]);
  });

  test("stops keeping what a cell prints without end", async () => {
    const [{ text }] = await run('for _ in range(1000): print("x" * 999)');
    assert.equal(text.length, 200_000 + "\n(the rest is not shown)".length);
    assert.ok(text.endsWith("\n(the rest is not shown)"));
  });

  test("shows an error with the lines of the cell only", async () => {
    const [error] = await run("def f():\n    return 1 / 0\nf()");
    assert.deepEqual([error.ename, error.evalue], ["ZeroDivisionError", "division by zero"]);
    assert.deepEqual(error.traceback.filter((line) => line.startsWith("  File")), [
      `  File "cell ${count}", line 3, in <module>`,
      `  File "cell ${count}", line 2, in f`,
    ]);
    assert.ok(error.traceback.includes("    return 1 / 0"));
    assert.equal((await run("x = ("))[0].ename, "SyntaxError");
    assert.equal((await run("raise SystemExit"))[0].ename, "SystemExit");
  });

  test("calls sparq's magics as IPython does", async () => {
    const usage = (evalue) => [{ output_type: "error", ename: "UsageError", evalue, traceback: [] }];
    assert.deepEqual(await run("%%sparq g\nASK {}"), usage("there is no magic %%sparq; run %load_ext sparq first"));
    assert.deepEqual(await run("%load_ext sparq"), []);
    assert.deepEqual(await run("%%sparq -o r  g\nASK {}\n\n# 10 % 3"), [value("['-o r  g', 'ASK {}\\n\\n# 10 % 3']")]);
    assert.deepEqual(await run('y = 7 % 4\nr = %sparq g ASK {"%d"}\nr, y'), [value(`(['g ASK {"%d"}', None], 3)`)]);
    assert.deepEqual(await run("%%sparq wrong\n"), usage("not like this"));
    assert.deepEqual(await run("%time 1"), usage("there is no magic %time; this page has %load_ext, %sparq and %%sparq only"));
  });
});
