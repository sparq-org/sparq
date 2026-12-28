#!/usr/bin/env python3
# sq-gum8.13 (epic sq-gum8, paper factory F1) — the fail-closed
# EVIDENCE-BINDING verifier for the academic paper factory.
#
# WHAT (design record research/paper-factory-2026-07.md §3.1, option (c) tiered bindings):
# every record in site/src/data/paper-evidence.json carries a `value` a paper may headline
# and a free-text `source`. Before this gate the `source` was UNCHECKED — a rename orphaned
# the record silently, and a ratchet/floor rise republished a STALE hand-transcribed number.
# This verifier upgrades that trace from ASSERTED to MACHINE-VERIFIED by resolving a per-record
# `binding` object and checking the recorded `value` against the committed source:
#
#   json-pointer  {file, pointer}   the value MUST EQUAL the pointed scalar. The pointer is RFC
#                                   6901, except that an array element is picked by a field
#                                   (`/suites/[label=W3C SHACL core]/ratchet_floor`), never by
#                                   index: inserting a row must not move a binding to a neighbour.
#   json-count    {file, pointer,   the value MUST EQUAL the number of entries of the pointed
#                  where?, keys?}   container: array elements whose fields equal `where`, or
#                                   object keys matching the regex `keys`.
#   rust-anchor   {file, anchor,    `anchor` names ONE const/static/fn. A const's initialiser MUST
#                  match?}          be the value's literal. For a fn, `match` is a snippet of its
#                                   body with `{value}` where the number stands (for example
#                                   `recall >= {value}`); every occurrence MUST carry the value,
#                                   and none may be part of a longer name or of arithmetic.
#   rust-enum     {file, anchor}    the value MUST EQUAL the number of variants of that enum.
#   rust-tests    {file, tests}     every named fn is a `#[test]` with an assertion in it and no `ignore`,
#                                   conditional or not. The value MUST be `true`, or the number of
#                                   tests listed. Shows the tests EXIST; CI is what passes them.
#                                   `cfg` is NOT evaluated: a test behind a feature or platform
#                                   that no CI job enables still counts as existing.
#   text-count    {file, pattern}   the value MUST EQUAL the number of regex matches; with a
#                                   capture group, the number of DISTINCT captures.
#   path-count    {file}            the value MUST EQUAL the number of files matching the glob.
#   doc-anchor    {file, quote}     the quote MUST be in the doc verbatim, and the value MUST be
#                                   the only number in it. The weakest tier: the doc itself is
#                                   hand-written, so prefer any other kind.
#
# Comments and string contents are blanked before Rust is searched, so prose cannot satisfy a
# binding. Every `file`, `anchor`, test name, JSON pointer segment (for `[field=value]`, the value)
# and `where` field MUST also appear in the record's `source`: that text is what a paper prints as
# provenance, so it has to name what was actually checked. Files outside the repository are refused.
#
# FAIL-CLOSED (the invariant): any environment=canonical record WITHOUT a passing binding FAILS
# the paper build, UNLESS its key is on the shrink-only allowlist
# (scripts/paper-evidence-binding-allowlist.json), which may not grow past its seed_count.
# `--strict` also requires that list to be empty; `--self-test` holds the real file to that.
#
# HONEST SCOPE (do NOT oversell): this gate is MECHANICAL — it checks value<->source EQUALITY /
# EXISTENCE only. A *semantic* overclaim (a true number framed misleadingly) is NOT caught here;
# that remains the human claims<->evidence review in skills/academic-paper/SKILL.md (sq-dxi3).
# This gate does NOT touch the ZK/MPC posture
# (external cryptographer audit pending, sq-qhy4).
#
# USAGE:
#   python3 scripts/verify-paper-evidence.py                 # verify the real evidence file
#   python3 scripts/verify-paper-evidence.py --strict        # ... and require an empty allowlist
#   python3 scripts/verify-paper-evidence.py --self-test     # run the fixture suite (CI gate)
#   python3 scripts/verify-paper-evidence.py --evidence P \
#       --allowlist Q --root R                                # verify an explicit triple
#
# Stdlib-only, no third-party deps, no network — mirrors the other scripts/check-*.py gates.

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import sys
from typing import Any, Callable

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


