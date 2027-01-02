//! The packed facts: which ones fit, what supports them, and how they read.

use crate::corpus::{local_name, Corpus};
use crate::retrieve::{spaced, Config, Seed};
use oxrdf::Term;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{is_inline, Id};
use std::fmt::Write;

/// What supports a fact. The numbers are places in [`Context::sources`], from 1 as in the text.
#[derive(Clone, Debug, PartialEq)]
pub enum Evidence {
    /// The dataset states the fact, in each of these sources and maybe in more: a context names at
    /// most three. Empty if only the default graph has it, which is no source.
    Stated(Vec<usize>),
    /// The fact follows from statements in these sources together.
    Inferred {
        sources: Vec<usize>,
        /// One of the statements has no source, or there are none.
        incomplete: bool,
        /// The statements. The fact follows from all of them, and from no part of them. There
        /// are none if your own rules say it by themselves.
        premises: Vec<[Term; 3]>,
    },
}

/// One fact of a [`Context`].
#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub subject: Term,
    pub predicate: Term,
    pub object: Term,
    pub evidence: Evidence,
    /// How promising the fact looked for the question. Only comparable within one context.
    pub score: f64,
}

/// Facts that share an entity and a property, as they stand together in the text.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub entity: Term,
    pub predicate: Term,
    /// The entity is the object of the facts.
    pub incoming: bool,
    pub facts: Vec<Fact>,
    /// How many more such facts the graph has. A list with hidden facts is not a complete answer.
    pub hidden: usize,
}

/// Facts for a question, with their sources.
#[derive(Clone, Debug, PartialEq)]
pub struct Context {
    pub seeds: Vec<Seed>,
    pub groups: Vec<Group>,
    /// The documents that the facts come from; `sources[0]` is `[1]` in the text.
    pub sources: Vec<Term>,
    /// The tokens of `text`, by the counter of the [`Config`].
    pub tokens: usize,
    /// What to put in front of a language model.
    pub text: String,
}

/// Which sources an answer names. See [`Context::check_citations`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CitationCheck {
    /// Numbers that the context has.
    pub known: Vec<usize>,
    /// Numbers that it does not have: the model made them up.
    pub unknown: Vec<usize>,
}

impl Context {
    pub fn facts(&self) -> impl Iterator<Item = &Fact> {
        self.groups.iter().flat_map(|g| &g.facts)
    }

    /// Reads the citations of an answer, such as `[2]`, `[1+3]`, `[1, 3]` or `[1-3]`, and looks
    /// them up. It checks that the sources exist, not that they support the sentence. Of a range
    /// that leaves the list, only the ends are reported as unknown.
    pub fn check_citations(&self, answer: &str) -> CitationCheck {
        let mut check = CitationCheck::default();
        for part in answer.split('[').skip(1) {
            let Some((inside, _)) = part.split_once(']') else {
                continue;
            };
            let ranges: Option<Vec<_>> = inside.split(['+', ',', ';']).map(range).collect();
            let last = self.sources.len();
            let numbers = ranges.into_iter().flatten().flat_map(|(from, to)| {
                let known = from.max(1)..=to.min(last);
                let ends = [from, to]
                    .into_iter()
                    .filter(move |n| !(1..=last).contains(n));
                known.chain(ends)
            });
            for n in numbers {
                let list = if (1..=last).contains(&n) {
                    &mut check.known
                } else {
                    &mut check.unknown
                };
                if !list.contains(&n) {
                    list.push(n);
                }
            }
        }
        check
    }

