#!/usr/bin/env python3
"""The generated and downloaded documents of bench/jsonld/corpus.py, without a network."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "bench/jsonld"))
import corpus  # noqa: E402

XSD = "http://www.w3.org/2001/XMLSchema#"


class CorpusTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name)

    def test_generated_files_describe_the_same_products(self):
        path = corpus.generate(60, self.dir)
        document = json.loads(path.read_text(encoding="utf-8"))
        nodes = json.loads(path.with_suffix(".expanded.jsonld").read_text(encoding="utf-8"))
        quads = path.with_suffix(".nq").read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(document["@graph"]), 60)
        self.assertEqual([n["@id"].rsplit("/", 1)[1] for n in nodes], [str(i) for i in range(60)])
        self.assertEqual(len(set(quads)), len(quads))
        offers = sum(len(n["offers"]) for n in document["@graph"])
        images = sum(len(n.get("gallery", [])) for n in document["@graph"])
        self.assertTrue(offers and images)
        self.assertEqual(sum("isNew>" in q for q in quads), offers)
        self.assertEqual(sum("#first>" in q for q in quads), images)
        self.assertEqual(sum(f"<{XSD}decimal>" in q for q in quads), offers)

    def test_the_same_size_gives_the_same_bytes(self):
        first = [f.read_bytes() for f in (corpus.generate(40, self.dir / "a").parent).iterdir()]
        second = [f.read_bytes() for f in (corpus.generate(40, self.dir / "b").parent).iterdir()]
        self.assertEqual(sorted(first), sorted(second))

    def test_literals_are_escaped(self):
        product = next(corpus.products(1)) | {"en": 'a "b" \\ c'}
        line = next(q for q in corpus.quads(product, lambda: "_:x") if "@en" in q)
        self.assertIn(r'"a \"b\" \\ c"@en', line)

    def test_examples_need_a_known_context(self):
        def script(value):
            return f'<script type="application/ld+json">\n{json.dumps(value)}\n</script>'

        kept = [
            {"@context": "https://schema.org", "name": "a"},
            {"@context": ["http://schema.org/", {"x": "urn:x"}], "name": "b"},
            [{"@context": "https://schema.org/", "name": "c"}],
        ]
        left_out = [
            {"name": "no context"},
            {"@context": ["https://schema.org", "https://other.example/"], "name": "d"},
            [{"@context": "https://schema.org"}, {"name": "no context"}],
        ]
        text = "JSON:\n" + "\n\nMICRODATA:\n<div/>\n".join(map(script, kept + left_out))
        self.assertEqual(corpus.example_documents(text), (kept, 3))

    def test_a_changed_download_is_refused(self):
        class Response:
            def __enter__(self):
                return self

            def __exit__(self, *_):
                return False

            def read(self):
                return b"something else"

        with patch.object(corpus.urllib.request, "urlopen", return_value=Response()):
            with self.assertRaisesRegex(SystemExit, "sha256"):
                corpus.fetch(self.dir)
        self.assertFalse(list(self.dir.iterdir()))


if __name__ == "__main__":
    unittest.main()
