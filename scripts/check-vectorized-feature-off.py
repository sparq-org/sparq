#!/usr/bin/env python3
"""
sq-pntvh.8 / sq-v3nel: feature-OFF CI proof for M4 vectorization.

Proves that no code of the opt-in `vectorized` feature is compiled into the default
build. Does NOT prove runtime performance neutrality: that is EC2-gated.

Three legs:
  --leg1 <metadata-json>   cargo metadata check: `vectorized` absent from default features
  --leg2                   poisoned build: in a scratch copy of the tree, every source file
                           that belongs to the feature gets a `compile_error!`, and every
                           wasm bundle that js/package.json builds must still compile. How a file could get into the
                           build (a lost gate, a second declaration, `#[path]`, `include!`,
                           a build script that sets the cfg, a feature default) does not
                           matter. The same tree is then built with the feature ON and must
                           fail, which proves on every run that the poison works.
  --leg3                   cfg-audit: every vectorized call site in lib.rs, exec.rs and
                           every child module of exec is gated; fails if exec declares a
                           child module the audit does not scan
  --self-test              run built-in tripwires that MUST fail (guard the guards)

Leg 2 finds the files by one line in their `//!` header, `_MARKER` below. The gate alone
would not do: a file that loses its gate would no longer count as a file of the feature.
So a file that a gated `mod` declaration leads to, or that is a child of a marked file,
must have the marker, or leg 2 is red. Modules for tests only are left out.

What leg 2 does not see: a new file with neither gate nor marker, and gated code inside an
ordinary file. All of the latter today calls into a poisoned file, so it cannot compile
without the feature, and leg 3 audits exec.

The SIZE of the default bundle is governed by the wasm_bundle_bytes ratchet in bench.yml.
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from preflight import mask_rust  # noqa: E402

# ---------------------------------------------------------------------------
# Constants — the source files leg 3 audits.
# ---------------------------------------------------------------------------
_EXEC_RS = "crates/sparq-engine/src/exec.rs"
# exec.rs is split into child modules under exec/. Leg 3 scans every .rs file there.
_EXEC_DIR = "crates/sparq-engine/src/exec"
# Child modules of `exec` that live OUTSIDE exec/ because they are declared with
# `#[path = ...]`. A new out-of-tree child must be added here, or the
# child-module tripwire in leg 3 fails.
_EXEC_PATH_CHILDREN = (
    "crates/sparq-engine/src/eqjoin.rs",
    "crates/sparq-engine/src/exists_domain.rs",
    "crates/sparq-engine/src/numeric_capacity.rs",
    "crates/sparq-engine/src/nullable_path_tests.rs",
    "crates/sparq-engine/src/stream_pipeline.rs",
)
_LIB_RS = "crates/sparq-engine/src/lib.rs"
_CHUNK_RS = "crates/sparq-engine/src/chunk.rs"

# Patterns that, when appearing OUTSIDE chunk.rs, must be inside a
# `#[cfg(feature = "vectorized")]` guard.
_CHUNK_IMPORT_PATTERN = re.compile(r'\bchunk\s*::|\b(?:DataChunk|SelVec|VecCmp|apply_filter_columnar)\b')
_MOD_CHUNK_PATTERN = re.compile(r'\b(?:mod|pub\s+use)\s+chunk\b')
# Out-of-line module declaration, after any same-line attributes are removed.
_MOD_DECL = re.compile(
    r'^(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+((?:r#)?[A-Za-z_][A-Za-z0-9_]*)\s*;')
# The `mod` keyword anywhere in a line's code (string literals removed first). Every
# such line must be either an inline `mod name {` or a declaration `_MOD_DECL`
# parses; anything else (`mod` and its name split across lines, an unusual
# spelling) fails closed instead of being skipped.
_MOD_KEYWORD = re.compile(r'(?<![A-Za-z0-9_#])mod\b')
_MOD_INLINE = re.compile(
    r'^(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(?:r#)?[A-Za-z_][A-Za-z0-9_]*\s*\{')
_CHAR_LIT = re.compile(r"'(?:\\.|[^\\'])'")
_STRING_LIT = re.compile(r'"(?:[^"\\]|\\.)*"')
# Fail-closed `path` handling. The ONLY supported spelling is the simple form
# `#[path = "<plain chars>"]`: a normal string with no backslash or quote, optional
# whitespace. Any other attribute on a `mod` declaration whose text contains the
# token `path` (outside a `doc = "..."` string) fails the audit as unsupported:
# raw strings, escapes, byte strings, cfg_attr(..., path = ...), macros, and so on.
_PATH_ATTR = re.compile(r'^#\s*\[\s*path\s*=\s*"([^"\\]+)"\s*\]$')
_DOC_STRING = re.compile(r'\bdoc\s*=\s*"(?:[^"\\]|\\.)*"')
_PATH_TOKEN = re.compile(r'\bpath\b')
_CFG_ATTR = re.compile(r'^#\s*\[\s*cfg\s*\((.*)\)\s*\]$', re.S)
# A gate that only some builds have, such as `cfg_attr(unix, cfg(feature = "vectorized"))`.
_HIDDEN_GATE = re.compile(r'\bcfg_attr\b.*(?<!doc\()\bcfg\s*\(.*"vectorized"')
_CFG_TOKEN = re.compile(r'\s*(?:([A-Za-z_][A-Za-z0-9_]*)|("(?:[^"\\]|\\.)*")|([(),=]))')


# ---------------------------------------------------------------------------
# Leg 1: cargo metadata — vectorized absent from resolved default features
# ---------------------------------------------------------------------------

def check_leg1(metadata_path: str) -> int:
    """
    Returns 0 if vectorized is absent everywhere it must be absent, 1 otherwise.
    Checks:
      a) No sparq-engine node in resolve has 'vectorized' in its enabled features.
      b) No sparq-wasm node in resolve has 'vectorized' in its transitively-enabled features.
      c) sparq-engine package definition does not list 'vectorized' in default feature set.
    """
    try:
        with open(metadata_path) as fh:
            meta = json.load(fh)
    except Exception as exc:
        print(f"[leg1] ERROR: cannot read metadata file {metadata_path!r}: {exc}", file=sys.stderr)
        return 1

    violations: list[str] = []

    # Cargo package IDs are opaque. Join the two tables by ID.
    nodes = (meta.get("resolve") or {}).get("nodes") or []
    by_id = {node["id"]: node for node in nodes}
    packages = meta.get("packages", [])
    if not any(pkg.get("name") == "sparq-engine" for pkg in packages):
        violations.append("[leg1] VIOLATION: no sparq-engine package in metadata")
    for pkg in packages:
        name = pkg.get("name")
        if name not in ("sparq-engine", "sparq-wasm"):
            continue
        node = by_id.get(pkg.get("id"))
        if "id" not in pkg:
            # Older metadata spells the name first in a space-separated ID.
            node = next((n for n in nodes if n["id"].split(" ")[0] == name), None)
        if node is None or not isinstance(node.get("features"), list):
            violations.append(f"[leg1] VIOLATION: missing resolved features for {name}")
        elif "vectorized" in node["features"]:
            violations.append(
                f"[leg1] VIOLATION: {name} node {node['id']!r} has 'vectorized' "
                f"in resolved features: {node['features']}"
            )
        if name == "sparq-engine":
            default_features = pkg.get("features", {}).get("default", [])
            if "vectorized" in default_features:
                violations.append(
                    f"[leg1] VIOLATION: sparq-engine package {name!r} lists 'vectorized' "
                    f"in its default feature set: {default_features}"
                )

    if violations:
        for v in violations:
            print(v)
        print(f"\n[leg1] FAIL — {len(violations)} violation(s) found. "
              "The `vectorized` feature must NOT be in any resolved default feature set.")
        return 1

    print("[leg1] OK — 'vectorized' is absent from all resolved default feature sets "
          "(sparq-engine, sparq-wasm, package defaults). Compile-time absence confirmed.")
    return 0


# ---------------------------------------------------------------------------
# Leg 2: poisoned build: no file of the feature is compiled into a wasm bundle
# ---------------------------------------------------------------------------

_POISON = "vectorized code reached the default build"
# The one line that makes a file belong to the feature.
_MARKER = "//! Only compiled with the `vectorized` feature."
_NAMES_FEATURE = re.compile(r'\bfeature\s*=\s*"vectorized"')
_INNER_CFG = re.compile(r"^\s*#!\s*(\[\s*cfg\b[^\]]*\])", re.M)
_INCLUDE = re.compile(r"\binclude!\s*[(\[{]")
_CARGO_CHECK = ["cargo", "check", "--lib", "--target", "wasm32-unknown-unknown"]
_FEATURE_ON = ("crates/sparq-wasm",
               ["--profile", "release-wasm", "--features", "sparq-engine/vectorized"])


def vectorized_files(root: str) -> tuple[list[str], list[str]]:
    """(files, problems): the source files under crates/*/src that carry the marker, and what
    says that a file of the feature lacks it."""
    sources: dict[str, list[str]] = {}
    for rel in sorted(glob.glob("crates/*/src/**/*.rs", root_dir=root, recursive=True)):
        with open(os.path.join(root, rel), encoding="utf-8") as fh:
            sources[rel] = fh.read().split("\n")
    marked = [rel for rel, lines in sources.items() if _MARKER in lines]
    problems: list[str] = []
    for rel, lines in sources.items():
        # Only a file of the feature, or one with a gate for it, has declarations to follow.
        if rel not in marked and not any("vectorized" in line for line in lines):
            continue
        code = "\n".join(_strip_line_comment(line) for line in lines)
        if rel not in marked and not _NAMES_FEATURE.search(code):
            continue
        if rel not in marked and any(_attr_gates_vectorized("#" + m[1])
                                     for m in _INNER_CFG.finditer(code)):
            problems.append(f"{rel}: gates itself on `vectorized`, but lacks the marker")
        if rel in marked:
            problems += [f"{rel}:{n}: `include!` cannot be read here; use a module"
                         for n, line in enumerate(lines, start=1)
                         if _INCLUDE.search(_strip_line_comment(line))]
        for lineno, name, child, is_gated, problem, test_only in _child_module_decls(
                root, rel, lines):
            # Without a child the declaration could not be read, so it may well be gated.
            if test_only or (child and not (is_gated or rel in marked)):
                continue
            if child not in sources:
                problems.append(f"{rel}:{lineno}: the file of module `{name}` cannot be found, and "
                                f"it may belong to the feature: {problem or child}")
            elif child not in marked:
                problems.append(f"{child}: belongs to the feature ({rel}:{lineno}), but lacks the marker")
    return marked, problems


