#!/usr/bin/env python3
# sq-toze.6 (cert gap GX-5) — UNSAFE-COUNT RATCHET gate.
#
# Promotes the previously-INFORMATIONAL cargo-geiger report (ci.yml `geiger`, bead
# sq-emay — whose own comment said "Promote to a gate later only with a checked-in
# unsafe-count ratchet") into a failing CI job, mirroring the conformance /
# coverage / perf ratchet idiom already in this repo (a committed snapshot, reviewed in
# diffs, that a PR cannot silently raise above).
#
# WHAT IT GATES
# -------------
# Every `unsafe` block / fn / impl / trait / extern in `crates/` is a row in
# compliance/memsafety/unsafe-register.md (the justification register, GX-5). This
# script counts those sites PER CRATE and FAILS (exit 1) if any crate's count RISES
# above its committed snapshot in bench/unsafe-snapshot.json. A PR that adds an
# `unsafe` site must therefore EITHER reduce one elsewhere OR re-seed the snapshot —
# and re-seeding shows up in the diff next to the register row the author must add.
# --verify-register separately checks a one-to-one match between those live sites
# and the register's Site cells; equal counts alone cannot establish coverage.
#
# HOW A SITE IS NAMED
# -------------------
# By file, enclosing item and operation, for example
# `src/dict.rs MappedDict::hashids from_raw_parts`, never by line number. So an edit
# elsewhere in the file leaves the register alone, and two PRs that touch different
# parts of a file do not conflict in it. Sites with the same name are numbered in source
# order: the second is `... #2`. The parts are:
#   item       the modules, traits, impl types and functions around the site, `-` if none
#   operation  for a block, the first function or macro it calls (`block` if it calls none);
#              `fn`, `trait`, `extern` or `fn-pointer`; `impl:<Trait>` for an impl
# A site that is added, removed, moved to another function or changed to call something
# else first is a mismatch. An edit that leaves the list of names in a file the same is
# not: a site replaced by another with the same first call in the same item, or two sites
# with one name that swap places (also between two items with one name, such as `from` in
# two `impl From<..> for X`).
#
# WHY A GREP-STYLE COUNTER, NOT `cargo geiger`
# --------------------------------------------
# cargo-geiger cannot run against this workspace's VIRTUAL root manifest (it errors
# "is a virtual manifest, but this command requires running against an actual
# package") and pulls the whole dep tree + a full build — too heavy and too flaky for
# a per-PR GATING lane (the informational geiger job already carries `|| true` for
# exactly this reason). A deterministic source scan over the FIRST-PARTY crates is
# what we actually want to ratchet: it is hermetic, fast, build-free, and counts only
# OUR unsafe (third-party crate unsafe — e.g. `memmap2`, `libc`, the `hdt` dep — is
# out of scope for the register and is governed by cargo-deny/the supply-chain lane).
#
# COUNTING RULE (must match the register + scripts behaviour exactly)
# -------------------------------------------------------------------
# A site is the `unsafe` KEYWORD used as: `unsafe {`, `unsafe fn`, `unsafe impl`,
# `unsafe trait`, or `unsafe extern`. We strip `//` line comments, `/* */` block
# comments, string and character literals before matching, so the word `unsafe` inside
# a comment (e.g. a `// SAFETY:` note that mentions "unsafe") or a literal is NOT
# counted. `unsafe_code` (the lint, as in `#![forbid(unsafe_code)]`) is NOT the bare
# keyword and is not matched.
#
# MODES
# -----
#   --check [snapshot]   FAIL if any crate's live count exceeds its snapshot count, OR
#                        if a crate with unsafe is missing from the snapshot. A crate
#                        whose live count is BELOW snapshot is fine (ratchet only ever
#                        tightens) but is reported so the snapshot can be re-seeded.
#   --seed  [snapshot]   Rewrite the snapshot from the live counts (run after a
#                        reviewed register update). Default snapshot path is
#                        bench/unsafe-snapshot.json.
#   --list               Print every site as file:line: and its register cell. No
#                        snapshot needed.
#   --verify-register [register.md]
#                        FAIL on every stale cell, missing row or duplicate site.
#                        Defaults to compliance/memsafety/unsafe-register.md.
#   --self-test          Run fixtures and require the real register to pass.
#
# Exit 0 = pass, 1 = ratchet / register mismatch, 2 = usage / input error.
import os
import re
import sys

