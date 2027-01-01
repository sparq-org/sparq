//! Stands in for the join sinks without the feature `stream-joins`. No value of these types
//! can exist, so the compiler removes every branch that would send a block.

use super::*;
use std::convert::Infallible;
use std::marker::PhantomData;

pub(super) enum Join {
    Hash,
    Merge,
    Bind,
}

pub(super) struct Sink<'s>(Infallible, PhantomData<&'s ()>);

impl<'s> Sink<'s> {
    pub(super) fn new(
        _pattern: &'s GraphPattern,
        _flush: usize,
        _emit: &'s mut dyn FnMut(String) -> ControlFlow<()>,
        _part: Option<&'s mut answer_part::Part>,
    ) -> Option<Self> {
        None
    }

    pub(super) fn large_limit(&self) -> bool {
        match self.0 {}
    }

    pub(super) fn input(
        &mut self,
        _graph: &Graph,
        _local: &mut LocalVocab,
        _inner: &GraphPattern,
        _capped: bool,
    ) -> Result<Bindings, String> {
        match self.0 {}
    }

    pub(super) fn started(&self) -> bool {
        match self.0 {}
    }

    pub(super) fn close(
        self,
        _error: Option<String>,
        _close: &mut dyn FnMut(&crate::AnswerPart) -> String,
    ) -> Result<crate::AnswerPart, String> {
        match self.0 {}
    }

    pub(super) fn finish(self) -> Result<(), String> {
        match self.0 {}
    }
}

pub(super) struct JoinSink<'a, 's>(Infallible, PhantomData<(&'a (), &'s ())>);

impl<'a, 's> JoinSink<'a, 's> {
    pub(super) fn new(
        sink: &'a mut Sink<'s>,
        _graph: &'a Graph,
        _local: &'a LocalVocab<'a>,
        _patterns: &'a [TriplePattern],
        _residual: &'a [Expression],
    ) -> Self {
        match sink.0 {}
    }

    pub(super) fn streamed(&self) -> bool {
        match self.0 {}
    }

    pub(super) fn stopped(&self) -> bool {
        match self.0 {}
    }

    pub(super) fn admits(&self, _left: usize, _right: usize) -> bool {
        match self.0 {}
    }

    pub(super) fn admits_estimate(&self, _size: usize) -> bool {
        match self.0 {}
    }

    pub(super) fn begin<'b>(&'b mut self, _kind: Join, _vars: &[Variable]) -> Blocks<'b, 's> {
        match self.0 {}
    }
}

pub(super) struct Blocks<'a, 's>(Infallible, PhantomData<(&'a (), &'s ())>);

impl Blocks<'_, '_> {
    pub(super) fn full(&mut self, _rows: &mut Vec<Row>) -> bool {
        match self.0 {}
    }

    pub(super) fn room(&self, _used: usize) -> usize {
        match self.0 {}
    }

    pub(super) fn probe<T: Copy + Send>(
        &mut self,
        _rows: &[Row],
        _find: impl Fn(&[Row], usize, &mut Vec<(usize, T)>) + Sync,
        _join: impl FnMut(&mut Self, &Row, T) -> bool,
    ) {
        match self.0 {}
    }

    pub(super) fn flush(&mut self, _rows: &mut Vec<Row>) -> bool {
        match self.0 {}
    }
}
