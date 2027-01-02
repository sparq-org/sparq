#!/usr/bin/env python3
"""Tests of the project knowledge graph ingest (crates/sparq-kb/ingest/).

Two parts. The readers of the current tree (tree_readers.py) run on a small tree that this
file writes to a temporary directory. The result must equal the golden file
crates/sparq-kb/tests/golden/tree-fixture.ttl, which the Rust tests validate and query. The
last class runs the readers on this repository and counts the files itself.

After a deliberate change of the output, write the golden file again:

    python3 scripts/tests/test_ingest_pkg.py --update-golden

Standard library only, Python 3.11 or later (tomllib). No network, no git.
"""
from __future__ import annotations

import json
from pathlib import Path
import re
import sys
import tempfile
import unittest

if sys.version_info < (3, 11):
    sys.exit("test_ingest_pkg.py needs Python 3.11 or later (tomllib)")

ROOT = Path(__file__).resolve().parents[2]
INGEST = ROOT / "crates/sparq-kb/ingest"
GOLDEN = ROOT / "crates/sparq-kb/tests/golden/tree-fixture.ttl"
sys.path.insert(0, str(INGEST))

import ingest_pkg  # noqa: E402
import tree_readers as tr  # noqa: E402

FIXTURE: dict[str, str | bytes] = {
    # --- skills
    "skills/SKILL.md": "---\nname: router\ndescription: Where to start.\n---\n# Router\n",
    "skills/shapes/SKILL.md": (
        '---\nname: shapes\ndescription: "Check \\"shapes\\", C:\\\\dir and é."\n'
        "metadata:\n  version: \"1\"\n---\nBody.\n"
    ),
    "skills/deep/er/SKILL.md": (
        "---\nname: er\ndescription: >-\n  Folded over\n  two lines.\n---\n"
    ),
    "skills/broken/SKILL.md": "# No front matter\n",
    "skills/nodesc/SKILL.md": "---\nname: nodesc\n---\n",
    "skills/latin/SKILL.md": b"---\nname: latin\ndescription: caf\xe9\n---\n",
    "skills/shapes/NOTES.md": "---\nname: notes\ndescription: Not a skill.\n---\n",
    # --- research
    "research/a.md": (
        "<!-- # A comment, research/hidden.md -->\n# First \"record\" \\ here\n\n"
        "See [b](b.md#part), [again](./b.md), `research/sub/c.md` and [gone](gone.md).\n"
        "Also https://github.com/sparq-org/sparq/blob/main/research/odd.name.md and\n"
        "https://github.com/other/thing/blob/main/research/elsewhere.md.\n"
        "Untitled: [u](untitled.md). Outside: [r](../README.md).\n"
        "Papers: arXiv:2311.07914v2, ePrint 2024/143, 2024/940 and\n"
        "([ACM](https://dl.acm.org/doi/10.1145/3588907)).\n"
    ),
    "research/b.md": "# Second record\n\nBack to [a](a.md). arXiv 2311.07914.\n",
    "research/sub/c.md": "# Third record\n\nUp to [a](../a.md) and [odd](<../odd name (1).md>).\n",
    "research/odd.name.md": "# A dot in the name\n",
    "research/odd name (1).md": "# Odd characters #\n",
    "research/fenced.md": (
        "```sh\n# not a title\ncat research/gone-too.md\n```\n# The real title\n"
    ),
    "research/untitled.md": "Only prose.\n",
    "research/data.json": "{}\n",
    # --- crates
    "Cargo.toml": (
        '[workspace]\nmembers = ["crates/*"]\nexclude = ["crates/out"]\n'
        '[workspace.package]\ndescription = "Shared words"\n'
        '[workspace.dependencies]\ngamma = { path = "crates/gamma" }\nserde = "1"\n'
    ),
    "crates/alpha/Cargo.toml": (
        '[package]\nname = "alpha"\ndescription = "Says \\"hi\\"\\nand C:\\\\"\n'
        '[dependencies]\nbeta = { path = "../beta" }\nserde = { workspace = true }\n'
        'delta = { path = "../delta", optional = true }\nshim = { path = "../../vendor/shim" }\n'
        'gone = { path = "../gone" }\n'
        '[dev-dependencies]\ngamma.workspace = true\n'
        '[features]\ndefault = ["fast"]\nfast = ["dep:delta", "beta/x", "slow"]\n'
        'slow = ["fast", "nowhere"]\nwith-delta = ["delta"]\nbad = "text"\n'
    ),
    "crates/alpha/README.md": "# alpha\n",
    "crates/beta/Cargo.toml": (
        '[package]\nname = "beta"\ndescription.workspace = true\nreadme = "DOC.md"\n'
        '[target.\'cfg(unix)\'.dependencies]\ndelta = { path = "../delta" }\n'
        '[dev-dependencies]\nalpha = { path = "../alpha" }\n'
    ),
    "crates/gamma/Cargo.toml": (
        '[package]\nname = "gamma"\nreadme = false\n'
        '[build-dependencies]\nbroken = { path = "../broken" }\n'
    ),
    "crates/gamma/README.md": "# Not read, the manifest says so\n",
    "crates/delta/Cargo.toml": '[package]\nname = "delta"\n',
    "crates/delta/README.md": "No heading.\n",
    "crates/broken/Cargo.toml": '[package\nname = "broken"\n',
    "crates/nameless/Cargo.toml": '[package]\nversion = "1.0.0"\n',
    "crates/empty/notes.txt": "a directory without a manifest\n",
    "crates/out/Cargo.toml": '[package]\nname = "out"\n',
    "vendor/shim/Cargo.toml": '[package]\nname = "shim"\n',
    # --- conformance
    tr.SCOREBOARD: json.dumps({"suites": [
        {"label": "W3C Turtle 1.1", "ratchet_floor": 7, "is_extension": False,
         "floor_basis": "pass", "family": "W3C RDF", "note": "a \"note\"",
         "runner": {"crate": "alpha"}},
        {"label": "Own ideas", "ratchet_floor": 0, "is_extension": True,
         "runner": {"crate": "nobody"}},
        {"label": "W3C Turtle 1-1", "ratchet_floor": 9, "is_extension": False},
        {"label": "Text floor", "ratchet_floor": "7", "is_extension": False},
        {"label": "Bool floor", "ratchet_floor": True, "is_extension": False},
        {"label": "No extension flag", "ratchet_floor": 1},
        {"ratchet_floor": 1, "is_extension": False},
        "not a row",
    ]}),
}


