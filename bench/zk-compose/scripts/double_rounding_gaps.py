#!/usr/bin/env python3
"""Looks for texts that `zk/compose/compose_core/src/double_literal.nr` cannot round.

The circuit has the first 128 bits of each power of ten, so it knows a number only up to a
small error, and refuses a text if the middle between two doubles lies inside that error. This
script goes through every power of the table and searches all digits that fit into a text of 24
characters with that power. It finds none, and ends with an error if there is one.

The rows for 10^-1 to 10^-11 are left out. Next to a middle `m` with `m * 10^n` a multiple of
2^-54 and digits below 2^80, a number is either equal to it or further away than the error, and
the rows for 2^-1 to 2^-11 are exact for the equal ones.
"""

import re
import sys
from pathlib import Path

TABLE = Path(__file__).resolve().parents[3] / "zk/compose/compose_core/src/double_powers.nr"
CHARACTERS = 24
LOWEST = -347


def first(a, m, low, high):
    """The smallest x >= 0 with low <= a * x mod m <= high, or None."""
    a %= m
    if low == 0:
        return 0
    if a == 0:
        return None
    x = -(-low // a)
    if a * x <= high:
        return x
    # a * x lies in [low, high] after m was taken away y times: search for that y.
    low_y, high_y = -high % a, -low % a
    y = first(m % a, a, low_y, high_y) if low_y <= high_y else 0
    return None if y is None else -(-(low + m * y) // a)


def first_from(a, m, low, high, start):
    shift = a * start % m
    low, high = (low - shift) % m, (high - shift) % m
    x = first(a, m, low, high) if low <= high else 0
    return None if x is None else start + x


def length(digits, power):
    """The shortest text for a number with this many digits and this power of ten."""
    lengths = [digits + 1 + len(str(power))]
    lengths += [digits + 2 + len(str(power + j)) for j in range(digits + 1)]
    if power == 0:
        lengths.append(digits)
    if power < 0:
        lengths.append(1 + max(digits, -power))
    return min(lengths)


def gaps(mantissa, scale, power):
    """All digits whose product with the mantissa ends just below a middle."""
    count = max((n for n in range(1, CHARACTERS + 1) if length(n, power) <= CHARACTERS), default=0)
    for size in range((10**count).bit_length() if count else 0):
        low, high = 1 << size, min(2 << size, 10**count)
        # The product has size + 128 or size + 129 bits, and a double keeps 53 of them.
        for last in {max(size + bits - 53, 974 - scale) for bits in (128, 129)}:
            middle, digits = 1 << (last - 1), low
            while True:
                digits = first_from(mantissa, 1 << last, middle - high + 1, middle - 1, digits)
                if digits is None or digits >= high:
                    break
                product = digits * mantissa
                fits = max(product.bit_length() - 53, 974 - scale) == last
                if fits and product % (1 << last) + digits > middle:
                    yield digits
                digits += 1


def main():
    table = re.findall(r"^    (0x[0-9a-f]+),$", TABLE.read_text(), re.MULTILINE)
    rows = [int(row, 16) for row in table]
    found, searched = 0, 0
    for power, row in enumerate(rows, LOWEST):
        exact = row >> 140 & 1
        if power > 308 or exact or -11 <= power < 0:
            continue
        searched += 1
        for digits in gaps(row % (1 << 128), (row >> 128) % 4096, power):
            print(f"{digits} * 10^{power}")
            found += 1
    print(f"{searched} powers searched, {found} numbers that no proof exists for")
    return 1 if found or searched == 0 else 0


if __name__ == "__main__":
    sys.exit(main())
