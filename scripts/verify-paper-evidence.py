#!/usr/bin/env python3
"""Resolve and verify paper evidence from repository sources, without building Rust.

Both the check and the build use the same pass. By default only check. With
--output PATH, also emit the resolved records for the site and both Typst targets.
Bound values are derived. Only explicitly frozen measurements keep a value alongside
a binding, and it must still agree. Unbound canonical records need a shrink-only
allowlist entry. --strict requires the list to be empty.

Bindings name their sources in the printed provenance. For JSON arrays, select
one row by [field=value], never by position. Rust snippets use {value} for a
single literal inside the named function. A rust-tests binding establishes the
presence of active assertions, or counts the named tests with count=true. It
does not run the tests or evaluate cfg. CI and review still check the claims.

Run --self-test for the fixtures, and --strict for the real evidence.
"""

from __future__ import annotations

import argparse
import glob
import json
import math
import os
import re
import sys
import tempfile
from pathlib import Path
from typing import Any, Callable

if __spec__ and __spec__.parent:
    from .lib import unsafe_register
else:
    sys.path.insert(0, os.path.dirname(os.path.realpath(__file__)))
    try:
        from lib import unsafe_register
    finally:
        sys.path.pop(0)

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_EVIDENCE = os.path.join("site", "src", "data", "paper-evidence.json")
DEFAULT_ALLOWLIST = os.path.join("scripts", "paper-evidence-binding-allowlist.json")


class VerifyError(Exception):
    """A record/allowlist problem that must fail the build (fail-closed)."""


# --------------------------------------------------------------------------------------------
# values
# --------------------------------------------------------------------------------------------
_NUMBER = r"\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?"
_RUST_SUFFIX = r"(?:_?(?:[iu](?:8|16|32|64|128|size)|f32|f64))?"


def _same_value(value: Any, found: Any) -> bool:
    """Equality that keeps bool apart from numbers (Python has `1 == True`)."""
    return isinstance(value, bool) == isinstance(found, bool) and value == found


def _number(token: str) -> int | float:
    # Preserve integer types and precision, including Rust literals like 20_000usize.
    token = token.replace("_", "")
    return int(token) if token.lstrip("+-").isdigit() else float(token)


def is_value(value: Any) -> bool:
    return isinstance(value, (bool, int)) or (isinstance(value, float) and math.isfinite(value))


# --------------------------------------------------------------------------------------------
# just enough Rust: blank out non-code, find one item, take its extent
# --------------------------------------------------------------------------------------------
_RUST_NON_CODE = re.compile(
    r"""(?P<line>//[^\n]*)
      | (?P<block>/\*)
      | (?P<raw>\bb?r(?P<hashes>\#*)".*?"(?P=hashes))
      | (?P<str>"(?:\\.|[^"\\])*")
      | (?P<char>'(?:\\[^\n]+?|[^\\'\n])')""",
    re.VERBOSE | re.DOTALL,
)


def mask_rust(src: str) -> str:
    """Blank comments and the contents of string/char literals, keeping every offset."""

    def blank(text: str) -> str:
        return re.sub(r"[^\n]", " ", text)

    out: list[str] = []
    pos = 0
    while m := _RUST_NON_CODE.search(src, pos):
        out.append(src[pos : m.start()])
        end = m.end()
        if m.group("block"):  # block comments nest
            depth = 1
            while depth:
                edge = re.compile(r"/\*|\*/").search(src, end)
                if edge is None:
                    end = len(src)
                    break
                depth += 1 if edge.group() == "/*" else -1
                end = edge.end()
        out.append(blank(src[m.start() : end]))
        pos = end
    out.append(src[pos:])
    return "".join(out)


def _matching_brace(masked: str, open_at: int) -> int:
    """Offset just past the bracket that closes the one at `open_at`."""
    depth = 0
    for i in range(open_at, len(masked)):
        if masked[i] in "{([":
            depth += 1
        elif masked[i] in "})]":
            depth -= 1
            if depth == 0:
                return i + 1
    raise VerifyError("unbalanced brackets in Rust source")


def find_rust_item(masked: str, name: str, kinds: str, file_rel: str) -> re.Match[str]:
    """The single declaration of `name`. Zero or several is an error: never guess which one."""
    found = list(re.finditer(r"\b(" + kinds + r")\s+(?:mut\s+)?" + re.escape(name) + r"\b", masked))
    if len(found) != 1:
        raise VerifyError(
            "'{}' NOT FOUND in {} as a {} (renamed/deleted?)".format(name, file_rel, kinds.replace("|", "/"))
            if not found
            else "'{}' is declared {} times in {} — ambiguous".format(name, len(found), file_rel)
        )
    return found[0]


