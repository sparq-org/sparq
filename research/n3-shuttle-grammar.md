# A Shuttle grammar for N3 (#3041)

Written by an AI agent, 2026-12-29.

**Question.** Shuttle generates parsers that look at most two tokens ahead. The Shuttle RFC
lists it as an open risk whether that is enough for Notation3. Is it, and does a generated
parser read N3 like the hand-written one?

**Answer.** One token is enough. The parser generated from
[`crates/sparq-reason/grammar/n3.shuttle`](../crates/sparq-reason/grammar/n3.shuttle) reads the
N3 suites and random documents exactly like `sparq_reason::n3::parser`. It is behind the
opt-in feature `n3-shuttle`. Only `@keywords`, which the W3C grammar has dropped, is outside
what any fixed lookahead can do.

## The grammar of the Community Group is LL(1)

FIRST and FOLLOW sets of the published grammar (`grammar/n3.g4` in `w3c/N3`), computed on token
kinds, leave no table cell with two alternatives. Three things need care:

1. **A formula's last dot may be missing, and a SPARQL-style directive has none.** The content of
   `{ }` is `(directive | statement '.')* statement?`. As a loop, one token can't tell whether a
   statement is the last one. The published grammar solves this with recursion. The Shuttle
   grammar keeps the loop and a local variable that says whether the statement before is closed.
2. **`[ id <iri> … ]`.** The published token `IPLSTART` is `'[' WS* 'id'`. Under the longest match
   rule it also matches the start of `[ id:p … ]` and `[ identity:p … ]`, which are ordinary
   property lists. The Shuttle grammar has a token for the word `id` and decides in the parser.
   This is a mistake in the published grammar.
3. **Words after `@`.** `@is`, `@prefix` and others are also well-formed language tags. The token
   for the word wins, so the grammar lists these words as language tags after a string.

## The counterexample: `@keywords`

```n3
@keywords is, of.
a b c.
```

After this directive `a`, `b` and `c` are the names `:a`, `:b` and `:c`. Without it `a` is
`rdf:type` in verb position and the bare words are errors. The directive can stand any distance
before the word, so no fixed lookahead decides the token, and no fixed token rules describe it.
The generated parser refuses `@keywords`.

## How the generated parser builds N3 terms

The Rust backend's own terms are those of RDF: no formula, no variable, no list. The grammar
therefore emits parse events (a kind and up to two texts) through the ordinary `emit` action,
in the order of the text. A small hand-written builder (`src/n3/generated/mod.rs`) turns them
into N3 terms. It uses the hand-written parser's own code for the base, prefixes, quantifier
scopes, blank node names, the nesting limit and the split into facts and rules. The generator
needed no change for this.

So a difference between the parsers is a difference in reading text, which is what the comparison
is for.

## What the comparison found

Once the grammar was right, every difference left was a mistake of the hand-written parser. The
larger ones:

- the datatype of a literal was lost when white space stood before `^^`,
- a prefixed name ran on through quotes, angle brackets, `=` and other signs,
- a local name could start with a dot or a hyphen,
- the dot of a number such as `.5` was taken for the end of a statement,
- prefixes such as `base:` and `true.z:` were read as keywords.

They are fixed, and each has a test in `crates/sparq-reason/tests/n3_parser_edges.rs`.

The hand-written parser still accepts some documents that the grammar refuses: a missing final
dot, `@keywords`, and an escaped backslash in an IRI, which the N3 writer relies on. A few odd
ones are the other way round, such as `"""a"`, which by the longest match rule is an empty string
followed by `"a"`.

## What runs in CI

- `crates/sparq-reason/tests/n3_shuttle.rs` (feature leg `sparq-reason (n3-shuttle)`): random
  documents with white space between the tokens must read exactly the same. Without it, or with a
  damaged character, no document may have two readings. The nesting limit is the same, on an
  ordinary thread.
- `crates/sparq-reason/tests/n3_random_documents.rs`: random documents that are written together
  with the statements they make, for both parsers and the N3 writer. This checks the code that the
  two parsers share: the base, prefixes, quantifiers and blank node names.
- `crates/sparq-conformance/tests/n3_shuttle_suite.rs` (inference job): every file of the N3
  suites. The files that only the hand-written parser reads are named there.

## Why the hand-written parser stays the default

It reads `@keywords`, strict Turtle and documents without a final dot. It can limit the memory of
a document from an untrusted source while it reads, and stop at the first error. The generated
parser can't be stopped by the code that receives its events, and gives each text its own
allocation. It is worth having as an independent check of the other.

## For upstream

Not sent. To `jeswr/rdf-shuttle`: the grammar, the answer to the RFC's question, and the wish for
a sink that can stop the parser. To `w3c/N3`: the token `IPLSTART`.
