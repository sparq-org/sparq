"""Feature probes realised over a workload family's own data.

One row per probe of the "features we want" list (`wanted.tsv`, 179 wanted
probes). Each row gives the probe id, its feature class (the rows of the
paper's per-class table), a regular expression that the realised query must
match (so a rewrite cannot drop the feature), and a family-neutral template.

Template placeholders name roles that each family binds to its own
vocabulary (see `families.py`):

  {E}    an entity IRI with {L} edges (head of a link chain)
  {C}    the class of the main entities
  {N}    an integer predicate present on every main entity
  {Q}    a numeric predicate present on SOME main entities
  {L}    an IRI-valued link between main entities (chains of depth >= 8)
  {A}    a numeric predicate on link targets
  {S}    a plain string predicate (Unicode, up to 128 UTF-8 bytes)
  {LS}   a language-tagged string predicate
  {DT}   an xsd:dateTime predicate (millisecond fractions, mixed zones)
  {D}    an xsd:date predicate
  {DEC}  an xsd:decimal predicate (negative values too)
  {SN}   a string predicate holding numeral text
  {SDT}  a string predicate holding dateTime text
  {ABS}  a predicate IRI that occurs nowhere in the data
  {NS}   a namespace IRI and {SL} the local name of {S} in it

Constant-only probes (BIND, IRI(), SHA256 over a literal, ...) keep their
constants and are joined to one family pattern, so every query reads the
family's credentials.
"""

