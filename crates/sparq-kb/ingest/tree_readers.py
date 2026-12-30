#!/usr/bin/env python3
# tree_readers.py — four readers that describe the current tree as PKG Turtle.
#
#   skills       the front matter of every skills/**/SKILL.md
#   research     every research/**/*.md: its title, its links to other records, its papers
#   crates       the workspace members: description, features, dependencies, README
#   conformance  the suites and their floors, from the conformance scoreboard
#
# `ingest_pkg.py --tree` runs them. The result is NOT committed: it changes with nearly
# every pull request.
#
# RULES
#   - Structured facts only. Nothing is guessed and no model is involved.
#   - A file or an entry that cannot be parsed is SKIPPED, and the report says so.
#   - A reference to something that is not in the graph is DANGLING: it is reported, and no
#     triple is written for it.
#   - The output depends only on the bytes of the inputs, so two runs give the same file.
#
# Needs Python 3.11 or later (`tomllib`). Standard library only.

from __future__ import annotations

import glob
import json
import os
import posixpath
import re
import sys
import urllib.parse
import zlib

from yamlld_compile import _esc as esc

#: Where the graph goes, relative to the repository root. `/target` is ignored by git. The
#: query tool looks in the same place (`TREE_GRAPH` in src/query/tree.rs).
TREE_GRAPH = "target/sparq-kb/tree.ttl"
#: The file that holds every suite and floor. A test keeps it equal to the Rust registry.
SCOREBOARD = "bench/conformance-scoreboard.generated.json"
#: The readers themselves are inputs too: a change to them can change the graph.
SCRIPTS = ("ingest_pkg.py", "tree_readers.py", "yamlld_compile.py")

PREFIXES = """\
@prefix pkg:     <https://sparq.dev/ns/pkg#> .
@prefix kb:      <https://sparq.dev/ns/pkg/kb#> .
@prefix bibo:    <http://purl.org/ontology/bibo/> .
@prefix cito:    <http://purl.org/spar/cito/> .
@prefix dcterms: <http://purl.org/dc/terms/> .
@prefix fabio:   <http://purl.org/spar/fabio/> .
@prefix rdfs:    <http://www.w3.org/2000/01/rdf-schema#> .
@prefix schema:  <http://schema.org/> .
@prefix skos:    <http://www.w3.org/2004/02/skos/core#> .
@prefix xsd:     <http://www.w3.org/2001/XMLSchema#> .
"""

#: The shortest title that the SHACL SourceShape accepts.
MIN_TITLE = 4


# =============================================================================
# Turtle helpers
# =============================================================================


def lit(value: str) -> str:
    return f'"{esc(value)}"'


def local(name: str) -> str:
    """`name` as the local part of a `kb:` name. `.` becomes `_`, the convention the task
    projection already uses, and `/` becomes `.`. Anything else that Turtle does not allow
    there is percent-encoded."""
    out = []
    for ch in name:
        if ch == ".":
            out.append("_")
        elif ch == "/":
            out.append(".")
        elif ch.isascii() and (ch.isalnum() or ch in "-_"):
            out.append(ch)
        else:
            out.extend(f"%{b:02X}" for b in ch.encode("utf-8"))
    return "".join(out)


def node(iri: str, types: list[str], props: list[tuple[str, str]]) -> str:
    """One subject. Repeated statements are written once, in the given order."""
    body = [f"a {' , '.join(types)}"] + [f"{p} {o}" for p, o in dict.fromkeys(props)]
    return f"\n{iri} " + " ;\n  ".join(body) + " .\n"


# =============================================================================
# The report and the list of inputs
# =============================================================================


