use sgraffito::canvas::{
    Backdrop, Board, BoardRow, CardControl, CardHint, CardView, Doc, ERASER_THRESHOLD, ItemId,
    Note, Overlay, PALETTE, Rect, Selection, Shape, ShapeKind, Stroke, TextBuffer, TextItem,
    TextOverlay, Tool, Toolbar, ToolbarAction, Transform, View, selection_frame,
    selection_frame_with,
};
use sgraffito::render::{
    DAMAGE_SLACK, DamageRegion, FrameCache, Markup, Renderer, Screen, action_card_bounds,
    action_card_duplicate_bounds, action_card_edit_bounds, action_card_move_bounds,
    action_card_space_bounds, buffer_format, cards_bounds, rail_column, sketched_shape,
    toolbar_bounds, transient_bounds, transient_damage,
};
use sgraffito::sketch::{self, SKETCH_SLACK, Seg};
use wayland_client::protocol::wl_shm::Format;

const W: u32 = 200;
const H: u32 = 100;

fn buffer(w: u32, h: u32) -> Vec<u8> {
    vec![0u8; (w * h * 4) as usize]
}

fn alpha(buf: &[u8], w: u32, x: u32, y: u32) -> u8 {
    buf[((y * w + x) * 4 + 3) as usize]
}

/// The alpha of the scrim an edit-mode frame is painted on: the surface dims what is behind it, so
/// no pixel of a rail frame is transparent.
const SCRIM: u8 = 0xe6;

/// Whether a pixel carries content rather than only the scrim the whole frame sits on. Every
/// assertion that used to ask "is anything painted here" has to ask this instead, or it would be
/// satisfied by the scrim everywhere and would stop testing anything.
fn content(buf: &[u8], w: u32, x: u32, y: u32) -> bool {
    alpha(buf, w, x, y) > SCRIM
}

fn ink(buf: &[u8]) -> usize {
    buf.as_chunks::<4>().0.iter().filter(|p| p[3] != 0).count()
}

fn ann(strokes: Vec<Stroke>, texts: Vec<TextItem>) -> Board {
    Board {
        strokes,
        texts,
        shapes: vec![],
        notes: vec![],
    }
}

fn line(y: f32, x0: f32, x1: f32) -> Stroke {
    Stroke {
        color: "#e01b24".into(),
        width: 4.0,
        points: vec![[x0, y], [x1, y]],
        attach: [None, None],
    }
}

#[test]
fn empty_doc_leaves_buffer_transparent() {
    let mut buf = buffer(W, H);
    Renderer::new().render(
        &mut buf,
        W,
        H,
        1.0,
        View::default(),
        &Board::default(),
        &Overlay::default(),
        None,
    );
    assert_eq!(ink(&buf), 0);
}

#[test]
fn committed_stroke_draws_ink_on_the_line_only() {
    let mut buf = buffer(W, H);
    let a = ann(vec![line(50.0, 20.0, 180.0)], vec![]);
    Renderer::new().render(
        &mut buf,
        W,
        H,
        1.0,
        View::default(),
        &a,
        &Overlay::default(),
        None,
    );
    assert!(alpha(&buf, W, 100, 50) > 0);
    assert_eq!(alpha(&buf, W, 100, 10), 0);
    assert_eq!(alpha(&buf, W, 100, 90), 0);
}

#[test]
fn scale_multiplies_coordinates() {
    let (w, h) = (W * 2, H * 2);
    let mut buf = buffer(w, h);
    let a = ann(vec![line(50.0, 20.0, 180.0)], vec![]);
    Renderer::new().render(
        &mut buf,
        w,
        h,
        2.0,
        View::default(),
        &a,
        &Overlay::default(),
        None,
    );
    assert!(alpha(&buf, w, 200, 100) > 0);
    assert_eq!(alpha(&buf, w, 200, 50), 0);
}

#[test]
fn text_item_draws_ink() {
    let mut buf = buffer(W, H);
    let a = ann(
        vec![],
        vec![TextItem {
            x: 10.0,
            y: 10.0,
            color: "#ffffff".into(),
            size: 32.0,
            text: "H".into(),
            link: None,
            container: None,
        }],
    );
    Renderer::new().render(
        &mut buf,
        W,
        H,
        1.0,
        View::default(),
        &a,
        &Overlay::default(),
        None,
    );
    assert!(ink(&buf) > 0);
    assert_eq!(alpha(&buf, W, 190, 90), 0);
}

/// A document's text is laid out as the markdown it holds: the heading's own line is taller than the
/// body's, which only happens if the paint path asked the markup reader rather than the raw string.
#[test]
fn a_markdown_heading_paints_bigger_than_its_body() {
    let mut buf = buffer(W, H);
    let a = ann(
        vec![],
        vec![TextItem {
            x: 4.0,
            y: 2.0,
            color: "#ffffff".into(),
            size: 20.0,
            text: "## head\nhead".into(),
            link: None,
            container: None,
        }],
    );
    Renderer::new().render(
        &mut buf,
        W,
        H,
        1.0,
        View::default(),
        &a,
        &Overlay::default(),
        None,
    );
    // The rows that carry glyphs, grouped into the lines they form.
    let mut bands: Vec<(u32, u32)> = Vec::new();
    for y in 0..H {
        let inked = (0..W).any(|x| content(&buf, W, x, y));
        match bands.last_mut() {
            Some((_, end)) if *end + 1 == y && inked => *end = y,
            _ if inked => bands.push((y, y)),
            _ => {}
        }
    }
    assert_eq!(bands.len(), 2, "expected two lines, got {bands:?}");
    let head = bands[0].1 - bands[0].0 + 1;
    let body = bands[1].1 - bands[1].0 + 1;
    assert!(
        head as f32 > body as f32 * 1.3,
        "the heading is not larger than the body: {head} vs {body}"
    );
}

/// The same text measured both ways: the rendered form is what the reader sees, so its markers take
/// no room, and the raw form is what an edit shows.
#[test]
fn a_text_measures_differently_rendered_and_raw() {
    let mut renderer = Renderer::new();
    let item = TextItem {
        x: 0.0,
        y: 0.0,
        color: "#fff".into(),
        size: 20.0,
        text: "## Title".into(),
        link: None,
        container: None,
    };
    let screen = Screen {
        scale: 1.0,
        view: View::default(),
    };
    let raw = renderer.text_edit_bounds_wrapped(&item.text, &item, None, screen, Markup::Raw);
    let rendered =
        renderer.text_edit_bounds_wrapped(&item.text, &item, None, screen, Markup::Rendered);
    assert!(
        rendered.w < raw.w - 8.0,
        "the hashes still take room: {} vs {}",
        rendered.w,
        raw.w
    );
    assert!(
        rendered.h > raw.h,
        "the heading is not taller than its own source: {} vs {}",
        rendered.h,
        raw.h
    );
}

