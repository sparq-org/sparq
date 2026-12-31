//! Random data and queries, the same for each run.

/// splitmix64
pub struct Rng(pub u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
    fn percent(&mut self, p: usize) -> bool {
        self.below(100) < p
    }
    fn pick<'s>(&mut self, from: &[&'s str]) -> &'s str {
        from[self.below(from.len())]
    }
    fn some<'s>(&mut self, from: &[&'s str]) -> Vec<&'s str> {
        let mut rest = from.to_vec();
        let n = 1 + self.below(from.len());
        (0..n).map(|_| rest.remove(self.below(rest.len()))).collect()
    }
}

const NODES: &[&str] = &[":a", ":b", ":c", ":d"];
const VALUES: &[&str] = &[":a", ":b", ":c", ":d", "1", "2", "UNDEF"];
const OBJECTS: &[&str] = &[":a", ":b", ":c", ":d", "1", "2", "3"];
const VARS: &[&str] = &["?s", "?o", "?x", "?y"];

/// A TriG document without blank nodes. `:a` names a graph and a node.
pub fn data(r: &mut Rng) -> String {
    let mut triples = |n: usize| -> String {
        let one = |_| format!("{} {} {} . ", r.pick(NODES), r.pick(&[":p", ":q", ":r"]), r.pick(OBJECTS));
        (0..n).map(one).collect()
    };
    let (default, a, g) = (triples(26), triples(8), triples(8));
    format!("@prefix : <http://e/> . {default} :a {{ {a} }} :g {{ {g} }}")
}

pub struct Writer<'r> {
    pub r: &'r mut Rng,
    fresh: usize,
}

impl<'r> Writer<'r> {
    pub fn new(r: &'r mut Rng) -> Self {
        Writer { r, fresh: 0 }
    }

    /// The two sides of a LATERAL.
    pub fn sides(&mut self) -> (String, String) {
        let vars = &VARS[..2 + self.r.below(3)];
        let left = match self.r.below(20) {
            0..=6 => {
                let columns = self.r.some(vars);
                let rows: String = (0..1 + self.r.below(5))
                    .map(|_| {
                        let row: Vec<_> = columns.iter().map(|_| self.r.pick(VALUES)).collect();
                        format!("({}) ", row.join(" "))
                    })
                    .collect();
                format!("VALUES ({}) {{ {rows}}}", columns.join(" "))
            }
            // More rows than the engine looks up one by one.
            7..=8 => "?s ?p1 ?o . ?x ?p2 ?y .".into(),
            _ => {
                let bound = 1 + self.r.below(vars.len());
                self.group(&vars[..bound], 1)
            }
        };
        let right = match self.r.below(20) {
            0..=7 => format!("{{ {} }}", self.select(vars, 2)),
            _ => self.group(vars, 2),
        };
        let right = if self.r.percent(15) { format!("OPTIONAL {{ {right} }}") } else { right };
        (left, right)
    }

    fn fresh(&mut self) -> String {
        self.fresh += 1;
        format!("?f{}", self.fresh)
    }

