"""`Graph.serialize` and the module-level JSON-LD functions, against the built wheel."""

import json

import pytest

import sparq

TRIG = """
@prefix ex: <http://ex/> .
ex:alice a ex:Person ; ex:name "Alice" ; ex:knows ex:bob .
ex:bob ex:name "Bob" .
ex:g { ex:s ex:p "x"@ar--rtl . }
"""
CONTEXT = {"@vocab": "http://ex/"}
REMOTE = "http://ctx.example/c"


def triples(graph):
    rows = graph.query("SELECT * { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }").rows
    return sorted(str(sorted((k, repr(v)) for k, v in row.items())) for row in rows)


@pytest.fixture
def graph():
    return sparq.Graph.load(TRIG, format="trig")


@pytest.mark.parametrize("fmt, load", [
    ("trig", "trig"), ("trig-pretty", "trig"), ("nquads", "nquads"),
    ("jsonld", "jsonld"), ("jsonld-expanded", "jsonld"), ("jsonld-flattened", "jsonld"),
    ("jsonld-compacted", "jsonld"), ("jsonld-pretty", "jsonld"),
    ("jsonld-pretty-flattened", "jsonld"), ("jsonld-pretty-compacted", "jsonld"),
])
def test_serialize_round_trips_every_graph(graph, fmt, load):
    out = graph.serialize(format=fmt)
    assert triples(sparq.Graph.load(out, format=load)) == triples(graph)
    if "jsonld" in fmt:
        json.loads(out)
        assert ("\n" in out) == ("pretty" in fmt)


@pytest.mark.parametrize("fmt, load", [
    (None, "turtle"), ("turtle-pretty", "turtle"), ("ntriples", "ntriples"),
])
def test_serialize_default_graph_formats(graph, fmt, load):
    out = graph.serialize(format=fmt) if fmt else graph.serialize()
    assert len(sparq.Graph.load(out, format=load)) == 4


def test_serialize_compact_and_framed(graph):
    for fmt in ("jsonld-compact", "jsonld-compact-pretty"):
        out = graph.serialize(format=fmt, context=CONTEXT)
        assert json.loads(out)["@context"] == CONTEXT
        assert triples(sparq.Graph.load(out, format="jsonld")) == triples(graph)
    frame = {"@context": CONTEXT, "@type": "Person"}
    framed = graph.serialize(format="jsonld-framed", frame=frame)
    doc = json.loads(framed)
    assert doc["name"] == "Alice" and doc["knows"]["name"] == "Bob"
    pretty = graph.serialize(format="jsonld-framed-pretty", frame=frame)
    assert "\n" in pretty and json.loads(pretty) == doc


@pytest.mark.parametrize("kwargs", [{"context": CONTEXT}, {"frame": {"@context": CONTEXT}}])
def test_serialize_format_aliases(graph, kwargs):
    form = "compact" if "context" in kwargs else "framed"
    for suffix in ("", "-pretty"):
        out = graph.serialize(format=f"json-ld-{form}{suffix}", **kwargs)
        assert out == graph.serialize(format=f"jsonld-{form}{suffix}", **kwargs)


def test_serialize_options():
    graph = sparq.Graph.load(
        '<http://ex/d/s> <http://ex/p> "x"^^<https://www.w3.org/ns/i18n#ar_rtl> .'
    )
    out = graph.serialize(
        format="jsonld-compact",
        context=CONTEXT,
        options={"base": "http://ex/d/doc", "rdfDirection": "i18n-datatype"},
    )
    doc = json.loads(out)
    assert doc["@id"] == "s"
    assert doc["p"] == {"@value": "x", "@language": "ar", "@direction": "rtl"}
    out = graph.serialize(format="jsonld", options={"rdfDirection": "i18n-datatype"})
    assert '"@direction":"rtl"' in out


@pytest.mark.parametrize("kwargs, message", [
    ({"format": "rdfxml"}, "unknown serialization format"),
    ({"format": "jsonld-compact"}, "needs `context`"),
    ({"format": "jsonld-framed"}, "needs `frame`"),
    ({"format": "turtle", "context": {}}, "takes no `context`"),
    ({"format": "turtle", "options": {}}, "takes no `options`"),
    ({"format": "jsonld", "options": {"bse": "http://ex/"}}, "unsupported JSON-LD option 'bse'"),
    ({"format": "jsonld", "options": {"bse": None}}, "unsupported JSON-LD option 'bse'"),
    ({"format": "jsonld", "options": {"base": "http://ex/"}}, "'base' has no effect"),
    ({"format": "jsonld-compact", "context": {}, "options": {"embed": True}}, "'embed' has no effect"),
    ({"format": "jsonld-framed", "frame": {}, "options": {"omitGraph": True}}, "'omitGraph' has no effect"),
])
def test_serialize_rejects_bad_arguments(graph, kwargs, message):
    with pytest.raises(ValueError, match=message):
        graph.serialize(**kwargs)


