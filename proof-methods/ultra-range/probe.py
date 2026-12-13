"""Measure finalized gate deltas using the pinned direct ACIR wire format."""

import base64
import gzip
import hashlib
import json
import sys
import tempfile
from pathlib import Path

import msgpack

sys.path.insert(
    0, str(Path(__file__).resolve().parents[2] / "crates/sparq-zk-acir/examples")
)
from measure import TARGET, facts, invoke

MOD = 21888242871839275222246405745257275088548364400416034343698204186575808495617


def field(x):
    return (x % MOD).to_bytes(32, "big")


def expr(wire):
    return [[], [[field(1), wire]], field(0)]


def program(kind, count, size):
    """Independent operands. Keep one public anchor even for the empty baseline."""
    ops = [{"AssertZero": expr(0)}]
    private = []

    def wires(n):
        start = len(private) + 1
        result = list(range(start, start + n))
        private.extend(result)
        return result

    def black_box(name, args):
        ops.append({"BlackBoxFuncCall": {name: args}})

    if kind in ("ROM", "RAM"):
        ops.append({"MemoryInit": [0, wires(size), "Memory"]})
    for i in range(count):
        if kind.startswith("linear"):
            n = int(kind[6:])
            terms = [[field(1), w] for w in wires(n)]
            ops.append({"AssertZero": [[], terms, field(0)]})
        elif kind == "copy":
            a, b = wires(2)
            ops.append({"AssertZero": [[], [[field(1), a], [field(-1), b]], field(0)]})
        elif kind == "boolean":
            w = wires(1)[0]
            ops.append({"AssertZero": [[[field(1), w, w]], [[field(-1), w]], field(0)]})
        elif kind in ("masked", "or", "curve", "double"):
            a, b = wires(2)
            c = wires(1)[0] if kind in ("or", "double") else a
            terms = {
                "masked": [[field(-1), b]],
                "or": [[field(-1), a], [field(-1), b], [field(1), c]],
                "curve": [[field(1), a], [field(1), b]],
                "double": [[field(-2), a], [field(1), b], [field(-2), c]],
            }[kind]
            bias = -1 if kind == "curve" else 0
            ops.append({"AssertZero": [[[field(1), a, b]], terms, field(bias)]})
        elif kind.startswith("product"):
            a, b = wires(2)
            terms = [[field(-1), w] for w in wires(int(kind[7:]))]
            ops.append({"AssertZero": [[[field(1), a, b]], terms, field(0)]})
        elif kind.startswith("range"):
            black_box("RANGE", [{"Witness": wires(1)[0]}, int(kind[5:])])
        elif kind in ("ROM", "RAM"):
            a, b = wires(2)
            write = kind == "RAM" and i % 2 == 0
            ops.append(
                {"MemoryOp": [0, [[[], [], field(int(write))], expr(a), expr(b)]]}
            )
        else:
            widths = {"Poseidon2Permutation": [4], "Sha256Compression": [16, 8]}[kind]
            args = [[{"Witness": w} for w in wires(n)] for n in widths]
            black_box(kind, [*args, wires(widths[-1])])
    return [[["main", 0, ops, private, [0], [], []]], []]


def encode(obj):
    return gzip.compress(b"\x03" + msgpack.packb(obj), mtime=0)


def artifact(d, obj):
    path = d / "program.json"
    path.write_text(json.dumps({"bytecode": base64.b64encode(encode(obj)).decode()}))
    return path


def probes():
    yield "base", 0, 0
    kinds = [f"linear{i}" for i in (1, 2, 3, 4, 5, 7, 31, 85, 127)]
    kinds += ["masked", "or", "curve", "double"]
    kinds += ["copy", "boolean", "product0", "product1", "product2"]
    kinds += [
        f"range{i}" for i in (*range(1, 34), 63, 64, 112, 126, 128, 240, 248, 251, 252)
    ]
    for kind in kinds + ["Poseidon2Permutation", "Sha256Compression"]:
        for count in (1, 16, 32) if kind == "Sha256Compression" else (1, 32, 96):
            yield kind, count, 0
    for kind in ("ROM", "RAM"):
        for size in (4, 8, 16, 64):
            for count in (2, 32, 96):
                yield kind, count, size


def main():
    meta = facts()
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp)
        for kind, count, size in probes():
            path = artifact(d, program(kind, count, size))
            raw, elapsed, rss = invoke(d, ["bb", "gates", "-b", path, *TARGET])
            result = json.loads(raw)["functions"][0]
            assert result["acir_opcodes"] == 1 + count + int(size > 0)
            print(
                json.dumps(
                    dict(
                        meta,
                        probe=kind,
                        count=count,
                        entries=size,
                        artifact_sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
                        gates_s=elapsed,
                        peak_rss_kib=rss,
                        **result,
                    )
                ),
                flush=True,
            )


if __name__ == "__main__":
    main()
