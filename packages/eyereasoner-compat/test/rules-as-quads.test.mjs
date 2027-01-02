// Rules, formulas and lists as RDF/JS quads, in the form N3.js parses them to, and several
// documents at once. The expected answers are those of EYE (eyereasoner 21.1.36).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { dataFactory, n3reasoner, parseNTriples, writeQuads } from '../dist/index.js';

const { namedNode, blankNode, variable, literal, quad } = dataFactory;
const RDF = 'http://www.w3.org/1999/02/22-rdf-syntax-ns#';
const LOG = 'http://www.w3.org/2000/10/swap/log#';
const XSD = 'http://www.w3.org/2001/XMLSchema#';
const ex = (name) => namedNode(`http://ex/${name}`);
const a = namedNode(`${RDF}type`);
const implies = namedNode(`${LOG}implies`);
const integer = (n) => literal(`${n}`, namedNode(`${XSD}integer`));
const PREFIXES = '@prefix : <http://ex/>. @prefix math: <http://www.w3.org/2000/10/swap/math#>.\n';

/** `{ …premise } => { …conclusion }` as N3.js represents it. */
function rule(premise, conclusion, name = 'n3-0') {
  const [left, right] = [blankNode(`${name}l`), blankNode(`${name}r`)];
  return [
    ...premise.map(([s, p, o]) => quad(s, p, o, left)),
    ...conclusion.map(([s, p, o]) => quad(s, p, o, right)),
    quad(left, implies, right),
  ];
}
const list = (head, items) => items.flatMap((item, i) => [
  [blankNode(`${head}${i}`), namedNode(`${RDF}first`), item],
  [blankNode(`${head}${i}`), namedNode(`${RDF}rest`), i + 1 < items.length ? blankNode(`${head}${i + 1}`) : namedNode(`${RDF}nil`)],
]);
const x = variable('x');
const text = (quads) => quads.map((q) => writeQuads([q]).replaceAll('http://ex/', ':')).sort();

test('a rule among the quads is a rule', async () => {
  const data = [quad(ex('s'), a, ex('A')), ...rule([[x, a, ex('A')]], [[x, a, ex('B')]])];
  assert.deepEqual(text(await n3reasoner(data)), [`<:s> <${a.value}> <:B> .`]);
  assert.equal((await n3reasoner(data, undefined, { output: 'deductive_closure' })).length, 2);
  // … and as the query, over text as over quads.
  const query = rule([[x, a, ex('B')]], [[x, ex('is'), ex('selected')]], 'q');
  assert.deepEqual(text(await n3reasoner(data, query)), ['<:s> <:is> <:selected> .']);
  assert.equal(
    await n3reasoner(`${PREFIXES}:s a :A. { ?x a :A } => { ?x a :B }.`, query),
    '<http://ex/s> <http://ex/is> <http://ex/selected> .\n',
  );
});

test('what a rule without variables says is not a fact', async () => {
  const data = [quad(ex('s'), a, ex('A')), ...rule([[ex('s'), a, ex('Z')]], [[ex('s'), a, ex('B')]])];
  assert.deepEqual(await n3reasoner(data), []);
  data.push(quad(ex('s'), a, ex('Z')));
  assert.deepEqual(text(await n3reasoner(data)), [`<:s> <${a.value}> <:B> .`]);
  // `{} => { … }`: no statement names the empty premise.
  assert.deepEqual(text(await n3reasoner(rule([], [[ex('a'), ex('b'), ex('c')]]))), ['<:a> <:b> <:c> .']);
});

