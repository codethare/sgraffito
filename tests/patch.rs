//! A patch: the element manifest a selection request carries, the arrangement it plans, and the change
//! it makes on the board — moves and label rewrites, with the lines bound to them following.

use sgraffito::canvas::{Attachment, Board, ItemId, Rect, Shape, ShapeKind, TextItem, item_bounds};
use sgraffito::patch::Manifest;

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

    let (preview, skip) = board.patched_preview(&[(1, [40.0, 0.0])], &[(1, "New".to_string())]);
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
    assert_eq!(manifest.entries.len(), 2);
    assert_eq!(manifest.entries[0].id, 7);
    assert_eq!(manifest.entries[0].kind, "diamond");
    assert_eq!(manifest.entries[0].label, "Decision");
    assert_eq!(manifest.entries[1].kind, "arrow");
    assert!(manifest.entries[1].label.is_empty());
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