# (probe, class, signature regex, template)
PROBES = [
    # 1. Patterns, datasets and syntax
    ("base", "patterns", r"^BASE <", "BASE <{NSB}> SELECT ?v {{ ?s <{SLR}> ?v }}"),
    ("prefix", "patterns", r"^PREFIX f: ", "PREFIX f: <{NS}> SELECT ?v {{ ?s f:{SL} ?v }}"),
    ("unit", "patterns", r"ASK \{\s*\}", "ASK {{}}"),
    ("scan", "patterns", r"SELECT \?v \{ \?s <", "SELECT ?v {{ ?s {S} ?v }}"),
    ("blank", "patterns", r"_:b", "ASK {{ _:b {N} ?x }}"),
    ("repeat", "patterns", r"\?x <[^>]+> \?x|\?x \S+ \?x", "ASK {{ ?x {L} ?x }}"),
    ("default", "patterns", r"\?s \?p \?o", "ASK {{ ?s ?p ?o }}"),
    ("graph", "patterns", r"GRAPH \?g", "ASK {{ GRAPH ?g {{ ?s {N} ?o }} }}"),
    ("issuer", "patterns", r"verifiedIssuers", "ASK {{ GRAPH <https://w3id.org/sparq/vcq#verifiedIssuers> {{ ?s <https://w3id.org/sparq/vcq#verifiedIssuer> ?i }} }}"),
    ("nested", "patterns", r"GRAPH \?g \{ ?GRAPH \?h", "ASK {{ GRAPH ?g {{ GRAPH ?h {{ ?s {N} ?o }} }} }}"),
    ("join", "patterns", r"\?s \S+ \?o \. \?s \S+ \?v", "ASK {{ ?s {N} ?o . ?s {S} ?v }}"),
    ("product", "patterns", r"\?s \S+ \?o \. \?x \S+ \?v", "ASK {{ ?s {N} ?o . ?x {S} ?v }}"),
    ("collection", "patterns", r"\(1 2\)", "ASK {{ ?x {Q} (1 2) }}"),
    ("list", "patterns", r"\?y, \?z ;", "ASK {{ ?x {L} ?y, ?z ; {N} ?v }}"),
    ("anonymous", "patterns", r"\[ \S+ \?a \]", "ASK {{ [ {L} ?a ] {N} ?v }}"),
    ("escapes", "patterns", r"\\u00df", "ASK {{ ?x {S} ?v FILTER(CONTAINS(?v, \"\\u00df\")) }}"),
    ("terms", "patterns", r"VALUES \?v \{ true UNDEF 1\.0", "SELECT ?v ?s {{ VALUES ?v {{ true UNDEF 1.0 \"foo\" \"\u00e9\"@fr }} OPTIONAL {{ ?s {S} ?v }} }}"),
    ("values", "patterns", r"VALUES \?x \{", "SELECT ?x ?s {{ VALUES ?x {{ 1 1 UNDEF }} OPTIONAL {{ ?s {N} ?x }} }}"),
    ("trailing", "patterns", r"\} VALUES \?x", "SELECT ?x {{ ?s {N} ?x }} VALUES ?x {{ 1 2 }}"),
    ("select", "patterns", r"SELECT \*", "SELECT * {{ ?s {Q} ?x }}"),
    ("ask", "patterns", r"^ASK", "ASK {{ ?s {Q} ?x }}"),
    # 2. Optional, union and negation
    ("union", "optional-negation", r"UNION", "SELECT ?o {{ {{ ?s {N} ?o }} UNION {{ ?s {Q} ?o }} }}"),
    ("optional", "optional-negation", r"OPTIONAL", "SELECT ?s ?v {{ ?s {N} ?x OPTIONAL {{ ?s {Q} ?v }} }}"),
    ("condition", "optional-negation", r"OPTIONAL \{[^}]*FILTER", "SELECT ?s ?v {{ ?s {N} ?x OPTIONAL {{ ?s {Q} ?v FILTER(?v > 2) }} }}"),
    ("cond-page", "optional-negation", r"OPTIONAL \{[^}]*FILTER", "SELECT ?s ?v {{ ?s {L} ?x OPTIONAL {{ ?s {A} ?v FILTER(?v > 2) }} }}"),
    ("minus", "optional-negation", r"MINUS", "SELECT ?x {{ ?s {N} ?x MINUS {{ ?s {Q} ?y }} }}"),
    ("exists", "optional-negation", r"FILTER EXISTS", "ASK {{ ?s {N} ?x FILTER EXISTS {{ ?s {Q} ?y }} }}"),
    ("not-exists", "optional-negation", r"FILTER NOT EXISTS", "ASK {{ ?s {N} ?x FILTER NOT EXISTS {{ ?s {Q} ?y }} }}"),
    ("union-count", "optional-negation", r"UNION", "SELECT (COUNT(*) AS ?n) {{ {{ ?s {L} ?v }} UNION {{ ?s {A} ?v }} }}"),
    # 3. Property paths
    ("inverse", "paths", r"\^<", "SELECT ?v {{ {E} ^{L} ?v }}"),
    ("sequence", "paths", r">/<", "SELECT ?v {{ {E} {L}/{A} ?v }}"),
    ("alternative", "paths", r">\|<", "SELECT ?v {{ {E} {L}|{A} ?v }}"),
    ("negated", "paths", r"!<", "SELECT ?v {{ {E} !{A} ?v }}"),
    ("optional-path", "paths", r">\? \?v", "SELECT ?v {{ {E} {L}? ?v }}"),
    ("star", "paths", r">\* \?v", "SELECT ?v {{ {E} {L}* ?v }}"),
    ("plus", "paths", r">\+ \?v", "SELECT ?v {{ {E} {L}+ ?v }}"),
    ("paren", "paths", r"\)\+ \?v", "SELECT ?v {{ {E} ({L}|{A})+ ?v }}"),
    ("absent-star", "paths", r"\* <urn:absent>", "ASK {{ <urn:absent> {L}* <urn:absent> }}"),
    ("bidirectional", "paths", r"!\(<[^>]+>\|\^<", "ASK {{ ?x !({L}|^{A}) ?y }}"),
    ("nullable", "paths", r"\?\)\+", "ASK {{ <urn:absent> ({L}?)+ <urn:absent> }}"),
    ("relative-path", "paths", r"\^<[^>]+>/<", "SELECT ?a {{ ?s ^{L}/{L} ?a }}"),
    # 4. Filters, comparisons and logic
    ("filter", "filters", r"FILTER\(\?x > 1\)", "ASK {{ ?s {N} ?x FILTER(?x > 1) }}"),
    ("=", "filters", r"\?x = ", "ASK {{ ?s {N} ?x FILTER(?x = 2) }}"),
    ("!=", "filters", r"\?x != ", "ASK {{ ?s {N} ?x FILTER(?x != 2) }}"),
    ("<", "filters", r"\?x < ", "ASK {{ ?s {N} ?x FILTER(?x < 2) }}"),
    ("<=", "filters", r"\?x <= ", "ASK {{ ?s {N} ?x FILTER(?x <= 2) }}"),
    (">", "filters", r"\?x > ", "ASK {{ ?s {N} ?x FILTER(?x > 2) }}"),
    (">=", "filters", r"\?x >= ", "ASK {{ ?s {N} ?x FILTER(?x >= 2) }}"),
    ("&&", "filters", r"&&", "ASK {{ ?s {N} ?x FILTER(?x && true) }}"),
    ("||", "filters", r"\|\|", "ASK {{ ?s {N} ?x FILTER(?x || true) }}"),
    ("!", "filters", r"FILTER\(!\?x\)", "ASK {{ ?s {N} ?x FILTER(!?x) }}"),
    ("IN", "filters", r"\?x IN \(", "ASK {{ ?s {N} ?x FILTER(?x IN (1, 2)) }}"),
    ("NOT IN", "filters", r"NOT IN", "ASK {{ ?s {N} ?x FILTER(?x NOT IN (1, 2)) }}"),
    ("sameTerm", "filters", r"sameTerm\(", "ASK {{ ?s {N} ?x FILTER(sameTerm(?x, 1)) }}"),
    ("BOUND", "filters", r"BOUND\(", "ASK {{ ?s {N} ?x OPTIONAL {{ ?s {Q} ?y }} FILTER(BOUND(?y)) }}"),
    ("isIRI", "filters", r"isIRI\(", "ASK {{ ?s {L} ?x FILTER(isIRI(?x)) }}"),
    ("isURI", "filters", r"isURI\(", "ASK {{ ?s {L} ?x FILTER(isURI(?x)) }}"),
    ("isLiteral", "filters", r"isLiteral\(", "ASK {{ ?s {S} ?x FILTER(isLiteral(?x)) }}"),
    ("isBlank", "filters", r"isBlank\(", "ASK {{ ?s {N} ?x FILTER(isBlank(?s)) }}"),
    ("isNumeric", "filters", r"isNumeric\(", "ASK {{ ?s {N} ?x FILTER(isNumeric(?x)) }}"),
    ("in-error", "filters", r"IN \(1/0", "ASK {{ ?s {N} ?x FILTER(?x IN (1/0, ?x)) }}"),
    ("in-list", "filters", r"IN \(\)", "ASK {{ ?s {N} ?x FILTER(?x IN ()) }}"),
    ("rdf-term", "filters", r"sameTerm\(\?x, 1\) AS", "SELECT (sameTerm(?x, 1) AS ?v) {{ ?s {N} ?x }}"),
    # 5. Arithmetic and numeric functions
    ("+", "arithmetic", r"\?x \+ 2", "SELECT (?x + 2 AS ?v) {{ ?s {N} ?x }}"),
    ("-", "arithmetic", r"\?x - 2", "SELECT (?x - 2 AS ?v) {{ ?s {N} ?x }}"),
    ("*", "arithmetic", r"\?x \* 2", "SELECT (?x * 2 AS ?v) {{ ?s {N} ?x }}"),
    ("/", "arithmetic", r"\?x / 2", "SELECT (?x / 2 AS ?v) {{ ?s {N} ?x }}"),
    ("unary+", "arithmetic", r"\(\+\?x", "SELECT (+?x AS ?v) {{ ?s {N} ?x }}"),
    ("unary-", "arithmetic", r"\(-\?x", "SELECT (-?x AS ?v) {{ ?s {N} ?x }}"),
    ("ABS", "arithmetic", r"ABS\(", "SELECT (ABS(?x) AS ?v) {{ ?s {DEC} ?x }}"),
    ("CEIL", "arithmetic", r"CEIL\(", "SELECT (CEIL(?x) AS ?v) {{ ?s {DEC} ?x }}"),
    ("FLOOR", "arithmetic", r"FLOOR\(", "SELECT (FLOOR(?x) AS ?v) {{ ?s {DEC} ?x }}"),
    ("ROUND", "arithmetic", r"ROUND\(", "SELECT (ROUND(?x) AS ?v) {{ ?s {DEC} ?x }}"),
    ("arithmetic-filter", "arithmetic", r"\?x - 2 - 1 =", "ASK {{ ?s {N} ?x FILTER(?x - 2 - 1 = 2) }}"),
    ("arithmetic-plus", "arithmetic", r"\?x \+ 2 =", "ASK {{ ?s {N} ?x FILTER(?x + 2 = 7) }}"),
    ("arithmetic-times", "arithmetic", r"\?x \* 2 =", "ASK {{ ?s {N} ?x FILTER(?x * 2 = 10) }}"),
    ("arithmetic-div", "arithmetic", r"\?x / 2 =", "ASK {{ ?s {N} ?x FILTER(?x / 2 = 2.5) }}"),
    ("IEEE", "arithmetic", r"1\.5e2 \* ", "SELECT (1.5e2 * ?x AS ?v) {{ ?s {N} ?x }}"),
    ("expr-precision", "arithmetic", r"\?d \* \?d", "SELECT (?d * ?d AS ?v) {{ ?s {DEC} ?x BIND(?x * 0.000000001 AS ?d) }}"),
    ("unary-bind", "arithmetic", r"BIND\(- 01", "SELECT ?n ?x {{ ?s {N} ?x BIND(- 01 AS ?n) }}"),
    ("filter-error", "arithmetic", r"\?x/0", "SELECT ?n {{ ?s {N} ?x BIND(?x/0 AS ?n) }}"),
    # 6. Strings, IRIs and terms
    ("STR", "strings", r"STR\(\?x\)", "SELECT (STR(?x) AS ?v) {{ ?s {SN} ?x }}"),
    ("LANG", "strings", r"LANG\(", "SELECT (LANG(?x) AS ?v) {{ ?s {LS} ?x }}"),
    ("DATATYPE", "strings", r"DATATYPE\(", "SELECT (DATATYPE(?x) AS ?v) {{ ?s {N} ?x }}"),
    ("UCASE", "strings", r"UCASE\(", "SELECT (UCASE(?x) AS ?v) {{ ?s {S} ?x }}"),
    ("LCASE", "strings", r"LCASE\(", "SELECT (LCASE(?x) AS ?v) {{ ?s {S} ?x }}"),
    ("STRLEN", "strings", r"STRLEN\(", "SELECT (STRLEN(?x) AS ?v) {{ ?s {S} ?x }}"),
    ("ENCODE_FOR_URI", "strings", r"ENCODE_FOR_URI\(", "SELECT (ENCODE_FOR_URI(?x) AS ?v) {{ ?s {S} ?x }}"),
    ("IRI", "strings", r"\(IRI\(", "SELECT (IRI(CONCAT(\"urn:\", ?x)) AS ?v) {{ ?s {SN} ?x }}"),
    ("URI", "strings", r"\(URI\(", "SELECT (URI(CONCAT(\"urn:\", ?x)) AS ?v) {{ ?s {SN} ?x }}"),
    ("relative", "strings", r"^BASE <urn:base:> SELECT \(IRI\(", "BASE <urn:base:> SELECT (IRI(?x) AS ?v) {{ ?s {SN} ?x }}"),
    ("SHA256-literal", "strings", r"SHA256\(\"", "SELECT (SHA256(\"abc\") AS ?v) ?x {{ ?s {N} ?x }} LIMIT 1"),
    ("SHA384-literal", "strings", r"SHA384\(\"", "SELECT (SHA384(\"abc\") AS ?v) ?x {{ ?s {N} ?x }} LIMIT 1"),
    ("SHA512-literal", "strings", r"SHA512\(\"", "SELECT (SHA512(\"abc\") AS ?v) ?x {{ ?s {N} ?x }} LIMIT 1"),
    ("STRDT", "strings", r"STRDT\(\?x", "SELECT (STRDT(?x, xsd:integer) AS ?v) {{ ?s {SN} ?x }}"),
    ("STRDT-public", "strings", r"STRDT\(\"", "SELECT (STRDT(\"abc\", xsd:string) AS ?v) ?x {{ ?s {N} ?x }}"),
    ("STRLANG", "strings", r"STRLANG\(", "SELECT (STRLANG(?x, \"en\") AS ?v) {{ ?s {S} ?x }}"),
    ("LANGMATCHES", "strings", r"LANGMATCHES\(", "SELECT (LANGMATCHES(LANG(?x), \"en\") AS ?v) {{ ?s {LS} ?x }}"),
    ("SUBSTR", "strings", r"SUBSTR\(", "SELECT (SUBSTR(?x, 1, 3) AS ?v) {{ ?s {S} ?x }}"),
    ("STRSTARTS", "strings", r"STRSTARTS\(", "SELECT (STRSTARTS(?x, \"a\") AS ?v) {{ ?s {S} ?x }}"),
    ("STRENDS", "strings", r"STRENDS\(", "SELECT (STRENDS(?x, \"e\") AS ?v) {{ ?s {S} ?x }}"),
    ("STRBEFORE", "strings", r"STRBEFORE\(", "SELECT (STRBEFORE(?x, \" \") AS ?v) {{ ?s {S} ?x }}"),
    ("STRAFTER", "strings", r"STRAFTER\(", "SELECT (STRAFTER(?x, \" \") AS ?v) {{ ?s {S} ?x }}"),
    ("CONTAINS", "strings", r"CONTAINS\(", "SELECT (CONTAINS(?x, \"a\") AS ?v) {{ ?s {S} ?x }}"),
    ("CONCAT", "strings", r"CONCAT\(", "SELECT (CONCAT(?x, \"b\") AS ?v) {{ ?s {S} ?x }}"),
    ("REGEX", "strings", r"REGEX\(\?x, \"\^", "SELECT (REGEX(?x, \"^a\") AS ?v) {{ ?s {S} ?x }}"),
    ("regex-flags", "strings", r"\"i\"\)", "SELECT (REGEX(?x, \"a+\", \"i\") AS ?v) {{ ?s {S} ?x }}"),
    ("REPLACE", "strings", r"REPLACE\(", "SELECT (REPLACE(?x, \"a\", \"b\") AS ?v) {{ ?s {S} ?x }}"),
    ("charcase", "strings", r"UCASE\(\?x\)", "SELECT (UCASE(?x) AS ?v) {{ ?s {S} ?x FILTER(CONTAINS(?x, \"\u00df\")) }}"),
    ("str-iri", "strings", r"STR\(\?o\)", "SELECT (STR(?o) AS ?v) {{ ?s {L} ?o }}"),
    ("expr-static", "strings", r"CONCAT\('abcdefghijkl'", "SELECT (CONCAT('abcdefghijkl', ?x) AS ?v) {{ ?s {SN} ?x }}"),
    # 7. Dates and times
    ("YEAR", "datetime", r"YEAR\(", "SELECT (YEAR(?x) AS ?v) {{ ?s {DT} ?x }}"),
    ("MONTH", "datetime", r"MONTH\(", "SELECT (MONTH(?x) AS ?v) {{ ?s {DT} ?x }}"),
    ("DAY", "datetime", r"DAY\(", "SELECT (DAY(?x) AS ?v) {{ ?s {DT} ?x }}"),
    ("HOURS", "datetime", r"HOURS\(", "SELECT (HOURS(?x) AS ?v) {{ ?s {DT} ?x }}"),
    ("MINUTES", "datetime", r"MINUTES\(", "SELECT (MINUTES(?x) AS ?v) {{ ?s {DT} ?x }}"),
    ("SECONDS", "datetime", r"SECONDS\(", "SELECT (SECONDS(?x) AS ?v) {{ ?s {DT} ?x }}"),
    ("TZ", "datetime", r"\(TZ\(", "SELECT (TZ(?x) AS ?v) {{ ?s {DT} ?x }}"),
    ("TIMEZONE", "datetime", r"TIMEZONE\(", "SELECT (TIMEZONE(?x) AS ?v) {{ ?s {DT} ?x FILTER(TZ(?x) != \"\") }}"),
    ("TZ-local", "datetime", r"TZ\(\?x\) = \"\"", "SELECT ?x {{ ?s {DT} ?x FILTER(TZ(?x) = \"\") }}"),
    ("date", "datetime", r"\^\^xsd:date\)", "ASK {{ ?s {D} ?dob FILTER(?dob <= \"2009-05-23\"^^xsd:date) }}"),
    ("xsd:dateTime", "datetime", r"xsd:dateTime\(\?x\)", "SELECT (xsd:dateTime(?x) AS ?v) {{ ?s {SDT} ?x }}"),
    ("literal-cast", "datetime", r"xsd:dateTime\(\?x\) <", "ASK {{ ?s {SDT} ?x FILTER(xsd:dateTime(?x) < \"2030-01-01T00:00:00Z\"^^xsd:dateTime) }}"),
    # 8. Casts, conditionals and assignment
    ("xsd:integer", "casts-conditionals", r"xsd:integer\(\?x\)", "SELECT (xsd:integer(?x) AS ?v) {{ ?s {SN} ?x }}"),
    ("xsd:decimal", "casts-conditionals", r"xsd:decimal\(", "SELECT (xsd:decimal(?x) AS ?v) {{ ?s {SN} ?x }}"),
    ("xsd:float", "casts-conditionals", r"xsd:float\(", "SELECT (xsd:float(?x) AS ?v) {{ ?s {SN} ?x }}"),
    ("xsd:double", "casts-conditionals", r"xsd:double\(", "SELECT (xsd:double(?x) AS ?v) {{ ?s {SN} ?x }}"),
    ("xsd:boolean", "casts-conditionals", r"xsd:boolean\(\?x\)", "SELECT (xsd:boolean(?x) AS ?v) {{ ?s {SN} ?x }}"),
    ("xsd:string", "casts-conditionals", r"xsd:string\(", "SELECT (xsd:string(?x) AS ?v) {{ ?s {N} ?x }}"),
    ("integer-numeric", "casts-conditionals", r"xsd:integer\(\?x\)", "SELECT (xsd:integer(?x) AS ?v) {{ ?s {DEC} ?x }}"),
    ("boolean-numeric", "casts-conditionals", r"xsd:boolean\(\?x\)", "SELECT (xsd:boolean(?x) AS ?v) {{ ?s {N} ?x }}"),
    ("IF", "casts-conditionals", r"IF\(BOUND", "SELECT (IF(BOUND(?y), ?y, \"x\") AS ?v) {{ ?s {N} ?x OPTIONAL {{ ?s {Q} ?y }} }}"),
    ("COALESCE", "casts-conditionals", r"COALESCE\(", "SELECT (COALESCE(?y, \"x\") AS ?v) {{ ?s {N} ?x OPTIONAL {{ ?s {Q} ?y }} }}"),
    ("bind", "casts-conditionals", r"BIND\(2 AS", "SELECT ?x ?y {{ ?s {N} ?y BIND(2 AS ?x) }}"),
    ("alias", "casts-conditionals", r"\(\?x AS \?v\)", "SELECT (?x AS ?v) {{ ?s {N} ?x }}"),
    ("bind-if", "casts-conditionals", r"BIND\(IF\(BOUND", "SELECT ?y {{ ?s {N} ?n OPTIONAL {{ ?s {Q} ?x }} BIND(IF(BOUND(?x), ?x, 0) AS ?y) }}"),
    # 9. Aggregation and grouping
    ("group", "aggregation", r"GROUP BY \?x$", "SELECT ?x (COUNT(*) AS ?n) {{ ?s {N} ?x }} GROUP BY ?x"),
    ("having", "aggregation", r"HAVING", "SELECT ?x (COUNT(*) AS ?n) {{ ?s {N} ?x }} GROUP BY ?x HAVING(COUNT(*) > 1)"),
    ("count-star", "aggregation", r"COUNT\(\*\)", "SELECT (COUNT(*) AS ?n) {{ ?s {N} ?x }}"),
    ("aggregate-distinct", "aggregation", r"COUNT\(DISTINCT \?x\)", "SELECT (COUNT(DISTINCT ?x) AS ?n) {{ ?s {N} ?x }}"),
    ("COUNT", "aggregation", r"COUNT\(\?x\)", "SELECT (COUNT(?x) AS ?v) {{ ?s {Q} ?x }}"),
    ("MIN", "aggregation", r"MIN\(", "SELECT (MIN(?x) AS ?v) {{ ?s {N} ?x }}"),
    ("MAX", "aggregation", r"MAX\(", "SELECT (MAX(?x) AS ?v) {{ ?s {N} ?x }}"),
    ("AVG", "aggregation", r"AVG\(", "SELECT (AVG(?x) AS ?v) {{ ?s {N} ?x }}"),
    ("SUM", "aggregation", r"SUM\(", "SELECT (SUM(?x) AS ?v) {{ ?s {N} ?x }}"),
    ("SAMPLE", "aggregation", r"SAMPLE\(", "SELECT (SAMPLE(?x) AS ?v) {{ ?s {N} ?x }}"),
    ("GROUP_CONCAT", "aggregation", r"GROUP_CONCAT\(\?x\)", "SELECT (GROUP_CONCAT(?x) AS ?v) {{ ?s {S} ?x }}"),
    ("separator", "aggregation", r"SEPARATOR", "SELECT (GROUP_CONCAT(DISTINCT ?x; SEPARATOR=\",\") AS ?v) {{ ?s {S} ?x }}"),
    ("group-expr", "aggregation", r"GROUP BY \(\?x \+ 1 AS \?y\)", "SELECT ?y (COUNT(*) AS ?n) {{ ?s {N} ?x }} GROUP BY (?x + 1 AS ?y)"),
    ("count-distinct-star", "aggregation", r"COUNT\(DISTINCT \*\)", "SELECT (COUNT(DISTINCT *) AS ?n) {{ ?s {N} ?x }}"),
    ("empty-global", "aggregation", r"COUNT\(\*\)", "SELECT (COUNT(*) AS ?n) {{ ?s {ABS} ?x }}"),
    ("aggregate-alias", "aggregation", r"HAVING \(SUM", "SELECT (SUM(?x) AS ?t) (AVG(?x) AS ?a) {{ ?s {N} ?x }} HAVING (SUM(?x) > 0)"),
    ("group-expression", "aggregation", r"SUM\(\?x \+ 1\)", "SELECT (SUM(?x + 1) AS ?n) {{ ?s {N} ?x }}"),
    # 10. Solution modifiers, subqueries and result forms
    ("subquery", "modifiers-forms", r"\{ \{ SELECT", "SELECT ?v {{ {{ SELECT ?v {{ ?s {N} ?v }} }} }}"),
    ("subselect-join", "modifiers-forms", r"\{ \{ SELECT \?s", "SELECT ?s ?a {{ {{ SELECT ?s {{ ?s {L} ?v }} }} ?s {N} ?a }}"),
    ("subquery-values", "modifiers-forms", r"LIMIT 2 \} \} VALUES", "SELECT ?x {{ {{ SELECT ?x {{ ?s {N} ?x }} ORDER BY ?x LIMIT 2 }} }} VALUES ?x {{ 0 }}"),
    ("offset-nested", "modifiers-forms", r"OFFSET 1 \} \}", "ASK {{ {{ SELECT ?v {{ ?s {A} ?v }} ORDER BY ?v LIMIT 2 OFFSET 1 }} }}"),
    ("order", "modifiers-forms", r"ORDER BY DESC\(\?s\)", "SELECT ?s {{ ?s {N} ?x }} ORDER BY DESC(?s)"),
    ("hidden", "modifiers-forms", r"^SELECT \?s .* ORDER BY \?x$", "SELECT ?s {{ ?s {N} ?x }} ORDER BY ?x"),
    ("asc", "modifiers-forms", r"ORDER BY ASC\(", "SELECT ?v {{ ?s {A} ?v }} ORDER BY ASC(?v)"),
    ("order-expr", "modifiers-forms", r"ORDER BY DESC\(ABS\(", "SELECT ?v {{ ?s {DEC} ?v }} ORDER BY DESC(ABS(?v))"),
    ("order-lang", "modifiers-forms", r"ORDER BY \('a'@fr\)", "SELECT ?v {{ ?s {A} ?v }} ORDER BY ('a'@fr)"),
    ("short-order", "modifiers-forms", r"ORDER BY \?x$", "SELECT ?x {{ ?s {S} ?x }} ORDER BY ?x"),
    ("hidden-tie", "modifiers-forms", r"ASC\(\?s\) OFFSET 1 LIMIT 1", "SELECT ?s {{ ?s {N} ?v }} ORDER BY DESC(?v) ASC(?s) OFFSET 1 LIMIT 1"),
    ("distinct", "modifiers-forms", r"SELECT DISTINCT \?x", "SELECT DISTINCT ?x {{ ?s {N} ?x }}"),
    ("ordered-distinct", "modifiers-forms", r"DISTINCT .*ORDER BY \?s", "SELECT DISTINCT ?v {{ ?s {A} ?v }} ORDER BY ?s"),
    ("reduced", "modifiers-forms", r"REDUCED", "SELECT REDUCED ?x {{ ?s {N} ?x }}"),
    ("slice", "modifiers-forms", r"LIMIT 1 OFFSET 1", "SELECT ?x {{ ?s {N} ?x }} ORDER BY ?x LIMIT 1 OFFSET 1"),
    ("order-slice", "modifiers-forms", r"DESC\(\?v\) LIMIT 1 OFFSET 1", "SELECT ?v {{ ?s {A} ?v }} ORDER BY DESC(?v) LIMIT 1 OFFSET 1"),
    ("limit", "modifiers-forms", r"\} LIMIT 1$", "SELECT ?x {{ ?s {N} ?x }} LIMIT 1"),
    ("offset", "modifiers-forms", r"\} OFFSET 1$", "SELECT ?x {{ ?s {N} ?x }} OFFSET 1"),
    ("ask-offset", "modifiers-forms", r"^ASK .* LIMIT 0$", "ASK {{ ?s {A} ?v }} LIMIT 0"),
    ("construct", "modifiers-forms", r"^CONSTRUCT \{ \?s", "CONSTRUCT {{ ?s {Q} ?v }} WHERE {{ ?s {S} ?v }}"),
    ("fresh", "modifiers-forms", r"CONSTRUCT \{ _:b", "CONSTRUCT {{ _:b {N} ?x }} WHERE {{ ?s {N} ?x }}"),
    ("blank-template", "modifiers-forms", r"_:b \S+ \?v \. _:b", "CONSTRUCT {{ _:b {A} ?v . _:b {L} ?s }} WHERE {{ ?s {A} ?v }}"),
    ("short-construct", "modifiers-forms", r"^CONSTRUCT WHERE", "CONSTRUCT WHERE {{ ?s {L} ?o }}"),
    ("empty-template", "modifiers-forms", r"^CONSTRUCT \{\s*\}", "CONSTRUCT {{}} WHERE {{ ?s {N} ?x }}"),
    ("construct-limit", "modifiers-forms", r"^CONSTRUCT .* LIMIT 1$", "CONSTRUCT {{ ?s {A} ?v }} WHERE {{ ?s {A} ?v }} ORDER BY DESC(?v) LIMIT 1"),
    ("empty-graph", "modifiers-forms", r"^CONSTRUCT .*\{ \?s \S+ \?v \} WHERE \{ \?s \S+ \?x \}$", "CONSTRUCT {{ ?s <urn:copy> ?v }} WHERE {{ ?s {N} ?x }}"),
]

CLASSES = [
    ("patterns", "Graph patterns, datasets and syntax"),
    ("optional-negation", "OPTIONAL, UNION, MINUS and (NOT) EXISTS"),
    ("paths", "Property paths"),
    ("filters", "Filters, comparisons and term tests"),
    ("arithmetic", "Arithmetic and numeric functions"),
    ("strings", "String, IRI and term functions"),
    ("datetime", "Dates and times"),
    ("casts-conditionals", "Casts, conditionals and assignment"),
    ("aggregation", "Aggregation and grouping"),
    ("modifiers-forms", "Solution modifiers, subqueries and result forms"),
]