test('lists in rules are lists', async () => {
  const [y, n] = [variable('y'), variable('n')];
  const data = [
    quad(ex('s'), ex('p'), integer(1)),
    quad(ex('s'), ex('q'), integer(2)),
    ...rule(
      [
        [x, ex('p'), y],
        [x, ex('q'), variable('z')],
        ...list('l', [y, variable('z')]),
        [blankNode('l0'), namedNode('http://www.w3.org/2000/10/swap/math#sum'), n],
      ],
      [[x, ex('sum'), n]],
    ),
  ];
  assert.deepEqual(text(await n3reasoner(data)), [`<:s> <:sum> "3"^^<${XSD}integer> .`]);
  // A list of the data that a rule passes on comes with its members, though they are not new.
  const pass = [quad(ex('s'), ex('p'), blankNode('d0')), ...list('d', [ex('o')]).map((t) => quad(...t)), ...rule([[x, ex('p'), y]], [[x, ex('q'), y]])];
  assert.equal(writeQuads(await n3reasoner(pass)), '<http://ex/s> <http://ex/q> ( <http://ex/o> ) .');
  // A cell that nothing refers to is a condition of the rule, not a list to leave out.
  const cell = [quad(ex('s'), a, ex('A')), ...rule([[ex('s'), a, ex('A')], ...list('c', [ex('o')])], [[ex('s'), a, ex('B')]])];
  assert.deepEqual(await n3reasoner(cell), []);
  // A triple term names the cell, so the cell keeps its label.
  const named = [quad(ex('s'), ex('p'), blankNode('d0')), quad(ex('s'), ex('q'), quad(ex('a'), ex('b'), blankNode('d0'))), ...list('d', [ex('o')]).map((t) => quad(...t))];
  assert.equal(writeQuads(named).split('\n').length, 4);
  assert.ok(writeQuads(named).endsWith(`_:d0 <${RDF}first> <http://ex/o> .\n_:d0 <${RDF}rest> <${RDF}nil> .`));
  // The time for a long list grows with its length, not with the square of it.
  const long = [quad(ex('s'), ex('p'), blankNode('d0')), ...list('d', Array(100_000).fill(ex('o'))).map((t) => quad(...t))];
  assert.equal(writeQuads(long).length, 100_000 * '<http://ex/o> '.length + '<http://ex/s> <http://ex/p> ( ) .'.length);
  // Cells that are no list stay statements.
  const loop = [[blankNode('c'), namedNode(`${RDF}first`), ex('o')], [blankNode('c'), namedNode(`${RDF}rest`), blankNode('c')]];
  assert.match(writeQuads(rule(loop, [[ex('s'), a, ex('B')]])), /_:c <[^>]*first> <http:\/\/ex\/o> \. _:c <[^>]*rest> _:c \./);
});

test('a derived list comes with its members', async () => {
  const data = `${PREFIXES}:s :p 1. { ?x :p ?y } => { ?x :l (?x ?y) }.`;
  for (const run of [n3reasoner(data, undefined, { outputType: 'quads' }), n3reasoner(parseNTriples(await n3reasoner(data)), undefined, { output: 'deductive_closure' })]) {
    const quads = await run;
    const after = (node, p) => quads.find((q) => q.subject.equals(node) && q.predicate.value === RDF + p).object;
    const [head] = quads.filter((q) => q.predicate.value === 'http://ex/l').map((q) => q.object);
    assert.equal(after(head, 'first').value, 'http://ex/s');
    assert.ok(after(after(head, 'rest'), 'first').equals(integer(1)));
    assert.equal(after(after(head, 'rest'), 'rest').value, `${RDF}nil`);
    assert.equal(quads.length, 5);
  }
});

test('formulas and rules come back as quads', async () => {
  const data = [
    quad(ex('b'), ex('c'), ex('d'), blankNode('f')),
    quad(ex('a'), ex('says'), blankNode('f')),
    ...rule([[x, ex('says'), variable('f')]], [[x, ex('told'), variable('f')]]),
  ];
  const told = await n3reasoner(data);
  assert.equal(told.length, 2);
  const [inside] = told.filter((q) => q.graph.termType === 'BlankNode');
  const [outside] = told.filter((q) => q.graph.termType === 'DefaultGraph');
  assert.ok(outside.object.equals(inside.graph));
  assert.ok(inside.equals(quad(ex('b'), ex('c'), ex('d'), outside.object)));
  assert.equal(writeQuads(told), '<http://ex/a> <http://ex/told> { <http://ex/b> <http://ex/c> <http://ex/d> . } .');

  const closure = await n3reasoner(`${PREFIXES}:s a :A. { ?x a :A } => { ?x a :B }.`, undefined, {
    output: 'deductive_closure_plus_rules', outputType: 'quads',
  });
  assert.equal(writeQuads(closure), [
    `<http://ex/s> <${a.value}> <http://ex/A> .`,
    `<http://ex/s> <${a.value}> <http://ex/B> .`,
    `{ ?x <${a.value}> <http://ex/A> . } <${implies.value}> { ?x <${a.value}> <http://ex/B> . } .`,
  ].join('\n'));
  // The answer has everything a next call needs to go on.
  const next = [...closure, quad(ex('t'), a, ex('A'))];
  assert.deepEqual(text(await n3reasoner(next)), [`<:t> <${a.value}> <:B> .`]);
});

