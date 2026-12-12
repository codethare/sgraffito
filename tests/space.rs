//! `space`: equal gaps between the closed shapes of a selection, and the connectors that follow them.

use sgraffito::canvas::{
    Attachment, Board, ItemId, Note, Rect, SPACE_GAP, SPACE_REPEL_LIMIT, Shape, ShapeKind, Stroke,
    item_bounds,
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

/// Every pair of closed shapes on the board, as boxes, that overlap with more than `air` of air
/// between them. This is the property `space` promises: after it runs, no two closed shapes sit on
/// top of each other, however the selection happened to sit beside unselected ones.
fn overlaps(board: &Board, held: &[ItemId], air: f32) -> Vec<(String, String)> {
    let mut items: Vec<(ItemId, String, Rect)> = Vec::new();
    for (index, shape) in board.shapes.iter().enumerate() {
        if shape.kind.is_closed() {
            items.push((
                ItemId::Shape(index),
                format!("shape {} at {:?}", shape.id, shape.from),
                box_of(board, index),
            ));
        }
    }
    for (index, note) in board.notes.iter().enumerate() {
        let id = ItemId::Note(index);
        let box_ = item_bounds(board, id).expect("a note has a box");
        items.push((id, format!("note {index} at {} {}", note.x, note.y), box_));
    }
    let mut found = Vec::new();
    for i in 0..items.len() {
        for j in i + 1..items.len() {
            // Two shapes the selection never held may already overlap: that is the drawing, not
            // something `space` did, and tidying it would be the board rearranging itself.
            if !held.contains(&items[i].0) && !held.contains(&items[j].0) {
                continue;
            }
            let (a, b) = (items[i].2, items[j].2);
            if a.x < b.x + b.w + air
                && b.x < a.x + a.w + air
                && a.y < b.y + b.h + air
                && b.y < a.y + a.h + air
            {
                found.push((items[i].1.clone(), items[j].1.clone()));
            }
        }
    }
    found
}

/// The run's own gap, read off the packed boxes in the order they were laid out.
fn gaps(board: &Board, indices: &[usize]) -> Vec<f32> {
    let mut boxes: Vec<Rect> = indices.iter().map(|index| box_of(board, *index)).collect();
    boxes.sort_by(|a, b| a.x.total_cmp(&b.x));
    boxes
        .windows(2)
        .map(|pair| pair[1].x - (pair[0].x + pair[0].w))
        .collect()
}

/// A shape the selection does not hold sits where the packed run lands. Pushing `space` must not
/// leave it under a participant: the two give way to each other.
#[test]
fn a_run_that_would_land_on_a_shape_gives_way() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        rect(3, 150.0, 80.0),
    ]);
    let selected = [item(0), item(1)];
    let damage = board.space_even(&selected, false, SPACE_GAP);
    assert!(damage.is_some(), "the run did not move at all");
    assert_eq!(overlaps(&board, &selected, 0.0), Vec::new());
    for gap in gaps(&board, &[0, 1]) {
        assert!(
            (gap - SPACE_GAP).abs() < 0.01,
            "the run lost its gap: {gap}"
        );
    }
}

/// A run boxed in on both sides: the shape it overlaps is not the shape that blocks the escape, so
/// no slide clears the board and the shapes in the way have to give ground.
/// A shape under the middle of the run cannot be slid along the row without a move as long as the
/// run, so it leaves the row instead: it steps out by the run's height, not its width.
#[test]
fn a_shape_inside_the_run_leaves_the_row() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        // The run lands at 144..336 and overlaps this one, which sits in its middle.
        rect(3, 200.0, 60.0),
        // Blockers just outside, each too close for the run to slide past the other.
        rect(4, -2000.0, 2008.0),
        rect(5, 360.0, 1640.0),
    ]);
    let selected = [item(0), item(1)];
    let before = box_of(&board, 2);
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    assert_eq!(overlaps(&board, &selected, 0.0), Vec::new());
    for gap in gaps(&board, &[0, 1]) {
        assert!(
            (gap - SPACE_GAP).abs() < 0.01,
            "the run lost its gap: {gap}"
        );
    }
    let after = box_of(&board, 2);
    assert_eq!(
        after.x, before.x,
        "the shape was shoved along the row instead of stepping out of it"
    );
    assert!(
        (after.y - before.y).abs() > 1.0,
        "the shape in the way did not move: {before:?} -> {after:?}"
    );
    assert!(
        (after.y - before.y).abs() <= SPACE_REPEL_LIMIT + 0.01,
        "the step out of the row was {:?} px",
        after.y - before.y
    );
}