if __spec__ and __spec__.parent:
    from .lib import ratchet
else:
    # Isolated interpreters and file loaders can omit the script directory.
    sys.path.insert(0, os.path.dirname(os.path.realpath(__file__)))
    try:
        from lib import ratchet
    finally:
        sys.path.pop(0)

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_SNAPSHOT = os.path.abspath(ratchet.baseline_path(__file__, "unsafe-snapshot.json"))
DEFAULT_REGISTER = os.path.join(REPO_ROOT, "compliance", "memsafety", "unsafe-register.md")
SCAN_ROOT = os.path.join(REPO_ROOT, "crates")

# The `unsafe` KEYWORD in statement/item position (not the `unsafe_code` lint name,
# which has no following `{`/`fn`/`impl`/`trait`/`extern`).
_KW = r"\bunsafe(?:\s*(?=\{)|\s+(?=(?:fn|impl|trait|extern)\b))"
_CRATE_HEADING = re.compile(r"^#{1,6}\s+`(sparq-[\w-]+)`")
_THEMATIC_BREAK = re.compile(r"([-*_])(?:[ \t]*\1){2,}")
# One site per cell, optionally annotated with a feature as in
# `src/simd.rs l2_avx2 fn` (`approx-ann`). A second site must have its own row.
_REGISTER_CELL = re.compile(
    r"`([^`\s]+\.rs) ([\w:$]+|-) ([\w:!$-]+)( #[1-9][0-9]*)?`(?:\s+\(`[^`\s]+`\))?"
)

# Comments and literals, whose text is not code. A lifetime such as `'a` is not a literal.
_LITERAL = re.compile(
    r"""//[^\n]*|/\*|(?<!\w)(?:br|cr|r)(?P<hashes>#*)"|"|'(?:[^'\\\n]|\\(?:u\{[^}]*\}|x..|.))'"""
)
_BLOCK_COMMENT = re.compile(r"/\*|\*/")
_STRING_END = re.compile(r'(?:[^"\\]|\\.)*"', re.S)
# What decides which item a site is in.
_TOKEN = re.compile(
    rf"(?P<site>{_KW})|\b(?P<kind>fn|mod|trait)\s+(?:r#)?(?P<name>\$?\w+)|\b(?P<impl>impl)\b|[{{}}()\[\];]"
)
_TURBOFISH = r"(?:\s*::\s*<(?:->|[^<>]|<(?:->|[^<>]|<(?:->|[^<>])*>)*>)*>)?"
_CALL = re.compile(rf"\b([A-Za-z_]\w*)(!?){_TURBOFISH}\s*\(")
_NOT_CALLED = {"as", "await", "break", "const", "dyn", "else", "extern", "fn", "for", "if",
               "impl", "in", "let", "loop", "match", "move", "mut", "ref", "return", "unsafe",
               "while", "Err", "None", "Ok", "Some"}
# A braced constant as a generic argument, as in `Block<{ N }>`.
_CONST_ARGUMENT = re.compile(r"([<,]\s*)\{([^{}]*)\}(?=\s*[,>])")


def _mask(source):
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


def _last_name(path):
    names = re.findall(r"\$?\w+", path)
    return names[-1] if names else "-"


def _impl_header(code, start):
    """The type and trait names in the impl header at `start`; the trait may be None."""
    header = code[start:code.find("{", start)].replace("->", "  ")
    while (shorter := re.sub(r"<[^<>]*>", " ", header)) != header:
        header = shorter
    trait, is_trait, target = re.split(r"\bwhere\b", header)[0].partition(" for ")
    return (_last_name(target), _last_name(trait)) if is_trait else (_last_name(trait), None)


