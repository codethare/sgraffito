//! A reply that names the elements a selection already holds, and the geometry it asks for.
//!
//! The assistant never sees the board, so a selection-scope request carries an **element manifest**: the
//! shapes the selection holds, each with its stable id, its kind and its label. A reply writes a node as
//! `#<id> <label>`, which keeps the id inside the mermaid text and needs no extension to the grammar.
//!
//! What a reply may do is narrow and explicit: it moves the named elements into an arrangement, may rewrite a
//! named element's label, and may add an element. It cannot delete one, so ids, bound labels and line endpoints
//! stay where the rest of the program expects them; an addition is the only thing that gets an id, and it gets
//! a fresh one from the board (ADR 0009).

use std::collections::HashMap;

use crate::ai::{self, MindNode, TextMeasure};
use crate::canvas::{Board, ItemId, Rect, SPACE_GAP, Shape, TextItem};

/// How much of the manifest travels into the request. A selection can be a whole diagram; past this the
/// list is cut and the prompt says so, so a reply that leaves an element out is read as leaving it alone.
pub const MANIFEST_MAX_BYTES: usize = 4000;

/// How much of an element's label the manifest carries. The model needs to recognise the element, not to
/// read it in full.
pub const MANIFEST_LABEL_CHARS: usize = 40;

/// What a cut manifest says, so a reply that leaves an element out is read as leaving it alone rather
/// than as forgetting it.
const TRUNCATION_NOTICE: &str =
    "(the list is cut; the elements it leaves out are not yours to touch)\n";

/// One element a patch may name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub kind: String,
    pub label: String,
}

/// The elements a selection holds, as the request describes them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub entries: Vec<Entry>,
    /// Whether the list was cut to fit [`MANIFEST_MAX_BYTES`].
    pub truncated: bool,
}

impl Manifest {
    /// The shapes of `items`, in the order the selection holds them. Notes and free text are not patch
    /// targets: they have no stable id of their own, and a reply that could move them would be editing the
    /// document rather than its arrangement.
    pub fn of(board: &Board, items: &[ItemId]) -> Manifest {
        let mut entries = Vec::new();
        let mut bytes = 0;
        let mut truncated = false;
        for item in items {
            let ItemId::Shape(index) = *item else {
                continue;
            };
            let Some(shape) = board.shapes.get(index) else {
                continue;
            };
            // A connector has no place of its own: it follows the two things it joins. Laid out as a box
            // it would be moved to a node of its own and drag its endpoints off the shapes they name.
            if !shape.kind.is_closed() {
                continue;
            }
            let label = board
                .bound_text(shape.id)
                .map(|text| clip(&text.text, MANIFEST_LABEL_CHARS))
                .unwrap_or_default();
            let line = format!("{} | {} | {}\n", shape.id, kind_name(shape.kind), label);
            // The truncation notice is part of what is sent, so it is part of the budget.
            if bytes + line.len() + TRUNCATION_NOTICE.len() > MANIFEST_MAX_BYTES {
                truncated = true;
                break;
            }
            bytes += line.len();
            entries.push(Entry {
                id: shape.id,
                kind: kind_name(shape.kind).to_string(),
                label,
            });
        }
        Manifest { entries, truncated }
    }

    /// The shapes named by id, in the order given. A board scope has no ids to give.
    pub fn of_ids(board: &Board, ids: &[u64]) -> Manifest {
        let items: Vec<ItemId> = ids
            .iter()
            .filter_map(|id| board.shape_index_by_id(*id).map(ItemId::Shape))
            .collect();
        Manifest::of(board, &items)
    }

    /// Whether there is anything to patch.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The lines the model reads, one element each.
    pub fn prompt(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            // The marker is printed, not only described: the field reply mirrored this listing and wrote
            // bare ids, then could name nothing. A list the rule disagrees with is a trap.
            out.push_str(&format!(
                "#{} | {} | {}\n",
                entry.id, entry.kind, entry.label
            ));
        }
        if self.truncated {
            out.push_str(TRUNCATION_NOTICE);
        }
        out
    }

    pub fn label_of(&self, id: u64) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.label.as_str())
    }

    pub fn holds(&self, id: u64) -> bool {
        self.entries.iter().any(|entry| entry.id == id)
    }
}

fn kind_name(kind: crate::canvas::ShapeKind) -> &'static str {
    use crate::canvas::ShapeKind::*;
    match kind {
        Circle => "circle",
        Rect => "rect",
        Diamond => "diamond",
        Line => "line",
        Arrow => "arrow",
        Image => "image",
    }
}

/// One line of a label: an embedded newline would read as another element in the manifest, so it is
/// flattened before anything else sees it.
fn clip(text: &str, chars: usize) -> String {
    let flat = text.replace(['\n', '\r'], " ");
    let mut out: String = flat.chars().take(chars).collect();
    if out.chars().count() < flat.chars().count() {
        out.push('…');
    }
    out
}

/// What a reply asks the board to do, in canvas coordinates. `moves` are deltas keyed by shape id; `labels`
/// are the new text of a bound label, keyed by its shape.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Patch {
    pub moves: Vec<(u64, [f32; 2])>,
    pub labels: Vec<(u64, String)>,
    /// The elements the reply adds, already sized, in the order they were written; a child may follow its
    /// parent, which is what lets an addition hang from another addition.
    pub adds: Vec<Added>,
    /// Connectors whose shapes the patch moves, with the route the new arrangement gives them: the
    /// layout's interior vertices and the attachment directions at the two ends. A bound connector's
    /// stored vertices belong to the old arrangement, so leaving them behind would draw every edge
    /// through the new boxes and across each other; an empty vertex list means a fresh straight chord
    /// (bent clear by [`land`] if it hits a box).
    pub reroutes: Vec<Reroute>,
    /// Where the result stands, so a caller can tell how far the answer reached.
    pub bounds: Rect,
}

/// One connector's new route as an arrangement chose it, keyed by the connector's shape id.
///
/// `points` are the interior vertices (translated with the arrangement); `at` are the leave/arrive
/// directions at the two attached ends, when the arrangement has them. The attachments' target shapes are
/// never carried: a patch moves shapes, it does not rebind connectors.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reroute {
    pub id: u64,
    pub points: Vec<[f32; 2]>,
    pub at: [Option<[f32; 2]>; 2],
}

/// One layout edge's route: its interior vertices and the directions it leaves and arrives by.
type LaidRoute = (Vec<[f32; 2]>, [f32; 2], [f32; 2]);
/// A connector's route chosen for it: translated interior vertices and optional attachment directions.
type PlannedRoute = (Vec<[f32; 2]>, [Option<[f32; 2]>; 2]);

