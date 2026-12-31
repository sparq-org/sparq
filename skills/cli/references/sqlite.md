# Import an SQLite file

`tabular` reads SQLite files in a build with the feature `tabular-sqlite`:

```sh
cargo build --release -p sparq-cli --features tabular-sqlite
```

The examples use `shop.db`, made by:

```sql
CREATE TABLE team (code TEXT PRIMARY KEY, title TEXT);
CREATE TABLE person (
  id INTEGER PRIMARY KEY, name TEXT, height REAL, member BOOLEAN, joined DATE,
  team TEXT REFERENCES team
);
INSERT INTO team VALUES ('db', 'Databases');
INSERT INTO person VALUES (1, 'Ann', 1.7, 1, '2024-02-29', 'db'), (2, 'Bo', NULL, 0, 'unknown', NULL);
```

## Without a mapping

```sh
sparq-cli tabular shop.db --base http://example.org/ --out shop.nt
```

Every table is imported. For Ann:

```turtle
@prefix person: <http://example.org/person#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .

<http://example.org/person/id=1> a <http://example.org/person> ;
  person:id 1 ;
  person:name "Ann" ;
  person:height "1.7E0"^^xsd:double ;
  person:member true ;
  person:joined "2024-02-29"^^xsd:date ;
  person:team "db" ;
  person:ref-team <http://example.org/team/code=db> .
```

Bo's `joined` stays the string `"unknown"`, because it is no date. `NULL` gives no triple.
`person=shop.db` in place of `shop.db` imports that table alone.

Load the file and follow the foreign key in a query:

```sh
sparq-cli tabular shop.db --base http://example.org/ --query \
  'SELECT ?name ?title { ?p <http://example.org/person#name> ?name ;
     <http://example.org/person#ref-team>/<http://example.org/team#title> ?title }'
```

## With an R2RML mapping

`map.ttl`:

```turtle
@prefix rr: <http://www.w3.org/ns/r2rml#> .
@prefix ex: <http://example.org/> .

<#Person> rr:logicalTable [ rr:tableName "person" ] ;
  rr:subjectMap [ rr:template "http://example.org/person/{id}" ; rr:class ex:Person ] ;
  rr:predicateObjectMap [ rr:predicate ex:name ; rr:objectMap [ rr:column "name" ] ] .

<#Size> rr:logicalTable [ rr:sqlQuery """
    SELECT t.code, count(p.id) AS size FROM team AS t LEFT JOIN person AS p ON p.team = t.code GROUP BY t.code
  """ ] ;
  rr:subjectMap [ rr:template "http://example.org/team/{code}" ] ;
  rr:predicateObjectMap [ rr:predicate ex:size ; rr:objectMap [ rr:column "size" ] ] .
```

```sh
sparq-cli tabular shop.db --mapping map.ttl --out shop.nt
```

Between tables of one file, prefer a join in SQL: `rr:joinCondition` keeps the keys of the parent
table in memory. It is there for joins with CSV and JSON files.

In RML, the logical source names the file, so one mapping can read several databases:

```turtle
@prefix rml: <http://w3id.org/rml/> .
@prefix ex: <http://example.org/> .

<#Team> rml:logicalSource [
    rml:source [ a rml:RelativePathSource ; rml:path "shop.db" ] ;
    rml:referenceFormulation rml:SQL2008Query ;
    rml:iterator "SELECT code, title FROM team"
  ] ;
  rml:subjectMap [ rml:template "http://example.org/team/{code}" ] ;
  rml:predicateObjectMap [ rml:predicate ex:title ; rml:objectMap [ rml:reference "title" ] ] .
```

`rml:SQL2008Table` takes the name of a table or view as the iterator instead.

## When it fails

- `needs a build with --features tabular-sqlite`: this `sparq-cli` can't read SQLite files.
- `attempt to write a readonly database`: to read a file in WAL mode, SQLite puts two more files
  next to it (`-wal` and `-shm`), and leaves them there. So the folder has to be writable. Copy the
  file, with its `-wal` file if there is one, or run `PRAGMA journal_mode = DELETE` in it first.
- `not authorized`: a query of a mapping can only read, and only from the file it runs on.
- `the foreign key … gives no links` (a warning): the other table is missing, or the key does not
  refer to its primary key or a unique index.
- `the primary key … has NULL in it` (a warning): SQLite allows that. The rows of this table are
  named by their `rowid` instead.
