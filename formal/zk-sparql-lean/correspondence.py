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


if __name__ == "__main__":
    check("Date", date())