def _block_operation(code, start):
    """The first function or macro called in the block that opens at `start`."""
    depth = 0
    for brace in re.finditer(r"[{}]", code[start:]):
        depth += 1 if brace[0] == "{" else -1
        if depth == 0:
            break
    end = start + brace.end()
    calls = (match for match in _CALL.finditer(code, start, end) if match[1] not in _NOT_CALLED)
    return next((match[1] + match[2] for match in calls), "block")


def sites_in(source):
    """Yield (line, item, operation) for every unsafe site in one Rust file.

    This reads tokens and does not expand macros or evaluate `cfg`, so it sees the code
    of every feature. An item is pushed at its opening brace and popped at the matching one.
    """
    code = _CONST_ARGUMENT.sub(r"\1(\2)", _mask(source))
    scopes = []  # the item each open brace starts, or None
    depth = 0  # of ( and [
    pending = None  # (name, bracket depth) of an item whose `{` or `;` is still to come
    for token in _TOKEN.finditer(code):
        text, start = token[0], token.start()
        if token["site"]:
            item = [name for name in scopes if name]
            after = code[token.end():]
            if after[0] == "{":
                operation = _block_operation(code, token.end())
            elif after.startswith("impl"):
                name, trait = _impl_header(code, token.end() + len("impl"))
                item.append(name)
                operation = f"impl:{trait}" if trait else "impl"
            elif named := re.match(r"(?:extern\s+)?(fn|trait)\s+(?:r#)?(\$?\w+)", after):
                item.append(named[2])
                operation = named[1]
            else:
                is_pointer = re.match(r"(?:extern\s+)?fn\b", after)
                operation = "fn-pointer" if is_pointer else "extern"
            yield code.count("\n", 0, start) + 1, "::".join(item) or "-", operation
        elif token["kind"]:
            pending = token["name"], depth
        elif token["impl"]:
            # Elsewhere `impl` is a type, as in `-> impl Iterator`.
            before = code[:start].rstrip()[-7:]
            if pending is None and (not before or before[-1] in "{};]>()" or before.endswith("unsafe")
                                    or before.endswith("default")):
                pending = _impl_header(code, token.end())[0], depth
        elif text in "([":
            depth += 1
        elif text in ")]":
            depth -= 1
            if pending and pending[1] > depth:
                pending = None  # Only the arguments of a macro.
        elif text == ";":
            if pending and pending[1] == depth:
                pending = None  # A declaration without a body.
        elif text == "{":
            opens_item = pending is not None and pending[1] == depth
            scopes.append(pending[0] if opens_item else None)
            if opens_item:
                pending = None
        elif scopes:
            scopes.pop()


def enumerate_sites():
    """Yield (crate, relpath, lineno, name, text) for every first-party unsafe site."""
    for dirpath, _dirs, files in os.walk(SCAN_ROOT):
        for name in files:
            if not name.endswith(".rs"):
                continue
            path = os.path.join(dirpath, name)
            with open(path, encoding="utf-8", errors="replace") as fh:
                source = fh.read()
            if "unsafe" not in source:
                continue
            rel = os.path.relpath(path, REPO_ROOT)
            crate = rel.split(os.sep)[1]  # crates/<crate>/...
            lines = source.split("\n")
            seen = {}
            for lineno, item, operation in sites_in(source):
                site = f"{item} {operation}"
                seen[site] = seen.get(site, 0) + 1
                if seen[site] > 1:
                    site += f" #{seen[site]}"
                yield crate, rel, lineno, site, lines[lineno - 1].strip()


def per_crate_counts():
    counts = {}
    for crate, *_ in enumerate_sites():
        counts[crate] = counts.get(crate, 0) + 1
    return counts


def cmd_list():
    n = 0
    for crate, rel, ln, site, _txt in sorted(enumerate_sites()):
        print(f"{rel}:{ln}: `{os.path.relpath(rel, os.path.join('crates', crate))} {site}`")
        n += 1
    print(f"\nTOTAL={n}", file=sys.stderr)
    return 0


