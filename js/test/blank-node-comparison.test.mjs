// `Dataset.equals()` and `Dataset.contains()` with blank nodes: labels do not count, structure does.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { DataFactory as DF, Dataset } from '../dist/index.js';

await Dataset.create(); // loads the engine
const n = (name) => DF.namedNode(`http://e/${name}`);
const b = (label) => DF.blankNode(label);
const edge = (from, to) => DF.quad(b(from), n('next'), b(to));
const nodes = Array.from({ length: 500 }, (_, i) => i);
const chain = (length, label) => nodes.slice(0, length).map((i) => edge(`${label}${i}`, `${label}${i + 1}`));
const cycle = (length, label) => nodes.slice(0, length).map((i) => edge(`${label}${i}`, `${label}${(i + 1) % length}`));
const dataset = (quads) => Dataset.fromQuadsSync(quads);

test('a copy with other labels is equal and contained, however long its chains are', () => {
  for (const length of [1, 20, 200, 500]) {
    const given = dataset(chain(length, 'a'));
    const copy = chain(length, 'b').reverse();
    assert.ok(given.equals(copy), `equals, ${length}`);
    assert.ok(given.contains(copy), `contains, ${length}`);
    assert.ok(given.contains(copy.slice(1)), `contains a part, ${length}`);
    assert.ok(!given.contains([...copy, edge(`b${length}`, 'end')]), `contains no longer chain, ${length}`);
    assert.ok(!given.equals(copy.slice(1)), `is not equal to a part, ${length}`);
  }
});

test('equals tells structures apart in which all blank nodes look alike', () => {
  const both = (quads) => quads.flatMap((quad) => [quad, DF.quad(quad.object, quad.predicate, quad.subject)]);
  const two = dataset([...both(cycle(3, 'a')), ...both(cycle(3, 'b'))]);
  assert.ok(!two.equals(both(cycle(6, 'c'))));
  assert.ok(two.equals([...both(cycle(3, 'x')), ...both(cycle(3, 'y'))]));

  // Two graphs with 16 nodes in which every node, and every pair of nodes, has the same surroundings.
  const grid = nodes.slice(0, 16).map((i) => [Math.floor(i / 4), i % 4]);
  const graph = (label, linked) =>
    grid.flatMap(([i, j]) => grid.filter(([k, l]) => linked(i, j, k, l)).map(([k, l]) => edge(`${label}${i}${j}`, `${label}${k}${l}`)));
  const rook = (label) => graph(label, (i, j, k, l) => (i === k) !== (j === l));
  const steps = ['01', '03', '10', '30', '11', '33'];
  const shrikhande = graph('s', (i, j, k, l) => steps.includes(`${(k - i + 4) % 4}${(l - j + 4) % 4}`));
  assert.equal(rook('a').length, shrikhande.length);
  assert.ok(!dataset(rook('a')).equals(shrikhande));
  assert.ok(dataset(rook('a')).equals(rook('b').reverse()));
  assert.ok(!dataset([...rook('a'), ...rook('b')]).equals([...rook('c'), ...shrikhande]));
});

test('contains lets two blank nodes stand for one, equals does not', () => {
  const given = dataset([DF.quad(n('s'), n('p'), b('x'))]);
  const twice = [DF.quad(n('s'), n('p'), b('y')), DF.quad(n('s'), n('p'), b('z'))];
  assert.ok(given.contains(twice));
  assert.ok(!given.equals(twice));
  // A blank node stands for a blank node, not for a name.
  assert.ok(!dataset([DF.quad(n('s'), n('p'), n('o'))]).contains(twice));
});

test('blank nodes in triple terms, graph names and beside text with a direction count as well', () => {
  const direction = DF.literal('x', { language: 'ar', direction: 'rtl' });
  const quads = (x, y, value = direction) => [
    DF.quad(b(x), n('says'), DF.quad(b(y), n('p'), DF.quad(b(x), n('p'), value))),
    DF.quad(b(y), n('p'), value, b(x)),
  ];
  const given = dataset(quads('a', 'b'));
  for (const [x, y] of [['c', 'd'], ['b', 'a']]) {
    assert.ok(given.equals(quads(x, y)));
    assert.ok(given.contains(quads(x, y)));
    assert.ok(given.contains(quads(x, y).slice(1)));
  }
  for (const other of [quads('c', 'c'), quads('c', 'd', DF.literal('x', 'ar')), [quads('c', 'd')[0], quads('d', 'c')[1]]]) {
    assert.ok(!given.equals(other));
    assert.ok(!given.contains(other));
  }
  // The blank node of the operand can't stand for a triple term.
  assert.ok(!given.contains([DF.quad(b('x'), n('says'), b('y'))]));
});

test('many blank nodes that look alike, or stand beside many literals, are compared at once', () => {
  const copies = (label) => Array.from({ length: 100_000 }, (_, i) => DF.quad(b(`${label}${i}`), n('p'), DF.literal('x')));
  const started = performance.now();
  assert.ok(dataset(copies('a')).equals(copies('b')));
  assert.ok(performance.now() - started < 5_000, 'equals');

  const leaves = Array.from({ length: 3_200 }, (_, i) => DF.quad(b('root'), n(`p${i}`), b(`leaf${i}`)));
  const literals = leaves.map((quad) => DF.quad(quad.subject, quad.predicate, DF.literal('x')));
  assert.ok(dataset([...leaves, ...literals]).contains(leaves));
});

test('a comparison that would not end throws', () => {
  const complete = (size, label) =>
    nodes.slice(0, size).flatMap((i) => nodes.slice(0, size).filter((j) => i !== j).map((j) => edge(`${label}${i}`, `${label}${j}`)));
  const given = dataset(complete(11, 'a'));
  assert.ok(given.equals(complete(11, 'b')));
  assert.ok(given.contains(complete(11, 'b')));
  assert.throws(() => given.contains(complete(12, 'b')), /cannot compare these datasets/);
});

test('an operand with terms that no dataset can hold is not contained, equal or subtracted', () => {
  const quad = DF.quad(n('s'), n('p'), n('o'));
  const given = dataset([quad]);
  for (const odd of [
    DF.quad(n('s'), n('p'), DF.variable('o')),
    DF.quad(b('s'), n('p'), DF.variable('o')),
    DF.quad(n('s'), DF.literal('p'), b('o')),
    DF.quad(n('s'), n('p'), DF.quad(n('s'), n('p'), DF.variable('o'))),
  ]) {
    assert.ok(!given.has(odd));
    assert.ok(!given.contains([odd]));
    assert.ok(!given.equals([odd]));
    assert.equal(given.intersection([odd, quad]).size, 1);
    assert.equal(given.difference([odd]).size, 1);
  }
});