/// A shape small enough to sit in the gap the run leaves touches none of the selected boxes, so the
/// shortest distance that would clear the run is zero: a press may not fling it out of the gap.
#[test]
fn a_shape_that_fits_a_gap_is_not_flung_out_of_it() {
    let mut board = board(vec![
        rect(1, 0.0, 40.0),
        rect(2, 60.0, 40.0),
        // Ten wide, inside the 32 px gap the run is about to close around it, touching neither box.
        shape(3, ShapeKind::Rect, [44.0, 20.0], [54.0, 40.0]),
    ]);
    let selected = [item(0), item(1)];
    let before = box_of(&board, 2);
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    assert_eq!(
        box_of(&board, 2),
        before,
        "a shape that fits the gap was moved"
    );
}

/// With nothing in the way, only the selected shapes move: `space` does not tidy the rest of the
/// board as a side effect.
#[test]
fn a_clear_run_leaves_every_other_shape_alone() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        rect(3, 0.0, 80.0),
        rect(4, 400.0, 80.0),
    ]);
    board.shapes[3].from[1] = 300.0;
    board.shapes[3].to[1] = 360.0;
    board.shapes[2].from[1] = 300.0;
    board.shapes[2].to[1] = 360.0;
    let before: Vec<[f32; 2]> = board.shapes.iter().map(|shape| shape.from).collect();
    let selected = [item(0), item(1)];
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    assert_eq!(board.shapes[2].from, before[2], "an unselected shape moved");
    assert_eq!(board.shapes[3].from, before[3], "an unselected shape moved");
}

/// The gaps and the cleared board both survive a second press: nothing is left to do, so the key
/// reports no change and adds no undo entry.
#[test]
fn spacing_twice_after_a_dodge_changes_nothing() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        rect(3, 150.0, 80.0),
    ]);
    let selected = [item(0), item(1)];
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    let settled = board.clone();
    assert_eq!(board.space_even(&selected, false, SPACE_GAP), None);
    assert_eq!(board, settled);
}

/// Random boards, fixed seed: whatever the selection and whatever sits in the way, the run keeps one
/// gap along its axis and no two closed shapes end up on top of each other.
/// A shape nicked at its edge slides along the row: that is the shorter move, and it keeps the
/// block in the row it was in.
#[test]
fn a_shape_nicked_by_the_run_slides_along_the_row() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        shape(3, ShapeKind::Rect, [330.0, 0.0], [900.0, 60.0]),
    ]);
    let selected = [item(0), item(1)];
    let before = box_of(&board, 2);
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    let after = box_of(&board, 2);
    assert_eq!(after.y, before.y, "the block left its row");
    let moved = after.x - before.x;
    assert!(
        moved > 0.0,
        "the block did not slide aside: {before:?} -> {after:?}"
    );
    assert!(
        moved <= SPACE_REPEL_LIMIT + 0.01,
        "the block slid {moved} px"
    );
    assert_eq!(overlaps(&board, &selected, 0.0), Vec::new());
}

/// A wide, shallow wall cannot be cleared along the row without a long move, so it slips across
/// instead: it clears the run's height rather than its width.
#[test]
fn a_wide_wall_slips_across_instead_of_being_shoved_sideways() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        shape(3, ShapeKind::Rect, [-300.0, 20.0], [700.0, 80.0]),
    ]);
    let selected = [item(0), item(1)];
    let before = box_of(&board, 2);
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    let after = box_of(&board, 2);
    assert_eq!(after.x, before.x, "the wall was shoved along the row");
    assert!(
        after.y > before.y + 1.0,
        "the wall did not slip across: {before:?} -> {after:?}"
    );
    assert!(
        (after.y - before.y) <= SPACE_REPEL_LIMIT + 0.01,
        "the wall slipped {:?} px",
        after.y - before.y
    );
    assert_eq!(overlaps(&board, &selected, 0.0), Vec::new());
}

/// A block the press cannot clear without moving it farther than the limit stays where it is: a
/// press nudges, it does not drag the drawing out of shape.
#[test]
fn an_overlap_beyond_reach_is_left_alone() {
    let tall = |id: u64, x: f32| shape(id, ShapeKind::Rect, [x, 0.0], [x + 80.0, 200.0]);
    let mut board = board(vec![
        tall(1, 0.0),
        tall(2, 400.0),
        shape(3, ShapeKind::Rect, [0.0, 0.0], [600.0, 200.0]),
    ]);
    let before = box_of(&board, 2);
    assert!(
        board
            .space_even(&[item(0), item(1)], false, SPACE_GAP)
            .is_some()
    );
    assert_eq!(
        box_of(&board, 2),
        before,
        "the block moved although clearing it was out of reach"
    );
}

