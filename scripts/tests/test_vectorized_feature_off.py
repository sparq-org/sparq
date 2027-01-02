#!/usr/bin/env python3
"""
sq-pntvh.8 / sq-v3nel: standalone test suite for
check-vectorized-feature-off.py.

Covers leg1 (feature-resolution guard), leg2 (poisoned build, run with the real cargo on a
small workspace) and leg3 (cfg audit). Needs cargo; otherwise stdlib only.
scripts/tests/test_pr_trigger_policy.py pins the workflow that runs it.

Usage:
    python3 scripts/tests/test_vectorized_feature_off.py
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
from unittest import mock

# Locate the script under test relative to this test file.
_SCRIPT_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
_SCRIPT_PATH = os.path.join(_SCRIPT_DIR, "check-vectorized-feature-off.py")

# Import the module by file path (name has hyphens, so importlib.util is required).
import importlib.util as _ilu  # noqa: E402

_spec = _ilu.spec_from_file_location("check_vectorized_feature_off", _SCRIPT_PATH)
_check = _ilu.module_from_spec(_spec)  # type: ignore[arg-type]
_spec.loader.exec_module(_check)  # type: ignore[union-attr]


def _leg1_on_dict(meta: dict) -> int:
    """Run check_leg1 on an in-memory dict via a temp file."""
    with tempfile.NamedTemporaryFile(mode="w", suffix=".json", delete=False) as tmp:
        json.dump(meta, tmp)
        tmp_path = tmp.name
    try:
        return _check.check_leg1(tmp_path)
    finally:
        os.unlink(tmp_path)


# ---------------------------------------------------------------------------
# Leg 1 tests (unchanged behaviour)
# ---------------------------------------------------------------------------

def test_leg1_guard_rejects_vectorized_in_resolve() -> bool:
    bad_meta = {
        "packages": [
            {"name": "sparq-engine", "features": {"default": [], "vectorized": []}}
        ],
        "resolve": {
            "nodes": [
                {
                    "id": "sparq-engine 0.1.0 (path+file:///repo/crates/sparq-engine)",
                    "features": ["vectorized"],
                }
            ]
        },
    }
    rc = _leg1_on_dict(bad_meta)
    if rc != 0:
        print("  PASS — leg1 guard correctly rejected 'vectorized' in sparq-engine resolved node")
        return True
    print("  FAIL — leg1 guard did NOT reject 'vectorized'; the guard is broken")
    return False


def test_leg1_guard_rejects_vectorized_in_default_features() -> bool:
    bad_meta = {
        "packages": [
            {"name": "sparq-engine", "features": {"default": ["vectorized"], "vectorized": []}}
        ],
        "resolve": {
            "nodes": [
                {
                    "id": "sparq-engine 0.1.0 (path+file:///repo/crates/sparq-engine)",
                    "features": [],
                }
            ]
        },
    }
    rc = _leg1_on_dict(bad_meta)
    if rc != 0:
        print("  PASS — leg1 guard correctly rejected 'vectorized' in sparq-engine default features")
        return True
    print("  FAIL — leg1 guard did NOT reject 'vectorized' in default features; the guard is broken")
    return False


def test_leg1_accepts_clean_metadata() -> bool:
    clean_meta = {
        "packages": [
            {"name": "sparq-engine", "features": {"default": [], "vectorized": []}}
        ],
        "resolve": {
            "nodes": [
                {
                    "id": "sparq-engine 0.1.0 (path+file:///repo/crates/sparq-engine)",
                    "features": [],
                }
            ]
        },
    }
    rc = _leg1_on_dict(clean_meta)
    if rc == 0:
        print("  PASS — leg1 correctly accepted clean metadata (vectorized absent from defaults)")
        return True
    print("  FAIL — leg1 incorrectly rejected clean metadata; false positive")
    return False


# ---------------------------------------------------------------------------
# Leg 2: poisoned build
# ---------------------------------------------------------------------------

_SRC = "crates/sparq-engine/src"
_LIB, _REDUCE, _CHUNK = f"{_SRC}/lib.rs", f"{_SRC}/reduce.rs", f"{_SRC}/chunk.rs"
_GATE = '#[cfg(feature = "vectorized")]\n'
_PACKAGE = '[package]\nname = "{}"\nversion = "0.0.0"\nedition = "2021"\n'
_HEADER = _check._MARKER + "\n"
_PACK = "wasm-pack build ../crates/sparq-wasm --profile release-wasm"
_TREE = {
    "Cargo.toml": '[workspace]\nresolver = "2"\nmembers = ["crates/*"]\n'
                  '[profile.release-wasm]\ninherits = "release"\n',
    ".cargo/config.toml": "[build]\nrustflags = []\n",
    "js/package.json": json.dumps({"scripts": {
        "build": "npm run build:web && npm run build:lean && npm run build:node",
        "build:web": f"{_PACK} --target web --features shacl,regex --config npm.toml && npm run copy",
        "build:lean": f"{_PACK} --target web",
        "build:node": f"{_PACK} --target nodejs --out-dir node --features shacl,regex --config npm.toml"}}),
    "crates/sparq-wasm/npm.toml": "[profile.release-wasm]\nstrip = false\n",
    "crates/sparq-wasm/Cargo.toml": _PACKAGE.format("sparq-wasm") + (
        '[features]\ndefault = []\nshacl = []\nregex = ["sparq-engine/regex"]\n'
        '[dependencies]\nsparq-engine = { path = "../sparq-engine", default-features = false }\n'),
    "crates/sparq-wasm/src/lib.rs": "pub use sparq_engine::eval;\n",
    "crates/sparq-engine/Cargo.toml": _PACKAGE.format("sparq-engine") + (
        "[features]\ndefault = []\nregex = []\nvectorized = []\n"),
    _LIB: (f"#![allow(dead_code)]\npub mod plain;\n{_GATE}pub mod chunk;\n"
           f"{_GATE}pub(crate) mod reduce;\n"
           '#[cfg(all(test, feature = "vectorized"))]\nmod seam;\n'
           f"pub fn eval(x: u32) -> u32 {{\n    {_GATE}"
           "    if x > 1 {\n        return chunk::columnar() + reduce::sum();\n    }\n    x + 1\n}\n"),
    f"{_SRC}/plain.rs": "//! Ordinary code.\npub fn row() -> u32 { 3 }\n",
    _CHUNK: f"//! Kernels.\n//!\n{_HEADER}#![allow(unused)]\nmod inner;\n"
            "#[cfg(test)]\nmod tests;\npub fn columnar() -> u32 { inner::kernel() } // no newline at the end",
    f"{_SRC}/chunk/inner.rs": _HEADER + "pub fn kernel() -> u32 { 2 }\n",
    f"{_SRC}/chunk/tests.rs": "#[test]\nfn kernels() {}\n",
    _REDUCE: _HEADER + "pub fn sum() -> u32 { 1 }\n",
    f"{_SRC}/seam.rs": "#[test]\nfn same() {}\n",
}
# The fixture has no dependencies, so the host target does and no wasm std is needed.
_HOST_CHECK = [a for a in _check._CARGO_CHECK if a not in ("--target", "wasm32-unknown-unknown")]


def _write(root: str, files: dict[str, str]) -> str:
    for rel, content in files.items():
        full = os.path.join(root, rel)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w") as fh:
            fh.write(content)
    return root


def _edit(path: str, old: str, new: str, tree: dict[str, str] | None = None) -> dict[str, str]:
    """The fixture (or `tree`) with one replacement; the old text must be there once."""
    tree = dict(tree or _TREE)
    assert tree[path].count(old) == 1, (path, old)
    tree[path] = tree[path].replace(old, new)
    return tree


def _add(path: str, text: str) -> dict[str, str]:
    return {**_TREE, path: _TREE.get(path, "") + text}


def _leg2(tree: dict[str, str], **patches) -> tuple[int, set[str], str]:
    """check_leg2 on a tree: (exit code, files it says are in the default build, output)."""
    out = io.StringIO()
    env = {k: v for k, v in os.environ.items() if k not in ("CARGO_TARGET_DIR", "RUSTUP_TOOLCHAIN")}
    with (tempfile.TemporaryDirectory() as root, contextlib.redirect_stdout(out),
          mock.patch.dict(os.environ, env, clear=True),
          mock.patch.multiple(_check, **{"_CARGO_CHECK": _HOST_CHECK, **patches})):
        rc = _check.check_leg2(_write(root, tree))
    text = out.getvalue()
    leaked = {line[4:] for block in text.split("FAIL: vectorized code reached the default build:\n")[1:]
              for line in block.split("\n  Put whatever")[0].split("\n")}
    return rc, leaked, text


def _verdict(wrong: dict) -> bool:
    print(f"  {'FAIL' if wrong else 'PASS'}: wrong: {wrong}")
    return not wrong


def test_leg2_rejects_every_route_into_the_default_build() -> bool:
    """Each leak is red and names the file, however the file got there."""
    everything = {_CHUNK, _REDUCE, f"{_SRC}/chunk/inner.rs"}
    path = '#[path = "reduce.rs"]\npub mod always;\n'
    cases = {
        "second declaration without the gate": (
            _add(_LIB, '#[cfg(not(feature = "vectorized"))]\npub(crate) mod reduce;\n'), {_REDUCE}),
        "#[path] to a gated file": (_add(_LIB, path), {_REDUCE}),
        "#[path] to a child of a gated module": (
            _add(_LIB, '#[path = "chunk/inner.rs"]\npub mod always;\n'), {f"{_SRC}/chunk/inner.rs"}),
        "#[path] in the shipped profile only": (
            _add(_LIB, "#[cfg(not(debug_assertions))]\n" + path), {_REDUCE}),
        "#[path] in the full bundles only": (
            _add(_LIB, '#[cfg(feature = "regex")]\n' + path), {_REDUCE}),
        "#[path] in the lean bundle only": (
            _add(_LIB, '#[cfg(not(feature = "regex"))]\n' + path), {_REDUCE}),
        "#[path] from another crate": (
            _add("crates/sparq-wasm/src/lib.rs",
                 '#[path = "../../sparq-engine/src/reduce.rs"]\npub mod always;\n'), {_REDUCE}),
        "include!": (_add(_LIB, 'pub mod always { include!("reduce.rs"); }\n'), {_REDUCE}),
        "build script that sets the cfg": (
            _add("crates/sparq-engine/build.rs",
                 'fn main() { println!("cargo:rustc-cfg=feature=\\"vectorized\\""); }\n'), everything),
        "cfg passed by the cargo config": (
            _edit(".cargo/config.toml", "[]", "['--cfg', 'feature=\"vectorized\"']"), everything),
        "cfg passed by the config of the full bundles": (
            _add("crates/sparq-wasm/npm.toml",
                 "[build]\nrustflags = ['--cfg', 'feature=\"vectorized\"']\n"), everything),
        "feature in the node bundle only": (
            _edit("js/package.json", "--out-dir node --features ",
                  "--out-dir node --features sparq-engine/vectorized,"), everything),
        "feature on by default": (
            _edit("crates/sparq-wasm/Cargo.toml", "default = []", 'default = ["sparq-engine/vectorized"]'),
            everything),
        "one module gate removed": (
            _edit(_LIB, f"{_GATE}pub(crate) mod reduce;", "pub(crate) mod reduce;"), {_REDUCE}),
        "every gate removed": ({**_TREE, _LIB: _TREE[_LIB].replace(_GATE, "")}, everything),
    }
    wrong = {}
    for name, (tree, want) in cases.items():
        rc, leaked, _ = _leg2(tree)
        if rc != 1 or leaked != want:
            wrong[name] = (rc, leaked)
    return _verdict(wrong)


def test_leg2_rejects_a_default_build_that_does_not_compile() -> bool:
    """A gated block that loses its gate names a module that does not exist."""
    rc, leaked, text = _leg2(_edit(_LIB, f"    {_GATE}    if", "    if"))
    return _verdict({} if rc == 1 and not leaked and "does not compile" in text else {"got": (rc, text)})


def test_leg2_accepts_ordinary_and_gated_changes() -> bool:
    """Nothing is compared with an earlier commit, so no ordinary change can be red."""
    cases = {
        "the fixture": _TREE,
        "ordinary code": _edit(_LIB, "    x + 1", "\n\n    x + 2"),
        "ordinary module": {**_edit(_LIB, "pub mod plain;", "pub mod plain;\npub mod more;"),
                            f"{_SRC}/more.rs": "pub fn more() {}\n"},
        "gated code": _edit(_REDUCE, "{ 1 }", "{ 9 }"),
        "a gate over several lines": _edit(
            _LIB, f"{_GATE}pub mod chunk;", '#[cfg(\n    feature = "vectorized"\n)]\npub mod chunk;'),
        "a module for builds without the feature": {
            **_add(_LIB, '#[cfg(not(feature = "vectorized"))]\npub mod scalar_only;\n'),
            f"{_SRC}/scalar_only.rs":
                "//! The scalar path, used when the `vectorized` feature is off.\npub fn f() {}\n"},
        "a header that mentions the feature": _edit(
            _LIB, "#![allow", '//! See the `vectorized` feature (`feature = "vectorized"`).\n#![allow'),
        "a comment beside a `mod` in a string": _add(
            f"{_SRC}/plain.rs", '// `feature = "vectorized"` later\npub const S: &str = "\n  mod x;\n";\n'),
    }
    results = {name: _leg2(tree) for name, tree in cases.items()}
    return _verdict({k: v for k, v in results.items() if v[0] != 0})


def test_leg2_proves_that_the_poison_works() -> bool:
    """A green default build counts only when the build with the feature on stops at the poison."""
    wrong = {}
    orphan = {**_TREE, f"{_SRC}/orphan.rs": _HEADER}
    for name, (tree, feature, missed) in {
            "the feature is not turned on": (_TREE, "sparq-engine/regex", _REDUCE),
            "the build stops for another reason": (_TREE, "sparq-engine/nope", _REDUCE),
            "a file is not compiled at all": (orphan, "sparq-engine/vectorized", "orphan.rs")}.items():
        rc, leaked, text = _leg2(tree, _FEATURE_ON=("crates/sparq-wasm", ["--features", feature]))
        verdict = text.rsplit("the poison does not work", 1)
        if rc != 1 or leaked or len(verdict) != 2 or missed not in verdict[1]:
            wrong[name] = (rc, text)
    return _verdict(wrong)


def test_leg2_fails_when_the_files_cannot_be_listed() -> bool:
    """An empty or incomplete list of files is red before anything is built."""
    lacks = "lacks the marker"
    cases = {
        "a multiline inner gate": (
            _edit(f"{_SRC}/plain.rs", "//! Ordinary code.\n", '#![cfg(\n  feature = "vectorized"\n)]\n'), lacks),
        "a split feature condition": (
            _add(f"{_SRC}/plain.rs", '#[cfg(feature =\n "vectorized")]\nmod missing;\n'), "cannot be found"),
        "nothing to poison": ({"crates/a/src/lib.rs": "pub fn f() {}\n"}, "nothing to look for"),
        "a gated file": (_edit(_REDUCE, _HEADER, "//! Uses the `vectorized` feature.\n"),
                         f"{_REDUCE}: belongs to the feature"),
        "a child of a marked file": (_edit(f"{_SRC}/chunk/inner.rs", _HEADER, ""), "inner.rs: belongs"),
        "a file that gates itself": (
            _edit(f"{_SRC}/plain.rs", "//! Ordinary code.\n", '#![cfg(feature = "vectorized")]\n'), lacks),
        "a gate that only some builds have": (
            _edit(_LIB, f"{_GATE}pub(crate) mod reduce;",
                  '#[cfg_attr(unix, cfg(feature = "vectorized"))]\npub(crate) mod reduce;'),
            "a gate inside `cfg_attr`"),
        "an include in a marked file": (
            _add(_REDUCE, 'include!("more.rs");\n'), "`include!` cannot be read"),
        "a gated module has no file": (
            {k: v for k, v in _TREE.items() if k != _REDUCE}, "module `reduce` cannot be found"),
        "a gate with a block comment": (
            _edit(_LIB, f"{_GATE}pub mod chunk;",
                  '#[cfg( /* why */\n    feature = "vectorized"\n)]\npub mod chunk;'),
            "module `chunk` cannot be found"),
        "a module inside a gated block": (
            _add(_LIB, f"{_GATE}mod block {{\n    mod deep;\n}}\n"), "may belong to the feature"),
    }
    wrong = {}
    for name, (tree, message) in cases.items():
        rc, _, text = _leg2(tree, _CARGO_CHECK=["false"])
        if rc != 1 or message not in text or "poisoned" in text:
            wrong[name] = (rc, text)
    return _verdict(wrong)


def test_leg2_feature_on_must_fail() -> bool:
    def compile_bundle(tree, crate, args):
        hits = set(_check.vectorized_files(tree)[0]) if (crate, args) == _check._FEATURE_ON else set()
        return 0, hits, ""

    rc, _, _ = _leg2(_TREE, _compile_bundle=compile_bundle)
    return _verdict({} if rc == 1 else {"unexpected success": rc})


def test_leg2_reads_test_only_cfgs() -> bool:
    """Only a cfg that cannot hold outside tests or proofs excuses a file from the marker."""
    cases = {
        'all(test, feature = "vectorized")': True,
        'all(kani, feature = "vectorized")': True,
        'any(all(test, feature = "vectorized"), kani)': True,
        'any(test, feature = "vectorized")': False,
        'all(not(test), feature = "vectorized")': False,
        'feature = "vectorized"': False,
        'all(test': False,
    }
    return _verdict({p: want for p, want in cases.items()
                     if _check._cfg_requires_test(_check._parse_cfg(p)) != want})


def test_leg2_reads_the_bundles_from_package_json() -> bool:
    """Every bundle once, with cargo's own flags; a command it cannot read is an error."""
    def bundles(*scripts):
        with tempfile.TemporaryDirectory() as root:
            _write(root, {"js/package.json": json.dumps({"scripts": dict(enumerate(scripts))})})
            try:
                return _check._bundles(root)
            except ValueError:
                return "error"

    a = "wasm-pack build ../crates/a --target web"
    wrong = {
        "bundles": bundles(f"{a} --features x --config n.toml && npm run y",
                           "wasm-pack build ../crates/a --target nodejs --features x --config n.toml",
                           f"npm ci && {a}")
        != [("crates/a", ["--features", "x", "--config", "n.toml"]), ("crates/a", [])],
        **{script: bundles(a, script) != "error" for script in (
            f"{a} --release", f"{a} --release --features x", f"{a} --dev yes", f"X=1 {a}",
            f"{a} --features=x")},
        "no bundle": bundles("tsc") != "error",
    }
    return _verdict({k: v for k, v in wrong.items() if v})


