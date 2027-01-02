"""Read unsafe Site tables for the CI gate and the paper evidence resolver."""

from collections import Counter
import os
import re

# Comments and literals, whose text is not code. A lifetime such as `'a` is not a literal.
_LITERAL = re.compile(
    r"""//[^\n]*|/\*|(?<!\w)(?:br|cr|r)(?P<hashes>#*)"|"|'(?:[^'\\\n]|\\(?:u\{[^}]*\}|x..|.))'"""
)
_BLOCK_COMMENT = re.compile(r"/\*|\*/")
_STRING_END = re.compile(r'(?:[^"\\]|\\.)*"', re.S)


def mask_rust(source):
    """Blank out comments and literals, keeping every offset and line break."""
    out = []
    at = 0
    while match := _LITERAL.search(source, at):
        end = match.end()
        if match[0] == "/*":  # Rust block comments nest.
            depth = 1
            while depth:
                mark = _BLOCK_COMMENT.search(source, end)
                if not mark:
                    end = len(source)
                    break
                depth += 1 if mark[0] == "/*" else -1
                end = mark.end()
        elif match["hashes"] is not None:
            close = source.find('"' + match["hashes"], end)
            end = len(source) if close < 0 else close + 1 + len(match["hashes"])
        elif match[0] == '"':
            close = _STRING_END.match(source, end)
            end = close.end() if close else len(source)
        out.append(source[at:match.start()])
        out.append(re.sub(r"[^\n]", " ", source[match.start():end]))
        at = end
    out.append(source[at:])
    return "".join(out)


_CRATE_HEADING = re.compile(r"^#{1,6}\s+`(sparq-[\w-]+)`")
_THEMATIC_BREAK = re.compile(r"([-*_])(?:[ \t]*\1){2,}")
# One site per cell, optionally annotated with a feature as in
# `src/simd.rs l2_avx2 fn` (`approx-ann`). A second site must have its own row.
_REGISTER_CELL = re.compile(
    r"`([^`]+\.rs) ([\w:$]+|-) ([\w:!$-]+)( #[1-9][0-9]*)?`(?:\s+\(`[^`\s]+`\))?"
)


def _register_lines(source):
    """Blank out HTML comment blocks and code fences, preserving line numbers and table breaks."""
    in_comment = False
    fence = None
    for raw in source.splitlines():
        marker = re.match(r" {0,3}(`{3,}|~{3,})(.*)", raw)
        if fence:
            # A closer uses the same character, at least as many times, with no info string.
            if marker and marker[1].startswith(fence) and not marker[2].strip():
                fence = None
        elif in_comment or re.match(r" {0,3}<!--", raw):
            in_comment = "-->" not in raw
        elif marker and (marker[1][0] == "~" or "`" not in marker[2]):
            fence = marker[1]
        else:
            yield raw
            continue
        yield ""


def _register_cells(source):
    """Yield the register line, enclosing crate and first cell of each Site data row."""
    crate = None
    at_block_start = True
    in_table = False
    header_width = 0
    for row_number, raw in enumerate(_register_lines(source), 1):
        if at_block_start and raw.expandtabs(4).startswith("    "):
            continue  # Indented code cannot open a table or change the crate.
        line = raw.strip()
        is_heading = re.match(r"#{1,6}(?:\s|$)", line)
        if "|" not in line or is_heading:
            if is_heading:
                heading = _CRATE_HEADING.match(line)
                crate = heading.group(1) if heading else None
            # A table cannot interrupt a paragraph. Blank lines, headings and
            # thematic breaks allow a new block to start on the next line.
            at_block_start = not line or bool(is_heading or _THEMATIC_BREAK.fullmatch(line))
            in_table = False
            header_width = 0
            continue
        cells = re.split(r"(?<!\\)\|", line.removeprefix("|").removesuffix("|"))
        cell = cells[0].strip()
        if in_table:
            yield row_number, crate, cell
            continue
        # Only the line immediately after the header can be its delimiter.
        in_table = len(cells) == header_width and all(
            re.fullmatch(r":?-+:?", column.strip()) for column in cells
        )
        header_width = len(cells) if at_block_start and cell == "Site" else 0
        at_block_start = False


def parse_register(source):
    """Return (site -> row numbers, problems), preserving duplicates for diagnostics.

    A crates/ path is repo-relative. Other paths use the enclosing crate heading.
    """
    rows = {}
    problems = []
    for row_number, crate, cell in _register_cells(source):
        match = _REGISTER_CELL.fullmatch(cell)
        if not match:
            problems.append(f"register row {row_number}: malformed Site cell: {cell}")
            continue
        path, site = match[1], f"{match[2]} {match[3]}{match[4] or ''}"
        if not path.startswith("crates/"):
            if crate is None:
                problems.append(
                    f"register row {row_number}: crate-relative cell has no crate heading: {cell}"
                )
                continue
            path = f"crates/{crate}/{path}"
        path = os.path.normpath(path)
        if not path.startswith("crates" + os.sep) or path.count(os.sep) < 2:
            problems.append(f"register row {row_number}: invalid crate path: {cell}")
            continue
        key = path, site
        rows.setdefault(key, []).append(row_number)
    for (path, site), row_numbers in sorted(rows.items()):
        if len(row_numbers) > 1:
            labels = ", ".join(map(str, row_numbers))
            problems.append(f"duplicate register rows {labels} name {path} {site}")
    return rows, problems


def per_crate_counts(rows):
    """Count registered rows by the crate in the resolved path."""
    counts = Counter()
    for (path, _site), numbers in rows.items():
        counts[path.split(os.sep)[1]] += len(numbers)
    return counts
