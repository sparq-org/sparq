//! What stands in for `sqlite.rs` in a build without the feature `tabular-sqlite`: a database
//! that can't be opened, so nothing below `open` ever runs.

use super::{CompiledMap, DirectOpts, RowIter, TermSpec};

#[derive(Clone)]
pub(super) enum Database {}

impl Database {
    pub(super) fn open(path: &str) -> Result<Database, String> {
        Err(format!(
            "{path} is an SQLite file, which needs a build with --features tabular-sqlite"
        ))
    }

    pub(super) fn has(&self, _: &str) -> bool {
        match *self {}
    }

    pub(super) fn names(&self) -> Vec<&str> {
        match *self {}
    }

    pub(super) fn table(&self, _: &str) -> Result<SqliteSource, String> {
        match *self {}
    }

    pub(super) fn query(&self, _: &str) -> Result<SqliteSource, String> {
        match *self {}
    }

    pub(super) fn direct(
        &self,
        _: Option<&str>,
        _: &DirectOpts,
    ) -> Result<Vec<(SqliteSource, CompiledMap)>, String> {
        match *self {}
    }

    pub(super) fn row_term(
        &self,
        _: &str,
        _: &str,
        _: &mut SqliteSource,
    ) -> Result<TermSpec, String> {
        match *self {}
    }
}

pub(super) enum SqliteSource {}

impl SqliteSource {
    pub(super) fn resolve(&mut self, _: &str) -> Result<usize, String> {
        match *self {}
    }

    pub(super) fn width(&self) -> usize {
        match *self {}
    }

    pub(super) fn rows(self) -> RowIter {
        match self {}
    }
}