/// One element a reply adds: the shape and label the layout placed, and the line that hangs it from its
/// parent.
///
/// The shape carries no id — the board mints one when the patch is applied, so a preview and a commit name
/// the same element — and `id` is the reply's own number for it, which its children and its line still use.
#[derive(Debug, Clone, PartialEq)]
pub struct Added {
    pub id: u64,
    pub shape: Shape,
    pub text: TextItem,
    pub edge: Option<Shape>,
}

impl Patch {
    pub fn is_empty(&self) -> bool {
        self.moves
            .iter()
            .all(|(_, d)| d[0].abs() < 0.01 && d[1].abs() < 0.01)
            && self.labels.is_empty()
            && self.adds.is_empty()
            && self.reroutes.is_empty()
    }

    /// One line naming what this Patch changes: moved shapes, rewritten labels and added elements, for
    /// the pending review's summary row (ADR 0013). `No change` when the plan asks for nothing.
    pub fn summary(&self) -> String {
        if self.is_empty() {
            return "No change".to_string();
        }
        let moves = self
            .moves
            .iter()
            .filter(|(_, d)| d[0].abs() >= 0.01 || d[1].abs() >= 0.01)
            .count();
        format!(
            "Moves {moves} \u{00b7} Renames {} \u{00b7} Adds {}",
            self.labels.len(),
            self.adds.len()
        )
    }
}

/// Read the reply's tree against the manifest and give each named element its new place inside `frame`.
///
/// The arrangement is chosen by the same rules the new-diagram path uses ([`ai::layout_kinds`]); the model
/// supplies topology only. `measure` is asked for the size of the elements the layout spaces, so the gaps
/// account for what is actually on the board rather than for the label text.
pub fn plan(
    tree: &MindNode,
    manifest: &Manifest,
    board: &Board,
    frame: Rect,
    preference: Option<ai::MapKind>,
    measure: &mut TextMeasure<'_>,
) -> Result<Patch, String> {
    plan_with_kinds(tree, manifest, board, frame, preference, None, measure)
}

/// Plan a patch with one arrangement pinned, for a view switch the reader asked for: the hint path
/// lets **Fit** choose, while cycling must draw the next arrangement exactly.
pub fn plan_pinned(
    tree: &MindNode,
    manifest: &Manifest,
    board: &Board,
    frame: Rect,
    kind: ai::MapKind,
    measure: &mut TextMeasure<'_>,
) -> Result<Patch, String> {
    plan_with_kinds(
        tree,
        manifest,
        board,
        frame,
        None,
        Some(vec![kind]),
        measure,
    )
}

