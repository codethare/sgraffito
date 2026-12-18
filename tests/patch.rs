//! A patch: the element manifest a selection request carries, the arrangement it plans, and the change it
//! makes on the board — moves, label rewrites and added elements, with the lines bound to them following.

use sgraffito::canvas::{Attachment, Board, ItemId, Rect, Shape, ShapeKind, TextItem, item_bounds};
use sgraffito::patch::{Manifest, Patch};

fn shape(id: u64, kind: ShapeKind, from: [f32; 2], to: [f32; 2]) -> Shape {
    Shape {
        file: None,
        roundness: None,
        points: Vec::new(),
        kind,
        color: "#e01b24".into(),
        width: 2.0,
        from,
        to,
        rotate: 0.0,
        id,
        attach: [None, None],
        fill: None,
        exact: false,
    }
}

fn label(container: u64, text: &str, x: f32, y: f32) -> TextItem {
    TextItem {
        x,
        y,
        color: "#e01b24".into(),
        size: 18.0,
        text: text.into(),
        link: None,
        container: Some(container),
    }
}

fn board(shapes: Vec<Shape>) -> Board {
    Board {
        strokes: Vec::new(),
        texts: Vec::new(),
        shapes,
        notes: Vec::new(),
    }
}

#[test]
fn a_patch_moves_a_shape_and_rewrites_its_label() {
    let mut board = board(vec![
        shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0]),
        shape(2, ShapeKind::Rect, [200.0, 0.0], [280.0, 60.0]),
    ]);
    board.texts.push(label(1, "Old", 10.0, 10.0));
    board.texts.push(label(2, "Other", 210.0, 10.0));
    let before = item_bounds(&board, ItemId::Shape(0)).expect("no box");
    let other_before = item_bounds(&board, ItemId::Shape(1)).expect("no box");

    let damage = board.apply_patch(&[(1, [40.0, 25.0])], &[(1, "New".to_string())]);

    let after = item_bounds(&board, ItemId::Shape(0)).expect("no box");
    assert_eq!(after.x, before.x + 40.0);
    assert_eq!(after.y, before.y + 25.0);
    assert_eq!(board.texts[0].text, "New");
    // The label's own box is part of the damage, because its words changed.
    let damage = damage.expect("no damage");
    assert!(damage.contains(10.0, 10.0), "{damage:?}");
    // The shape that was not named has not moved.
    assert_eq!(
        item_bounds(&board, ItemId::Shape(1)).expect("no box"),
        other_before
    );
}

#[test]
fn a_patch_drags_the_lines_bound_to_what_it_moves() {
    // A line from shape 1 to shape 2 is attached at both ends: moving 1 must move the line's start.
    let mut board = board(vec![
        shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0]),
        shape(2, ShapeKind::Rect, [200.0, 0.0], [280.0, 60.0]),
        {
            let mut line = shape(3, ShapeKind::Line, [80.0, 30.0], [200.0, 30.0]);
            line.attach = [
                Some(Attachment {
                    shape: 1,
                    at: [1.0, 0.0],
                }),
                Some(Attachment {
                    shape: 2,
                    at: [-1.0, 0.0],
                }),
            ];
            line
        },
    ]);
    let before_start = board.shapes[2].from;
    board.apply_patch(&[(1, [0.0, 100.0])], &[]);
    // The rectangle went down, and the line's start followed it rather than staying behind.
    assert!(
        board.shapes[2].from[1] > before_start[1] + 50.0,
        "{:?}",
        board.shapes[2]
    );
}

#[test]
fn a_patch_preview_holds_only_what_changed() {
    let mut board = board(vec![
        shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0]),
        shape(2, ShapeKind::Rect, [200.0, 0.0], [280.0, 60.0]),
    ]);
    board.texts.push(label(1, "Old", 10.0, 10.0));
    board.texts.push(label(2, "Other", 210.0, 10.0));

    let patch = Patch {
        moves: vec![(1, [40.0, 0.0])],
        labels: vec![(1, "New".to_string())],
        ..Default::default()
    };
    let (preview, skip) = sgraffito::patch::preview(&board, &patch);
    // The moved shape and its label stand in for the committed ones; the other shape and its label are
    // not in the preview, because drawing them again would double their pixels. The skip list names
    // exactly the committed elements the preview replaces, so nothing is left painted underneath and
    // nothing is hidden without a copy.
    assert_eq!(preview.shapes.len(), 1);
    assert_eq!(preview.shapes[0].id, 1);
    assert_eq!(preview.texts.len(), 1);
    assert_eq!(preview.texts[0].text, "New");
    assert_eq!(skip, vec![ItemId::Shape(0), ItemId::Text(0)]);
    // The document itself is untouched: a preview is not a change.
    assert_eq!(board.texts[0].text, "Old");
    assert_eq!(board.shapes[0].from, [0.0, 0.0]);
}