def _number(token: str) -> float:
    return float(token.replace("_", ""))


def _is_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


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
    open_at = masked.find("{", item.end())
    if open_at < 0:
        raise VerifyError("item has no body")
    return open_at, _matching_brace(masked, open_at)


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
# the binding verifiers — each returns None on success, raises VerifyError on failure.
# --------------------------------------------------------------------------------------------
def path_in_root(root: str, file_rel: str) -> str:
    """`file_rel` under `root`, refusing an absolute path, `..` or a symlink that leaves it."""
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


def check_count(value: Any, count: int, what: str) -> None:
    # Zero is refused: a pattern that stopped matching must not verify a recorded 0.
    if count == 0:
        raise VerifyError("{} matched nothing".format(what))
    if not isinstance(value, int) or not _same_value(value, count):
        raise VerifyError("DRIFT — recorded value {} != counted {} ({})".format(value, count, what))


def verify_json_pointer(value: Any, binding: dict, root: str) -> None:
    where = binding["file"] + binding["pointer"]
    pointed = resolve_json_pointer(read_json_source(root, binding["file"]), binding["pointer"])
    if pointed is None or isinstance(pointed, (dict, list)):
        raise VerifyError("{} is not a scalar".format(where))
    if not _same_value(value, pointed):
        raise VerifyError("DRIFT — recorded value {} != pointed value {} at {}".format(value, pointed, where))


def verify_json_count(value: Any, binding: dict, root: str) -> None:
    pointed = resolve_json_pointer(read_json_source(root, binding["file"]), binding["pointer"])
    where, keys = binding.get("where"), binding.get("keys")
    if isinstance(pointed, dict) and where is None:
        pattern = compile_pattern("" if keys is None else keys)
        count = sum(1 for k in pointed if pattern.search(k))
    elif isinstance(pointed, list) and keys is None:
        wanted = {} if where is None else where
        if not isinstance(wanted, dict):
            raise VerifyError("json-count 'where' must be an object")
        missing = object()
        count = sum(
            1
            for e in pointed
            if not wanted
            or (isinstance(e, dict) and all(_same_value(v, e.get(k, missing)) for k, v in wanted.items()))
        )
    else:
        raise VerifyError("json-count takes 'where' on an array and 'keys' on an object: {}".format(binding["pointer"]))
    check_count(value, count, binding["file"] + binding["pointer"])


# An operator next to a matched snippet means its number is not the whole threshold. A `*` with no
# operand on its left is a dereference; `&&`, `||` and `..` are not arithmetic.
_OPERATOR_BEFORE = re.compile(r"(?:[-+/%^]|[\w)\]]\s*\*)\s*\Z")
_OPERATOR_AFTER = re.compile(r"\s*(?:[-+*/%^]|&(?!&)|\|(?!\|)|<<|>>|\.(?!\.))")


def verify_rust_anchor(value: Any, binding: dict, root: str) -> None:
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
        if (
            (_is_number(value) and number is not None and _number(number.group(1)) == value)
            or (isinstance(value, bool) and literal == str(value).lower())
        ):
            return
        raise VerifyError(
            "rust-anchor DRIFT — value {} but '{}' is initialised to `{}` in {}".format(value, anchor, literal, file_rel)
        )
    # A function body holds many literals (sizes, seeds, other thresholds), so the binding has to
    # say which one it means.
    if not _is_number(value):
        raise VerifyError("rust-anchor on a fn pins a number, not {!r} — use rust-tests".format(value))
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
        if _OPERATOR_BEFORE.search(body, 0, m.start()) or _OPERATOR_AFTER.match(body, m.end()):
            raise VerifyError(
                "`{}` in fn '{}' of {} is part of a larger expression".format(m.group(), anchor, file_rel)
            )
        found.append(_number(m.group(1)))
    if not found or any(n != value for n in found):
        raise VerifyError(
            "rust-anchor DRIFT — value {} but `{}` in fn '{}' of {} gives {}".format(
                value, snippet, anchor, file_rel, found or "no match"
            )
        )