class Tree:
    """Reads files below `root`. Remembers what it read, and what it left out."""

    def __init__(self, root: str):
        self.root = os.path.abspath(root)
        self._inputs: dict[tuple[str, str], str] = {}
        self.skipped: list[tuple[str, str, str]] = []
        self.dangling: list[tuple[str, str, str]] = []

    def path(self, rel: str) -> str:
        return os.path.join(self.root, *rel.split("/")) if rel else self.root

    def read(self, rel: str) -> str | None:
        """The text of a file, or None when there is no such file. An absent file is an
        input too: the graph is out of date once it appears."""
        try:
            with open(self.path(rel), "rb") as f:
                data = f.read()
        except (FileNotFoundError, IsADirectoryError, NotADirectoryError):
            self._inputs[("file", rel)] = "-"
            return None
        self._inputs[("file", rel)] = f"{zlib.crc32(data):08x}"
        return data.decode("utf-8")

    def list(self, rel: str) -> list[str]:
        """The names in a directory, sorted, without hidden ones."""
        try:
            names = sorted(n for n in os.listdir(self.path(rel)) if not n.startswith("."))
        except (FileNotFoundError, NotADirectoryError):
            self._inputs[("dir", rel)] = "-"
            return []
        self._inputs[("dir", rel)] = f"{zlib.crc32(chr(10).join(names).encode('utf-8')):08x}"
        return names

    def walk(self, rel: str) -> list[str]:
        """Every file below a directory, sorted. Symbolic links are not followed."""
        out = []
        for name in self.list(rel):
            child = f"{rel}/{name}"
            full = self.path(child)
            if os.path.isdir(full) and not os.path.islink(full):
                out.extend(self.walk(child))
            else:
                out.append(child)
        return sorted(out)

    def skip(self, reader: str, where: str, why: str) -> None:
        self.skipped.append((reader, where, why))

    def dangle(self, reader: str, where: str, target: str) -> None:
        if (reader, where, target) not in self.dangling:
            self.dangling.append((reader, where, target))

    def count(self, rows: list[tuple[str, str, str]], reader: str) -> int:
        return sum(1 for r in rows if r[0] == reader)

    def header(self) -> str:
        """The inputs with a CRC-32 each. The query tool compares them with the tree."""
        return "".join(
            f"# {kind} {crc} {rel}\n" for (kind, rel), crc in sorted(self._inputs.items())
        )

    def report(self) -> str:
        rows = [("skipped", *r) for r in self.skipped] + [("dangling", *r) for r in self.dangling]
        return "what\treader\twhere\tdetail\n" + "".join(
            "\t".join(re.sub(r"\s+", " ", c) for c in r) + "\n" for r in sorted(rows)
        )


# =============================================================================
# Skills
# =============================================================================

FRONTMATTER_RE = re.compile(r"^---\s*\n(.*?)\n---\s*(?:\n|$)", re.DOTALL)


def _unquote(value: str) -> str:
    if len(value) >= 2 and value[0] == value[-1] == '"':
        try:
            return json.loads(value)  # a YAML double-quoted scalar on one line is JSON
        except ValueError:
            return value[1:-1]
    if len(value) >= 2 and value[0] == value[-1] == "'":
        return value[1:-1].replace("''", "'")
    return value


def parse_frontmatter(text: str) -> dict[str, str] | None:
    """The top-level `key: value` pairs of a front matter, or None when there is none.
    A folded or indented continuation line is joined to its key with a space."""
    m = FRONTMATTER_RE.match(text)
    if not m:
        return None
    out: dict[str, str] = {}
    cur = None
    for raw in m.group(1).split("\n"):
        mm = re.match(r"^([A-Za-z0-9_-]+):\s*(.*)$", raw)
        if mm:
            cur = mm.group(1)
            value = mm.group(2).strip()
            out[cur] = "" if re.fullmatch(r"[>|][+-]?", value) else value
        elif cur is not None and raw.strip():
            out[cur] = f"{out[cur]} {raw.strip()}".strip()
    return {k: _unquote(v) for k, v in out.items()}


def skill_title(name: str) -> str:
    return f"{name} skill — sparq surface guide"


