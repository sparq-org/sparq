"""Read back a generated fixture and verify the input graph and release."""

from answers import check_cells, release
from common import sha

PUBLIC = [
    "request_digest",
    "input_commitment",
    "signature_mode",
    "bounds",
    "parameters",
    "indices",
    "result",
    "statement_binding",
]


def decode(c, v, wire):
    assert wire["bounds"] == c["bounds"]
    assert bytes(wire["request_digest"]).hex() == sha(c["query"])
    assert wire["presentation_salt"] == [3] * 32 and wire["signature_mode"] == 0
    check_cells(c, wire, v["dictionary"], c["data"])
    names = [s[1:] for s in c["columns"]]
    result, canonical = release(wire["result"], names, v["dictionary"])
    if not names:
        assert type(result) is bool
        return {"ask": result}, canonical
    assert names == v["answer"]["vars"] and len(wire["result"]["rows"]) == c["bounds"][2]
    return {"vars": names, "rows": result["rows"]}, canonical