def verify_rust_enum(value: Any, binding: dict, root: str) -> None:
    file_rel, anchor = binding["file"], binding["anchor"]
    masked = mask_rust(read_source(root, file_rel))
    start, end = rust_body(masked, find_rust_item(masked, anchor, "enum", file_rel))
    check_count(value, count_enum_variants(masked[start + 1 : end - 1]), "variants of {} in {}".format(anchor, file_rel))


def verify_rust_tests(value: Any, binding: dict, root: str) -> None:
    file_rel, tests = binding["file"], binding.get("tests")
    if not isinstance(tests, list) or not tests or len(set(tests)) != len(tests):
        raise VerifyError("rust-tests needs a non-empty 'tests' array without duplicates")
    if value is not True and not _same_value(value, len(tests)):
        raise VerifyError("rust-tests value must be true or {} (the tests listed), not {}".format(len(tests), value))
    masked = mask_rust(read_source(root, file_rel))
    for name in tests:
        item = find_rust_item(masked, name, "fn", file_rel)
        # Attributes sit between the previous item (or statement) and the fn.
        head = re.split(r"[;{}]", masked[: item.start()])[-1]
        if re.search(r"#\[\s*test\s*\]", head) is None:
            raise VerifyError("fn '{}' in {} is not a #[test]".format(name, file_rel))
        if re.search(r"\bignore\b", head):  # also inside cfg_attr(...)
            raise VerifyError("test '{}' in {} is #[ignore]d".format(name, file_rel))
        start, end = rust_body(masked, item)
        if re.search(r"\bassert(?:_eq|_ne)?!", masked[start:end]) is None:
            raise VerifyError("test '{}' in {} asserts nothing".format(name, file_rel))


def verify_text_count(value: Any, binding: dict, root: str) -> None:
    pattern = compile_pattern(binding["pattern"])
    if pattern.groups > 1:
        raise VerifyError("text-count takes at most one capture group: {!r}".format(binding["pattern"]))
    found = pattern.findall(read_source(root, binding["file"]))
    count = len(set(found)) if pattern.groups else len(found)
    check_count(value, count, "{!r} in {}".format(binding["pattern"], binding["file"]))


def verify_path_count(value: Any, binding: dict, root: str) -> None:
    paths = glob.glob(path_in_root(root, binding["file"]), recursive=True)
    files = [p for p in paths if os.path.isfile(path_in_root(root, os.path.relpath(p, root)))]
    check_count(value, len(files), binding["file"])


def verify_doc_anchor(value: Any, binding: dict, root: str) -> None:
    file_rel, quote = binding["file"], binding["quote"]
    if quote not in read_source(root, file_rel):
        raise VerifyError("doc-anchor QUOTE not found verbatim in {} (edited/removed?): {!r}".format(file_rel, quote[:80]))
    if not _is_number(value) or [_number(n) for n in re.findall(_NUMBER, quote)] != [value]:
        raise VerifyError("doc-anchor quote must contain the value {} and no other number: {!r}".format(value, quote[:80]))