def write_tree(where: Path, files: dict[str, str | bytes]) -> Path:
    for rel, content in files.items():
        path = where / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content if isinstance(content, bytes) else content.encode("utf-8"))
    return where


def build(files: dict[str, str | bytes]) -> tuple[str, str]:
    """The graph and the report of a tree with these files."""
    with tempfile.TemporaryDirectory() as tmp:
        ttl, report, _ = tr.build(str(write_tree(Path(tmp), files)))
    return ttl, report


def subject(ttl: str, name: str) -> str:
    """The statements about one subject."""
    m = re.search(rf"^{re.escape(name)} (a .*?) \.$", ttl, re.MULTILINE | re.DOTALL)
    return m.group(1) if m else ""


class Fixture(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.ttl, cls.report = build(FIXTURE)

    def about(self, name: str) -> str:
        found = subject(self.ttl, name)
        self.assertTrue(found, f"{name} is not in the graph")
        return found

    def reported(self, what: str, reader: str) -> set[tuple[str, str]]:
        rows = [line.split("\t") for line in self.report.splitlines()[1:]]
        return {(r[2], r[3]) for r in rows if r[:2] == [what, reader]}

    def test_golden(self):
        self.assertEqual(
            self.ttl, GOLDEN.read_text(encoding="utf-8"),
            "the output changed: if that is what you want, run this file with --update-golden",
        )

    def test_two_runs_give_the_same_bytes(self):
        self.assertEqual((self.ttl, self.report), build(dict(reversed(FIXTURE.items()))))


class Skills(Fixture):
    def test_every_level_of_the_tree_is_read(self):
        found = re.findall(r"^kb:skill-(\S+) a ", self.ttl, re.MULTILINE)
        self.assertEqual(found, ["deep.er", "router", "shapes"])

    def test_a_file_that_cannot_be_parsed_is_skipped_and_reported(self):
        self.assertEqual(self.reported("skipped", "skills"), {
            ("skills/broken/SKILL.md", "no front matter"),
            ("skills/nodesc/SKILL.md", "front matter without description"),
            ("skills/latin/SKILL.md", "not UTF-8"),
        })

    def test_a_description_is_unquoted_once_and_escaped_once(self):
        self.assertIn(r'dcterms:abstract "Check \"shapes\", C:\\dir and é."',
                      self.about("kb:skill-shapes"))

    def test_a_folded_description_is_one_line(self):
        self.assertIn('dcterms:abstract "Folded over two lines."', self.about("kb:skill-deep.er"))

    def test_a_second_skill_with_the_same_name_is_reported(self):
        skill = "---\nname: x\ndescription: d\n---\n"
        ttl, report = build({"skills/SKILL.md": skill, "skills/x/SKILL.md": skill})
        self.assertEqual(ttl.count("kb:skill-x a "), 1)
        self.assertIn("a second skill with the name x", report)


class Research(Fixture):
    def test_the_title_is_the_first_heading_outside_code_and_comments(self):
        self.assertIn(r'dcterms:title "First \"record\" \\ here"', self.about("kb:doc-research-a"))
        self.assertIn('dcterms:title "The real title"', self.about("kb:doc-research-fenced"))
        self.assertIn('dcterms:title "Odd characters"',
                      self.about("kb:doc-research-odd%20name%20%281%29"))

    def test_a_record_without_a_title_is_skipped_and_reported(self):
        self.assertEqual(self.reported("skipped", "research"),
                         {("research/untitled.md", "no title")})
        self.assertNotIn("kb:doc-research-untitled", self.ttl)

    def test_links_and_paths_become_references(self):
        found = re.findall(r"dcterms:references (\S+)", self.about("kb:doc-research-a"))
        self.assertEqual(found, ["kb:doc-research-b", "kb:doc-research-odd_name",
                                 "kb:doc-research-sub.c"])

    def test_a_cycle_keeps_both_links(self):
        self.assertIn("dcterms:references kb:doc-research-a", self.about("kb:doc-research-b"))
        self.assertIn("dcterms:references kb:doc-research-a", self.about("kb:doc-research-sub.c"))

    def test_a_dangling_link_is_reported_and_not_written(self):
        self.assertEqual(self.reported("dangling", "research"), {
            ("research/a.md", "research/gone.md"),
            ("research/a.md", "research/untitled.md"),
        })
        self.assertNotIn("gone", self.ttl.split("@prefix", 1)[1].split("# === Crates")[0])

    def test_papers_are_cited_and_described(self):
        found = re.findall(r"cito:cites (\S+)", self.about("kb:doc-research-a"))
        self.assertEqual(found, [
            "<https://arxiv.org/abs/2311.07914>", "<https://doi.org/10.1145/3588907>",
            "<https://eprint.iacr.org/2024/143>", "<https://eprint.iacr.org/2024/940>",
        ])
        self.assertIn('bibo:doi "10.1145/3588907"',
                      self.about("<https://doi.org/10.1145/3588907>"))
        self.assertEqual(self.ttl.count("<https://arxiv.org/abs/2311.07914> a "), 1)


class Papers(unittest.TestCase):
    def check(self, text: str, *expected: tuple[str, str]):
        self.assertEqual(tr.papers(text), set(expected), text)

    def test_arxiv(self):
        for text in ("arXiv:2311.07914", "(arXiv 2311.07914)", "https://arxiv.org/pdf/2311.07914v3",
                     "https://doi.org/10.48550/arXiv.2311.07914", "[arXiv](https://arxiv.org/abs/2311.07914)"):
            self.check(text, ("arXiv", "2311.07914"))
        self.check("arXiv:2311.07914, 2401.00001", ("arXiv", "2311.07914"), ("arXiv", "2401.00001"))
        self.check("https://arxiv.org/abs/cs/0605124", ("arXiv", "cs/0605124"))

    def test_a_number_without_a_label_is_not_a_paper(self):
        self.check("version 2311.07914, in 2024/143, arXiv in 2024, arXiv:2399.12345")

    def test_doi_ends_where_the_markdown_goes_on(self):
        for text in ("(https://doi.org/10.1145/42201.42203)).", "<https://doi.org/10.1145/42201.42203>",
                     "**10.1145/42201.42203**;", "[10.1145/42201.42203](x)",
                     "https://dl.acm.org/doi/pdf/10.1145/42201.42203.pdf",
                     "https://dl.acm.org/doi/10.1145/42201.42203?download=true"):
            self.check(text, ("doi", "10.1145/42201.42203"))

    def test_doi_keeps_its_own_brackets_and_ignores_case(self):
        self.check("10.1016/S0022-0000(05)80063-7", ("doi", "10.1016/s0022-0000(05)80063-7"))

    def test_an_iri_has_no_character_that_turtle_forbids(self):
        iri, _ = tr.paper_node(("doi", '10.1/a<b>"é'))
        self.assertEqual(iri, "<https://doi.org/10.1/a%3Cb%3E%22%C3%A9>")


class Crates(Fixture):
    def test_members_are_what_cargo_takes(self):
        found = re.findall(r"^kb:crate-(\S+) a pkg:Crate ", self.ttl, re.MULTILINE)
        self.assertEqual(found, ["alpha", "beta", "delta", "gamma"])

    def test_a_manifest_that_cannot_be_parsed_is_skipped_and_reported(self):
        found = {(w, d.split(":")[0]) for w, d in self.reported("skipped", "crates")}
        self.assertEqual(found, {
            ("crates/broken/Cargo.toml", "not TOML"),
            ("crates/nameless/Cargo.toml", "no package name"),
            ("crates/empty/Cargo.toml", "no such file"),
            ("crates/alpha/Cargo.toml", "feature bad is not a list"),
            ("crates/delta/README.md", "no title"),
        })

    def test_the_kind_of_a_dependency(self):
        alpha = self.about("kb:crate-alpha")
        self.assertIn("dcterms:requires kb:crate-beta", alpha)
        self.assertIn("pkg:optionallyDependsOn kb:crate-delta", alpha)
        self.assertIn("pkg:devDependsOn kb:crate-gamma", alpha)
        self.assertIn("dcterms:requires kb:crate-delta", self.about("kb:crate-beta"))

    def test_a_cycle_keeps_both_edges(self):
        self.assertIn("pkg:devDependsOn kb:crate-alpha", self.about("kb:crate-beta"))
        self.assertIn("dcterms:requires kb:feature-alpha.slow", self.about("kb:feature-alpha.fast"))
        self.assertIn("dcterms:requires kb:feature-alpha.fast", self.about("kb:feature-alpha.slow"))

    def test_a_dangling_reference_is_reported_and_not_written(self):
        self.assertEqual(self.reported("dangling", "crates"), {
            ("crates/alpha/Cargo.toml", "crates/gone"),
            ("crates/alpha/Cargo.toml", "feature nowhere"),
            ("crates/beta/Cargo.toml", "crates/beta/DOC.md"),
            ("crates/gamma/Cargo.toml", "crates/broken"),
        })
        self.assertNotIn("dcterms:requires", self.about("kb:crate-gamma"))

    def test_a_package_outside_the_workspace_is_neither(self):
        self.assertNotIn("shim", self.ttl.split("@prefix", 1)[1])

    def test_the_description_is_escaped_or_inherited_or_left_out(self):
        self.assertIn(r'dcterms:description "Says \"hi\" and C:\\"', self.about("kb:crate-alpha"))
        self.assertIn('dcterms:description "Shared words"', self.about("kb:crate-beta"))
        self.assertNotIn("dcterms:description", self.about("kb:crate-delta"))

    def test_the_readme(self):
        self.assertIn("dcterms:subject kb:crate-alpha", self.about("kb:crate-alpha.readme"))
        self.assertEqual(self.ttl.count(".readme a "), 1)

    def test_a_broken_workspace_manifest_gives_no_crates(self):
        ttl, report = build(FIXTURE | {"Cargo.toml": "[workspace"})
        self.assertNotIn("a pkg:Crate ", ttl)
        self.assertRegex(report, r"skipped\tcrates\tCargo.toml\tnot TOML")


class Conformance(Fixture):
    def test_a_suite_has_its_floor_and_its_crate(self):
        suite = self.about("kb:suite-w3c-turtle-1-1")
        for part in ("pkg:floor 7", "pkg:isExtension false", 'pkg:floorBasis "pass"',
                     r'rdfs:comment "a \"note\""', "dcterms:isPartOf kb:crate-alpha"):
            self.assertIn(part, suite)
        self.assertIn("pkg:isExtension true", self.about("kb:suite-own-ideas"))
        self.assertEqual(self.ttl.count("a pkg:ConformanceSuite "), 2)

    def test_a_row_that_cannot_be_read_is_skipped_and_reported(self):
        found = {(w.rsplit("/", 1)[1], d) for w, d in self.reported("skipped", "conformance")}
        self.assertEqual(found, {
            ("2", "W3C Turtle 1-1: a second suite with this name"),
            ("3", "Text floor: the floor is not a count"),
            ("4", "Bool floor: the floor is not a count"),
            ("5", "No extension flag: does not say if it is an extension"),
            ("6", "no label"),
            ("7", "no label"),
        })

    def test_an_unknown_crate_is_reported_and_not_written(self):
        self.assertEqual({d for _, d in self.reported("dangling", "conformance")}, {"crate nobody"})
        self.assertNotIn("dcterms:isPartOf", self.about("kb:suite-own-ideas"))

    def test_a_file_that_is_no_scoreboard_is_skipped(self):
        for text in ("{", "[]", '{"suites": 3}', '{"other": []}', b"\xff"):
            ttl, report = build(FIXTURE | {tr.SCOREBOARD: text})
            self.assertNotIn("a pkg:ConformanceSuite ", ttl)
            self.assertIn(f"skipped\tconformance\t{tr.SCOREBOARD}\t", report)


class Inputs(unittest.TestCase):
    def test_the_header_is_what_the_query_tool_expects(self):
        # `freshness_reads_the_header_the_ingest_writes` in tests/tree_graph.rs has the same.
        with tempfile.TemporaryDirectory() as tmp:
            tree = tr.Tree(str(write_tree(Path(tmp), {
                "in/b.md": "123456789", "in/a.md": "", "in/.hidden": "x"})))
            self.assertEqual(tree.list("in"), ["a.md", "b.md"])
            tree.read("in/b.md")
            tree.read("in/gone.md")
            self.assertEqual(tree.header(), (
                "# dir 4b296d2c in\n# file cbf43926 in/b.md\n# file - in/gone.md\n"
            ))

    def test_every_file_that_is_read_is_an_input(self):
        ttl, _ = build(FIXTURE)
        listed = set(re.findall(r"^# file \S+ (.+)$", ttl.split("@prefix", 1)[0], re.MULTILINE))
        unread = {"skills/shapes/NOTES.md", "research/data.json", "crates/out/Cargo.toml",
                  "crates/empty/notes.txt", "crates/gamma/README.md"}
        self.assertEqual(set(FIXTURE) - listed, unread)

    def test_both_tools_look_in_the_same_place(self):
        rust = (ROOT / "crates/sparq-kb/src/query/tree.rs").read_text(encoding="utf-8")
        self.assertIn(f'pub const TREE_GRAPH: &str = "{tr.TREE_GRAPH}";', rust)


class Tasks(unittest.TestCase):
    """The committed projection of the task list."""

    def project(self, *issues: tuple[str, str, list[tuple[str, str]]]) -> tuple[str, dict]:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "issues.jsonl")
            path.write_text("".join(json.dumps({
                "_type": "issue", "id": i, "title": i, "status": status,
                "dependencies": [
                    {"issue_id": i, "depends_on_id": b, "type": t} for t, b in edges],
            }) + "\n" for i, status, edges in issues))
            lines, stats = ingest_pkg.project_beads(path)
        return "\n".join(lines), stats

    def test_a_dependency_is_written_in_both_directions(self):
        for kind in ("blocks", "blocked-by"):
            ttl, stats = self.project(("a", "open", [(kind, "b")]), ("b", "open", []))
            self.assertIn("pkg:dependsOn kb:task-b", subject(ttl, "kb:task-a"))
            self.assertIn("pkg:blockedBy kb:task-a", subject(ttl, "kb:task-b"))
            self.assertEqual(stats["deps_emitted"], 1)
            self.assertEqual(ttl.count("pkg:dependsOn") + ttl.count("pkg:blockedBy"), 2)

    def test_a_stale_edge_is_left_out_in_both_directions(self):
        for kind in ("blocks", "blocked-by"):
            ttl, stats = self.project(("a", "open", [(kind, "b")]), ("b", "closed", []))
            self.assertEqual(stats["stale"], [("a", "b")])
            self.assertNotIn("pkg:dependsOn", ttl)
            self.assertNotIn("pkg:blockedBy", ttl)

    def test_a_dependency_on_an_unknown_task_is_left_out(self):
        ttl, stats = self.project(("a", "open", [("blocks", "gone")]))
        self.assertNotIn("gone", ttl)
        self.assertEqual(stats["deps_emitted"], 0)

    def test_an_edge_recorded_twice_counts_once(self):
        ttl, stats = self.project(
            ("a", "open", [("blocks", "b"), ("blocked-by", "b")]), ("b", "open", []))
        self.assertEqual((ttl.count("pkg:dependsOn"), ttl.count("pkg:blockedBy")), (1, 1))
        self.assertEqual(stats["deps_emitted"], 1)


