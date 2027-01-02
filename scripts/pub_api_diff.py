#!/usr/bin/env python3
# Shared `pub `-item diff helper (bead sq-l0a0, branch
# feat-flow-on-refine).
#
# WHY THIS MODULE EXISTS
# ----------------------
# Both halves of the maintenance flow-on system need to answer the SAME question
# — "does this unified diff NET-change a crate's PUBLIC Rust surface?" —
# distinguishing a genuine new/removed `pub ` export from inert
# comment / lint-attribute / pure-relocation edits:
#
#   * the PROACTIVE merge gate G2 (scripts/gate-api-skill.py) BLOCKS a PR that
#     changes a public surface without syncing a SKILL.md;
#   * the REACTIVE engine (scripts/flow-on.py, rule `changed-public-feature-docs`)
#     mints a "sync SKILL.md" follow-on ISSUE after merge for the same case.
#
# G2 originally tripped on ANY src change to a binding crate; PR #258 replaced
# that with a `pub `-item MULTISET diff (added vs removed signatures) so only a
# NET public-API change counts. The reactive flow-on rule was NOT given the same
# treatment, so it kept firing on comment-only / lint-attr-only / relocation
# diffs (dogfooded: PR #250 minted a redundant skill-sync follow-on for a
# comment+lint-attr-only diff — bead sq-l0a0). This module factors the G2 logic
# into ONE place both scripts import, so the two halves can never drift again.
#
# stdlib-only; no I/O — callers feed it unified-diff lines they already have.

from __future__ import annotations

import re

# A line is a PUBLIC-ITEM signature iff, after the leading diff marker
# (+/-) and any indentation, it begins with `pub ` (whitespace-separated) followed
# by one of the exported item keywords. Requiring whitespace after `pub` excludes
# restricted visibilities (`pub(crate)`/`pub(super)`/`pub(in …)`, all written
# `pub(` with no space) — those are NOT the crate's public surface. The
# item-keyword anchor further excludes a `pub` struct *field* (`pub name: T`),
# whose addition/removal is an internal-detail edit, not a new exported path —
# only the eight item forms below count.
_ITEM = (r'pub\s+(?:(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?'
         r'(?:extern\s+(?:"[^"]*"\s+)?)?(fn)|(?:unsafe\s+)?(trait)|'
         r'(struct|enum|const|type|mod|use))\b')
PUB_ITEM_RE = re.compile(r"^[+-]\s*" + _ITEM)

# The item KIND drives where its signature ends. The brace-bodied kinds
# (fn/struct/enum/trait/inline mod) end at the body's opening `{`; the statement kinds
# (use/mod-decl/const/type and unit/tuple struct) end at `;`. We read the kind
# off the first line so a group-import brace in `pub use a::{B, C};` is NOT
# mistaken for a body brace (its real terminator is the trailing `;`).
_KIND_RE = re.compile(r"\b" + _ITEM)
_BRACE_BODIED = frozenset({"fn", "struct", "enum", "trait", "mod"})

# Trailing comma rustfmt INSERTS when it wraps a comma-delimited list
# (params, generics, tuple-struct fields, where-clause bounds). The single-line
# form has no trailing comma before its closing delimiter; the wrapped form does.
# Dropping a comma that immediately precedes a closing delimiter — `)`/`]`/`>`,
# the closing `}` of a braced form, OR the body-opening `{` (rustfmt's wrapped
# `where T: Bound,` lands a comma right before `{`) — makes the two canonical
# forms identical. A comma before `{`/`}` is never meaningful in a real one-line
# signature, so removing it cannot mask a genuine difference.
_TRAILING_COMMA_RE = re.compile(r",(?=[)\]>{}])")