# kind -> (verifier, required string fields, optional fields)
BINDING_KINDS: dict[str, tuple[Callable[[Any, dict, str], None], tuple[str, ...], tuple[str, ...]]] = {
    "json-pointer": (verify_json_pointer, ("file", "pointer"), ()),
    "json-count": (verify_json_count, ("file", "pointer"), ("where", "keys")),
    "rust-anchor": (verify_rust_anchor, ("file", "anchor"), ("match",)),
    "rust-enum": (verify_rust_enum, ("file", "anchor"), ()),
    "rust-tests": (verify_rust_tests, ("file",), ("tests",)),
    "text-count": (verify_text_count, ("file", "pattern"), ()),
    "path-count": (verify_path_count, ("file",), ()),
    "doc-anchor": (verify_doc_anchor, ("file", "quote"), ()),
}


def names_in(binding: dict) -> list[str]:
    """Everything a binding points at, which the record's `source` must therefore name."""
    names = [binding["file"], binding.get("anchor", "")]
    for token in pointer_tokens(binding.get("pointer", "")):
        sel = _SELECTOR.fullmatch(token)
        names.append(sel.group(2) if sel else token)
    for extra in (binding.get("tests"), binding.get("where")):
        names += extra if isinstance(extra, (list, dict)) else []
    return [str(n) for n in names if n != ""]


def verify_binding(key: str, record: dict, root: str) -> None:
    """Check one record's binding. Raises VerifyError on any failure (fail-closed)."""
    binding = record["binding"]
    kind = binding.get("kind")
    try:
        if kind not in BINDING_KINDS:
            raise VerifyError(
                "binding.kind '{}' invalid — must be one of {}".format(kind, ", ".join(sorted(BINDING_KINDS)))
            )
        verifier, required, optional = BINDING_KINDS[kind]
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
        verifier(record.get("value"), binding, root)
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
            return json.load(fh, object_pairs_hook=_no_duplicate_keys)
    except (OSError, json.JSONDecodeError) as e:
        raise VerifyError("{}: cannot read/parse {}: {}".format(what, path, e)) from e


def verify_evidence(evidence_path: str, allowlist_path: str, root: str, strict: bool = False) -> list[str]:
    """Verify one evidence file against one allowlist, resolving sources under `root`.

    With `strict`, the allowlist must also be empty.

    Returns a list of human-readable problem strings; an empty list means PASS. Raises
    VerifyError only for a structural problem that prevents inspection at all (unparseable
    file), which the caller treats as a hard failure too.
    """
    problems: list[str] = []
    data = load_json(evidence_path, "evidence file")
    records = data.get("records")
    if not isinstance(records, dict):
        raise VerifyError("evidence file {}: 'records' object missing".format(evidence_path))

    allow_raw = load_json(allowlist_path, "allowlist")
    allow_seed = allow_raw.get("seed_count")
    allow_keys_list = allow_raw.get("keys")
    if not isinstance(allow_keys_list, list):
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
        is_canonical = rec.get("environment") == "canonical"
        binding = rec.get("binding")

        if binding is None:
            # Fail-closed applies ONLY to canonical records (indicative ones are never
            # headline-cited, so an unbound indicative record is fine).
            if is_canonical and key not in allow_keys:
                problems.append(
                    "canonical record '{}' has NO binding and is NOT allowlisted — fail-closed. "
                    "Add a machine-verified binding (see the header of "
                    "scripts/verify-paper-evidence.py).".format(key)
                )
            continue

        if not isinstance(binding, dict):
            problems.append("record '{}': binding must be an object".format(key))
            continue
        # A record WITH a binding is verified regardless of environment — if you bother to bind
        # an indicative record too, the binding must still resolve + match (defence-in-depth).
        try:
            verify_binding(key, rec, root)
        except VerifyError as e:
            problems.append(str(e))
        else:
            if key in allow_keys:
                problems.append(
                    "record '{}' has a PASSING binding but is still on the allowlist — prune it "
                    "(the allowlist is only for un-migrated records)".format(key)
                )

    return problems


