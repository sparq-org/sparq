// #7031: end-to-end exercise of `checkOwlDl` — the OWL 2 DL reasoner bundle
// (crates/sparq-dl-wasm, shipped as wasm-dl/) — through the BUILT dist/ in a real wasm
// runtime, plus the guarantee that the main entry never loads that bundle statically.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { checkOwlDl, openOwlDlSession, SparqStore } from '../dist/index.js';

const distDir = resolve(dirname(fileURLToPath(import.meta.url)), '..', 'dist');

const PRE = `
@prefix : <http://ex/> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
`;

// Qualified cardinality, inverse properties, a functional object property, a union domain
// and AllDisjointClasses.
const TBOX = `${PRE}
:Person a owl:Class . :Parent a owl:Class . :Mother a owl:Class . :Woman a owl:Class .
:Man a owl:Class . :Company a owl:Class .
:hasChild a owl:ObjectProperty ; owl:inverseOf :hasParent .
:hasParent a owl:ObjectProperty .
:hasMother a owl:ObjectProperty , owl:FunctionalProperty ; rdfs:subPropertyOf :hasParent .
:worksFor a owl:ObjectProperty ; rdfs:domain [ a owl:Class ; owl:unionOf ( :Man :Woman ) ] .
:Woman rdfs:subClassOf :Person . :Man rdfs:subClassOf :Person .
[] a owl:AllDisjointClasses ; owl:members ( :Man :Woman :Company ) .
:Parent owl:equivalentClass [ a owl:Restriction ; owl:onProperty :hasChild ;
    owl:minQualifiedCardinality "1"^^xsd:nonNegativeInteger ; owl:onClass :Person ] .
:Mother owl:equivalentClass [ a owl:Class ; owl:intersectionOf ( :Woman :Parent ) ] .
`;

