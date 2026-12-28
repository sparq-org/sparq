//! From a public pattern to a deterministic automaton over bytes. Nothing here is secret.

use std::collections::{hash_map::Entry, HashMap};

use regex_syntax::utf8::Utf8Sequences;

use crate::partial::MpcError;
use crate::text_match::PAD;

/// The longest pattern, in bytes.
pub const MAX_PATTERN_BYTES: usize = 1024;

/// The most states of the smallest automaton for a pattern.
pub const MAX_STATES: usize = 128;

/// The deepest nesting of groups.
const MAX_DEPTH: usize = 64;

/// The largest number in a `{n,m}`.
const MAX_REPEAT: u32 = 1000;

/// The most steps of the first, nondeterministic automaton.
const MAX_STEPS: usize = 1 << 13;

/// The most states before the automaton is made as small as possible.
const MAX_RAW_STATES: usize = 1 << 10;

/// A compiled pattern: the smallest deterministic automaton that decides whether a text
/// contains a match. The [module docs](super) list the syntax.
///
/// The automaton reads bytes. One more symbol, the padding after the text, leaves every state as
/// it is. The states and the classes of symbols that it does not tell apart are public.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    /// The class of every byte, and of the padding.
    pub(super) class_of: Vec<usize>,
    pub(super) classes: usize,
    /// `next[state][class]`. The start state is 0.
    pub(super) next: Vec<Vec<usize>>,
    /// Is the text a match if it ends here?
    pub(super) accepts: Vec<bool>,
}

impl Pattern {
    /// Compiles `pattern`. Anything outside the subset is refused, and so is an automaton that
    /// is too large.
    pub fn compile(pattern: &str) -> Result<Self, MpcError> {
        if pattern.len() > MAX_PATTERN_BYTES {
            return Err(refused(format!(
                "it is longer than MAX_PATTERN_BYTES = {MAX_PATTERN_BYTES}"
            )));
        }
        let ast = Parser::new(pattern).parse()?;
        determinize(&Nfa::search_for(&ast)?).and_then(Dfa::minimize)
    }

    /// The number of states.
    pub fn states(&self) -> usize {
        self.next.len()
    }

    /// The number of classes of symbols.
    pub fn classes(&self) -> usize {
        self.classes
    }

    /// The answer for a text in the clear.
    pub fn is_match(&self, text: &str) -> bool {
        let end = text.bytes().fold(0, |state, byte| {
            self.next[state][self.class_of[usize::from(byte)]]
        });
        self.accepts[end]
    }

    /// Does every symbol leave `state` as it is?
    pub(super) fn is_final(&self, state: usize) -> bool {
        self.next[state].iter().all(|&next| next == state)
    }
}

fn refused(reason: String) -> MpcError {
    MpcError::Protocol(format!("text regex: the pattern is refused: {reason}"))
}

// --- syntax -----------------------------------------------------------------------------------

/// Sorted, disjoint ranges of characters.
type Ranges = Vec<(char, char)>;

#[derive(Debug)]
enum Ast {
    Class(Ranges),
    Start,
    End,
    Concat(Vec<Ast>),
    Alternatives(Vec<Ast>),
    Repeat(Box<Ast>, u32, Option<u32>),
}

struct Parser<'a> {
    pattern: &'a str,
    rest: std::iter::Peekable<std::str::CharIndices<'a>>,
    depth: usize,
}

/// `\s` of XML Schema.
const SPACE: [(char, char); 3] = [('\t', '\n'), ('\r', '\r'), (' ', ' ')];

