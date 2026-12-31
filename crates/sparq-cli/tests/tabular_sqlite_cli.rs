//! SQLite files through the built `sparq-cli tabular`: the direct mapping of all tables, and
//! tables, views and queries in R2RML and RML mappings.

#![cfg(feature = "tabular-sqlite")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rusqlite::Connection;

const PREFIXES: &str = "@prefix rr: <http://www.w3.org/ns/r2rml#> .\n@prefix rml: <http://w3id.org/rml/> .\n\
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n@prefix ex: <http://e/> .\n@base <http://map/> .\n";
const RDF_TYPE: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";

struct Dir(PathBuf);

struct Run {
    code: Option<i32>,
    /// The sorted statements, with `http://e/` as `e:`, XSD as `xsd:` and `a` for `rdf:type`.
    /// `None`: no output file.
    out: Option<Vec<String>>,
    err: String,
}

impl Dir {
    fn new(tag: &str) -> Dir {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tabular-sqlite-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    /// A directory with the file `shop.db`, made by `sql`.
    fn with_db(tag: &str, sql: &str) -> Dir {
        let dir = Dir::new(tag);
        dir.db("shop.db", sql);
        dir
    }

    fn db(&self, name: &str, sql: &str) -> Connection {
        let connection = Connection::open(self.0.join(name)).unwrap();
        // The bundled library enforces foreign keys, unlike most programs that write files.
        connection
            .execute_batch("PRAGMA foreign_keys = OFF")
            .unwrap();
        connection.execute_batch(sql).unwrap();
        connection
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        std::fs::write(self.0.join(name), content).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sparq-cli"));
        command.current_dir(&self.0).arg("tabular").args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Run {
        let _ = std::fs::remove_file(self.0.join("out.nq"));
        let run = self
            .command(args)
            .args(["--base", "http://e/", "--out", "out.nq"])
            .output()
            .unwrap();
        let out = std::fs::read_to_string(self.0.join("out.nq"))
            .ok()
            .map(|text| {
                let mut lines: Vec<String> = text
                    .lines()
                    .map(|l| {
                        l.replace("<http://e/", "<e:")
                            .replace("http://www.w3.org/2001/XMLSchema#", "xsd:")
                            .replace(RDF_TYPE, "a")
                    })
                    .collect();
                lines.sort();
                lines
            });
        Run {
            code: run.status.code(),
            out,
            err: String::from_utf8(run.stderr).unwrap(),
        }
    }

    fn mapped(&self, args: &[&str], mapping: &str) -> Run {
        self.write("map.ttl", format!("{PREFIXES}{mapping}"));
        self.run(&[args, &["--mapping", "map.ttl"]].concat())
    }
}

impl Run {
    /// The statements of a run without errors and warnings.
    #[track_caller]
    fn quiet(self) -> Vec<String> {
        assert!(!self.err.contains("warning"), "{}", self.err);
        self.ok()
    }

    #[track_caller]
    fn ok(self) -> Vec<String> {
        assert_eq!(self.code, Some(0), "{}", self.err);
        self.out.unwrap()
    }

    #[track_caller]
    fn fails(self, message: &str) {
        assert_eq!(self.code, Some(1), "{}", self.err);
        assert!(
            self.err.contains(message),
            "expected {message:?} in: {}",
            self.err
        );
        assert_eq!(self.out, None, "a failed import leaves no output");
    }
}

/// An R2RML triples map over `table`, with one object map.
fn r2rml(table: &str, subject: &str, object: &str) -> String {
    format!(
        "<T> rr:logicalTable [ {table} ] ; rr:subjectMap [ rr:template \"http://e/{subject}\" ] ;\n\
         rr:predicateObjectMap [ rr:predicate ex:p ; rr:objectMap [ {object} ] ] ."
    )
}

fn query(sql: &str) -> String {
    format!("rr:sqlQuery \"\"\"{sql}\"\"\"")
}

const SHOP: &str = "
    CREATE TABLE team (code TEXT PRIMARY KEY, title TEXT) WITHOUT ROWID;
    CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT NOT NULL, team TEXT REFERENCES team);
    CREATE TABLE visit (person INTEGER REFERENCES person (id), day DATE, PRIMARY KEY (day, person)) WITHOUT ROWID;
    CREATE TABLE note (text TEXT, person INTEGER REFERENCES person);
    CREATE VIEW member AS SELECT p.id, p.name, t.title FROM person AS p JOIN team AS t ON t.code = p.team;
    INSERT INTO team VALUES ('db', 'Databases');
    INSERT INTO person VALUES (1, 'Ann', 'db'), (2, 'Bo', NULL);
    INSERT INTO visit VALUES (1, '2024-02-29');
    INSERT INTO note VALUES ('gone', 1), ('hello', 2), (NULL, NULL);
    DELETE FROM note WHERE text = 'gone';
";

#[test]
fn all_tables_with_their_keys_and_links() {
    let dir = Dir::with_db("direct", SHOP);
    assert_eq!(
        dir.run(&["shop.db"]).quiet(),
        [
            "<e:note/row/2> <e:note#person> \"2\"^^<xsd:integer> .",
            "<e:note/row/2> <e:note#ref-person> <e:person/id=2> .",
            "<e:note/row/2> <e:note#text> \"hello\" .",
            "<e:note/row/2> a <e:note> .",
            "<e:note/row/3> a <e:note> .",
            "<e:person/id=1> <e:person#id> \"1\"^^<xsd:integer> .",
            "<e:person/id=1> <e:person#name> \"Ann\" .",
            "<e:person/id=1> <e:person#ref-team> <e:team/code=db> .",
            "<e:person/id=1> <e:person#team> \"db\" .",
            "<e:person/id=1> a <e:person> .",
            "<e:person/id=2> <e:person#id> \"2\"^^<xsd:integer> .",
            "<e:person/id=2> <e:person#name> \"Bo\" .",
            "<e:person/id=2> a <e:person> .",
            "<e:team/code=db> <e:team#code> \"db\" .",
            "<e:team/code=db> <e:team#title> \"Databases\" .",
            "<e:team/code=db> a <e:team> .",
            // In the order of the primary key, not of the columns.
            "<e:visit/day=2024-02-29;person=1> <e:visit#day> \"2024-02-29\"^^<xsd:date> .",
            "<e:visit/day=2024-02-29;person=1> <e:visit#person> \"1\"^^<xsd:integer> .",
            "<e:visit/day=2024-02-29;person=1> <e:visit#ref-person> <e:person/id=1> .",
            "<e:visit/day=2024-02-29;person=1> a <e:visit> .",
        ]
    );
}

#[test]
fn one_table_and_the_other_flags() {
    let dir = Dir::with_db("flags", SHOP);
    assert_eq!(
        dir.run(&["TEAM=shop.db", "--row-provenance"]).quiet(),
        [
            "<e:team/code=db> <e:team#code> \"db\" .",
            "<e:team/code=db> <e:team#title> \"Databases\" .",
            "<e:team/code=db> <http://www.w3.org/ns/prov#wasDerivedFrom> <e:team/code=db> .",
            "<e:team/code=db> a <e:team> .",
        ]
    );
    // A view has no rows of its own, so only a mapping can say what they are called.
    dir.run(&["member=shop.db"])
        .fails("\"member\" is not a table");
    dir.run(&["nobody=shop.db"])
        .fails("has no table \"nobody\" (tables and views: [\"member\", \"note\", ");
    assert_eq!(
        dir.run(&["visit=shop.db", "--no-infer", "--class", "none"])
            .quiet(),
        [
            "<e:visit/day=2024-02-29;person=1> <e:visit#day> \"2024-02-29\" .",
            "<e:visit/day=2024-02-29;person=1> <e:visit#person> \"1\" .",
            "<e:visit/day=2024-02-29;person=1> <e:visit#ref-person> <e:person/id=1> .",
        ]
    );
    dir.run(&["shop.db", "--template", "http://e/{id}"])
        .fails("use a mapping");
    dir.run(&["shop.db", "--class", "http://e/C"])
        .fails("use a mapping");
}

#[test]
fn values_have_the_type_that_storage_and_declaration_give() {
    for (i, (declared, value, expected)) in [
        ("", "NULL", ""),
        (
            "INTEGER",
            "-9223372036854775808",
            "\"-9223372036854775808\"^^<xsd:integer>",
        ),
        ("INTEGER", "'many'", "\"many\""),
        ("REAL", "2", "\"2.0E0\"^^<xsd:double>"),
        ("REAL", "-0.125", "\"-1.25E-1\"^^<xsd:double>"),
        ("REAL", "9e999", "\"INF\"^^<xsd:double>"),
        ("REAL", "-9e999", "\"-INF\"^^<xsd:double>"),
        ("DECIMAL(10, 2)", "'10.50'", "\"10.5\"^^<xsd:decimal>"),
        ("numeric", "7", "\"7\"^^<xsd:decimal>"),
        (
            "DECIMAL",
            "1e21",
            "\"1000000000000000000000\"^^<xsd:decimal>",
        ),
        ("DECIMAL", "9e999", "\"INF\"^^<xsd:double>"),
        ("DECIMAL", "'n/a'", "\"n/a\""),
        ("BOOLEAN", "0", "\"false\"^^<xsd:boolean>"),
        ("bool", "1", "\"true\"^^<xsd:boolean>"),
        ("BOOLEAN", "'true'", "\"true\"^^<xsd:boolean>"),
        ("BOOLEAN", "2", "\"2\"^^<xsd:integer>"),
        ("BOOLEAN", "'yes'", "\"yes\""),
        ("BLOB", "x'00fF'", "\"00FF\"^^<xsd:hexBinary>"),
        ("BLOB", "x''", "\"\"^^<xsd:hexBinary>"),
        ("TEXT", "''", "\"\""),
        ("TEXT", "12", "\"12\""),
        ("TEXT", "'2024-01-02'", "\"2024-01-02\""),
        ("VARCHAR(5)", "'é\"\\' || char(10)", "\"é\\\"\\\\\\n\""),
        ("DATE", "'2023-02-29'", "\"2023-02-29\""),
        ("DATE", "19000", "\"19000\"^^<xsd:integer>"),
        (
            "DATETIME",
            "'2024-01-02 03:04'",
            "\"2024-01-02T03:04:00\"^^<xsd:dateTime>",
        ),
        (
            "TIMESTAMP WITH TIME ZONE",
            "'2024-01-02T03:04:05.60+01:00'",
            "\"2024-01-02T03:04:05.60+01:00\"^^<xsd:dateTime>",
        ),
        ("DATETIME", "'2024-01-02'", "\"2024-01-02\""),
        ("TIME", "'23:59:59'", "\"23:59:59\"^^<xsd:time>"),
        ("TIME", "'24:00'", "\"24:00\""),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = Dir::with_db(
            &format!("type-{i}"),
            &format!("CREATE TABLE t (v {declared}); INSERT INTO t VALUES ({value})"),
        );
        let direct = dir.run(&["shop.db", "--class", "none"]).quiet();
        // The declared type of a column also reaches the result of a query.
        let mapped = dir
            .mapped(
                &["shop.db"],
                &r2rml(&query("SELECT v AS w FROM t"), "s", "rr:column \"w\""),
            )
            .quiet();
        if expected.is_empty() {
            assert!(
                direct.is_empty() && mapped.is_empty(),
                "{declared} {value}: {direct:?} {mapped:?}"
            );
        } else {
            assert_eq!(
                direct,
                [format!("<e:t/row/1> <e:t#v> {expected} .")],
                "{declared} {value}"
            );
            assert_eq!(
                mapped,
                [format!("<e:s> <e:p> {expected} .")],
                "{declared} {value}"
            );
        }
    }
}

#[test]
fn templates_and_explicit_datatypes_use_plain_numbers() {
    let dir = Dir::with_db(
        "plain",
        "CREATE TABLE t (r REAL, b BOOLEAN, n); INSERT INTO t VALUES (80, 1, 1.5e300)",
    );
    let object = |map: &str| {
        dir.mapped(&["shop.db"], &r2rml("rr:tableName \"t\"", "{r}/{b}", map))
            .quiet()
    };
    assert_eq!(
        object("rr:column \"r\" ; rr:datatype xsd:integer"),
        ["<e:80/true> <e:p> \"80\"^^<xsd:integer> ."]
    );
    let large = format!(
        "<e:80/true> <e:p> \"15{}\"^^<xsd:decimal> .",
        "0".repeat(299)
    );
    assert_eq!(object("rr:column \"n\" ; rr:datatype xsd:decimal"), [large]);
}

#[test]
fn foreign_keys_lead_to_rows_that_exist() {
    let dir = Dir::with_db(
        "foreign",
        "CREATE TABLE land (code TEXT COLLATE NOCASE PRIMARY KEY, iso INTEGER UNIQUE, \"left\" INTEGER, \"right\" INTEGER,
                            UNIQUE (\"left\", \"right\"));
         CREATE TABLE city (n INTEGER PRIMARY KEY, land TEXT REFERENCES land, iso TEXT REFERENCES land (iso),
                            a INTEGER, b INTEGER, twin INTEGER REFERENCES city,
                            FOREIGN KEY (b, a) REFERENCES land (\"right\", \"left\"));
         INSERT INTO land VALUES ('nl', 528, 1, 2);
         INSERT INTO city VALUES (1, 'NL', '528', 1, 2, 2), (2, 'xx', '1', 2, 1, 9), (3, NULL, NULL, 1, NULL, NULL);",
    );
    let links = |run: Run| {
        run.ok()
            .into_iter()
            .filter(|l| l.contains("#ref-"))
            .collect::<Vec<_>>()
    };
    let run = dir.run(&["shop.db"]);
    assert!(!run.err.contains("warning"), "{}", run.err);
    assert_eq!(
        links(run),
        [
            "<e:city/n=1> <e:city#ref-b;a> <e:land/code=nl> .",
            "<e:city/n=1> <e:city#ref-iso> <e:land/code=nl> .",
            "<e:city/n=1> <e:city#ref-land> <e:land/code=nl> .",
            "<e:city/n=1> <e:city#ref-twin> <e:city/n=2> .",
        ]
    );

    let dir = Dir::with_db(
        "foreign-bad",
        "CREATE TABLE a (x INTEGER, y INTEGER, z INTEGER);
         CREATE UNIQUE INDEX some ON a (y) WHERE y > 0;
         CREATE UNIQUE INDEX sum ON a (z + 1);
         CREATE TABLE b (n INTEGER REFERENCES a (x), o INTEGER REFERENCES a, p INTEGER REFERENCES none (x),
                         q INTEGER REFERENCES a (y), r INTEGER REFERENCES a (z));
         INSERT INTO a VALUES (1, 1, 1);
         INSERT INTO b VALUES (1, 1, 1, 1, 1);",
    );
    let run = dir.run(&["shop.db"]);
    for (column, why) in [
        ("n", "it does not refer to a unique key of table \"a\""),
        ("o", "it does not refer to a unique key of table \"a\""),
        ("p", "there is no table \"none\""),
        ("q", "it does not refer to a unique key of table \"a\""),
        ("r", "it does not refer to a unique key of table \"a\""),
    ] {
        let warning =
            format!("the foreign key [\"{column}\"] of table \"b\" gives no links: {why}");
        assert!(
            run.err.contains(&warning),
            "expected {warning:?} in: {}",
            run.err
        );
    }
    assert_eq!(links(run), [""; 0]);
}

#[test]
fn a_primary_key_with_null_does_not_name_rows() {
    let dir = Dir::with_db(
        "null-key",
        "CREATE TABLE a (rowid TEXT PRIMARY KEY, v); INSERT INTO a VALUES (NULL, 1), (NULL, 2), ('k', 3);
         CREATE TABLE b (a TEXT REFERENCES a); INSERT INTO b VALUES ('k');",
    );
    let run = dir.run(&["shop.db", "--class", "none"]);
    assert!(
        run.err
            .contains("the primary key of table \"a\" has NULL in it"),
        "{}",
        run.err
    );
    assert_eq!(
        run.ok(),
        [
            "<e:a/row/1> <e:a#v> \"1\"^^<xsd:integer> .",
            "<e:a/row/2> <e:a#v> \"2\"^^<xsd:integer> .",
            "<e:a/row/3> <e:a#rowid> \"k\" .",
            "<e:a/row/3> <e:a#v> \"3\"^^<xsd:integer> .",
            "<e:b/row/1> <e:b#a> \"k\" .",
            "<e:b/row/1> <e:b#ref-a> <e:a/row/3> .",
        ]
    );
    let dir = Dir::with_db("hidden-rowid", "CREATE TABLE t (rowid, _rowid_, oid)");
    dir.run(&["shop.db"])
        .fails("the rows of table \"t\" can't be told apart");
}

#[test]
fn names_with_special_characters() {
    let dir = Dir::with_db(
        "names",
        "CREATE TABLE \"a \"\"b;/é\" (\"x;=\" TEXT, \"y'\" TEXT, PRIMARY KEY (\"x;=\", \"y'\")) WITHOUT ROWID;
         INSERT INTO \"a \"\"b;/é\" VALUES ('1;y=2', '/');",
    );
    assert_eq!(
        dir.run(&["shop.db", "--class", "none"]).quiet(),
        [
            "<e:a%20%22b%3B%2Fé/x%3B%3D=1%3By%3D2;y%27=%2F> <e:a%20%22b%3B%2Fé#x%3B%3D> \"1;y=2\" .",
            "<e:a%20%22b%3B%2Fé/x%3B%3D=1%3By%3D2;y%27=%2F> <e:a%20%22b%3B%2Fé#y%27> \"/\" .",
        ]
    );
    let map = r2rml(
        "rr:tableName \"\\\"a \\\"\\\"b;/é\\\"\"",
        "s",
        "rr:column \"x;=\"",
    );
    assert_eq!(
        dir.mapped(&["shop.db"], &map).quiet(),
        ["<e:s> <e:p> \"1;y=2\" ."]
    );
}

#[test]
fn virtual_tables_and_empty_files() {
    let dir = Dir::with_db(
        "virtual",
        "CREATE VIRTUAL TABLE doc USING fts5 (body); INSERT INTO doc VALUES ('hello world');
         CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, twice INTEGER AS (id * 2)); INSERT INTO t VALUES (4);",
    );
    let run = dir.run(&["shop.db", "--class", "none"]);
    assert!(
        run.err.contains("virtual table \"doc\" is left out"),
        "{}",
        run.err
    );
    assert_eq!(
        run.ok(),
        [
            "<e:t/id=4> <e:t#id> \"4\"^^<xsd:integer> .",
            "<e:t/id=4> <e:t#twice> \"8\"^^<xsd:integer> ."
        ]
    );
    let map = r2rml(
        &query("SELECT body FROM doc WHERE doc MATCH 'world'"),
        "s",
        "rr:column \"body\"",
    );
    assert_eq!(
        dir.mapped(&["shop.db"], &map).quiet(),
        ["<e:s> <e:p> \"hello world\" ."]
    );

    Dir::with_db("empty", "CREATE VIEW v AS SELECT 1 AS x")
        .run(&["shop.db"])
        .fails("shop.db has no tables");
}

#[test]
fn r2rml_over_tables_views_and_queries() {
    let dir = Dir::with_db("r2rml", SHOP);
    dir.write("extra.csv", "who,mail\n1,ann@example.org\n");
    let mapping = "
        <Person> rr:logicalTable [ rr:tableName \"PERSON\" ] ; rr:subjectMap [ rr:template \"http://e/p/{ID}\" ] ;
          rr:predicateObjectMap [ rr:predicate ex:mail ; rr:objectMap [ rr:parentTriplesMap <Extra> ;
            rr:joinCondition [ rr:child \"id\" ; rr:parent \"who\" ] ] ] .
        <Extra> rr:logicalTable [ rr:tableName \"extra\" ] ; rr:subjectMap [ rr:template \"mailto:{mail}\" ; rr:class ex:Mail ] .
        <Member> rr:logicalTable [ rr:tableName \"member\" ] ; rr:subjectMap [ rr:template \"http://e/p/{id}\" ] ;
          rr:predicateObjectMap [ rr:predicate ex:team ; rr:objectMap [ rr:column \"title\" ; rr:language \"en\" ] ] .
        <Count> rr:logicalTable [ rr:sqlQuery \"\"\"SELECT count(*) AS n FROM person;\"\"\" ; rr:sqlVersion rr:SQL2008 ] ;
          rr:subject ex:all ; rr:predicateObjectMap [ rr:predicate ex:size ; rr:objectMap [ rr:column \"N\" ] ] .";
    assert_eq!(
        dir.mapped(&["shop.db", "extra.csv"], mapping).quiet(),
        [
            "<e:all> <e:size> \"2\"^^<xsd:integer> .",
            "<e:p/1> <e:mail> <mailto:ann%40example.org> .",
            "<e:p/1> <e:team> \"Databases\"@en .",
            "<mailto:ann%40example.org> a <e:Mail> .",
        ]
    );
}

#[test]
fn rml_joins_a_table_with_a_json_file() {
    let dir = Dir::with_db("rml", SHOP);
    dir.write(
        "ages.json",
        r#"[{"who": "Ann", "age": 41}, {"who": "Bo", "age": 12}]"#,
    );
    let source = |file: &str, formulation: &str, iterator: &str| {
        format!(
            "rml:logicalSource [ rml:source [ a rml:RelativePathSource ; rml:path \"{file}\" ; rml:null \"Bo\" ] ; \
             rml:referenceFormulation rml:{formulation} ; rml:iterator \"{iterator}\" ]"
        )
    };
    let mapping = |table: &str| {
        format!(
            "<Age> {} ; rml:subjectMap [ rml:template \"http://e/age/{{$.age}}\" ] ;
               rml:predicateObjectMap [ rml:predicate ex:of ; rml:objectMap [ rml:parentTriplesMap <Person> ;
                 rml:joinCondition [ rml:child \"$.who\" ; rml:parent \"name\" ] ] ] .
             <Person> {table} ; rml:subjectMap [ rml:template \"http://e/p/{{id}}\" ] ;
               rml:predicateObjectMap [ rml:predicate ex:name ; rml:objectMap [ rml:reference \"name\" ] ] .",
            source("ages.json", "JSONPath", "$[*]")
        )
    };
    let files = ["shop.db", "ages.json"];
    // `Bo` counts as NULL.
    let expected = ["<e:age/41> <e:of> <e:p/1> .", "<e:p/1> <e:name> \"Ann\" ."];
    for (formulation, iterator) in [
        ("SQL2008Table", "person"),
        ("SQL2008Table", "\\\"person\\\""),
        ("SQL2008Query", "SELECT * FROM person"),
    ] {
        let run = dir.mapped(&files, &mapping(&source("shop.db", formulation, iterator)));
        assert_eq!(run.quiet(), expected, "{iterator}");
    }
    for (table, message) in [
        (source("shop.db", "JSONPath", "$"), "shop.db is an SQLite file: its rml:referenceFormulation has to be"),
        (source("shop.db", "SQL2008Table", "nobody"), "has no table \"nobody\""),
        (source("ages.json", "SQL2008Table", "person"), "ages.json is not an SQLite file"),
        (
            "rml:logicalSource [ rml:source \"shop.db\" ; rml:referenceFormulation rml:SQL2008Query ]".into(),
            "needs a table or query as its rml:iterator",
        ),
        ("rml:logicalSource [ rml:source \"shop.db\" ]".into(), "shop.db is an SQLite file: its"),
        ("rml:logicalSource [ rml:source \"shop.db\" ; rr:tableName \"person\" ]".into(), "has rr:tableName"),
    ] {
        dir.mapped(&files, &mapping(&table)).fails(message);
    }
}

#[test]
fn a_query_can_only_read_this_file() {
    let dir = Dir::with_db("only-read", SHOP);
    dir.db(
        "other.db",
        "CREATE TABLE secret (x); INSERT INTO secret VALUES (1)",
    );
    let before = std::fs::read(dir.0.join("shop.db")).unwrap();
    for (sql, message) in [
        ("ATTACH 'other.db' AS other", "a query can only read from this file"),
        ("DELETE FROM person", "a query can only read from this file"),
        ("INSERT INTO team VALUES ('x', 'y') RETURNING code", "a query can only read from this file"),
        ("CREATE TABLE x (y)", "a query can only read from this file"),
        ("PRAGMA journal_mode = DELETE", "a query can only read from this file"),
        ("COMMIT", "a query can only read from this file"),
        ("SELECT load_extension('x') AS x", "not authorized to use function: load_extension"),
        ("VACUUM INTO 'copy.db'", "this is not a query"),
        ("", "this is not a query"),
        ("SELECT 1 AS x; SELECT 2 AS x", "Multiple statements"),
        ("SELECT 1 AS x, 2 AS x", "the query has two columns \"x\""),
        ("SELECT \"nam\" FROM person", "no such column"),
        ("SELECT x FROM other.secret", "no such table"),
        ("SELECT zeroblob(1000000000) AS x", "the query, row 1: string or blob too big"),
        ("SELECT id, abs(id - 9223372036854775807 - id) AS x, abs(-9223372036854775807 - id) FROM person", "integer overflow"),
        ("SELECT CAST(x'41FF' AS TEXT) AS id", "row 1: a text is not valid UTF-8"),
    ] {
        let constant = "rr:constant \"x\"";
        let object = if sql.contains("AS TEXT") { "rr:column \"id\"" } else { constant };
        dir.mapped(&["shop.db"], &r2rml(&query(sql), "s", object)).fails(message);
    }
    assert!(!dir.0.join("copy.db").exists());
    assert!(std::fs::read(dir.0.join("shop.db")).unwrap() == before);
}

#[test]
fn mistakes_in_naming_tables_and_files() {
    let dir = Dir::with_db("mistakes", SHOP);
    dir.db("second.db", "CREATE TABLE person (id INTEGER PRIMARY KEY)");
    dir.write("team.csv", "code\nui\n");
    let person = r2rml("rr:tableName \"person\"", "{id}", "rr:column \"id\"");
    let team = r2rml("rr:tableName \"team\"", "{code}", "rr:column \"code\"");
    let count = r2rml(&query("SELECT 1 AS n"), "s", "rr:column \"n\"");
    dir.mapped(&["shop.db", "second.db"], &person)
        .fails("\"person\" matches multiple files");
    dir.mapped(&["shop.db", "team.csv"], &team)
        .fails("\"team\" matches multiple files");
    dir.mapped(&["shop.db", "second.db"], &count)
        .fails("needs exactly one SQLite file");
    dir.mapped(&["team.csv"], &count)
        .fails("rr:sqlQuery needs an SQLite file");
    dir.mapped(
        &["shop.db"],
        &r2rml("rr:tableName \"x\"", "s", "rr:constant 1"),
    )
    .fails("no file has logical table \"x\"");
    let both = format!("rr:tableName \"team\" ; {}", query("SELECT 1"));
    dir.mapped(&["shop.db"], &r2rml(&both, "s", "rr:constant 1"))
        .fails("both rr:tableName and rr:sqlQuery");
    // A name in front of the file limits it to the table of that name.
    assert_eq!(
        dir.mapped(&["shop.db", "team=second.db"], &person).ok(),
        [
            "<e:1> <e:p> \"1\"^^<xsd:integer> .",
            "<e:2> <e:p> \"2\"^^<xsd:integer> ."
        ]
    );
    let run = dir.mapped(
        &["shop.db", "ui=team.csv", "second.db"],
        &r2rml("rr:tableName \"ui\"", "s", "rr:column \"code\""),
    );
    assert!(
        run.err.contains("warning: shop.db matched no triples map"),
        "{}",
        run.err
    );
    assert_eq!(run.ok(), ["<e:s> <e:p> \"ui\" ."]);
}

#[test]
fn row_provenance_names_the_row_of_a_table() {
    let dir = Dir::with_db("provenance", SHOP);
    let map = |table: &str| r2rml(table, "s/{name}", "rr:column \"name\"");
    let run = |mapping: &str| dir.mapped(&["shop.db", "--row-provenance"], mapping);
    assert_eq!(
        run(&map("rr:tableName \"person\"")).quiet(),
        [
            "<e:s/Ann> <e:p> \"Ann\" .",
            "<e:s/Ann> <http://www.w3.org/ns/prov#wasDerivedFrom> <e:person/id=1> .",
            "<e:s/Bo> <e:p> \"Bo\" .",
            "<e:s/Bo> <http://www.w3.org/ns/prov#wasDerivedFrom> <e:person/id=2> .",
        ]
    );
    run(&map("rr:tableName \"member\"")).fails("\"member\" is not a table");
    run(&map(&query("SELECT name FROM person"))).fails("--row-provenance needs a table");
}

/// The content decides, not the name; and a file that is being written is read as it was last
/// committed, also when that is still in the write-ahead log.
#[test]
fn any_file_name_and_a_file_in_use() {
    let dir = Dir::new("in-use");
    let writer = dir.db(
        "data.csv",
        "PRAGMA journal_mode = WAL; CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);
         BEGIN IMMEDIATE; INSERT INTO t VALUES (2);",
    );
    let one = ["<e:t/id=1> <e:t#id> \"1\"^^<xsd:integer> ."];
    assert_eq!(dir.run(&["data.csv", "--class", "none"]).quiet(), one);
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(dir.run(&["data.csv", "--class", "none"]).quiet().len(), 2);
}

#[test]
fn files_that_cannot_be_read() {
    let dir = Dir::with_db("unreadable", SHOP);
    let content = std::fs::read(dir.0.join("shop.db")).unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut gz, &content).unwrap();
    dir.write("shop.db.gz", gz.finish().unwrap());
    dir.run(&["shop.db.gz"]).fails("decompress it first");
    dir.write("short.db", &content[..100]);
    dir.run(&["short.db"]).fails("short.db: ");
    let mut broken = content.clone();
    broken[4096..].fill(0xFF);
    dir.write("broken.db", broken);
    dir.run(&["broken.db"]).fails("malformed");
    // A pipe is not looked into: it can be read only once.
    let mut child = dir
        .command(&["/dev/stdin"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = std::io::Write::write_all(&mut child.stdin.take().unwrap(), &content);
    assert_eq!(child.wait_with_output().unwrap().status.code(), Some(1));
}

/// More rows than one batch, and a bad value after the first batches.
#[test]
fn many_rows_and_a_late_failure() {
    let dir = Dir::with_db(
        "many",
        "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);
         WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n LIMIT 5000)
         INSERT INTO t SELECT i, 'v' || i FROM n;",
    );
    let out = dir.run(&["shop.db", "--class", "none"]).quiet();
    assert_eq!(out.len(), 10_000);
    assert!(out.contains(&"<e:t/id=5000> <e:t#v> \"v5000\" .".to_owned()));
    dir.db(
        "shop.db",
        "UPDATE t SET v = CAST(x'FF' AS TEXT) WHERE id = 4000",
    );
    dir.run(&["shop.db"])
        .fails("shop.db, table \"t\", row 4000: a text is not valid UTF-8");
}

#[test]
fn a_loaded_import_answers_queries() {
    let dir = Dir::with_db("query", SHOP);
    let run = dir
        .command(&["shop.db", "--base", "http://e/", "--format", "csv", "--query"])
        .arg("SELECT ?title { ?visit <http://e/visit#ref-person>/<http://e/person#ref-team>/<http://e/team#title> ?title }")
        .output()
        .unwrap();
    assert!(run.status.success());
    assert_eq!(
        String::from_utf8(run.stdout)
            .unwrap()
            .trim_end()
            .replace('\r', ""),
        "title\nDatabases"
    );
}