def _bundles(root: str) -> list[tuple[str, list[str]]]:
    """(crate directory, cargo arguments) of every wasm bundle that js/package.json builds."""
    with open(os.path.join(root, "js", "package.json"), encoding="utf-8") as fh:
        scripts = json.load(fh)["scripts"]
    bundles: list[tuple[str, list[str]]] = []
    for command in (c for script in scripts.values() for c in script.split("&&") if "wasm-pack" in c):
        words = shlex.split(command)
        flags = list(zip(words[3::2], words[4::2]))
        if (words[:2] != ["wasm-pack", "build"] or len(words) % 2 == 0 or {f for f, _ in flags}
                - {"--target", "--out-dir", "--profile", "--features", "--config"}):
            raise ValueError(f"js/package.json: this script cannot read `{command.strip()}`")
        bundle = (os.path.normpath(os.path.join("js", words[2])), [
            word for flag in flags if flag[0] not in ("--target", "--out-dir") for word in flag])
        if bundle not in bundles:
            bundles.append(bundle)
    if not bundles:
        raise ValueError("js/package.json builds no wasm bundle")
    return bundles


def _compile_bundle(tree: str, crate: str, args: list[str]) -> tuple[int, set[str], str]:
    """`cargo check` a bundle in its crate directory, as wasm-pack does: (exit code, poisoned
    files it compiled, output)."""
    print(f"[leg2] {crate}: {' '.join(_CARGO_CHECK + args)}", flush=True)
    done = subprocess.run([*_CARGO_CHECK, *args], cwd=os.path.join(tree, crate), text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          env={**os.environ, "CARGO_TERM_COLOR": "never"})
    hits = re.findall(re.escape(_POISON) + r': ([^\s"]+)', done.stdout)
    return done.returncode, set(hits), done.stdout


def check_leg2(repo_root: str = ".") -> int:
    """Return 0 if every wasm bundle compiles with the files of the feature poisoned, and the
    build stops at each of those files when the feature is turned on."""
    files, problems = vectorized_files(repo_root)
    if not files:
        problems.append("no source file has the marker, so there is nothing to look for. If the "
                        "feature is gone, remove this check.")
    if problems:
        print("[leg2] FAIL: the files of the feature cannot be listed:")
        print("\n".join(f"  - {p}" for p in problems))
        print(f"  The marker is this line in the file's header:\n  {_MARKER}")
        return 1
    failed = False
    with tempfile.TemporaryDirectory(prefix="feature-off-") as tmp:
        tree = os.path.join(tmp, "tree")
        shutil.copytree(repo_root, tree, symlinks=True, ignore=shutil.ignore_patterns(
            ".git", ".beads", ".claude", "node_modules", "target"))
        for rel in files:
            # At the end of the file: inner attributes and `//!` docs must come first.
            with open(os.path.join(tree, rel), "a", encoding="utf-8") as fh:
                fh.write(f'\ncompile_error!("{_POISON}: {rel}");\n')
        print(f"[leg2] poisoned {len(files)} files of the `vectorized` feature:")
        print("\n".join(f"  - {rel}" for rel in files))
        for crate, args in _bundles(repo_root):
            rc, hits, output = _compile_bundle(tree, crate, args)
            if rc == 0:
                continue
            failed = True
            print(output)
            if hits:
                print(f"[leg2] FAIL: {_POISON}:")
                print("\n".join(f"  - {rel}" for rel in sorted(hits)))
                print("  Put whatever leads to the file (a `mod` declaration, `#[path]`, `include!`, a "
                      "feature, a build script) back behind the `vectorized` feature. To move the "
                      "code into the default build on purpose, remove its gate and its marker.")
            else:
                print("[leg2] FAIL: the default build does not compile, and not because of the "
                      "poison. Gated code may have lost its gate, or this is an ordinary compile "
                      "error; see the errors above.")
        rc, hits, output = _compile_bundle(tree, *_FEATURE_ON)
        missed = sorted(set(files) - hits)
        if rc == 0 or missed:
            failed = True
            print(output)
            print("[leg2] FAIL: the poison does not work: the build with the feature ON did not "
                  "stop at these files, so a green default build says nothing about them:")
            print("\n".join(f"  - {rel}" for rel in missed))
        else:
            print("[leg2] the poison works: with the feature ON the build stops at every file")
    if failed:
        return 1
    print("[leg2] OK: the default build compiles no file of the `vectorized` feature")
    return 0