impl<'a> Parser<'a> {
    fn new(pattern: &'a str) -> Self {
        Parser {
            pattern,
            rest: pattern.char_indices().peekable(),
            depth: 0,
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.rest.peek().map(|&(_, c)| c)
    }

    fn take(&mut self, wanted: char) -> bool {
        self.rest.next_if(|&(_, c)| c == wanted).is_some()
    }

    fn error(&mut self, reason: &str) -> MpcError {
        let at = self.rest.peek().map_or(self.pattern.len(), |&(at, _)| at);
        refused(format!("{reason}, before byte {at}"))
    }

    fn parse(mut self) -> Result<Ast, MpcError> {
        let ast = self.alternatives()?;
        match self.peek() {
            None => Ok(ast),
            Some(_) => Err(self.error("a `)` closes no group")),
        }
    }

    fn alternatives(&mut self) -> Result<Ast, MpcError> {
        let mut branches = vec![self.branch()?];
        while self.take('|') {
            branches.push(self.branch()?);
        }
        Ok(Ast::Alternatives(branches))
    }

    fn branch(&mut self) -> Result<Ast, MpcError> {
        let mut pieces = Vec::new();
        while !matches!(self.peek(), None | Some('|' | ')')) {
            let atom = self.atom()?;
            pieces.push(self.quantified(atom)?);
        }
        Ok(Ast::Concat(pieces))
    }

    fn quantified(&mut self, atom: Ast) -> Result<Ast, MpcError> {
        let (min, max) = match self.peek() {
            Some('?') => (0, Some(1)),
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('{') => {
                self.rest.next();
                let min = self.number()?;
                let max = if !self.take(',') {
                    Some(min)
                } else if self.peek() == Some('}') {
                    None
                } else {
                    Some(self.number()?)
                };
                if self.peek() != Some('}') {
                    return Err(self.error("a `{` is not followed by `n}`, `n,}` or `n,m}`"));
                }
                if max.is_some_and(|max| max < min) {
                    return Err(self.error("the numbers of a `{n,m}` are in the wrong order"));
                }
                (min, max)
            }
            _ => return Ok(atom),
        };
        self.rest.next();
        // A reluctant quantifier finds a shorter match, but no more and no fewer.
        self.take('?');
        if matches!(self.peek(), Some('?' | '*' | '+' | '{')) {
            return Err(self.error("a quantifier follows a quantifier"));
        }
        Ok(Ast::Repeat(Box::new(atom), min, max))
    }

    fn number(&mut self) -> Result<u32, MpcError> {
        let mut number = None;
        while let Some(digit) = self.peek().and_then(|c| c.to_digit(10)) {
            self.rest.next();
            let next = number.unwrap_or(0) * 10 + digit;
            if next > MAX_REPEAT {
                return Err(self.error(&format!("a repetition above {MAX_REPEAT}")));
            }
            number = Some(next);
        }
        number.ok_or_else(|| self.error("a `{` is not followed by a number"))
    }

    fn atom(&mut self) -> Result<Ast, MpcError> {
        let (_, c) = self.rest.next().expect("the caller saw a character");
        match c {
            '.' => Ok(Ast::Class(complement(vec![('\n', '\n')]))),
            '^' => Ok(Ast::Start),
            '$' => Ok(Ast::End),
            '(' => {
                if self.peek() == Some('?') {
                    return Err(self.error("groups that begin with `(?` are not supported"));
                }
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(self.error(&format!("groups nested deeper than {MAX_DEPTH}")));
                }
                let group = self.alternatives()?;
                if !self.take(')') {
                    return Err(self.error("a `(` is not closed"));
                }
                self.depth -= 1;
                Ok(group)
            }
            '[' => self.class().map(Ast::Class),
            '\\' => self.escape().map(Ast::Class),
            '?' | '*' | '+' | '{' => Err(self.error("a quantifier follows nothing")),
            '}' | ']' => Err(self.error("a `}` or `]` must be written with a backslash")),
            c => Ok(Ast::Class(vec![(c, c)])),
        }
    }

    /// What follows a backslash.
    fn escape(&mut self) -> Result<Ranges, MpcError> {
        let Some((_, c)) = self.rest.next() else {
            return Err(self.error("a backslash is followed by nothing"));
        };
        let c = match c {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            's' => return Ok(SPACE.to_vec()),
            'S' => return Ok(complement(SPACE.to_vec())),
            '\\' | '|' | '.' | '?' | '*' | '+' | '(' | ')' | '{' | '}' | '-' | '[' | ']' | '^'
            | '$' => c,
            _ => return Err(self.error(&format!("the escape `\\{c}` is not supported"))),
        };
        Ok(vec![(c, c)])
    }

