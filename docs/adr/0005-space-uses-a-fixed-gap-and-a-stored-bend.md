# Spacing a selection is a fixed gap, and the bend it draws is a stored vertex

`S` on a selection lays the closed shapes it holds out with equal gaps and re-terminates the lines bound to
them. Excalidraw has no equivalent to copy: its `distributeElements` takes only `{space: 'between', axis}`,
derives the step from the selection's own bounding boxes, and has no gap input at all; both align and
distribute only call `updateBoundElements`, which moves a bound arrow's endpoints and never bends it; and
its arrow style (`round`) is a property of stored points, not something a layout action writes. So the
feature is a deliberate deviation in both halves, and the code has to say so.

The gap is a constant **32 logical pixels**, not a parameter: a gap the user can dial would need a place in
the interface and a way to change it, and `[`/`]` already mean size here. The group is anchored by its
**bounding box's centre**, so pressing the key twice changes nothing the second time. The axis follows the
selection's own spread (`Shift` forces vertical) rather than being a second key to press. Participants are
the closed **Shapes** — circle, rectangle, diamond, image — **and Notes**, which are closed to the eye but
are not Shapes, so the geometry has to union both element types.

A line bound at both ends re-terminates through `sync_connectors`, which already recomputes endpoints from
`Attachment { shape, at }`. Only a line whose straight form would cross a closed shape of the batch gains
**one interior vertex**, at the midpoint of its new segment, offset perpendicular by 12% of that segment's
length (capped at 40 px), on the side that moves it farther from the box it avoids (`Shape::id`'s parity
breaks a tie), with `roundness = Some(2)` so the renderer's existing Catmull-Rom draws it as an arc; the
vertex and the style are written in the same undo step. Nothing is clamped to the viewport and the
view does not zoom to fit.

**Considered Options**

- Derive the gap the way Excalidraw's distribute does. Equalising to whatever the extremes allow means the
  same key press can never tidy a layout whose outliers are far apart, and the result depends on the most
  distant shape rather than on a number the user can predict.
- Derive the bend at render time, gated on `roundness`. No stored geometry and it adapts when a box is
  dragged later, but `Round` already exists as a user-facing style and today it cannot bend a two-vertex
  line, so this would silently change what that control means. It also has no precedent: Excalidraw stores
  `points` and recomputes elbow routes *eagerly* into them (`mutateElement` → `updateElbowArrowPoints`).
- No bend at all. Strictly precedented — alignment in Excalidraw only re-terminates — but a line that ran
  through a box would keep running through it, which is the case the request was about.
- Clamp the result into the viewport or zoom to fit. Either one turns "fixed gap" into a promise the app
  quietly breaks, and the document is unbounded anyway.

**Consequences**: the stored vertex does not follow later moves — the endpoints keep following their shapes
and the line stretches through the fixed bend — which is exactly how Excalidraw's non-elbow bound arrows
behave. `Shape::points` already existed, so no schema change and no version bump. Because `space` also
writes `roundness`, it is not a purely positional action: undo has to cover the style change, and the README
has to say so, or a reader will assume only coordinates move.

## Amendment: the run never lands on a shape it did not hold

The first version only packed the selection. Because the run is centred on the selection's own box, packing
pulls the shapes together, and anything standing between them — a shape the marquee never reached — ends up
under a participant. That is how `space` produced overlaps: not between the shapes it moved, which are
laid out end to end, but between a moved shape and a neighbour it was packed onto.

The rule now is that a closed shape the selection does not hold is kept out of the run's way, as far as a
short nudge can. Excalidraw
has no equivalent: its `distributeElements` packs a selection and stops, with no collision pass, so a shape
under the run stays under it. This is therefore a deliberate departure, and the only part of `space` that can
move an element the user did not select; a connector riding such an element is routed against every closed
shape on the board, not only the selection.

**Considered Options**

- Slide the run clear as a block, and give ground with the shapes only when no slide fits. Preserves the
  gaps by construction, and it was the first answer, but the slide has to clear *every* closed shape on the
  board, so a small obstacle on the far side of the row moved the run by hundreds of pixels — reported as
  the drawing stretching like rubber.
- Push the shapes in the way as one rigid train per side, far enough to clear the whole board. Keeps the
  pushed shapes' own distances, but it is the same long-move problem from the other side: a 60 px wall under
  a row travelled 202 px.
- Resolve every pair by half, both sides moving. Reads as "each repels" most literally, and it would drift
  the selection's anchor and its gaps on every press, so the row a user asked to be even would come out
  uneven wherever a neighbour interfered.
- Leave the overlap alone. Honest, and it is what the rule does when the move is too long, but on its own
  it drops the request: shapes that nearly coincide must repel.

**Decision**: the shape in the way is what moves, by the shorter of its two exits — along the run's own axis
when that is short enough, across it otherwise — and its displacement is bounded by
`SPACE_REPEL_LIMIT` (three gaps, about one shape). Two things bound the choice: an exit whose landing place
would put the shape within the clearance of a third shape is a dead end, and the other exit is tried; and a
shape the press cannot clear within the limit is left where it is while the rest are still seen to. Because
the exit is measured against the run's whole box rather than one participant, a shape under the middle of the
row leaves the row instead of shuffling from one participant to the next. The selection does not move at all:
its place and its gaps are exactly what the packing computed.

**Consequences**: a press moves the smallest thing by the smallest distance that separates it, which is what
makes the result read as a nudge rather than a rearrangement. The promise is therefore bounded and best
effort, not absolute: one gap along the axis, the run's own place unchanged, no shape nudged onto another,
and no overlap resolved at a cost above three gaps — a backdrop the run has landed inside stays under it,
rather than the drawing being yanked to get it out. A connector riding a shape that moved is routed against
every closed shape. A press that changes only the shape in the way still records an undo entry, because the
document changed.