def run_verify(
    evidence_path: str, allowlist_path: str, root: str, quiet: bool = False, silent: bool = False, strict: bool = False
) -> int:
    """Verify one (evidence, allowlist) pair. quiet=True suppresses the PASS summary; silent=True
    additionally suppresses the FAILURE detail (used by the self-test's expected-FAIL cases,
    which assert the exit code, not the message)."""
    try:
        problems = verify_evidence(evidence_path, allowlist_path, root, strict)
    except VerifyError as e:
        if not silent:
            print("[paper-evidence] VERIFY FAILED (structural): {}".format(e), file=sys.stderr)
        return 1
    if problems:
        if not silent:
            print("\n[paper-evidence] EVIDENCE-BINDING VERIFY FAILED:", file=sys.stderr)
            for p in problems:
                print("  - {}".format(p), file=sys.stderr)
            print(
                "\n  A canonical paper-evidence value no longer matches its committed source, or a\n"
                "  bound source was renamed/removed, or the shrink-only allowlist grew. Fix the value\n"
                "  at its source-of-truth (do not hand-edit the paper number), re-point the binding,\n"
                "  or shrink the allowlist. This gate is MECHANICAL (value<->source match only);\n"
                "  semantic framing stays the human review in skills/academic-paper/SKILL.md.\n",
                file=sys.stderr,
            )
        return 1
    if not quiet:
        data = load_json(evidence_path, "evidence file")
        recs = data.get("records", {})
        n_canon = sum(1 for r in recs.values() if isinstance(r, dict) and r.get("environment") == "canonical")
        n_bound = sum(
            1
            for r in recs.values()
            if isinstance(r, dict) and r.get("environment") == "canonical" and isinstance(r.get("binding"), dict)
        )
        allow = load_json(allowlist_path, "allowlist")
        n_allow = len(set(allow.get("keys", [])))
        print(
            "[paper-evidence] verify passed: {} canonical records — {} machine-bound, "
            "{} on the shrink-only allowlist.".format(n_canon, n_bound, n_allow)
        )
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
            verify_binding(case["label"], case["record"], root)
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

    # Also verify the REAL committed evidence file (must PASS, with an empty allowlist).
    real_ev = os.path.join(REPO_ROOT, DEFAULT_EVIDENCE)
    real_al = os.path.join(REPO_ROOT, DEFAULT_ALLOWLIST)
    rc_real = run_verify(real_ev, real_al, REPO_ROOT, quiet=True, strict=True)
    if rc_real == 0:
        print("[self-test] OK  real-evidence-file: the committed paper-evidence.json passes.")
    else:
        print("[self-test] FAIL real-evidence-file: the committed paper-evidence.json FAILED verify.")
        failures += 1

    if failures:
        print("\n[self-test] {} case(s) FAILED — the verifier is not sound.".format(failures), file=sys.stderr)
        return 1
    print("\n[self-test] all cases behaved as expected (drift + missing-anchor fixtures FAIL; real evidence PASSES).")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="Fail-closed evidence-binding verifier for the paper factory.")
    ap.add_argument("--self-test", action="store_true", help="run the fixture suite (CI gate); non-vacuous.")
    ap.add_argument("--strict", action="store_true", help="also fail unless the allowlist is empty.")
    ap.add_argument("--evidence", default=None, help="path to the evidence JSON (default: the committed file).")
    ap.add_argument("--allowlist", default=None, help="path to the binding allowlist JSON (default: committed).")
    ap.add_argument("--root", default=None, help="root under which binding source paths resolve (default: repo root).")
    args = ap.parse_args()

    if args.self_test:
        return run_self_test()

    root = args.root if args.root is not None else REPO_ROOT
    evidence = args.evidence if args.evidence is not None else os.path.join(REPO_ROOT, DEFAULT_EVIDENCE)
    allowlist = args.allowlist if args.allowlist is not None else os.path.join(REPO_ROOT, DEFAULT_ALLOWLIST)
    return run_verify(evidence, allowlist, root, strict=args.strict)


if __name__ == "__main__":
    sys.exit(main())