    /// The rest of a class, after its `[`.
    fn class(&mut self) -> Result<Ranges, MpcError> {
        let negated = self.take('^');
        let mut ranges = Vec::new();
        let mut first = true;
        while !self.take(']') {
            if self.take('-') {
                // As itself only at either end. `a-[b]` would be a subtraction.
                if !first && !matches!(self.peek(), Some(']') | None) {
                    return Err(self
                        .error("a `-` in the middle of a class must be written with a backslash"));
                }
                ranges.push(('-', '-'));
                first = false;
                continue;
            }
            first = false;
            let from = self.class_item()?;
            let is_range = self.peek() == Some('-')
                && !matches!(self.rest.clone().nth(1), Some((_, ']')) | None);
            match from[..] {
                [(low, high)] if is_range && low == high => {
                    self.rest.next();
                    if self.peek() == Some('-') {
                        return Err(self.error("a range ends in `-` without a backslash"));
                    }
                    let to = self.class_item()?;
                    match to[..] {
                        [(high, last)] if high == last && low <= high => ranges.push((low, high)),
                        _ => return Err(self.error("a range does not end in a later character")),
                    }
                }
                _ => ranges.extend(from),
            }
        }
        if ranges.is_empty() {
            return Err(self.error("a class is empty"));
        }
        let ranges = union(ranges);
        Ok(if negated { complement(ranges) } else { ranges })
    }

    fn class_item(&mut self) -> Result<Ranges, MpcError> {
        match self.rest.next() {
            None => Err(self.error("a `[` is not closed")),
            Some((_, '\\')) => self.escape(),
            Some((_, '[')) => Err(self.error("a `[` inside a class is not supported")),
            Some((_, c)) => Ok(vec![(c, c)]),
        }
    }
}

fn union(mut ranges: Ranges) -> Ranges {
    ranges.sort_unstable();
    let mut merged: Ranges = Vec::new();
    for (low, high) in ranges {
        match merged.last_mut() {
            Some((_, last)) if low <= *last => *last = high.max(*last),
            _ => merged.push((low, high)),
        }
    }
    merged
}

/// Every character that is not in the sorted, disjoint `ranges`.
fn complement(ranges: Ranges) -> Ranges {
    let mut rest = Vec::new();
    let mut from = Some('\0');
    for (low, high) in ranges {
        // The range between two characters skips the surrogates.
        if let Some(gap) = from.and_then(|from| (from..low).next_back().map(|to| (from, to))) {
            rest.push(gap);
        }
        from = (high..=char::MAX).nth(1);
    }
    rest.extend(from.map(|from| (from, char::MAX)));
    rest
}

// --- the nondeterministic automaton -----------------------------------------------------------

enum Step {
    Byte { low: u8, high: u8, next: usize },
    Either(Vec<usize>),
    AtStart(usize),
    AtEnd(usize),
    Match,
}

struct Nfa {
    steps: Vec<Step>,
    start: usize,
}

impl Nfa {
    /// An automaton that looks for `ast` from every place on. A match that starts inside a
    /// character is no match of a class, because no character starts with such a byte.
    fn search_for(ast: &Ast) -> Result<Self, MpcError> {
        let mut nfa = Nfa {
            steps: vec![Step::Match],
            start: 0,
        };
        let found = nfa.add(ast, 0)?;
        let start = nfa.push(Step::Either(Vec::new()))?;
        let skip = nfa.push(Step::Byte {
            low: 0,
            high: u8::MAX,
            next: start,
        })?;
        nfa.steps[start] = Step::Either(vec![found, skip]);
        nfa.start = start;
        Ok(nfa)
    }

