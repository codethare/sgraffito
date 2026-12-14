# A patch may add a node, and a bare label decides what it is

A selection-scope reply writes each node as `#<id> <label>`, and ADR 0006 made that literal: `named_nodes` refused
the whole reply at the first node without an id, with the message users now report often — *"the reply named a node
without an element id: '60°' — every node's text must begin with `#<id> `, an id from the list it was given"*. The
model writes the node it is **adding** the way it writes any mermaid node, because nothing in the format says an
addition exists. ADR 0006 answered that by making one unrecognised node fatal to the turn: the drawing does not
move, and the only thing the user gets is a rule they did not know about.

A **Bare node** is resolved against the manifest instead of refused:

- candidates are the manifest's elements whose label is exactly the node's text and which no `#<id>` node of the
  same reply names;
- **none** — a new element. Its shape follows its depth in the reply's tree (depth 0 a stadium, depth 1 a rounded
  box, deeper a plain outline, the tiers the new-diagram path already uses), its text becomes that element's bound
  label, and a bound line joins it to its parent. Its id is minted at commit through `Board::append`, so the next
  request carries it in the manifest like any other element and ids stay the manifest's business;
- **exactly one** — a rename. The node is rewritten to `#<id> <text>` before layout, so it takes the
  move-and-relabel path ADR 0006 describes unchanged: that element keeps its identity and only its label changes;
- **two or more** — the reply is refused, naming the label and the elements holding it. Choosing one would be a
  choice the user cannot see, and adding one doubles a label the drawing already shares every time the reply is
  repeated.

Deletion stays out. An element the reply does not name keeps its place, exactly as before. The contract is
therefore **moves, relabels, adds; never deletes**: id, bound-label and endpoint stability survive because the only
element that gets an id is the one that had none, and it gets a fresh id from the board.

**Considered Options**

- Refuse bare nodes and retry the request once. A second round trip for a reply that often arrives broken again,
  and the retry still has no way to say "you may add this".
- Treat every bare node as new. Then a rename that lost its `#id` becomes a second copy of that element, and a
  repeated reply doubles the drawing — the failure this decision exists to prevent.
- Take the first same-labelled element. Cheap, and wrong in a way nobody can see: the label picked is not the
  element the model meant, and the element it silently moved is the one the user will not find.

**Consequences**: `ai::PATCH_PROMPT` and `patch::Manifest` both lose "it cannot create or delete one" and gain the
three resolutions; both must change together, as ADR 0006 requires. `Patch` gains the elements it creates, so
`patch.rs` mints no id itself — `Board::append` does, which is also what re-points the added elements' attachments.
A new node's position is the layout's, and ADR 0006's frame rule applies to it unchanged: the answer starts inside
the selection's frame and may grow along one axis. The tie refusal is a new message in the transcript; it is a
refusal, not an error state, so it records no undo entry.

**Excalidraw reference**: nothing to copy. Excalidraw has no model-driven board edit; its nearest machinery is
user-driven — `updateBoundElements` recomputes a bound arrow's endpoints when the *user* moves an element, and
`alignElements`/`distributeElements` translate elements and call it. A patch that adds elements has no counterpart.

**Verification**: unit tests in `src/patch.rs` for the four resolutions (no candidate, one, several, and the one
already named by id), for the depth-to-kind tiers and for the refusal message; `tests/patch.rs` for a committed new
node — its id is fresh, its label is bound, its line is attached to its parent — and for the rename path still
touching nothing but labels. The headless fake-endpoint run from ADR 0006 gains a reply with a bare node.