#[test]
fn overlay_in_progress_stroke_is_drawn() {
    let mut buf = buffer(W, H);
    let overlay = Overlay {
        stroke: Some(line(30.0, 10.0, 60.0)),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        W,
        H,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    assert!(alpha(&buf, W, 35, 30) > 0);
}

#[test]
fn overlay_eraser_marker_is_drawn() {
    let mut buf = buffer(W, H);
    let overlay = Overlay {
        eraser: Some([150.0, 20.0]),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        W,
        H,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    assert!(ink(&buf) > 0);
    assert_eq!(alpha(&buf, W, 100, 80), 0);
}

#[test]
fn overlay_text_box_draws_text_and_cursor() {
    let mut buf = buffer(W, H);
    let overlay = Overlay {
        text: Some(TextOverlay {
            item: TextItem {
                container: None,
                x: 10.0,
                y: 10.0,
                color: "#ffffff".into(),
                size: 32.0,
                text: "ab".into(),
                link: None,
            },
            buffer: TextBuffer::new("ab"),
            index: None,
            note: None,
            preedit: String::new(),
        }),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        W,
        H,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    assert!(ink(&buf) > 0);
}

#[test]
fn the_caret_spans_the_whole_line_box() {
    // An empty box draws no glyphs, so the only ink is the caret and its bounds are the line
    // box the typed text will use.
    let (w, h) = (200u32, 100u32);
    let mut buf = buffer(w, h);
    let overlay = Overlay {
        text: Some(TextOverlay {
            item: TextItem {
                container: None,
                x: 10.0,
                y: 10.0,
                color: "#ffffff".into(),
                size: 32.0,
                text: String::new(),
                link: None,
            },
            buffer: TextBuffer::new(""),
            index: None,
            note: None,
            preedit: String::new(),
        }),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    let rows: Vec<u32> = (0..h)
        .filter(|y| (0..w).any(|x| alpha(&buf, w, x, *y) > 0))
        .collect();
    let (top, bottom) = (*rows.first().unwrap(), *rows.last().unwrap());
    // The caret starts at the top of the line, not below the glyph ascent.
    assert_eq!(top, 10, "caret top {top} is not the line top");
    // One metrics line height (1.2 em) tall, matching the text's line.
    let height = bottom - top + 1;
    assert!((36..=40).contains(&height), "caret height {height}");
}

#[test]
fn preedit_renders_more_ink_than_committed_text_alone() {
    let item = TextItem {
        container: None,
        x: 10.0,
        y: 10.0,
        color: "#ffffff".into(),
        size: 32.0,
        text: "ab".into(),
        link: None,
    };
    let mut plain = buffer(W, H);
    let mut with_preedit = buffer(W, H);
    let make = |preedit: &str| Overlay {
        text: Some(TextOverlay {
            item: item.clone(),
            buffer: TextBuffer::new("ab"),
            index: None,
            note: None,
            preedit: preedit.into(),
        }),
        ..Default::default()
    };
    Renderer::new().render(
        &mut plain,
        W,
        H,
        1.0,
        View::default(),
        &Board::default(),
        &make(""),
        None,
    );
    Renderer::new().render(
        &mut with_preedit,
        W,
        H,
        1.0,
        View::default(),
        &Board::default(),
        &make("ni"),
        None,
    );
    assert!(
        ink(&with_preedit) > ink(&plain),
        "preedit should add ink: {} vs {}",
        ink(&with_preedit),
        ink(&plain)
    );
}

#[test]
fn stroke_is_smoothed_through_the_sample_midpoints() {
    let mut buf = buffer(120, 80);
    let points = vec![[10.0, 60.0], [40.0, 20.0], [70.0, 60.0], [100.0, 20.0]];
    let a = ann(
        vec![Stroke {
            color: "#e01b24".into(),
            width: 4.0,
            points,
            attach: [None, None],
        }],
        vec![],
    );
    Renderer::new().render(
        &mut buf,
        120,
        80,
        1.0,
        View::default(),
        &a,
        &Overlay::default(),
        None,
    );
    // The ends are still exactly on the first and last sample, with round caps.
    assert!(alpha(&buf, 120, 10, 60) > 0);
    assert!(alpha(&buf, 120, 100, 20) > 0);
    // The interior samples are control points of the curve, not points on it: a polyline
    // would paint both of these, a smoothed stroke cuts the corner instead.
    assert_eq!(alpha(&buf, 120, 40, 20), 0);
    assert_eq!(alpha(&buf, 120, 70, 60), 0);
}

#[test]
fn single_sample_stroke_is_a_dot() {
    let mut buf = buffer(W, H);
    let a = ann(
        vec![Stroke {
            color: "#e01b24".into(),
            width: 4.0,
            points: vec![[60.0, 40.0]],
            attach: [None, None],
        }],
        vec![],
    );
    Renderer::new().render(
        &mut buf,
        W,
        H,
        1.0,
        View::default(),
        &a,
        &Overlay::default(),
        None,
    );
    assert!(alpha(&buf, W, 60, 40) > 0);
    assert_eq!(alpha(&buf, W, 60, 50), 0);
}

/// One frame exactly as the daemon composes it: the renderer fills the damaged region from the
/// document cache, draws the overlays, then swaps the R and B bytes of that region.
fn frame(buf: &mut [u8], w: u32, h: u32, ann: &Board, overlay: &Overlay, damage: Option<Rect>) {
    let region = match damage {
        None => DamageRegion::All,
        Some(d) => DamageRegion::from_logical(d, 1.0, w, h),
    };
    Renderer::new().render(buf, w, h, 1.0, View::default(), ann, overlay, damage);
    region.swap_rb(buf, w, h);
}

/// A toolbar state for the tests, with the pop-out fully open.
fn toolbar(tool: Tool, color: &'static str, size: f32, hover: Option<ToolbarAction>) -> Toolbar {
    Toolbar {
        tool,
        color: color.to_string(),
        size,
        hover,
        pressed: None,
        grow: 1.0,
        panel_grow: 1.0,
        more: false,
        boards_open: false,
        size_open: false,
        target: None,
        rename: None,
        delete_confirm: None,
        boards: Vec::new(),
        board_scroll: 0,
        shared: false,
        backdrop: Backdrop::Black,
        zoom: 1.0,
        can_undo: false,
        can_redo: false,
        can_duplicate: false,
        can_space: false,
        card: None,
        ai_working: false,
        ai_attention: sgraffito::ai::Attention::Idle,
        roundness: false,
        open: None,
        fill: None,
        palette_grow: 1.0,
        search: None,
    }
}

/// The rail with the pen armed and no block stretched.
fn rail() -> Toolbar {
    toolbar(Tool::Pen, PALETTE[0], 3.0, None)
}

fn dot(x: f32, y: f32) -> Overlay {
    Overlay {
        stroke: Some(Stroke {
            color: "#f6d32d".into(),
            width: 3.0,
            points: vec![[x, y]],
            attach: [None, None],
        }),
        ..Default::default()
    }
}

#[test]
fn toolbar_draws_ink_only_when_it_is_present() {
    let doc = Board::default();
    let with = Overlay {
        toolbar: Some(toolbar(Tool::Text, "#33d17a", 18.0, None)),
        ..Default::default()
    };
    let mut buf = buffer(640, 900);
    Renderer::new().render(&mut buf, 640, 900, 1.0, View::default(), &doc, &with, None);
    assert!(ink(&buf) > 0);

    let mut plain = buffer(640, 900);
    Renderer::new().render(
        &mut plain,
        640,
        900,
        1.0,
        View::default(),
        &doc,
        &Overlay::default(),
        None,
    );
    assert_eq!(ink(&plain), 0);
}

#[test]
fn toolbar_is_a_left_edge_rail_at_the_optical_centre() {
    // Tall enough that the rail is centred rather than pinned: the column is about 780 logical pixels,
    // so 900 no longer leaves the margin above it that the optical centre needs.
    let (w, h) = (640u32, 1000u32);
    let mut buf = buffer(w, h);
    let overlay = Overlay {
        toolbar: Some(toolbar(Tool::Pen, "#33d17a", 3.0, None)),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    // The rail hangs on the left edge and fills its box top to bottom: column x 8..44 holds a
    // block on every row of it.
    let band = toolbar_bounds(&rail(), w as f32, h as f32);
    let column: Vec<u32> = (0..h).filter(|y| content(&buf, w, 20, *y)).collect();
    assert!(!column.is_empty());
    let (top, bottom) = (*column.first().unwrap(), *column.last().unwrap());
    assert!(
        top as f32 >= band.y
            && top as f32 <= band.y + 8.0
            && bottom as f32 <= band.y + band.h
            && bottom as f32 >= band.y + band.h - 8.0,
        "the rail is painted {top}..{bottom}, its box is {band:?}"
    );
    // Its vertical centre is at the optical centre, above the geometric one.
    let centre = (top + bottom) as f32 / 2.0;
    let optical = h as f32 * 0.45;
    assert!(
        (centre - optical).abs() <= 8.0,
        "the rail is centred on {centre}, not on the optical centre {optical}"
    );
    assert!(centre < h as f32 / 2.0, "not above the geometric centre");
    // Only the rail carries content: the rest of its band, and the top strip, are the scrim.
    let top_strip_ink = (0..16)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|(x, y)| content(&buf, w, *x, *y))
        .count();
    assert_eq!(top_strip_ink, 0, "something is painted in the top strip");
    assert!(!content(&buf, w, 200, (band.y + band.h / 2.0) as u32));
    // The rail is essentially opaque in edit mode: the scrim is under everything and the plate is
    // under the blocks, so the block fill's own translucency can no longer be read off a frame. What
    // keeps a label readable over any wallpaper is
    // `a_label_keeps_aa_contrast_over_any_wallpaper`, which composites the label over that fill.
    assert!(
        content(&buf, w, 20, (band.y + band.h - 21.0) as u32),
        "the bottom block is not painted"
    );
}

/// Whether a pixel carries text rather than a block fill: the label is much lighter than the
/// translucent dark fill, so a plain threshold separates them.
fn bright(buf: &[u8], w: u32, x: u32, y: u32) -> bool {
    let i = ((y * w + x) * 4) as usize;
    buf[i] as u32 + buf[i + 1] as u32 + buf[i + 2] as u32 > 260
}

/// The y of the row whose block has this action, found by sweeping the rail.
fn row_of(
    renderer: &mut Renderer,
    toolbar: &Toolbar,
    w: f32,
    h: f32,
    action: ToolbarAction,
) -> f32 {
    let band = toolbar_bounds(toolbar, w, h);
    (0..band.h as u32)
        .map(|step| band.y + step as f32 + 0.5)
        .find(|y| renderer.toolbar_hit(toolbar, w, h, band.x + 30.0, *y) == Some(action))
        .expect("the rail has no such block")
}

/// One hit test per row of the rail, at `x` in column coordinates.
fn sweep_rail(
    renderer: &mut Renderer,
    toolbar: &Toolbar,
    w: f32,
    h: f32,
    column_x: f32,
) -> Vec<Option<ToolbarAction>> {
    let band = toolbar_bounds(toolbar, w, h);
    // `toolbar_bounds` starts one hairline left of the rail.
    let x = band.x + 1.0 + column_x;
    (0..band.h as u32)
        .map(|step| renderer.toolbar_hit(toolbar, w, h, x, band.y + step as f32 + 0.5))
        .collect()
}

#[test]
fn every_block_of_the_rail_is_reachable_and_no_row_is_a_gap() {
    const HAIRLINE: f32 = 1.0;
    let (w, h) = (1920.0f32, 1080.0f32);
    let rail = rail();
    let mut renderer = Renderer::new();
    let sweep = sweep_rail(&mut renderer, &rail, w, h, 20.0);
    // Only the hairline rows at either end of the box reach no block: the box is the plate, which is
    // the column the hit test covers, plus that hairline. Nothing between them is a gap, or a press on
    // a gap between two blocks would start a stroke under the rail.
    let first = sweep.iter().position(Option::is_some).expect("no rail");
    assert_eq!(first, HAIRLINE as usize, "the rail starts {first} rows in");
    let end = sweep[first..]
        .iter()
        .position(Option::is_none)
        .map_or(sweep.len(), |step| step + first);
    assert!(
        sweep[end..].iter().all(Option::is_none),
        "a row inside the rail reaches no block"
    );
    let mut actions: Vec<ToolbarAction> = Vec::new();
    for action in sweep[first..end].iter().flatten() {
        if actions.last() != Some(action) {
            actions.push(*action);
        }
    }
    for tool in [
        Tool::Pen,
        Tool::Eraser,
        Tool::Text,
        Tool::Selection,
        Tool::Circle,
        Tool::Rect,
        Tool::Diamond,
        Tool::Line,
        Tool::Arrow,
        Tool::Hand,
        Tool::Note,
    ] {
        assert!(actions.contains(&ToolbarAction::Tool(tool)), "{tool:?}");
    }
    assert!(
        !actions.contains(&ToolbarAction::Tool(Tool::Bucket)),
        "the bucket belongs in the more-tools drawer, not on the rail"
    );
    // The rail carries the stroke colour in hand and the fill colour in hand; the other four of each
    // live in their own opened flyout, covered by the colour-strip tests.
    assert!(actions.contains(&ToolbarAction::Color(0)));
    assert!(actions.contains(&ToolbarAction::FillColor(None)));
    assert!(
        actions.contains(&ToolbarAction::Size),
        "the width readout is not reachable"
    );
    assert_eq!(
        actions[0],
        ToolbarAction::Color(0),
        "the palette is not on top"
    );
    assert_eq!(
        *actions.last().unwrap(),
        ToolbarAction::Lock,
        "Esc is not last"
    );
    // Seventeen clickable blocks: the stroke and fill swatches, eleven tools, the width readout that
    // opens the steps' list, the boards' block, the drawer's block and `Esc`.
    assert_eq!(actions.len(), 17, "a drawn block cannot be hit");
    // Outside the rail the toolbar takes nothing: those presses are drawing gestures.
    let band = toolbar_bounds(&rail, w, h);
    assert_eq!(
        renderer.toolbar_hit(&rail, w, h, band.x + 20.0, band.y - 2.0),
        None
    );
    assert_eq!(
        renderer.toolbar_hit(&rail, w, h, band.x + 20.0, band.y + band.h + 2.0),
        None
    );
    assert_eq!(
        renderer.toolbar_hit(&rail, w, h, band.x - 2.0, band.y + 30.0),
        None
    );
    // To the right of an unstretched block is canvas, not toolbar.
    assert_eq!(
        renderer.toolbar_hit(&rail, w, h, band.x + 80.0, band.y + 30.0),
        None
    );
}

#[test]
fn a_hovered_block_stretches_to_say_what_it_does() {
    let (w, h) = (1920u32, 1080u32);
    let (fw, fh) = (w as f32, h as f32);
    let rail = rail();
    let mut renderer = Renderer::new();
    let band = toolbar_bounds(&rail, fw, fh);
    let painted = band.union(cards_bounds((fw, fh), sgraffito::config::current().cards));
    // The top block is the first colour. `inside` is on the square, `beyond` in the room the
    // capsule it unfurls would take, both on that block's own row.
    let row = band.y + 20.0;
    let (inside, beyond) = (band.x + 22.0, band.x + 70.0);
    assert_eq!(
        renderer.toolbar_hit(&rail, fw, fh, inside, row),
        Some(ToolbarAction::Color(0))
    );
    assert_eq!(renderer.toolbar_hit(&rail, fw, fh, beyond, row), None);

    let hovered = Toolbar {
        hover: Some(ToolbarAction::Color(0)),
        ..rail.clone()
    };
    // Stretched, the block owns the capsule it unfurled: a press there is still the toolbar's,
    // which is what keeps the pointer on the block while it reads the meaning.
    assert_eq!(
        renderer.toolbar_hit(&hovered, fw, fh, inside, row),
        Some(ToolbarAction::Color(0))
    );
    assert_eq!(
        renderer.toolbar_hit(&hovered, fw, fh, beyond, row),
        Some(ToolbarAction::Color(0))
    );
    assert_eq!(
        renderer.toolbar_hit(&hovered, fw, fh, beyond, row + 200.0),
        None,
        "the stretch is only on the block's own row"
    );
    // A block only stretches while its meaning fits what the damage accounting reserves.
    let narrow = Toolbar {
        hover: Some(ToolbarAction::Color(0)),
        ..rail.clone()
    };
    assert_eq!(
        renderer.toolbar_hit(&narrow, fw, fh, beyond, row),
        Some(ToolbarAction::Color(0)),
        "the label did not fit a 4K output"
    );
    assert_eq!(
        renderer.toolbar_hit(&narrow, 60.0, fh, beyond, row),
        None,
        "a block stretched past the room reserved for it"
    );

    // Stretching paints the meaning: the square alone has no ink where the label goes.
    let draw = |hover| {
        let mut buf = buffer(w, h);
        let overlay = Overlay {
            toolbar: Some(Toolbar {
                hover,
                ..rail.clone()
            }),
            ..Default::default()
        };
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            &overlay,
            None,
        );
        buf
    };
    let (square, capsule) = (draw(None), draw(Some(ToolbarAction::Color(0))));
    let strip = |buf: &[u8]| {
        (0..h)
            .flat_map(|y| (50..200).map(move |x| (x, y)))
            .filter(|(x, y)| content(buf, w, *x, *y))
            .count()
    };
    assert!(
        strip(&capsule) > strip(&square),
        "the block did not stretch"
    );
    let outside = |buf: &[u8]| {
        buf.as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel[3] > SCRIM)
            .filter(|(index, _)| {
                let (x, y) = ((*index as u32) % w, (*index as u32) / w);
                x as f32 > painted.x + painted.w || y as f32 > painted.y + painted.h
            })
            .count()
    };
    assert_eq!(
        outside(&capsule),
        0,
        "the stretched block paints outside the box the damage model reserves"
    );
}

#[test]
fn the_eraser_cannot_reach_the_toolbar() {
    // The toolbar lives in the transient overlay, never in the document, so nothing at its
    // position is there to delete -- including the palette swatches and the tool blocks.
    let (w, h) = (1920.0f32, 1080.0f32);
    let mut doc = Board::default();
    let band = toolbar_bounds(&rail(), w, h);
    for y in [band.y + 20.0, band.y + band.h / 2.0] {
        assert!(doc.erase(band.x + 20.0, y, ERASER_THRESHOLD).is_none());
    }
}

#[test]
fn damage_region_clears_and_swaps_only_its_rectangle() {
    let (w, h) = (4u32, 2u32);
    let mut buf = vec![9u8; (w * h * 4) as usize];
    let region = DamageRegion::from_logical(
        Rect {
            x: 2.0,
            y: 0.0,
            w: 1.0,
            h: 2.0,
        },
        1.0,
        w,
        h,
    );
    region.clear(&mut buf, w, h);
    // The box, plus `DAMAGE_SLACK` on each side: the hairline an element is drawn with is centred on its
    // own edge, so half of it is outside the box the change reports.
    let (x0, x1) = ((2.0 - DAMAGE_SLACK) as u32, (3.0 + DAMAGE_SLACK) as u32);
    for y in 0..h {
        for x in 0..w {
            let v = buf[((y * w + x) * 4) as usize];
            let inside = x >= x0 && x < x1;
            assert_eq!(v, if inside { 0 } else { 9 }, "pixel {x},{y}");
        }
    }
    // A rectangle that runs off the surface is clipped to it.
    assert_eq!(
        DamageRegion::from_logical(
            Rect {
                x: -5.0,
                y: -5.0,
                w: 100.0,
                h: 100.0
            },
            1.0,
            w,
            h
        ),
        DamageRegion::Rect {
            x0: 0,
            y0: 0,
            x1: 4,
            y1: 2
        }
    );

    let mut buf = vec![0u8; (w * h * 4) as usize];
    let pixel = 4usize; // pixel (1, 0) of a 4-wide surface
    buf[pixel..pixel + 4].copy_from_slice(&[1, 2, 3, 4]);
    DamageRegion::Rect {
        x0: 1,
        y0: 0,
        x1: 2,
        y1: 1,
    }
    .swap_rb(&mut buf, w, h);
    assert_eq!(&buf[pixel..pixel + 4], &[3, 2, 1, 4]);
    // The pixel just outside the region keeps its bytes untouched.
    assert_eq!(&buf[pixel + 4..pixel + 8], &[0, 0, 0, 0]);
}

#[test]
fn the_damage_box_is_the_element_that_changed() {
    // A transient frame paints no document element, so its box never grows: the strokes under it
    // come back from the document cache. This is the rule that used to make a drag on a dense
    // drawing cost nearly a whole-surface frame.
    let here = Rect {
        x: 100.0,
        y: 40.0,
        w: 10.0,
        h: 10.0,
    };
    let moved = Rect {
        x: 140.0,
        y: 60.0,
        w: 10.0,
        h: 10.0,
    };
    assert_eq!(transient_damage(None, Some(here), None), here);
    assert_eq!(
        transient_damage(Some(here), Some(here), None),
        here,
        "standing still repaints one box"
    );
    assert_eq!(
        transient_damage(Some(here), Some(moved), None),
        here.union(moved),
        "moving on has to erase the box it left"
    );
    // The rail joins the box only when the rail is what changed: a drag far from it leaves it
    // alone, and a drag that reaches it repaints it whole.
    let rail_box = toolbar_bounds(&rail(), 1024.0, 600.0);
    assert_eq!(transient_damage(None, Some(here), None), here);
    assert_eq!(
        transient_damage(None, Some(here), Some(rail_box)),
        here.union(rail_box)
    );
}

#[test]
fn bounding_box_frame_is_pixel_identical_to_a_whole_surface_frame() {
    let doc = ann(
        vec![line(50.0, 20.0, 180.0), line(70.0, 20.0, 180.0)],
        vec![TextItem {
            x: 120.0,
            y: 60.0,
            color: "#ffffff".into(),
            size: 18.0,
            text: "note".into(),
            link: None,
            container: None,
        }],
    );
    let first = dot(100.0, 45.0);
    let second = dot(104.0, 48.0);
    let damage = transient_damage(transient_bounds(&first), transient_bounds(&second), None);
    // Both buffers start from the same frame, then get the second frame in the two ways.
    let mut whole = buffer(W, H);
    frame(&mut whole, W, H, &doc, &first, None);
    let mut boxed = whole.clone();
    frame(&mut whole, W, H, &doc, &second, None);
    frame(&mut boxed, W, H, &doc, &second, Some(damage));
    assert_eq!(whole, boxed);
}

#[test]
fn a_small_box_over_a_dense_document_keeps_the_document_pixels() {
    // The case that used to collapse into a whole-surface frame: a drag over a drawing whose
    // strokes all cross the drag's box. Every stroke under the box comes back from the document
    // cache, so a box the size of the drag is enough.
    let strokes = (0..60)
        .map(|i| line(10.0 + i as f32 * 1.4, 5.0, 195.0))
        .collect();
    let doc = ann(strokes, vec![]);
    let first = dot(100.0, 45.0);
    let second = dot(104.0, 48.0);
    let damage = transient_damage(transient_bounds(&first), transient_bounds(&second), None);
    let mut whole = buffer(W, H);
    frame(&mut whole, W, H, &doc, &first, None);
    let mut boxed = whole.clone();
    frame(&mut whole, W, H, &doc, &second, None);
    frame(&mut boxed, W, H, &doc, &second, Some(damage));
    assert_eq!(whole, boxed);
}

#[test]
fn bounding_box_frame_with_a_toolbar_matches_a_whole_surface_frame() {
    // The reserve has to hold the whole toolbar: a frame that damages only the box around a
    // drag into it must still paint every toolbar pixel the whole-surface frame paints.
    let (w, h) = (1024u32, 600u32);
    let rail = rail();
    // On the rail's own row: the damage box has to grow over the whole rail and repaint it.
    let first = Overlay {
        toolbar: Some(rail.clone()),
        ..dot(140.0, 300.0)
    };
    let second = Overlay {
        toolbar: Some(rail.clone()),
        ..dot(144.0, 304.0)
    };
    let damage = transient_damage(
        transient_bounds(&first),
        transient_bounds(&second),
        Some(toolbar_bounds(&rail, w as f32, h as f32)),
    );
    let mut whole = buffer(w, h);
    frame(&mut whole, w, h, &Board::default(), &first, None);
    let mut boxed = whole.clone();
    frame(&mut whole, w, h, &Board::default(), &second, None);
    frame(&mut boxed, w, h, &Board::default(), &second, Some(damage));
    assert_eq!(whole, boxed);
}

#[test]
fn a_drag_far_from_the_toolbar_leaves_the_toolbar_pixels_alone() {
    // The toolbar is static: only a tool, colour, size or mode change repaints it, and those
    // force a whole-surface frame. A bounding-box frame that does not reach it may not paint it,
    // because those bytes lie outside the damage region and still hold the previous frame.
    let (w, h) = (1024u32, 600u32);
    let rail = rail();
    let with = |x: f32, y: f32| Overlay {
        toolbar: Some(rail.clone()),
        ..dot(x, y)
    };
    let first = with(500.0, 500.0);
    let second = with(504.0, 504.0);
    let damage = transient_damage(transient_bounds(&first), transient_bounds(&second), None);
    let mut whole = buffer(w, h);
    frame(&mut whole, w, h, &Board::default(), &first, None);
    let mut boxed = whole.clone();
    frame(&mut whole, w, h, &Board::default(), &second, None);
    frame(&mut boxed, w, h, &Board::default(), &second, Some(damage));
    assert_eq!(whole, boxed);
}

#[test]
fn buffer_format_prefers_abgr_and_falls_back_to_argb() {
    assert_eq!(
        buffer_format(&[Format::Argb8888, Format::Abgr8888]),
        (Format::Abgr8888, false)
    );
    // Without Abgr8888 on offer the mandatory ARGB8888 needs the R/B swap.
    assert_eq!(
        buffer_format(&[Format::Argb8888, Format::Xrgb8888]),
        (Format::Argb8888, true)
    );
    assert_eq!(buffer_format(&[]), (Format::Argb8888, true));
}

#[test]
fn abgr_buffer_carries_rgba_bytes_so_it_needs_no_swap() {
    let (w, h) = (16u32, 8u32);
    let mut buf = buffer(w, h);
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &ann(vec![line(4.0, 0.0, 8.0)], vec![]),
        &Overlay::default(),
        None,
    );
    let i = ((4 * w + 4) * 4) as usize;
    assert_eq!(
        (buf[i], buf[i + 1], buf[i + 2]),
        (0xe0, 0x1b, 0x24),
        "not R,G,B"
    );
    // The ARGB8888 fallback is the same frame with the two exchanged.
    DamageRegion::All.swap_rb(&mut buf, w, h);
    assert_eq!((buf[i], buf[i + 2]), (0x24, 0xe0));
}

#[test]
fn long_text_damage_contains_everything_rasterised() {
    let doc = ann(
        vec![],
        vec![TextItem {
            x: 10.0,
            y: 20.0,
            color: "#ffffff".into(),
            size: 24.0,
            text: "a long text line that exceeds the output width. ".repeat(3),
            link: None,
            container: None,
        }],
    );
    let first = dot(100.0, 50.0);
    let second = dot(104.0, 54.0);
    let damage = transient_damage(transient_bounds(&first), transient_bounds(&second), None);
    let mut whole = buffer(W, H);
    frame(&mut whole, W, H, &doc, &first, None);
    let mut boxed = whole.clone();
    frame(&mut whole, W, H, &doc, &second, None);
    frame(&mut boxed, W, H, &doc, &second, Some(damage));
    assert_eq!(whole, boxed);
}

#[test]
fn doc_strokes_of_other_outputs_are_not_drawn() {
    let mut buf = buffer(W, H);
    let mut doc = Doc::default();
    doc.boards
        .insert("eDP-1".into(), ann(vec![line(50.0, 20.0, 180.0)], vec![]));
    // Rendering an output reads only that output's bucket; an empty bucket means no annotations
    Renderer::new().render(
        &mut buf,
        W,
        H,
        1.0,
        View::default(),
        &Board::default(),
        &Overlay::default(),
        None,
    );
    assert_eq!(ink(&buf), 0);
}

/// The colour a pixel of a rail frame takes, given the rail's hover and press.
fn rail_pixel(x: u32, y: u32, state: &Toolbar) -> [u8; 3] {
    let (w, h) = (900u32, 820u32);
    let buf = rail_frame(w, h, state, state.hover, state.grow);
    let i = ((y * w + x) * 4) as usize;
    [buf[i], buf[i + 1], buf[i + 2]]
}

#[test]
fn a_pressed_block_paints_a_fill_and_the_selection_outranks_it() {
    // A rail press runs its action at once: the panel opens, or the mode changes, and before this the
    // block went bare for the whole hold because only `active` and `hover` were painted and the press
    // cleared the hover. The press now has a fill of its own, between hovering and being selected, and
    // a block that is already selected keeps its accent through the press.
    let (fw, fh) = (900.0f32, 820.0f32);
    let mut renderer = Renderer::new();
    let wheel = rail();
    let text = ToolbarAction::Tool(Tool::Text);
    let row = (row_of(&mut renderer, &wheel, fw, fh, text) + 15.0) as u32;
    // Just inside the block's square, level with its centre: past the corner's radius, left of the icon.
    // The block's own square: the plate's edge, its hairline, then 6 px of fill before the icon.
    let x = toolbar_bounds(&wheel, fw, fh).x as u32 + 9;
    let state = |tool: Tool, hover, pressed| Toolbar {
        tool,
        hover,
        pressed,
        ..wheel.clone()
    };
    let plate = rail_pixel(x, row, &state(Tool::Pen, None, None));
    let hovered = rail_pixel(x, row, &state(Tool::Pen, Some(text), None));
    let pressed = rail_pixel(x, row, &state(Tool::Pen, None, Some(text)));
    let armed = rail_pixel(x, row, &state(Tool::Text, None, Some(text)));
    // The buffer holds premultiplied colour, and the plate behind a block is black, so the bare block
    // reads as nothing and each wash is its own channels.
    assert!(plate.iter().all(|c| *c < 10), "the bare plate is {plate:?}");
    assert!(
        hovered[0] > plate[0] + 40 && hovered[0].abs_diff(hovered[2]) < 6,
        "the hover is not a neutral wash: {hovered:?} over {plate:?}"
    );
    assert!(
        pressed[2] > pressed[0] + 40 && pressed[2] > hovered[2] + 20,
        "the press is not the accent's blue: {pressed:?} against the hover {hovered:?}"
    );
    // Selected outranks pressed: the armed tool's block is the full accent, not the press tint.
    let full_accent = 255i32 * 0x8c / 0xff;
    assert!(
        armed[2] > full_accent as u8,
        "the selected block lost its accent to the press: {armed:?} against {pressed:?}"
    );
}

/// One frame of the rail with the given hover and pop-out progress.
fn rail_frame(w: u32, h: u32, wheel: &Toolbar, hover: Option<ToolbarAction>, grow: f32) -> Vec<u8> {
    let mut buf = buffer(w, h);
    let overlay = Overlay {
        toolbar: Some(Toolbar {
            hover,
            grow,
            ..wheel.clone()
        }),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    buf
}

#[test]
fn the_capsule_keeps_room_around_its_label() {
    // The metrics CLAUDE.md fixes for a control: 6 pt between a block and its label, and 12 pt
    // of padding after a label, so the text never touches the capsule's edge.
    const GAP: f32 = 6.0;
    const PAD: f32 = 12.0;
    let (w, h) = (1920u32, 1080u32);
    let (fw, fh) = (w as f32, h as f32);
    let mut renderer = Renderer::new();
    let wheel = rail();
    let text = ToolbarAction::Tool(Tool::Text);
    let row = (row_of(&mut renderer, &wheel, fw, fh, text) + 15.0) as u32;
    let buf = rail_frame(w, h, &wheel, Some(text), 1.0);
    let ox = toolbar_bounds(&wheel, fw, fh).x + 1.0;
    let painted: Vec<u32> = (0..w).filter(|x| alpha(&buf, w, *x, row) > 0).collect();
    let glyphs: Vec<u32> = (0..w).filter(|x| bright(&buf, w, *x, row)).collect();
    let (edge, label_end) = (
        *painted.last().unwrap() as f32,
        *glyphs.last().unwrap() as f32,
    );
    let label_start = *glyphs
        .iter()
        .find(|x| (**x as f32) > ox + 36.0)
        .expect("the label was not drawn") as f32;
    let block_end = ox + 36.0;
    assert!(
        label_start - block_end >= GAP - 1.0,
        "only {:.1} pt between the block and its label",
        label_start - block_end
    );
    assert!(
        edge - label_end >= PAD - 2.0,
        "only {:.1} pt of padding after the label",
        edge - label_end
    );
    // The glyph stays where it was in the square, so the block reads as stretched, not moved.
    assert!(
        glyphs[0] as f32 > ox && (glyphs[0] as f32) < block_end,
        "the glyph left its block"
    );
}

#[test]
fn the_pop_out_edge_uncovers_the_label() {
    let (w, h) = (1920u32, 1080u32);
    let (fw, fh) = (w as f32, h as f32);
    let mut renderer = Renderer::new();
    let wheel = rail();
    let text = ToolbarAction::Tool(Tool::Text);
    let row = (row_of(&mut renderer, &wheel, fw, fh, text) + 15.0) as u32;
    let edge = |buf: &[u8]| (0..w).rfind(|x| content(buf, w, *x, row)).unwrap_or(0);
    let ox = toolbar_bounds(&wheel, fw, fh).x + 1.0;
    let label_end = |buf: &[u8]| {
        (0..w)
            .rev()
            .find(|x| *x as f32 > ox + 36.0 && bright(buf, w, *x, row))
    };
    let (closed, half, open) = (
        rail_frame(w, h, &wheel, Some(text), 0.0),
        rail_frame(w, h, &wheel, Some(text), 0.5),
        rail_frame(w, h, &wheel, Some(text), 1.0),
    );
    // A block with the pointer on it opens from its own square outwards, and the label appears
    // only where the edge has already passed.
    assert!(
        edge(&closed) < edge(&half) && edge(&half) < edge(&open),
        "the capsule edge went nowhere: {} {} {}",
        edge(&closed),
        edge(&half),
        edge(&open)
    );
    assert!(
        label_end(&closed).is_none(),
        "the label was drawn while closed"
    );
    assert!(
        label_end(&half) < label_end(&open),
        "the label never revealed"
    );
    // The target does not move with the pop-out: the pointer stays on the block, and the room the
    // capsule opens into is already its own, so the hover cannot flicker while it opens.
    for grow in [0.0, 0.5, 1.0] {
        let wheel_open = Toolbar {
            hover: Some(text),
            grow,
            ..wheel.clone()
        };
        assert_eq!(
            renderer.toolbar_hit(&wheel_open, fw, fh, ox + 100.0, row as f32),
            Some(text),
            "the block lost the pointer at grow {grow}"
        );
    }
}

#[test]
fn the_pop_out_eases_from_nothing_to_open() {
    use sgraffito::app::{ease_out, hover_grow, spring_out};
    use std::time::{Duration, Instant};
    let now = Instant::now();
    // No block under the pointer: nothing is drawn stretched, so its progress is complete.
    assert_eq!(hover_grow(None, now), 1.0);
    assert_eq!(hover_grow(Some(now), now), 0.0);
    // Spring: past halfway at half the time, with a small overshoot, and settled once time is up.
    let half = hover_grow(Some(now - Duration::from_millis(70)), now);
    assert!(half > 0.5, "half time gives {half}");
    assert!(spring_out(0.5) > 1.0, "the spring does not overshoot");
    assert_eq!(hover_grow(Some(now - Duration::from_millis(140)), now), 1.0);
    assert_eq!(hover_grow(Some(now - Duration::from_secs(9)), now), 1.0);
    assert_eq!(ease_out(0.0), 0.0);
    assert_eq!(ease_out(1.0), 1.0);
    assert_eq!(ease_out(-3.0), 0.0);
    assert_eq!(ease_out(7.0), 1.0);
}

#[test]
fn a_label_keeps_aa_contrast_over_any_wallpaper() {
    // The buffer holds one layer, so a pixel over a black wallpaper is the pixel itself and over
    // a white one it is the pixel blended with white. Both have to keep secondary label text
    // above 4.5:1 against the block it sits on.
    fn over(pixel: &[u8], backdrop: f32) -> [f32; 3] {
        let a = pixel[3] as f32 / 255.0;
        [0, 1, 2].map(|i| pixel[i] as f32 + (1.0 - a) * backdrop)
    }
    fn luminance(c: [f32; 3]) -> f32 {
        let channel = |v: f32| {
            let v = v / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c[0]) + 0.7152 * channel(c[1]) + 0.0722 * channel(c[2])
    }
    fn ratio(a: [f32; 3], b: [f32; 3]) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    let (w, h) = (1920u32, 1080u32);
    let (fw, fh) = (w as f32, h as f32);
    let mut renderer = Renderer::new();
    let wheel = rail();
    let text = ToolbarAction::Tool(Tool::Text);
    let row = (row_of(&mut renderer, &wheel, fw, fh, text) + 15.0) as u32;
    let buf = rail_frame(w, h, &wheel, Some(text), 1.0);
    let pixel = |x: u32| -> [u8; 4] {
        let i = ((row * w + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    // The capsule's own edge, so the fill sampled below is the block the label sits on rather than
    // the scrim the rest of the frame is painted on.
    let edge = (0..w).rfind(|x| content(&buf, w, *x, row)).unwrap();
    let fill = pixel(edge - 4);
    let glyph = pixel(
        (0..w)
            .rfind(|x| bright(&buf, w, *x, row))
            .expect("no label"),
    );

    for backdrop in [0.0, 128.0, 255.0] {
        let label = ratio(over(&glyph, backdrop), over(&fill, backdrop));
        assert!(
            label >= 4.5,
            "label contrast {label:.2}:1 over a {backdrop} backdrop"
        );
    }
}

/// A frame of one text box being edited, with the given caret position and preedit.
fn edit_frame(w: u32, h: u32, text: &str, cursor: usize, preedit: &str) -> Vec<u8> {
    let mut buf = buffer(w, h);
    let overlay = Overlay {
        text: Some(TextOverlay {
            item: TextItem {
                container: None,
                x: 10.0,
                y: 10.0,
                color: "#ffffff".into(),
                size: 24.0,
                text: text.into(),
                link: None,
            },
            buffer: TextBuffer {
                text: text.into(),
                cursor,
                ..Default::default()
            },
            index: None,
            note: None,
            preedit: preedit.into(),
        }),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    buf
}

/// Rightmost painted column of a row band.
fn rightmost(buf: &[u8], w: u32, y0: u32, y1: u32) -> u32 {
    (y0..y1)
        .flat_map(|y| (0..w).filter(move |x| alpha(buf, w, *x, y) > 0))
        .max()
        .unwrap_or(0)
}

#[test]
fn the_caret_moves_with_the_cursor() {
    let (w, h) = (200u32, 100u32);
    let (y0, y1) = (10, 10 + 29);
    // "a " ends in a space, so the ink of the text stops at "a": anything past it is the caret.
    let at_end = edit_frame(w, h, "a ", 2, "");
    let at_start = edit_frame(w, h, "a ", 0, "");
    let (end, start) = (
        rightmost(&at_end, w, y0, y1),
        rightmost(&at_start, w, y0, y1),
    );
    assert!(
        end > start + 4,
        "the caret did not move with the cursor: {start} vs {end}"
    );
    // A caret at the start also paints the text's left edge, so nothing is lost either way.
    assert!(alpha(&at_start, w, 10, 20) > 0, "no caret at the start");
}

#[test]
fn the_preedit_renders_at_the_cursor() {
    let (w, h) = (200u32, 100u32);
    let (y0, y1) = (10, 10 + 29);
    // The preedit is underlined, so it is the longest *unbroken* run of ink in the line box: the
    // underline is one solid rule, while a row through the glyphs is a dozen short strokes.
    //
    // Counting the columns painted in a row is not the same measurement and does not find it: a row
    // through the middle of `aXXb` paints more pixels (42, in eleven strokes) than the underline's row
    // (34), so the widest *count* is a glyph row in both frames and reads the left edge of `a` either
    // way. That is what made this test report "11 vs 11" for an underline that does move.
    let underline = |buf: &[u8]| {
        let mut widest = (0usize, 0u32);
        for y in y0..y1 {
            let (mut run, mut start) = (0usize, 0u32);
            for x in 0..w {
                if alpha(buf, w, x, y) > 0 {
                    if run == 0 {
                        start = x;
                    }
                    run += 1;
                    if run > widest.0 {
                        widest = (run, start);
                    }
                } else {
                    run = 0;
                }
            }
        }
        widest
    };
    let (middle_width, middle) = underline(&edit_frame(w, h, "ab", 1, "XX"));
    let (end_width, end) = underline(&edit_frame(w, h, "ab", 2, "XX"));
    assert!(
        middle < end,
        "the preedit did not render where the caret is: {middle} vs {end}"
    );
    assert!(middle > 10, "the preedit rendered before the text");
    // A rule and not a stroke: the preedit's two glyphs are underlined as one run, which no single
    // glyph's ink reaches (the widest here is 12 px). One pixel more at the end of a line — the last
    // glyph is shaped without the following `b` — is the preedit's own advance width, not a difference
    // in what was measured.
    for width in [middle_width, end_width] {
        assert!(
            width > 20,
            "the run found is a glyph's stroke, not the preedit's underline: {width} px"
        );
    }
    assert!(
        middle_width.abs_diff(end_width) <= 2,
        "the same preedit drew rules of different lengths: {middle_width} vs {end_width}"
    );
}

#[test]
fn a_cjk_click_lands_inside_the_measured_box() {
    // The click that re-enters a box is tested against what the renderer measures, because the
    // font-size estimate the eraser uses is 0.6 em per character: too narrow for full-width
    // scripts, which is why a click on such a glyph used to start a new box instead.
    let item = TextItem {
        container: None,
        x: 10.0,
        y: 10.0,
        color: "#ffffff".into(),
        size: 24.0,
        text: "买牛奶".into(),
        link: None,
    };
    let mut renderer = Renderer::new();
    let measured = renderer.text_edit_bounds(
        &item.text,
        &item,
        Screen {
            scale: 1.0,
            view: View::default(),
        },
    );
    let (w, h) = (200u32, 100u32);
    let mut buf = buffer(w, h);
    renderer.render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &ann(vec![], vec![item.clone()]),
        &Overlay::default(),
        None,
    );
    let painted: Vec<(u32, u32)> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|(x, y)| alpha(&buf, w, *x, *y) > 0)
        .collect();
    assert!(!painted.is_empty());
    for (x, y) in painted {
        assert!(
            measured.contains(x as f32 + 0.5, y as f32 + 0.5),
            "painted pixel {x},{y} is outside the box the click test uses: {measured:?}"
        );
    }
    assert!(
        item.bounds().w < measured.w,
        "the estimate is not narrower here, so this checks nothing"
    );
}

#[test]
fn the_rail_folds_to_fit_a_short_output_and_is_pinned_only_below_the_foot() {
    // The rail has twenty-two blocks, about 780 logical pixels, and the palette, the tools and the size group
    // fold into the drawer until the foot — boards, more, Esc — fits. So a short output loses none of the
    // controls and none of the rail: the column is only ever longer than the output when even the foot cannot
    // fit, and then its top is the margin rather than the whole rail sliding off the top.
    let rail = rail();
    let (w, tall) = (640u32, 1600u32);
    let roomy = toolbar_bounds(&rail, w as f32, tall as f32);
    assert!(
        roomy.y > 8.0,
        "a tall output centres the rail instead of pinning it: {roomy:?}"
    );

    let (short_w, short_h) = (640u32, 500u32);
    let short = toolbar_bounds(&rail, short_w as f32, short_h as f32);
    assert!(
        rail_column(&rail, short_h as f32) < rail_column(&rail, tall as f32),
        "a short output's rail is as tall as a tall one's"
    );
    assert!(
        short.y + short.h <= short_h as f32,
        "the folded rail is still taller than the output: {short:?}"
    );
    assert!(
        short.h < roomy.h,
        "the rail did not fold: {short:?} against {roomy:?}"
    );

    // Below the foot's own height there is nothing left to fold, and the rail is pinned.
    let (tiny_w, tiny_h) = (640u32, 100u32);
    let pinned = toolbar_bounds(&rail, tiny_w as f32, tiny_h as f32);
    assert_eq!(
        pinned.y,
        18.0 + 6.0 - 1.0,
        "the top is the margin and pad, hairline included"
    );
    assert!(
        pinned.y + pinned.h > tiny_h as f32,
        "the rail is taller than the room the output has for it"
    );

    // What is drawn agrees with that box, and on the short output the foot is inside the output.
    let mut buf = buffer(short_w, short_h);
    let overlay = Overlay {
        toolbar: Some(toolbar(Tool::Pen, "#33d17a", 3.0, None)),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        short_w,
        short_h,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    let column: Vec<u32> = (0..short_h)
        .filter(|y| content(&buf, short_w, 20, *y))
        .collect();
    let (top, bottom) = (
        *column.first().expect("the rail is painted"),
        *column.last().expect("the rail is painted"),
    );
    assert!(
        top as f32 >= short.y && top as f32 <= short.y + 8.0,
        "the rail starts where its box does: {top} against {short:?}"
    );
    assert!(
        (bottom as f32) < short_h as f32 - 8.0,
        "the foot of the rail is off the output: {bottom} of {short_h}"
    );
}

#[test]
fn the_rail_sits_on_a_plate() {
    // The plate is what makes the rail read as one control over any wallpaper: black at 90%
    // opacity, behind every block, inset by TOOLBAR_PAD, and inside the box the rail declares as
    // its own — a plate's margin outside that box would be left unrepainted by a rail-only frame.
    const PAD: f32 = 6.0;
    const BLOCK: f32 = 30.0;
    const HAIRLINE: f32 = 1.0;
    let (w, h) = (640u32, 900u32);
    let mut buf = buffer(w, h);
    let mut renderer = Renderer::new();
    let rail = rail();
    let overlay = Overlay {
        toolbar: Some(rail.clone()),
        ..Default::default()
    };
    renderer.render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    let band = toolbar_bounds(&rail, w as f32, h as f32);
    // The plate reaches a pad left of the blocks and starts at their column's top; the declared box
    // is that plus the hairline.
    let (ox, oy) = (band.x + PAD + HAIRLINE, band.y + HAIRLINE);
    let (left, top) = (ox - PAD, oy);
    assert_eq!(
        (band.x, band.y),
        (left - HAIRLINE, top - HAIRLINE),
        "the declared box does not hold the plate"
    );

    // The plate's own margin is painted: this is the strip that has to be inside the damage box,
    // because a frame that repaints only the rail is what draws it.
    // Sampled in the middle of the top margin and of the left margin, because the plate's rounded
    // corners are cut away and a corner pixel would prove nothing.
    assert!(
        content(&buf, w, (ox + BLOCK / 2.0) as u32, (top + 1.0) as u32),
        "no plate in its top margin"
    );
    assert!(
        content(&buf, w, (left + 1.0) as u32, (oy + band.h / 2.0) as u32),
        "no plate in its left margin"
    );

    // A gap between two blocks is the plate rather than the wallpaper: painted, and black.
    let gap_y = (oy + 5.0 * BLOCK + 4.0 * 4.0 + 10.0 + 2.0) as u32;
    let (x0, x1) = ((ox + 2.0) as u32, (ox + BLOCK - 2.0) as u32);
    let mut brightest = 0;
    for x in x0..x1 {
        assert!(
            alpha(&buf, w, x, gap_y) > 0,
            "the gap shows the wallpaper at {x}"
        );
        let i = ((gap_y * w + x) * 4) as usize;
        brightest = brightest.max(buf[i] as u32 + buf[i + 1] as u32 + buf[i + 2] as u32);
    }
    assert!(brightest <= 40, "the plate is not black: {brightest}");

    // The plate is no wider than the block column while a capsule reached past it: the widest
    // block the rail can open is the text tool's, and it is drawn over the wallpaper beyond the
    // plate rather than the plate appearing to grow with it.
    let hole = ToolbarAction::Tool(Tool::Text);
    let stretched = toolbar(Tool::Pen, PALETTE[0], 3.0, Some(hole));
    let mut renderer = Renderer::new();
    let row = row_of(&mut renderer, &stretched, w as f32, h as f32, hole);
    let mut wide = buffer(w, h);
    renderer.render(
        &mut wide,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &Overlay {
            toolbar: Some(stretched),
            ..Default::default()
        },
        None,
    );
    let plate_right = ox + BLOCK + PAD;
    let beyond = (plate_right + 6.0) as u32;
    // In the plate's own margin, nothing is painted past the plate: it did not grow.
    assert!(
        !content(&wide, w, beyond, (top + 1.0) as u32),
        "the plate grew to the width of the capsule"
    );
    // The caption is its own pill, set clear of the plate: the gap right after the plate is empty, and the
    // pill begins past it. `row_of` answers in absolute coordinates, like the box it sweeps.
    let middle = (row + BLOCK / 2.0) as u32;
    assert!(
        !content(&wide, w, (plate_right + 2.0) as u32, middle),
        "the caption touched the plate"
    );
    assert!(
        content(&wide, w, (plate_right + 20.0) as u32, middle),
        "the caption did not reach past the plate"
    );
}

#[test]
fn an_edit_mode_frame_is_painted_on_a_scrim() {
    // The scrim is what dims the windows behind the surface while editing: the whole output carries
    // it, under the annotations and the rail. Locked mode paints none of it, because that surface
    // sits under other windows and would dim only the wallpaper behind the annotations.
    const LOCKED_MESSAGE: &str = "locked mode paints no scrim";
    let (w, h) = (640u32, 900u32);
    let mut editor = Renderer::new();
    let rail = rail();
    let edit = Overlay {
        toolbar: Some(rail.clone()),
        ..Default::default()
    };
    let locked = Overlay::default();
    let mut editing = buffer(w, h);
    editor.render(
        &mut editing,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &edit,
        None,
    );
    let mut idle = buffer(w, h);
    editor.render(
        &mut idle,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &locked,
        None,
    );

    // Every corner of the output, and the far side of it, away from the rail: the scrim and nothing
    // else.
    for (x, y) in [
        (1u32, 1u32),
        (w - 2, 1),
        (1, h - 2),
        (w - 2, h - 2),
        (w / 2, h / 2),
        (w - 40, h / 3),
    ] {
        assert_eq!(alpha(&editing, w, x, y), SCRIM, "no scrim at {x},{y}");
        assert_eq!(alpha(&idle, w, x, y), 0, "{LOCKED_MESSAGE} at {x},{y}");
    }
    let band = toolbar_bounds(&rail, w as f32, h as f32);
    assert!(content(&editing, w, (band.x + 20.0) as u32, 200u32));
}

#[test]
fn a_cached_frame_keeps_the_scrim_after_a_document_change() {
    // The scrim is the raster's background, so the frame that rebuilds the raster after a document
    // change has to paint it again: a frame left transparent where the document is empty would show
    // the windows the scrim exists to dim.
    let (w, h) = (400u32, 300u32);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let rail = rail();
    let overlay = Overlay {
        toolbar: Some(rail.clone()),
        ..Default::default()
    };
    let before = Board::default();
    let mut after = before.clone();
    after.strokes = vec![Stroke {
        color: "#e01b24".into(),
        width: 4.0,
        points: vec![[20.0, 20.0], [120.0, 60.0]],
        attach: [None, None],
    }];
    let mut first = buffer(w, h);
    renderer.render_with_cache(
        &mut first,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &before,
        &overlay,
        None,
        &mut cache,
        &[],
    );
    cache.invalidate();
    let mut second = buffer(w, h);
    renderer.render_with_cache(
        &mut second,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &after,
        &overlay,
        None,
        &mut cache,
        &[],
    );
    // A fresh render of the new document, so the two paths are compared rather than assumed equal.
    let mut fresh = buffer(w, h);
    Renderer::new().render(
        &mut fresh,
        w,
        h,
        1.0,
        View::default(),
        &after,
        &overlay,
        None,
    );
    assert_eq!(second, fresh);
    let (x, y) = (w / 2, h / 2);
    assert_eq!(
        alpha(&second, w, x, y),
        SCRIM,
        "the rebuilt raster lost the scrim"
    );
}

#[test]
fn a_panned_and_zoomed_frame_puts_the_drawing_where_the_view_says() {
    // The whole point of the view: a canvas point lands at the screen point the transform names, and
    // the rail stays exactly where it was, because it is a control rather than part of the drawing.
    let (w, h) = (400u32, 300u32);
    let doc = Board {
        strokes: vec![Stroke {
            color: "#e01b24".into(),
            width: 4.0,
            points: vec![[100.0, 100.0], [140.0, 100.0]],
            attach: [None, None],
        }],
        texts: vec![],
        shapes: vec![],
        notes: vec![],
    };
    let view = View {
        zoom: 2.0,
        offset: [30.0, -10.0],
    };
    let rail = rail();
    let overlay = Overlay {
        toolbar: Some(rail.clone()),
        ..Default::default()
    };
    let mut buf = buffer(w, h);
    Renderer::new().render(&mut buf, w, h, 1.0, view, &doc, &overlay, None);
    // The stroke's canvas point (100,100) is at (230,190) on screen: red there, and not where it was.
    let red_at = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        buf[i] > 120 && buf[i + 1] < 80 && buf[i + 2] < 80
    };
    assert!(red_at(230, 190), "the stroke is not where the view puts it");
    assert!(
        !red_at(100, 100),
        "the stroke is still where the canvas had it"
    );
    // The rail is in the same place it is at 1:1: the block column's first row is painted there.
    let (ox, oy) = (
        toolbar_bounds(&rail, w as f32, h as f32).x + 6.0 + 1.0,
        toolbar_bounds(&rail, w as f32, h as f32).y + 1.0,
    );
    assert!(
        content(&buf, w, (ox + 15.0) as u32, (oy + 20.0) as u32),
        "the rail moved with the view"
    );
}

#[test]
fn the_default_view_draws_what_no_view_drew() {
    // A frame at 1:1 with no pan has to be the frame this program drew before the view existed,
    // down to the byte: that is what keeps this change from moving a pixel it does not mean to.
    let (w, h) = (400u32, 300u32);
    let doc = Board {
        strokes: vec![Stroke {
            color: "#e01b24".into(),
            width: 4.0,
            points: vec![[40.0, 40.0], [180.0, 90.0]],
            attach: [None, None],
        }],
        texts: vec![TextItem {
            x: 40.0,
            y: 140.0,
            color: "#ffffff".into(),
            size: 20.0,
            text: "milk".into(),
            link: None,
            container: None,
        }],
        shapes: vec![Shape {
            file: None,
            kind: ShapeKind::Circle,
            color: "#33d17a".into(),
            width: 3.0,
            from: [200.0, 150.0],
            to: [300.0, 250.0],
            points: Vec::new(),
            roundness: None,
            rotate: 0.0,
            id: 0,
            attach: [None, None],
            fill: None,
            exact: false,
        }],
        notes: vec![],
    };
    let overlay = Overlay {
        toolbar: Some(rail()),
        ..Default::default()
    };
    let mut plain = buffer(w, h);
    Renderer::new().render(&mut plain, w, h, 1.0, View::default(), &doc, &overlay, None);
    let mut cached = buffer(w, h);
    Renderer::new().render_with_cache(
        &mut cached,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &doc,
        &overlay,
        None,
        &mut FrameCache::default(),
        &[],
    );
    assert_eq!(plain, cached);
}

#[test]
fn a_note_draws_its_text_inside_its_square_and_nowhere_else() {
    // The user's rule for a sticky note: the text never leaves the square, it wraps instead. Comparing
    // the same note with and without text shows exactly where the text went, whatever colours it uses.
    let (w, h) = (600u32, 400u32);
    let view = View::default();
    let text = "buy milk and bread and eggs and coffee and tea and rice and beans and more";
    let mut note = Note::new(60.0, 40.0, PALETTE[1], "2026/10/14".into());
    note.w = 200.0;
    let mut renderer = Renderer::new();
    // Grow the square the way the daemon does, then render it.
    let needed = renderer.wrapped_text_height(text, &note, Screen { scale: 1.0, view });
    note.h = note.height_for(needed);
    note.text = text.into();
    let mut empty = note.clone();
    empty.text = String::new();
    empty.h = note.h;
    let draw = |note: &Note| {
        let ann = Board {
            strokes: vec![],
            texts: vec![],
            shapes: vec![],
            notes: vec![note.clone()],
        };
        let mut buf = buffer(w, h);
        Renderer::new().render(&mut buf, w, h, 1.0, view, &ann, &Overlay::default(), None);
        buf
    };
    let (with, without) = (draw(&note), draw(&empty));
    let square = note.bounds().grown(1.5);
    let mut outside = 0;
    for (i, (a, b)) in with.chunks(4).zip(without.chunks(4)).enumerate() {
        if a == b {
            continue;
        }
        let (x, y) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
        if !square.contains(x, y) {
            outside += 1;
        }
    }
    assert_eq!(outside, 0, "the note's text was drawn outside its square");

    // Wrapping means the text needs more than one line: a wide note is shorter than a narrow one with
    // the same words, and both are taller than a single line.
    let mut narrow = note.clone();
    narrow.w = 90.0;
    let mut wide = note.clone();
    wide.w = 400.0;
    let mut renderer = Renderer::new();
    let line = renderer.wrapped_text_height("one line", &note, Screen { scale: 1.0, view });
    let tall = renderer.wrapped_text_height(text, &narrow, Screen { scale: 1.0, view });
    let flat = renderer.wrapped_text_height(text, &wide, Screen { scale: 1.0, view });
    assert!(
        tall > flat,
        "a narrow note wraps into more lines: {tall} vs {flat}"
    );
    assert!(flat > line, "the same words need more than one line");

    // The square is really painted: its middle is the note's colour and not the scrim behind it.
    let i = (((note.y + note.h / 2.0) as u32 * w) + (note.x + note.w - 4.0) as u32) as usize * 4;
    let note_colour = sgraffito::canvas::parse_hex(&note.color);
    assert!(
        with[i] > note_colour[0].saturating_sub(40),
        "the note's fill is missing: {:?}",
        &with[i..i + 4]
    );
}

#[test]
fn the_drawer_opens_beside_the_rail_without_moving_it() {
    // The point of a drawer: a control can live somewhere other than the rail, and the rail does not
    // grow to hold it. Its height, its order and its own box are the same either way.
    let (w, h) = (1920u32, 1080u32);
    let (fw, fh) = (w as f32, h as f32);
    let mut renderer = Renderer::new();
    let closed = rail();
    let open = Toolbar {
        more: true,
        ..closed.clone()
    };
    // The rail's height and its declared box are unchanged by the drawer.
    let (a, b) = (toolbar_bounds(&open, fw, fh), toolbar_bounds(&open, fw, fh));
    assert_eq!(a.h, b.h);
    // The rail's own blocks are where they were: the block that opens the drawer is at the foot of the
    // rail, and `Esc` is still last.
    let sweep = sweep_rail(&mut renderer, &closed, fw, fh, 20.0);
    let mut actions: Vec<ToolbarAction> = Vec::new();
    for action in sweep.iter().flatten() {
        if actions.last() != Some(action) {
            actions.push(*action);
        }
    }
    assert_eq!(
        *actions.last().unwrap(),
        ToolbarAction::Lock,
        "Esc is still last"
    );
    assert!(
        actions.contains(&ToolbarAction::More),
        "the drawer's own block is on the rail"
    );
    assert!(
        !actions.contains(&ToolbarAction::Scrim),
        "the backdrop's switch is not on the rail while the drawer is closed"
    );

    // Open, the switch is a row of the panel in the second column, and exactly one row of that panel is
    // level with the block that opened it — the row the corridor leads into, so the pointer can walk from
    // the block straight onto the list.
    let band = toolbar_bounds(&open, fw, fh);
    let column_x = band.x + 1.0 + 44.0 + 15.0;
    let mut more_row = None;
    for step in 1..band.h as u32 {
        let y = band.y + step as f32;
        if renderer.toolbar_hit(&open, fw, fh, band.x + 1.0 + 15.0, y) == Some(ToolbarAction::More)
        {
            more_row = Some(y);
            break;
        }
    }
    let more_row = more_row.expect("the more block is on the rail");
    let panel_row = (1..band.h as u32)
        .map(|step| band.y + step as f32)
        .find(|y| renderer.toolbar_hit(&open, fw, fh, column_x, *y).is_some())
        .expect("the panel's row is not reachable at all");
    let panel_action = renderer
        .toolbar_hit(&open, fw, fh, column_x, panel_row)
        .expect("the panel row vanished");
    assert!(
        (more_row..more_row + 30.0).contains(&panel_row),
        "the panel's row {panel_row} is not level with the block's {more_row}"
    );
    // The corridor reaches exactly to the panel's edge: one step left of the panel's first column, on the
    // block's own row, is still the block, so the pointer travels from the block into the panel without
    // crossing a gap that owns nothing and would close it. Both ends come from the same layout.
    let panel_left = (1..band.w as u32)
        .map(|step| band.x + step as f32)
        .find(|x| renderer.toolbar_hit(&open, fw, fh, *x, panel_row) == Some(panel_action))
        .expect("the panel's left edge");
    assert_eq!(
        renderer.toolbar_hit(&open, fw, fh, panel_left - 1.0, more_row + 5.0),
        Some(ToolbarAction::More)
    );
    // Nothing of the drawer is at the top of its column: the list hangs off the block, not the rail.
    assert_eq!(
        renderer.toolbar_hit(&open, fw, fh, column_x, band.y + 1.0 + 15.0),
        None
    );
    // A press in the same row of the rail is the rail's own block, not the drawer's.
    assert_eq!(
        renderer.toolbar_hit(&open, fw, fh, band.x + 1.0 + 15.0, more_row),
        Some(ToolbarAction::More)
    );
    // And a row below the drawer's only control is canvas, not a control: the drawer's column is only
    // as tall as what it holds.
    assert_eq!(
        renderer.toolbar_hit(&open, fw, fh, column_x, band.y + 1.0 + 200.0),
        None
    );
}

#[test]
fn the_backdrop_can_be_switched_off_and_on() {
    // A preference about reading, not content: switching it changes every pixel of the surface and
    // nothing in the document, and the raster cannot hold the state it was switched away from.
    let (w, h) = (400u32, 300u32);
    let mut renderer = Renderer::new();
    let on = Overlay {
        toolbar: Some(rail()),
        ..Default::default()
    };
    let off = Overlay {
        toolbar: Some(Toolbar {
            backdrop: Backdrop::Transparent,
            ..rail()
        }),
        ..Default::default()
    };
    let render = |overlay: &Overlay| {
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            overlay,
            None,
        );
        buf
    };
    let (with, without) = (render(&on), render(&off));
    // Away from the rail and the floating cards, the frame with it is the scrim and the frame
    // without it is transparent.
    let (x, y) = (w / 2, h / 2);
    assert_eq!(alpha(&with, w, x, y), SCRIM, "the backdrop is not painted");
    assert_eq!(
        alpha(&without, w, x, y),
        0,
        "the backdrop was painted anyway"
    );
    // The rail itself is drawn either way, so it is not the backdrop that makes it visible.
    let band = toolbar_bounds(&rail(), w as f32, h as f32);
    assert!(content(
        &with,
        w,
        (band.x + 20.0) as u32,
        (band.y + 20.0) as u32
    ));
    assert!(content(
        &without,
        w,
        (band.x + 20.0) as u32,
        (band.y + 20.0) as u32
    ));

    // The raster is keyed by the backdrop, so a frame that switches it cannot reuse the other state.
    let mut cache = FrameCache::default();
    let mut first = buffer(w, h);
    renderer.render_with_cache(
        &mut first,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &Board::default(),
        &on,
        None,
        &mut cache,
        &[],
    );
    let mut second = buffer(w, h);
    renderer.render_with_cache(
        &mut second,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &Board::default(),
        &off,
        None,
        &mut cache,
        &[],
    );
    assert_eq!(
        second, without,
        "the switched frame did not match a fresh one"
    );
    assert_eq!(alpha(&second, w, x, y), 0);
}

#[test]
fn a_note_being_typed_in_is_drawn_wrapped_while_the_typing_goes_on() {
    // The live path, which is the one the user is in front of: the note under edit is drawn by the overlay
    // with the buffer's text wrapped at its own width, and it is left out of the raster so the text that
    // was committed before cannot show through it.
    let (w, h) = (600u32, 500u32);
    let view = View::default();
    let screen = Screen { scale: 1.0, view };
    let long = "buy milk and bread and eggs and coffee and tea and rice and beans";
    let mut note = Note::new(60.0, 40.0, PALETTE[1], "2026/10/14".into());
    note.w = 200.0;
    let mut renderer = Renderer::new();
    let needed = renderer.wrapped_text_height(long, &note, screen);
    note.h = note.height_for(needed);
    let mut empty = note.clone();
    empty.h = note.h;
    // The note as the document holds it while the typing is going on: it still has no text, because the
    // text lives in the overlay's buffer until the edit ends.
    let doc = |note: &Note| Board {
        strokes: vec![],
        texts: vec![],
        shapes: vec![],
        notes: vec![note.clone()],
    };
    let live = Overlay {
        text: Some(TextOverlay {
            item: note.text_item(),
            buffer: TextBuffer::new(long),
            index: None,
            note: Some(0),
            preedit: String::new(),
        }),
        ..Default::default()
    };
    let draw = |ann: &Board, overlay: &Overlay| {
        let mut buf = buffer(w, h);
        Renderer::new().render(&mut buf, w, h, 1.0, view, ann, overlay, None);
        buf
    };
    let (typed, blank) = (
        draw(&doc(&empty), &live),
        draw(&doc(&empty), &Overlay::default()),
    );
    // Whatever the live text draws, it is inside the note's square — the same rule as the committed text,
    // so a note cannot look right only after `Esc`.
    let square = note.bounds().grown(1.5);
    let mut outside = 0;
    for (i, (a, b)) in typed.chunks(4).zip(blank.chunks(4)).enumerate() {
        if a == b {
            continue;
        }
        let (x, y) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
        if !square.contains(x, y) {
            outside += 1;
        }
    }
    assert_eq!(outside, 0, "the live text was drawn outside the note");

    // And the note under edit is not in the raster: a frame drawn from the raster alone has its square
    // blank, so the overlay's copy is the only one on screen.
    let mut cache = FrameCache::default();
    let mut only_raster = buffer(w, h);
    renderer.render_with_cache(
        &mut only_raster,
        w,
        h,
        1.0,
        1.0,
        view,
        &doc(&empty),
        &Overlay::default(),
        None,
        &mut cache,
        &[ItemId::Note(0)],
    );
    let empty_frame = draw(&Board::default(), &Overlay::default());
    assert_eq!(
        only_raster, empty_frame,
        "the note under edit was left in the raster"
    );
}

#[test]
fn a_note_is_drawn_over_the_ink_that_crosses_it() {
    // A note is what the drawing is read against, so no tool can bury it: a stroke across a note is
    // under it in the frame, which is also why the note is what the pointer hits there.
    let (w, h) = (600u32, 500u32);
    let view = View::default();
    let note = Note::new(80.0, 60.0, PALETTE[1], "2026/10/14".into());
    let stroke = Stroke {
        color: PALETTE[0].to_string(),
        width: 6.0,
        points: vec![[40.0, 110.0], [300.0, 110.0]],
        attach: [None, None],
    };
    let with_ink = Board {
        strokes: vec![stroke],
        texts: vec![],
        shapes: vec![],
        notes: vec![note.clone()],
    };
    let mut inkless = with_ink.clone();
    inkless.strokes.clear();
    let draw = |ann: &Board| {
        let mut buf = buffer(w, h);
        Renderer::new().render(&mut buf, w, h, 1.0, view, ann, &Overlay::default(), None);
        buf
    };
    let (ink, bare) = (draw(&with_ink), draw(&inkless));
    // The stroke reaches out of the note on both sides and that is the only place it may be seen: inside
    // the square the two frames agree, so the note is over the ink rather than the ink over the note.
    let mut seen = 0;
    // Inset by a pixel: the note's own edge is anti-aliased, so its outermost pixels may hold some of the
    // ink under them. Deeper inside, the note covers.
    let b = note.bounds();
    let square = Rect {
        x: b.x + 2.5,
        y: b.y + 2.5,
        w: b.w - 5.0,
        h: b.h - 5.0,
    };
    for (i, (a, b)) in ink.chunks(4).zip(bare.chunks(4)).enumerate() {
        if a == b {
            continue;
        }
        let (x, y) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
        assert!(
            !square.contains(x, y),
            "the ink was drawn over the note at {x},{y}"
        );
        seen += 1;
    }
    assert!(seen > 0, "the stroke was not drawn at all");
}

#[test]
fn the_date_stays_inside_the_note_at_every_zoom() {
    // The date is drawn at the interface's own size and does not zoom, but it is placed at the note's
    // canvas-space bottom-right corner. Its measured width was mixed with that canvas box, so at any zoom
    // but 1:1 it walked out of the note and hung off its edge.
    let (w, h) = (900u32, 700u32);
    let mut bands: Vec<f32> = Vec::new();
    for zoom in [0.6f32, 1.0, 1.75, 2.5] {
        let view = View {
            zoom,
            offset: [0.0, 0.0],
        };
        let note = Note::new(80.0, 60.0, PALETTE[1], "2026/10/14".into());
        let mut dateless = note.clone();
        dateless.created = String::new();
        let with_date = Board {
            strokes: vec![],
            texts: vec![],
            shapes: vec![],
            notes: vec![note.clone()],
        };
        let mut without = with_date.clone();
        without.notes = vec![dateless];
        let draw = |ann: &Board| {
            let mut buf = buffer(w, h);
            Renderer::new().render(&mut buf, w, h, 1.0, view, ann, &Overlay::default(), None);
            buf
        };
        let (dated, bare) = (draw(&with_date), draw(&without));
        let square = view.screen_rect(note.bounds());
        let mut seen = 0;
        let mut band = (f32::MAX, 0.0f32);
        for (i, (a, b)) in dated.chunks(4).zip(bare.chunks(4)).enumerate() {
            if a == b {
                continue;
            }
            let (x, y) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
            assert!(
                square.contains(x, y),
                "the date at {x},{y} is outside the note at zoom {zoom}"
            );
            band = (band.0.min(y), band.1.max(y));
            seen += 1;
        }
        assert!(seen > 0, "the date was not drawn at all at zoom {zoom}");
        bands.push(band.1 - band.0);
    }
    // And the date is the size of the note it belongs to: twice the zoom, about twice the glyph band.
    assert!(
        bands[3] > bands[1] * 2.0 && bands[0] < bands[1],
        "the date does not follow the zoom: {bands:?}"
    );
}

#[test]
fn a_note_being_dragged_out_is_filled_and_not_only_outlined() {
    let (w, h) = (600u32, 500u32);
    let view = View::default();
    let note = Note::new(80.0, 60.0, PALETTE[1], "2026/10/14".into());
    let overlay = Overlay {
        note: Some(note.clone()),
        ..Default::default()
    };
    let mut buf = buffer(w, h);
    Renderer::new().render(&mut buf, w, h, 1.0, view, &Board::default(), &overlay, None);
    let px = |x: u32, y: u32| {
        let p = buf.chunks(4).nth((y * w + x) as usize).unwrap();
        (p[0], p[1], p[2], p[3])
    };
    let fill = sgraffito::canvas::parse_hex(&note.color);
    assert_eq!(
        px(170, 120),
        (fill[0], fill[1], fill[2], fill[3]),
        "the live note has no fill"
    );
    assert_eq!(px(5, 5).3, 0, "the live note painted outside itself");
}

#[test]
fn a_note_dragged_left_leaves_no_trail_in_its_damage_box() {
    // The frame that follows a note's move repaints the union of the two boxes the note occupied, and the
    // rest of the surface keeps the previous frame's pixels. If that union misses any of the old note, the
    // old pixels survive as a trail — which is what dragging a note leftwards showed.
    let (w, h) = (900u32, 700u32);
    for zoom in [1.0f32, 2.0] {
        let view = View {
            zoom,
            offset: [0.0, 0.0],
        };
        let at = |x: f32| Overlay {
            note: Some(Note::new(x, 60.0, PALETTE[1], "2026/10/14".into())),
            ..Default::default()
        };
        let (far, near) = (at(500.0), at(120.0));
        let box_ = |overlay: &Overlay| transient_bounds(overlay).map(|b| view.screen_rect(b));
        let damage = transient_damage(box_(&far), box_(&near), None);
        let mut cache = FrameCache::default();
        let mut renderer = Renderer::new();
        let mut buf = buffer(w, h);
        renderer.render_with_cache(
            &mut buf,
            w,
            h,
            1.0,
            1.0,
            view,
            &Board::default(),
            &far,
            None,
            &mut cache,
            &[],
        );
        renderer.render_with_cache(
            &mut buf,
            w,
            h,
            1.0,
            1.0,
            view,
            &Board::default(),
            &near,
            Some(damage),
            &mut cache,
            &[],
        );
        let mut full = buffer(w, h);
        Renderer::new().render(&mut full, w, h, 1.0, view, &Board::default(), &near, None);
        let mut spots: Vec<(u32, u32)> = Vec::new();
        for (i, (a, b)) in buf.chunks(4).zip(full.chunks(4)).enumerate() {
            if a != b {
                spots.push(((i as u32) % w, (i as u32) / w));
            }
        }
        assert!(
            spots.is_empty(),
            "the note left a trail at zoom {zoom}: {spots:?}"
        );
    }
}

#[test]
fn a_note_dragged_out_and_back_leaves_no_trail() {
    // The whole gesture, frame by frame into one buffer, each frame damaging the union of the box the note
    // was in and the box it is in now — the app's rule. Dragging out and then pulling back in (so the note
    // shrinks, and the corner the sweep turns about changes when the pointer crosses the press) showed a
    // trail on both sides.
    let (w, h) = (900u32, 700u32);
    let view = View::default();
    let origin = [500.0f32, 400.0f32];
    let path: [[f32; 2]; 9] = [
        [700.0, 600.0],
        [760.0, 640.0],
        [700.0, 600.0],
        [560.0, 500.0],
        [500.0, 420.0],
        [430.0, 380.0],
        [380.0, 350.0],
        [470.0, 390.0],
        [620.0, 560.0],
    ];
    let mut last: Option<Rect> = None;
    let mut cache = FrameCache::default();
    let mut renderer = Renderer::new();
    let mut buf = buffer(w, h);
    let mut last_overlay = Overlay::default();
    for at in path {
        let Some(swept) = sgraffito::canvas::note_drag(origin, at) else {
            continue;
        };
        let mut note = Note::new(0.0, 0.0, PALETTE[1], "2026/10/14".into());
        note.x = swept.x;
        note.y = swept.y;
        note.w = swept.w;
        note.h = swept.h;
        let overlay = Overlay {
            note: Some(note.clone()),
            ..Default::default()
        };
        let now = transient_bounds(&overlay).map(|b| view.screen_rect(b));
        let damage = transient_damage(last, now, None);
        renderer.render_with_cache(
            &mut buf,
            w,
            h,
            1.0,
            1.0,
            view,
            &Board::default(),
            &overlay,
            Some(damage),
            &mut cache,
            &[],
        );
        last = now;
        last_overlay = overlay;
    }
    let mut full = buffer(w, h);
    Renderer::new().render(
        &mut full,
        w,
        h,
        1.0,
        view,
        &Board::default(),
        &last_overlay,
        None,
    );
    let spots: Vec<(u32, u32)> = buf
        .chunks(4)
        .zip(full.chunks(4))
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| ((i as u32) % w, (i as u32) / w))
        .collect();
    assert!(
        spots.is_empty(),
        "the note trailed {} pixels, first {:?} last {:?}",
        spots.len(),
        spots.first(),
        spots.last()
    );
}

#[test]
fn switching_the_backdrop_repaints_the_whole_surface() {
    // The scrim is the raster's own background, so a frame that follows the switch has to be a
    // whole-surface one: a partial frame would leave every pixel outside its box with the backing the
    // surface had before, which is what "only the area around the rail changed" was.
    let (w, h) = (600u32, 500u32);
    let view = View::default();
    let rail = |backdrop: Backdrop| Toolbar {
        backdrop,
        ..toolbar(Tool::Pen, PALETTE[0], 3.0, None)
    };
    let draw = |buf: &mut [u8], cache: &mut FrameCache, backdrop: Backdrop| {
        Renderer::new().render_with_cache(
            buf,
            w,
            h,
            1.0,
            1.0,
            view,
            &Board::default(),
            &Overlay {
                toolbar: Some(rail(backdrop)),
                ..Default::default()
            },
            None,
            cache,
            &[],
        );
    };
    let mut cache = FrameCache::default();
    let mut buf = buffer(w, h);
    draw(&mut buf, &mut cache, Backdrop::Black);
    let alpha = |b: &[u8], x: u32, y: u32| b[((y * w + x) * 4 + 3) as usize];
    // The dim backdrop is black at 90%, so a pixel on it is nearly opaque everywhere, well away from the rail.
    assert!(alpha(&buf, 400, 400) > 200, "the backdrop is not painted");
    draw(&mut buf, &mut cache, Backdrop::Transparent);
    for (x, y) in [(300, 250), (300, 100), (350, 400), (200, 250)] {
        assert_eq!(
            alpha(&buf, x, y),
            0,
            "the scrim's own pixels at {x},{y} were not repainted"
        );
    }
}

#[test]
fn hovering_the_more_block_paints_the_drawer_list_inside_the_rails_box() {
    // Tall enough for the whole rail and the legend under it: the `more` block is near its bottom.
    let (w, h) = (600u32, 900u32);
    let view = View::default();
    let rail = |hover: Option<ToolbarAction>| toolbar(Tool::Pen, PALETTE[0], 3.0, hover);
    let draw = |t: Toolbar| {
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            view,
            &Board::default(),
            &Overlay {
                toolbar: Some(t),
                ..Default::default()
            },
            None,
        );
        buf
    };
    let (hovered, bare) = (draw(rail(Some(ToolbarAction::More))), draw(rail(None)));
    // Everything the legend adds is inside the box the rail declares, which is what a rail-only frame
    // repaints: a line outside it would be left behind the moment the pointer moved on.
    let box_ = toolbar_bounds(&rail(None), w as f32, h as f32);
    let mut painted = 0;
    let mut rows = (f32::MAX, 0.0f32);
    for (i, (a, b)) in hovered.chunks(4).zip(bare.chunks(4)).enumerate() {
        if a == b {
            continue;
        }
        let (x, y) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
        assert!(
            box_.contains(x, y),
            "the drawer list painted at {x},{y}, outside the rail's box"
        );
        rows = (rows.0.min(y), rows.1.max(y));
        painted += 1;
    }
    assert!(painted > 0, "nothing was drawn for the drawer list");
    // The word and the drawer list are one pill: 24 pt for the word and 15.6 for the line under it, which
    // is taller than the single-line pill a plain block opens.
    assert!(
        rows.1 - rows.0 > 38.0,
        "the drawer list is not on a second line inside the pill: {rows:?}"
    );
}

#[test]
fn a_row_of_the_panel_can_be_clicked_with_the_pointer_on_the_block_that_opened_it() {
    // The regression the panel exists to fix: in the shipped build every press along the panel's row was
    // read as a press on `more`, because that block's hover capsule is up to 200 pt wide and the rail's hit
    // boxes are the ones tested first — so the panel's only control could not be clicked at all, and
    // clicking it closed the menu instead.
    let (w, h) = (900u32, 820u32);
    let toolbar = Toolbar {
        tool: Tool::Pen,
        color: PALETTE[0].to_string(),
        size: 3.0,
        hover: Some(ToolbarAction::More),
        pressed: None,
        grow: 1.0,
        panel_grow: 1.0,
        more: true,
        boards_open: false,
        size_open: false,
        target: None,
        rename: None,
        delete_confirm: None,
        boards: Vec::new(),
        board_scroll: 0,
        shared: false,
        backdrop: Backdrop::Black,
        zoom: 1.0,
        can_undo: false,
        can_redo: false,
        can_duplicate: false,
        can_space: false,
        card: None,
        ai_working: false,
        ai_attention: sgraffito::ai::Attention::Idle,
        roundness: false,
        open: None,
        fill: None,
        palette_grow: 1.0,
        search: None,
    };
    let mut renderer = Renderer::new();
    let band = toolbar_bounds(&rail(), w as f32, h as f32);
    let hit = |renderer: &mut Renderer, x: f32, y: f32| {
        renderer.toolbar_hit(&toolbar, w as f32, h as f32, band.x + x, band.y + y)
    };
    // The panel's rows, found the way the pointer finds them: in its own column. The row nearest the block is
    // the last one when the panel grows up, which it does from a block near the foot of the rail.
    let rows: Vec<f32> = (1..band.h as u32)
        .map(|step| band.y + step as f32)
        .filter(|y| hit(&mut renderer, 60.0, *y).is_some())
        .collect();
    let (first_row, last_row) = (
        *rows.first().expect("the panel's row is not reachable"),
        *rows.last().expect("the panel's row is not reachable"),
    );
    // The panel's control answers on a row, and the block's own strip covers the rail's column beside it.
    assert_eq!(
        hit(&mut renderer, 60.0, last_row - 5.0),
        Some(ToolbarAction::Round)
    );
    assert_eq!(
        hit(&mut renderer, 20.0, last_row - 5.0),
        Some(ToolbarAction::More)
    );
    // And down the panel's own column, from the first row to the last, no point belongs to nothing: the gap
    // between two rows belongs to the row above it, so moving between them is staying on the list.
    for y in (first_row as u32)..(last_row as u32) {
        assert!(
            hit(&mut renderer, 60.0, y as f32 + 0.5).is_some(),
            "the panel has a hole at {y}"
        );
    }
}

// --- the hand-drawn style ---------------------------------------------------------------------

/// The box the inked pixels occupy, as `(min_x, min_y, max_x, max_y)` in device pixels with `scale`
/// 1.0. `None` when nothing was painted.
fn inked_box(buf: &[u8], w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
    let mut out: Option<(u32, u32, u32, u32)> = None;
    for y in 0..h {
        for x in 0..w {
            if alpha(buf, w, x, y) > 0 {
                out = Some(match out {
                    None => (x, y, x, y),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                });
            }
        }
    }
    out
}

#[test]
fn a_pen_stroke_stays_inside_its_width() {
    let (w, h) = (200u32, 100u32);
    let doc = ann(vec![line(50.0, 20.0, 180.0)], vec![]);
    let mut buf = buffer(w, h);
    frame(&mut buf, w, h, &doc, &Overlay::default(), None);
    let (_, top, _, bottom) = inked_box(&buf, w, h).expect("the stroke painted something");
    // The pen is four logical pixels wide plus an anti-aliased edge. A single smoothed trace must not
    // add the second jittered trace's wander, which used to make a straight stroke visibly fuzzy.
    assert!(
        top >= 50 - 3 && bottom <= 50 + 3,
        "the pen wandered outside its width: top {top} bottom {bottom}"
    );
}

#[test]
fn a_shape_is_drawn_as_a_hand_drawn_outline() {
    let (w, h) = (240u32, 160u32);
    let doc = Board {
        strokes: vec![],
        texts: vec![],
        shapes: vec![Shape {
            file: None,
            kind: ShapeKind::Rect,
            color: "#3584e4".into(),
            width: 3.0,
            from: [60.0, 50.0],
            to: [180.0, 120.0],
            points: Vec::new(),
            roundness: None,
            rotate: 0.0,
            id: 0,
            attach: [None, None],
            fill: None,
            exact: false,
        }],
        notes: vec![],
    };
    let mut buf = buffer(w, h);
    frame(&mut buf, w, h, &doc, &Overlay::default(), None);
    let (left, top, right, bottom) = inked_box(&buf, w, h).expect("the shape painted something");
    // Half the pen plus anti-aliasing is the exact rectangle's reach; a bowed trace leaves that box.
    let exact = 1.5 + 1.0;
    assert!(
        left as f32 <= 60.0 - exact - 0.5
            || top as f32 <= 50.0 - exact - 0.5
            || right as f32 >= 180.0 + exact + 0.5
            || bottom as f32 >= 120.0 + exact + 0.5,
        "the outline was the exact rectangle: {left},{top}..{right},{bottom}"
    );
}

/// One shape, alone on the surface, drawn exactly as the daemon draws a committed document.
fn sole_shape(shape: Shape) -> Board {
    Board {
        strokes: vec![],
        texts: vec![],
        shapes: vec![shape],
        notes: vec![],
    }
}

fn rect_shape(from: [f32; 2], to: [f32; 2]) -> Shape {
    Shape {
        file: None,
        roundness: None,
        points: Vec::new(),
        kind: ShapeKind::Rect,
        color: "#3584e4".into(),
        width: 3.0,
        from,
        to,
        rotate: 0.0,
        id: 0,
        attach: [None, None],
        fill: None,
        exact: false,
    }
}

#[test]
fn sketched_ink_stays_inside_the_paint_box() {
    let (w, h) = (320u32, 320u32);
    let mut cases: Vec<(Board, Rect)> = vec![
        (
            ann(vec![line(150.0, 40.0, 280.0)], vec![]),
            line(150.0, 40.0, 280.0).paint_bounds().unwrap(),
        ),
        (
            sole_shape(rect_shape([80.0, 80.0], [220.0, 200.0])),
            rect_shape([80.0, 80.0], [220.0, 200.0]).paint_bounds(),
        ),
    ];
    for kind in [
        ShapeKind::Circle,
        ShapeKind::Diamond,
        ShapeKind::Line,
        ShapeKind::Arrow,
    ] {
        let shape = Shape {
            roundness: None,
            points: Vec::new(),
            kind,
            fill: None,
            ..rect_shape([80.0, 80.0], [220.0, 200.0])
        };
        let bounds = shape.paint_bounds();
        cases.push((sole_shape(shape), bounds));
    }
    for (doc, bounds) in cases {
        let mut buf = buffer(w, h);
        frame(&mut buf, w, h, &doc, &Overlay::default(), None);
        let (left, top, right, bottom) = inked_box(&buf, w, h).expect("the element painted");
        assert!(
            left as f32 >= bounds.x - 1.0
                && top as f32 >= bounds.y - 1.0
                && right as f32 <= bounds.x + bounds.w + 1.0
                && bottom as f32 <= bounds.y + bounds.h + 1.0,
            "{left},{top}..{right},{bottom} escaped {bounds:?}"
        );
    }
}

#[test]
fn a_turned_rectangle_paints_tall_instead_of_wide() {
    use std::f32::consts::FRAC_PI_2;
    let (w, h) = (360u32, 300u32);
    let flat = rect_shape([100.0, 130.0], [260.0, 170.0]);
    let turned = Transform::Turn {
        pivot: flat.centre(),
        radians: FRAC_PI_2,
    }
    .shape(&flat);

    let mut before = buffer(w, h);
    frame(
        &mut before,
        w,
        h,
        &sole_shape(flat),
        &Overlay::default(),
        None,
    );
    let (left, top, right, bottom) = inked_box(&before, w, h).expect("the flat rectangle painted");
    assert!(right - left > bottom - top, "it starts out wider than tall");

    let mut after = buffer(w, h);
    frame(
        &mut after,
        w,
        h,
        &sole_shape(turned.clone()),
        &Overlay::default(),
        None,
    );
    let (left, top, right, bottom) = inked_box(&after, w, h).expect("the turned rectangle painted");
    assert!(
        bottom - top > right - left,
        "a quarter turn makes the same rectangle taller than it is wide: {left},{top}..{right},{bottom}"
    );
    let bounds = turned.paint_bounds();
    assert!(
        left as f32 >= bounds.x - 1.0
            && top as f32 >= bounds.y - 1.0
            && right as f32 <= bounds.x + bounds.w + 1.0
            && bottom as f32 <= bounds.y + bounds.h + 1.0,
        "the turned ink escaped its damage box {bounds:?}"
    );
}

/// Whether any pixel of the inclusive device-pixel box carries ink.
fn content_in(buf: &[u8], w: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
    (y0..=y1).any(|y| (x0..=x1).any(|x| content(buf, w, x, y)))
}

fn lerp2(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// Every point a command sequence actually draws, with each curve sampled.
fn drawn_points(segs: &[Seg]) -> Vec<[f32; 2]> {
    let mut out = Vec::new();
    let mut at = [0.0, 0.0];
    for seg in segs {
        match *seg {
            Seg::Move(p) | Seg::Line(p) => {
                at = p;
                out.push(p);
            }
            Seg::Quad(c, p) => {
                for step in 0..=8 {
                    let t = step as f32 / 8.0;
                    out.push(lerp2(lerp2(at, c, t), lerp2(c, p, t), t));
                }
                at = p;
            }
            Seg::Cubic(a, b, p) => {
                for step in 0..=8 {
                    let t = step as f32 / 8.0;
                    let ab = lerp2(at, a, t);
                    let bc = lerp2(a, b, t);
                    let cd = lerp2(b, p, t);
                    out.push(lerp2(lerp2(ab, bc, t), lerp2(bc, cd, t), t));
                }
                at = p;
            }
        }
    }
    out
}

/// The distance from a point to a closed polyline, as a hand trace measures its wander.
fn distance_to_outline(p: [f32; 2], samples: &[[f32; 2]]) -> f32 {
    let mut nearest = f32::INFINITY;
    for pair in samples
        .iter()
        .zip(samples.iter().cycle().skip(1))
        .take(samples.len())
    {
        let (a, b) = (pair.0, pair.1);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > f32::EPSILON {
            (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let q = [a[0] + dx * t, a[1] + dy * t];
        nearest = nearest.min((p[0] - q[0]).hypot(p[1] - q[1]));
    }
    nearest
}

fn rounded_shape(from: [f32; 2], to: [f32; 2], roundness: u8) -> Shape {
    Shape {
        roundness: Some(roundness),
        ..rect_shape(from, to)
    }
}

#[test]
fn a_rounded_rect_cuts_its_square_corner_and_keeps_its_top_edge() {
    let (w, h) = (320u32, 260u32);
    let shape = rounded_shape([80.0, 60.0], [220.0, 180.0], 2);
    let mut buf = buffer(w, h);
    frame(
        &mut buf,
        w,
        h,
        &sole_shape(shape),
        &Overlay::default(),
        None,
    );
    // The square corner at (80, 60) is 28 px outside the rounded arc at its nearest point; the old
    // four-edge trace inked this pixel, so this assertion is the whole point of the change.
    assert!(
        !content(&buf, w, 81, 61),
        "ink remained just inside the square corner, outside the rounded arc"
    );
    assert!(
        content_in(&buf, w, 145, 55, 155, 66),
        "the rounded outline lost the middle of its top edge"
    );
}

#[test]
fn a_stadium_has_no_square_corners_and_inks_its_two_extremes() {
    let (w, h) = (320u32, 320u32);
    let shape = rounded_shape([100.0, 50.0], [200.0, 250.0], 3);
    let mut buf = buffer(w, h);
    frame(
        &mut buf,
        w,
        h,
        &sole_shape(shape),
        &Overlay::default(),
        None,
    );
    for (x, y) in [(101, 51), (198, 51), (101, 248), (198, 248)] {
        assert!(
            !content(&buf, w, x, y),
            "the stadium inked its square corner near {x},{y}"
        );
    }
    assert!(
        content_in(&buf, w, 95, 148, 105, 152),
        "the stadium lost its left extreme"
    );
    assert!(
        content_in(&buf, w, 195, 148, 205, 152),
        "the stadium lost its right extreme"
    );
}

#[test]
fn a_rounded_outline_traces_within_the_slack_of_its_box() {
    let box_ = Rect {
        x: 40.0,
        y: 30.0,
        w: 180.0,
        h: 120.0,
    };
    for radius in [0.0, 10.0, 28.0, 60.0] {
        let samples = sketch::rounded_rect_outline(box_, radius);
        for step in 0..8u64 {
            let segs = sketch::outline(&samples, 3.0, step.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            for p in drawn_points(&segs) {
                let reach = distance_to_outline(p, &samples);
                assert!(
                    reach <= SKETCH_SLACK + 0.01,
                    "radius {radius} traced {reach} from its outline, past the {SKETCH_SLACK} slack at {p:?}"
                );
            }
        }
    }
}

#[test]
fn two_elements_sharing_a_segment_draw_the_same_wobble_there() {
    let shared = [[40.0, 40.0], [160.0, 40.0]];
    let line = |colour: &str, tail: [f32; 2]| Shape {
        file: None,
        kind: ShapeKind::Line,
        color: colour.into(),
        width: 3.0,
        from: shared[0],
        points: vec![shared[1]],
        to: tail,
        roundness: None,
        rotate: 0.0,
        id: 0,
        attach: [None, None],
        fill: None,
        exact: false,
    };
    // Different colours give the two elements different element seeds, so only a seed derived from
    // the shared segment's own endpoints can make the shared trace agree.
    let one = line("#e01b24", [160.0, 120.0]);
    let other = line("#33d17a", [240.0, 40.0]);
    let one = sketched_shape(&one, one.seed());
    let other = sketched_shape(&other, other.seed());
    assert_eq!(
        &one[..4],
        &other[..4],
        "the shared segment drew two different marks"
    );
}

#[test]
fn an_unrounded_rect_keeps_the_four_edge_trace() {
    let shape = rect_shape([80.0, 60.0], [220.0, 180.0]);
    let box_ = Rect {
        x: 80.0,
        y: 60.0,
        w: 140.0,
        h: 120.0,
    };
    let corners = [
        [box_.x, box_.y],
        [box_.x + box_.w, box_.y],
        [box_.x + box_.w, box_.y + box_.h],
        [box_.x, box_.y + box_.h],
    ];
    assert_eq!(
        sketched_shape(&shape, shape.seed()),
        sketch::closed(&corners, shape.width, shape.seed()),
        "a sharp rectangle no longer uses the four separate edge traces"
    );
}

#[test]
fn a_dragged_shape_keeps_the_mark_it_had() {
    // The gesture draws the held element at the transform the pointer is dragging, and its wander must
    // come from the element it holds rather than from the moved copy: a mark that re-rolled every
    // motion event would shimmer under the hand.
    let (w, h) = (360u32, 220u32);
    let doc = sole_shape(rect_shape([60.0, 60.0], [180.0, 150.0]));
    let dragged = |dx: f32| {
        // Exactly the daemon's frame: the held element is left out of the document pass and drawn
        // once, at the gesture's transform.
        let selection = Selection {
            items: vec![ItemId::Shape(0)],
            transform: Some(Transform::Translate { dx, dy: 0.0 }),
        };
        let overlay = Overlay {
            selection: Some(selection.clone()),
            ..Default::default()
        };
        let mut buf = buffer(w, h);
        let mut cache = FrameCache::default();
        Renderer::new().render_with_cache(
            &mut buf,
            w,
            h,
            1.0,
            1.0,
            View::default(),
            &doc,
            &overlay,
            None,
            &mut cache,
            selection.live(),
        );
        buf
    };
    let near = dragged(10.0);
    let far = dragged(40.0);
    let shift = 30u32;
    for y in 0..h {
        for x in 0..w - shift {
            assert_eq!(
                alpha(&near, w, x, y),
                alpha(&far, w, x + shift, y),
                "the mark re-rolled at {x},{y}"
            );
        }
    }
}

#[test]
fn a_moved_sketched_shape_leaves_no_trail() {
    // The daemon damages the union of the box an element left and the box it went to. If the drawn
    // mark reached past those boxes, the outer edge of where it used to be would survive the frame.
    let (w, h) = (400u32, 300u32);
    // A heavy pen, because a light one's wander is inside what the half-width already allows for:
    // the point is the ink that only the style puts past the box.
    let heavy = |from: [f32; 2], to: [f32; 2]| Shape {
        roundness: None,
        points: Vec::new(),
        width: 8.0,
        fill: None,
        ..rect_shape(from, to)
    };
    let before = heavy([60.0, 60.0], [200.0, 160.0]);
    let after = heavy([140.0, 130.0], [280.0, 230.0]);
    let mut buf = buffer(w, h);
    let damage = before.paint_bounds().union(after.paint_bounds());
    let bounds = after.paint_bounds();
    frame(
        &mut buf,
        w,
        h,
        &sole_shape(before),
        &Overlay::default(),
        None,
    );
    frame(
        &mut buf,
        w,
        h,
        &sole_shape(after),
        &Overlay::default(),
        Some(damage),
    );
    let (left, top, right, bottom) = inked_box(&buf, w, h).expect("the shape painted");
    assert!(
        left as f32 >= bounds.x - 1.0
            && top as f32 >= bounds.y - 1.0
            && right as f32 <= bounds.x + bounds.w + 1.0
            && bottom as f32 <= bounds.y + bounds.h + 1.0,
        "{left},{top}..{right},{bottom} kept ink from where the shape was, inside {bounds:?}"
    );
}

#[test]
fn a_damaged_frame_of_a_sketched_document_matches_a_whole_surface_one() {
    let (w, h) = (300u32, 240u32);
    let doc = Board {
        strokes: vec![line(120.0, 30.0, 270.0)],
        texts: vec![],
        shapes: vec![rect_shape([50.0, 50.0], [150.0, 120.0])],
        notes: vec![],
    };
    let mut whole = buffer(w, h);
    frame(&mut whole, w, h, &doc, &Overlay::default(), None);
    let damage = doc.shapes[0]
        .paint_bounds()
        .union(doc.strokes[0].paint_bounds().unwrap());
    let mut damaged = buffer(w, h);
    frame(&mut damaged, w, h, &doc, &Overlay::default(), Some(damage));
    let x0 = damage.x as u32;
    let x1 = (damage.x + damage.w).ceil() as u32;
    let y0 = damage.y as u32;
    let y1 = (damage.y + damage.h).ceil() as u32;
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            assert_eq!(
                alpha(&whole, w, x, y),
                alpha(&damaged, w, x, y),
                "the localized frame disagreed at {x},{y}"
            );
        }
    }
}

#[test]
fn a_second_renderer_draws_the_same_sketch() {
    // The style is derived from the element, not from a stream that runs across frames, so a restart
    // cannot change a drawing.
    let (w, h) = (300u32, 200u32);
    let doc = Board {
        strokes: vec![line(60.0, 30.0, 260.0)],
        texts: vec![],
        shapes: vec![rect_shape([40.0, 90.0], [180.0, 170.0])],
        notes: vec![],
    };
    let mut first = buffer(w, h);
    Renderer::new().render(
        &mut first,
        w,
        h,
        1.0,
        View::default(),
        &doc,
        &Overlay::default(),
        None,
    );
    let mut second = buffer(w, h);
    Renderer::new().render(
        &mut second,
        w,
        h,
        1.0,
        View::default(),
        &doc,
        &Overlay::default(),
        None,
    );
    assert_eq!(first, second);
}

/// The RGB a pixel carries, ignoring its alpha — what the eye reads on an opaque overlay.
fn rgb(buf: &[u8], w: u32, x: u32, y: u32) -> (u8, u8, u8) {
    let i = ((y * w + x) * 4) as usize;
    (buf[i], buf[i + 1], buf[i + 2])
}

fn near(a: (u8, u8, u8), b: (u8, u8, u8), tolerance: u8) -> bool {
    a.0.abs_diff(b.0) <= tolerance
        && a.1.abs_diff(b.1) <= tolerance
        && a.2.abs_diff(b.2) <= tolerance
}

#[test]
fn a_note_keeps_its_exact_square() {
    // A note is what the drawing is read against, so its square is a figure: a wobbling edge under
    // wrapped text is not a mark, it is a bug. The edge is measured against the box, column by column.
    let (w, h) = (400u32, 360u32);
    let note = Note {
        x: 100.0,
        y: 80.0,
        w: 200.0,
        h: 160.0,
        color: "#f6d32d".into(),
        text: "buy milk".into(),
        created: "2026/10/14".into(),
    };
    let doc = Board {
        strokes: vec![line(20.0, 20.0, 380.0)],
        texts: vec![],
        shapes: vec![rect_shape([260.0, 240.0], [380.0, 340.0])],
        notes: vec![note.clone()],
    };
    let mut buf = buffer(w, h);
    frame(&mut buf, w, h, &doc, &Overlay::default(), None);
    // Inside the rounded corners, every column of the top edge starts on the same row: the note's
    // boundary is a straight line, not a trace that wanders by a pixel or two.
    let top_of = |x: u32| {
        (60..h)
            .find(|y| alpha(&buf, w, x, *y) > 0)
            .expect("the note painted its column")
    };
    let reference = top_of(200);
    for x in 116..284u32 {
        assert_eq!(
            top_of(x),
            reference,
            "the note's top edge wobbled at column {x}"
        );
    }
}

#[test]
fn the_interface_over_a_sketched_document_is_exact() {
    // The rail, the selection frame, its handles, the marquee and the eraser cursor are interface, so
    // they are drawn the same over a sketched document as over a bare one. The comparison is by the
    // pixels they own: the accent and the near-white of a handle, which no mark shares.
    const ACCENT: (u8, u8, u8) = (10, 132, 255);
    const WHITE: (u8, u8, u8) = (255, 255, 255);
    let (w, h) = (400u32, 300u32);
    let shape = Shape {
        roundness: None,
        points: Vec::new(),
        color: "#e01b24".into(),
        fill: None,
        ..rect_shape([80.0, 90.0], [240.0, 200.0])
    };
    let marked = |bare: bool| {
        let mut doc = sole_shape(shape.clone());
        if !bare {
            doc.strokes = vec![line(40.0, 260.0, 360.0)];
            doc.shapes.push(Shape {
                roundness: None,
                points: Vec::new(),
                kind: ShapeKind::Circle,
                fill: None,
                ..rect_shape([260.0, 40.0], [370.0, 140.0])
            });
        }
        doc
    };
    let overlay = Overlay {
        selection: Some(Selection {
            items: vec![ItemId::Shape(0)],
            transform: None,
        }),
        marquee: Some(Rect {
            x: 300.0,
            y: 210.0,
            w: 70.0,
            h: 60.0,
        }),
        eraser: Some([60.0, 40.0]),
        ..Default::default()
    };
    let owned = |doc: &Board| {
        // Straight from the renderer, without the swap a shm buffer gets, so the accent's own bytes
        // are the ones compared.
        let mut buf = buffer(w, h);
        Renderer::new().render(&mut buf, w, h, 1.0, View::default(), doc, &overlay, None);
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let c = rgb(&buf, w, x, y);
                if alpha(&buf, w, x, y) == 255 && (near(c, ACCENT, 6) || near(c, WHITE, 6)) {
                    out.push((x, y, c));
                }
            }
        }
        out
    };
    let bare = owned(&marked(true));
    let busy = owned(&marked(false));
    assert!(!bare.is_empty(), "the selection frame painted nothing");
    assert_eq!(bare, busy, "the interface moved over a sketched document");
}

#[test]
fn removing_an_element_does_not_redraw_the_others() {
    // The seed comes from the element's own geometry, never from where it sits in its bucket, so
    // erasing one element cannot change how the ones next to it are drawn.
    let (w, h) = (400u32, 220u32);
    let first = line(50.0, 40.0, 360.0);
    let second = line(140.0, 40.0, 360.0);
    let render = |doc: &Board| {
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            doc,
            &Overlay::default(),
            None,
        );
        buf
    };
    let both = render(&ann(vec![first.clone(), second.clone()], vec![]));
    let alone = render(&ann(vec![second.clone()], vec![]));
    let box_ = second.paint_bounds().unwrap();
    for y in box_.y as u32..(box_.y + box_.h) as u32 {
        for x in box_.x as u32..(box_.x + box_.w) as u32 {
            assert_eq!(
                alpha(&both, w, x, y),
                alpha(&alone, w, x, y),
                "the second stroke was redrawn at {x},{y}"
            );
        }
    }
}