def test_serialize_reports_rejected_context(graph):
    with pytest.raises(sparq.JsonLdError) as e:
        graph.serialize(format="jsonld-compact", context={"@version": 2})
    assert e.value.code == "invalid @version value"


DOC = {"@context": CONTEXT, "@id": "http://ex/s", "p": [1.5, True, "v", {"@id": "http://ex/o"}]}
EXPANDED = [{
    "@id": "http://ex/s",
    "http://ex/p": [{"@value": 1.5}, {"@value": True}, {"@value": "v"}, {"@id": "http://ex/o"}],
}]


def test_expand():
    assert sparq.expand(DOC) == EXPANDED
    relative = {"@id": "s", "http://ex/p": "v"}
    assert sparq.expand(relative, {"base": "http://ex/d/"})[0]["@id"] == "http://ex/d/s"
    context = {"expandContext": {"p": "http://ex/q"}}
    assert "http://ex/q" in sparq.expand({"p": "v"}, options=context)[0]


def test_compact():
    assert sparq.compact(EXPANDED, CONTEXT) == DOC
    out = sparq.compact(EXPANDED, {}, {"compactArrays": False})
    assert out["@graph"][0]["http://ex/p"][2] == "v"


def test_flatten():
    nested = {"@id": "http://ex/a", "http://ex/p": {"@id": "http://ex/b", "http://ex/q": "v"}}
    assert [n["@id"] for n in sparq.flatten(nested)] == ["http://ex/a", "http://ex/b"]
    out = sparq.flatten(nested, CONTEXT)
    assert out["@context"] == CONTEXT and len(out["@graph"]) == 2


def test_frame():
    frame = {"@context": CONTEXT, "@id": "http://ex/s"}
    assert sparq.frame(DOC, frame) == DOC
    out = sparq.frame(DOC, frame, {"omitGraph": False})
    assert out["@graph"][0]["@id"] == "http://ex/s"
    nested = [
        {"@id": "http://ex/s", "http://ex/p": {"@id": "http://ex/o"}},
        {"@id": "http://ex/o", "http://ex/q": "v"},
    ]
    embedded = sparq.frame(nested, frame)
    assert embedded["p"] == {"@id": "http://ex/o", "q": "v"}
    assert sparq.frame(nested, frame, {"embed": "@never"})["p"] == {"@id": "http://ex/o"}


def test_remote_documents_need_a_loader():
    doc = {"@context": REMOTE, "p": "v"}
    with pytest.raises(sparq.JsonLdError) as e:
        sparq.expand(doc)
    assert e.value.code == "loading remote context failed"
    assert isinstance(e.value, ValueError)

    seen = []

    def loader(url, options):
        seen.append(url)
        return {"contentType": "application/ld+json", "contextUrl": None,
                "documentUrl": url, "document": {"@context": CONTEXT}}

    options = {"documentLoader": loader}
    assert sparq.expand(doc, options) == [{"http://ex/p": [{"@value": "v"}]}]
    assert seen == [REMOTE]
    graph = sparq.Graph.load('<http://ex/s> <http://ex/p> "v" .')
    out = graph.serialize(format="jsonld-compact", context={"@context": REMOTE}, options=options)
    assert json.loads(out) == {"@context": REMOTE, "@id": "http://ex/s", "p": "v"}


def test_loader_exception_is_the_cause():
    def loader(url, options):
        raise KeyError("offline")

    with pytest.raises(sparq.JsonLdError) as e:
        sparq.expand({"@context": REMOTE}, {"documentLoader": loader})
    assert isinstance(e.value.__cause__, KeyError)


def test_loader_interrupt_is_not_a_jsonld_error():
    def loader(url, options):
        raise KeyboardInterrupt

    with pytest.raises(KeyboardInterrupt):
        sparq.expand({"@context": REMOTE}, {"documentLoader": loader})


def test_bad_options_and_values():
    for options in ({"embed": "@sometimes"}, {"ordered": "yes"}, {"documentLoader": 1},
                    {"processingMode": "json-ld-2"}, {"rdfDirection": "up"}, {"typo": 1}):
        with pytest.raises(ValueError, match=next(iter(options))):
            sparq.expand({}, options)
    with pytest.raises(ValueError):
        sparq.expand({"http://ex/p": float("nan")})


def test_unknown_option_with_none():
    assert sparq.expand(DOC, {"base": None}) == EXPANDED
    with pytest.raises(ValueError, match="unsupported JSON-LD option 'bse'"):
        sparq.expand(DOC, {"bse": None})


def test_json_scalar_types():
    values = [True, 1, False, 0, 2**100 + 1, "😀"]
    doc, = sparq.expand({"http://ex/p": values})
    actual = [v["@value"] for v in doc["http://ex/p"]]
    assert actual == values
    assert list(map(type, actual)) == list(map(type, values))