# ---------------------------------------------------------------------------
# Leg 3: cfg-audit — every vectorized registration and call site is gated
# ---------------------------------------------------------------------------

def _guarded_references(lines: list[str], pattern: re.Pattern):
    """Yield each reference line and whether its item or an enclosing block is gated."""
    text = "".join(lines)
    code = mask_rust(text)
    tokens = re.compile(r"#\s*\[[^\]]*\]|[][{};]|" + pattern.pattern)
    brackets = 0
    scopes = [False]
    pending = False
    for token in tokens.finditer(code):
        if token[0].startswith("#"):
            attr = text[token.start():token.end()]
            pending |= _attr_gates_vectorized(" ".join(_strip_line_comment(s) for s in attr.splitlines()))
        elif token[0] in ("[", "]"):
            brackets += 1 if token[0] == "[" else -1
        elif token[0] == "{":
            scopes.append(pending or scopes[-1])
            pending = False
        elif token[0] in ("}", ";"):
            if token[0] == ";" and brackets:
                continue
            if token[0] == "}" and len(scopes) > 1:
                scopes.pop()
            pending = False
        else:
            yield code.count("\n", 0, token.start()) + 1, pending or scopes[-1]


def _exec_audit_files(repo_root: str) -> list[str]:
    """exec.rs, every .rs file under exec/ (recursively), and the #[path] children.
    Repo-relative paths with `/` separators, exec.rs first."""
    files = [_EXEC_RS]
    exec_dir = os.path.join(repo_root, _EXEC_DIR)
    for dirpath, dirnames, names in os.walk(exec_dir):
        dirnames.sort()
        for n in sorted(names):
            if n.endswith(".rs"):
                rel = os.path.relpath(os.path.join(dirpath, n), repo_root)
                files.append(rel.replace(os.sep, "/"))
    for rel in _EXEC_PATH_CHILDREN:
        if os.path.exists(os.path.join(repo_root, rel)) and rel not in files:
            files.append(rel)
    return files


def _split_leading_attrs(text: str) -> tuple[list[str], str]:
    """Split `#[..] #[..] rest` into (["#[..]", "#[..]"], "rest"). Brackets inside
    string literals are skipped. An unterminated attribute returns ([], text)."""
    attrs: list[str] = []
    rest = text.lstrip()
    while rest.startswith("#"):
        j = 1
        while j < len(rest) and rest[j].isspace():
            j += 1
        if j >= len(rest) or rest[j] != "[":
            break
        depth, k, in_str = 0, j, False
        while k < len(rest):
            ch = rest[k]
            if in_str:
                if ch == "\\":
                    k += 1
                elif ch == '"':
                    in_str = False
            elif ch == '"':
                in_str = True
            elif ch == "[":
                depth += 1
            elif ch == "]":
                depth -= 1
                if depth == 0:
                    break
            k += 1
        if depth != 0:
            return [], text
        attrs.append(rest[:k + 1])
        rest = rest[k + 1:].lstrip()
    return attrs, rest


def _parse_cfg(pred: str):
    """Parse a cfg predicate into a tree: ("all"|"any", [..]), ("not", x),
    ("kv", key, value) or ("flag", name). Returns None on a syntax error."""
    toks: list[str] = []
    pos = 0
    pred = pred.strip()
    while pos < len(pred):
        m = _CFG_TOKEN.match(pred, pos)
        if not m or m.end() == pos:
            return None
        toks.append(m.group(1) or m.group(2) or m.group(3))
        pos = m.end()
        while pos < len(pred) and pred[pos].isspace():
            pos += 1
    i = 0

    def node():
        nonlocal i
        if i >= len(toks) or not re.match(r"[A-Za-z_]", toks[i]):
            raise ValueError
        name = toks[i]
        i += 1
        if i < len(toks) and toks[i] == "(":
            if name not in ("all", "any", "not"):
                raise ValueError
            i += 1
            kids = []
            while i < len(toks) and toks[i] != ")":
                kids.append(node())
                if i < len(toks) and toks[i] == ",":
                    i += 1
                elif i < len(toks) and toks[i] != ")":
                    raise ValueError
            if i >= len(toks):
                raise ValueError
            i += 1
            if name == "not":
                if len(kids) != 1:
                    raise ValueError
                return ("not", kids[0])
            return (name, kids)
        if i < len(toks) and toks[i] == "=":
            i += 1
            if i >= len(toks) or not toks[i].startswith('"'):
                raise ValueError
            val = toks[i][1:-1]
            i += 1
            return ("kv", name, val)
        return ("flag", name)

    try:
        tree = node()
    except ValueError:
        return None
    return tree if i == len(toks) else None


def _cfg_requires_vectorized(tree) -> bool:
    """True only if every configuration satisfying `tree` has feature "vectorized".
    Conservative: anything under `not(...)` counts as not requiring it."""
    if tree is None:
        return False
    kind = tree[0]
    if kind == "kv":
        return tree[1] == "feature" and tree[2] == "vectorized"
    if kind == "all":
        return any(_cfg_requires_vectorized(t) for t in tree[1])
    if kind == "any":
        return bool(tree[1]) and all(_cfg_requires_vectorized(t) for t in tree[1])
    return False


def _cfg_requires_test(tree) -> bool:
    """True if `tree` holds only under `test` or `kani`, which no bundle sets."""
    if tree is None or tree[0] in ("kv", "not"):
        return False
    if tree[0] == "flag":
        return tree[1] in ("test", "kani")
    return (any if tree[0] == "all" else all)(map(_cfg_requires_test, tree[1])) and bool(tree[1])


def _attr_gates_vectorized(attr: str) -> bool:
    """True if `attr` is a `#[cfg(...)]` whose predicate requires `vectorized`."""
    m = _CFG_ATTR.match(attr.strip())
    return bool(m) and _cfg_requires_vectorized(_parse_cfg(m.group(1)))


def _strip_line_comment(line: str) -> str:
    """`line` up to its `//` comment, if any; a `//` inside a string literal is kept."""
    in_str = False
    i = 0
    while i < len(line):
        c = line[i]
        if in_str:
            if c == "\\":
                i += 2
                continue
            if c == '"':
                in_str = False
        elif c == '"':
            in_str = True
        elif line.startswith("//", i):
            return line[:i]
        i += 1
    return line


