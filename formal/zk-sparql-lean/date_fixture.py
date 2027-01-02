"""Positive date fixtures through the supplied-cell operator generator."""

from datetime import date
import json
import subprocess
import tomllib

import correspondence

OPS = ("=", "<", "<=", ">", ">=")
DATES = ("1969-12-31", "1970-01-01", "2024-02-28", "2024-02-29", "2024-03-01")


def literal(day):
    return f'"{day}"^^<http://www.w3.org/2001/XMLSchema#date>'


def request(op, pivot):
    data = "".join(f"<urn:s> <urn:d> {literal(day)} .\n" for day in DATES)
    return {
        "query": f"SELECT ?d WHERE {{ <urn:s> <urn:d> ?d FILTER (?d {op} {literal(pivot)}) }}",
        "data": data,
        "bounds": [1, 8, 8],
        "emit": True,
    }


def generate(cases):
    result = subprocess.run(
        ["cargo", "run", "--locked", "-p", "sparq-zk-query", "--example", "assure_generated"],
        input="".join(json.dumps(request(*case)) + "\n" for case in cases),
        stdout=subprocess.PIPE, text=True, check=True,
    )
    for line in result.stdout.splitlines():
        item = json.loads(line)
        if item["stage"] != "ok":
            raise ValueError((item["stage"], item.get("error")))
        yield item, tomllib.loads(item["toml"])


def check_cell(cell, day, dictionary):
    if not (cell["bound"] and cell["key_class"] == 8
            and dictionary[cell["enc"]]["term"] == literal(day)):
        raise ValueError(f"expected bound date {day}")
    return int(cell["key"], 16)


def checks():
    source = (correspondence.CORE / "ops_core_expr.nr").read_text()
    scale = correspondence.one(r"let payload_scale:Field = (0x[0-9a-f]+);", source)
    prefix = correspondence.one(r"let prefix=class as Field\*(0x[0-9a-f]+);", source)
    yield f"def payload (packed : Nat) := (packed - 8 * {prefix}) / {scale}"
    yield "def word (packed : Nat) : Fin (2^64) := Fin.ofNat _ (payload packed)"
    cases = [(op, pivot) for pivot in (DATES[1], DATES[3]) for op in OPS]
    for (op, pivot), (item, witness) in zip(cases, generate(cases), strict=True):
        dictionary = item["dictionary"]
        if witness["counts"] != [len(DATES)]:
            raise ValueError("unexpected input cardinality")
        keys = {}
        for day, quad in zip(DATES, witness["credentials"][0]):
            packed = check_cell(quad[2], day, dictionary)
            keys[day] = packed
            # Independent proleptic Gregorian calendar, including negative epoch days.
            offset = (date.fromisoformat(day) - date(1970, 1, 1)).days
            expected = 2**63 + offset
            yield f"#guard {packed} == 8 * {prefix} + {expected} * {scale}"
            yield f"#guard payload {packed} == {expected}"
        main, = (src for path, src in item["files"].items() if path.endswith("/src/main.nr"))
        # Follow the three generated steps from the scan column and parameter
        # through the ordered comparison to the table consumed by filter.
        param, code = map(int, correspondence.one(
            r"let predicate_1 = ops_core_expr::evaluate_indexed\(t0, parameters, indices, \["
            r"ops_core_expr::Step \{ op: 0, a: 0, b: 0, parameter: 0, comparison: 0 \}, "
            r"ops_core_expr::Step \{ op: 1, a: 0, b: 0, parameter: (\d+), comparison: 0 \}, "
            r"ops_core_expr::Step \{ op: 2, a: 0, b: 1, parameter: 0, comparison: (\d+) \}\]\);",
            main,
        ))
        rhs = check_cell(witness["parameters"][param], pivot, dictionary)
        yield f"#guard {rhs} == {keys[pivot]}"
        yield f"#guard {code} == {OPS.index(op)}"
        if "ops_core::filter(t0, predicate_1, t1);" not in main:
            raise ValueError("unexpected filter wiring")
        by_term = {literal(day): day for day in DATES}

        def table(name):
            values = []
            result = witness[name]
            for row in result["rows"][:result["len"]]:
                cell, = row
                day = by_term[dictionary[cell["enc"]]["term"]]
                # The public projection carries term identity without comparison keys.
                if not cell["bound"] or cell["kind"] != 3:
                    raise ValueError("expected a bound literal")
                if name != "result" and check_cell(cell, day, dictionary) != keys[day]:
                    raise ValueError("date key changed across tables")
                values.append(keys[day])
            if len(values) != result["len"]:
                raise ValueError("unexpected table cardinality")
            return values

        inputs = table("t0")
        actual = table("t1")
        if sorted(inputs) != sorted(keys.values()) or actual != table("result"):
            raise ValueError("unexpected scan or projected rows")
        yield (f"#guard ({inputs} : List Nat).filter "
               f"(fun k => temporal (word k) (word {rhs}) {code}) == {actual}")


if __name__ == "__main__":
    definitions = correspondence.date() + "\n".join(checks())
    correspondence.check("Date", definitions)
    print("Checked 10 generated date filters and their witness rows")
