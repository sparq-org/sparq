//! The tokens of an N3 document, as the lexer of N3.js finds them: the same tokens at the same
//! places, the same errors, and the same decisions at the end of a chunk of a stream.

use crate::chars::{
    class, code_point, is_delimiter, is_space, name_length, utf16_length, DELIMITER, END,
    ESCAPABLE, LOCAL, LOCAL_START, NAME, NOT_IN_IRI, PREFIX_START,
};

/// The type of a token. JavaScript knows the types by these numbers, see `src/lexer.ts`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Type {
    None,
    Eof,
    Iri,
    /// An IRI after ^^.
    Datatype,
    Prefixed,
    /// A prefixed name after ^^.
    Shorthand,
    Blank,
    Variable,
    Literal,
    Language,
    Direction,
    Abbreviation,
    Inverse,
    InversePredicate,
    Has,
    Is,
    Of,
    Id,
    PrefixName,
    AtPrefix,
    AtBase,
    AtVersion,
    AtForSome,
    AtForAll,
    /// Any other word after an @; the text has its name.
    AtWord,
    Prefix,
    Base,
    Version,
    Graph,
    /// A registered directive; the text has its name.
    Directive,
    Open,
    Close,
    ListOpen,
    ListClose,
    NodeOpen,
    NodeClose,
    Dot,
    Comma,
    Semicolon,
    Path,
    Caret,
    Tilde,
    TermOpen,
    TermClose,
    TripleOpen,
    TripleClose,
    AnnotationOpen,
    AnnotationClose,
    Comment,
    /// Not a token: the `^^` that announces a type.
    Carets,
    /// Not a token: the string of a version declaration.
    VersionText,
}

const NAMES: [&str; 49] = [
    "",
    "eof",
    "IRI",
    "typeIRI",
    "prefixed",
    "type",
    "blank",
    "var",
    "literal",
    "langcode",
    "dircode",
    "abbreviation",
    "inverse",
    "inversePredicate",
    "has",
    "is",
    "of",
    "id",
    "prefix",
    "@prefix",
    "@base",
    "@version",
    "@forSome",
    "@forAll",
    "",
    "PREFIX",
    "BASE",
    "VERSION",
    "GRAPH",
    "",
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    ".",
    ",",
    ";",
    "!",
    "^",
    "~",
    "<<(",
    ")>>",
    "<<",
    ">>",
    "{|",
    "|}",
    "comment",
];

impl Type {
    pub(crate) fn name(self) -> &'static str {
        NAMES.get(self as usize).copied().unwrap_or("")
    }

    /// All names in the order of the numbers. Those without a name of their own are empty.
    pub(crate) fn names() -> String {
        NAMES.join(" ")
    }

    pub(crate) fn from_number(number: u8) -> Self {
        use Type::*;
        const ALL: [Type; 49] = [
            None,
            Eof,
            Iri,
            Datatype,
            Prefixed,
            Shorthand,
            Blank,
            Variable,
            Literal,
            Language,
            Direction,
            Abbreviation,
            Inverse,
            InversePredicate,
            Has,
            Is,
            Of,
            Id,
            PrefixName,
            AtPrefix,
            AtBase,
            AtVersion,
            AtForSome,
            AtForAll,
            AtWord,
            Prefix,
            Base,
            Version,
            Graph,
            Directive,
            Open,
            Close,
            ListOpen,
            ListClose,
            NodeOpen,
            NodeClose,
            Dot,
            Comma,
            Semicolon,
            Path,
            Caret,
            Tilde,
            TermOpen,
            TermClose,
            TripleOpen,
            TripleClose,
            AnnotationOpen,
            AnnotationClose,
            Comment,
        ];
        ALL.get(number as usize).copied().unwrap_or(None)
    }
}

/// The datatype of a number or boolean that is written without quotes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub(crate) enum Plain {
    #[default]
    None,
    Integer,
    Decimal,
    Double,
    Boolean,
}

impl Plain {
    pub(crate) fn datatype(self) -> &'static [u8] {
        match self {
            Plain::None => b"",
            Plain::Integer => b"http://www.w3.org/2001/XMLSchema#integer",
            Plain::Decimal => b"http://www.w3.org/2001/XMLSchema#decimal",
            Plain::Double => b"http://www.w3.org/2001/XMLSchema#double",
            Plain::Boolean => b"http://www.w3.org/2001/XMLSchema#boolean",
        }
    }
}

/// A piece of the input, or of the buffer for text that had escape sequences.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Span {
    unescaped: bool,
    start: usize,
    end: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Token {
    pub(crate) ty: Type,
    value: Span,
    prefix: Span,
    pub(crate) plain: Plain,
    pub(crate) triple_quoted: bool,
    pub(crate) line: u32,
    /// Where the token starts and ends, without the white space after it.
    start: usize,
    end: usize,
    /// The start of the token's line, or a later place in it with its column.
    column: Column,
    /// Of a string over several lines: its last line and the column at its end.
    pub(crate) last: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Column {
    at: usize,
    is: usize,
}

impl Column {
    fn of(self, input: &[u8], at: usize) -> usize {
        self.is + utf16_length(&input[self.at..at])
    }

    fn cut(&mut self, input: &[u8], length: usize) {
        if self.at < length {
            self.is = self.of(input, length);
            self.at = 0;
        } else {
            self.at -= length;
        }
    }
}

/// A token as the grammar reads it.
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    pub(crate) ty: Type,
    pub(crate) value: &'a [u8],
    pub(crate) prefix: &'a [u8],
    pub(crate) plain: Plain,
    pub(crate) triple_quoted: bool,
}