#[test]
fn the_manifest_names_the_shapes_and_their_labels() {
    let mut board = board(vec![
        shape(7, ShapeKind::Diamond, [0.0, 0.0], [80.0, 60.0]),
        shape(9, ShapeKind::Arrow, [0.0, 100.0], [80.0, 100.0]),
    ]);
    board.texts.push(label(7, "Decision", 10.0, 10.0));
    let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
    // The arrow is a connector: it follows its ends, so it is not an arrangement target.
    assert_eq!(manifest.entries.len(), 1);
    assert_eq!(manifest.entries[0].id, 7);
    assert_eq!(manifest.entries[0].kind, "diamond");
    assert_eq!(manifest.entries[0].label, "Decision");
    assert!(!manifest.prompt().contains("#9"), "{}", manifest.prompt());
    assert!(manifest.prompt().contains("#7 | diamond | Decision"));
}

#[test]
fn a_long_label_is_clipped_and_says_so() {
    let mut board = board(vec![shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0])]);
    let long: String = "x".repeat(200);
    board.texts.push(label(1, &long, 0.0, 0.0));
    let manifest = Manifest::of(&board, &[ItemId::Shape(0)]);
    let label = &manifest.entries[0].label;
    assert_eq!(
        label.chars().count(),
        sgraffito::patch::MANIFEST_LABEL_CHARS + 1
    );
    assert!(label.ends_with('…'));
    // A note is not a patch target, and neither is a free text: they have no stable id to name.
    assert!(Manifest::of(&board, &[ItemId::Text(0)]).entries.is_empty());
}

/// The reply that interrupted a rearrangement in the field: the model wrote Mermaid's own node ids
/// (`n361`) instead of the `#<id>` handles, so no element could be named. The parser stays strict; what
/// must change is that the manifest and the refusal both teach the shape it should have used.
#[test]
fn the_field_reply_is_refused_and_the_refusal_teaches_the_shape() {
    let reply = "mindmap\n  n361\n    n362";

    let parsed = sgraffito::ai::parse_diagram(reply).expect("the reply parses");
    let board = board(vec![
        shape(361, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0]),
        shape(362, ShapeKind::Rect, [200.0, 0.0], [280.0, 60.0]),
    ]);
    let manifest = Manifest::of(&board, &[ItemId::Shape(0), ItemId::Shape(1)]);
    let mut measure = |_: &str, _: f32, _: Option<f32>| (80.0f32, 60.0f32);
    let why = sgraffito::patch::plan(
        &parsed.tree,
        &manifest,
        &board,
        Rect::default(),
        None,
        &mut measure,
    )
    .expect_err("no element can be named");
    assert!(why.contains("n361"), "the node is not named: {why}");
    // The refusal names the shape the model should have written, not only that it wrote the wrong one.
    assert!(
        why.contains("#<id>"),
        "the refusal does not teach the shape: {why}"
    );
    // The lines the model reads carry that same marker, so the list and the rule agree.
    let listed = manifest.prompt();
    assert!(listed.contains("#361 | rect"), "{listed}");
}

/// A rule with no example is what the field reply misread.
#[test]
fn the_patch_prompt_shows_how_the_marker_is_written() {
    let prompt = sgraffito::ai::PATCH_PROMPT;
    assert!(
        prompt.contains("mermaid\n") && prompt.contains("mindmap"),
        "{prompt}"
    );
}