def read_skills(tree: Tree) -> tuple[str, int]:
    out: dict[str, str] = {}
    for rel in tree.walk("skills"):
        if posixpath.basename(rel) != "SKILL.md":
            continue
        try:
            fm = parse_frontmatter(tree.read(rel) or "")
        except UnicodeDecodeError:
            tree.skip("skills", rel, "not UTF-8")
            continue
        if fm is None:
            tree.skip("skills", rel, "no front matter")
            continue
        missing = [k for k in ("name", "description") if not fm.get(k)]
        if missing:
            tree.skip("skills", rel, "front matter without " + " and ".join(missing))
            continue
        # The directory names the skill. The router at the top has none: it uses its name.
        key = posixpath.dirname(rel)[len("skills/"):] or fm["name"]
        if key in out:
            tree.skip("skills", rel, f"a second skill with the name {key}")
            continue
        src, surface = f"kb:skill-{local(key)}", f"kb:surface-{local(key)}"
        out[key] = node(src, ["pkg:Source", "pkg:Document", "fabio:Expression"], [
            ("dcterms:title", lit(skill_title(fm["name"]))),
            ("dcterms:identifier", lit(rel)),
            ("dcterms:format", '"text/markdown"'),
            ("dcterms:abstract", lit(fm["description"])),
            ("pkg:exploredStatus", "pkg:Explored"),
            ("dcterms:subject", surface),
        ]) + node(surface, ["pkg:Technique"], [
            ("skos:prefLabel", lit(f"{fm['name']} surface") + "@en-GB"),
            ("dcterms:isReferencedBy", src),
        ])
    return "".join(out[k] for k in sorted(out)), len(out)


# =============================================================================
# Markdown
# =============================================================================


def visible(text: str) -> str:
    """Markdown without its fenced code blocks and its HTML comments."""
    out, fence = [], None
    for line in text.split("\n"):
        m = re.match(r"^\s*(`{3,}|~{3,})(.*)$", line)
        if fence is None and m and not (m.group(1)[0] == "`" and "`" in m.group(2)):
            fence = m.group(1)
        elif fence is None:
            out.append(line)
        elif m and m.group(1).startswith(fence) and not m.group(2).strip():
            fence = None
    return re.sub(r"<!--.*?(?:-->|\Z)", "", "\n".join(out), flags=re.DOTALL)


def heading(text: str) -> str | None:
    """The first level-1 heading of `visible` Markdown, as it is written there."""
    m = re.search(r"^ {0,3}#[ \t]+(.+?)(?:[ \t]+#+)?[ \t]*$", text, re.MULTILINE)
    return m.group(1) if m and len(m.group(1)) >= MIN_TITLE else None


# =============================================================================
# Research records
# =============================================================================

#: `[text](target)`, and `[label]: target` at the start of a line. A target in angle
#: brackets can have spaces.
LINK_RE = re.compile(
    r"(?:\]\(\s*|^ {0,3}\[[^\]]+\]:\s*)(?:<([^>\n]*)>|([^)\s<]+))", re.MULTILINE
)
#: A path from the repository root in running text. Not the tail of another path, except of a
#: link to this repository.
MENTION_RE = re.compile(
    r"(?:(?<=sparq/blob/main/)|(?<![\w./-]))research/(?:[\w.-]+/)*[\w.-]+\.md\b"
)

_ARXIV_ID = r"\d{2}(?:0[1-9]|1[0-2])\.\d{4,5}(?!\d)"
_ARXIV_OLD = r"[a-z-]+(?:\.[A-Z]{2})?/\d{7}(?!\d)"
_EPRINT_ID = r"(?:19|20)\d{2}/\d{2,4}(?!\d)"
#: After the label, one id or a list of ids: "ePrint 2024/143, 2024/940".
ARXIV_RE = re.compile(rf"\barxiv(?::\s*|\s+)\[?({_ARXIV_ID}(?:v\d+)?(?:\s*[,&]\s*{_ARXIV_ID})*)", re.I)
ARXIV_URL_RE = re.compile(rf"\barxiv\.org/(?:abs|pdf|html)/({_ARXIV_ID}|{_ARXIV_OLD})")
EPRINT_RE = re.compile(
    rf"\be-?print(?:\.iacr\.org/|:\s*|\s+)(?:archive[:,]?\s+)?(?:(?:report|paper)\s+)?\[?"
    rf"({_EPRINT_ID}(?:\s*[,&]\s*{_EPRINT_ID})*)", re.I)
