//! `space`: equal gaps between the closed shapes of a selection, and the connectors that follow them.

use sgraffito::canvas::{
    Attachment, Board, ItemId, Note, Rect, SPACE_GAP, Shape, ShapeKind, Stroke, item_bounds,
};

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

fn bound(shape: &mut Shape, from: Option<(u64, [f32; 2])>, to: Option<(u64, [f32; 2])>) {
    let attachment =
        |pair: Option<(u64, [f32; 2])>| pair.map(|(shape, at)| Attachment { shape, at });
    shape.attach = [attachment(from), attachment(to)];
}

fn board(shapes: Vec<Shape>) -> Board {
    Board {
        strokes: Vec::new(),
        texts: Vec::new(),
        shapes,
        notes: Vec::new(),
    }
}

fn rect(id: u64, x: f32, w: f32) -> Shape {
    shape(id, ShapeKind::Rect, [x, 0.0], [x + w, 60.0])
}

fn item(index: usize) -> ItemId {
    ItemId::Shape(index)
}

fn box_of(board: &Board, index: usize) -> Rect {
    item_bounds(board, ItemId::Shape(index)).expect("a shape has a box")
}

fn union(board: &Board, items: &[ItemId]) -> Rect {
    items
        .iter()
        .filter_map(|id| item_bounds(board, *id))
        .fold(None, |acc: Option<Rect>, box_| {
            Some(acc.map_or(box_, |acc| acc.union(box_)))
        })
        .expect("a box")
}

fn all(count: usize) -> Vec<ItemId> {
    (0..count).map(item).collect()
}

#[test]
fn equal_gaps_along_the_wider_axis() {
    let mut board = board(vec![
        rect(1, 0.0, 40.0),
        rect(2, 70.0, 80.0),
        rect(3, 260.0, 40.0),
    ]);
    let before = union(&board, &all(3));
    assert!(board.space_even(&all(3), false, SPACE_GAP).is_some());
    let boxes: Vec<Rect> = (0..3).map(|index| box_of(&board, index)).collect();
    for pair in boxes.windows(2) {
        let gap = pair[1].x - (pair[0].x + pair[0].w);
        assert!((gap - SPACE_GAP).abs() < 0.01, "gap {gap}");
    }
    let after = union(&board, &all(3));
    assert!(
        (after.centre()[0] - before.centre()[0]).abs() < 0.01,
        "the run drifted: {:?} to {:?}",
        before.centre(),
        after.centre()
    );
}

#[test]
fn the_order_is_the_run_and_not_the_selection() {
    // The shapes are listed right to left: the run follows their boxes, not the order a marquee
    // happened to collect them in.
    let mut listed = board(vec![
        rect(1, 260.0, 40.0),
        rect(2, 0.0, 40.0),
        rect(3, 70.0, 80.0),
    ]);
    let mut sorted = board(vec![
        rect(2, 0.0, 40.0),
        rect(3, 70.0, 80.0),
        rect(1, 260.0, 40.0),
    ]);
    listed.space_even(&all(3), false, SPACE_GAP);
    sorted.space_even(&all(3), false, SPACE_GAP);
    let mut left: Vec<f32> = (0..3).map(|i| box_of(&listed, i).x).collect();
    let mut right: Vec<f32> = (0..3).map(|i| box_of(&sorted, i).x).collect();
    left.sort_by(f32::total_cmp);
    right.sort_by(f32::total_cmp);
    for (a, b) in left.iter().zip(right.iter()) {
        assert!((a - b).abs() < 0.01, "{left:?} vs {right:?}");
    }
}

#[test]
fn a_second_press_changes_nothing() {
    let mut board = board(vec![rect(1, 0.0, 40.0), rect(2, 300.0, 40.0)]);
    board.space_even(&all(2), false, SPACE_GAP);
    let spaced = board.clone();
    assert_eq!(board.space_even(&all(2), false, SPACE_GAP), None);
    assert_eq!(board, spaced, "a spaced run moved again");
}