/// A reply that re-orders bound connectors' shapes must not weave them, and moving elements must not
/// compound the layout's spacing: the field complaint was "gaps far too large, lines crossing".
#[test]
fn a_rearrangement_leaves_no_crossing_and_no_runaway_gap() {
    // Ten closed shapes, which the rules read as a table: the layout spaces the cells itself, so a second
    // push on top of that spacing is what made a 32 px gap read as 100.
    let mut shapes = Vec::new();
    for i in 0..10u64 {
        let x = (i % 5) as f32 * 140.0;
        let y = (i / 5) as f32 * 110.0;
        shapes.push(shape(i + 1, ShapeKind::Rect, [x, y], [x + 100.0, y + 60.0]));
    }
    for (i, (a, b)) in [(1u64, 2u64), (6, 7)].iter().enumerate() {
        let mut line = shape(20 + i as u64, ShapeKind::Line, [100.0, 30.0], [240.0, 30.0]);
        line.attach = [
            Some(Attachment {
                shape: *a,
                at: [1.0, 0.0],
            }),
            Some(Attachment {
                shape: *b,
                at: [-1.0, 0.0],
            }),
        ];
        shapes.push(line);
    }
    let mut board = board(shapes);
    for i in 1..=10u64 {
        board.texts.push(label(i, &format!("R{i}"), 0.0, 0.0));
    }
    // The model's order interleaves the two bound pairs: 1—2 is drawn across 6—7.
    let reply = "mindmap\n  #1 R1\n    #6 R6\n    #2 R2\n    #7 R7\n    #3 R3\n    #8 R8\n    #4 R4\n    #9 R9\n    #5 R5\n    #10 R10\n";
    let parsed = sgraffito::ai::parse_diagram(reply).expect("parses");
    let ids: Vec<ItemId> = (0..12).map(ItemId::Shape).collect();
    let manifest = Manifest::of(&board, &ids);
    // A connector is geometry, not an arrangement target.
    assert!(
        !manifest.prompt().contains("#20"),
        "a line is in the manifest: {}",
        manifest.prompt()
    );
    let frame = Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 500.0,
    };
    let mut measure = |_: &str, _: f32, _: Option<f32>| (100.0f32, 60.0f32);
    let patch = sgraffito::patch::plan(&parsed.tree, &manifest, &board, frame, None, &mut measure)
        .expect("no plan");
    let (after, _skip) = sgraffito::patch::preview(&board, &patch);
    assert_eq!(sgraffito::ai::crossings_of(&after), 0, "the lines weave");
    let boxes: Vec<Rect> = (0..10)
        .filter_map(|i| item_bounds(&after, ItemId::Shape(i)))
        .collect();
    // The spacing a reader sees is each box's nearest row or column neighbour, not the distance across
    // the board: two boxes on a diagonal are not a pair anyone compares.
    for a in 0..boxes.len() {
        let mut nearest = f32::MAX;
        for b in 0..boxes.len() {
            if a == b {
                continue;
            }
            let dx = (boxes[a].x - (boxes[b].x + boxes[b].w))
                .max(boxes[b].x - (boxes[a].x + boxes[a].w))
                .max(0.0);
            let dy = (boxes[a].y - (boxes[b].y + boxes[b].h))
                .max(boxes[b].y - (boxes[a].y + boxes[a].h))
                .max(0.0);
            let share_x =
                boxes[a].x < boxes[b].x + boxes[b].w && boxes[b].x < boxes[a].x + boxes[a].w;
            let share_y =
                boxes[a].y < boxes[b].y + boxes[b].h && boxes[b].y < boxes[a].y + boxes[a].h;
            let gap = if share_y {
                dx
            } else if share_x {
                dy
            } else {
                continue;
            };
            nearest = nearest.min(gap);
        }
        // The layout's own cell spacing is the single gap; a connector given a cell of its own used to
        // stretch this to 160, because a long thin line box becomes a whole column.
        assert!(nearest <= 104.0, "box {a} sits {nearest} from everything");
    }
}

/// A connector has no place of its own in an arrangement: it follows the two things it joins.
#[test]
fn a_connector_cannot_be_a_patch_target() {
    let board = board(vec![
        shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0]),
        shape(2, ShapeKind::Rect, [200.0, 0.0], [280.0, 60.0]),
        {
            let mut line = shape(3, ShapeKind::Line, [80.0, 30.0], [200.0, 30.0]);
            line.attach = [
                Some(Attachment {
                    shape: 1,
                    at: [1.0, 0.0],
                }),
                Some(Attachment {
                    shape: 2,
                    at: [-1.0, 0.0],
                }),
            ];
            line
        },
    ]);
    let manifest = Manifest::of(
        &board,
        &[ItemId::Shape(0), ItemId::Shape(1), ItemId::Shape(2)],
    );
    assert!(!manifest.prompt().contains("#3"), "{}", manifest.prompt());
    let parsed =
        sgraffito::ai::parse_diagram("mindmap\n  #1 A\n    #3 Line").expect("the reply parses");
    let measure = |_: &str, _: f32, _: Option<f32>| (80.0f32, 60.0f32);
    let why = sgraffito::patch::plan(
        &parsed.tree,
        &manifest,
        &board,
        Rect::default(),
        None,
        &mut { measure },
    )
    .expect_err("a connector was accepted as a target");
    assert!(why.contains('3'), "{why}");
}

