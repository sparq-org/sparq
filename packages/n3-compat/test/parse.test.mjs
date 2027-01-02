// Random documents give the same quads, tokens, callbacks and errors as with N3.js.
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { ours, random, theirs } from './random.mjs'

const spaces = [' ', ' ', ' ', '', '', '\n', '\r\n', '\t', '\r', '  \n  ']
const formats = [undefined, 'Turtle', 'TriG', 'N-Triples', 'N-Quads', 'N3', 'text/n3', 'text/turtle']
const bases = ['http://b/c/d?e#f', 'http://b', 'http://b?q', 'x:y', 'urn:a/b/c', '//h/i', 'file:///a/b/../c/', `http://long/${'a'.repeat(300)}/`]
const flags = ['isImpliedBy', 'implicitEmptyPrefix', 'emptyFormulaAsTrue', 'explicitQuantifiers', 'formulaScopedBlankNodes', 'parseUnsupportedVersions']

const words = [
  // IRIs
  '<a>', '<http://ex.org/b>', '<#f>', '<?q>', '</r/../s>', '<./x/../../y>', '<//h/p>', '<>', '<a\\u0062>', '<a b>',
  '<a\\u0020>', '<a\\n>', '<a:b:c>', '<a/b:c>', '<..>', '<.>',
  // Names, keywords, blank nodes and variables
  ':a', 'p:b', 'p:', ':', 'p:a.b', 'p:a.', 'p:%41', 'p:%4', 'p:a\\-b', 'p:\\~', 'é:ü', 'p:😀', 'x:y', 'p.q:r', 'p:a:b', 'p:1',
  'has:x', 'is-x:y', 'of', 'has', 'is', 'id', 'a', 'a:b', 'true', 'false', 'trueish:x', 'true.', 'falsy',
  '_:b', '_:b.c', '_:b.', '_:1', '_:é', '_:', '_:-a', '_:a:b', '?x', '?x.y', '?é', '?1', '?', '?a:b',
  // Numbers and strings
  '1', '1.5', '1.', '.5', '1e5', '1.e5', '-1', '+.5', '1.5e', '1e', '1.5.', '--ltr', '--rtl', '--', '-',
  '"a"', "'a'", '"é"', '"a\\n"', '"a\\x"', '"a\\u00e9"', '"a\\ud800"', '"""a"b\nc"""', "'''a\r\nb'''", '"""\n\n"""',
  '"""a\\"""', '"', '""', "''", '"a\nb"', '"\\', '"""', "'''a'", '"@"', '""""a"""', '"""a""""',
  '@en', '@en-us', '@en-', '@EN-GB--ltr', '@en--rtl', '@en--ltx', '@abcdefghi', '@en-abcdefghij',
  '^^', '^^<t>', '^^xsd:x', '^^p:t', '^^ <t>', '^^#c\n<t>', '^^rdf:langString', '^^^', '^', '!', '^p:a', '!p:a',
  // Directives
  '@prefix', 'PREFIX', 'prefix', '@base', 'BASE', 'base', '@version', 'version', '@prefix p: <http://p/>', 'PREFIX q: <http://q/>',
  '@prefix : <http://e/> .', '@base <http://z/y/> .', 'BASE <w/>', '@version "1.2" .', 'VERSION "1.1"', 'VERSION "9"',
  "VERSION '1.2'", '@foo', '@forSome', '@forAll', '@forAll :x .', '@forSome <a>, <b> .', 'GRAPH', 'graph', 'MESSAGE',
  '@message .', 'message',
  // Punctuation, and what isn't allowed anywhere
  '.', '.', '.', '.', ',', ';', ';', '[', ']', '[]', '(', ')', '()', '{', '}', '{}', '{|', '|}', '<<', '>>', '<<(', ')>>',
  '~', '~ _:r', '=', '=>', '<=', '<-', '|', '&', '\\', '§', '\u00a0', '\ufeff', '\u0000', '# c', '#', '#c\n',
  // Whole statements
  '<a> <b> <c> .', ':s :p :o , "x"@en ; :q ( 1 2 ) .', '[ :p :o ] :q :r .', '<<( <a> <b> <c> )>>', '<< <a> <b> <c> >>',
  '<< <a> <b> <c> ~ <r> >>', '{| :p :o |}', '<g> { <a> <b> <c> }', '{ :a :b :c } => { :d :e :f } .', '( [ :a ( ) ] ( :b ) )',
  '<a> <b> <c> <d> .', '_:a <b> _:c <d> .', '[ id <x> :p :o ]', ':a!:b^:c', '{ :a :b _:c . { _:c :b _:c } :x :y }',
  '@prefix p: <http://inner/> .'
]
const nodes = ['<a>', ':b', 'p:c', '_:d', '"x"', '1', '[]', '( 1 :a )', '[ :p :q ]', '<<( <a> <b> <c> )>>', '<< :a :b :c >>',
  '{ :a :b :c }', '"l"@en', '"t"^^p:t', "'''\nz'''", '?v', 'true', '{ _:d :b [ :c _:d ] }', ':a!:b', '(:x!:y "s"^:z)', '<<:a :b :c ~ :r>>']

