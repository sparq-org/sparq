#!/usr/bin/env python3
"""Prepare a real OWL 2 EL ontology for two classifiers and compare what they found.

  el_ontology.py convert OUT FILE.obo...   writes OUT.nt (for sparq) and OUT.ofn (for ELK)
  el_ontology.py compare TAXONOMY PAIRS    ELK's taxonomy against sparq's subsumption pairs

The command line of ELK reads OWL functional syntax only, and the source of the Gene
Ontology is OBO. `convert` writes the same axioms in both forms, so a difference in the
answers can't come from two different translations. It keeps the class and property axioms
that OWL 2 EL has, and prints how many others it left out, by kind.

`compare` prints one line of JSON and ends with status 1 if the answers differ. An
unsatisfiable class is below every class, so those are compared as a set and left out of
the pairs.
"""

import collections
import json
import re
import sys

OBO = "http://purl.obolibrary.org/obo/"
RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"
RDFS = "http://www.w3.org/2000/01/rdf-schema#"
OWL = "http://www.w3.org/2002/07/owl#"

# Axioms on object properties that OWL 2 EL does not have.
NOT_EL = {
    "inverse_of", "is_symmetric", "is_asymmetric", "is_functional",
    "is_inverse_functional", "disjoint_from", "disjoint_over",
}  # fmt: skip
# Trailing modifiers that change the meaning of a relationship.
QUALIFIED = re.compile(r"\{[^}]*(gci_|cardinality|all_only|all_some)")


def value(text):
    """An OBO value without its trailing `{modifiers}` and `! comment`."""
    text = re.sub(r"\s+!.*$", "", text)
    return re.sub(r"\s*\{[^}]*\}\s*$", "", text).strip()


def read_stanzas(paths):
    stanzas = []
    for path in paths:
        tags = None
        with open(path, encoding="utf-8") as lines:
            for line in lines:
                line = line.rstrip("\n")
                if line.startswith("["):
                    tags = []
                    stanzas.append((line, tags))
                elif tags is not None and ":" in line:
                    key, text = line.split(":", 1)
                    tags.append((key, text.strip()))
    return stanzas


