// SHACL Compact Syntax 1.2, Extended — an Unofficial Proposal Draft (issue #2722).
//
// GROUNDING. research/specs/shaclc-extended-estate-recon.md records the code and the W3C
// versions this text was written from. The normative content is the behaviour of
// crates/sparq-shaclc, whose parsers are generated from grammar/shaclc12ext.shuttle.
//
// TESTED TEXT. crates/sparq-shaclc/tests/spec_examples.rs reads this file. Blocks are tagged:
//   shaclc            parsed by both parsers; the next `turtle` block is the result
//   shaclc-extended   rejected by the strict parser; the next `turtle` block is the result
//   shaclc-invalid    rejected by both parsers
//   turtle-extended   refused by the strict writer, written by the extended writer
//   turtle-refused    refused by both writers; the next `residual` block is what they report
//   ebnf, datatypes   compared with the grammar, and run over every fixture of the crate
// The first `shaclc`/`turtle` pair is the prologue put in front of every later example.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite

#set document(title: "SHACL Compact Syntax 1.2, Extended")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")

// The identifier in front of a requirement; an anchor (`#req-sce-…`) in HTML.
#let req(id) = context {
  let label-text = "[" + id + "]"
  if target() == "html" {
    html.elem("span", attrs: (class: "req-id", id: "req-" + lower(id)))[#label-text]
  } else {
    text(size: 8pt, weight: "bold", fill: rgb("#555"))[#label-text]
  }
}

// Says what an example block is; the tag alone is invisible to a reader.
#let example-labels = (
  "shaclc": "Compact syntax",
  "shaclc-extended": "Compact syntax, extended profile only",
  "shaclc-invalid": "Rejected in both profiles",
  "turtle": "Triples",
  "turtle-extended": "Triples that only an extended writer accepts",
  "turtle-refused": "Triples that both writers refuse",
  "residual": "Residual",
)
#show raw.where(block: true): it => context {
  let label-text = example-labels.at(if it.lang == none { "" } else { it.lang }, default: none)
  if target() == "html" {
    if label-text != none { html.elem("p", html.elem("strong", label-text + ":")) }
    it
  } else {
    if label-text != none {
      block(above: 1em, below: 0.5em, sticky: true, text(size: 8pt, fill: rgb("#555"), label-text))
    }
    set text(size: 0.92em) if it.lang == "ebnf"
    it
  }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  The SHACL Compact Syntax is a short notation for SHACL shapes. This document defines it
  completely: a grammar, the RDF triples each production states, and what a program that
  writes the syntax guarantees. It adds two layers to the W3C Editor's Draft. The first
  covers the RDF 1.2 terms that SHACL 1.2 Core can constrain: triple terms, directional
  language strings and reifiers. The second is four extensions that carry arbitrary RDF
  beside the shapes. Two profiles keep the layers apart: a strict parser accepts the first
  layer and rejects the second.
]

#sotd()

= Introduction <sec-introduction>

A SHACL shapes graph #cite("SHACL12-CORE") is RDF, and many of its triples only connect lists
and blank nodes. The compact syntax states the same graph without spelling these out. This
document is for people who implement a parser or a writer for it.

== Relation to the W3C drafts <sec-relation>

The starting point is the Editor's Draft #cite("SHACL12-CS") of the W3C Data Shapes Working
Group. As of 24 December 2026 that draft has not been published as a Working Draft. It defines directives, shapes,
targets, constraints, property paths, counts and value arrays. All of that is part of this
document.

This document adds:

- triple terms as values, directional language strings, and the keywords `TripleTerm`,
  `reifierShape` and `reificationRequired` (@sec-rdf12);
- four extensions, available in the extended profile only (@sec-extensions);
- requirements for writers (@sec-writer) and a nesting limit (@sec-reading).

It differs from the Editor's Draft in seven further points:

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Subject][Editor's Draft][This document],
  [Predeclared prefixes], [`rdf`, `rdfs`, `sh`, `xsd`], [also `owl`],
  [Characters], [`IRIREF` excludes `=`; names stop at U+FFFD],
    [`IRIREF` and names as in RDF 1.2 Turtle, with the escape restrictions of SCE-DOC-3],
  [Ill-formed shapes], [a document that states one is not valid], [accepted (@sec-conformance)],
  [A bare IRI that means `sh:datatype`], [the datatypes supported by SPARQL 1.1],
    [the datatypes listed by RDF 1.2 Concepts (@sec-atoms)],
  [Lower bound of a count], [omitted if written `0`], [omitted if its value is not positive],
  [Subject of `owl:imports`], [the final base IRI], [the base IRI where `IMPORTS` occurs],
  [Fragment of the base IRI], [not mentioned], [removed from the document IRI],
)

A document of the Editor's Draft is a document of both profiles here unless it uses an
escape that SCE-DOC-3 forbids. These are `\u` and `\U` escapes that do not denote Unicode
scalar values, and escapes in an `IRIREF` that denote excluded characters, such as `\u0020`
(space) and `\U0000003E` (`>`).

Given an absolute base IRI, the document states the same triples except where one of the
last four rows applies. The first of these four is deliberate. The datatypes that SPARQL
1.1 supports do not include `xsd:date`, so the Editor's Draft reads
`ex:born xsd:date` as a constraint to instances of a class (@sec-rationale).

SHACL 1.2 Core has terms that neither the Editor's Draft nor the strict profile can write,
among them `sh:xone`, `sh:name`, `sh:uniqueMembers` and `sh:targetWhere`. The same holds for
the constraints of #cite("SHACL12-SPARQL"). The extended profile can write them as ordinary
RDF.

== Examples <sec-examples>

This document describes a library. It is complete: a document may consist of directives only.

