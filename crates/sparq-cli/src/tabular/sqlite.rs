//! SQLite files: a table, a view or the result of a query as a logical source, and the direct
//! mapping of all tables.
//!
//! A file is only ever read. It is opened read-only, all its records come from one read
//! transaction, and the queries of a mapping can do nothing but read this file: attaching
//! another one, writing and loading extensions are refused.
//!
//! The direct mapping follows the W3C Direct Mapping, with an IRI instead of a blank node for a
//! row without a primary key:
//! - `<base><table>/<key>=<value>` names a row, with `;` between the columns of a longer key. A
//!   table without a key uses `<base><table>/row/<rowid>`.
//! - `<base><table>#<column>` has the value of a column, `<base><table>#ref-<column>` the row
//!   that a foreign key refers to.
//!
//! Values get the datatype of R2RML's natural mapping. SQLite stores numbers, text and bytes, so
//! booleans, decimals and dates come from the declared type of the column, if the value fits it.

use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex};

use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode, OpenFlags};

use super::{
    check_iri, constant_spec, iri_safe, json, resolve_col, CompiledMap, CompiledPom, DirectOpts,
    GenTerm, IriKind, ObjectSpec, Record, RowIter, TermKind, TermSpec, TplPart, Value, ValueSpec,
    XSD_BOOLEAN, XSD_DOUBLE, XSD_INTEGER,
};

const XSD_DECIMAL: &str = "http://www.w3.org/2001/XMLSchema#decimal";
const XSD_DATE: &str = "http://www.w3.org/2001/XMLSchema#date";
const XSD_TIME: &str = "http://www.w3.org/2001/XMLSchema#time";
const XSD_DATE_TIME: &str = "http://www.w3.org/2001/XMLSchema#dateTime";
const XSD_HEX_BINARY: &str = "http://www.w3.org/2001/XMLSchema#hexBinary";

/// Longest text or blob that is read, in bytes.
const MAX_VALUE: i32 = 1 << 28;
/// Records and bytes that the reading thread hands over at once, and how many such batches wait.
const BATCH_RECORDS: usize = 512;
const BATCH_BYTES: usize = 1 << 20;
const BATCHES: usize = 4;

/// An SQLite file, open for reading.
#[derive(Clone)]
pub(super) struct Database {
    path: String,
    connection: Arc<Mutex<Connection>>,
    /// Tables and views, by name.
    relations: Arc<Vec<Relation>>,
}

#[derive(Clone)]
struct Relation {
    name: String,
    /// `table`, `view`, `virtual` or `shadow`.
    kind: String,
    without_rowid: bool,
}

#[derive(Clone)]
struct Column {
    name: String,
    declared: Declared,
    /// Position in the primary key, from 1. 0: not a part of it.
    key: i64,
    not_null: bool,
}