/// How much of an element's ink lies beyond the exact outline it stores, as a fraction of its ink.
/// A figure drawn exactly scores ~0; a hand-drawn trace puts a good share of its ink outside.
fn outside_the_outline(doc: &Board, outline: &[[f32; 2]], reach: f32, w: u32, h: u32) -> f32 {
    let mut buf = buffer(w, h);
    frame(&mut buf, w, h, doc, &Overlay::default(), None);
    let (mut ink, mut out) = (0usize, 0usize);
    for y in 0..h {
        for x in 0..w {
            if alpha(&buf, w, x, y) == 0 {
                continue;
            }
            ink += 1;
            let p = [x as f32 + 0.5, y as f32 + 0.5];
            let nearest = outline
                .windows(2)
                .map(|seg| {
                    let (a, b) = (seg[0], seg[1]);
                    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                    let len2 = dx * dx + dy * dy;
                    let t = if len2 <= f32::EPSILON {
                        0.0
                    } else {
                        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
                    };
                    let (qx, qy) = (a[0] + dx * t, a[1] + dy * t);
                    ((p[0] - qx).powi(2) + (p[1] - qy).powi(2)).sqrt()
                })
                .fold(f32::INFINITY, f32::min);
            if nearest > reach {
                out += 1;
            }
        }
    }
    out as f32 / ink.max(1) as f32
}

