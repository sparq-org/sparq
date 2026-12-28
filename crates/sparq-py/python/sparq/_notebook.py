"""The ``%%sparq`` notebook magic, registered by ``%load_ext sparq``. Only this needs IPython."""

import argparse
import html
import http.client
import json
import re
import urllib.error
import urllib.parse
import urllib.request

from IPython.core.error import UsageError
from IPython.core.magic import no_var_expand

from .sparq import Graph, QueryResult, Term, __version__

# A longer table is cut, and says so: every row costs the browser. The result has them all.
SHOWN_ROWS = 100

_XSD = "http://www.w3.org/2001/XMLSchema#"
_RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"

_RESULTS = ("application/sparql-results+json", "application/json")
_TRIPLES = ("application/n-triples", "text/turtle", "text/plain")
_ANSWERS = {"SELECT": _RESULTS, "ASK": _RESULTS, "CONSTRUCT": _TRIPLES, "DESCRIBE": _TRIPLES}
_UPDATES = {"INSERT", "DELETE", "WITH", "LOAD", "CLEAR", "DROP", "CREATE", "ADD", "COPY", "MOVE"}

# Finds the word that says what kind of request this is, past comments and the prologue.
_GAP = r"(?:\s|#[^\n\r]*(?:[\n\r]|$))*"
_FIRST_WORD = re.compile(
    rf"{_GAP}(?:(?:PREFIX\b{_GAP}[^\s:]*:{_GAP}<[^>]*>|BASE\b{_GAP}<[^>]*>"
    rf"|VERSION\b{_GAP}(?:\"[^\"]*\"|'[^']*')){_GAP})*(\w*)",
    re.IGNORECASE,
)


def load(ipython):
    """Register ``%%sparq`` and show every ``QueryResult`` as a table."""

    @no_var_expand  # `{ ?s ?p ?o }` and `$s` are SPARQL here, not Python
    def sparq(line, cell=None):
        """Run SPARQL on a sparq.Graph or on a SPARQL endpoint.

        %%sparq [-o NAME] [--update] [--token NAME] [--timeout SECONDS] TARGET
        SELECT ...

        TARGET is a variable that holds a sparq.Graph or an endpoint URL, or the URL itself.
        SELECT gives a sparq.QueryResult (shown as a table), ASK a bool, and CONSTRUCT and
        DESCRIBE a str of triples.

        -o NAME            also keep the result in this variable
        --update           run a SPARQL Update; without it only queries run
        --token NAME       variable that holds the bearer token for the endpoint
        --timeout SECONDS  how long to wait for the endpoint (default: 60)

        One line, with the options first: people = %sparq TARGET SELECT ...
        """
        return _run(ipython.user_ns, line, cell)

    ipython.register_magic_function(sparq, "line_cell")
    formatters = ipython.display_formatter.formatters
    formatters["text/html"].for_type(QueryResult, _to_html)
    formatters["text/plain"].for_type(QueryResult, lambda res, p, cycle: p.text(_to_text(res)))


# --- the request ---------------------------------------------------------------


class _Parser(argparse.ArgumentParser):
    def error(self, message):  # argparse would exit
        raise UsageError(f"{message}\n{self.format_usage()}")


def _parse(line, cell):
    """The options and the SPARQL text of a magic call."""
    parser = _Parser(prog="%sparq" if cell is None else "%%sparq", add_help=False, allow_abbrev=False)
    parser.add_argument("-o", dest="out", metavar="NAME")
    parser.add_argument("--update", action="store_true")
    parser.add_argument("--token", metavar="NAME")
    parser.add_argument("--timeout", type=float, default=60, metavar="SECONDS")
    parser.add_argument("target", metavar="TARGET")
    if cell is None:
        parser.add_argument("sparql", nargs=argparse.REMAINDER, metavar="SPARQL")
    words = line.split()
    args = parser.parse_args(words)
    if cell is None:
        # Cut the query from the line itself: spaces inside a literal count.
        before = len(words) - len(args.sparql)
        cell = line.split(None, before)[before] if args.sparql else ""
    cell = cell.rstrip()
    if not cell:
        parser.error("there is no SPARQL to run")
    if args.out and not args.out.isidentifier():
        parser.error(f"{args.out!r} is not a variable name")
    if args.out and args.update:
        parser.error("an update has no result to keep, so -o does not go with --update")
    return args, cell