/// How the rows of a table are told apart.
enum RowKey {
    /// The columns of the primary key.
    Columns(Vec<Column>),
    /// The number that SQLite gives each row, under a name that no column hides.
    Rowid(&'static str),
}

struct ForeignKey {
    columns: Vec<String>,
    /// The other table, and the columns there. None stands for its primary key.
    table: String,
    referenced: Option<Vec<String>>,
}

impl Database {
    pub(super) fn open(path: &str) -> Result<Database, String> {
        let fail = |e: rusqlite::Error| failure(path, &e);
        // An absolute path: SQLite reads a name that starts with `file:` as a URI with options.
        let absolute = std::path::absolute(path).map_err(|e| format!("{path}: {e}"))?;
        let connection = Connection::open_with_flags(
            absolute,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(fail)?;
        for (option, on) in [
            (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
            (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
            // A misspelt "column" is an error then, not a string.
            (DbConfig::SQLITE_DBCONFIG_DQS_DML, false),
        ] {
            connection.set_db_config(option, on).map_err(fail)?;
        }
        connection
            .set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE)
            .map_err(fail)?;
        connection
            .set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)
            .map_err(fail)?;
        // The first read starts the transaction. Later writes of other programs stay invisible,
        // so that rows of different tables fit together.
        connection
            .execute_batch("PRAGMA cell_size_check = ON; BEGIN")
            .map_err(fail)?;
        connection
            .query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))
            .map_err(fail)?;
        connection.authorizer(Some(only_reading)).map_err(fail)?;
        let mut relations = connection
            .prepare(
                "SELECT name, type, wr FROM pragma_table_list WHERE schema = 'main' ORDER BY name",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| {
                        Ok(Relation {
                            name: row.get(0)?,
                            kind: row.get(1)?,
                            without_rowid: row.get(2)?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(fail)?;
        relations.retain(|r| !r.name.to_ascii_lowercase().starts_with("sqlite_"));
        Ok(Database {
            path: path.to_owned(),
            connection: Arc::new(Mutex::new(connection)),
            relations: Arc::new(relations),
        })
    }

    /// The table or view that `name` means. SQLite ignores the case of ASCII letters.
    fn relation(&self, name: &str) -> Option<&Relation> {
        self.relations
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case(name))
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.relation(name).is_some()
    }

    /// The names of the tables and views, for messages.
    pub(super) fn names(&self) -> Vec<&str> {
        self.relations
            .iter()
            .filter(|r| r.kind != "shadow")
            .map(|r| r.name.as_str())
            .collect()
    }

    /// Runs `read` with the connection.
    fn with<T>(&self, read: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, String> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| format!("{}: reading failed before", self.path))?;
        read(&connection).map_err(|e| failure(&self.path, &e))
    }

    fn columns(&self, table: &str) -> Result<Vec<Column>, String> {
        // 1 marks the hidden columns of virtual tables, which `SELECT *` leaves out too.
        const COLUMNS: &str =
            "SELECT name, type, pk, \"notnull\" FROM pragma_table_xinfo(?1) WHERE hidden <> 1";
        self.with(|connection| {
            connection
                .prepare(COLUMNS)?
                .query_map([table], |row| {
                    Ok(Column {
                        name: row.get(0)?,
                        declared: Declared::of(row.get_ref(1)?.as_str().unwrap_or_default()),
                        key: row.get(2)?,
                        not_null: row.get(3)?,
                    })
                })?
                .collect()
        })
    }

    /// A table or view as a source.
    pub(super) fn table(&self, name: &str) -> Result<SqliteSource, String> {
        let relation = self.relation(name).ok_or_else(|| {
            format!(
                "{} has no table {name:?} (tables and views: {:?})",
                self.path,
                self.names()
            )
        })?;
        let columns = self.columns(&relation.name)?;
        Ok(SqliteSource {
            header: columns.iter().map(|c| c.name.clone()).collect(),
            declared: columns.iter().map(|c| c.declared).collect(),
            rows: Rows::Table {
                name: relation.name.clone(),
                selected: Vec::new(),
            },
            used: Vec::new(),
            database: self.clone(),
        })
    }

    /// The result of a query as a source.
    pub(super) fn query(&self, sql: &str) -> Result<SqliteSource, String> {
        let (header, declared): (Vec<String>, Vec<Declared>) = self.with(|connection| {
            let statement = connection.prepare(sql)?;
            let columns = statement.columns();
            Ok(columns
                .iter()
                .map(|c| {
                    (
                        c.name().to_owned(),
                        Declared::of(c.decl_type().unwrap_or_default()),
                    )
                })
                .unzip())
        })?;
        if header.is_empty() {
            return Err(format!("{}: this is not a query: {sql:?}", self.path));
        }
        for (i, name) in header.iter().enumerate() {
            if header[..i].contains(name) {
                return Err(format!(
                    "{}: the query has two columns {name:?}, name one of them with AS",
                    self.path
                ));
            }
        }
        Ok(SqliteSource {
            header,
            declared,
            rows: Rows::Query(sql.to_owned()),
            used: Vec::new(),
            database: self.clone(),
        })
    }

    fn row_key(&self, relation: &Relation, columns: &[Column]) -> Result<RowKey, String> {
        let mut key: Vec<Column> = columns.iter().filter(|c| c.key > 0).cloned().collect();
        key.sort_by_key(|c| c.key);
        if !key.is_empty() {
            if relation.without_rowid || key.iter().all(|c| c.not_null) {
                return Ok(RowKey::Columns(key));
            }
            // SQLite lets NULL into a primary key, where it doesn't tell rows apart.
            let null: Vec<String> = key
                .iter()
                .map(|c| format!("{} IS NULL", quoted(&c.name)))
                .collect();
            let sql = format!(
                "SELECT EXISTS (SELECT 1 FROM {} WHERE {})",
                quoted(&relation.name),
                null.join(" OR ")
            );
            if !self
                .with(|connection| connection.query_row(&sql, [], |row| row.get::<_, bool>(0)))?
            {
                return Ok(RowKey::Columns(key));
            }
        }
        ["rowid", "_rowid_", "oid"]
            .into_iter()
            .find(|name| !columns.iter().any(|c| c.name.eq_ignore_ascii_case(name)))
            .map(RowKey::Rowid)
            .ok_or_else(|| {
                format!(
                    "{}: the rows of table {:?} can't be told apart, use a mapping",
                    self.path, relation.name
                )
            })
    }

    fn foreign_keys(&self, table: &str) -> Result<Vec<ForeignKey>, String> {
        let parts: Vec<(i64, String, String, Option<String>)> = self.with(|connection| {
            connection
                .prepare("SELECT id, \"table\", \"from\", \"to\" FROM pragma_foreign_key_list(?1) ORDER BY id, seq")?
                .query_map([table], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
                .collect()
        })?;
        Ok(parts
            .chunk_by(|a, b| a.0 == b.0)
            .map(|part| ForeignKey {
                columns: part.iter().map(|p| p.2.clone()).collect(),
                table: part[0].1.clone(),
                referenced: part.iter().map(|p| p.3.clone()).collect(),
            })
            .collect())
    }

    /// Is there at most one row for each combination of values in `columns`?
    fn is_unique(&self, table: &str, columns: &[String]) -> Result<bool, String> {
        const INDEXES: &str =
            "SELECT name FROM pragma_index_list(?1) WHERE \"unique\" AND NOT partial";
        self.with(|connection| {
            let indexes: Vec<String> = connection
                .prepare(INDEXES)?
                .query_map([table], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            let mut names = connection.prepare("SELECT name FROM pragma_index_info(?1)")?;
            for index in indexes {
                // The name of an indexed expression is NULL.
                let indexed: Vec<Option<String>> = names
                    .query_map([&index], |row| row.get(0))?
                    .collect::<Result<_, _>>()?;
                if same_names(
                    &indexed
                        .into_iter()
                        .map(Option::unwrap_or_default)
                        .collect::<Vec<_>>(),
                    columns,
                ) {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    /// The direct mapping of every table, or of table `only`.
    pub(super) fn direct(
        &self,
        only: Option<&str>,
        opts: &DirectOpts,
    ) -> Result<Vec<(SqliteSource, CompiledMap)>, String> {
        if opts.template.is_some() || matches!(opts.class, Some(Some(_))) {
            return Err(format!(
                "{}: --template and --class <iri> are for CSV files, use a mapping for an SQLite file",
                self.path
            ));
        }
        let tables: Vec<&Relation> = match only {
            Some(name) => {
                self.table(name)?;
                self.relation(name).into_iter().collect()
            }
            None => self
                .relations
                .iter()
                .filter(|r| r.kind == "table")
                .collect(),
        };
        if tables.is_empty() {
            return Err(format!("{} has no tables", self.path));
        }
        if only.is_none() {
            for r in self.relations.iter().filter(|r| r.kind == "virtual") {
                eprintln!(
                    "warning: {}: virtual table {:?} is left out, use a mapping to read it",
                    self.path, r.name
                );
            }
        }
        tables
            .into_iter()
            .map(|t| self.direct_table(t, opts))
            .collect()
    }

    fn direct_table(
        &self,
        relation: &Relation,
        opts: &DirectOpts,
    ) -> Result<(SqliteSource, CompiledMap), String> {
        let table = &relation.name;
        let columns = self.columns(table)?;
        let mut source = self.table(table)?;
        let subject = self.row_term(table, &opts.base, &mut source)?;
        let kind = if opts.infer {
            TermKind::LitNatural
        } else {
            TermKind::LitPlain
        };
        let iri = |rest: String| {
            let iri = format!("{}{}{rest}", opts.base, iri_safe(table));
            check_iri(&iri).map(|()| iri)
        };
        let pom = |predicate: String, object: TermSpec| CompiledPom {
            predicates: vec![constant_spec(GenTerm::Iri(predicate))],
            objects: vec![ObjectSpec::Term(object)],
            graphs: Vec::new(),
        };
        let mut poms = Vec::new();
        for column in &columns {
            let value = ValueSpec::Column(
                source.select(format!("t.{}", quoted(&column.name)), column.declared),
            );
            poms.push(pom(
                iri(format!("#{}", iri_safe(&column.name)))?,
                TermSpec {
                    value,
                    kind: kind.clone(),
                },
            ));
        }
        for key in self.foreign_keys(table)? {
            let name = key
                .columns
                .iter()
                .map(|c| iri_safe(c))
                .collect::<Vec<_>>()
                .join(";");
            match self.reference(&key, &opts.base, &mut source)? {
                Ok(object) => poms.push(pom(iri(format!("#ref-{name}"))?, object)),
                Err(why) => eprintln!(
                    "warning: {}: the foreign key {:?} of table {table:?} gives no links: {why}",
                    self.path, key.columns
                ),
            }
        }
        let classes = match opts.class {
            None => vec![format!("<{}>", iri(String::new())?)],
            Some(_) => Vec::new(),
        };
        let map = CompiledMap {
            provenance: opts.provenance.then(|| subject.clone()),
            subject,
            classes,
            poms,
            graphs: Vec::new(),
            base: Some(opts.base.clone()),
            width: source.width(),
        };
        Ok((source, map))
    }

    /// The IRI of a row of `table`, for the rows of `source`, which reads that table.
    pub(super) fn row_term(
        &self,
        table: &str,
        base: &str,
        source: &mut SqliteSource,
    ) -> Result<TermSpec, String> {
        let relation = self
            .relation(table)
            .filter(|r| r.kind == "table")
            .ok_or_else(|| {
                format!(
                    "{}: {table:?} is not a table, so its rows have no IRI of their own",
                    self.path
                )
            })?;
        let columns = self.columns(&relation.name)?;
        let key = self.row_key(relation, &columns)?;
        if columns.iter().any(|c| c.key > 0) && matches!(key, RowKey::Rowid(_)) {
            eprintln!(
                "warning: {}: the primary key of table {:?} has NULL in it, so its rows are named by their rowid",
                self.path, relation.name
            );
        }
        row_iri(&relation.name, &key, base, &mut |column, declared| {
            source.select(format!("t.{column}"), declared)
        })
    }

    /// The IRI of the row that a foreign key refers to, or why there is none. It is looked up in
    /// the other table: SQLite doesn't enforce foreign keys unless asked, and compares values
    /// by the type and collation of the other column.
    fn reference(
        &self,
        foreign: &ForeignKey,
        base: &str,
        source: &mut SqliteSource,
    ) -> Result<Result<TermSpec, String>, String> {
        let Some(relation) = self.relation(&foreign.table).filter(|r| r.kind == "table") else {
            return Ok(Err(format!("there is no table {:?}", foreign.table)));
        };
        let columns = self.columns(&relation.name)?;
        let mut primary: Vec<&Column> = columns.iter().filter(|c| c.key > 0).collect();
        primary.sort_by_key(|c| c.key);
        let primary: Vec<String> = primary.iter().map(|c| c.name.clone()).collect();
        let referenced = foreign.referenced.as_ref().unwrap_or(&primary);
        if referenced.len() != foreign.columns.len()
            || !(same_names(referenced, &primary) || self.is_unique(&relation.name, referenced)?)
        {
            return Ok(Err(format!(
                "it does not refer to a unique key of table {:?}",
                relation.name
            )));
        }
        let condition = foreign
            .columns
            .iter()
            .zip(referenced)
            .map(|(own, other)| format!("p.{} = t.{}", quoted(other), quoted(own)))
            .collect::<Vec<_>>()
            .join(" AND ");
        let key = self.row_key(relation, &columns)?;
        let from = format!("FROM {} AS p WHERE {condition}", quoted(&relation.name));
        row_iri(&relation.name, &key, base, &mut |column, declared| {
            source.select(format!("(SELECT p.{column} {from})"), declared)
        })
        .map(Ok)
    }
}

fn failure(path: &str, e: &rusqlite::Error) -> String {
    let hint = match e.sqlite_error_code() {
        Some(ErrorCode::AuthorizationForStatementDenied) => " (a query can only read from this file)",
        // Reading a file in WAL mode needs two more files next to it, which SQLite creates.
        Some(ErrorCode::ReadOnly | ErrorCode::CannotOpen) => {
            " (a file in WAL mode, or one left by a crash, has to be in a folder that can be written to)"
        }
        _ => "",
    };
    format!("{path}: {e}{hint}")
}

/// What the queries of a mapping may do. The pragmas are the ones that describe a table.
fn only_reading(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
        AuthAction::Function { function_name } if function_name != "load_extension" => {
            Authorization::Allow
        }
        AuthAction::Pragma {
            pragma_name:
                "table_list" | "table_xinfo" | "foreign_key_list" | "index_list" | "index_info"
                | "data_version",
            ..
        } => Authorization::Allow,
        _ => Authorization::Deny,
    }
}

/// Are these the same columns, in any order?
fn same_names(a: &[String], b: &[String]) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|a| b.iter().any(|b| a.eq_ignore_ascii_case(b)))
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The IRI of a row. `select` adds an SQL column to the source and gives its number.
fn row_iri(
    table: &str,
    key: &RowKey,
    base: &str,
    select: &mut dyn FnMut(&str, Declared) -> usize,
) -> Result<TermSpec, String> {
    let start = format!("{base}{}/", iri_safe(table));
    check_iri(&start)?;
    let parts = match key {
        RowKey::Columns(columns) => columns
            .iter()
            .enumerate()
            .flat_map(|(i, column)| {
                let before = if i == 0 { start.as_str() } else { ";" };
                [
                    TplPart::Text(format!("{before}{}=", iri_safe(&column.name))),
                    TplPart::Col(select(&quoted(&column.name), column.declared)),
                ]
            })
            .collect(),
        RowKey::Rowid(name) => {
            vec![
                TplPart::Text(format!("{start}row/")),
                TplPart::Col(select(name, Declared::Other)),
            ]
        }
    };
    Ok(TermSpec {
        value: ValueSpec::Template(parts),
        kind: TermKind::Iri(IriKind::Iri),
    })
}

// ---------------------------------------------------------------------------------------------
// Reading rows
// ---------------------------------------------------------------------------------------------

/// A table or query whose references are still being resolved.
pub(super) struct SqliteSource {
    database: Database,
    header: Vec<String>,
    /// The declared type of each column in the header.
    declared: Vec<Declared>,
    rows: Rows,
    /// The columns of a record: the number in the result, and the declared type.
    used: Vec<(usize, Declared)>,
}

enum Rows {
    /// A table, called `t` in the SQL expressions that are selected from it.
    Table {
        name: String,
        selected: Vec<String>,
    },
    Query(String),
}

impl SqliteSource {
    pub(super) fn resolve(&mut self, reference: &str) -> Result<usize, String> {
        let column = resolve_col(reference, &self.header)?;
        let declared = self.declared[column];
        match &self.rows {
            Rows::Table { .. } => {
                Ok(self.select(format!("t.{}", quoted(&self.header[column])), declared))
            }
            Rows::Query(_) => Ok(self.keep(column, declared)),
        }
    }

    /// Adds an expression to what is read from a table, and gives its column in the records.
    fn select(&mut self, expression: String, declared: Declared) -> usize {
        let Rows::Table { selected, .. } = &mut self.rows else {
            unreachable!("only tables have expressions")
        };
        let column = selected
            .iter()
            .position(|s| *s == expression)
            .unwrap_or_else(|| {
                selected.push(expression);
                selected.len() - 1
            });
        self.keep(column, declared)
    }

    fn keep(&mut self, column: usize, declared: Declared) -> usize {
        self.used
            .iter()
            .position(|(c, _)| *c == column)
            .unwrap_or_else(|| {
                self.used.push((column, declared));
                self.used.len() - 1
            })
    }

    pub(super) fn width(&self) -> usize {
        self.used.len()
    }

    /// The records. Reading starts with the first one that is asked for, on a thread of its own:
    /// a running query borrows the connection. Sources of one file are read one after another.
    pub(super) fn rows(self) -> RowIter {
        let mut waiting = Some(self);
        let mut reading: Option<Receiver<Batch>> = None;
        let mut batch = Vec::new().into_iter();
        Box::new(std::iter::from_fn(move || loop {
            if let Some(record) = batch.next() {
                return Some(Ok(record));
            }
            if let Some(source) = waiting.take() {
                let (sender, receiver) = sync_channel(BATCHES);
                std::thread::spawn(move || {
                    // Nobody receives any more when the import has failed for another reason.
                    let _ = sender.send(
                        match source
                            .read(&mut |records| sender.send(Batch::Records(records)).is_ok())
                        {
                            Ok(()) => Batch::End,
                            Err(e) => Batch::Failed(e),
                        },
                    );
                });
                reading = Some(receiver);
            }
            match reading.as_ref()?.recv() {
                Ok(Batch::Records(records)) => batch = records.into_iter(),
                Ok(Batch::End) => reading = None,
                Ok(Batch::Failed(e)) => {
                    reading = None;
                    return Some(Err(e));
                }
                Err(_) => {
                    reading = None;
                    return Some(Err("reading the SQLite file stopped before its end".into()));
                }
            }
        }))
    }

    /// Reads all rows and hands them to `send`, until that returns false.
    fn read(&self, send: &mut dyn FnMut(Vec<Record>) -> bool) -> Result<(), String> {
        let (sql, from) = match &self.rows {
            Rows::Query(sql) => (sql.clone(), "the query".to_owned()),
            Rows::Table { name, selected } => {
                let columns = if selected.is_empty() {
                    "1".to_owned()
                } else {
                    selected.join(", ")
                };
                (
                    format!("SELECT {columns} FROM {} AS t", quoted(name)),
                    format!("table {name:?}"),
                )
            }
        };
        let problem = |number: u64, what: String| {
            Err(format!(
                "{}, {from}, row {number}: {what}",
                self.database.path
            ))
        };
        let mut number: u64 = 0;
        self.database.with(|connection| {
            let mut statement = connection.prepare(&sql)?;
            let mut rows = statement.query([])?;
            let mut batch = Vec::new();
            let mut bytes = 0;
            loop {
                let row = match rows.next() {
                    Ok(Some(row)) => row,
                    Ok(None) => break,
                    Err(e) => return Ok(problem(number + 1, e.to_string())),
                };
                number += 1;
                let mut record = Vec::with_capacity(self.used.len());
                for (column, declared) in &self.used {
                    match natural(row.get_ref(*column)?, *declared) {
                        Ok(value) => {
                            bytes += value.as_ref().map_or(0, |v| v.text.len());
                            record.push(value.into_iter().collect());
                        }
                        Err(e) => return Ok(problem(number, e)),
                    }
                }
                batch.push(Record::Values(record));
                if batch.len() >= BATCH_RECORDS || bytes >= BATCH_BYTES {
                    bytes = 0;
                    if !send(std::mem::take(&mut batch)) {
                        return Ok(Ok(()));
                    }
                }
            }
            send(batch);
            Ok(Ok(()))
        })?
    }
}

enum Batch {
    Records(Vec<Record>),
    End,
    Failed(String),
}

// ---------------------------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------------------------

/// The declared types that say more than the stored value.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Declared {
    Boolean,
    Decimal,
    Date,
    Time,
    DateTime,
    Other,
}

impl Declared {
    fn of(declared: &str) -> Declared {
        // `DECIMAL(10,2)`, `timestamp with time zone`
        let first = declared
            .trim()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default();
        match first.to_ascii_uppercase().as_str() {
            "BOOL" | "BOOLEAN" => Declared::Boolean,
            "DEC" | "DECIMAL" | "NUMERIC" => Declared::Decimal,
            "DATE" => Declared::Date,
            "TIME" => Declared::Time,
            "DATETIME" | "TIMESTAMP" | "TIMESTAMPTZ" => Declared::DateTime,
            _ => Declared::Other,
        }
    }
}

/// The value of a cell with its natural datatype. NULL is none.
fn natural(value: ValueRef<'_>, declared: Declared) -> Result<Option<Value>, String> {
    Ok(Some(match value {
        ValueRef::Null => return Ok(None),
        ValueRef::Integer(i) => match declared {
            Declared::Boolean if i == 0 || i == 1 => {
                Value::typed((i == 1).to_string(), XSD_BOOLEAN)
            }
            Declared::Decimal => Value::typed(i.to_string(), XSD_DECIMAL),
            _ => Value::typed(i.to_string(), XSD_INTEGER),
        },
        // Written without an exponent, which `xsd:decimal` and `xsd:integer` don't allow.
        ValueRef::Real(f) if declared == Declared::Decimal && f.is_finite() => {
            Value::typed(f.to_string(), XSD_DECIMAL)
        }
        ValueRef::Real(f) => {
            let special = |text: &str| Value::typed(text.to_owned(), XSD_DOUBLE);
            if f == f64::INFINITY {
                special("INF")
            } else if f == f64::NEG_INFINITY {
                special("-INF")
            } else {
                Value {
                    text: f.to_string(),
                    typed: Some((XSD_DOUBLE, json::canonical_double(f))),
                }
            }
        }
        ValueRef::Text(bytes) => {
            let text =
                std::str::from_utf8(bytes).map_err(|_| "a text is not valid UTF-8".to_owned())?;
            let typed = match declared {
                Declared::Boolean if matches!(text, "true" | "false") => {
                    Some((text.to_owned(), XSD_BOOLEAN))
                }
                Declared::Date if is_date(text) => Some((text.to_owned(), XSD_DATE)),
                Declared::Time => time(text).map(|t| (t, XSD_TIME)),
                Declared::DateTime => date_time(text).map(|t| (t, XSD_DATE_TIME)),
                _ => None,
            };
            match typed {
                Some((text, datatype)) => Value::typed(text, datatype),
                None => Value::plain(text.to_owned()),
            }
        }
        ValueRef::Blob(bytes) => {
            use std::fmt::Write;
            let mut hex = String::with_capacity(bytes.len() * 2);
            for byte in bytes {
                let _ = write!(hex, "{byte:02X}");
            }
            Value::typed(hex, XSD_HEX_BINARY)
        }
    }))
}

/// The number that exactly `digits` digits at the start of `text` give, and what follows them.
fn number(text: &str, digits: usize) -> Option<(u32, &str)> {
    let (number, rest) = text.split_at_checked(digits)?;
    number.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
    Some((number.parse().ok()?, rest))
}

/// `2024-02-29`, and a day that exists.
fn is_date(text: &str) -> bool {
    let parts = || {
        let (year, rest) = number(text, 4)?;
        let (month, rest) = number(rest.strip_prefix('-')?, 2)?;
        let (day, rest) = number(rest.strip_prefix('-')?, 2)?;
        rest.is_empty().then_some((year, month, day))
    };
    let Some((year, month, day)) = parts() else {
        return false;
    };
    let days = match month {
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        1..=12 => 31,
        _ => 0,
    };
    (1..=days).contains(&day)
}

/// The `xsd:time` for `10:30`, `10:30:59`, `10:30:59.123` with or without a zone.
fn time(text: &str) -> Option<String> {
    let (hours, rest) = number(text, 2)?;
    let (minutes, rest) = number(rest.strip_prefix(':')?, 2)?;
    let (seconds, rest) = match rest.strip_prefix(':') {
        Some(rest) => number(rest, 2)?,
        None => (0, rest),
    };
    let (fraction, zone) = match rest.strip_prefix('.') {
        Some(after) => {
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            (digits > 0).then(|| rest.split_at(digits + 1))?
        }
        None => ("", rest),
    };
    let zone = zone.strip_prefix(' ').unwrap_or(zone);
    let zone_exists = zone.is_empty()
        || zone == "Z"
        || zone.strip_prefix(['+', '-']).is_some_and(|z| {
            number(z, 2).is_some_and(|(hours, rest)| {
                rest.strip_prefix(':')
                    .and_then(|rest| number(rest, 2))
                    .is_some_and(|(minutes, rest)| {
                        rest.is_empty()
                            && (hours < 14 && minutes < 60 || hours == 14 && minutes == 0)
                    })
            })
        });
    (hours < 24 && minutes < 60 && seconds < 60 && zone_exists)
        .then(|| format!("{hours:02}:{minutes:02}:{seconds:02}{fraction}{zone}"))
}

/// The `xsd:dateTime` for a date, a space or `T`, and a time.
fn date_time(text: &str) -> Option<String> {
    let (date, rest) = text.split_at_checked(10)?;
    let time = time(rest.strip_prefix([' ', 'T'])?)?;
    is_date(date).then(|| format!("{date}T{time}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sizes of the batches that reading column `v` of a table hands over, `stop` at most.
    fn batches(name: &str, rows: &str, stop: usize) -> Vec<usize> {
        let path = std::env::temp_dir().join(format!("sparq-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Connection::open(&path)
            .and_then(|c| c.execute_batch(&format!("CREATE TABLE t (v); INSERT INTO t {rows}")))
            .unwrap();
        let mut source = Database::open(path.to_str().unwrap())
            .and_then(|database| database.table("t"))
            .unwrap();
        source.resolve("v").unwrap();
        let mut sizes = Vec::new();
        source
            .read(&mut |records| {
                sizes.push(records.len());
                sizes.len() < stop
            })
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        sizes
    }

    #[test]
    fn batches_are_limited_in_records_and_bytes() {
        let count = "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n LIMIT 1100) SELECT i FROM n";
        assert_eq!(batches("records", count, 9), [512, 512, 76]);
        assert_eq!(batches("stop", count, 1), [512]);
        let long = "(hex(zeroblob(300000)))";
        assert_eq!(
            batches("bytes", &format!("VALUES {long}, {long}, {long}, (1)"), 9),
            [2, 2]
        );
    }

    #[test]
    fn errors_with_a_hint() {
        let message = |code| {
            let error = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
            failure("x.db", &error)
        };
        for code in [
            rusqlite::ffi::SQLITE_READONLY,
            rusqlite::ffi::SQLITE_CANTOPEN,
        ] {
            assert!(message(code).contains("WAL mode"), "{}", message(code));
        }
        assert!(message(rusqlite::ffi::SQLITE_AUTH).contains("can only read"));
        assert!(!message(rusqlite::ffi::SQLITE_CORRUPT).contains('('));
    }

    #[test]
    fn dates_that_exist() {
        for text in ["2024-02-29", "2000-02-29", "2023-12-31", "0001-04-30"] {
            assert!(is_date(text), "{text}");
        }
        for text in [
            "2023-02-29",
            "1900-02-29",
            "2023-04-31",
            "2023-01-32",
            "2023-00-01",
            "2023-13-01",
            "2023-01-00",
            "2023-1-01",
            "2023-01-01 ",
            "2023/01/01",
            "20230101",
            "+023-01-01",
            "",
            "2023",
            "é023-01-01",
        ] {
            assert!(!is_date(text), "{text}");
        }
    }

    #[test]
    fn times_in_the_form_of_xsd() {
        for (text, expected) in [
            ("00:00", "00:00:00"),
            ("23:59:59", "23:59:59"),
            ("10:30:01.050", "10:30:01.050"),
            ("10:30Z", "10:30:00Z"),
            ("10:30:01 +02:00", "10:30:01+02:00"),
            ("10:30:01.5-14:00", "10:30:01.5-14:00"),
            ("10:30:01+13:59", "10:30:01+13:59"),
        ] {
            assert_eq!(time(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            "24:00",
            "10:60",
            "10:30:60",
            "10:30:",
            "10:30:01.",
            "10:30:01.x",
            "1:30",
            "10.30",
            "10:30+2:00",
            "10:30+02",
            "10:30+14:01",
            "10:30+15:00",
            "10:30+10:60",
            "10:30+02:00x",
            "10:30 CET",
            "",
        ] {
            assert_eq!(time(text), None, "{text}");
        }
        assert_eq!(
            date_time("2024-02-29T10:30").as_deref(),
            Some("2024-02-29T10:30:00")
        );
        for text in [
            "2023-02-29 10:30",
            "2024-02-29",
            "2024-02-29  10:30",
            "2024-02-29x10:30",
            "2024-02-2é 10:30",
        ] {
            assert_eq!(date_time(text), None, "{text}");
        }
    }

    #[test]
    fn declared_types() {
        for (text, expected) in [
            ("BOOLEAN", Declared::Boolean),
            (" bool", Declared::Boolean),
            ("Decimal(10,2)", Declared::Decimal),
            ("NUMERIC", Declared::Decimal),
            ("dec (3)", Declared::Decimal),
            ("date", Declared::Date),
            ("TIME", Declared::Time),
            ("DateTime", Declared::DateTime),
            ("timestamp with time zone", Declared::DateTime),
            ("timestamptz(3)", Declared::DateTime),
            ("INTEGER", Declared::Other),
            ("DATES", Declared::Other),
            ("", Declared::Other),
        ] {
            assert_eq!(Declared::of(text), expected, "{text}");
        }
    }
}