/// An arrangement that fits the selection's frame wins over one that does not, so nothing a patch
/// moves is left outside the frame the user selected (plus one gap).
#[test]
fn a_patch_lands_inside_the_frame_when_a_reading_fits() {
    let mut board = board(vec![
        shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 150.0]),
        shape(2, ShapeKind::Rect, [260.0, 0.0], [410.0, 150.0]),
        shape(3, ShapeKind::Rect, [520.0, 0.0], [760.0, 80.0]),
        shape(4, ShapeKind::Rect, [0.0, 200.0], [80.0, 350.0]),
    ]);
    for i in 1..=4u64 {
        board.texts.push(label(i, &format!("R{i}"), 0.0, 0.0));
    }
    // A decomposition three levels deep: the rules allow a tree and a ring, and the ring is wider.
    let reply = "mindmap\n  #1 R1\n    #2 B0\n      #3 L0\n      #4 L1\n";
    let parsed = sgraffito::ai::parse_diagram(reply).expect("parses");
    let ids: Vec<ItemId> = (0..4).map(ItemId::Shape).collect();
    let manifest = Manifest::of(&board, &ids);
    let frame = Rect {
        x: 0.0,
        y: 0.0,
        w: 300.0,
        h: 600.0,
    };
    let mut measure =
        |text: &str, _: f32, _: Option<f32>| (14.0 * text.chars().count() as f32, 24.0f32);
    let patch = sgraffito::patch::plan(&parsed.tree, &manifest, &board, frame, None, &mut measure)
        .expect("no plan");
    let grown = frame.grown(sgraffito::canvas::SPACE_GAP);
    let inside = |box_: Rect| {
        box_.x >= grown.x - 0.01
            && box_.y >= grown.y - 0.01
            && box_.x + box_.w <= grown.x + grown.w + 0.01
            && box_.y + box_.h <= grown.y + grown.h + 0.01
    };
    assert!(
        inside(patch.bounds),
        "the arrangement landed {}x{} at ({}, {}), outside the frame grown by one gap",
        patch.bounds.w,
        patch.bounds.h,
        patch.bounds.x,
        patch.bounds.y
    );
    let (after, _skip) = sgraffito::patch::preview(&board, &patch);
    for i in 0..4 {
        let box_ = item_bounds(&after, ItemId::Shape(i)).expect("a box");
        assert!(inside(box_), "shape {i} left the frame: {box_:?}");
    }
}

/// A reply that adds a node: the document gains that element's shape, its bound label and the line to its
/// parent, all with ids the board minted — the reply's own numbering never reaches the document.
#[test]
fn a_reply_that_adds_a_node_lands_it_on_the_board() {
    let mut board = board(vec![shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0])]);
    board.texts.push(label(1, "Root", 0.0, 0.0));
    let manifest = Manifest::of(&board, &[ItemId::Shape(0)]);
    let reply = "mindmap\n  #1 Root\n    Cog\n";
    let parsed = sgraffito::ai::parse_diagram(reply).expect("parses");
    let frame = Rect {
        x: 0.0,
        y: 0.0,
        w: 400.0,
        h: 300.0,
    };
    let mut measure = |_: &str, _: f32, _: Option<f32>| (60.0f32, 30.0f32);
    let patch = sgraffito::patch::plan(&parsed.tree, &manifest, &board, frame, None, &mut measure)
        .expect("no plan");
    assert_eq!(patch.adds.len(), 1, "the bare node is a new element");
    let before = board.shapes.len();
    let (_damage, added) = sgraffito::patch::land(&mut board, &patch);
    assert_eq!(added.len(), 1);
    assert_eq!(
        board.shapes.len(),
        before + 2,
        "the element and the line that hangs it from its parent"
    );
    let id = added[0];
    assert_ne!(id, 1, "the added element is given an id of its own");
    let text = board
        .bound_text(id)
        .expect("the new element carries its label");
    assert_eq!(text.text, "Cog");
    let edge = board
        .shapes
        .iter()
        .find(|shape| shape.kind == ShapeKind::Line)
        .expect("the line to the parent");
    assert_eq!(
        edge.attach[0].map(|attachment| attachment.shape),
        Some(1),
        "the line leaves the element the new one hangs from"
    );
    assert_eq!(edge.attach[1].map(|attachment| attachment.shape), Some(id));
}