def _run(variables, line, cell):
    args, sparql = _parse(line, cell)
    target = _target(variables, args.target)
    word = _FIRST_WORD.match(sparql).group(1).upper()
    if word in _UPDATES and not args.update:
        raise UsageError(f"this is a SPARQL Update ({word}); add --update to run it")
    if isinstance(target, Graph):
        result = _ask_graph(target, word, sparql, args.update)
    else:
        result = _ask_endpoint(target, word, sparql, args.update, _token(variables, args.token), args.timeout)
    if args.update:
        print("Update applied.")
    if args.out:
        variables[args.out] = result
    return result


def _target(variables, name):
    """The graph or the endpoint URL that the user named."""
    if "://" in name:
        target = name
    elif name in variables:
        target = variables[name]
    else:
        raise UsageError(f"there is no variable named {name!r}")
    if isinstance(target, Graph):
        return target
    if not isinstance(target, str) or not re.match(r"https?://", target, re.IGNORECASE):
        raise UsageError(f"{name!r} is neither a sparq.Graph nor an http(s) URL")
    if "@" in urllib.parse.urlsplit(target).netloc:
        raise UsageError("an endpoint URL cannot carry a user name or password; use --token")
    return target


def _token(variables, name):
    if name is None:
        return None
    token = variables.get(name)
    # Never quote the value, nor the name: it may be the token itself, typed by mistake.
    if not isinstance(token, str) or not re.fullmatch(r"[\x21-\x7e]+", token.strip()):
        raise UsageError("--token takes the name of a variable that holds the token as a string")
    return token.strip()


def _ask_graph(graph, word, sparql, update):
    try:
        if update:
            return graph.update(sparql)
        if word == "ASK":
            return graph.ask(sparql)
        if word in ("CONSTRUCT", "DESCRIBE"):
            triples = graph.construct(sparql) if word == "CONSTRUCT" else graph.describe(sparql)
            return RdfText("".join(f"{s.n3()} {p.n3()} {o.n3()} .\n" for s, p, o in triples))
        return graph.query(sparql)  # which says what is wrong with anything else
    except (ValueError, OSError) as error:
        raise UsageError(_printable(str(error), keep="\n")) from None


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):  # following one would hand the token to another host
        return None