def rust_body(masked: str, item: re.Match[str]) -> tuple[int, int]:
    """Extent of the `{...}` that follows a fn/enum name."""
    # A declaration ending in ';' must never borrow the next item's body.
    # Skip parameter lists and array types, which can contain their own ';'.
    i = item.end()
    while i < len(masked) and masked[i] != ";":
        if masked[i] == "{":
            return i, _matching_brace(masked, i)
        i = _matching_brace(masked, i) if masked[i] in "([" else i + 1
    raise VerifyError("item has no body")


def count_enum_variants(body: str) -> int:
    """Number of comma-separated entries at the top level of a masked enum body (no braces)."""
    count, depth, pending = 0, 0, False
    i = 0
    while i < len(body):
        ch = body[i]
        if ch == "#":  # an attribute is not a variant
            i = _matching_brace(body, body.index("[", i))
            continue
        if ch in "{([":
            depth += 1
        elif ch in "})]":
            depth -= 1
        elif depth == 0 and ch == ",":
            count += pending
            pending = False
        elif depth == 0 and not ch.isspace():
            pending = True
        i += 1
    return count + pending


# --------------------------------------------------------------------------------------------
# JSON pointers (RFC 6901, plus `[field=value]` for array elements)
# --------------------------------------------------------------------------------------------
_SELECTOR = re.compile(r"\[([^=\]]+)=(.*)\]")


def pointer_tokens(pointer: str) -> list[str]:
    return [raw.replace("~1", "/").replace("~0", "~") for raw in pointer.split("/")[1:]]


def resolve_json_pointer(doc: Any, pointer: str) -> Any:
    """Resolve a pointer, or raise. Array elements are only addressable by a unique field."""
    if pointer == "":
        return doc
    if not pointer.startswith("/"):
        raise VerifyError("json-pointer must start with '/' (RFC 6901): {}".format(pointer))
    cur = doc
    for token in pointer_tokens(pointer):
        if isinstance(cur, dict):
            if token not in cur:
                raise VerifyError("json-pointer key not found: {} (at token {})".format(pointer, token))
            cur = cur[token]
        elif isinstance(cur, list):
            sel = _SELECTOR.fullmatch(token)
            if sel is None:
                raise VerifyError(
                    "json-pointer addresses an array by position: {} (token {}) — use [field=value], "
                    "an index silently moves to another row when one is inserted".format(pointer, token)
                )
            hits = [e for e in cur if isinstance(e, dict) and e.get(sel.group(1)) == sel.group(2)]
            if len(hits) != 1:
                raise VerifyError(
                    "json-pointer selector {} matches {} elements, expected 1: {}".format(token, len(hits), pointer)
                )
            cur = hits[0]
        else:
            raise VerifyError("json-pointer descends into a scalar: {} (token {})".format(pointer, token))
    return cur


# --------------------------------------------------------------------------------------------
# Each binding returns one value or raises VerifyError.
# --------------------------------------------------------------------------------------------
def path_in_root(root: str, file_rel: str) -> str:
    """`file_rel` under `root`, refusing an absolute path, `..` or a symlink that leaves it."""
    if os.path.isabs(file_rel) or ".." in Path(file_rel).parts:
        raise VerifyError("source is outside the repository: {}".format(file_rel))
    path = os.path.join(root, file_rel)
    base = os.path.realpath(root)
    if os.path.commonpath([base, os.path.realpath(path)]) != base:
        raise VerifyError("source is outside the repository: {}".format(file_rel))
    return path


def read_source(root: str, file_rel: str) -> str:
    path = path_in_root(root, file_rel)
    if not os.path.isfile(path):
        raise VerifyError("source missing/renamed: {}".format(file_rel))
    try:
        with open(path, encoding="utf-8") as fh:
            return fh.read()
    except (OSError, UnicodeDecodeError) as e:
        raise VerifyError("cannot read source {}: {}".format(file_rel, e)) from e


def read_json_source(root: str, file_rel: str) -> Any:
    try:
        return json.loads(read_source(root, file_rel), object_pairs_hook=_no_duplicate_keys)
    except json.JSONDecodeError as e:
        raise VerifyError("cannot parse json source {}: {}".format(file_rel, e)) from e


