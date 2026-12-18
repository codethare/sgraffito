# sgraffito

A drawing surface on the Wayland wallpaper layer: one document, a board per named drawing, and a rail of
tools beside it.

## Language

**Board**:
One named drawing surface — `Board 1`, `ideas` — holding the elements drawn on it. The **Doc** holds the
boards and names the active one.

**Shape**:
An element placed by two corners and turned by an angle: a rectangle or circle, a line or arrow, or an
**Image**. A shape carries the only stable element id, so a line's attachment can name one and follow it
when it moves.
_Avoid_: element, item, object

**Image**:
A **Shape** that paints the pixels of one **Asset** inside its box rather than a stroke or a fill. Its box
resizes in proportion by default and `Shift` frees the ratio.
_Avoid_: picture, bitmap, photo element

**Asset**:
The pixels of one picture, named by a hash of its bytes, so a board can hold an **Image** without holding
the pixels and two **Images** of the same picture agree on one name.
_Avoid_: file, blob, texture, image data

**Doc**:
Every **Board** the document holds, and the name of the one that is active.

**Selection**:
The elements the select tool holds on one board — what a drag, a resize, `duplicate` or `space` acts on. A
selection can mix every kind of element.
_Avoid_: group (a selection is not grouping; picking a container does not pick what is inside it)

**Closed Shape**:
A **Shape** with an inside — a circle, rectangle, diamond or **Image** — whose outline a line's end can
name.
_Avoid_: box, container, node, frame

**Linear Element**:
A **Shape** drawn as a polyline — a line or an arrow — with its two ends in the shape and any bends held
between them.

**Bound Line**:
A **Linear Element** whose end names a **Closed Shape**: that end stays on the shape's outline while the
shape moves.
_Avoid_: connector, edge, link

**Attachment**:
One end of a **Bound Line** stored as a point on a **Closed Shape**'s outline; the line follows the shape
when it moves or is transformed.
_Avoid_: snap, magnet

**Magnet**:
The pointer-time snap that puts a free end of a **Linear Element** on a **Closed Shape**'s outline while it
is drawn or dragged. It acts only during that pointer gesture; an AI arrangement never uses it.
_Avoid_: magnetic binding, snap attachment

**Note**:
A sticky note — a coloured square holding text. It has an inside, but it is not a **Shape** and no line's
end can name it.

**Gap**:
The space `space` leaves between adjacent **Closed Shapes** of a **Selection**.
_Avoid_: margin, padding, inset

**Card**:
The controls a **Selection** puts on the canvas: `edit`, `duplicate`, `space`, `move to board` and `ai`. It
arrives with a selection and stays through one closing fold after the selection is given up.
_Avoid_: toolbar, action bar, menu

**Hint**:
A one-line description of what a **Card** control does, opened by a pointer that rests on it.
_Avoid_: tooltip, tooltip text

**Background Reply**:
A **Reply** still arriving for the conversation that asked, while the panel is closed or showing another one.
It is never cancelled by looking elsewhere; it lands only when its conversation is opened.
_Avoid_: async answer, detached request

**Piercing**:
One segment of a **Linear Element** passing through the inside of a **Closed Shape** that is not one of its
two ends. Counted per edge and per shape in the way; touching an outline is not a piercing.
_Avoid_: overlap, crossing (a crossing is two edges meeting, a piercing is an edge entering a shape)

**Crossing**:
Two **Linear Elements** of one drawing whose stored routes pass through each other. Counted per pair, like a
**Piercing**; an edge that only meets another at a shared node is not a **Crossing**.
_Avoid_: overlap, tangle (a tangle is what several crossings read as)

**Fit**:
A candidate arrangement of a **Reply**, judged first by whether it has any **Piercing**, then by how many
**Crossings** it draws, and only then by its cost. A clean reading outranks a cheaper dirty one, whatever the
difference in size, and an arrangement with no clean candidate at all is refused rather than drawn.

**Layout hint**:
The optional `%% sgraffito layout: <kind>` line in a **Reply**; it adds the fitted arrangement to the
candidates, but **Fit** chooses among them and may override it.
_Avoid_: layout directive, layout instruction

**Repair round**:
One automatic re-ask after a **Reply** fails structural or layout validation, carrying the reason back to
the model; at most two follow the first attempt, and a still-invalid **Reply** is refused.
_Avoid_: retry, correction

**Reply**:
What the assistant answers with: prose, then at most one fenced Mermaid block — a `mindmap` or a tree-shaped
`flowchart` — and nothing after it. The block names structure, content and order, never coordinates or
geometry.
_Avoid_: response, answer, message

**Pending reply**:
A finished **Reply** whose diagram or **Patch** preview is on the board but has not been added to the
document. It becomes content only on **Accept**; a newer request, **Discard** or a refusal drops it,
and the transcript keeps its text.
_Avoid_: draft, proposal, uncommitted answer

**Accept**:
The one action that turns a **Pending reply** into document elements: one undo step, and, for a new
diagram or a **Patch**, the elements it placed become the **Selection**.
_Avoid_: commit, apply, insert

**Discard**:
Drop a **Pending reply**'s preview without touching the document; the transcript keeps the exchange.
_Avoid_: cancel, reject, close

**Stale reply**:
A **Pending reply** whose **Board** no longer holds what it held when the request was sent. Asking to
**Accept** it is refused and nothing is applied: no re-layout, no retry, no silent rebase.
_Avoid_: outdated, expired

**Context disclosure**:
The panel's own line naming what a send carries — prompt, earlier messages, element manifest, selected
text, endpoint host — and what it leaves out: other elements, notes, image pixels and undo history.
_Avoid_: consent dialog, privacy notice

**Target**:
What a **Reply**'s block is applied to: new elements on a board, or the existing elements a **Selection** holds.
_Avoid_: mode, scope (that is which panel is looking), sink

**Element manifest**:
The list a request carries of the elements a **Selection** holds — their id, kind and label — which is how a
**Reply** names them. Captured when the request is sent.
_Avoid_: inventory, list, context

**Patch**:
A **Reply** aimed at existing elements: it moves them into an arrangement, rewrites their labels and may
add a **Bare node**, but never deletes one.
_Avoid_: diff, edit, update

**Bare node**:
A node of a **Patch** written without `#<id>`. It is the one existing element whose label matches it, which
makes it a rename, or a new element when nothing matches, or a refusal when several do.
_Avoid_: unmarked node, unnamed node, new node (that is only one of its three readings)

**Frame**:
The bounding box a **Selection** occupied when a request was sent. A **Patch** starts inside it and may grow
along one axis when the arrangement cannot fit.
_Avoid_: bounds, region, viewport
