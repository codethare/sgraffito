# An AI reply names existing elements, and a selection-scope answer moves them instead of redrawing

> The "nothing is created" rule below is amended by
> [ADR 0009](0009-a-patch-may-add-a-node.md): a node written without an id is resolved as a rename or a new
> element, and deletion is still out of scope. The rest of this record stands.

The AI panel has two scopes. `Board` asks for a new diagram and adds it to the board; `Selection` asked for the
same thing, so the answer replaced the selected elements with a freshly drawn copy. The model never saw the
board — `request_body` sends only the message history plus, in the seed, 800 characters of the selection's
text — so it could not keep a layout, and every follow-up in a selection scope redrew the whole selection.

The protocol now has **one reply shape and two targets**. A reply is still exactly one fenced `mermaid` block;
`Scope` decides what its nodes are:

- `Board`: the nodes are new elements, which is what the panel has always done.
- `Selection`: the nodes **name existing elements by id**, and applying the reply **moves** those elements into
  the arrangement the reply describes. Nothing is created and nothing is deleted.

The request carries an **element manifest** for a selection: one line per element, `id | kind | label`, with the
label's newlines flattened to spaces and cut at 40 characters. The prompt tells the model to write a node as
`#<id> <label>`, so the id is read from the node's own text and needs no extension to the mermaid grammar. The
manifest is captured when the request is sent, not when the panel opens, and the whole block — truncation
notice included — is capped at 4000 bytes; a manifest that was cut says so, so a reply that leaves something
out is read as leaving it alone rather than as forgetting it. The manifest lists the selection's **Shapes**
only: a note or a free text has no stable id of its own, so it is not a target and never moves. A selection
without a shape refuses, in the transcript, rather than falling back to drawing a new diagram.

A reply is applied only when all four hold:

1. every node names an id the manifest carried, and no id names two nodes;
2. every selected element the reply does not name keeps its place, so a patch cannot nudge what it did not name;
3. the result starts inside the selection's frame; the arrangement that fits is preferred, and when none fits
   the smallest overflow wins instead of refusing — the frame is the starting range, not a fence, because
   "keep the answer in the selection" is about not painting over the board;
4. the geometry is ours. The reply gives topology and the model never gives coordinates: the arrangement is
   chosen from the same candidate kinds the new-diagram path uses, costed by where it lands (fitting, then
   narrower). The layout model sizes a node from a text tier and clamps it, which a 500 px element would beat,
   so the placed elements are then spread against their **real** boxes until none overlap. The reply's block is
   the **last** fenced `mermaid` block, the same rule the diagram path already uses so a correction replaces an
   earlier attempt.

First version: **move** and **rewrite a label's text**. `add` and `remove` are out — they would change element
identity, so bound labels and line endpoints would drift, and "one undo step back to the same ids" could no
longer be checked.

A refused reply is not applied and records no undo entry; the transcript keeps one line saying which id or which
rule failed, so the user can ask again with the reason in view. An accepted reply is a single undo entry: the
preview draws shifted copies on the overlay and the document is touched once, at commit. `Esc` discards the
preview; the document never saw it.

This is a deviation with no precedent to copy. Excalidraw's equivalent of moving bound elements is
`updateBoundElements`, which recomputes endpoints when the **user** moves something; nothing there asks a model
to change the board, and its arrow geometry is eager-stored points rather than model output. So the code carries
the same shape as `space`: an offset map, `sync_connectors`, one record — and the prompt states the boundary the
model must not cross (no coordinates, no new elements).

**Consequences**: a selection-scope follow-up is cheap and legible — the drawing keeps its content, and only the
arrangement moves. The assistant cannot grow the drawing, so "add a third branch" needs the user to draw the
branch first; that is the deliberate trade for stable ids. The manifest is the request's only view of the board,
so the prompt and the manifest must stay in step: the format lives in `patch::Manifest` and `ai::PATCH_PROMPT`,
and both are changed together. Cycling the arrangement without asking again (`Ctrl`+`L`) re-runs `patch::plan`
with another kind pinned, because the diagram path would create nodes.

