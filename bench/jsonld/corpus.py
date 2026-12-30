#!/usr/bin/env python3
"""Make the corpora of the JSON-LD comparison that are too large, or not ours, to commit.

    corpus.py generate --nodes N --out DIR    one document with N products
    corpus.py fetch --out DIR                 real documents, at a pinned commit

`generate` writes the document `graph-N.jsonld`, its expanded form `graph-N.expanded.jsonld`
and its dataset `graph-N.nq`. All three come from the same records without a JSON-LD
processor, so they can judge every engine. The same N always gives the same bytes.

`fetch` downloads the examples that schema.org publishes with its vocabulary, the vocabulary
itself, and the context they use. It writes

    schema-org-examples.ndjson       one document on each line
    schema-org-vocabulary.ndjson     one large document
    schema-org-vocab.jsonld          the context for compaction
    contexts.json                    which file answers which context URL

The Web Data Commons corpora have no JSON-LD: they are published as the N-Quads that were
extracted from the pages. The examples of schema.org are licensed CC BY-SA 3.0, so they stay
out of the repository.
"""
import argparse
import hashlib
import json
from pathlib import Path
import random
import re
import sys
import urllib.request

RELEASE = "30.1"
COMMIT = "5f2d8cdec99b7329459ef6584e94b6a840f88471"
SOURCE = f"https://raw.githubusercontent.com/schemaorg/schemaorg/{COMMIT}/data/releases/{RELEASE}/"
FILES = {
    "schemaorg-all-examples.txt": "9df6e30b130614e9bb224b82b7426de24cb8c535f8c5a24752b6b53f228d04e7",
    "schemaorgcontext.jsonld": "65d0c5d17def9b171b7697bb0929eed17aa32f19af539e15302b6c20479b8930",
    "schemaorg-all-https.jsonld": "07e7c663dbc12a0937581745e59a98ed12b8698f38e8e3b03650287d9df88ae5",
}
CONTEXT_URLS = [f"{scheme}://schema.org{slash}" for scheme in ("http", "https") for slash in ("", "/")]

SCHEMA = "http://schema.org/"
SHOP = "http://shop.example/"
XSD = "http://www.w3.org/2001/XMLSchema#"
RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"
CONTEXT = {
    "@vocab": SCHEMA,
    "shop": SHOP,
    "xsd": XSD,
    "id": "@id",
    "type": "@type",
    "maker": {"@id": "manufacturer", "@type": "@id"},
    "price": {"@type": "xsd:decimal"},
    "released": {"@id": "releaseDate", "@type": "xsd:date"},
    "description": {"@container": "@language"},
    "gallery": {"@id": "image", "@type": "@id", "@container": "@list"},
}
WORDS = "light quiet solar folding blue steel paper garden winter travel café größe 東京 naïve \"plus\" a\\b".split()


def products(count, seed=42):
    """The records behind a generated document."""
    rng = random.Random(seed)
    for i in range(count):
        words = [rng.choice(WORDS) for _ in range(3 + rng.randrange(12))]
        yield {
            "iri": f"product/{i}",
            "name": f"{words[0]} {words[1]} {i}",
            "maker": f"maker/{rng.randrange(1 + count // 20)}",
            "released": f"20{rng.randrange(10, 27)}-0{rng.randrange(1, 10)}-{rng.randrange(10, 29)}",
            "en": " ".join(words),
            "de": " ".join(reversed(words)) if rng.random() < 0.5 else None,
            "gallery": [f"image/{i}/{k}" for k in range(rng.randrange(4))],
            "offers": [
                {
                    "price": f"{rng.randrange(1, 999)}.{rng.randrange(10, 100)}",
                    "stock": rng.randrange(1000),
                    "new": rng.random() < 0.8,
                }
                for _ in range(rng.randrange(1, 4))
            ],
        }


def compacted(p):
    """A product as a member of the document's @graph."""
    node = {
        "id": f"shop:{p['iri']}",
        "type": "Product",
        "name": p["name"],
        "maker": f"shop:{p['maker']}",
        "released": p["released"],
        "description": {"en": p["en"]} | ({"de": p["de"]} if p["de"] else {}),
    }
    if p["gallery"]:
        node["gallery"] = [f"shop:{image}" for image in p["gallery"]]
    node["offers"] = [
        {"type": "Offer", "price": o["price"], "inventoryLevel": o["stock"], "isNew": o["new"]}
        for o in p["offers"]
    ]
    return node


def expanded(p):
    """The same product in the expanded form."""
    node = {
        "@id": SHOP + p["iri"],
        "@type": [SCHEMA + "Product"],
        SCHEMA + "name": [{"@value": p["name"]}],
        SCHEMA + "manufacturer": [{"@id": SHOP + p["maker"]}],
        SCHEMA + "releaseDate": [{"@value": p["released"], "@type": XSD + "date"}],
        SCHEMA + "description": [
            {"@value": p[lang], "@language": lang} for lang in ("de", "en") if p[lang]
        ],
    }
    if p["gallery"]:
        node[SCHEMA + "image"] = [{"@list": [{"@id": SHOP + image} for image in p["gallery"]]}]
    node[SCHEMA + "offers"] = [
        {
            "@type": [SCHEMA + "Offer"],
            SCHEMA + "price": [{"@value": o["price"], "@type": XSD + "decimal"}],
            SCHEMA + "inventoryLevel": [{"@value": o["stock"]}],
            SCHEMA + "isNew": [{"@value": o["new"]}],
        }
        for o in p["offers"]
    ]
    return node