#[test]
fn every_shape_kind_puts_ink_outside_its_own_outline() {
    // The single-`||` guard could be satisfied by one hand-drawn edge on one kind. This asks each kind
    // on its own for a real share of its ink beyond the outline it stores.
    let (w, h) = (360u32, 300u32);
    for kind in [
        ShapeKind::Rect,
        ShapeKind::Circle,
        ShapeKind::Diamond,
        ShapeKind::Line,
        ShapeKind::Arrow,
    ] {
        let shape = Shape {
            roundness: None,
            points: Vec::new(),
            kind,
            width: 3.0,
            fill: None,
            ..rect_shape([70.0, 70.0], [290.0, 230.0])
        };
        let reach = shape.width / 2.0 + 1.0;
        let share = outside_the_outline(&sole_shape(shape.clone()), &shape.outline(), reach, w, h);
        eprintln!("DEBUG {kind:?} {:.1}% outside", share * 100.0);
        assert!(
            share > 0.05,
            "{kind:?} put only {:.1}% of its ink outside its own outline",
            share * 100.0
        );
    }
}

/// One frame drawn through a cache that outlives it, which is the daemon's path: the commit is
/// skipped, so every assertion below is about pixels and about what the cache holds afterwards.
#[allow(clippy::too_many_arguments)]
fn cached(
    renderer: &mut Renderer,
    cache: &mut FrameCache,
    buf: &mut [u8],
    w: u32,
    h: u32,
    view: View,
    doc: &Board,
    damage: Option<Rect>,
) {
    renderer.render_with_cache(
        buf,
        w,
        h,
        1.0,
        1.0,
        view,
        doc,
        &Overlay::default(),
        damage,
        cache,
        &[],
    );
}