#[allow(clippy::too_many_arguments)]
fn plan_with_kinds(
    tree: &MindNode,
    manifest: &Manifest,
    board: &Board,
    frame: Rect,
    preference: Option<ai::MapKind>,
    pinned: Option<Vec<ai::MapKind>>,
    measure: &mut TextMeasure<'_>,
) -> Result<Patch, String> {
    let (layout_tree, added) = resolve(tree, manifest, board.next_shape_id())?;
    let new_ids: Vec<u64> = added.iter().map(|node| node.id).collect();
    let named = named_nodes(&layout_tree)?;
    if named.is_empty() {
        return Err("the reply named no element".to_string());
    }
    // Labels: a rewrite lands only where a label already exists, because creating one is an addition and a
    // patch rewrites what is already written. A node's text for an unlabelled element is the model
    // describing it, not a request to write on it.
    let mut labels = Vec::new();
    for (id, text) in &named {
        if new_ids.contains(id) || text.is_empty() || manifest.label_of(*id) == Some(text.as_str())
        {
            continue;
        }
        if board.bound_text(*id).is_some() {
            labels.push((*id, text.clone()));
        }
    }
    let sizes = &board;
    // The layout spaces the elements themselves, so a big rectangle reserves the room it needs rather
    // than the room its label measured.
    let mut measured = |text: &str, size: f32, wrap: Option<f32>| {
        let Some((id, label)) = marked_id(text) else {
            return measure(text, size, wrap);
        };
        if let Some(index) = sizes.shape_index_by_id(id)
            && let Some(box_) = crate::canvas::item_bounds(sizes, ItemId::Shape(index))
        {
            return (box_.w, box_.h);
        }
        // A new element has no box to reserve yet, and the marker is not part of what the reader sees.
        measure(label, size, wrap)
    };
    // The rules name the reading; a patch also has to fit a frame that already exists, so the two trees are
    // always on the list of drawings to cost — a ring is the only reading of a shallow map, and a ring does
    // not fit a wide, short selection.
    let kinds = match pinned {
        Some(kinds) => kinds,
        None => {
            let mut kinds = ai::layout_kinds(preference, None, &layout_tree);
            for kind in [
                ai::MapKind::Tree(ai::Dir::Right),
                ai::MapKind::Tree(ai::Dir::Down),
            ] {
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
            }
            kinds
        }
    };
    let mut best: Option<(usize, usize, bool, f32, f32, Patch)> = None;
    for kind in kinds {
        let laid = ai::layout_mindmap(
            kind,
            &layout_tree,
            [frame.x + frame.w / 2.0, frame.y + frame.h / 2.0],
            frame.w.max(frame.h),
            "#000000",
            &mut measured,
        );
        let mut moves = Vec::with_capacity(named.len());
        let mut placed_real: Vec<(u64, Rect, [f32; 2])> = Vec::new();
        let mut laid_ids: HashMap<u64, u64> = HashMap::new();
        let mut laid_centres: HashMap<u64, [f32; 2]> = HashMap::new();
        let mut complete = true;
        // The node's text is what carries the marker; the shape it labels is where its centre goes.
        for text in &laid.texts {
            let Some((id, _)) = marked_id(&text.text) else {
                continue;
            };
            let Some(laid_box) = text
                .container
                .and_then(|shape_id| laid.shape_index_by_id(shape_id))
                .and_then(|at| crate::canvas::item_bounds(&laid, ItemId::Shape(at)))
            else {
                complete = false;
                break;
            };
            // The layout adds a node's padding around the measured size, so its box is wider than the
            // element. The element keeps its own size and only its centre travels.
            let centre = [laid_box.x + laid_box.w / 2.0, laid_box.y + laid_box.h / 2.0];
            laid_centres.insert(id, centre);
            if let Some(container) = text.container {
                laid_ids.insert(container, id);
            }
            let current = board
                .shape_index_by_id(id)
                .and_then(|index| crate::canvas::item_bounds(board, ItemId::Shape(index)));
            match current {
                Some(current) => placed_real.push((id, current, centre)),
                // An element the reply adds has no size of its own: the layout's box is what it will be.
                None if new_ids.contains(&id) => placed_real.push((id, laid_box, centre)),
                None => {
                    complete = false;
                    break;
                }
            }
        }
        if !complete || placed_real.len() != named.len() {
            continue;
        }

        // The layout sizes a node from a text tier, clamped to a readable range, so a 500 px element is
        // spaced as if it were 220 px and the real boxes overlap. The arrangement is the model's; the
        // spacing is ours: spread the placed elements until their real boxes clear each other.
        untangle(&mut placed_real, &line_pairs(board));
        spread(&mut placed_real, PATCH_CLEARANCE);
        moves.clear();
        let mut bounds: Option<Rect> = None;
        for (id, current, centre) in &placed_real {
            if !new_ids.contains(id) {
                moves.push((
                    *id,
                    [
                        centre[0] - (current.x + current.w / 2.0),
                        centre[1] - (current.y + current.h / 2.0),
                    ],
                ));
            }
            let target = Rect {
                x: centre[0] - current.w / 2.0,
                y: centre[1] - current.h / 2.0,
                w: current.w,
                h: current.h,
            };
            bounds = Some(match bounds {
                Some(box_) => union(box_, target),
                None => target,
            });
        }
        let mut bounds = bounds.unwrap_or(frame);
        // Every arrangement is drawn from its own anchor — a tree grows right from the left edge, a ring
        // from its middle — so the result is moved as a whole onto the frame rather than assumed to have
        // landed there.
        let shift = [
            frame.x + frame.w / 2.0 - (bounds.x + bounds.w / 2.0),
            frame.y + frame.h / 2.0 - (bounds.y + bounds.h / 2.0),
        ];
        for (_, delta) in &mut moves {
            delta[0] += shift[0];
            delta[1] += shift[1];
        }
        bounds.x += shift[0];
        bounds.y += shift[1];
        // Added nodes and the routes chosen for their lines are built from `placed_real` and the layout;
        // both have to land where the existing shapes moved, or an added node stands at the raw layout
        // anchor while its parent moved to the frame and the line between them sprawls across the board.
        for (_, _, centre) in &mut placed_real {
            centre[0] += shift[0];
            centre[1] += shift[1];
        }
        for centre in laid_centres.values_mut() {
            centre[0] += shift[0];
            centre[1] += shift[1];
        }
        let placed_centres: HashMap<u64, [f32; 2]> = placed_real
            .iter()
            .map(|(id, _, centre)| (*id, *centre))
            .collect();
        // The layout drew its connectors along the paths between its own node centres. The patch moves the
        // shapes to those centres, so a bound connector between the same pair can take that route; its
        // stored interior vertices belong to the old arrangement, and leaving them behind would make the
        // line wander through the boxes and cross the other lines at every old channel bend. A node the
        // spread nudged off its layout slot cannot use the laid route, so its connectors take a fresh
        // chord (bent below when it hits a box).
        let at_layout_centre = |id: u64| {
            laid_centres.get(&id).is_some_and(|laid_centre| {
                placed_centres.get(&id).is_some_and(|centre| {
                    (centre[0] - laid_centre[0]).abs() < 0.01
                        && (centre[1] - laid_centre[1]).abs() < 0.01
                })
            })
        };
        let mut laid_routes: HashMap<(u64, u64), LaidRoute> = HashMap::new();
        for edge in laid.shapes.iter().filter(|shape| !shape.kind.is_closed()) {
            let (Some(leave), Some(arrive)) = (edge.attach[0], edge.attach[1]) else {
                continue;
            };
            let (Some(from), Some(to)) = (laid_ids.get(&leave.shape), laid_ids.get(&arrive.shape))
            else {
                continue;
            };
            laid_routes.insert((*from, *to), (edge.points.clone(), leave.at, arrive.at));
        }
        let moved: Vec<u64> = moves
            .iter()
            .filter(|(_, delta)| delta[0].abs() > 0.01 || delta[1].abs() > 0.01)
            .map(|(id, _)| *id)
            .collect();
        let shifted = |points: &[[f32; 2]]| -> Vec<[f32; 2]> {
            points
                .iter()
                .map(|point| [point[0] + shift[0], point[1] + shift[1]])
                .collect()
        };
        // The route the layout drew for `(a, b)`, or its reverse when the connector is bound the other way
        // round, translated with the arrangement. `None` when either end was nudged off its layout slot.
        let route_for = |a: u64, b: u64| -> Option<PlannedRoute> {
            if !at_layout_centre(a) || !at_layout_centre(b) {
                return None;
            }
            if let Some((points, at_a, at_b)) = laid_routes.get(&(a, b)) {
                return Some((shifted(points), [Some(*at_a), Some(*at_b)]));
            }
            laid_routes.get(&(b, a)).map(|(points, at_a, at_b)| {
                let mut reversed: Vec<[f32; 2]> = points.iter().rev().copied().collect();
                for point in &mut reversed {
                    point[0] += shift[0];
                    point[1] += shift[1];
                }
                (reversed, [Some(*at_b), Some(*at_a)])
            })
        };
        let mut reroutes: Vec<Reroute> = Vec::new();
        for line in board
            .shapes
            .iter()
            .filter(|shape| !shape.kind.is_closed() && shape.id != 0)
        {
            let bound_moved = line
                .attach
                .iter()
                .flatten()
                .any(|attachment| moved.contains(&attachment.shape));
            if !bound_moved {
                continue;
            }
            let (points, at) = match (line.attach[0], line.attach[1]) {
                (Some(a), Some(b)) => {
                    route_for(a.shape, b.shape).unwrap_or_else(|| (Vec::new(), [None, None]))
                }
                _ => (Vec::new(), [None, None]),
            };
            let same_points = line.points.len() == points.len()
                && line
                    .points
                    .iter()
                    .zip(&points)
                    .all(|(was, now)| was[0] == now[0] && was[1] == now[1]);
            let same_at = line.attach.iter().zip(&at).all(|(attachment, direction)| {
                direction.is_none_or(|direction| attachment.is_some_and(|a| a.at == direction))
            });
            if !same_points || !same_at {
                reroutes.push(Reroute {
                    id: line.id,
                    points,
                    at,
                });
            }
        }
        let grown = frame.grown(SPACE_GAP);
        // A result that fits the frame (plus one gap) wins; when none fits, the one that overflows least.
        // How far the arrangement reaches past the frame, on whichever side reaches farthest. Each term
        // is positive only when that edge is outside: a box well inside scores zero, not its distance
        // from the edge, so a reading that fits is never beaten by one that sprawls.
        let overflow = (grown.x - bounds.x)
            .max(bounds.x + bounds.w - (grown.x + grown.w))
            .max(grown.y - bounds.y)
            .max(bounds.y + bounds.h - (grown.y + grown.h))
            .max(0.0);
        // Fitting first; then the rule that no edge may cut through a shape; then a reading that does not
        // weave the bound lines; then the narrowest. The piercing count is taken on the board as it would be
        // committed — the moves applied and the connectors re-synced — because a line's ink, not its pair of
        // centres, is what a reader sees cut through a box. The crossings stay at the placed centres.
        let mut adding = Vec::with_capacity(added.len());
        let centre_of = |id: u64| {
            placed_real
                .iter()
                .find(|(each, _, _)| *each == id)
                .map(|(_, _, centre)| *centre)
        };
        for node in &added {
            let Some((_, boxed, centre)) = placed_real.iter().find(|(id, _, _)| *id == node.id)
            else {
                continue;
            };
            // No colour is invented: an addition wears the pen of the element it hangs from, and of the
            // reply's first element when it hangs from nothing.
            let pen = node
                .parent
                .and_then(|id| board.shape_index_by_id(id))
                .or_else(|| board.shape_index_by_id(named[0].0))
                .map(|index| board.shapes[index].color.clone())
                .unwrap_or_else(|| "#e01b24".to_string());
            let origin = [centre[0] - boxed.w / 2.0, centre[1] - boxed.h / 2.0];
            let (shape, text) = crate::ai::added_node(
                node.depth,
                origin,
                [boxed.w, boxed.h],
                &node.label,
                &pen,
                &mut measured,
            );
            let edge = node.parent.and_then(|parent| {
                let (from, to) = (centre_of(parent)?, centre_of(node.id)?);
                let mut edge = crate::ai::added_edge(parent, node.id, from, to, &pen);
                if let Some((points, at)) = route_for(parent, node.id) {
                    edge.points = points;
                    for (end, direction) in at.into_iter().enumerate() {
                        if let (Some(direction), Some(attachment)) =
                            (direction, edge.attach[end].as_mut())
                        {
                            attachment.at = direction;
                        }
                    }
                }
                Some(edge)
            });
            adding.push(Added {
                id: node.id,
                shape,
                text,
                edge,
            });
        }
        let patch = Patch {
            moves,
            labels: labels.clone(),
            adds: adding,
            reroutes,
            bounds,
        };
        // Judge the arrangement as it will land: moves, labels, added nodes and edges, followed lines and
        // the repair of any piercing, then the actual rendered routes of every linear element. Violations
        // between two untouched elements are ignored so an old tangle elsewhere does not block this patch.
        let mut candidate = board.clone();
        land(&mut candidate, &patch);
        let affected: Vec<bool> = candidate
            .shapes
            .iter()
            .enumerate()
            .map(|(index, shape)| match board.shapes.get(index) {
                Some(before) => !same_shape_geometry(before, shape),
                None => true,
            })
            .collect();
        let pierced = ai::piercings_involving(&candidate, Some(&affected));
        let crossings = ai::crossings_involving(&candidate, Some(&affected));
        if best.as_ref().is_none_or(
            |(best_pierced, best_crossings, best_fit, best_overflow, best_width, _)| {
                (pierced, crossings, overflow > 0.5, overflow, bounds.w)
                    < (
                        *best_pierced,
                        *best_crossings,
                        *best_fit,
                        *best_overflow,
                        *best_width,
                    )
            },
        ) {
            best = Some((
                pierced,
                crossings,
                overflow > 0.5,
                overflow,
                bounds.w,
                patch,
            ));
        }
    }
    let Some((pierced, crossings, _, _, _, patch)) = best else {
        return Err("the reply's arrangement could not be placed".to_string());
    };
    if pierced > 0 || crossings > 0 {
        let mut detail = Vec::new();
        if pierced > 0 {
            detail.push(format!("{pierced} pierced"));
        }
        if crossings > 0 {
            detail.push(format!("{crossings} crossing(s)"));
        }
        return Err(format!(
            "the reply's arrangement still crosses a shape or its own lines ({}): ask for a cleaner \
             arrangement",
            detail.join(", ")
        ));
    }
    Ok(patch)
}