class Ontology:
    """The axioms, each a tuple of its kind and its parts. A class is an IRI,
    `("some", property, class)` or `("and", (class, ...))`."""

    def __init__(self, stanzas):
        self.classes, self.properties, self.axioms = set(), set(), set()
        self.left_out = collections.Counter()
        self.short, self.metadata = {}, set()
        relations = [tags for kind, tags in stanzas if kind == "[Typedef]"]
        for tags in relations:
            self.name_relation(tags)
        for tags in relations:
            if ("true" in (value(t) for k, t in tags if k in ("is_metadata_tag", "is_class_level"))):
                self.metadata.add(self.iri(self.id_of(tags)))
        for kind, tags in stanzas:
            if any(k == "is_obsolete" and value(t) == "true" for k, t in tags):
                continue
            if kind == "[Term]":
                self.term(tags)
            elif kind == "[Typedef]":
                self.relation(tags)

    @staticmethod
    def id_of(tags):
        return next(value(t) for k, t in tags if k == "id")

    def name_relation(self, tags):
        """`part_of` and its one cross-reference `BFO:0000050` name the same relation."""
        name = self.id_of(tags)
        ids = [value(t) for k, t in tags if k == "xref"]
        ids = [i for i in ids if re.fullmatch(r"[A-Z][A-Za-z]+[:_]\w+", i)]
        if ":" not in name and len(ids) == 1:
            self.short[name] = ids[0].replace("_", ":", 1)

    def iri(self, name):
        name = self.short.get(name, name)
        if name.startswith("http"):
            return name
        if re.fullmatch(r"[A-Za-z_]+:\S+", name):
            prefix, local = name.split(":", 1)
            return OBO + prefix + "_" + re.sub(r"[^\w.-]", "_", local)
        return OBO + "go#" + re.sub(r"[^\w.-]", "_", name)

    def cls(self, name):
        self.classes.add(self.iri(name))
        return self.iri(name)

    def prop(self, name):
        self.properties.add(self.iri(name))
        return self.iri(name)

    def expression(self, text):
        """`C`, or `R C` for "R some C". None if it can't be said in EL."""
        words = text.split()
        if len(words) == 1:
            return self.cls(words[0])
        if len(words) == 2 and self.iri(words[0]) not in self.metadata:
            return ("some", self.prop(words[0]), self.cls(words[1]))
        self.left_out["metadata relation" if len(words) == 2 else "more than one filler"] += 1
        return None

    def term(self, tags):
        me = self.cls(self.id_of(tags))
        parts = []
        for key, raw in tags:
            text = value(raw)
            if key in ("is_a", "relationship", "intersection_of"):
                expression = None
                if QUALIFIED.search(raw):
                    self.left_out["qualified " + key] += 1
                else:
                    expression = self.cls(text) if key == "is_a" else self.expression(text)
                if key == "intersection_of":
                    parts.append(expression)
                elif expression:
                    self.axioms.add(("sub", me, expression))
            elif key == "equivalent_to":
                self.axioms.add(("equivalent", me, self.cls(text)))
            elif key == "disjoint_from":
                self.axioms.add(("disjoint", *sorted((me, self.cls(text)))))
            elif key == "union_of":
                self.left_out[key] += 1
        # A definition with a part left out would say too much, so it goes as a whole.
        if parts and None not in parts:
            parts = sorted(set(parts), key=str)
            whole = parts[0] if len(parts) == 1 else ("and", tuple(parts))
            self.axioms.add(("equivalent", me, whole))

    def relation(self, tags):
        me = self.iri(self.id_of(tags))
        if me in self.metadata:
            return
        self.properties.add(me)
        for key, raw in tags:
            text = value(raw)
            words = text.split()
            if key == "is_a":
                self.axioms.add(("subproperty", me, self.prop(text)))
            elif key == "is_transitive" and text == "true":
                self.axioms.add(("transitive", me))
            elif key == "is_reflexive" and text == "true":
                self.axioms.add(("reflexive", me))
            elif key == "transitive_over":
                self.axioms.add(("chain", me, self.prop(text), me))
            elif key in ("holds_over_chain", "equivalent_to_chain") and len(words) == 2:
                self.axioms.add(("chain", self.prop(words[0]), self.prop(words[1]), me))
            elif key in ("domain", "range"):
                if text.startswith("xsd:"):
                    self.left_out["data range"] += 1
                else:
                    self.axioms.add((key, me, self.cls(text)))
            elif key in NOT_EL:
                self.left_out[key] += 1


class NTriples:
    def __init__(self, out):
        self.out, self.blanks = out, 0

    def triple(self, s, p, o):
        self.out.write(f"{s} <{p}> {o} .\n")

    def blank(self):
        self.blanks += 1
        return f"_:b{self.blanks}"

    def sequence(self, items):
        nodes = [self.blank() for _ in items]
        for node, item, rest in zip(nodes, items, nodes[1:] + [f"<{RDF}nil>"]):
            self.triple(node, RDF + "first", item)
            self.triple(node, RDF + "rest", rest)
        return nodes[0]

    def node(self, e):
        if isinstance(e, str):
            return f"<{e}>"
        node = self.blank()
        if e[0] == "some":
            self.triple(node, RDF + "type", f"<{OWL}Restriction>")
            self.triple(node, OWL + "onProperty", f"<{e[1]}>")
            self.triple(node, OWL + "someValuesFrom", self.node(e[2]))
        else:
            self.triple(node, RDF + "type", f"<{OWL}Class>")
            self.triple(node, OWL + "intersectionOf", self.sequence([self.node(x) for x in e[1]]))
        return node

    def axiom(self, kind, *args):
        two = {
            "sub": RDFS + "subClassOf",
            "equivalent": OWL + "equivalentClass",
            "disjoint": OWL + "disjointWith",
            "subproperty": RDFS + "subPropertyOf",
            "domain": RDFS + "domain",
            "range": RDFS + "range",
        }
        one = {"transitive": "TransitiveProperty", "reflexive": "ReflexiveProperty"}
        if kind in two:
            self.triple(self.node(args[0]), two[kind], self.node(args[1]))
        elif kind in one:
            self.triple(f"<{args[0]}>", RDF + "type", f"<{OWL}{one[kind]}>")
        else:
            steps = self.sequence([f"<{p}>" for p in args[:2]])
            self.triple(f"<{args[2]}>", OWL + "propertyChainAxiom", steps)


