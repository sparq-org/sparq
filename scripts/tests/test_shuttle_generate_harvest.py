"""Check both seeded faults with a single-production grammar."""
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "shuttle-generate-harvest.mjs"


class Harvest(unittest.TestCase):
    def test_accept_all_needs_a_rejected_document(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            modules = root / "packages/gen-js"
            for path in [root / "grammars", modules / "src", modules / "test", modules / "generated"]:
                path.mkdir(parents=True)
            (root / "package.json").write_text('{"type":"module"}')
            (root / "grammars/turtle12.shuttle").touch()
            (modules / "src/meta.js").write_text("""
export function parseGrammar() {
  const p = {name:'statement', alts:[{items:[{prim:{kind:'lit', text:'ok'}}]}]};
  return {headers:{}, prods:[p], prodByName:new Map([[p.name,p]])};
}
""")
            (modules / "generated/turtle12.js").write_text(r"""
export function parseToQuads(text) {
  const doc = text.split('\n').slice(3).join(' ').replace(/#c/g,'').trim();
  if (!/^(ok\s*)+$/.test(doc)) throw Error("syntax");
  const term = {termType:'NamedNode', value:'urn:a'};
  return {quads:[{subject:term, predicate:term, object:term}]};
}
""")
            for comparison, mutants, ok in [("a.length === b.length", 20, True), ("false", 0, False)]:
                with self.subTest(comparison=comparison):
                    (modules / "test/iso.js").write_text(f"export const isIsomorphic = (a,b) => {comparison};")
                    run = subprocess.run(["node", SCRIPT, "--shuttle", tmp, "--count", "2",
                                          "--mutants", str(mutants), "--self-test"],
                                         text=True, capture_output=True)
                    self.assertEqual(run.returncode == 0, ok, run.stderr)
                    self.assertIn("MUTANT:accept-all", run.stderr)


if __name__ == "__main__":
    unittest.main()