def cmd_seed(path):
    counts = per_crate_counts()
    doc = {
        "_comment": [
            "sq-toze.6 / cert gap GX-5 — UNSAFE-COUNT RATCHET snapshot.",
            "One entry per first-party crate that contains `unsafe`, with the count of",
            "unsafe sites (block / fn / impl / trait / extern) the crate currently holds.",
            "scripts/unsafe-gate.py --check FAILS CI when a crate's live count RISES above",
            "its count here without re-seeding. Every counted site MUST have a row in",
            "compliance/memsafety/unsafe-register.md and a `// SAFETY:` comment in source.",
            "Re-seed (scripts/unsafe-gate.py --seed) ONLY alongside a reviewed register",
            "update — the diff to this file is the review hook. Smaller is always allowed.",
        ],
        "total": sum(counts.values()),
        "crates": dict(sorted(counts.items())),
    }
    ratchet.write(path, doc)
    print(f"seeded {path}: total={doc['total']} across {len(counts)} crate(s)")
    for c, n in doc["crates"].items():
        print(f"  {c}: {n}")
    return 0


def cmd_check(path):
    if not os.path.exists(path):
        ratchet.error(f"unsafe snapshot not found: {path} (run --seed)", file=sys.stderr)
        return 2
    snap = ratchet.load(path).get("crates", {})
    live = per_crate_counts()
    regressed = []
    below = []
    # The scan is sparse. A missing crate has no remaining unsafe sites.
    crates = sorted(set(snap) | set(live))
    print(f"{'crate':24} {'snapshot':>9} {'live':>6}")
    for c in crates:
        s = snap.get(c)
        v = live.get(c, 0)
        s_disp = "—" if s is None else str(s)
        flag = ""
        if s is None and v > 0:
            regressed.append(f"{c}: not in snapshot but has {v} unsafe site(s) — re-seed + register them")
            flag = "  NEW (FAIL)"
        elif s is not None and ratchet.CEILING.regressed(v, s):
            regressed.append(f"{c}: {v} unsafe site(s) > snapshot {s} (+{v - s}) — add register rows + re-seed")
            flag = "  RISE (FAIL)"
        elif s is not None and ratchet.CEILING.improved(v, s):
            below.append(f"{c}: {v} < snapshot {s} (re-seed to tighten)")
            flag = "  below"
        print(f"{c:24} {s_disp:>9} {v:>6}{flag}")
    print(f"\nlive total = {sum(live.values())}, snapshot total = {sum(snap.values())}")
    for b in below:
        print(f"note: {b}")
    if regressed:
        print(file=sys.stderr)
        ratchet.error("unsafe-count ratchet REGRESSED:", file=sys.stderr)
        for r in regressed:
            print(f"  - {r}", file=sys.stderr)
        print(
            "\nAdd a row per new `unsafe` site to compliance/memsafety/unsafe-register.md\n"
            "with a `// SAFETY:` comment in source, then run: scripts/unsafe-gate.py --seed",
            file=sys.stderr,
        )
        return 1
    print("\nunsafe-count ratchet: PASS (no crate rose above its snapshot).")
    return 0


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


def register_mismatches(source, sites):
    """Compare Site table cells to the SAME census used by --list.

    Paths beginning with crates/ are repository-relative; all others are relative to
    the crate named by the enclosing Markdown heading. Row numbers in diagnostics refer
    to the register, not to the Rust source. Return ALL problems, including uncovered
    live sites even when other cells are malformed or stale.
    """
    live = {(rel, site): f"line {ln}: {txt}" for _crate, rel, ln, site, txt in sites}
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
        key = path, site
        rows.setdefault(key, []).append(row_number)
        if key not in live:
            problems.append(f"register row {row_number}: no live unsafe site {path} {site}")
    for (path, site), row_numbers in sorted(rows.items()):
        if len(row_numbers) > 1:
            labels = ", ".join(map(str, row_numbers))
            problems.append(f"duplicate register rows {labels} name {path} {site}")
    for (path, site), where in sorted(live.items()):
        if (path, site) not in rows:
            problems.append(f"live unsafe site has no register row: {path} {site} ({where})")
    return problems


