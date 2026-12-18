# AI arrangements judge every affected linear element by its actual route

AI arrangements of a **Selection** — creating new nodes or rearranging the selected closed shapes — could
leave closed shapes and linear elements criss-crossing. The pointer **Magnet** was suspected, but it is not
on that path: `snap_connector` and pending links belong only to drawing and dragging gestures, while AI
planning and committing preserve existing **Bound Line** attachments through `sync_connectors`. The real
gaps were that Patch ranked only the old bound-line pairs at centre-to-centre straight segments, ignored
newly added edges until `land`, and had no final refusal rule for line-line crossings or a remaining
piercing.

The Magnet stays pointer-only. AI arrangements never invoke it, and no global disable is added. A
Bound Line keeps its stored Attachment to its Closed Shape and follows it; the fix is in the arrangement
rules, not in detaching bindings.

Piercing and Crossing are judged on actual routes. `crossings_involving` and `piercings_involving` walk
every `Line` and `Arrow` shape's stored route (sampling sparse rounded curves as the renderer does), count
a Crossing per pair of linear elements even when they share an attached node, and ignore only endpoint
contact. Piercings count the actual route entering any Closed Shape. A Patch applies its moves, labels,
added nodes and edges, connector sync and `bend_clear` on a candidate clone first, then counts violations
where at least one participant is affected by the Patch (moved or added shape, or a linear element whose
geometry changed); fully untouched pre-existing tangles elsewhere on the board do not block it.

Fit is lexicographic and final. A Patch ranks candidates by `(pierced, crossings, fit, overflow,
width)` and the new-diagram path ranks by `(pierced, crossings, cost)` after routing and `bend_clear`.
If the cleanest final reading still has a Piercing or Crossing it is refused: the existing **Repair
round** loop gives the model up to two corrections, and a still-dirty answer commits nothing and records no
undo entry (ADR 0011). View switches stay pinned to the requested arrangement and do not ask the model.

**Considered Options**

- Disable magnetic snapping during AI work. Rejected: the AI path never calls the magnet, so it fixes
  nothing and breaks the pointer-facing meaning of the switch.
- Detach or freeze Bound Lines while rearranging. Rejected: an Attachment is the document's semantic link;
  freezing it would leave lines pointing at where shapes used to be and usually create more crossings.
- Keep centre-to-centre pair counting. Rejected: bent routes, arcs, Arrow shapes and added edges can cross
  without their endpoint chords doing so; the rule has to read the ink the renderer draws.

**Consequences**: `crossings_of` and `piercings_of` are wrappers over the `_involving` variants, Patch
planning clones and lands each candidate to score it, new diagrams re-check `bend_clear`'s output before
returning, and refusal messages name the piercing/crossing counts. ADR 0010's clean-first rule now covers
Patch and added edges as well. A bound connector whose shapes a Patch moves takes the arrangement's route
for its endpoints — the layout's interior vertices and leave/arrive directions, translated with the
arrangement; a connector with no layout edge for its pair drops its stale vertices so it can be re-bent as
a chord. Leaving the old arrangement's channel bends in place made the moved connector wander through the
new boxes and across its neighbours, so every selection rearrangement of a routed diagram failed through
the repair loop.