/// Random boards, fixed seed: whatever the selection and whatever sits in the way, the run keeps one
/// gap along its axis and no shape the press did not select is nudged farther than the limit.
#[test]
fn a_press_never_moves_a_shape_farther_than_the_limit() {
    let mut seed: u64 = 0x5eed_1a2b_3c4d_5e6f;
    let mut next = |limit: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % limit
    };
    for round in 0..200 {
        let count = 2 + next(5) as usize;
        let mut shapes = Vec::new();
        for index in 0..count {
            let x = next(800) as f32 - 400.0;
            let y = next(200) as f32 - 100.0;
            let w = 20.0 + next(180) as f32;
            let h = 20.0 + next(100) as f32;
            shapes.push(shape(
                index as u64 + 1,
                ShapeKind::Rect,
                [x, y],
                [x + w, y + h],
            ));
        }
        let mut board = board(shapes);
        let held = 2 + next(count as u64 - 1) as usize;
        let selected: Vec<ItemId> = (0..held).map(item).collect();
        let before: Vec<Rect> = (0..count).map(|index| box_of(&board, index)).collect();
        board.space_even(&selected, false, SPACE_GAP);
        for (index, was) in before.iter().enumerate() {
            if selected.contains(&item(index)) {
                continue;
            }
            let now = box_of(&board, index);
            let moved = (now.x - was.x).hypot(now.y - was.y);
            assert!(
                moved <= SPACE_REPEL_LIMIT + 0.01,
                "round {round} moved shape {index} {moved} px"
            );
        }
        let along_x = gaps(&board, &(0..held).collect::<Vec<_>>());
        let along_y: Vec<f32> = {
            let mut boxes: Vec<Rect> = (0..held).map(|index| box_of(&board, index)).collect();
            boxes.sort_by(|a, b| a.y.total_cmp(&b.y));
            boxes
                .windows(2)
                .map(|pair| pair[1].y - (pair[0].y + pair[0].h))
                .collect()
        };
        let even = |values: &[f32]| values.iter().all(|gap| (gap - SPACE_GAP).abs() < 0.01);
        assert!(
            even(&along_x) || even(&along_y),
            "round {round} lost the gap: x={along_x:?} y={along_y:?}"
        );
    }
}

/// A connector riding with a shape that gave ground is routed against the whole board, not just the
/// selection: the bystander it ends up crossing is as solid as a selected shape.
#[test]
fn a_line_on_a_shape_that_gave_ground_bends_round_a_bystander() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        rect(3, 150.0, 20.0),
        // A closed shape below the run: never selected, never in the way of the run itself.
        rect(4, 200.0, 20.0),
        rect(5, -2000.0, 2008.0),
        rect(6, 360.0, 1640.0),
    ]);
    board.shapes[3].from[1] = 70.0;
    board.shapes[3].to[1] = 90.0;
    // The connector leaves the shape in the way from its bottom edge and ends in open space; once
    // that shape gives ground, the segment runs through the bystander.
    let mut line = shape(7, ShapeKind::Line, [160.0, 60.0], [300.0, 90.0]);
    bound(&mut line, Some((3, [0.0, 1.0])), None);
    board.shapes.push(line);
    let selected = [item(0), item(1)];
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    let line = &board.shapes[6];
    assert_eq!(
        line.points.len(),
        1,
        "the connector kept its straight run through the bystander: {:?} -> {:?}",
        line.from,
        line.to
    );
    assert_eq!(line.roundness, Some(2), "the bent connector is not rounded");
    assert_eq!(overlaps(&board, &selected, 0.0), Vec::new());
}

/// A shape a pixel past the run is nudged by that pixel: the gap it is missing, not a whole step out
/// of the row.
#[test]
fn a_shape_a_pixel_too_close_is_nudged_by_that_pixel() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        // Its bounds start one pixel past the packed run's right edge, which is 340.
        shape(3, ShapeKind::Rect, [343.0, 0.0], [423.0, 60.0]),
    ]);
    let selected = [item(0), item(1)];
    let before = box_of(&board, 2);
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    let after = box_of(&board, 2);
    assert_eq!(after.y, before.y, "the shape left its row over one pixel");
    let moved = after.x - before.x;
    assert!(
        (moved - 1.0).abs() < 0.01,
        "the shape was nudged {moved} px for a one-pixel gap"
    );
}