    /// The context as JSON. Terms are written as in N-Triples. `shortened` names the lists that are
    /// not complete, as in [`Group::hidden`].
    pub fn to_json(&self) -> serde_json::Value {
        let facts = self.facts().map(|f| {
            let (sources, incomplete, premises) = match &f.evidence {
                Evidence::Stated(s) => (s, None, None),
                Evidence::Inferred {
                    sources,
                    incomplete,
                    premises,
                } => (
                    sources,
                    Some(*incomplete),
                    Some(
                        premises
                            .iter()
                            .map(|t| t.each_ref().map(Term::to_string))
                            .collect::<Vec<_>>(),
                    ),
                ),
            };
            serde_json::json!({
                "subject": f.subject.to_string(),
                "predicate": f.predicate.to_string(),
                "object": f.object.to_string(),
                "sources": sources,
                "incomplete": incomplete,
                "premises": premises,
                "score": f.score,
            })
        });
        let shortened = self.groups.iter().filter(|g| g.hidden > 0).map(|g| {
            serde_json::json!({
                "entity": g.entity.to_string(),
                "predicate": g.predicate.to_string(),
                "incoming": g.incoming,
                "hidden": g.hidden,
            })
        });
        serde_json::json!({
            "seeds": self.seeds.iter()
                .map(|s| serde_json::json!({"entity": s.entity.to_string(), "score": s.score}))
                .collect::<Vec<_>>(),
            "facts": facts.collect::<Vec<_>>(),
            "shortened": shortened.collect::<Vec<_>>(),
            "sources": self.sources.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "tokens": self.tokens,
            "text": self.text,
        })
    }
}

/// Reads `2` or `2-4`.
fn range(text: &str) -> Option<(usize, usize)> {
    let number = |n: &str| n.trim().parse().ok();
    let (from, to) = text.split_once(['-', '–']).unwrap_or((text, text));
    let (from, to) = (number(from)?, number(to)?);
    (from <= to).then_some((from, to))
}

/// A fact that the walk has reached.
#[derive(Clone, Copy)]
pub(crate) struct Picked {
    pub anchor: Id,
    pub predicate: Id,
    pub other: Id,
    pub incoming: bool,
    /// How many facts share the anchor, the property and the direction.
    pub total: usize,
    pub score: f64,
    pub hop: usize,
}

enum Support {
    Stated(Vec<u32>),
    Inferred {
        sources: Vec<u32>,
        incomplete: bool,
        premises: Vec<[Id; 3]>,
    },
}

impl Support {
    fn sources(&self) -> &[u32] {
        match self {
            Support::Stated(s) | Support::Inferred { sources: s, .. } => s,
        }
    }
}

/// Sources that a context names for a stated fact.
const MOST_SOURCES: usize = 3;
const LEGEND: &str =
    "Facts from a knowledge graph. \"<- p: x\" means that x has this entity as its p.";
const CITING: &str = " [1] is a source, [1+2] follows from both, [?] has no source.";

pub(crate) struct Builder<'a> {
    corpus: &'a Corpus,
    config: &'a Config,
    picked: Vec<(Picked, Support)>,
    cited: FxHashSet<u32>,
    seen: FxHashSet<(Id, Id, bool)>,
    left: usize,
    /// Without named graphs there is nothing to cite.
    citations: bool,
}