def _child_module_decls(repo_root: str, rel: str, lines: list[str]):
    """Yield (lineno, name, child_rel_or_None, gated_on_vectorized, problem, test_only) for every
    out-of-line `mod name;` declaration in `rel`, resolved with rustc's rules:
    `#[path]` is relative to the declaring file's directory; otherwise the child is
    <dir>/<stem>/<name>.rs (or <dir>/<name>.rs from a mod.rs/lib.rs), falling back to
    .../<name>/mod.rs. Attributes may sit on preceding lines or on the same line.
    When the declaration cannot be resolved (it is indented inside an inline
    `mod {}`, it does not parse, or the file does not exist) child is None and
    `problem` says why, so the caller fails closed instead of guessing."""
    d = os.path.dirname(rel)
    stem = os.path.splitext(os.path.basename(rel))[0]
    base = d if stem in ("mod", "lib", "main") else f"{d}/{stem}"
    depth = 0  # `{` nesting at the start of the current line (strings/chars removed)
    for lineno, line in enumerate(lines, start=1):
        code = _strip_line_comment(line)
        bare = _CHAR_LIT.sub("' '", _STRING_LIT.sub('""', code))
        depth_here = depth
        depth += bare.count("{") - bare.count("}")
        n_mod = len(_MOD_KEYWORD.findall(bare))
        if not n_mod:
            continue
        if depth_here > 0 and not _MOD_INLINE.match(_split_leading_attrs(code)[1].strip()):
            # Inside an inline module (whose own `#[path]` would change where its
            # children live) or any other block: not resolved line by line.
            yield lineno, "?", None, False, (
                "out-of-line `mod` declaration nested inside a block is unsupported: "
                + line.strip()), False
            continue
        same_line_attrs, rest = _split_leading_attrs(code)
        rest = rest.strip()
        if n_mod > 1:
            yield lineno, "?", None, False, (
                "more than one `mod` on a line is unsupported: " + line.strip()), False
            continue
        if _MOD_INLINE.match(rest):
            continue
        m = _MOD_DECL.match(rest)
        if m and rest[m.end():].strip():
            yield lineno, "?", None, False, (
                "trailing code after a `mod` declaration is unsupported: " + line.strip()), False
            continue
        if not m:
            yield lineno, "?", None, False, (
                "unparseable `mod` declaration (only `mod name;` / `mod name {` on one "
                "line are understood): " + line.strip()), False
            continue
        name = m.group(1)[2:] if m.group(1).startswith("r#") else m.group(1)
        attrs: list[str] = list(same_line_attrs)
        problem = None
        i = lineno - 2
        while i >= 0:
            prev = _strip_line_comment(lines[i]).strip()
            if not prev:
                i -= 1
                continue
            if "/*" in prev or "*/" in prev:
                problem = ("block comment before the `mod` declaration is unsupported: "
                           + prev)
                break
            more, tail = _split_leading_attrs(prev)
            if prev.startswith("#") and more and not tail.strip():
                attrs.extend(more)
                i -= 1
                continue
            if prev.startswith("#!") and prev.endswith("]"):
                break  # belongs to the enclosing module
            if prev.startswith("#"):
                problem = ("unparseable attribute before the `mod` declaration: " + prev)
                break
            if prev.endswith("]"):
                # The tail of an attribute that spans several lines. Read it as one line
                # from the nearest line above that starts with `#`.
                start = i - 1
                while start >= 0 and not lines[start].lstrip().startswith("#"):
                    start -= 1
                whole = " ".join(
                    _strip_line_comment(part).strip() for part in lines[max(start, 0):i + 1])
                more, tail = _split_leading_attrs(whole)
                if more and not tail.strip() and "/*" not in whole and "*/" not in whole:
                    attrs.extend(more)
                    i = start - 1
                    continue
                problem = ("unparseable multi-line attribute before the `mod` "
                           "declaration: " + prev)
            break
        is_gated = any(_attr_gates_vectorized(a) for a in attrs)
        test_only = any(_cfg_requires_test(_parse_cfg(m.group(1)))
                        for m in map(_CFG_ATTR.match, map(str.strip, attrs)) if m)
        path_like = [a.strip() for a in attrs if _PATH_TOKEN.search(_DOC_STRING.sub("", a))]
        if problem is None and any(_HIDDEN_GATE.search(a) for a in attrs):
            problem = "a gate inside `cfg_attr` is unsupported"
        if problem is None:
            odd = [a for a in path_like if not _PATH_ATTR.match(a)]
            if odd:
                problem = ("unsupported `path` attribute on a `mod` declaration (only "
                           '`#[path = "plain.rs"]` is understood): ' + odd[0])
            elif len(path_like) > 1:
                problem = "more than one `path` attribute on a `mod` declaration"
        if problem is not None:
            yield lineno, name, None, is_gated, problem, test_only
            continue
        if line[:len(line) - len(line.lstrip())]:
            yield lineno, name, None, is_gated, (
                "indented out-of-line `mod` declaration (inside an inline module)"), test_only
            continue
        path_attr = _PATH_ATTR.match(path_like[0]).group(1) if path_like else None
        if path_attr is not None:
            child = os.path.normpath(f"{d}/{path_attr}").replace(os.sep, "/")
        else:
            child = f"{base}/{name}.rs"
            alt = f"{base}/{name}/mod.rs"
            if (not os.path.exists(os.path.join(repo_root, child))
                    and os.path.exists(os.path.join(repo_root, alt))):
                child = alt
        if not os.path.exists(os.path.join(repo_root, child)):
            yield lineno, name, None, is_gated, f"resolved file {child} does not exist", test_only
            continue
        yield lineno, name, child, is_gated, None, test_only


