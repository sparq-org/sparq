"""Run the same-box scripts with tiny local inputs, real HTTP and no installed engines."""

import contextlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs

ROOT = Path(__file__).resolve().parents[2]
HTTP = {"sparq-server": "sparq", "oxigraph-serve": "oxigraph", "fuseki": "fuseki",
        "qlever": "qlever", "virtuoso": "virtuoso"}


class Endpoint(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_POST(self):
        data = self.rfile.read(int(self.headers.get("Content-Length", 0))).decode()
        query = parse_qs(data).get("query", [data])[0]
        with (self.server.root / "requests").open("a") as log:
            print(self.path, query.strip(), file=log)
        if "STALL" in query or self.server.fault == "stalled-probe":
            # Only the client's timeout (or a signal) can finish this request.
            self.connection.settimeout(30)
            self.connection.recv(1)
            return
        if self.server.fault == "never" or "FAIL" in query:
            self.send_error(503)
            return
        if "ASK" in query:
            index_missing = self.server.fault == "index" and "withinCircle" in query
            result = {"boolean": "FALSE" not in query and not index_missing}
        elif "nearest_k" in query:
            k = int(query.split("nearest_k")[1].split()[0])
            result = {"results": {"bindings": [{"e": {"value": f"urn:{i}"}} for i in range(k)]}}
        else:
            result = {"results": {"bindings": [{"n": {"value": "7"}}]}}
        payload = json.dumps(result).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    do_GET = do_POST


def endpoint(root, fault, port=0):
    server = ThreadingHTTPServer(("127.0.0.1", port), Endpoint)
    server.root, server.fault = root, fault
    return server


# The container client records lifecycle events. Only a detached run creates a server.
DOCKER = r'''
echo "$*" >> "$BOX/docker.log"
case "$1" in
  info|pull) ;;
  run)
    if [[ " $* " == *" -d "* ]]; then
      if [[ "$FAULT" == collision ]]; then exit 125; fi
      while [[ $1 != --cidfile ]]; do shift; done
      echo test-id > "$2"
      echo test-id > "$BOX/container"
      if [[ "$FAULT" == starting ]]; then
        echo "$$" >> "$BOX/pids"
        echo STALL > "$BOX/requests"
        exec /bin/sleep 30
      fi
      echo test-id
    elif [[ "$*" == *hdt-cpp* ]]; then
      for v in "$@"; do
        if [[ "$v" == *:/hdt-out && $FAULT != missing-output ]]; then cp data.nt "${v%:*}/hdt-cpp.nt"; fi
      done
      if [[ $FAULT == timings ]]; then echo 'HDT_CPP_ITER_NS 3000'; fi
      [[ $FAULT == no-clock ]] || echo 'HDT_CPP_ITER_NS 1000'
      exit 0
    fi ;;
  inspect)
    if [[ "$*" == *RepoDigests* ]]; then echo test-image
    elif [[ -e "$BOX/container" && ${!#} == test-id && $FAULT != dead ]]; then echo true
    else echo false; fi ;;
  exec)
    [[ "$*" == *"isql 1111 "* ]] || exit 2
    [[ "$FAULT" != never ]] || exit 1
    if [[ $FAULT == empty-store ]]; then printf 'count\nINTEGER\n0\n1 Rows. -- 5 msec.\n'
    elif [[ $FAULT == loaded-store ]]; then printf '7\n1 Rows. -- 0 msec.\n'
    else echo 7; fi ;;
  logs) echo 'last container diagnostic' >&2 ;;
  rm|stop)
    [[ $(cat "$BOX/container") == "${!#}" ]] || exit 2
    rm "$BOX/container" ;;
  *) exit 2 ;;
esac
'''

# Each local server is the runner's own child. A health probe is a separate invocation.
NATIVE = r'''
case "$1" in
  load) exit 0 ;;
  --health-probe) exec curl -sf --max-time 1 "http://$3/" ;;
  -version) echo test-java; exit 0 ;;
  -jar)
    if [[ $2 == hermit.jar ]]; then echo "${HERMIT_REPLY:-true}"; exit 0; fi
    if [[ $2 == openllet.jar ]]; then echo "${OPENLLET_REPLY:-Consistent: Yes}"; exit 0; fi ;;
esac
case "$*" in
  *--version) echo ELK test; exit 0 ;;
  *--classify\ --output*) cp "$BOX/elk-taxonomy" "${!#}"; exit 0 ;;
esac
while [[ $# -gt 0 ]]; do
  case "$1" in
    --addr|--bind) port="${2##*:}" ;;
    --port|-p) port=$2 ;;
    --port=*) port=${1#*=} ;;
  esac
  shift
done
echo "$$" >> "$BOX/pids"
echo 'last process diagnostic' >&2
[[ $FAULT != dead ]] || exit 3
if [[ $FAULT == java-dead && ${0##*/} == java ]]; then exit 3; fi
if [[ $FAULT == stubborn ]]; then trap '' TERM; fi
exec python3 "$STANDIN" --serve "$port"
'''


# A small ontology in OBO, ELK's taxonomy of it (direct super-classes) and sparq's pairs (all).
EL_OBO = """format-version: 1.2

[Term]
id: GO:1
is_a: GO:2 {source="x"} ! two
relationship: part_of GO:3
relationship: has_part GO:3 {cardinality="1"}
disjoint_from: GO:4

[Term]
id: GO:2
is_a: GO:3

[Term]
id: GO:4
intersection_of: GO:2
intersection_of: part_of GO:3

[Term]
id: GO:5
intersection_of: GO:2
intersection_of: part_of GO:3 {all_only="true"}

[Term]
id: GO:6
is_a: GO:5
is_obsolete: true

[Typedef]
id: part_of
xref: BFO:0000050
is_transitive: true
domain: GO:3
is_a: overlaps

[Typedef]
id: overlaps
range: GO:3
is_symmetric: true
holds_over_chain: part_of overlaps

[Typedef]
id: tag
is_metadata_tag: true
"""
EL_OBO_AXIOMS = """
DisjointClasses(GO_1 GO_4)
EquivalentClasses(GO_4 ObjectIntersectionOf(ObjectSomeValuesFrom(BFO_0000050 GO_3) GO_2))
ObjectPropertyDomain(BFO_0000050 GO_3)
ObjectPropertyRange(go#overlaps GO_3)
SubClassOf(GO_1 GO_2)
SubClassOf(GO_1 ObjectSomeValuesFrom(BFO_0000050 GO_3))
SubClassOf(GO_2 GO_3)
SubObjectPropertyOf(BFO_0000050 go#overlaps)
SubObjectPropertyOf(ObjectPropertyChain(BFO_0000050 go#overlaps) go#overlaps)
TransitiveObjectProperty(BFO_0000050)
""".split("\n")[1:-1]
EL_TAXONOMY = """Prefix(owl:=<http://www.w3.org/2002/07/owl#>)
Declaration(Class(<urn:a>))
SubClassOf(<urn:a> <urn:b>)
SubClassOf(<urn:b> <urn:c>)
SubClassOf(<urn:c> owl:Thing)
EquivalentClasses(owl:Nothing <urn:none>)
"""
EL_PAIRS = """urn:a\turn:b
urn:a\turn:c
urn:b\turn:c
urn:none\thttp://www.w3.org/2002/07/owl#Nothing
urn:none\turn:a
"""


def put(path, text="", executable=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    if executable:
        path.chmod(0o755)


def stub(path, body):
    put(path, "#!/bin/bash\nset -eu\n" + body + "\n", True)


def fixtures(box):
    # An allow-list keeps a missing stub from falling through to a real docker, git or JVM.
    bin_dir = box / "bin"
    bin_dir.mkdir()
    for tool in ("awk basename bash cat chmod cp cut diff dirname env find grep head ls mkdir mv "
                 "readlink rm sed seq sha256sum sort tail timeout tr wc").split():
        (bin_dir / tool).symlink_to(shutil.which(tool, path=os.defpath))
    (bin_dir / "python3").symlink_to(sys.executable)
    stub(bin_dir / "curl", r'''
case "${!#}" in
  http://127.0.0.1:*|http://localhost:*) exec "$CURL" -q --noproxy '*' "$@" ;;
  *) echo "non-loopback URL" >> "$BOX/unexpected"; exit 2 ;;
esac''')
    stub(bin_dir / "docker", DOCKER)
    stub(bin_dir / "df", 'echo "${FREE_GB:-100}G"')
    stub(bin_dir / "date", 'case "$*" in *%Y*) echo 20000101T000000Z;; *) echo 100;; esac')
    stub(bin_dir / "git", '[[ "$*" == *rev-parse* ]] && echo fixture')
    stub(bin_dir / "cargo", "exit 0")
    stub(bin_dir / "tdb2.tdbloader", "exit 0")
    stub(bin_dir / "sleep", 'echo "$1" >> "$BOX/sleeps"; exec /bin/sleep 0.05')
    stub(bin_dir / "mktemp", r'''
dest="${!#}"
if [[ $dest != "$BOX/"* ]]; then dest="$TMPDIR/${dest##*/}"; fi
dest="${dest/XXXXXX/fixture}"
if [[ $1 == -d ]]; then mkdir "$dest"; else : > "$dest"; fi
echo "$dest" >> "$BOX/scratch"
echo "$dest"''')
    for name in ("java", "sparq-server", "oxigraph", "fuseki-server"):
        stub(bin_dir / name, NATIVE)
    # Pin inputs to the timers, never rewrite a TSV or JSON result in the test.
    put(box / "sitecustomize.py", """
import itertools, os, sys, time
time.perf_counter = itertools.count(0, float(os.environ.get("TICK", "0.000125"))).__next__
time.gmtime = lambda: time.struct_time((2000, 1, 1, 0, 0, 0, 5, 1, 0))
if sys.argv[0].endswith("http_sparql_adapter.py") or (len(sys.argv) > 1 and sys.argv[1].endswith("/bench-adapters")):
    with open(os.environ["BOX"] + "/pids", "a") as f:
        print(os.getpid(), file=f)
""")
    put(box / "data.nt", "<urn:a> <urn:p> <urn:b> .\n")
    put(box / "test.hdt")
    put(box / "jena/fuseki-server.jar")
    stub(box / "jena/bin/riot", 'cat "$2"')
    for name in ("lubm", "shacl", "geo"):
        stub(box / f"bench/{name}/gen.sh", "echo data.nt; " + ("echo data.nt" if name == "lubm" else ":"))
    for name in ("shapes", "shapes-sparql"):
        put(box / f"bench/shacl/{name}/{name}.ttl")
    stub(bin_dir / "sparq-cli", "echo 'reasoned [Rdfs]: 2 -> 3 triples (+1 entailed) in 0.001s' >&2")
    examples = box / "target/release/examples"
    stub(examples / "bench_oracle", "printf 'snikmeta_triples\t1\ttriples\n'")
    stub(examples / "bench_shacl", "printf 'shape\t0\t1\ttrue\t1\t2\n'")
    stub(examples / "bench_text", "printf 'and_terms\t7\t1\n'")
    stub(examples / "reason_el_real_bench",
         "cp \"$BOX/el-pairs\" \"$3\"; echo 'subsumptions=3 classify_s=0.5'")
    put(box / "gather/go-pinned/src/ontology/go-edit.obo", EL_OBO)
    put(box / "elk-taxonomy", EL_TAXONOMY)
    put(box / "el-pairs", EL_PAIRS)
    stub(examples / "ore_bench", "echo 'profile=ALCH verdict=consistent'")
    stub(examples / "ql_npd_requiem_bench", "printf 'npd\tq1\tok\t3\t2\t1\t1\t1\t1\t7\t1\t1\n'")
    put(box / "hermit.jar")
    put(box / "openllet.jar")
    put(box / "ore/a.owl", "tiny ontology")
    put(box / "gather/npd-benchmark/npd.owl", "tiny ontology")
    put(box / "gather/npd-benchmark/q1.rq", "SELECT ?x WHERE {}")
    put(box / "gather/npd-benchmark/test.obda")
    put(box / "gather/ontop-ans-q1.csv", "x\nstale\n")

    put(box / "gather/npd-sparq.tsv", "npd\tq1\tok\t3\t2\t1\t1\t1\t1\t7\t1\t1\n")
    stub(bin_dir / "ontop", r"""
if [[ $1 == materialize ]]; then exit 1; fi
case "$FAULT" in
  unbound) printf 'x\n\n2\n3\n4\n5\n6\n7\n' > "${!#}" ;;
  fewer) printf 'x\na\n' > "${!#}" ;;
  no-csv) exit 0 ;;
  short-csv) printf 'x\n"unfinished\n' > "${!#}" ;;
  *) printf 'x\n"a,b\nc"\n2\n3\n4\n5\n6\n7\n' > "${!#}" ;;
esac""")
    stub(bin_dir / "bad-shacl", r"printf 'shape\tERROR\ttimeout\tna\tna\tna\n'")
    stub(bin_dir / "empty", "exit 0")
    stub(box / "py/bin/python", r"printf 'shape\t0\t2\t0\tna\t1\n'")
    stub(box / "scripts/bench/fts-corpus-gen/target/release/fts-corpus-gen",
         'if [[ $1 == queries ]]; then printf "term1\\tterm2\\n"; else cat data.nt; fi')
    put(box / "bench/fts/queries-jena-text/pairs.tsv", "term1\tterm2\n")
    for wl in ("and_terms", "or_terms", "phrase", "prefix4"):
        put(box / f"bench/fts/queries-jena-text/{wl}.rq.tmpl", "SELECT (COUNT(*) AS ?n) WHERE {}")
    stub(examples / "bench_geo", r'''
if [[ $1 == nearest-ids ]]; then
  for ((i=0; i<$3; ++i)); do echo "<urn:$i>"; done
else printf 'sample\t7\t1\n'; fi''')
    stub(box / "bench/geo/run.sh", "printf 'within10km\t7\t1\nnearest_k10\t10\t1\nnearest_k100\t100\t1\n'")
    for wl in ("within10km", "within50km", "nearest_k10", "nearest_k100", "geof_within", "within10km_indexed"):
        put(box / f"bench/geo/queries-jena/{wl}.rq", f"SELECT * WHERE {{}} # {wl}")
    stub(box / "bench/geo/geographica.sh", "echo data.nt")
    put(box / "bench/geo/queries-geographica/sample.jena.rq", "SELECT * WHERE {}")
    put(box / "bench/geo/queries-geographica/expected-geographica.tsv", "sample\t7\n")
    for name in ("scripts/bench-adapters/http_sparql_adapter.py", "scripts/bench/jena-text-fts-driver.py",
                 "scripts/bench/el_ontology.py", "bench/pss-update-set/compare.py"):
        (box / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, box / name)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return str(s.getsockname()[1])


@contextlib.contextmanager
def container_endpoint(box, fault):
    with endpoint(box, fault) as server:
        thread = threading.Thread(target=server.serve_forever, args=(0.02,))
        thread.start()
        try:
            yield str(server.server_port)
        finally:
            server.shutdown()
            thread.join()


def run_case(box, name, *, offline=False, queries=None, fault="", send=None, args=(), iters="2", **settings):
    fixtures(box)
    script = Path("scripts") / ("" if name in HTTP else "bench") / f"{name}-same-box.sh"
    # These two gather caches have fixed absolute paths. Relocate just the caches.
    source = (ROOT / script).read_text().replace(f'GATHER="/tmp/{name}-gather"', 'GATHER="$BOX/gather"')
    put(box / script, source)
    put(box / "scripts/lib/same-box.sh", (ROOT / "scripts/lib/same-box.sh").read_text())
    (box / "out").mkdir()
    (box / "tmp").mkdir()
    if name in HTTP:
        for i, query in enumerate(queries or ["SELECT * WHERE {}", "ASK {} # FALSE"]):
            put(box / f"queries/q{i}.rq", query)
        args = ("data.nt", "nt", "queries", iters, "out/rows.tsv")
    if offline:
        if fault == "pairs":
            put(box / "bench/fts/queries-jena-text/pairs.tsv", "other\tpair\n")
        if name == "materialize":
            put(box / "scripts/bench-adapters/nemo_adapter.py", 'print("nemo\\t3\\t1")')
        if fault == "gen-failed":
            stub(box / f"bench/{'lubm' if name == 'materialize' else name}/gen.sh",
                 "echo data.nt; echo data.nt; exit 1")
        if fault == "drift":
            stub(box / "bin/sparq-cli", """
n=3
if [[ -f first ]]; then n=4; fi
: > first
echo "reasoned [Rdfs]: 2 -> $n triples (+1 entailed) in 0.001s" >&2""")
        if fault == "match":
            stub(box / "py/bin/python", r"printf 'shape\t0\t2\t1\tna\t1\n'")
        if fault == "stale":
            put(box / "gather/npd-queries/old.rq", "ASK {}")
        put(box / "scripts/bench-adapters/http_sparql_adapter.py", """
def do_query(*args): return 7
def parse_sparql_json(n): return {"count_value": n}
if __name__ == "__main__": print("virtuoso\t7\t1")
""")
        put(box / "scripts/bench/jena-text-fts-driver.py", 'print("and_terms\t7\t1")')
        settings["JENA_TEXT_ENDPOINT"] = "fixture"
    get_port = (lambda: "0") if offline else free_port
    with (contextlib.nullcontext("0") if offline else container_endpoint(box, fault)) as port:
        env = dict(PATH=str(box / "bin"), BOX=box, TMPDIR=box / "tmp", PYTHONPATH=box, LC_ALL="C",
                   STANDIN=Path(__file__).resolve(), CURL=shutil.which("curl"), FAULT=fault,
                   OUT_DIR="out", GATHER=box / "gather", ONLY="sparq", TIMEOUT_S="5",
                   ORE_CORPUS_DIR="ore", REASON_EL_ONTOLOGIES="go", GO_COMMIT="pinned", REASON_QL_SUITES="npd",
                   JENA_HOME=box / "jena", FUSEKI_DIR=box / "jena", FUSEKI_FETCH="0",
                   FUSEKI_GEO_JAR=box / "jena/fuseki-server.jar", GEO_FETCH_JENA="0",
                   FUSEKI_STOP_S="1", GEO_SMOKE="1", GEO_GEOGRAPHICA="1", GG_WORKLOADS="sample",
                   HDT_ARCHIVE="test.hdt", HDT_ITERS="1", SHACL_UNIVS="1", SHACL_ITERS="1",
                   LUBM_UNIVS="2", MAT_ITERS="1", CLI=box / "bin/sparq-cli",
                   FTS_N="7", FTS_ITERS="1", JENA_TEXT_PORT=get_port(), SPARQ_PORT=get_port(),
                   FUSEKI_PORT=port if settings.get("FUSEKI_BACKEND") == "docker" else get_port(),
                   INDEX_FUSEKI_PORT=get_port(), GG_FUSEKI_PORT=get_port(),
                   SPARQ_SERVER_BIN=box / "bin/sparq-server", SPARQ_BIN=box / "bin/sparq-server",
                   OXIGRAPH_BIN=box / "bin/oxigraph", SPARQ_HTTP_PORT=get_port(),
                   OXIGRAPH_HTTP_PORT=get_port(), OXI_PORT=port, QLEVER_PORT=port,
                   VIRTUOSO_HTTP_PORT=port, VIRTUOSO_ISQL_PORT="19111")
        env.update(settings)
        with subprocess.Popen(["bash", script, *args], cwd=box, env=env, start_new_session=True,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            try:
                if send:
                    end = time.monotonic() + 6
                    while not (box / "requests").exists() or "STALL" not in (box / "requests").read_text():
                        if proc.poll() is not None or time.monotonic() >= end:
                            raise AssertionError("the slow query was never reached")
                        time.sleep(0.01)
                    proc.send_signal(send)
                stdout, stderr = proc.communicate(timeout=6 if send or fault == "stalled-probe" else 12)
            finally:
                if proc.poll() is None:
                    os.killpg(proc.pid, signal.SIGKILL)
    return subprocess.CompletedProcess(proc.args, proc.returncode, stdout, stderr)


def check_sharing(test, path):
    code = "\n".join(line for line in path.read_text().splitlines()
                     if not line.lstrip().startswith("#")).replace("\\\n", " ")
    # Ignore the embedded Python envelope writers and their loops.
    code = re.sub(r"(?ms)<<\s*['\"]?(\w+)['\"]?[^\n]*\n.*?^\1$", "", code)
    test.assertRegex(code, r'(?m)^\s*(?:source|\.)\s+.*lib/same-box\.sh')
    for name in ("sb_init", "sb_scratch"):
        test.assertRegex(code, rf"(?m)^\s*{name}\s+\S")
    # These belong to the library, including polls that use a different probe.
    test.assertNotRegex(code, r"(?m)(?:^|[\s;|&({])(?:trap|(?:\S*/)?(?:df|mktemp|sleep)|kill\s+-0)\s")
    test.assertNotRegex(code, r"(?m)^\s*(?:function\s+)?(?:sb_\w+|wait_\w*ready|cleanup)\s*\(\s*\)")
    # A download loop may run curl. A readiness loop tests its result or polls a probe.
    for match in re.finditer(r"(?ms)(?:^|[;{])\s*(?:while|until|for)\b.*?\bdone\b", code):
        test.assertNotRegex(match.group(), r"(?i)(?:while|until|if)\s+!?\s*curl\b|"
                            r"\bcurl\b[^\n]*(?:&&|localhost|127\.0\.0\.1)|--health-probe|"
                            r"\bdocker\s+(?:ps|inspect)|(?<![-\w])\w*(?:probe|ready)\w*(?![-\w])")


class Sharing(unittest.TestCase):
    def test_all_runners_share_the_library(self):
        scripts = sorted((ROOT / "scripts").rglob("*-same-box.sh"))
        self.assertTrue(scripts)
        for script in scripts:
            with self.subTest(script=script.name):
                check_sharing(self, script)

    def test_teardown_preserves_status_and_arguments_even_when_a_step_fails(self):
        result = subprocess.run(["bash", "-c", r"""
set -euo pipefail
source scripts/lib/same-box.sh
sb_init example
sb_defer printf '<%s><%s>\n' 'one argument' ''
sb_defer false
sb_defer printf '%s\n' '$(exit 99)'
log started
exit 23
"""], cwd=ROOT, capture_output=True)
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertEqual(result.stdout, b"$(exit 99)\n<one argument><>\n")
        self.assertIn(b"[example] started", result.stderr)


class ElOntology(unittest.TestCase):
    def run_tool(self, *args):
        return subprocess.run([sys.executable, ROOT / "scripts/bench/el_ontology.py", *args],
                              capture_output=True, text=True)

    def test_both_forms_hold_the_same_axioms(self):
        with tempfile.TemporaryDirectory() as directory:
            box = Path(directory)
            put(box / "x.obo", EL_OBO)
            result = self.run_tool("convert", box / "x", box / "x.obo")
            self.assertEqual(result.returncode, 0, result.stderr)
            short = (box / "x.ofn").read_text().replace("<http://purl.obolibrary.org/obo/", "").replace(">", "")
            axioms = [line for line in short.splitlines()
                      if not line.startswith(("Prefix", "Ontology", "Declaration", ")"))]
            self.assertEqual(sorted(axioms), EL_OBO_AXIOMS)
            triples = (box / "x.nt").read_text()
            for predicate, count in (("rdf-schema#subClassOf", 3), ("owl#equivalentClass", 1),
                                     ("owl#disjointWith", 1), ("owl#intersectionOf", 1),
                                     ("owl#someValuesFrom", 2), ("rdf-schema#subPropertyOf", 1),
                                     ("owl#propertyChainAxiom", 1), ("rdf-schema#domain", 1),
                                     ("rdf-schema#range", 1), ("owl#TransitiveProperty", 1),
                                     ("22-rdf-syntax-ns#first", 4)):
                self.assertEqual(triples.count(predicate + ">"), count, predicate)
        self.assertEqual(json.loads(result.stdout)["left_out"], {
            "qualified relationship": 1, "qualified intersection_of": 1, "is_symmetric": 1})

    def test_every_difference_is_found(self):
        nothing = "urn:none\thttp://www.w3.org/2002/07/owl#Nothing\n"
        for pairs, agree in ((EL_PAIRS, True), (EL_PAIRS.replace("urn:a\turn:c\n", ""), False),
                             (EL_PAIRS + "urn:c\turn:a\n", False), (EL_PAIRS.replace(nothing, ""), False)):
            with self.subTest(pairs=pairs), tempfile.TemporaryDirectory() as directory:
                put(Path(directory) / "taxonomy", EL_TAXONOMY)
                put(Path(directory) / "pairs", pairs)
                result = self.run_tool("compare", f"{directory}/taxonomy", f"{directory}/pairs")
                self.assertEqual(json.loads(result.stdout)["agree"], agree)
                self.assertEqual(result.returncode, 0 if agree else 1)


class Runners(unittest.TestCase):
    def case(self, name, expected=0, **kwargs):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        box = Path(directory.name)
        result = run_case(box, name, **kwargs)
        self.assertEqual(list((box / "tmp").iterdir()), [])
        if (box / "scratch").exists():
            for path in (box / "scratch").read_text().splitlines():
                self.assertFalse(Path(path).exists(), path)
        self.assertFalse((box / "unexpected").exists())
        self.assertFalse((box / "container").exists(), "detached server was not removed")
        if (box / "docker.log").exists():
            calls = (box / "docker.log").read_text().splitlines()
            starts = [c for c in calls if c.startswith("run -d ")]
            stops = [c for c in calls if c.startswith(("rm -f ", "stop "))]
            if kwargs.get("fault") == "collision":
                self.assertTrue(starts)
                self.assertEqual(stops, [])
            else:
                self.assertEqual(len(starts), len(stops), calls)
        if (box / "pids").exists():
            for pid in (box / "pids").read_text().split():
                with self.assertRaises(ProcessLookupError, msg=f"left child {pid} running"):
                    os.kill(int(pid), 0)
        self.assertEqual(result.returncode, expected, result.stderr.decode())
        return box, result.stderr

    def test_http_layout_and_load_sidecars(self):
        for name in HTTP:
            for profile in ("0", "1"):
                with self.subTest(name=name, profile=profile):
                    box, _ = self.case(name, HTTP_PROFILE=profile)
                    time_fields = "125.0" if name == "qlever" else "125"
                    if profile == "1":
                        time_fields = "250\t125\t250\t125"
                    rows = f"q0\t1\t{time_fields}\nq1\t0\t{time_fields}\n"
                    self.assertEqual((box / "out/rows.tsv").read_bytes(), rows.encode())
                    sidecar = box / "out/rows.tsv.load_s"
                    if name in ("sparq-server", "oxigraph-serve"):
                        self.assertEqual(sidecar.read_bytes(), b"0.000\n")
                    else:
                        self.assertFalse(sidecar.exists())
                    repeats = 4 if profile == "1" else 2
                    self.assertEqual((box / "requests").read_text().count("FALSE"), repeats)
                    if name == "virtuoso":
                        self.assertIn("-p 19111:1111", (box / "docker.log").read_text())
        box, _ = self.case("fuseki", FUSEKI_BACKEND="docker")
        self.assertEqual((box / "out/rows.tsv").read_bytes(), b"q0\t1\t125\nq1\t0\t125\n")

    def test_optional_client_gets_a_running_server_and_keeps_its_status(self):
        for name in HTTP:
            for status in (0, 7):
                with self.subTest(name=name, status=status):
                    directory = tempfile.TemporaryDirectory()
                    self.addCleanup(directory.cleanup)
                    client = Path(directory.name) / "client"
                    # The second argument is the server's PID or its container's name.
                    stub(client, 'if [[ $2 =~ ^[0-9]+$ ]]; then kill -0 "$2"; else [[ -e $BOX/container ]]; fi\n'
                                 f'echo "$1" > "$BOX/client"\nexit {status}')
                    box, _ = self.case(name, status, SAME_BOX_CLIENT=client)
                    self.assertRegex((box / "client").read_text(), r"^http://(?:127\.0\.0\.1|localhost):\d+/")
                    self.assertFalse((box / "out/rows.tsv").exists())

    def test_qlever_preserves_fractional_timing(self):
        box, _ = self.case("qlever", TICK="0.0001254")
        self.assertEqual((box / "out/rows.tsv").read_bytes(), b"q0\t1\t125.4\nq1\t0\t125.4\n")

    def test_only_oxigraph_accepts_zero_iterations(self):
        for name in HTTP:
            with self.subTest(name=name):
                box, _ = self.case(name, 0 if name == "oxigraph-serve" else 1, iters="0")
                if name == "oxigraph-serve":
                    self.assertEqual((box / "requests").read_text().count("FALSE"), 1)
                else:
                    self.assertFalse((box / "scratch").exists())

    def test_failed_and_stalled_queries_do_not_hide_later_results(self):
        for name, engine in HTTP.items():
            with self.subTest(name=name):
                box, _ = self.case(name, queries=["SELECT # FAIL", "ASK {} # STALL", "ASK {}"],
                                   **{engine.upper() + "_QUERY_TIMEOUT": "0.55"})
                last = "125.0" if name == "qlever" else "125"
                rows = f"q0\tERROR\t{engine}\nq1\tERROR\t{engine}\nq2\t1\t{last}\n"
                self.assertIn("STALL", (box / "requests").read_text())
                self.assertEqual((box / "out/rows.tsv").read_bytes(), rows.encode())
        box, _ = self.case("sparq-server", 1, queries=["ASK {} # FAIL"], HTTP_PROFILE="1")
        self.assertEqual((box / "out/rows.tsv").read_bytes(), b"q0\tERROR\tsparq\n")

    def test_dead_process_and_container_abort_early_with_logs(self):
        for name, diagnostic in (("sparq-server", "process"), ("qlever", "container")):
            with self.subTest(name=name):
                box, err = self.case(name, 1, fault="dead")
                self.assertIn(f"last {diagnostic} diagnostic".encode(), err)
                self.assertIn(b"exited during startup", err)
                if (box / "sleeps").exists():
                    self.assertLessEqual(len((box / "sleeps").read_text().splitlines()), 1)
                self.assertFalse((box / "out/rows.tsv").exists())

    def test_unready_server_has_finite_budget(self):
        box, err = self.case("qlever", 1, fault="never", QLEVER_READY_TIMEOUT="4")
        self.assertIn(b"not ready within 4s", err)
        self.assertIn(b"last container diagnostic", err)
        self.assertEqual(len((box / "requests").read_text().splitlines()), 2)
        self.assertFalse((box / "out/rows.tsv").exists())

    def test_stalled_probe_is_bounded(self):
        box, err = self.case("qlever", 1, fault="stalled-probe", QLEVER_READY_TIMEOUT="2")
        self.assertIn(b"last container diagnostic", err)
        self.assertEqual(len((box / "requests").read_text().splitlines()), 1)

    def test_detached_start_cleans_up_only_our_container(self):
        self.case("qlever", 1, fault="collision", QLEVER_NAME="occupied")
        box, _ = self.case("qlever", 130, fault="starting", send=signal.SIGTERM)
        self.assertIn("rm -f test-id", (box / "docker.log").read_text().splitlines())

    def test_teardown_reaps_a_server_that_ignores_term(self):
        self.case("sparq-server", fault="stubborn")

    def test_signal_during_query(self):
        for name, sig in (("sparq-server", signal.SIGTERM), ("qlever", signal.SIGINT)):
            with self.subTest(name=name, sig=sig):
                box, _ = self.case(name, 130, queries=["ASK {}", "ASK {} # STALL"], send=sig)
                first = b"125.0" if name == "qlever" else b"125"
                self.assertEqual((box / "out/rows.tsv").read_bytes(), b"q0\t1\t" + first + b"\n")

    def test_disk_check_precedes_load_and_start(self):
        for script in (ROOT / "scripts").rglob("*-same-box.sh"):
            name = script.name.removesuffix("-same-box.sh")
            with self.subTest(name=name):
                box, err = self.case(name, 1, FREE_GB="0")
                self.assertIn(b"free disk", err)
                self.assertFalse((box / "pids").exists())
                if (box / "docker.log").exists():
                    self.assertNotIn("run ", (box / "docker.log").read_text())
        for engine in ("qlever", "virtuoso", "fuseki"):
            _, err = self.case(engine, 1, FREE_GB="11", **{engine.upper() + "_MIN_FREE_GB": "12"})
            self.assertIn(b"floor 12 GB", err)

    def envelope(self, name, **kwargs):
        box, _ = self.case(name, **kwargs)
        path, = (box / "out").glob("*.json")
        return json.loads(path.read_bytes())

    def test_geo_counts_identity_and_second_family(self):
        box, _ = self.case("geo", ONLY="sparq jena-geosparql")
        docs = {doc["suite"]: doc for path in (box / "out").glob("*.json")
                for doc in [json.loads(path.read_bytes())]}
        self.assertEqual(docs["geo-geographica"]["jena_geosparql_tsv"], "sample\t7\t125")
        geo = docs["geo"]
        self.assertEqual(geo["statuses"], {"sparq": "ok", "jena-geosparql": "ok"})
        self.assertEqual(geo["count_crosscheck"]["within10km_indexed"]["jena-geosparql"], "7")
        for k in (10, 100):
            row = geo["count_crosscheck"][f"nearest_k{k}"]
            self.assertTrue(row["entity_ids_agree"])
            self.assertEqual(set(row["jena_entity_ids"]), {f"<urn:{i}>" for i in range(k)})

    def test_geo_checks_spatial_readiness_separately(self):
        doc = self.envelope("geo", ONLY="sparq jena-geosparql", fault="index",
                            FUSEKI_INDEX_READY_S="2", GEO_GEOGRAPHICA="0")
        self.assertIn("within10km_indexed\tERROR\tindex-probe-failed", doc["jena_geosparql_tsv"])
        self.assertIn("within10km\t7\t125", doc["jena_geosparql_tsv"])

    def test_fixture_virtuoso_store_count_ignores_footer(self):
        self.case("virtuoso", 1, offline=True, fault="empty-store")
        self.case("virtuoso", offline=True, fault="loaded-store")

    def test_fixture_hdt_needs_output_and_handles_missing_clock(self):
        for fault in ("missing-output", "no-clock"):
            with self.subTest(fault=fault):
                doc = self.envelope("hdt", offline=True, ONLY="sparq hdt-cpp", fault=fault)
                self.assertEqual(doc["count_agreement"]["all_agree"], fault == "no-clock")
                self.assertNotIn("hdt_cpp_metrics", doc)

        doc = self.envelope("hdt", offline=True, ONLY="sparq hdt-cpp", fault="timings", HDT_ITERS="2")
        self.assertEqual(doc["hdt_cpp_metrics"]["decode_us"]["value"], "1.0")

    def test_fixture_fts_requires_workloads_and_matching_corpus(self):
        doc = self.envelope("fts", offline=True, ONLY="sparq jena-text", FTS_N="8")
        self.assertFalse(doc["count_crosscheck"]["and_terms"]["comparative_timing_ok"])

        drift = self.envelope("fts", offline=True, ONLY="sparq jena-text", fault="pairs")
        self.assertFalse(drift["count_crosscheck"]["and_terms"]["comparative_timing_ok"])
        good = self.envelope("fts", offline=True, ONLY="sparq jena-text")
        self.assertTrue(good["count_crosscheck"]["and_terms"]["comparative_timing_ok"])

    def test_fixture_fts_empty(self):
        doc = self.envelope("fts", offline=True, CANONICAL="1", BENCH_TEXT="bin/empty", expected=1)
        self.assertEqual(doc["statuses"]["sparq"], "failed")

    def test_fixture_shacl_compares_conformance_and_needs_results(self):
        for binary in ("bin/bad-shacl", "target/release/examples/bench_shacl"):
            with self.subTest(binary=binary):
                doc = self.envelope("shacl", offline=True, ONLY="sparq pyshacl", BENCH_SHACL=binary,
                                    PYSHACL_VENV="py")
                self.assertFalse(doc["count_crosscheck"]["shape"]["all_agree"])
                if binary == "bin/bad-shacl":
                    self.assertEqual(doc["statuses"]["sparq"], "failed")

        doc = self.envelope("shacl", offline=True, ONLY="sparq pyshacl", fault="match", PYSHACL_VENV="py")
        self.assertTrue(doc["count_crosscheck"]["shape"]["all_agree"])

    def test_fixture_generation_failure(self):
        for name in ("materialize", "shacl"):
            with self.subTest(name=name):
                box, _ = self.case(name, 1, offline=True, fault="gen-failed")
                self.assertFalse(list((box / "out").iterdir()))

    def test_fixture_materialize(self):
        doc = self.envelope("materialize", offline=True)
        self.assertFalse(doc["count_crosscheck"]["owl"]["same_ruleset_agree"])

        doc = self.envelope("materialize", offline=True, ONLY="sparq nemo")
        self.assertTrue(doc["count_crosscheck"]["owl"]["same_ruleset_agree"])

    def test_fixture_materialize_drift(self):
        self.case("materialize", 1, offline=True, fault="drift", MAT_ITERS="2")

    def test_fixture_dl_noise(self):
        doc = self.envelope("reason-dl", offline=True, ONLY="sparq hermit",
                            HERMIT_JAR="hermit.jar", HERMIT_REPLY="logging=true\nfalse")
        self.assertEqual(doc["verdict_before_timing"]["verdicts_agree"], "false")

    def test_fixture_dl_log_lines(self):
        doc = self.envelope("reason-dl", offline=True, ONLY="sparq hermit openllet",
                            HERMIT_JAR="hermit.jar", HERMIT_REPLY="previous run is consistent\nfalse",
                            OPENLLET_JAR="openllet.jar", OPENLLET_REPLY="Loading inconsistent.owl\nConsistent: Yes")
        verdicts = doc["verdict_before_timing"]
        self.assertEqual((verdicts["hermit_verdict"], verdicts["openllet_verdict"]),
                         ("inconsistent", "consistent"))
        self.assertEqual(verdicts["verdicts_agree"], "false")

    def test_fixture_dl_checks_each_verdict(self):
        for reply, expected in (("Consistent: No", "false"), ("no verdict", "true"),
                                ("Consistent: Yes", "true")):
            with self.subTest(reply=reply):
                doc = self.envelope("reason-dl", offline=True, ONLY="sparq hermit openllet", HERMIT_JAR="hermit.jar",
                                    OPENLLET_JAR="openllet.jar", OPENLLET_REPLY=reply)
                self.assertEqual(doc["verdict_before_timing"]["verdicts_agree"], expected)
                for name, engine in doc["engines"].items():
                    timed = expected == "true" and (name != "openllet" or reply.endswith("Yes"))
                    self.assertEqual(engine["consistency_s"] is not None, timed)

    def test_fixture_ql_disagreement(self):
        doc = self.envelope("reason-ql", offline=True, ONLY="sparq ontop", ONTOP_DIR="bin",
                            NPD_JDBC_PROPERTIES="db", NPD_ABOX_NT="data.nt", fault="fewer")
        self.assertEqual(doc["equivalence_before_timing"]["cross_engine_counts_agree"], {"q1": "false"})

    def test_fixture_ql_counts_csv_records_only_on_same_data(self):
        for fault, only, abox in (("stale", "sparq ontop", "data.nt"), ("", "sparq ontop", ""),
                                  ("unbound", "sparq ontop", "data.nt"),
                                  ("", "ontop", ""), ("no-csv", "sparq ontop", "data.nt"),
                                  ("short-csv", "sparq ontop", "data.nt")):
            with self.subTest(fault=fault, only=only, abox=abox):
                bad = fault in ("no-csv", "short-csv")
                doc = self.envelope("reason-ql", offline=True, ONLY=only, ONTOP_DIR="bin", NPD_JDBC_PROPERTIES="db",
                                    NPD_ABOX_NT=abox, fault=fault)
                rows = doc["engines"]["ontop"]["raw"].splitlines()
                self.assertEqual(len(rows), 1)
                self.assertEqual(rows[0].split("\t")[:2], ["q1", "ERROR" if bad else "7"])
                self.assertEqual(doc["equivalence_before_timing"]["cross_engine_counts_agree"],
                                 {"q1": "true"} if abox and not bad else None)
                if only == "ontop":
                    self.assertIsNone(doc["ucq_sizes"])

    def test_specialized_clients(self):
        fts = self.envelope("fts", ONLY="sparq jena-text")
        self.assertEqual(fts["statuses"], {"sparq": "ok", "jena-text": "ok"})
        self.assertEqual(fts["jena_text_tsv"].splitlines(), [
            f"{key}\t7\t125.0" for key in ("and_terms", "or_terms", "phrase", "prefix4")])
        update = self.envelope("update", ONLY="sparq fuseki oxigraph", args=("--smoke",))
        self.assertEqual(update["count_crosscheck"],
                         {"sparq": "7", "fuseki": "7", "oxigraph": "7", "all_agree": True})
        dead = self.envelope("update", fault="dead")
        self.assertEqual(dead["parity_gate"], "no-engines")
        self.assertEqual(dead["statuses"]["sparq"], "absent")

    def test_failed_secondary_server_preserves_the_other_results(self):
        update = self.envelope("update", ONLY="sparq fuseki oxigraph", args=("--smoke",),
                               fault="java-dead")
        self.assertEqual(update["statuses"], {"sparq": "ok", "fuseki": "absent", "oxigraph": "ok"})
        for canonical in ("0", "1"):
            fts = self.envelope("fts", expected=int(canonical), ONLY="sparq jena-text",
                                CANONICAL=canonical, fault="java-dead")
            self.assertTrue(fts["statuses"]["jena-text"].startswith("skipped:"))
            self.assertEqual(fts["statuses"]["sparq"], "ok")

    def test_offline_envelopes(self):
        hdt = self.envelope("hdt", ONLY="sparq hdt-cpp")
        self.assertEqual(hdt["decode_triple_count_crosscheck"],
                         {"sparq_triples": "1", "hdt_cpp_triples": "1"})
        self.assertEqual(self.envelope("materialize")["sparq_tsv"], "owl\t3\t1000.0\nrdfs\t3\t1000.0")
        self.assertEqual(self.envelope("shacl")["sparq_tsv"], "shape\t0\t1")
        dl = self.envelope("reason-dl")
        self.assertEqual(dl["verdict_before_timing"]["sparq_verdict"], "consistent")
        el = self.envelope("reason-el")
        self.assertEqual(el["oracle_before_timing"]["sparq_subsumptions"], "3")
        self.assertEqual(el["oracle_before_timing"]["pairs_agree"], "n/a")
        both = self.envelope("reason-el", ONLY="sparq elk", ELK_JAR="data.nt")
        self.assertEqual(both["oracle_before_timing"]["pairs_agree"], "true")
        self.assertEqual(both["oracle_before_timing"]["elk_subsumptions"], "3")
        self.assertEqual(self.envelope("reason-ql")["ucq_sizes"], {"q1": 2})


if __name__ == "__main__":
    if sys.argv[1:2] == ["--serve"]:
        endpoint(Path(os.environ["BOX"]), os.environ["FAULT"], int(sys.argv[2])).serve_forever()
    else:
        unittest.main(verbosity=2)
