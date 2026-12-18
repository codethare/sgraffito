# An AI answer waits for Accept before it lands

The AI panel used to commit a completed answer as soon as it arrived: a watched stream committed in
`pump_ai`, and an unread answer committed when its conversation was opened (`settle_ai`). The preview
was honest while it streamed, but by the time the reader could look at the finished map it was already
board content, and only `Ctrl+Z` could refuse it. A **Patch** could rearrange the selection the same
way, and `Ctrl+L` could even commit a new arrangement without asking.

Thinoda's typed-edit work (`docs/AI-ISSUE-180.md` in AxelWol/Thinoda) makes the opposite choice: the
model's answer is a proposal, nothing applies until the reader accepts it, a changed document makes a
pending result stale rather than silently rebasing it, and the panel states what data a request sends
and what it leaves out. sgraffito takes that shape without taking Thinoda's JSON operation envelope or
its handled-id protocol.

## Reference

- Thinoda `docs/AI-ISSUE-180.md`: review and consent before applying, document revision as stale, a
  context disclosure that names included and excluded data.
- sgraffito ADRs 0006–0012: the Mermaid **Reply** contract, the **Element manifest**, **Patch**
  validation, **Fit** and the **Repair round** loop are unchanged.
- Excalidraw has no model-driven board edit to compare against; the interaction is ours.

## Observed behaviour

- When a **Reply** finishes structurally and passes validation, its preview stays on the board and the
  answer is a **Pending reply**: nothing is in the document yet.
- The panel's primary control becomes **accept** and a **discard** control stands beside it.
  `Ctrl+Enter` accepts, `Esc` discards the pending reply and keeps the panel open (a second `Esc`
  closes the panel as before), and typing a new prompt and pressing `Enter` drops the pending preview
  and sends the new request. Pressing `Enter` with an empty input while a reply is pending does
  nothing, so an accidental press neither sends an expansion nor discards the answer.
- The preview survives closing and reopening the panel; closing the panel does not accept, discard or
  cancel it. An answer that finished while its conversation was closed is still pending the first time
  it is opened, never committed on open.
- `Accept` when the board still reads exactly as it did when the request was sent commits the preview
  as one undo step and selects the elements it placed (the existing commit behaviour). `Accept` after
  the board changed — hand-drawn ink, a deletion, undo/redo, a label edit, another AI commit — is
  refused with a message in the transcript, the preview is dropped and nothing is recorded in the
  undo history. A changed or cleared **Selection** is not document content and does not stale the
  reply: the **Element manifest** is what the reply names, captured when the request was sent.
- `Discard` drops the preview and the captured seed, leaves the transcript and the document untouched.
- `Ctrl+L` while a reply is pending re-lays the pending preview in the next arrangement without
  committing; when no reply is pending and the last answer is already committed, it lays out the next
  arrangement as a new **Pending reply** instead of committing it. It never asks the model again.
- The panel carries a **Context disclosure** line, updated with the input and selection it would send:
  prompt length, earlier-message count, the manifest's element count and label cap (or selected-shape
  count before a manifest exists), selected-text length when a **Seed** exists, and the endpoint host
  (or that none is configured). A second line names what is never sent: other elements, notes, image
  pixels and undo history.
- A pending **Patch** adds one summary line naming its change counts, `Moves N · Renames N · Adds N`
  (`No change` when the plan is empty). A pending new diagram relies on the preview and the accept
  control; it has no operation list to review.

## Data model

- `Board::fingerprint(&self) -> u64`: a digest of the board's serialised content (the same fields the
  store writes: strokes, texts, shapes and notes, inside their vectors' order). Derived at request
  send and at accept; never persisted, never part of the file's version.
- `Session.sent_board: Option<u64>`: the target board's fingerprint frozen when the request was sent;
  carried through automatic repair rounds because they ask the same question against the same board.
- `Session.pending: Option<Pending>` where `Pending { board: u64 }`: the answer is complete and its
  preview waits for Accept or Discard. Nothing else about the preview is persisted; it lives only in
  memory with the rest of the conversation.
- `AiView` carries `pending: bool`, `summary: Option<String>` and `disclosure: String` to the renderer;
  the app computes the disclosure from the live input, selection, manifest/seed and resolved endpoint.
- No file-format field is added.

## Geometry/algorithm

