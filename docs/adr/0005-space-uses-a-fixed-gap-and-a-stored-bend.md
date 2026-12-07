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
