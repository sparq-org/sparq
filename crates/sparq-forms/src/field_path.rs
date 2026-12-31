//! Parsing of the field-path text derive renders.

use crate::derive::render_path;
use oxrdf::NamedNode;
use sparq_shacl::Path;

/// Parses a field path as derive renders it (`Path::to_sparql_property_path`,
/// or `Path::to_turtle` when that has no SPARQL form), with every predicate a
/// valid IRI. Returns `None` unless the text is exactly such a rendering.
pub(crate) fn parse_field_path(text: &str) -> Option<Path> {
    for turtle in [false, true] {
        let mut parser = PathParser {
            rest: text,
            depth: 0,
        };
        let parsed = if turtle {
            parser.turtle()
        } else {
            parser.sparql()
        };
        if let Some(path) = parsed.filter(|_| parser.rest.is_empty()) {
            if render_path(&path) == text {
                return Some(path);
            }
        }
    }
    None
}

const SH: &str = "http://www.w3.org/ns/shacl#";

struct PathParser<'a> {
    rest: &'a str,
    depth: usize,
}

impl PathParser<'_> {
    fn eat(&mut self, token: &str) -> Option<()> {
        self.rest = self.rest.strip_prefix(token)?;
        Some(())
    }

    fn descend(&mut self) -> Option<()> {
        self.depth += 1;
        (self.depth <= sparq_shacl::path::MAX_DEPTH).then_some(())
    }

    fn predicate(&mut self) -> Option<Path> {
        self.eat("<")?;
        let end = self.rest.find('>')?;
        let iri = NamedNode::new(&self.rest[..end]).ok()?;
        self.rest = &self.rest[end + 1..];
        Some(Path::Predicate(iri.into_string()))
    }

    /// `<p>`, `^(P)`, `(P/P..)`, `(P|P..)`, `(P)*`, `(P)+`, `(P)?`.
    fn sparql(&mut self) -> Option<Path> {
        if self.rest.starts_with('<') {
            return self.predicate();
        }
        self.descend()?;
        let path = if self.eat("^(").is_some() {
            let inner = self.sparql()?;
            self.eat(")")?;
            Path::Inverse(Box::new(inner))
        } else {
            self.eat("(")?;
            let mut items = vec![self.sparql()?];
            let alternative = self.rest.starts_with('|');
            while self.eat(if alternative { "|" } else { "/" }).is_some() {
                items.push(self.sparql()?);
            }
            self.eat(")")?;
            let single = || Box::new(items[0].clone());
            if items.len() == 1 && self.eat("*").is_some() {
                Path::ZeroOrMore(single())
            } else if items.len() == 1 && self.eat("+").is_some() {
                Path::OneOrMore(single())
            } else if items.len() == 1 && self.eat("?").is_some() {
                Path::ZeroOrOne(single())
            } else if alternative {
                Path::Alternative(items)
            } else {
                Path::Sequence(items)
            }
        };
        self.depth -= 1;
        Some(path)
    }

    /// `<p>`, `( P .. )`, and `[ <sh:…Path> P ]` (alternative takes a list).
    fn turtle(&mut self) -> Option<Path> {
        if self.rest.starts_with('<') {
            return self.predicate();
        }
        self.descend()?;
        let path = if self.rest.starts_with('(') {
            Path::Sequence(self.turtle_list()?)
        } else {
            self.eat("[ <")?;
            self.eat(SH)?;
            let end = self.rest.find("> ")?;
            let kind = &self.rest[..end];
            self.rest = &self.rest[end + 2..];
            let path = match kind {
                "alternativePath" => Path::Alternative(self.turtle_list()?),
                "inversePath" => Path::Inverse(Box::new(self.turtle()?)),
                "zeroOrMorePath" => Path::ZeroOrMore(Box::new(self.turtle()?)),
                "oneOrMorePath" => Path::OneOrMore(Box::new(self.turtle()?)),
                "zeroOrOnePath" => Path::ZeroOrOne(Box::new(self.turtle()?)),
                _ => return None,
            };
            self.eat(" ]")?;
            path
        };
        self.depth -= 1;
        Some(path)
    }

    fn turtle_list(&mut self) -> Option<Vec<Path>> {
        self.eat("( ")?;
        let mut items = Vec::new();
        while self.eat(" )").is_none() {
            if !items.is_empty() {
                self.eat(" ")?;
            }
            items.push(self.turtle()?);
        }
        Some(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn predicate(name: &str) -> Path {
        Path::Predicate(format!("http://example.org/{name}"))
    }

    /// Each kind of path around `inner`.
    fn around(inner: &Path) -> Vec<Path> {
        let boxed = || Box::new(inner.clone());
        vec![
            Path::Inverse(boxed()),
            Path::ZeroOrMore(boxed()),
            Path::OneOrMore(boxed()),
            Path::ZeroOrOne(boxed()),
            Path::Sequence(vec![inner.clone(), predicate("q")]),
            Path::Alternative(vec![predicate("q"), inner.clone(), predicate("r")]),
        ]
    }

    /// Reads `path` back from both of its renderings.
    fn read(path: &Path) -> [Option<Path>; 2] {
        let (sparql, turtle) = (path.to_sparql_property_path().unwrap(), path.to_turtle());
        let mut parsers = [&sparql, &turtle].map(|rest| PathParser { rest, depth: 0 });
        let read = [parsers[0].sparql(), parsers[1].turtle()];
        for (parser, read) in parsers.iter().zip(&read) {
            assert!(read.is_none() || (parser.rest, parser.depth) == ("", 0));
        }
        read
    }

    #[test]
    fn a_path_is_read_as_it_is_written() {
        let mut paths = around(&predicate("p"));
        paths.extend(paths.clone().iter().flat_map(around));
        paths.push(predicate("p"));
        for path in &paths {
            assert_eq!(read(path), [Some(path.clone()), Some(path.clone())]);
            assert_eq!(parse_field_path(&render_path(path)).as_ref(), Some(path));
        }
        // An empty list has no SPARQL form.
        let empty = Path::Inverse(Box::new(Path::Sequence(Vec::new())));
        assert_eq!(parse_field_path(&render_path(&empty)), Some(empty));
    }

    /// Only nesting counts against the limit, not the number of steps.
    #[test]
    fn a_long_path_is_read_and_a_deep_one_is_not() {
        let max = sparq_shacl::path::MAX_DEPTH;
        let nested =
            |depth| (0..depth).fold(predicate("p"), |path, _| Path::Inverse(Box::new(path)));
        let long = Path::Sequence(vec![nested(1); max + 10]);
        for (path, expected) in [(long, true), (nested(max), true), (nested(max + 1), false)] {
            assert_eq!(read(&path).map(|read| read.is_some()), [expected; 2]);
        }
    }
}
