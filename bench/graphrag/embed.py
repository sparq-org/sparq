#!/usr/bin/env python3
"""Make a vector for each text in the JSON list on standard input, and write vectors.bin.

Needs `pip install wordllama==0.4.0.post1` (MIT). The weights are inside that package, so nothing
else is downloaded, and the model runs on the processor.
Usage: evaluate DIR --texts | embed.py DIR/vectors.bin
"""

import json
import struct
import sys
from pathlib import Path


def write(path, texts, vectors):
    """Little-endian: the dimension, the count, then the length, the UTF-8 text and the floats of each."""
    with open(path, "wb") as out:
        out.write(struct.pack("<II", len(vectors[0]), len(texts)))
        for text, vector in zip(texts, vectors, strict=True):
            data = text.encode()
            out.write(struct.pack("<I", len(data)) + data + struct.pack(f"<{len(vector)}f", *vector))


def main():
    import wordllama

    texts = sorted(set(json.load(sys.stdin)))
    if not texts:
        sys.exit("no texts on standard input")
    # The package looks for its own tokenizer in the wrong folder, unless it is told where it is.
    here = Path(wordllama.__file__).parent
    model = wordllama.WordLlama.load(cache_dir=here, disable_download=True)
    write(Path(sys.argv[1]), texts, model.embed(texts, norm=True).tolist())
    print(f"{len(texts)} vectors", file=sys.stderr)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main()
