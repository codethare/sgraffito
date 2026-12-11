//! A reply that names the elements a selection already holds, and the geometry it asks for.
//!
//! The assistant never sees the board, so a selection-scope request carries an **element manifest**: the
//! shapes the selection holds, each with its stable id, its kind and its label. A reply writes a node as
//! `#<id> <label>`, which keeps the id inside the mermaid text and needs no extension to the grammar.
//!
//! What a reply may do is deliberately narrow: it moves the named elements into an arrangement and may
//! rewrite the label of a named element. It cannot create or delete one, so ids, bound labels and line
//! endpoints stay where the rest of the program expects them.

use crate::ai::{self, MindNode, TextMeasure};
use crate::canvas::{Board, ItemId, Rect, SPACE_GAP};

/// How much of the manifest travels into the request. A selection can be a whole diagram; past this the
/// list is cut and the prompt says so, so a reply that leaves an element out is read as leaving it alone.
pub const MANIFEST_MAX_BYTES: usize = 4000;

/// How much of an element's label the manifest carries. The model needs to recognise the element, not to
/// read it in full.
pub const MANIFEST_LABEL_CHARS: usize = 40;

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
            let label = board
                .bound_text(shape.id)
                .map(|text| clip(&text.text, MANIFEST_LABEL_CHARS))
                .unwrap_or_default();
            let line = format!("{} | {} | {}\n", shape.id, kind_name(shape.kind), label);
            if bytes + line.len() > MANIFEST_MAX_BYTES {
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
            out.push_str(&format!(
                "{} | {} | {}\n",
                entry.id, entry.kind, entry.label
            ));
        }
        if self.truncated {
            out.push_str("(the list is cut; the elements it leaves out are not yours to touch)\n");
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

fn clip(text: &str, chars: usize) -> String {
    let mut out: String = text.chars().take(chars).collect();
    if out.chars().count() < text.chars().count() {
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
    /// Where the result stands, so a caller can tell how far the answer reached.
    pub bounds: Rect,
}

impl Patch {
    pub fn is_empty(&self) -> bool {
        self.moves
            .iter()
            .all(|(_, d)| d[0].abs() < 0.01 && d[1].abs() < 0.01)
            && self.labels.is_empty()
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
    let named = named_nodes(tree)?;
    // Every node must name an element the manifest carried, at most once.
    let mut seen: Vec<u64> = Vec::new();
    for (id, _) in &named {
        if !manifest.holds(*id) {
            return Err(format!(
                "the reply named element {id}, which the selection does not hold"
            ));
        }
        if seen.contains(id) {
            return Err(format!("the reply named element {id} twice"));
        }
        seen.push(*id);
    }
    if named.is_empty() {
        return Err("the reply named no element".to_string());
    }
    // Labels: a rewrite lands only where a label already exists, because creating one is an addition and a
    // patch adds nothing. A node's text for an unlabelled element is the model describing it, not a request
    // to write on it.
    let mut labels = Vec::new();
    for (id, text) in &named {
        if text.is_empty() || manifest.label_of(*id) == Some(text.as_str()) {
            continue;
        }
        if board.bound_text(*id).is_some() {
            labels.push((*id, text.clone()));
        }
    }
    // The layout tree keeps the marker in the node text, so a laid-out node can be mapped back to its
    // element even when two elements share a label.
    let layout_tree = marked_tree(tree, manifest);
    let sizes = &board;
    // The layout spaces the elements themselves, so a big rectangle reserves the room it needs rather
    // than the room its label measured.
    let mut measured = |text: &str, size: f32, wrap: Option<f32>| {
        if let Some((id, _)) = marked_id(text)
            && let Some(index) = sizes.shape_index_by_id(id)
            && let Some(box_) = crate::canvas::item_bounds(sizes, ItemId::Shape(index))
        {
            return (box_.w, box_.h);
        }
        measure(text, size, wrap)
    };
    // The rules name the reading; a patch also has to fit a frame that already exists, so the two trees are
    // always on the list of drawings to cost — a ring is the only reading of a shallow map, and a ring does
    // not fit a wide, short selection.
    let mut kinds = ai::layout_kinds(preference, None, &layout_tree);
    if preference.is_none() {
        for kind in [
            ai::MapKind::Tree(ai::Dir::Right),
            ai::MapKind::Tree(ai::Dir::Down),
        ] {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    let mut best: Option<(f32, f32, Patch)> = None;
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
        let mut bounds: Option<Rect> = None;
        let mut complete = true;
        // The node's text is what carries the marker; the shape it labels is where its centre goes.
        for text in &laid.texts {
            let Some((id, _)) = marked_id(&text.text) else {
                continue;
            };
            let Some(index) = board.shape_index_by_id(id) else {
                complete = false;
                break;
            };
            let Some(laid_box) = text
                .container
                .and_then(|shape_id| laid.shape_index_by_id(shape_id))
                .and_then(|at| crate::canvas::item_bounds(&laid, ItemId::Shape(at)))
            else {
                complete = false;
                break;
            };
            let Some(current) = crate::canvas::item_bounds(board, ItemId::Shape(index)) else {
                complete = false;
                break;
            };
            // The layout adds a node's padding around the measured size, so its box is wider than the
            // element. The element keeps its own size and only its centre travels.
            let centre = [laid_box.x + laid_box.w / 2.0, laid_box.y + laid_box.h / 2.0];
            let target = Rect {
                x: centre[0] - current.w / 2.0,
                y: centre[1] - current.h / 2.0,
                w: current.w,
                h: current.h,
            };
            moves.push((
                id,
                [
                    centre[0] - (current.x + current.w / 2.0),
                    centre[1] - (current.y + current.h / 2.0),
                ],
            ));
            bounds = Some(match bounds {
                Some(box_) => Rect {
                    x: box_.x.min(target.x),
                    y: box_.y.min(target.y),
                    w: (box_.x + box_.w).max(target.x + target.w) - box_.x.min(target.x),
                    h: (box_.y + box_.h).max(target.y + target.h) - box_.y.min(target.y),
                },
                None => target,
            });
        }
        if !complete || moves.len() != named.len() {
            continue;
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
        let grown = frame.grown(SPACE_GAP);
        // A result that fits the frame (plus one gap) wins; when none fits, the one that overflows least.
        let overflow = (bounds.x - grown.x)
            .max(grown.x + grown.w - (bounds.x + bounds.w))
            .max(bounds.y - grown.y)
            .max(grown.y + grown.h - (bounds.y + bounds.h))
            .max(0.0);
        let area = bounds.w * bounds.h;
        let patch = Patch {
            moves,
            labels: labels.clone(),
            bounds,
        };
        if best.as_ref().is_none_or(|(best_overflow, best_area, _)| {
            (overflow, area) < (*best_overflow, *best_area)
        }) {
            best = Some((overflow, area, patch));
        }
    }
    best.map(|(_, _, patch)| patch)
        .ok_or_else(|| "the reply's arrangement could not be placed".to_string())
}

/// The `#<id> <label>` nodes of `tree`, in preorder.
fn named_nodes(tree: &MindNode) -> Result<Vec<(u64, String)>, String> {
    let mut out = Vec::new();
    fn walk(node: &MindNode, out: &mut Vec<(u64, String)>) -> Result<(), String> {
        match marked_id(&node.text) {
            Some((id, label)) => out.push((id, label.trim().to_string())),
            None => {
                return Err(format!(
                    "the reply named a node without an element id: '{}'",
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

/// The same tree with every node text rewritten to `#<id> <label>`, which is what the layout carries so a
/// placed node can be mapped back to its element.
fn marked_tree(tree: &MindNode, manifest: &Manifest) -> MindNode {
    let text = match marked_id(&tree.text) {
        Some((id, label)) => {
            let label = if label.trim().is_empty() {
                manifest.label_of(id).unwrap_or_default()
            } else {
                label.trim()
            };
            format!("#{id} {label}")
        }
        None => tree.text.clone(),
    };
    MindNode {
        text,
        children: tree
            .children
            .iter()
            .map(|child| marked_tree(child, manifest))
            .collect(),
    }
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
        assert!(manifest.prompt().starts_with("1 | rect | "));
        // A shape with no label still gets its line; the label is the empty string.
        assert!(manifest.prompt().contains("2 | rect | \n"));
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
    }

    #[test]
    fn a_node_without_an_id_is_refused() {
        let board = board();
        let manifest = Manifest::of(&board, &[ItemId::Shape(0)]);
        let tree = node("Root", vec![]);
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
        assert!(why.contains("without an element id"), "{why}");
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