def cmd_verify_register(path):
    try:
        with open(path, encoding="utf-8") as fh:
            source = fh.read()
    except (OSError, UnicodeError) as error:
        ratchet.error(f"cannot read unsafe register {path}: {error}", file=sys.stderr)
        return 2
    sites = list(enumerate_sites())
    problems = register_mismatches(source, sites)
    if problems:
        ratchet.error(f"unsafe-register: {len(problems)} mismatch(es) in {path}:", file=sys.stderr)
        for problem in problems:
            print(f"  - {problem}", file=sys.stderr)
        return 1
    print(f"unsafe-register: PASS ({len(sites)} live sites each have exactly one register row).")
    return 0


def source_cases(block):
    """(label, text to replace, replacement, diagnostics) for edits to the fixture crate."""
    site = "crates/sparq-fixture/src/lib.rs"
    return [
        ("lines-inserted-above", "// unsafe {}\n", "// unsafe {}\n\nfn new() {\n    safe();\n}\n" * 3, []),
        ("site-moved-to-another-function", block, "fn sample() {}\nfn other() {\n    unsafe {}\n}\n",
         [f"no live unsafe site {site} sample block", f"no register row: {site} other block"]),
        ("first-call-changed", block, block.replace("unsafe {}", "unsafe { read(p) }"),
         [f"no live unsafe site {site} sample block", f"no register row: {site} sample read"]),
        ("second-site-with-the-same-name", block, block.replace("unsafe {}", "unsafe {}\n    unsafe {}"),
         [f"no register row: {site} sample block #2"]),
        ("site-removed", block, "fn sample() {}\n", [f"no live unsafe site {site} sample block"]),
        ("site-replaced-at-the-same-count", "unsafe impl Send for Marker {}", "unsafe fn free() {}",
         [f"no live unsafe site {site} Marker impl:Send", f"no register row: {site} free fn"]),
    ]


# (label, Rust source, the item and operation of each site in order)
NAMING_CASES = [
    ("comments-and-literals",
     """/* unsafe { a() } /* unsafe { b() } */ unsafe { c() } */
     fn f<'a>(x: &'a str) { let q = '"'; let e = '\\''; let u = '\\u{7b}'; let b = b'{';
       let s = "} \\" unsafe { d() }"; let r = r#"" unsafe { e() } "#; let n = br"\\";
       unsafe { /* g() */ h("i()") } }""", ["f h"]),
    ("same-method-in-two-impls",
     """impl A { fn get(&self) { unsafe { x() } } }
     impl<T: Fn(u8) -> u8> Tr<u8> for m::B<T> where T: Copy { fn get(&self) { unsafe { x() } } }""",
     ["A::get x", "B::get x"]),
    ("modules-traits-and-nesting",
     """mod m { trait Tr { fn no_body(&self); unsafe fn g(); fn d() { fn inner() { unsafe { x() } }
       unsafe { y() } } } } unsafe { z() }""",
     ["m::Tr::g fn", "m::Tr::d::inner x", "m::Tr::d y", "- z"]),
    ("impl-as-a-type-is-not-an-item",
     """fn f(a: impl Fn(u8)) -> impl Iterator<Item = u8> { unsafe { x() } }
     const N: [u8; 2] = [0; 2]; fn g(a: [u8; { N }]) -> [u8; 4] { unsafe { y() } }""", ["f x", "g y"]),
    ("operations",
     """fn f() { unsafe { let v = if (a) { Some(*p) } else { None }; core::arch::asm!("x()"); g() };
       unsafe { p.cast::<Vec<u8>>().read() }; unsafe { *p }; unsafe {
         NAME } }
     unsafe extern "C" fn g() {} type P = unsafe fn(u8); type Q = unsafe extern "C" fn();
     unsafe impl<T> GlobalAlloc for W<T> { unsafe fn alloc() {} }
     unsafe impl Tr<fn() -> u8> for W {}""",
     ["f asm!", "f cast", "f block", "f block", "g fn", "- fn-pointer", "- fn-pointer",
      "W impl:GlobalAlloc", "W::alloc fn", "W impl:Tr"]),
    ("macros",
     """foo!(fn bar); impl A { fn f() { unsafe { x() } } } macro_rules! m { ($($t:ty)*) => {
       $(impl Tr for $t { unsafe fn $name() { unsafe { y() } } })* } }""",
     ["A::f x", "$t::$name fn", "$t::$name y"]),
    ("constants-as-generic-arguments",
     """fn g() -> A<{ N }, { M }> { unsafe { x() } } impl B<{ N }> for C<1, { N }> {
       fn h<T>() where T: Copy, { unsafe { y() } } }""", ["g x", "C::h y"]),
    ("types-in-a-block",
     """fn f() { unsafe { transmute::<*const (), fn(u8) -> u8>(p) };
       unsafe { let g: extern "C" fn(u8) = *p; g(1) } }""", ["f transmute", "f g"]),
    ("other-words", "#![deny(unsafe_code)] fn not_unsafe() { r#unsafe(); }", []),
]