def test_leg2_checks_the_wasm_bundles_of_this_repo() -> bool:
    root = os.path.dirname(_SCRIPT_DIR)
    files, problems = _check.vectorized_files(root)
    bundles = _check._bundles(root)
    wrong = {
        "problems": problems,
        "files": set(files) ^ {f"{_SRC}/{f}.rs" for f in (
            "chunk", "chunk_select", "reduce", "vec_dispatch")},
        "command": _check._CARGO_CHECK != [
            "cargo", "check", "--lib", "--target", "wasm32-unknown-unknown"],
        "crates": {f"crates/sparq-{c}wasm" for c in ("", "reason-", "rsp-", "text-")}
        - {crate for crate, _ in bundles},
        "profile": [b for b in bundles if b[1][:2] != ["--profile", "release-wasm"]],
    }
    return _verdict({k: v for k, v in wrong.items() if v})


def test_leg2_command_line_reports_the_verdict() -> bool:
    """What the workflow calls: `--leg2` fails on a tree with nothing to poison."""
    with tempfile.TemporaryDirectory() as root:
        _write(root, {"crates/a/src/lib.rs": "pub fn f() {}\n"})
        done = subprocess.run([sys.executable, _SCRIPT_PATH, "--leg2"], cwd=root,
                              capture_output=True, text=True)
    return _verdict({} if done.returncode == 1 and "[leg2] FAIL" in done.stdout else {"got": done})