```shaclc
BASE <http://example.org/library>
PREFIX ex: <http://example.org/ns#>
```

It states one triple, shown in Turtle:

```turtle
@base <http://example.org/library> .
@prefix ex: <http://example.org/ns#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix sh: <http://www.w3.org/ns/shacl#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .

<> a owl:Ontology .
```

The examples below continue these two texts. They omit the directives, the prefixes and the
`owl:Ontology` triple. Here is a first shape:

```shaclc
shape ex:BookShape -> ex:Book {
  closed=true ignoredProperties=[rdf:type] .
  ex:title     xsd:string|rdf:langString  [1..*] .
  ex:author    IRI @ex:PersonShape .
  ex:published xsd:date [0..1] .
}
```

```turtle
ex:BookShape a sh:NodeShape ;
  sh:targetClass ex:Book ;
  sh:closed true ;
  sh:ignoredProperties ( rdf:type ) ;
  sh:property [
    sh:path ex:title ;
    sh:or ( [ sh:datatype xsd:string ] [ sh:datatype rdf:langString ] ) ;
    sh:minCount 1
  ] , [
    sh:path ex:author ;
    sh:nodeKind sh:IRI ;
    sh:node ex:PersonShape
  ] , [
    sh:path ex:published ;
    sh:datatype xsd:date ;
    sh:maxCount 1
  ] .
```

= Conformance <sec-conformance>

The key words #strong[MUST], #strong[MUST NOT], #strong[SHOULD] and #strong[MAY] are to be
interpreted as described in #cite("RFC2119") and #cite("RFC8174") when they appear in
capitals. Examples, notes, @sec-introduction, @sec-security, @sec-rationale and @sec-status
are informative. A bracketed identifier such as [SCE-DOC-1] names one requirement. Those that
begin with SCE-MAP, SCE-RDF12 or SCE-EXT define the graph of a document; SCE-PARSE-1 requires
parsers to return that graph.

The #dfn[strict profile] is the compact syntax with the additions of @sec-rdf12. The
#dfn[extended profile] is the strict profile with the extensions of @sec-extensions. Each
class below exists for both profiles.

- A #dfn[document] of a profile is a sequence of Unicode characters that satisfies the
  SCE-DOC requirements for the grammar of that profile.
- A #dfn[parser] of a profile takes a sequence of characters and an absolute IRI, the
  #dfn[initial base], and satisfies the SCE-PARSE requirements.
- A #dfn[writer] of a profile takes an RDF graph and satisfies the SCE-WRITE requirements.

#req("SCE-DOC-1") A document, read as described in @sec-reading, MUST match `shaclcDoc` in the
grammar of its profile (@sec-grammar).

#req("SCE-DOC-2") Every prefix MUST be predeclared or declared by a `PREFIX` directive that
comes before its use.

#req("SCE-DOC-3") The digits of a `UCHAR` MUST give the code point of a Unicode scalar value.
In an `IRIREF` an escape MUST NOT denote a character that `IRIREF` excludes.

#req("SCE-DOC-4") The language tag in a `LANG_DIR`, without a direction, MUST be well-formed as
defined in #cite("RFC5646"), section 2.2.9. `@en` and `@i-klingon` are, `@e` and `@en-b` are not.

#req("SCE-FILE-1") A document that is stored or sent MUST be encoded in UTF-8, without a byte
order mark.

#req("SCE-PARSE-1") A parser MUST accept every document of its profile whose nesting
(@sec-reading) is at most 64. For every document it accepts, it MUST return the graph that
@sec-mapping, @sec-rdf12 and @sec-extensions define for it.

#req("SCE-PARSE-2") A parser MUST reject every input that is not a document of its profile.
It then MUST NOT return a graph, and SHOULD report the line and column of the error.

#req("SCE-PARSE-3") A parser MAY reject a document whose nesting exceeds 64. If it does,
it MUST report an error without exhausting its stack.

#req("SCE-PARSE-4") A parser MUST NOT retrieve anything, including the documents that
`IMPORTS` names.

#note[
  Acceptance does not mean that the result is a well-formed shapes graph. `ex:p minLength=ex:q`
  matches the grammar, and SHACL Core then treats the shape as ill-formed.
]

= Grammar <sec-grammar>

The grammar uses the EBNF notation of #cite("XML"), section 6. Upper-case names are terminals.
Lines marked `/* extended */` belong to the extended profile only: deleting them gives the
grammar of the strict profile.

== Productions <sec-productions>

