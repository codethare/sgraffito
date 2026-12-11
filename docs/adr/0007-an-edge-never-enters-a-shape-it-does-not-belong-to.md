# 0007 — An edge never enters a closed shape it does not belong to

## Status

Accepted. Applies to every board this application draws from a model reply: a new diagram (board scope) and a
rearranged selection (selection scope).

## Context

A model never supplies coordinates (see ADR 0006): it gives topology, we give geometry. That leaves one class of
bad drawing entirely ours — an edge that leaves its parent, cuts through a third node's box, and arrives at its
child. To a reader that ink looks like part of the node it crosses, which is worse than any spacing mistake,
because a wrong line is read as a wrong statement.

The geometry is chosen in `ai::choose_layout`, which costs a small list of candidate readings (`ai::layout_kinds`)
and keeps the cheapest. Selection scope (`patch::plan`) does the same with real element boxes. Neither had any
notion of an edge entering a box.

## Excalidraw reference: `binding.ts`, `elbowArrow.ts`, `distribute.ts`

Observed behaviour: Excalidraw has **no constraint of this kind**. `alignElements` (`align.ts`) and
`distributeElements` (`distribute.ts`) only translate elements; neither looks at an edge, and a distributed
element may well end up under a bound arrow. There is no action, and no setting, that asks "keep these lines out of
those boxes".

Its nearest relatives are two different mechanisms:

- `updateBoundElements` / `updateBoundPoint` (`binding.ts`) re-terminate an arrow on the **outline** of what it is
  bound to (`getBindingGap` is `5 + strokeWidth / 2`, computed, never stored). That keeps an endpoint *on* a shape;
  it says nothing about the span in between.
- Elbow arrows (`elbowArrow.ts`, `getElbowArrowRoute`, `getElbowArrowGridRoute`) route on a grid with A* around the
  dynamic bounding boxes of other elements. That is obstacle avoidance — but at **routing** time, for one arrow
  type, on stored `points`, and triggered by a user mutation.

Data model: bindings store `{elementId, fixedPoint, mode}`; the arrow's own `points` are authoritative and the route
is recomputed eagerly when the element is mutated (`mutateElement.ts`). No layout-time cost function involves
obstacles.

Map to sgraffito: we reuse the *idea* of measuring against boxes and of setting the endpoint apart from the
outline, and we reuse the existing sampled-polyline geometry (an AI edge is already `from + bends + to`, judged as
drawn). We depart from Excalidraw by putting the constraint in the **layout choice** rather than in a router,
because our readings are a closed set of two or three geometries: choosing a clean one is cheaper than routing.

Deliberate deviations: (1) Excalidraw can leave a straight arrow across a shape and expects the user to fix it; we
prefer a different reading automatically. (2) We do not implement a general obstacle router; when no reading is
clean, one edge gets a two-corner detour, which is a heuristic, not a proof.

Verification: unit tests on the detector, a property test over realistic maps, a detour test, and a ranking test
(`src/ai.rs`); the patch path is covered by `tests/patch.rs`.

## Decision

**A piercing** is one segment of a stored edge polyline entering the *inside* of a closed shape that is neither of
the edge's two ends. The inside is the element's bound box shrunk by what the box carries of the stroke
(`width / 2 + 1`) — entering from the ink's edge, not from a line a stroke's width away — plus the one-pixel
shrink the shared segment test already applies. Touching an outline is therefore not a piercing, and an edge's own
two shapes are exempt entirely.

Counted **per edge and per box**: an edge across a column of three owes the reader three knots, and a reading that
does so loses to one that does not, whatever its width.

Candidates are compared **lexicographically**: `(pierced, score)`. `pierced` is a count of violations, not a price;
adding it to the score would let a wide clean reading lose to a narrow dirty one, which is the opposite of the
rule. Width, crossings and coverage keep their existing scale and decide only among equally clean readings.

When the chosen reading still pierces, `bend_clear` repairs the edge: two waypoints, at the points where the box
begins and ends along the segment, both standing clear of the box's farthest corner on the side away from it. Two
corners and not one, because a single apex lets both flanks graze the box's near corners.

## Consequences

Measured, and worth stating plainly: **with today's layouts, board scope never pierces.** Every reading of a set of
realistic maps (deep, wide, chain, ring, comparison, fishbone) measures zero, because the layouts place a node in a
row and its edges in the gap band. The rule therefore costs nothing at the board layer and exists there as a guard:
a future layout change that starts to cut through a node fails
`no_reading_of_a_realistic_map_pierces_a_node`.

Selection scope is where it has teeth. Real elements have arbitrary sizes, and an element between two connected
ones is exactly what a rearrangement produces; the piercing count there is taken on the board as it would be
committed (moves applied, connectors re-synced), so it judges ink rather than centres, and it enters the patch's
ranking ahead of the weaving count.

The repair is bounded: `BEND_BUDGET` edge-bends per board. A box so tightly wedged that the detour would have to
leave the map keeps its piercing rather than spawning waypoints; the log line reports `N pierced, M bent`, so a
report of a bad diagram says which side of the compensation it fell on.

Nothing about this is persisted. A bend is ordinary `points` on an ordinary connector — the same field the reader
can edit or undo, and one undo step still covers the whole commit.

## Considered options

A weight inside `Cost` (rejected: no common scale with width, and the rule is a violation, not a preference). A
general obstacle router like Excalidraw's elbow arrows (rejected for now: a router for every edge type is a much
larger change, and the candidate set is small enough that choosing is cheap). Planting coordinates from the model
(rejected before, in ADR 0006). Doing nothing at selection scope and only guarding board scope (rejected: it is
selection scope where the reported crossings appeared).