def check_leg3(repo_root: str = ".") -> int:
    """
    Audit that every reference to `vectorized` constructs outside chunk.rs is
    properly gated by `#[cfg(feature = "vectorized")]`.

    Checks:
    1. In lib.rs: every `mod chunk` or `pub use chunk` line has the cfg guard.
    2. In exec.rs, every .rs file under exec/ and each #[path] child in
       _EXEC_PATH_CHILDREN: every line referencing vectorized call sites (chunk::,
       DataChunk, SelVec, VecCmp, apply_filter_columnar) is inside a
       #[cfg(feature="vectorized")] item or block, or
       sits in a module whose every `mod` declaration (or a gated ancestor) is
       gated on `vectorized`.
    3. Tripwire: every `mod x;` declared by exec.rs (or by a scanned child) resolves
       to a file in that scanned set; otherwise the audit fails. A declaration
       carrying any `path` attribute other than `#[path = "plain.rs"]` (raw or
       escaped strings, cfg_attr(..., path = ...), ...) is unsupported and also
       fails. An attribute may span several lines.
    """
    violations: list[str] = []
    findings: list[str] = []

    # --- lib.rs: module registration ---
    lib_rs_path = os.path.join(repo_root, _LIB_RS)
    try:
        with open(lib_rs_path) as fh:
            lib_lines = fh.readlines()
    except OSError as exc:
        violations.append(f"[leg3] VIOLATION: cannot read {lib_rs_path}: {exc}")
        lib_lines = []

    for lineno, guarded in dict.fromkeys(_guarded_references(lib_lines, _MOD_CHUNK_PATTERN)):
        if guarded:
            findings.append(f"[leg3] OK  {_LIB_RS}:{lineno}: 'mod/use chunk' is cfg-guarded")
        else:
            violations.append(
                f"[leg3] VIOLATION: {_LIB_RS}:{lineno}: 'mod/use chunk' reference "
                f"lacks #[cfg(feature = \"vectorized\")] guard:\n"
                f"       {lib_lines[lineno - 1].rstrip()}"
            )

    # --- exec.rs and every child module of `exec`: vectorized call sites ---
    audited = _exec_audit_files(repo_root)
    audited_set = set(audited)
    texts: dict[str, list[str]] = {}
    for rel in audited:
        try:
            with open(os.path.join(repo_root, rel)) as fh:
                texts[rel] = fh.readlines()
        except OSError as exc:
            violations.append(f"[leg3] VIOLATION: cannot read {rel}: {exc}")
            texts[rel] = []

    # Tripwire: every `mod x;` that exec.rs (or a child) declares must resolve to a
    # file this audit scans. Otherwise a vectorized reference could hide in an
    # unscanned module.
    #
    # Gating: a file counts as gated only if EVERY declaration that reaches it is
    # gated, either by its own cfg or because the declaring file is itself gated. All
    # declarations are collected first, then the gated set is the greatest fixpoint
    # of that rule (exec.rs is never gated), so two declarations of one file, one
    # gated and one not, leave it ungated, and descendants inherit the result.
    incoming: dict[str, list[tuple[str, bool, str]]] = {}
    queue = [_EXEC_RS] if texts.get(_EXEC_RS) else []
    seen: set[str] = set(queue)
    decl_count = 0
    while queue:
        parent = queue.pop(0)
        for lineno, name, child, is_gated, problem, _ in _child_module_decls(
                repo_root, parent, texts[parent]):
            where = f"{parent}:{lineno}"
            decl_count += 1
            if child is None:
                violations.append(
                    f"[leg3] VIOLATION: {where}: cannot resolve the file of child module "
                    f"`{name}` ({problem}), so leg 3 cannot scan it")
                continue
            if child not in audited_set:
                violations.append(
                    f"[leg3] VIOLATION: {where}: child module `{name}` resolves to "
                    f"{child}, which leg 3 does not scan. Move it under {_EXEC_DIR}/ or "
                    "add it to _EXEC_PATH_CHILDREN.")
                continue
            incoming.setdefault(child, []).append((parent, is_gated, where))
            if child not in seen:
                seen.add(child)
                queue.append(child)

    gated_set = {f for f in incoming if f != _EXEC_RS}
    changed = True
    while changed:
        changed = False
        for f in list(gated_set):
            if not all(g or p in gated_set for p, g, _ in incoming[f]):
                gated_set.discard(f)
                changed = True
    gated: dict[str, str] = {
        f: ", ".join(w for _, _, w in incoming[f]) for f in sorted(gated_set)}

    for rel in audited:
        lines = texts[rel]
        for lineno, guarded in dict.fromkeys(_guarded_references(lines, _CHUNK_IMPORT_PATTERN)):
            if rel in gated:
                findings.append(
                    f"[leg3] OK  {rel}:{lineno}: vectorized reference is in a module "
                    f"gated at {gated[rel]}"
                )
            elif guarded:
                findings.append(
                    f"[leg3] OK  {rel}:{lineno}: vectorized reference is cfg-guarded"
                )
            else:
                violations.append(
                    f"[leg3] VIOLATION: {rel}:{lineno}: vectorized reference "
                    f"lacks #[cfg(feature = \"vectorized\")] guard:\n"
                    f"       {lines[lineno - 1].rstrip()}"
                )

    print(f"[leg3] scanned {len(audited)} exec file(s): {_EXEC_RS}, "
          f"{len(audited) - 1 - len([p for p in audited if p in _EXEC_PATH_CHILDREN])} "
          f"under {_EXEC_DIR}/, and {', '.join(p for p in audited if p in _EXEC_PATH_CHILDREN) or 'no'} "
          "#[path] child(ren)")
    print(f"[leg3] checked {decl_count} child module declaration(s) against that set")

    for f in findings:
        print(f)

    if violations:
        for v in violations:
            print(v)
        print(f"\n[leg3] FAIL — {len(violations)} violation(s): ungated vectorized "
              "reference(s) or child module(s) leg 3 does not scan. "
              "Every call site and registration of the `vectorized` feature must be "
              "inside #[cfg(feature = \"vectorized\")].")
        return 1

    guarded_count = len(findings)
    print(f"\n[leg3] OK — all {guarded_count} vectorized reference(s) are properly "
          "cfg-gated. Structural absence confirmed.")
    return 0


# ---------------------------------------------------------------------------
# Self-test: tripwires that MUST fire (the guards must be able to fail)
# ---------------------------------------------------------------------------

def _leg1_on_dict(meta: dict) -> int:
    """Run leg1 check on an in-memory metadata dict via a temp file."""
    with tempfile.NamedTemporaryFile(mode="w", suffix=".json", delete=False) as tmp:
        json.dump(meta, tmp)
        tmp_path = tmp.name
    try:
        return check_leg1(tmp_path)
    finally:
        os.unlink(tmp_path)


def _leg3_on_tree(files: dict[str, str]) -> int:
    """Run check_leg3 on a synthetic repo tree of {repo-relative path: content}."""
    root = tempfile.mkdtemp(prefix="leg3-")
    try:
        for rel, content in {_LIB_RS: "", **files}.items():
            full = os.path.join(root, rel)
            os.makedirs(os.path.dirname(full), exist_ok=True)
            with open(full, "w") as fh:
                fh.write(content)
        return check_leg3(repo_root=root)
    finally:
        for dirpath, dirnames, names in os.walk(root, topdown=False):
            for n in names:
                os.unlink(os.path.join(dirpath, n))
            os.rmdir(dirpath)


# Synthetic leg-3 trees for the tripwires (also used by scripts/tests).
_LEG3_TREE_OK = {
    _EXEC_RS: "mod child;\n#[cfg(feature = \"vectorized\")]\nmod vec_only;\n",
    f"{_EXEC_DIR}/child.rs": "#[cfg(feature = \"vectorized\")]\nuse crate::chunk::DataChunk;\n",
    f"{_EXEC_DIR}/vec_only.rs": "use crate::chunk::DataChunk;\n",
}
_LEG3_TREE_UNGATED_CHILD = {
    _EXEC_RS: "mod child;\n",
    f"{_EXEC_DIR}/child.rs": "fn f(_c: &crate::chunk::DataChunk) {}\n",
}
_LEG3_TREE_UNSCANNED_CHILD = {
    _EXEC_RS: "#[path = \"elsewhere.rs\"]\nmod hidden;\n",
    "crates/sparq-engine/src/elsewhere.rs": "fn f(_c: &crate::chunk::DataChunk) {}\n",
}
_LEG3_UNGATED = "fn f(_c: &crate::chunk::DataChunk) {}\n"


def _leg3_tree_outside(decl: str) -> dict[str, str]:
    """exec.rs holds `decl`; an ungated reference sits in src/elsewhere.rs."""
    return {_EXEC_RS: decl, "crates/sparq-engine/src/elsewhere.rs": _LEG3_UNGATED}


def _leg3_tree_child(decl: str) -> dict[str, str]:
    """exec.rs holds `decl`; an ungated reference sits in exec/child.rs."""
    return {_EXEC_RS: decl, f"{_EXEC_DIR}/child.rs": _LEG3_UNGATED}