def compile_pattern(pattern: str) -> re.Pattern[str]:
    try:
        return re.compile(pattern, re.MULTILINE)
    except re.error as e:
        raise VerifyError("invalid regex {!r}: {}".format(pattern, e)) from e


def nonempty_count(count: int, what: str) -> int:
    # A stale pattern must not silently publish a zero.
    if count == 0:
        raise VerifyError("{} matched nothing".format(what))
    return count


def resolve_json_value(binding: dict, root: str) -> Any:
    where = binding["file"] + binding["pointer"]
    pointed = resolve_json_pointer(read_json_source(root, binding["file"]), binding["pointer"])
    if pointed is None or isinstance(pointed, (dict, list)):
        raise VerifyError("{} is not a scalar".format(where))
    return pointed


def resolve_json_count(binding: dict, root: str) -> int:
    pointed = resolve_json_pointer(read_json_source(root, binding["file"]), binding["pointer"])
    where, keys = binding.get("where"), binding.get("keys")
    if "keys" in binding and not isinstance(keys, str):
        raise VerifyError("json-count 'keys' must be a regex string")
    if "where" in binding and not isinstance(where, dict):
        raise VerifyError("json-count 'where' must be an object")
    if isinstance(pointed, dict) and where is None:
        pattern = compile_pattern("" if keys is None else keys)
        count = sum(1 for k in pointed if pattern.search(k))
    elif isinstance(pointed, list) and keys is None:
        wanted = {} if where is None else where
        missing = object()
        count = sum(
            1
            for e in pointed
            if not wanted
            or (isinstance(e, dict) and all(_same_value(v, e.get(k, missing)) for k, v in wanted.items()))
        )
    else:
        raise VerifyError("json-count takes 'where' on an array and 'keys' on an object: {}".format(binding["pointer"]))
    return nonempty_count(count, binding["file"] + binding["pointer"])


# An operator next to a matched snippet means its number is not the whole threshold. A `*` with no
# operand on its left is a dereference; `&&`, `||` and `..` are not arithmetic.
_OPERATOR_BEFORE = re.compile(r"(?:[-+/%^]|[\w)\]]\s*\*)\s*\Z")
_OPERATOR_AFTER = re.compile(r"\s*(?:[-+*/%^]|&(?!&)|\|(?!\|)|<<|>>|\.(?!\.))")


def resolve_rust_anchor(binding: dict, root: str) -> int | float | bool:
    file_rel, anchor, snippet = binding["file"], binding["anchor"], binding.get("match")
    masked = mask_rust(read_source(root, file_rel))
    item = find_rust_item(masked, anchor, "const|static|fn", file_rel)
    if item.group(1) != "fn":
        if snippet is not None:
            raise VerifyError("rust-anchor 'match' is for a fn; '{}' is a {}".format(anchor, item.group(1)))
        init = re.compile(r"\s*:[^=;]*=\s*([^;]*?)\s*;").match(masked, item.end())
        if init is None:
            raise VerifyError("rust-anchor '{}' has no simple initialiser in {}".format(anchor, file_rel))
        literal = init.group(1)
        number = re.fullmatch("(" + _NUMBER + ")" + _RUST_SUFFIX, literal)
        if number is not None:
            return _number(number.group(1))
        if literal in ("true", "false"):
            return literal == "true"
        raise VerifyError(f"rust-anchor '{anchor}' is initialised to `{literal}` in {file_rel}, expected a literal")

    # A function can have many literals. Select just one by its surrounding code.
    if not isinstance(snippet, str) or snippet.count("{value}") != 1 or not snippet.split("{value}")[0].strip():
        raise VerifyError("rust-anchor on fn '{}' needs 'match': code containing one '{{value}}'".format(anchor))

    def loose(code: str) -> str:
        return r"\s+".join(re.escape(part) for part in re.split(r"\s+", code))

    before, after = snippet.split("{value}")
    pattern = loose(before) + "(" + _NUMBER + ")" + _RUST_SUFFIX + r"(?!\w|\.\d)" + loose(after)
    if re.match(r"\w", pattern):  # `recall` is neither `other_recall` nor `other.recall`
        pattern = r"(?<![\w.])" + pattern
    start, end = rust_body(masked, item)
    body = masked[start:end]
    found = []
    for m in re.finditer(pattern, body):
        if re.match(r"\w", before) and body[:m.start()].rstrip().endswith("."):
            continue
        if _OPERATOR_BEFORE.search(body, 0, m.start()) or _OPERATOR_AFTER.match(body, m.end()):
            raise VerifyError(
                "`{}` in fn '{}' of {} is part of a larger expression".format(m.group(), anchor, file_rel)
            )
        found.append(_number(m.group(1)))
    if len(found) != 1:
        reason = f"{len(found)} matches" if found else "no match"
        raise VerifyError(f"rust-anchor `{snippet}` in fn '{anchor}' of {file_rel}: {reason}, expected 1")
    return found[0]


