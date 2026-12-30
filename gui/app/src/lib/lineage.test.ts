import assert from "node:assert/strict";
import { test } from "node:test";
import type { ProvModule, WasmModule } from "@sparq/client";
import { wasm } from "../../test-support/wasm.js";
import {
  deriveGraph, LINEAGE_QUERY, lineageDataset, lineageOptions, namedInputs,
} from "./lineage.js";

const [{ Store }, module] = await Promise.all([wasm<WasmModule>("core"), wasm<ProvModule>("prov")]);

test("named graphs prefill the editable input list, leaving the default graph out", () => {
  const text = namedInputs([{ graph: "urn:a" }, { graph: null }, { graph: "urn:b" }]);
  assert.equal(text, "urn:a\nurn:b");
  assert.deepEqual(lineageOptions(" urn:b\n\n urn:new ", " "), { inputs: ["urn:b", "urn:new"], agent: null });
  assert.throws(() => lineageOptions("urn:a\n\nrelative", ""), /line 3/);
  assert.throws(() => lineageOptions("urn:a", "urn:x> ."), /agent/);
});

test("the default CONSTRUCT reads the full snapshot while the record cites only the listed inputs", () => {
  const data = '<urn:s> <urn:p> "default" .\n<urn:z> <urn:p> "a\\n\\\"b"@en <urn:g> .';
  const result = deriveGraph(module, data, LINEAGE_QUERY, lineageOptions("urn:listed", "urn:me"));
  assert.equal(result.triples.length, 2);
  assert.match(result.turtle, /prov:wasGeneratedBy/);
  const store = Store.loadDataset(lineageDataset(result), "nquads");
  try {
    assert.equal(store.count(`SELECT * WHERE { GRAPH <${result.entity}> { ?s ?p ?o } }`), 2);
    assert.equal(store.ask('ASK { ?s <urn:p> ?o }'), false);
    assert.equal(store.ask(`ASK { GRAPH <${result.entity}> { <urn:z> <urn:p> "a\\n\\\"b"@en } }`), true);
    assert.equal(store.ask(`PREFIX prov: <http://www.w3.org/ns/prov#>
      ASK { <${result.entity}> prov:wasGeneratedBy <${result.activity}> .
            <${result.activity}> prov:used <urn:listed> ; prov:wasAssociatedWith <urn:me> }`), true);
    assert.equal(store.ask("ASK { ?s <http://www.w3.org/ns/prov#used> <urn:g> }"), false);
  } finally {
    store.free();
  }
});

test("DESCRIBE works without an agent and SELECT is refused", () => {
  const data = '<urn:s> <urn:p> "item" .';
  const options = lineageOptions("", "");
  const result = deriveGraph(module, data, "DESCRIBE <urn:s>", options);
  assert.deepEqual(result.triples, [["<urn:s>", "<urn:p>", '"item"']]);
  assert.doesNotMatch(result.nquads, /wasAssociatedWith/);
  const store = Store.loadDataset(lineageDataset(result), "nquads");
  try {
    assert.equal(store.ask(`PREFIX prov: <http://www.w3.org/ns/prov#>
      ASK { <${result.activity}> <http://www.w3.org/2000/01/rdf-schema#label> "DESCRIBE" ;
              prov:qualifiedAssociation/prov:hadPlan ?plan .
            ?plan a prov:Plan ; prov:value "DESCRIBE <urn:s>" }`), true);
  } finally {
    store.free();
  }
  assert.throws(() => deriveGraph(module, data, "SELECT * WHERE { ?s ?p ?o }", options), /CONSTRUCT|DESCRIBE/i);
});

test("a zero-triple result still has a PROV-O record in the default graph", () => {
  const result = deriveGraph(module, "", LINEAGE_QUERY, lineageOptions("", ""));
  assert.equal(result.triples.length, 0);
  const store = Store.loadDataset(lineageDataset(result), "nquads");
  try {
    assert.equal(store.ask(`ASK { <${result.entity}> ?p ?o }`), true);
  } finally {
    store.free();
  }
});
