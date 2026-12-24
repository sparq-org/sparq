"""Read headings, requirements and tables from the Typst sources of the vcq specifications.

A reader for the markup that site/specs/*.typ uses, shared by gen-vcq-requirements.py and
check-vcq-methods.py. It does not evaluate Typst: it matches brackets, expands the `#let`
bindings that hold table cells, and reduces a content block to its text. It uses the standard
library only, because the job that runs these scripts installs neither Typst nor rdflib.
"""

import re
from dataclasses import dataclass
from pathlib import Path

HEADING = re.compile(r"^(=+) +(.+?)(?: *<([\w.-]+)>)? *$", re.M)
RID = re.compile(r'^#rid\("([A-Z]+(?:-[A-Z]+)*-\d+)"\)', re.M)
IDENT = re.compile(r"[A-Za-z_][\w-]*(?:\.[A-Za-z_][\w-]*)*")
OPEN = {"(": ")", "{": "}", "[": "]"}


class ReadError(Exception):
    """The source has a construct that this reader does not understand."""


# ---- bracket matching ---------------------------------------------------------------------------


def _raw(s, i):
    """End of the raw text that starts at the backtick s[i]."""
    run = len(s[i:]) - len(s[i:].lstrip("`"))
    if run == 2:
        return i + 2
    end = s.find("`" * run, i + run)
    if end < 0:
        raise ReadError(f"unterminated raw text: {s[i:i + 60]!r}")
    return end + run


def _string(s, i):
    j = i + 1
    while s[j] != '"':
        j += 2 if s[j] == "\\" else 1
    return j + 1


def _math(s, i):
    j = i + 1
    while s[j] != "$":
        j += 2 if s[j] == "\\" else 1
    return j + 1


def group(s, i):
    """End of the bracketed group that starts at s[i], one of ( { [."""
    return _content(s, i + 1) if s[i] == "[" else _code(s, i + 1, OPEN[s[i]])


def _code(s, i, close):
    while i < len(s):
        c = s[i]
        if c == close:
            return i + 1
        if c == '"':
            i = _string(s, i)
        elif c == "`":
            i = _raw(s, i)
        elif c == "$":
            i = _math(s, i)
        elif c in OPEN:
            i = group(s, i)
        elif s.startswith("//", i):
            i = s.find("\n", i)
        else:
            i += 1
    raise ReadError("unterminated code group")


def call(s, i):
    """End of the expression after a # at s[i - 1]: a name with its arguments, or a group."""
    if s[i] in OPEN:
        return group(s, i)
    m = IDENT.match(s, i)
    if not m:
        return i
    i = m.end()
    while i < len(s) and s[i] in "([":
        i = group(s, i)
    return i


def _content(s, i):
    while i < len(s):
        c = s[i]
        if c == "]":
            return i + 1
        if c == "\\":
            i += 2
        elif c == "`":
            i = _raw(s, i)
        elif c == "$":
            i = _math(s, i)
        elif c == "[":
            i = _content(s, i + 1)
        elif c == "#":
            i = max(call(s, i + 1), i + 1)
        else:
            i += 1
    raise ReadError("unterminated content block")


def split_args(s):
    """The top-level, comma-separated arguments of the text inside a pair of parentheses."""
    out, start, i = [], 0, 0
    while i < len(s):
        c = s[i]
        if c == ",":
            out.append(s[start:i])
            start = i = i + 1
        elif c == '"':
            i = _string(s, i)
        elif c == "`":
            i = _raw(s, i)
        elif c == "$":
            i = _math(s, i)
        elif c in OPEN:
            i = group(s, i)
        elif s.startswith("//", i):
            end = s.find("\n", i)
            end = len(s) if end < 0 else end
            s = s[:i] + s[end:]
        else:
            i += 1
    out.append(s[start:])
    return [a.strip() for a in out if a.strip()]


# ---- text of a content block --------------------------------------------------------------------


def plain(s):
    """The text of a content block. A forced line break becomes a newline, `@x` stays."""
    out, i = [], 0
    while i < len(s):
        c = s[i]
        if c == "\\":
            if i + 1 < len(s) and not s[i + 1].isspace():
                out.append(s[i + 1])
            else:
                out.append("\n")
            i += 2
        elif c == "`":
            end = _raw(s, i)
            out.append(s[i:end].strip("`"))
            i = end
        elif c == "#":
            end = max(call(s, i + 1), i + 1)
            out.append(_call_text(s[i + 1 : end]))
            i = end
        elif c in "*_" and (i == 0 or not s[i - 1].isalnum() or i + 1 == len(s) or not s[i + 1].isalnum()):
            i += 1
        elif c == "~":
            out.append(" ")
            i += 1
        elif c == "\n":
            out.append(" ")
            i += 1
        else:
            out.append(c)
            i += 1
    text = re.sub(r"[ \t]+", " ", "".join(out))
    return re.sub(r" ?\n ?", "\n", text).strip()