```ebnf
shaclcDoc           ::= directive* ( nodeShape | shapeClass )*
                        ttlStatement*                               /* extended */
directive           ::= baseDecl | importsDecl | prefixDecl
baseDecl            ::= 'BASE' IRIREF
importsDecl         ::= 'IMPORTS' IRIREF
prefixDecl          ::= 'PREFIX' PNAME_NS IRIREF

nodeShape           ::= 'shape' iri targetClass?
                        annotation?                                 /* extended */
                        nodeShapeBody
shapeClass          ::= 'shapeClass' iri
                        annotation?                                 /* extended */
                        nodeShapeBody
targetClass         ::= '->' iri+
nodeShapeBody       ::= '{' constraint* '}'
constraint          ::= ( nodeOr+ | propertyShape ) '.'

nodeOr              ::= nodeNot ( '|' nodeNot )*
nodeNot             ::= '!'? nodeValue
nodeValue           ::= nodeParam '=' iriOrLiteralOrArray

propertyShape       ::= path ( propertyCount | propertyOr )*
                        propertyEscape?                             /* extended */
propertyCount       ::= '[' INTEGER '..' ( INTEGER | '*' ) ']'
propertyOr          ::= propertyNot ( '|' propertyNot )*
propertyNot         ::= '!'? propertyAtom
propertyAtom        ::= iri | nodeKind | shapeRef | propertyValue | nodeShapeBody
propertyValue       ::= propertyParam '=' iriOrLiteralOrArray
shapeRef            ::= '@' IRIREF | ATPNAME_LN | ATPNAME_NS
nodeKind            ::= 'BlankNode' | 'IRI' | 'Literal' | 'BlankNodeOrIRI'
                      | 'BlankNodeOrLiteral' | 'IRIOrLiteral' | 'TripleTerm'

path                ::= pathSequence ( '|' pathSequence )*
pathSequence        ::= pathEltOrInverse ( '/' pathEltOrInverse )*
pathEltOrInverse    ::= '^'? pathElt
pathElt             ::= pathPrimary ( '?' | '*' | '+' )?
pathPrimary         ::= iri | '(' path ')'

nodeParam           ::= anyParam | 'targetNode' | 'targetObjectsOf'
                      | 'targetSubjectsOf'
propertyParam       ::= anyParam | 'uniqueLang' | 'lessThan' | 'lessThanOrEquals'
                      | 'qualifiedValueShape' | 'qualifiedMinCount'
                      | 'qualifiedMaxCount' | 'qualifiedValueShapesDisjoint'
                      | 'reifierShape' | 'reificationRequired'
anyParam            ::= 'deactivated' | 'severity' | 'message' | 'class' | 'datatype'
                      | 'nodeKind' | 'minExclusive' | 'minInclusive' | 'maxExclusive'
                      | 'maxInclusive' | 'minLength' | 'maxLength' | 'pattern' | 'flags'
                      | 'languageIn' | 'equals' | 'disjoint' | 'closed'
                      | 'ignoredProperties' | 'hasValue' | 'in'

iriOrLiteralOrArray ::= iriOrLiteral | '[' iriOrLiteral* ']'
iriOrLiteral        ::= iri | literal | tripleTerm
tripleTerm          ::= '<<(' iri iri iriOrLiteral ')>>'
iri                 ::= IRIREF | PNAME_LN | PNAME_NS
                      | 'a'                                         /* extended */
literal             ::= string ( LANG_DIR | '^^' iri )?
                      | INTEGER | DECIMAL | DOUBLE | 'true' | 'false'
string              ::= STRING_LITERAL_QUOTE | STRING_LITERAL_SINGLE_QUOTE
                      | STRING_LITERAL_LONG_QUOTE | STRING_LITERAL_LONG_SINGLE_QUOTE

annotation          ::= ( ';' predicate )+                          /* extended */
propertyEscape      ::= '%' predicate ( ';' predicate )* '%'        /* extended */
ttlStatement        ::= iri predicate ( ';' predicate )* '.'        /* extended */
predicate           ::= iri object ( ',' object )*                  /* extended */
object              ::= iriOrLiteral | blankNode | collection       /* extended */
blankNode           ::= '[' predicate ( ';' predicate )* ']'        /* extended */
collection          ::= '(' object* ')'                             /* extended */
```

As in the Editor's Draft, `nodeParam` leaves out the parameters that SHACL Core forbids on node
shapes, and the `qualified…` parameters that depend on one of these.

== Terminals <sec-terminals>

```ebnf
IRIREF              ::= '<' ( [^#x00-#x20<>"{}|^#x60#x5C] | UCHAR )* '>'
PNAME_NS            ::= PN_PREFIX? ':'
PNAME_LN            ::= PNAME_NS PN_LOCAL
ATPNAME_NS          ::= '@' PNAME_NS
ATPNAME_LN          ::= '@' PNAME_LN
LANG_DIR            ::= '@' [a-zA-Z]+ ( '-' [a-zA-Z0-9]+ )*
                        ( '--' ( 'ltr' | 'rtl' ) )?
INTEGER             ::= [+-]? [0-9]+
DECIMAL             ::= [+-]? [0-9]* '.' [0-9]+
DOUBLE              ::= [+-]? ( [0-9]+ '.' [0-9]* | '.'? [0-9]+ ) [eE] [+-]? [0-9]+
STRING_LITERAL_QUOTE
                    ::= '"' ( [^#x22#x5C#xA#xD] | ECHAR | UCHAR )* '"'
STRING_LITERAL_SINGLE_QUOTE
                    ::= "'" ( [^#x27#x5C#xA#xD] | ECHAR | UCHAR )* "'"
STRING_LITERAL_LONG_QUOTE
                    ::= '"""' ( ( '"' | '""' )? ( [^#x22#x5C] | ECHAR | UCHAR ) )* '"""'
STRING_LITERAL_LONG_SINGLE_QUOTE
                    ::= "'''" ( ( "'" | "''" )? ( [^#x27#x5C] | ECHAR | UCHAR ) )* "'''"
UCHAR               ::= '\u' HEX HEX HEX HEX | '\U' HEX HEX HEX HEX HEX HEX HEX HEX
ECHAR               ::= '\' [tbnrf#x22#x27#x5C]
PN_PREFIX           ::= PN_CHARS_BASE ( ( PN_CHARS | '.' )* PN_CHARS )?
PN_LOCAL            ::= ( PN_CHARS_U | ':' | [0-9] | PLX )
                        ( ( PN_CHARS | '.' | ':' | PLX )* ( PN_CHARS | ':' | PLX ) )?
PLX                 ::= '%' HEX HEX | '\' [_~.!$&#x27()*+,;=/?#x23@%-]
HEX                 ::= [0-9A-Fa-f]
PN_CHARS_BASE       ::= [A-Za-z#xC0-#xD6#xD8-#xF6#xF8-#x2FF#x370-#x37D#x37F-#x1FFF]
                      | [#x200C-#x200D#x2070-#x218F#x2C00-#x2FEF#x3001-#xD7FF]
                      | [#xF900-#xFDCF#xFDF0-#xFFFD#x10000-#xEFFFF]
PN_CHARS_U          ::= PN_CHARS_BASE | '_'
PN_CHARS            ::= PN_CHARS_U | [0-9#xB7#x300-#x36F#x203F-#x2040-]
WS                  ::= [#x20#x9#xD#xA]+
COMMENT             ::= '#' [^#xA#xD]*
```