def resolve_rust_enum(binding: dict, root: str) -> int:
    file_rel, anchor = binding["file"], binding["anchor"]
    masked = mask_rust(read_source(root, file_rel))
    start, end = rust_body(masked, find_rust_item(masked, anchor, "enum", file_rel))
    return nonempty_count(count_enum_variants(masked[start + 1 : end - 1]), f"variants of {anchor} in {file_rel}")


def resolve_rust_tests(binding: dict, root: str) -> int | bool:
    file_rel, tests = binding["file"], binding.get("tests")
    if (not isinstance(tests, list) or not tests or not all(isinstance(t, str) and t for t in tests)
            or len(set(tests)) != len(tests)):
        raise VerifyError("rust-tests needs a non-empty 'tests' array without duplicates")
    if not isinstance(binding.get("count", False), bool):
        raise VerifyError("rust-tests 'count' must be a boolean")
    masked = mask_rust(read_source(root, file_rel))
    for name in tests:
        item = find_rust_item(masked, name, "fn", file_rel)
        # Attributes sit between the previous item (or statement) and the fn.
        head = re.split(r"[;{}]", masked[: item.start()])[-1]
        if re.search(r"#\s*\[\s*test\s*\]", head) is None:
            raise VerifyError("fn '{}' in {} is not a #[test]".format(name, file_rel))
        if re.search(r"\bignore\b", head):  # also inside cfg_attr(...)
            raise VerifyError("test '{}' in {} is #[ignore]d".format(name, file_rel))
        start, end = rust_body(masked, item)
        if re.search(r"\bassert(?:_eq|_ne)?\s*!", masked[start:end]) is None:
            raise VerifyError("test '{}' in {} asserts nothing".format(name, file_rel))
    return len(tests) if binding.get("count") else True


def resolve_text_count(binding: dict, root: str) -> int:
    pattern = compile_pattern(binding["pattern"])
    if pattern.groups > 1:
        raise VerifyError("text-count takes at most one capture group: {!r}".format(binding["pattern"]))
    found = pattern.findall(read_source(root, binding["file"]))
    count = len(set(found)) if pattern.groups else len(found)
    return nonempty_count(count, "{!r} in {}".format(binding["pattern"], binding["file"]))


def resolve_path_count(binding: dict, root: str) -> int:
    paths = glob.glob(path_in_root(root, binding["file"]), recursive=True)
    files = [p for p in paths if os.path.isfile(path_in_root(root, os.path.relpath(p, root)))]
    return nonempty_count(len(files), binding["file"])


def resolve_doc_anchor(binding: dict, root: str) -> int | float:
    """A unique literal quote or a quote with a single numeric slot."""
    file_rel, quote = binding["file"], binding["quote"]
    text = read_source(root, file_rel)
    if "{value}" in quote:
        if quote.count("{value}") != 1 or not quote.replace("{value}", "").strip():
            raise VerifyError("doc-anchor needs one {value} with context")
        before, after = quote.split("{value}")
        pattern = re.escape(before) + r"[+-]?" + _NUMBER + re.escape(after)
    else:
        pattern = re.escape(quote)
    hits = list(re.finditer(pattern, text))
    if not hits:
        raise VerifyError(f"doc-anchor quote not found verbatim in {file_rel}: {quote!r}")
    if len(hits) != 1:
        raise VerifyError(f"doc-anchor quote in {file_rel} matches {len(hits)} times, expected 1")
    hit = hits[0]
    numbers = list(re.finditer(r"[+-]?" + _NUMBER, hit.group()))
    if len(numbers) != 1:
        raise VerifyError(f"doc-anchor quote must contain exactly one number: {quote!r}")
    number = numbers[0]
    # A literal quote ending in "3" can also be a prefix of "30" or "3.5".
    left = text[: hit.start() + number.start()]
    right = text[hit.start() + number.end() :]
    if re.search(r"[\d+.-]$", left) or re.match(r"\d|[.,_]\d|[eE][+-]?\d", right):
        raise VerifyError(f"doc-anchor matched only part of a number in {file_rel}")
    return _number(number.group())


