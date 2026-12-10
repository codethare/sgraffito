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
#[test]
fn a_run_with_no_room_moves_the_shapes_instead() {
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
    assert!(
        (after.x - before.x).abs() > 1.0,
        "the shape in the way did not give ground: {before:?} -> {after:?}, run {:?} and {:?}",
        box_of(&board, 0),
        box_of(&board, 1)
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
#[test]
fn many_random_runs_never_land_on_a_shape() {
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
        // A press may move a shape it did not select; it may not press one into another, so every
        // shape it moved is as answerable for the result as the selection.
        let mut answerable = selected.clone();
        for (index, was) in before.iter().enumerate() {
            let now = box_of(&board, index);
            if (now.x - was.x).abs() > 0.01 || (now.y - was.y).abs() > 0.01 {
                let id = item(index);
                if !answerable.contains(&id) {
                    answerable.push(id);
                }
            }
        }
        let left = overlaps(&board, &answerable, 0.0);
        assert!(
            left.is_empty(),
            "round {round} left shapes overlapping: {left:?}"
        );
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

/// Two small shapes straddle the run, so every slide lands on one of them: pushing both a little is
/// cheaper than fleeing past the far one, and the run keeps exactly the place `space` gave it.
#[test]
fn a_wall_too_wide_to_flee_pushes_the_shapes_before_the_run() {
    let participants = || vec![rect(1, 0.0, 80.0), rect(2, 400.0, 80.0)];
    // Where the same pair alone would land: the walls must not change that.
    let mut alone = board(participants());
    let selected = [item(0), item(1)];
    assert!(alone.space_even(&selected, false, SPACE_GAP).is_some());
    let laid_out: Vec<Rect> = (0..2).map(|index| box_of(&alone, index)).collect();

    let mut crowded = board(participants());
    crowded.shapes.push(rect(3, laid_out[0].x + 66.0, 20.0));
    crowded.shapes.push(rect(4, laid_out[1].x + 84.0, 20.0));
    let walls: Vec<Rect> = (2..4).map(|index| box_of(&crowded, index)).collect();
    assert!(crowded.space_even(&selected, false, SPACE_GAP).is_some());
    assert_eq!(overlaps(&crowded, &selected, 0.0), Vec::new());
    let after: Vec<Rect> = (0..2).map(|index| box_of(&crowded, index)).collect();
    assert_eq!(
        after.iter().map(|box_| box_.x).collect::<Vec<_>>(),
        laid_out.iter().map(|box_| box_.x).collect::<Vec<_>>(),
        "the run moved although the shapes in the way could give ground"
    );
    for (index, wall) in walls.iter().enumerate() {
        let moved = box_of(&crowded, index + 2);
        assert!(
            (moved.x - wall.x).abs() > 1.0,
            "wall {index} did not give ground: {wall:?} -> {moved:?}"
        );
    }
}

/// Two shapes in the way on the same side move as one train: they keep the distance they had, so
/// giving ground never presses them into each other.
#[test]
fn shapes_in_the_way_keep_their_own_gap() {
    let mut board = board(vec![
        rect(1, 0.0, 80.0),
        rect(2, 400.0, 80.0),
        rect(3, 150.0, 20.0),
        rect(4, 180.0, 20.0),
        // Blockers with no room to slide past, so the shapes in the way must move.
        rect(5, -2000.0, 2008.0),
        rect(6, 360.0, 1640.0),
    ]);
    let selected = [item(0), item(1)];
    let before: Vec<Rect> = (2..4).map(|index| box_of(&board, index)).collect();
    assert!(board.space_even(&selected, false, SPACE_GAP).is_some());
    let after: Vec<Rect> = (2..4).map(|index| box_of(&board, index)).collect();
    for (index, was) in before.iter().enumerate() {
        assert!(
            (after[index].x - was.x).abs() > 1.0,
            "shape {index} in the way did not move: {was:?} -> {:?}",
            after[index]
        );
    }
    assert!(
        !after[0].intersects(after[1]),
        "the two shapes in the way were pressed into each other: {:?}",
        after
    );
    let gap_before = before[1].x - (before[0].x + before[0].w);
    let gap_after = after[1].x - (after[0].x + after[0].w);
    assert!(
        (gap_after - gap_before).abs() < 0.01,
        "the train lost its own gap: {gap_before} -> {gap_after}"
    );
    assert_eq!(overlaps(&board, &selected, 0.0), Vec::new());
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