/// Put `patch` on `board`: move, relabel, and add, as the one step the app commits.
///
/// An addition takes a fresh id from the board, so the reply's numbering never reaches the document, and the
/// line that hangs it from a parent is re-pointed with it. A parent that is itself an addition was numbered
/// before its children, so its real id is known by the time its children are placed.
pub fn land(board: &mut Board, patch: &Patch) -> (Option<Rect>, Vec<u64>) {
    let mut damage = board.apply_patch(&patch.moves, &patch.labels);
    let mut remap: Vec<(u64, u64)> = Vec::with_capacity(patch.adds.len());
    let mut ids = Vec::with_capacity(patch.adds.len());
    for add in &patch.adds {
        let id = board.next_shape_id();
        // Map the reply's synthetic id before its line is re-pointed: the line's child end names this
        // addition, and every later addition's line may name it as its parent too.
        remap.push((add.id, id));
        let mut shape = add.shape.clone();
        shape.id = id;
        let shape_at = board.shapes.len();
        board.shapes.push(shape);
        let mut text = add.text.clone();
        text.container = Some(id);
        let text_at = board.texts.len();
        board.texts.push(text);
        for part in [ItemId::Shape(shape_at), ItemId::Text(text_at)] {
            if let Some(box_) = crate::canvas::item_bounds(board, part) {
                damage = Some(damage.map_or(box_, |held| held.union(box_)));
            }
        }
        if let Some(mut edge) = add.edge.clone() {
            for attachment in edge.attach.iter_mut().flatten() {
                if let Some((_, real)) = remap
                    .iter()
                    .find(|(synthetic, _)| *synthetic == attachment.shape)
                {
                    attachment.shape = *real;
                }
            }
            edge.id = board.next_shape_id();
            board.shapes.push(edge);
        }
        ids.push(id);
    }
    // A connector whose shapes moved takes the arrangement's own route for it (interior vertices and the
    // leave/arrive directions) before the endpoints are put back on the outlines.
    for reroute in &patch.reroutes {
        let Some(index) = board.shape_index_by_id(reroute.id) else {
            continue;
        };
        let before = crate::canvas::item_bounds(board, ItemId::Shape(index));
        {
            let shape = &mut board.shapes[index];
            if shape.kind.is_closed() {
                continue;
            }
            shape.points.clone_from(&reroute.points);
            for (end, direction) in reroute.at.iter().enumerate() {
                if let (Some(direction), Some(attachment)) = (direction, shape.attach[end].as_mut())
                {
                    attachment.at = *direction;
                }
            }
        }
        if let (Some(before), Some(after)) = (
            before,
            crate::canvas::item_bounds(board, ItemId::Shape(index)),
        ) {
            let box_ = before.union(after);
            damage = Some(damage.map_or(box_, |held| held.union(box_)));
        }
    }
    // The connectors follow what moved and what was added; one that now cuts through a closed shape is
    // bent around it on the same arc a new diagram's edge gets.
    if let Some(synced) = board.sync_connectors() {
        damage = Some(damage.map_or(synced, |held| held.union(synced)));
    }
    let before_points: Vec<Vec<[f32; 2]>> = board
        .shapes
        .iter()
        .map(|shape| shape.points.clone())
        .collect();
    let before_bounds: Vec<Option<Rect>> = (0..board.shapes.len())
        .map(|index| crate::canvas::item_bounds(board, ItemId::Shape(index)))
        .collect();
    if crate::ai::bend_clear(board) > 0 {
        for (index, shape) in board.shapes.iter().enumerate() {
            if before_points.get(index) == Some(&shape.points) {
                continue;
            }
            if let Some(old) = before_bounds[index] {
                damage = Some(damage.map_or(old, |held| held.union(old)));
            }
            if let Some(new) = crate::canvas::item_bounds(board, ItemId::Shape(index)) {
                damage = Some(damage.map_or(new, |held| held.union(new)));
            }
        }
    }
    (damage, ids)
}