impl<'a> Builder<'a> {
    pub(crate) fn new(corpus: &'a Corpus, config: &'a Config) -> Self {
        let citations = config.citations && !corpus.sources.is_empty();
        let legend = if citations {
            format!("{LEGEND}{CITING}\nSources\n")
        } else {
            LEGEND.to_owned()
        };
        Builder {
            corpus,
            config,
            picked: Vec::new(),
            cited: FxHashSet::default(),
            seen: FxHashSet::default(),
            left: config.budget.saturating_sub((config.count_tokens)(&legend)),
            citations,
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        self.left < 6
    }

    /// Takes the fact if it fits and something supports it.
    pub(crate) fn add(&mut self, fact: Picked) -> bool {
        let Some(support) = self.support(fact.triple()) else {
            return false;
        };
        let key = (fact.anchor, fact.predicate, fact.incoming);
        let languages = &self.config.languages;
        let mut text = format!("{} [1]; ", self.corpus.name(fact.other, languages));
        if !self.seen.contains(&key) {
            let _ = write!(
                text,
                "  <- {}: ",
                self.corpus.name(fact.predicate, languages)
            );
            if !self.seen.iter().any(|k| k.0 == fact.anchor) {
                let _ = writeln!(text, "\n{}", self.corpus.name(fact.anchor, languages));
            }
        }
        if self.citations {
            for s in support.sources().iter().filter(|s| !self.cited.contains(s)) {
                let _ = writeln!(text, "[1] {}", self.corpus.sources[*s as usize]);
            }
        }
        let cost = (self.config.count_tokens)(&text);
        if cost > self.left {
            return false;
        }
        self.left -= cost;
        self.cited.extend(support.sources());
        self.seen.insert(key);
        self.picked.push((fact, support));
        true
    }

    /// The statements behind a fact. `None` if it is a conclusion and the search for them failed:
    /// nobody could check such a fact, so it stays out.
    fn support(&self, triple: [Id; 3]) -> Option<Support> {
        if let Some(mut sources) = self.corpus.stated_in(triple) {
            // Those that the context names already come first: they cost nothing more.
            sources.sort_by_key(|s| !self.cited.contains(s));
            sources.truncate(MOST_SOURCES);
            return Some(Support::Stated(sources));
        }
        let premises = self.corpus.justify(triple)?;
        let (mut sources, mut incomplete) = (Vec::new(), premises.is_empty());
        for &premise in &premises {
            let stated = self.corpus.stated_in(premise)?;
            // One source is enough; one that the context names already costs nothing more.
            let used = |s: &&u32| sources.contains(*s) || self.cited.contains(*s);
            match stated.iter().find(used).or(stated.first()) {
                Some(s) if sources.contains(s) => {}
                Some(&s) => sources.push(s),
                None => incomplete = true,
            }
        }
        Some(Support::Inferred {
            sources,
            incomplete,
            premises,
        })
    }

    /// Writes the text. Counting piece by piece is not exact, so the least promising facts go until
    /// the whole text fits.
    pub(crate) fn finish(mut self, seeds: Vec<Seed>) -> Context {
        loop {
            let mut context = self.render();
            if context.tokens <= self.config.budget || self.picked.is_empty() {
                if context.tokens > self.config.budget {
                    context.text.clear();
                    context.tokens = 0;
                }
                context.seeds = seeds;
                return context;
            }
            self.picked.pop();
        }
    }

    fn render(&self) -> Context {
        let names = self.names();
        let dict = self.corpus.graph.dict();
        let mut numbers: FxHashMap<u32, usize> = FxHashMap::default();
        let mut sources = Vec::new();
        let mut groups: Vec<Group> = Vec::new();
        let mut index: FxHashMap<(Id, Id, bool), usize> = FxHashMap::default();
        let mut entities: Vec<(Id, Vec<usize>)> = Vec::new();
        let mut lines: Vec<(String, Vec<String>)> = Vec::new();
        for (fact, support) in &self.picked {
            let mut number = |s: &u32| {
                *numbers.entry(*s).or_insert_with(|| {
                    sources.push(self.corpus.sources[*s as usize].clone());
                    sources.len()
                })
            };
            let mut cited: Vec<usize> = if self.citations {
                support.sources().iter().map(&mut number).collect()
            } else {
                Vec::new()
            };
            cited.sort_unstable();
            let mark = |between: &str, incomplete: bool| {
                let mut all: Vec<String> = cited.iter().map(ToString::to_string).collect();
                if incomplete {
                    all.push("?".to_owned());
                }
                format!(" [{}]", all.join(between))
            };
            let (evidence, citation) = match support {
                Support::Stated(_) => (
                    Evidence::Stated(cited.clone()),
                    mark("][", cited.is_empty()),
                ),
                Support::Inferred {
                    incomplete,
                    premises,
                    ..
                } => (
                    Evidence::Inferred {
                        sources: cited.clone(),
                        incomplete: *incomplete,
                        premises: premises.iter().map(|t| t.map(|id| dict.term(id))).collect(),
                    },
                    mark("+", *incomplete),
                ),
            };
            let key = (fact.anchor, fact.predicate, fact.incoming);
            let g = *index.entry(key).or_insert_with(|| {
                groups.push(Group {
                    entity: dict.term(fact.anchor),
                    predicate: dict.term(fact.predicate),
                    incoming: fact.incoming,
                    facts: Vec::new(),
                    hidden: fact.total,
                });
                let arrow = if fact.incoming { "<- " } else { "" };
                lines.push((format!("  {arrow}{}: ", names[&fact.predicate]), Vec::new()));
                match entities.iter_mut().find(|e| e.0 == fact.anchor) {
                    Some(e) => e.1.push(groups.len() - 1),
                    None => entities.push((fact.anchor, vec![groups.len() - 1])),
                }
                groups.len() - 1
            });
            let citation = if self.citations {
                citation
            } else {
                String::new()
            };
            lines[g].1.push(format!("{}{citation}", names[&fact.other]));
            let [subject, predicate, object] = fact.triple().map(|id| dict.term(id));
            groups[g].facts.push(Fact {
                subject,
                predicate,
                object,
                evidence,
                score: fact.score,
            });
            groups[g].hidden -= 1;
        }

        let mut text = String::from(LEGEND);
        if self.citations {
            text.push_str(CITING);
        }
        text.push('\n');
        for (entity, members) in &entities {
            let _ = writeln!(text, "\n{}", names[entity]);
            for &g in members {
                let _ = write!(text, "{}{}", lines[g].0, lines[g].1.join("; "));
                if groups[g].hidden > 0 {
                    let _ = write!(text, " ({} more)", groups[g].hidden);
                }
                text.push('\n');
            }
        }
        if self.citations && !sources.is_empty() {
            text.push_str("\nSources\n");
            for (i, s) in sources.iter().enumerate() {
                let name = match s {
                    Term::NamedNode(n) => n.as_str().to_owned(),
                    other => other.to_string(),
                };
                let _ = writeln!(text, "[{}] {name}", i + 1);
            }
        }
        let order: Vec<usize> = entities.into_iter().flat_map(|e| e.1).collect();
        let groups = order.into_iter().map(|g| groups[g].clone()).collect();
        Context {
            seeds: Vec::new(),
            groups,
            sources,
            tokens: (self.config.count_tokens)(&text),
            text,
        }
    }

    /// The name of each term in the text. Two entities with the same name get a part of their IRI,
    /// or all of it, so that the text never joins what the graph keeps apart.
    fn names(&self) -> FxHashMap<Id, String> {
        let mut names: FxHashMap<Id, String> = FxHashMap::default();
        for (fact, _) in &self.picked {
            for id in [fact.anchor, fact.other, fact.predicate] {
                if names.contains_key(&id) {
                    continue;
                }
                let mut name = self.corpus.name(id, &self.config.languages);
                if id == fact.predicate {
                    name = spaced(&name);
                }
                let is_value = !self.corpus.is_entity(id) && !is_inline(id);
                // A name could otherwise bring its own citations.
                if is_value || name.contains(['[', ']', ';', '"']) {
                    name = quoted(&name);
                }
                names.insert(id, name);
            }
        }
        let plain = names.clone();
        for by_iri in [false, true] {
            let mut same: FxHashMap<String, usize> = FxHashMap::default();
            for name in names.values() {
                *same.entry(name.clone()).or_default() += 1;
            }
            for (&id, name) in &mut names {
                if same[name] == 1 || !self.corpus.is_entity(id) {
                    continue;
                }
                let term = self.corpus.graph.dict().term(id);
                let part = match &term {
                    Term::NamedNode(n) if !by_iri => local_name(n.as_str()).to_owned(),
                    other => other.to_string(),
                };
                *name = if part == plain[&id] {
                    term.to_string()
                } else {
                    format!("{} ({part})", plain[&id])
                };
            }
        }
        names
    }
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}
