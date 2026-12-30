# sparq patches on top of i_overlay 4.5.2

`src` is the source of the `i_overlay-4.5.2` crate from crates.io with the four changes
below. `sparq-geo` uses this version for polygon overlays, and `geo` for buffers; the root
`[patch.crates-io]` table routes it here. The upstream test data, readme images and
example files are left out. The published crate has no licence text, so `LICENSE-MIT` and
`LICENSE-APACHE` are copied from the upstream repository at the commit of the release.

Results are unchanged, except where 4.5.2 ties a hole to a shape that does not contain it.

## 1. Drop a hole that has no parent

`src/bind/solver.rs`, `src/vector/extract.rs`. Rounding to the integer grid can leave a
hole outside every outer ring. `ShapeBinder` marks such a hole, and the holes nested in it,
as having no parent, and the shapes are returned without them. A debug assertion in
`src/core/extract_ogc.rs` that does not hold for these inputs is removed.

A dropped hole can leave a wrong area. This only happens where a part is thinner than a
grid step, which is about 1/2^30 of the extent: such parts are not kept reliably.

## 2. Bound the contour walk

`src/core/extract.rs`, `src/core/extract_ogc.rs`. A closed contour uses each link of the
graph at most once. A walk that takes more steps than there are links is not a contour and
is skipped. `sparq-geo` rejects the line buffers where this is known to happen.

## 3. Compute the height of a segment in a column with a division

`src/split/grid_layout.rs`. `add_segment` started from a rounded slope and counted up to the
height one grid step at a time, which could take millions of steps for a long segment.

## 4. Limit the work of splitting segments

`src/split/limit.rs`, the loops in `src/split`, `src/core/simplify.rs`. Crossings are
rounded to the grid and the segments compared again, and segments that nearly coincide can
then meet more often each time, until the memory is full. `limit::within` runs overlays
with a limit on the comparisons and the splits, and returns `None` above it. Without it
there is no limit, as before. `sparq-geo` turns `None` into an error.

## Upstream

Not yet offered upstream. Remove this directory and the `[patch.crates-io]` entry once `geo`
and `sparq-geo` use a release with these changes.