test('parseNTriples reads the N3 that the reasoner writes', () => {
  const parse = (s) => writeQuads(parseNTriples(s));
  assert.equal(parse('{ ?x <u:p> ( ) . } <= { ?x <u:q> ( "a" ( ?y ) ) . } .\n'),
    `{ ?x <u:q> ( "a" ( ?y ) ) . } <${implies.value}> { ?x <u:p> <${RDF}nil> . } .`);
  // A blank node in a formula is not the one outside with the same label.
  const [inner, outer] = parseNTriples('<u:a> <u:p> { _:b <u:q> <u:c> . } .\n_:b <u:q> <u:c> .')
    .filter((q) => q.predicate.value === 'u:q');
  assert.notEqual(inner.subject.value, outer.subject.value);
  // `@forAll` makes an IRI a variable until the end of its formula.
  const [bound, free] = parseNTriples('<u:a> <u:p> { @forAll <u:x> . <u:x> <u:q> <u:c> . } .\n<u:x> <u:q> <u:c> .')
    .filter((q) => q.predicate.value === 'u:q');
  assert.equal(bound.subject.termType, 'Variable');
  assert.equal(free.subject.termType, 'NamedNode');
  for (const bad of ['<u:a> <u:b> .', '<u:a> <u:b> <u:c>', '{ <u:a> <u:b> <u:c> . } .', '} <u:a> <u:b> .', '<u:a> <u:b> [ ] .', '<u:a> <u:b> ( <u:c> .', '<u:a> <u:b> "c .']) {
    assert.throws(() => parseNTriples(bad), Error, bad);
  }
});

test('triple terms and base directions survive in both directions', () => {
  const triple = quad(ex('a'), ex('b'), literal('x', { language: 'ar', direction: 'rtl' }));
  const nt = writeQuads([quad(ex('s'), ex('p'), triple)]);
  assert.equal(nt, '<http://ex/s> <http://ex/p> <<( <http://ex/a> <http://ex/b> "x"@ar--rtl )>> .');
  const [{ object }] = parseNTriples(nt);
  assert.ok(object.equals(triple));
  assert.equal(object.object.datatype.value, `${RDF}dirLangString`);
  assert.ok(!object.equals(quad(ex('a'), ex('b'), literal('x', 'ar'))));
  assert.ok(!object.equals(quad(ex('a'), ex('c'), object.object)));
  assert.equal(literal('x', '').datatype.value, `${XSD}string`);
  assert.throws(() => writeQuads([quad(ex('s'), ex('p'), literal('x', { language: 'ar', direction: 'up' }))]), /base direction/);
});

test('only the default graph is the document', async () => {
  const named = quad(ex('s'), a, ex('A'), ex('g'));
  assert.deepEqual(await n3reasoner([named, quad(ex('t'), a, ex('A'))], undefined, { output: 'deductive_closure', outputType: 'string' }),
    `<http://ex/t> <${a.value}> <http://ex/A> .\n`);
  await assert.rejects(() => n3reasoner([named]), /default graph/);
  const itself = blankNode('f');
  assert.throws(() => writeQuads([quad(itself, ex('p'), ex('o'), itself), quad(ex('s'), ex('p'), itself)]), /contains itself/);
  assert.throws(() => writeQuads([quad(variable('x y'), a, ex('A'))]), /variable name/);
});

