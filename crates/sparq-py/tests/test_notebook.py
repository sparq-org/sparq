"""Tests for the ``%%sparq`` notebook magic (``%load_ext sparq``).

They run the magic in a real IPython shell, against an in-process ``sparq.Graph`` and against
a loopback HTTP server that plays the endpoint, so no network is needed. Without IPython only
the import test runs.
"""

import http.server
import json
import subprocess
import sys
import threading
import time
import urllib.parse

import pytest

import sparq

DATA = """
@prefix ex: <http://ex/> .
ex:alice ex:age 30 ; ex:name "Alice" ; ex:knows ex:bob .
ex:bob   ex:name "Bob"@en .
"""


def test_import_does_not_need_ipython():
    code = (
        "import sys; sys.modules['IPython'] = None; import sparq; "
        "assert len(sparq.Graph.load('<http://a> <http://b> <http://c> .')) == 1; "
        "assert sparq.__version__"
    )
    subprocess.run([sys.executable, "-c", code], check=True)


def test_n3_is_loadable_ntriples():
    data = r"""
        <http://ex/s> <http://ex/p> "a \"quoted\" \\ back\nnew\rcarriage"@en .
        <http://ex/s> <http://ex/p> <<( <http://ex/s> <http://ex/p> "in\nner" )>> .
        <http://ex/s> <http://ex/p> "1"^^<http://ex/type> .
    """
    everything = "CONSTRUCT WHERE { ?s ?p ?o }"
    triples = sparq.Graph.load(data).construct(everything)
    lines = [" ".join(term.n3() for term in triple) + " ." for triple in triples]
    assert len(triples) == 3 and not any("\n" in line or "\r" in line for line in lines)
    again = sparq.Graph.load("\n".join(lines), format="ntriples").construct(everything)
    assert set(again) == set(triples)


# --- the magic ----------------------------------------------------------------


@pytest.fixture
def ip():
    pytest.importorskip("IPython", reason="the %%sparq magic needs IPython")
    from IPython.core.interactiveshell import InteractiveShell

    InteractiveShell.clear_instance()
    shell = InteractiveShell.instance()
    shell.run_line_magic("load_ext", "sparq")
    shell.user_ns["g"] = sparq.Graph.load(DATA)
    yield shell
    InteractiveShell.clear_instance()


@pytest.fixture
def endpoint():
    """A loopback endpoint: `reply` is what it answers, `seen` what it was sent.

    With `drip` it sends a byte, waits that many seconds, sends the next one, and so on.
    """

    class Endpoint(http.server.ThreadingHTTPServer):
        reply = (200, "application/sparql-results+json", '{"head":{},"boolean":true}')
        extra = {}
        drip = 0

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            body = self.rfile.read(int(self.headers["Content-Length"])).decode()
            self.server.seen.append((self.path, dict(self.headers), urllib.parse.parse_qs(body)))
            status, content_type, text = self.server.reply
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            for name, value in self.server.extra.items():
                self.send_header(name, value)
            self.end_headers()
            if not self.server.drip:
                self.wfile.write(text if isinstance(text, bytes) else text.encode())
                return
            try:
                for byte in text.encode():
                    self.wfile.write(bytes([byte]))
                    time.sleep(self.server.drip)
            except OSError:
                pass  # the client gave up

        def log_message(self, *args):
            pass

    server = Endpoint(("127.0.0.1", 0), Handler)
    server.seen = []
    server.url = f"http://127.0.0.1:{server.server_port}/sparql"
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield server
    server.shutdown()
    server.server_close()


def run(ip, cell):
    """Run a cell the way a notebook does; returns its value or raises its error."""
    outcome = ip.run_cell(cell)
    outcome.raise_error()
    return outcome.result


def fails(ip, cell):
    """The message of the usage error (no traceback in the notebook) that `cell` ends in."""
    from IPython.core.error import UsageError

    with pytest.raises(UsageError) as caught:
        run(ip, cell)
    return str(caught.value)


def html(ip, value):
    return ip.display_formatter.format(value)[0]["text/html"]


def text(ip, value):
    return ip.display_formatter.format(value)[0]["text/plain"]


def results(*rows, variables=("x",)):
    return json.dumps({"head": {"vars": list(variables)}, "results": {"bindings": list(rows)}})