def resolve_scoreboard(binding: dict, root: str) -> int:
    """Follow the Rust report's split. Missing flags must never discard a suite."""
    suites = resolve_json_pointer(read_json_source(root, binding["file"]), "/suites")
    if not isinstance(suites, list):
        raise VerifyError("scoreboard needs a suites array")
    labels = set()
    floors = []
    for row in suites:
        if not isinstance(row, dict) or not isinstance(row.get("label"), str) or not row["label"]:
            raise VerifyError("scoreboard suite needs a label")
        label = row["label"]
        if label in labels:
            raise VerifyError(f"duplicate scoreboard suite: {label}")
        labels.add(label)
        extension, floor = row.get("is_extension"), row.get("ratchet_floor")
        if not isinstance(extension, bool) or type(floor) is not int or floor < 0:
            raise VerifyError(f"invalid is_extension or ratchet_floor for suite '{label}'")
        if not extension:
            floors.append(floor)
    nonempty_count(len(floors), "standards suites")
    if binding["metric"] == "suite-count":
        return len(floors)
    if binding["metric"] == "floor-sum":
        return sum(floors)
    raise VerifyError("scoreboard metric must be suite-count or floor-sum")


def resolve_unsafe_register(binding: dict, root: str) -> int:
    rows, problems = unsafe_register.parse_register(read_source(root, binding["file"]))
    if problems:
        raise VerifyError("; ".join(problems))
    counts = unsafe_register.per_crate_counts(rows)
    nonempty_count(len(counts), "unsafe register")
    if binding["metric"] == "crates" and "crate" not in binding:
        return len(counts)
    if binding["metric"] != "sites":
        raise VerifyError("unsafe-register needs metric crates or sites (optionally for one crate)")
    if "crate" in binding:
        crate = binding["crate"]
        if not isinstance(crate, str) or crate not in counts:
            raise VerifyError(f"no register rows for crate '{crate}'")
        return counts[crate]
    return sum(counts.values())


# kind -> (resolver, required string fields, optional fields)
BINDING_KINDS: dict[str, tuple[Callable[[dict, str], Any], tuple[str, ...], tuple[str, ...]]] = {
    "json-pointer": (resolve_json_value, ("file", "pointer"), ()),
    "json-count": (resolve_json_count, ("file", "pointer"), ("where", "keys")),
    "rust-anchor": (resolve_rust_anchor, ("file", "anchor"), ("match",)),
    "rust-enum": (resolve_rust_enum, ("file", "anchor"), ()),
    "rust-tests": (resolve_rust_tests, ("file",), ("tests", "count")),
    "text-count": (resolve_text_count, ("file", "pattern"), ()),
    "path-count": (resolve_path_count, ("file",), ()),
    "doc-anchor": (resolve_doc_anchor, ("file", "quote"), ()),
    "scoreboard": (resolve_scoreboard, ("file", "metric"), ()),
    "unsafe-register": (resolve_unsafe_register, ("file", "metric"), ("crate",)),
}


def names_in(binding: dict) -> list[str]:
    """Everything a binding points at, which the record's `source` must therefore name."""
    names = [binding["file"], binding.get("anchor", ""), binding.get("crate", "")]
    for token in pointer_tokens(binding.get("pointer", "")):
        sel = _SELECTOR.fullmatch(token)
        names.append(sel.group(2) if sel else token)
    for extra in (binding.get("tests"), binding.get("where")):
        names += extra if isinstance(extra, (list, dict)) else []
    return [str(n) for n in names if n != ""]


def resolve_binding(key: str, record: dict, root: str) -> Any:
    """Resolve one binding. A supplied reference value must still match exactly."""
    binding = record["binding"]
    kind = binding.get("kind")
    try:
        if not isinstance(kind, str) or kind not in BINDING_KINDS:
            raise VerifyError(
                "binding.kind '{}' invalid — must be one of {}".format(kind, ", ".join(sorted(BINDING_KINDS)))
            )
        resolver, required, optional = BINDING_KINDS[kind]
        for field in required:
            if not isinstance(binding.get(field), str) or not binding[field]:
                raise VerifyError("{} binding needs a non-empty string '{}'".format(kind, field))
        # An unknown field is a misspelt or misplaced constraint: ignoring it would check less
        # than the author asked for.
        extra = sorted(set(binding) - {"kind", *required, *optional})
        if extra:
            raise VerifyError("{} binding has unknown field(s): {}".format(kind, ", ".join(extra)))
        for name in names_in(binding):
            # Whole names only: `scan_k1` is not named by `scan_k16`.
            if re.search(r"(?<!\w)" + re.escape(name) + r"(?!\w)", str(record.get("source"))) is None:
                raise VerifyError("binding names '{}' but the record's source does not".format(name))
        value = resolver(binding, root)
        if not is_value(value):
            raise VerifyError(f"binding must yield a finite number or boolean, got {value!r}")
        if "value" in record and not _same_value(record["value"], value):
            raise VerifyError(f"DRIFT — recorded value {record['value']!r} != resolved value {value!r}")
        return value
    except VerifyError as e:
        raise VerifyError("record '{}': {}".format(key, e)) from e