#[test]
fn a_tall_selection_spaces_vertically_and_shift_forces_it() {
    let mut tall = board(vec![
        shape(1, ShapeKind::Rect, [0.0, 0.0], [40.0, 120.0]),
        shape(2, ShapeKind::Rect, [60.0, 140.0], [100.0, 260.0]),
    ]);
    tall.space_even(&all(2), false, SPACE_GAP);
    let (a, b) = (box_of(&tall, 0), box_of(&tall, 1));
    // Only the spaced axis moves: the boxes stay in the columns they were drawn in.
    assert!(
        (a.x - 0.0).abs() < 2.5 && (b.x - 60.0).abs() < 2.5,
        "x moved: {a:?} {b:?}"
    );
    assert!((b.y - (a.y + a.h) - SPACE_GAP).abs() < 0.01);

    let mut wide = board(vec![rect(1, 0.0, 40.0), rect(2, 300.0, 40.0)]);
    wide.space_even(&all(2), true, SPACE_GAP);
    let (a, b) = (box_of(&wide, 0), box_of(&wide, 1));
    // Forced to a column: the boxes keep their own x and are stacked on the y axis.
    assert!(
        (a.x - 0.0).abs() < 2.5 && (b.x - 300.0).abs() < 2.5,
        "{a:?} {b:?}"
    );
    assert!((b.y - (a.y + a.h) - SPACE_GAP).abs() < 0.01);
}

#[test]
fn a_note_takes_part_like_a_shape() {
    let mut board = Board {
        strokes: Vec::new(),
        texts: Vec::new(),
        shapes: vec![rect(1, 0.0, 40.0)],
        notes: vec![Note {
            x: 200.0,
            y: 0.0,
            w: 90.0,
            h: 90.0,
            color: "#ffffff".into(),
            text: String::new(),
            created: "2026/01/01".into(),
        }],
    };
    assert!(board.has_two_closed(&[ItemId::Shape(0), ItemId::Note(0)]));
    assert!(
        board
            .space_even(&[ItemId::Shape(0), ItemId::Note(0)], false, SPACE_GAP)
            .is_some()
    );
    let note = &board.notes[0];
    let shape = box_of(&board, 0);
    assert!((note.x - (shape.x + shape.w) - SPACE_GAP).abs() < 0.01);
}

#[test]
fn one_shape_and_a_line_are_not_a_run() {
    let mut board = board(vec![
        rect(1, 0.0, 40.0),
        shape(2, ShapeKind::Line, [0.0, 0.0], [50.0, 0.0]),
    ]);
    assert!(!board.has_two_closed(&all(2)));
    let before = board.clone();
    assert_eq!(board.space_even(&all(2), false, SPACE_GAP), None);
    assert_eq!(board, before, "a run of one changed the board");
}

#[test]
fn a_line_bound_at_both_ends_is_put_back_on_both_boxes() {
    let a = rect(1, 0.0, 80.0);
    let b = rect(2, 300.0, 80.0);
    let mut line = shape(3, ShapeKind::Line, [80.0, 30.0], [300.0, 30.0]);
    bound(&mut line, Some((1, [1.0, 0.0])), Some((2, [-1.0, 0.0])));
    let mut board = board(vec![a, b, line]);
    board.space_even(&[item(0), item(1)], false, SPACE_GAP);
    let (a, b) = (&board.shapes[0], &board.shapes[1]);
    let line = &board.shapes[2];
    assert!((line.from[0] - a.to[0]).abs() < 0.5, "{:?}", line.from);
    assert!((line.to[0] - b.from[0]).abs() < 0.5, "{:?}", line.to);
    // Room between the boxes means the line stays a plain two-vertex segment.
    assert!(line.points.is_empty());
    assert_eq!(line.roundness, None);
}

#[test]
fn a_line_bound_at_one_end_takes_its_free_end_along() {
    let a = rect(1, 0.0, 80.0);
    let mut line = shape(2, ShapeKind::Arrow, [80.0, 30.0], [400.0, 200.0]);
    bound(&mut line, Some((1, [1.0, 0.0])), None);
    // The other shape sits well below the line, so nothing is in its way and it stays a segment.
    let mut other = rect(9, 500.0, 40.0);
    other.from[1] = 200.0;
    other.to[1] = 260.0;
    let mut board = board(vec![a, other, line]);
    let free = board.shapes[2].to;
    board.space_even(&[item(0), item(1)], false, SPACE_GAP);
    let moved_by = board.shapes[2].to[0] - free[0];
    assert!(moved_by.abs() > 1.0, "the free end did not follow");
    assert!((board.shapes[2].to[1] - free[1]).abs() < 0.01);
    let line = &board.shapes[2];
    assert!((line.from[0] - board.shapes[0].to[0]).abs() < 0.5);
    assert_eq!(line.points.len(), 0);
}