- Layout, routing, **Fit** and the **Repair round** loop are unchanged. Accept does not re-plan: it
  commits the preview the reader saw. The stale check runs before the commit and compares only the
  board fingerprint; a stale answer is never re-laid-out onto the new board.
- `Ctrl+L` reuses the same parse-and-plan path as completion, with the next arrangement pinned, then
  stores the result as a pending preview instead of committing it. For a new pending preview created
  after a previous Accept, the fingerprint is captured when that preview is made.
- Nothing about the model's reply changes: it still names topology, content and order, never
  coordinates or routes.

## Rendering

- The panel gains a summary row (a pending Patch's counts) and a disclosure block (two lines wrapped to
  the panel) between the transcript and the input plate; the transcript's window shrinks by the fixed
  height. The layout value names both rectangles so drawing, hit testing and damage stay one value.
- The send slot says `stop`, `accept` or `send` for the three states; **discard** is drawn beside it
  only while a reply is pending and is hit-tested only then. The `accept` control uses the accent fill;
  `discard` uses the muted button fill.
- The hint line under an empty transcript stays as it is; the disclosure is always drawn while a panel
  is open.

## Undo/selection/persistence

- Only `Accept` changes the document, and the existing commit functions still record exactly one undo
  step per accepted answer or accepted `Ctrl+L` switch. `Discard`, stale refusals, view switching while
  pending and closing the panel record no undo and touch no document.
- After an accepted answer the selected elements are the ones the commit already selected. Nothing
  about pending state, fingerprint or disclosure is saved, exported or written to the recovery store.
- The transcript is still memory-only; the disclosure sends no new data and removes none.

## sgraffito mapping

`Board::fingerprint` sits beside the existing `Board` serialisation in `src/canvas.rs`; `Pending` and
the `sent_board` field live in `src/ai.rs` beside `Session`; `src/patch.rs` gains a `summary` helper
over the existing `Patch` lists; `src/app.rs` replaces the two auto-commit calls with a pending
transition and adds `accept_ai`, `discard_ai` and a stale refusal; `src/input.rs` routes the new keys
and the discard click; `src/render.rs` lays out and draws the two new rows and the discard control.
No new dependency, file-format change or wire-contract change is involved.

## Deliberate deviations

- **Whole-answer Accept, no per-operation checkboxes.** sgraffito's layout, routing and **Fit** are
  computed for the whole tree or rearrangement; accepting a subset of nodes or moves would need a
  second planner and could leave a tangled drawing. Thinoda's operations are independent because its
  applier places each new object itself; here the answer is one coherent drawing.
- **No opaque handles.** The manifest already limits a **Patch** to the selected **Closed Shapes**,
  and the model can only name what the request carried; an opaque handle layer would add a parser and
  a policy layer without changing what a reply can reach.
- **A changed selection is not stale.** The **Selection** is transient interface state, not board
  content, and the request's target set is frozen in its **Element manifest**; clicking the canvas
  while an answer is pending must not throw the answer away. Only a content change of the board (or
  its disappearance) makes a reply stale.
- **No context dialog per send.** The disclosure is a permanent, live line in the panel. A modal
  confirmation on every `Enter` would break the `I → type → Enter` flow; the send action remains the
  consent, and the disclosure states exactly what it sends and leaves out.
- **Chat and providers are out of scope.** The panel still only draws diagrams and patches; no
  display-only chat, local history, provider presets, native CLI providers or embeddings are added.

## Verification

- `cargo test` covers: `Board::fingerprint` changes on each kind of board edit and stays equal without
  one; `patch::summary` counts moves, renames and adds; `context_disclosure` wording and counts for
  board and selection scopes, truncated manifests and no endpoint; panel layout keeps summary,
  disclosure, discard and accept inside the card and hit-tests discard only while pending; render
  tests prove the disclosure, summary and discard control draw pixels in their rectangles.
- A headless sway smoke (`scripts/smoke-patch.sh` updated, plus a fake-endpoint accept sequence) proves
  the board file is unchanged after the answer finishes, then changes only after `Ctrl+Enter`, and
  that `Discard` or a board edit between send and accept leaves it unchanged.
- Existing AI tests (`tests/ai.rs`, `tests/patch.rs`, `src/ai.rs`) stay green: the contract, layout,
  repair loop and refusal rules are unchanged.