#[test]
fn adding_several_nodes_attaches_each_line_to_its_own_element() {
    let mut board = board(vec![shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0])]);
    board.texts.push(label(1, "Root", 0.0, 0.0));
    let manifest = Manifest::of(&board, &[ItemId::Shape(0)]);
    let reply = "mindmap\n  #1 Root\n    One\n    Two\n    Three\n";
    let parsed = sgraffito::ai::parse_diagram(reply).expect("parses");
    let frame = item_bounds(&board, ItemId::Shape(0))
        .expect("box")
        .grown(200.0);
    let mut measure = |_: &str, _: f32, _: Option<f32>| (60.0f32, 30.0f32);
    let patch = sgraffito::patch::plan(&parsed.tree, &manifest, &board, frame, None, &mut measure)
        .expect("the additions must arrange");
    let bounds = patch.bounds.grown(0.05);
    for add in &patch.adds {
        for corner in [add.shape.from, add.shape.to] {
            assert!(
                bounds.contains(corner[0], corner[1]),
                "an added node stands outside the planned bounds at {corner:?}: {:?}",
                patch.bounds
            );
        }
    }
    let (_damage, added) = sgraffito::patch::land(&mut board, &patch);
    assert_eq!(added.len(), 3);
    for id in &added {
        let text = board.bound_text(*id).expect("an added label").text.clone();
        let line = board
            .shapes
            .iter()
            .filter(|shape| !shape.kind.is_closed())
            .find(|shape| shape.attach[1].is_some_and(|attachment| attachment.shape == *id))
            .unwrap_or_else(|| panic!("no line reaches the added element {id} ({text})"));
        assert_eq!(line.attach[0].map(|attachment| attachment.shape), Some(1));
        assert!(
            board
                .shapes
                .iter()
                .any(|shape| shape.id == *id && shape.kind.is_closed()),
            "the line's child end must name a closed added element, not another line"
        );
    }
}

/// A selection-scope reply that adds nodes to a routed diagram used to fail its own cleanliness check:
/// every addition after the first had its line pointed at the previous addition's edge id, which made the
/// arrangement cross itself and sent the request through the repair loop.
#[test]
fn adding_nodes_to_a_routed_selection_plans_without_crossing() {
    use sgraffito::ai::{MapKind, MindNode, crossings_of, layout_mindmap, piercings_of};
    fn leaf(text: &str) -> MindNode {
        MindNode {
            text: text.into(),
            children: Vec::new(),
        }
    }
    let tree = MindNode {
        text: "Root".into(),
        children: (0..3)
            .map(|i| MindNode {
                text: format!("Branch {i}"),
                children: (0..3).map(|c| leaf(&format!("Leaf {i}.{c}"))).collect(),
            })
            .collect(),
    };
    let mut measure = |text: &str, size: f32, wrap: Option<f32>| {
        let natural = text.chars().count() as f32 * size * 0.6;
        let lines = match wrap {
            Some(width) if width > 0.0 => (natural / width).ceil().max(1.0),
            _ => 1.0,
        };
        (natural, lines * size * 1.2)
    };
    let board = layout_mindmap(
        MapKind::Grid,
        &tree,
        [200.0, 300.0],
        900.0,
        "#e01b24",
        &mut measure,
    );
    // Read the routed diagram back as a patch reply naming its own elements.
    let mut children = Vec::new();
    for line in board.shapes.iter().filter(|s| !s.kind.is_closed()) {
        if let (Some(a), Some(b)) = (line.attach[0], line.attach[1]) {
            children.push((a.shape, b.shape));
        }
    }
    let has_parent: Vec<u64> = children.iter().map(|(_, child)| *child).collect();
    let root = board
        .shapes
        .iter()
        .filter(|s| s.kind.is_closed())
        .map(|s| s.id)
        .find(|id| !has_parent.contains(id))
        .expect("a root");
    fn named(board: &Board, id: u64) -> String {
        let label = board
            .bound_text(id)
            .map(|t| t.text.clone())
            .unwrap_or_default();
        format!("#{id} {label}")
    }
    fn build(board: &Board, children: &[(u64, u64)], id: u64, seen: &mut Vec<u64>) -> MindNode {
        seen.push(id);
        let next: Vec<u64> = children
            .iter()
            .filter(|(parent, child)| *parent == id && !seen.contains(child))
            .map(|(_, child)| *child)
            .collect();
        let kids = next
            .into_iter()
            .map(|child| build(board, children, child, seen))
            .collect();
        MindNode {
            text: named(board, id),
            children: kids,
        }
    }
    let mut seen = Vec::new();
    let mut reply = build(&board, &children, root, &mut seen);
    // The assistant adds four nodes to the selected branches.
    for i in 0..4 {
        let at = i % reply.children.len();
        reply.children[at].children.push(leaf(&format!("New {i}")));
    }
    let ids: Vec<ItemId> = (0..board.shapes.len()).map(ItemId::Shape).collect();
    let manifest = Manifest::of(&board, &ids);
    let frame = (0..board.shapes.len())
        .filter_map(|i| item_bounds(&board, ItemId::Shape(i)))
        .reduce(|a, b| a.union(b))
        .expect("a frame")
        .grown(10.0);
    let patch = sgraffito::patch::plan(
        &reply,
        &manifest,
        &board,
        frame,
        Some(MapKind::Grid),
        &mut measure,
    )
    .expect("adding nodes to the selection must arrange");
    assert_eq!(patch.adds.len(), 4);
    let bounds = patch.bounds.grown(0.05);
    for add in &patch.adds {
        for corner in [add.shape.from, add.shape.to] {
            assert!(
                bounds.contains(corner[0], corner[1]),
                "an added node stands outside the planned bounds at {corner:?}: {:?}",
                patch.bounds
            );
        }
    }
    let (after, _skip) = sgraffito::patch::preview(&board, &patch);
    assert_eq!(piercings_of(&after), 0);
    assert_eq!(crossings_of(&after), 0);
    for add in &patch.adds {
        let line = add.edge.as_ref().expect("a line to the parent");
        assert!(line.attach[1].is_some_and(|a| a.shape == add.id));
    }
}