# ---------------------------------------------------------------------------
# Leg 3: cfg audit
# ---------------------------------------------------------------------------

def test_leg3_ungated_child_rejected() -> bool:
    """An ungated vectorized reference in an exec/ child module must fail leg 3."""
    if _check._leg3_on_tree(_check._LEG3_TREE_UNGATED_CHILD) != 0:
        print("  PASS — ungated reference in exec/child.rs rejected")
        return True
    print("  FAIL — exec child modules are not audited")
    return False


def test_leg3_unscanned_child_rejected() -> bool:
    """exec.rs declaring a child module outside the scanned set must fail leg 3."""
    if _check._leg3_on_tree(_check._LEG3_TREE_UNSCANNED_CHILD) != 0:
        print("  PASS — #[path] child outside the scanned set rejected")
        return True
    print("  FAIL — unscanned child module accepted")
    return False


def test_leg3_gated_tree_accepted() -> bool:
    """Item-level and module-level `vectorized` gates both satisfy leg 3."""
    if _check._leg3_on_tree(_check._LEG3_TREE_OK) == 0:
        print("  PASS — gated references accepted")
        return True
    print("  FAIL — gated references rejected")
    return False


def _all_rc(trees, want_fail: bool) -> list[int]:
    """Indices of trees whose leg-3 result is NOT the wanted one."""
    return [i for i, t in enumerate(trees)
            if (_check._leg3_on_tree(t) != 0) != want_fail]