# `#[path]` on the SAME line as `mod`, in several spellings: each must be resolved
# (and so rejected as an unscanned child), not skipped.
_LEG3_TREES_SAME_LINE_ATTR = [
    _leg3_tree_outside('#[path = "elsewhere.rs"] mod hidden;\n'),
    _leg3_tree_outside('#[path="elsewhere.rs"]mod hidden;\n'),
    _leg3_tree_outside('#[cfg(test)]  #[path = "elsewhere.rs"]   pub(crate) mod hidden ;\n'),
    _leg3_tree_outside('#[allow(dead_code)] # [ path = "elsewhere.rs" ] pub mod hidden;\n'),
    _leg3_tree_outside('#[cfg(test)]\n#[allow(unused)] #[path = "elsewhere.rs"] pub(super) mod hidden;\n'),
]
# cfg predicates that do NOT require `vectorized`: the module is not gated, so its
# ungated reference must be rejected.
_LEG3_TREES_NON_GATING_CFG = [
    _leg3_tree_child('#[cfg(all(not (feature = "vectorized")))]\nmod child;\n'),
    _leg3_tree_child('#[cfg(all(not(feature="vectorized")))] mod child;\n'),
    _leg3_tree_child('#[cfg( not( feature = "vectorized" ) )]\nmod child;\n'),
    _leg3_tree_child('#[cfg(any(feature = "vectorized", test))]\nmod child;\n'),
    _leg3_tree_child('#[cfg(all(test, not(all(feature = "vectorized"))))]\nmod child;\n'),
    _leg3_tree_child('#[cfg(feature = "vectorized-lite")]\nmod child;\n'),
    _leg3_tree_child('#[cfg(any(\n    test,\n    feature = "vectorized"\n))]\nmod child;\n'),
    # Code above the declaration that ends in `]` is not an attribute.
    _leg3_tree_child('#[cfg(feature = "vectorized")]\nconst A: [u8; 1] = [\n    1\n]\nmod child;\n'),
    _leg3_tree_child('#[cfg(all( /* a */\n    feature = "vectorized"\n))]\nmod child;\n'),
]
# A `mod x;` whose file cannot be resolved must fail closed.
_LEG3_TREE_UNRESOLVABLE = {_EXEC_RS: "mod nothere;\n"}


def _leg3_tree_cfg_attr(decl: str) -> dict[str, str]:
    """exec.rs holds `decl`; the default file exec/child.rs is clean and the
    cfg_attr target src/elsewhere.rs holds an ungated reference."""
    return {_EXEC_RS: decl, f"{_EXEC_DIR}/child.rs": "fn ok() {}\n",
            "crates/sparq-engine/src/elsewhere.rs": _LEG3_UNGATED}


# `cfg_attr(..., path = ...)` picks the module file per configuration; leg 3 must
# fail on it as unsupported instead of auditing the default path.
_LEG3_TREES_CFG_ATTR_PATH = [
    _leg3_tree_cfg_attr('#[cfg_attr(feature = "vectorized", path = "elsewhere.rs")]\nmod child;\n'),
    _leg3_tree_cfg_attr('#[cfg_attr(test, path="elsewhere.rs")] pub(crate) mod child;\n'),
    _leg3_tree_cfg_attr('# [ cfg_attr ( all(test), path = "elsewhere.rs" ) ]\n\nmod child;\n'),
    _leg3_tree_cfg_attr('#[cfg_attr(test, cfg_attr(unix, path = "elsewhere.rs"))]\nmod child;\n'),
    _leg3_tree_cfg_attr('#[cfg_attr(\n    test,\n    path = "elsewhere.rs"\n)]\nmod child;\n'),
]
# `#[path]` spellings other than the simple form: raw, raw-hash, escaped and byte
# strings, and a path built by a macro. All fail as unsupported (the old resolver
# skipped them and audited the clean default exec/child.rs).
_LEG3_TREES_PATH_UNSUPPORTED = [
    _leg3_tree_cfg_attr('#[path = r"elsewhere.rs"] mod child;\n'),
    _leg3_tree_cfg_attr('#[path = r#"elsewhere.rs"#]\nmod child;\n'),
    _leg3_tree_cfg_attr('#[path = "else\\x77here.rs"]\nmod child;\n'),
    _leg3_tree_cfg_attr('#[path = b"elsewhere.rs"]\nmod child;\n'),
    _leg3_tree_cfg_attr('#[path = concat!("else", "where.rs")]\nmod child;\n'),
    _leg3_tree_cfg_attr('#[path = "elsewhere.rs"]\n#[path = "child.rs"]\nmod child;\n'),
    _leg3_tree_cfg_attr('#[path =\n    r"elsewhere.rs"\n]\nmod child;\n'),
]
# Raw-identifier names and `mod` split across lines: each must be resolved (and so
# rejected as an unscanned child) or fail as unparseable, never skipped.
_LEG3_TREES_ODD_MOD_SYNTAX = [
    _leg3_tree_outside('#[path = "elsewhere.rs"] mod r#hidden;\n'),
    _leg3_tree_outside('#[path = "elsewhere.rs"]\npub(crate) mod r#hidden ;\n'),
    _leg3_tree_outside('#[path = "elsewhere.rs"]\nmod\nhidden;\n'),
    _leg3_tree_outside('#[path = "elsewhere.rs"] pub mod\n    hidden;\n'),
    _leg3_tree_outside('#[path = "elsewhere.rs"]\nmod /* c */ hidden;\n'),
    {**_leg3_tree_outside('mod child; #[path = "elsewhere.rs"] mod hidden;\n'),
     f"{_EXEC_DIR}/child.rs": "fn ok() {}\n"},
    _leg3_tree_outside('mod inner { #[path = "../elsewhere.rs"] mod hidden; }\n'),
    {**_leg3_tree_outside('mod child; fn f() {}\n'), f"{_EXEC_DIR}/child.rs": "fn ok() {}\n"},
    _leg3_tree_cfg_attr('#[path = "elsewhere.rs"] // rationale\nmod child;\n'),
    _leg3_tree_cfg_attr('#[path = "elsewhere.rs"]\n/* note */\nmod child;\n'),
    _leg3_tree_cfg_attr('#[path = "elsewhere.rs"] /* note */\nmod child;\n'),
    _leg3_tree_outside('#[path = "x//../../elsewhere.rs"] mod hidden;\n'),
    {_EXEC_RS: '#[path = "outside"]\nmod inner {\nmod child;\n}\n',
     f"{_EXEC_DIR}/inner/child.rs": "fn ok() {}\n",
     "crates/sparq-engine/src/outside/child.rs": _LEG3_UNGATED},
    {_EXEC_RS: 'fn f() {\nmod child;\n}\n', f"{_EXEC_DIR}/child.rs": "fn ok() {}\n"},
]
# Inline modules and `mod` inside strings or identifiers are not declarations.
_LEG3_TREES_INLINE_MOD_OK = [
    {_EXEC_RS: 'mod inner {\n    fn f() {}\n}\npub(crate) mod r#other { }\n'},
    {_EXEC_RS: 'const S: &str = "mod x;";\nfn mod_name() {}\n'},
]
# cfg_attr without `path` (a `path` inside a doc string does not count) is fine.
_LEG3_TREES_CFG_ATTR_OK = [
    _leg3_tree_cfg_attr('#[cfg_attr(test, allow(dead_code))]\nmod child;\n'),
    _leg3_tree_cfg_attr('#[cfg_attr(test, doc = "see path = x")] mod child;\n'),
    _leg3_tree_cfg_attr('#[doc = "path"]\nmod child;\n'),
]