def test_select_shows_a_table(ip):
    res = run(ip, "%%sparq g\nPREFIX ex: <http://ex/>\nSELECT ?s ?age ?n WHERE { ?s ex:name ?n OPTIONAL { ?s ex:age ?age } } ORDER BY ?s")
    assert [r["s"].value for r in res] == ["http://ex/alice", "http://ex/bob"]
    table = html(ip, res)
    assert ">?age</th>" in table
    assert "&lt;http://ex/alice&gt;" in table
    assert "30" in table and "^^xsd:integer" in table and "@en" in table
    assert "2 solutions" in table
    plain = text(ip, res)
    assert "?age" in plain and "<http://ex/bob>" in plain and "Bob@en" in plain


def test_query_results_cannot_inject_markup(ip, endpoint):
    evil = "<img src=x onerror=alert(1)>"
    endpoint.reply = (200, "application/sparql-results+json", results(
        {evil: {"type": "literal", "value": evil}},
        {evil: {"type": "literal", "value": "x", "xml:lang": evil}},
        {evil: {"type": "literal", "value": "x", "datatype": evil}},
        {evil: {"type": "uri", "value": evil}},
        {evil: {"type": "bnode", "value": evil}},
        variables=[evil],
    ))
    table = html(ip, run(ip, f"%%sparq {endpoint.url}\nSELECT * WHERE {{ ?s ?p ?o }}"))
    assert "<img" not in table
    assert table.count("&lt;img src=x onerror=alert(1)&gt;") == 6
    # Jupyter typesets $...$ in HTML output, and TeX can carry links; the table opts out.
    assert "tex2jax_ignore" in table and "mathjax_ignore" in table


def test_control_characters_do_not_reach_a_terminal(ip, endpoint):
    endpoint.reply = (200, "application/sparql-results+json", results({"x": {"type": "literal", "value": "\x1b[2Jgone\nline"}}))
    shown = text(ip, run(ip, f"%%sparq {endpoint.url}\nSELECT ?x {{}}"))
    assert "\x1b" not in shown and "\\u001b[2Jgone\\nline" in shown
    endpoint.reply = (500, "text/plain", "\x1b[2Jboom")
    assert "\x1b" not in fails(ip, f"%%sparq {endpoint.url}\nASK {{}}")
    endpoint.reply = (200, "text/turtle", '<http://a> <http://b> "\x1b[2J" .\n')
    assert "\x1b" not in text(ip, run(ip, f"%%sparq {endpoint.url}\nCONSTRUCT WHERE {{ ?s ?p ?o }}"))


def test_long_results_are_cut_and_say_so(ip):
    ip.user_ns["big"] = sparq.Graph.load("".join(f"<http://ex/s> <http://ex/p> {i} .\n" for i in range(150)))
    res = run(ip, "%%sparq big\nSELECT ?o { ?s ?p ?o }")
    assert len(res) == 150
    assert html(ip, res).count("<tr>") == 101
    assert "first 100 of 150 solutions" in html(ip, res)
    header, *rows, count = text(ip, res).split("\n")
    assert len(rows) == 100 and count == "(first 100 of 150 solutions)"

    triples = run(ip, "%%sparq big\nCONSTRUCT WHERE { ?s ?p ?o }")
    assert triples.count("\n") == 150
    *lines, count = text(ip, triples).split("\n")
    assert len(lines) == 100 and count == "(first 100 of 150 lines)"


def test_a_long_value_is_cut_where_it_is_shown(ip, endpoint):
    long = "x" * 200_000
    ip.user_ns["wide"] = sparq.Graph.load(
        f'<http://ex/0> <http://ex/p> "{long}" .\n'
        + "".join(f'<http://ex/{i}> <http://ex/p> "short" .\n' for i in range(1, 100))
    )
    res = run(ip, "%%sparq wide\nSELECT ?o ?s { ?s ?p ?o }")
    triples = run(ip, "%%sparq wide\nCONSTRUCT WHERE { ?s ?p ?o }")
    assert long in [row["o"].value for row in res] and long in triples
    # One long value must not widen the other 99 rows by as much.
    for shown in (html(ip, res), text(ip, res)):
        assert "x" * 500 + "…" in shown and "x" * 501 not in shown and len(shown) < 100_000
    assert max(map(len, text(ip, triples).split("\n"))) == 501

    # An IRI, a tag or a variable name can be long as well.
    endpoint.reply = (200, "application/sparql-results+json", results(
        {long: {"type": "literal", "value": "v", "datatype": long}},
        {long: {"type": "literal", "value": "v", "xml:lang": long}},
        {long: {"type": "uri", "value": long}},
        variables=[long],
    ))
    res = run(ip, f"%%sparq {endpoint.url}\nSELECT * {{}}")
    assert len(html(ip, res)) < 5_000 and len(text(ip, res)) < 5_000