== Reading rules <sec-reading>

A document is divided into tokens from left to right. A token is an occurrence of a quoted
string of @sec-productions, or of `WS`, `COMMENT`, or a terminal that @sec-productions
mentions. At each point the longest possible token is taken. `WS` and `COMMENT` tokens are
then dropped.

Keywords are case-sensitive. Because the longest token wins, `[0..1]` contains the integers
`0` and `1`, `@en` is a language tag, and `@en:` is a reference to a shape in the namespace
`en`.

The #dfn[nesting] of a document is the largest number of opening brackets `{`, `(`, `[`
and `<<(` that are open at one point. Each `<<(` counts once. Only bracket tokens count,
so brackets in strings and comments do not contribute.

= Triples <sec-mapping>

This section defines the graph of a document. Turtle notation is used for the triples:
`[ … ]` is a blank node, and `( … )` is an RDF list, which is `rdf:nil` when it is empty.
Each blank node and each list cell is new for every occurrence of a production. The graph
contains no triples other than those defined here.

== Directives and IRIs <sec-directives>

A parser keeps a #dfn[base IRI] and a set of prefixes. At the start of a document the base
IRI is the initial base, and the prefixes are `rdf`, `rdfs`, `sh`, `xsd` and `owl` with their
usual namespaces, shown in @sec-examples.

#req("SCE-MAP-1") An `IRIREF` denotes the text between its angle brackets, with escapes
replaced, resolved against the base IRI in force at that point. Resolution follows
#cite("RFC3986"), section 5.2, and includes the removal of dot segments.

#req("SCE-MAP-2") A prefixed name denotes the namespace of its prefix followed by its local
part, in which `\` is removed before the character it escapes and `%` sequences are kept.

#req("SCE-MAP-3") `BASE` sets the base IRI. `PREFIX` binds a prefix to an IRI and replaces an
earlier binding, including a predeclared one.

The #dfn[document IRI] is the base IRI in force after the last directive, without its
fragment.

#req("SCE-MAP-4") A document states `d rdf:type owl:Ontology`, where `d` is the document IRI.
`IMPORTS` with the IRI `i` states `b owl:imports i`, where `b` is the base IRI in force at the
directive, without its fragment.

`IMPORTS` therefore belongs after `BASE`:

```shaclc
BASE <http://example.org/library#shapes>
IMPORTS <people>
PREFIX : <#>
shape :LoanShape { }
```

```turtle
<http://example.org/library> a owl:Ontology ;
  owl:imports <http://example.org/people> .
<http://example.org/library#LoanShape> a sh:NodeShape .
```

== Shapes <sec-shapes>

Let `n` be the IRI after `shape` or `shapeClass`.

#req("SCE-MAP-5") `nodeShape` states `n rdf:type sh:NodeShape`, and `n sh:targetClass c` for
each IRI `c` after `->`. `shapeClass` states `n rdf:type sh:NodeShape` and
`n rdf:type rdfs:Class`.

#req("SCE-MAP-6") The constraints of a `nodeShapeBody` apply to one node. For the body of a
`nodeShape` or `shapeClass` this is `n`. For a body that is a `propertyAtom` it is a new blank
node.

== Constraints <sec-constraints>

A constraint is built from #dfn[pairs] of a predicate and a value. To #dfn[attach] the pair
`p v` to a node `x` is to state the triple `x p v`.

#req("SCE-MAP-7") A `nodeValue` or `propertyValue` with keyword `k` and value `v` is the pair
`sh:k v`. An array is the RDF list of its members.

#req("SCE-MAP-8") `!` before the pair `p v` gives the pair `sh:not [ p v ]`.

#req("SCE-MAP-9") A `nodeOr` or `propertyOr` of one member is the pair of that member. With
members `p1 v1` to `pk vk`, separated by `|`, it is the pair
`sh:or ( [ p1 v1 ] … [ pk vk ] )`.

#req("SCE-MAP-10") Each `nodeOr` is attached to the node its body applies to.

```shaclc
shape ex:OpenAccessShape {
  targetNode=ex:Catalogue !class=ex:Archive .
  nodeKind=sh:IRI|in=[ex:Catalogue "catalogue"] severity=sh:Warning .
}
```

```turtle
ex:OpenAccessShape a sh:NodeShape ;
  sh:targetNode ex:Catalogue ;
  sh:not [ sh:class ex:Archive ] ;
  sh:or ( [ sh:nodeKind sh:IRI ] [ sh:in ( ex:Catalogue "catalogue" ) ] ) ;
  sh:severity sh:Warning .
