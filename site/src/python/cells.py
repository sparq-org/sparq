"""Runs the cells of the notebook on the page /surface/python, in Pyodide.

IPython is larger than the rest of the page's Python together, so this stands in for the part of it
that a notebook with sparq needs: the value of the last expression, what is printed, errors that
point into the cell, and `%load_ext sparq` with its magic `%sparq` and `%%sparq`.
"""

import ast
import builtins
import linecache
import re
import sys
import traceback
import types

from pyodide.code import CodeRunner

# A cell that prints without end would fill the memory of the tab.
KEPT_CHARS = 200_000


class UsageError(Exception):
    """An error that its message explains; the notebook shows no traceback for it."""


class _Formatter:
    def __init__(self):
        self.printers = {}

    def for_type(self, kind, printer):
        self.printers[kind] = printer


class _Pretty:
    """What `_repr_pretty_` writes to."""

    def __init__(self):
        self.parts = []

    def text(self, text):
        self.parts.append(text)


class Shell:
    """The part of IPython's shell that `load_ipython_extension` of sparq uses."""

    def __init__(self):
        self.user_ns = {"__name__": "__main__", "get_ipython": lambda: self}
        self.magics = {}
        self.display_formatter = types.SimpleNamespace(
            formatters={"text/html": _Formatter(), "text/plain": _Formatter()}
        )

    def register_magic_function(self, function, kind):
        self.magics[function.__name__] = function

    def run_line_magic(self, name, line):
        if name == "load_ext":
            __import__(line)
            sys.modules[line].load_ipython_extension(self)
            return None
        return self._magic(name, "%")(line)

    def run_cell_magic(self, name, line, cell):
        return self._magic(name, "%%")(line, cell)

    def _magic(self, name, sign):
        if name in self.magics:
            return self.magics[name]
        hint = "run %load_ext sparq first" if name == "sparq" else "this page has %load_ext, %sparq and %%sparq only"
        raise UsageError(f"there is no magic {sign}{name}; {hint}")

    def show(self, value):
        """The value as a notebook keeps it: text for each kind of display."""
        data = {}
        for kind, formatter in self.display_formatter.formatters.items():
            printer = next((formatter.printers[c] for c in type(value).__mro__ if c in formatter.printers), None)
            if kind == "text/html":
                text = printer(value) if printer else None
            else:
                pretty = _Pretty()
                if printer:
                    printer(value, pretty, False)
                elif hasattr(type(value), "_repr_pretty_"):
                    value._repr_pretty_(pretty, False)
                else:
                    pretty.text(repr(value))
                text = "".join(pretty.parts)
            if text is not None:
                data[kind] = text
        return data


class _Stream:
    """Collects what a cell prints, together with its other output and in the same order."""

    def __init__(self, name, outputs):
        self.name, self.outputs = name, outputs

    def write(self, text):
        last = self.outputs[-1] if self.outputs else {}
        if last.get("name") != self.name:
            last = {"output_type": "stream", "name": self.name, "text": ""}
            self.outputs.append(last)
        if len(last["text"]) <= KEPT_CHARS:  # it is longer once it was cut
            last["text"] += text
            if len(last["text"]) > KEPT_CHARS:
                last["text"] = last["text"][:KEPT_CHARS] + "\n(the rest is not shown)"
        return len(text)

    def flush(self):
        pass

    def isatty(self):
        return False


_LINE_MAGIC = re.compile(r"^(\s*(?:[\w.,\s\[\]]+=\s*)?)%(\w+)[ \t]*(.*)$", re.MULTILINE)


def _python(source):
    """The cell with its magic as calls, as IPython reads it."""
    cell = re.match(r"\s*%%(\w+)[ \t]*(.*)(?:\n|$)", source)
    if cell:
        return f"get_ipython().run_cell_magic({cell[1]!r}, {cell[2]!r}, {source[cell.end():]!r})"
    try:
        ast.parse(source)
        return source  # so any % in it is Python's own
    except SyntaxError:
        return _LINE_MAGIC.sub(lambda m: f"{m[1]}get_ipython().run_line_magic({m[2]!r}, {m[3].strip()!r})", source)


shell = Shell()


def _install():
    """The names that sparq's notebook magic imports from IPython."""
    error = types.ModuleType("IPython.core.error")
    error.UsageError = UsageError
    magic = types.ModuleType("IPython.core.magic")
    magic.no_var_expand = lambda function: function
    core = types.ModuleType("IPython.core")
    core.error, core.magic = error, magic
    top = types.ModuleType("IPython")
    top.core, top.get_ipython = core, lambda: shell
    for module in (top, core, error, magic):
        sys.modules[module.__name__] = module


_install()


async def run(source, count):
    """Run a cell; its outputs in the form of a notebook file."""
    outputs = []
    name = f"cell {count}"
    before = sys.stdout, sys.stderr
    sys.stdout, sys.stderr = _Stream("stdout", outputs), _Stream("stderr", outputs)
    try:
        code = _python(source)
        linecache.cache[name] = (len(code), None, code.splitlines(keepends=True), name)
        value = await CodeRunner(code, filename=name, flags=ast.PyCF_ALLOW_TOP_LEVEL_AWAIT).compile().run_async(shell.user_ns)
        if value is not None:
            data = shell.show(value)
            builtins._ = value
            outputs.append({"output_type": "execute_result", "execution_count": count, "data": data, "metadata": {}})
    except UsageError as error:
        outputs.append(_error("UsageError", str(error), []))
    except BaseException as error:
        # Leave out the calls of this file and of Pyodide, which come before the cell.
        place = error.__traceback__
        while place is not None and place.tb_frame.f_code.co_filename != name:
            place = place.tb_next
        lines = traceback.format_exception(type(error), error, place)
        outputs.append(_error(type(error).__name__, str(error), "".join(lines).rstrip("\n").split("\n")))
    finally:
        sys.stdout, sys.stderr = before
    return outputs


def _error(name, value, lines):
    return {"output_type": "error", "ename": name, "evalue": value, "traceback": lines}