/// `board` with `patch` already applied, and the items the commit will change, so the overlay can draw the
/// result while the document stays untouched. The additions take the same ids the commit will give them.
pub fn preview(board: &Board, patch: &Patch) -> (Board, Vec<ItemId>) {
    let mut copy = board.clone();
    land(&mut copy, patch);
    let mut out = Board::default();
    let mut skip = Vec::new();
    for (index, shape) in copy.shapes.iter().enumerate() {
        match board.shapes.get(index) {
            Some(was)
                if was.from == shape.from
                    && was.to == shape.to
                    && was.points == shape.points
                    && was.rotate == shape.rotate => {}
            _ => {
                out.shapes.push(shape.clone());
                skip.push(ItemId::Shape(index));
            }
        }
    }
    for (index, text) in copy.texts.iter().enumerate() {
        match board.texts.get(index) {
            Some(was) if was.text == text.text && was.x == text.x && was.y == text.y => {}
            _ => {
                out.texts.push(text.clone());
                skip.push(ItemId::Text(index));
            }
        }
    }
    (out, skip)
}

/// Room left between two real boxes that the layout spaced too tightly, in logical pixels. The layout
/// already leaves its own gap; adding a second one on top is what made a 32 px spacing read as 160.
const PATCH_CLEARANCE: f32 = 2.0;

