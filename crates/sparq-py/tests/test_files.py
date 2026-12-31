"""Paths, and what Python code gets when a file or folder can't be read."""

import os
import sys

import pytest

import sparq

pytestmark = pytest.mark.skipif(sys.platform == "emscripten", reason="Pyodide has no file locks")

DATA = """
@prefix ex: <http://ex/> .
ex:alice ex:knows ex:bob ; ex:age 30 ; ex:name "Alice" .
ex:bob   ex:knows ex:carol ; ex:age 25 ; ex:name "Bob"@en .
ex:carol ex:age 35 .
"""


def g():
    return sparq.Graph.load(DATA)


class BytesPath:
    def __init__(self, path):
        self.path = path

    def __fspath__(self):
        return os.fsencode(self.path)


def test_load_path_protocol(tmp_path):
    path = tmp_path / "data.nq"
    path.write_text("<urn:s> <urn:p> <urn:o> <urn:g> .\n")
    assert sparq.Graph.load(BytesPath(path)).ask("ASK { GRAPH <urn:g> { ?s ?p ?o } }")


def test_load_filesystem_string(tmp_path):
    if os.name == "posix":
        path = tmp_path / os.fsdecode(b"data-\xff.ttl")
        path.write_text(DATA)
        assert len(sparq.Graph.load(str(path))) == len(sparq.Graph.load(path)) == 7
    with pytest.raises(UnicodeEncodeError):
        sparq.Graph.load('<urn:a> <urn:p> "\udcff" .')


def test_load_multiline_string(tmp_path):
    if os.name == "posix":
        multiline = tmp_path / "line\rbreak.ttl"
        multiline.write_text(DATA)
        assert len(sparq.Graph.load(multiline)) == 7
        with pytest.raises(ValueError):
            sparq.Graph.load(str(multiline))
    assert len(sparq.Graph.load(DATA.replace("\n", "\r"))) == 7


@pytest.mark.parametrize("as_path", [str, lambda p: p])
def test_load_invalid_utf8(tmp_path, as_path):
    path = tmp_path / "bad.ttl"
    data = b'<urn:s> <urn:p> "\xff" .'
    path.write_bytes(data)
    with pytest.raises(UnicodeDecodeError) as caught:
        sparq.Graph.load(as_path(path))
    assert caught.value.object == data
    assert caught.value.start == data.index(b"\xff")


def test_load_preserves_path_error():
    error = RuntimeError("path lookup failed")

    class BrokenPath:
        def __fspath__(self):
            raise error

    with pytest.raises(RuntimeError) as caught:
        sparq.Graph.load(BrokenPath())
    assert caught.value is error


def test_load_rejects_non_path(tmp_path):
    with pytest.raises(TypeError):
        sparq.Graph.load(42)
    path = tmp_path / "data.ttl"
    path.write_text(DATA)
    for source in (os.fsencode(path), DATA.encode()):
        with pytest.raises(TypeError, match="not bytes"):
            sparq.Graph.load(source)


def test_load_missing_path(tmp_path):
    path = tmp_path / "missing.ttl"
    with pytest.raises(FileNotFoundError) as caught:
        sparq.Graph.load(path)
    assert caught.value.filename == str(path)


@pytest.mark.parametrize("read", [
    lambda a: a.text_search("Alice"),
    lambda a: a.build_text_index(),
    lambda a: a.inconsistencies(),
    lambda a: a.copy(),
    len,
])
def test_frozen_graph_rejects_reads(tmp_path, read):
    d = tmp_path / "db"
    g().save(d)
    a = sparq.Graph.open(d)
    assert a.text_search("Alice")
    a._freeze_for_test("failed swap")
    with pytest.raises(OSError, match="failed swap"):
        read(a)


@pytest.mark.parametrize("open_graph", [sparq.Graph.open, sparq.Graph.open_read_only])
def test_open_missing_dir(tmp_path, open_graph):
    with pytest.raises(FileNotFoundError, match="cannot open .*nope"):
        open_graph(tmp_path / "nope")


@pytest.mark.parametrize("open_graph", [sparq.Graph.open, sparq.Graph.open_read_only])
def test_open_bytes_path(tmp_path, open_graph):
    path = tmp_path / "db"
    g().save(path)
    assert len(open_graph(BytesPath(path))) == 7


def test_save_bytes_path(tmp_path):
    path = tmp_path / "db"
    g().save(BytesPath(path))
    assert len(sparq.Graph.open(path)) == 7


@pytest.mark.parametrize("operation", [
    lambda a: a.copy(),
    lambda a: a.serialize("nquads"),
    lambda a: a.serialize("trig-pretty"),
    lambda a: a.serialize("jsonld"),
    lambda a: a.serialize("jsonld-compact", context={}),
    lambda a: a.query("SELECT * { GRAPH ?g { ?s ?p ?o } }"),
    lambda a: a.update("INSERT DATA { <urn:s> <urn:p> 1 }"),
])
def test_unavailable_named_graph_after_compaction(tmp_path, operation):
    d = tmp_path / "db"
    data = "<http://ex/s> <http://ex/p> <http://ex/o> <http://ex/g> .\n"
    sparq.Graph.load(data, format="nquads").save(d)
    a = sparq.Graph.open(d)
    a.save(d)  # compacts: the named graph opens again on its next use
    slot = d / "named" / "0"
    slot.rename(tmp_path / "aside")
    assert a.serialize("ntriples") == ""
    assert not a.ask("ASK { ?s ?p ?o }")
    with pytest.raises(OSError, match="could not be opened"):
        operation(a)
    (tmp_path / "aside").rename(slot)
    assert len(a) == 0
    assert a.copy().ask("ASK { GRAPH <http://ex/g> { ?s ?p ?o } }")