    fn push(&mut self, step: Step) -> Result<usize, MpcError> {
        if self.steps.len() == MAX_STEPS {
            return Err(refused(format!(
                "its automaton is too large (MAX_STEPS = {MAX_STEPS})"
            )));
        }
        self.steps.push(step);
        Ok(self.steps.len() - 1)
    }

    /// Adds `ast` before `next`. Every group costs a step, even if its body matches nothing
    /// but the empty string. A zero repetition skips its body entirely.
    fn add(&mut self, ast: &Ast, next: usize) -> Result<usize, MpcError> {
        match ast {
            Ast::Class(ranges) => {
                let mut first = Vec::new();
                for &(low, high) in ranges {
                    for sequence in Utf8Sequences::new(low, high) {
                        let mut next = next;
                        for bytes in sequence.as_slice().iter().rev() {
                            next = self.push(Step::Byte {
                                low: bytes.start,
                                high: bytes.end,
                                next,
                            })?;
                        }
                        first.push(next);
                    }
                }
                self.push(Step::Either(first))
            }
            Ast::Start => self.push(Step::AtStart(next)),
            Ast::End => self.push(Step::AtEnd(next)),
            Ast::Concat(pieces) => {
                let mut next = self.push(Step::Either(vec![next]))?;
                for piece in pieces.iter().rev() {
                    next = self.add(piece, next)?;
                }
                Ok(next)
            }
            Ast::Alternatives(branches) => {
                let first = branches
                    .iter()
                    .map(|branch| self.add(branch, next))
                    .collect::<Result<_, _>>()?;
                self.push(Step::Either(first))
            }
            Ast::Repeat(piece, min, max) => {
                let mut next = next;
                match max {
                    None => {
                        let again = self.push(Step::Either(Vec::new()))?;
                        let piece = self.add(piece, again)?;
                        self.steps[again] = Step::Either(vec![piece, next]);
                        next = again;
                    }
                    Some(max) => {
                        let end = next;
                        for _ in *min..*max {
                            let piece = self.add(piece, next)?;
                            next = self.push(Step::Either(vec![piece, end]))?;
                        }
                    }
                }
                for _ in 0..*min {
                    next = self.add(piece, next)?;
                }
                Ok(next)
            }
        }
    }

    /// The byte steps reached from `from` without reading, sorted, and whether a match is.
    fn reach(&self, from: Vec<usize>, at_start: bool, at_end: bool) -> (Vec<usize>, bool) {
        let mut seen = vec![false; self.steps.len()];
        let mut open = from;
        let mut bytes = Vec::new();
        let mut matched = false;
        while let Some(i) = open.pop() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            match &self.steps[i] {
                Step::Byte { .. } => bytes.push(i),
                Step::Either(next) => open.extend(next),
                Step::AtStart(next) if at_start => open.push(*next),
                Step::AtEnd(next) if at_end => open.push(*next),
                Step::AtStart(_) | Step::AtEnd(_) => {}
                Step::Match => matched = true,
            }
        }
        bytes.sort_unstable();
        (bytes, matched)
    }
}

// --- the deterministic automaton --------------------------------------------------------------

/// Where the search is after some bytes.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Progress {
    /// A match was found. What follows does not matter.
    Found,
    /// The byte steps that can come next, and whether a match is found if the text ends.
    Searching(Vec<usize>, bool),
}

struct Dfa {
    class_of_byte: Vec<usize>,
    next: Vec<Vec<usize>>,
    accepts: Vec<bool>,
}

