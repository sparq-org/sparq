# Compiler techniques for queries and rules

**Status: measured in December 2026. sparq adopts the techniques with a clear gain one at a time ([#4171](https://github.com/sparq-org/sparq/issues/4171)). It generates no code for queries ([#4166](https://github.com/sparq-org/sparq/issues/4166)).**

## Goal

A query or a rule is a small program. Find out which techniques of optimising compilers make it faster in sparq, and whether to compile it to machine code.

## Method

Each technique got pairs of queries with the same answer: one as people write it, and one as the technique would leave it. Where both take the same time, the engine has the technique already or does not need it. N3 rules got the same kind of pairs, at two sizes, because a rule that is slow on small data can be quadratic.

For code generation, loops written by hand in Rust over the same indexes showed what is possible at best. An arithmetic condition then ran in five ways: written by hand, compiled with [Cranelift](https://cranelift.dev/), over blocks of rows, as nested closures, and as a walk over the expression tree.

## Queries

| Compiler technique | What it means for a query | Gain |
| --- | --- | --- |
| Dead code elimination | Leave out an `OPTIONAL`, `BIND`, `ORDER BY` or aggregate that nothing reads, and a pattern whose condition is never true | Large |
| Loop-invariant code motion | Evaluate once what does not depend on the row: constant expressions, an uncorrelated `EXISTS`, a subquery with one value | Large |
| Constant propagation | Start the scan from the constant of a condition, also through `STR(?p) = "…"`, by testing each value of a short column once | Large |
| Code motion | Move conditions below `OPTIONAL`, `UNION`, `MINUS`, `BIND` and into subqueries. Move `OPTIONAL` and `BIND` behind `ORDER BY` with `LIMIT` | Large |
| Strength reduction | Negation as an anti-join, `OPTIONAL` as a join where a condition needs its match, counts multiplied instead of rows counted | Large |
| Boolean simplification | Split a negated `\|\|` into conditions that move separately | Clear |
| Range analysis | `?x + 1 > 5` as `?x > 4` | Large, but not safe |
| Common subexpressions | Evaluate a repeated pattern once | Small |
| Inlining | Merge a subquery into the group around it | Small |
| Cheaper instructions | `CONTAINS` in place of a `REGEX` without special characters | Small |

A large gain grows with the data or exceeds a factor of ten. A clear one is a few times. The small ones are below three.

Range analysis is left out: the sum can overflow, round, or be an error, and the shorter condition would then give other answers.

## N3 rules

Two techniques turn quadratic rules into linear ones:

- **Copy propagation.** After `?y log:equalTo ?z`, the join that binds `?z` starts from the value of `?y`.
- **Dead variables.** Matches that differ only in variables that neither a later condition nor the conclusion reads are one match.

The rest brought no gain worth its code: sharing conditions between rules, evaluating built-ins on constants beforehand, equality with a constant, dropping duplicate rules, moving invariant or repeated built-ins, and fusing a chain of rules.

## Why no code generation

1. **Interpretation is not where the time goes.** The gap to the loops written by hand came from rows that were copied, terms that were built to compare numbers, and joins that produced rows only to count them. Generated code calls the same functions for these. Safe Rust closes the gap without a compiler.
2. **Blocks of rows come close.** An interpreter that applies each operator to a block of rows spends little time per row on deciding what to do. On arithmetic it stays within a small factor of compiled code, and starts at once. Compiling pays off only for conditions over very many rows.
3. **The price is high.** A code generator brings a large dependency and `unsafe` calls into memory that it wrote. The browser package would need a second one that writes WebAssembly. Each operator would exist twice, and both versions would have to agree on every error and rounding rule of SPARQL.

This agrees with the literature. Compiled plans ([Neumann, 2011](https://portal.fis.tum.de/en/publications/efficiently-compiling-efficient-query-plans-for-modern-hardware/)) and blocks of rows ([MonetDB/X100, 2005](https://ir.cwi.nl/pub/16497/)) were compared in one system by [Kersten and others, 2018](https://doi.org/10.14778/3275366.3275370). Both are efficient. Compiled code needs fewer instructions, and blocks hide cache misses better, which matter most for joins over large graphs.

Reconsider this if a profile of a real workload spends most of its time on arithmetic over long columns after the engine evaluates it in blocks. [Copy-and-patch](https://arxiv.org/abs/2011.13127) would then be the first candidate, because it joins machine code that was prepared beforehand and so compiles very quickly.

## What differs from a compiler

A pass over a query must keep more than a pass over a program:

- An error in a condition makes it false, and one in `BIND` leaves the variable unbound. A moved expression keeps the row on which it fails.
- A variable can be unbound in some rows only. Most passes need proof that it is bound in all of them.
- The number of equal solutions counts. A pattern that nothing reads can still multiply the others.
- Two equal numbers can be different terms. A constant takes the place of a variable only where both are the same term.
- A query that finishes within its limits today must still do so. A pass that may do more work first has to bound it.

So each pass declines unless it can show all of this. Tests compare it with the unchanged query on random data, and break its rules one at a time to see that a test fails.
