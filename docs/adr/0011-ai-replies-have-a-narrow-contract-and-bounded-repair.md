# AI replies have a narrow contract and a bounded repair loop

The AI layout research (`docs/research` elsewhere: 12 projects turning LLM output into geometry) found that no
successful project lets the model place nodes by coordinates. sgraffito already had that invariant — the
model writes Mermaid text and deterministic code computes geometry — but its contract was wider than the
renderer could honour, its parser silently dropped content, and one failed validation ended the request
instead of asking the model to fix it. The contract is narrowed to what the layout can draw and a bounded
repair loop is added before refusal.

**The contract is `mindmap` or tree-shaped `flowchart`.** `timeline` and `quadrantChart` were converted to
trees but promised axes they did not draw, so the prompt no longer offers them and the parser refuses them
with a message naming the two forms. A `Reply` names structure, content and order; it never names
coordinates or edge routes. `%% sgraffito layout: <kind>` is an optional **Layout hint**: it joins the
arrangements the rules allow as one more candidate, and `Fit` ranks every candidate without giving the hint
priority. The prompt stops asking the model to name an arrangement.

**Limits are explicit and refuse rather than drop content.** A `Reply` has depth 5 below the root (root is
level 0), at most 80 nodes and labels of at most 200 characters; a second top-level root is refused rather
than ignored, while a jump of more than one indent level still clamps to one level deeper than its parent
as Mermaid tolerates it. The same limits apply to a **Patch**.

**Validation failures get two repair rounds.** A `Reply` that lacks a Mermaid block, fails to parse, breaks
the contract or limits, names a Patch id or bare label invalidly, or has no clean **Fit** is sent back with
the reason as a compact `repair n/2: <reason>` transcript line (not a user bubble), and the model answers
again; at most two repairs follow the initial attempt. A still-invalid third answer is refused as before
(ADR 0010), and a network, HTTP, timeout or user Stop failure is never retried. Both new diagrams and
Patches use the loop, and `Ctrl+L` / view switching still needs no model request. The failed attempt stays in
the transcript so the reader can see what was rejected.

**Kept as they were.** A **Patch** remains a Mermaid block whose nodes are `#<id> <label>`, can rename,
move and add a **Bare node**, and cannot delete (ADR 0006, ADR 0009). Edge routing remains the existing
per-arrangement channels, sampled curves and `bend_clear` arcs; no explicit port-allocation layer is added
until a concrete arrangement shows that failure. The final no-clean-layout refusal stays ADR 0010.

**Considered Options**

- Keep the four Mermaid syntaxes and pretend `timeline`/`quadrantChart` layouts later. Rejected: the prompt
  promises shapes the renderer cannot draw, and a model following the contract still gets a tree.
- Pin the arrangement when the model writes `%% sgraffito layout:`. Rejected: it gives the model the one
  geometry-adjacent decision the research says belongs downstream and lets a wrong registration bypass
  `Fit`.
- Switch to schema-validated JSON outline or typed edit operations. Rejected: the Mermaid parser already
  validates structure, the Patch's `#id` grammar already carries stable ids, and swapping the contract
  breaks transcripts and tests for little gain.
- Refuse immediately on the first invalid answer (old ADR 0010 path). Rejected: the research's strongest
  constraint stack validates, sends fix hints back and caps repair at two rounds; a single prompt slip
  should not end a request.
- Truncate over-limit trees or labels silently. Rejected: silent truncation is the content loss the parser
  already had with a second root; a refusal lets the repair loop ask for a shorter answer.

**Consequences**: `SYSTEM_PROMPT` and `PATCH_PROMPT` shrink to two structures and no longer mandate a
layout line; `parse_diagram` drops the timeline/quadrant branches and the dead tree converters; the layout
candidate builder takes a **Layout hint** rather than a pin; a transcript can contain `Repair` rows; each
request can invoke the endpoint up to three times; only the final valid answer is previewed and committed,
and the original `error` path remains for final refusals and transport failures.