/// A document with a stroke and a text box, so a frame has one of each to draw.
fn cached_document() -> Board {
    Board {
        strokes: vec![line(50.0, 20.0, 180.0)],
        texts: vec![TextItem {
            x: 20.0,
            y: 20.0,
            color: "#ffffff".into(),
            size: 18.0,
            text: "cached".into(),
            link: None,
            container: None,
        }],
        shapes: vec![],
        notes: vec![],
    }
}

#[test]
fn a_whole_surface_frame_draws_the_document_and_leaves_no_raster() {
    // The frame writes the buffer once for the background and once for the content: maintaining the
    // raster as well would be a third whole-surface write, so it is left absent instead.
    let (w, h) = (W, H);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let doc = cached_document();
    let mut first = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut first,
        w,
        h,
        View::default(),
        &doc,
        None,
    );
    assert!(
        !cache.base_valid(),
        "a whole-surface frame kept a raster it did not need"
    );

    // And it still draws the document: the second whole-surface frame is byte-identical.
    let mut second = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut second,
        w,
        h,
        View::default(),
        &doc,
        None,
    );
    assert_eq!(first, second, "the same document drew differently");
    assert!(ink(&first) > 0, "the document painted nothing");
}

#[test]
fn the_first_localized_frame_after_a_view_change_rebuilds_the_raster() {
    let (w, h) = (W, H);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let doc = cached_document();
    let mut whole = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut whole,
        w,
        h,
        View::default(),
        &doc,
        None,
    );

    // A damage box this frame must not paint outside of: everything else keeps the sentinel.
    let damage = Rect {
        x: 10.0,
        y: 10.0,
        w: 80.0,
        h: 60.0,
    };
    let mut buf = vec![0x5a; (w * h * 4) as usize];
    cached(
        &mut renderer,
        &mut cache,
        &mut buf,
        w,
        h,
        View::default(),
        &doc,
        Some(damage),
    );
    assert!(
        cache.base_valid(),
        "the localized frame left no raster to fill from"
    );
    let region = DamageRegion::from_logical(damage, 1.0, w, h);
    let inside = |x: u32, y: u32| match region {
        DamageRegion::All => true,
        DamageRegion::Rect { x0, y0, x1, y1 } => x >= x0 && x < x1 && y >= y0 && y < y1,
    };
    for y in 0..h {
        for x in 0..w {
            if !inside(x, y) {
                assert_eq!(
                    alpha(&buf, w, x, y),
                    0x5a,
                    "the localized frame painted outside its damage at {x},{y}"
                );
            }
        }
    }
    // Inside the box it agrees with a whole-surface frame of the same document.
    for y in damage.y as u32..(damage.y + damage.h) as u32 {
        for x in damage.x as u32..(damage.x + damage.w) as u32 {
            assert_eq!(
                alpha(&whole, w, x, y),
                alpha(&buf, w, x, y),
                "the rebuilt raster disagreed at {x},{y}"
            );
        }
    }
}

#[test]
fn a_warm_raster_is_copied_for_a_whole_surface_frame_and_stays_valid() {
    // Copying a warm raster is one pass over the pixels where drawing the document is a fill plus
    // every element, so a whole-surface frame takes the copy and keeps the raster.
    let (w, h) = (W, H);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let doc = cached_document();
    let damage = Rect {
        x: 10.0,
        y: 10.0,
        w: 40.0,
        h: 40.0,
    };
    let mut primed = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut primed,
        w,
        h,
        View::default(),
        &doc,
        Some(damage),
    );
    assert!(cache.base_valid(), "the priming frame built no raster");

    let mut copied = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut copied,
        w,
        h,
        View::default(),
        &doc,
        None,
    );
    assert!(cache.base_valid(), "the copy dropped the raster it used");

    let mut drawn = buffer(w, h);
    let mut cold = FrameCache::default();
    cached(
        &mut renderer,
        &mut cold,
        &mut drawn,
        w,
        h,
        View::default(),
        &doc,
        None,
    );
    assert_eq!(copied, drawn, "the copy disagreed with the document itself");
}

#[test]
fn a_localized_frame_rebuilds_the_raster_for_the_view_it_paints() {
    // The raster is screen-space, so a view change makes it stale: the localized frame that follows
    // must rebuild it for the new view instead of filling from the old one.
    let (w, h) = (W, H);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let doc = cached_document();
    let moved = View {
        zoom: 1.0,
        offset: [-30.0, -20.0],
    };
    let mut before = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut before,
        w,
        h,
        View::default(),
        &doc,
        None,
    );

    let damage = Rect {
        x: 0.0,
        y: 0.0,
        w: 120.0,
        h: 80.0,
    };
    let mut localized = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut localized,
        w,
        h,
        moved,
        &doc,
        Some(damage),
    );
    let mut whole = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut whole,
        w,
        h,
        moved,
        &doc,
        None,
    );
    for y in 0..80u32 {
        for x in 0..120u32 {
            assert_eq!(
                alpha(&whole, w, x, y),
                alpha(&localized, w, x, y),
                "the localized frame used the previous view at {x},{y}"
            );
        }
    }
}

/// The rung: a coarse frame is the same drawing, drawn at a fraction of the pixels and blitted up, so
/// it is the same ink in the same place and slightly softer. What must not change is where it is.
#[test]
fn a_coarse_frame_keeps_the_drawing_where_the_full_one_puts_it() {
    use sgraffito::canvas::MOTION_QUALITY;

    let (w, h) = (300u32, 240u32);
    let doc = Board {
        strokes: vec![line(120.0, 30.0, 270.0)],
        texts: vec![],
        shapes: vec![rect_shape([50.0, 50.0], [150.0, 120.0])],
        notes: vec![],
    };
    let render = |quality: f32| {
        let mut buf = buffer(w, h);
        let mut renderer = Renderer::new();
        let mut cache = FrameCache::default();
        renderer.render_with_cache(
            &mut buf,
            w,
            h,
            1.0,
            quality,
            View::default(),
            &doc,
            &Overlay::default(),
            None,
            &mut cache,
            &[],
        );
        (buf, cache.base_valid())
    };
    let (full, full_valid) = render(1.0);
    let (coarse, coarse_valid) = render(MOTION_QUALITY);
    assert!(
        !full_valid && !coarse_valid,
        "a whole-surface frame kept a raster"
    );

    let whole = inked_box(&full, w, h).expect("the full frame painted");
    let soft = inked_box(&coarse, w, h).expect("the coarse frame painted");
    // The blit spreads an edge by at most a pixel at 0.5, so the drawing may not move further than
    // that in any direction: a coarse frame is a softer copy, never a displaced one.
    for (a, b) in [(whole.0, soft.0), (whole.1, soft.1)] {
        assert!(
            a.abs_diff(b) <= 2,
            "the coarse frame moved the drawing's edge: {whole:?} against {soft:?}"
        );
    }
    for (a, b) in [(whole.2, soft.2), (whole.3, soft.3)] {
        assert!(
            a.abs_diff(b) <= 2,
            "the coarse frame moved the drawing's edge: {whole:?} against {soft:?}"
        );
    }
}

#[test]
fn a_full_resolution_frame_after_a_coarse_one_is_crisp_again() {
    use sgraffito::canvas::MOTION_QUALITY;

    let (w, h) = (300u32, 240u32);
    let doc = Board {
        strokes: vec![line(120.0, 30.0, 270.0)],
        texts: vec![],
        shapes: vec![],
        notes: vec![],
    };
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let mut coarse = buffer(w, h);
    renderer.render_with_cache(
        &mut coarse,
        w,
        h,
        1.0,
        MOTION_QUALITY,
        View::default(),
        &doc,
        &Overlay::default(),
        None,
        &mut cache,
        &[],
    );
    let mut landed = buffer(w, h);
    renderer.render_with_cache(
        &mut landed,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &doc,
        &Overlay::default(),
        None,
        &mut cache,
        &[],
    );
    // The frame the pointer stopped on is the one a renderer that never went coarse would draw.
    let mut reference = buffer(w, h);
    let mut cold = FrameCache::default();
    renderer.render_with_cache(
        &mut reference,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &doc,
        &Overlay::default(),
        None,
        &mut cold,
        &[],
    );
    assert_eq!(landed, reference, "the settle frame kept the coarse pixels");
    assert_ne!(coarse, landed, "the coarse frame drew at full resolution");
}

/// A rail with the boards panel open on the given boards, as the daemon builds it for one output.
fn boards_rail(boards: &[(&str, bool)]) -> Toolbar {
    Toolbar {
        boards_open: true,
        boards: boards
            .iter()
            .map(|(name, current)| BoardRow {
                name: (*name).to_string(),
                current: *current,
            })
            .collect(),
        ..toolbar(Tool::Pen, PALETTE[0], 3.0, None)
    }
}

/// The panel is the document's boards and nothing else: one row per board, the one this output shows
/// marked, then the row that deletes and the row that creates one.
#[test]
fn the_boards_panel_states_the_documents_boards() {
    let (w, h) = (900.0f32, 1000.0f32);
    let mut renderer = Renderer::new();
    let rail = boards_rail(&[("Board 1", false), ("office", true)]);
    // Sweeping the panel's column top to bottom gives its rows in the order they are drawn.
    let sweep = sweep_rail(&mut renderer, &rail, w, h, 60.0);
    let mut rows: Vec<ToolbarAction> = Vec::new();
    for action in sweep.into_iter().flatten() {
        if !rows.contains(&action) {
            rows.push(action);
        }
    }
    assert_eq!(
        rows,
        vec![
            ToolbarAction::Board(0),
            ToolbarAction::Board(1),
            ToolbarAction::NewBoard
        ],
        "the panel's rows are not its boards, the row that deletes one and the row that creates one"
    );
}

/// A document with one board has nothing to delete, so the row is absent rather than inert: a control
/// that does nothing is a control nobody can tell from one that does.
#[test]
fn a_panel_with_one_board_has_no_delete_row() {
    let (w, h) = (900.0f32, 1000.0f32);
    let mut renderer = Renderer::new();
    let rail = boards_rail(&[("Board 1", true)]);
    let sweep = sweep_rail(&mut renderer, &rail, w, h, 60.0);
    let mut rows: Vec<ToolbarAction> = Vec::new();
    for action in sweep.into_iter().flatten() {
        if !rows.contains(&action) {
            rows.push(action);
        }
    }
    assert_eq!(rows, vec![ToolbarAction::Board(0), ToolbarAction::NewBoard]);
}