**Excalidraw reference**: `packages/element/src/binding.ts` (`updateBoundElements`, `getBoundPointUpdates`),
`packages/element/src/align.ts` and `distribute.ts`, `packages/element/src/elbowArrow.ts`,
`packages/element/src/shape.ts` (line/arrow shape generation).

**Observed behaviour**: there is nothing to observe for this feature because Excalidraw has no model-driven
board edit. Its nearest machinery is user-driven: `updateBoundElements` recomputes a bound arrow's endpoints when
the user moves an element, and `alignElements`/`distributeElements` translate elements and then call it. Arrow
geometry is eager: `mutateElement` routes an elbowed arrow through `updateElbowArrowPoints`, the A* route is
written into `element.points`, and the renderer draws those stored points.

**Data model**: Excalidraw stores `startBinding`/`endBinding` as `{ elementId, fixedPoint, mode }`; the gap
(`5 + strokeWidth / 2`) is computed, never stored. sgraffito stores the same idea in `Attachment { shape, at }`,
and a patch writes nothing new: it moves existing elements, so ids, bindings and labels survive.

**Geometry/algorithm**: ours, not the model's. See decision point 4; the spread pass is the part that makes a
real element's size authoritative over the layout's clamped node model.

**Rendering**: a patch preview is drawn on the overlay, and the raster leaves the committed originals out through
`overlay.ai_preview_skip` — the list `Board::patched_preview` returns with the changed elements, so what is hidden
and what is drawn cannot disagree.

**Undo/selection/persistence**: one applied reply is one undo entry, applied only at commit; a refused reply
records none. After a commit the moved elements are the selection. Nothing about a patch is persisted beyond the
ordinary element positions and labels.

**Deliberate deviations**: the model never gives coordinates (Excalidraw's layout actions do their own geometry,
but from user actions); a patch cannot add or remove elements, which Excalidraw's tools obviously can.

**Verification**: `src/patch.rs` unit tests (manifest, plan, refusals, idempotence, large-element spread),
`tests/patch.rs` (move, label, bound line, preview/skip, clipping), an `ai` test proving the manifest reaches the
system turn, and a headless sway run against a local fake endpoint that drives a real selection-scope request and
checks the committed board by id (`scripts/smoke-patch.sh` once landed).

**Considered options**: a JSON patch language (more expressive, but a second parser, a second validator and a
second set of failure messages, for edits this version does not perform); model-supplied coordinates (the model
cannot know glyph widths, so the result would need clamping and would still look wrong); and keeping the
existing "redraw the selection" behaviour with better placement (it was the reported problem).

## Amendment: connectors ride along, and the layout's spacing is the only spacing

Two field reports changed the shaping of a patch, and both were about *what a patch is allowed to own*.

A **connector is not a patch target**. `Line`/`Arrow` used to enter the manifest like any other shape, so a reply
could name one; the planner then gave it a node of its own and moved it by its box centre, which drags the end
that is bound to nothing off the shape it was drawn to. A table containing two long thin lines also stretched out:
those "cells" were as wide as the lines are long. The manifest now carries closed shapes only. A reply that names
a line is refused with the same "which the selection does not hold" message, because to the planner it is not in
the list. This is stricter than Excalidraw, where an arrow is a first-class element with its own `points`; here a
connector's geometry *is* its two attachments, so it has nothing to arrange.

**The layout's gap is the gap.** `spread` was called with the document's 32 px spacing on top of a layout that had
already spaced the elements, so any pair the layout left at 32 (a table) or where a real box was larger than the
text tier it was measured as came out one gap wider, and the extra compounded down a row. `spread` now enforces a
2 px clearance only: it exists to stop two real boxes from touching when an element is much larger than the size
the layout assumed, not to impose a distance the layout did not choose.

**A weave is worth a swap.** Candidate kinds are scored `(fits, crossings, overflow, width)`, and before moving
anything the planner permutes equal-sized elements' places while that strictly lowers the number of bound lines
drawn across each other. Places are permuted, never re-spaced, so the spacing above is unaffected. Excalidraw has
no equivalent: its `distributeElements` never re-orders, and an elbow arrow reroutes *around* what is in the way
rather than moving the things it connects.
