---
name: sgraffito-ai-diagrams
description: Change the AI panel's diagram pipeline — parse an answer into a tree, pick an arrangement, route its edges, place it on the board, preview and commit it. Use when touching src/ai.rs layouts, the AI panel and card, edge routing, or the seed/expand flow in this repository.
---

# AI diagrams in sgraffito

An answer from the model is text; the pipeline turns it into ordinary board shapes in one undo step.
Model output is never trusted for geometry beyond the tree and an optional `%% sgraffito layout:` line.

## Where the pieces are

| Stage | Code |
|---|---|
| settings, transport, SSE | `src/ai.rs`: `AiSettings`, `resolve_with`, `Stream`, `endpoint` |
| text → tree | `src/ai.rs`: `parse_diagram` → `Parsed { tree, syntax, view }`, `parse_mindmap`, `flowchart_tree`, `timeline_tree`, `quadrant_tree` |
| tree → arrangement | `rule_kinds`, `candidate_kinds`, `layout_kinds`, `choose_layout`, `fit_kind` |
| arrangement → shapes | `layout_mindmap`, `assemble_routed`, `push_node`/`push_edge`/`push_group`, `grid_place`, `tree_place`, `radial_place`, `compare_place`, `fishbone_board` |
| placement on the board | `free_place`, `ai_taken`, `place_at`, `MAP_GAP`, `MAP_MARGIN` |
| panel, streaming, commit | `src/app.rs`: `send_ai`, `pump_ai`, `refresh_ai_preview`, `commit_ai_preview`, `cycle_ai_view`, `open_ai_selection`, `ai_seed` |
| panel chrome | `src/render.rs`: `ai_panel_layout`, `draw_ai_panel`, `draw_ai_preview`, `AI_VIEW_WIDTH` |

## The pipeline, and why the order matters

1. `parse_diagram` recognises a flowchart, a timeline or a quadrant chart and folds it into the same
   `MindNode` tree the mind-map parser produces; `Parsed.view` carries only the *directive*.
2. `rule_kinds(tree, hint)` decides from the **shape of the tree**: comparison → `Compare`; six or more
   first-level branches → `Grid`; a chain or three or more levels → both tree directions; otherwise
   `Radial`. A `%%` directive pins one reading; the syntax a hint. The cost
   (`width + crossings×180 + covered×2`) only chooses among the readings the rule leaves open, and the
   place to stand in.
3. `layout_mindmap` lays out at an anchor and returns a `Board`; it never looks at a `Session`.
4. `free_place(candidate, taken, limit, preferred)` slides the group off what is already on the board,
   keeping the corner a growing map already owns. `ai_taken` excludes the map's own shapes and its seed.
5. `commit_ai_preview` deletes the seed and the preview, draws the answer as one undo step, and selects
   the answer's shapes (labels ride along with their container).

## Adding an arrangement — every site, or it will not be reachable

1. `MapKind` variant, `name()` (the header shows it), `from_directive()` with every spelling worth
   accepting, and the system prompt's list of syntaxes.
2. `rule_kinds` — before the depth rules when the rule is about the tree's width.
3. `fit_kind` — refuse what cannot be drawn (`Compare` needs exactly two first-level nodes; `Grid` and
   `Fishbone` need at least one branch), falling back to `Radial` rather than refusing the answer.
4. `view_cycle` — it starts from `rule_kinds(tree, None)` and appends the rest, so a new kind is picked
   up automatically; check `next_view` still walks outwards.
5. `layout_mindmap`'s arm, `candidate_kinds`, and every non-exhaustive `match MapKind` (grep
   `MapKind::` for the arms that enumerate all kinds — the anchor rule at ~`layout_mindmap` and the
   placement rule at `assemble_routed` both do).
6. Tests in `tests/ai.rs`: geometry (nodes do not overlap; no edge runs through a node), the rule, the
   cycle, and the headless run.

## Routing: the three traps

- **The renderer smooths `points`.** It runs a Catmull-Rom through the stored vertices, so a four-corner
  polyline comes out as loops and overshoots. Any orthogonal route must be sampled densely —
  `channel_path` every `CHANNEL_STEP = 9 px`, corners kept — so the smoothing follows the path and only
  rounds the corners.