/// The arrangement after `current` in the cycle: the next kind the rules allow for this tree, so a
/// selection-scope answer can be re-drawn without asking the model again.
pub fn next_kind(view: Option<ai::MapKind>, tree: &MindNode) -> ai::MapKind {
    let kinds = ai::layout_kinds(None, None, tree);
    let kinds = if kinds.is_empty() {
        vec![ai::MapKind::Tree(ai::Dir::Right)]
    } else {
        kinds
    };
    match view {
        Some(current) => {
            let at = kinds.iter().position(|kind| *kind == current);
            let next = at.map_or(0, |at| (at + 1) % kinds.len());
            kinds[next]
        }
        None => kinds[0],
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect {
        x: a.x.min(b.x),
        y: a.y.min(b.y),
        w: (a.x + a.w).max(b.x + b.w) - a.x.min(b.x),
        h: (a.y + a.h).max(b.y + b.h) - a.y.min(b.y),
    }
}

/// Whether two shapes have the same painted geometry, ignoring labels and attachment records; a Patch
/// uses this to tell which shapes and lines it actually moved or changed.
fn same_shape_geometry(a: &Shape, b: &Shape) -> bool {
    a.id == b.id
        && a.kind == b.kind
        && a.from == b.from
        && a.to == b.to
        && a.points == b.points
        && a.rotate == b.rotate
        && a.attach == b.attach
}

/// The connectors bound at both ends on this board, as the two ids they join.
fn line_pairs(board: &Board) -> Vec<(u64, u64)> {
    board
        .shapes
        .iter()
        .filter(|shape| !shape.kind.is_closed())
        .filter_map(|shape| Some((shape.attach[0]?.shape, shape.attach[1]?.shape)))
        .collect()
}

/// Two bound connectors drawn across each other. The arrangement is the model's, but a weave is not what a
/// reader asked for: swap the places of two elements at a time while that strictly lowers the count and
/// does not make any two boxes overlap. Positions are permuted, never re-spaced, so the gaps stay the
/// layout's.
fn untangle(placed: &mut [(u64, Rect, [f32; 2])], pairs: &[(u64, u64)]) {
    let mut best = crossings_at(placed, pairs);
    if best == 0 {
        return;
    }
    for _ in 0..placed.len().min(8) {
        let mut improved = false;
        for a in 0..placed.len() {
            for b in a + 1..placed.len() {
                let (ca, cb) = (placed[a].2, placed[b].2);
                // A swap between different sizes can push a big box into a slot made for a small one,
                // growing the result; equal boxes trade places without changing the footprint.
                if (placed[a].1.w - placed[b].1.w).abs() > 0.5
                    || (placed[a].1.h - placed[b].1.h).abs() > 0.5
                {
                    continue;
                }
                placed[a].2 = cb;
                placed[b].2 = ca;
                // A swap of two different sizes can make two boxes touch; undo it when it does.
                if boxes_overlap(placed) {
                    placed[a].2 = ca;
                    placed[b].2 = cb;
                    continue;
                }
                let now = crossings_at(placed, pairs);
                if now < best {
                    best = now;
                    improved = true;
                    if best == 0 {
                        return;
                    }
                } else {
                    placed[a].2 = ca;
                    placed[b].2 = cb;
                }
            }
        }
        if !improved {
            return;
        }
    }
}

/// Whether any two of the placed boxes share space, with each box where its centre puts it. The size is
/// the element's own; the position is the one being tested, not where the element still is.
fn boxes_overlap(placed: &[(u64, Rect, [f32; 2])]) -> bool {
    let at = |index: usize| {
        let (_, size, centre) = placed[index];
        Rect {
            x: centre[0] - size.w / 2.0,
            y: centre[1] - size.h / 2.0,
            w: size.w,
            h: size.h,
        }
    };
    for a in 0..placed.len() {
        for b in a + 1..placed.len() {
            let (one, two) = (at(a), at(b));
            if one.x < two.x + two.w
                && two.x < one.x + one.w
                && one.y < two.y + two.h
                && two.y < one.y + one.h
            {
                return true;
            }
        }
    }
    false
}

/// How many of `pairs` are drawn across each other at the placed centres.
fn crossings_at(placed: &[(u64, Rect, [f32; 2])], pairs: &[(u64, u64)]) -> usize {
    let centre = |id: u64| {
        placed
            .iter()
            .find(|(named, _, _)| *named == id)
            .map(|(_, _, at)| *at)
    };
    let mut count = 0;
    for (index, (a, b)) in pairs.iter().enumerate() {
        let (Some(one), Some(two)) = (centre(*a), centre(*b)) else {
            continue;
        };
        for (c, d) in &pairs[index + 1..] {
            if [*a, *b].contains(c) || [*a, *b].contains(d) {
                continue;
            }
            let (Some(three), Some(four)) = (centre(*c), centre(*d)) else {
                continue;
            };
            if segments_cross(one, two, three, four) {
                count += 1;
            }
        }
    }
    count
}

/// Whether two segments cross properly — the same test the map cost uses.
fn segments_cross(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> bool {
    let side = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let (d1, d2) = (side(a, b, c), side(a, b, d));
    let (d3, d4) = (side(c, d, a), side(c, d, b));
    (d1 > 0.0) != (d2 > 0.0) && (d3 > 0.0) != (d4 > 0.0)
}

/// Nudge the placed elements apart until their real boxes clear each other, keeping the order the layout
/// chose. The layout spaces estimated text boxes; an element can be much larger than the estimate, so the
/// box it really occupies decides the gap. Each axis is handled on its own, and an element is only moved
/// when the pair overlaps on the other axis — a row of three is one pass along x, not a grid.
fn spread(placed: &mut [(u64, Rect, [f32; 2])], gap: f32) {
    for axis in 0..2 {
        let (along, across) = (axis, 1 - axis);
        let mut order: Vec<usize> = (0..placed.len()).collect();
        order.sort_by(|a, b| {
            placed[*a].2[along]
                .partial_cmp(&placed[*b].2[along])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for pair in order.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (ca, cb) = (placed[a].2, placed[b].2);
            let (sa, sb) = (placed[a].1, placed[b].1);
            let (half_a, half_b) = (
                if along == 0 { sa.w } else { sa.h } / 2.0,
                if along == 0 { sb.w } else { sb.h } / 2.0,
            );
            let overlap_across = (ca[across] - cb[across]).abs()
                < (if across == 0 { sa.w } else { sa.h } + if across == 0 { sb.w } else { sb.h })
                    / 2.0;
            let needed = half_a + half_b + gap;
            let have = cb[along] - ca[along];
            if overlap_across && have < needed {
                placed[b].2[along] = ca[along] + needed;
            }
        }
    }
}

/// The `#<id> <label>` nodes of `tree`, in preorder.
fn named_nodes(tree: &MindNode) -> Result<Vec<(u64, String)>, String> {
    let mut out = Vec::new();
    fn walk(node: &MindNode, out: &mut Vec<(u64, String)>) -> Result<(), String> {
        match marked_id(&node.text) {
            Some((id, label)) => out.push((id, label.trim().to_string())),
            None => {
                return Err(format!(
                    "the reply named a node without an element id: '{}' — every node's text must begin \
                     with `#<id> `, an id from the list it was given",
                    node.text.trim()
                ));
            }
        }
        for child in &node.children {
            walk(child, out)?;
        }
        Ok(())
    }
    walk(tree, &mut out)?;
    Ok(out)
}

/// An element a reply adds, as the walk that resolved it saw it.
struct NewNode {
    id: u64,
    /// How deep the node sat in the reply's tree, which is what decides its shape tier.
    depth: usize,
    /// The element it hangs from: an existing id, or the id of another node in this list.
    parent: Option<u64>,
    label: String,
}

/// The reply's tree with every node marked `#<id> `, and the elements it adds.
///
/// A node without a marker is not an error (ADR 0009). It is resolved against the manifest: the one element
/// whose label it repeats and which nothing else in the reply names is that element renamed; nothing matching
/// makes it a new element, whose id is drawn above every real one; several matching is ambiguous enough to
/// refuse rather than guess, because a guess is a choice the user cannot see.
fn resolve(
    tree: &MindNode,
    manifest: &Manifest,
    first_new: u64,
) -> Result<(MindNode, Vec<NewNode>), String> {
    // The markers the reply did write are checked first, so an invented id is reported as one rather than as
    // a label that happens to match an element.
    let mut claimed: Vec<u64> = Vec::new();
    mark_check(tree, manifest, &mut claimed)?;
    let mut next = first_new;
    let mut added = Vec::new();
    let tree = mark(tree, manifest, &mut claimed, &mut next, &mut added, 0, None)?;
    Ok((tree, added))
}

/// Mermaid's own node ids: `n` and digits, which the parser keeps and a reply sometimes writes where an
/// element handle belongs.
fn is_mermaid_id(text: &str) -> bool {
    let rest = text.strip_prefix('n').unwrap_or("");
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
}

fn mark_check(node: &MindNode, manifest: &Manifest, claimed: &mut Vec<u64>) -> Result<(), String> {
    if let Some((id, _)) = marked_id(&node.text) {
        if !manifest.holds(id) {
            return Err(format!(
                "the reply named element {id}, which the selection does not hold — use only ids from the \
                 element list, and write an added element's label without `#<id>`"
            ));
        }
        if claimed.contains(&id) {
            return Err(format!("the reply named element {id} twice"));
        }
        claimed.push(id);
    }
    for child in &node.children {
        mark_check(child, manifest, claimed)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn mark(
    node: &MindNode,
    manifest: &Manifest,
    claimed: &mut Vec<u64>,
    next: &mut u64,
    added: &mut Vec<NewNode>,
    depth: usize,
    parent: Option<u64>,
) -> Result<MindNode, String> {
    let (text, id) = match marked_id(&node.text) {
        Some((id, label)) => {
            let label = label.trim();
            let label = if label.is_empty() {
                manifest.label_of(id).unwrap_or_default().to_string()
            } else {
                label.to_string()
            };
            (format!("#{id} {label}"), id)
        }
        None => {
            let label = node.text.trim().to_string();
            // Mermaid numbers its own nodes (`n361`). A reply that wrote those meant elements, and reading
            // them as labels would fill the board with boxes called `n361` — the one outcome an addition is
            // not allowed to have. Refusing keeps the worst case "nothing was added" and teaches the handle.
            if is_mermaid_id(&label) {
                return Err(format!(
                    "'{label}' is Mermaid's own node id, not an element: write `#<id> ` with an id from \
                     the list, and the label you want after it"
                ));
            }
            // An element this reply already claimed is not a candidate again: a second copy of the label is
            // a second node, which is what the model wrote.
            let candidates: Vec<u64> = manifest
                .entries
                .iter()
                .filter(|entry| entry.label == label && !claimed.contains(&entry.id))
                .map(|entry| entry.id)
                .collect();
            match candidates.as_slice() {
                [] => {
                    let id = *next;
                    *next += 1;
                    added.push(NewNode {
                        id,
                        depth,
                        parent,
                        label: label.clone(),
                    });
                    (format!("#{id} {label}"), id)
                }
                [id] => (format!("#{id} {label}"), *id),
                _ => {
                    return Err(format!(
                        "the reply names '{label}', which {} elements hold — name the one you mean with \
                         `#<id> `",
                        candidates.len()
                    ));
                }
            }
        }
    };
    if !claimed.contains(&id) {
        claimed.push(id);
    }
    let mut children = Vec::with_capacity(node.children.len());
    for child in &node.children {
        children.push(mark(
            child,
            manifest,
            claimed,
            next,
            added,
            depth + 1,
            Some(id),
        )?);
    }
    Ok(MindNode { text, children })
}

/// `#12 Label` → `(12, "Label")`.
fn marked_id(text: &str) -> Option<(u64, &str)> {
    let rest = text.trim_start().strip_prefix('#')?;
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let id = rest[..digits].parse().ok()?;
    Some((id, &rest[digits..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{Shape, ShapeKind};

    fn shape(id: u64, kind: ShapeKind, from: [f32; 2], to: [f32; 2]) -> Shape {
        Shape {
            kind,
            color: "#e01b24".into(),
            width: 3.0,
            from,
            to,
            fill: None,
            rotate: 0.0,
            points: Vec::new(),
            roundness: None,
            id,
            attach: [None, None],
            file: None,
            exact: true,
        }
    }

    fn board() -> Board {
        Board {
            shapes: vec![
                shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0]),
                shape(2, ShapeKind::Rect, [200.0, 0.0], [280.0, 60.0]),
                shape(3, ShapeKind::Diamond, [400.0, 0.0], [480.0, 60.0]),
            ],
            ..Board::default()
        }
    }

    /// The layout asks for a size per node; in a test the element's own box is the answer, which is what
    /// the renderer supplies in the app.
    fn measure_of(board: &Board) -> impl FnMut(&str, f32, Option<f32>) -> (f32, f32) + '_ {
        move |text: &str, _, _| {
            marked_id(text)
                .and_then(|(id, _)| {
                    board
                        .shape_index_by_id(id)
                        .and_then(|index| crate::canvas::item_bounds(board, ItemId::Shape(index)))
                })
                .map(|box_| (box_.w, box_.h))
                .unwrap_or((60.0, 40.0))
        }
    }

    fn node(text: &str, children: Vec<MindNode>) -> MindNode {
        MindNode {
            text: text.into(),
            children,
        }
    }

    #[test]
    fn the_manifest_is_one_line_per_shape() {
        let board = board();
        let items = [ItemId::Shape(0), ItemId::Shape(1)];
        let manifest = Manifest::of(&board, &items);
        assert_eq!(manifest.entries.len(), 2);
        assert_eq!(manifest.entries[0].id, 1);
        assert_eq!(manifest.entries[0].kind, "rect");
        assert!(manifest.prompt().starts_with("#1 | rect | "));
        // A shape with no label still gets its line; the label is the empty string.
        assert!(manifest.prompt().contains("#2 | rect | \n"));
    }

    #[test]
    fn a_reply_rearranges_the_named_elements_inside_the_frame() {
        let board = board();
        let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
        let frame = Rect {
            x: 0.0,
            y: 0.0,
            w: 280.0,
            h: 60.0,
        };
        let tree = node("#1 Root", vec![node("#2 Child", vec![])]);
        let mut measure = measure_of(&board);
        let patch = plan(&tree, &manifest, &board, frame, None, &mut measure).expect("no plan");
        assert_eq!(patch.moves.len(), 2);
        // Both elements end up inside the frame, and the layout leaves them apart rather than piled.
        let grown = frame.grown(SPACE_GAP + 1.0);
        assert!(
            patch.bounds.x >= grown.x
                && patch.bounds.y >= grown.y
                && patch.bounds.x + patch.bounds.w <= grown.x + grown.w
                && patch.bounds.y + patch.bounds.h <= grown.y + grown.h,
            "the result left the frame: {:?} in {grown:?}",
            patch.bounds
        );
        let placed: Vec<Rect> = patch
            .moves
            .iter()
            .filter_map(|(id, delta)| {
                let index = board.shape_index_by_id(*id)?;
                let mut box_ = crate::canvas::item_bounds(&board, ItemId::Shape(index))?;
                box_.x += delta[0];
                box_.y += delta[1];
                Some(box_)
            })
            .collect();
        assert_eq!(placed.len(), 2);
        let (a, b) = (placed[0], placed[1]);
        let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
        assert!(apart, "the two elements still overlap: {a:?} {b:?}");
    }

    #[test]
    fn a_named_element_keeps_its_label_and_a_new_one_is_written() {
        let mut board = board();
        board.texts.push(crate::canvas::TextItem {
            x: 10.0,
            y: 10.0,
            color: "#e01b24".into(),
            size: 18.0,
            text: "Old".into(),
            link: None,
            container: Some(1),
        });
        let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
        let tree = node("#1 New", vec![node("#2 Child", vec![])]);
        let frame = Rect {
            x: 0.0,
            y: 0.0,
            w: 280.0,
            h: 60.0,
        };
        let mut measure = measure_of(&board);
        let patch = plan(&tree, &manifest, &board, frame, None, &mut measure).expect("no plan");
        // Element 1 has a label, so its text is rewritten; element 2 has none, so the reply's words for it
        // are a description and no label is created.
        assert_eq!(patch.labels, vec![(1, "New".to_string())]);
    }

    #[test]
    fn a_large_element_is_not_spaced_as_a_small_node() {
        // The layout sizes a node from a text tier and clamps it; a 500 px wide element is twice the
        // clamp, and the arrangement must still leave the two boxes apart.
        let board = Board {
            shapes: vec![
                shape(1, ShapeKind::Rect, [0.0, 0.0], [500.0, 120.0]),
                shape(2, ShapeKind::Rect, [600.0, 0.0], [1100.0, 120.0]),
            ],
            ..Board::default()
        };
        let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
        let frame = Rect {
            x: 0.0,
            y: 0.0,
            w: 600.0,
            h: 120.0,
        };
        let tree = node("#1 Root", vec![node("#2 Child", vec![])]);
        let mut measure = measure_of(&board);
        let patch = plan(&tree, &manifest, &board, frame, None, &mut measure).expect("no plan");
        let placed: Vec<Rect> = patch
            .moves
            .iter()
            .filter_map(|(id, delta)| {
                let index = board.shape_index_by_id(*id)?;
                let mut box_ = crate::canvas::item_bounds(&board, ItemId::Shape(index))?;
                box_.x += delta[0];
                box_.y += delta[1];
                Some(box_)
            })
            .collect();
        let (a, b) = (placed[0], placed[1]);
        // Either axis will do: which way the pair is laid out is the reading's business, and the frame is
        // too short for the two of them side by side.
        let apart = a.x + a.w <= b.x + 0.5
            || b.x + b.w <= a.x + 0.5
            || a.y + a.h <= b.y + 0.5
            || b.y + b.h <= a.y + 0.5;
        assert!(apart, "two large elements still overlap: {a:?} {b:?}");
    }

    #[test]
    fn an_unknown_id_is_refused_with_its_number() {
        let board = board();
        let manifest = Manifest::of(&board, &[ItemId::Shape(0)]);
        let tree = node("#1 Root", vec![node("#9 Ghost", vec![])]);
        let mut measure = measure_of(&board);
        let why = plan(
            &tree,
            &manifest,
            &board,
            Rect::default(),
            None,
            &mut measure,
        )
        .unwrap_err();
        assert!(why.contains("9"), "{why}");
        assert!(why.contains("does not hold"), "{why}");
        assert!(why.contains("without `#<id>`"), "{why}");
    }

    /// `spread` exists because the layout sizes a node from a text tier, so a big element's real box can
    /// overlap its neighbour's. It may not add spacing of its own: the layout already chose that, and a
    /// second gap on top of it is what made a table look stretched.
    #[test]
    fn spreading_only_separates_boxes_that_touch() {
        let box_ = Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 60.0,
        };
        // Boxes ten apart: tight, but the layout chose it and they do not touch, so they stay.
        let mut placed = vec![
            (1, box_, [50.0, 30.0]),
            (2, box_, [160.0, 30.0]),
            (3, box_, [270.0, 30.0]),
        ];
        spread(&mut placed, PATCH_CLEARANCE);
        assert_eq!(placed[1].2[0], 160.0);
        assert_eq!(placed[2].2[0], 270.0);
        // Two that overlap: separated by the clearance, not by a gap.
        let mut placed = vec![(1, box_, [50.0, 30.0]), (2, box_, [90.0, 30.0])];
        spread(&mut placed, PATCH_CLEARANCE);
        let gap = placed[1].2[0] - placed[0].2[0] - 100.0;
        assert!(
            (gap - PATCH_CLEARANCE).abs() < 0.01,
            "spread added {gap} where {PATCH_CLEARANCE} was asked"
        );
    }

    /// A weaver is a reading a reader did not ask for: swapping two equal elements' places must beat a
    /// layout that draws their bound lines across each other.
    #[test]
    fn untangling_permutes_places_without_respacing() {
        let box_ = Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 60.0,
        };
        // 1—2 and 3—4 are the bound pairs. 1 and 3 sit on the top row, 2 and 4 below them crossed over.
        let mut placed = vec![
            (1, box_, [50.0, 30.0]),
            (3, box_, [250.0, 30.0]),
            (2, box_, [250.0, 130.0]),
            (4, box_, [50.0, 130.0]),
        ];
        let pairs = [(1, 2), (3, 4)];
        assert_eq!(crossings_at(&placed, &pairs), 1);
        untangle(&mut placed, &pairs);
        assert_eq!(crossings_at(&placed, &pairs), 0);
        // The set of places is only permuted, never re-spaced.
        let mut xs: Vec<f32> = placed.iter().map(|(_, _, at)| at[0]).collect();
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(xs, vec![50.0, 50.0, 250.0, 250.0]);
    }

    /// A board where element 1 is labelled `60°` and element 2 `Wheels`.
    fn labelled() -> Board {
        let mut board = board();
        for (container, text) in [(1, "60°"), (2, "Wheels")] {
            board.texts.push(TextItem {
                x: 0.0,
                y: 0.0,
                color: "#e01b24".into(),
                size: 14.0,
                text: text.into(),
                link: None,
                container: Some(container),
            });
        }
        board
    }

    fn framed() -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            w: 280.0,
            h: 60.0,
        }
    }

    /// A bare label nothing on the board repeats is a node the reply is adding (ADR 0009).
    #[test]
    fn a_bare_label_adds_an_element() {
        let board = labelled();
        let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
        let tree = node("#1 60°", vec![node("Cog", vec![])]);
        let mut measure = measure_of(&board);
        let patch = plan(&tree, &manifest, &board, framed(), None, &mut measure).expect("a patch");
        assert_eq!(patch.adds.len(), 1, "the bare node is a new element");
        assert_eq!(patch.adds[0].text.text, "Cog");
        assert!(
            patch.adds[0].edge.is_some(),
            "a new node hangs from its parent"
        );
        assert!(
            patch.moves.iter().any(|(id, _)| *id == 1),
            "the named element still moves"
        );
    }

    /// The label exactly one element carries is that element renamed, not a second copy of it.
    #[test]
    fn a_bare_label_that_repeats_one_element_renames_it() {
        let board = labelled();
        let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
        let tree = node("60°", vec![]);
        let mut measure = measure_of(&board);
        let patch = plan(&tree, &manifest, &board, framed(), None, &mut measure).expect("a patch");
        assert!(
            patch.adds.is_empty(),
            "a repeated label is not a new element"
        );
        assert!(
            patch.moves.iter().any(|(id, _)| *id == 1),
            "the element it names is the one placed"
        );
    }

    /// A label several elements share would make the choice for the user, so the reply is refused.
    #[test]
    fn a_bare_label_several_elements_share_is_refused() {
        let mut board = labelled();
        board.texts[1].text = "60°".to_string();
        let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
        let tree = node("60°", vec![]);
        let mut measure = measure_of(&board);
        let why = plan(&tree, &manifest, &board, framed(), None, &mut measure).unwrap_err();
        assert!(why.contains("2 elements hold"), "{why}");
    }

    /// A label the reply already named by id belongs to that element, so the bare copy is a second node.
    #[test]
    fn a_bare_label_is_new_when_the_reply_named_the_element() {
        let board = labelled();
        let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
        let tree = node("#1 60°", vec![node("60°", vec![])]);
        let mut measure = measure_of(&board);
        let patch = plan(&tree, &manifest, &board, framed(), None, &mut measure).expect("a patch");
        assert_eq!(patch.adds.len(), 1, "the element is already named by id");
    }

    #[test]
    fn naming_an_element_twice_is_refused() {
        let board = board();
        let manifest = Manifest::of(&board, &[ItemId::Shape(0)]);
        let tree = node("#1 A", vec![node("#1 B", vec![])]);
        let mut measure = measure_of(&board);
        let why = plan(
            &tree,
            &manifest,
            &board,
            Rect::default(),
            None,
            &mut measure,
        )
        .unwrap_err();
        assert!(why.contains("twice"), "{why}");
    }

    #[test]
    fn planning_twice_changes_nothing_the_second_time() {
        let board = board();
        let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
        let frame = Rect {
            x: 0.0,
            y: 0.0,
            w: 280.0,
            h: 60.0,
        };
        let tree = node("#1 Root", vec![node("#2 Child", vec![])]);
        let mut measure = measure_of(&board);
        let patch = plan(&tree, &manifest, &board, frame, None, &mut measure).expect("no plan");
        // Apply the plan to a copy and plan the same reply again: it should ask for nothing.
        let mut moved = board.clone();
        for (id, delta) in &patch.moves {
            let index = moved.shape_index_by_id(*id).unwrap();
            moved.shapes[index].from[0] += delta[0];
            moved.shapes[index].from[1] += delta[1];
            moved.shapes[index].to[0] += delta[0];
            moved.shapes[index].to[1] += delta[1];
        }
        let mut measure = measure_of(&moved);
        let again = plan(&tree, &manifest, &moved, frame, None, &mut measure).expect("no plan");
        assert!(again.is_empty(), "{:?}", again.moves);
    }
}