    fn term<'s>(&mut self, vars: &[&'s str], constants: &[&'s str]) -> &'s str {
        if self.r.percent(80) { self.r.pick(vars) } else { self.r.pick(constants) }
    }

    fn triples(&mut self, vars: &[&str]) -> String {
        (0..1 + self.r.below(3) / 2)
            .map(|_| {
                let p = if self.r.percent(88) { self.r.pick(&[":p", ":q", ":r"]) } else { self.r.pick(vars) };
                let s = if self.r.percent(6) { "[]" } else { self.term(vars, NODES) };
                format!("{s} {p} {} . ", self.term(vars, OBJECTS))
            })
            .collect()
    }

    fn condition(&mut self, vars: &[&str]) -> String {
        let (a, b) = (self.r.pick(vars), self.r.pick(vars));
        match self.r.below(9) {
            0 => format!("{a} = {b}"),
            1 => format!("{a} != {b}"),
            2 => format!("{a} < 3"),
            3 => format!("isIRI({a})"),
            4 => format!("{a} IN (:a, :b, 2)"),
            5 => format!("sameTerm({a}, {b})"),
            6 => format!("BOUND({a})"),
            7 => format!("!BOUND({a}) || {a} = {b}"),
            _ => {
                let not = self.r.pick(&["", "NOT "]);
                let condition = if self.r.percent(30) { format!("FILTER({a} = {b})") } else { String::new() };
                format!("{not}EXISTS {{ {}{condition} }}", self.triples(vars))
            }
        }
    }

    fn group(&mut self, vars: &[&str], depth: usize) -> String {
        let mut parts = Vec::new();
        for i in 0..[1, 1, 2, 2, 3][self.r.below(5)] {
            let kind = if depth == 0 { 0 } else { self.r.below(100) };
            let part = match kind {
                0..=34 => self.triples(vars),
                35..=41 => {
                    let path = self.r.pick(&[":p/:q", ":p|:q", ":p+", "^:q", ":q*", ":r?", "(:p|:r)+"]);
                    format!("{} {path} {} .", self.term(vars, NODES), self.term(vars, OBJECTS))
                }
                42..=51 => format!("OPTIONAL {{ {} }}", self.group(vars, depth - 1)),
                52..=59 => {
                    let first = if self.r.percent(20) { String::new() } else { self.group(vars, depth - 1) };
                    format!("{{ {first} }} UNION {{ {} }}", self.group(vars, depth - 1))
                }
                60..=66 if i > 0 => format!("MINUS {{ {} }}", self.group(vars, depth - 1)),
                60..=73 => {
                    let name = self.term(vars, &[":a", ":g"]);
                    format!("GRAPH {name} {{ {} }}", self.group(vars, depth - 1))
                }
                74..=79 => {
                    let v = self.r.pick(vars);
                    let value = self.r.pick(&["", "datatype", "1 + ", "isIRI"]);
                    format!("BIND({value}({v}) AS {})", self.fresh())
                }
                80..=83 => format!("VALUES {} {{ 1 :a }}", self.fresh()),
                84..=92 => format!("{{ {} }}", self.select(vars, depth - 1)),
                _ => format!("LATERAL {{ {} }}", self.group(vars, depth - 1)),
            };
            parts.push(part);
        }
        if self.r.percent(35) {
            parts.push(format!("FILTER({})", self.condition(vars)));
        }
        parts.join(" ")
    }

    fn select(&mut self, vars: &[&str], depth: usize) -> String {
        let kept = self.r.some(vars);
        let body = self.group(vars, depth);
        match self.r.below(100) {
            0..=24 => {
                let keys = self.r.some(&kept).join(" ");
                let v = self.r.pick(vars);
                let f = self.r.pick(&["COUNT", "COUNT(DISTINCT", "MIN", "SAMPLE(1 + "]);
                let aggregate = match f {
                    "COUNT" => "COUNT(*)".into(),
                    "SAMPLE(1 + " => format!("COUNT(1 + {v})"),
                    "MIN" => format!("MIN({v})"),
                    _ => format!("{f} {v})"),
                };
                format!("SELECT {keys} ({aggregate} AS {}) {{ {body} }} GROUP BY {keys}", self.fresh())
            }
            25..=34 => format!("SELECT (COUNT(*) AS {}) {{ {body} }}", self.fresh()),
            35..=64 => {
                let order: Vec<_> =
                    kept.iter().map(|v| format!("{}({v})", self.r.pick(&["", "DESC"]))).collect();
                let limit = 1 + self.r.below(3);
                let kept = kept.join(" ");
                format!("SELECT DISTINCT {kept} {{ {body} }} ORDER BY {} LIMIT {limit}", order.join(" "))
            }
            _ => format!("SELECT {} {} {{ {body} }}", self.r.pick(&["", "DISTINCT"]), kept.join(" ")),
        }
    }
}