def functional(e):
    if isinstance(e, str):
        return f"<{e}>"
    if e[0] == "some":
        return f"ObjectSomeValuesFrom(<{e[1]}> {functional(e[2])})"
    return "ObjectIntersectionOf(" + " ".join(map(functional, e[1])) + ")"


FUNCTIONAL = {
    "sub": "SubClassOf({} {})",
    "equivalent": "EquivalentClasses({} {})",
    "disjoint": "DisjointClasses({} {})",
    "subproperty": "SubObjectPropertyOf({} {})",
    "domain": "ObjectPropertyDomain({} {})",
    "range": "ObjectPropertyRange({} {})",
    "transitive": "TransitiveObjectProperty({})",
    "reflexive": "ReflexiveObjectProperty({})",
    "chain": "SubObjectPropertyOf(ObjectPropertyChain({} {}) {})",
}


def convert(out, paths):
    ontology = Ontology(read_stanzas(paths))
    with open(out + ".nt", "w") as nt, open(out + ".ofn", "w") as ofn:
        triples = NTriples(nt)
        ofn.write(f"Prefix(owl:=<{OWL}>)\nOntology(<{OBO}>\n")
        for kind, names in ("Class", ontology.classes), ("ObjectProperty", ontology.properties):
            for name in sorted(names):
                triples.triple(f"<{name}>", RDF + "type", f"<{OWL}{kind}>")
                ofn.write(f"Declaration({kind}(<{name}>))\n")
        for kind, *args in sorted(ontology.axioms, key=str):
            triples.axiom(kind, *args)
            ofn.write(FUNCTIONAL[kind].format(*map(functional, args)) + "\n")
        ofn.write(")\n")
    kinds = collections.Counter(a[0] for a in ontology.axioms)
    print(json.dumps({"classes": len(ontology.classes), "properties": len(ontology.properties),
                      "axioms": kinds, "left_out": ontology.left_out}))  # fmt: skip


def reachable(start, above):
    seen, todo = set(), list(start)
    while todo:
        x = todo.pop()
        if x not in seen:
            seen.add(x)
            todo += above.get(x, ())
    return seen


def read_taxonomy(path):
    """All pairs from ELK's output, which holds only direct super-classes."""
    above = collections.defaultdict(set)
    with open(path, encoding="utf-8") as lines:
        for line in lines:
            names = re.findall(r"<([^>]+)>|owl:(\w+)", line)
            names = [full or OWL + short for full, short in names]
            if line.startswith("SubClassOf("):
                above[names[0]].add(names[1])
            elif line.startswith("EquivalentClasses("):
                for name in names:
                    above[name].update(names)
    everything = reachable([OWL + "Thing"], above)
    classes = set(above).union(*above.values())
    return {(c, d) for c in classes for d in reachable(above.get(c, ()), above) | everything}


def compare(taxonomy, pairs):
    with open(pairs, encoding="utf-8") as lines:
        found = {"elk": read_taxonomy(taxonomy), "sparq": {tuple(x.split()) for x in lines}}
    unsatisfiable = {
        engine: {c for c, d in p if d == OWL + "Nothing"} - {OWL + "Nothing"}
        for engine, p in found.items()
    }
    skip = unsatisfiable["elk"] | unsatisfiable["sparq"] | {OWL + "Thing", OWL + "Nothing"}
    for engine, p in found.items():
        found[engine] = {(c, d) for c, d in p if c != d and c not in skip and d not in skip}
    only = {
        "elk": found["elk"] - found["sparq"],
        "sparq": found["sparq"] - found["elk"],
    }
    agree = not any(only.values()) and unsatisfiable["elk"] == unsatisfiable["sparq"]
    print(json.dumps({
        "agree": agree,
        "pairs": {e: len(p) for e, p in found.items()},
        "unsatisfiable": {e: len(u) for e, u in unsatisfiable.items()},
        "only": {e: len(p) for e, p in only.items()},
        "examples": {e: sorted(p)[:5] for e, p in only.items()},
    }))  # fmt: skip
    return 0 if agree else 1


def main(argv):
    if len(argv) >= 4 and argv[1] == "convert":
        return convert(argv[2], argv[3:])
    if len(argv) == 4 and argv[1] == "compare":
        return compare(argv[2], argv[3])
    sys.exit(__doc__)


if __name__ == "__main__":
    sys.exit(main(sys.argv))