# --------------------------------------------------------------------------------------------
# top-level file verification
# --------------------------------------------------------------------------------------------
def _no_duplicate_keys(pairs: list[tuple[str, Any]]) -> dict:
    """JSON parsers disagree on which duplicate wins, so the papers could print one value while
    this gate checks the other."""
    out = dict(pairs)
    if len(out) != len(pairs):
        keys = [k for k, _ in pairs]
        raise VerifyError("duplicate JSON key(s): {}".format(sorted({k for k in keys if keys.count(k) > 1})))
    return out


def load_json(path: str, what: str) -> Any:
    if not os.path.isfile(path):
        raise VerifyError("{} not found: {}".format(what, path))
    try:
        with open(path, encoding="utf-8") as fh:
            data = json.load(fh, object_pairs_hook=_no_duplicate_keys)
        if not isinstance(data, dict):
            raise VerifyError(f"{what} must be a JSON object: {path}")
        return data
    except (OSError, ValueError) as e:
        raise VerifyError("{}: cannot read/parse {}: {}".format(what, path, e)) from e


def resolve_evidence(evidence_path: str, allowlist_path: str, root: str, strict: bool = False) -> tuple[dict, list[str]]:
    """Resolve records and collect all errors. Only publish the result if the list is empty."""
    problems: list[str] = []
    data = load_json(evidence_path, "evidence file")
    records = data.get("records")
    if not isinstance(records, dict) or not records:
        raise VerifyError("evidence file {}: 'records' object missing".format(evidence_path))

    allow_raw = load_json(allowlist_path, "allowlist")
    allow_seed = allow_raw.get("seed_count")
    allow_keys_list = allow_raw.get("keys")
    if not isinstance(allow_keys_list, list) or not all(isinstance(k, str) for k in allow_keys_list):
        raise VerifyError("allowlist {}: 'keys' array missing".format(allowlist_path))
    allow_keys = set(allow_keys_list)
    if len(allow_keys) != len(allow_keys_list):
        problems.append("allowlist has DUPLICATE keys (each key must appear once)")
    # SHRINK-ONLY ratchet: the live key count must never exceed the committed seed_count.
    if not isinstance(allow_seed, int) or isinstance(allow_seed, bool):
        problems.append("allowlist 'seed_count' missing or not an integer — the shrink-only ceiling is gone")
    elif len(allow_keys) > allow_seed:
        problems.append(
            "allowlist GREW: {} keys > committed seed_count {} — the allowlist is SHRINK-ONLY "
            "(migrate the record to a binding instead of adding it here; F3/sq-gum8.15)".format(
                len(allow_keys), allow_seed
            )
        )
    if strict and allow_keys:
        problems.append("--strict: allowlist must be EMPTY, but lists {}".format(", ".join(sorted(allow_keys))))

    canonical_keys = {k for k, r in records.items() if isinstance(r, dict) and r.get("environment") == "canonical"}

    # An allowlist key must name a real canonical record; a stale key (renamed/removed record,
    # or a record that now HAS a passing binding) must be pruned, not left to rot.
    for ak in sorted(allow_keys):
        if ak not in records:
            problems.append("allowlist key '{}' is not a record in the evidence file (stale; prune it)".format(ak))
        elif ak not in canonical_keys:
            problems.append(
                "allowlist key '{}' is not environment=canonical (only canonical records need "
                "an allowlist entry; prune it)".format(ak)
            )

    for key, rec in records.items():
        if not isinstance(rec, dict):
            problems.append("record '{}' is not an object".format(key))
            continue
        if rec.get("environment") not in ("canonical", "indicative"):
            problems.append(f"record '{key}': environment must be canonical or indicative")
        if not isinstance(rec.get("source"), str) or not rec["source"].strip():
            problems.append(f"record '{key}': missing source")

        frozen = rec.get("frozen", False)
        if not isinstance(frozen, bool):
            problems.append(f"record '{key}': frozen must be a boolean")
        if frozen or "binding" not in rec:
            if not is_value(rec.get("value")):
                problems.append(f"record '{key}': a frozen or unbound record needs a value")
        elif "value" in rec:
            problems.append(f"record '{key}': remove value from a live binding, or mark a dated result frozen")

        if "binding" not in rec:
            if key in canonical_keys and key not in allow_keys:
                problems.append(f"canonical record '{key}' has NO binding and is NOT allowlisted")
            continue
        if not isinstance(rec["binding"], dict):
            problems.append(f"record '{key}': binding must be an object")
            continue
        # Frozen and indicative records with bindings must still resolve and agree.
        try:
            value = resolve_binding(key, rec, root)
        except VerifyError as e:
            problems.append(str(e))
        else:
            if not frozen:
                rec["value"] = value
            if key in allow_keys:
                problems.append(f"record '{key}' has a PASSING binding but is still on the allowlist — prune it")

    return data, problems