def quads(p, blank):
    """The same product as N-Quads. `blank` gives a new blank node."""

    def text(value, suffix=""):
        return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"' + suffix

    def typed(value, datatype):
        return f'"{value}"^^<{XSD}{datatype}>'

    subject = f"<{SHOP}{p['iri']}>"
    yield f"{subject} <{RDF}type> <{SCHEMA}Product> ."
    yield f"{subject} <{SCHEMA}name> {text(p['name'])} ."
    yield f"{subject} <{SCHEMA}manufacturer> <{SHOP}{p['maker']}> ."
    yield f"{subject} <{SCHEMA}releaseDate> {typed(p['released'], 'date')} ."
    for lang in ("en", "de"):
        if p[lang]:
            yield f"{subject} <{SCHEMA}description> {text(p[lang], '@' + lang)} ."
    if p["gallery"]:
        cells = [blank() for _ in p["gallery"]]
        yield f"{subject} <{SCHEMA}image> {cells[0]} ."
        for cell, image, rest in zip(cells, p["gallery"], [*cells[1:], f"<{RDF}nil>"]):
            yield f"{cell} <{RDF}first> <{SHOP}{image}> ."
            yield f"{cell} <{RDF}rest> {rest} ."
    for o in p["offers"]:
        offer = blank()
        yield f"{subject} <{SCHEMA}offers> {offer} ."
        yield f"{offer} <{RDF}type> <{SCHEMA}Offer> ."
        yield f"{offer} <{SCHEMA}price> {typed(o['price'], 'decimal')} ."
        yield f"{offer} <{SCHEMA}inventoryLevel> {typed(o['stock'], 'integer')} ."
        yield f"{offer} <{SCHEMA}isNew> {typed(str(o['new']).lower(), 'boolean')} ."


def generate(count, out):
    out.mkdir(parents=True, exist_ok=True)
    names = (f"_:b{i}" for i in range(sys.maxsize))
    records = list(products(count))
    document = {"@context": CONTEXT, "@graph": [compacted(p) for p in records]}
    path = out / f"graph-{count}.jsonld"
    path.write_text(json.dumps(document, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    path.with_suffix(".expanded.jsonld").write_text(
        json.dumps([expanded(p) for p in records], ensure_ascii=False) + "\n", encoding="utf-8")
    lines = (line for p in records for line in quads(p, lambda: next(names)))
    path.with_suffix(".nq").write_text("\n".join(lines) + "\n", encoding="utf-8")
    context = out / "graph-context.jsonld"
    context.write_text(json.dumps({"@context": CONTEXT}, indent=1) + "\n", encoding="utf-8")
    return path


def example_documents(text):
    """The JSON-LD documents in the example file of schema.org, and how many were left out
    because a node has no context, or one that is not here."""
    kept, left_out = [], 0
    for script in re.findall(r"<script[^>]*application/ld\+json[^>]*>(.*?)</script>", text, re.S):
        document = json.loads(script)
        nodes = document if isinstance(document, list) else [document]
        contexts = [node.get("@context") for node in nodes]
        flat = [c for context in contexts for c in (context if isinstance(context, list) else [context])]
        if all(isinstance(c, dict) or c in CONTEXT_URLS for c in flat):
            kept.append(document)
        else:
            left_out += 1
    return kept, left_out


def download(name):
    with urllib.request.urlopen(SOURCE + name, timeout=60) as response:
        data = response.read()
    digest = hashlib.sha256(data).hexdigest()
    if digest != FILES[name]:
        raise SystemExit(f"{name}: sha256 is {digest}, not {FILES[name]}")
    return data


def fetch(out):
    out.mkdir(parents=True, exist_ok=True)
    examples, context, vocabulary = (download(name) for name in FILES)
    kept, left_out = example_documents(examples.decode("utf-8"))
    for name, documents in (("examples", kept), ("vocabulary", [json.loads(vocabulary)])):
        lines = (json.dumps(document, ensure_ascii=False) + "\n" for document in documents)
        (out / f"schema-org-{name}.ndjson").write_text("".join(lines), encoding="utf-8")
    (out / "schema-org-context.jsonld").write_bytes(context)
    (out / "schema-org-vocab.jsonld").write_text(json.dumps({"@context": {"@vocab": SCHEMA}}) + "\n")
    contexts = {url: "schema-org-context.jsonld" for url in CONTEXT_URLS}
    (out / "contexts.json").write_text(json.dumps(contexts, indent=1) + "\n", encoding="utf-8")
    print(f"schema.org {RELEASE}: {len(kept)} examples, {left_out} left out for their context")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    make = commands.add_parser("generate")
    make.add_argument("--nodes", type=int, required=True)
    get = commands.add_parser("fetch")
    for command in (make, get):
        command.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.command == "generate":
        print(generate(args.nodes, args.out))
    else:
        fetch(args.out)


if __name__ == "__main__":
    main()
