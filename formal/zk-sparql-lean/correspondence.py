"""Run from this directory after lake build. Extract selected Noir expressions only."""

from pathlib import Path
import re
import subprocess
import tempfile

CORE = Path("../../zk/noir-query/core/src")


def one(pattern, source):
    matches = re.findall(pattern, source, re.S)
    if len(matches) != 1:
        raise ValueError(f"expected one match for {pattern!r}")
    return matches[0]


def date():
    src = (CORE / "expr_compare.nr").read_text()
    constants = dict(re.findall(r"pub global (\w+): u8 = (\d+);", src))
    body = one(r'fn relation\([^{}]+\{\s*assert\(op <= GE, "comparison name"\);(.*?)\n}', src)
    # Translate only the five-way Boolean dispatch and the temporal operands.
    for name, code in zip(("EQ", "LT", "LE", "GT", "GE"), range(5)):
        if constants[name] != str(code):
            raise ValueError(name)
        body = body.replace("== " + name, "== " + str(code))
    body = " ".join(body.replace("{", " then ").replace("}", " ").replace("|", " || ").split())
    body = body.replace("else then", "else")
    arm = one(r'else if \(\(x.tag == DATE\).*?\& \(x.tag == y.tag\) \{(.*?)\n    }', src)
    for side in "xy":
        if f"{side}.temporal.key.assert_max_bit_size::<64>();" not in arm:
            raise ValueError(side)
    args = one(r"value = relation\((.*?),\s*op,\s*\);", arm)
    args = args.replace(".temporal.key", "")
    args = re.sub(r"([xy])\.lt\(([xy])\)", r"decide (\1 < \2)", args)
    inputs = " ".join(f"({arg.strip()})" for arg in args.split(","))
    return f"""
def dispatch (eq lt gt : Bool) (op : Nat) : Bool := {body}
def temporal (x y : Fin (2^64)) (op : Nat) := dispatch {inputs} op
"""


def check(name, definitions):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / f"{name}.lean"
        proof = Path(f"{name}.lean.in").read_text()
        path.write_text(proof.replace("-- EXTRACT", definitions))
        subprocess.run(["lake", "env", "lean", "-DwarningAsError=true",
                        "-DautoImplicit=false", str(path)], check=True)


def optional():
    src = (CORE / "ops_closed_negation.nr").read_text()
    # Scope each gate to its operator, excluding helpers and tests.
    loop = one(r"pub fn left_join_indexed<(.+?)assert_table\(canonicalize\(expected\), out\);", src)
    minus = one(r"pub fn minus<(.+?)assert_table\(expected, out\);", src)
    semi = one(r"pub fn semi_join<(.+?)flags\[i\].value = found;", src)
    gates = [
        ("initial", "", r"let mut matched = (.*?);"),
        ("passGate", "value err", r"passes = (predicate\.[^;]+);"),
        ("enabled", "live rightLive compat passes", r"let active = (.*?);"),
        ("update", "matched active", r"matched = (matched [^;]+);"),
        ("fallback", "live matched", r"project_row\(left.rows\[i\], ac\), (.*?)\);"),
    ]
    gates = [(loop, *gate) for gate in gates] + [
        (minus, "startRemove", "", r"let mut remove = (.*?);"),
        (minus, "removeStep", "remove rightLive hit common", r"remove = (remove [^;]+);"),
        (minus, "keep", "live remove", r"left.rows\[i\], (\(i < left.len\).*?)\);"),
        (semi, "startFound", "", r"let mut found = (.*?);"),
        (semi, "foundStep", "found rightLive hit", r"found = (found [^;]+);"),
    ]
    definitions = []
    for source, name, params, pattern in gates:
        expr = one(pattern, source)
        for old, new in [
            ("(i < left.len)", "live"), ("(j < right.len)", "rightLive"),
            ("predicate.value", "value"), ("predicate.is_error", "err"),
            ("compatible", "compat"), ("shared", "common"), ("matches", "hit"), ("&", "&&"), ("|", "||"),
        ]:
            expr = expr.replace(old, new)
        binders = f"({params} : Bool)" if params else ""
        definitions.append(f"def {name} {binders} : Bool := {expr}")
    return "\n".join(definitions)


if __name__ == "__main__":
    check("Date", date())
    check("Optional", optional())