def test_leg3_same_line_path_attr_resolved() -> bool:
    """`#[path]` on the same line as `mod` (several spellings) is resolved, not skipped."""
    bad = _all_rc(_check._LEG3_TREES_SAME_LINE_ATTR, want_fail=True)
    if not bad:
        print("  PASS — every same-line #[path] spelling rejected as an unscanned child")
        return True
    print(f"  FAIL — same-line #[path] spellings {bad} skipped")
    return False


def test_leg3_non_gating_cfg_rejected() -> bool:
    """not(...), any(...) and other-feature cfgs never count as a vectorized gate."""
    bad = _all_rc(_check._LEG3_TREES_NON_GATING_CFG, want_fail=True)
    if not bad:
        print("  PASS — non-gating cfgs do not gate the module")
        return True
    print(f"  FAIL — non-gating cfgs {bad} accepted as gates")
    return False


def test_leg3_unresolvable_mod_rejected() -> bool:
    """A `mod x;` whose file does not exist fails closed."""
    if _check._leg3_on_tree(_check._LEG3_TREE_UNRESOLVABLE) != 0:
        print("  PASS — unresolvable child module rejected")
        return True
    print("  FAIL — unresolvable child module accepted")
    return False


def test_leg3_gating_cfg_spellings_accepted() -> bool:
    """cfgs that require vectorized are accepted with any whitespace / nesting."""
    bad = _all_rc(_check._LEG3_TREES_GATING_CFG, want_fail=False)
    if not bad:
        print("  PASS — gating cfg spellings accepted")
        return True
    print(f"  FAIL — gating cfg spellings {bad} rejected")
    return False