test('the main entry does not import the DL bundle statically', () => {
  const staticImport = /(?:^|[;\s])(?:import|export)\b[^;()]*?\bfrom\s*['"][^'"]*wasm-dl[^'"]*['"]|(?:^|[;\s])import\s*['"][^'"]*wasm-dl/m;
  const dynamicImport = /\bimport\(\s*['"]\.\.\/wasm-dl\/sparq_dl_wasm\.js['"]\s*\)/;
  const loaders = [];
  for (const f of readdirSync(distDir).filter((f) => f.endsWith('.js'))) {
    const src = readFileSync(resolve(distDir, f), 'utf8');
    assert.doesNotMatch(src, staticImport, `dist/${f} imports wasm-dl statically`);
    if (dynamicImport.test(src)) loaders.push(f);
  }
  assert.deepEqual(loaders, ['owl-dl.js']);
});

test('a consistent ontology is classified, with the inferred subsumptions', async () => {
  const r = await checkOwlDl(TBOX);
  assert.deepEqual(Object.keys(r), [
    'consistent',
    'reason',
    'profile',
    'unsatisfiable',
    'inferredSubClassOf',
    'classification',
  ]);
  assert.equal(r.consistent, true);
  assert.equal(r.reason, null);
  assert.deepEqual(r.profile, { dl: true, violations: [], unchecked: [] });
  assert.equal(r.classification, 'complete');
  assert.deepEqual(r.unsatisfiable, []);
  assert.ok(
    r.inferredSubClassOf.some(([a, b]) => a === 'http://ex/Mother' && b === 'http://ex/Person'),
    JSON.stringify(r.inferredSubClassOf),
  );
});

test('the ABox is merged into the TBox and can make it inconsistent', async () => {
  const bad = await checkOwlDl(TBOX, `${PRE} :alice a :Woman , :Man .`);
  assert.equal(bad.consistent, false);
  assert.equal(bad.classification, null);
  const ok = await checkOwlDl(TBOX, `${PRE} :alice a :Mother ; :worksFor :acme .`);
  assert.equal(ok.consistent, true);
});

test('unsatisfiable classes are reported', async () => {
  const r = await checkOwlDl(
    `${PRE} :A a owl:Class . :B a owl:Class . :C a owl:Class .
     :A rdfs:subClassOf :B , :C . :B owl:disjointWith :C .`,
  );
  assert.equal(r.consistent, true);
  assert.deepEqual(r.unsatisfiable, ['http://ex/A']);
});

test('data properties are decided; an ill-typed literal is inconsistent', async () => {
  const tbox = `${TBOX} :age a owl:DatatypeProperty ; rdfs:domain :Person ; rdfs:range xsd:nonNegativeInteger .`;
  assert.equal((await checkOwlDl(tbox, `${PRE} :ann :age 16 .`)).consistent, true);
  assert.equal((await checkOwlDl(tbox, `${PRE} :ann :age -1 .`)).consistent, false);
  assert.equal((await checkOwlDl(tbox, `${PRE} :ann :age "sixteen"^^xsd:nonNegativeInteger .`)).consistent, false);
});

test('nominals are decided, and class tests see the ABox', async () => {
  const tbox = `${TBOX} :ann a owl:NamedIndividual , :Woman . :Ann a owl:Class ; owl:equivalentClass [ a owl:Class ; owl:oneOf ( :ann ) ] .`;
  const r = await checkOwlDl(tbox);
  assert.equal(r.consistent, true);
  assert.equal(r.classification, 'complete');
  assert.ok(r.inferredSubClassOf.some(([a, b]) => a === 'http://ex/Ann' && b === 'http://ex/Woman'));
  assert.equal((await checkOwlDl(tbox, `${PRE} :ann a :Man .`)).consistent, false);
});

test('keys are decided over named individuals', async () => {
  const tbox = `${TBOX} :Person owl:hasKey ( :hasMother ) . :ann a :Person ; :hasMother :eve . :bea a :Person ; :hasMother :eve .`;
  assert.equal((await checkOwlDl(tbox)).consistent, true);
  assert.equal((await checkOwlDl(tbox, `${PRE} :ann owl:differentFrom :bea .`)).consistent, false);
});

test('property chains are decided', async () => {
  const chain = `${TBOX} :hasGrandparent a owl:ObjectProperty ; owl:propertyChainAxiom ( :hasParent :hasParent ) .
    :ann :hasParent :bob . :bob :hasParent :cat . :cat a :Woman .`;
  assert.equal((await checkOwlDl(chain)).consistent, true);
  const only = `${PRE} :ann a [ a owl:Restriction ; owl:onProperty :hasGrandparent ; owl:allValuesFrom :Man ] .`;
  assert.equal((await checkOwlDl(chain, only)).consistent, false);
});

test('a property above the top property is out of fragment: unknown, with the offending triples', async () => {
  const r = await checkOwlDl(`${TBOX} :every a owl:ObjectProperty . owl:topObjectProperty rdfs:subPropertyOf :every .`);
  assert.equal(r.consistent, 'unknown');
  assert.equal(r.reason.kind, 'OutOfFragment');
  assert.equal(r.reason.construct, 'owl:topObjectProperty / owl:bottomObjectProperty');
  assert.ok(r.reason.triples.some((t) => t.startsWith('<http://www.w3.org/2002/07/owl#topObjectProperty> ')));
  for (const t of r.reason.triples) assert.match(t, / \.$/);
  assert.equal(r.profile.dl, true);
  assert.equal(r.classification, null);
});

test('the top property reaches every individual and the bottom one relates none', async () => {
  const every = '[ a owl:Restriction ; owl:onProperty owl:topObjectProperty ; owl:allValuesFrom :Company ]';
  const r = await checkOwlDl(`${TBOX} :acme a ${every} . :bob a :Person . :Person owl:disjointWith :Company .`);
  assert.equal(r.consistent, false);
  const s = await checkOwlDl(`${TBOX} :acme owl:bottomObjectProperty :bob .`);
  assert.equal(s.consistent, false);
});

test('an undecided datatype question answers DatatypeUnknown with its triples', async () => {
  const r = await checkOwlDl(
    `${TBOX} :d a owl:DatatypeProperty ; rdfs:range [ a rdfs:Datatype ; owl:onDatatype xsd:string ; owl:withRestrictions ( [ xsd:pattern "\\\\p{IsBasicLatin}+" ] ) ] . :a :d "x" .`,
  );
  assert.equal(r.consistent, 'unknown');
  assert.equal(r.reason.kind, 'DatatypeUnknown');
  assert.ok(r.reason.triples.length > 0);
});

test('an extraction refusal resolves with the refusal as reason', async () => {
  const r = await checkOwlDl(
    `${PRE} :A a owl:Class . :B a owl:Class . :r a owl:ObjectProperty .
     :A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :r ;
         owl:someValuesFrom :B ; owl:allValuesFrom :B ] .`,
  );
  assert.equal(r.consistent, 'unknown');
  assert.equal(r.reason.kind, 'Malformed');
  assert.equal(typeof r.reason.detail, 'string');
  assert.ok(r.reason.triples.length > 0);
  assert.equal(r.profile.dl, 'unknown');
});

test('a blocking profile violation answers NotInDl', async () => {
  const r = await checkOwlDl(
    `${PRE} :A a owl:Class . :r a owl:ObjectProperty , owl:TransitiveProperty .
     :A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :r ;
         owl:maxCardinality "1"^^xsd:nonNegativeInteger ] .`,
  );
  assert.equal(r.consistent, 'unknown');
  assert.equal(r.reason.kind, 'NotInDl');
  assert.equal(r.profile.dl, false);
  assert.ok(r.profile.violations.some((v) => v.kind === 'NonSimpleProperty' && v.triples.length > 0));
});

test('N-Triples input and budget options', async () => {
  const ty = '<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>';
  const cls = '<http://www.w3.org/2002/07/owl#Class>';
  const sub = '<http://www.w3.org/2000/01/rdf-schema#subClassOf>';
  const nt = [
    `<http://ex/A> ${ty} ${cls} .`,
    `<http://ex/B> ${ty} ${cls} .`,
    `<http://ex/C> ${ty} ${cls} .`,
    `<http://ex/A> ${sub} <http://ex/B> .`,
    `<http://ex/B> ${sub} <http://ex/C> .`,
  ].join('\n');
  const r = await checkOwlDl(nt, undefined, { format: 'ntriples' });
  assert.deepEqual(r.inferredSubClassOf, [['http://ex/A', 'http://ex/C']]);

  const starved = await checkOwlDl(TBOX, `${PRE} :alice a :Mother .`, { budget: { maxSteps: 1 } });
  assert.equal(starved.consistent, 'unknown');
  assert.deepEqual(starved.reason, { kind: 'ResourceBudget' });

  await assert.rejects(checkOwlDl(TBOX, undefined, { budget: { maxSteps: -1 } }), TypeError);
  await assert.rejects(checkOwlDl(TBOX, undefined, { budget: { maxNodes: 1.5 } }), TypeError);
  await assert.rejects(checkOwlDl(TBOX, undefined, { budget: { maxNodes: 2 ** 32 } }), TypeError);
  assert.equal((await checkOwlDl(TBOX, undefined, { budget: { maxNodes: 2 ** 32 - 1 } })).consistent, true);
});

test('a parse error rejects', async () => {
  await assert.rejects(checkOwlDl('<a> <b> .', undefined, { format: 'ntriples' }), /TBox parse error/);
  await assert.rejects(checkOwlDl(TBOX, 'not turtle at all'), /ABox parse error/);
});

test('SparqStore.prototype.checkOwlDl uses the default graph as the TBox', async () => {
  const store = await SparqStore.fromString(TBOX, 'turtle');
  try {
    assert.equal((await store.checkOwlDl()).consistent, true);
    const r = await store.checkOwlDl('<http://ex/alice> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Man> , <http://ex/Company> .');
    assert.equal(r.consistent, false);
  } finally {
    store.free();
  }
});

test('malformed options are a TypeError, never a silent default', async () => {
  const bad = [
    null,
    [],
    'turtle',
    { budegt: { maxSteps: 1 } },
    { format: 'jsonld' },
    { format: 1 },
    { budget: 5 },
    { budget: null },
    { budget: [] },
    { budget: { maxStep: 1 } },
    { budget: { maxSteps: '1' } },
  ];
  for (const options of bad) {
    await assert.rejects(checkOwlDl(TBOX, undefined, options), TypeError, JSON.stringify(options));
  }
  const store = await SparqStore.fromString(TBOX, 'turtle');
  for (const options of [...bad, { format: 'turtle' }]) {
    await assert.rejects(store.checkOwlDl(undefined, options), TypeError, JSON.stringify(options));
  }
  // Well-formed options still work through both entry points.
  assert.equal((await checkOwlDl(TBOX, undefined, { format: 'turtle', budget: {} })).consistent, true);
  assert.equal((await store.checkOwlDl(undefined, { budget: { maxNodes: 100000 } })).consistent, true);
});

test('options are read from own plain data properties only, and forwarded canonically', async () => {
  const withProto = Object.create({ budget: { maxSteps: 1 } });
  const hidden = {};
  Object.defineProperty(hidden, 'budget', { value: { maxSteps: 1 }, enumerable: false });
  const getter = { get budget() { return { maxSteps: 1 }; } };
  class Opts { constructor() { this.budget = {}; } }
  const bad = [
    withProto,
    hidden,
    getter,
    new Opts(),
    { [Symbol('x')]: 1 },
    { format: null },
    { budget: { maxSteps: Number.NaN } },
    { budget: Object.create({ maxSteps: 1 }) },
  ];
  const store = await SparqStore.fromString(TBOX, 'turtle');
  for (const options of bad) {
    await assert.rejects(checkOwlDl(TBOX, undefined, options), TypeError);
    await assert.rejects(store.checkOwlDl(undefined, options), TypeError);
  }
  for (const options of [{ budget: { maxSteps: -1 } }, { budget: { maxNodes: 1.5 } }]) {
    await assert.rejects(store.checkOwlDl(undefined, options), TypeError);
  }
  // A null-prototype object is plain; a starved budget reaches the bundle through the store.
  const starved = Object.assign(Object.create(null), { budget: { maxSteps: 1 } });
  const viaStore = await store.checkOwlDl(`${PRE} :alice a :Mother .`, starved);
  const direct = await checkOwlDl(store.serialize('turtle', { pretty: false }), `${PRE} :alice a :Mother .`, starved);
  assert.deepEqual(viaStore, direct);
});

test('a session reuses identical and extended versions and answers as checkOwlDl does', async () => {
  const session = await openOwlDlSession();
  const strip = ({ reuse, ...rest }) => rest;
  const first = session.check(TBOX);
  assert.equal(first.reuse, 'none');
  assert.deepEqual(strip(first), await checkOwlDl(TBOX));
  assert.equal(session.check(TBOX).reuse, 'identical');
  const abox = `${PRE} :alice a :Woman , :Man .`;
  const bad = session.check(TBOX, abox);
  assert.equal(bad.reuse, 'extension');
  assert.deepEqual(strip(bad), await checkOwlDl(TBOX, abox));
  assert.equal(bad.consistent, false);
  assert.equal(session.check(TBOX).reuse, 'none');
  assert.throws(() => session.check(TBOX, undefined, { budget: { maxSteps: -1 } }), TypeError);
  session.free();
  assert.throws(() => session.check(TBOX), /after free/);
});

test('direct inference uses strict covers and subtracts the asserted named closure', async () => {
  const ttl = `${PRE}
    :Volunteer rdfs:subClassOf :Person . :Person rdfs:subClassOf :Agent .
    :Agent rdfs:subClassOf :Living .
    :Intern rdfs:subClassOf :Worker . :Worker owl:equivalentClass :Employee .
    :Staff owl:equivalentClass [ owl:intersectionOf ( :Worker owl:Thing ) ] .
    :worksFor a owl:ObjectProperty ; rdfs:domain :Person .
    :Worker rdfs:subClassOf :Agent, [
      a owl:Restriction ; owl:onProperty :worksFor ; owl:someValuesFrom :Organisation
    ] .`;
  const options = { inferred: 'direct' };
  const direct = [
    ['http://ex/Employee', 'http://ex/Person'],
    ['http://ex/Intern', 'http://ex/Staff'],
    ['http://ex/Staff', 'http://ex/Person'],
    ['http://ex/Worker', 'http://ex/Person'],
  ];
  const session = await openOwlDlSession();
  const store = await SparqStore.fromString(ttl);
  try {
    const all = session.check(ttl);
    assert.equal(all.classification, 'complete');
    assert.ok(all.inferredSubClassOf.some(([a, b]) => a === 'http://ex/Volunteer' && b === 'http://ex/Agent'));
    const reused = session.check(ttl, undefined, options);
    assert.equal(reused.reuse, 'identical');
    assert.deepEqual(reused.inferredSubClassOf, direct);
    assert.deepEqual(session.check(ttl).inferredSubClassOf, all.inferredSubClassOf);
    assert.deepEqual((await checkOwlDl(ttl, undefined, options)).inferredSubClassOf, direct);
    assert.deepEqual((await store.checkOwlDl(undefined, options)).inferredSubClassOf, direct);
    const edited = session.check(`${ttl} :Worker rdfs:subClassOf :Person .`, undefined, options);
    assert.equal(edited.reuse, 'extension');
    assert.deepEqual(edited.inferredSubClassOf, [
      ['http://ex/Intern', 'http://ex/Staff'],
      ['http://ex/Staff', 'http://ex/Person'],
    ]);
  } finally {
    session.free();
    store.free();
  }
});

test('the extended datatype map checks dates and is scoped to each session check', async () => {
  const tbox = `${PRE} :born rdfs:range xsd:date .`;
  const abox = `${PRE} :alice :born "2000-02-29"^^xsd:date .`;
  const extended = { datatypeMap: 'extended' };
  const session = await openOwlDlSession();
  try {
    assert.equal(session.check(tbox, abox).reason.kind, 'OutOfFragment');
    const enabled = session.check(tbox, abox, extended);
    assert.equal(enabled.consistent, true);
    assert.equal(enabled.profile.dl, false);
    assert.equal(enabled.reuse, 'none');
    assert.equal(session.check(tbox, abox, extended).reuse, 'identical');
    assert.equal(session.check(tbox, abox).reason.kind, 'OutOfFragment');
    const invalid = `${PRE} :bob :born "yesterday"^^xsd:date .`;
    const options = { ...extended, justifications: true };
    const bad = await checkOwlDl(tbox, invalid, options);
    assert.equal(bad.consistent, false);
    const { triples, declarations } = bad.justifications.inconsistency;
    assert.deepEqual(triples, [
      '<http://ex/bob> <http://ex/born> "yesterday"^^<http://www.w3.org/2001/XMLSchema#date> .',
    ]);
    const replay = async (lines) => (await checkOwlDl(lines.join('\n'), undefined, {
      ...extended, format: 'ntriples',
    })).consistent;
    assert.equal(await replay([...declarations, ...triples]), false);
    assert.equal(await replay(declarations), true);
    assert.equal(await replay(triples), true);

    session.check(tbox, invalid, extended);
    const reused = session.check(tbox, invalid, options);
    assert.equal(reused.reuse, 'identical');
    assert.deepEqual(reused.justifications, bad.justifications);
  } finally {
    session.free();
  }
});

test('a session rechecks a decided ontology when the datatype map changes', async () => {
  const ttl = `${PRE} :age a owl:DatatypeProperty ; rdfs:range xsd:integer . :alice :age 42 .`;
  const session = await openOwlDlSession();
  try {
    for (const [datatypeMap, reuse] of [
      ['owl2', 'none'],
      ['extended', 'none'],
      ['extended', 'identical'],
      ['owl2', 'none'],
    ]) {
      const result = session.check(ttl, undefined, { datatypeMap });
      assert.equal(result.consistent, true);
      assert.equal(result.classification, 'complete');
      assert.equal(result.reuse, reuse, datatypeMap);
    }
  } finally {
    session.free();
  }
});

test('profile violations distinguish annotation values from logical uses', async () => {
  const annotation = `${PRE} :onto a owl:Ontology ; :created "2026-10-14"^^xsd:date .
    :Person rdfs:label "nonsense"^^xsd:integer .
    [ a owl:Annotation ; owl:annotatedSource :onto ; owl:annotatedProperty :created ;
      owl:annotatedTarget "2026-10-14"^^xsd:date ; :checked "2026-10-15"^^xsd:date ] .
    :age a owl:DatatypeProperty .`;
  const metadata = await checkOwlDl(annotation);
  assert.equal(metadata.consistent, true);
  assert.equal(metadata.profile.dl, false);
  assert.ok(metadata.profile.violations.some((v) => v.kind === 'ExtractionNote'));
  assert.ok(metadata.profile.violations.some((v) => v.kind === 'IllTypedLiteral'));
  assert.ok(metadata.profile.violations.some((v) => v.kind === 'UnknownDatatype'));
  assert.ok(metadata.profile.violations.every((v) => v.annotationOnly));
  const mixed = await checkOwlDl(annotation, `${PRE} :alice :age "2026-10-14"^^xsd:date .`);
  assert.equal(mixed.reason.kind, 'OutOfFragment');
  const datatype = mixed.profile.violations.filter((v) => v.kind === 'UnknownDatatype');
  assert.deepEqual(datatype.map((v) => v.annotationOnly), [true, true, false]);

  const extended = { datatypeMap: 'extended' };
  for (const predicate of ['agge', 'created']) {
    const unresolved = await checkOwlDl(annotation, `${PRE} :alice :${predicate} "yesterday"^^xsd:date .`, extended);
    assert.equal(unresolved.consistent, true);
    const { violations } = unresolved.profile;
    assert.ok(violations.some((v) => v.annotationOnly && v.triples.some((t) => t.includes('<http://ex/onto>'))));
    assert.ok(violations.some((v) => v.annotationOnly && v.triples.some((t) => t.includes('<http://ex/checked>'))));
    const logicalPolicy = violations.filter((v) => !v.annotationOnly);
    assert.deepEqual(logicalPolicy.map((v) => v.kind).sort(), ['ExtractionNote', 'Undeclared', 'UnknownDatatype']);
    assert.ok(logicalPolicy.every((v) => v.triples.some((t) => t.includes(`<http://ex/alice> <http://ex/${predicate}>`))));
  }
  const corrected = await checkOwlDl(annotation, `${PRE} :alice :age "yesterday"^^xsd:date .`, extended);
  assert.equal(corrected.consistent, false);
  assert.ok(corrected.profile.violations.some((v) => v.kind === 'UnknownDatatype' && !v.annotationOnly));
});

test('justifications explain each verdict with only the necessary logical axioms', async () => {
  const ttl = `${PRE} :A rdfs:subClassOf :B, :C . :B owl:disjointWith :C .
    :D rdfs:subClassOf :A . :Other rdfs:subClassOf :B .`;
  const without = await checkOwlDl(ttl);
  assert.equal(without.justifications, undefined);
  const options = { justifications: true };
  const session = await openOwlDlSession();
  try {
    session.check(ttl);
    const explained = session.check(ttl, undefined, options);
    assert.equal(explained.reuse, 'identical');
    assert.equal(explained.justifications.inconsistency, null);
    assert.deepEqual(explained.justifications.unsatisfiable.map((p) => p.classIri), ['http://ex/A', 'http://ex/D']);
    const proofs = explained.justifications.unsatisfiable;
    assert.deepEqual(proofs.map((p) => p.triples.length), [3, 4]);
    const abox = `${PRE} :x a :A .`;
    const bad = session.check(ttl, abox, options);
    assert.equal(bad.consistent, false);
    assert.deepEqual(bad.justifications.unsatisfiable, []);
    assert.equal(bad.justifications.inconsistency.triples.length, 4);
    const ntriples = { format: 'ntriples' };
    for (const { classIri, triples, declarations } of [...proofs, bad.justifications.inconsistency]) {
      const replay = (lines) => checkOwlDl([...declarations, ...lines].join('\n'), undefined, ntriples);
      const full = await replay(triples);
      assert.equal(full.consistent, classIri !== undefined);
      if (classIri) {
        assert.equal(full.classification, 'complete');
        assert.ok(full.unsatisfiable.includes(classIri));
      }
      for (const line of triples) {
        const smaller = await replay(triples.filter((t) => t !== line));
        assert.equal(smaller.consistent, true, line);
        if (classIri) {
          assert.equal(smaller.classification, 'complete', line);
          assert.ok(!smaller.unsatisfiable.includes(classIri), line);
        }
      }
    }
    const limited = session.check(ttl, abox, { ...options, budget: { maxJustificationChecks: 0 } });
    assert.equal(limited.consistent, false);
    assert.deepEqual(limited.justifications, { inconsistency: null, unsatisfiable: [] });
  } finally {
    session.free();
  }
});

test('an inconsistency justification retains a necessary named datatype definition', async () => {
  const declarations = `${PRE} :p a owl:DatatypeProperty . :D a rdfs:Datatype .`;
  const axioms = [':p rdfs:range :D .', ':D owl:equivalentClass xsd:string .', ':a :p 42 .'];
  const result = await checkOwlDl(`${declarations}\n${axioms.join('\n')}`, undefined, { justifications: true });
  assert.equal(result.profile.dl, true);
  assert.equal(result.consistent, false);
  const proof = result.justifications.inconsistency;
  assert.ok(proof);
  assert.deepEqual(new Set(proof.triples), new Set([
    '<http://ex/p> <http://www.w3.org/2000/01/rdf-schema#range> <http://ex/D> .',
    '<http://ex/D> <http://www.w3.org/2002/07/owl#equivalentClass> <http://www.w3.org/2001/XMLSchema#string> .',
    '<http://ex/a> <http://ex/p> "42"^^<http://www.w3.org/2001/XMLSchema#integer> .',
  ]));
  const replay = await checkOwlDl([...proof.declarations, ...proof.triples].join('\n'), undefined, { format: 'ntriples' });
  assert.equal(replay.consistent, false);

  for (const [index, axiom] of axioms.entries()) {
    const smaller = axioms.filter((_, i) => i !== index);
    if (index === 1) {
      // This alternative interpretation witnesses a model after dropping the definition.
      const undefinedRange = await checkOwlDl(`${declarations}\n${smaller.join('\n')}`);
      assert.equal(undefinedRange.reason?.kind, 'OutOfFragment');
      smaller.push(':D owl:equivalentClass xsd:integer .');
    }
    assert.equal((await checkOwlDl(`${declarations}\n${smaller.join('\n')}`)).consistent, true, axiom);
  }
});

for (const { name, subclass = ':Required', minimum = 1, checks, abox } of [
  { name: 'a global clash', subclass: 'owl:Thing', checks: 6 },
  { name: 'a named class requiring one value', checks: 6 },
  { name: 'a named class requiring two values', minimum: 2, checks: 7 },
  {
    name: 'an instance requiring two values', minimum: 2, checks: 8,
    abox: `${PRE} :item a owl:NamedIndividual, :Required .`,
  },
]) {
  test(`a justification can witness a proper datatype range for ${name}`, async () => {
    const declarations = `${PRE} :p a owl:DatatypeProperty . :D a rdfs:Datatype . :Required a owl:Class .`;
    const definition = ':D owl:equivalentClass rdfs:Literal .';
    const inside = minimum === 1 ? 'owl:someValuesFrom :D' :
      `owl:minQualifiedCardinality "${minimum}"^^xsd:nonNegativeInteger ; owl:onDataRange :D`;
    const requirement = `${subclass} rdfs:subClassOf [ a owl:Class ; owl:intersectionOf (
      [ a owl:Restriction ; owl:onProperty :p ; ${inside} ]
      [ a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom
        [ a rdfs:Datatype ; owl:datatypeComplementOf :D ] ]
    ) ] .`;
    for (const deletion of [definition, `${requirement} :D owl:equivalentClass xsd:string .`]) {
      const control = await checkOwlDl(`${declarations} ${deletion}`, abox);
      assert.equal(control.consistent, true);
      assert.equal(control.classification, 'complete');
      assert.deepEqual(control.unsatisfiable, []);
    }

    const tbox = `${declarations} ${definition} ${requirement}`;
    const options = (maxJustificationChecks) => ({
      justifications: true,
      budget: { maxJustificationChecks },
    });
    const limited = await checkOwlDl(tbox, abox, options(checks - 1));
    assert.deepEqual(limited.justifications, { inconsistency: null, unsatisfiable: [] });

    const result = await checkOwlDl(tbox, abox, options(checks));
    const session = await openOwlDlSession();
    let reused;
    try {
      session.check(tbox, abox);
      reused = session.check(tbox, abox, options(checks));
    } finally {
      session.free();
    }
    assert.equal(reused.reuse, 'identical');

    const consistent = subclass === ':Required' && abox === undefined;
    const unsatisfiable = consistent ? ['http://ex/Required'] : [];
    for (const answer of [result, reused]) {
      assert.equal(answer.profile.dl, true);
      assert.equal(answer.consistent, consistent);
      assert.equal(answer.classification, consistent ? 'complete' : null);
      assert.deepEqual(answer.unsatisfiable, unsatisfiable);
      assert.deepEqual(answer.justifications.unsatisfiable.map(({ classIri }) => classIri), unsatisfiable);
      const proof = consistent ? answer.justifications.unsatisfiable[0] : answer.justifications.inconsistency;
      assert.ok(proof);
      assert.deepEqual(proof.triples.filter((line) => line.includes('<http://www.w3.org/2002/07/owl#equivalentClass>')), [
        '<http://ex/D> <http://www.w3.org/2002/07/owl#equivalentClass> <http://www.w3.org/2000/01/rdf-schema#Literal> .',
      ]);
      const replay = await checkOwlDl([...proof.declarations, ...proof.triples].join('\n'), undefined, { format: 'ntriples' });
      assert.equal(replay.consistent, consistent);
      assert.equal(replay.classification, answer.classification);
      assert.deepEqual(replay.unsatisfiable, unsatisfiable);
    }
  });
}

test('the default justification budget handles a clash among unrelated axioms', async () => {
  const unrelated = Array.from({ length: 255 }, (_, i) => `:item${i} a :A .`).join('\n');
  const clash = ':a a owl:Nothing .';
  for (const body of [`${clash}\n${unrelated}`, `${unrelated}\n${clash}`]) {
    const result = await checkOwlDl(`${PRE} :A a owl:Class .\n${body}`, undefined, { justifications: true });
    assert.equal(result.consistent, false);
    assert.deepEqual(result.justifications.inconsistency, {
      triples: ['<http://ex/a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Nothing> .'],
      declarations: [],
    });
  }
});

test('the shared justification budget covers two classes among unrelated axioms', async () => {
  const unrelated = Array.from({ length: 253 }, (_, i) => `:x${i} a :U .`).join('\n');
  const ttl = `${PRE}
    :A a owl:Class ; rdfs:subClassOf owl:Nothing .
    :B a owl:Class ; rdfs:subClassOf owl:Nothing .
    :U a owl:Class .
    ${unrelated}`;
  const classes = ['http://ex/A', 'http://ex/B'];
  const session = await openOwlDlSession();
  try {
    session.check(ttl);
    for (const budget of [undefined, { maxJustificationChecks: 32 }]) {
      const options = { justifications: true, budget };
      const result = await checkOwlDl(ttl, undefined, options);
      const { reuse, ...reused } = session.check(ttl, undefined, options);
      assert.equal(reuse, 'identical');
      assert.deepEqual(reused, result);
      assert.equal(result.consistent, true);
      assert.equal(result.classification, 'complete');
      assert.deepEqual(result.unsatisfiable, classes);
      const proofs = result.justifications.unsatisfiable;
      assert.deepEqual(proofs.map(({ classIri }) => classIri), classes);
      for (const { classIri, declarations, triples } of proofs) {
        assert.deepEqual(triples, [
          `<${classIri}> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://www.w3.org/2002/07/owl#Nothing> .`,
        ]);
        const replay = (lines) => checkOwlDl([...declarations, ...lines].join('\n'), undefined, { format: 'ntriples' });
        const full = await replay(triples);
        assert.equal(full.consistent, true);
        assert.equal(full.classification, 'complete');
        assert.deepEqual(full.unsatisfiable, [classIri]);
        const smaller = await replay([]);
        assert.equal(smaller.consistent, true);
        assert.equal(smaller.classification, 'complete');
        assert.deepEqual(smaller.unsatisfiable, []);
      }
    }
  } finally {
    session.free();
  }
});

test('a tight shared justification budget can complete the first proof', async () => {
  const ttl = `${PRE}
    :A rdfs:subClassOf :P, :Q . :P owl:disjointWith :Q . :B rdfs:subClassOf :A .`;
  const options = { justifications: true, budget: { maxJustificationChecks: 5 } };
  const result = await checkOwlDl(ttl, undefined, options);
  assert.equal(result.classification, 'complete');
  assert.deepEqual(result.unsatisfiable, ['http://ex/A', 'http://ex/B']);
  assert.deepEqual(result.justifications.unsatisfiable.map(({ classIri, triples }) => [classIri, triples.length]), [
    ['http://ex/A', 3],
  ]);
});

for (const [count, range, aliasDefinition] of [
  [251, ':D', ''],
  [252, ':D', ''],
  [253, ':D', ''],
  [1000, ':Y', ':Y a rdfs:Datatype ; owl:equivalentClass :D .'],
]) {
  test(`group deletion leaves room for datatype probes with ${count} unrelated axioms`, async () => {
    const unrelated = Array.from({ length: count }, (_, i) => `:item${i} a :A .`).join('\n');
    const input = `${PRE} :A a owl:Class .\n${unrelated}
      :p a owl:DatatypeProperty ; rdfs:range ${range} .
      ${aliasDefinition}
      :D a rdfs:Datatype ; owl:equivalentClass xsd:string .
      :a :p 42 .`;
    const result = await checkOwlDl(input, undefined, { justifications: true });
    assert.equal(result.consistent, false);
    const proof = result.justifications.inconsistency;
    assert.ok(proof);
    assert.equal(proof.triples.length, aliasDefinition ? 4 : 3);
    assert.ok(proof.triples.every((line) => !line.includes('<http://ex/item')));
    const replay = await checkOwlDl([...proof.declarations, ...proof.triples].join('\n'), undefined, { format: 'ntriples' });
    assert.equal(replay.consistent, false);
  });
}

test('new OWL DL options reject invalid values', async () => {
  for (const [options, message] of [
    [{ inferred: 'immediate' }, 'checkOwlDl: options.inferred must be all or direct'],
    [{ datatypeMap: true }, 'checkOwlDl: options.datatypeMap must be owl2 or extended'],
    [{ justifications: 'yes' }, 'checkOwlDl: options.justifications must be a boolean'],
    [{ budget: { maxJustificationChecks: -1 } }, 'checkOwlDl: options.budget.maxJustificationChecks must be an integer from 0 to 4294967295'],
  ]) {
    await assert.rejects(checkOwlDl(TBOX, undefined, options), { name: 'TypeError', message });
  }
});