```

Neither nodes nor values are checked further. In particular `!` and `|` combine pairs, not
groups: a member that needs two constraints is a nested body, which only property shapes
allow.

== Property shapes <sec-property-shapes>

#req("SCE-MAP-11") A `propertyShape` in a body that applies to `x` states
`x sh:property s` and `s sh:path p`, where `s` is a new blank node and `p` is the node its
`path` denotes. Each `propertyOr` is attached to `s`.

#req("SCE-MAP-12") `[m..M]` states `s sh:minCount m` if the value of `m` is greater than zero,
and `s sh:maxCount M` unless `M` is `*`. Both objects are `xsd:integer` literals with the
digits as written.

=== Atoms <sec-atoms>

#req("SCE-MAP-13") A `propertyAtom` is one of these pairs:

#table(
  columns: 2,
  align: (left, left),
  table.header[Atom][Pair],
  [an IRI `i` in the datatype list below], [`sh:datatype i`],
  [any other IRI `i`], [`sh:class i`],
  [a `nodeKind` keyword `K`], [`sh:nodeKind sh:K`],
  [`@` followed by an IRI or prefixed name `i`], [`sh:node i`],
  [a `propertyValue`], [its pair (SCE-MAP-7)],
  [a `nodeShapeBody` that applies to `b`], [`sh:node b`],
)

The #dfn[datatype list] contains the datatypes in the table of #cite("RDF12-CONCEPTS"),
section 5.1, and those in the `rdf` namespace:

```datatypes
xsd:string xsd:boolean xsd:decimal xsd:integer xsd:double xsd:float
xsd:date xsd:time xsd:dateTime xsd:dateTimeStamp
xsd:gYear xsd:gMonth xsd:gDay xsd:gYearMonth xsd:gMonthDay
xsd:duration xsd:yearMonthDuration xsd:dayTimeDuration
xsd:byte xsd:short xsd:int xsd:long
xsd:unsignedByte xsd:unsignedShort xsd:unsignedInt xsd:unsignedLong
xsd:positiveInteger xsd:nonNegativeInteger xsd:negativeInteger xsd:nonPositiveInteger
xsd:hexBinary xsd:base64Binary
xsd:anyURI xsd:language xsd:normalizedString xsd:token
xsd:NMTOKEN xsd:Name xsd:NCName
rdf:langString rdf:dirLangString rdf:HTML rdf:XMLLiteral rdf:JSON
```

Any other datatype is written with its keyword, as `datatype=ex:Isbn` is here:

```shaclc
shape ex:LoanShape {
  ex:isbn   datatype=ex:Isbn|xsd:string  [1..1] .
  ex:reader !@ex:SuspendedShape {
    ex:card xsd:string pattern="^[0-9]+$" [1..1] .
  } .
}
```

```turtle
ex:LoanShape a sh:NodeShape ;
  sh:property [
    sh:path ex:isbn ;
    sh:or ( [ sh:datatype ex:Isbn ] [ sh:datatype xsd:string ] ) ;
    sh:minCount 1 ; sh:maxCount 1
  ] , [
    sh:path ex:reader ;
    sh:not [ sh:node ex:SuspendedShape ] ;
    sh:node [
      sh:property [
        sh:path ex:card ;
        sh:datatype xsd:string ;
        sh:pattern "^[0-9]+$" ;
        sh:minCount 1 ; sh:maxCount 1
      ]
    ]
  ] .
```

=== Paths <sec-paths>

#req("SCE-MAP-14") A path denotes a node as follows, where `e` is a path that denotes `v`:

#table(
  columns: 2,
  align: (left, left),
  table.header[Path][Node],
  [an IRI `i`], [`i`],
  [`( e )`], [`v`],
  [`e?`], [`[ sh:zeroOrOnePath v ]`],
  [`e*`], [`[ sh:zeroOrMorePath v ]`],
  [`e+`], [`[ sh:oneOrMorePath v ]`],
  [`^e`], [`[ sh:inversePath v ]`],
  [`e1 / … / ek`, two or more], [`( v1 … vk )`],
  [`e1 | … | ek`, two or more], [`[ sh:alternativePath ( v1 … vk ) ]`],
)

The table is in order of precedence, tightest first, as the grammar prescribes. In
particular `^e*` inverts the repetition.

```shaclc
shape ex:SeriesShape {
  ^ex:partOf/(ex:title|ex:subtitle)+  minLength=1 .
}
```

```turtle
ex:SeriesShape a sh:NodeShape ;
  sh:property [
    sh:path (
      [ sh:inversePath ex:partOf ]
      [ sh:oneOrMorePath [ sh:alternativePath ( ex:title ex:subtitle ) ] ]
    ) ;
    sh:minLength 1
  ] .
```

== Literals <sec-literals>

#req("SCE-MAP-15") A `string` denotes the characters between its quotation marks, with escapes
replaced as in #cite("RDF12-TURTLE"). It is the lexical form of a literal whose datatype is
the IRI after `^^`, or `xsd:string` if nothing follows. A `LANG_DIR` gives a language-tagged
string (@sec-dirlang).

With `rdf:langString` or `rdf:dirLangString` after `^^` the result is not a literal of RDF 1.2,
because it has no language tag. Like other ill-formed input, this is not checked.

#req("SCE-MAP-16") `INTEGER`, `DECIMAL` and `DOUBLE` denote literals of datatype `xsd:integer`,
`xsd:decimal` and `xsd:double`. `true` and `false` denote `xsd:boolean` literals. The lexical
form is the token as written: `1E5` stays `1E5`.

= RDF 1.2 terms <sec-rdf12>

These additions are in both profiles. The Editor's Draft has none of them.

== Triple terms <sec-triple-terms>

#req("SCE-RDF12-1") `<<( s p o )>>` denotes the triple term with these components. It is
allowed wherever a parameter takes a value, including as a member of an array and as the
object of another triple term.

Subject and predicate are IRIs, since the syntax has no way to name a blank node.

```shaclc
shape ex:EndorsementShape {
  ex:endorses  TripleTerm [1..1]
    in=[ <<( ex:Hamlet ex:author ex:Shakespeare )>>
         <<( ex:Hamlet ex:published "1603"^^xsd:gYear )>> ] .
}
```

```turtle
ex:EndorsementShape a sh:NodeShape ;
  sh:property [
    sh:path ex:endorses ;
    sh:nodeKind sh:TripleTerm ;
    sh:minCount 1 ; sh:maxCount 1 ;
    sh:in (
      <<( ex:Hamlet ex:author ex:Shakespeare )>>
      <<( ex:Hamlet ex:published "1603"^^xsd:gYear )>>
    )
  ] .