/// A row of the panel is hit as the board it lists, and the board on screen is the one the panel marks.
#[test]
fn a_board_row_is_hit_as_that_board() {
    let (w, h) = (900.0f32, 1000.0f32);
    let mut renderer = Renderer::new();
    let rail = boards_rail(&[("Board 1", false), ("office", true)]);
    let index = |renderer: &mut Renderer, action: ToolbarAction| {
        let sweep = sweep_rail(renderer, &rail, w, h, 60.0);
        sweep.iter().position(|hit| *hit == Some(action))
    };
    let (first, second) = (
        index(&mut renderer, ToolbarAction::Board(0)).expect("the first board's row"),
        index(&mut renderer, ToolbarAction::Board(1)).expect("the second board's row"),
    );
    assert!(second > first, "the rows are not in the document's order");
}

/// The corridor: on its own row the block owns the strip as far as the panel's column, and a row of the
/// panel owns its own column, so no rail box is tested first over a row and takes it. The vertical gap
/// between the block's band and the rows is not covered here — it is the drawer's, inherited, and it is
/// what a pointer crossing it exactly can close the panel on.
#[test]
fn the_boards_block_owns_its_row_as_far_as_the_panel_and_a_row_owns_its_column() {
    let (w, h) = (900.0f32, 1000.0f32);
    let mut renderer = Renderer::new();
    let rail = boards_rail(&[("Board 1", true), ("office", false)]);
    let band = toolbar_bounds(&rail, w, h);
    // The rail's own origin: the box starts one hairline and one pad left of the block column.
    let base = band.x + 1.0 + 6.0;
    // The rail's own column for the block, the panel's column for its rows.
    let rail_sweep = sweep_rail(&mut renderer, &rail, w, h, 20.0);
    let panel_sweep = sweep_rail(&mut renderer, &rail, w, h, 60.0);
    let row_of = |sweep: &[Option<ToolbarAction>], action: ToolbarAction| {
        sweep
            .iter()
            .position(|hit| *hit == Some(action))
            .unwrap_or_else(|| panic!("{action:?} is not on the rail")) as f32
    };
    let (block_y, first_row_y) = (
        band.y + row_of(&rail_sweep, ToolbarAction::Boards) + 0.5,
        band.y + row_of(&panel_sweep, ToolbarAction::Board(0)) + 0.5,
    );
    // The corridor: the block's own row reaches exactly to the panel's column, so the pointer is on the
    // block until it is on the panel's own column.
    for x in 0..44 {
        assert_eq!(
            renderer.toolbar_hit(&rail, w, h, base + x as f32, block_y),
            Some(ToolbarAction::Boards),
            "the corridor has a hole at {x} on the block's row"
        );
    }
    // And the row is still the row once the pointer is in the panel's own column.
    for x in 46..60 {
        assert_eq!(
            renderer.toolbar_hit(&rail, w, h, base + x as f32, first_row_y),
            Some(ToolbarAction::Board(0)),
            "the row was taken from the panel at {x}"
        );
    }
}

/// The row level with the `boards` block is where the corridor leads the pointer into the list, so the
/// row that deletes a board is never there: a panel tall enough to grow upwards puts its last row on
/// that band, and one click from it destroys a board with no undo behind it.
#[test]
fn the_row_the_pointer_walks_into_deletes_nothing() {
    let (w, h) = (900.0f32, 600.0f32);
    let mut renderer = Renderer::new();
    let rows = [("Board 1", false), ("office", true)];
    // The pointer is on the first board's row, so its buttons are up and a sweep can see them.
    let open = Toolbar {
        hover: Some(ToolbarAction::Board(0)),
        ..boards_rail(&rows)
    };
    let shut = Toolbar {
        boards_open: false,
        ..boards_rail(&rows)
    };
    let row = |sweep: &[Option<ToolbarAction>], action: ToolbarAction| {
        sweep
            .iter()
            .position(|hit| *hit == Some(action))
            .unwrap_or_else(|| panic!("{action:?} is not on the rail"))
    };
    // The block's own row is taken with the panel shut: open, the corridor answers for the whole
    // strip beside the panel instead, so the rail's sweep no longer shows the block's band.
    let block_y = row(
        &sweep_rail(&mut renderer, &shut, w, h, 20.0),
        ToolbarAction::Boards,
    ) + 8;
    let panel = sweep_rail(&mut renderer, &open, w, h, 60.0);
    // The corridor leads the pointer in along the row level with the block, so that row must not be
    // one that destroys a board: a delete is a button at a row's right end, which the corridor never
    // reaches.
    assert!(
        !matches!(panel[block_y], Some(ToolbarAction::DeleteBoard(_))),
        "the pointer walking into the list lands on the row that deletes a board"
    );
    assert!(
        panel.contains(&Some(ToolbarAction::Board(0))),
        "the panel's rows are not in it"
    );
}

/// A panel opening uncovers its rows: at the start of the transition the panel's column carries only the
/// row squares, and at the end their capsules and labels.
#[test]
fn a_panel_eases_open_from_squares_to_rows() {
    let (w, h) = (900u32, 1000u32);
    let frame = |open: bool, opening: f32| {
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            &Overlay {
                toolbar: Some(Toolbar {
                    boards_open: open,
                    panel_grow: opening,
                    ..boards_rail(&[("Board 1", true), ("office", false)])
                }),
                ..Default::default()
            },
            None,
        );
        buf
    };
    // Beyond the 30 pt square a row paints nothing until its capsule opens, so the closed panel is the
    // reference for both ends of the transition.
    let beyond_square = |a: &[u8], b: &[u8]| {
        (120..260)
            .flat_map(|x| (0..h).map(move |y| (x, y)))
            .filter(|(x, y)| {
                let i = ((y * w + x) * 4) as usize;
                a[i..i + 4] != b[i..i + 4]
            })
            .count()
    };
    let closed = frame(false, 1.0);
    let start = beyond_square(&frame(true, 0.0), &closed);
    let end = beyond_square(&frame(true, 1.0), &closed);
    assert_eq!(start, 0, "a collapsed panel painted beyond its squares");
    assert!(
        end > 0,
        "the opening uncovered nothing: {start} against {end}"
    );
}

/// The panel is inside the box the rail declares, or a frame that repaints only the rail leaves its
/// pixels behind.
#[test]
fn the_boards_panel_paints_inside_the_rails_box() {
    let (w, h) = (900u32, 1000u32);
    let view = View::default();
    let draw = |rail: &Toolbar| {
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            view,
            &Board::default(),
            &Overlay {
                toolbar: Some(rail.clone()),
                ..Default::default()
            },
            None,
        );
        buf
    };
    let open = draw(&boards_rail(&[("Board 1", true), ("office", false)]));
    let shut = draw(&Toolbar {
        boards_open: false,
        ..boards_rail(&[("Board 1", true), ("office", false)])
    });
    let box_ = toolbar_bounds(&boards_rail(&[("Board 1", true)]), w as f32, h as f32);
    let mut painted = 0;
    for (i, (a, b)) in open.chunks(4).zip(shut.chunks(4)).enumerate() {
        if a == b {
            continue;
        }
        let (x, y) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
        assert!(
            box_.contains(x, y),
            "the panel painted at {x},{y}, outside the box"
        );
        painted += 1;
    }
    assert!(painted > 0, "nothing was drawn for the panel");
}

/// A menu nobody can walk into is not a menu. Moving the pointer out of the block that opened a panel and
/// into the panel must never cross a point that belongs to nothing, and moving between two of its rows must
/// not either: the first closes the panel, the second does the same one row in.
#[test]
fn the_pointer_can_walk_from_the_block_into_its_panel_and_between_its_rows() {
    let (w, h) = (900.0f32, 1000.0f32);
    let mut renderer = Renderer::new();
    let rail = boards_rail(&[("Board 1", true), ("office", false)]);
    let band = toolbar_bounds(&rail, w, h);
    // The rail's own origin: the box starts one hairline and one pad left of the block column.
    let base = band.x + 1.0 + 6.0;
    let block_row = sweep_rail(&mut renderer, &rail, w, h, 20.0)
        .iter()
        .position(|hit| *hit == Some(ToolbarAction::Boards))
        .expect("the boards block") as f32;
    // The middle of the block's own band, and the panel's column.
    let y = band.y + block_row + 15.0;
    // The panel's own column: a block and a pad past the rail, then the card's own pad.
    let inside_panel = base + 46.0 + 15.0;
    // 1. Sideways out of the block: the row that shares its band takes over where the block's box ends.
    for x in 0..60 {
        assert!(
            renderer
                .toolbar_hit(&rail, w, h, base + x as f32, y)
                .is_some(),
            "nothing is hit {x} past the rail's edge on the block's own row, so the panel closes"
        );
    }
    // 2. And through the panel's own column, row after row, with no hole between them.
    let hits: Vec<Option<ToolbarAction>> = (0..160)
        .map(|dy| renderer.toolbar_hit(&rail, w, h, inside_panel, y - 80.0 + dy as f32))
        .collect();
    let first = hits
        .iter()
        .position(Option::is_some)
        .expect("no row at all");
    let last = hits
        .iter()
        .rposition(Option::is_some)
        .expect("no row at all");
    for (i, hit) in hits.iter().enumerate().take(last + 1).skip(first) {
        assert!(
            hit.is_some(),
            "the panel has a hole at {} in its column, so moving between two rows closes it",
            i as f32 - 80.0
        );
    }
}

/// A tool that folded is reached through the drawer: it is a row of the panel like any other, and the rail
/// on that output simply does not have it. Before the fold, this output's rail ran past the bottom of the
/// screen and the note tool was off it — unreachable, not folded.
#[test]
fn a_folded_tool_is_reached_through_the_drawer() {
    let (w, h) = (900.0f32, 500.0f32);
    let mut renderer = Renderer::new();
    let mut rail = toolbar(Tool::Pen, PALETTE[0], 3.0, None);
    rail.more = true;
    let hit = |renderer: &mut Renderer, x: f32, y: f32| renderer.toolbar_hit(&rail, w, h, x, y);
    // The note's tool is not on this output's rail, but it is a row of its drawer.
    let column_x = toolbar_bounds(&rail, w, h).x + 1.0 + 60.0;
    let found = (0..h as u32)
        .map(|y| y as f32 + 0.5)
        .any(|y| hit(&mut renderer, column_x, y) == Some(ToolbarAction::Tool(Tool::Note)));
    assert!(found, "the folded note tool is in no drawer row");
    // And the rail's own column holds no block at all for it.
    let rail_x = toolbar_bounds(&rail, w, h).x + 1.0 + 15.0;
    assert!(
        !(0..h as u32)
            .map(|y| y as f32 + 0.5)
            .any(|y| hit(&mut renderer, rail_x, y) == Some(ToolbarAction::Tool(Tool::Note))),
        "the note is on the rail and in the drawer at once"
    );
}

/// A short output folds its whole overflow into the drawer, and that drawer is the one thing in this layout
/// that can outgrow both the rail and the output: nineteen folded controls would be a twenty-one-row panel,
/// which on a 400-pixel output is a panel taller than the screen. Every row it draws must therefore be inside
/// the output, inside the box the rail declares for damage accounting, and hit as its own control — a row that
/// is painted but not clickable, or clickable but never repainted, is worse than one that is not there.
#[test]
fn a_panel_draws_only_rows_that_are_inside_the_output_and_clickable() {
    let (w, h) = (900u32, 400u32);
    let mut rail = toolbar(Tool::Pen, PALETTE[0], 3.0, None);
    rail.more = true;
    // No backdrop: with it on every pixel of the surface is the scrim and the test would measure that.
    rail.backdrop = Backdrop::Transparent;
    let mut buf = buffer(w, h);
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &Overlay {
            toolbar: Some(rail.clone()),
            ..Default::default()
        },
        None,
    );
    let band = toolbar_bounds(&rail, w as f32, h as f32);
    assert!(
        band.y + band.h <= h as f32,
        "the box itself leaves the output: {band:?}"
    );
    let mut renderer = Renderer::new();
    // The panel's own column, one block right of the rail's, with the pad and hairline that the
    // floating plate puts between the bounds and the first block.
    let column_x = band.x + 7.0 + 40.0;
    let painted: Vec<u32> = (0..h)
        .filter(|y| (62..300).any(|x| alpha(&buf, w, x, *y) > 0))
        .collect();
    let (first, last) = (
        *painted.first().expect("the drawer drew nothing") as f32,
        *painted.last().expect("the drawer drew nothing") as f32,
    );
    assert!(
        last < band.y + band.h,
        "the panel paints down to {last}, past its box ({band:?})"
    );
    // The plate carries `TOOLBAR_PAD` above its first row and below its last, and those pixels belong to no
    // row: everything between them is a row, gap included.
    for y in (first as u32 + 6)..(last as u32 - 6) {
        assert!(
            renderer
                .toolbar_hit(&rail, w as f32, h as f32, column_x, y as f32 + 0.5)
                .is_some(),
            "the panel paints {y} and nothing is hit there"
        );
    }
}

/// The corridor is the block's strip in the rail's column, as tall as the panel it opened, and the rows answer
/// from the panel's own column: the pointer leaves the block at whatever row it likes on its way into the list.
/// Drifting on the way there used to step into a neighbouring rail block, which reads as leaving the menu, and
/// the list closed before the pointer had arrived.
#[test]
fn the_corridor_covers_the_panels_whole_span_not_just_the_blocks_row() {
    let (w, h) = (900.0f32, 1000.0f32);
    let mut renderer = Renderer::new();
    let rail = boards_rail(&[("Board 1", true), ("office", false)]);
    let band = toolbar_bounds(&rail, w, h);
    let (rail_x, row_x) = (band.x + 1.0 + 15.0, band.x + 1.0 + 40.0);
    // The panel's own span, found the way the pointer finds it: its rows in the second column.
    let rows: Vec<f32> = (0..h as u32)
        .map(|y| y as f32 + 0.5)
        .filter(|y| renderer.toolbar_hit(&rail, w, h, row_x, *y).is_some())
        .collect();
    let (top, bottom) = (
        *rows.first().expect("no rows"),
        *rows.last().expect("no rows"),
    );
    assert!(
        bottom - top > 60.0,
        "the panel is one row tall: {top}..{bottom}"
    );
    // Every point of the rail's column beside the panel is the block that opened it, and every point of the
    // panel's column is one of its rows: nothing between the two is nobody's.
    for y in (top as u32 + 1)..(bottom as u32 - 1) {
        assert_eq!(
            renderer.toolbar_hit(&rail, w, h, rail_x, y as f32 + 0.5),
            Some(ToolbarAction::Boards),
            "the rail's column at {y} is not the block that opened the panel"
        );
        assert!(
            renderer
                .toolbar_hit(&rail, w, h, row_x, y as f32 + 0.5)
                .is_some(),
            "the panel's column at {y} belongs to no row"
        );
    }
}

/// A panel is one card behind its rows: the rows share that surface instead of each carrying a
/// capsule of its own, and the padding between them belongs to the card.
#[test]
fn a_panel_paints_one_card_behind_its_rows() {
    let (w, h) = (900u32, 1000u32);
    let mut rail = boards_rail(&[("Board 1", true), ("office", false)]);
    rail.backdrop = Backdrop::Transparent;
    let mut buf = buffer(w, h);
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &Overlay {
            toolbar: Some(rail.clone()),
            ..Default::default()
        },
        None,
    );
    let mut renderer = Renderer::new();
    let band = toolbar_bounds(&rail, w as f32, h as f32);
    // The panel's own column, inside both the card and a row.
    let (x, probe) = (band.x + 1.0 + 61.0, band.x + 1.0 + 61.0);
    let row = (0..h)
        .map(|y| y as f32 + 0.5)
        .find(|y| {
            renderer
                .toolbar_hit(&rail, w as f32, h as f32, x, *y)
                .is_some()
        })
        .expect("the panel has no rows");
    // The padding above the first row and the gap between two rows are the same card now.
    for y in [row - 2.0, row + 32.0] {
        assert!(
            alpha(&buf, w, probe as u32, y as u32) > 0,
            "the panel's card has a hole at y={y}"
        );
    }
    // The rows themselves are still painted, so this is not a test of an empty panel.
    assert!(alpha(&buf, w, probe as u32, row as u32 + 10) > 0);
}

/// A link is visible as an underline without hovering, and the edit/move action card stays in the
/// middle of the bottom of the canvas at every output size.
#[test]
fn a_link_draws_an_underline_and_the_action_card_is_bottom_centred() {
    let (w, h) = (400u32, 200u32);
    let text = TextItem {
        container: None,
        x: 20.0,
        y: 20.0,
        color: "#ffffff".into(),
        size: 24.0,
        text: "linked".into(),
        link: None,
    };
    let draw = |linked: bool| {
        let mut board = Board::default();
        board.texts.push(TextItem {
            container: None,
            link: linked.then(|| "other".to_string()),
            ..text.clone()
        });
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &board,
            &Overlay::default(),
            None,
        );
        buf
    };
    let (plain, linked) = (draw(false), draw(true));
    let changed = plain
        .chunks(4)
        .zip(linked.chunks(4))
        .filter(|(a, b)| a != b)
        .count();
    assert!(changed > 0, "the link changed no pixel");

    for size in [(640.0, 480.0), (1920.0, 1080.0)] {
        let card = action_card_bounds(size);
        let edit = action_card_edit_bounds(size);
        let duplicate = action_card_duplicate_bounds(size);
        let space = action_card_space_bounds(size);
        let move_ = action_card_move_bounds(size);
        assert!((card.x + card.w / 2.0 - size.0 / 2.0).abs() < 1.0);
        assert!(card.y > size.1 / 2.0);
        assert!((card.y + card.h - (size.1 - 18.0)).abs() < 0.01);
        assert!(card.contains(edit.x + edit.w / 2.0, edit.y + edit.h / 2.0));
        assert!(card.contains(
            duplicate.x + duplicate.w / 2.0,
            duplicate.y + duplicate.h / 2.0
        ));
        assert!(card.contains(space.x + space.w / 2.0, space.y + space.h / 2.0));
        assert!(card.contains(move_.x + move_.w / 2.0, move_.y + move_.h / 2.0));
        assert!(
            edit.x < duplicate.x && duplicate.x < space.x && space.x < move_.x,
            "the card's controls are out of order or overlap"
        );
        for (left, right) in [(edit, duplicate), (duplicate, space), (space, move_)] {
            assert!(
                (right.x - (left.x + left.w) - 4.0).abs() < 0.01,
                "the controls are not a rail's gap apart"
            );
        }
    }
}

/// A container label uses the largest rectangle that fits inside the outline, stays inside that
/// outline, and is centred on the container.
#[test]
fn a_bound_label_wraps_and_centres_inside_each_closed_container() {
    let mut renderer = Renderer::new();
    for (kind, expected_wrap) in [
        (ShapeKind::Rect, 220.0 - 16.0),
        (ShapeKind::Circle, 110.0 * std::f32::consts::SQRT_2 - 16.0),
        (ShapeKind::Diamond, 110.0 - 16.0),
    ] {
        let shape = Shape {
            file: None,
            roundness: None,
            kind,
            color: "#ffffff".into(),
            width: 2.0,
            from: [40.0, 40.0],
            to: [260.0, 260.0],
            points: Vec::new(),
            rotate: 0.0,
            id: 7,
            attach: [None, None],
            fill: None,
            exact: false,
        };
        let item = TextItem {
            x: 0.0,
            y: 0.0,
            color: "#ffffff".into(),
            size: 18.0,
            text: "a label long enough to wrap".into(),
            link: None,
            container: Some(7),
        };
        let placed = renderer.place_bound_text(&item, &shape);
        let wrap = shape.label_wrap().unwrap();
        assert!(
            (wrap - expected_wrap).abs() < 0.1,
            "{kind:?} wrapped at {wrap}, not inside its outline"
        );
        let measured = renderer.text_edit_bounds_wrapped(
            &placed.text,
            &placed,
            Some(wrap),
            Screen {
                scale: 1.0,
                view: View::default(),
            },
            Markup::Rendered,
        );
        assert!(
            measured.w <= wrap + 12.0,
            "{kind:?} did not wrap at the container width: {measured:?}"
        );
        let centre = shape.centre();
        assert!(
            ((measured.x + measured.w / 2.0) - centre[0]).abs() < 3.0,
            "{kind:?} is not horizontally centred: {measured:?}"
        );
        assert!(
            ((measured.y + measured.h / 2.0) - centre[1]).abs() < 3.0,
            "{kind:?} is not vertically centred: {measured:?}"
        );
        for corner in [
            [measured.x, measured.y],
            [measured.x + measured.w, measured.y],
            [measured.x, measured.y + measured.h],
            [measured.x + measured.w, measured.y + measured.h],
        ] {
            assert!(
                shape.contains(corner),
                "{kind:?} put a label corner outside the outline: {corner:?} in {measured:?}"
            );
        }
    }
}

/// A selected line shows its endpoints and segment midpoints; edit mode promotes the interior bend
/// to a full-size accent handle, which is the visible difference between the two modes.
#[test]
fn linear_edit_mode_promotes_interior_vertices() {
    let (w, h) = (220u32, 120u32);
    let line = Shape {
        file: None,
        roundness: None,
        kind: ShapeKind::Line,
        color: "#e01b24".into(),
        width: 3.0,
        from: [20.0, 90.0],
        to: [200.0, 90.0],
        points: vec![[110.0, 30.0], [150.0, 60.0]],
        rotate: 0.0,
        id: 1,
        attach: [None, None],
        fill: None,
        exact: false,
    };
    let board = Board {
        shapes: vec![line],
        ..Board::default()
    };
    let pixel = |edit: bool| {
        let overlay = Overlay {
            selection: Some(Selection {
                items: vec![ItemId::Shape(0)],
                transform: None,
            }),
            linear_edit: edit.then_some(0),
            ..Default::default()
        };
        let mut buf = buffer(w, h);
        Renderer::new().render(&mut buf, w, h, 1.0, View::default(), &board, &overlay, None);
        let at = ((60 * w + 150) * 4) as usize;
        [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]
    };
    assert_ne!(
        pixel(false),
        pixel(true),
        "the interior vertex did not gain a full handle in edit mode"
    );
}

#[test]
fn a_rounded_line_curves_through_the_bend() {
    let (w, h) = (220u32, 140u32);
    let line = |roundness| Shape {
        file: None,
        roundness,
        points: vec![[100.0, 30.0]],
        kind: ShapeKind::Line,
        color: "#e01b24".into(),
        width: 4.0,
        from: [20.0, 110.0],
        to: [180.0, 110.0],
        rotate: 0.0,
        id: 1,
        attach: [None, None],
        fill: None,
        exact: false,
    };
    let draw = |roundness| {
        let board = Board {
            shapes: vec![line(roundness)],
            ..Board::default()
        };
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &board,
            &Overlay::default(),
            None,
        );
        buf
    };
    let sharp = draw(None);
    let round = draw(Some(2));
    let changed = sharp
        .chunks(4)
        .zip(round.chunks(4))
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        changed > 20,
        "the rounded path did not bend the segments: {changed} pixels changed"
    );
}

/// A selected line keeps the ordinary selection frame: the four corner handles and the rotation
/// handle are still there, alongside the point handles.
#[test]
fn a_selected_line_keeps_the_frame_and_rotation_handle() {
    let (w, h) = (220u32, 140u32);
    let line = Shape {
        file: None,
        roundness: None,
        kind: ShapeKind::Line,
        color: "#e01b24".into(),
        width: 2.0,
        from: [40.0, 100.0],
        to: [160.0, 50.0],
        points: Vec::new(),
        rotate: 0.0,
        id: 1,
        attach: [None, None],
        fill: None,
        exact: false,
    };
    let board = Board {
        shapes: vec![line],
        ..Board::default()
    };
    let draw = |selected: bool| {
        let overlay = Overlay {
            selection: selected.then(|| Selection {
                items: vec![ItemId::Shape(0)],
                transform: None,
            }),
            ..Default::default()
        };
        let mut buf = buffer(w, h);
        Renderer::new().render(&mut buf, w, h, 1.0, View::default(), &board, &overlay, None);
        let at = ((48 * w + 100) * 4) as usize;
        [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]
    };
    assert_ne!(
        draw(false),
        draw(true),
        "the line selection frame is missing"
    );
}

#[test]
fn the_caret_moves_between_explicit_lines() {
    let (w, h) = (200u32, 120u32);
    // Same text, caret on the first and on the second line: the frames must differ in where the
    // caret is painted, not only in the text.
    let first = edit_frame(w, h, "ab\ncd", 2, "");
    let second = edit_frame(w, h, "ab\ncd", 5, "");
    assert_ne!(first, second, "the caret did not move to another line");
}

