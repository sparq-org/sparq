#!/usr/bin/env python3
"""Reject unresolved Rust paths in the generated adapter documentation links."""

import argparse
from html.parser import HTMLParser
from pathlib import Path
import re


class AdapterLinks(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.raw_paths: set[str] = set()

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        for name, value in attrs:
            if tag == "a" and name == "href" and value and re.fullmatch(
                r"(?:[A-Za-z_]\w*::)+[A-Za-z_]\w*", value
            ):
                self.raw_paths.add(value)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("doc_dir", type=Path)
    args = parser.parse_args()

    errors = []
    for module in ("vcq", "vcq_authenticated"):
        page = args.doc_dir / "sparq_proved_evaluator" / module / "index.html"
        links = AdapterLinks()
        links.feed(page.read_text(encoding="utf-8"))
        links.close()
        errors.extend(f"{page}: raw Rust path in href: {path}" for path in sorted(links.raw_paths))
    if errors:
        raise SystemExit("\n".join(errors))
    print("Checked generated links on both evaluator adapter module pages.")


if __name__ == "__main__":
    main()