```

The keyword `TripleTerm` is a `nodeKind` atom like the other six. A union of node kinds that
has no keyword is written as an array of IRIs, `nodeKind=[sh:IRI sh:TripleTerm]`, which SHACL
1.2 Core allows.

== Directional language strings <sec-dirlang>

#req("SCE-RDF12-2") A string followed by `@tag` is a literal of datatype `rdf:langString` with
that language tag. A string followed by `@tag--ltr` or `@tag--rtl` is a literal of datatype
`rdf:dirLangString` with that language tag and base direction.

#req("SCE-RDF12-3") The language tag is converted to lower case. This gives the same literal,
since #cite("RDF12-CONCEPTS") compares language tags without regard to case. The direction is
lower case in the grammar.

```shaclc
shape ex:TitleShape {
  ex:title  rdf:dirLangString|rdf:langString
            hasValue="ألف ليلة وليلة"@AR--rtl
            message="Give the Arabic title."@en .
}
```

```turtle
ex:TitleShape a sh:NodeShape ;
  sh:property [
    sh:path ex:title ;
    sh:or ( [ sh:datatype rdf:dirLangString ] [ sh:datatype rdf:langString ] ) ;
    sh:hasValue "ألف ليلة وليلة"@ar--rtl ;
    sh:message "Give the Arabic title."@en
  ] .
```

== Reifiers <sec-reifiers>

A #dfn[reifier] is a node that describes a triple: it is the subject of an `rdf:reifies`
triple whose object is the triple term. SHACL 1.2 Core constrains the reifiers of the triples
that a property shape visits. `sh:reifierShape` gives a node shape that each reifier must
conform to. Together with it, `sh:reificationRequired`, if true, demands that each triple has
a reifier.

#req("SCE-RDF12-4") `reifierShape=v` and `reificationRequired=v` are parameters of property
shapes with ordinary values: the pairs `sh:reifierShape v` and `sh:reificationRequired v`.

```shaclc
shape ex:SourcedShape {
  ex:author reifierShape=ex:CitationShape reificationRequired=true .
}
shape ex:CitationShape {
  ex:source IRI [1..*] .
}
```

```turtle
ex:SourcedShape a sh:NodeShape ;
  sh:property [
    sh:path ex:author ;
    sh:reifierShape ex:CitationShape ;
    sh:reificationRequired true
  ] .
ex:CitationShape a sh:NodeShape ;
  sh:property [ sh:path ex:source ; sh:nodeKind sh:IRI ; sh:minCount 1 ] .
```

The shape is named by an IRI. `reifierShape=@ex:CitationShape` and an inline body are not in
the grammar. On a node shape the two keywords are errors, because SHACL reads them together
with `sh:path`:

```shaclc-invalid
shape ex:SourcedShape {
  reifierShape=ex:CitationShape .
}
```

SHACL 1.2 Core also requires the path to be an IRI when `sh:reifierShape` is present. A parser
does not check this.

= Extensions <sec-extensions>

The four extensions state RDF that has no compact form of its own. They exist in the extended
profile only.

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Extension][Production][Purpose],
  [Shape annotation], [`annotation`], [describe a shape],
  [Property escape], [`propertyEscape`], [describe a property shape],
  [Trailing statement], [`ttlStatement`], [describe anything else],
  [`a` keyword], [`iri`], [abbreviate `rdf:type`],
)

#req("SCE-EXT-1") A `predicate` that applies to a node `x`, with the IRI `p` and the objects
`o1` to `ok`, states `x p o1` to `x p ok`. A `blankNode` is a new blank node to which its
predicates apply. A `collection` is the RDF list of its objects.

#req("SCE-EXT-2") The predicates of an `annotation` apply to the IRI of its shape.

```shaclc-extended
shape ex:BookShape -> ex:Book ;
  rdfs:label "Book"@en, "Buch"@de ;
  sh:xone ( ex:PrintedShape ex:DigitalShape ) {
}
```

```turtle
ex:BookShape a sh:NodeShape ;
  sh:targetClass ex:Book ;
  rdfs:label "Book"@en, "Buch"@de ;
  sh:xone ( ex:PrintedShape ex:DigitalShape ) .
```

#req("SCE-EXT-3") The predicates of a `propertyEscape` apply to the blank node of its property
shape. The escape is the last part of a property shape. It cannot follow a `nodeOr`.

```shaclc-extended
shape ex:MemberShape {
  ex:email xsd:string [1..1] % sh:name "e-mail" ; sh:order 2 % .
}
```

```turtle
ex:MemberShape a sh:NodeShape ;
  sh:property [
    sh:path ex:email ;
    sh:datatype xsd:string ;
    sh:minCount 1 ; sh:maxCount 1 ;
    sh:name "e-mail" ;
    sh:order 2
  ] .
```

```shaclc-invalid
shape ex:MemberShape {
  closed=true % sh:name "member" % .
}
```

#req("SCE-EXT-4") The predicates of a `ttlStatement` apply to the IRI it begins with. These
statements come after the last shape. Apart from SCE-EXT-5 they are a subset of Turtle: no
directives, no blank node labels, no `[]`, no reified triples, and no blank node as a subject.

#req("SCE-EXT-5") `a` denotes `rdf:type` wherever the grammar has `iri`, not only as a
predicate.

A trailing statement can reify a triple with `rdf:reifies`:

```shaclc-extended
shape ex:SourcedShape { }

ex:claim1 rdf:reifies <<( ex:Hamlet ex:author ex:Shakespeare )>> ;
  ex:source [ rdfs:label "First Folio" ] .