DOI_RE = re.compile(r"(?<![\w.])10\.\d{4,9}/[^\s<>\"'`|\[\]{}\\^]+")


def clean_doi(raw: str) -> str | None:
    """A DOI as found in Markdown, without what follows it there. DOIs ignore case."""
    doi = re.split(r"[?#&]", raw, maxsplit=1)[0]
    depth = 0
    for i, ch in enumerate(doi):
        depth += (ch == "(") - (ch == ")")
        if depth < 0:  # this bracket closes one that was opened before the DOI
            doi = doi[:i]
            break
    doi = re.sub(r"(?:\.pdf)?[.,;:*_~]*$", "", doi).lower()
    if doi.startswith("10.1101/"):
        doi = re.sub(r"v\d+$", "", doi)  # a version of a bioRxiv preprint
    return doi if re.fullmatch(r"10\.\d{4,9}/.*\w.*", doi) else None


def papers(text: str) -> set[tuple[str, str]]:
    """The papers that a text names by an identifier, as (scheme, identifier) pairs."""
    text = urllib.parse.unquote(text)
    found: set[tuple[str, str]] = set()
    for m in ARXIV_RE.finditer(text):
        found.update(("arXiv", i) for i in re.findall(_ARXIV_ID, m.group(1)))
    found.update(("arXiv", m.group(1)) for m in ARXIV_URL_RE.finditer(text))
    for m in EPRINT_RE.finditer(text):
        found.update(("ePrint", i) for i in re.findall(_EPRINT_ID, m.group(1)))
    for m in DOI_RE.finditer(text):
        doi = clean_doi(m.group(0))
        if doi and doi.startswith("10.48550/arxiv."):
            found.add(("arXiv", re.sub(r"v\d+$", "", doi[len("10.48550/arxiv."):])))
        elif doi:
            found.add(("doi", doi))
    return found


def paper_node(paper: tuple[str, str]) -> tuple[str, str]:
    """(IRI, statements). The type is not pkg:Source: that class needs an explored status,
    and a citation does not say whether anybody read the paper."""
    scheme, ident = paper
    base = {"arXiv": "https://arxiv.org/abs/", "ePrint": "https://eprint.iacr.org/",
            "doi": "https://doi.org/"}[scheme]
    iri = f"<{base}{urllib.parse.quote(ident, safe='/:;(),.-_')}>"
    props = [("dcterms:identifier", lit(f"{scheme}:{ident}"))]
    if scheme == "doi":
        props.append(("bibo:doi", lit(ident)))
    return iri, node(iri, ["fabio:Expression"], props)


def record_links(rel: str, text: str) -> set[str]:
    """The Markdown files below research/ that a record points to, by a link or by a path."""
    found = set()
    for m in LINK_RE.finditer(text):
        target = urllib.parse.unquote(re.split(r"[#?]", m.group(1) or m.group(2), maxsplit=1)[0])
        if not target or re.match(r"[A-Za-z][A-Za-z0-9+.-]*:|//", target):
            continue
        base = "" if target.startswith("/") else posixpath.dirname(rel)
        found.add(posixpath.normpath(posixpath.join(base, target.lstrip("/"))))
    # A path in running text starts at the root. A link target does not, so leave those out,
    # but keep the full URLs.
    prose = LINK_RE.sub(lambda m: m.group(0) if "://" in m.group(0) else "]", text)
    found.update(MENTION_RE.findall(prose))
    return {t for t in found if t.startswith("research/") and t.endswith(".md") and t != rel}


