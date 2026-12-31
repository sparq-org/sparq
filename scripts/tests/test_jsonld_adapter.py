"""Check which operations the Java wrapper requests from a fake JSON processor."""

from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

ADAPTER = Path(__file__).resolve().parents[1] / "bench-adapters/jsonld_adapter.py"


class Titanium(unittest.TestCase):
    def test_serialization(self):
        source = runpy.run_path(str(ADAPTER))["JAVA_SRC"]
        source = "\n".join(line for line in source.splitlines()
                           if not line.startswith(("import com.", "import jakarta.")))
        source += """
class Document {}
class JsonDocument { static Document of(StringReader reader) { return new Document(); } }
class JsonStructure {
    public String toString() { System.out.println("serialize"); return "{}"; }
}
class RdfDataset extends JsonStructure {}
class NQuadsWriter {
    NQuadsWriter(StringWriter writer) {}
    void write(RdfDataset data) {}
}
class JsonLd {
    static JsonLd expand(Document doc) { return new JsonLd(); }
    static JsonLd flatten(Document doc) { return new JsonLd(); }
    static JsonLd compact(Document doc, Document ctx) { return new JsonLd(); }
    static JsonLd toRdf(Document doc) { return new JsonLd(); }
    JsonLd base(URI uri) { return this; }
    RdfDataset get() { System.out.println("operate"); return new RdfDataset(); }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp, "TitaniumBench.java")
            src.write_text(source)
            subprocess.run(["javac", src], check=True)
            data = Path(tmp, "input.jsonld")
            data.write_text("{}")
            for op in ("expand", "flatten", "compact"):
                with self.subTest(op=op):
                    out = Path(tmp, op)
                    trace = subprocess.check_output(["java", "-cp", tmp, "TitaniumBench", op,
                                                     data, "2", "1", out, data], text=True)
                    self.assertEqual(out.read_text(), "{}")
                    self.assertEqual(trace.splitlines()[:-1],
                                     ["operate", "serialize", "operate", "operate", "operate"])


if __name__ == "__main__":
    unittest.main()