#[test]
fn a_landed_patch_bends_a_connector_around_a_box_it_now_cuts_through() {
    let mut board = board(vec![
        shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0]),
        shape(2, ShapeKind::Rect, [200.0, 0.0], [280.0, 60.0]),
        shape(3, ShapeKind::Rect, [100.0, 100.0], [160.0, 160.0]),
        {
            let mut line = shape(4, ShapeKind::Line, [80.0, 30.0], [200.0, 30.0]);
            line.attach = [
                Some(Attachment {
                    shape: 1,
                    at: [1.0, 0.0],
                }),
                Some(Attachment {
                    shape: 2,
                    at: [-1.0, 0.0],
                }),
            ];
            line
        },
    ]);
    assert_eq!(sgraffito::ai::piercings_of(&board), 0);
    let patch = Patch {
        moves: vec![(1, [0.0, 100.0]), (2, [0.0, 100.0])],
        ..Default::default()
    };
    let (preview, skip) = sgraffito::patch::preview(&board, &patch);
    assert!(
        preview.shapes.iter().any(|s| s.id == 4),
        "the bent connector is in the preview"
    );
    assert!(
        skip.contains(&ItemId::Shape(3)),
        "the committed connector is left out of the raster: {skip:?}"
    );
    let (_damage, _added) = sgraffito::patch::land(&mut board, &patch);
    assert_eq!(
        sgraffito::ai::piercings_of(&board),
        0,
        "the landed connector is bent clear"
    );
    let line = board
        .shapes
        .iter()
        .find(|s| s.id == 4)
        .expect("the connector");
    assert!(
        line.points.len() > 2,
        "the connector detours in a sampled arc: {:?}",
        line.points
    );
}

#[test]
fn a_patch_bend_is_an_arc_not_right_angles() {
    let mut board = board(vec![
        shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0]),
        shape(2, ShapeKind::Rect, [200.0, 0.0], [280.0, 60.0]),
        shape(3, ShapeKind::Rect, [100.0, 100.0], [160.0, 160.0]),
        {
            let mut line = shape(4, ShapeKind::Line, [80.0, 30.0], [200.0, 30.0]);
            line.attach = [
                Some(Attachment {
                    shape: 1,
                    at: [1.0, 0.0],
                }),
                Some(Attachment {
                    shape: 2,
                    at: [-1.0, 0.0],
                }),
            ];
            line
        },
    ]);
    let patch = Patch {
        moves: vec![(1, [0.0, 100.0]), (2, [0.0, 100.0])],
        ..Default::default()
    };
    let _ = sgraffito::patch::land(&mut board, &patch);
    let line = board
        .shapes
        .iter()
        .find(|s| s.id == 4)
        .expect("the connector");
    let mut vertices = vec![line.from];
    vertices.extend(line.points.iter().copied());
    vertices.push(line.to);
    let turn = vertices
        .windows(3)
        .map(|pair| {
            let a = [pair[1][0] - pair[0][0], pair[1][1] - pair[0][1]];
            let b = [pair[2][0] - pair[1][0], pair[2][1] - pair[1][1]];
            let la = (a[0] * a[0] + a[1] * a[1]).sqrt();
            let lb = (b[0] * b[0] + b[1] * b[1]).sqrt();
            ((a[0] * b[0] + a[1] * b[1]) / (la * lb))
                .clamp(-1.0, 1.0)
                .acos()
                .to_degrees()
        })
        .fold(0.0f32, f32::max);
    assert!(
        turn < 45.0,
        "the detour turns {turn:.1}° at its hardest corner: {:?}",
        line.points
    );
}