def normalize_signature(text: str) -> str:
    """Canonicalise a `pub `-item signature so a rustfmt LINE-WRAP of it compares
    EQUAL to its single-line form (bead sq-5x2i).

    rustfmt's only *token-level* change when wrapping a signature is the trailing
    comma it inserts before a closing delimiter; everything else is pure
    whitespace (newlines + indentation). So we strip ALL whitespace and drop any
    comma that sits immediately before a closing delimiter. The result is a
    whitespace- and wrap-invariant key used ONLY for the multiset EQUALITY test —
    it is never shown to a user, so collapsing `pub fn` → `pubfn` is harmless."""
    no_ws = "".join(text.split())
    return _TRAILING_COMMA_RE.sub("", no_ws)


def _item_kind(first_line_body: str) -> str:
    """The item keyword (`fn`/`struct`/…/`use`) of a `pub `-item line, or ``."""
    m = _KIND_RE.search(first_line_body)
    return m[m.lastindex] if m else ""


def _signature_end(acc: str, kind: str) -> int | None:
    """Return the offset after the outer signature terminator, if present.

    Skip delimiters in parameter lists and arrays. A group import ends
    at its semicolon. A function ends at its body opener or semicolon."""
    # Braced const arguments inside a generic type precede the function body.
    depth = angles = 0
    for i, ch in enumerate(acc):
        if ch in "([":
            depth += 1
        elif ch in ")]":
            depth = max(0, depth - 1)
        elif depth == 0:
            if ch == "<":
                angles += 1
            elif ch == ">" and acc[i - 1] != "-":
                angles = max(0, angles - 1)
            elif ch == ";" or (ch == "{" and not angles and kind in _BRACE_BODIED):
                return i + 1
    return None


def scan_pub_diff(diff_lines: list[str]) -> tuple[list[str], list[str]]:
    """Split unified-diff lines into (added, removed) public-item signatures.

    A `pub `-item signature that rustfmt LINE-WRAPS spans several diff
    lines on one side: the first matches PUB_ITEM_RE, the continuations
    (`    chunks: &[S],`, `) -> R {`) do not. We REASSEMBLE the wrapped signature
    by appending context and same-sign continuation lines until this item KIND's
    terminator (`{` body for fn/struct/enum/trait, else `;`) is seen at depth 0,
    then normalise the whole thing (normalize_signature) so
    it collapses to the SAME key as the unwrapped one-liner. This stops a pure
    reformat from reading as a public-surface change (false-positive, tripped
    #469 — bead sq-5x2i).

    Each returned string is the wrap-invariant canonical key, so an identical
    signature that is both added and removed (a pure relocation / re-indentation /
    re-wrap) compares equal across the two lists. File headers (`+++ b/…`,
    `--- a/…`) and the hunk header (`@@ … @@`) are skipped — they are never item
    signatures, and they also break a wrapped run."""
    added: list[str] = []
    removed: list[str] = []
    for sign, opposite, items in (("+", "-", added), ("-", "+", removed)):
        lines = iter(line for line in diff_lines
                     if not line.startswith(opposite) or line.startswith(opposite * 3))
        for line in lines:
            if not PUB_ITEM_RE.match(line):
                continue
            acc = line[1:]
            kind = _item_kind(acc)
            while (end := _signature_end(acc, kind)) is None:
                cont = next(lines, "")
                if not cont.startswith((sign, " ")) or cont.startswith(sign * 3):
                    break
                acc += " " + cont[1:]
            items.append(normalize_signature(acc[:end] if kind == "fn" else acc))
    return added, removed


def diff_has_net_pub_change(diff_lines: list[str]) -> bool:
    """True iff `diff_lines` (a unified diff) NET-changes a `pub `-exported item.

    A pure RELOCATION — the same signature added once and removed once (net-zero)
    — is NOT a public-API change. We compare added vs removed signatures as
    MULTISETS and report a change only when they differ: a genuinely NEW or
    DELETED export, or a signature whose text actually changed. Comment-only /
    attribute-only / non-`pub` edits yield two empty lists → no change."""
    added, removed = scan_pub_diff(diff_lines)
    return sorted(added) != sorted(removed)