- **Reserve the channel in the geometry.** A table reserves a gutter beside its cells
  (`TABLE_CHANNEL = 26`), a bus under the root (`TABLE_BUS = 22`) and a lane above every row
  (`TABLE_LANE = 34`). Routing "around" boxes after they are placed always crosses them; cells, lanes
  and the channel have to be laid out with the routes in mind.
- **A downward column of siblings needs a ladder.** Children stack in one column under their parent, so a
  straight edge to the second child is drawn *through the first*. `ladder_bends` leaves the parent,
  drops `LADDER_STEP = 11` into the gap, runs `LADDER_INSET = 12` beside the column and enters each
  child at its own height. Rightward trees need none of this: their edges fan out into each child's
  left edge.

Proof, not eyeballing: sample every stored segment of every line and assert it misses every node box it
does not attach to (group boundaries excluded — they are meant to be crossed). See
`a_table_wraps_its_cells_and_its_edges_keep_out_of_them` in `tests/ai.rs`.

## Cheap frames

- Rebuild the preview only when the answer **grew** (`preview_len`). The stream may never send `[DONE]`;
  re-parsing per frame cost 99.3% of a core back then.
- Damage the card only (`ai_damage`), trim the transcript to what is drawn (`trim_to`), and keep the
  panel out of the per-frame path (`next_wait` does not poll the stream).
- The IME is the only text sink while the panel is open; an empty `done` answering our own `commit()`
  re-entered forever — `input::batch_changes` guards it.
- Measure in release: a panel frame is 126 ms in debug and 5 ms in release.

## Verification bar

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test          # 113 lib, 55 ai, 99 canvas_hit, 31 keys, 2 config, 8 ipc, 1 log, 105 render
```

`tests/render.rs::the_preedit_renders_at_the_cursor` fails on the baseline (`11 vs 11`); it is not yours
unless the change touches preedit placement.

For anything a pointer or a key drives, run a headless sway scenario, not just unit tests:

- `vinject` drives the real binary: `vinject key shift+I`, `key ctrl+l`, `key ctrl+z`, `wheel <n>`.
- Board writes are debounced around a second: sleep ≥1.2 s before reading
  `data/sgraffito/boards/*.json`, then assert shape kinds, counts, colours and the tree's labels.
- A screenshot proves the look: the PPM→PNG step lives in `/tmp/ppm_to_png.py` (throwaway; regenerate with
  Pillow or ImageMagick if it is gone), and `/tmp/pick_root.py` prints a node's outline midpoint for
  `vinject` clicks.
- The AI transport needs no network in tests: the E2E scripts squat an `OPENCODE_GO_API_KEY` with a fake
  endpoint or replay a canned stream.

Look at the picture. Every routing bug in this file looked "fine" in the JSON and wrong on screen.

## Traps

- `AGENTS.md` `Mandatory Excalidraw reference pass`: observe the real editor, read the source, write the
  deconstruction before editing `src/`, and state the Wayland deviations.
- Do not commit `AGENTS.md`, `.agents/skills/**` or `openspec/**`; commit with the eval `commit` namespace
  so other agents' staged work stays put.
- A python heredoc edit sometimes silently does not land — grep the new text after every one, or use the
  `edit` tool.
- `MAP_GAP 32`, `MAP_MARGIN 24`, `GROUP_PADDING 18`, `GROUP_TITLE_GAP 10`, `GROUP_STROKE 1.5`,
  `GROUP_ALPHA 0x88`, `TREE_COLUMN_GAP 44`, `TREE_ROW_GAP 22`, `CROSSING_COST 180`, `OVERLAP_COST 2`,
  `COLUMN_SAMPLES 6`, `COLUMN_HANDLE 0.5`, `ELBOW_RATIO 1.6` — change one and rerun the geometry tests.
- Deliberately not drawn yet: a real time axis and an x/y plane (timeline and quadrant charts are trees),
  and a level-1 fishbone's semantics (the directive carries it).
