"""Same-statement private trace perturbations for one preselected scan."""

import re

import tomllib
from common import execute, record

from .decode import PUBLIC


def variants(text):
    d = tomllib.loads(text)
    assert d["counts"] == [1] and d["t0"]["len"] == 1 and d["t1"]["len"] == 1
    for var, assertion in (
        ("target_0", "scan completeness or capacity"),
        ("source_0", "scan first payload"),
    ):
        line = next(s for s in text.splitlines() if s.startswith(var + " = "))
        assert d[var] == [0] * 4
        yield var, assertion, text.replace(line, var + " = [4, 0, 0, 0]")
        yield var + "_inactive", None, text.replace(line, var + " = [0, 0, 0, 4]")
    line = next(s for s in text.splitlines() if s.startswith("t0 = "))
    cells = list(re.finditer(r"\{ bound = [^}]+\}", line))
    assert len(cells) == 8
    live = cells[0].group()

    def substitute(i, replacement):
        return text.replace(line, line[: cells[i].start()] + replacement + line[cells[i].end() :])

    altered = re.sub(r'enc = "0x[0-9a-f]+"', 'enc = "0x' + "0" * 63 + '1"', live)
    yield "live", "scan completeness or capacity", substitute(0, altered)
    yield "padding", "table padding", substitute(2, live)
    yield (
        "length",
        "table order",
        text.replace(line, line.replace("len = 1", "len = 2")),
    )


def run(root, name, text):
    data = tomllib.loads(text)
    for variant, assertion, src in variants(text):
        v = tomllib.loads(src)
        assert data != v and all(data[k] == v[k] for k in PUBLIC)
        result = execute(root, name, src)
        record("controls", dict(id=variant, expected=assertion, **result))
        assert result["assertion"] == assertion and result["status"] == (
            "assertion" if assertion else "accepted"
        )