_LEG3_GATED_DECL = '#[cfg(feature = "vectorized")]\n#[path = "exec/child.rs"]\nmod vec_child;\n'
_LEG3_PLAIN_DECL = '#[path = "exec/child.rs"]\nmod plain_child;\n'
# One file reached by a gated AND an ungated declaration is NOT gated, in either
# order, and neither is anything it declares.
_LEG3_TREES_MIXED_DECLS = [
    {_EXEC_RS: _LEG3_GATED_DECL + _LEG3_PLAIN_DECL, f"{_EXEC_DIR}/child.rs": _LEG3_UNGATED},
    {_EXEC_RS: _LEG3_PLAIN_DECL + _LEG3_GATED_DECL, f"{_EXEC_DIR}/child.rs": _LEG3_UNGATED},
    {_EXEC_RS: _LEG3_GATED_DECL + _LEG3_PLAIN_DECL, f"{_EXEC_DIR}/child.rs": "mod grand;\n",
     f"{_EXEC_DIR}/child/grand.rs": _LEG3_UNGATED},
]
# Every declaration gated (directly or through a gated parent): accepted.
_LEG3_TREES_ALL_DECLS_GATED = [
    {_EXEC_RS: _LEG3_GATED_DECL + '#[cfg(all(test, feature = "vectorized"))]\n'
     '#[path = "exec/child.rs"]\nmod again;\n', f"{_EXEC_DIR}/child.rs": _LEG3_UNGATED},
    {_EXEC_RS: _LEG3_GATED_DECL, f"{_EXEC_DIR}/child.rs": "mod grand;\n",
     f"{_EXEC_DIR}/child/grand.rs": _LEG3_UNGATED},
]
# cfg predicates that DO require `vectorized`, in several spellings: accepted.
_LEG3_TREES_GATING_CFG = [
    _leg3_tree_child('#[cfg(all(test, feature = "vectorized"))]\nmod child;\n'),
    _leg3_tree_child('#[cfg( feature  =  "vectorized" )] pub(crate) mod child;\n'),
    _leg3_tree_child('#[cfg(any(feature="vectorized", all(feature="vectorized", test)))]\n'
                     '#[allow(dead_code)]\nmod child;\n'),
    _leg3_tree_child('#[allow(\n    dead_code\n)]\n#[cfg(all(\n    test, // only tests\n'
                     '    feature = "vectorized",\n    not(target_arch = "wasm32")\n))]\n'
                     '// why\nmod child;\n'),
]


