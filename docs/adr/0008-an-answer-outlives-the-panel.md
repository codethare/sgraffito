# 0008 — An answer outlives the panel

## Status

Accepted.

## Context

The panel was a view and a request at once: `close_ai` aborted the stream, a board switch aborted it, opening
the other conversation of the same board aborted it, and locking the screen aborted it. Every one of those is a
gesture about *looking*, not about *asking*, and a reader who closed the panel to get on with something else lost
the answer they had just paid for. The request already belonged to a `(board, scope)` conversation — deltas are
routed there, not to whatever is on screen — so the only thing tying it to the panel was the abort.

## Excalidraw reference: none; the nearest precedent is the editor job

Excalidraw's AI panel has no background answer: closing the panel is the end of the request, and there is no
mark anywhere saying a request is running. The precedent that does exist is the editor-job model (a terminal
command, a VS Code task, a language server's index): the job belongs to the place that started it, not to the
view; finishing it does not steal focus, and the view shows a mark until someone looks.

Map to sgraffito: the conversation is the job's owner (it already is, by key), the rail's AI block is where the
mark lives, and *looking* is what applies the result. Deliberate deviation: an editor job writes its output as it
runs, and we do not — a document that changes while nobody is looking is exactly the surprise this repository's
patch work has been avoiding.

## Decision

**Closing is not cancelling.** `close_ai`, a board switch, switching between a board's two conversations, and
locking the screen all leave a request in flight. Exactly three things still stop one: the stop control, a
failure, and the process exiting.

**One request at a time.** `send_ai` still refuses while anything is in flight, but says so — which board is busy
— instead of returning silently, because the busy conversation may not be the one on screen.

**Nothing lands behind the reader's back.** A completion whose conversation is not the one on screen and open is
recorded only: the answer stays in the transcript, `unread` is set on that conversation, and no shape, patch or
undo entry is created. `settle_ai` is what applies it — drawing the diagram and committing it in one undo step —
and it runs when the conversation is opened, which is the moment the reader chooses to look. A failure is read
the same way; opening clears the mark.

**The rail says what is happening.** `ai::Attention` is `Idle`, `Working`, `Done` or `Failed`, read across every
conversation, so a request on another board still shows. The mark is drawn on the rail's `more` block — the one
AI control that is on the rail whether or not the drawer is open — and on the drawer's `AI` row when that is up.

**The stop control is a corner of that block,** live only while a request runs: 45 % of the block's square, tested
before the block itself, so a press there stops and a press anywhere else opens the drawer. It is kept beside the
pill's hit list rather than inside it because that list is walked in column order and its gaps are filled from one
hit to the next; a hit inserted inside a block would cap the block's own row. `same_layout` gained the two new
fields for the same reason: the cached layout built before a request started had no stop box in it, so the
control answered nothing until something else happened to invalidate the cache.

Draw only, no pulse: a decoration that keeps a frame loop alive would undo the idle-CPU work.

## Consequences

A request can now outlive the panel, the board and the mode; its `timeout_secs` is the only limit, unchanged. The
answer that arrives in a conversation nobody opens stays unread and unapplied until the process ends — it is in
the transcript, and the rail keeps saying so.

Two new states to keep honest: `unread` is cleared only by opening (or by settling), and `Attention` is derived,
never stored per app. A stopped request is marked `Failed` with the message "stopped", which is how the mark
distinguishes "read me" from "in flight".

The board-scope diagram of a background answer is drawn from the same `refresh_ai_preview` path, at open time, so
what the reader sees is what they would have watched arrive — the same layout, the same one undo step.

## Considered options

Aborting on close (the status quo, which is the reported bug). Landing in the background (rejected: it edits a
document nobody is reading, and a selection patch applied to a selection that has since changed is worse).
Reopening the panel on completion (rejected: it steals focus, which the job model exists to avoid). Showing the
mark on the AI row only (rejected: that row exists only while the drawer is open, so a background request would be
invisible and uncancellable).
