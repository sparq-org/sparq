"""Independent W3C result-file and default-graph checks."""

import json
import subprocess
import xml.etree.ElementTree as ET
from pathlib import Path

import rdflib
from answers import matches
from common import dump


def compare(binary, **params):
    result = subprocess.check_output([binary], input=dump(dict(id="compare", **params)), text=True)
    assert json.loads(result)["equal"], params


def alternate_read(p):
    if p.endswith(".srj"):
        data = json.loads(Path(p).read_text())
        vs = data["head"]["vars"]

        def term(t):
            if t is None:
                return None
            assert t["type"] == "literal" and t["datatype"] == "http://www.w3.org/2001/XMLSchema#integer"
            return json.dumps(t["value"]) + "^^<" + t["datatype"] + ">"

        return {
            "variables": vs,
            "rows": [[term(r.get(v)) for v in vs] for r in data["results"]["bindings"]],
        }
    # Independent XML read. Keep lexical text and datatype, with no
    # value-space conversions or implicit normalization of decimal strings.
    doc = ET.parse(p)
    n = "{http://www.w3.org/2005/sparql-results#}"
    b = doc.find(n + "boolean")
    if b is not None:
        assert b.text in ["false", "true"]
        return b.text == "true"
    vs = [e.attrib["name"] for e in doc.findall(f".//{n}variable")]
    out = []
    for row in doc.findall(f".//{n}result"):
        r = [None] * len(vs)
        for bind in row.findall(n + "binding"):
            (t,) = list(bind)
            value = t.text or ""
            if t.tag == n + "uri":
                s = "<" + value + ">"
            elif t.tag == n + "bnode":
                s = "_:" + value
            elif t.tag == n + "literal":
                dt = t.get("datatype")
                lang = t.get("{http://www.w3.org/XML/1998/namespace}lang")
                s = json.dumps(value, ensure_ascii=False)
                if lang:
                    s += "@" + lang.lower()
                elif dt and dt != "http://www.w3.org/2001/XMLSchema#string":
                    s += "^^<" + dt + ">"
            else:
                raise ValueError(t.tag)
            i = vs.index(bind.attrib["name"])
            assert r[i] is None
            r[i] = s
        out.append(r)
    return {"variables": vs, "rows": out}


def crosscheck(c, actual):
    rdflib.NORMALIZE_LITERALS = False
    assert c["result_file"].endswith((".srx", ".srj"))
    oracle = alternate_read(c["result_file"])
    assert matches(oracle, c["expected"]) and matches(actual, oracle)
    assert c["query"] == f"BASE <{c['base']}>\n" + Path(c["query_file"]).read_text()
    source = rdflib.Graph()
    for f in c["data"]:
        source.parse(f, publicID=Path(f).as_uri())
    nt = rdflib.Graph().parse(data=c["nt"], format="nt")
    assert all(not isinstance(v, rdflib.BNode) for t in source for v in t)

    def identity(t):
        if isinstance(t, rdflib.Literal) and not t.language and not t.datatype:
            return rdflib.Literal(str(t), datatype=rdflib.XSD.string).n3()
        return t.n3()

    def ids(g):
        return {tuple(identity(t) for t in triple) for triple in g}

    assert ids(source) == ids(nt)