#[test]
fn an_unbound_line_stays_exactly_where_it_was() {
    let mut line = shape(3, ShapeKind::Line, [10.0, 70.0], [90.0, 70.0]);
    line.attach = [None, None];
    let mut board = board(vec![rect(1, 0.0, 40.0), rect(2, 300.0, 40.0), line]);
    let before = board.shapes[2].clone();
    board.space_even(&[item(0), item(1)], false, SPACE_GAP);
    assert_eq!(board.shapes[2], before);
}

#[test]
fn a_bound_stroke_follows_but_is_never_bent() {
    let a = rect(1, 0.0, 80.0);
    let stroke = Stroke {
        color: "#e01b24".into(),
        width: 3.0,
        points: vec![[80.0, 60.0], [120.0, 90.0], [160.0, 70.0]],
        attach: [
            Some(Attachment {
                shape: 1,
                at: [1.0, 1.0],
            }),
            None,
        ],
    };
    let mut board = Board {
        strokes: vec![stroke],
        texts: Vec::new(),
        shapes: vec![a, rect(2, 400.0, 40.0)],
        notes: Vec::new(),
    };
    let before = board.strokes[0].points.clone();
    let a_before = board.shapes[0].from[0];
    board.space_even(&[item(0), item(1)], false, SPACE_GAP);
    let moved = board.shapes[0].from[0] - a_before;
    let after = &board.strokes[0].points;
    assert_eq!(after.len(), before.len(), "the stroke gained a sample");
    for (a, b) in before.iter().zip(after.iter()) {
        assert!(
            (b[0] - a[0] - moved).abs() < 0.01,
            "{before:?} to {after:?}"
        );
    }
    // The bound end is put back on the outline: it is the corner the attachment names, not the raw
    // translated point.
    let a = &board.shapes[0];
    assert!((after[0][0] - a.to[0]).abs() < 0.5, "{:?}", after[0]);
}

#[test]
fn a_line_that_runs_through_a_shape_gains_one_bend() {
    let a = rect(1, 0.0, 80.0);
    let middle = rect(2, 140.0, 80.0);
    let b = rect(3, 300.0, 80.0);
    let mut line = shape(4, ShapeKind::Line, [80.0, 30.0], [300.0, 30.0]);
    bound(&mut line, Some((1, [1.0, 0.0])), Some((3, [-1.0, 0.0])));
    let mut board = board(vec![a, middle, b, line]);
    board.space_even(&[item(0), item(1), item(2)], false, SPACE_GAP);
    let line = &board.shapes[3];
    assert_eq!(line.points.len(), 1, "no bend was written: {line:?}");
    assert_eq!(line.roundness, Some(2));
    // The bend sits off the straight line, not on it.
    let straight = (line.from[1] + line.to[1]) / 2.0;
    assert!(
        (line.points[0][1] - straight).abs() > 1.0,
        "{:?}",
        line.points
    );
}

#[test]
fn a_rotated_shape_is_measured_by_the_box_its_outline_sweeps() {
    let mut turned = rect(1, 0.0, 60.0);
    turned.rotate = std::f32::consts::FRAC_PI_4;
    let mut board = board(vec![turned, rect(2, 300.0, 40.0)]);
    let before = box_of(&board, 0);
    board.space_even(&all(2), false, SPACE_GAP);
    let a = box_of(&board, 0);
    // The turned rectangle's own swept box is what the frame drew and what the gap is measured from.
    assert!((a.w - before.w).abs() < 0.01);
    assert!(a.w > 60.0, "a turned box measured as its unrotated one");
    let b = box_of(&board, 1);
    assert!((b.x - (a.x + a.w) - SPACE_GAP).abs() < 0.01);
}