def _call_text(expr):
    m = IDENT.match(expr)
    if not m:
        return plain(expr[1:-1]) if expr[:1] == "[" else ""
    if m.group() == "linebreak":
        return "\n"
    args, content, i = [], None, m.end()
    while i < len(expr):
        end = group(expr, i)
        if expr[i] == "[":
            content = expr[i + 1 : end - 1]
        else:
            args = split_args(expr[i + 1 : end - 1])
        i = end
    if content is not None:
        return plain(content)
    if m.group() == "ids":
        # The requirement index of the main specification: #ids("DOC",1,2).
        return ", ".join(f"VCQ-{args[0].strip(chr(34))}-{n}" for n in args[1:])
    for a in args:
        if a.startswith("["):
            return plain(a[1:-1])
        if a.startswith('"'):
            return f"[{a[1:-1]}]" if m.group() == "cite" else a[1:-1]
    return ""


# ---- tables -------------------------------------------------------------------------------------


@dataclass
class Table:
    """A table as a grid. A cell that spans rows or columns appears at each position it covers."""

    pos: int
    header: list
    rows: list

    def column(self, *patterns):
        """Index of the first header cell that matches one of the patterns, or None."""
        for p in patterns:
            for i, h in enumerate(self.header):
                if re.search(p, h, re.I):
                    return i
        return None


LET = re.compile(r"^#?let +([\w-]+)(?:\(([^)]*)\))? *= *", re.M)