function document ({ below, chance, pick }) {
  let text = chance(0.7)
    ? '@prefix : <http://e/> . @prefix p: <http://p/> . @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n'
    : ''
  const length = 1 + below(1 + below(30))
  const statements = chance(0.5)
  for (let i = 0; i < length; i++) {
    if (statements) {
      const more = pick(['', '', ` , ${pick(nodes)}`, ` ; a ${pick(nodes)}`, ` {| :p ${pick(nodes)} |}`, ' ~ :r', ' <g>', ' ;'])
      text += `${pick(nodes)} ${pick(nodes.slice(0, 4))} ${pick(nodes)}${more} .${pick(spaces)}`
    } else text += pick(words) + pick(spaces)
  }
  if (chance(0.3)) {
    const at = below(text.length)
    text = text.slice(0, at) + pick([text.slice(at + 1), pick(words) + text.slice(at), ''])
  }
  // Half of a surrogate pair can't be in a file, and N3.js itself reads it in different ways
  return text.isWellFormed() ? text : ''
}

function options ({ below, chance, pick }) {
  const result = { format: pick(formats) }
  if (chance(0.5)) result.baseIRI = pick(bases)
  if (chance(0.2)) result.blankNodePrefix = pick(['', '_:', '_:x', 'y'])
  for (const flag of flags) if (chance(0.2)) result[flag] = true
  if (chance(0.2)) result.maxTripleTermDepth = below(3)
  if (chance(0.2)) result.directives = ['MESSAGE']
  if (chance(0.05)) result.version = pick(['1.2', '3'])
  return result
}

const show = value => value instanceof Error ? `error ${value.message} ${JSON.stringify(value.context)}` : JSON.stringify(value)
const quad = ({ subject, predicate, object, graph }) => show([subject, predicate, object, graph])

// Hands out the pieces of a document as a stream does
function stream (pieces, listen) {
  const listeners = {}
  listen({ on: (event, listener) => { listeners[event] = listener } })
  for (const piece of pieces) listeners.data(piece)
  listeners.end()
}

const ways = {
  parse: ({ Parser }, { text, options }, note) => {
    const parser = new Parser(options)
    for (const document of [text, '<rel> <a> <b>.']) for (const found of parser.parse(document)) note(quad(found))
  },
  parseStream: ({ Parser }, { pieces, options, observed }, note) => stream(pieces, input => new Parser(options).parse(input, {
    onQuad: (error, found, prefixes) => note(error ? show(error) : found ? quad(found) : show(prefixes)),
    onPrefix: (prefix, iri) => note(`prefix ${prefix} ${show(iri)}`),
    onVersion: version => note(`version ${version}`),
    onDirective: name => note(`directive ${name}`),
    ...observed && {
      onComment: comment => note(`comment ${comment}`),
      onToken: token => note(`token ${show(token)}`),
      onTokenEnd: token => note(`end ${show(token)}`)
    }
  })),
  tokenize: ({ Lexer }, { text, lexer }, note) => {
    for (const token of new Lexer(lexer).tokenize(text)) note(show(token))
  },
  tokenizeStream: ({ Lexer }, { pieces, lexer }, note) => stream(pieces, input =>
    new Lexer(lexer).tokenize(input, (error, token) => note(show(error ?? token))))
}

function outcome (library, way, input) {
  // The two libraries number their blank nodes from here on in the same way
  let count = 0
  library.Parser._resetBlankNodePrefix()
  library.DataFactory.blankNode = name => new library.BlankNode(name || `new${count++}`)
  const lines = []
  try {
    ways[way](library, input, line => lines.push(line))
  } catch (error) {
    lines.push(show(error))
  }
  // After an error, the lexer of N3.js still reads the tokens of the same piece
  const end = input.observed ? lines.findIndex(line => line.startsWith('error ')) : -1
  return end < 0 ? lines : lines.slice(0, end + 1)
}

for (const [seed, way] of Object.keys(ways).entries()) {
  test(`${way}: 15,000 random documents`, () => {
    const source = random(seed)
    for (let i = 0; i < 15000; i++) {
      const text = document(source)
      const whole = source.chance(0.3) ? Buffer.from(text) : text
      const cuts = Array.from({ length: source.below(6) }, () => source.below(whole.length + 1)).sort((a, b) => a - b)
      const settings = options(source)
      const input = {
        text,
        options: settings,
        observed: source.chance(0.3),
        lexer: { ...settings, lineMode: /^N-/.test(settings.format), n3: /n3$/i.test(settings.format), comments: source.chance(0.3) },
        pieces: [0, ...cuts].map((from, at) => whole.slice(from, cuts[at]))
      }
      const expected = outcome(theirs, way, input)
      // With some wrong documents, N3.js runs into an error of its own
      if (/Cannot read properties|undefined\//.test(expected.at(-1))) continue
      assert.deepEqual(outcome(ours, way, input), expected, `${JSON.stringify(input)}`)
    }
  })
}