def read_research(tree: Tree) -> tuple[str, int, int]:
    texts: dict[str, tuple[str, str]] = {}
    names: dict[str, str] = {}
    for rel in tree.walk("research"):
        if not rel.endswith(".md"):
            continue
        try:
            text = visible(tree.read(rel) or "")
        except UnicodeDecodeError:
            tree.skip("research", rel, "not UTF-8")
            continue
        title = heading(text)
        if title is None:
            tree.skip("research", rel, "no title")
            continue
        iri = "kb:doc-research-" + local(rel[len("research/"):-len(".md")])
        if iri in names.values():
            tree.skip("research", rel, f"a second record with the name {iri}")
            continue
        names[rel], texts[rel] = iri, (title, text)

    out, cited = [], set()
    for rel, (title, text) in texts.items():
        props = [
            ("dcterms:title", lit(title)),
            ("dcterms:identifier", lit(rel)),
            ("dcterms:format", '"text/markdown"'),
            ("pkg:exploredStatus", "pkg:Explored"),
        ]
        for target in sorted(record_links(rel, text)):
            if target in names:
                props.append(("dcterms:references", names[target]))
            else:
                tree.dangle("research", rel, target)
        for paper in sorted(papers(text)):
            cited.add(paper)
            props.append(("cito:cites", paper_node(paper)[0]))
        out.append(node(names[rel], ["pkg:Source", "pkg:Document", "fabio:Expression"], props))
    out.extend(paper_node(p)[1] for p in sorted(cited))
    return "".join(out), len(names), len(cited)


# =============================================================================
# Crates
# =============================================================================


def _toml(tree: Tree, rel: str) -> dict | None:
    import tomllib  # here, so that the committed ingest still runs on an older Python

    try:
        text = tree.read(rel)
        if text is None:
            tree.skip("crates", rel, "no such file")
            return None
        return tomllib.loads(text)
    except (UnicodeDecodeError, tomllib.TOMLDecodeError) as e:
        tree.skip("crates", rel, f"not TOML: {e}")
        return None


def _members(tree: Tree, workspace: dict) -> list[str]:
    """The member directories, with the globs in `members` expanded as Cargo does."""
    found = set()
    for pattern in workspace.get("members", []):
        if "*" in pattern:
            tree.list(posixpath.dirname(pattern.split("*", 1)[0]))
        for full in glob.glob(os.path.join(glob.escape(tree.root), pattern)):
            if os.path.isdir(full):
                found.add(os.path.relpath(full, tree.root).replace(os.sep, "/"))
    return sorted(found - {posixpath.normpath(e) for e in workspace.get("exclude", [])})


#: The Cargo tables and the property for each.
KINDS = (("dependencies", "dcterms:requires"), ("build-dependencies", "dcterms:requires"),
         ("dev-dependencies", "pkg:devDependsOn"))


def _table(parent: object, key: str) -> dict:
    """A table of a manifest, or an empty one when there is none."""
    value = parent.get(key) if isinstance(parent, dict) else None
    return value if isinstance(value, dict) else {}


def _deps(manifest: dict):
    """(property, name, entry) for each dependency that is a table, on every platform."""
    for table in [manifest, *_table(manifest, "target").values()]:
        for key, prop in KINDS:
            for name, spec in _table(table, key).items():
                if isinstance(spec, dict):
                    optional = spec.get("optional") is True
                    yield "pkg:optionallyDependsOn" if optional else prop, name, spec


def _path_deps(manifest: dict, where: str, shared: dict):
    """(property, directory) for each dependency with a path. One without a path comes from
    a registry or from git, so it is not a member."""
    for prop, name, spec in _deps(manifest):
        base, source = where, spec
        if spec.get("workspace") is True:
            base, source = "", _table(shared, name)
        if isinstance(source.get("path"), str):
            yield prop, posixpath.normpath(posixpath.join(base, source["path"]))