def write_resolved(data: dict, path: Path) -> None:
    """Publish a complete file, even when two builds run concurrently."""
    text = json.dumps(data, ensure_ascii=False, allow_nan=False, indent=2) + "\n"
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=path.parent) as staging:
        tmp = Path(staging) / path.name
        tmp.write_text(text, encoding="utf-8")
        tmp.replace(path)


def run_verify(
    evidence_path: str, allowlist_path: str, root: str, quiet: bool = False, silent: bool = False,
    strict: bool = False, output: Path | None = None,
) -> int:
    """Check and optionally write the same in-memory result. Never fall back to old output."""
    try:
        data, problems = resolve_evidence(evidence_path, allowlist_path, root, strict)
        if not problems and output is not None:
            if output.resolve() in (Path(evidence_path).resolve(), Path(allowlist_path).resolve()):
                raise VerifyError("resolved output must be separate from the input files")
            write_resolved(data, output)
    except (VerifyError, OSError, ValueError) as e:
        problems = [str(e)]
    if problems:
        if not silent:
            print("\n[paper-evidence] EVIDENCE-BINDING VERIFY FAILED:", file=sys.stderr)
            for problem in problems:
                print(f"  - {problem}", file=sys.stderr)
        return 1
    if not quiet:
        canonical = [r for r in data["records"].values() if r["environment"] == "canonical"]
        bound = sum("binding" in r for r in canonical)
        print(f"[paper-evidence] verify passed: {len(canonical)} canonical records — "
              f"{bound} machine-bound, {len(canonical) - bound} on the shrink-only allowlist.")
    return 0


# --------------------------------------------------------------------------------------------
# --self-test: drive the fixture suite (non-vacuous: drift + missing-anchor must FAIL).
# --------------------------------------------------------------------------------------------
def self_test_bindings(cases_path: str, root: str) -> int:
    """One record per case. `expect` is null for a pass, else a fragment of the required error, so
    a case cannot fail for an unrelated reason and still look right."""
    failures = 0
    for case in load_json(cases_path, "binding cases")["cases"]:
        try:
            resolve_binding(case["label"], case["record"], root)
            got = None
        except VerifyError as e:
            got = str(e)
        want = case["expect"]
        ok = got is None if want is None else got is not None and want in got
        print("[self-test] {} binding/{}{}".format("OK " if ok else "FAIL", case["label"], "" if ok else ": got {}".format(got)))
        failures += not ok
    return failures