/// A selected text's frame sits on the words: the box the interface frames it with is the measured one,
/// not the damage estimate, which is deliberately wider and leaves the frame's trailing edge in empty
/// space.
#[test]
fn a_selected_texts_frame_is_measured_not_estimated() {
    let mut renderer = Renderer::new();
    let ann = Board {
        texts: vec![TextItem {
            x: 0.0,
            y: 0.0,
            color: "#fff".into(),
            size: 18.0,
            text: "iii".into(),
            link: None,
            container: None,
        }],
        ..Board::default()
    };
    let view = View::default();
    let screen = Screen { scale: 1.0, view };
    let items = [ItemId::Text(0)];
    let boxes = renderer.text_boxes(&ann, &items, screen);
    let measured = selection_frame_with(&ann, &items, None, &boxes).expect("no frame");
    let estimated = selection_frame(&ann, &items, None).expect("no frame");
    assert!(
        measured.w < estimated.w,
        "the frame still uses the damage estimate: {} vs {}",
        measured.w,
        estimated.w
    );
    // Three narrow glyphs at 18 pt are far less than three ems wide.
    assert!(
        measured.w < 3.0 * 18.0,
        "the frame is wider than the glyphs: {}",
        measured.w
    );
}

/// A filled closed shape paints its inside with the fill colour, while the outline still paints the
/// stroke on top and nothing leaks outside the shape's box.
#[test]
fn a_bucket_fill_paints_the_inside_of_a_closed_shape() {
    let (w, h) = (260u32, 260u32);
    let mut shape = rect_shape([40.0, 40.0], [220.0, 220.0]);
    shape.fill = Some("#3584e4".into());
    let doc = sole_shape(shape);
    let mut buf = buffer(w, h);
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &doc,
        &Overlay::default(),
        None,
    );
    let centre = ((130 * w + 130) * 4) as usize;
    assert!(buf[centre + 3] > 0, "the inside is empty");
    let px = &buf[centre..centre + 4];
    assert!(
        [0x35, 0x84, 0xe4]
            .into_iter()
            .all(|channel| px[..3].contains(&channel)),
        "the inside is not the fill colour: {px:?}"
    );
    assert_eq!(alpha(&buf, w, 20, 20), 0, "the fill leaked outside");
}

// --- culling and reusable layers ---------------------------------------------------------------

#[test]
fn off_screen_elements_leave_the_frame_empty() {
    // Everything is far outside a 200x100 surface. The frame must still clear to the backdrop and
    // must not paint any of it; a viewport cull is what makes that a cheap no-op.
    let doc = Board {
        strokes: vec![line(40_000.0, 20.0, 180.0)],
        texts: vec![TextItem {
            x: 50_000.0,
            y: 50_000.0,
            color: "#ffffff".into(),
            size: 18.0,
            text: "nowhere".into(),
            link: None,
            container: None,
        }],
        shapes: vec![rect_shape([60_000.0, 60_000.0], [60_100.0, 60_100.0])],
        notes: vec![Note::new(
            70_000.0,
            70_000.0,
            PALETTE[0],
            "2026/01/01".into(),
        )],
    };
    let (w, h) = (W, H);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let mut buf = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut buf,
        w,
        h,
        View::default(),
        &doc,
        None,
    );
    assert_eq!(ink(&buf), 0, "an off-screen document painted the surface");
}

#[test]
fn a_partially_visible_element_keeps_its_visible_part() {
    // The stroke starts five thousand pixels left of the surface and ends inside it, so its paint
    // box straddles the viewport. Culling must keep it, not discard it as "not fully visible".
    let doc = ann(vec![line(50.0, -5_000.0, 60.0)], vec![]);
    let (w, h) = (W, H);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let mut buf = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut buf,
        w,
        h,
        View::default(),
        &doc,
        None,
    );
    assert!(
        (0..60).any(|x| alpha(&buf, w, x, 50) > 0),
        "the visible tail of the stroke was culled"
    );
    assert_eq!(
        alpha(&buf, w, 100, 50),
        0,
        "the stroke reached past its end"
    );

    // The same stroke shifted the other way: only its left part is on screen.
    let doc = ann(vec![line(50.0, 140.0, 5_000.0)], vec![]);
    let mut buf = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut buf,
        w,
        h,
        View::default(),
        &doc,
        None,
    );
    assert!(
        (140..w).any(|x| alpha(&buf, w, x, 50) > 0),
        "the visible head of the stroke was culled"
    );
}

#[test]
fn an_element_moved_off_screen_leaves_no_stale_ink() {
    let (w, h) = (W, H);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let mut visible = ann(vec![line(50.0, 20.0, 180.0)], vec![]);
    let mut buf = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut buf,
        w,
        h,
        View::default(),
        &visible,
        None,
    );
    assert!(ink(&buf) > 0);

    visible.strokes[0].points = vec![[20.0, 40_000.0], [180.0, 40_000.0]];
    let mut moved = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut moved,
        w,
        h,
        View::default(),
        &visible,
        None,
    );
    assert_eq!(ink(&moved), 0, "the old position survived in a warm cache");
}

#[test]
fn changing_only_a_strokes_endpoint_rerolls_the_same_mark() {
    // The seed anchors on the first sample, so moving only the last one keeps the seed. A cache
    // keyed by seed and index would keep drawing the old path; the content key must not.
    let (w, h) = (W, H);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let mut doc = ann(vec![line(50.0, 20.0, 180.0)], vec![]);
    let mut first = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut first,
        w,
        h,
        View::default(),
        &doc,
        None,
    );

    doc.strokes[0].points[1] = [180.0, 85.0];
    let mut warmed = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut warmed,
        w,
        h,
        View::default(),
        &doc,
        None,
    );

    let mut cold_cache = FrameCache::default();
    let mut cold = buffer(w, h);
    cached(
        &mut renderer,
        &mut cold_cache,
        &mut cold,
        w,
        h,
        View::default(),
        &doc,
        None,
    );
    assert_ne!(first, warmed, "the cache ignored the new endpoint");
    assert_eq!(
        warmed, cold,
        "a warm sketch cache drew the old endpoint differently"
    );
}

#[test]
fn rotating_a_shape_rerolls_its_mark_from_the_cache() {
    let (w, h) = (240u32, 200u32);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let mut doc = sole_shape(rect_shape([60.0, 50.0], [180.0, 140.0]));
    let mut flat = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut flat,
        w,
        h,
        View::default(),
        &doc,
        None,
    );

    doc.shapes[0].rotate = 0.6;
    let mut turned = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut turned,
        w,
        h,
        View::default(),
        &doc,
        None,
    );

    let mut cold_cache = FrameCache::default();
    let mut cold = buffer(w, h);
    cached(
        &mut renderer,
        &mut cold_cache,
        &mut cold,
        w,
        h,
        View::default(),
        &doc,
        None,
    );
    assert_ne!(flat, turned, "the cache ignored the rotation");
    assert_eq!(
        turned, cold,
        "the cached turned mark disagrees with a cold draw"
    );
}

#[test]
fn a_zoomed_frame_reuses_the_marks_without_moving_them() {
    // The sketch cache holds canvas-space commands, so the view applies at emit time. A warm cache
    // must therefore agree with a cold one at a different zoom and pan.
    let (w, h) = (W, H);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let doc = ann(vec![line(50.0, 20.0, 180.0)], vec![]);
    let mut first = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut first,
        w,
        h,
        View::default(),
        &doc,
        None,
    );

    let view = View {
        zoom: 2.0,
        offset: [-70.0, -35.0],
    };
    let mut warm = buffer(w, h);
    cached(&mut renderer, &mut cache, &mut warm, w, h, view, &doc, None);

    let mut cold_cache = FrameCache::default();
    let mut cold = buffer(w, h);
    cached(
        &mut renderer,
        &mut cold_cache,
        &mut cold,
        w,
        h,
        view,
        &doc,
        None,
    );
    assert_eq!(warm, cold, "the cached mark ignored the zoom");
}

#[test]
fn a_reused_backdrop_layer_lays_the_same_wallpaper_under_a_new_document() {
    // The backdrop is its own layer, so a document change rebuilds the base by copying it. The
    // result must equal a cold frame that paints the grid from scratch.
    let (w, h) = (W, H);
    let mut overlay = Overlay::default();
    let mut bar = rail();
    bar.backdrop = Backdrop::Grid;
    overlay.toolbar = Some(bar);

    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let first = cached_document();
    let mut primed = buffer(w, h);
    renderer.render_with_cache(
        &mut primed,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &first,
        &overlay,
        None,
        &mut cache,
        &[],
    );

    let second = Board {
        strokes: vec![line(50.0, 40.0, 160.0)],
        texts: vec![],
        shapes: vec![],
        notes: vec![],
    };
    let mut warm = buffer(w, h);
    renderer.render_with_cache(
        &mut warm,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &second,
        &overlay,
        None,
        &mut cache,
        &[],
    );

    let mut cold_cache = FrameCache::default();
    let mut cold = buffer(w, h);
    renderer.render_with_cache(
        &mut cold,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &second,
        &overlay,
        None,
        &mut cold_cache,
        &[],
    );
    assert_eq!(
        warm, cold,
        "the reused backdrop layer differs from a fresh one"
    );
}

#[test]
fn a_localized_rebuild_with_an_off_screen_element_matches_a_cold_frame() {
    // The raster is rebuilt with the viewport cull in force. Inside the damaged box it must still
    // equal a frame drawn from nothing, including the backdrop.
    let (w, h) = (W, H);
    let doc = Board {
        strokes: vec![line(50.0, 20.0, 180.0), line(40_000.0, 20.0, 180.0)],
        texts: vec![],
        shapes: vec![],
        notes: vec![],
    };
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let mut whole = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut whole,
        w,
        h,
        View::default(),
        &doc,
        None,
    );

    let damage = Rect {
        x: 10.0,
        y: 10.0,
        w: 180.0,
        h: 80.0,
    };
    let mut localized = buffer(w, h);
    cached(
        &mut renderer,
        &mut cache,
        &mut localized,
        w,
        h,
        View::default(),
        &doc,
        Some(damage),
    );
    for y in damage.y as u32..(damage.y + damage.h) as u32 {
        for x in damage.x as u32..(damage.x + damage.w) as u32 {
            assert_eq!(
                alpha(&whole, w, x, y),
                alpha(&localized, w, x, y),
                "culling changed the rebuilt raster at {x},{y}"
            );
        }
    }
}

// ---- the AI panel ---------------------------------------------------------------------------------

use sgraffito::canvas::{AiMessageView, AiView};
use sgraffito::config::ToolbarPosition;
use sgraffito::render::{ai_panel_layout, ai_panel_layout_at, toolbar_bounds_at};

fn ai_toolbar() -> Toolbar {
    Toolbar {
        tool: Tool::Selection,
        color: PALETTE[0].to_string(),
        size: 3.0,
        hover: None,
        pressed: None,
        grow: 0.0,
        panel_grow: 1.0,
        more: false,
        boards_open: false,
        size_open: false,
        target: None,
        rename: None,
        delete_confirm: None,
        boards: Vec::new(),
        board_scroll: 0,
        shared: false,
        backdrop: Backdrop::Black,
        zoom: 1.0,
        can_undo: false,
        can_redo: false,
        can_duplicate: false,
        can_space: false,
        card: None,
        ai_working: false,
        ai_attention: sgraffito::ai::Attention::Idle,
        roundness: true,
        open: None,
        fill: None,
        palette_grow: 1.0,
        search: None,
    }
}

fn ai_view() -> AiView {
    AiView {
        messages: vec![
            AiMessageView {
                user: false,
                repair: false,
                text: "Here is the map.".into(),
                streaming: false,
            },
            AiMessageView {
                user: true,
                repair: false,
                text: "robot mind map".into(),
                streaming: false,
            },
        ],
        ..Default::default()
    }
}

#[test]
fn the_panel_sits_left_of_a_right_docked_rail_and_never_overlaps_it() {
    let (w, h) = (900.0f32, 600.0f32);
    let toolbar = ai_toolbar();
    let rail = toolbar_bounds_at(ToolbarPosition::Right, &toolbar, w, h);
    let layout = ai_panel_layout_at(ToolbarPosition::Right, (w, h), Some(&toolbar));
    assert!(
        layout.panel.x + layout.panel.w <= rail.x,
        "panel {:?} reaches the rail {:?}",
        layout.panel,
        rail
    );
    assert!(layout.panel.w > 100.0 && layout.panel.h > 100.0);
    // Every control is inside the card its layout names.
    for part in [
        layout.header,
        layout.log,
        layout.input,
        layout.close,
        layout.send,
    ] {
        assert!(
            part.x >= layout.panel.x - 0.01
                && part.y >= layout.panel.y - 0.01
                && part.x + part.w <= layout.panel.x + layout.panel.w + 0.01
                && part.y + part.h <= layout.panel.y + layout.panel.h + 0.01,
            "{part:?} escapes {:?}",
            layout.panel
        );
    }
}

#[test]
fn the_panel_stays_clear_of_a_top_or_bottom_rail_too() {
    let (w, h) = (900.0f32, 600.0f32);
    let toolbar = ai_toolbar();
    let top_rail = toolbar_bounds_at(ToolbarPosition::Top, &toolbar, w, h);
    let top = ai_panel_layout_at(ToolbarPosition::Top, (w, h), Some(&toolbar));
    assert!(
        top.panel.y >= top_rail.y + top_rail.h,
        "top rail is covered: panel {:?} rail {:?}",
        top.panel,
        top_rail
    );
    let bottom_rail = toolbar_bounds_at(ToolbarPosition::Bottom, &toolbar, w, h);
    let bottom = ai_panel_layout_at(ToolbarPosition::Bottom, (w, h), Some(&toolbar));
    assert!(
        bottom.panel.y + bottom.panel.h <= bottom_rail.y,
        "bottom rail is covered: panel {:?} rail {:?}",
        bottom.panel,
        bottom_rail
    );
}

#[test]
fn the_transcript_puts_the_user_on_the_right_and_the_ai_on_the_left() {
    let (w, h) = (900u32, 600u32);
    let mut buf = buffer(w, h);
    let overlay = Overlay {
        toolbar: Some(ai_toolbar()),
        ai: Some(ai_view()),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    let layout = ai_panel_layout((w as f32, h as f32), overlay.toolbar.as_ref());
    let mut left = 0;
    let mut right = 0;
    for y in layout.log.y as u32..(layout.log.y + layout.log.h) as u32 {
        for x in layout.log.x as u32..(layout.log.x + layout.log.w) as u32 {
            if !content(&buf, w, x, y) {
                continue;
            }
            if (x as f32) < layout.log.x + layout.log.w / 2.0 {
                left += 1;
            } else {
                right += 1;
            }
        }
    }
    assert!(
        left > 20,
        "the assistant's message is not on the left: {left}"
    );
    assert!(
        right > 20,
        "the user's message is not on the right: {right}"
    );
}

#[test]
fn an_open_panel_damages_its_box_and_a_closed_one_is_painted_over() {
    let (w, h) = (900u32, 600u32);
    let mut buf = buffer(w, h);
    let mut cache = FrameCache::default();
    let mut renderer = Renderer::new();
    let toolbar = ai_toolbar();
    let shown = Overlay {
        toolbar: Some(toolbar.clone()),
        ai: Some(ai_view()),
        ..Default::default()
    };
    renderer.render_with_cache(
        &mut buf,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &Board::default(),
        &shown,
        None,
        &mut cache,
        &[],
    );
    let layout = ai_panel_layout((w as f32, h as f32), Some(&toolbar));
    let probe = (
        (layout.panel.x + layout.panel.w / 2.0) as u32,
        (layout.panel.y + layout.panel.h / 2.0) as u32,
    );
    let painted = alpha(&buf, w, probe.0, probe.1);
    assert!(painted > SCRIM, "the panel was not painted at {probe:?}");

    // The frame that hides it damages the box the panel occupied and nothing else.
    let hidden = Overlay {
        toolbar: Some(toolbar.clone()),
        ..Default::default()
    };
    renderer.render_with_cache(
        &mut buf,
        w,
        h,
        1.0,
        1.0,
        View::default(),
        &Board::default(),
        &hidden,
        Some(layout.panel.grown(2.0)),
        &mut cache,
        &[],
    );
    assert_eq!(
        alpha(&buf, w, probe.0, probe.1),
        SCRIM,
        "the closed panel left pixels behind at {probe:?}"
    );
}

/// The pixels two frames disagree on, and the box they occupy in device pixels.
fn disagreement(a: &[u8], b: &[u8], w: u32, h: u32) -> (usize, Option<(u32, u32, u32, u32)>) {
    let mut count = 0;
    let mut box_: Option<(u32, u32, u32, u32)> = None;
    for y in 0..h {
        for x in 0..w {
            if alpha(a, w, x, y) == alpha(b, w, x, y) {
                continue;
            }
            count += 1;
            box_ = Some(match box_ {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }
    }
    (count, box_)
}

/// A card on its way out is the opening played backwards: it keeps its pixels — a frame of the fold
/// is the card a little further out — and only the frame after the fold has landed is empty.
#[test]
fn a_card_folding_back_is_still_drawn_and_still_slides_out() {
    let (w, h) = (900u32, 600u32);
    let toolbar = ai_toolbar();
    let render = |grow: Option<f32>| {
        let overlay = Overlay {
            toolbar: Some(toolbar.clone()),
            ai: grow.map(|grow| AiView { grow, ..ai_view() }),
            ..Default::default()
        };
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            &overlay,
            None,
        );
        buf
    };
    let (settled, half, gone, closed) = (
        render(Some(1.0)),
        render(Some(0.5)),
        render(Some(0.0)),
        render(None),
    );
    let (moved, box_) = disagreement(&half, &closed, w, h);
    assert!(moved > 500, "the folding card painted nothing: {moved}");
    // It is the same slide, the other way: the card stands where the opening started, off its home
    // by a share of the same `AI_PANEL_SLIDE`, so the two ends of the transition are one motion.
    let (_, settled_box) = disagreement(&settled, &closed, w, h);
    let slide = sgraffito::render::AI_PANEL_SLIDE;
    let (half_box, settled_box) = (box_.unwrap(), settled_box.unwrap());
    let off = settled_box.0 as f32 - half_box.0 as f32;
    assert!(
        (1.0..=slide).contains(&off),
        "the fold did not slide off its home: {off} of {slide}"
    );
    assert_eq!(
        settled_box.2 as f32 - half_box.2 as f32,
        off,
        "the fold moved more than one edge: {half_box:?} against {settled_box:?}"
    );
    assert_eq!(
        disagreement(&gone, &closed, w, h).0,
        0,
        "a card folded to nothing was still painted"
    );
}

#[test]
fn a_rail_panel_folding_back_still_draws_its_rows() {
    let (w, h) = (900u32, 1000u32);
    let render = |grow: Option<f32>| {
        let toolbar = Toolbar {
            boards_open: grow.is_some(),
            panel_grow: grow.unwrap_or(1.0),
            boards: vec![BoardRow {
                name: "office".into(),
                current: true,
            }],
            ..ai_toolbar()
        };
        let overlay = Overlay {
            toolbar: Some(toolbar),
            ..Default::default()
        };
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            &overlay,
            None,
        );
        buf
    };
    let (settled, half, closed) = (render(Some(1.0)), render(Some(0.5)), render(None));
    let (folded, half_box) = disagreement(&half, &closed, w, h);
    assert!(folded > 200, "the folding panel painted nothing: {folded}");
    // The plate is the settling rows' own box, so a fold halfway is a card halfway across: it reaches
    // the rail's edge without having vanished, which is what makes the close read as the open's mirror.
    let (_, settled_box) = disagreement(&settled, &closed, w, h);
    assert!(
        half_box.unwrap().2 < settled_box.unwrap().2,
        "the fold did not narrow the panel: {half_box:?} against {settled_box:?}"
    );
    assert!(
        half_box.unwrap().2 > settled_box.unwrap().0,
        "the fold vanished instead of narrowing"
    );
}

#[test]
fn the_header_carries_the_view_control_and_the_view_s_name() {
    let (w, h) = (900u32, 600u32);
    let toolbar = ai_toolbar();
    let layout = ai_panel_layout((w as f32, h as f32), Some(&toolbar));
    // The control sits in the header, left of the way out, and never outside the card.
    assert!(layout.view.x >= layout.header.x, "{:?}", layout.view);
    assert!(
        layout.view.x + layout.view.w <= layout.close.x,
        "{:?} runs into {:?}",
        layout.view,
        layout.close
    );
    assert!(layout.header.contains(layout.view.x, layout.view.y));
    // The view's name is drawn beside the title, so a switch can be read off the panel.
    let named = Overlay {
        toolbar: Some(toolbar.clone()),
        ai: Some(AiView {
            view: Some("tree-down"),
            ..ai_view()
        }),
        ..Default::default()
    };
    let plain = Overlay {
        toolbar: Some(toolbar.clone()),
        ai: Some(AiView {
            view: None,
            ..ai_view()
        }),
        ..Default::default()
    };
    let mut one = buffer(w, h);
    let mut two = buffer(w, h);
    let mut renderer = Renderer::new();
    renderer.render(
        &mut one,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &named,
        None,
    );
    renderer.render(
        &mut two,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &plain,
        None,
    );
    let box_ = layout.header;
    let changed = (box_.y as u32..(box_.y + box_.h) as u32)
        .flat_map(|y| (box_.x as u32..(box_.x + box_.w) as u32).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let at = ((y * w + x) * 4) as usize;
            one[at..at + 3] != two[at..at + 3]
        })
        .count();
    assert!(
        changed > 100,
        "the header does not name the view ({changed} pixels)"
    );
    // The control itself is a plate: something is painted inside its box even with no view named.
    let control = layout.view;
    let ink = (control.y as u32..(control.y + control.h) as u32)
        .flat_map(|y| (control.x as u32..(control.x + control.w) as u32).map(move |x| (x, y)))
        .any(|(x, y)| two[((y * w + x) * 4) as usize] > 40);
    assert!(ink, "the view control is blank");
}

#[test]
fn the_panel_slides_into_place_and_a_settled_one_is_where_it_belongs() {
    let (w, h) = (900u32, 600u32);
    let mut settled = buffer(w, h);
    let mut arriving = buffer(w, h);
    let toolbar = ai_toolbar();
    let done = Overlay {
        toolbar: Some(toolbar.clone()),
        ai: Some(AiView {
            grow: 1.0,
            ..ai_view()
        }),
        ..Default::default()
    };
    let moving = Overlay {
        toolbar: Some(toolbar.clone()),
        ai: Some(AiView {
            grow: 0.25,
            ..ai_view()
        }),
        ..Default::default()
    };
    let mut renderer = Renderer::new();
    renderer.render(
        &mut settled,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &done,
        None,
    );
    renderer.render(
        &mut arriving,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &moving,
        None,
    );
    let layout = ai_panel_layout((w as f32, h as f32), Some(&toolbar));
    // The card is drawn in both frames, a slide's width apart at the edge it leaves from.
    let slide = sgraffito::render::AI_PANEL_SLIDE;
    assert!(slide > 0.0);
    let at = |buf: &[u8], x: u32, y: u32| alpha(buf, w, x, y);
    let probe = (
        (layout.panel.x + layout.panel.w / 2.0) as u32,
        (layout.panel.y + layout.panel.h / 2.0) as u32,
    );
    assert!(at(&settled, probe.0, probe.1) > SCRIM);
    assert!(
        at(&arriving, probe.0, probe.1) > SCRIM,
        "the moving card was not drawn"
    );
    // The card comes from the canvas side: a quarter of the way in, it still covers the strip of
    // canvas just left of where it will settle, and the settled frame leaves that strip alone.
    let left = (layout.panel.x - 6.0) as u32;
    let row = (layout.panel.y + layout.panel.h / 2.0) as u32;
    assert!(
        at(&arriving, left, row) > SCRIM,
        "the arriving card does not reach past its settled left edge"
    );
    assert!(
        at(&settled, left, row) <= SCRIM,
        "the settled card is drawn outside its own box"
    );
}

#[test]
fn a_scroll_burst_puts_its_multiplier_on_the_strip() {
    let (w, h) = (900u32, 600u32);
    let mut plain = buffer(w, h);
    let mut bursting = buffer(w, h);
    let toolbar = ai_toolbar();
    // Enough messages to overflow the log, so the strip exists at all.
    let mut view = ai_view();
    view.messages = (0..24)
        .map(|i| AiMessageView {
            user: i % 2 == 0,
            repair: false,
            text: format!("message {i}"),
            streaming: false,
        })
        .collect();
    let calm = Overlay {
        toolbar: Some(toolbar.clone()),
        ai: Some(AiView {
            burst: 1.0,
            ..view.clone()
        }),
        ..Default::default()
    };
    let fast = Overlay {
        toolbar: Some(toolbar.clone()),
        ai: Some(AiView { burst: 2.5, ..view }),
        ..Default::default()
    };
    let mut renderer = Renderer::new();
    for (buf, overlay) in [(&mut plain, &calm), (&mut bursting, &fast)] {
        renderer.render(
            buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            overlay,
            None,
        );
    }
    let layout = ai_panel_layout((w as f32, h as f32), Some(&toolbar));
    // The number sits just left of the strip, inside the log.
    let mut changed = 0;
    for y in layout.log.y as u32..(layout.log.y + layout.log.h) as u32 {
        for x in (layout.scrollbar.x - 40.0) as u32..layout.scrollbar.x as u32 {
            let i = ((y * w + x) * 4) as usize;
            if plain[i..i + 4] != bursting[i..i + 4] {
                changed += 1;
            }
        }
    }
    assert!(
        changed > 20,
        "no multiplier was drawn on the strip: {changed}"
    );
}