def read_crates(tree: Tree) -> tuple[str, dict[str, str]]:
    """Returns the Turtle and the crate name -> IRI map."""
    workspace = _table(_toml(tree, "Cargo.toml"), "workspace")
    shared = _table(workspace, "dependencies")
    directories = _members(tree, workspace)
    members: dict[str, tuple[str, dict]] = {}  # directory -> (name, manifest)
    names: dict[str, str] = {}
    for where in directories:
        manifest = _toml(tree, f"{where}/Cargo.toml")
        if manifest is None:
            continue
        name = _table(manifest, "package").get("name")
        if not isinstance(name, str) or not name:
            tree.skip("crates", f"{where}/Cargo.toml", "no package name")
        elif name in names:
            tree.skip("crates", f"{where}/Cargo.toml", f"a second crate with the name {name}")
        else:
            members[where] = (name, manifest)
            names[name] = f"kb:crate-{local(name)}"

    out = []
    for where, (name, manifest) in members.items():
        iri, package = names[name], manifest["package"]
        rel = f"{where}/Cargo.toml"

        def field(key, default=None):
            value = package.get(key, default)
            if isinstance(value, dict) and value.get("workspace") is True:
                return _table(workspace, "package").get(key, default), ""
            return value, where

        props = [("dcterms:title", lit(name)), ("dcterms:identifier", lit(where))]
        description = field("description")[0]
        if isinstance(description, str) and description.strip():
            props.append(("dcterms:description", lit(description)))

        for prop, path in sorted(set(_path_deps(manifest, where, shared))):
            if path in members:
                props.append((prop, names[members[path][0]]))
            elif path in directories or tree.read(f"{path}/Cargo.toml") is None:
                tree.dangle("crates", rel, path)  # a skipped member, or nothing at all
            # else: a package outside the workspace, such as one under vendor/

        doc = _readme(tree, iri, name, field, rel)
        if doc:
            props.append(("dcterms:isReferencedBy", f"{iri}.readme"))
        out.append(node(iri, ["pkg:Crate"], props))
        out.append(doc)
        out.append(_features(tree, iri, name, manifest, rel))
    return "".join(out), names


def _readme(tree: Tree, iri: str, name: str, field, rel: str) -> str:
    value, base = field("readme", True)
    if value is False:
        return ""
    path = posixpath.normpath(posixpath.join(base, "README.md" if value is True else str(value)))
    try:
        text = tree.read(path)
    except UnicodeDecodeError:
        tree.skip("crates", path, "not UTF-8")
        return ""
    if text is None:
        if value is not True:
            tree.dangle("crates", rel, path)
        return ""
    title = heading(visible(text))
    if title is None:
        tree.skip("crates", path, "no title")
        return ""
    return node(f"{iri}.readme", ["pkg:Document", "fabio:Expression"], [
        ("dcterms:title", lit(title)),
        ("dcterms:identifier", lit(path)),
        ("dcterms:format", '"text/markdown"'),
        ("dcterms:subject", iri),
    ])


def _features(tree: Tree, iri: str, name: str, manifest: dict, rel: str) -> str:
    """The [features] table. A feature `requires` the features of its crate that it turns on.
    What it turns on elsewhere (`dep:x`, `x/y`) is about a dependency: see the crate."""
    features = _table(manifest, "features")
    optional = {dep for prop, dep, _ in _deps(manifest) if prop == "pkg:optionallyDependsOn"}

    def feature_iri(feature: str) -> str:
        return f"kb:feature-{local(name)}.{local(feature)}"

    out = []
    for feature in sorted(features):
        if not isinstance(features[feature], list):
            tree.skip("crates", rel, f"feature {feature} is not a list")
            continue
        props = [("dcterms:title", lit(feature)), ("dcterms:isPartOf", iri)]
        for target in features[feature]:
            if isinstance(features.get(target), list):
                props.append(("dcterms:requires", feature_iri(target)))
            elif "/" not in target and not target.startswith("dep:") and target not in optional:
                tree.dangle("crates", rel, f"feature {target}")
        out.append(node(feature_iri(feature), ["pkg:CrateFeature"], props))
    return "".join(out)


# =============================================================================
# Conformance floors
# =============================================================================