def test_an_empty_string_does_not_look_unbound(ip):
    ip.user_ns["e"] = sparq.Graph.load('<http://ex/s> <http://ex/p> "" .')
    table = html(ip, run(ip, "%%sparq e\nSELECT ?o ?none { ?s ?p ?o }"))
    assert ">&quot;&quot;</td><td></td>" in table


def test_ask_is_a_boolean(ip):
    assert run(ip, "%%sparq g\nASK { <http://ex/alice> ?p ?o }") is True
    assert run(ip, "%%sparq g\nASK { <http://ex/nobody> ?p ?o }") is False


@pytest.mark.parametrize("query", ["CONSTRUCT WHERE { ?s ?p ?o }", "# describe\nDESCRIBE <http://ex/alice>"])
def test_construct_is_text_that_loads_again(ip, query):
    res = run(ip, f"%%sparq g -o out\n{query}")
    assert '<http://ex/alice> <http://ex/name> "Alice" .' in res.splitlines()
    assert text(ip, res) == res.rstrip("\n")  # lines, not a quoted string
    again = sparq.Graph.load(ip.user_ns["out"])
    assert again.ask('ASK { <http://ex/alice> <http://ex/age> 30 }')


def test_result_is_kept_in_a_variable(ip):
    res = run(ip, "%%sparq -o people g\nSELECT ?s { ?s <http://ex/name> ?n }")
    assert ip.user_ns["people"] is res
    assert "not a variable name" in fails(ip, "%%sparq g -o 1x\nASK {}")


def test_line_form(ip):
    # IPython must not expand $this or the braces, and spacing inside a literal stays.
    run(ip, "res = %sparq g SELECT $this ('a  b' AS ?x) { $this <http://ex/age> 30 }")
    (row,) = ip.user_ns["res"].rows
    assert (row["this"].value, row["x"].value) == ("http://ex/alice", "a  b")
    run(ip, "this = 1\n%sparq g DESCRIBE $this")  # `DESCRIBE 1` would not parse
    run(ip, "%sparq -o yes g ASK {}")
    assert ip.user_ns["yes"] is True


def test_updates_only_when_asked_for(ip, endpoint):
    ip.user_ns["url"] = endpoint.url
    for target in ("g", "url"):
        for update in (
            "INSERT DATA { <http://ex/x> <http://ex/p> 1 }",
            "# SELECT\nPREFIX ex: <http://ex/#a>\nbase <http://ex/>\nDELETE WHERE { ?s ?p ?o }",
            "CLEAR ALL",
        ):
            assert "--update" in fails(ip, f"%%sparq {target}\n{update}")
    assert endpoint.seen == []
    assert len(ip.user_ns["g"]) == 4

    assert run(ip, "%%sparq g --update\nINSERT DATA { <http://ex/x> <http://ex/p> 1 }") is None
    assert len(ip.user_ns["g"]) == 5
    endpoint.reply = (204, "text/plain", "")
    run(ip, "%%sparq --update url\nCLEAR ALL")
    assert endpoint.seen[0][2] == {"update": ["CLEAR ALL"]}


def test_an_update_is_applied_only_if_an_endpoint_says_so(ip, endpoint, capsys):
    endpoint.reply = (204, "text/plain", "")
    run(ip, f"%%sparq {endpoint.url} --update\nCLEAR ALL")
    assert capsys.readouterr().out == "Update applied.\n"
    # Fuseki answers `*/*` with a web page that says "Success"; plain text tells the two apart.
    assert endpoint.seen[0][1]["Accept"].startswith("text/plain,")
    # A sign-in page, or an app that serves its start page on every path.
    endpoint.reply = (200, "text/html; charset=utf-8", "<html>Please sign in</html>")
    assert "web page" in fails(ip, f"%%sparq {endpoint.url} --update\nCLEAR ALL")
    assert "Update applied" not in capsys.readouterr().out