def _ask_endpoint(url, word, sparql, update, token, timeout):
    if not update and word not in _ANSWERS:
        raise UsageError(f"expected SELECT, ASK, CONSTRUCT or DESCRIBE, found {word!r}")
    kinds = () if update else _ANSWERS[word]
    headers = {"Accept": ", ".join(kinds[:2]) or "*/*", "User-Agent": f"sparq-rdf/{__version__}"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    form = urllib.parse.urlencode({"update" if update else "query": sparql}).encode()
    try:
        request = urllib.request.Request(url, form, headers)
        with urllib.request.build_opener(_NoRedirect).open(request, timeout=timeout) as reply:
            kind, body = reply.headers.get_content_type(), reply.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as error:
        with error:
            moved = error.headers.get("Location") if 300 <= error.code < 400 else None
            detail = f"it moved to {moved}" if moved else error.read(1000).decode("utf-8", "replace")
        raise UsageError(_printable(f"{url} answered HTTP {error.code} {error.reason}: {detail}")) from None
    except (OSError, ValueError, http.client.HTTPException) as error:
        reason = getattr(error, "reason", None) or error
        raise UsageError(_printable(f"cannot reach {url}: {reason}")) from None
    if update:
        return None
    if kind not in kinds:
        raise UsageError(_printable(f"{url} answered with {kind}, not {kinds[0]}; is it a SPARQL endpoint?"))
    if kinds is _TRIPLES:
        return RdfText(body)
    try:
        return _read_results(json.loads(body))
    except (KeyError, TypeError, ValueError, AttributeError):
        raise UsageError(f"{url} answered with something that is not a SPARQL JSON result") from None


# --- the result ----------------------------------------------------------------


class RdfText(str):
    """Triples as text: a ``str`` that a notebook shows as lines instead of quoted."""

    def _repr_pretty_(self, p, cycle):
        p.text(_printable(self.rstrip("\n"), keep="\n\t"))


def _read_results(document):
    """A SPARQL JSON results document as the values an in-process query gives."""
    if "boolean" in document:
        if not isinstance(document["boolean"], bool):
            raise ValueError(document["boolean"])
        return document["boolean"]
    rows = document["results"]["bindings"]
    return QueryResult._make(
        document["head"]["vars"],
        [{name: _read_term(term) for name, term in row.items()} for row in rows],
    )


def _read_term(term):
    kind, value = term["type"], term["value"]
    if kind == "triple":
        value = " ".join(_read_term(value[part]).n3() for part in ("subject", "predicate", "object"))
    if kind in ("uri", "bnode", "triple"):
        return Term._make(kind, value, None, None, None)
    if kind not in ("literal", "typed-literal"):  # the second is from before SPARQL 1.1
        raise ValueError(kind)
    language, direction = term.get("xml:lang"), term.get("its:dir")
    if language is None:
        datatype = term.get("datatype", _XSD + "string")
    else:
        datatype = _RDF + ("dirLangString" if direction else "langString")
    return Term._make("literal", value, language, datatype, direction)


def _printable(text, keep=""):
    """`text` with control characters spelled out: to a terminal they are commands."""
    return re.sub(
        r"[\x00-\x1f\x7f-\x9f]",
        lambda m: m[0] if m[0] in keep else {"\n": "\\n", "\r": "\\r", "\t": "\\t"}.get(m[0], f"\\u{ord(m[0]):04x}"),
        text,
    )


def _cell(term):
    """What a table shows for a term: its text, and the tag that follows a literal."""
    if term.kind != "literal":
        return term.n3(), ""
    if term.language:
        tag = f"@{term.language}" + (f"--{term.direction}" if term.direction else "")
    elif term.datatype == _XSD + "string":
        tag = ""
    elif term.datatype.startswith(_XSD):
        tag = "^^xsd:" + term.datatype[len(_XSD) :]
    else:
        tag = f"^^<{term.datatype}>"
    return term.value or '""', tag  # an empty cell means unbound


def _count(result):
    total = len(result)
    some = f"first {SHOWN_ROWS} of " if total > SHOWN_ROWS else ""
    return f"{some}{total} solution{'' if total == 1 else 's'}"


def _to_html(result):
    """The result as an HTML table. Every value comes from the data, so every one is escaped."""

    def cell(term):
        if term is None:
            return "<td></td>"
        value, tag = map(html.escape, _cell(term))
        return f"<td dir='auto' style='text-align:start'>{value}{f'<small>{tag}</small>' if tag else ''}</td>"

    head = "".join(f"<th scope='col' style='text-align:start'>?{html.escape(name)}</th>" for name in result.vars)
    rows = "".join(
        f"<tr>{''.join(cell(row.get(name)) for name in result.vars)}</tr>" for row in result[:SHOWN_ROWS]
    )
    # The classes keep Jupyter from typesetting $...$ in the data as TeX.
    return (
        f"<table class='tex2jax_ignore mathjax_ignore'><caption>{_count(result)}</caption>"
        f"<thead><tr>{head}</tr></thead><tbody>{rows}</tbody></table>"
    )


def _to_text(result):
    """The same table for a terminal."""
    lines = [[f"?{name}" for name in result.vars]]
    for row in result[:SHOWN_ROWS]:
        lines.append(["".join(_cell(row[name])) if name in row else "" for name in result.vars])
    lines = [[_printable(text) for text in line] for line in lines]
    widths = [max(map(len, column)) for column in zip(*lines)]
    return "\n".join(
        ["  ".join(text.ljust(width) for text, width in zip(line, widths)).rstrip() for line in lines]
        + [f"({_count(result)})"]
    )