def run_self_test() -> int:
    """
    Run the built-in tripwires of legs 1 and 3; leg 2 proves its own poison on every run.
    Returns 0 only if every tripwire gave the right answer.
    """
    all_passed = True

    engine = {"name": "sparq-engine", "id": "engine", "features": {"default": []}}
    wasm = {"name": "sparq-wasm", "id": "wasm"}
    nodes = [{"id": "engine", "features": []}, {"id": "wasm", "features": []}]
    if _leg1_on_dict({}) != 1:
        print("FAIL: empty metadata passed")
        all_passed = False
    for resolved, expected in (
        ([], 1), (nodes[:1], 1), ([{"id": "engine"}, nodes[1]], 1),
        (nodes, 0), ([nodes[0], {"id": "wasm", "features": ["vectorized"]}], 1),
        (nodes + [{"id": "sparq-engine-extra", "features": ["vectorized"]}], 0),
    ):
        meta = {"packages": [engine, wasm], "resolve": {"nodes": resolved}}
        if _leg1_on_dict(meta) != expected:
            print(f"FAIL: unexpected metadata verdict for {resolved}")
            all_passed = False

    gate = '#[cfg(feature = "vectorized")]\n'
    for source, expected in (
        ("// " + gate + _LEG3_UNGATED, 1),
        (gate + "fn previous() {}\n" + _LEG3_UNGATED, 1),
        (_LEG3_UNGATED.strip() + " // " + gate, 1),
        ('#[cfg(all(test,\n feature = "vectorized"))]\n' + _LEG3_UNGATED, 0),
        ('fn f() {} // DataChunk\n', 0),
        (gate + 'fn f(_: [u8; 4]) { let _: DataChunk; }\n', 0),
        ('type MyDataChunk = ();\n', 0),
        ('use crate::chunk ::other;\n', 1),
    ):
        if _leg3_on_tree({_EXEC_RS: source, _LIB_RS: ""}) != expected:
            print(f"FAIL: unexpected guard verdict for {source!r}")
            all_passed = False
    for present in (_LIB_RS, _EXEC_RS):
        with tempfile.TemporaryDirectory() as root:
            path = os.path.join(root, present)
            os.makedirs(os.path.dirname(path))
            with open(path, "w") as fh:
                fh.write("// ordinary code\n")
            if check_leg3(root) != 1:
                print(f"FAIL: only {present} exists but the audit passed")
                all_passed = False
    for lib, expected in ((gate + 'mod chunk;\npub use chunk::DataChunk;\n', 1),
                          (gate + 'mod chunk;\n' + gate + 'pub use chunk::DataChunk;\n', 0),
                          ('pub   use chunk::DataChunk;\n', 1)):
        if _leg3_on_tree({_EXEC_RS: "", _LIB_RS: lib}) != expected:
            print(f"FAIL: unexpected registration verdict for {lib!r}")
            all_passed = False

    # ----- Tripwire 1: Leg 1 must reject a metadata fixture with vectorized enabled -----
    bad_meta = {
        "packages": [
            {
                "name": "sparq-engine",
                "features": {
                    "default": [],
                    "vectorized": []
                }
            }
        ],
        "resolve": {
            "nodes": [
                {
                    "id": "sparq-engine 0.1.0 (path+file:///repo/crates/sparq-engine)",
                    "features": ["vectorized"]
                }
            ]
        }
    }
    rc = _leg1_on_dict(bad_meta)
    if rc != 0:
        print("TRIPWIRE 1 (leg1): PASS — guard correctly detected 'vectorized' in synthetic fixture")
    else:
        print("TRIPWIRE 1 (leg1): FAIL — guard did NOT detect 'vectorized'; the leg1 check is broken")
        all_passed = False

    # ----- Tripwire 6: Leg 3 must reject an ungated reference in an exec child module -----
    rc = _leg3_on_tree(_LEG3_TREE_UNGATED_CHILD)
    if rc != 0:
        print("TRIPWIRE 6 (leg3): PASS — ungated vectorized reference in exec/child.rs rejected")
    else:
        print("TRIPWIRE 6 (leg3): FAIL — exec child modules are not audited")
        all_passed = False

    # ----- Tripwire 7: Leg 3 must reject a child module it does not scan -----
    rc = _leg3_on_tree(_LEG3_TREE_UNSCANNED_CHILD)
    if rc != 0:
        print("TRIPWIRE 7 (leg3): PASS — exec.rs child module outside the scanned set rejected")
    else:
        print("TRIPWIRE 7 (leg3): FAIL — an unscanned exec child module slipped through")
        all_passed = False

    # ----- Tripwire 8: Leg 3 must ACCEPT gated references and module-level gates -----
    rc = _leg3_on_tree(_LEG3_TREE_OK)
    if rc == 0:
        print("TRIPWIRE 8 (leg3): PASS — item-level and module-level gates accepted")
    else:
        print("TRIPWIRE 8 (leg3): FAIL — gated references rejected; false positive")
        all_passed = False

    # ----- Tripwire 9: Leg 3 must resolve `#[path]` written on the same line as `mod` -----
    missed = [i for i, t in enumerate(_LEG3_TREES_SAME_LINE_ATTR) if _leg3_on_tree(t) == 0]
    if not missed:
        print("TRIPWIRE 9 (leg3): PASS — same-line #[path] declarations resolved and rejected "
              f"({len(_LEG3_TREES_SAME_LINE_ATTR)} spellings)")
    else:
        print(f"TRIPWIRE 9 (leg3): FAIL — same-line #[path] declaration(s) {missed} skipped")
        all_passed = False

    # ----- Tripwire 10: a cfg that does not require `vectorized` must not gate a module -----
    missed = [i for i, t in enumerate(_LEG3_TREES_NON_GATING_CFG) if _leg3_on_tree(t) == 0]
    if not missed:
        print("TRIPWIRE 10 (leg3): PASS — not(...)/any(...)/other-feature cfgs do not gate "
              f"({len(_LEG3_TREES_NON_GATING_CFG)} spellings)")
    else:
        print(f"TRIPWIRE 10 (leg3): FAIL — non-gating cfg(s) {missed} accepted as gates")
        all_passed = False

    # ----- Tripwire 11: an unresolvable `mod x;` must fail closed -----
    rc = _leg3_on_tree(_LEG3_TREE_UNRESOLVABLE)
    if rc != 0:
        print("TRIPWIRE 11 (leg3): PASS — unresolvable child module rejected")
    else:
        print("TRIPWIRE 11 (leg3): FAIL — unresolvable child module accepted")
        all_passed = False

    # ----- Tripwire 12: cfgs that require `vectorized` are accepted in any spelling -----
    wrong = [i for i, t in enumerate(_LEG3_TREES_GATING_CFG) if _leg3_on_tree(t) != 0]
    if not wrong:
        print("TRIPWIRE 12 (leg3): PASS — gating cfgs accepted "
              f"({len(_LEG3_TREES_GATING_CFG)} spellings)")
    else:
        print(f"TRIPWIRE 12 (leg3): FAIL — gating cfg(s) {wrong} rejected; false positive")
        all_passed = False

    # ----- Tripwire 13: cfg_attr(..., path = ...) on a mod declaration is unsupported -----
    missed = [i for i, t in enumerate(_LEG3_TREES_CFG_ATTR_PATH) if _leg3_on_tree(t) == 0]
    wrong = [i for i, t in enumerate(_LEG3_TREES_CFG_ATTR_OK) if _leg3_on_tree(t) != 0]
    if not missed and not wrong:
        print("TRIPWIRE 13 (leg3): PASS — cfg_attr(..., path) rejected as unsupported "
              f"({len(_LEG3_TREES_CFG_ATTR_PATH)} spellings); path-free cfg_attr accepted")
    else:
        print(f"TRIPWIRE 13 (leg3): FAIL — cfg_attr path missed {missed}, "
              f"path-free cfg_attr rejected {wrong}")
        all_passed = False

    # ----- Tripwire 15: only `#[path = "plain.rs"]` is understood; other spellings fail -----
    missed = [i for i, t in enumerate(_LEG3_TREES_PATH_UNSUPPORTED) if _leg3_on_tree(t) == 0]
    if not missed:
        print("TRIPWIRE 15 (leg3): PASS — raw/escaped/byte/macro/duplicate path attributes "
              f"rejected as unsupported ({len(_LEG3_TREES_PATH_UNSUPPORTED)} spellings)")
    else:
        print(f"TRIPWIRE 15 (leg3): FAIL — unsupported path spellings {missed} accepted")
        all_passed = False

    # ----- Tripwire 16: raw identifiers and split `mod` declarations are not skipped -----
    missed = [i for i, t in enumerate(_LEG3_TREES_ODD_MOD_SYNTAX) if _leg3_on_tree(t) == 0]
    wrong = [i for i, t in enumerate(_LEG3_TREES_INLINE_MOD_OK) if _leg3_on_tree(t) != 0]
    if not missed and not wrong:
        print("TRIPWIRE 16 (leg3): PASS — raw-identifier, multi-line and several-per-line `mod` "
              "declarations rejected; inline modules and `mod` in strings accepted")
    else:
        print(f"TRIPWIRE 16 (leg3): FAIL — odd declarations accepted {missed}, "
              f"inline/string cases rejected {wrong}")
        all_passed = False

    # ----- Tripwire 14: a file is gated only if EVERY declaration reaching it is -----
    missed = [i for i, t in enumerate(_LEG3_TREES_MIXED_DECLS) if _leg3_on_tree(t) == 0]
    wrong = [i for i, t in enumerate(_LEG3_TREES_ALL_DECLS_GATED) if _leg3_on_tree(t) != 0]
    if not missed and not wrong:
        print("TRIPWIRE 14 (leg3): PASS — gated+ungated declarations of one file leave it "
              "(and its descendants) ungated; all-gated declarations accepted")
    else:
        print(f"TRIPWIRE 14 (leg3): FAIL — mixed declarations exempted {missed}, "
              f"all-gated declarations rejected {wrong}")
        all_passed = False

    if all_passed:
        print("\n[self-test] OK — all tripwires fired correctly. The guards can fail.")
        return 0
    else:
        print("\n[self-test] FAIL — one or more tripwires did not fire. Fix the guard logic.")
        return 1


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def main() -> int:
    parser = argparse.ArgumentParser(
        description="sq-pntvh.8 feature-OFF CI proof: three-leg check + tripwires"
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--leg1", metavar="METADATA_JSON",
                      help="cargo metadata JSON to check for vectorized absence")
    mode.add_argument("--leg2", action="store_true",
                      help="poison every file of the feature in a scratch copy and check that "
                           "the default wasm bundles still compile")
    mode.add_argument("--leg3", action="store_true",
                      help="cfg-audit of vectorized call sites in lib.rs, exec.rs and "
                           "exec's child modules")
    mode.add_argument("--self-test", dest="self_test", action="store_true",
                      help="run built-in tripwires (they must fire to pass)")
    parser.add_argument("--repo-root", default=".",
                        help="repo root for --leg2 and --leg3 (default: cwd)")
    args = parser.parse_args()

    if args.leg1:
        return check_leg1(args.leg1)
    elif args.leg2:
        return check_leg2(repo_root=args.repo_root)
    elif args.leg3:
        return check_leg3(repo_root=args.repo_root)
    elif args.self_test:
        return run_self_test()
    else:
        parser.print_help()
        return 2


if __name__ == "__main__":
    sys.exit(main())