/// The shortest way out is not allowed to land the shape on a neighbour: the next way out is taken.
#[test]
fn a_shape_is_not_pushed_into_its_neighbour() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        // Under the middle of the run: both along-row exits are longer than across, so it would slip
        // straight down onto the shape below it.
        shape(3, ShapeKind::Rect, [228.0, 0.0], [292.0, 60.0]),
        shape(4, ShapeKind::Rect, [228.0, 70.0], [292.0, 130.0]),
    ]);
    let selected = [item(0), item(1)];
    let bystander = box_of(&board, 3);
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    assert_eq!(
        box_of(&board, 3),
        bystander,
        "the shape the run did not touch moved"
    );
    assert!(
        !box_of(&board, 2).intersects(bystander),
        "the shape was pushed onto its neighbour: {:?} onto {bystander:?}",
        box_of(&board, 2)
    );
    assert_eq!(overlaps(&board, &selected, 0.0), Vec::new());
}

/// A shape the press cannot clear does not stop it from clearing another: each overlap is judged on
/// its own.
#[test]
fn an_out_of_reach_shape_does_not_stop_the_others() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        // A big block the run has landed inside: no way out is within the limit.
        shape(3, ShapeKind::Rect, [-100.0, -110.0], [250.0, 170.0]),
        // A small one at the run's edge, past the block and reachable in a few pixels.
        shape(4, ShapeKind::Rect, [300.0, 0.0], [340.0, 60.0]),
    ]);
    let selected = [item(0), item(1)];
    let block = box_of(&board, 2);
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    assert_eq!(box_of(&board, 2), block, "the block moved out of reach");
    let small = box_of(&board, 3);
    assert!(
        small.x > 340.0,
        "the small shape was not seen to: {small:?}"
    );
    assert!(
        !small.intersects(block),
        "the small shape landed on the block"
    );
}

/// Every shape in the way is seen to in one press, not one per round: the cap on rounds is a stall
/// guard, not a budget of shapes.
#[test]
fn every_shape_in_the_way_is_seen_to_in_one_press() {
    let mut shapes = vec![rect(1, 0.0, 80.0), rect(2, 400.0, 80.0)];
    // Nine shallow tabs along the run's bottom edge, each one a short step out. Five sit under the
    // first box of the packed run and four under the second: a tab small enough to sit in the 32 px
    // gap touches neither box, so it is not in the way and this test would be asserting the wrong
    // thing about it. Which way each one leaves is the shortest exit's business, tested elsewhere.
    let under = |index: usize| match index {
        0..5 => 148.0 + index as f32 * 16.0,
        _ => 262.0 + (index - 5) as f32 * 16.0,
    };
    for index in 0..9 {
        let x = under(index);
        shapes.push(shape(
            3 + index as u64,
            ShapeKind::Rect,
            [x, 40.0],
            [x + 10.0, 70.0],
        ));
    }
    let mut board = board(shapes);
    let selected = [item(0), item(1)];
    let before: Vec<Rect> = (2..11).map(|index| box_of(&board, index)).collect();
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    for (index, was) in before.iter().enumerate() {
        let now = box_of(&board, index + 2);
        assert!(
            now != *was,
            "tab {index} was left in the way: {was:?} -> {now:?}"
        );
    }
    assert_eq!(overlaps(&board, &selected, 0.0), Vec::new());
}

/// The run keeps exactly the place the packing gave it: the repulsion is about what stands in its
/// way, never about what the user arranged.
#[test]
fn a_press_never_moves_the_run_once_it_is_packed() {
    let participants = || vec![rect(1, 0.0, 80.0), rect(2, 400.0, 80.0)];
    let mut alone = board(participants());
    let selected = [item(0), item(1)];
    assert!(alone.space_even(&selected, false, SPACE_GAP).is_some());
    let packed: Vec<Rect> = (0..2).map(|index| box_of(&alone, index)).collect();
    let mut crowded = board(participants());
    crowded
        .shapes
        .push(shape(3, ShapeKind::Rect, [-100.0, -110.0], [250.0, 170.0]));
    crowded
        .shapes
        .push(shape(4, ShapeKind::Rect, [300.0, 0.0], [340.0, 60.0]));
    assert!(crowded.space_even(&selected, false, SPACE_GAP).is_some());
    let after: Vec<Rect> = (0..2).map(|index| box_of(&crowded, index)).collect();
    assert_eq!(after, packed, "the run moved to make room");
}