class Source:
    """One Typst file: its text, headings and requirements."""

    def __init__(self, path):
        self.path = Path(path)
        self.slug = self.path.stem
        # A comment line has the same length afterwards, so positions and line numbers hold.
        self.text = re.sub(
            r"^[ \t]*//.*$", lambda m: " " * len(m.group()), self.path.read_text(encoding="utf-8"), flags=re.M
        )
        # Blank out raw blocks when looking for headings: an example can hold a line with "= ".
        masked = re.sub(r"```.*?```", lambda m: re.sub(r"[^\n]", " ", m.group()), self.text, flags=re.S)
        self.headings = [
            (m.start(), len(m.group(1)), plain(m.group(2)), m.group(3)) for m in HEADING.finditer(masked)
        ]
        self.rids = [(m.start(), m.group(1)) for m in RID.finditer(masked)]
        self.labels = set(re.findall(r"<([A-Za-z][\w.-]*)>", masked))

    def line(self, pos):
        return self.text.count("\n", 0, pos) + 1

    def section_at(self, pos):
        """The label of the innermost labelled heading before pos."""
        level = 99
        for start, depth, _, label in reversed(self.headings):
            if start < pos and depth < level:
                if label:
                    return label
                level = depth
        return None

    def section(self, label):
        """(start, end) of a section, subsections included."""
        for i, (start, level, _, name) in enumerate(self.headings):
            if name == label:
                end = next((h[0] for h in self.headings[i + 1 :] if h[1] <= level), len(self.text))
                return start, end
        raise ReadError(f"{self.path.name}: no section <{label}>")

    def find_section(self, pattern):
        """The label of the first heading whose title matches."""
        for _, _, title, label in self.headings:
            if re.search(pattern, title, re.I):
                return label
        raise ReadError(f"{self.path.name}: no heading matches {pattern!r}")

    def requirement(self, rid):
        """Source text of a requirement, up to the next requirement or heading."""
        for pos, name in self.rids:
            if name == rid:
                stops = [p for p, _ in self.rids if p > pos] + [h[0] for h in self.headings if h[0] > pos]
                return self.text[self.text.index(")", pos) + 1 : min(stops, default=len(self.text))]
        raise ReadError(f"{self.path.name}: no requirement {rid}")

    def lets(self, end):
        """The #let bindings before a position: name -> (parameters or None, expression)."""
        out = {}
        for m in LET.finditer(self.text, 0, end):
            i = m.end()
            stop = call(self.text, i) if self.text[i] not in '"`' else i
            params = [p.strip() for p in m.group(2).split(",")] if m.group(2) is not None else None
            out[m.group(1)] = (params, self.text[i:stop])
        return out

    def tables(self, start=0, end=None):
        """The tables between two positions."""
        end = len(self.text) if end is None else end
        out = []
        for m in re.finditer(r"(?<![\w.-])(table|tab)\(", self.text[start:end]):
            pos = start + m.start()
            if self.text[pos - 4 : pos] == "set " or self.text[pos - 5 : pos] in ("show ", "#let "):
                continue
            args = split_args(self.text[start + m.end() : group(self.text, start + m.end() - 1) - 1])
            out.append(self._table(pos, args, m.group(1) == "tab"))
        return out

    def _table(self, pos, args, is_tab):
        lets = self.lets(pos)
        header, cells, width = [], [], None
        if is_tab:
            # #let tab(cols, title, head, ..cells) of zk-columnar-credentials.
            args = ["columns: " + args[0], "table.header" + args[2]] + args[3:]
        for a in args:
            m = re.match(r"([\w-]+) *:(?!:)", a)
            if m:
                if m.group(1) == "columns":
                    v = a[m.end() :].strip()
                    width = int(v) if v.isdigit() else len(split_args(v[1:-1])) if v[:1] == "(" else 1
            elif a.startswith("table.header"):
                m = re.match(r"table\.header *\(", a)
                body = split_args(a[m.end() : group(a, m.end() - 1) - 1]) if m else []
                rest = a[group(a, m.end() - 1) :] if m else a[len("table.header") :]
                while rest[:1] == "[":
                    stop = group(rest, 0)
                    body.append(rest[:stop])
                    rest = rest[stop:]
                header += [c for b in body for c in self._cells(b, lets)]
            else:
                cells += self._cells(a, lets)
        width = width or 1
        grid = self._grid(header, width) if header else [[]]
        return Table(pos, grid[0], grid[1:] + self._grid(cells, width))

    def _cells(self, a, lets, depth=0):
        """The (text, colspan, rowspan) cells that one table argument stands for."""
        if depth > 6:
            raise ReadError(f"cell expression is too deep: {a[:60]!r}")
        if a.startswith(".."):
            return self._spread(a[2:], lets, depth)
        if a.startswith("["):
            return [(plain(a[1 : group(a, 0) - 1]), 1, 1)]
        if a[:1] in '"`':
            return [(plain(a) if a[0] == "`" else a[1:-1], 1, 1)]
        m = IDENT.match(a)
        if not m or m.group() in ("table.hline", "table.vline"):
            return []
        name, i, args, content = m.group(), m.end(), [], None
        while i < len(a) and a[i] in "([":
            stop = group(a, i)
            if a[i] == "(":
                args = split_args(a[i + 1 : stop - 1])
            else:
                content = a[i:stop]
            i = stop
        if name == "table.cell":
            spans = dict(re.findall(r"(colspan|rowspan) *: *(\d+)", ",".join(x for x in args if x[0] != "[")))
            content = content or next((x for x in args if x[0] == "["), None) or "[]"
            return [(plain(content[1:-1]), int(spans.get("colspan", 1)), int(spans.get("rowspan", 1)))]
        if name in lets:
            params, expr = lets[name]
            if params is not None:
                for p, v in zip(params, args + ([content] if content else [])):
                    expr = re.sub(rf"(?<![\w-]){re.escape(p)}(?![\w-])", lambda _: v, expr)
                return self._cells(expr, lets, depth + 1)
            if expr.startswith("table.cell.with(") and content:
                return self._cells("table.cell" + expr[len("table.cell.with") :] + content, lets, depth + 1)
            if content is None:
                return self._cells(expr, lets, depth + 1)
        return [(_call_text(a), 1, 1)]

    def _spread(self, a, lets, depth):
        m = IDENT.match(a)
        if m and m.group() in lets:
            params, expr = lets[m.group()]
            args = split_args(a[m.end() + 1 : -1]) if a[m.end() : m.end() + 1] == "(" else []
            for p, v in zip(params or [], args):
                expr = re.sub(rf"(?<![\w-]){re.escape(p)}(?![\w-])", lambda _: v, expr)
            a = expr
        if a[:1] != "(":
            return []
        return [c for x in split_args(a[1:-1]) for c in self._cells(x, lets, depth + 1)]

    @staticmethod
    def _grid(cells, width):
        rows, held = [], {}
        row, col = {}, 0
        r = 0
        for text, colspan, rowspan in cells:
            while True:
                while col < width and (r, col) in held:
                    row[col] = held.pop((r, col))
                    col += 1
                if col < width:
                    break
                rows.append([row.get(i, "") for i in range(width)])
                row, col, r = {}, 0, r + 1
            for k in range(min(colspan, width - col)):
                row[col + k] = text
                for down in range(1, rowspan):
                    held[(r + down, col + k)] = text
            col += colspan
        if row:
            rows.append([row.get(i, held.get((r, i), "")) for i in range(width)])
        return rows


ID = r"[A-Z]+(?:-[A-Z]+)*-\d+"


def identifiers(text):
    """Requirement identifiers in a text, with ranges A-1–A-4 expanded."""
    out = []
    for m in re.finditer(rf"({ID})(?:\s*–\s*({ID}))?", text):
        first, last = m.group(1), m.group(2)
        if last and first.rsplit("-", 1)[0] == last.rsplit("-", 1)[0]:
            stem = first.rsplit("-", 1)[0]
            a, b = int(first.rsplit("-", 1)[1]), int(last.rsplit("-", 1)[1])
            out += [f"{stem}-{n}" for n in range(a, b + 1)]
        else:
            out += [x for x in (first, last) if x]
    return out
