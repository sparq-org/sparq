# Public API and skill maintenance

**When you change a public API, update the matching skill in the SAME change (same commit/PR).**
A "public API" means any of:

- a `pub` item in a crate's public surface (a published crate's exported types, traits,
  functions, or their signatures);
- a CLI flag, subcommand, or its behavior in `sparq-cli`;
- an HTTP route, query/body parameter, or response shape in `sparq-server`;
- a Python binding (the `sparq` package) or a JS/RDF-JS binding (`@sparq-org/sparq`).

Then edit the corresponding `skills/<surface>/SKILL.md` (sparql-query / data-formats /
cli / http-server / python / javascript-wasm) so its instructions and examples still compile
and run against the new surface. Do not split this across a follow-up PR — a skill that
documents a removed flag or a changed signature is worse than no skill. If the change
spans surfaces (e.g. a new query option exposed in both the CLI and the HTTP server),
update every affected `SKILL.md`. Keep each `SKILL.md` body under ~500 lines; move long
flag/route tables and runnable examples into that skill's `references/` and `scripts/`.

If you add a brand-new public surface, add a new `skills/<surface>/` (dir name == the
skill's `name` frontmatter) and link it from [the skill index](../../skills/SKILL.md)
and [surface guide](surfaces.md) and from the README.

## Fix shared problems across surfaces

When a bug or review finding describes a **class** of problem affecting more than one
place — a parser edge case in Turtle that also hits TriG, an operator bug whose sibling
operators share a code path, a `pub`-surface footgun repeated across the CLI / HTTP /
Python / JS-WASM bindings — it must **eventually be addressed in every instance, not patched
only where it surfaced.** **Prefer fixing the pattern ONCE in the shared place** (the
common code path, or a `sparq-core` helper) so all surfaces inherit it; if a shared fix
isn't feasible, fix each instance to the **same spec** and file a bead for the consolidation.
Either way, when you fix one instance, **file a bead** (see [task tracking](tasks.md))
covering the other affected crates/surfaces so the parity work is tracked, not lost. This
is the cross-crate analogue of the differential-fuzz philosophy (a finding in one path
implies checking the others — see the [change checklist](checks.md)).