def test_leg3_cfg_parser() -> bool:
    """Direct checks of the cfg predicate parser."""
    req = _check._cfg_requires_vectorized
    parse = _check._parse_cfg
    cases = [
        ('feature = "vectorized"', True),
        ('all( test ,feature="vectorized" )', True),
        ('any(feature = "vectorized", all(feature = "vectorized", test))', True),
        ('not (feature = "vectorized")', False),
        ('all(not (feature = "vectorized"))', False),
        ('not(not(feature = "vectorized"))', False),
        ('any(feature = "vectorized", test)', False),
        ('any()', False),
        ('feature = "vectorized-lite"', False),
        ('all(feature = "vectorized"', False),
        ('feature = vectorized', False),
    ]
    bad = [p for p, want in cases if req(parse(p)) != want]
    if not bad:
        print(f"  PASS — {len(cases)} cfg predicates classified correctly")
        return True
    print(f"  FAIL — misclassified: {bad}")
    return False


def test_leg3_reference_scope() -> bool:
    lines = [
        '#[cfg(all( // only here\n', '    feature = "vectorized", test))]\n',
        'fn guarded() {\n', '    let _: DataChunk;\n', '}\n',
        'fn ordinary() { let _: DataChunk; }\n',
    ]
    hits = list(_check._guarded_references(lines, _check._CHUNK_IMPORT_PATTERN))
    return _verdict({} if hits == [(4, True), (6, False)] else {"references": hits})