test('each document has its own blank nodes and its own base', async () => {
  const same = '{ ?x a :A, :B } => { :same :node ?x }.';
  assert.equal(await n3reasoner([`${PREFIXES}_:b a :A.`, `${PREFIXES}_:b a :B. ${same}`]), '');
  assert.match(await n3reasoner([`${PREFIXES}_:b a :A, :B. ${same}`]), /^<http:\/\/ex\/same> <http:\/\/ex\/node> _:b \.$/m);
  // `_:` in strings, IRIs, comments and names is no blank node.
  const tricky = `${PREFIXES}@prefix a_: <http://ex/a#>.
:s :p "_:b", '_:b', """"_:b" ""_:b""", '''_:b''', "\\"_:b", <http://ex/_:b>, a_:b . # _:b "
_:b :p _:d1_b.`;
  const answer = await n3reasoner([`${PREFIXES}_:b :p :o.`, tricky], undefined, { output: 'deductive_closure' });
  for (const kept of ['"_:b"', '"\\"_:b\\" \\"\\"_:b"', '"\\"_:b"', '<http://ex/_:b>', '<http://ex/a#b>']) {
    assert.ok(answer.includes(`<http://ex/p> ${kept} .`), `${kept} in ${answer}`);
  }
  assert.equal(new Set(answer.match(/_:[\w]+(?= [<.])/g).filter((label) => label !== '_:b')).size, 2, answer);
  const bases = await n3reasoner(['@base <http://ex/x/>. <s> <p> <o>.', '<s> <p> <o>.'], undefined, { output: 'deductive_closure' });
  assert.deepEqual(bases.trim().split('\n').sort(), ['<file:///s> <file:///p> <file:///o> .', '<http://ex/x/s> <http://ex/x/p> <http://ex/x/o> .']);
});

test('a blank node after a statement dot belongs to the second document', async () => {
  const first = '_:b a <urn:A>.';
  const second = '<urn:s> <urn:p> <urn:o>._:b a <urn:B>. '
    + '{ ?x a <urn:A>, <urn:B> } => { <urn:same> <urn:node> ?x }.';
  assert.equal(await n3reasoner([first, second]), '');
  // A dot inside a prefix is part of the name, not a statement boundary.
  const dotted = '@prefix a._: <http://ex/>. <urn:s> <urn:p> a._:b.';
  const facts = await n3reasoner([first, dotted], undefined, { output: 'deductive_closure' });
  assert.match(facts, /<urn:s> <urn:p> <http:\/\/ex\/b> \./);
});

test('a long list round-trips without passing every cell as a function argument', () => {
  const n = 70_000;
  const input = '<urn:s> <urn:p> ( ' + '<urn:item> '.repeat(n) + ') .';
  const quads = parseNTriples(input);
  assert.equal(quads.length, 2 * n + 1);
  assert.equal(writeQuads(quads), input);
});

for (const object of ['42', '-3.25', '1.2e+3', '.5', '2.E-1', '"a"@en', '"_:b"@en-GB', '"_:b"', '( 42 )']) {
  test(`joined documents keep blank nodes separate after ${object}`, async () => {
    const first = '_:b a <urn:A>.';
    const rule = '{ ?x a <urn:A>, <urn:B> } => { <urn:same> <urn:node> ?x }.';
    for (const gap of [' ', '', '# _:b in a comment\n']) {
      const second = `<urn:s> <urn:p> ${object}.${gap}_:b a <urn:B>. ${rule}`;
      assert.equal(await n3reasoner([first, second]), '', second);
      // Repeated labels within the second document still denote one node.
      const both = second.replace('_:b a <urn:B>', '_:b a <urn:A>. _:b a <urn:B>');
      assert.match(await n3reasoner([first, both]), /^<urn:same> <urn:node> _:/);
    }
  });
}

test('joined documents preserve prefixed names, escapes and opaque text', async () => {
  const names = String.raw`@prefix a._: <http://ex/>. @prefix : <http://ex/>.
<urn:s> <urn:p> a._:b, :x._:b, :x\#_:b, :y\._:b, <urn:_:b>, "_:b". # _:b
_:b a <urn:B>.`;
  const facts = await n3reasoner(['_:b a <urn:A>.', names], undefined, { output: 'deductive_closure' });
  for (const term of ['<http://ex/b>', '<http://ex/x._:b>', '<http://ex/x#_:b>', '<http://ex/y._:b>', '<urn:_:b>', '"_:b"']) {
    assert.ok(facts.includes(`<urn:s> <urn:p> ${term} .`), facts);
  }
});