impl View<'_> {
    pub(crate) fn owned(&self) -> (Vec<u8>, Vec<u8>) {
        (self.value.to_vec(), self.prefix.to_vec())
    }

    pub(crate) fn name(&self) -> &[u8] {
        match self.ty {
            Type::AtWord | Type::Directive => self.value,
            ty => ty.name().as_bytes(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    Token,
    /// The rest of the input is too short to decide.
    Wait,
    /// No token starts here.
    Fail,
}

#[derive(Clone, Default)]
pub(crate) struct Options {
    pub(crate) line_mode: bool,
    pub(crate) n3: bool,
    pub(crate) implied_by: bool,
    pub(crate) comments: bool,
    pub(crate) directives: Vec<Vec<u8>>,
}

pub(crate) struct Lexer {
    /// The input that is still needed is `buffer[..filled]`.
    buffer: Vec<u8>,
    filled: usize,
    at: usize,
    pub(crate) finished: bool,
    unescaped: Vec<u8>,
    pub(crate) options: Options,
    pub(crate) line: u32,
    column: Column,
    marker: Type,
    /// Where to look on for the end of a long string, from its start.
    closing_from: usize,
    /// How much input a long unfinished token waits for, so that not every chunk reads it again.
    retry: usize,
    started: bool,
    pub(crate) token: Token,
    pub(crate) previous: Option<Token>,
    /// The previous token's text if it had escape sequences.
    previous_text: Vec<u8>,
}

impl Lexer {
    pub(crate) fn new() -> Self {
        Lexer {
            buffer: Vec::new(),
            filled: 0,
            at: 0,
            finished: false,
            unescaped: Vec::new(),
            options: Options::default(),
            line: 1,
            column: Column::default(),
            marker: Type::None,
            closing_from: 0,
            retry: 0,
            started: false,
            token: Self::token_at(Type::None, 0, 0, 1, Column::default()),
            previous: None,
            previous_text: Vec::new(),
        }
    }

    pub(crate) fn reset(&mut self, options: Options) {
        // One very large document must not keep its memory for all later ones.
        self.buffer.truncate(1 << 20);
        self.buffer.shrink_to(1 << 20);
        self.filled = 0;
        self.at = 0;
        self.finished = false;
        self.options = options;
        self.line = 1;
        self.column = Column::default();
        self.marker = Type::None;
        self.closing_from = 0;
        self.retry = 0;
        self.started = false;
        self.previous = None;
        self.token.ty = Type::None;
    }

    fn token_at(ty: Type, start: usize, end: usize, line: u32, column: Column) -> Token {
        Token {
            ty,
            value: Span::default(),
            prefix: Span::default(),
            plain: Plain::None,
            triple_quoted: false,
            line,
            start,
            end,
            column,
            last: None,
        }
    }

    /// Room for `length` more bytes of input. Drops the input that is no longer needed.
    pub(crate) fn room(&mut self, length: usize) -> &mut [u8] {
        // The previous token is part of the context of an error.
        let keep = self
            .previous
            .map_or(self.at, |token| token.start.min(self.at));
        if keep > 0 {
            self.column.cut(&self.buffer, keep);
            if let Some(token) = &mut self.previous {
                token.column.cut(&self.buffer, keep);
                token.start -= keep;
                token.end -= keep;
                for span in [&mut token.value, &mut token.prefix] {
                    if !span.unescaped {
                        span.start = span.start.saturating_sub(keep);
                        span.end = span.end.saturating_sub(keep);
                    }
                }
            }
            self.buffer.copy_within(keep..self.filled, 0);
            self.filled -= keep;
            self.at -= keep;
        }
        let needed = self.filled + length;
        if self.buffer.len() < needed {
            self.buffer.resize(needed.max(self.buffer.len() * 2), 0);
        }
        &mut self.buffer[self.filled..needed]
    }

    /// Takes the bytes that were written to the room as input.
    pub(crate) fn feed(&mut self, length: usize, finished: bool) {
        self.filled += length;
        self.finished = finished;
        if !self.started && self.filled > 0 {
            self.started = true;
            if self.input().starts_with(b"\xef\xbb\xbf") {
                self.at = 3;
            }
        }
    }

    fn input(&self) -> &[u8] {
        &self.buffer[..self.filled]
    }

    fn text(&self, span: Span) -> &[u8] {
        if span.unescaped {
            &self.unescaped[span.start..span.end]
        } else {
            &self.buffer[span.start..span.end]
        }
    }

    pub(crate) fn view(&self) -> View<'_> {
        let token = &self.token;
        View {
            ty: token.ty,
            value: self.text(token.value),
            prefix: match token.plain {
                Plain::None => self.text(token.prefix),
                plain => plain.datatype(),
            },
            plain: token.plain,
            triple_quoted: token.triple_quoted,
        }
    }

    pub(crate) fn previous_view(&self) -> Option<View<'_>> {
        let token = self.previous.as_ref()?;
        Some(View {
            ty: token.ty,
            value: if token.value.unescaped {
                &self.previous_text
            } else {
                self.text(token.value)
            },
            prefix: match token.plain {
                Plain::None => self.text(token.prefix),
                plain => plain.datatype(),
            },
            plain: token.plain,
            triple_quoted: token.triple_quoted,
        })
    }

    /// The columns of a token, in UTF-16 code units.
    pub(crate) fn columns(&self, token: &Token) -> (u32, u32) {
        let start = token.column.of(&self.buffer, token.start);
        let end = match token.last {
            Some((_, end)) => end as usize,
            None => start + utf16_length(&self.buffer[token.start..token.end]),
        };
        (start as u32, end as u32)
    }

    /// Counts the next columns from the end of the token, which is in column `end`.
    pub(crate) fn pass(&mut self, end: u32) {
        // After a comment, the lexer is in the next line already.
        if self.token.line == self.line || self.token.last.is_some() {
            self.column = Column {
                at: self.token.end,
                is: end as usize,
            };
        }
    }

    /// What an error message calls the place where no token starts.
    pub(crate) fn unexpected(&self) -> &[u8] {
        let input = self.input();
        let mut end = self.at;
        loop {
            let (c, length) = code_point(input, end);
            if c == END || is_space(c) {
                return &input[self.at..end];
            }
            end += length;
        }
    }

    fn byte(&self, at: usize) -> Option<u8> {
        if at < self.filled {
            Some(self.buffer[at])
        } else {
            None
        }
    }

    /// Finds the next token.
    pub(crate) fn next(&mut self) -> Step {
        if !self.finished && self.filled - self.at < self.retry {
            return Step::Wait;
        }
        let step = self.find();
        let left = self.filled - self.at;
        self.retry = if step == Step::Wait && left > 1024 {
            2 * left
        } else {
            0
        };
        step
    }

    fn find(&mut self) -> Step {
        if !matches!(self.token.ty, Type::None | Type::Eof | Type::Comment) {
            self.previous = Some(self.token);
            if self.token.value.unescaped {
                self.previous_text.clear();
                self.previous_text.extend_from_slice(
                    &self.unescaped[self.token.value.start..self.token.value.end],
                );
            }
        }
        self.token = Self::token_at(Type::None, self.at, self.at, self.line, self.column);
        loop {
            if let Some(step) = self.skip_separators() {
                return step;
            }
            let at = self.at;
            if at >= self.filled {
                if !self.finished {
                    return Step::Wait;
                }
                // A datatype marker needs a type.
                if self.marker == Type::Carets {
                    return Step::Fail;
                }
                self.token = Self::token_at(Type::Eof, at, at, self.line, self.column);
                return Step::Token;
            }
            let mut typed = false;
            if self.buffer[at] == b'^' && self.buffer[..self.filled][at..].starts_with(b"^^") {
                // Another marker cannot follow a marker.
                if self.marker == Type::Carets {
                    return Step::Fail;
                }
                if self.has_three(at) {
                    self.marker = Type::Carets;
                    self.at += 2;
                    // White space and comments may come between the marker and the type.
                    if matches!(self.buffer[self.at], b' ' | b'\t' | b'\n' | b'\r' | b'#') {
                        continue;
                    }
                    typed = true;
                }
            } else if self.buffer[at] == b'^' && self.marker == Type::Carets {
                return Step::Fail;
            }
            return self.token(typed);
        }
    }

    /// Whether there are three more characters, as JavaScript counts them.
    fn has_three(&self, at: usize) -> bool {
        utf16_length(&self.buffer[at..self.filled.min(at + 5)]) >= 3
    }

    /// Goes to the next character that is no white space and no comment.
    fn skip_separators(&mut self) -> Option<Step> {
        loop {
            let mut at = self.at;
            while at < self.filled && matches!(self.buffer[at], b' ' | b'\t') {
                at += 1;
            }
            match self.byte(at) {
                Some(b'#') => {
                    let line_end = self.buffer[at..self.filled]
                        .iter()
                        .position(|b| matches!(b, b'\n' | b'\r'))
                        .map(|length| at + length);
                    let Some(end) = line_end else {
                        // Without a line end, the comment can go on in the next chunk.
                        self.at = at;
                        if !self.finished {
                            return Some(Step::Wait);
                        }
                        if self.options.comments {
                            self.comment(at, self.filled);
                            self.at = self.filled;
                            return Some(Step::Token);
                        }
                        self.at = self.filled;
                        return None;
                    };
                    let next = self.after_line_end(end)?;
                    if next == usize::MAX {
                        return Some(Step::Wait);
                    }
                    let comments = self.options.comments;
                    if comments {
                        self.comment(at, end);
                    }
                    self.new_line(next);
                    if comments {
                        return Some(Step::Token);
                    }
                }
                Some(b'\n' | b'\r') => {
                    let next = self.after_line_end(at)?;
                    if next == usize::MAX {
                        return Some(Step::Wait);
                    }
                    self.new_line(next);
                }
                _ => {
                    self.at = at;
                    return None;
                }
            }
        }
    }

    /// The place after the line end at `at`, or `usize::MAX` if a line feed may still follow.
    #[allow(clippy::unnecessary_wraps)]
    fn after_line_end(&self, at: usize) -> Option<usize> {
        Some(if self.buffer[at] == b'\n' {
            at + 1
        } else if self.byte(at + 1) == Some(b'\n') {
            at + 2
        } else if at + 1 == self.filled && !self.finished {
            usize::MAX
        } else {
            at + 1
        })
    }

    fn new_line(&mut self, at: usize) {
        self.at = at;
        self.line += 1;
        self.column = Column { at, is: 0 };
    }

    fn comment(&mut self, start: usize, end: usize) {
        self.token = Self::token_at(Type::Comment, start, end, self.line, self.column);
        self.token.value = Span {
            unescaped: false,
            start: start + 1,
            end,
        };
    }

    /// Finds the token at the current place, which is no separator. `typed` says that the marker
    /// of a type comes right before it.
    fn token(&mut self, typed: bool) -> Step {
        let at = self.at;
        let left = self.filled - at;
        let line = self.line;
        let first = self.buffer[at];
        let second = self.byte(at + 1);
        let third = self.byte(at + 2);
        let Options { line_mode, n3, .. } = self.options;
        let mut token = Self::token_at(Type::None, at, at, line, self.column);
        self.unescaped.clear();
        let mut undecided = false;
        // A token of `length` bytes without a value.
        let mut plain = |ty: Type, length: usize| {
            token.ty = ty;
            token.end = at + length;
        };
        match first {
            // Right after the marker of a type comes the name of the type.
            _ if typed && first != b'<' => undecided = true,
            b'<' => match self.iri(at) {
                Ok(Some((value, end))) => {
                    token.ty = Type::Iri;
                    token.value = value;
                    token.end = end;
                }
                Ok(None) => {
                    if second == Some(b'<') && third == Some(b'(') {
                        plain(Type::TermOpen, 3);
                    } else if !line_mode
                        && left > (if self.finished { 1 } else { 2 })
                        && second == Some(b'<')
                    {
                        plain(Type::TripleOpen, 2);
                    } else if n3 && second == Some(b'=') {
                        let ty = if self.options.implied_by {
                            Type::Abbreviation
                        } else {
                            Type::Inverse
                        };
                        plain(ty, 2);
                        token.value =
                            self.constant(if self.options.implied_by { b"<" } else { b">" });
                    } else if n3 && second == Some(b'-') {
                        plain(Type::InversePredicate, 2);
                    }
                }
                Err(()) => return Step::Fail,
            },
            b'>' => {
                if second == Some(b'>') {
                    plain(Type::TripleClose, 2);
                }
            }
            b'_' => {
                if let Some(end) = self.blank(at) {
                    plain(Type::Blank, end - at);
                    token.prefix = Self::span(at, at + 1);
                    token.value = Self::span(at + 2, end);
                }
            }
            b'"' | b'\'' if first == b'"' || !line_mode => {
                let mut end = at + 1;
                while end < self.filled
                    && self.buffer[end] != first
                    && !matches!(self.buffer[end], b'\\' | b'\r' | b'\n')
                {
                    end += 1;
                }
                if self.byte(end) == Some(first) && self.byte(end + 1).is_some_and(|b| b != first) {
                    plain(Type::Literal, end + 1 - at);
                    token.value = Self::span(at + 1, end);
                } else if !self.long_literal(&mut token) {
                    return Step::Fail;
                }
                if token.ty != Type::None {
                    self.closing_from = 0;
                }
            }
            b'?' if n3 => {
                if let Some(end) = self.variable(at) {
                    plain(Type::Variable, end - at);
                    token.value = Self::span(at, end);
                }
            }
            b'@' => {
                let language = if self.marker == Type::Literal {
                    self.language(at)
                } else {
                    None
                };
                match language {
                    Some(end) if &self.buffer[at + 1..end] != b"version" => {
                        // Another subtag may still arrive in a later chunk.
                        if self.finished
                            || self.byte(end) != Some(b'-')
                            || self.byte(end + 1) == Some(b'-')
                        {
                            plain(Type::Language, end - at);
                            token.value = Self::span(at + 1, end);
                        }
                    }
                    _ if !line_mode => {
                        if let Some(end) = self.word_end(at + 1, b"#<:\"'.") {
                            let ty = match &self.buffer[at..end] {
                                b"@prefix" => Type::AtPrefix,
                                b"@base" => Type::AtBase,
                                b"@version" => Type::AtVersion,
                                b"@forSome" => Type::AtForSome,
                                b"@forAll" => Type::AtForAll,
                                _ => Type::AtWord,
                            };
                            plain(ty, end - at);
                            if ty == Type::AtWord {
                                token.value = Self::span(at, end);
                            }
                        }
                    }
                    _ => {}
                }
            }
            b'.' if (match second {
                None => self.finished,
                Some(b) => !b.is_ascii_digit(),
            }) =>
            {
                plain(Type::Dot, 1);
            }
            b'.' | b'0'..=b'9' | b'+' | b'-' => {
                if second == Some(b'-') {
                    if self.marker == Type::Language
                        && matches!(
                            &self.buffer[at..self.filled.min(at + 5)],
                            b"--ltr" | b"--rtl"
                        )
                    {
                        plain(Type::Direction, 5);
                        token.value = Self::span(at + 2, at + 5);
                    }
                } else if !line_mode {
                    if let Some((end, datatype)) = self.number(at) {
                        plain(Type::Literal, end - at);
                        token.value = Self::span(at, end);
                        token.plain = datatype;
                    }
                }
            }
            b'B' | b'b' | b'p' | b'P' | b'G' | b'g' | b'V' | b'v' => match self.keyword(at) {
                Some((ty, length)) => plain(ty, length),
                None => undecided = true,
            },
            b'f' | b't' => {
                let word: &[u8] = if first == b't' { b"true" } else { b"false" };
                if !line_mode && self.word(at, word, |c| c == u32::from(b'.') || is_delimiter(c)) {
                    plain(Type::Literal, word.len());
                    token.value = Self::span(at, at + word.len());
                    token.plain = Plain::Boolean;
                } else {
                    undecided = true;
                }
            }
            b'a' => {
                let ends = |c| !matches!(c, 0x2c | 0x3b | 0x21 | 0x5e) && is_delimiter(c);
                if !line_mode && self.word(at, b"a", ends) {
                    plain(Type::Abbreviation, 1);
                    token.value = Self::span(at, at + 1);
                } else {
                    undecided = true;
                }
            }
            b'h' | b'o' | b'i' => {
                let before_iri = |c| c == u32::from(b'#') || c == u32::from(b'<') || is_space(c);
                if n3 && self.word(at, b"id", before_iri) {
                    plain(Type::Id, 2);
                } else if let Some((ty, length)) = if n3 { self.verb(at) } else { None } {
                    plain(ty, length);
                } else {
                    undecided = true;
                }
            }
            b'=' => {
                if n3 && left > 1 {
                    let implies = second == Some(b'>');
                    plain(Type::Abbreviation, if implies { 2 } else { 1 });
                    token.value = if implies {
                        Self::span(at + 1, at + 2)
                    } else {
                        Self::span(at, at + 1)
                    };
                }
            }
            b')' | b'!' if first == b')' || n3 => {
                let may_go_on = !self.finished && (left == 1 || left == 2 && second == Some(b'>'));
                if may_go_on {
                    // It can still become the end of a triple term.
                } else if second == Some(b'>') && third == Some(b'>') {
                    plain(Type::TermClose, 3);
                } else if !line_mode {
                    let ty = if first == b')' {
                        Type::ListClose
                    } else {
                        Type::Path
                    };
                    plain(ty, 1);
                }
            }
            b',' if !line_mode => plain(Type::Comma, 1),
            b';' if !line_mode => plain(Type::Semicolon, 1),
            b'[' if !line_mode => plain(Type::NodeOpen, 1),
            b']' if !line_mode => plain(Type::NodeClose, 1),
            b'(' if !line_mode => plain(Type::ListOpen, 1),
            b'}' if !line_mode => plain(Type::Close, 1),
            b'~' if !line_mode => plain(Type::Tilde, 1),
            b'{' => {
                if !line_mode && left >= 2 {
                    if second == Some(b'|') {
                        plain(Type::AnnotationOpen, 2);
                    } else {
                        plain(Type::Open, 1);
                    }
                }
            }
            b'|' => {
                if second == Some(b'}') {
                    plain(Type::AnnotationClose, 2);
                }
            }
            b'^' => {
                if n3 && self.has_three(at) {
                    plain(Type::Caret, 1);
                }
            }
            b'\'' | b'?' | b'!' | b',' | b';' | b'[' | b']' | b'(' | b'}' | b'~' => {}
            _ => undecided = true,
        }
        if undecided && !self.name(at, &mut token) {
            return Step::Fail;
        }
        if self.marker == Type::Carets {
            token.ty = match token.ty {
                Type::Prefixed => Type::Shorthand,
                Type::Iri => Type::Datatype,
                _ => Type::None,
            };
        }

        if token.ty == Type::None {
            let rest = &self.buffer[at..self.filled];
            // Only a long string can go on after the end of a line.
            let hopeless = self.finished
                || !rest.starts_with(b"'''")
                    && !rest.starts_with(b"\"\"\"")
                    && rest.iter().any(|b| matches!(b, b'\n' | b'\r'));
            return if hopeless { Step::Fail } else { Step::Wait };
        }
        self.marker = if token.ty == Type::Literal
            && matches!(self.marker, Type::Version | Type::AtVersion)
        {
            Type::VersionText
        } else {
            token.ty
        };
        self.at = token.end;
        if let Some((_, column)) = token.last {
            self.column = Column {
                at: token.end,
                is: column as usize,
            };
        }
        self.token = token;
        Step::Token
    }

    fn span(start: usize, end: usize) -> Span {
        Span {
            unescaped: false,
            start,
            end,
        }
    }

    fn constant(&mut self, text: &[u8]) -> Span {
        let start = self.unescaped.len();
        self.unescaped.extend_from_slice(text);
        Span {
            unescaped: true,
            start,
            end: self.unescaped.len(),
        }
    }

    /// Tokens that start with a letter: prefixes, registered directives and prefixed names.
    fn name(&mut self, at: usize, token: &mut Token) -> bool {
        if matches!(self.marker, Type::AtPrefix | Type::Prefix) {
            let end = self.prefix_end(at);
            if self.byte(end) == Some(b':') {
                let (next, _) = code_point(self.input(), end + 1);
                if next == u32::from(b'#') || next == u32::from(b'<') || is_space(next) {
                    token.ty = Type::PrefixName;
                    token.value = Self::span(at, end);
                    token.end = end + 1;
                    return true;
                }
            }
        }
        if let Some(length) = self.directive(at) {
            let upper = self.buffer[at..at + length].to_ascii_uppercase();
            token.ty = Type::Directive;
            token.value = self.constant(&upper);
            token.end = at + length;
        } else if !self.options.line_mode {
            if let Some((colon, end, escaped)) = self.prefixed_name(at, self.finished) {
                token.ty = Type::Prefixed;
                token.prefix = Self::span(at, colon);
                token.end = end;
                token.value = if escaped {
                    match self.unescape(colon + 1, end, false) {
                        Some(value) => value,
                        None => return false,
                    }
                } else {
                    Self::span(colon + 1, end)
                };
            }
        }
        true
    }

    /// The IRI at `at`: its text, and the place after it. An error is an IRI that cannot be one.
    fn iri(&mut self, at: usize) -> Result<Option<(Span, usize)>, ()> {
        let mut end = at + 1;
        while end < self.filled && class(self.buffer[end]) & NOT_IN_IRI == 0 {
            end += 1;
        }
        if self.byte(end) == Some(b'>') {
            return Ok(Some((Self::span(at + 1, end), end + 1)));
        }
        // Escape sequences are allowed, but not for characters that an IRI cannot contain.
        loop {
            match self.byte(end) {
                None | Some(b' ' | b'<' | b'{' | b'}') => return Ok(None),
                Some(b'\\') if !matches!(self.byte(end + 1), Some(b'u' | b'U')) => return Ok(None),
                Some(b'\\') => end += 2,
                Some(b'>') => break,
                Some(_) => end += 1,
            }
        }
        if end == at + 1 {
            return Ok(None);
        }
        let value = self.unescape(at + 1, end, true).ok_or(())?;
        if self.text(value).iter().any(|&b| class(b) & NOT_IN_IRI != 0) {
            return Err(());
        }
        Ok(Some((value, end + 1)))
    }

    /// Replaces the escape sequences of strings, or those of local names.
    fn unescape(&mut self, start: usize, end: usize, string: bool) -> Option<Span> {
        let from = self.unescaped.len();
        let mut at = start;
        loop {
            let run = self.buffer[at..end]
                .iter()
                .position(|&b| b == b'\\')
                .map_or(end, |length| at + length);
            self.unescaped.extend_from_slice(&self.buffer[at..run]);
            if run + 1 >= end {
                self.unescaped.extend_from_slice(&self.buffer[run..end]);
                break;
            }
            let escaped = self.buffer[run + 1];
            at = run + 2;
            if matches!(escaped, b'u' | b'U') {
                let digits = if escaped == b'u' { 4 } else { 8 };
                if at + digits > end {
                    return None;
                }
                let mut code: u32 = 0;
                for &digit in &self.buffer[at..at + digits] {
                    code = code.checked_mul(16)? + char::from(digit).to_digit(16)?;
                }
                let mut bytes = [0; 4];
                let text = char::from_u32(code)?.encode_utf8(&mut bytes);
                self.unescaped.extend_from_slice(text.as_bytes());
                at += digits;
            } else if string {
                self.unescaped.push(match escaped {
                    b'\\' | b'\'' | b'"' => escaped,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'f' => 0x0c,
                    b'b' => 8,
                    _ => return None,
                });
            } else if class(escaped) & ESCAPABLE != 0 {
                self.unescaped.push(escaped);
            } else {
                return None;
            }
        }
        Some(Span {
            unescaped: true,
            start: from,
            end: self.unescaped.len(),
        })
    }

    /// A string with escape sequences or three quotes. False if it has a wrong escape sequence.
    fn long_literal(&mut self, token: &mut Token) -> bool {
        let at = self.at;
        if self.filled - at < 3 {
            return true;
        }
        let quote = self.buffer[at];
        let long = self.buffer[at + 1] == quote && self.buffer[at + 2] == quote;
        let quotes = if long { 3 } else { 1 };
        let mut end = at + quotes.max(self.closing_from);
        while end + quotes <= self.filled {
            if self.buffer[end] != quote
                || long && (self.buffer[end + 1] != quote || self.buffer[end + 2] != quote)
            {
                end += 1;
                continue;
            }
            let escapes = self.buffer[at..end]
                .iter()
                .rev()
                .take_while(|&&b| b == b'\\')
                .count();
            if escapes % 2 != 0 {
                end += 1;
                continue;
            }
            let start = at + quotes;
            let (lines, last_line) = lines(&self.buffer[start..end]);
            // Only a string with three quotes can have line ends, and only outside N-Triples.
            if !long && lines != 0 || long && self.options.line_mode {
                break;
            }
            token.value = if self.buffer[start..end].contains(&b'\\') {
                match self.unescape(start, end, true) {
                    Some(value) => value,
                    None => {
                        self.line += lines;
                        return false;
                    }
                }
            } else {
                Self::span(start, end)
            };
            token.ty = Type::Literal;
            token.triple_quoted = long;
            token.end = end + quotes;
            self.line += lines;
            if lines != 0 {
                let column = utf16_length(&self.buffer[start + last_line..end]) + quotes;
                token.last = Some((self.line, column as u32));
            }
            return true;
        }
        self.closing_from = self.filled - at - quotes + 1;
        true
    }

    /// The end of the blank node at `at`. Its label can have dots inside, but not at the end.
    fn blank(&self, at: usize) -> Option<usize> {
        let input = self.input();
        if self.byte(at + 1) != Some(b':') {
            return None;
        }
        // The first character can be a digit, but no colon.
        let mut end = at + 2;
        let first = if self.byte(end) == Some(b':') {
            0
        } else {
            name_length(input, end, LOCAL_START)
        };
        if first == 0 {
            return None;
        }
        end += first;
        let mut fallback = None;
        loop {
            let mut length = name_length(input, end, NAME);
            if length == 0 && self.byte(end) == Some(b'.') {
                length = name_length(input, end + 1, NAME);
                length += usize::from(length != 0);
            }
            if length == 0 {
                break;
            }
            // U+1680 and U+FEFF are characters of names and white space.
            let at = end + usize::from(input[end] == b'.');
            if input[at] >= 0x80 && is_space(code_point(input, at).0) {
                fallback = Some(end);
            }
            end += length;
        }
        let after = |c: u32| c == u32::from(b':') || is_delimiter(c);
        if self.ends_before(end, after) {
            Some(end)
        } else {
            fallback
        }
    }

    /// Whether a delimiter follows, perhaps after a dot. The end of the input is one too.
    fn ends_before(&self, at: usize, delimiter: impl Fn(u32) -> bool) -> bool {
        let at = at + usize::from(self.byte(at) == Some(b'.'));
        match code_point(self.input(), at).0 {
            END => self.finished,
            c => delimiter(c),
        }
    }

    fn variable(&self, at: usize) -> Option<usize> {
        let input = self.input();
        let mut end = at + 1;
        if self
            .byte(end)
            .is_none_or(|b| b == b':' || b.is_ascii_digit())
        {
            return None;
        }
        let mut length = name_length(input, end, LOCAL_START);
        let mut fallback = None;
        if length == 0 {
            return None;
        }
        while length != 0 {
            end += length;
            length = name_length(input, end, LOCAL);
            if length > 1 && is_space(code_point(input, end).0) {
                fallback = Some(end);
            }
        }
        let next = code_point(input, end).0;
        if next == u32::from(b'.') || is_delimiter(next) {
            Some(end)
        } else {
            fallback
        }
    }

    /// The end of the language tag at `at`, which something else has to follow.
    fn language(&self, at: usize) -> Option<usize> {
        let run = |from: usize, digits: bool| {
            let mut end = from;
            while self
                .byte(end)
                .is_some_and(|b| b.is_ascii_alphabetic() || digits && b.is_ascii_digit())
            {
                end += 1;
            }
            end
        };
        let mut end = run(at + 1, false);
        if end == at + 1 || self.byte(end).is_none_or(|b| b.is_ascii_digit()) {
            return None;
        }
        while self.byte(end) == Some(b'-') {
            let next = run(end + 1, true);
            if next == end + 1 || next == self.filled {
                break;
            }
            end = next;
        }
        Some(end)
    }

    /// The end of the letters at `at`, if white space or one of `after` follows.
    fn word_end(&self, at: usize, after: &[u8]) -> Option<usize> {
        let mut end = at;
        while self.byte(end).is_some_and(|b| b.is_ascii_alphabetic()) {
            end += 1;
        }
        let next = code_point(self.input(), end).0;
        let ends = is_space(next) || after.iter().any(|&b| u32::from(b) == next);
        (end > at && ends).then_some(end)
    }

    fn word(&self, at: usize, word: &[u8], after: impl Fn(u32) -> bool) -> bool {
        let input = self.input();
        input[at..].starts_with(word) && after(code_point(input, at + word.len()).0)
    }

    /// The number at `at`: its end, and its datatype.
    fn number(&self, at: usize) -> Option<(usize, Plain)> {
        let digits = |from: usize| {
            let mut end = from;
            while self.byte(end).is_some_and(|b| b.is_ascii_digit()) {
                end += 1;
            }
            end
        };
        let after = |c: u32| c == u32::from(b':') || is_delimiter(c);
        let start = at + usize::from(matches!(self.buffer[at], b'+' | b'-'));
        let whole = digits(start);
        let dot = self.byte(whole) == Some(b'.');
        let fraction = if dot { digits(whole + 1) } else { whole };
        let some_digits = whole > start || fraction > whole + 1;
        if !some_digits {
            return None;
        }
        // The digits before an exponent can end with a dot.
        if matches!(self.byte(fraction), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(self.byte(fraction + 1), Some(b'+' | b'-')));
            let end = digits(fraction + 1 + sign);
            if end > fraction + 1 + sign && self.ends_before(end, after) {
                return Some((end, Plain::Double));
            }
        }
        if fraction > whole + 1 {
            return self
                .ends_before(fraction, after)
                .then_some((fraction, Plain::Decimal));
        }
        self.ends_before(whole, after)
            .then_some((whole, Plain::Integer))
    }

    fn keyword(&self, at: usize) -> Option<(Type, usize)> {
        let rest = &self.input()[at..];
        let words: [(&[u8], Type); 4] = [
            (b"PREFIX", Type::Prefix),
            (b"BASE", Type::Base),
            (b"VERSION", Type::Version),
            (b"GRAPH", Type::Graph),
        ];
        for (word, ty) in words {
            let Some(start) = rest.get(..word.len()) else {
                continue;
            };
            // The only keyword of N-Triples is VERSION, in capitals.
            let same = if self.options.line_mode {
                ty == Type::Version && start == word
            } else {
                start.eq_ignore_ascii_case(word)
            };
            let next = code_point(rest, word.len()).0;
            let ends = is_space(next)
                || next == u32::from(b'#')
                || next == u32::from(b'<')
                || next == u32::from(b'"')
                || next == u32::from(b'\'') && !self.options.line_mode;
            if same && ends {
                return Some((ty, word.len()));
            }
        }
        None
    }

    /// A verb of N3, unless the input is a longer prefixed name.
    fn verb(&self, at: usize) -> Option<(Type, usize)> {
        let input = self.input();
        let words: [(&[u8], Type); 3] = [(b"has", Type::Has), (b"is", Type::Is), (b"of", Type::Of)];
        let (word, ty) = words
            .into_iter()
            .find(|(word, _)| input[at..].starts_with(word))?;
        let (next, _) = code_point(input, at + word.len());
        let part_of_name = match next {
            0..=0x7f => matches!(next as u8, b'-' | b'_' | b'0'..=b'9'),
            _ => matches!(next, 0x1680 | 0xfeff),
        };
        let ends = part_of_name
            || matches!(next, 0x3f | 0x2b)
            || !matches!(next, 0x2c | 0x3b | 0x21 | 0x5e) && is_delimiter(next);
        if !ends {
            return None;
        }
        let longer = part_of_name
            && (self.prefixed_name(at, true).is_some()
                || !self.finished && self.prefix_end(at) == self.filled);
        (!longer).then_some((ty, word.len()))
    }

    /// The length of the registered directive at `at`.
    fn directive(&self, at: usize) -> Option<usize> {
        let rest = &self.input()[at..];
        self.options
            .directives
            .iter()
            .find(|name| {
                rest.get(..name.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(name))
                    && match code_point(rest, name.len()).0 {
                        END => self.finished,
                        c => c == u32::from(b'#') || c == u32::from(b'<') || is_space(c),
                    }
            })
            .map(Vec::len)
    }

    /// The end of the prefix at `at`, which can have single dots inside.
    fn prefix_end(&self, at: usize) -> usize {
        let input = self.input();
        let mut end = at;
        let mut length = name_length(input, end, PREFIX_START);
        while length != 0 {
            end += length;
            let next = end + usize::from(self.byte(end) == Some(b'.'));
            length = name_length(input, next, NAME);
            if length != 0 {
                end = next;
            }
        }
        end
    }

    /// The colon and the end of the prefixed name at `at`, and whether it has escape sequences.
    fn prefixed_name(&self, at: usize, finished: bool) -> Option<(usize, usize, bool)> {
        let input = self.input();
        let colon = self.prefix_end(at);
        if self.byte(colon) != Some(b':') {
            return None;
        }
        let mut place = colon + 1;
        let mut end = place;
        let mut wanted = LOCAL_START;
        let mut escaped = false;
        loop {
            let mut length = name_length(input, place, wanted);
            if length == 0 {
                let hex = |i: usize| self.byte(i).is_some_and(|b| b.is_ascii_hexdigit());
                match self.byte(place) {
                    Some(b'%') if hex(place + 1) && hex(place + 2) => length = 3,
                    Some(b'\\')
                        if self
                            .byte(place + 1)
                            .is_some_and(|b| class(b) & ESCAPABLE != 0) =>
                    {
                        length = 2;
                        escaped = true;
                    }
                    // A dot is allowed inside a name, but not at its start or end.
                    Some(b'.') if wanted == LOCAL => {
                        place += 1;
                        continue;
                    }
                    _ => break,
                }
            }
            place += length;
            end = place;
            wanted = LOCAL;
        }
        let after = end + usize::from(self.byte(end) == Some(b'.'));
        let ends = match self.byte(after) {
            None => finished,
            Some(b) if b < 0x80 => class(b) & DELIMITER != 0,
            Some(_) => is_space(code_point(input, after).0),
        };
        ends.then_some((colon, end, escaped))
    }
}

/// The number of line ends in the text, and where the last line starts.
fn lines(text: &[u8]) -> (u32, usize) {
    let (mut count, mut start) = (0, 0);
    for (at, &byte) in text.iter().enumerate() {
        if byte == b'\n' || byte == b'\r' && text.get(at + 1) != Some(&b'\n') {
            count += 1;
            start = at + 1;
        }
    }
    (count, start)
}