def test_endpoint_request_and_terms(ip, endpoint):
    endpoint.reply = (200, "application/sparql-results+json; charset=utf-8", results(
        {
            "a": {"type": "uri", "value": "http://ex/a"},
            "b": {"type": "literal", "value": "plain", "datatype": None},
            "c": {"type": "typed-literal", "value": "1", "datatype": "http://www.w3.org/2001/XMLSchema#integer"},
            "d": {"type": "literal", "value": "salam", "xml:lang": "ar", "its:dir": "rtl"},
            "e": {"type": "bnode", "value": "b0"},
            "f": {"type": "triple", "value": {
                "subject": {"type": "uri", "value": "http://ex/s"},
                "predicate": {"type": "uri", "value": "http://ex/p"},
                "object": {"type": "literal", "value": "o"}}},
        },
        variables=["a", "b", "c", "d", "e", "f", "g"],
    ))
    res = run(ip, f"%%sparq {endpoint.url}\nSELECT * {{ ?s ?p ?o }}")
    path, headers, form = endpoint.seen[0]
    assert (path, form) == ("/sparql", {"query": ["SELECT * { ?s ?p ?o }"]})
    assert "application/sparql-results+json" in headers["Accept"]
    assert "Authorization" not in headers
    assert isinstance(res, sparq.QueryResult) and res.vars == list("abcdefg")
    # The same terms, attribute for attribute, that an in-process query gives.
    local = sparq.Graph.load("<http://ex/s> <http://ex/p> 1 .").query(
        'SELECT (<http://ex/a> AS ?a) ("plain" AS ?b) (1 AS ?c) (STRLANGDIR("salam","ar","rtl") AS ?d) '
        '(<<( <http://ex/s> <http://ex/p> "o" )>> AS ?f) {}'
    ).rows[0]
    row = res[0]
    assert {k: row[k] for k in "abcdf"} == local
    assert row["e"].n3() == "_:b0" and "g" not in row


def test_endpoint_ask_and_graph(ip, endpoint):
    assert run(ip, f"%%sparq {endpoint.url}\nASK {{ ?s ?p ?o }}") is True
    turtle = "@prefix ex: <http://ex/> .\nex:a ex:b ex:c .\n"
    endpoint.reply = (200, "text/turtle; charset=utf-8", turtle)
    assert run(ip, f"%%sparq {endpoint.url}\nCONSTRUCT WHERE {{ ?s ?p ?o }}") == turtle
    assert "text/turtle" in endpoint.seen[1][1]["Accept"]


@pytest.mark.parametrize("query, kind, body", [
    ("SELECT ?x {}", "application/sparql-results+json",
     b'{"head":{"vars":["x"]},"results":{"bindings":[{"x":{"type":"literal","value":"\xff"}}]}}'),
    ("CONSTRUCT WHERE { ?s ?p ?o }", "text/turtle", b'<urn:s> <urn:p> "\xff" .'),
])
def test_endpoint_rejects_invalid_utf8(ip, endpoint, query, kind, body):
    endpoint.reply = (200, kind, body)
    assert "UTF-8" in fails(ip, f"%%sparq {endpoint.url} -o answer\n{query}")
    assert "answer" not in ip.user_ns


@pytest.mark.parametrize("query, body", [
    ("SELECT ?x {}", '{"head":{},"boolean":false}'),
    ("ASK {}", results({})),
    ("SELECT ?x {}", '{"head":{"vars":["x"]},"results":{"bindings":{}}}'),
])
def test_endpoint_rejects_wrong_result_shape(ip, endpoint, query, body):
    endpoint.reply = (200, "application/sparql-results+json", body)
    assert "not a SPARQL JSON result" in fails(ip, f"%%sparq {endpoint.url}\n{query}")


@pytest.mark.parametrize("obj", ['"hello"@EN-us', '"hi"@EN--rtl', r'<<( <urn:s> <urn:p> "a\tb" )>>'])
def test_endpoint_term_identity(ip, endpoint, obj):
    query = "SELECT ?x { ?s ?p ?x }"
    graph = sparq.Graph.load(f"<urn:a> <urn:b> {obj} .")
    local = graph.query(query)[0]["x"]
    body = graph.query_json(query).replace('"en-us"', '"EN-us"').replace('"en"', '"EN"')
    endpoint.reply = (200, "application/sparql-results+json", body)
    remote = run(ip, f"%%sparq {endpoint.url}\n{query}")[0]["x"]
    assert remote == local
    assert hash(remote) == hash(local)


def test_token_comes_from_a_variable(ip, endpoint):
    ip.user_ns["secret"] = "abc123"
    run(ip, f"%%sparq {endpoint.url} --token secret\nASK {{}}")
    assert endpoint.seen[0][1]["Authorization"] == "Bearer abc123"
    assert "abc124" not in fails(ip, f"%%sparq {endpoint.url} --token abc124\nASK {{}}")
    assert len(endpoint.seen) == 1


