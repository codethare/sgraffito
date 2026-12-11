# An AI reply names existing elements, and a selection-scope answer moves them instead of redrawing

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
label cut at 40 characters. The prompt tells the model to write a node as `#<id> <label>`, so the id is read
from the node's own text and needs no extension to the mermaid grammar. The manifest is captured when the
request is sent, not when the panel opens, and is capped at 4000 bytes; a manifest that was cut says so, so a
reply that leaves something out is read as leaving it alone rather than as forgetting it.

A reply is applied only when all four hold:

1. every node names an id the manifest carried, and no id names two nodes;
2. every selected element the reply does not name keeps its place, so a patch cannot nudge what it did not name;
3. the result lies inside the selection's frame, grown by one `SPACE_GAP`; when the arrangement genuinely does
   not fit, the frame is allowed to grow along the layout's main axis — the frame is the starting range, not a
   fence, because "keep the answer in the selection" is about not painting over the board;
4. the geometry is ours. The reply gives topology and the model never gives coordinates: the arrangement is
   chosen by `choose_layout`/`cost` from the same candidates the new-diagram path uses, and the element's own
   measured size replaces the estimated node size.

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
so the prompt and the manifest must stay in step: a change to the format is a change to both, in one place
(`ai::manifest`).

**Considered options**: a JSON patch language (more expressive, but a second parser, a second validator and a
second set of failure messages, for edits this version does not perform); model-supplied coordinates (the model
cannot know glyph widths, so the result would need clamping and would still look wrong); and keeping the
existing "redraw the selection" behaviour with better placement (it was the reported problem).