def run_self_test() -> int:
    fx = os.path.join(REPO_ROOT, "scripts", "tests", "paper-evidence-fixtures")
    if not os.path.isdir(fx):
        print("[self-test] fixtures dir missing: {}".format(fx), file=sys.stderr)
        return 1
    src_root = os.path.join(fx, "sources_root")

    # (label, evidence, allowlist, root, expect_pass)
    cases = [
        ("pass/all-tiers-pass", "pass/evidence.json", "pass/allowlist.json", src_root, True),
        ("drift/json-pointer-value-drift", "drift/evidence.json", "drift/allowlist.json", src_root, False),
        ("missing-anchor/renamed-source", "missing-anchor/evidence.json", "missing-anchor/allowlist.json", src_root, False),
        ("allowlist-grew", "allowlist-grew/evidence.json", "allowlist-grew/allowlist.json", src_root, False),
        ("stale-allowlist-entry", "stale-allowlist/evidence.json", "stale-allowlist/allowlist.json", src_root, False),
        ("rust-anchor-literal-drift", "rust-drift/evidence.json", "rust-drift/allowlist.json", src_root, False),
        ("duplicate-record-key", "duplicate-key/evidence.json", "duplicate-key/allowlist.json", src_root, False),
        ("allowlist-without-ceiling", "no-ceiling/evidence.json", "no-ceiling/allowlist.json", src_root, False),
        ("unbound-not-allowlisted", "unbound/evidence.json", "unbound/allowlist.json", src_root, False),
    ]

    failures = 0
    for label, ev, al, root, expect_pass in cases:
        ev_p = os.path.join(fx, ev)
        al_p = os.path.join(fx, al)
        # Expected-FAIL cases run silent (we assert the exit code, not the message); an
        # UNEXPECTED result re-runs verbose so the failure detail is visible.
        rc = run_verify(ev_p, al_p, root, quiet=True, silent=not expect_pass)
        got_pass = rc == 0
        ok = got_pass == expect_pass
        status = "OK " if ok else "FAIL"
        print(
            "[self-test] {} {}: expected {}, got {}".format(
                status, label, "PASS" if expect_pass else "FAIL", "PASS" if got_pass else "FAIL"
            )
        )
        if not ok:
            failures += 1
            # surface WHY it misbehaved (a case expected to pass that failed, or vice versa).
            run_verify(ev_p, al_p, root, quiet=True, silent=False)

    failures += self_test_bindings(os.path.join(fx, "binding-cases.json"), src_root)

    # --strict must reject what the plain run tolerates: the pass fixture's one allowlisted key.
    pass_ev, pass_al = os.path.join(fx, "pass", "evidence.json"), os.path.join(fx, "pass", "allowlist.json")
    strict_ok = run_verify(pass_ev, pass_al, src_root, quiet=True, silent=True, strict=True) == 1
    print("[self-test] {} strict/non-empty-allowlist: expected FAIL".format("OK " if strict_ok else "FAIL"))
    failures += not strict_ok

    # Exercise publication as well as verification. A check that never fills in
    # the live values would otherwise appear to pass.
    expected = {
        "demo.sparql_floor": 1229, "demo.prefilter_invariant": True,
        "demo.shacl_floor": 98, "demo.recall_floor": 0.9, "demo.document_count": 3,
        "demo.unmigrated_floor": 42, "demo.indicative_timing": 1234,
    }
    with tempfile.TemporaryDirectory() as directory:
        output = Path(directory, "generated", "evidence.json")
        status = run_verify(pass_ev, pass_al, src_root, quiet=True, output=output)
        rows = load_json(output, "resolved fixture")["records"] if status == 0 and output.is_file() else {}
        values_ok = rows.keys() == expected.keys() and all(
            type(rows[key].get("value")) is type(want) and rows[key]["value"] == want
            for key, want in expected.items()
        )
        print(f"[self-test] {'OK ' if values_ok else 'FAIL'} resolved fixture values and types")
        failures += not values_ok

    if failures:
        print("\n[self-test] {} case(s) FAILED — the verifier is not sound.".format(failures), file=sys.stderr)
        return 1
    print("\n[self-test] all cases behaved as expected (drift + missing-anchor fixtures FAIL).")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="Fail-closed evidence-binding verifier for the paper factory.")
    ap.add_argument("--self-test", action="store_true", help="run the fixture suite (CI gate); non-vacuous.")
    ap.add_argument("--strict", action="store_true", help="also fail unless the allowlist is empty.")
    ap.add_argument("--output", type=Path, help="write resolved JSON here only after all checks pass")
    ap.add_argument("--evidence", default=None, help="path to the evidence JSON (default: the committed file).")
    ap.add_argument("--allowlist", default=None, help="path to the binding allowlist JSON (default: committed).")
    ap.add_argument("--root", default=None, help="root under which binding source paths resolve (default: repo root).")
    args = ap.parse_args()

    if args.self_test:
        return run_self_test()

    root = args.root if args.root is not None else REPO_ROOT
    evidence = args.evidence if args.evidence is not None else os.path.join(REPO_ROOT, DEFAULT_EVIDENCE)
    allowlist = args.allowlist if args.allowlist is not None else os.path.join(REPO_ROOT, DEFAULT_ALLOWLIST)
    return run_verify(evidence, allowlist, root, strict=args.strict, output=args.output)


if __name__ == "__main__":
    sys.exit(main())