def test_redirects_are_reported_not_followed(ip, endpoint):
    # Following one would hand the token to another host.
    moved = endpoint.url.replace("127.0.0.1", "localhost")
    endpoint.reply, endpoint.extra = (302, "text/plain", ""), {"Location": moved}
    message = fails(ip, f"%%sparq {endpoint.url}\nASK {{}}")
    assert "302" in message and moved in message
    assert len(endpoint.seen) == 1


def test_clear_errors(ip, endpoint):
    # The engine's own message, with a position, for a syntax error.
    message = fails(ip, "%%sparq g\nSELECT ?s WHERE { ?s ?p }")
    assert "1:" in message or "line" in message
    fails(ip, "%%sparq g\nSELEC ?s")
    fails(ip, "%%sparq g --update\nINSERT nonsense")

    endpoint.reply = (400, "application/json", '{"error":"malformed query"}')
    message = fails(ip, f"%%sparq {endpoint.url}\nSELECT nonsense")
    assert "HTTP 400" in message and "malformed query" in message
    endpoint.reply = (200, "text/html", "<html>a web page</html>")
    assert "text/html" in fails(ip, f"%%sparq {endpoint.url}\nASK {{}}")
    for broken in ("not json", "[]", '{"head":{}}', '{"boolean":"false"}', '{"results":{"bindings":[{"x":{"type":"uri"}}]}}'):
        endpoint.reply = (200, "application/sparql-results+json", broken)
        assert "not a SPARQL JSON result" in fails(ip, f"%%sparq {endpoint.url}\nASK {{}}")

    # Refused here: some endpoints run whatever arrives.
    before = len(endpoint.seen)
    assert "expected SELECT, ASK, CONSTRUCT or DESCRIBE" in fails(ip, f"%%sparq {endpoint.url}\nSELEC ?s")
    assert len(endpoint.seen) == before

    endpoint.shutdown()
    endpoint.server_close()
    assert "cannot reach " + endpoint.url in fails(ip, f"%%sparq {endpoint.url}\nASK {{}}")


def test_deeply_nested_json_is_a_clear_error(ip, endpoint):
    endpoint.reply = (200, "application/sparql-results+json", "[" * 200_000)
    assert "not a SPARQL JSON result" in fails(ip, f"%%sparq {endpoint.url}\nASK {{}}")


@pytest.mark.parametrize("status, message", [(200, "timed out"), (500, "HTTP 500")])
@pytest.mark.parametrize("drip", [0.05, 30], ids=["trickles", "stalls"])
def test_a_slow_reply_is_given_up(ip, endpoint, status, message, drip):
    # The timeout is for the whole reply: a byte now and then does not extend it.
    endpoint.reply, endpoint.drip = (status, "application/sparql-results+json", " " * 200), drip
    start = time.monotonic()
    assert message in fails(ip, f"%%sparq {endpoint.url} --timeout 0.5\nASK {{}}")
    assert time.monotonic() - start < 5


def test_a_reply_that_breaks_off_is_an_error(ip, endpoint):
    # Half a CONSTRUCT result still parses, so nobody would notice.
    endpoint.reply, endpoint.extra = (200, "text/turtle", "<http://a> <http://b> 1 .\n"), {"Content-Length": "1000"}
    assert "cannot reach" in fails(ip, f"%%sparq {endpoint.url}\nCONSTRUCT WHERE {{ ?s ?p ?o }}")


def test_target_and_option_mistakes(ip):
    ip.user_ns["notes"], ip.user_ns["n"] = "file:///etc/passwd", 3
    assert "no variable named 'missing'" in fails(ip, "%%sparq missing\nASK {}")
    assert "neither a sparq.Graph nor an http(s) URL" in fails(ip, "%%sparq notes\nASK {}")
    assert "neither a sparq.Graph nor an http(s) URL" in fails(ip, "%%sparq n\nASK {}")
    assert "user name or password" in fails(ip, "%%sparq http://u:p@localhost/sparql\nASK {}")
    for bad in ("%%sparq\nASK {}", "%%sparq g --nope\nASK {}", "%%sparq g extra\nASK {}", "%sparq g"):
        assert "usage" in fails(ip, bad)
    message = fails(ip, "%%sparq http://u:pass@[::1/sparql\nASK {}")
    assert "not a valid URL" in message and "pass" not in message
    for seconds in ("0", "-1", "inf", "nan", "1e300", "soon"):
        assert "--timeout" in fails(ip, f"%%sparq http://localhost/ --timeout {seconds}\nASK {{}}")