/// A persisted colour is not validated when the board loads. An addition that inherits one from its
/// parent must still come out with a plain `#rrggbbaa` fill: slicing a colour string at its sixth byte
/// panicked the daemon the moment the reply created a node.
#[test]
fn an_addition_inherits_a_persisted_colour_of_any_shape() {
    let mut board = board(vec![shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0])]);
    board.shapes[0].color = "#12345é".to_string();
    let manifest = Manifest::of(&board, &[ItemId::Shape(0)]);
    let parsed = sgraffito::ai::parse_diagram("mindmap\n  #1 Root\n    New").expect("parses");
    let mut measure = |_: &str, _: f32, _: Option<f32>| (80.0f32, 60.0f32);
    let frame = Rect {
        x: 0.0,
        y: 0.0,
        w: 200.0,
        h: 100.0,
    };
    let patch = sgraffito::patch::plan(&parsed.tree, &manifest, &board, frame, None, &mut measure)
        .expect("a patch");
    let added = patch.adds.first().expect("the bare node is added");
    let fill = added.shape.fill.as_deref().expect("depth 1 carries a fill");
    assert!(
        fill.len() == 9
            && fill.starts_with('#')
            && fill[1..].chars().all(|c| c.is_ascii_hexdigit()),
        "the fill is not a hex colour: {fill:?}"
    );
}

/// A box persisted with an extreme extent reaches the outline and attachment math during a patch.
/// Those clamps only accept a real interval; a NaN bound used to panic the daemon. Planning over the
/// board either lands a patch with finite numbers or refuses in words, never crashes.
#[test]
fn a_patch_over_a_huge_persisted_box_is_planned_or_refused_without_panicking() {
    let mut shapes = vec![shape(1, ShapeKind::Rect, [0.0, 0.0], [100.0, 3.0e38])];
    for i in 2..=7u64 {
        let x = i as f32 * 200.0;
        shapes.push(shape(i, ShapeKind::Rect, [x, 0.0], [x + 80.0, 60.0]));
    }
    let board = board(shapes);
    let ids: Vec<ItemId> = (0..7).map(ItemId::Shape).collect();
    let manifest = Manifest::of(&board, &ids);
    let reply = "mindmap\n  #1 R\n    #2 C\n    #3 C\n    #4 C\n    #5 C\n    #6 C\n    #7 C\n";
    let parsed = sgraffito::ai::parse_diagram(reply).expect("parses");
    let frame = Rect {
        x: 0.0,
        y: 0.0,
        w: 1400.0,
        h: 3.0e38,
    };
    let mut measure = |_: &str, _: f32, _: Option<f32>| (80.0f32, 60.0f32);
    match sgraffito::patch::plan(&parsed.tree, &manifest, &board, frame, None, &mut measure) {
        Ok(patch) => {
            assert!(
                patch.bounds.x.is_finite()
                    && patch.bounds.y.is_finite()
                    && patch.bounds.w.is_finite()
                    && patch.bounds.h.is_finite(),
                "the plan carries a non-finite bound: {:?}",
                patch.bounds
            );
            for (id, delta) in &patch.moves {
                assert!(
                    delta[0].is_finite() && delta[1].is_finite(),
                    "shape {id} was moved to a non-finite delta {delta:?}"
                );
            }
        }
        Err(why) => assert!(!why.is_empty(), "a refusal must say why"),
    }
}