```

```turtle
ex:SourcedShape a sh:NodeShape .
ex:claim1 rdf:reifies <<( ex:Hamlet ex:author ex:Shakespeare )>> ;
  ex:source [ rdfs:label "First Folio" ] .
```

```shaclc-extended
shape ex:TypedShape {
  a [1..*] .
}
```

```turtle
ex:TypedShape a sh:NodeShape ;
  sh:property [ sh:path rdf:type ; sh:minCount 1 ] .
```

#note[
  By SCE-PARSE-2, a strict parser rejects a document that uses any extension. A test for this
  needs one document for each extension that uses no other, as above: a document that combines
  them does not show which one was rejected.
]

= Writing <sec-writer>

A writer turns a graph into a document. It may also accept a preferred document IRI and
prefixes; both affect only the choice between documents that satisfy this section.

#req("SCE-WRITE-1") If a writer returns a document, it MUST be a document of the writer's
profile, and a parser of that profile that accepts its nesting (SCE-PARSE-3) MUST map it, for
any initial base, to a graph isomorphic to the input.

#req("SCE-WRITE-2") Otherwise the writer MUST report a refusal. It MUST NOT return part of a
document, and MUST NOT drop or change a triple in order to succeed.

#req("SCE-WRITE-3") A refusal MUST return the #dfn[residual], the set of input triples the
writer could not write. If the input has no `d rdf:type owl:Ontology` with `d` an IRI
without a fragment, the residual is the whole graph, even if empty. Otherwise the residual
MUST be non-empty and the writer MUST be able to write the remaining graph if it still
contains such a triple. A refusal MAY identify the whole graph as such. For triples of the
residual with a depth of 64 or more, it MAY give only their number.

The #dfn[depth] of a triple is the number of blank nodes on the shortest path from an IRI
subject to its subject, plus the number of triple terms in its object, nested ones included.
Follow triples from subject to object, and count all the cells of one well-formed RDF list as
one blank node if no cell has other triples. A triple with an IRI subject and a literal object thus has depth zero.

#req("SCE-WRITE-4") A writer MUST return a document for every graph whose IRIs have no `.`
or `..` path segments and that a parser of its profile returns for a document in which

+ no `BASE` follows an `IMPORTS`,
+ no two `nodeShape` or `shapeClass` productions have the same IRI,
+ no property shape has more than one `propertyCount`, and
+ every triple has a depth less than 64.

A writer MAY refuse any other graph, for example one with an upper-case letter in a language
tag, or write such a tag in lower case. The following are grounds for refusal.

#table(
  columns: 2,
  align: (left, left),
  table.header[Input][Reason],
  [no `d rdf:type owl:Ontology` in which `d` is an IRI without a fragment],
    [every document states this triple, with the fragment removed (SCE-MAP-4)],
  [an IRI with a `.` or `..` path segment],
    [resolution of an absolute `IRIREF` removes the segment (SCE-MAP-1)],
  [a blank node that is the object of two triples or of none, that lies on a cycle, or that is
    in a triple term], [the syntax has no blank node labels],
)

A prefixed name can introduce a dot segment because SCE-MAP-2 concatenates the namespace
and local part without resolving the result. Writing the resulting IRI between angle
brackets would change it. For example, `<http://example.org/a/../b>` would name
`http://example.org/b`.

```turtle-refused
ex:BookShape a sh:NodeShape ;
  sh:hasValue <http://example.org/a/../b> ;
  sh:targetClass ex:Book .
```

```residual
ex:BookShape sh:hasValue <http://example.org/a/../b> .
```

The same shape with a blank node in a triple term also gives a refusal.

```turtle-refused
ex:BookShape a sh:NodeShape ;
  sh:targetClass ex:Book ;
  sh:hasValue <<( _:edition ex:author ex:Shakespeare )>> .
```

The document `shape ex:BookShape -> ex:Book { }` would be valid, but it states less. The
residual shows what is missing:

```residual
ex:BookShape sh:hasValue <<( _:edition ex:author ex:Shakespeare )>> .
```

The strict profile lacks a form for more graphs. Among them are property shapes named by an
IRI, `sh:minCount 0`, `sh:not` with two constraints, and every term without a keyword:

```turtle-extended
ex:MemberShape a sh:NodeShape ;
  sh:property ex:EmailProperty ;
  sh:not [ sh:class ex:Library ; sh:nodeKind sh:Literal ] .
ex:EmailProperty sh:path ex:email ; sh:minCount 0 ; sh:name "e-mail" .
```

A program that receives a refusal can try the extended profile or write Turtle. The choice
belongs to its user: extended documents are rejected by strict parsers.

= Security and privacy considerations <sec-security>

*Nesting.* The grammar is recursive, so a short input can demand deep recursion.
SCE-PARSE-3 requires a parser that stops at its limit to report an error. A writer faces
the same risk from chains of blank nodes and nested triple terms. SCE-WRITE-4 lets it
refuse a graph as soon as a triple reaches depth 64.

*Size.* A short prefix can stand for a long IRI. The size of a graph is therefore not bounded
by a constant multiple of the size of the document. A service that parses untrusted documents
should limit both.

*Misleading names.* `PREFIX` can rebind `sh` or `xsd`, and IRIs can contain characters that
look alike. A reviewer who reads only the shapes can be misled. Tools should show expanded
IRIs where a decision depends on them.

*Imports.* A parser retrieves nothing, but a SHACL processor may follow `owl:imports`. It
should apply the same policy as for any other shapes graph it was given.

*Ill-formed shapes.* A processor that reports success for a shapes graph it could not
interpret gives false assurance; see #cite("SHACL12-CORE"), section 6.7.2. `sh:pattern` values
are regular expressions chosen by the author of the document, and evaluating them can be
expensive.

