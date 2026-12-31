# Import a JSON file with an RML mapping

The mapping says where the records are (`rml:iterator`) and which triples each of them gives.
A CSV file can take part in the same mapping, here as the parent of a join.

`people.json`:

```json
{
  "people": [
    { "id": 1, "name": "Ann", "height": 1.7, "mails": ["ann@example.org", "a@example.org"], "team": "db" },
    { "id": 2, "name": "Bo", "height": null, "mails": [], "team": "ui" }
  ]
}
```

`teams.csv`:

```csv
code,title
db,Databases
ui,Interfaces
```

`map.ttl`:

```turtle
@prefix rml: <http://w3id.org/rml/> .
@prefix ex: <http://example.org/> .

<#Person> a rml:TriplesMap ;
  rml:logicalSource [
    rml:source [ a rml:RelativePathSource ; rml:path "people.json" ] ;
    rml:referenceFormulation rml:JSONPath ;
    rml:iterator "$.people[*]"
  ] ;
  rml:subjectMap [ rml:template "http://example.org/person/{$.id}" ; rml:class ex:Person ] ;
  rml:predicateObjectMap [ rml:predicate ex:name ; rml:objectMap [ rml:reference "$.name" ] ] ;
  rml:predicateObjectMap [ rml:predicate ex:height ; rml:objectMap [ rml:reference "$.height" ] ] ;
  rml:predicateObjectMap [ rml:predicate ex:mail ; rml:objectMap [ rml:reference "$.mails[*]" ] ] ;
  rml:predicateObjectMap [ rml:predicate ex:team ; rml:objectMap [
    rml:parentTriplesMap <#Team> ;
    rml:joinCondition [ rml:child "$.team" ; rml:parent "code" ]
  ] ] .

<#Team> a rml:TriplesMap ;
  rml:logicalSource [
    rml:source [ a rml:RelativePathSource ; rml:path "teams.csv" ] ;
    rml:referenceFormulation rml:CSV
  ] ;
  rml:subjectMap [ rml:template "http://example.org/team/{code}" ] ;
  rml:predicateObjectMap [ rml:predicate ex:title ; rml:objectMap [ rml:reference "title" ] ] .
```

Write the triples to a file, or load them and ask a question:

```sh
cargo build --release -p sparq-cli --features tabular
sparq-cli tabular people.json teams.csv --mapping map.ttl --out people.nt
sparq-cli tabular people.json teams.csv --mapping map.ttl \
  --query 'PREFIX ex: <http://example.org/> SELECT ?name ?title { ?p ex:name ?name ; ex:team/ex:title ?title }'
```

Bo has no `height`, because `null` gives no triple, and no `mail`, because the list is empty.
Ann's height is `"1.7E0"^^xsd:double`. Add `rml:datatype xsd:decimal` to the object map to get
`"1.7"^^xsd:decimal`.

## When the result is empty or too small

- `the iterator … matched nothing`: the path to the records is wrong. A file that is one array
  needs `$[*]`.
- `the reference … gave no value in any record`: a misspelt key, or a path that starts at the
  file and not at the record.
- `the mapping reads "x.json": give that file`: files are arguments, a mapping can't open others.
  A file with another name is given as `x.json=other.json`.
- `gives an array, not a value`: add `[*]` to read the items.
