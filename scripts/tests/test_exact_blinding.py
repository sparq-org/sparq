"""Independently reproduce the two fixed SHAKE256 offsets in the Rust test."""
import hashlib
from pathlib import Path
import re
import unittest


COINS = Path(__file__).resolve().parents[2] / "crates/sparq-zk-exact/src/prover/coins.rs"
MODULUS = 21888242871839275222246405745257275088548364400416034343698204186575808495617


class ExactBlinding(unittest.TestCase):
    def test_repeated_entropy_vector(self):
        # Canonical serialization of the two private Fr values includes a u64 length.
        private = (2).to_bytes(8, "little") + (3).to_bytes(32, "little") + (4).to_bytes(32, "little")
        transcript = (b"sparq/exact-g16/blinding/v3" + bytes([7]) * 64
                      + hashlib.sha256(private).digest() + (2).to_bytes(32, "little")
                      + bytes([8]) * 32 + bytes([9]) * 32)
        wide = hashlib.shake_256(transcript).digest(128)
        offsets = [int.from_bytes(wide[i:i+64], "little") % MODULUS for i in (0, 64)]
        test = COINS.read_text().split("fn repeated_entropy_is_bound_to_every_input()", 1)[1]
        vector = re.findall(r'MontFp!\(\s*"(\d+)"\s*\)', test.split("#[test]", 1)[0])
        self.assertEqual(list(map(int, vector)), offsets)


if __name__ == "__main__":
    unittest.main()