class ContributorGuide(unittest.TestCase):
    """Exercise the live read paths without running or re-freezing the benchmark."""

    def test_finding_citations_resolve_at_their_original_urls(self):
        root = (ROOT / "AGENTS.md").read_text()
        for source in ("agents-findings.yaml.ld", "agents-findings.ttl", "pkg-instances.ttl"):
            with self.subTest(source=source):
                anchors = set(re.findall(r'AGENTS\.md#([\w-]+)', (INGEST / source).read_text()))
                self.assertTrue(anchors)
                for anchor in anchors:
                    self.assertEqual(root.count(f'id="{anchor}"'), 1, anchor)

    def test_guide_map_and_local_links(self):
        charter = ROOT / "AGENTS.md"
        guides = sorted((ROOT / "docs/contributing").glob("*.md"))
        self.assertTrue(guides)
        for guide in guides:
            self.assertIn(f"]({guide.relative_to(ROOT)})", charter.read_text())
        for doc in [charter, *guides]:
            for url in re.findall(r'\]\(([^)]+)\)', doc.read_text()):
                if url.startswith(("https://", "http://")):
                    continue
                path, _, fragment = url.partition("#")
                target = doc.parent / path if path else doc
                with self.subTest(doc=doc.name, url=url):
                    self.assertTrue(target.exists())
                    if fragment:
                        headings = re.findall(r"^#+ (.+)$", target.read_text(), re.M)
                        self.assertIn(fragment, [
                            re.sub(r"[^\w -]", "", h.lower()).replace(" ", "-") for h in headings
                        ])

    def test_dogfood_reader_and_grader_find_the_same_sections(self):
        dogfood = ROOT / "bench/pkg-dogfood"
        previous_path = sys.path.copy()
        sys.path.insert(0, str(dogfood))
        try:
            import grade
            import run
        finally:
            sys.path[:] = previous_path
        expected = {
            "## Contribution workflow": "ci-fast",
            "## Orchestration — delegate": "worktree",
            "## Post-batch re-evaluation": "forge_gates",
            "## Skills — how to USE": "sparql-query",
        }
        seen = set()
        for line in (dogfood / "tasks/tasks.jsonl").read_text().splitlines():
            task = json.loads(line)
            arm = task["armA"]
            if arm.get("doc") != "AGENTS.md":
                continue
            with self.subTest(task=task["id"]):
                start = arm["section"]
                section = run.slice_section(run.AGENTS, start, arm.get("section_to"))
                self.assertIn(expected[start], section)
                self.assertEqual(grade.armA_answer_text(task), section)
                seen.add(start)
        self.assertEqual(seen, set(expected))
        with tempfile.TemporaryDirectory() as tmp:
            doc = Path(tmp) / "AGENTS.md"
            doc.write_text("## Contribution workflow\noriginal\n## Automated review\nother\n")
            self.assertEqual(run.slice_section(doc, "## Contribution workflow", "## Automated review"),
                             "## Contribution workflow\noriginal\n")
            self.assertEqual(run.slice_section(doc, "## Unknown", None), "")