def self_test():
    """Build-free fixtures exercise the CLI, then check the real register too."""
    import tempfile
    import textwrap
    from unittest.mock import patch

    header = "| Site | Kind | Invariant relied on | Why sound / how bounded |\n|---|---|---|---|\n"
    fn_row = "| `src/lib.rs allocate fn` | unsafe fn | fixture | fixture |\n"
    impl_row = "| `src/lib.rs Marker impl:Send` | unsafe impl | fixture | fixture |\n"
    block_row = "| `crates/sparq-fixture/src/lib.rs sample block` (`optional`) | block | fixture | fixture |\n"
    baseline = (
        "### `sparq-fixture` — fixture sites\n\n" + header + fn_row + impl_row
        + "\nA second table in the same crate.\n\n" + header + block_row
        + "\n### `sparq-other` — fixture sites\n\n" + header
        + "| `src/lib.rs Contract trait` | unsafe trait | fixture | fixture |\n"
        + '| `crates/sparq-other/src/lib.rs - extern` | unsafe extern | fixture | fixture |\n'
    )
    # Markdown allows the outer pipes to be omitted independently on each row.
    # A heading ends the table even if the heading itself contains a pipe.
    plain_header = "Site | Kind | Invariant relied on | Why sound / how bounded\n"
    plain_row = "`src/lib.rs sample block` (`approx-ann`) | block | fixture | fixture\n"
    plain_table = plain_header + ":---|---:|:---:|---\n" + plain_row
    notes = (
        "### Notes | examples\n"
        "Kind | Example\n---|---\nblock | `unsafe {}`\n"
    )
    example = "### `sparq-other`\n\n" + plain_table.replace("sample", "gone")
    fenced_example = "````md\n```\n" + example + "`````\n"
    passed = "PASS (5 live sites each have exactly one register row)"
    missing_block = "live unsafe site has no register row: crates/sparq-fixture/src/lib.rs sample block (line 6:"

    def with_table(table):
        return baseline.replace(header + block_row, table)

    def missing_table(label, table):
        return label, with_table(table), 1, [missing_block], 1

    # Each case asserts the exit status AND its diagnostic(s), so an unrelated
    # failure cannot masquerade as detection. The mixed case pins full reporting.
    cases = [
        ("valid/crate-relative-root-relative-and-suffix", baseline, 0, [passed], 0),
        ("valid/no-outer-pipes", with_table(plain_table + notes), 0, [passed], 0),
        ("valid/fenced-example", with_table(fenced_example + plain_table), 0, [passed], 0),
        ("valid/commented-example", with_table("<!--\n" + example + "-->\n" + plain_table),
         0, [passed], 0),
        ("stale-after-comment", "<!--\n" + header + block_row + "-->\n" + header
         + block_row.replace("sample", "gone") + "\n" + baseline, 1,
         ["register row 8: no live unsafe site crates/sparq-fixture/src/lib.rs gone block"], 1),
        # Leave a blank line so the paragraph rule alone cannot hide these tables.
        missing_table("commented-table", "<!--\n\n" + plain_table + "-->\n"),
        missing_table("fenced-table", "~~~md\n\n" + plain_table + "~~~\n"),
        missing_table("wrong-fence-marker", "```md\n~~~\n\n" + header + block_row + "```\n"),
        missing_table("fence-with-info", "```md\n```text\n\n" + plain_table + "```\n"),
        missing_table("indented-code", textwrap.indent(plain_table, "    ")),
        missing_table("paragraph", "Example without a blank line\n" + plain_table),
        missing_table("missing-delimiter", plain_header + plain_row),
        missing_table("interrupted-header", plain_header + "<!-- a | b -->\n---|---|---|---\n" + plain_row),
        missing_table("short-delimiter", plain_header + "---|---|---\n" + plain_row),
        missing_table("long-delimiter", header.replace("|---|", "|---|---|", 1) + block_row),
        missing_table("invalid-delimiter", plain_header + "---|---|x|---\n" + plain_row),
        ("stale-unbordered-row", baseline + "`src/lib.rs gone block` (`approx-ann`) | block | old | old\n", 1,
         ["no live unsafe site crates/sparq-other/src/lib.rs gone block"], 1),
        ("two-locations-in-cell", baseline.replace("(`optional`)", "(`optional`) `src/lib.rs gone block`"), 1,
         ["malformed Site cell", "`src/lib.rs gone block`", missing_block], 2),
        ("stale-site", baseline.replace("allocate fn`", "gone fn`"), 1,
         ["no live unsafe site crates/sparq-fixture/src/lib.rs gone fn",
          "live unsafe site has no register row: crates/sparq-fixture/src/lib.rs allocate fn (line 3:"], 2),
        ("missing-row", baseline.replace(impl_row, ""), 1,
         ["live unsafe site has no register row: crates/sparq-fixture/src/lib.rs Marker impl:Send (line 4:"], 1),
        ("duplicate-row", baseline.replace(block_row, block_row + block_row), 1,
         ["duplicate register rows", "name crates/sparq-fixture/src/lib.rs sample block"], 1),
        ("all-mismatches", baseline.replace("allocate fn`", "gone fn`")
         .replace(impl_row, "").replace(block_row, block_row + block_row), 1,
         ["no live unsafe site crates/sparq-fixture/src/lib.rs gone fn",
          "live unsafe site has no register row: crates/sparq-fixture/src/lib.rs allocate fn (line 3:",
          "live unsafe site has no register row: crates/sparq-fixture/src/lib.rs Marker impl:Send (line 4:",
          "duplicate register rows"], 4),
        ("malformed-cell", baseline.replace("`src/lib.rs allocate fn`", "`src/lib.rs:3`"), 1,
         ["malformed Site cell", "live unsafe site has no register row:"], 2),
        ("missing-crate-heading", baseline.replace("### `sparq-fixture`", "### Fixture"), 1,
         ["crate-relative cell has no crate heading", "live unsafe site has no register row:"], 4),
        ("missing-file", baseline.replace("src/lib.rs allocate", "src/gone.rs allocate"), 1,
         ["no live unsafe site crates/sparq-fixture/src/gone.rs allocate fn"], 2),
        ("wrong-operation", baseline.replace("Marker impl:Send", "Marker impl:Sync"), 1,
         ["no live unsafe site crates/sparq-fixture/src/lib.rs Marker impl:Sync"], 2),
        ("empty-register", "", 1, ["live unsafe site has no register row:"], 5),
        ("unreadable-register", None, 2, ["cannot read unsafe register"], 0),
    ]
    failures = 0
    with tempfile.TemporaryDirectory(prefix="unsafe-register-test-") as root:
        for crate, contents in (
            ("sparq-fixture", '// unsafe {}\nconst TEXT: &str = "unsafe {}";\n'
             'unsafe fn allocate() {}\nunsafe impl Send for Marker {}\nfn sample() {\n    unsafe {}\n}\n'),
            ("sparq-other", 'unsafe trait Contract {}\nunsafe extern "C" {}\n'),
        ):
            directory = os.path.join(root, "crates", crate, "src")
            os.makedirs(directory)
            with open(os.path.join(directory, "lib.rs"), "w", encoding="utf-8") as fh:
                fh.write(contents)
        register = os.path.join(root, "register.md")
        # Only scan the synthetic tree while driving the real CLI; restore both
        # roots before the final case reads the repository's actual census.
        with patch.dict(globals(), REPO_ROOT=root, SCAN_ROOT=os.path.join(root, "crates")):
            for label, source, expected, messages, problem_count in cases:
                if source is None:
                    os.remove(register)
                else:
                    with open(register, "w", encoding="utf-8") as fh:
                        fh.write(source)
                rc, diagnostic = ratchet.capture(main, ["unsafe-gate.py", "--verify-register", register])
                ok = (rc == expected and all(message in diagnostic for message in messages)
                      and diagnostic.count("  - ") == problem_count)
                print(f"[self-test] {'OK' if ok else 'FAIL'} {label} (exit {rc}, expected {expected})")
                if not ok:
                    failures += 1
                    print(diagnostic)
            # Pin the handler itself as well as its CLI dispatch. This direct
            # negative assertion must fail if cmd_verify_register stops checking.
            with open(register, "w", encoding="utf-8") as fh:
                fh.write(baseline.replace("allocate fn`", "gone fn`"))
            rc, diagnostic = ratchet.capture(cmd_verify_register, register)
            ok = (rc == 1 and "no live unsafe site crates/sparq-fixture/src/lib.rs gone fn"
                  in diagnostic and diagnostic.count("  - ") == 2)
            print(f"[self-test] {'OK' if ok else 'FAIL'} direct-verifier-stale-site")
            if not ok:
                failures += 1
                print(diagnostic)
            # The same register against edited sources.
            library = os.path.join(root, "crates", "sparq-fixture", "src", "lib.rs")
            block = "fn sample() {\n    unsafe {}\n}\n"
            for label, before, after, expected in source_cases(block):
                with open(library, encoding="utf-8") as fh:
                    original = fh.read()
                with open(library, "w", encoding="utf-8") as fh:
                    fh.write(original.replace(before, after))
                with open(register, "w", encoding="utf-8") as fh:
                    fh.write(baseline)
                rc, diagnostic = ratchet.capture(cmd_verify_register, register)
                with open(library, "w", encoding="utf-8") as fh:
                    fh.write(original)
                ok = before in original and rc == bool(expected) and all(
                    message in diagnostic for message in expected)
                print(f"[self-test] {'OK' if ok else 'FAIL'} source/{label}")
                if not ok:
                    failures += 1
                    print(diagnostic)
    for label, source, expected in NAMING_CASES:
        found = [f"{item} {operation}" for _line, item, operation in sites_in(source)]
        ok = found == expected
        print(f"[self-test] {'OK' if ok else 'FAIL'} naming/{label}")
        if not ok:
            failures += 1
            print(f"  expected {expected}\n  found    {found}")
    # No expected-failure exception or crate allow-list: this must go green when
    # the real register is reconciled, and red on any subsequent source drift.
    rc = main(["unsafe-gate.py", "--verify-register"])
    print(f"[self-test] {'OK' if rc == 0 else 'FAIL'} real-register (expected PASS)")
    if rc != 0:
        failures += 1
    total = len(cases) + len(source_cases("")) + len(NAMING_CASES) + 2
    print(f"[self-test] {'FAIL' if failures else 'PASS'}: {total} cases, {failures} failed")
    return 1 if failures else 0


def main(argv):
    modes = ("--check", "--seed", "--list", "--verify-register", "--self-test")
    if (len(argv) < 2 or argv[1] not in modes or len(argv) > 3
            or (argv[1] in ("--list", "--self-test") and len(argv) != 2)):
        print("usage: unsafe-gate.py {--check|--seed} [snapshot.json] | --list | "
              "--verify-register [register.md] | --self-test", file=sys.stderr)
        return 2
    mode = argv[1]
    if mode == "--self-test":
        return self_test()
    if mode == "--list":
        return cmd_list()
    if mode == "--verify-register":
        return cmd_verify_register(argv[2] if len(argv) > 2 else DEFAULT_REGISTER)
    path = argv[2] if len(argv) > 2 else DEFAULT_SNAPSHOT
    return cmd_seed(path) if mode == "--seed" else cmd_check(path)


if __name__ == "__main__":
    sys.exit(main(sys.argv))