/// A diagram the AI drew has routed connectors: their interior vertices are the layout's channel bends and
/// arcs, not user-drawn bends. Rearranging the shapes of that diagram moves the connectors' shapes, so
/// their old interior vertices no longer describe a route between them — reusing them makes every edge cut
/// through the new boxes and through each other, and the arrangement is refused after two repair rounds.
#[test]
fn a_rearrangement_of_a_routed_diagram_keeps_its_routes_clean() {
    use sgraffito::ai::{Dir, MapKind, MindNode, crossings_of, layout_mindmap, piercings_of};
    fn leaf(text: &str) -> MindNode {
        MindNode {
            text: text.into(),
            children: Vec::new(),
        }
    }
    fn branch(index: usize) -> MindNode {
        MindNode {
            text: format!("Branch {index}"),
            children: (0..3).map(|c| leaf(&format!("Leaf {index}.{c}"))).collect(),
        }
    }
    let tree = MindNode {
        text: "Root".into(),
        children: (0..3).map(branch).collect(),
    };
    let mut measure = |text: &str, size: f32, wrap: Option<f32>| {
        let natural = text.chars().count() as f32 * size * 0.6;
        let lines = match wrap {
            Some(width) if width > 0.0 => (natural / width).ceil().max(1.0),
            _ => 1.0,
        };
        (natural, lines * size * 1.2)
    };
    let board = layout_mindmap(
        MapKind::Grid,
        &tree,
        [200.0, 400.0],
        900.0,
        "#e01b24",
        &mut measure,
    );
    let lines: Vec<&Shape> = board
        .shapes
        .iter()
        .filter(|s| !s.kind.is_closed())
        .collect();
    assert!(!lines.is_empty());
    assert!(
        lines.iter().any(|line| !line.points.is_empty()),
        "a table's edges are routed polylines, not bare chords"
    );
    // Read the diagram back as the patch reply the model returns: nodes named by their ids in the
    // manifest, edges as the tree the layout drew.
    let mut children: Vec<(u64, u64)> = Vec::new();
    for line in &lines {
        let (Some(a), Some(b)) = (line.attach[0], line.attach[1]) else {
            continue;
        };
        children.push((a.shape, b.shape));
    }
    let has_parent: Vec<u64> = children.iter().map(|(_, child)| *child).collect();
    let root = board
        .shapes
        .iter()
        .filter(|s| s.kind.is_closed())
        .map(|s| s.id)
        .find(|id| !has_parent.contains(id))
        .expect("a root node");
    fn named(board: &Board, id: u64) -> String {
        let label = board
            .bound_text(id)
            .map(|t| t.text.clone())
            .unwrap_or_default();
        format!("#{id} {label}")
    }
    fn build(board: &Board, children: &[(u64, u64)], id: u64, seen: &mut Vec<u64>) -> MindNode {
        seen.push(id);
        let next: Vec<u64> = children
            .iter()
            .filter(|(parent, child)| *parent == id && !seen.contains(child))
            .map(|(_, child)| *child)
            .collect();
        let kids: Vec<MindNode> = next
            .into_iter()
            .map(|child| build(board, children, child, seen))
            .collect();
        MindNode {
            text: named(board, id),
            children: kids,
        }
    }
    let mut seen = Vec::new();
    let reply = build(&board, &children, root, &mut seen);
    let ids: Vec<ItemId> = (0..board.shapes.len()).map(ItemId::Shape).collect();
    let manifest = Manifest::of(&board, &ids);
    let frame = (0..board.shapes.len())
        .filter_map(|i| item_bounds(&board, ItemId::Shape(i)))
        .reduce(|a, b| a.union(b))
        .expect("a diagram box")
        .grown(10.0);
    let mut measure = |text: &str, size: f32, wrap: Option<f32>| {
        let natural = text.chars().count() as f32 * size * 0.6;
        let lines = match wrap {
            Some(width) if width > 0.0 => (natural / width).ceil().max(1.0),
            _ => 1.0,
        };
        (natural, lines * size * 1.2)
    };
    let patch = sgraffito::patch::plan(&reply, &manifest, &board, frame, None, &mut measure)
        .expect("a clean rearrangement of a routed diagram must plan");
    let (after, _skip) = sgraffito::patch::preview(&board, &patch);
    assert_eq!(
        piercings_of(&after),
        0,
        "the moved connectors pierce shapes"
    );
    assert_eq!(
        crossings_of(&after),
        0,
        "the moved connectors cross each other"
    );
    // The connectors kept their attachments; only their routes changed.
    for line in lines {
        let after_line = after
            .shapes
            .iter()
            .find(|s| s.id == line.id)
            .expect("the connector is still there");
        let was: [Option<u64>; 2] = line.attach.map(|a| a.map(|a| a.shape));
        let now: [Option<u64>; 2] = after_line.attach.map(|a| a.map(|a| a.shape));
        assert_eq!(now, was, "a connector was detached");
    }
    let _ = (MapKind::Grid, Dir::Right, leaf);
}

#[test]
fn the_board_fingerprint_follows_board_content() {
    let mut drawing = board(vec![shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0])]);
    let start = drawing.fingerprint();
    assert_eq!(
        start,
        drawing.fingerprint(),
        "an untouched board changed its digest"
    );
    drawing.shapes[0].to = [90.0, 60.0];
    let moved = drawing.fingerprint();
    assert_ne!(start, moved, "a moved shape left the digest alone");
    drawing.texts.push(label(1, "Sensors", 10.0, 10.0));
    let labelled = drawing.fingerprint();
    assert_ne!(moved, labelled, "a new label left the digest alone");
    let mut restored = board(vec![shape(1, ShapeKind::Rect, [0.0, 0.0], [80.0, 60.0])]);
    assert_eq!(restored.fingerprint(), start);
    restored.shapes.clear();
    assert_ne!(
        restored.fingerprint(),
        start,
        "a deleted shape left the digest alone"
    );
}

#[test]
fn a_patch_summary_counts_real_moves_renames_and_adds() {
    let bounds = Rect {
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 1.0,
    };
    let empty = Patch {
        moves: Vec::new(),
        labels: Vec::new(),
        adds: Vec::new(),
        reroutes: Vec::new(),
        bounds,
    };
    assert_eq!(empty.summary(), "No change");
    let patch = Patch {
        moves: vec![(1, [0.0, 0.0]), (2, [6.0, 0.0])],
        labels: vec![(2, "New".into())],
        adds: Vec::new(),
        reroutes: Vec::new(),
        bounds,
    };
    assert_eq!(
        patch.summary(),
        "Moves 1 \u{00b7} Renames 1 \u{00b7} Adds 0"
    );
}