*Privacy.* Shapes reveal what data an organisation holds, even without the data. The Editor's
Draft gives the example of a cancer-stage property. Extensions, `in` and `hasValue` can hold
personal data itself. A residual contains triples of the input graph, so an error message that
prints it deserves the same protection as the graph. Comments are lost in parsing but remain in
the document.

= Rationale <sec-rationale>

*Two profiles rather than one.* The four extensions were introduced by the JavaScript parser
#cite("SHACLCJS"). They are useful, but a document that uses them is not portable. A separate
strict grammar lets an author know which kind of document they have.

*A fixed datatype list.* A bare IRI is either a class or a datatype, and nothing in the
document says which. A fixed list makes the answer independent of the implementation. A list
that omits a datatype has a silent effect: `ex:born xsd:date` would require instances of a
class, which no literal is.

*All-or-nothing writing.* Shapes decide whether data is accepted. A document that silently
omits a constraint accepts more data than its author intended.

*Media type.* The Editor's Draft describes the media type `text/shaclc` for its own syntax.
This document registers none, and a receiver of `text/shaclc` cannot be assumed to understand
the additions made here.

= Implementation status <sec-status>

This section describes the sparq repository on 29 December 2026.

#table(
  columns: 3,
  align: (left, left, left),
  table.header[Class][Implementation][State],
  [Strict parser], [`parse_strict` in `crates/sparq-shaclc`], [covered by the tests below],
  [Extended parser], [`parse_extended` in `crates/sparq-shaclc`], [covered by the tests below],
  [Strict and extended writer], [`write` in `crates/sparq-shaclc`],
    [covered by the tests below],
  [Strict parser], [feature `scs` of `crates/sparq-shacl`],
    [deprecated; covers only the W3C surface, with differences in detail; for example, it
      states a negative minimum count, which SCE-MAP-12 omits],
)

The WebAssembly build of sparq uses `parse_strict` for its method `parseShaclCompact`.

In `sparq-shaclc`, `MAX_NESTING` is 64. The parsers count entries to recursive productions,
so some documents with more than 64 open brackets also parse. The `base` argument is
checked for characters excluded from `IRIREF`. The caller supplies an absolute IRI.
The writer omits triples with 1,000 or more nested triple terms from the copy of the
residual. It counts them in the error message or reports that the whole graph lacks a
document IRI.

The tests are in `crates/sparq-shaclc`. They are evidence, not a proof of conformance:

- `spec_examples.rs` runs every example of this document. It also runs the grammar of
  @sec-grammar, as printed, over the test documents of the crate, and compares the verdicts
  with those of the parsers.
- `conformance.rs` compares parser results with the results of an independent Turtle parser.
- `random_documents.rs` draws documents from the grammar, writes their graphs, and checks that
  parsing the result gives the same graph (SCE-WRITE-1 and SCE-WRITE-4).
- `nesting.rs` checks the bounds in both directions. `writer_contract.rs` checks round trips
  and refusals on graphs generated independently of the parsers.

The parsers are generated from `grammar/shaclc12ext.shuttle`. No implementation outside this
project is known to support the additions of @sec-rdf12, and no W3C group has adopted them.

= References

#references((
  ("RDF12-CONCEPTS", [Kellogg, G.; Hartig, O.; Champin, P.-A.; Seaborne, A. (eds.) #emph[RDF
    1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Draft, 16 November
    2026. https://www.w3.org/TR/2026/CRD-rdf12-concepts-20261116/.]),
  ("RDF12-TURTLE", [Kellogg, G.; Seaborne, A.; Tomaszuk, D. (eds.) #emph[RDF 1.2 Turtle]. W3C
    Working Draft, 18 December 2026. https://www.w3.org/TR/2026/WD-rdf12-turtle-20261218/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC3986", [Berners-Lee, T.; Fielding, R.; Masinter, L. #emph[Uniform Resource Identifier
    (URI): Generic Syntax]. RFC 3986, IETF, January 2005.
    https://www.rfc-editor.org/rfc/rfc3986.]),
  ("RFC5646", [Phillips, A.; Davis, M. (eds.) #emph[Tags for Identifying Languages]. RFC 5646,
    IETF, September 2009. https://www.rfc-editor.org/rfc/rfc5646.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("SHACL12-CORE", [Knublauch, H.; Bergwinkl, T.; Taghzouti, Y.; Wright, J. (eds.) #emph[SHACL
    1.2 Core]. W3C Working Draft, 17 December 2026.
    https://www.w3.org/TR/2026/WD-shacl12-core-20261217/.]),
  ("SHACL12-CS", [Alexiev, V.; Wright, J. (eds.) #emph[SHACL 1.2 Compact Syntax]. W3C Editor's
    Draft, as of commit 57c85327 of 30 October 2025.
    https://github.com/w3c/data-shapes/tree/57c85327f248f07e5becc76f8c318100a561788e/shacl12-cs.]),
  ("SHACL12-SPARQL", [Knublauch, H.; Goldberg, M.; Henninger, S.; Robaldo, L. (eds.)
    #emph[SHACL 1.2 SPARQL-Related Features]. W3C Working Draft, 19 November 2026.
    https://www.w3.org/TR/2026/WD-shacl12-sparql-20261119/.]),
  ("SHACLCJS", [#emph[shaclcjs: SHACL Compact Syntax for JavaScript].
    https://github.com/jeswr/shaclcjs.]),
  ("XML", [Bray, T.; Paoli, J.; Sperberg-McQueen, C. M.; Maler, E.; Yergeau, F. (eds.)
    #emph[Extensible Markup Language (XML) 1.0 (Fifth Edition)]. W3C Recommendation,
    26 November 2008. https://www.w3.org/TR/2008/REC-xml-20081126/.]),
))
