# A generated diagram is refused rather than drawn tangled

A new diagram from the AI panel arrived with its edges crossing each other, and sometimes on top of what the
board already held. The rules were there, but three of them were prices rather than rules: an edge crossing
another cost 180 px of width, landing on existing content cost 2 per overlapped pixel of width, and when no
candidate was clean the least bad one was drawn. A price is a rule that can be bought, and on a forty-node map
the budget was there to buy it.

**Crossings join piercings.** `Fit::rank` is `(pierced, crossings, score)`: a reading with no edge through a
box and no edge across another beats any reading that has either, whatever the difference in width. The score
(width, and how much of the board it covers) only breaks ties among readings that are already clean.

**Covering the board costs.** `OVERLAP_COST` goes from 2 to 20, so a map that lands on existing content costs
about ten times what it did: with a free place anywhere in reach the free place wins, and on a full board the
reading still lands somewhere rather than being refused for lack of room.

**No clean reading is a refusal.** When every candidate arrangement has at least one crossing, the answer is
not drawn: it is refused, with the count in the transcript and a line saying the map is too dense to draw
without one. This is the same shape as the patch path's refusals — a refused reply is not applied and records
no undo entry — and it is what makes "no crossings" a rule rather than a preference. It also applies to
`Ctrl`+`L`, which draws the same answer again: a reply that could not be drawn once cannot be drawn by cycling.

**An attachment lands on the outline, not on the box.** `Shape::attachment_point` projected an edge's end onto
the box's rectangle, ignoring `roundness`. A line arriving diagonally at a stadium — the AI map's root — or at
a rounded branch landed on the corner of the box, which for a rounded figure is outside the drawn curve, so the
line visibly stopped short of the shape it was bound to. The projection follows the figure now, which is a fix
for every rounded shape on a board, not only for a generated map.

**Considered Options**

- Keep crossings priced and raise the price. Cheapest, and leaves the same hole: a big enough map still buys a
  crossing, so the answer to "why is this tangled" stays "because it was allowed".
- Make covering the board absolute, with a search for a free place. The free-place step (`free_place`) already
  slides a map off what it finds; making the rule absolute needs a search that does not exist, and a board with
  no room left has no defined answer.
- Draw the least-crossed reading when nothing is clean. This is what the refusal replaces: it always produces
  a picture, and the picture is exactly the one the report complained about.

**Consequences**: `choose_layout` answers a `Result`, because "no arrangement can be drawn" is now one of its
answers; the panel shows it in the transcript like any other refusal, and the prompt gains the advice that a
dense map is the thing to avoid. `Fit`'s rank gains a term, so every layout choice on the board path moves to
the stricter ordering — the patch path already ranks this way and is unaffected. `bend_clear` still repairs up
to three piercings after the choice, which is a heuristic and stays one: it is the answer to "every candidate
cuts through something" that a crossing has instead refused. The attachment fix changes the geometry of every
bound line on a rounded shape, so the existing binding tests are the check that nothing else depended on the
box corner.

**Verification**: unit tests for the rank ordering (a clean wide reading beats a narrow crossed one), for the
refusal and its message, and for the overlap weight (a free place is chosen over a nearer covered one); a test
that an edge attached at 45° to a stadium ends on the curve and not on the box corner; the headless
fake-endpoint run from ADR 0006 with a reply dense enough to be refused.