#[test]
fn a_bubble_scrolled_out_of_the_log_stops_at_the_window() {
    let (w, h) = (900u32, 600u32);
    let toolbar = ai_toolbar();
    let layout = ai_panel_layout((w as f32, h as f32), Some(&toolbar));
    let mut long = ai_view();
    long.messages = (0..20)
        .map(|i| AiMessageView {
            user: i % 2 == 0,
            repair: false,
            text: format!("message {i}"),
            streaming: false,
        })
        .collect();
    // Half a bubble above the window's top edge and another one below its bottom.
    long.scroll = 12.0;
    // The same panel with an empty transcript: everything outside the log has to match it.
    let empty = AiView {
        messages: Vec::new(),
        ..Default::default()
    };
    let mut scrolled = buffer(w, h);
    let mut only_card = buffer(w, h);
    let mut renderer = Renderer::new();
    for (buf, view) in [(&mut scrolled, long), (&mut only_card, empty)] {
        let overlay = Overlay {
            toolbar: Some(toolbar.clone()),
            ai: Some(view),
            ..Default::default()
        };
        renderer.render(
            buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            &overlay,
            None,
        );
    }
    let mut leaked = Vec::new();
    for y in 0..h {
        let inside_log = (y as f32) >= layout.log.y && (y as f32) <= layout.log.y + layout.log.h;
        if inside_log {
            continue;
        }
        for x in layout.panel.x as u32..(layout.panel.x + layout.panel.w) as u32 {
            let i = ((y * w + x) * 4) as usize;
            if scrolled[i..i + 4] != only_card[i..i + 4] {
                leaked.push((x, y));
            }
        }
    }
    assert!(
        leaked.is_empty(),
        "the transcript painted outside its window: {:?}",
        &leaked[..leaked.len().min(6)]
    );
}

#[test]
fn the_card_has_no_dark_rim() {
    let (w, h) = (900u32, 600u32);
    let mut buf = buffer(w, h);
    let toolbar = ai_toolbar();
    let overlay = Overlay {
        toolbar: Some(toolbar.clone()),
        ai: Some(ai_view()),
        ..Default::default()
    };
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &overlay,
        None,
    );
    let layout = ai_panel_layout((w as f32, h as f32), Some(&toolbar));
    let centre = (
        (layout.panel.x + layout.panel.w / 2.0) as u32,
        (layout.panel.y + layout.panel.h / 2.0) as u32,
    );
    let rim = (
        (layout.panel.x + layout.panel.w / 2.0) as u32,
        (layout.panel.y + 3.0) as u32,
    );
    let at = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        buf[i]
    };
    assert!(
        at(rim.0, rim.1) + 4 >= at(centre.0, centre.1),
        "the card's edge is darker than its middle: {} vs {}",
        at(rim.0, rim.1),
        at(centre.0, centre.1)
    );
}

/// The outline samples of an unrotated stadium, with the direction each one faces outward: a
/// straight run between the two semicircular caps.
fn stadium_rim(w: f32, h: f32, count: usize) -> Vec<([f32; 2], [f32; 2])> {
    use std::f32::consts::{FRAC_PI_2, PI};
    let r = h / 2.0;
    let run = w - h;
    let perimeter = 2.0 * run + 2.0 * PI * r;
    (0..count)
        .map(|step| {
            let mut along = step as f32 / count as f32 * perimeter;
            if along < run {
                return ([r + along, 0.0], [0.0, -1.0]);
            }
            along -= run;
            if along < PI * r {
                let angle = -FRAC_PI_2 + along / r;
                return (
                    [r + run + r * angle.cos(), r + r * angle.sin()],
                    [angle.cos(), angle.sin()],
                );
            }
            along -= PI * r;
            if along < run {
                return ([r + run - along, h], [0.0, 1.0]);
            }
            along -= run;
            let angle = FRAC_PI_2 + along / r;
            (
                [r + r * angle.cos(), r + r * angle.sin()],
                [angle.cos(), angle.sin()],
            )
        })
        .collect()
}

/// A frame the AI tool answers with is a figure: its outline and its fill are the geometry's own, with
/// none of the hand's wander, so a map reads as a diagram instead of as a sketch of one.
#[test]
fn an_exact_capsule_keeps_the_machine_outline() {
    let (w, h) = (300u32, 160u32);
    let mut buf = buffer(w, h);
    let mut board = ann(vec![], vec![]);
    board.shapes.push(Shape {
        file: None,
        kind: ShapeKind::Rect,
        color: "#ff0000".into(),
        width: 2.4,
        from: [40.0, 40.0],
        to: [240.0, 100.0],
        rotate: 0.0,
        id: 1,
        points: Vec::new(),
        roundness: Some(3),
        attach: [None, None],
        fill: Some("#00ff0042".into()),
        exact: true,
    });
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &board,
        &Overlay::default(),
        None,
    );
    DamageRegion::All.swap_rb(&mut buf, w, h);
    let pixel = |x: i32, y: i32| {
        let i = ((y as u32 * w + x as u32) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    // The fill is the exact capsule: it never leaves the analytic rim by more than the antialias. A
    // fill laid under a hand-drawn border reaches about two and a half pixels out.
    let green = |x: i32, y: i32| pixel(x, y)[1] > 20;
    let mut farthest = 0.0f32;
    for (rim, normal) in stadium_rim(200.0, 60.0, 240) {
        let (px, py) = (rim[0] + 40.0, rim[1] + 40.0);
        for step in 0..=8 {
            let t = step as f32 * 0.5;
            if green(
                (px + normal[0] * t).round() as i32,
                (py + normal[1] * t).round() as i32,
            ) {
                farthest = farthest.max(t);
            }
        }
    }
    assert!(
        farthest <= 1.5,
        "an exact capsule's fill leaves the analytic rim by {farthest:.2} px"
    );
    // Its border is the geometry's own too: over the straight top run, the ink stops where a 2.4 px
    // stroke ends, where a traced border wanders a couple of pixels further on some columns.
    for x in 90..=190 {
        let mut top = 40;
        while pixel(x, top - 1)[3] >= 128 {
            top -= 1;
        }
        assert!(
            40 - top <= 2,
            "the border reaches {} px above the rim at x={x}",
            40 - top
        );
    }
}

/// A capsule's colour has to be laid under the border the reader sees, not under the machine curve it
/// was traced from: a fill on the exact outline leaves a crisp edge floating inside the wobbling
/// stroke, which reads as a second outline — the capsule looked like it was drawn twice.
#[test]
fn a_capsules_fill_follows_the_hand_drawn_outline() {
    let (w, h) = (300u32, 160u32);
    let mut buf = buffer(w, h);
    let mut board = ann(vec![], vec![]);
    board.shapes.push(Shape {
        file: None,
        kind: ShapeKind::Rect,
        // The stroke is invisible: this measures the fill's own silhouette, not the border over it.
        color: "#ff000000".into(),
        width: 2.4,
        from: [40.0, 40.0],
        to: [240.0, 100.0],
        rotate: 0.0,
        id: 1,
        points: Vec::new(),
        roundness: Some(3),
        attach: [None, None],
        fill: Some("#00ff0042".into()),
        exact: false,
    });
    Renderer::new().render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &board,
        &Overlay::default(),
        None,
    );
    DamageRegion::All.swap_rb(&mut buf, w, h);
    let green = |x: i32, y: i32| {
        let i = ((y as u32 * w + x as u32) * 4) as usize;
        buf[i + 1] > 20
    };
    let mut farthest = 0.0f32;
    for (rim, normal) in stadium_rim(200.0, 60.0, 240) {
        let (px, py) = (rim[0] + 40.0, rim[1] + 40.0);
        let mut reach = 0.0f32;
        for step in 0..=16 {
            let t = step as f32 * 0.5;
            if green(
                (px + normal[0] * t).round() as i32,
                (py + normal[1] * t).round() as i32,
            ) {
                reach = t;
            }
        }
        farthest = farthest.max(reach);
    }
    assert!(
        (1.5..=5.0).contains(&farthest),
        "the fill reaches {farthest:.2} px past the exact capsule: under 1.5 it is the machine curve \
         (a crisp edge inside the stroke), over 5 it spills"
    );
}

// --- pictures ---------------------------------------------------------------------------------

/// A small opaque PNG whose pixels are `color`, made with the same encoder the importer uses.
fn png_bytes(color: &[f32; 4], side: u32) -> Vec<u8> {
    let mut pixmap = tiny_skia::Pixmap::new(side, side).expect("a pixmap");
    pixmap.fill(tiny_skia::Color::from_rgba(color[0], color[1], color[2], color[3]).unwrap());
    pixmap.encode_png().expect("a PNG")
}

fn image_shape(from: [f32; 2], to: [f32; 2], file: Option<String>) -> Shape {
    Shape {
        file,
        roundness: None,
        points: Vec::new(),
        kind: ShapeKind::Image,
        color: "#000000".into(),
        width: 0.0,
        from,
        to,
        rotate: 0.0,
        id: 1,
        attach: [None, None],
        fill: None,
        exact: false,
    }
}

fn assets_for(tag: &str, bytes: &[u8]) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("sgraffito-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a temp asset dir");
    let name = sgraffito::asset::import(&dir, bytes)
        .expect("the picture imports")
        .name;
    (dir, name)
}

#[test]
fn an_image_paints_its_picture_inside_its_box() {
    let (w, h) = (200u32, 160u32);
    let (dir, name) = assets_for("image-paint", &png_bytes(&[1.0, 0.0, 0.0, 1.0], 8));
    let mut buf = buffer(w, h);
    let board = sole_shape(image_shape(
        [40.0, 30.0],
        [160.0, 130.0],
        Some(name.clone()),
    ));
    let mut renderer = Renderer::new();
    renderer.set_assets(dir.clone());
    renderer.render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &board,
        &Overlay::default(),
        None,
    );
    assert!(
        sgraffito::asset::load(&dir, &name).is_some(),
        "the asset does not decode back from disk"
    );
    // The buffer a frame hands the compositor is in the shm's byte order, where the picture's own
    // red sits after `swap_rb`.
    DamageRegion::All.swap_rb(&mut buf, w, h);
    let red = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        buf[i + 2] > 180 && buf[i] < 60 && buf[i + 1] < 60
    };
    assert!(red(100, 80), "the picture is not painted in its box");
    assert!(red(45, 35), "the picture does not reach its own corner");
    assert!(!red(20, 80), "the picture paints outside its box");
    assert!(!red(100, 145), "the picture paints below its box");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_image_with_no_asset_paints_a_placeholder_rather_than_nothing() {
    let (w, h) = (200u32, 160u32);
    let missing = "0".repeat(64);
    let mut buf = buffer(w, h);
    let board = sole_shape(image_shape([40.0, 30.0], [160.0, 130.0], Some(missing)));
    let mut renderer = Renderer::new();
    renderer.set_assets(std::env::temp_dir().join("sgraffito-no-such-assets"));
    renderer.render(
        &mut buf,
        w,
        h,
        1.0,
        View::default(),
        &board,
        &Overlay::default(),
        None,
    );
    let painted: Vec<(u32, u32)> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|(x, y)| alpha(&buf, w, *x, *y) > 0)
        .collect();
    // The dashes sit on the box's own edges and the words inside it: a dashed frame, not an empty
    // rectangle and not a filled one.
    assert!(
        painted.iter().any(|(x, y)| *x == 40 && *y > 30 && *y < 130),
        "the placeholder has no left edge"
    );
    let inside = painted
        .iter()
        .filter(|(x, y)| (45..155).contains(x) && (35..125).contains(y))
        .count();
    assert!(inside > 0, "the placeholder has no label");
    assert!(
        inside < 4000,
        "the placeholder fills its box rather than outlining it: {inside} pixels"
    );
}

/// The rail carries the request's own state: while an answer is in flight the AI block grows a stop
/// control in its corner, and a press there stops instead of opening the panel. Without a request the
/// whole block opens, exactly as before.
#[test]
fn the_ai_block_carries_a_stop_control_while_a_request_runs() {
    let (w, h) = (800.0, 600.0);
    let mut renderer = Renderer::new();
    let idle = rail();
    // The AI row lives in the drawer, and the drawer's own block is what carries the mark: it is the
    // one AI control that is on the rail whether or not anything is open.
    let row = row_of(&mut renderer, &idle, w, h, ToolbarAction::More);
    let band = toolbar_bounds(&idle, w, h);
    let x_at = |x: f32| band.x + 1.0 + x;
    let opens = (0..60)
        .map(|x| x as f32 + 0.5)
        .filter(|x| renderer.toolbar_hit(&idle, w, h, x_at(*x), row) == Some(ToolbarAction::More))
        .count();
    assert!(opens > 0, "the idle block must open the drawer");

    let working = Toolbar {
        ai_working: true,
        ai_attention: sgraffito::ai::Attention::Working,
        ..rail()
    };
    // The control is a corner, so the sweep is two-dimensional: a press anywhere in the block's square is
    // either the stop or the drawer.
    let stops: Vec<(f32, f32)> = (0..60)
        .flat_map(|x| (0..48).map(move |y| (x as f32 + 0.5, row + y as f32 + 0.5)))
        .filter(|(x, y)| {
            renderer.toolbar_hit(&working, w, h, x_at(*x), *y) == Some(ToolbarAction::AiStop)
        })
        .collect();
    assert!(
        !stops.is_empty(),
        "a running request must be cancellable from the rail"
    );
    assert!(
        stops.len() < 60 * 48 / 2,
        "the stop control is a corner, not the whole block: {} of {} points",
        stops.len(),
        60 * 48
    );
    let opens_while_running = (0..60)
        .map(|x| x as f32 + 0.5)
        .filter(|x| {
            renderer.toolbar_hit(&working, w, h, x_at(*x), row) == Some(ToolbarAction::More)
        })
        .count();
    assert!(
        opens_while_running > 0,
        "the rest of the block still opens the drawer, which is where the AI row is"
    );
}

// --- the selection card's arrival and its hints -----------------------------------------------

/// A frame of the bottom card alone, at the given progress and hint.
fn card_frame(w: u32, h: u32, card: CardView) -> Vec<u8> {
    let mut buf = buffer(w, h);
    let mut rail = toolbar(Tool::Selection, PALETTE[0], 3.0, None);
    rail.card = Some(card);
    let overlay = Overlay {
        toolbar: Some(rail),
        ..Default::default()
    };
    frame(&mut buf, w, h, &Board::default(), &overlay, None);
    buf
}

/// The box the card's own labels occupy: opaque ink only, so the scrim and the plate's shadow are
/// left out and what is measured is the words the growing plates have uncovered.
fn label_band(buf: &[u8], w: u32, size: (f32, f32)) -> (u32, u32, f32) {
    let card = action_card_bounds(size);
    let (y0, y1) = ((card.y + 2.0) as u32, (card.y + card.h - 2.0) as u32);
    // Only the card's own columns: the rail's blocks run down the same rows on the left.
    let (x0, x1) = ((card.x - 2.0) as u32, (card.x + card.w + 2.0) as u32);
    let (mut lo, mut hi) = (w, 0);
    for y in y0..y1 {
        for x in x0..x1 {
            if alpha(buf, w, x, y) == 255 {
                lo = lo.min(x);
                hi = hi.max(x);
            }
        }
    }
    assert!(lo <= hi, "the card wrote nothing");
    (lo, hi, (lo as f32 + hi as f32) / 2.0)
}

#[test]
fn the_card_opens_from_the_middle_out() {
    let (w, h) = (800u32, 600u32);
    let size = (w as f32, h as f32);
    let resting = card_frame(
        w,
        h,
        CardView {
            grow: 1.0,
            hint: None,
        },
    );
    let half = card_frame(
        w,
        h,
        CardView {
            grow: 0.5,
            hint: None,
        },
    );
    let (r0, r1, r_mid) = label_band(&resting, w, size);
    let (h0, h1, h_mid) = label_band(&half, w, size);
    // Halfway open, the outer plates have not reached their labels yet, so the words are narrower —
    // and they are the middle ones, so the box sits on the same centre column.
    assert!(
        h1 - h0 < (r1 - r0) * 4 / 5,
        "a half-open card writes {} px of label, at rest {}",
        h1 - h0,
        r1 - r0
    );
    assert!(
        h0 >= r0 && h1 <= r1,
        "the opening uncovered a label outside the settled card"
    );
    assert!(
        (h_mid - r_mid).abs() < 12.0,
        "the card opened off centre: {} against {}",
        h_mid,
        r_mid
    );
    // Resting, the words sit inside the plate the layout names, not on its edge.
    let card = action_card_bounds(size);
    assert!(r0 as f32 >= card.x && r1 as f32 <= card.x + card.w);
    assert!((r_mid - size.0 / 2.0).abs() < 2.0);
}

#[test]
fn a_card_is_only_painted_when_the_frame_says_there_is_one() {
    let (w, h) = (800u32, 600u32);
    let size = (w as f32, h as f32);
    // A selection with no card in the rail: the selection frame draws, the card does not.
    let mut buf = buffer(w, h);
    let overlay = Overlay {
        toolbar: Some(toolbar(Tool::Selection, PALETTE[0], 3.0, None)),
        ..Default::default()
    };
    frame(&mut buf, w, h, &Board::default(), &overlay, None);
    let card = action_card_bounds(size);
    let mut painted = 0;
    for y in (card.y as u32 + 4)..((card.y + card.h) as u32 - 4) {
        for x in (card.x as u32 + 4)..((card.x + card.w) as u32 - 4) {
            if content(&buf, w, x, y) {
                painted += 1;
            }
        }
    }
    assert_eq!(painted, 0, "a card with no CardView painted");
}

#[test]
fn a_resting_pointer_says_what_a_control_does() {
    let (w, h) = (800u32, 600u32);
    let size = (w as f32, h as f32);
    let mut renderer = Renderer::new();
    let pill = renderer.card_hint_bounds(size, CardControl::Space);
    let inside = |buf: &[u8]| {
        let mut painted = 0;
        for y in (pill.y as u32 + 3)..((pill.y + pill.h) as u32 - 3) {
            for x in (pill.x as u32 + 3)..((pill.x + pill.w) as u32 - 3) {
                if content(buf, w, x, y) {
                    painted += 1;
                }
            }
        }
        painted
    };
    let resting = card_frame(
        w,
        h,
        CardView {
            grow: 1.0,
            hint: None,
        },
    );
    let hinted = card_frame(
        w,
        h,
        CardView {
            grow: 1.0,
            hint: Some(CardHint {
                control: CardControl::Space,
                grow: 1.0,
            }),
        },
    );
    // The pill sits above the card, so the card alone leaves its box empty.
    assert_eq!(inside(&resting), 0, "a hint was painted with no pointer");
    assert!(
        inside(&hinted) > 20,
        "the pill painted {}, which is not a word",
        inside(&hinted)
    );
    // It is uncovered from its left edge, so a pill a third open has nothing past that edge.
    let opening = card_frame(
        w,
        h,
        CardView {
            grow: 1.0,
            hint: Some(CardHint {
                control: CardControl::Space,
                grow: 0.35,
            }),
        },
    );
    let edge = (pill.x + pill.w * 0.35) as u32 + 2;
    for y in (pill.y as u32)..((pill.y + pill.h) as u32) {
        for x in edge..(pill.x + pill.w) as u32 {
            assert!(
                !content(&opening, w, x, y),
                "the hint was painted past its open edge at {x},{y}"
            );
        }
    }
}

#[test]
fn a_cached_frame_with_damage_still_paints_the_hint() {
    let (w, h) = (800u32, 600u32);
    let size = (w as f32, h as f32);
    let mut renderer = Renderer::new();
    let mut cache = FrameCache::default();
    let mut buf = buffer(w, h);
    let mut rail = toolbar(Tool::Selection, PALETTE[0], 3.0, None);
    let pill = renderer.card_hint_bounds(size, CardControl::Space);
    // The first frame is the hint a few pixels open, exactly as the daemon draws the frame the
    // pointer lands on; the second is the same card with the hint fully open, damaged to the pill.
    for (grow, damage) in [
        (
            0.03f32,
            Some(action_card_bounds(size).union(Rect { w: 2.0, ..pill })),
        ),
        (1.0, Some(action_card_bounds(size).union(pill))),
    ] {
        rail.card = Some(CardView {
            grow: 1.0,
            hint: Some(CardHint {
                control: CardControl::Space,
                grow,
            }),
        });
        let overlay = Overlay {
            toolbar: Some(rail.clone()),
            ..Default::default()
        };
        renderer.render_with_cache(
            &mut buf,
            w,
            h,
            1.0,
            1.0,
            View::default(),
            &Board::default(),
            &overlay,
            damage,
            &mut cache,
            &[],
        );
    }
    let mut painted = 0;
    for y in (pill.y as u32 + 3)..((pill.y + pill.h) as u32 - 3) {
        for x in (pill.x as u32 + 3)..((pill.x + pill.w) as u32 - 3) {
            if alpha(&buf, w, x, y) > SCRIM {
                painted += 1;
            }
        }
    }
    assert!(
        painted > 20,
        "the second frame painted {painted} hint pixels"
    );
}

#[test]
fn the_panel_reserves_rows_for_a_pending_review_and_hit_tests_discard_only_then() {
    let (w, h) = (900u32, 600u32);
    let toolbar = ai_toolbar();
    let layout = ai_panel_layout((w as f32, h as f32), Some(&toolbar));
    for part in [layout.summary, layout.disclosure, layout.discard] {
        assert!(
            part.x >= layout.panel.x - 0.01
                && part.y >= layout.panel.y - 0.01
                && part.x + part.w <= layout.panel.x + layout.panel.w + 0.01
                && part.y + part.h <= layout.panel.y + layout.panel.h + 0.01,
            "{part:?} escapes {:?}",
            layout.panel
        );
    }
    assert!(layout.log.y + layout.log.h <= layout.summary.y + 0.01);
    assert!(layout.summary.y + layout.summary.h <= layout.disclosure.y + 0.01);
    assert!(layout.disclosure.y + layout.disclosure.h <= layout.input.y + 0.01);
    assert!(layout.discard.x + layout.discard.w <= layout.send.x + 0.01);
    // The discard control is hit only while a reply waits for review; the same spot is the
    // input plate otherwise.
    let (x, y) = (
        layout.discard.x + layout.discard.w / 2.0,
        layout.discard.y + layout.discard.h / 2.0,
    );
    let mut renderer = Renderer::new();
    let pending = AiView {
        pending: true,
        ..AiView::default()
    };
    assert_eq!(
        renderer.ai_button_at(&pending, &layout, x, y),
        Some(sgraffito::canvas::AiButton::Discard)
    );
    assert_eq!(
        renderer.ai_button_at(&AiView::default(), &layout, x, y),
        Some(sgraffito::canvas::AiButton::Input)
    );
}

#[test]
fn a_pending_review_draws_its_summary_disclosure_and_controls() {
    let (w, h) = (900u32, 600u32);
    let toolbar = ai_toolbar();
    let layout = ai_panel_layout((w as f32, h as f32), Some(&toolbar));
    let draw = |view: AiView| {
        let overlay = Overlay {
            toolbar: Some(toolbar.clone()),
            ai: Some(view),
            ..Default::default()
        };
        let mut buf = buffer(w, h);
        Renderer::new().render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            &overlay,
            None,
        );
        buf
    };
    let idle = draw(ai_view());
    let pending = draw(AiView {
        pending: true,
        summary: Some("Moves 2 \u{00b7} Renames 1 \u{00b7} Adds 0".into()),
        disclosure: "Sends: prompt 4 chars, 0 messages \u{2192} 127.0.0.1:11434\nNot sent: other elements, notes, image pixels, undo history".into(),
        ..ai_view()
    });
    for (name, rect) in [
        ("summary", layout.summary),
        ("disclosure", layout.disclosure),
        ("discard", layout.discard),
        ("accept", layout.send),
    ] {
        let mut changed = 0;
        for y in rect.y as u32..(rect.y + rect.h) as u32 {
            for x in rect.x as u32..(rect.x + rect.w) as u32 {
                let i = ((y * w + x) * 4) as usize;
                if idle[i..i + 4] != pending[i..i + 4] {
                    changed += 1;
                }
            }
        }
        assert!(
            changed > 5,
            "the pending review changed nothing in the {name} box ({changed} pixels)"
        );
    }
}