def test_leg3_cfg_attr_path_rejected() -> bool:
    """cfg_attr(..., path = ...) on a mod declaration fails as unsupported."""
    bad = _all_rc(_check._LEG3_TREES_CFG_ATTR_PATH, want_fail=True)
    if not bad:
        print("  PASS — every cfg_attr(path) spelling rejected")
        return True
    print(f"  FAIL — cfg_attr(path) spellings {bad} accepted")
    return False


def test_leg3_cfg_attr_without_path_accepted() -> bool:
    """cfg_attr without a path argument does not trip the audit."""
    bad = _all_rc(_check._LEG3_TREES_CFG_ATTR_OK, want_fail=False)
    if not bad:
        print("  PASS — path-free cfg_attr accepted")
        return True
    print(f"  FAIL — path-free cfg_attr {bad} rejected")
    return False


def test_leg3_mixed_declarations_not_gated() -> bool:
    """A file declared both gated and ungated (and its descendants) is not gated."""
    bad = _all_rc(_check._LEG3_TREES_MIXED_DECLS, want_fail=True)
    if not bad:
        print("  PASS — mixed declarations leave the file and its descendants ungated")
        return True
    print(f"  FAIL — mixed declarations {bad} exempted the file")
    return False


def test_leg3_all_declarations_gated_accepted() -> bool:
    """A file whose every declaration is gated (directly or via its parent) is gated."""
    bad = _all_rc(_check._LEG3_TREES_ALL_DECLS_GATED, want_fail=False)
    if not bad:
        print("  PASS — all-gated declarations accepted")
        return True
    print(f"  FAIL — all-gated declarations {bad} rejected")
    return False