fn determinize(nfa: &Nfa) -> Result<Dfa, MpcError> {
    // Bytes between two bounds of the byte steps are never told apart.
    let mut starts_class = [false; 256];
    for step in &nfa.steps {
        if let Step::Byte { low, high, .. } = step {
            starts_class[usize::from(*low)] = true;
            if let Some(after) = high.checked_add(1) {
                starts_class[usize::from(after)] = true;
            }
        }
    }
    let mut class_of_byte = Vec::with_capacity(256);
    let mut samples = Vec::new();
    for byte in 0..=u8::MAX {
        // Byte 0 starts a class: the search skips any byte.
        if starts_class[usize::from(byte)] {
            samples.push(byte);
        }
        class_of_byte.push(samples.len() - 1);
    }

    let progress = |from: Vec<usize>, at_start| {
        let (bytes, matched) = nfa.reach(from.clone(), at_start, false);
        if matched {
            Progress::Found
        } else {
            Progress::Searching(bytes, nfa.reach(from, at_start, true).1)
        }
    };
    let start = progress(vec![nfa.start], true);
    let mut ids = HashMap::from([(start.clone(), 0)]);
    let mut states = vec![start];
    let mut next = Vec::new();
    while let Some(state) = states.get(next.len()).cloned() {
        let mut row = Vec::with_capacity(samples.len());
        for sample in &samples {
            let after = match &state {
                Progress::Found => Progress::Found,
                Progress::Searching(steps, _) => {
                    let after = steps
                        .iter()
                        .filter_map(|&i| match nfa.steps[i] {
                            Step::Byte { low, high, next } => {
                                (low..=high).contains(sample).then_some(next)
                            }
                            _ => None,
                        })
                        .collect();
                    progress(after, false)
                }
            };
            let id = match ids.entry(after) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    if states.len() == MAX_RAW_STATES {
                        return Err(refused(format!(
                            "its automaton has too many states (MAX_RAW_STATES = {MAX_RAW_STATES})"
                        )));
                    }
                    let id = states.len();
                    states.push(entry.key().clone());
                    entry.insert(id);
                    id
                }
            };
            row.push(id);
        }
        next.push(row);
    }
    let accepts = states
        .iter()
        .map(|state| match state {
            Progress::Found => true,
            Progress::Searching(_, matched) => *matched,
        })
        .collect();
    Ok(Dfa {
        class_of_byte,
        next,
        accepts,
    })
}

/// Numbers the distinct keys in the order in which they appear.
fn numbered<K: std::hash::Hash + Eq>(keys: impl Iterator<Item = K>) -> (Vec<usize>, usize) {
    let mut ids = HashMap::new();
    let numbers = keys
        .map(|key| {
            let next = ids.len();
            *ids.entry(key).or_insert(next)
        })
        .collect();
    (numbers, ids.len())
}

impl Dfa {
    /// Merges the states that no text tells apart (Moore's refinement), then the symbols that
    /// no state tells apart, with the padding as one more symbol.
    fn minimize(self) -> Result<Pattern, MpcError> {
        let (mut block, mut blocks) = numbered(self.accepts.iter());
        loop {
            let (refined, count) = numbered(self.next.iter().zip(&block).map(|(row, own)| {
                let row: Vec<usize> = row.iter().map(|&next| block[next]).collect();
                (*own, row)
            }));
            if count == blocks {
                break;
            }
            (block, blocks) = (refined, count);
        }
        if blocks > MAX_STATES {
            return Err(refused(format!(
                "its automaton has {blocks} states, and MAX_STATES = {MAX_STATES}"
            )));
        }
        let mut members: Vec<usize> = Vec::with_capacity(blocks);
        for (state, &own) in block.iter().enumerate() {
            // Blocks are numbered in the order of their first states.
            if own == members.len() {
                members.push(state);
            }
        }
        let column = |symbol: usize| -> Vec<usize> {
            if symbol as u64 == PAD {
                return (0..blocks).collect();
            }
            let class = self.class_of_byte[symbol];
            members
                .iter()
                .map(|&state| block[self.next[state][class]])
                .collect()
        };
        let columns: Vec<Vec<usize>> = (0..=PAD as usize).map(column).collect();
        let (class_of, classes) = numbered(columns.iter());
        let mut next = vec![vec![0; classes]; blocks];
        for (column, &class) in columns.iter().zip(&class_of) {
            for (row, &to) in next.iter_mut().zip(column) {
                row[class] = to;
            }
        }
        Ok(Pattern {
            class_of,
            classes,
            next,
            accepts: members.iter().map(|&state| self.accepts[state]).collect(),
        })
    }
}