def read_conformance(tree: Tree, crates: dict[str, str]) -> tuple[str, int]:
    try:
        text = tree.read(SCOREBOARD)
        rows = json.loads(text)["suites"] if text is not None else None
    except (ValueError, KeyError, TypeError) as e:  # a UnicodeDecodeError is a ValueError
        tree.skip("conformance", SCOREBOARD, f"not a scoreboard: {e}")
        return "", 0
    if not isinstance(rows, list):
        tree.skip("conformance", SCOREBOARD, "no such file" if text is None else "no suites")
        return "", 0
    out: dict[str, str] = {}
    for i, row in enumerate(rows):
        where = f"{SCOREBOARD}#/suites/{i}"
        row = row if isinstance(row, dict) else {}
        label, floor, extension = (row.get(k) for k in ("label", "ratchet_floor", "is_extension"))
        if not isinstance(label, str) or not label.strip():
            tree.skip("conformance", where, "no label")
            continue
        if type(floor) is not int or floor < 0:
            tree.skip("conformance", where, f"{label}: the floor is not a count")
            continue
        if type(extension) is not bool:
            tree.skip("conformance", where, f"{label}: does not say if it is an extension")
            continue
        key = re.sub(r"[^a-z0-9]+", "-", label.lower()).strip("-")
        if key in out:
            tree.skip("conformance", where, f"{label}: a second suite with this name")
            continue
        props = [
            ("dcterms:title", lit(label)),
            ("pkg:floor", str(floor)),
            ("pkg:isExtension", "true" if extension else "false"),
        ]
        for field, prop in (("floor_basis", "pkg:floorBasis"), ("family", "schema:category"),
                            ("note", "rdfs:comment")):
            if isinstance(row.get(field), str) and row[field].strip():
                props.append((prop, lit(row[field])))
        runner = row.get("runner")
        crate = runner.get("crate") if isinstance(runner, dict) else None
        if crate in crates:
            props.append(("dcterms:isPartOf", crates[crate]))
        elif crate is not None:
            tree.dangle("conformance", where, f"crate {crate}")
        out[key] = node(f"kb:suite-{key}", ["pkg:ConformanceSuite"], props)
    return "".join(out.values()), len(out)


# =============================================================================
# All four
# =============================================================================


def build(root: str) -> tuple[str, str, str]:
    """Read the tree below `root`. Returns (the Turtle, the report, a summary)."""
    tree = Tree(root)
    for script in SCRIPTS:
        tree.read(f"crates/sparq-kb/ingest/{script}")
    skills, n_skills = read_skills(tree)
    research, n_records, n_papers = read_research(tree)
    crates, names = read_crates(tree)
    suites, n_suites = read_conformance(tree, names)
    counts = {
        "skills": f"{n_skills} skills",
        "research": f"{n_records} records, {n_papers} papers",
        "crates": f"{len(names)} crates",
        "conformance": f"{n_suites} suites",
    }
    ttl = (
        "# tree.ttl — the current tree as a project knowledge graph. GENERATED: do not edit\n"
        "# and do not commit. Made by: crates/sparq-kb/ingest/ingest_pkg.py --tree\n"
        "# The inputs, each with a CRC-32 (`-` when it is absent):\n"
        f"{tree.header()}\n{PREFIXES}"
        f"\n# === Skills ===\n{skills}\n# === Research records and papers ===\n{research}"
        f"\n# === Crates ===\n{crates}\n# === Conformance floors ===\n{suites}"
    )
    summary = "".join(
        f"[tree] {reader}: {what}, {tree.count(tree.skipped, reader)} skipped, "
        f"{tree.count(tree.dangling, reader)} dangling\n"
        for reader, what in counts.items()
    )
    return ttl, tree.report(), summary


def write(path: str, text: str) -> None:
    """Replace `path` in one step, so that a reader never sees half a file."""
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    temporary = f"{path}.{os.getpid()}.tmp"
    with open(temporary, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    os.replace(temporary, path)


def run(root: str, out: str | None) -> int:
    if sys.version_info < (3, 11):
        print("ingest_pkg.py --tree needs Python 3.11 or later (tomllib)", file=sys.stderr)
        return 2
    out = out or os.path.join(root, *TREE_GRAPH.split("/"))
    ttl, report, summary = build(root)
    write(out, ttl)
    write(out + ".report.tsv", report)
    sys.stderr.write(summary)
    print(f"[tree] -> {out}\n[tree] skipped and dangling, one per line -> {out}.report.tsv",
          file=sys.stderr)
    return 0