def test_leg3_unsupported_path_spellings_rejected() -> bool:
    """r"..", r#".."#, escaped, byte-string, macro and duplicate #[path] all fail."""
    bad = _all_rc(_check._LEG3_TREES_PATH_UNSUPPORTED, want_fail=True)
    if not bad:
        print("  PASS — every non-simple #[path] spelling rejected as unsupported")
        return True
    print(f"  FAIL — non-simple #[path] spellings {bad} accepted")
    return False


def test_leg3_real_tree_passes() -> bool:
    """The repo's own exec tree passes leg 3."""
    root = os.path.dirname(_SCRIPT_DIR)
    if _check.check_leg3(repo_root=root) == 0:
        print("  PASS — repo exec tree is clean")
        return True
    print("  FAIL — repo exec tree has violations")
    return False


# ---------------------------------------------------------------------------
# Runner
# ---------------------------------------------------------------------------

def main() -> int:
    tests = [
        ("leg1 rejects vectorized in resolve node", test_leg1_guard_rejects_vectorized_in_resolve),
        ("leg1 rejects vectorized in default features", test_leg1_guard_rejects_vectorized_in_default_features),
        ("leg1 accepts clean metadata (sanity)", test_leg1_accepts_clean_metadata),
        ("leg2 rejects every route into the default build", test_leg2_rejects_every_route_into_the_default_build),
        ("leg2 rejects a default build that does not compile", test_leg2_rejects_a_default_build_that_does_not_compile),
        ("leg2 accepts ordinary and gated changes", test_leg2_accepts_ordinary_and_gated_changes),
        ("leg2 proves that the poison works", test_leg2_proves_that_the_poison_works),
        ("leg2 fails when the files cannot be listed", test_leg2_fails_when_the_files_cannot_be_listed),
        ("leg2 feature-on build must fail", test_leg2_feature_on_must_fail),
        ("leg2 reads test-only cfgs", test_leg2_reads_test_only_cfgs),
        ("leg2 reads the bundles from package.json", test_leg2_reads_the_bundles_from_package_json),
        ("leg2 checks this repo's wasm bundles", test_leg2_checks_the_wasm_bundles_of_this_repo),
        ("leg2 command line reports the verdict", test_leg2_command_line_reports_the_verdict),
        ("leg3 ungated reference in exec child rejected", test_leg3_ungated_child_rejected),
        ("leg3 unscanned exec child module rejected", test_leg3_unscanned_child_rejected),
        ("leg3 item- and module-level gates accepted", test_leg3_gated_tree_accepted),
        ("leg3 same-line #[path] attributes resolved", test_leg3_same_line_path_attr_resolved),
        ("leg3 not/any/other-feature cfgs do not gate", test_leg3_non_gating_cfg_rejected),
        ("leg3 unresolvable mod fails closed", test_leg3_unresolvable_mod_rejected),
        ("leg3 gating cfg spellings accepted", test_leg3_gating_cfg_spellings_accepted),
        ("leg3 cfg predicate parser", test_leg3_cfg_parser),
        ("leg3 reference scope", test_leg3_reference_scope),
        ("leg3 cfg_attr(path) on mod rejected", test_leg3_cfg_attr_path_rejected),
        ("leg3 cfg_attr without path accepted", test_leg3_cfg_attr_without_path_accepted),
        ("leg3 gated+ungated declarations do not exempt a file", test_leg3_mixed_declarations_not_gated),
        ("leg3 all-gated declarations accepted", test_leg3_all_declarations_gated_accepted),
        ("leg3 raw/escaped/byte/macro #[path] rejected", test_leg3_unsupported_path_spellings_rejected),
        ("leg3 repo exec tree passes", test_leg3_real_tree_passes),
    ]

    passed = 0
    failed = 0
    print("=== test_vectorized_feature_off.py ===\n")
    for name, fn in tests:
        print(f"[TEST] {name}")
        ok = fn()
        if ok:
            passed += 1
        else:
            failed += 1
        print()

    print(f"=== Results: {passed} passed, {failed} failed ===")
    if failed:
        print("FAIL")
        return 1
    print("OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