class ThisRepository(unittest.TestCase):
    """The counts, taken from the tree in another way than the readers take them."""

    @classmethod
    def setUpClass(cls):
        cls.ttl, cls.report, _ = tr.build(str(ROOT))

    def skipped(self, reader: str, where: str = "") -> int:
        return len(re.findall(rf"^skipped\t{reader}\t[^\t]*{where}\t", self.report, re.MULTILINE))

    def nodes(self, pattern: str) -> int:
        return len(re.findall(rf"^{pattern}", self.ttl, re.MULTILINE))

    def test_nothing_is_lost_without_a_report(self):
        skills = len(list((ROOT / "skills").rglob("SKILL.md")))
        records = len(list((ROOT / "research").rglob("*.md")))
        manifests = len(list((ROOT / "crates").glob("*/Cargo.toml")))
        registry = (ROOT / "crates/sparq-conformance/src/scoreboard.rs").read_text(encoding="utf-8")
        suites = len(re.findall(r"^    Suite \{", registry.split("pub const SUITES", 1)[1], re.M))
        for name, in_graph, skipped, on_disk in (
            ("skills", self.nodes(r"kb:skill-\S+ a pkg:Source "), self.skipped("skills"), skills),
            ("records", self.nodes(r"kb:doc-research-\S+ a pkg:Source "),
             self.skipped("research"), records),
            ("crates", self.nodes(r"kb:crate-\S+ a pkg:Crate "),
             self.skipped("crates", "Cargo.toml"), manifests),
            ("suites", self.nodes(r"kb:suite-\S+ a pkg:ConformanceSuite "),
             self.skipped("conformance"), suites),
        ):
            with self.subTest(name):
                self.assertGreater(in_graph, 0)
                self.assertEqual(in_graph + skipped, on_disk)


if __name__ == "__main__":
    if sys.argv[1:] == ["--update-golden"]:
        tr.write(str(GOLDEN), build(FIXTURE)[0])
        print(f"wrote {GOLDEN}")
    else:
        unittest.main()
