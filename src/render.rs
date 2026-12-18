//! Frame composition: tiny-skia draws strokes and the eraser marker, cosmic-text draws text.
//!
//! `buf` is a tiny-skia premultiplied RGBA buffer already sized as logical size x scale.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use cosmic_text::{
    Attrs, Buffer, Color, Cursor, Family, FontSystem, Metrics, Shaping, Style as FontStyle,
    SwashCache, Weight, Wrap,
};
use tiny_skia::{
    Color as SkColor, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapMut, PixmapPaint,
    PremultipliedColorU8, Stroke as SkStroke, Transform,
};
use wayland_client::protocol::wl_shm::Format;

use crate::ai::burst_label;
use crate::canvas::{
    AiButton, AiView, Backdrop, Board, CardControl, CardHint, CardView, GRID_SPACING, Handle,
    ItemId, LINEAR_MIDPOINT, LiveConnector, NOTE_DATE_SIZE, NOTE_RADIUS, Note, Overlay, Palette,
    Rect, SELECT_HANDLE, SELECT_ROTATE_GAP, Shape, ShapeKind, Stroke, TextItem, TextOverlay, Tool,
    Toolbar, ToolbarAction, View, note_ink, parse_hex, rect_of, rotate_handle, selected_linear,
    selection_frame_with,
};
use crate::config;
use crate::config::{CardPosition, ToolbarPosition};
use crate::markdown;
use crate::sketch::{self, Seg};
/// Radius of the eraser marker circle, in logical pixels.
const ERASER_MARKER_RADIUS: f32 = 8.0;
/// The edit-mode toolbar: a rail of square blocks docked to one edge of the output, in the macOS
/// HUD idiom, built around the 13 pt control size the HIG gives as the macOS default. All of it
/// is logical pixels.
///
/// A left or right edge gives a vertical column of blocks; a top or bottom edge gives a horizontal
/// row. The blocks themselves stay upright — an icon or a label is never rotated — and every panel
/// opens across the rail toward the interior. The default is the left edge (the side measured
/// fastest for toolbar targets), with its vertical centre at the optical centre, roughly 5% above
/// the geometric centre, where the gaze rests.
const TOOLBAR_MARGIN: f32 = 18.0;
const TOOLBAR_CENTRE: f32 = 0.45;
/// Side of one block: the rail is a column or row of these, above the HIG's minimum pointer target.
const TOOLBAR_BLOCK: f32 = 30.0;
/// Between two blocks of the same group.
const TOOLBAR_GAP: f32 = 4.0;
/// Between two groups: the palette, the tools, the size control, `Esc`.
const TOOLBAR_GROUP_GAP: f32 = 10.0;
/// Around the whole column.
const TOOLBAR_PAD: f32 = 6.0;
const TOOLBAR_RADIUS: f32 = 8.0;
const TOOLBAR_HAIRLINE: f32 = 1.0;
/// The move button's width and height, in logical pixels. The width fits its label with the same
/// padding the rail's capsules use.
const MOVE_BUTTON_W: f32 = 150.0;
const MOVE_BUTTON_H: f32 = 30.0;
/// One size for every piece of text a block carries — its label, and the size readout's number:
/// the HIG's 13 pt macOS control size, so they share a size and a baseline instead of being matched
/// by eye. An icon is geometry rather than text and is not sized by this.
const TOOLBAR_TEXT_SIZE: f32 = 13.0;
/// The key a block carries on its face: 7 pt is the smallest size that still reads at scale 1, and
/// the badge is inset into the corner the icon leaves free rather than centred over the picture.
const BADGE_TEXT_SIZE: f32 = 7.0;
/// How far the badge is inset from the square's left and bottom edges, so the glyph sits inside the
/// rounded corner instead of touching the hairline.
const BADGE_INSET: f32 = 3.0;
/// The box a badged block draws its icon in: smaller than an unbadged icon's, and moved up and to
/// the right, because the badge owns the bottom-left corner. The two boxes never touch, so a badge
/// cannot be mistaken for part of the icon.
const BADGE_ICON_SIDE: f32 = 13.0;
const BADGE_ICON_TOP: f32 = 3.0;
/// How far the block and the meaning of a stretched block are kept apart.
const TOOLBAR_LABEL_GAP: f32 = 6.0;
/// Space between the rail's own plate and a hover caption's pill: the rail keeps its padding around the
/// block, and the pill stands one card-hint gap clear of the plate it would otherwise touch.
const CAPTION_CLEARANCE: f32 = TOOLBAR_PAD + CARD_HINT_GAP;
/// Padding after a label, so text never touches the capsule's edge.
const TOOLBAR_LABEL_PAD: f32 = 12.0;
/// Stroke width of an icon and the inset between it and the edge of its block, in logical pixels.
/// An icon is a picture, so it is drawn heavier than the interface's hairline: one device pixel of
/// a 30 pt square does not read as a picture at scale 1.
const ICON_STROKE: f32 = 1.5;
const ICON_INSET: f32 = 7.0;
/// Widest stretched block the damage accounting reserves room for, and the ceiling a label has
/// to fit: the width of a block depends on the font, so the damage reserves this strip instead
/// of the drawn rail. The strip is damaged whenever the rail changes, and joins a transient
/// damage box that reaches it. It also holds the line the `more` block shows while the pointer is
/// on it, which names the drawer's controls — seven of them now — so the room is the first
/// control's phrase plus the rest's, and a phrase that does not fit is not drawn rather than drawn
/// outside the box.
const TOOLBAR_RESERVE: f32 = 380.0;
/// How far the drawer's column starts from the rail's.
const TOOLBAR_DRAWER_X: f32 = TOOLBAR_BLOCK + TOOLBAR_GAP;
/// The outer edge of a panel card: clear of the rail's plate, with the same gap the colour card uses.
const TOOLBAR_PANEL_X: f32 = TOOLBAR_BLOCK + TOOLBAR_PAD + TOOLBAR_GAP;
/// The first column of blocks inside that panel card, one pad in from its edge.
const TOOLBAR_PANEL_ROW_X: f32 = TOOLBAR_PANEL_X + TOOLBAR_PAD;
const TOOLBAR_CACHE_CAP: usize = 16;
/// `#rrggbbaa`. The block fill stands in for a HUD material: a `wl_shm` layer surface cannot be
/// blurred, so there is translucency but no real vibrancy. The alpha is the opacity that keeps
/// a secondary label above 4.5:1 over any wallpaper; darken it rather than lighten it.
const TOOLBAR_BLOCK_FILL: &str = "#1c1c1ce6";
const TOOLBAR_BLOCK_EDGE: &str = "#ffffff26";
/// macOS system accent, used for the armed tool's block and the active colour's ring.
const TOOLBAR_ACCENT: &str = "#0a84ffff";
/// The rail's word that an answer has arrived unread, and that one failed: the same green and red the
/// palette gives a note and an alert, so the rail introduces no colour of its own.
const AI_DONE: &str = "#2ec27eff";
const AI_FAILED: &str = "#e01b24ff";
/// `#rrggbbaa`. The scrim an edit-mode frame is painted on: black at 90% opacity over the whole
/// output, under the annotations and the rail, so what is behind the surface — the wallpaper and the
/// user's other windows — is dimmed and the content on the surface is what can be read. Locked mode
/// paints none of it: that surface sits below ordinary windows, so a scrim there would dim the
/// wallpaper the annotations are read against and hide nothing.
const SCRIM_FILL: &str = "#000000e6";
/// The scrim's alpha, for the tests that have to tell content from the scrim a frame is painted on.
pub const SCRIM_ALPHA: u8 = 0xCC;
/// A 24-point cell, the common dot-grid spacing in drawing and note products (and three 8-point
/// steps); the line is one logical pixel, the dot two. The spacing itself is shared with the snap.
const BACKDROP_LINE: f32 = 1.0;
const BACKDROP_DOT: f32 = 2.0;
/// Mid-grey at partial opacity: visible over a light wallpaper and over a dark one, without
/// pretending to be content.
const BACKDROP_GRID_COLOR: &str = "#80808066";
const BACKDROP_DOT_COLOR: &str = "#80808099";
/// `#rrggbbaa`. The plate the rail sits on: black at 90% opacity, behind every block so the gaps
/// between them do not show the wallpaper at full strength and the rail reads as one control over
/// bright content drawn under it. Over the edit-mode scrim it reads as 99% black against the
/// scrim's 90%.
const TOOLBAR_PLATE_FILL: &str = "#000000e6";
/// The colour of whatever a block draws on itself: an icon, or the size readout's number.
const TOOLBAR_FOREGROUND: &str = "#ffffffee";
const TOOLBAR_LABEL_TEXT: &str = "#ebebf59e";
const TOOLBAR_SWATCH_EDGE: &str = "#ffffff4d";
/// `#rrggbbaa`. The wash the fill swatch wears when the hand holds no fill. A swatch with nothing in it
/// still has to read as a swatch: on the plate's black a square filled with the plate colour and crossed
/// out looked like a disabled button rather than a colour that happens to be transparent.
const TOOLBAR_NO_FILL_FILL: &str = "#ffffff2e";
/// The wash a hovered button of a board's row takes. White rather than the accent: on the row of the
/// board this screen shows the capsule is accent-filled, and an accent ring there is invisible.
const TOOLBAR_HOVER_FILL: &str = "#ffffff3d";
/// The block under a press. The accent at a little over half opacity, close to the selected fill
/// without claiming to be it: a press is a step between hovering and being selected, and a block whose
/// action opens a panel would otherwise go bare for as long as it is held.
const TOOLBAR_PRESS_FILL: &str = "#0a84ff8c";
const TOOLBAR_CARD_EDGE: &str = "#ffffff59";
const TOOLBAR_CARD_SHADOW: &str = "#00000073";
pub const TOOLBAR_SHADOW_REACH: f32 = 2.0;
/// How far inside its cell a hovered button's outline sits, so it never touches the row's edge.
const TOOLBAR_HOVER_INSET: f32 = 2.0;
const UNDERLINE_HEIGHT: f32 = 1.5;
const CURSOR_WIDTH: f32 = 2.0;
const LINE_HEIGHT_SCALE: f32 = 1.2;

/// What a block shows on its face. Exactly one of these is set: an icon of what the control does, a
/// colour, or a value. A colour chip and the size readout are not functions, so they carry no icon.
#[derive(Debug, Clone, PartialEq)]
enum Mark {
    Icon(Icon),
    /// Palette index of a colour chip.
    Swatch(usize),
    /// The fill colour in hand, by palette index. `None` is no fill, drawn as a crossed-out square:
    /// the one face a colour cannot show for itself.
    Fill(Option<usize>),
    /// A search result's line, split into runs: `true` marks the characters the query matched, which
    /// the row paints in the accent instead of the label colour.
    Hit(Vec<(String, bool)>),
    /// A value as a bare number.
    Value(String),
    /// Nothing on its face: a row of names has nothing to show but the name, and a repeated glyph beside
    /// every one of them is an icon the reader has to identify before they can read the list.
    None,
}

/// The rail's icon set. Every one is drawn as geometry, never as a glyph: a symbol font is a
/// coverage gamble that fails as a tofu box on a machine whose fonts differ from this one.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Icon {
    Pen,
    Eraser,
    Bucket,
    Text,
    Selection,
    Circle,
    Rect,
    Diamond,
    Line,
    Arrow,
    Smaller,
    Larger,
    Cross,
    Pencil,
    Lock,
    Hand,
    Note,
    More,
    Scrim,
    /// The boards panel's block, and a board in its list.
    Board,
    /// `new board`.
    Plus,
    /// Every screen sharing one board.
    Shared,
    /// The link row: two chain links.
    Link,
    /// A rounded elbow for the edges toggle.
    Round,
    /// Undo and redo arrows for the history cards.
    Undo,
    Redo,
    /// No backdrop: an empty square.
    Clear,
    /// A square grid.
    Grid,
    /// A dot matrix.
    Dots,
    /// The keyword search: a magnifier.
    Find,
    /// The AI panel: a four-point sparkle.
    Sparkle,
}

/// What a canvas coordinate has to be multiplied by to become a device pixel: the output's scale, and
/// the view. One value for both, because every draw site needs both and passing them separately is how
/// they drift apart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    pub scale: f32,
    pub view: View,
}

impl Screen {
    /// A canvas point in device pixels.
    fn point(self, p: [f32; 2]) -> [f32; 2] {
        let s = self.view.to_screen(p);
        [s[0] * self.scale, s[1] * self.scale]
    }

    /// A canvas length in device pixels: a pen width, a text size, an element's box.
    fn len(self, l: f32) -> f32 {
        l * self.view.zoom * self.scale
    }

    /// A **screen** rectangle in device pixels: the zoom is already in it, which is what the
    /// selection frame carries because its handles are interface-sized.
    fn ui_rect(self, r: Rect) -> Rect {
        Rect {
            x: r.x * self.scale,
            y: r.y * self.scale,
            w: r.w * self.scale,
            h: r.h * self.scale,
        }
    }

    /// A canvas rectangle in device pixels.
    fn rect(self, r: Rect) -> Rect {
        let origin = self.point([r.x, r.y]);
        Rect {
            x: origin[0],
            y: origin[1],
            w: self.len(r.w),
            h: self.len(r.h),
        }
    }

    /// A length that belongs to the interface rather than to the canvas — a handle, a hairline — in
    /// device pixels. It ignores the zoom, so a control is the same size at every zoom.
    fn ui(self, l: f32) -> f32 {
        l * self.scale
    }
}

/// One block of the rail: what it shows when the pointer is elsewhere, what it says when the
/// pointer is on it, and what clicking it does.
#[derive(Clone)]
struct Block {
    mark: Mark,
    /// 0 for the rail, 1 for the drawer beside it. The drawer is a second column, so a control in it
    /// needs no layout machinery of its own.
    column: u8,
    /// What the stretched block says: what the control does, and the key that does the same thing.
    /// Built by [`labelled`], so an action cannot be added without its text naming its key.
    label: String,
    /// The control a press applies. Every block has one, the width readout included: its action opens
    /// the list of steps rather than stepping.
    action: Option<ToolbarAction>,
    /// The armed tool's block, or the active colour's swatch: drawn with the accent.
    active: bool,
    /// Gap under the block, in column coordinates.
    gap: f32,
}

/// The key a control applies, as it is written in a stretched block's text.
fn key_of(action: ToolbarAction) -> Option<&'static str> {
    Some(match action {
        ToolbarAction::Tool(tool) => tool.key(),
        ToolbarAction::More => "M",
        ToolbarAction::Scrim => "Shift+B",
        // The panel's own rows are picks out of the list the block opens, so they name that block's key.
        ToolbarAction::Boards
        | ToolbarAction::Board(_)
        | ToolbarAction::NewBoard
        | ToolbarAction::AskDeleteBoard(_)
        | ToolbarAction::DeleteBoard(_)
        | ToolbarAction::RenameBoard(_) => "C",
        ToolbarAction::CancelDeleteBoard => return None,
        ToolbarAction::Shared => "F",
        ToolbarAction::Ai => "I",
        // A stop control has no key of its own: stopping is what the send block does while an answer
        // streams, and this is the same act from the rail.
        ToolbarAction::AiStop => return None,
        ToolbarAction::Link | ToolbarAction::Round => return None,
        ToolbarAction::Backdrop(_) => return None,
        // The fill colours have no key: the swatch and its strip are the whole way in, as the
        // background palette has no key in the editor this one is modelled on.
        ToolbarAction::FillColor(_) => return None,
        // The search's own row, and the key that opens it.
        ToolbarAction::Search => "/",
        ToolbarAction::SearchPick(_) => return None,
        ToolbarAction::Color(index) => ["1", "2", "3", "4", "5"].get(index).copied().unwrap_or("?"),
        ToolbarAction::SizeStep(dir) => {
            if dir < 0.0 {
                "["
            } else {
                "]"
            }
        }
        ToolbarAction::Lock => "Esc",
        // No block shows these yet; if one does, its text names the key that does the same thing.
        ToolbarAction::Undo => "Ctrl+Z",
        ToolbarAction::Redo => "Ctrl+Shift+Z",
        // The width readout has no key: hovering it is the way in, and the steps it opens carry `[` and `]`.
        ToolbarAction::Size => return None,
    })
}

/// What a block says when the pointer is on it, ending with the key that applies the same thing.
fn labelled(action: ToolbarAction, what: &str) -> String {
    match key_of(action) {
        Some(key) => format!("{what} ({key})"),
        None => what.to_string(),
    }
}

/// The key a block shows on its face: its **primary** shortcut, and only when that shortcut is a
/// single key. A board row names the key that opened its list rather than a key of its own, and a
/// chord such as `Ctrl+Shift+Z` or an alternate binding is no face mark — the stretched capsule
/// still states it in full, which is where every key, primary or alternate, is taught.
fn badge_of(action: ToolbarAction) -> Option<&'static str> {
    if matches!(
        action,
        ToolbarAction::Board(_)
            | ToolbarAction::NewBoard
            | ToolbarAction::AskDeleteBoard(_)
            | ToolbarAction::DeleteBoard(_)
            | ToolbarAction::RenameBoard(_)
    ) {
        return None;
    }
    let key = key_of(action)?;
    (!key.contains('+')).then_some(key)
}

/// Where a block's text starts, in logical screen coordinates, given the capsule it sits in. Text
/// always reads left to right: it starts after the block's own square, and on a right-docked rail,
/// where the square is the capsule's right end, it ends before it instead.
fn label_origin(
    position: crate::config::ToolbarPosition,
    capsule: Rect,
    bare: bool,
    text_width: f32,
) -> f32 {
    let pad = if bare {
        TOOLBAR_LABEL_PAD
    } else {
        TOOLBAR_BLOCK + TOOLBAR_LABEL_GAP
    };
    if position == crate::config::ToolbarPosition::Right {
        capsule.x + capsule.w - pad - text_width
    } else {
        capsule.x + pad
    }
}

/// A three-quarter-block rule between the rail's families: colour chips, the tools, and `more tools`.
const RAIL_SEPARATOR: f32 = TOOLBAR_BLOCK * 0.75;

fn separates(previous: Option<ToolbarAction>, current: Option<ToolbarAction>) -> bool {
    let palette = |action: Option<ToolbarAction>| {
        matches!(
            action,
            Some(ToolbarAction::Color(_)) | Some(ToolbarAction::FillColor(_))
        )
    };
    (palette(previous) && !palette(current)) || matches!(current, Some(ToolbarAction::More))
}

fn draw_rail_separators(
    pixmap: &mut PixmapMut,
    pill: &ToolbarPill,
    origin: (f32, f32),
    position: ToolbarPosition,
    scale: f32,
) {
    let mut previous: Option<Option<ToolbarAction>> = None;
    for control in pill.controls.iter().filter(|c| c.block.column == 0) {
        if let Some(previous_action) = previous {
            let boundary = separates(previous_action, control.block.action);
            if boundary {
                // Measure from the following button, so the colour rule and the `more tools` rule
                // keep the same clearance even if their surrounding gaps differ.
                let along = control.along - TOOLBAR_GROUP_GAP / 2.0;
                let across = TOOLBAR_BLOCK / 2.0;
                let (x, y) = position.point(origin, along, across);
                let (x, y) = (x * scale, y * scale);
                let c = parse_hex(TOOLBAR_CARD_EDGE);
                let color = Color::rgba(c[0], c[1], c[2], c[3]);
                let thin = scale.max(1.0);
                if position.horizontal() {
                    fill(
                        pixmap,
                        x - thin / 2.0,
                        y - RAIL_SEPARATOR * scale / 2.0,
                        thin,
                        RAIL_SEPARATOR * scale,
                        color,
                    );
                } else {
                    fill(
                        pixmap,
                        x - RAIL_SEPARATOR * scale / 2.0,
                        y - thin / 2.0,
                        RAIL_SEPARATOR * scale,
                        thin,
                        color,
                    );
                }
            }
        }
        previous = Some(control.block.action);
    }
}

/// The controls that fill the rail from the top and fold into the drawer when there is no room for them: the
/// palette, the tools and the size group, in their own order.
fn rail_candidates(toolbar: &Toolbar) -> Vec<Block> {
    let colors = &config::current().colors;
    let active = colors
        .iter()
        .position(|color| color == &toolbar.color)
        .unwrap_or(0);
    // Two swatches on the rail: the stroke colour in hand and the fill colour in hand. The other
    // four of each live in the flyout that opens when the pointer is on the swatch, or — stroke only —
    // when a colour key just changed the active one.
    let mut blocks: Vec<Block> = vec![
        Block {
            mark: Mark::Swatch(active),
            column: 0,
            label: labelled(ToolbarAction::Color(active), "current colour"),
            action: Some(ToolbarAction::Color(active)),
            active: true,
            gap: TOOLBAR_GAP,
        },
        // The fill swatch always has a face: a crossed-out square when the hand holds no fill, so the
        // control states its state instead of reading as an empty block.
        Block {
            mark: Mark::Fill(toolbar.fill),
            column: 0,
            label: match toolbar.fill {
                Some(index) => format!("fill colour {}", index + 1),
                None => "no fill".to_string(),
            },
            action: Some(ToolbarAction::FillColor(toolbar.fill)),
            active: toolbar.fill.is_some(),
            gap: TOOLBAR_GROUP_GAP,
        },
    ];
    for (tool, label) in [
        (Tool::Pen, "pen"),
        (Tool::Eraser, "eraser"),
        (Tool::Text, "text: click to place"),
        (Tool::Selection, "select: drag to move"),
        (Tool::Circle, "circle"),
        (Tool::Rect, "rectangle"),
        (Tool::Diamond, "diamond"),
        (Tool::Line, "line"),
        (Tool::Arrow, "arrow"),
        (Tool::Hand, "hand: drag to pan"),
        (Tool::Note, "note"),
    ] {
        blocks.push(Block {
            mark: Mark::Icon(tool_icon(tool).expect("every rail tool has an icon")),
            column: 0,
            label: labelled(ToolbarAction::Tool(tool), label),
            action: Some(ToolbarAction::Tool(tool)),
            active: toolbar.tool == tool,
            gap: TOOLBAR_GAP,
        });
    }
    let last = blocks.len() - 1;
    blocks[last].gap = TOOLBAR_GROUP_GAP;
    blocks.push(Block {
        mark: Mark::Value(format!("{:.0}", toolbar.size)),
        column: 0,
        // A control with no label: its value is its face, and a click opens the steps' own list.
        label: String::new(),
        action: Some(ToolbarAction::Size),
        active: false,
        gap: TOOLBAR_GROUP_GAP,
    });
    blocks
}

/// The search card: the field it is typed in, then one row per hit. The field's own text is the block's
/// label, so the caret is measured where the same text is drawn.
fn search_rows(toolbar: &Toolbar) -> Vec<Block> {
    let Some(search) = &toolbar.search else {
        return Vec::new();
    };
    let mut rows = vec![Block {
        mark: Mark::None,
        column: 1,
        label: search.query.text.clone(),
        action: Some(ToolbarAction::Search),
        active: false,
        gap: TOOLBAR_GAP,
    }];
    // The card is a window like the boards list: it shows the hits from `scroll` on, and the panel's own
    // room truncates the rest.
    rows.extend(
        search
            .hits
            .iter()
            .enumerate()
            .skip(search.scroll)
            .map(|(index, hit)| Block {
                mark: Mark::Hit(hit_runs(hit)),
                column: 1,
                label: hit.preview.clone(),
                action: Some(ToolbarAction::SearchPick(index)),
                active: index == search.focus,
                gap: TOOLBAR_GAP,
            }),
    );
    rows
}

/// A hit's preview split into the runs the row paints: everything before the match, the match, and the
/// rest, dropping the empty ones.
fn hit_runs(hit: &crate::canvas::SearchHit) -> Vec<(String, bool)> {
    let chars: Vec<char> = hit.preview.chars().collect();
    let at = hit.at.min(chars.len());
    let end = (at + hit.len).min(chars.len());
    [
        (chars[..at].iter().collect::<String>(), false),
        (chars[at..end].iter().collect::<String>(), true),
        (chars[end..].iter().collect::<String>(), false),
    ]
    .into_iter()
    .filter(|(text, _)| !text.is_empty())
    .collect()
}

/// The foot of the rail: the way into the panels and the way out of edit mode. It is always on the rail
/// whatever the output's height, because a short output must still be able to reach its boards and leave.
fn foot_blocks() -> Vec<Block> {
    vec![
        // Boards are their own group: what is drawn on the wallpaper is one thing, which document it belongs
        // to another, so the block that lists them sits apart from the tools rather than among them. No state
        // mark while its panel is open, for the same reason `more` takes none: the panel is that state, and a
        // second signal would put two accented blocks on the screen at once.
        Block {
            mark: Mark::Icon(Icon::Board),
            column: 0,
            label: labelled(ToolbarAction::Boards, "boards"),
            action: Some(ToolbarAction::Boards),
            active: false,
            gap: TOOLBAR_GROUP_GAP,
        },
        // The block that opens the drawer sits at the foot of the rail and before `Esc`, so the rail's order
        // and its "Esc is last" property are unchanged. No state mark while the panel is open: the accent
        // means the item that is on in the list it belongs to — the armed tool, the active colour, and inside
        // the panel the control that is on — while a block that has opened a list is not armed at all.
        Block {
            mark: Mark::Icon(Icon::More),
            column: 0,
            label: labelled(ToolbarAction::More, "more tools"),
            action: Some(ToolbarAction::More),
            active: false,
            gap: TOOLBAR_GAP,
        },
        Block {
            mark: Mark::Icon(Icon::Lock),
            column: 0,
            label: labelled(ToolbarAction::Lock, "cancel, then lock"),
            action: Some(ToolbarAction::Lock),
            active: false,
            gap: 0.0,
        },
    ]
}

/// The height of a sequence of blocks: the pads, every block, and the gap under it — the last block's gap is
/// the column's own bottom padding, so it is not counted twice.
fn column_of(blocks: &[Block]) -> f32 {
    2.0 * TOOLBAR_PAD
        + blocks
            .iter()
            .map(|block| TOOLBAR_BLOCK + block.gap)
            .sum::<f32>()
}

/// The blocks that fit on an output of this height, and the ones that do not. The foot always stays; the
/// candidates fill from the top while they fit, and a block that does not fit is a row of the drawer instead —
/// the rail has no scrolling and no way to reach what hangs past the edge of the output.
fn fitted_blocks(toolbar: &Toolbar, surface: f32) -> (Vec<Block>, Vec<Block>) {
    let room = (surface - 2.0 * TOOLBAR_MARGIN).max(0.0);
    let foot = foot_blocks();
    let foot_h: f32 = foot
        .iter()
        .map(|block| TOOLBAR_BLOCK + block.gap)
        .sum::<f32>();
    let mut rail: Vec<Block> = Vec::new();
    let mut overflow: Vec<Block> = Vec::new();
    let mut used = 2.0 * TOOLBAR_PAD + foot_h;
    for block in rail_candidates(toolbar) {
        let next = used + TOOLBAR_BLOCK + block.gap;
        if overflow.is_empty() && next <= room {
            used = next;
            rail.push(block);
        } else {
            overflow.push(block);
        }
    }
    rail.extend(foot);
    // A drawer tool that is armed is the rail's `more` block for the moment: its icon replaces the
    // ellipsis and the block takes the same accent an armed tool would. Choosing any other tool
    // puts the ellipsis back because this is recomputed from the current toolbar every frame.
    if let Some(icon) = drawer_tool_icon(toolbar, &overflow)
        && let Some(block) = rail
            .iter_mut()
            .find(|block| block.action == Some(ToolbarAction::More))
    {
        block.mark = Mark::Icon(icon);
        block.active = true;
    }
    (rail, overflow)
}

/// The icon a drawer tool shows on the `more` block while it is armed. Overflow tools are real
/// tools on a short output, and the bucket lives in the drawer on every output; both count.
fn drawer_tool_icon(toolbar: &Toolbar, overflow: &[Block]) -> Option<Icon> {
    let action = ToolbarAction::Tool(toolbar.tool);
    if overflow.iter().any(|block| block.action == Some(action)) || DRAWER.contains(&action) {
        tool_icon(toolbar.tool)
    } else {
        None
    }
}

/// The rail icon for a tool. The bucket is the only tool that does not sit on the rail by default,
/// but the same table lets an overflowed tool keep its face on the `more` block.
fn tool_icon(tool: Tool) -> Option<Icon> {
    Some(match tool {
        Tool::Pen => Icon::Pen,
        Tool::Eraser => Icon::Eraser,
        Tool::Bucket => Icon::Bucket,
        Tool::Text => Icon::Text,
        Tool::Selection => Icon::Selection,
        Tool::Circle => Icon::Circle,
        Tool::Rect => Icon::Rect,
        Tool::Diamond => Icon::Diamond,
        Tool::Line => Icon::Line,
        Tool::Arrow => Icon::Arrow,
        Tool::Hand => Icon::Hand,
        Tool::Note => Icon::Note,
    })
}

/// How many rows of a panel fit an output. A row past the edge can be neither clicked nor repainted, and a
/// short output folds the rail's overflow into a drawer that is easily taller than the rail itself, so the
/// panel keeps the rows nearest its block and the rest stay on their keys.
fn panel_room(surface: f32) -> usize {
    let usable = (surface - 2.0 * TOOLBAR_MARGIN - 2.0 * TOOLBAR_PAD).max(0.0);
    ((usable / (TOOLBAR_BLOCK + TOOLBAR_GAP)) as usize).max(1)
}

/// The row of the block that opened the panel, in the rail's own coordinates: walking the column is how the
/// panel is anchored, and both the frame and the box the rail declares have to walk it the same way.
fn owner_row(rail: &[Block], owner: ToolbarAction) -> Option<f32> {
    let mut y = TOOLBAR_PAD;
    for block in rail {
        if block.action == Some(owner) {
            return Some(y);
        }
        y += TOOLBAR_BLOCK + block.gap;
    }
    None
}

/// A rectangle in the rail's own coordinates: `along` runs down a left/right rail or across a
/// top/bottom one, and `across` runs from the rail's edge toward the interior of the output. Keeping
/// the layout in these terms is what lets one set of block positions serve all four edges.
#[derive(Debug, Clone, Copy)]
struct RailRect {
    along: f32,
    across: f32,
    along_extent: f32,
    across_extent: f32,
}

impl ToolbarPosition {
    /// The output dimension the rail is laid out along: the height of a side rail, the width of one
    /// at the top or bottom.
    fn along_surface(self, surface: (f32, f32)) -> f32 {
        if self.horizontal() {
            surface.0
        } else {
            surface.1
        }
    }

    /// The output dimension across the rail: the width of a side rail, the height of one at the
    /// top or bottom. Panels stack their rows across the rail, so this is the room they have.
    fn across_surface(self, surface: (f32, f32)) -> f32 {
        if self.horizontal() {
            surface.1
        } else {
            surface.0
        }
    }

    /// Where the rail's local origin — the start of its blocks, at the inner face of its plate —
    /// sits on the output. The rail's centre is at the optical centre of the edge it is docked to.
    fn origin(self, surface: (f32, f32), column: f32) -> (f32, f32) {
        // The plate reaches one pad outside the blocks, so keeping the plate's outer edge at
        // TOOLBAR_MARGIN means moving the origin in by that pad. The rail then floats instead of
        // sitting flush against the output.
        let edge = TOOLBAR_MARGIN + TOOLBAR_PAD;
        if self.horizontal() {
            (
                (surface.0 * TOOLBAR_CENTRE - column / 2.0).max(edge),
                match self {
                    ToolbarPosition::Top => edge,
                    _ => surface.1 - edge,
                },
            )
        } else {
            (
                match self {
                    ToolbarPosition::Left => edge,
                    _ => surface.0 - edge,
                },
                (surface.1 * TOOLBAR_CENTRE - column / 2.0).max(edge),
            )
        }
    }

    /// A local rectangle on the output. The across axis always points inward, so the same layout
    /// opens toward the interior on every edge.
    fn place(self, origin: (f32, f32), r: RailRect) -> Rect {
        match self {
            ToolbarPosition::Left => Rect {
                x: origin.0 + r.across,
                y: origin.1 + r.along,
                w: r.across_extent,
                h: r.along_extent,
            },
            ToolbarPosition::Right => Rect {
                x: origin.0 - r.across - r.across_extent,
                y: origin.1 + r.along,
                w: r.across_extent,
                h: r.along_extent,
            },
            ToolbarPosition::Top => Rect {
                x: origin.0 + r.along,
                y: origin.1 + r.across,
                w: r.along_extent,
                h: r.across_extent,
            },
            ToolbarPosition::Bottom => Rect {
                x: origin.0 + r.along,
                y: origin.1 - r.across - r.across_extent,
                w: r.along_extent,
                h: r.across_extent,
            },
        }
    }

    /// A local point on the output.
    fn point(self, origin: (f32, f32), along: f32, across: f32) -> (f32, f32) {
        match self {
            ToolbarPosition::Left => (origin.0 + across, origin.1 + along),
            ToolbarPosition::Right => (origin.0 - across, origin.1 + along),
            ToolbarPosition::Top => (origin.0 + along, origin.1 + across),
            ToolbarPosition::Bottom => (origin.0 + along, origin.1 - across),
        }
    }

    /// A pointer position in the rail's local coordinates.
    fn to_local(self, origin: (f32, f32), x: f32, y: f32) -> (f32, f32) {
        match self {
            ToolbarPosition::Left => (y - origin.1, x - origin.0),
            ToolbarPosition::Right => (y - origin.1, origin.0 - x),
            ToolbarPosition::Top => (x - origin.0, y - origin.1),
            ToolbarPosition::Bottom => (x - origin.0, origin.1 - y),
        }
    }
}

/// The rail and its open panel on one output, decided once: the fitted column, the panel's own rows and plate,
/// and the extent the two reach together — what the frame paints, what the hit test accepts and what a frame
/// that repaints only the rail damages. Pure: no text is measured here, so a damage box can be worked out
/// without drawing, and the frame and the box cannot disagree about how much there is.
struct RailLayout {
    /// The rail's own blocks: the candidates that fit, then the foot.
    rail: Vec<Block>,
    /// The controls the rail had no room for, in the rail's order.
    overflow: Vec<Block>,
    /// Length of the rail's own column, along the rail's axis.
    column: f32,
    /// The open panel's owner, its rows and its box, when one is open.
    panel: Option<(ToolbarAction, Vec<Block>, RailRect)>,
    /// How far the rail and its panel reach along the rail's axis.
    reach: f32,
}

fn rail_layout(toolbar: &Toolbar, surface: (f32, f32), position: ToolbarPosition) -> RailLayout {
    let along_surface = position.along_surface(surface);
    let (rail, overflow) = fitted_blocks(toolbar, along_surface);
    let column = column_of(&rail);
    let panel_surface = if position.horizontal() {
        position.across_surface(surface)
    } else {
        along_surface
    };
    let Some((owner, rows)) = open_panel(toolbar, &overflow, panel_room(panel_surface)) else {
        return RailLayout {
            rail,
            overflow,
            column,
            panel: None,
            reach: column,
        };
    };
    let rows_h = rows
        .iter()
        .map(|block| TOOLBAR_BLOCK + block.gap)
        .sum::<f32>()
        - rows.first().map_or(0.0, |block| block.gap);
    let owner_along = owner_row(&rail, owner).unwrap_or(TOOLBAR_PAD);
    // One row is level with the block that opened the panel and the rest grow away from it: down the
    // column while they fit, up when they do not. A top or bottom rail drops its menu from the block
    // itself, with each row ending under it, so the walk from the block into the list is direct.
    let along = if position.horizontal() || owner_along + rows_h <= column - TOOLBAR_PAD {
        owner_along
    } else {
        (owner_along + TOOLBAR_BLOCK - rows_h).max(TOOLBAR_PAD)
    };
    let plate = if position.horizontal() {
        // A top or bottom rail's panel drops down (or rises, from the bottom edge) as a menu: its
        // rows stack across the rail, each right-aligned under the block that opened it and with the
        // room a stretched block may take along the rail. The strip is kept inside the output.
        let origin = position.origin(surface, column);
        let room = (along_surface - TOOLBAR_MARGIN - origin.0).max(0.0);
        let width = room.min(TOOLBAR_RESERVE);
        let start = (along + TOOLBAR_BLOCK - width)
            .max(0.0)
            .min((room - width).max(0.0));
        RailRect {
            along: start,
            across: TOOLBAR_PANEL_X,
            along_extent: width,
            across_extent: rows_h + 2.0 * TOOLBAR_PAD,
        }
    } else {
        RailRect {
            along: along - TOOLBAR_PAD,
            across: TOOLBAR_PANEL_X,
            along_extent: rows_h + 2.0 * TOOLBAR_PAD,
            across_extent: TOOLBAR_RESERVE - TOOLBAR_PANEL_X,
        }
    };
    let reach = (plate.along + plate.along_extent).max(column);
    // A top or bottom rail's capsule grows along the rail, past its own last block; the hit test's
    // early bound has to reach as far as a capsule may.
    let reach = if position.horizontal() {
        reach.max(column + TOOLBAR_RESERVE)
    } else {
        reach
    };
    RailLayout {
        rail,
        overflow,
        column,
        panel: Some((owner, rows, plate)),
        reach,
    }
}

/// The rail's column on an output of this length: what the fitted blocks need. The plate, the hit
/// boxes, the panels anchored to the foot and the box a rail-only frame damages are all placed from this
/// one number. `surface` is the dimension the rail runs along: the output's height for a side rail,
/// its width for one at the top or bottom.
pub fn rail_column(toolbar: &Toolbar, surface: f32) -> f32 {
    let position = config::current().toolbar;
    let output = if position.horizontal() {
        (surface, 0.0)
    } else {
        (0.0, surface)
    };
    rail_layout(toolbar, output, position).column
}

/// The rail's word about the AI panel: a mark on its block while an answer is running or has arrived
/// unread, and a stop square beside the mark while one is running. Drawn on the block's square in device
/// pixels, and deliberately static: a pulse would keep a frame loop alive for a decoration.
fn draw_ai_mark(
    pixmap: &mut PixmapMut,
    square: Rect,
    attention: crate::ai::Attention,
    working: bool,
    scale: f32,
) {
    use crate::ai::Attention;
    let color = match attention {
        Attention::Idle => return,
        Attention::Working => TOOLBAR_ACCENT,
        Attention::Done => AI_DONE,
        Attention::Failed => AI_FAILED,
    };
    let c = parse_hex(color);
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
    paint.anti_alias = true;
    let radius = (square.w * 0.11).max(1.5 * scale);
    let mut dot = PathBuilder::new();
    dot.push_circle(square.x + radius * 1.8, square.y + radius * 1.8, radius);
    if let Some(dot) = dot.finish() {
        pixmap.fill_path(
            &dot,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    if working {
        // The stop square sits in the corner the hit test gives it, so what is drawn and what a press
        // lands on are the same rect.
        let side = square.w * 0.45;
        let mut stop = PathBuilder::new();
        let x = square.x + square.w - side - radius * 1.2;
        let y = square.y + square.h - side - radius * 1.2;
        let reach = side * 0.55;
        stop.move_to(x, y);
        stop.line_to(x + reach, y);
        stop.line_to(x + reach, y + reach);
        stop.line_to(x, y + reach);
        stop.close();
        if let Some(stop) = stop.finish() {
            let ink = parse_hex(TOOLBAR_FOREGROUND);
            let mut paint = Paint::default();
            paint.set_color_rgba8(ink[0], ink[1], ink[2], ink[3]);
            paint.anti_alias = true;
            pixmap.fill_path(
                &stop,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

/// The rail's blocks and its open panel's rows, in the order they are laid out: the list the tests walk, and the
/// shape the layout gives a frame.
#[cfg(test)]
fn toolbar_blocks(toolbar: &Toolbar, surface: f32) -> Vec<Block> {
    let position = config::current().toolbar;
    let output = if position.horizontal() {
        (surface, 0.0)
    } else {
        (0.0, surface)
    };
    let layout = rail_layout(toolbar, output, position);
    let mut blocks = layout.rail;
    if let Some((_, rows, _)) = layout.panel {
        blocks.extend(rows);
    }
    blocks
}

/// The controls the drawer holds: the rail has no room for them, and the bucket is kept off the rail
/// by choice, so they live in the list the `more` block opens. This is the one list of who they are —
/// `drawer_blocks` is what they look like — so the rules that open and close the drawer cannot
/// disagree with what it shows.
pub const DRAWER: [ToolbarAction; 7] = [
    ToolbarAction::Ai,
    ToolbarAction::Tool(Tool::Bucket),
    ToolbarAction::Scrim,
    ToolbarAction::Shared,
    ToolbarAction::Search,
    ToolbarAction::Link,
    ToolbarAction::Round,
];

/// The number of board rows the boards panel can show on an output of this height. One row is kept
/// for `new board`, so a long list is a window instead of a row that runs off the output.
pub fn board_visible_rows(surface: f32) -> usize {
    panel_room(surface).saturating_sub(1)
}

/// The panel that is open, and the block that opened it: one panel at a time, so one owner and one list.
fn open_panel(
    toolbar: &Toolbar,
    overflow: &[Block],
    room: usize,
) -> Option<(ToolbarAction, Vec<Block>)> {
    // The card is anchored to the drawer's own block, which is the row it is opened from: the search has
    // no block on the rail of its own.
    let rows = if toolbar.search.is_some() {
        Some((ToolbarAction::More, search_rows(toolbar)))
    } else if toolbar.boards_open {
        Some((ToolbarAction::Boards, board_rows(toolbar, room)))
    } else if toolbar.size_open {
        Some((ToolbarAction::Size, size_rows(toolbar)))
    } else if toolbar.more {
        Some((ToolbarAction::More, drawer_blocks(toolbar, overflow)))
    } else {
        None
    };
    rows.map(|(owner, mut rows)| {
        // A board list is already a window sized to the panel; truncating it would drop `new board`.
        // The other panels keep the rows nearest their block and leave the rest on their keys.
        if owner != ToolbarAction::Boards {
            rows.truncate(room.max(1));
        }
        (owner, rows)
    })
}

/// Whether `action` belongs to a panel: a pick out of a list. What a pick *closes* is
/// [`closes_panel_on_pick`]'s decision — a width step is the one pick that leaves its list open.
pub fn picks_from_panel(action: ToolbarAction) -> bool {
    DRAWER.contains(&action)
        || matches!(
            action,
            ToolbarAction::Board(_)
                | ToolbarAction::NewBoard
                | ToolbarAction::AskDeleteBoard(_)
                | ToolbarAction::DeleteBoard(_)
                | ToolbarAction::CancelDeleteBoard
                | ToolbarAction::RenameBoard(_)
                | ToolbarAction::SizeStep(_)
                | ToolbarAction::Backdrop(_)
                | ToolbarAction::SearchPick(_)
        )
}

/// Whether the open panel stays open with the pointer on `hover`: on the block that opened it, or on one
/// of its own rows. The drawer is a menu the pointer opens by walking into it, so anywhere else — including
/// off the rail entirely — closes it. The boards and width lists are opened by a click or a hover and
/// dismissed by their own rules — a pick that closes them, a press elsewhere, `Esc` — so no hover state
/// closes them.
pub fn panel_stays_open(hover: Option<ToolbarAction>, owner: Option<ToolbarAction>) -> bool {
    matches!(
        owner,
        Some(ToolbarAction::Boards | ToolbarAction::Size | ToolbarAction::More)
    ) || match owner {
        Some(owner) => hover == Some(owner) || hover.is_some_and(picks_from_panel),
        None => false,
    }
}

/// Whether a pick out of a panel closes it: every pick does, except a width step, which is a command you
/// may want to repeat. `picks_from_panel` still says what belongs to a panel, for the walkway and for a
/// press on a row that must not be read as a press outside it.
pub fn closes_panel_on_pick(action: ToolbarAction) -> bool {
    // A width step and a rename work on what the panel holds rather than choosing from it, so they
    // leave it open. The delete question and its `no` do too: both replace or restore the row itself.
    // The search is the one row that opens a card of its own, so it is not a pick out of a list either:
    // it puts the drawer away itself, and closing here too would close the card in the same breath.
    picks_from_panel(action)
        && !matches!(
            action,
            ToolbarAction::Search
                // The foot row names a board rather than making one on the spot: the list has to stay up
                // for the name to be typed in it, exactly as a rename keeps it up.
                | ToolbarAction::NewBoard
                | ToolbarAction::SizeStep(_)
                | ToolbarAction::AskDeleteBoard(_)
                | ToolbarAction::CancelDeleteBoard
                | ToolbarAction::RenameBoard(_)
                | ToolbarAction::Link
                | ToolbarAction::Round
                | ToolbarAction::Scrim
                | ToolbarAction::Backdrop(_)
        )
}

/// Whether a press on a rail control dismisses the open panel: a press on the panel's own block or on one
/// of its rows belongs to the panel, and anything else is a press outside it, which a menu closes on.
pub fn press_dismisses_panel(hit: Option<ToolbarAction>, owner: Option<ToolbarAction>) -> bool {
    match (hit, owner) {
        (Some(hit), Some(owner)) => hit != owner && !picks_from_panel(hit),
        _ => false,
    }
}

/// The drawer's residents: the controls the rail has no room for. Their own height is what the drawer's
/// column is, and this one list is what the drawer shows, what the `more` block says is in there, and what
/// the rules that open and close it are built from.
fn drawer_blocks(toolbar: &Toolbar, overflow: &[Block]) -> Vec<Block> {
    let mut rows: Vec<Block> = DRAWER
        .iter()
        .filter_map(|action| match action {
            ToolbarAction::Ai => Some(Block {
                mark: Mark::Icon(Icon::Sparkle),
                column: 1,
                label: labelled(*action, "AI mind map"),
                action: Some(*action),
                active: false,
                gap: TOOLBAR_GAP,
            }),
            ToolbarAction::Tool(tool) => Some(Block {
                mark: Mark::Icon(Icon::Bucket),
                column: 1,
                label: labelled(*action, "bucket fill: click a shape"),
                action: Some(*action),
                active: toolbar.tool == *tool,
                gap: TOOLBAR_GAP,
            }),
            ToolbarAction::Scrim => Some(Block {
                mark: Mark::Icon(Icon::Scrim),
                column: 1,
                // Open, the row is the anchor of the four mode buttons beside it; its name would
                // cover them, and the active option already says which mode is on.
                label: if toolbar.more {
                    String::new()
                } else {
                    labelled(*action, &format!("backdrop: {}", toolbar.backdrop.name()))
                },
                action: Some(*action),
                active: false,
                gap: TOOLBAR_GAP,
            }),
            ToolbarAction::Shared => Some(Block {
                mark: Mark::Icon(Icon::Shared),
                column: 1,
                label: labelled(
                    *action,
                    if toolbar.shared {
                        "boards: every screen"
                    } else {
                        "boards: this screen"
                    },
                ),
                action: Some(*action),
                active: toolbar.shared,
                gap: TOOLBAR_GAP,
            }),
            ToolbarAction::Search => Some(Block {
                mark: Mark::Icon(Icon::Find),
                column: 1,
                label: labelled(*action, "find text"),
                action: Some(*action),
                active: toolbar.search.is_some(),
                gap: TOOLBAR_GAP,
            }),
            ToolbarAction::Link => Some(Block {
                mark: Mark::Icon(Icon::Link),
                column: 1,
                label: labelled(*action, "link text to board"),
                action: Some(*action),
                active: false,
                gap: TOOLBAR_GAP,
            }),
            ToolbarAction::Round => Some(Block {
                mark: Mark::Icon(Icon::Round),
                column: 1,
                label: labelled(
                    *action,
                    if toolbar.roundness {
                        "edges: round"
                    } else {
                        "edges: sharp"
                    },
                ),
                action: Some(*action),
                active: toolbar.roundness,
                gap: TOOLBAR_GAP,
            }),
            _ => None,
        })
        .collect();
    // Then the controls the rail had no room for, in the rail's own order: they are ordinary blocks, so they
    // draw, stretch, are hit and state their keys exactly like the rest of the drawer.
    rows.extend(overflow.iter().cloned().map(|mut block| {
        block.column = 1;
        block
    }));
    rows
}

/// What a row draws where its name goes: the buffer while it is being edited.
fn row_label<'a>(toolbar: &'a Toolbar, row: &'a Block) -> &'a str {
    if let (Some(edit), Some(ToolbarAction::Board(index))) = (&toolbar.rename, row.action)
        && edit.index == index
    {
        return &edit.text;
    }
    // The foot row is the field while a new board is being named, so what is typed is what is read.
    if let (Some(edit), Some(ToolbarAction::NewBoard)) = (&toolbar.rename, row.action)
        && edit.new
    {
        return &edit.text;
    }
    &row.label
}

/// Whether the row at `index` is currently asking whether to delete its board.
fn board_confirms(toolbar: &Toolbar, index: usize) -> bool {
    toolbar
        .boards
        .get(index)
        .is_some_and(|board| toolbar.delete_confirm.as_deref() == Some(board.name.as_str()))
}

/// Whether a board's row shows its buttons, as `(delete, rename)`: the pointer is on the row or on one
/// of them, the document has a board to delete, and the row is not the one being renamed. A row asking
/// about a deletion always shows both slots, which hold `no` and `yes` instead of the icons.
fn board_actions(toolbar: &Toolbar, index: usize) -> Option<(bool, bool)> {
    if board_confirms(toolbar, index) {
        return Some((true, true));
    }
    if toolbar
        .rename
        .as_ref()
        .is_some_and(|edit| edit.index == index)
    {
        return None;
    }
    let on_it = matches!(
        toolbar.hover,
        Some(
            ToolbarAction::Board(i)
                | ToolbarAction::AskDeleteBoard(i)
                | ToolbarAction::DeleteBoard(i)
                | ToolbarAction::RenameBoard(i)
        ) if i == index
    );
    on_it.then_some((toolbar.boards.len() > 1, true))
}

/// The boards panel's rows: a window of boards stating their names, the board this output shows
/// accent-filled, then `new board`. A board row says its name and no key: every one of them is picked
/// from the list the `boards` block opened, so a key on the row would repeat the block's own. The
/// window keeps the full document index in each action, so a scroll never changes what a row means.
fn board_rows(toolbar: &Toolbar, room: usize) -> Vec<Block> {
    let visible = room.saturating_sub(1);
    let start = toolbar
        .board_scroll
        .min(toolbar.boards.len().saturating_sub(visible));
    let mut rows: Vec<Block> = toolbar
        .boards
        .iter()
        .enumerate()
        .skip(start)
        .take(visible)
        .map(|(index, board)| Block {
            mark: Mark::None,
            column: 1,
            label: if board_confirms(toolbar, index) {
                format!("delete {}?", board.name)
            } else if toolbar.target.is_some() {
                format!("→ {}", board.name)
            } else {
                board.name.clone()
            },
            action: Some(ToolbarAction::Board(index)),
            active: board.current,
            gap: TOOLBAR_GAP,
        })
        .collect();
    // `new board` is the last row: a panel with more rows than the column holds grows upwards, which puts
    // the last row level with the block, where the corridor leads the pointer into the list.
    rows.push(Block {
        mark: Mark::Icon(Icon::Plus),
        column: 1,
        label: "new board".into(),
        action: Some(ToolbarAction::NewBoard),
        active: false,
        gap: TOOLBAR_GAP,
    });
    rows
}

/// The width list's rows: the two steps, smaller first, so the panel reads in the order the rail did.
fn size_rows(toolbar: &Toolbar) -> Vec<Block> {
    let axis = if toolbar.tool == Tool::Text {
        "size"
    } else {
        "width"
    };
    [(-1.0, "smaller"), (1.0, "larger")]
        .into_iter()
        .map(|(dir, word)| Block {
            mark: Mark::Icon(if dir < 0.0 {
                Icon::Smaller
            } else {
                Icon::Larger
            }),
            column: 1,
            label: labelled(ToolbarAction::SizeStep(dir), &format!("{word} {axis}")),
            action: Some(ToolbarAction::SizeStep(dir)),
            active: false,
            gap: TOOLBAR_GAP,
        })
        .collect()
}

/// What the `more` block reports while the pointer is on it: what is in the drawer, or `None` while the
/// drawer is open, because then its controls are on screen and each is named by its own block.
fn drawer_legend(toolbar: &Toolbar, overflow: &[Block]) -> Option<String> {
    (!toolbar.more).then(|| {
        drawer_blocks(toolbar, overflow)
            .iter()
            .map(|block| {
                block
                    .action
                    .and_then(drawer_caption)
                    .map(str::to_string)
                    .unwrap_or_else(|| block.label.clone())
            })
            .collect::<Vec<_>>()
            .join(" · ")
    })
}

/// The one-word name the `more` block's legend gives a drawer control. The rows themselves state
/// the full label and key; the legend only has the one line under the capsule and has to fit it.
fn drawer_caption(action: ToolbarAction) -> Option<&'static str> {
    Some(match action {
        ToolbarAction::Ai => "AI",
        ToolbarAction::Tool(Tool::Bucket) => "fill",
        ToolbarAction::Scrim => "backdrop",
        ToolbarAction::Shared => "boards",
        ToolbarAction::Link => "link",
        ToolbarAction::Search => "find",
        ToolbarAction::Round => "edges",
        _ => return None,
    })
}

/// Which side a growing capsule uncovers its label from. A side rail's capsule opens away from
/// its edge, and so does the text; on a right-docked rail both open leftwards, and the glyphs
/// have to disappear past the capsule's left edge rather than its right.
#[derive(Debug, Clone, Copy)]
enum Reveal {
    /// Show glyphs left of the edge: the capsule opens to the right.
    After(f32),
    /// Show glyphs right of the edge: the capsule opens to the left.
    Before(f32),
}

pub struct Renderer {
    font_system: FontSystem,
    cache: SwashCache,
    toolbar_cache: Vec<CachedToolbar>,
    ai_measure: AiMeasureCache,
    images: ImageCache,
}

/// How many bytes of decoded and scaled pictures one renderer holds. A 4096x4096 original alone is
/// 64 MB, so this covers a screenful of ordinary pictures and re-decodes the rest.
pub(crate) const IMAGE_CACHE_BYTES: usize = 64 << 20;

/// The placeholder an image with no asset is drawn as: a dashed box in the muted ink the interface
/// uses for what is not there, with its words centred inside.
const MISSING_IMAGE_INK: &str = "#8a8a8a";
const MISSING_IMAGE_LABEL: &str = "missing image";
const MISSING_IMAGE_TEXT: f32 = 13.0;

/// The pictures the document shows, decoded once and then scaled to the size they are painted at.
///
/// A frame that rebuilds the document raster asks for one pixmap per image shape, exactly the size
/// of its box in device pixels, so the base layer is one `draw_pixmap_rect` per picture rather than a
/// resample on every draw. The originals are kept beside the scaled copies: the same picture drawn at
/// two zoom levels is one file, two pixmaps.
#[derive(Default)]
pub(crate) struct ImageCache {
    /// Where the assets live. `None` before the app has said, which makes every image missing.
    dir: Option<PathBuf>,
    originals: HashMap<String, Original>,
    scaled: HashMap<(String, u32, u32), CachedPixmap>,
    bytes: usize,
    tick: u64,
}

struct Original {
    /// `None` when the asset is not on disk: the frame draws the placeholder instead, and a sweep or
    /// a reload is what puts it back.
    pixmap: Option<Pixmap>,
    used: u64,
}

struct CachedPixmap {
    pixmap: Pixmap,
    used: u64,
}

impl ImageCache {
    fn set_dir(&mut self, dir: PathBuf) {
        if self.dir.as_ref() != Some(&dir) {
            self.dir = Some(dir);
            self.originals.clear();
            self.scaled.clear();
            self.bytes = 0;
        }
    }

    /// The picture at `size` device pixels, scaled from the original on first use. `None` when the
    /// asset is missing or unreadable, which the caller draws as a placeholder.
    fn get(&mut self, name: &str, size: (u32, u32)) -> Option<&Pixmap> {
        self.tick += 1;
        let tick = self.tick;
        if !self.originals.contains_key(name) {
            let dir = self.dir.clone()?;
            let pixmap = crate::asset::load(&dir, name);
            let bytes = pixmap.as_ref().map_or(0, |p| p.data().len());
            self.bytes += bytes;
            self.originals
                .insert(name.to_string(), Original { pixmap, used: tick });
            self.evict();
        }
        if size.0 == 0 || size.1 == 0 {
            let original = self.originals.get_mut(name)?;
            original.used = tick;
            return original.pixmap.as_ref();
        }
        let key = (name.to_string(), size.0, size.1);
        if !self.scaled.contains_key(&key) {
            // The scaled copy is built from the original while nothing else borrows the cache: the
            // three maps are disjoint fields, but a single `&mut self` for the insert would hold the
            // original's borrow across it.
            let out = {
                let original = self.originals.get(name)?;
                let source = original.pixmap.as_ref()?;
                let mut out = Pixmap::new(size.0, size.1)?;
                let scale = Transform::from_scale(
                    size.0 as f32 / source.width() as f32,
                    size.1 as f32 / source.height() as f32,
                );
                out.as_mut().draw_pixmap(
                    0,
                    0,
                    source.as_ref(),
                    &PixmapPaint {
                        quality: tiny_skia::FilterQuality::Bilinear,
                        ..Default::default()
                    },
                    scale,
                    None,
                );
                out
            };
            self.bytes += out.data().len();
            self.scaled.insert(
                key.clone(),
                CachedPixmap {
                    pixmap: out,
                    used: tick,
                },
            );
            self.evict();
        }
        let entry = self.scaled.get_mut(&key)?;
        entry.used = tick;
        Some(&entry.pixmap)
    }

    /// Drop the least recently used pixmap until the budget holds. Scaled copies go first: an
    /// original can be re-read from disk when it is not the picture being drawn, a scaled copy is
    /// always derived. The entry just made is the newest, so it is never the one dropped.
    fn evict(&mut self) {
        while self.bytes > IMAGE_CACHE_BYTES {
            let scaled = self
                .scaled
                .iter()
                .map(|(key, entry)| (key.clone(), entry.used))
                .min_by_key(|(_, used)| *used);
            if let Some((key, used)) = scaled
                && used < self.tick
            {
                if let Some(gone) = self.scaled.remove(&key) {
                    self.bytes = self.bytes.saturating_sub(gone.pixmap.data().len());
                }
                continue;
            }
            let original = self
                .originals
                .iter()
                .map(|(name, entry)| {
                    (
                        name.clone(),
                        entry.used,
                        entry.pixmap.as_ref().map(|p| p.data().len()).unwrap_or(0),
                    )
                })
                .min_by_key(|(_, used, _)| *used);
            match original {
                Some((name, used, bytes)) if used < self.tick => {
                    self.originals.remove(&name);
                    self.bytes = self.bytes.saturating_sub(bytes);
                }
                _ => break,
            }
        }
    }
}

/// Clear `pixmap` and paint the chosen backdrop. `scale` is the output's device scale and `view`
/// is the canvas view, so the grid and dots pan and zoom with the drawing: they are the canvas's
/// paper, not a fixed screen texture.
fn paint_backdrop(pixmap: &mut PixmapMut, mode: Backdrop, scale: f32, view: View) {
    // A pattern is drawn on the scrim the dim mode is: mid-grey marks on a photograph are neither light
    // nor dark, and they stopped reading over a busy wallpaper. Only the transparent mode leaves the
    // wallpaper bare. The scrim goes into the band, so the copy carries it too and the surface is filled
    // once instead of twice.
    let scrim = parse_hex(SCRIM_FILL);
    let scrim = SkColor::from_rgba8(scrim[0], scrim[1], scrim[2], scrim[3]);
    match mode {
        Backdrop::Transparent => pixmap.fill(SkColor::TRANSPARENT),
        Backdrop::Black => pixmap.fill(scrim),
        Backdrop::Grid => {
            let c = parse_hex(BACKDROP_GRID_COLOR);
            let color = Color::rgba(c[0], c[1], c[2], c[3]);
            let line = (BACKDROP_LINE * scale).max(1.0);
            let step = step_pixels(view.zoom, scale);
            let phase = |offset: f32| (offset * scale).rem_euclid(step);
            let (sx, sy) = (phase(view.offset[0]), phase(view.offset[1]));
            tile_band(pixmap, step, |band| {
                band.fill(scrim);
                let w = band.width() as f32;
                let mut x = sx;
                while x < w {
                    fill(band, x, 0.0, line, step, color);
                    x += step;
                }
                fill(band, 0.0, sy, w, line, color);
            });
        }
        Backdrop::Dots => {
            let c = parse_hex(BACKDROP_DOT_COLOR);
            let color = Color::rgba(c[0], c[1], c[2], c[3]);
            let dot = (BACKDROP_DOT * scale).max(1.0);
            let step = step_pixels(view.zoom, scale);
            // A dot sits at the middle of each canvas cell, so its phase carries the half-cell.
            let phase = |offset: f32| (offset * scale + step / 2.0).rem_euclid(step);
            let (sx, sy) = (phase(view.offset[0]), phase(view.offset[1]));
            tile_band(pixmap, step, |band| {
                band.fill(scrim);
                let w = band.width() as f32;
                let mut x = sx;
                while x < w {
                    fill(band, x - dot / 2.0, sy - dot / 2.0, dot, dot, color);
                    x += step;
                }
            });
        }
    }
}

/// One cell of a periodic backdrop, in device pixels, rounded because the band that carries it is copied
/// down by whole rows.
fn step_pixels(zoom: f32, scale: f32) -> f32 {
    (GRID_SPACING * zoom * scale).round().max(1.0)
}

/// Paint one cell of a periodic backdrop, scrim included, and copy it down the surface.
///
/// Each mark is its own rasteriser call, and tiny-skia builds a coverage mask for every one of them: a
/// 4K grid painted that way cost 139 ms a frame against 7 ms for a full-surface fill. A band is one cell
/// tall, so its marks are painted once — 160 of them in a 24-row pixmap, no mask over the surface — and
/// the rest of the backdrop is a memcpy per cell row.
fn tile_band(pixmap: &mut PixmapMut, step: f32, paint_band: impl FnOnce(&mut PixmapMut)) {
    let (width, height) = (pixmap.width(), pixmap.height());
    let rows = (step as u32).clamp(1, height.max(1));
    let Some(mut band) = Pixmap::new(width, rows) else {
        return;
    };
    paint_band(&mut band.as_mut());
    let stride = width as usize * 4;
    let source = band.data();
    let mut y = 0u32;
    while y < height {
        let take = (height - y).min(rows) as usize * stride;
        let at = y as usize * stride;
        pixmap.data_mut()[at..at + take].copy_from_slice(&source[..take]);
        y += rows;
    }
}

/// What one transcript line measured, kept across frames. The panel scrolls and streams; re-shaping every
/// message on every frame made scrolling cost a core, because `ai_log_height` alone laid the whole
/// transcript out twice per message and the drawing measured it again.
#[derive(Clone, Copy, PartialEq)]
struct AiMeasure {
    hash: u64,
    wrap: f32,
    natural: f32,
    height: f32,
}

/// One message's shaped line, at the wrap and the output scale it was shaped for. Drawing a bubble asks
/// for this on every frame it is visible, and shaping the same text again was the panel's largest cost.
struct AiLayout {
    hash: u64,
    wrap: f32,
    scale: f32,
    prepared: Option<PreparedText>,
}

/// One entry per message index, for the measurements and for the shaped lines. A message that changed
/// text, or a panel that changed width or scale, misses and is laid out again; everything else is
/// arithmetic.
#[derive(Default)]
struct AiMeasureCache {
    measures: Vec<Option<AiMeasure>>,
    layouts: Vec<Option<AiLayout>>,
}

const AI_CACHE_LIMIT: usize = 256;

impl AiMeasureCache {
    fn get(&mut self, index: usize, hash: u64, wrap: f32) -> Option<(f32, f32)> {
        let entry = self.measures.get(index)?.as_ref()?;
        (entry.hash == hash && entry.wrap.to_bits() == wrap.to_bits())
            .then_some((entry.natural, entry.height))
    }

    fn put(&mut self, index: usize, measured: AiMeasure) {
        if index >= AI_CACHE_LIMIT {
            // A transcript that shrank keeps its stale tail, but the cache must not hold every board's
            // conversation for the life of the process.
            self.measures.clear();
            self.layouts.clear();
        }
        if self.measures.len() <= index {
            self.measures.resize(index + 1, None);
        }
        self.measures[index] = Some(measured);
    }

    /// Take this message's shaped line, shaping it when the key does not match; the caller puts it back.
    fn take_layout(
        &mut self,
        index: usize,
        hash: u64,
        wrap: f32,
        scale: f32,
    ) -> Option<(Option<PreparedText>, bool)> {
        if index >= AI_CACHE_LIMIT {
            self.layouts.clear();
        }
        if self.layouts.len() <= index {
            self.layouts.resize_with(index + 1, || None);
        }
        let fresh = self.layouts[index].as_ref().is_none_or(|entry| {
            entry.hash != hash
                || entry.wrap.to_bits() != wrap.to_bits()
                || entry.scale.to_bits() != scale.to_bits()
        });
        if fresh {
            self.layouts[index] = Some(AiLayout {
                hash,
                wrap,
                scale,
                prepared: None,
            });
            return Some((None, true));
        }
        let entry = self.layouts[index].as_mut()?;
        Some((entry.prepared.take(), false))
    }

    fn put_layout(
        &mut self,
        index: usize,
        hash: u64,
        wrap: f32,
        scale: f32,
        prepared: PreparedText,
    ) {
        if self.layouts.len() <= index {
            self.layouts.resize_with(index + 1, || None);
        }
        match self.layouts[index].as_mut() {
            Some(entry)
                if entry.hash == hash
                    && entry.wrap.to_bits() == wrap.to_bits()
                    && entry.scale.to_bits() == scale.to_bits() =>
            {
                entry.prepared = Some(prepared);
            }
            _ => {
                self.layouts[index] = Some(AiLayout {
                    hash,
                    wrap,
                    scale,
                    prepared: Some(prepared),
                });
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct TextLayoutCache {
    scale: f32,
    entries: Vec<Option<TextCacheEntry>>,
}

/// Everything one frame reuses: the shaped lines of the committed text, and the committed
/// document itself, rasterised once. The daemon holds one per output; a caller that only renders
/// a single frame can let [`Renderer::render`] build a throwaway one.
#[derive(Default)]
pub struct FrameCache {
    text: TextLayoutCache,
    /// The wallpaper behind the document, rasterised once per view and mode. It is independent of
    /// the document, so a document change rebuilds the base by copying this layer rather than
    /// repainting the grid or the scrim.
    base: BaseLayer,
    /// The hand-drawn path commands of the committed elements, keyed by their full geometry and
    /// style. A raster rebuild after a pan or a zoom reuses the marks instead of re-rolling them.
    sketch: SketchCache,
    /// What a frame drawn at a coarser rung is rasterised into before it is blitted up. It is reused
    /// across a gesture rather than allocated per frame, and it is never the cached raster: a soft
    /// document is only ever produced by a frame that repaints the whole surface anyway.
    coarse: Option<Pixmap>,
}

/// How many distinct hand-drawn elements are remembered, and how many path commands that may add
/// up to. A mark is a handful of commands per sample, so the budget is the real bound; the entry
/// cap keeps a whole board of tiny elements from adding a map slot each.
const SKETCH_CACHE_ENTRIES: usize = 512;
const SKETCH_CACHE_SEGMENTS: usize = 131_072;

/// The deterministic path commands of hand-drawn elements, keyed by their content. The key is a
/// *pair* of hashes over the geometry, style and seed: a cache hit can never serve a mark that
/// another element or an edited endpoint would have produced, and two independent 64-bit hashes
/// make an accidental collision out of the question. The commands are canvas-space, so the view's
/// zoom and pan are applied when they are emitted and cannot leave a scaled mark behind.
#[derive(Default)]
pub(crate) struct SketchCache {
    entries: HashMap<SketchKey, SketchEntry>,
    segments: usize,
    tick: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SketchKey {
    first: u64,
    second: u64,
}

struct SketchEntry {
    segs: Vec<Seg>,
    /// The request that last used the entry; the smallest is the one evicted first.
    used: u64,
}

/// The committed document of one output, rasterised into a pixmap that every frame fills from.
/// A frame therefore paints only the overlays, and its cost follows what changed rather than how
/// much is drawn. The raster is rebuilt by the first frame that needs a document-only base — a
/// localized frame — and a frame whose damage covers the surface does not maintain it: it draws the
/// document into the published buffer and leaves the raster absent. See [`TextLayoutCache`].
#[derive(Default)]
pub(crate) struct BaseLayer {
    pixmap: Option<Pixmap>,
    key: Option<BaseKey>,
}

#[derive(Debug, Clone, PartialEq)]
struct BaseKey {
    width: u32,
    height: u32,
    scale: f32,
    /// The elements the raster has to leave out: the text box under edit, and the elements a live
    /// selection gesture is dragging. The overlay draws each of them instead, so a frame paints an
    /// element exactly once, in the position it is live at.
    skip: Vec<ItemId>,
    /// The view is part of the key because the raster is screen-space: a pan or a zoom moves every
    /// pixel of it, so the frame that follows has to rebuild it.
    view: View,
    /// Whether the raster's background is the edit-mode scrim. A mode switch recreates every surface
    /// and so every cache, but the key says it anyway: a raster that had to be trusted to be rebuilt
    /// would be one change away from being stale.
    backdrop: Backdrop,
}

struct TextCacheEntry {
    text: String,
    size: f32,
    wrap: Option<f32>,
    layout: PreparedText,
}

struct PreparedText {
    buffer: Buffer,
    paint_bounds: Rect,
    line_w: f32,
    baseline: f32,
    line_top: f32,
    line_height: f32,
}

#[derive(Clone)]
struct CachedToolbar {
    toolbar: Toolbar,
    surface: (f32, f32),
    position: crate::config::ToolbarPosition,
    pill: ToolbarPill,
}

impl SketchCache {
    /// The commands for one committed stroke. The key covers every input `sketch::stroke` reads:
    /// the seed, the width, and each sample. A stroke that gains a sample therefore has a new key,
    /// which is what keeps a live edit from reusing the mark it grew out of.
    fn stroke(&mut self, points: &[[f32; 2]], width: f32, seed: u64) -> &[Seg] {
        let key = sketch_key(|hash| {
            seed.hash(hash);
            width.to_bits().hash(hash);
            points.len().hash(hash);
            for p in points {
                p[0].to_bits().hash(hash);
                p[1].to_bits().hash(hash);
            }
        });
        self.entry(key, || sketch::stroke(points, width, seed))
    }

    /// The commands for one committed shape. Rotation is part of the key because `sketched_shape`
    /// turns the commands after generating them; the colour is folded into `seed` and stated again
    /// so a change of ink cannot ride on a same-seeded mark.
    fn shape(&mut self, s: &Shape, seed: u64) -> &[Seg] {
        let key = sketch_key(|hash| {
            (s.kind as u8).hash(hash);
            seed.hash(hash);
            s.color.hash(hash);
            s.width.to_bits().hash(hash);
            s.from[0].to_bits().hash(hash);
            s.from[1].to_bits().hash(hash);
            s.points.len().hash(hash);
            for point in &s.points {
                point[0].to_bits().hash(hash);
                point[1].to_bits().hash(hash);
            }
            s.roundness.hash(hash);
            s.to[0].to_bits().hash(hash);
            s.to[1].to_bits().hash(hash);
            s.rotate.to_bits().hash(hash);
        });
        self.entry(key, || sketched_shape(s, seed))
    }

    fn entry(&mut self, key: SketchKey, build: impl FnOnce() -> Vec<Seg>) -> &[Seg] {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if self.entries.contains_key(&key) {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.used = tick;
            }
        } else {
            let segs = build();
            let len = segs.len();
            self.evict_for(len);
            self.segments = self.segments.saturating_add(len);
            self.entries.insert(key, SketchEntry { segs, used: tick });
        }
        self.entries
            .get(&key)
            .map(|entry| entry.segs.as_slice())
            .unwrap_or(&[])
    }

    /// Make room for one more entry, oldest use first. A single mark larger than the whole budget is
    /// still kept: refusing it would re-roll it on every frame, which is the cost the cache exists to
    /// avoid.
    fn evict_for(&mut self, incoming: usize) {
        while !self.entries.is_empty()
            && (self.entries.len() >= SKETCH_CACHE_ENTRIES
                || self.segments.saturating_add(incoming) > SKETCH_CACHE_SEGMENTS)
        {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some(entry) = self.entries.remove(&oldest) {
                self.segments = self.segments.saturating_sub(entry.segs.len());
            }
        }
    }
}

/// Hash the same content into two independent keys. `DefaultHasher` is seeded with fixed keys, so a
/// key is deterministic for the life of the process, which is all an in-memory cache needs.
fn sketch_key(content: impl Fn(&mut DefaultHasher)) -> SketchKey {
    let mut first = DefaultHasher::new();
    0u8.hash(&mut first);
    content(&mut first);
    let mut second = DefaultHasher::new();
    1u8.hash(&mut second);
    content(&mut second);
    SketchKey {
        first: first.finish(),
        second: second.finish(),
    }
}

impl TextLayoutCache {
    pub(crate) fn invalidate(&mut self) {
        self.scale = 0.0;
        self.entries.clear();
    }

    fn sync(&mut self, text_len: usize, scale: f32) {
        if self.scale != scale {
            self.invalidate();
            self.scale = scale;
        }
        if self.entries.len() != text_len {
            self.entries.resize_with(text_len, || None);
        }
    }

    fn matches(&self, index: usize, text: &str, size: f32, wrap: Option<f32>) -> bool {
        self.entries
            .get(index)
            .and_then(Option::as_ref)
            .is_some_and(|entry| entry.text == text && entry.size == size && entry.wrap == wrap)
    }

    /// `size` is the size the view puts on screen, not the item's own: a shaped line is only reusable
    /// at the same zoom as well as the same text. `wrap` is a canvas width; a label whose container
    /// changed width has to be shaped again.
    fn insert(
        &mut self,
        index: usize,
        text: &str,
        size: f32,
        wrap: Option<f32>,
        layout: PreparedText,
    ) {
        if index >= self.entries.len() {
            self.entries.resize_with(index + 1, || None);
        }
        self.entries[index] = Some(TextCacheEntry {
            text: text.to_string(),
            size,
            wrap,
            layout,
        });
    }

    fn get_mut(&mut self, index: usize) -> Option<&mut PreparedText> {
        self.entries
            .get_mut(index)
            .and_then(Option::as_mut)
            .map(|entry| &mut entry.layout)
    }
}

impl FrameCache {
    /// Drop the caches derived from the document; the next frame rebuilds them. The daemon calls
    /// this whenever the document changes, an output is resized or rescaled, or the output's bucket
    /// changes. The sketch layer stays: it is keyed by its own content, so it cannot serve a stale
    /// mark, and keeping it is what lets a rebuilt document reuse the hand-drawn paths it already
    /// paid for.
    pub fn invalidate(&mut self) {
        self.text.invalidate();
        self.base.invalidate();
    }

    /// Whether a document raster valid for the last frame is held. A whole-surface frame leaves it
    /// absent — it draws the document into the published buffer instead — so this is what says
    /// whether the next localized frame has anything to fill from.
    pub fn base_valid(&self) -> bool {
        self.base.key.is_some()
    }
}

impl BaseLayer {
    /// Drop the raster; the next frame rebuilds it from the document.
    pub(crate) fn invalidate(&mut self) {
        self.key = None;
    }

    fn matches(&self, key: &BaseKey) -> bool {
        self.key.as_ref() == Some(key)
    }

    /// Rasterise the document, reusing the pixmap where it can. `false` when no pixmap could be
    /// allocated, in which case the caller draws the document straight into the buffer.
    fn rasterise(&mut self, key: BaseKey, draw: impl FnOnce(&mut PixmapMut)) -> bool {
        let reuse = self
            .pixmap
            .as_ref()
            .is_some_and(|pm| pm.width() == key.width && pm.height() == key.height);
        if !reuse {
            match Pixmap::new(key.width, key.height) {
                Some(pixmap) => self.pixmap = Some(pixmap),
                None => {
                    self.key = None;
                    return false;
                }
            }
        }
        let Some(pixmap) = self.pixmap.as_mut() else {
            return false;
        };
        // The background is the drawing closure's business: the raster and the frame that draws the
        // document straight into the buffer both have to paint the same one, scrim included.
        draw(&mut pixmap.as_mut());
        self.key = Some(key);
        true
    }

    /// Fill the frame's region with the raster's pixels. The raster holds tiny-skia's
    /// premultiplied RGBA and so does the buffer until the caller swaps R and B for the
    /// `ARGB8888` fallback, so this is a row-wise copy.
    fn fill(&self, buf: &mut [u8], region: DamageRegion, width: u32, height: u32) {
        let Some(pixmap) = &self.pixmap else {
            return;
        };
        let (x0, y0, x1, y1) = region.rows(width, height);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let src = pixmap.data();
        for y in y0..y1 {
            let (start, end) = (
                ((y * width + x0) * 4) as usize,
                ((y * width + x1) * 4) as usize,
            );
            buf[start..end].copy_from_slice(&src[start..end]);
        }
    }
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            font_system: FontSystem::new(),
            cache: SwashCache::new(),
            toolbar_cache: Vec::new(),
            ai_measure: AiMeasureCache::default(),
            images: ImageCache::default(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// One frame with a throwaway cache, so the document is rasterised again: the baseline a
    /// caller that renders once wants, and what a frame that follows a document change costs.
    pub fn render(
        &mut self,
        buf: &mut [u8],
        width: u32,
        height: u32,
        scale: f32,
        view: View,
        ann: &Board,
        overlay: &Overlay,
        damage: Option<Rect>,
    ) {
        let mut render_cache = FrameCache::default();
        self.render_with_cache(
            buf,
            width,
            height,
            scale,
            1.0,
            view,
            ann,
            overlay,
            damage,
            &mut render_cache,
            &[],
        );
    }

    /// One frame, reusing `cache` across frames: the daemon's path, and the one the benchmark
    /// measures. The committed document is filled in from the cache rather than drawn again, so a
    /// frame costs what its damage region costs.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with_cache(
        &mut self,
        buf: &mut [u8],
        width: u32,
        height: u32,
        scale: f32,
        // The fraction of the surface's own pixels the document is rasterised at, `1.0` for full
        // resolution. It never reaches the cache key: a coarser frame only ever happens on the path
        // that would rebuild the raster anyway, and it leaves the raster absent.
        quality: f32,
        view: View,
        ann: &Board,
        overlay: &Overlay,
        damage: Option<Rect>,
        cache: &mut FrameCache,
        skip: &[ItemId],
    ) {
        let FrameCache {
            text,
            base,
            sketch,
            coarse,
        } = cache;
        let screen = Screen { scale, view };
        text.sync(ann.texts.len(), screen.len(1.0));
        let region = match damage {
            None => DamageRegion::All,
            Some(d) => DamageRegion::from_logical(d, scale, width, height),
        };
        // What an edit-mode frame is painted on. The overlay's rail is `Some` exactly in edit mode —
        // `App::current_toolbar` decides that — and it carries the chosen backdrop.
        let backdrop = overlay
            .toolbar
            .as_ref()
            .map_or(Backdrop::Transparent, |toolbar| toolbar.backdrop);
        // The committed document comes from the raster. Only a frame whose raster cannot be
        // allocated draws it into the buffer itself.
        let key = BaseKey {
            width,
            height,
            scale,
            view,
            skip: skip.to_vec(),
            backdrop,
        };
        let mut draw_document = false;
        if base.matches(&key) {
            // A warm raster is one pass over the pixels whatever the damage is, so a whole-surface
            // frame copies it rather than drawing the document again.
            base.fill(buf, region, width, height);
        } else if matches!(region, DamageRegion::All) {
            // A whole-surface frame writes every pixel of the buffer anyway, so the document is drawn
            // straight into it and the raster is left absent: keeping the raster would be a third
            // whole-surface write per frame. The next frame that needs a document-only base — any
            // localized damage — rebuilds it then, for its own view.
            base.invalidate();
            draw_document = true;
        } else {
            let renderer = &mut *self;
            let built = base.rasterise(key, |target| {
                renderer.draw_document(
                    target,
                    ann,
                    screen,
                    &mut *text,
                    &mut *sketch,
                    skip,
                    backdrop,
                )
            });
            if built {
                base.fill(buf, region, width, height);
            } else {
                region.clear(buf, width, height);
                draw_document = true;
            }
        }
        let Some(mut pixmap) = PixmapMut::from_bytes(buf, width, height) else {
            return;
        };
        if draw_document {
            if quality < 1.0 {
                self.draw_document_coarse(
                    &mut pixmap,
                    coarse,
                    ann,
                    screen,
                    text,
                    sketch,
                    skip,
                    backdrop,
                    quality,
                );
            } else {
                self.draw_document(&mut pixmap, ann, screen, text, sketch, skip, backdrop);
            }
        }
        let surface = (width, height);
        if let Some(s) = &overlay.stroke
            && s.paint_bounds()
                .is_some_and(|bounds| Self::in_view(screen, bounds, surface))
        {
            draw_stroke(&mut pixmap, s, screen, Ink::Sketch(s.seed()));
        }
        if let Some(s) = &overlay.shape
            && Self::in_view(screen, s.paint_bounds(), surface)
        {
            draw_shape(&mut pixmap, s, screen, Ink::Sketch(s.seed()));
        }
        if let Some(note) = &overlay.note
            && Self::in_view(screen, note.bounds().grown(2.0), surface)
        {
            self.draw_note(&mut pixmap, note, screen, None);
        }
        if let Some(t) = &overlay.text {
            match t.note.and_then(|i| ann.notes.get(i)) {
                // A note being typed in: its square and its date are content, so the whole note is
                // drawn with the live text on it rather than the text alone.
                Some(note) => {
                    if Self::in_view(screen, note.bounds().grown(2.0), surface) {
                        self.draw_note(&mut pixmap, note, screen, Some(t));
                    }
                }
                None => {
                    let wrap = ann.text_wrap(&t.item);
                    if Self::in_view(screen, t.item.paint_bounds(), surface) {
                        self.draw_text(&mut pixmap, &t.item, screen, Some(t), None, wrap);
                    }
                }
            }
        }
        // The elements a live gesture is dragging, at the position the gesture puts them. They are
        // the same copies the release writes into the document, so the preview cannot lie.
        if let Some(selection) = &overlay.selection
            && let Some(transform) = selection.transform
        {
            for id in &selection.items {
                match id {
                    ItemId::Stroke(i) => {
                        if let Some(s) = ann.strokes.get(*i) {
                            let copy = transform.stroke(s);
                            // The seed is the held element's, not the transformed copy's: a mark
                            // that re-rolled as the pointer moved would shimmer under the drag.
                            if copy
                                .paint_bounds()
                                .is_some_and(|bounds| Self::in_view(screen, bounds, surface))
                            {
                                draw_stroke(&mut pixmap, &copy, screen, Ink::Sketch(s.seed()));
                            }
                        }
                    }
                    ItemId::Text(i) => {
                        if let Some(item) = ann.texts.get(*i) {
                            let copy = transform.text(item);
                            if Self::in_view(screen, copy.paint_bounds(), surface) {
                                self.draw_text(&mut pixmap, &copy, screen, None, None, None);
                            }
                        }
                    }
                    ItemId::Shape(i) => {
                        if let Some(s) = ann.shapes.get(*i) {
                            let copy = transform.shape(s);
                            if Self::in_view(screen, copy.paint_bounds(), surface) {
                                // A picture is blitted from the asset cache; every other kind keeps
                                // the uncached mark the gesture has always drawn, so a drag cannot
                                // change what a shape looks like.
                                if copy.kind == ShapeKind::Image {
                                    self.draw_image(&mut pixmap, &copy, screen);
                                } else {
                                    draw_shape(&mut pixmap, &copy, screen, Ink::Sketch(s.seed()));
                                }
                            }
                        }
                    }
                    ItemId::Note(i) => {
                        if let Some(n) = ann.notes.get(*i) {
                            let copy = transform.note(n);
                            if Self::in_view(screen, copy.bounds().grown(2.0), surface) {
                                self.draw_note(&mut pixmap, &copy, screen, None);
                            }
                        }
                    }
                }
            }
        }
        for connector in &overlay.connectors {
            match connector {
                LiveConnector::Stroke(_, stroke) => {
                    if stroke
                        .paint_bounds()
                        .is_some_and(|bounds| Self::in_view(screen, bounds, surface))
                    {
                        draw_stroke(&mut pixmap, stroke, screen, Ink::Sketch(stroke.seed()));
                    }
                }
                LiveConnector::Shape(_, shape) => {
                    if Self::in_view(screen, shape.paint_bounds(), surface) {
                        draw_shape(&mut pixmap, shape, screen, Ink::Sketch(shape.seed()));
                    }
                }
            }
        }
        // The AI diagram while it is still an answer: drawn where the commit will put it, so the live
        // preview and the committed shapes cannot disagree.
        if let Some(preview) = &overlay.ai_preview {
            self.draw_ai_preview(&mut pixmap, preview, screen, sketch);
        }
        draw_snap_hints(&mut pixmap, ann, overlay, screen);
        // The frame is drawn on the measured text, not on the damage estimate, so its trailing edge
        // sits on the last glyph instead of past it.
        let selection_boxes = overlay.selection.as_ref().map(|s| {
            (
                s.items.clone(),
                s.transform,
                self.text_boxes(ann, &s.items, screen),
            )
        });
        let linear = overlay
            .selection
            .as_ref()
            .filter(|selection| selection.transform.is_none())
            .and_then(|selection| selected_linear(ann, &selection.items));
        let editing_linear = linear.is_some_and(|index| overlay.linear_edit == Some(index));
        if !editing_linear
            && let Some(frame) = selection_boxes
                .as_ref()
                .and_then(|(items, transform, boxes)| {
                    selection_frame_with(ann, items, *transform, boxes)
                })
        {
            draw_selection(&mut pixmap, view.screen_rect(frame), screen);
        }
        if let Some(index) = linear
            && let Some(shape) = ann.shapes.get(index)
        {
            draw_linear_handles(
                &mut pixmap,
                shape,
                screen,
                editing_linear,
                overlay.linear_drag,
            );
        }
        if let Some(marquee) = overlay.marquee {
            draw_marquee(&mut pixmap, marquee, screen);
        }
        if let Some(toolbar) = &overlay.toolbar {
            // The toolbar is static content: only a tool, colour, size or mode change repaints
            // it, and those force a whole-surface frame. A bounding-box frame that does not
            // reach it must leave it alone: those bytes are outside the damage region and
            // still hold the previous frame.
            let (w, h) = (
                pixmap.width() as f32 / scale,
                pixmap.height() as f32 / scale,
            );
            let box_ = toolbar_bounds(toolbar, w, h);
            if damage.is_none_or(|d| box_.intersects(d)) {
                self.draw_toolbar(&mut pixmap, toolbar, scale);
            }
            let cards = cards_bounds((w, h), config::current().cards);
            if damage.is_none_or(|d| cards.intersects(d)) {
                self.draw_cards(&mut pixmap, toolbar, (w, h), scale, config::current().cards);
            }
        }
        // Interface on the canvas: only while something is held, so a press on it can be told from
        // a press on the drawing by the same rule that says the control is there. The edit control
        // is live only for one selected line or arrow; a cluster still gets move-to-board. The card
        // outlives the selection by one fold, which is why it is the toolbar that says it is there.
        if let Some(card) = overlay.toolbar.as_ref().and_then(|toolbar| toolbar.card) {
            let (w, h) = (
                pixmap.width() as f32 / scale,
                pixmap.height() as f32 / scale,
            );
            let can_edit = overlay
                .selection
                .as_ref()
                .is_some_and(|selection| selected_linear(ann, &selection.items).is_some());
            let editing = overlay
                .linear_edit
                .is_some_and(|index| ann.shapes.get(index).is_some_and(Shape::is_linear));
            let can_duplicate = overlay
                .toolbar
                .as_ref()
                .is_some_and(|toolbar| toolbar.can_duplicate);
            let can_space = overlay
                .toolbar
                .as_ref()
                .is_some_and(|toolbar| toolbar.can_space);
            self.draw_action_card(
                &mut pixmap,
                (w, h),
                scale,
                CardState {
                    can_edit,
                    editing,
                    can_duplicate,
                    can_space,
                },
                card,
            );
        }
        if let Some(at) = overlay.eraser {
            // The marker is what the pointer aims with, so its size is a screen length even though
            // the point it sits on is the canvas point it will erase.
            let p = screen.point(at);
            draw_eraser_marker(&mut pixmap, p, screen.ui(1.0));
        }
        // The AI panel is interface and topmost: it is drawn last, over everything the canvas holds.
        if let Some(view) = &overlay.ai {
            let (w, h) = (
                pixmap.width() as f32 / scale,
                pixmap.height() as f32 / scale,
            );
            let layout = ai_panel_layout((w, h), overlay.toolbar.as_ref());
            if damage
                .is_none_or(|damage| damage.intersects(layout.panel.grown(TOOLBAR_SHADOW_REACH)))
            {
                self.draw_ai_panel(&mut pixmap, &layout, view, scale);
            }
        }
    }

    /// The measured size of `text` at `size`, in canvas units, wrapping at `wrap`.
    ///
    /// Measured at 1:1: the AI diagram is stored once, in canvas coordinates, and drawn at whatever
    /// zoom each output is showing. This is the same measurement the text path uses for a click, so a
    /// box the layout sized is the box the glyphs land in.
    pub fn measure_text(&mut self, text: &str, size: f32, wrap: Option<f32>) -> (f32, f32) {
        let item = TextItem {
            x: 0.0,
            y: 0.0,
            color: AI_TEXT.to_string(),
            size,
            text: text.to_string(),
            link: None,
            container: None,
        };
        let screen = Screen {
            scale: 1.0,
            view: View::default(),
        };
        let bounds = self
            .prepare_text(text, &item, screen, wrap, Markup::Raw)
            .paint_bounds;
        (bounds.w, bounds.h)
    }

    /// What one transcript line measures at `wrap`: its natural width, and the height it takes wrapped
    /// there. Cached per message, because the panel asks on every frame it scrolls.
    fn ai_measure(&mut self, index: usize, text: &str, wrap: f32) -> (f32, f32) {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let hash = hasher.finish();
        if let Some(measured) = self.ai_measure.get(index, hash, wrap) {
            return measured;
        }
        let natural = self.measure_text(text, AI_TEXT_SIZE, None).0;
        let height = self.measure_text(text, AI_TEXT_SIZE, Some(wrap)).1;
        self.ai_measure.put(
            index,
            AiMeasure {
                hash,
                wrap,
                natural,
                height,
            },
        );
        (natural, height)
    }

    /// This message's shaped line at `wrap` and the output's `scale`, reused between frames: the
    /// returned value is the caller's to paint with and hand back through [`Self::store_ai_layout`].
    fn ai_layout(
        &mut self,
        index: usize,
        text: &str,
        wrap: f32,
        scale: f32,
    ) -> Option<PreparedText> {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let hash = hasher.finish();
        let (prepared, fresh) = self.ai_measure.take_layout(index, hash, wrap, scale)?;
        if let Some(prepared) = prepared {
            return Some(prepared);
        }
        debug_assert!(fresh || true);
        let item = TextItem {
            x: 0.0,
            y: 0.0,
            color: AI_TEXT.to_string(),
            size: AI_TEXT_SIZE,
            text: text.to_string(),
            link: None,
            container: None,
        };
        let screen = Screen {
            scale,
            view: View::default(),
        };
        Some(self.prepare_text(text, &item, screen, Some(wrap), Markup::Raw))
    }

    /// The flattened transcript character offset under a screen point in the AI log, for mouse
    /// selection and drag updates. A point outside the bubbles clamps to the nearest end; `scale` is
    /// the output's device scale, which is what the cached text layout was shaped at.
    pub fn ai_selection_at(
        &mut self,
        view: &AiView,
        layout: &AiPanelLayout,
        x: f32,
        y: f32,
        scale: f32,
    ) -> Option<usize> {
        if view.messages.is_empty() {
            return None;
        }
        let wrap = ai_bubble_wrap(layout.log.w);
        let mut bubbles = Vec::new();
        let mut top = layout.log.y + AI_LOG_INSET - view.scroll;
        let mut flat_at = 0usize;
        for (index, message) in view.messages.iter().enumerate() {
            let mut display = message.text.clone();
            if message.streaming {
                display.push('\u{258d}');
            }
            let (natural, text_h) = self.ai_measure(index, &display, wrap);
            let bubble_w = natural.min(wrap) + 2.0 * AI_BUBBLE_PAD;
            let bubble = Rect {
                x: if message.user {
                    layout.log.x + layout.log.w - bubble_w
                } else {
                    layout.log.x
                },
                y: top,
                w: bubble_w,
                h: text_h + 2.0 * AI_BUBBLE_PAD,
            };
            let chars = message.text.chars().count();
            bubbles.push((index, bubble, flat_at, chars, display));
            flat_at += chars + 1;
            top += bubble.h + AI_MESSAGE_GAP;
        }
        let (index, bubble, flat_at, chars, display) = bubbles
            .iter()
            .min_by(|a, b| {
                let dist = |rect: Rect| {
                    if y < rect.y {
                        rect.y - y
                    } else if y > rect.y + rect.h {
                        y - (rect.y + rect.h)
                    } else {
                        0.0
                    }
                };
                dist(a.1)
                    .partial_cmp(&dist(b.1))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .cloned()?;
        let (natural, _) = self.ai_measure(index, &display, wrap);
        let bubble_w = natural.min(wrap) + 2.0 * AI_BUBBLE_PAD;
        let bubble = Rect {
            w: bubble_w,
            ..bubble
        };
        let local_x = (x - (bubble.x + AI_BUBBLE_PAD)) * scale;
        let clamped_y = y.clamp(
            bubble.y + AI_BUBBLE_PAD,
            bubble.y + bubble.h - AI_BUBBLE_PAD,
        );
        let local_y = (clamped_y - (bubble.y + AI_BUBBLE_PAD)) * scale;
        let Some(prepared) = self.ai_layout(index, &display, wrap, scale) else {
            return Some(flat_at);
        };
        let offset = char_at_point(&prepared, &display, local_x, local_y).min(chars);
        self.store_ai_layout(index, &display, wrap, scale, prepared);
        Some(flat_at + offset)
    }

    fn store_ai_layout(
        &mut self,
        index: usize,
        text: &str,
        wrap: f32,
        scale: f32,
        prepared: PreparedText,
    ) {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        self.ai_measure
            .put_layout(index, hasher.finish(), wrap, scale, prepared);
    }

    /// How tall the AI transcript is at `width`: every bubble, the gap between them, the error row and
    /// the inset above the first message. Zero when there is nothing to say, so the panel knows it has
    /// no scrollbar.
    pub fn ai_log_height(&mut self, view: &AiView, width: f32) -> f32 {
        if view.messages.is_empty() && view.error.is_none() {
            return 0.0;
        }
        let wrap = ai_bubble_wrap(width);
        let mut height = AI_LOG_INSET;
        for (index, message) in view.messages.iter().enumerate() {
            let (_, text_h) = self.ai_measure(index, &message.text, wrap);
            height += text_h + 2.0 * AI_BUBBLE_PAD + AI_MESSAGE_GAP;
        }
        if let Some(error) = &view.error {
            let (_, text_h) = self.ai_measure(view.messages.len(), error, wrap);
            height += text_h + AI_MESSAGE_GAP;
        }
        height
    }

    /// The diagram the answer is producing, drawn on the board it will be committed to: shapes first,
    /// in the order they were laid out (edges, then nodes), and every label centred on its node the way
    /// the commit will centre it.
    fn draw_ai_preview(
        &mut self,
        pixmap: &mut PixmapMut,
        preview: &Board,
        screen: Screen,
        sketch: &mut SketchCache,
    ) {
        let surface = (pixmap.width(), pixmap.height());
        for shape in &preview.shapes {
            if Self::in_view(screen, shape.paint_bounds(), surface) {
                draw_shape_cached(pixmap, shape, screen, sketch);
            }
        }
        for text in &preview.texts {
            let shape = text
                .container
                .and_then(|id| preview.shapes.iter().find(|shape| shape.id == id));
            let wrap = shape.and_then(Shape::label_wrap);
            let item = match shape {
                Some(shape) => self.place_bound_text(text, shape),
                None => text.clone(),
            };
            if Self::in_view(screen, item.paint_bounds(), surface) {
                self.draw_text(pixmap, &item, screen, None, None, wrap);
            }
        }
    }

    /// The AI panel: a card on the right of the output, the transcript on it, the input line under the
    /// transcript and a send button. Screen space, so it is the same size at every zoom.
    fn draw_ai_panel(
        &mut self,
        pixmap: &mut PixmapMut,
        layout: &AiPanelLayout,
        view: &AiView,
        scale: f32,
    ) {
        if view.grow <= 0.0 {
            return;
        }
        // The card slides the last few pixels into place; every rectangle, clip and label comes from
        // the shifted layout, so the whole panel moves as one piece.
        let layout = &shifted(layout, (view.grow - 1.0) * AI_PANEL_SLIDE);
        let screen = Screen {
            scale,
            view: View::default(),
        };
        let panel = screen.ui_rect(layout.panel);
        // The card is its fill and one hairline. An inner shadow here reads as a dark grey rim against
        // the canvas, which is not what the rest of the interface's plates look like.
        round_rect(
            pixmap,
            panel,
            AI_PANEL_RADIUS * scale,
            parse_hex(AI_PANEL_FILL),
            Some((parse_hex(TOOLBAR_BLOCK_EDGE), TOOLBAR_HAIRLINE * scale)),
        );

        // The header: what the panel is, what the request is doing, and the way out.
        let title = toolbar_text(
            layout.header.x,
            layout.header.y,
            layout.header.h,
            AI_TITLE_SIZE,
            TOOLBAR_FOREGROUND,
            "AI mind map",
        );
        self.draw_text(pixmap, &title, screen, None, None, None);
        let mut after = layout.header.x + self.measure_text("AI mind map", AI_TITLE_SIZE, None).0;
        // Which arrangement the diagram on the board is drawn in: the same map redrawn is a different
        // view, not a different answer, so the name belongs in the header rather than in the transcript.
        if let Some(name) = view.view {
            let label = toolbar_text(
                after + AI_TITLE_GAP,
                layout.header.y,
                layout.header.h,
                AI_STATUS_SIZE,
                AI_MUTED,
                name,
            );
            self.draw_text(pixmap, &label, screen, None, None, None);
            after = label.x + self.measure_text(name, AI_STATUS_SIZE, None).0;
        }
        if view.streaming {
            let status = toolbar_text(
                after + AI_TITLE_GAP,
                layout.header.y,
                layout.header.h,
                AI_STATUS_SIZE,
                AI_MUTED,
                "thinking\u{2026}",
            );
            self.draw_text(pixmap, &status, screen, None, None, None);
        }
        // A button under the pointer wears a wash that opens on the same spring the rail's blocks use.
        let wash = |pixmap: &mut PixmapMut, rect: Rect, hovered: bool| {
            if !hovered {
                return;
            }
            let mut fill = parse_hex(TOOLBAR_HOVER_FILL);
            fill[3] = (fill[3] as f32 * view.hover_grow.clamp(0.0, 1.0)) as u8;
            round_rect(
                pixmap,
                screen.ui_rect(rect),
                TOOLBAR_RADIUS * scale,
                fill,
                None,
            );
        };
        // The view control: a small plate with its word, beside the way out.
        round_rect(
            pixmap,
            screen.ui_rect(layout.view),
            TOOLBAR_RADIUS * scale,
            parse_hex(AI_BUTTON_MUTED),
            None,
        );
        wash(pixmap, layout.view, view.hover == Some(AiButton::View));
        let word = self.measure_text("view", AI_STATUS_SIZE, None).0;
        let control = toolbar_text(
            layout.view.x + (layout.view.w - word) / 2.0,
            layout.view.y,
            layout.view.h,
            AI_STATUS_SIZE,
            TOOLBAR_FOREGROUND,
            "view",
        );
        self.draw_text(pixmap, &control, screen, None, None, None);
        wash(pixmap, layout.close, view.hover == Some(AiButton::Close));
        let glyph = self.measure_text("\u{00d7}", AI_CLOSE_SIZE, None).0;
        let close = toolbar_text(
            layout.close.x + (layout.close.w - glyph) / 2.0,
            layout.close.y,
            layout.close.h,
            AI_CLOSE_SIZE,
            TOOLBAR_LABEL_TEXT,
            "\u{00d7}",
        );
        self.draw_text(pixmap, &close, screen, None, None, None);

        // The transcript, clipped to its window: it scrolls under the header and the input line.
        let wrap = ai_bubble_wrap(layout.log.w);
        let mut y = layout.log.y + AI_LOG_INSET - view.scroll;
        let mut flat_at = 0usize;
        let selected_range = view
            .selection
            .map(|(anchor, focus)| (anchor.min(focus), anchor.max(focus)));
        for (index, message) in view.messages.iter().enumerate() {
            let mut display = message.text.clone();
            if message.streaming {
                // The cursor is display only: it is never part of the answer that is sent back or
                // parsed for a diagram.
                display.push('\u{258d}');
            }
            let text_chars = message.text.chars().count();
            let message_start = flat_at;
            let message_end = message_start + text_chars;
            flat_at = message_end + 1;
            let local_selection = selected_range.and_then(|(start, end)| {
                let from = start.max(message_start);
                let to = end.min(message_end);
                (from < to).then(|| (from - message_start, to - message_start))
            });
            // One measurement per message, shared with the height above and reused across frames.
            let (natural, text_h) = self.ai_measure(index, &display, wrap);
            let bubble_w = natural.min(wrap) + 2.0 * AI_BUBBLE_PAD;
            let bubble = Rect {
                x: if message.user {
                    layout.log.x + layout.log.w - bubble_w
                } else {
                    layout.log.x
                },
                y,
                w: bubble_w,
                h: text_h + 2.0 * AI_BUBBLE_PAD,
            };
            y += bubble.h + AI_MESSAGE_GAP;
            if bubble.y + bubble.h < layout.log.y || bubble.y > layout.log.y + layout.log.h {
                continue;
            }
            // The plate is cut at the log's edges: a bubble scrolled half out of the window must not
            // paint over the header above it or the input line below it. A repair note is a plain
            // muted line between the two attempts, not a bubble of its own.
            let (plate, cut) = trim_to(bubble, layout.log);
            if !message.repair {
                round_rect(
                    pixmap,
                    screen.ui_rect(plate),
                    if cut { 0.0 } else { AI_BUBBLE_RADIUS * scale },
                    parse_hex(if message.user {
                        AI_BUBBLE_USER
                    } else {
                        AI_BUBBLE_ASSISTANT
                    }),
                    None,
                );
            }
            let item = TextItem {
                x: bubble.x + AI_BUBBLE_PAD,
                y: bubble.y + AI_BUBBLE_PAD,
                color: if message.repair {
                    AI_MUTED.to_string()
                } else {
                    AI_TEXT.to_string()
                },
                size: AI_TEXT_SIZE,
                text: display.clone(),
                link: None,
                container: None,
            };
            // The shaped line is reused: a scrolling transcript must not re-shape its own text on every
            // frame, which is what made the panel cost more than the whole rail.
            if let Some(mut prepared) = self.ai_layout(index, &display, wrap, scale) {
                if let Some((start, end)) = local_selection {
                    let start = char_byte(&display, start);
                    let end = char_byte(&display, end);
                    let accent = parse_hex(TOOLBAR_ACCENT);
                    let ink = Color::rgba(accent[0], accent[1], accent[2], 96);
                    for span in selection_spans(&prepared, &display, start, end) {
                        let piece = Rect {
                            x: item.x + span.x / scale.max(0.01),
                            y: item.y + span.y / scale.max(0.01),
                            w: span.w / scale.max(0.01),
                            h: span.h / scale.max(0.01),
                        };
                        let (visible, _) = trim_to(piece, layout.log);
                        if visible.w > 0.0 && visible.h > 0.0 {
                            fill(
                                pixmap,
                                visible.x * scale,
                                visible.y * scale,
                                visible.w * scale,
                                visible.h * scale,
                                ink,
                            );
                        }
                    }
                }
                paint_prepared_text(
                    pixmap,
                    &mut self.font_system,
                    &mut self.cache,
                    &item,
                    screen,
                    &mut prepared,
                    None,
                    Some(layout.log),
                );
                self.store_ai_layout(index, &display, wrap, scale, prepared);
            }
        }
        // A failed question gets the one control that answers it: the same words, sent again.
        if let Some(rect) = self.ai_retry_rect(view, layout) {
            round_rect(
                pixmap,
                screen.ui_rect(rect),
                AI_BUBBLE_RADIUS * scale,
                parse_hex(AI_BUTTON_MUTED),
                None,
            );
            wash(pixmap, rect, view.hover == Some(AiButton::Retry));
            let glyph = self.measure_text("\u{21bb}", AI_STATUS_SIZE, None).0;
            let item = toolbar_text(
                rect.x + (rect.w - glyph) / 2.0,
                rect.y,
                rect.h,
                AI_STATUS_SIZE,
                TOOLBAR_FOREGROUND,
                "\u{21bb}",
            );
            self.draw_text(pixmap, &item, screen, None, None, None);
        }
        if let Some(error) = &view.error {
            let item = TextItem {
                x: layout.log.x,
                y,
                color: AI_ERROR.to_string(),
                size: AI_TEXT_SIZE,
                text: error.clone(),
                link: None,
                container: None,
            };
            self.draw_text_clipped(pixmap, &item, screen, None, Some(wrap), Some(layout.log));
        }
        if view.messages.is_empty() && view.error.is_none() {
            let welcome = toolbar_text(
                layout.log.x,
                layout.log.y + AI_LOG_INSET,
                AI_TITLE_SIZE,
                AI_TITLE_SIZE,
                AI_MUTED,
                "Describe a mind map",
            );
            self.draw_text_clipped(pixmap, &welcome, screen, None, Some(wrap), Some(layout.log));
            let hint = toolbar_text(
                layout.log.x,
                layout.log.y + AI_LOG_INSET + AI_TITLE_SIZE * LINE_HEIGHT_SCALE + AI_MESSAGE_GAP,
                AI_STATUS_SIZE,
                AI_STATUS_SIZE,
                AI_MUTED,
                "Enter sends \u{00b7} Shift+Enter adds a line",
            );
            self.draw_text_clipped(pixmap, &hint, screen, None, Some(wrap), Some(layout.log));
        }
        let content = self.ai_log_height(view, layout.log.w);
        if content > layout.log.h {
            let max = content - layout.log.h;
            let thumb =
                (layout.log.h * (layout.log.h / content).clamp(0.0, 1.0)).max(AI_SCROLLBAR_MIN);
            let at = if max > 0.0 {
                (view.scroll / max).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let bar = Rect {
                x: layout.scrollbar.x,
                y: layout.log.y + at * (layout.log.h - thumb),
                w: layout.scrollbar.w,
                h: thumb,
            };
            // A burst that is accelerating says how far a step now goes, on the strip itself: the strip
            // leaves the number's rows empty rather than being drawn through the digits.
            let label = (view.burst > 1.0)
                .then(|| burst_label(view.burst))
                .map(|text| {
                    let (w, h) = self.measure_text(&text, AI_BURST_SIZE, None);
                    let x = (bar.x - 4.0 - w).max(layout.log.x);
                    let y = (bar.y + bar.h / 2.0 - h / 2.0).clamp(
                        layout.log.y,
                        (layout.log.y + layout.log.h - h).max(layout.log.y),
                    );
                    (text, Rect { x, y, w, h })
                });
            let ink = Color::rgba(10, 132, 255, 128);
            for segment in strip_segments(bar, label.as_ref().map(|(_, rect)| *rect)) {
                let segment = screen.ui_rect(segment);
                fill(
                    pixmap,
                    segment.x,
                    segment.y,
                    segment.w.max(1.0),
                    segment.h,
                    ink,
                );
            }
            if let Some((text, rect)) = label {
                let item = TextItem {
                    x: rect.x,
                    y: rect.y,
                    color: AI_TEXT.to_string(),
                    size: AI_BURST_SIZE,
                    text,
                    link: None,
                    container: None,
                };
                self.draw_text_clipped(pixmap, &item, screen, None, None, Some(layout.log));
            }
        }

        // The pending Patch's counts and the context disclosure sit above the input plate: what
        // Accept will change, and what a send carries and leaves out (ADR 0013).
        if let Some(summary) = &view.summary {
            let item = TextItem {
                x: layout.summary.x,
                y: layout.summary.y,
                color: AI_TEXT.to_string(),
                size: AI_STATUS_SIZE,
                text: summary.clone(),
                link: None,
                container: None,
            };
            self.draw_text_clipped(
                pixmap,
                &item,
                screen,
                None,
                Some(layout.summary.w),
                Some(layout.summary),
            );
        }
        if !view.disclosure.is_empty() {
            let item = TextItem {
                x: layout.disclosure.x,
                y: layout.disclosure.y,
                color: AI_MUTED.to_string(),
                size: AI_STATUS_SIZE,
                text: view.disclosure.clone(),
                link: None,
                container: None,
            };
            self.draw_text_clipped(
                pixmap,
                &item,
                screen,
                None,
                Some(layout.disclosure.w),
                Some(layout.disclosure),
            );
        }
        // The input line: the typed question, the input method's preedit where the caret is, and a
        // placeholder when there is nothing to type over.
        round_rect(
            pixmap,
            screen.ui_rect(layout.input),
            AI_BUBBLE_RADIUS * scale,
            parse_hex(AI_INPUT_FILL),
            Some((parse_hex(TOOLBAR_BLOCK_EDGE), TOOLBAR_HAIRLINE * scale)),
        );
        let text_box = Rect {
            x: layout.input.x + AI_BUBBLE_PAD,
            y: layout.input.y + AI_BUBBLE_PAD,
            w: (layout.input.w - 2.0 * AI_BUBBLE_PAD).max(1.0),
            h: (layout.input.h - 2.0 * AI_BUBBLE_PAD).max(1.0),
        };
        let item = TextItem {
            x: text_box.x,
            y: text_box.y,
            color: AI_TEXT.to_string(),
            size: AI_TEXT_SIZE,
            text: view.input.text.clone(),
            link: None,
            container: None,
        };
        if view.input.text.is_empty() && view.preedit.is_empty() && !view.focus {
            let placeholder = TextItem {
                text: "Ask for a mind map\u{2026}".to_string(),
                color: AI_MUTED.to_string(),
                ..item
            };
            self.draw_text_clipped(
                pixmap,
                &placeholder,
                screen,
                None,
                Some(text_box.w),
                Some(layout.input),
            );
        } else {
            let live = TextOverlay {
                item: item.clone(),
                buffer: view.input.clone(),
                index: None,
                note: None,
                preedit: view.preedit.clone(),
            };
            self.draw_text_clipped(
                pixmap,
                &item,
                screen,
                Some(&live),
                Some(text_box.w),
                Some(layout.input),
            );
        }

        // The button says what it does: send while idle, stop while an answer is arriving, and
        // accept while a finished answer waits for review. A muted fill on stop rather than a
        // disabled control, because stopping is the useful action.
        let label = if view.streaming {
            "stop"
        } else if view.pending {
            "accept"
        } else {
            "send"
        };
        round_rect(
            pixmap,
            screen.ui_rect(layout.send),
            AI_BUBBLE_RADIUS * scale,
            parse_hex(if view.streaming {
                AI_BUTTON_MUTED
            } else {
                TOOLBAR_ACCENT
            }),
            None,
        );
        let label_w = self.measure_text(label, AI_SEND_SIZE, None).0;
        let button = toolbar_text(
            layout.send.x + (layout.send.w - label_w) / 2.0,
            layout.send.y,
            layout.send.h,
            AI_SEND_SIZE,
            TOOLBAR_FOREGROUND,
            label,
        );
        self.draw_text(pixmap, &button, screen, None, None, None);
        wash(pixmap, layout.send, view.hover == Some(AiButton::Send));
        if view.pending {
            round_rect(
                pixmap,
                screen.ui_rect(layout.discard),
                AI_BUBBLE_RADIUS * scale,
                parse_hex(AI_BUTTON_MUTED),
                None,
            );
            let word = self.measure_text("discard", AI_SEND_SIZE, None).0;
            let button = toolbar_text(
                layout.discard.x + (layout.discard.w - word) / 2.0,
                layout.discard.y,
                layout.discard.h,
                AI_SEND_SIZE,
                TOOLBAR_FOREGROUND,
                "discard",
            );
            self.draw_text(pixmap, &button, screen, None, None, None);
            wash(
                pixmap,
                layout.discard,
                view.hover == Some(AiButton::Discard),
            );
        }
        if let Some(at) = view.copy_menu
            && view.selection.is_some_and(|(a, b)| a != b)
        {
            let rect = ai_copy_menu_rect(layout, at);
            round_rect(
                pixmap,
                screen.ui_rect(rect),
                AI_BUBBLE_RADIUS * scale,
                parse_hex(TOOLBAR_PLATE_FILL),
                Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
            );
            let word = self.measure_text("copy", AI_TEXT_SIZE, None).0;
            let label = toolbar_text(
                rect.x + (rect.w - word) / 2.0,
                rect.y,
                rect.h,
                AI_TEXT_SIZE,
                TOOLBAR_FOREGROUND,
                "copy",
            );
            self.draw_text(pixmap, &label, screen, None, None, None);
        }
    }

    /// The box of the retry that stands beside a failed question, if the panel shows one. One walk of the
    /// transcript serves both the drawing and the press, so what is drawn is what is hit, and a bubble
    /// scrolled out of the window has no control to aim at.
    pub fn ai_retry_rect(&mut self, view: &AiView, layout: &AiPanelLayout) -> Option<Rect> {
        view.error.as_ref()?;
        let wrap = ai_bubble_wrap(layout.log.w);
        let mut y = layout.log.y + AI_LOG_INSET - view.scroll;
        let mut question: Option<Rect> = None;
        for (index, message) in view.messages.iter().enumerate() {
            let mut display = message.text.clone();
            if message.streaming {
                display.push('\u{258d}');
            }
            let (natural, text_h) = self.ai_measure(index, &display, wrap);
            let bubble_w = natural.min(wrap) + 2.0 * AI_BUBBLE_PAD;
            let bubble = Rect {
                x: if message.user {
                    layout.log.x + layout.log.w - bubble_w
                } else {
                    layout.log.x
                },
                y,
                w: bubble_w,
                h: text_h + 2.0 * AI_BUBBLE_PAD,
            };
            y += bubble.h + AI_MESSAGE_GAP;
            if message.user {
                question = Some(bubble);
            }
        }
        let bubble = question?;
        let side = AI_TITLE_SIZE + AI_BUBBLE_PAD;
        let box_ = Rect {
            x: (bubble.x - AI_BUBBLE_PAD - side).max(layout.log.x),
            y: bubble.y + bubble.h - side,
            w: side,
            h: side,
        };
        (box_.y >= layout.log.y && box_.y + box_.h <= layout.log.y + layout.log.h).then_some(box_)
    }

    /// Which control of the panel a pointer position is on, if any.
    pub fn ai_button_at(
        &mut self,
        view: &AiView,
        layout: &AiPanelLayout,
        x: f32,
        y: f32,
    ) -> Option<AiButton> {
        let retry = self.ai_retry_rect(view, layout);
        if view.pending && layout.panel.contains(x, y) && layout.discard.contains(x, y) {
            return Some(AiButton::Discard);
        }
        ai_button_in(layout, retry, x, y)
    }

    /// Draw the committed document into `pixmap`: the raster build, and the fallback for a frame
    /// whose raster could not be allocated. The shaped-line cache is filled here, once per
    /// document change, so a frame that reuses the raster shapes no text at all. `backdrop` is the
    /// background the document is drawn on: the whole pixmap is cleared and the pattern painted
    /// first, so this is the one place a frame's background comes from.
    #[allow(clippy::too_many_arguments)]
    fn draw_document(
        &mut self,
        pixmap: &mut PixmapMut,
        ann: &Board,
        screen: Screen,
        text: &mut TextLayoutCache,
        sketch: &mut SketchCache,
        skip: &[ItemId],
        backdrop: Backdrop,
    ) {
        paint_backdrop(pixmap, backdrop, screen.scale, screen.view);
        let surface = (pixmap.width(), pixmap.height());
        for (index, s) in ann.strokes.iter().enumerate() {
            if skip.contains(&ItemId::Stroke(index)) {
                continue;
            }
            let Some(bounds) = s.paint_bounds() else {
                continue;
            };
            if !Self::in_view(screen, bounds, surface) {
                continue;
            }
            draw_stroke_cached(pixmap, s, screen, sketch);
        }
        for (index, s) in ann.shapes.iter().enumerate() {
            if skip.contains(&ItemId::Shape(index)) {
                continue;
            }
            if !Self::in_view(screen, s.paint_bounds(), surface) {
                continue;
            }
            self.draw_shape_live(pixmap, s, screen, sketch);
        }
        for (index, item) in ann.texts.iter().enumerate() {
            // The box under edit is the overlay's, and a box a gesture is dragging is drawn with
            // the live gesture: the raster must not hold either, because the live one is what the
            // frame paints over it. A live text that has become shorter would otherwise leave the
            // committed glyphs behind.
            if skip.contains(&ItemId::Text(index)) {
                continue;
            }
            let wrap = ann.text_wrap(item);
            let bounds = match ann.text_container(item) {
                Some(shape) => item
                    .paint_bounds()
                    .union(shape.paint_bounds().grown(item.size)),
                None => item.paint_bounds(),
            };
            if !Self::in_view(screen, bounds, surface) {
                continue;
            }
            let size = screen.len(item.size);
            if !text.matches(index, &item.text, size, wrap) {
                let layout = self.prepare_text(&item.text, item, screen, wrap, Markup::Rendered);
                text.insert(index, &item.text, size, wrap, layout);
            }
            if let Some(layout) = text.get_mut(index) {
                self.draw_prepared_text(pixmap, item, screen, layout, None);
            }
        }
        // Notes last: a note is what the user reads the drawing against, so nothing a later tool draws
        // can bury it, and the pointer hits what it can see.
        for (index, note) in ann.notes.iter().enumerate() {
            if skip.contains(&ItemId::Note(index)) {
                continue;
            }
            // The square is exact, but the border is stroked along it: a hairline may reach past.
            if !Self::in_view(screen, note.bounds().grown(2.0), surface) {
                continue;
            }
            self.draw_note(pixmap, note, screen, None);
        }
    }

    /// Whether a canvas-space paint box can contribute a pixel to a surface of `surface` device
    /// pixels. The margin covers anti-aliasing and the half-hairline a stroked edge may add, so a
    /// box that only touches the surface still draws.
    fn in_view(screen: Screen, bounds: Rect, surface: (u32, u32)) -> bool {
        let viewport = Rect {
            x: 0.0,
            y: 0.0,
            w: surface.0 as f32,
            h: surface.1 as f32,
        };
        screen
            .rect(bounds)
            .intersects(viewport.grown(2.0 * screen.scale))
    }

    /// Draw the document at a coarser rung and scale it up into `target`, which is what a moving
    /// canvas spends instead of a full-resolution document: every pixel is laid down once, over
    /// `quality` of the area.
    ///
    /// The scaling is a replication of whole pixels by an integer factor rather than a resample,
    /// because tiny-skia has no fast path for transforming an image at all: filling the surface with a
    /// scaled `Pattern`, or `draw_pixmap` with a scale transform, costs 70 to 215 ms at 3840x2160 on
    /// this machine, against 6 ms for copying the rows out by hand. A source pixel is therefore
    /// repeated `factor` times across and `factor` times down, which is coarse and never blurry, and
    /// the anti-aliasing the document already carries comes with it.
    #[allow(clippy::too_many_arguments)]
    fn draw_document_coarse(
        &mut self,
        target: &mut PixmapMut,
        coarse: &mut Option<Pixmap>,
        ann: &Board,
        screen: Screen,
        text: &mut TextLayoutCache,
        sketch: &mut SketchCache,
        skip: &[ItemId],
        backdrop: Backdrop,
        quality: f32,
    ) {
        // The rung is a whole-pixel factor: any fraction is rounded, and a factor of one is not a
        // rung at all.
        let factor = (1.0 / quality.max(f32::EPSILON)).round().max(1.0) as u32;
        let (tw, th) = (target.width(), target.height());
        if factor < 2 {
            self.draw_document(target, ann, screen, text, sketch, skip, backdrop);
            return;
        }
        let (w, h) = (tw.div_ceil(factor), th.div_ceil(factor));
        if !coarse
            .as_ref()
            .is_some_and(|pm| pm.width() == w && pm.height() == h)
        {
            *coarse = Pixmap::new(w, h);
        }
        let Some(pixmap) = coarse.as_mut() else {
            // No pixmap to spare: the frame is drawn at full resolution rather than left stale.
            self.draw_document(target, ann, screen, text, sketch, skip, backdrop);
            return;
        };
        // The same document on a smaller surface: the *view* is what shrinks, once — a device pixel is
        // `screen.point`, which is the view's screen position times the output's scale, so dividing
        // both would draw the document at a quarter of its size rather than a half.
        let coarse_screen = Screen {
            scale: screen.scale,
            view: View {
                zoom: screen.view.zoom / factor as f32,
                offset: [
                    screen.view.offset[0] / factor as f32,
                    screen.view.offset[1] / factor as f32,
                ],
            },
        };
        self.draw_document(
            &mut pixmap.as_mut(),
            ann,
            coarse_screen,
            text,
            sketch,
            skip,
            backdrop,
        );

        let (cw, ch) = (pixmap.width() as usize, pixmap.height() as usize);
        let stride = tw as usize * 4;
        let factor = factor as usize;
        let mut row = vec![0u8; stride];
        let data = pixmap.data();
        let out = target.data_mut();
        for dy in 0..th as usize {
            let sy = (dy / factor).min(ch - 1);
            let source = &data[sy * cw * 4..(sy + 1) * cw * 4];
            // One source pixel at a time, written `factor` times across. The inner loop is a runtime
            // length, which is why the doubling it actually uses has its own arm: a bounded copy per
            // destination pixel measured four times as long as one store per source pixel.
            let pixels = source.as_chunks::<4>().0;
            if factor == 2 {
                for (chunk, pixel) in row.as_chunks_mut::<8>().0.iter_mut().zip(pixels) {
                    chunk[..4].copy_from_slice(pixel);
                    chunk[4..].copy_from_slice(pixel);
                }
                // An odd destination width leaves one pixel past the paired chunks.
                if tw as usize % 2 == 1
                    && let (Some(pixel), Some(last)) =
                        (pixels.last(), row.as_chunks_mut::<4>().0.last_mut())
                {
                    last.copy_from_slice(pixel);
                }
            } else {
                let mut dx = 0;
                for pixel in pixels {
                    for _ in 0..factor {
                        if dx == tw as usize {
                            break;
                        }
                        row[dx * 4..dx * 4 + 4].copy_from_slice(pixel);
                        dx += 1;
                    }
                }
            }
            out[dy * stride..(dy + 1) * stride].copy_from_slice(&row);
        }
    }

    /// The edit-mode toolbar. macOS idiom: a rail of translucent blocks, the armed tool's block
    /// and the active colour's swatch in the system accent. The block under the pointer stretches
    /// into a capsule that says what it does; every block is also a target, so the rectangles the
    /// press path asks for are laid out with the blocks drawn here.
    fn draw_toolbar(&mut self, pixmap: &mut PixmapMut, toolbar: &Toolbar, scale: f32) {
        let surface = (
            pixmap.width() as f32 / scale,
            pixmap.height() as f32 / scale,
        );
        let position = config::current().toolbar;
        let Some(pill) = self.cached_toolbar_pill(toolbar, surface, position) else {
            return;
        };
        let origin = position.origin(surface, pill.column);
        let local = |r: RailRect| position.place(origin, r);
        let device = |r: RailRect| {
            let r = local(r);
            Rect {
                x: r.x * scale,
                y: r.y * scale,
                w: r.w * scale,
                h: r.h * scale,
            }
        };
        // The plate the whole rail sits on: the block column, inset `TOOLBAR_PAD` from the blocks on
        // all four sides — which is exactly the column's own extent, since the column already carries
        // that padding at each end. Its width is the block column and not the room a stretched capsule
        // may take, so a capsule reaching past it is drawn over the wallpaper as its own block, rather
        // than the plate appearing to grow.
        let plate = device(RailRect {
            along: 0.0,
            across: -TOOLBAR_PAD,
            along_extent: pill.column,
            across_extent: TOOLBAR_BLOCK + 2.0 * TOOLBAR_PAD,
        });
        round_rect(
            pixmap,
            plate,
            TOOLBAR_RADIUS * scale,
            parse_hex(TOOLBAR_PLATE_FILL),
            Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
        );
        draw_card_shadow(pixmap, plate, TOOLBAR_RADIUS * scale, scale);
        // The open panel is one card beside the rail, not a stack of independently bordered rows.
        // It unfurls outward with the rows, so at the start of the animation it is only as wide as
        // their squares rather than appearing whole before them.
        if let Some(panel) = pill.panel {
            let grow = toolbar.panel_grow.clamp(0.0, 1.1);
            let base = TOOLBAR_BLOCK + 2.0 * TOOLBAR_PAD;
            let panel = match position {
                ToolbarPosition::Left | ToolbarPosition::Top => RailRect {
                    across_extent: base + (panel.across_extent - base) * grow,
                    ..panel
                },
                ToolbarPosition::Right | ToolbarPosition::Bottom => RailRect {
                    across: panel.across + panel.across_extent
                        - base
                        - (panel.across_extent - base) * grow,
                    across_extent: base + (panel.across_extent - base) * grow,
                    ..panel
                },
            };
            let card = device(panel);
            round_rect(
                pixmap,
                card,
                TOOLBAR_RADIUS * scale,
                parse_hex(TOOLBAR_BLOCK_FILL),
                Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
            );
            draw_card_shadow(pixmap, card, TOOLBAR_RADIUS * scale, scale);
        }
        // The line through the middle of the backdrop options: the four modes are one family, and
        // the line says so without a second plate. It is drawn behind the buttons.
        if toolbar.more
            && let Some(scrim) = pill
                .controls
                .iter()
                .find(|control| control.block.action == Some(ToolbarAction::Scrim))
                .map(|control| (control.along, control.across))
        {
            let c = parse_hex(TOOLBAR_BLOCK_EDGE);
            let last = 2.0 + (Backdrop::ALL.len() - 1) as f32;
            let (start, end) = if position.horizontal() {
                (
                    position.point(
                        origin,
                        scrim.0 + TOOLBAR_BLOCK,
                        scrim.1 + TOOLBAR_BLOCK / 2.0,
                    ),
                    position.point(
                        origin,
                        scrim.0
                            + (Backdrop::ALL.len() as f32) * TOOLBAR_DRAWER_X
                            + TOOLBAR_BLOCK / 2.0,
                        scrim.1 + TOOLBAR_BLOCK / 2.0,
                    ),
                )
            } else {
                (
                    position.point(
                        origin,
                        scrim.0 + TOOLBAR_BLOCK / 2.0,
                        TOOLBAR_DRAWER_X + TOOLBAR_BLOCK,
                    ),
                    position.point(
                        origin,
                        scrim.0 + TOOLBAR_BLOCK / 2.0,
                        last * TOOLBAR_DRAWER_X + TOOLBAR_BLOCK / 2.0,
                    ),
                )
            };
            let (x0, y0) = (start.0 * scale, start.1 * scale);
            let (x1, y1) = (end.0 * scale, end.1 * scale);
            let (dx, dy) = ((x1 - x0).abs(), (y1 - y0).abs());
            let thin = scale.max(1.0);
            fill(
                pixmap,
                x0.min(x1) - if dx < 0.01 { thin / 2.0 } else { 0.0 },
                y0.min(y1) - if dy < 0.01 { thin / 2.0 } else { 0.0 },
                dx.max(thin),
                dy.max(thin),
                Color::rgba(c[0], c[1], c[2], c[3]),
            );
        }
        draw_rail_separators(pixmap, &pill, origin, position, scale);
        // How far the block under the pointer has opened. The layout is settled, so a frame of the
        // transition only moves the capsule's trailing edge and the text that edge uncovers.
        let grow = toolbar.grow.clamp(0.0, 1.1);
        // Two passes: settled squares first, then every pop-out — a hovered capsule and a panel's
        // rows — so a pop-out covers the buttons it grows across instead of being cut by whichever
        // control happens to come later in the layout.
        for layer in [false, true] {
            for control in &pill.controls {
                let on_top = control.stretched || control.block.column == 1;
                if on_top != layer {
                    continue;
                }
                // A rail block's capsule opens under the pointer; a panel's rows open once, when the panel
                // does. Both grow from the block square, and neither moves while it opens.
                let opening = if control.block.column == 0 {
                    grow
                } else {
                    toolbar.panel_grow.clamp(0.0, 1.1)
                };
                let full = if position.horizontal() {
                    control.along_extent
                } else {
                    control.across_extent
                };
                let extent = if control.stretched {
                    TOOLBAR_BLOCK + (full - TOOLBAR_BLOCK) * opening
                } else {
                    full
                };
                // A block of the drawer is offset a column inward from the rail's.
                let block_local = RailRect {
                    along: control.along,
                    across: control.across,
                    along_extent: if position.horizontal() {
                        extent
                    } else {
                        TOOLBAR_BLOCK
                    },
                    across_extent: if position.horizontal() {
                        TOOLBAR_BLOCK
                    } else {
                        extent
                    },
                };
                let block = device(block_local);
                let capsule = local(block_local);
                // A stretched block is a capsule; a square block is a rounded square.
                let radius = if control.stretched {
                    TOOLBAR_BLOCK / 2.0
                } else {
                    TOOLBAR_RADIUS
                } * scale;
                let square_local = position.place(
                    origin,
                    RailRect {
                        along: control.along,
                        across: control.across,
                        along_extent: TOOLBAR_BLOCK,
                        across_extent: TOOLBAR_BLOCK,
                    },
                );
                let square = Rect {
                    x: square_local.x * scale,
                    y: square_local.y * scale,
                    w: TOOLBAR_BLOCK * scale,
                    h: TOOLBAR_BLOCK * scale,
                };
                // A rail block's caption is its own pill, set clear of the block: the rail stays a square and
                // the words float beside it, the way the selection card's hint sits above its control. The
                // drawer and a panel row are lists, and their capsules are still the row itself.
                let legend = (control.stretched
                    && control.block.column == 0
                    && control.block.action == Some(ToolbarAction::More))
                .then(|| drawer_legend(toolbar, &pill.overflow))
                .flatten();
                let line = TOOLBAR_TEXT_SIZE * LINE_HEIGHT_SCALE;
                let caption = (control.stretched
                    && control.block.column == 0
                    && capsule.w > TOOLBAR_BLOCK + 0.01)
                    .then(|| {
                        let clear = TOOLBAR_BLOCK + CAPTION_CLEARANCE;
                        let block_left =
                            square_local.x + square_local.w / 2.0 < capsule.x + capsule.w / 2.0;
                        let width = (capsule.w - clear).max(0.0);
                        // The `more` block's drawer list is one more line in the same pill, not a second
                        // surface beside it: the pill is tall enough to hold both, one label gap apart, with
                        // room under the second line for its descenders.
                        let height = CARD_HINT_H + if legend.is_some() { line + 4.0 } else { 0.0 };
                        // A two-line pill is taller than the block's own band, so it is centred on the
                        // block rather than clamped to it: the legend would otherwise hang out of the pill.
                        Rect {
                            x: if block_left {
                                capsule.x + clear
                            } else {
                                capsule.x
                            },
                            y: capsule.y + (TOOLBAR_BLOCK - height) / 2.0,
                            w: width,
                            h: height,
                        }
                    });
                // A caption is not part of the block: the pointer is on a square, and the wash, the accent
                // and the press all paint that square — never the room the pill floats over.
                let (block, radius) = if caption.is_some() {
                    (square, TOOLBAR_RADIUS * scale)
                } else {
                    (block, radius)
                };
                let hovered =
                    control.block.action.is_some() && control.block.action == toolbar.hover;
                // A block already selected keeps its accent: `active` outranks the press, so a tool
                // that is armed shows the stronger fill whether or not the pointer is holding it.
                let pressed = !control.block.active
                    && control.block.action.is_some()
                    && control.block.action == toolbar.pressed;
                if matches!(
                    control.block.action,
                    Some(ToolbarAction::More | ToolbarAction::Ai)
                ) && toolbar.ai_attention != crate::ai::Attention::Idle
                {
                    draw_ai_mark(
                        pixmap,
                        square,
                        toolbar.ai_attention,
                        toolbar.ai_working,
                        scale,
                    );
                }
                // The key on the block's face. It is the primary shortcut only; the capsule the block
                // opens into states the full key, an alternate or a chord included.
                let badge = control.block.action.and_then(badge_of);
                match &control.block.mark {
                    Mark::Swatch(index) => {
                        draw_swatch(
                            pixmap,
                            control,
                            block,
                            square,
                            scale,
                            face_wash(control.block.active, hovered, pressed),
                            Some(&config::current().colors[*index]),
                        );
                        // The chip is the colour itself, so the badge takes the ink a note on that
                        // colour would: no single foreground reads on all five palette entries.
                        if let Some(key) = badge {
                            let ink = note_ink(&config::current().colors[*index]);
                            self.draw_badge(pixmap, square, scale, key, ink);
                        }
                    }
                    Mark::Fill(fill) => draw_swatch(
                        pixmap,
                        control,
                        block,
                        square,
                        scale,
                        face_wash(control.block.active, hovered, pressed),
                        fill.map(|index| config::current().colors[index].as_str()),
                    ),
                    mark => {
                        // The rail is one card: its buttons share the plate and paint no square of
                        // their own. A pop-out still needs a surface over the plate, and an active
                        // tool still needs its accent. Panel rows keep their own capsules.
                        if control.block.column != 0 {
                            // The panel is one card: its rows paint only their own state, never a
                            // second capsule and border on top of that card.
                            if control.block.active {
                                round_rect(pixmap, block, radius, parse_hex(TOOLBAR_ACCENT), None);
                            } else if pressed {
                                round_rect(
                                    pixmap,
                                    block,
                                    radius,
                                    parse_hex(TOOLBAR_PRESS_FILL),
                                    None,
                                );
                            } else if hovered {
                                round_rect(
                                    pixmap,
                                    block,
                                    radius,
                                    parse_hex(TOOLBAR_HOVER_FILL),
                                    None,
                                );
                            }
                        } else if control.stretched && caption.is_none() {
                            round_rect(pixmap, block, radius, parse_hex(TOOLBAR_BLOCK_FILL), None);
                        } else if control.block.active {
                            round_rect(pixmap, block, radius, parse_hex(TOOLBAR_ACCENT), None);
                        } else if pressed {
                            round_rect(pixmap, block, radius, parse_hex(TOOLBAR_PRESS_FILL), None);
                        } else if hovered {
                            round_rect(pixmap, block, radius, parse_hex(TOOLBAR_HOVER_FILL), None);
                        }
                        // What the block draws stays where it is and the capsule grows to its right,
                        // so the block reads as the same square, stretched. An icon or the readout's
                        // number is centred in the square, never in the stretched rectangle.
                        match mark {
                            Mark::Icon(icon) => {
                                draw_icon(
                                    pixmap,
                                    *icon,
                                    square,
                                    scale,
                                    TOOLBAR_FOREGROUND,
                                    badge.is_some(),
                                );
                                if let Some(key) = badge {
                                    self.draw_badge(pixmap, square, scale, key, TOOLBAR_FOREGROUND);
                                }
                            }
                            Mark::Value(value) => {
                                let width = self.text_width(value, TOOLBAR_TEXT_SIZE);
                                let item = toolbar_text(
                                    square_local.x + (TOOLBAR_BLOCK - width) / 2.0,
                                    square_local.y,
                                    TOOLBAR_BLOCK,
                                    TOOLBAR_TEXT_SIZE,
                                    TOOLBAR_FOREGROUND,
                                    value,
                                );
                                self.draw_text(
                                    pixmap,
                                    &item,
                                    Screen {
                                        scale,
                                        view: View::default(),
                                    },
                                    None,
                                    None,
                                    None,
                                );
                            }
                            Mark::Swatch(_) | Mark::Fill(_) | Mark::Hit(_) | Mark::None => {}
                        }
                    }
                }
                let bare = control.block.mark == Mark::None;
                // A board's row shows its two buttons at its right end while the pointer is on it: the
                // name is clipped where they begin, and each button is a block-sized square of its own.
                let buttons = match control.block.action {
                    Some(ToolbarAction::Board(index)) => board_actions(toolbar, index),
                    _ => None,
                };
                let buttons_w = match buttons {
                    Some((true, _)) => 2.0 * TOOLBAR_BLOCK,
                    Some((false, _)) => TOOLBAR_BLOCK,
                    None => 0.0,
                };
                let label = row_label(toolbar, &control.block);
                // A text row — a board's name or the search — is decided here, so its card goes down
                // before anything is written on it: painted after, the card covered the very text it is
                // there to hold.
                let field = match control.block.action {
                    Some(ToolbarAction::Board(index)) => toolbar
                        .rename
                        .as_ref()
                        .filter(|edit| edit.index == index)
                        .map(|edit| (edit.cursor, edit.caret, edit.preedit.as_str(), edit.grow)),
                    Some(ToolbarAction::NewBoard) => toolbar
                        .rename
                        .as_ref()
                        .filter(|edit| edit.new)
                        .map(|edit| (edit.cursor, edit.caret, edit.preedit.as_str(), edit.grow)),
                    Some(ToolbarAction::Search) => toolbar.search.as_ref().map(|search| {
                        (
                            search.query.cursor,
                            search.caret,
                            search.preedit.as_str(),
                            1.0,
                        )
                    }),
                    _ => None,
                };
                if let Some((_, _, _, grow)) = field {
                    // The row turning into a field is a change of kind: it wears a card, and the card
                    // opens on the same spring every other pop-out uses instead of appearing.
                    let mut fill = parse_hex(TOOLBAR_BLOCK_FILL);
                    fill[3] = (fill[3] as f32 * grow.clamp(0.0, 1.0)) as u8;
                    round_rect(pixmap, capsule, TOOLBAR_RADIUS * scale, fill, None);
                }
                let button_rect = |slot: f32| {
                    let local = if position.horizontal() {
                        RailRect {
                            along: control.along + extent - slot * TOOLBAR_BLOCK,
                            across: control.across,
                            along_extent: TOOLBAR_BLOCK,
                            across_extent: TOOLBAR_BLOCK,
                        }
                    } else {
                        RailRect {
                            along: control.along,
                            across: control.across + extent - slot * TOOLBAR_BLOCK,
                            along_extent: TOOLBAR_BLOCK,
                            across_extent: TOOLBAR_BLOCK,
                        }
                    };
                    device(local)
                };
                // A search result states its own line, run by run: the label would be drawn under them.
                let own_runs = matches!(control.block.mark, Mark::Hit(_));
                if let Some(pill) = caption {
                    round_rect(
                        pixmap,
                        Rect {
                            x: pill.x * scale,
                            y: pill.y * scale,
                            w: pill.w * scale,
                            h: pill.h * scale,
                        },
                        TOOLBAR_RADIUS * scale,
                        parse_hex(TOOLBAR_PLATE_FILL),
                        Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
                    );
                }
                if (control.stretched || bare) && !label.is_empty() && !own_runs {
                    let text_width = self.text_width(label, TOOLBAR_TEXT_SIZE);
                    let (at_x, at_y, at_h) = match caption {
                        Some(pill) => {
                            let at_x = if position == ToolbarPosition::Right {
                                pill.x + pill.w - TOOLBAR_LABEL_PAD - text_width
                            } else {
                                pill.x + TOOLBAR_LABEL_PAD
                            };
                            // The word keeps its own 24 pt band at the top of the pill: centring it in a
                            // two-line pill put it halfway down and closed the gap to the legend.
                            (at_x, pill.y, CARD_HINT_H)
                        }
                        None => (
                            label_origin(position, capsule, bare, text_width),
                            capsule.y,
                            TOOLBAR_BLOCK,
                        ),
                    };
                    let item = toolbar_text(
                        at_x,
                        at_y,
                        at_h,
                        TOOLBAR_TEXT_SIZE,
                        if field.is_some() {
                            TOOLBAR_FOREGROUND
                        } else {
                            TOOLBAR_LABEL_TEXT
                        },
                        label,
                    );
                    // The label is uncovered by the pill growing over it: a glyph appears once the edge has
                    // passed it, and at rest the edge is past its trailing padding.
                    let reveal = if position == ToolbarPosition::Right {
                        Reveal::Before(caption.map_or(capsule.x, |pill| pill.x) + buttons_w)
                    } else {
                        Reveal::After(
                            caption.map_or(capsule.x + capsule.w, |pill| pill.x + pill.w)
                                - buttons_w,
                        )
                    };
                    self.draw_text_with(
                        pixmap,
                        &item,
                        Screen {
                            scale,
                            view: View::default(),
                        },
                        None,
                        Some(reveal),
                        None,
                    );
                }
                // A search result paints its own line, so the characters the query matched can take the
                // accent. The runs are laid out left to right at the same origin the row's label would
                // use, and clipped by the same capsule edge.
                if let Mark::Hit(runs) = &control.block.mark {
                    let text_width = self.text_width(label, TOOLBAR_TEXT_SIZE);
                    let mut x = label_origin(position, capsule, true, text_width);
                    let reveal = if position == ToolbarPosition::Right {
                        Reveal::Before(capsule.x + buttons_w)
                    } else {
                        Reveal::After(capsule.x + capsule.w - buttons_w)
                    };
                    for (text, matched) in runs {
                        // The focused row is accent-filled, so the runs inside it take the two inks that
                        // read on the accent: the match dark, the rest of the line white.
                        let ink = match (*matched, control.block.active) {
                            (true, false) => TOOLBAR_ACCENT,
                            (true, true) => TOOLBAR_BLOCK_FILL,
                            (false, true) => TOOLBAR_FOREGROUND,
                            (false, false) => TOOLBAR_LABEL_TEXT,
                        };
                        let item =
                            toolbar_text(x, capsule.y, TOOLBAR_BLOCK, TOOLBAR_TEXT_SIZE, ink, text);
                        self.draw_text_with(
                            pixmap,
                            &item,
                            Screen {
                                scale,
                                view: View::default(),
                            },
                            None,
                            Some(reveal),
                            None,
                        );
                        x += self.text_width(text, TOOLBAR_TEXT_SIZE);
                    }
                }
                if let Some((delete, _)) = buttons {
                    let index = match control.block.action {
                        Some(ToolbarAction::Board(index)) => index,
                        _ => 0,
                    };
                    if board_confirms(toolbar, index) {
                        let actions = [
                            ("no", ToolbarAction::CancelDeleteBoard),
                            ("yes", ToolbarAction::DeleteBoard(index)),
                        ];
                        for (number, (label, action)) in actions.iter().enumerate() {
                            let slot = (actions.len() - number) as f32;
                            let square = button_rect(slot);
                            self.draw_board_button(
                                pixmap,
                                toolbar.hover == Some(*action),
                                square,
                                scale,
                                label,
                            );
                        }
                    } else {
                        let mut actions = Vec::new();
                        if delete {
                            actions.push((Icon::Cross, ToolbarAction::AskDeleteBoard(index)));
                        }
                        actions.push((Icon::Pencil, ToolbarAction::RenameBoard(index)));
                        for (number, (icon, action)) in actions.iter().enumerate() {
                            let slot = (actions.len() - number) as f32;
                            let square = button_rect(slot);
                            // The button under the pointer states its own shape: a wash inside a hairline,
                            // inset far enough that the outline never meets the row's own rounded edge.
                            if toolbar.hover == Some(*action) {
                                let ring = square.grown(-TOOLBAR_HOVER_INSET * scale);
                                round_rect(
                                    pixmap,
                                    ring,
                                    (TOOLBAR_RADIUS - TOOLBAR_HOVER_INSET) * scale,
                                    parse_hex(TOOLBAR_HOVER_FILL),
                                    Some((parse_hex(TOOLBAR_FOREGROUND), TOOLBAR_HAIRLINE * scale)),
                                );
                            }
                            draw_icon(pixmap, *icon, square, scale, TOOLBAR_LABEL_TEXT, false);
                        }
                    }
                }
                // The caret sits after the buffer's text, and the preedit after the caret: a name — or a
                // search query — is typed in its row the way a text box is typed in the canvas.
                if let Some((cursor, caret, preedit, _)) = field {
                    let typed: String = label.chars().take(cursor).collect();
                    let text_width = self.text_width(label, TOOLBAR_TEXT_SIZE);
                    let x = label_origin(position, capsule, bare, text_width)
                        + self.text_width(&typed, TOOLBAR_TEXT_SIZE);
                    if caret {
                        let caret = Rect {
                            x: x * scale,
                            // Two pixels wide and most of the row's height: a one-pixel hairline on a
                            // dark row was a caret nobody could find.
                            y: (capsule.y + TOOLBAR_BLOCK * 0.12) * scale,
                            w: 2.0 * scale,
                            h: TOOLBAR_BLOCK * 0.76 * scale,
                        };
                        round_rect(pixmap, caret, 0.0, parse_hex(TOOLBAR_ACCENT), None);
                    }
                    if !preedit.is_empty() {
                        let item = toolbar_text(
                            x + TOOLBAR_HAIRLINE,
                            capsule.y,
                            TOOLBAR_BLOCK,
                            TOOLBAR_TEXT_SIZE,
                            TOOLBAR_FOREGROUND,
                            preedit,
                        );
                        let reveal = if position == ToolbarPosition::Right {
                            Reveal::Before(capsule.x)
                        } else {
                            Reveal::After(capsule.x + capsule.w)
                        };
                        self.draw_text_with(
                            pixmap,
                            &item,
                            Screen {
                                scale,
                                view: View::default(),
                            },
                            None,
                            Some(reveal),
                            None,
                        );
                    }
                }
                // The `more` block states what the drawer holds on a line under its own word, inside the same
                // pill: a control nobody can find is a control nobody uses. It is not drawn while the drawer is
                // open, because then the controls are on screen, each named by its own block.
                if let (Some(caption), Some(legend)) = (caption, &legend) {
                    let width = self.text_width(legend, TOOLBAR_TEXT_SIZE);
                    let x = if position == ToolbarPosition::Right {
                        caption.x + caption.w - TOOLBAR_LABEL_PAD - width
                    } else {
                        caption.x + TOOLBAR_LABEL_PAD
                    };
                    let item = toolbar_text(
                        x,
                        caption.y + CARD_HINT_H,
                        line + 4.0,
                        TOOLBAR_TEXT_SIZE,
                        TOOLBAR_LABEL_TEXT,
                        legend,
                    );
                    self.draw_text(
                        pixmap,
                        &item,
                        Screen {
                            scale,
                            view: View::default(),
                        },
                        None,
                        None,
                        None,
                    );
                }
            }
        }
        self.draw_palette_strip(pixmap, &pill, toolbar, origin, position, scale);
    }

    /// The choices the swatch is not showing, beside the swatch that is. The strip is one card, like
    /// the rail; a stroke chip keeps the number of its colour key, and the fill strip's last chip is the
    /// crossed square that says no fill.
    fn draw_palette_strip(
        &mut self,
        pixmap: &mut PixmapMut,
        pill: &ToolbarPill,
        toolbar: &Toolbar,
        origin: (f32, f32),
        position: ToolbarPosition,
        scale: f32,
    ) {
        let Some(strip) = palette_strip(pill, toolbar, origin, position) else {
            return;
        };
        let scaled = |r: Rect| Rect {
            x: r.x * scale,
            y: r.y * scale,
            w: r.w * scale,
            h: r.h * scale,
        };
        let grow = toolbar.palette_grow.clamp(0.0, 1.1);
        let full = strip.plate;
        let row = (full.w - 2.0 * TOOLBAR_PAD) * grow;
        let plate_x = if position == ToolbarPosition::Right {
            full.x + full.w - row - 2.0 * TOOLBAR_PAD
        } else {
            full.x
        };
        let plate = scaled(Rect {
            x: plate_x,
            y: full.y,
            w: row + 2.0 * TOOLBAR_PAD,
            h: full.h,
        });
        round_rect(
            pixmap,
            plate,
            TOOLBAR_RADIUS * scale,
            parse_hex(TOOLBAR_BLOCK_FILL),
            Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
        );
        draw_card_shadow(pixmap, plate, TOOLBAR_RADIUS * scale, scale);
        let colors = &config::current().colors;
        for (index, chip) in &strip.chips {
            let offset = if position == ToolbarPosition::Right {
                full.x + full.w - (chip.x + TOOLBAR_BLOCK)
            } else {
                chip.x - full.x
            };
            let chip_x = if position == ToolbarPosition::Right {
                plate.x + plate.w - TOOLBAR_BLOCK - offset * grow
            } else {
                plate.x + offset * grow
            };
            if chip_x + TOOLBAR_BLOCK > plate.x + plate.w + 0.5 || chip_x < plate.x - 0.5 {
                continue;
            }
            let rect = scaled(Rect {
                x: chip_x,
                y: chip.y,
                w: TOOLBAR_BLOCK,
                h: TOOLBAR_BLOCK,
            });
            let action = chip_action(strip.palette, *index);
            draw_chip(
                pixmap,
                rect,
                scale,
                index.map(|index| colors[index].as_str()),
                false,
                face_wash(
                    false,
                    toolbar.hover == Some(action),
                    toolbar.pressed == Some(action),
                ),
            );
            // Only the stroke palette has keys: a fill colour is picked from this card alone.
            if strip.palette == Palette::Stroke
                && let Some(index) = index
            {
                let key = ["1", "2", "3", "4", "5"]
                    .get(*index)
                    .copied()
                    .unwrap_or("?");
                self.draw_badge(pixmap, rect, scale, key, note_ink(&colors[*index]));
            }
        }
        if grow < 0.95 {
            return;
        }
        let Some((index, _)) = strip
            .chips
            .iter()
            .find(|(index, _)| toolbar.hover == Some(chip_action(strip.palette, *index)))
        else {
            return;
        };
        let label = match (strip.palette, index) {
            (Palette::Stroke, Some(index)) => {
                let key = ["1", "2", "3", "4", "5"]
                    .get(*index)
                    .copied()
                    .unwrap_or("?");
                format!("colour {} ({key})", index + 1)
            }
            (Palette::Fill, Some(index)) => format!("fill colour {}", index + 1),
            (Palette::Fill, None) => "no fill".to_string(),
            (Palette::Stroke, None) => return,
        };
        let width = self.text_width(&label, TOOLBAR_TEXT_SIZE) + 2.0 * TOOLBAR_LABEL_PAD;
        let surface = (
            pixmap.width() as f32 / scale,
            pixmap.height() as f32 / scale,
        );
        let plate_rect = strip.plate;
        let mut x = plate_rect.x + plate_rect.w + TOOLBAR_GAP;
        if x + width > surface.0 - TOOLBAR_MARGIN {
            x = plate_rect.x - TOOLBAR_GAP - width;
        }
        let x = x.max(TOOLBAR_MARGIN);
        let y = plate_rect.y + (plate_rect.h - TOOLBAR_BLOCK) / 2.0;
        let capsule = Rect {
            x: x * scale,
            y: y * scale,
            w: width * scale,
            h: TOOLBAR_BLOCK * scale,
        };
        round_rect(
            pixmap,
            capsule,
            TOOLBAR_RADIUS * scale,
            parse_hex(TOOLBAR_BLOCK_FILL),
            Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
        );
        let item = toolbar_text(
            x + TOOLBAR_LABEL_PAD,
            y,
            TOOLBAR_BLOCK,
            TOOLBAR_TEXT_SIZE,
            TOOLBAR_LABEL_TEXT,
            &label,
        );
        self.draw_text(
            pixmap,
            &item,
            Screen {
                scale,
                view: View::default(),
            },
            None,
            None,
            None,
        );
    }

    /// The zoom percentage and the two history cards, on the edge opposite the rail. They are
    /// separate from the rail's cached layout: no block owns them and they never widen a capsule.
    fn draw_cards(
        &mut self,
        pixmap: &mut PixmapMut,
        toolbar: &Toolbar,
        surface: (f32, f32),
        scale: f32,
        position: CardPosition,
    ) {
        let cards = cards_layout(surface, position);
        let square = |r: Rect| Rect {
            x: r.x * scale,
            y: r.y * scale,
            w: r.w * scale,
            h: r.h * scale,
        };
        let zoom = square(cards.zoom);
        round_rect(
            pixmap,
            zoom,
            TOOLBAR_RADIUS * scale,
            parse_hex(TOOLBAR_BLOCK_FILL),
            Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
        );
        let percent = format!("{}%", (toolbar.zoom * 100.0).round() as i32);
        let text_w = self.text_width(&percent, TOOLBAR_TEXT_SIZE);
        let text = toolbar_text(
            zoom.x / scale + (cards.zoom.w - text_w) / 2.0,
            zoom.y / scale,
            cards.zoom.h,
            TOOLBAR_TEXT_SIZE,
            TOOLBAR_FOREGROUND,
            &percent,
        );
        self.draw_text(
            pixmap,
            &text,
            Screen {
                scale,
                view: View::default(),
            },
            None,
            None,
            None,
        );
        let history = square(cards.history);
        round_rect(
            pixmap,
            history,
            TOOLBAR_RADIUS * scale,
            parse_hex(TOOLBAR_BLOCK_FILL),
            Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
        );
        for (rect, action, enabled, icon, badge) in [
            (
                cards.undo,
                ToolbarAction::Undo,
                toolbar.can_undo,
                Icon::Undo,
                "Z",
            ),
            (
                cards.redo,
                ToolbarAction::Redo,
                toolbar.can_redo,
                Icon::Redo,
                "⇧Z",
            ),
        ] {
            let box_ = square(rect);
            let hover = toolbar.hover == Some(action);
            if hover && enabled {
                let ring = box_.grown(-TOOLBAR_HOVER_INSET * scale);
                round_rect(
                    pixmap,
                    ring,
                    (TOOLBAR_RADIUS - TOOLBAR_HOVER_INSET) * scale,
                    parse_hex(TOOLBAR_HOVER_FILL),
                    Some((parse_hex(TOOLBAR_FOREGROUND), TOOLBAR_HAIRLINE * scale)),
                );
            }
            let ink = if enabled {
                TOOLBAR_FOREGROUND
            } else {
                TOOLBAR_LABEL_TEXT
            };
            let icon_box = Rect {
                x: box_.x + (box_.w - 20.0 * scale) / 2.0,
                y: box_.y + 2.0 * scale,
                w: 20.0 * scale,
                h: 20.0 * scale,
            };
            draw_icon(pixmap, icon, icon_box, scale, ink, false);
            self.draw_badge(pixmap, box_, scale, badge, ink);
        }
        let hint = match toolbar.hover {
            Some(ToolbarAction::Undo) if toolbar.can_undo => Some((cards.history, "undo (Ctrl+Z)")),
            Some(ToolbarAction::Redo) if toolbar.can_redo => {
                Some((cards.history, "redo (Ctrl+Shift+Z)"))
            }
            _ => None,
        };
        if let Some((rect, label)) = hint {
            let width = self.text_width(label, TOOLBAR_TEXT_SIZE) + 2.0 * TOOLBAR_LABEL_PAD;
            let x = (rect.x + rect.w / 2.0 - width / 2.0)
                .clamp(TOOLBAR_MARGIN, surface.0 - width - TOOLBAR_MARGIN);
            let y = if cards.position.top() {
                rect.y + rect.h + TOOLBAR_GAP
            } else {
                rect.y - TOOLBAR_GAP - TOOLBAR_BLOCK
            };
            let capsule = Rect {
                x: x * scale,
                y: y * scale,
                w: width * scale,
                h: TOOLBAR_BLOCK * scale,
            };
            round_rect(
                pixmap,
                capsule,
                TOOLBAR_RADIUS * scale,
                parse_hex(TOOLBAR_BLOCK_FILL),
                Some((parse_hex(TOOLBAR_BLOCK_EDGE), TOOLBAR_HAIRLINE * scale)),
            );
            let text = toolbar_text(
                x + TOOLBAR_LABEL_PAD,
                y,
                TOOLBAR_BLOCK,
                TOOLBAR_TEXT_SIZE,
                TOOLBAR_LABEL_TEXT,
                label,
            );
            self.draw_text(
                pixmap,
                &text,
                Screen {
                    scale,
                    view: View::default(),
                },
                None,
                None,
                None,
            );
        }
    }

    /// The card that holds `edit`, `duplicate` and `move to board` while a selection is held. It uses
    /// the rail's own plate colour and edge, so it reads as the same material as the main control
    /// bar, and it sits on the same bottom margin as the zoom and history cards.
    fn draw_action_card(
        &mut self,
        pixmap: &mut PixmapMut,
        surface: (f32, f32),
        scale: f32,
        state: CardState,
        view: CardView,
    ) {
        let CardState {
            can_edit,
            editing,
            can_duplicate,
            can_space,
        } = state;
        let layout = action_card_layout(surface);
        let face = card_face(
            layout,
            |control| self.text_width(control.hint(), TOOLBAR_TEXT_SIZE),
            view.grow,
            view.hint,
        );
        let card = Rect {
            x: face.card.x * scale,
            y: face.card.y * scale,
            w: face.card.w * scale,
            h: face.card.h * scale,
        };
        round_rect(
            pixmap,
            card,
            TOOLBAR_RADIUS * scale,
            parse_hex(TOOLBAR_PLATE_FILL),
            Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
        );
        draw_card_shadow(pixmap, card, TOOLBAR_RADIUS * scale, scale);
        // A control under the pointer wears the wash a rail block wears, on the same spring.
        if let Some(hint) = view.hint
            && let Some((_, at)) = face
                .controls
                .iter()
                .find(|(control, _)| *control == hint.control)
        {
            let mut fill = parse_hex(TOOLBAR_HOVER_FILL);
            fill[3] = (fill[3] as f32 * hint.grow.clamp(0.0, 1.0)) as u8;
            round_rect(
                pixmap,
                Rect {
                    x: at.x * scale,
                    y: at.y * scale,
                    w: at.w * scale,
                    h: at.h * scale,
                },
                TOOLBAR_RADIUS * scale,
                fill,
                None,
            );
        }
        let labels = [
            (CardControl::Edit, "edit", can_edit, editing),
            (CardControl::Duplicate, "duplicate", can_duplicate, false),
            (CardControl::Space, "space", can_space, false),
            (CardControl::Move, "move to board", true, false),
            (CardControl::Ai, "ai", true, false),
        ];
        for (control, _, _, active) in labels {
            let rect = card_control_rect(layout, control);
            if active {
                let button = Rect {
                    x: rect.x * scale,
                    y: rect.y * scale,
                    w: rect.w * scale,
                    h: rect.h * scale,
                };
                round_rect(
                    pixmap,
                    button,
                    TOOLBAR_RADIUS * scale,
                    parse_hex(TOOLBAR_ACCENT),
                    None,
                );
            }
        }
        // Every word is written where it settles and clipped to the plate that has grown over it: an
        // opening card uncovers its labels from the middle out, and a folding one gives them back.
        for (control, label, enabled, active) in labels {
            let rect = card_control_rect(layout, control);
            let grown = face
                .controls
                .iter()
                .find(|(candidate, _)| *candidate == control)
                .map_or(rect, |(_, at)| *at);
            let ink = if !enabled {
                TOOLBAR_LABEL_TEXT
            } else if active {
                "#ffffffff"
            } else {
                TOOLBAR_FOREGROUND
            };
            let width = self.text_width(label, TOOLBAR_TEXT_SIZE);
            let text = toolbar_text(
                rect.x + (rect.w - width) / 2.0,
                rect.y,
                rect.h,
                TOOLBAR_TEXT_SIZE,
                ink,
                label,
            );
            self.draw_text_clipped(
                pixmap,
                &text,
                Screen {
                    scale,
                    view: View::default(),
                },
                None,
                None,
                Some(grown),
            );
        }
        // The hint: a pill that opens from its left edge, its word uncovered as the edge passes it.
        if let (Some(hint), Some(pill)) = (view.hint, face.hint) {
            round_rect(
                pixmap,
                Rect {
                    x: pill.x * scale,
                    y: pill.y * scale,
                    w: pill.w * scale,
                    h: pill.h * scale,
                },
                TOOLBAR_RADIUS * scale,
                parse_hex(TOOLBAR_PLATE_FILL),
                Some((parse_hex(TOOLBAR_CARD_EDGE), TOOLBAR_HAIRLINE * scale)),
            );
            let word = hint.control.hint();
            let at = card_control_rect(layout, hint.control);
            let width = self.text_width(word, TOOLBAR_TEXT_SIZE);
            let full = Rect {
                x: at.x + (at.w - width) / 2.0,
                y: pill.y,
                w: pill.w,
                h: pill.h,
            };
            let text = toolbar_text(
                at.x + (at.w - width) / 2.0,
                full.y,
                CARD_HINT_H,
                TOOLBAR_TEXT_SIZE,
                TOOLBAR_LABEL_TEXT,
                word,
            );
            self.draw_text_with(
                pixmap,
                &text,
                Screen {
                    scale,
                    view: View::default(),
                },
                None,
                Some(Reveal::After(pill.x + pill.w)),
                None,
            );
        }
    }

    /// The pill one control's hint settles in, in logical pixels: what the frame paints above the
    /// card while the pointer rests there, and what damage has to repaint when it folds.
    pub fn card_hint_bounds(&mut self, size: (f32, f32), control: CardControl) -> Rect {
        let layout = action_card_layout(size);
        // At the spring's peak, not at rest: the box a frame has to repaint is the widest the pill
        // is ever drawn.
        card_face(
            layout,
            |control| self.text_width(control.hint(), TOOLBAR_TEXT_SIZE),
            1.0,
            Some(CardHint {
                control,
                grow: CARD_GROW_LIMIT,
            }),
        )
        .hint
        .unwrap_or(layout.card)
    }

    /// The toolbar block under a pointer position, in logical pixels, or `None` outside the rail.
    /// The layout is the one the frame drew, so a block's rectangle is the rectangle it paints --
    /// including the capsule a stretched block has become.
    pub fn toolbar_hit(
        &mut self,
        toolbar: &Toolbar,
        width: f32,
        height: f32,
        x: f32,
        y: f32,
    ) -> Option<ToolbarAction> {
        self.toolbar_hit_at(config::current().toolbar, toolbar, width, height, x, y)
    }

    /// Whether the pointer is anywhere on the open colour card, including the gaps between its
    /// Which swatch's card, if either, holds this pointer position. The strip keeps itself open across
    /// its whole surface, so the pointer can sweep from one colour to the next without the row folding
    /// away underneath it; the caller gets the palette rather than a yes, because the two swatches share
    /// the one open slot and a sweep may cross from one to the other.
    pub fn toolbar_over_palette(
        &mut self,
        toolbar: &Toolbar,
        width: f32,
        height: f32,
        x: f32,
        y: f32,
    ) -> Option<Palette> {
        let position = config::current().toolbar;
        let pill = self.cached_toolbar_pill(toolbar, (width, height), position)?;
        let origin = position.origin((width, height), pill.column);
        let strip = palette_strip(&pill, toolbar, origin, position)?;
        // Include the short corridor from the active swatch into the card, so crossing it
        // does not fold the strip before the pointer reaches the first colour.
        let reach = TOOLBAR_PAD + TOOLBAR_GAP;
        let plate = Rect {
            x: strip.plate.x - reach,
            y: strip.plate.y - reach,
            w: strip.plate.w + 2.0 * reach,
            h: strip.plate.h + 2.0 * reach,
        };
        plate.contains(x, y).then_some(strip.palette)
    }

    /// The toolbar block under a pointer position for a rail docked to `position`. The public
    /// [`toolbar_hit`] uses the configured edge; this is the one the edge tests drive directly.
    fn toolbar_hit_at(
        &mut self,
        position: ToolbarPosition,
        toolbar: &Toolbar,
        width: f32,
        height: f32,
        x: f32,
        y: f32,
    ) -> Option<ToolbarAction> {
        let cards = cards_layout((width, height), config::current().cards);
        if let Some(action) = [
            (cards.undo, ToolbarAction::Undo, toolbar.can_undo),
            (cards.redo, ToolbarAction::Redo, toolbar.can_redo),
        ]
        .into_iter()
        .find(|(rect, _, enabled)| {
            *enabled && x >= rect.x && x < rect.x + rect.w && y >= rect.y && y < rect.y + rect.h
        })
        .map(|(_, action, _)| action)
        {
            return Some(action);
        }
        let pill = self.cached_toolbar_pill(toolbar, (width, height), position)?;
        let origin = position.origin((width, height), pill.column);
        let (along, across) = position.to_local(origin, x, y);
        if let Some(strip) = palette_strip(&pill, toolbar, origin, position)
            && let Some((index, _)) = strip.chips.iter().find(|(_, rect)| rect.contains(x, y))
        {
            return Some(chip_action(strip.palette, *index));
        }
        if along < 0.0 || across < 0.0 || along >= pill.reach {
            return None;
        }
        let inside = |r: &RailRect| {
            along >= r.along
                && along < r.along + r.along_extent
                && across >= r.across
                && across < r.across + r.across_extent
        };
        // The stop control answers before everything: it sits inside the AI block's own square, and its whole
        // purpose is to win over the block's press.
        if let Some(stop) = pill.ai_stop
            && inside(&stop)
        {
            return Some(ToolbarAction::AiStop);
        }
        // The corridor answers before the rail's own rows: it is the way from the block into the list.
        if let Some((corridor, owner)) = pill.corridor
            && inside(&corridor)
        {
            return Some(owner);
        }
        if let Some(action) = pill
            .hits
            .iter()
            .find(|(hit, _)| inside(hit))
            .map(|(_, action)| *action)
        {
            return Some(action);
        }
        None
    }

    fn cached_toolbar_pill(
        &mut self,
        toolbar: &Toolbar,
        surface: (f32, f32),
        position: crate::config::ToolbarPosition,
    ) -> Option<ToolbarPill> {
        if let Some(cached) = self.toolbar_cache.iter().find(|cached| {
            same_layout(&cached.toolbar, toolbar)
                && cached.surface == surface
                && cached.position == position
        }) {
            return Some(cached.pill.clone());
        }
        let pill = self.toolbar_pill(toolbar, surface, position);
        if self.toolbar_cache.len() == TOOLBAR_CACHE_CAP {
            self.toolbar_cache.remove(0);
        }
        self.toolbar_cache.push(CachedToolbar {
            toolbar: toolbar.clone(),
            surface,
            position,
            pill: pill.clone(),
        });
        Some(pill)
    }

    /// Lay the rail out top to bottom. Only the block under the pointer is measured: every other
    /// block is a square, and a block only stretches when its meaning fits the room the damage
    /// accounting reserves for the rail.
    fn toolbar_pill(
        &mut self,
        toolbar: &Toolbar,
        surface: (f32, f32),
        position: crate::config::ToolbarPosition,
    ) -> ToolbarPill {
        let ceiling = toolbar_ceiling(surface.0);
        let layout = rail_layout(toolbar, surface, position);
        let RailLayout {
            rail,
            overflow,
            column,
            panel,
            reach,
        } = layout;
        let origin = position.origin(surface, column);
        let mut controls = Vec::new();
        let mut hits = Vec::new();
        // The drawer is the `more` block's own list, so its column starts on that block's row and grows
        // upwards when the rows below would not hold it — the way a menu at the bottom of a window opens
        // upwards. Starting at the top of the column instead left a control the rail has no room for
        // sitting far from the block that owns it, with nothing saying the two belong together.
        let owner = panel.as_ref().map(|(owner, _, _)| *owner);
        // The panel's rows and its plate both come from the layout, where one row is level with the block that
        // opened it and the rest grow away from it. Placing them here as well is how the rows and the plate
        // drifted apart by a row.
        let plate = panel.as_ref().map(|(_, _, plate)| *plate);
        // One along counter per column: a side rail stacks its blocks down the column, and the drawer
        // is a second column that leaves the rail's length alone. A top or bottom rail stacks the
        // panel's rows across itself instead, below (or above) the block that opened them.
        let mut along = [TOOLBAR_PAD; 2];
        let mut panel_across = plate.map_or(TOOLBAR_PAD, |plate| plate.across + TOOLBAR_PAD);
        let blocks: Vec<Block> = rail
            .iter()
            .cloned()
            .chain(
                panel
                    .as_ref()
                    .map(|(_, rows, _)| rows.clone())
                    .unwrap_or_default(),
            )
            .collect();
        for block in blocks {
            let column = block.column as usize;
            if column == 1
                && let Some(plate) = plate
                && !position.horizontal()
            {
                along[column] = along[column].max(plate.along + TOOLBAR_PAD);
            }
            let (row, across) = if position.horizontal() && block.column > 0 {
                (
                    plate.map_or(TOOLBAR_PAD, |plate| plate.along + TOOLBAR_PAD),
                    panel_across,
                )
            } else if column == 0 {
                (along[column], 0.0)
            } else {
                (along[column], TOOLBAR_PANEL_ROW_X)
            };
            let gap = block.gap;
            // The block that owns the open panel stays a square: the list it opened says what it is,
            // and a caption growing over it would push against the list's own rows.
            let hovered =
                block.action.is_some() && block.action == toolbar.hover && block.action != owner;
            // The capsule is [block][gap][label][padding], so the text never touches its edge. A row of the
            // drawer states its name and key whether or not the pointer is on it: a menu row is read and
            // chosen between, and a row that has to be hovered before it can be read has to be probed.
            let labelled = hovered || block.column == 1;
            let bare = block.mark == Mark::None;
            // A row being renamed draws its buffer, so the row is measured from the text it draws:
            // measuring the old name would clip a longer one at the capsule's edge.
            let text = row_label(toolbar, &block);
            let mut label =
                (labelled && !text.is_empty()).then(|| self.text_width(text, TOOLBAR_TEXT_SIZE));
            // The `more` block states what the drawer holds under its own word, inside the same pill, so the
            // caption is as wide as the longer of the two lines.
            if hovered
                && block.action == Some(ToolbarAction::More)
                && let Some(legend) = drawer_legend(toolbar, &overflow)
                && let Some(held) = label.as_mut()
            {
                *held = held.max(self.text_width(&legend, TOOLBAR_TEXT_SIZE));
            }
            // A row of the drawer starts a column to the right, so it has that much less of the reserve to
            // reach into: the reserve is the room a control may take from the rail's own edge, and
            // `toolbar_bounds` — what a frame that repaints only the rail damages — is that wide. A top
            // or bottom rail spells its capsule along the rail, so its room is what is left of the
            // output from the block's own start.
            let ceiling = if position.horizontal() {
                if block.column > 0 {
                    plate.map_or(ceiling, |plate| {
                        ceiling.min(plate.along_extent - 2.0 * TOOLBAR_LABEL_PAD)
                    })
                } else {
                    let room = surface.0 - TOOLBAR_MARGIN - (origin.0 + row);
                    ceiling.min(room.max(0.0))
                }
            } else if block.column == 0 {
                ceiling
            } else {
                ceiling - TOOLBAR_PANEL_ROW_X
            };
            let mut width = match label {
                // A row of names has no square, so its capsule is the text and a pad on each side: the
                // text is centred in the control rather than pushed against one end of it.
                Some(label) if bare && label + 2.0 * TOOLBAR_LABEL_PAD <= ceiling => {
                    label + 2.0 * TOOLBAR_LABEL_PAD
                }
                // A hovered rail block's caption is a pill of its own, set clear of the block with a pad on
                // each side of the word: the reserve carries both pads so the pill never clips its label.
                Some(label)
                    if column == 0
                        && !bare
                        && TOOLBAR_BLOCK + CAPTION_CLEARANCE + label + 2.0 * TOOLBAR_LABEL_PAD
                            <= ceiling =>
                {
                    TOOLBAR_BLOCK + CAPTION_CLEARANCE + label + 2.0 * TOOLBAR_LABEL_PAD
                }
                Some(label)
                    if TOOLBAR_BLOCK + TOOLBAR_LABEL_GAP + label + TOOLBAR_LABEL_PAD <= ceiling =>
                {
                    TOOLBAR_BLOCK + TOOLBAR_LABEL_GAP + label + TOOLBAR_LABEL_PAD
                }
                _ => TOOLBAR_BLOCK,
            };
            // A board's row makes room for its two buttons while they are up: the name is drawn to the
            // left of them, and the row's own hit stops where they start.
            let buttons = match block.action {
                Some(ToolbarAction::Board(index)) => board_actions(toolbar, index),
                _ => None,
            };
            // One board has nothing to delete, so its row makes room for its rename alone.
            let button_w = match buttons {
                Some((true, _)) => 2.0 * TOOLBAR_BLOCK,
                Some((false, _)) => TOOLBAR_BLOCK,
                None => 0.0,
            };
            width = (width + button_w).min(ceiling);
            // A top or bottom rail stacks panel rows below (or above) the rail, so a row that would
            // fall past the output's interior is a row nobody could see or click.
            if position.horizontal() && block.column > 0 {
                if across + TOOLBAR_BLOCK > surface.1 - TOOLBAR_MARGIN {
                    continue;
                }
                if width < TOOLBAR_BLOCK {
                    continue;
                }
            }
            // A menu row on a top or bottom rail ends under the block that opened it, so the walk
            // down from that block lands on the first row rather than beside it.
            let row = if position.horizontal() && block.column > 0 {
                plate.map_or(row, |plate| {
                    plate.along + plate.along_extent - TOOLBAR_LABEL_PAD - width
                })
            } else {
                row
            };
            let (along_extent, across_extent) = if position.horizontal() {
                (width, TOOLBAR_BLOCK)
            } else {
                (TOOLBAR_BLOCK, width)
            };
            if let Some(action) = block.action {
                // The corridor: while the panel is open, the block that opens it owns the row as far as the
                // panel's own edge — so the pointer can travel from the block into the list without
                // crossing a region that owns nothing and would close the panel on the way. It stops at
                // that edge because a hit box reaching into the panel would win over the panel's rows:
                // the rail's boxes are the ones tested first.
                let (hit_along, hit_across) = if owner == Some(action) {
                    (TOOLBAR_BLOCK, TOOLBAR_DRAWER_X)
                } else if buttons.is_some() {
                    if position.horizontal() {
                        (along_extent - button_w, across_extent)
                    } else {
                        (along_extent, across_extent - button_w)
                    }
                } else {
                    (along_extent, across_extent)
                };
                hits.push((
                    RailRect {
                        along: row,
                        across,
                        along_extent: hit_along,
                        across_extent: hit_across,
                    },
                    action,
                ));
            }
            controls.push(Control {
                block,
                along: row,
                across,
                along_extent,
                across_extent,
                stretched: width > TOOLBAR_BLOCK,
            });
            if position.horizontal() && column > 0 {
                panel_across = across + TOOLBAR_BLOCK + gap;
            } else {
                along[column] = row + TOOLBAR_BLOCK + gap;
            }
        }
        debug_assert_eq!(along[0] + TOOLBAR_PAD, column); // The rail consumes every press on a block, and the rows between its own blocks belong to a
        // neighbour as well: a press on the size readout or in a gap has to step something rather than
        // start a stroke under the rail. The drawer's column is not filled that way: it is only as tall
        // as its controls, so a press beside one is the canvas's. The rail's controls are built before
        // the drawer's, so they are the leading rows of `hits`.
        let rail_rows = hits.iter().take_while(|(r, _)| r.across == 0.0).count();
        if let Some((first, _)) = hits.first_mut() {
            first.along_extent = first.along_extent.max(first.along);
            first.along = 0.0;
        }
        for index in 0..rail_rows.saturating_sub(1) {
            let next = hits[index + 1].0.along;
            hits[index].0.along_extent = hits[index].0.along_extent.max(next - hits[index].0.along);
        }
        if rail_rows > 0 {
            hits[rail_rows - 1].0.along_extent = hits[rail_rows - 1]
                .0
                .along_extent
                .max(column - hits[rail_rows - 1].0.along);
        }
        // The panel's rows, by the same rule: the four pixels between two rows belong to the row above
        // them, so moving from one to the next is staying on the list. Only between its own first and
        // last row, though — the strip beside the rail at any other height is the canvas's, and the
        // block level with a row is the rail's, whose box is tested first. A side rail stacks its rows
        // down the column and fills the gap along the rail; a top or bottom rail stacks them down the
        // output instead, so the gap is filled across it.
        if position.horizontal() {
            for index in rail_rows..hits.len().saturating_sub(1) {
                let next = hits[index + 1].0.across;
                hits[index].0.across_extent =
                    hits[index].0.across_extent.max(next - hits[index].0.across);
            }
        } else {
            for index in rail_rows..hits.len().saturating_sub(1) {
                hits[index].0.along_extent = hits[index + 1].0.along - hits[index].0.along;
            }
        }
        // A board's two buttons answer before the row they sit on: their rects are inside the row's
        // box, past the name, and a hit is the first rect that contains the point. They are appended
        // after the gap-filling above, which walks the rows in order.
        for control in &controls {
            let Some(ToolbarAction::Board(index)) = control.block.action else {
                continue;
            };
            let Some((delete, _)) = board_actions(toolbar, index) else {
                continue;
            };
            // A button takes the strip its row was given, so the gap between two rows belongs to the
            // row above and the pointer can walk a column of buttons without falling out of it.
            let row_h = hits
                .iter()
                .rev()
                .find(|(_, action)| Some(*action) == control.block.action)
                .map_or(TOOLBAR_BLOCK, |(rect, _)| rect.along_extent);
            let mut actions = Vec::new();
            if board_confirms(toolbar, index) {
                actions.push(ToolbarAction::CancelDeleteBoard);
                actions.push(ToolbarAction::DeleteBoard(index));
            } else {
                if delete {
                    actions.push(ToolbarAction::AskDeleteBoard(index));
                }
                actions.push(ToolbarAction::RenameBoard(index));
            }
            for (number, action) in actions.iter().enumerate() {
                let slot = (actions.len() - number) as f32;
                let rect = if position.horizontal() {
                    // The capsule grows along the rail, so its buttons sit at its trailing end.
                    RailRect {
                        along: control.along + control.along_extent - slot * TOOLBAR_BLOCK,
                        across: control.across,
                        along_extent: TOOLBAR_BLOCK,
                        across_extent: TOOLBAR_BLOCK,
                    }
                } else {
                    // The capsule grows across the rail, so its buttons sit at the inward end, and
                    // take the row's gap so a column of them stays contiguous.
                    RailRect {
                        along: control.along,
                        across: control.across + control.across_extent - slot * TOOLBAR_BLOCK,
                        along_extent: row_h,
                        across_extent: TOOLBAR_BLOCK,
                    }
                };
                hits.push((rect, *action));
            }
        }
        // The backdrop row expands sideways: four mode buttons level with the `backdrop` row,
        // starting one drawer-column to its right. On a top or bottom rail they are the same row
        // stepped across the rail instead. The drawer's plate already covers them, and their vertical
        // position is the row's, not a column walk.
        if toolbar.more
            && let Some(scrim) = controls
                .iter()
                .find(|control| control.block.action == Some(ToolbarAction::Scrim))
                .map(|control| (control.along, control.across))
        {
            for (index, mode) in Backdrop::ALL.iter().enumerate() {
                let column = 2 + index as u8;
                let action = ToolbarAction::Backdrop(*mode);
                let icon = match mode {
                    Backdrop::Transparent => Icon::Clear,
                    Backdrop::Grid => Icon::Grid,
                    Backdrop::Dots => Icon::Dots,
                    Backdrop::Black => Icon::Scrim,
                };
                // A side rail puts the four options beside the backdrop row; a top or bottom rail,
                // whose panel rows already point inward, puts them after the row's own square along
                // the rail. Either way they are one strip with the row they belong to.
                let (along, across) = if position.horizontal() {
                    (scrim.0 + (index as f32 + 1.0) * TOOLBAR_DRAWER_X, scrim.1)
                } else {
                    (
                        scrim.0,
                        TOOLBAR_PANEL_ROW_X + (index as f32 + 1.0) * TOOLBAR_DRAWER_X,
                    )
                };
                controls.push(Control {
                    block: Block {
                        mark: Mark::Icon(icon),
                        column,
                        label: String::new(),
                        action: Some(action),
                        active: toolbar.backdrop == *mode,
                        gap: 0.0,
                    },
                    along,
                    across,
                    along_extent: TOOLBAR_BLOCK,
                    across_extent: TOOLBAR_BLOCK,
                    stretched: false,
                });
                hits.push((
                    RailRect {
                        along,
                        across,
                        along_extent: TOOLBAR_BLOCK,
                        across_extent: TOOLBAR_BLOCK,
                    },
                    action,
                ));
            }
        }
        // One card wraps the whole panel. It is fitted to the controls the panel actually holds
        // rather than to the reserve the layout must keep for hit-testing and damage, so a short
        // list gets a short card and the backdrop's four extra buttons are still inside it.
        let panel = plate.map(|plate| {
            let (full_start, full_end) = if position.horizontal() {
                (plate.along, plate.along + plate.along_extent)
            } else {
                (plate.across, plate.across + plate.across_extent)
            };
            let mut span: Option<(f32, f32)> = None;
            for control in controls.iter().filter(|control| control.block.column > 0) {
                let (at, extent) = if position.horizontal() {
                    (control.along, control.along_extent)
                } else {
                    (control.across, control.across_extent)
                };
                span = Some(match span {
                    Some((start, end)) => (start.min(at), end.max(at + extent)),
                    None => (at, at + extent),
                });
            }
            let (start, end) = span.unwrap_or((full_start, full_end));
            let (start, end) = (start - TOOLBAR_PAD, end + TOOLBAR_PAD);
            if position.horizontal() {
                RailRect {
                    along: start,
                    across: plate.across,
                    along_extent: end - start,
                    across_extent: plate.across_extent,
                }
            } else {
                RailRect {
                    along: plate.along,
                    across: start,
                    along_extent: plate.along_extent,
                    across_extent: end - start,
                }
            }
        });
        // The walkway into a panel. The drawer and the boards list own the strip beside the rail, from
        // their first row to their last — a block level with a row answers for the list, which is how the
        // pointer walks into a tall list from any height. The width list hangs off the readout, whose rows
        // reach the boards block just below it, so a full strip would shadow that block; it needs only the
        // gap beside the rail's blocks, and those keep their own press.
        let corridor_across = match owner {
            Some(ToolbarAction::Size) => TOOLBAR_BLOCK,
            _ => 0.0,
        };
        let corridor = match (panel, owner) {
            (Some(panel), Some(owner)) => {
                // A side rail walks into the list from any row; a top or bottom rail drops from the
                // one block that opened it, so the walkway must stay as narrow as that block and
                // leave the neighbouring controls their own presses.
                let along = if position.horizontal() {
                    controls
                        .iter()
                        .find(|control| control.block.action == Some(owner))
                        .map_or(panel.along, |control| control.along)
                } else {
                    panel.along
                };
                let along_extent = if position.horizontal() {
                    TOOLBAR_BLOCK
                } else {
                    panel.along_extent
                };
                Some((
                    RailRect {
                        along,
                        across: corridor_across,
                        along_extent,
                        across_extent: TOOLBAR_PANEL_ROW_X - corridor_across,
                    },
                    owner,
                ))
            }
            _ => None,
        };
        // The stop control is a corner of the AI block's square, worked out from the block's own rect so it
        // travels with whatever edge the rail is docked to. Kept beside the hit list rather than in it: that
        // list is walked in column order and its gaps are filled from one hit to the next, so a hit inside a
        // block would cap that block's own row and break the walk.
        let ai_stop = controls
            .iter()
            .find(|control| control.block.action == Some(ToolbarAction::More))
            .filter(|_| toolbar.ai_working)
            .map(|control| {
                let side = TOOLBAR_BLOCK * 0.45;
                RailRect {
                    along: control.along + TOOLBAR_BLOCK - side,
                    across: control.across + TOOLBAR_BLOCK - side,
                    along_extent: side,
                    across_extent: side,
                }
            });
        ToolbarPill {
            controls,
            hits,
            ai_stop,
            corridor,
            panel,
            column,
            reach,
            overflow,
        }
    }

    /// Width of one line of text, in logical pixels. The shaped buffer is thrown away: the
    /// toolbar is a handful of short strings and it is only drawn while editing.
    fn text_width(&mut self, text: &str, size: f32) -> f32 {
        let mut buffer = Buffer::new_empty(Metrics::new(size, size * LINE_HEIGHT_SCALE));
        buffer.set_text(text, &Attrs::new(), Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);
        buffer.layout_runs().map(|r| r.line_w).fold(0.0, f32::max)
    }

    /// The key a block carries on its face: the primary shortcut, in the bottom-left corner of its
    /// square. It stays inside the square while the capsule opens, so it never collides with the
    /// label the capsule uncovers.
    fn draw_badge(
        &mut self,
        pixmap: &mut PixmapMut,
        square: Rect,
        scale: f32,
        key: &str,
        color: &str,
    ) {
        let width = self.text_width(key, BADGE_TEXT_SIZE);
        let box_ = badge_box(square, scale, width);
        let item = toolbar_text(
            box_.x / scale,
            box_.y / scale,
            box_.h / scale,
            BADGE_TEXT_SIZE,
            color,
            key,
        );
        self.draw_text(
            pixmap,
            &item,
            Screen {
                scale,
                view: View::default(),
            },
            None,
            None,
            None,
        );
    }

    /// One word button in a board row: the confirmation's `no` and `yes`. It uses the same hover ring
    /// and square as the icon buttons; the word is centred in the square instead of an icon.
    fn draw_board_button(
        &mut self,
        pixmap: &mut PixmapMut,
        hover: bool,
        square: Rect,
        scale: f32,
        label: &str,
    ) {
        if hover {
            let ring = square.grown(-TOOLBAR_HOVER_INSET * scale);
            round_rect(
                pixmap,
                ring,
                (TOOLBAR_RADIUS - TOOLBAR_HOVER_INSET) * scale,
                parse_hex(TOOLBAR_HOVER_FILL),
                Some((parse_hex(TOOLBAR_FOREGROUND), TOOLBAR_HAIRLINE * scale)),
            );
        }
        let width = self.text_width(label, TOOLBAR_TEXT_SIZE);
        let item = toolbar_text(
            square.x / scale + (TOOLBAR_BLOCK - width) / 2.0,
            square.y / scale,
            TOOLBAR_BLOCK,
            TOOLBAR_TEXT_SIZE,
            TOOLBAR_FOREGROUND,
            label,
        );
        self.draw_text(
            pixmap,
            &item,
            Screen {
                scale,
                view: View::default(),
            },
            None,
            None,
            None,
        );
    }

    /// Shapes `text` at the size the view puts on screen. The prepared box comes back in **canvas**
    /// coordinates, because that is what a click and the selection frame measure; a caller that needs
    /// it on screen maps it through the view.
    /// `wrap` is the width the text may occupy, in canvas units, or `None` for text that is clipped
    /// rather than wrapped. A note passes its inner width; a text box passes nothing, so its long lines
    /// run to the output's edge as they always have.
    fn prepare_text(
        &mut self,
        text: &str,
        item: &TextItem,
        screen: Screen,
        wrap: Option<f32>,
        markup: Markup,
    ) -> PreparedText {
        let size = screen.len(item.size);
        let mut buffer = Buffer::new_empty(Metrics::new(size, size * LINE_HEIGHT_SCALE));
        match wrap {
            Some(width) => {
                buffer.set_size(Some(screen.len(width)), None);
                // Word wrapping, with the glyph as the fallback for a token wider than the box: a URL
                // must not be drawn out of a note's side.
                buffer.set_wrap(Wrap::WordOrGlyph);
            }
            None => buffer.set_size(None, None),
        }
        let attrs = text_attrs();
        match markup {
            Markup::Raw => buffer.set_text(text, &attrs, Shaping::Advanced, None),
            // The markers are gone from the layout, so the words land where the reader sees them and
            // a heading's line is as tall as its own size asks for.
            Markup::Rendered => buffer.set_rich_text(
                markdown::runs(text)
                    .iter()
                    .map(|run| (run.text.as_ref(), markup_attrs(run.style, size))),
                &attrs,
                Shaping::Advanced,
                None,
            ),
        }
        buffer.shape_until_scroll(&mut self.font_system, false);

        let mut line_w = 0.0;
        let mut baseline = size * 0.8;
        let mut line_top = 0.0;
        let mut line_height = size * LINE_HEIGHT_SCALE;
        let mut max_right: f32 = 0.0;
        let mut max_bottom: f32 = line_height;
        for run in buffer.layout_runs() {
            line_w = run.line_w;
            baseline = run.line_y;
            line_top = run.line_top;
            line_height = run.line_height;
            max_right = max_right.max(run.line_w);
            max_bottom = max_bottom.max(run.line_top + run.line_height);
        }
        let paint_bounds = Rect {
            x: item.x,
            y: item.y,
            // The prepared layout is in device pixels at the effective size; the box a click and the
            // selection measure is in canvas units.
            w: max_right / screen.len(1.0),
            h: max_bottom / screen.len(1.0),
        }
        .grown(1.0);
        PreparedText {
            buffer,
            paint_bounds,
            line_w,
            baseline,
            line_top,
            line_height,
        }
    }

    /// The region a text box's content occupies, which is what a click that re-enters it is
    /// tested against.
    /// The measured box of every text in `items`, in canvas coordinates: the selection frame, its
    /// handles and the press that grabs them use these, so a frame sits on the words rather than on
    /// the damage estimate, which is deliberately wider.
    pub fn text_boxes(
        &mut self,
        ann: &Board,
        items: &[ItemId],
        screen: Screen,
    ) -> Vec<(usize, Rect)> {
        items
            .iter()
            .filter_map(|id| match id {
                ItemId::Text(i) => Some(*i),
                _ => None,
            })
            .filter_map(|i| {
                let text = ann.texts.get(i)?;
                let wrap = ann.text_wrap(text);
                Some((
                    i,
                    self.text_edit_bounds_wrapped(&text.text, text, wrap, screen, Markup::Rendered),
                ))
            })
            .collect()
    }

    pub fn text_edit_bounds(&mut self, text: &str, item: &TextItem, screen: Screen) -> Rect {
        // What the pointer sees: this is the box a link is followed from, and the text is at rest.
        self.text_edit_bounds_wrapped(text, item, None, screen, Markup::Rendered)
    }

    /// The measured box of `text` at the wrap width its container gives it. The selection frame and
    /// a press that re-enters a label both use this, so a wrapped label is framed where it paints.
    pub fn text_edit_bounds_wrapped(
        &mut self,
        text: &str,
        item: &TextItem,
        wrap: Option<f32>,
        screen: Screen,
        markup: Markup,
    ) -> Rect {
        let bounds = self
            .prepare_text(text, item, screen, wrap, markup)
            .paint_bounds
            .grown(CURSOR_WIDTH);
        // A text whose markers render to nothing — `## ` on its own — still has to be clickable, or
        // the only way back into it would be to undo the last character.
        Rect {
            w: bounds.w.max(item.size * 0.5),
            h: bounds.h.max(item.size),
            ..bounds
        }
    }

    /// The character offset nearest a canvas point in the text being edited. Shaped measurement is
    /// reused so a click in wrapped or multi-line text lands on the line that was drawn, not on the
    /// last one.
    pub fn text_caret_at(
        &mut self,
        text: &str,
        item: &TextItem,
        wrap: Option<f32>,
        screen: Screen,
        point: [f32; 2],
    ) -> usize {
        let prepared = self.prepare_text(text, item, screen, wrap, Markup::Raw);
        let local_x = (point[0] - item.x) * screen.len(1.0);
        let local_y = (point[1] - item.y) * screen.len(1.0);
        let mut best = (0usize, f32::INFINITY);
        let mut byte = 0usize;
        let mut chars = 0usize;
        loop {
            let caret = caret_geometry(&prepared, byte, 0);
            let cy = caret.top + caret.height * 0.5;
            let dx = local_x - caret.x;
            let dy = local_y - cy;
            let distance = dx * dx + dy * dy;
            if distance < best.1 {
                best = (chars, distance);
            }
            if byte >= text.len() {
                break;
            }
            let next = text[byte..].chars().next().unwrap();
            byte += next.len_utf8();
            chars += 1;
        }
        best.0
    }

    /// Where a bound label belongs: horizontally centred on the container, or on the measured
    /// midpoint of a line, and vertically centred on the same point. A closed container also gives
    /// the text a wrap width, so a long label stays inside it. Measurement runs at 1:1 because the
    /// stored position is canvas-space, independent of the output showing it.
    pub fn place_bound_text(&mut self, item: &TextItem, shape: &Shape) -> TextItem {
        let screen = Screen {
            scale: 1.0,
            view: View::default(),
        };
        let wrap = shape.label_wrap();
        let bounds = self
            .prepare_text(&item.text, item, screen, wrap, Markup::Rendered)
            .paint_bounds;
        let centre = shape.label_point();
        let mut placed = item.clone();
        placed.x = centre[0] - bounds.w / 2.0;
        placed.y = centre[1] - bounds.h / 2.0;
        placed
    }

    /// Draw a note: its square, the text on it, and the day it was made. `edit` is the note being
    /// typed in, whose live text and caret stand in for the committed text.
    fn draw_note(
        &mut self,
        pixmap: &mut PixmapMut,
        note: &Note,
        screen: Screen,
        edit: Option<&TextOverlay>,
    ) {
        let square = screen.rect(note.bounds());
        let border = config::current().border;
        round_rect(
            pixmap,
            square,
            screen.len(NOTE_RADIUS),
            parse_hex(&note.color),
            (border > 0.0).then(|| (parse_hex(note.ink()), screen.ui(border))),
        );
        // The live text is the overlay's: a note that has become shorter must not leave the committed
        // glyphs behind, so the caller leaves the note out of the raster while it is being edited.
        let item = note.text_item();
        self.draw_text(pixmap, &item, screen, edit, None, Some(note.text_box().w));
        let date = toolbar_text(
            0.0,
            0.0,
            NOTE_DATE_SIZE * LINE_HEIGHT_SCALE,
            NOTE_DATE_SIZE,
            note.ink(),
            &note.created,
        );
        // Bottom-right, measured rather than estimated. The date is part of the note, so it is measured
        // and placed in canvas units and drawn through the view: it is the same size as the square it
        // sits in at every zoom, and a fixed interface size would have left it the same size in a
        // square that had grown, and hanging outside one that had shrunk.
        let width = self.text_width(&note.created, NOTE_DATE_SIZE);
        let box_ = note.date_box();
        let item = TextItem {
            container: None,
            x: box_.x + box_.w - width,
            y: box_.y,
            link: None,
            ..date
        };
        self.draw_text(pixmap, &item, screen, None, None, None);
    }

    /// The height `text` needs when it wraps at `note`'s inner width, in canvas units. The daemon grows
    /// the square by this as the text is typed, which is what keeps the text inside the note without the
    /// pure layer having to lay text out.
    pub fn wrapped_text_height(&mut self, text: &str, note: &Note, screen: Screen) -> f32 {
        let item = note.text_item();
        let wrap = Some(note.text_box().w);
        // Both forms: while the note is being edited the raw text is what shows, and once the edit
        // ends the rendered one is. A heading is taller than its own source line, so fitting only the
        // form on screen would spill on the next keystroke.
        let raw = self
            .prepare_text(text, &item, screen, wrap, Markup::Raw)
            .paint_bounds
            .h;
        let rendered = self
            .prepare_text(text, &item, screen, wrap, Markup::Rendered)
            .paint_bounds
            .h;
        raw.max(rendered)
    }

    /// `reveal` is the logical x a progress animation has uncovered: glyphs on its far side are
    /// left out, so the text appears as the shape around it grows.
    fn draw_prepared_text(
        &mut self,
        pixmap: &mut PixmapMut,
        item: &TextItem,
        screen: Screen,
        prepared: &mut PreparedText,
        reveal: Option<Reveal>,
    ) {
        self.draw_prepared_text_clipped(pixmap, item, screen, prepared, reveal, None);
    }

    /// The same, with a **screen** rectangle the glyphs are kept inside. A panel's log scrolls under
    /// its own header and input line, so its text is laid out whole and clipped to the window it
    /// belongs to; `None` is the canvas, where the surface is the only clip.
    #[allow(clippy::too_many_arguments)]
    fn draw_prepared_text_clipped(
        &mut self,
        pixmap: &mut PixmapMut,
        item: &TextItem,
        screen: Screen,
        prepared: &mut PreparedText,
        reveal: Option<Reveal>,
        clip: Option<Rect>,
    ) {
        paint_prepared_text(
            pixmap,
            &mut self.font_system,
            &mut self.cache,
            item,
            screen,
            prepared,
            reveal,
            clip,
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_text_clipped(
        &mut self,
        pixmap: &mut PixmapMut,
        item: &TextItem,
        screen: Screen,
        edit: Option<&TextOverlay>,
        wrap: Option<f32>,
        clip: Option<Rect>,
    ) {
        let (committed, preedit, caret) = match edit {
            Some(e) => (
                e.buffer.text.as_str(),
                e.preedit.as_str(),
                Some(e.buffer.cursor_bytes()),
            ),
            None => (item.text.as_str(), "", None),
        };
        let display = match caret.filter(|_| !preedit.is_empty()) {
            Some(at) => Cow::Owned(format!(
                "{}{}{}",
                &committed[..at],
                preedit,
                &committed[at..]
            )),
            None => Cow::Borrowed(committed),
        };
        if display.is_empty() {
            // An empty field still shows where the caret is: a box with no caret reads as a box that
            // cannot take text, which is what a clicked AI input line looked like.
            if edit.is_some() {
                let c = parse_hex(&item.color);
                let origin = screen.point([item.x, item.y]);
                fill(
                    pixmap,
                    origin[0],
                    origin[1],
                    screen.ui(CURSOR_WIDTH),
                    screen.len(item.size),
                    Color::rgba(c[0], c[1], c[2], c[3]),
                );
            }
            return;
        }
        let markup = match edit {
            Some(_) => Markup::Raw,
            None => Markup::Rendered,
        };
        let mut prepared = self.prepare_text(display.as_ref(), item, screen, wrap, markup);
        let geometry = caret_geometry(&prepared, caret.unwrap_or(committed.len()), preedit.len());
        self.draw_prepared_text_clipped(pixmap, item, screen, &mut prepared, None, clip);
        if edit.is_some() {
            let size = screen.len(item.size);
            let c = parse_hex(&item.color);
            let color = Color::rgba(c[0], c[1], c[2], c[3]);
            let origin = screen.point([item.x, item.y]);
            let (ox, oy) = (origin[0], origin[1]);
            if let Some((x0, x1)) = geometry.preedit {
                fill(
                    pixmap,
                    ox + x0,
                    oy + (geometry.baseline + size * 0.15),
                    (x1 - x0).max(0.0),
                    screen.ui(UNDERLINE_HEIGHT),
                    color,
                );
            }
            fill(
                pixmap,
                ox + geometry.x,
                oy + geometry.top,
                screen.ui(CURSOR_WIDTH),
                geometry.height,
                color,
            );
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        pixmap: &mut PixmapMut,
        item: &TextItem,
        screen: Screen,
        edit: Option<&TextOverlay>,
        reveal: Option<f32>,
        wrap: Option<f32>,
    ) {
        self.draw_text_with(pixmap, item, screen, edit, reveal.map(Reveal::After), wrap);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_with(
        &mut self,
        pixmap: &mut PixmapMut,
        item: &TextItem,
        screen: Screen,
        edit: Option<&TextOverlay>,
        reveal: Option<Reveal>,
        wrap: Option<f32>,
    ) {
        let (committed, preedit, caret) = match edit {
            Some(e) => (
                e.buffer.text.as_str(),
                e.preedit.as_str(),
                Some(e.buffer.cursor_bytes()),
            ),
            None => (item.text.as_str(), "", None),
        };
        // A text box has no width to wrap at, so its text uses explicit newlines only and a long line
        // runs on. A note passes its inner width, and then the layout wraps.
        // The preedit renders where the caret is, so the text after the caret stays after it.
        let display = match caret.filter(|_| !preedit.is_empty()) {
            Some(at) => Cow::Owned(format!(
                "{}{}{}",
                &committed[..at],
                preedit,
                &committed[at..]
            )),
            None => Cow::Borrowed(committed),
        };
        if display.is_empty() && edit.is_none() {
            return;
        }
        let markup = match edit {
            Some(_) => Markup::Raw,
            None => Markup::Rendered,
        };
        let mut prepared = self.prepare_text(display.as_ref(), item, screen, wrap, markup);
        let geometry = caret_geometry(&prepared, caret.unwrap_or(committed.len()), preedit.len());
        let origin = screen.point([item.x, item.y]);
        let (ox, oy) = (origin[0], origin[1]);
        if let Some((start, end)) = edit
            .filter(|edit| edit.preedit.is_empty())
            .and_then(|edit| edit.buffer.selection_bytes())
        {
            let accent = parse_hex(TOOLBAR_ACCENT);
            let selection = Color::rgba(accent[0], accent[1], accent[2], 96);
            for span in selection_spans(&prepared, committed, start, end) {
                fill(pixmap, ox + span.x, oy + span.y, span.w, span.h, selection);
            }
        }
        self.draw_prepared_text(pixmap, item, screen, &mut prepared, reveal);

        if edit.is_some() {
            let size = screen.len(item.size);
            let c = parse_hex(&item.color);
            let color = Color::rgba(c[0], c[1], c[2], c[3]);
            if let Some((x0, x1)) = geometry.preedit {
                fill(
                    pixmap,
                    ox + x0,
                    oy + (geometry.baseline + size * 0.15),
                    (x1 - x0).max(0.0),
                    screen.ui(UNDERLINE_HEIGHT),
                    color,
                );
            }
            // The caret is the line box the text sits in, so it matches the typed text instead
            // of floating at a hardcoded fraction of the font size (the empty-line baseline and
            // a real glyph's baseline are not the same fraction).
            fill(
                pixmap,
                ox + geometry.x,
                oy + geometry.top,
                screen.ui(CURSOR_WIDTH),
                geometry.height,
                color,
            );
        }
    }
}

/// Draw one laid-out line: glyphs by glyph, kept inside `clip` when there is one. Free rather than a
/// method so a cached layout can be painted while the cache that holds it is borrowed.
#[allow(clippy::too_many_arguments)]
fn paint_prepared_text(
    pixmap: &mut PixmapMut,
    font_system: &mut FontSystem,
    cache: &mut SwashCache,
    item: &TextItem,
    screen: Screen,
    prepared: &mut PreparedText,
    reveal: Option<Reveal>,
    clip: Option<Rect>,
) {
    let origin = screen.point([item.x, item.y]);
    let (ox, oy) = (origin[0], origin[1]);
    let c = parse_hex(&item.color);
    let color = Color::rgba(c[0], c[1], c[2], c[3]);
    let (clip_w, clip_h) = (pixmap.width(), pixmap.height());
    let clip = clip.map(|clip| screen.ui_rect(clip));
    let reveal = reveal.map(|reveal| match reveal {
        Reveal::After(x) => Reveal::After(screen.point([x, 0.0])[0]),
        Reveal::Before(x) => Reveal::Before(screen.point([x, 0.0])[0]),
    });
    prepared
        .buffer
        .draw(font_system, cache, color, |x, y, w, h, c| {
            let (gx, gy) = (ox + x as f32, oy + y as f32);
            let hidden = match reveal {
                Some(Reveal::After(reveal)) => gx > reveal,
                Some(Reveal::Before(reveal)) => gx + (w as f32) < reveal,
                None => false,
            };
            if hidden {
                return;
            }
            // Whole glyphs are skipped at the edge rather than cut: an edge that fell through a
            // letter would leave a half-row of pixels that the next frame is not told about.
            if clip.is_some_and(|clip| {
                gx < clip.x
                    || gy < clip.y
                    || gx + w as f32 > clip.x + clip.w
                    || gy + h as f32 > clip.y + clip.h
            }) {
                return;
            }
            blend(
                pixmap,
                clip_w,
                clip_h,
                ox as i32 + x,
                oy as i32 + y,
                w,
                h,
                c,
            )
        });
    // A link is visible without hovering it: one accent hairline under the measured line.
    if item.link.is_some() {
        let size = screen.len(item.size);
        let c = parse_hex(TOOLBAR_ACCENT);
        fill(
            pixmap,
            ox,
            oy + prepared.baseline + size * 0.15,
            prepared.line_w,
            screen.ui(UNDERLINE_HEIGHT),
            Color::rgba(c[0], c[1], c[2], c[3]),
        );
    }
}

/// How far a damage region is grown past the box it was reported for, in logical pixels: enough to hold
/// the half of a hairline that is drawn outside the box it belongs to.
pub const DAMAGE_SLACK: f32 = 1.0;

/// Region of a frame that has to be touched. Anything outside a `Rect` already holds
/// the pixels of the frame before it, which is only true for the buffer the previous
/// frame was drawn into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DamageRegion {
    /// Every pixel of the surface.
    All,
    /// One half-open device rectangle, `[x0, x1) x [y0, y1)`.
    Rect { x0: u32, y0: u32, x1: u32, y1: u32 },
}

impl DamageRegion {
    /// The device region a logical damage rectangle covers, clipped to the surface.
    pub fn from_logical(damage: Rect, scale: f32, w: u32, h: u32) -> Self {
        // An element reports the box it occupies, and the hairline it is drawn with is centred on that
        // box's edge, so half of the stroke falls outside it. A region that stopped at the box left that
        // ring of the previous frame behind wherever the element had moved away from: dragging a note
        // leftwards trailed the old note's outline, one pixel of it, at the edge the box excluded.
        let damage = damage.grown(DAMAGE_SLACK);
        let clamp = |v: f32, max: u32| v.max(0.0).min(max as f32) as u32;
        DamageRegion::Rect {
            x0: clamp(damage.x * scale, w),
            y0: clamp(damage.y * scale, h),
            x1: clamp((damage.x + damage.w) * scale, w),
            y1: clamp((damage.y + damage.h) * scale, h),
        }
    }

    /// The region clipped to a `w` x `h` surface, as `[x0, x1) x [y0, y1)`.
    fn rows(self, w: u32, h: u32) -> (u32, u32, u32, u32) {
        match self {
            DamageRegion::All => (0, 0, w, h),
            DamageRegion::Rect { x0, y0, x1, y1 } => (x0, y0, x1.min(w), y1.min(h)),
        }
    }

    /// Clears the region to transparent.
    pub fn clear(self, buf: &mut [u8], w: u32, h: u32) {
        let (x0, y0, x1, y1) = self.rows(w, h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        if let DamageRegion::All = self {
            // Row-by-row fills cost a little more than one memset over the whole buffer.
            buf.fill(0);
            return;
        }
        for y in y0..y1 {
            let (start, end) = (((y * w + x0) * 4) as usize, ((y * w + x1) * 4) as usize);
            buf[start..end].fill(0);
        }
    }

    /// Swaps the R and B bytes inside the region, turning a tiny-skia premultiplied RGBA
    /// buffer into `wl_shm` ARGB8888 (B, G, R, A on little endian). Only the `Argb8888`
    /// fallback of [`buffer_format`] needs it; either way the swapped bytes are single-use
    /// until the region is cleared again.
    pub fn swap_rb(self, buf: &mut [u8], w: u32, h: u32) {
        if let DamageRegion::All = self {
            // Measured: one flat pass is ~45% faster than the same swap row by row.
            for c in buf.as_chunks_mut::<4>().0 {
                c.swap(0, 2);
            }
            return;
        }
        let (x0, y0, x1, y1) = self.rows(w, h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for y in y0..y1 {
            let (start, end) = (((y * w + x0) * 4) as usize, ((y * w + x1) * 4) as usize);
            for c in buf[start..end].as_chunks_mut::<4>().0 {
                c.swap(0, 2);
            }
        }
    }
}

/// The `wl_shm` format to allocate buffers in, and whether the frame's bytes then need the
/// R/B swap. On little endian `Abgr8888` is R, G, B, A — the order tiny-skia writes
/// (premultiplied) — so it needs no swap; the mandatory `Argb8888` is B, G, R, A and does.
pub fn buffer_format(formats: &[Format]) -> (Format, bool) {
    if formats.contains(&Format::Abgr8888) {
        (Format::Abgr8888, false)
    } else {
        (Format::Argb8888, true)
    }
}

/// Damage box of a transient frame: the union of the element's previous and current position,
/// plus the rail's box when the rail is what changed. It stays this small because a frame paints
/// no document element — the ones under the box come back from the raster — so it never has to
/// grow to cover them the way `damage_box` used to.
pub fn transient_damage(last: Option<Rect>, now: Option<Rect>, rail: Option<Rect>) -> Rect {
    let mut box_ = match (last, now) {
        (Some(a), Some(b)) => a.union(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        },
    };
    if let Some(rail) = rail {
        box_ = box_.union(rail);
    }
    box_
}

/// Bounding box of the transient overlay elements of a frame, in logical pixels: the
/// in-progress stroke, the shape being dragged out, the eraser marker and the marquee. `None` when
/// the overlay draws none of them. The selection's own box needs the document, so the caller adds
/// it.
pub fn transient_bounds(overlay: &Overlay) -> Option<Rect> {
    let stroke = overlay.stroke.as_ref().and_then(Stroke::paint_bounds);
    let shape = overlay.shape.as_ref().map(Shape::paint_bounds);
    let note = overlay.note.as_ref().map(Note::bounds);
    let eraser = overlay.eraser.map(|[x, y]| {
        Rect {
            x,
            y,
            w: 0.0,
            h: 0.0,
        }
        .grown(ERASER_MARKER_RADIUS + 2.0)
    });
    let marquee = overlay.marquee.map(|m| m.grown(SELECT_HANDLE));
    let connectors = overlay
        .connectors
        .iter()
        .filter_map(|connector| match connector {
            LiveConnector::Stroke(_, stroke) => stroke.paint_bounds(),
            LiveConnector::Shape(_, shape) => Some(shape.paint_bounds()),
        });
    // The AI preview is drawn live from canvas geometry, so its box is canvas too: the caller maps it
    // through the view like every other transient.
    let preview = overlay.ai_preview.as_ref().and_then(|board| {
        board
            .shapes
            .iter()
            .map(Shape::paint_bounds)
            .chain(board.texts.iter().map(TextItem::paint_bounds))
            .reduce(Rect::union)
    });
    [stroke, shape, note, eraser, marquee, preview]
        .into_iter()
        .flatten()
        .chain(connectors)
        .reduce(Rect::union)
}

/// Radius of a solid connector anchor, in logical pixels.
const ANCHOR_RADIUS: f32 = 3.5;

/// The shapes an active connector is attached to, for the accent outline that says "this end is
/// magnetic". Selection drags only show anchors, not target outlines.
fn snap_target_ids(overlay: &Overlay) -> Vec<u64> {
    let mut ids = Vec::new();
    let mut add = |attachment: Option<crate::canvas::Attachment>| {
        if let Some(attachment) = attachment
            && !ids.contains(&attachment.shape)
        {
            ids.push(attachment.shape);
        }
    };
    if let Some(shape) = &overlay.shape
        && matches!(shape.kind, ShapeKind::Line | ShapeKind::Arrow)
    {
        add(shape.attach[0]);
        add(shape.attach[1]);
    }
    if let Some(stroke) = &overlay.stroke {
        add(stroke.attach[0]);
        add(stroke.attach[1]);
    }
    ids
}

/// Every attached endpoint on screen: the connector being drawn, and the live copies a selection
/// drag publishes. A solid dot sits on each, so an attached end can be told from a free one.
fn snap_anchor_points(overlay: &Overlay) -> Vec<[f32; 2]> {
    let mut points = Vec::new();
    let mut add = |attachment: Option<crate::canvas::Attachment>, point: [f32; 2]| {
        if attachment.is_some() {
            points.push(point);
        }
    };
    if let Some(shape) = &overlay.shape
        && matches!(shape.kind, ShapeKind::Line | ShapeKind::Arrow)
    {
        add(shape.attach[0], shape.from);
        add(shape.attach[1], shape.to);
    }
    if let Some(stroke) = &overlay.stroke
        && !stroke.points.is_empty()
    {
        add(stroke.attach[0], stroke.points[0]);
        if let Some(last) = stroke.points.last() {
            add(stroke.attach[1], *last);
        }
    }
    for connector in &overlay.connectors {
        match connector {
            LiveConnector::Shape(_, shape) => {
                add(shape.attach[0], shape.from);
                add(shape.attach[1], shape.to);
            }
            LiveConnector::Stroke(_, stroke) if !stroke.points.is_empty() => {
                add(stroke.attach[0], stroke.points[0]);
                if let Some(last) = stroke.points.last() {
                    add(stroke.attach[1], *last);
                }
            }
            LiveConnector::Stroke(_, _) => {}
        }
    }
    points
}

/// The canvas box the snap highlight paints: the target outlines plus the anchor dots. The frame
/// that removes a snap has to damage it, like any other transient overlay.
pub fn snap_hint_bounds(ann: &Board, overlay: &Overlay) -> Option<Rect> {
    let mut box_: Option<Rect> = None;
    for id in snap_target_ids(overlay) {
        if let Some(shape) = ann.shapes.iter().find(|shape| shape.id == id) {
            let bounds = shape.paint_bounds().grown(ANCHOR_RADIUS);
            box_ = Some(box_.map_or(bounds, |box_| box_.union(bounds)));
        }
    }
    for point in snap_anchor_points(overlay) {
        let anchor = Rect {
            x: point[0],
            y: point[1],
            w: 0.0,
            h: 0.0,
        }
        .grown(ANCHOR_RADIUS + 2.0);
        box_ = Some(box_.map_or(anchor, |box_| box_.union(anchor)));
    }
    box_
}

/// Paint the magnetic state: accent outline on the target shapes, solid accent dots on the
/// attached ends.
fn draw_snap_hints(pixmap: &mut PixmapMut, ann: &Board, overlay: &Overlay, screen: Screen) {
    for id in snap_target_ids(overlay) {
        let Some(shape) = ann.shapes.iter().find(|shape| shape.id == id) else {
            continue;
        };
        let mut highlight = shape.clone();
        highlight.color = TOOLBAR_ACCENT.to_string();
        highlight.width = 2.0;
        draw_shape(pixmap, &highlight, screen, Ink::Precise);
    }
    let c = parse_hex(TOOLBAR_ACCENT);
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
    paint.anti_alias = true;
    for point in snap_anchor_points(overlay) {
        let at = screen.point(point);
        let mut dot = PathBuilder::new();
        dot.push_circle(at[0], at[1], screen.ui(ANCHOR_RADIUS));
        if let Some(dot) = dot.finish() {
            pixmap.fill_path(
                &dot,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

/// The selection frame and its handles, in logical pixels: one hairline and accent-filled
/// capsules, so the interface gains no shape and no colour it did not already have.
fn draw_selection(pixmap: &mut PixmapMut, frame: Rect, screen: Screen) {
    let c = parse_hex(TOOLBAR_ACCENT);
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
    paint.anti_alias = true;
    // The frame's place comes from the canvas and its weight from the interface, so the handles stay
    // the same size to aim at at every zoom.
    let hairline = SkStroke {
        width: screen.ui(TOOLBAR_HAIRLINE),
        ..Default::default()
    };
    if let Some(path) = rounded_rect_path(screen.ui_rect(frame), 0.0) {
        pixmap.stroke_path(
            &path,
            &paint,
            &hairline,
            tiny_skia::Transform::identity(),
            None,
        );
    }
    // The stem is what makes the rotation handle read as part of the frame rather than as a dot
    // that floats above it.
    let middle_top = [frame.x + frame.w / 2.0, frame.y];
    let knob = rotate_handle(frame, SELECT_ROTATE_GAP);
    let mut stem = PathBuilder::new();
    stem.move_to(middle_top[0] * screen.scale, middle_top[1] * screen.scale);
    stem.line_to(knob[0] * screen.scale, knob[1] * screen.scale);
    if let Some(path) = stem.finish() {
        pixmap.stroke_path(
            &path,
            &paint,
            &hairline,
            tiny_skia::Transform::identity(),
            None,
        );
    }
    for point in Handle::ALL.iter().map(|h| h.point(frame)).chain([knob]) {
        let mut dot = PathBuilder::new();
        let point = [point[0] * screen.scale, point[1] * screen.scale];
        dot.push_circle(point[0], point[1], screen.ui(SELECT_HANDLE / 2.0));
        if let Some(path) = dot.finish() {
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

/// The point handles of a selected line or arrow. Selection mode draws the two endpoints and a
/// small midpoint on every segment; edit mode exposes every vertex at full size and, while one is
/// being dragged, shows midpoint insertion hints only on the two segments beside it.
fn draw_linear_handles(
    pixmap: &mut PixmapMut,
    shape: &Shape,
    screen: Screen,
    edit: bool,
    drag: Option<usize>,
) {
    let c = parse_hex(TOOLBAR_ACCENT);
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
    paint.anti_alias = true;
    let count = shape.linear_vertex_count();
    for index in 0..count {
        if !edit && index != 0 && index + 1 != count {
            continue;
        }
        let Some(point) = shape.linear_vertex(index) else {
            continue;
        };
        let point = screen.point(point);
        let mut dot = PathBuilder::new();
        dot.push_circle(point[0], point[1], screen.ui(SELECT_HANDLE / 2.0));
        if let Some(path) = dot.finish() {
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
    for (segment, point) in shape.linear_midpoints().into_iter().enumerate() {
        // In edit mode the small insertion handles appear only beside the vertex being dragged;
        // ordinary selection keeps one on every segment.
        if edit && !drag.is_some_and(|vertex| segment + 1 == vertex || segment == vertex) {
            continue;
        }
        let point = screen.point(point);
        let mut dot = PathBuilder::new();
        dot.push_circle(point[0], point[1], screen.ui(LINEAR_MIDPOINT / 2.0));
        if let Some(path) = dot.finish() {
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

/// The marquee of a selection drag: the same hairline, with no fill of its own.
fn draw_marquee(pixmap: &mut PixmapMut, marquee: Rect, screen: Screen) {
    let Some(path) = rounded_rect_path(screen.rect(marquee), 0.0) else {
        return;
    };
    let c = parse_hex(TOOLBAR_ACCENT);
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
    paint.anti_alias = true;
    let hairline = SkStroke {
        width: screen.ui(TOOLBAR_HAIRLINE),
        ..Default::default()
    };
    pixmap.stroke_path(
        &path,
        &paint,
        &hairline,
        tiny_skia::Transform::identity(),
        None,
    );
}

/// Whether two toolbar states lay out the same rail. The transition progress is not part of the
/// layout: a block's final width is settled before the pop-out opens, so its frames reuse the
/// measured layout instead of measuring the label again.
fn same_layout(a: &Toolbar, b: &Toolbar) -> bool {
    // Everything that decides what blocks exist and how wide they are. `grow` is deliberately not here:
    // the transition progress does not change the layout, only what the edge has uncovered. `more` and
    // `scrim` are: one adds a block and the other changes a label, so leaving either out would reuse the
    // previous layout and make the drawer's control unreachable.
    // `ai_working` is here because it adds a hit box — the stop corner — even though the blocks are the
    // same size: leaving it out handed a press on the stop the layout built before the request started.
    a.tool == b.tool
        && a.color == b.color
        && a.fill == b.fill
        && a.size == b.size
        && a.ai_working == b.ai_working
        && a.ai_attention == b.ai_attention
        && a.hover == b.hover
        && a.more == b.more
        && a.boards_open == b.boards_open
        && a.size_open == b.size_open
        && a.can_duplicate == b.can_duplicate
        && a.can_space == b.can_space
        && a.roundness == b.roundness
        && a.target == b.target
        && a.rename == b.rename
        && a.delete_confirm == b.delete_confirm
        && a.open == b.open
        && a.search == b.search
        && a.boards == b.boards
        && a.board_scroll == b.board_scroll
        && a.shared == b.shared
        && a.backdrop == b.backdrop
}

/// One block of the rail as laid out: where it sits along the rail and across it, and the extent it
/// occupies in each direction. A stretched rail block grows across a side rail and along a top or
/// bottom one, because its text always reads left to right.
#[derive(Clone)]
struct Control {
    block: Block,
    /// Start of the block along the rail's axis.
    along: f32,
    /// Start of the block across the rail, toward the interior.
    across: f32,
    /// Extent along the rail: `TOOLBAR_BLOCK` for a row of a side rail, the capsule's width for a
    /// block of a top or bottom one.
    along_extent: f32,
    /// Extent across the rail: the capsule's width for a side rail, `TOOLBAR_BLOCK` otherwise.
    across_extent: f32,
    stretched: bool,
}

/// A laid-out rail: what to paint and what to hit, in logical pixels in the rail's own coordinates,
/// where `along` runs down or across the rail and `across` runs toward the interior.
#[derive(Clone)]
struct ToolbarPill {
    controls: Vec<Control>,
    hits: Vec<(RailRect, ToolbarAction)>,
    /// Waiting to answer first: while a panel is open, the strip of the rail's column beside it belongs to the
    /// block that opened it. The pointer leaves the block at whatever row it likes on its way into the list,
    /// and a step into a neighbouring block would read as leaving the menu. It is a strip of its own rather
    /// than a wider box on the block, because the rail's rows answer in column order and a later row would win.
    corridor: Option<(RailRect, ToolbarAction)>,
    /// The stop control on the AI block while a request is in flight: tested before the block itself, so a
    /// press in that corner cancels rather than opening a panel that is already saying the request runs.
    ai_stop: Option<RailRect>,
    /// The one card behind the open panel's rows, fitted to them.
    panel: Option<RailRect>,
    /// Length of the rail's own column on this output, which the plate and the origin are placed from.
    column: f32,
    /// Everything the rail and its open panel reach along the rail's axis: what the frame paints, what
    /// the hit test accepts and what a rail-only frame damages.
    reach: f32,
    /// The controls the rail had no room for: the drawer lists them after its own rows.
    overflow: Vec<Block>,
}

/// The configured canvas-text face. A family name is passed to the system font database, so the
/// formats the user's fontconfig/fontdb supports (TTC, TTF, OTF and system fallbacks) work without a
/// bundled file. Empty means the same sans-serif the rest of the interface uses.
/// Whether a text is laid out as the markdown it holds, or as the characters an edit shows. The
/// choice is the caller's because it is about *which form the user is looking at*: an edit shows what
/// can be typed into, and everything else shows what was written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Markup {
    /// The stored characters themselves: markers visible, strengths and sizes at their own.
    Raw,
    /// The text through [`markdown::runs`]: markers gone, headings larger, the rest styled.
    Rendered,
}

/// The font attributes of one styled run of a document's text. Heading size multiplies the text's own
/// size, so the same document reads the same at every zoom.
fn markup_attrs(style: markdown::Style, size: f32) -> Attrs<'static> {
    let mut attrs = text_attrs();
    if style.bold || style.heading.is_some() {
        attrs = attrs.weight(Weight::BOLD);
    }
    if style.italic {
        attrs = attrs.style(FontStyle::Italic);
    }
    if style.code {
        attrs = attrs.family(Family::Monospace);
    }
    if let Some(level) = style.heading {
        let scale = markdown::heading_scale(level);
        attrs = attrs.metrics(Metrics::new(size * scale, size * scale * LINE_HEIGHT_SCALE));
    }
    attrs
}

fn text_attrs() -> Attrs<'static> {
    let font = config::current().font.trim();
    if font.is_empty() {
        return Attrs::new();
    }
    match font.to_ascii_lowercase().as_str() {
        "sans-serif" | "sans serif" => Attrs::new().family(Family::SansSerif),
        "serif" => Attrs::new().family(Family::Serif),
        "monospace" | "mono" => Attrs::new().family(Family::Monospace),
        "cursive" => Attrs::new().family(Family::Cursive),
        "fantasy" => Attrs::new().family(Family::Fantasy),
        _ => Attrs::new().family(Family::Name(font)),
    }
}

/// A label vertically centred in a `height`-tall box whose top edge is `top`.
fn toolbar_text(x: f32, top: f32, height: f32, size: f32, color: &str, text: &str) -> TextItem {
    TextItem {
        container: None,
        x,
        y: top + (height - size * LINE_HEIGHT_SCALE) / 2.0,
        color: color.into(),
        size,
        text: text.into(),
        link: None,
    }
}

/// A soft inner shadow along the card edge. It stays inside the card's own box, so the damage
/// accounting and the hit box remain exactly the card's geometry.
fn draw_card_shadow(pixmap: &mut PixmapMut, rect: Rect, radius: f32, scale: f32) {
    let inset = TOOLBAR_SHADOW_REACH * scale;
    round_rect(
        pixmap,
        rect.grown(-inset),
        (radius - inset).max(0.0),
        [0, 0, 0, 0],
        Some((parse_hex(TOOLBAR_CARD_SHADOW), 2.0 * inset)),
    );
}

/// The choices beside the swatch that stays on the rail. The row is always horizontal on screen,
/// whichever edge the rail is docked to.
#[derive(Clone)]
struct PaletteStrip {
    /// Which swatch opened this card, and so which action a chip carries.
    palette: Palette,
    plate: Rect,
    /// The choices the swatch is not showing, palette index order, with `None` — no fill — last when
    /// the fill palette is open. A stroke palette never has one: a stroke is always a colour.
    chips: Vec<(Option<usize>, Rect)>,
}

fn palette_strip_plate(active: Rect, position: ToolbarPosition, count: usize) -> Rect {
    let row = count.saturating_sub(1) as f32 * (TOOLBAR_BLOCK + TOOLBAR_GAP) - TOOLBAR_GAP;
    let plate_w = row + 2.0 * TOOLBAR_PAD;
    let plate_h = TOOLBAR_BLOCK + 2.0 * TOOLBAR_PAD;
    let (x, y) = match position {
        ToolbarPosition::Left => (
            active.x + TOOLBAR_BLOCK + TOOLBAR_PAD + TOOLBAR_GAP,
            active.y - TOOLBAR_PAD,
        ),
        ToolbarPosition::Right => (
            active.x - TOOLBAR_PAD - TOOLBAR_GAP - plate_w,
            active.y - TOOLBAR_PAD,
        ),
        ToolbarPosition::Top => (
            active.x - TOOLBAR_PAD,
            active.y + TOOLBAR_BLOCK + TOOLBAR_PAD + TOOLBAR_GAP,
        ),
        ToolbarPosition::Bottom => (
            active.x - TOOLBAR_PAD,
            active.y - TOOLBAR_PAD - TOOLBAR_GAP - plate_h,
        ),
    };
    Rect {
        x: x.max(TOOLBAR_MARGIN),
        y: y.max(TOOLBAR_MARGIN),
        w: plate_w,
        h: plate_h,
    }
}

/// The action a chip of this palette carries. A stroke is always a colour, so the stroke palette has no
/// no-colour chip to name.
fn chip_action(palette: Palette, index: Option<usize>) -> ToolbarAction {
    match palette {
        Palette::Stroke => {
            ToolbarAction::Color(index.expect("a stroke palette has no no-colour chip"))
        }
        Palette::Fill => ToolbarAction::FillColor(index),
    }
}

fn palette_strip(
    pill: &ToolbarPill,
    toolbar: &Toolbar,
    origin: (f32, f32),
    position: ToolbarPosition,
) -> Option<PaletteStrip> {
    let palette = toolbar.open?;
    let colors = &config::current().colors;
    let (swatch, active) = match palette {
        Palette::Stroke => {
            let active = colors
                .iter()
                .position(|color| color == &toolbar.color)
                .unwrap_or(0);
            (ToolbarAction::Color(active), Some(active))
        }
        Palette::Fill => (ToolbarAction::FillColor(toolbar.fill), toolbar.fill),
    };
    let control = pill
        .controls
        .iter()
        .find(|control| control.block.action == Some(swatch))?;
    let active_rect = position.place(
        origin,
        RailRect {
            along: control.along,
            across: control.across,
            along_extent: TOOLBAR_BLOCK,
            across_extent: TOOLBAR_BLOCK,
        },
    );
    // The choices, the one in hand included: the plate is sized for all of them and the chip in hand
    // is the swatch on the rail, so it is not drawn again in the row.
    let mut choices: Vec<Option<usize>> = (0..colors.len()).map(Some).collect();
    if palette == Palette::Fill {
        choices.push(None);
    }
    let plate = palette_strip_plate(active_rect, position, choices.len());
    let mut chips = Vec::new();
    let mut chip_x = plate.x + TOOLBAR_PAD;
    let chip_y = plate.y + TOOLBAR_PAD;
    for choice in choices {
        if choice == active {
            continue;
        }
        chips.push((
            choice,
            Rect {
                x: chip_x,
                y: chip_y,
                w: TOOLBAR_BLOCK,
                h: TOOLBAR_BLOCK,
            },
        ));
        chip_x += TOOLBAR_BLOCK + TOOLBAR_GAP;
    }
    Some(PaletteStrip {
        palette,
        plate,
        chips,
    })
}

/// The room a stretched block may take/// The room a stretched block may take, from the rail's own edge: bounded by the output's width and by the
/// reserve the damage accounting holds, so nothing the rail draws reaches past the box it declares.
fn toolbar_ceiling(surface: f32) -> f32 {
    (surface - 2.0 * TOOLBAR_MARGIN).min(TOOLBAR_RESERVE)
}

/// One zoom readout and one history card. The history card holds both history buttons, so the two
/// cards keep the same width and background.
#[derive(Clone, Copy)]
struct CardsLayout {
    zoom: Rect,
    history: Rect,
    undo: Rect,
    redo: Rect,
    position: CardPosition,
}

const CARD_W: f32 = 64.0;
const CARD_H: f32 = TOOLBAR_BLOCK;

fn cards_layout(surface: (f32, f32), position: CardPosition) -> CardsLayout {
    let gap = TOOLBAR_GAP;
    let total = 2.0 * CARD_W + gap;
    let x = if position.left() {
        TOOLBAR_MARGIN
    } else if position.centre() {
        ((surface.0 - total) / 2.0).max(TOOLBAR_MARGIN)
    } else {
        (surface.0 - TOOLBAR_MARGIN - total).max(TOOLBAR_MARGIN)
    };
    let y = if position.top() {
        TOOLBAR_MARGIN
    } else {
        (surface.1 - TOOLBAR_MARGIN - CARD_H).max(0.0)
    };
    let history = Rect {
        x: x + CARD_W + gap,
        y,
        w: CARD_W,
        h: CARD_H,
    };
    let half = CARD_W / 2.0;
    CardsLayout {
        zoom: Rect {
            x,
            y,
            w: CARD_W,
            h: CARD_H,
        },
        history,
        undo: Rect {
            x: history.x,
            y,
            w: half,
            h: CARD_H,
        },
        redo: Rect {
            x: history.x + half,
            y,
            w: half,
            h: CARD_H,
        },
        position,
    }
}

/// The area the cards and a hover hint can paint. The hint opens away from the nearest screen edge.
pub fn cards_bounds(surface: (f32, f32), position: CardPosition) -> Rect {
    let cards = cards_layout(surface, position);
    let cards_box = cards.zoom.union(cards.history).grown(TOOLBAR_SHADOW_REACH);
    if position.top() {
        Rect {
            h: cards_box.h + TOOLBAR_BLOCK + TOOLBAR_GAP,
            ..cards_box
        }
    } else {
        Rect {
            y: cards_box.y - TOOLBAR_BLOCK - TOOLBAR_GAP,
            h: cards_box.h + TOOLBAR_BLOCK + TOOLBAR_GAP,
            ..cards_box
        }
    }
}

/// The card behind a colour flyout, in output coordinates, covering whichever swatch is open. The two
/// swatches stay the rail's first two blocks, so their positions are fixed and this can be measured
/// without a renderer; the fill card is one block further along and one chip wider, so the box that
/// damages the rail has to hold both or a closing fill strip leaves pixels behind.
pub fn color_strip_bounds(position: ToolbarPosition, surface: (f32, f32), column: f32) -> Rect {
    let origin = position.origin(surface, column);
    let swatch = |along: f32| {
        position.place(
            origin,
            RailRect {
                along,
                across: 0.0,
                along_extent: TOOLBAR_BLOCK,
                across_extent: TOOLBAR_BLOCK,
            },
        )
    };
    let colors = config::current().colors.len();
    let stroke = palette_strip_plate(swatch(TOOLBAR_PAD), position, colors);
    let fill = palette_strip_plate(
        swatch(TOOLBAR_PAD + TOOLBAR_BLOCK + TOOLBAR_GAP),
        position,
        colors + 1,
    );
    let plate = stroke.union(fill);
    plate.union(Rect {
        x: plate.x - 210.0,
        y: plate.y,
        w: plate.w + 420.0,
        h: plate.h,
    })
}

/// The AI panel's geometry, in logical screen pixels. One value for the layout, the hit test and the
/// damage box: a panel whose clicks and pixels came from two different functions would drift apart.
#[derive(Debug, Clone, PartialEq)]
pub struct AiPanelLayout {
    pub panel: Rect,
    pub header: Rect,
    pub log: Rect,
    pub input: Rect,
    pub close: Rect,
    /// The `view` control: draw the last answer again in the next arrangement, without asking the model.
    pub view: Rect,
    pub send: Rect,
    pub scrollbar: Rect,
    /// Drop a pending answer's preview; hit-tested only while a reply waits for Accept.
    pub discard: Rect,
    /// The pending Patch's counts line, above the context disclosure.
    pub summary: Rect,
    /// What a send carries and what it leaves out, between the transcript and the input plate.
    pub disclosure: Rect,
}

/// The control of the panel at a point, given its layout and the retry's box (drawn only while a send
/// failed). Pure, so the mapping a pointer takes is testable without a renderer.
pub fn ai_button_in(
    layout: &AiPanelLayout,
    retry: Option<Rect>,
    x: f32,
    y: f32,
) -> Option<AiButton> {
    if !layout.panel.contains(x, y) {
        return None;
    }
    for (rect, button) in [
        (layout.close, AiButton::Close),
        (layout.view, AiButton::View),
        (layout.send, AiButton::Send),
        (layout.input, AiButton::Input),
    ] {
        if rect.contains(x, y) {
            return Some(button);
        }
    }
    if retry.is_some_and(|rect| rect.contains(x, y)) {
        return Some(AiButton::Retry);
    }
    None
}

/// The panel's margin from the output's edges and from the rail, in logical pixels.
const AI_PANEL_MARGIN: f32 = 18.0;
/// The panel's width, clamped when the output is narrower than a panel plus its margins.
const AI_PANEL_WIDTH: f32 = 360.0;
/// The gap between the panel and the rail it sits beside.
const AI_RAIL_GAP: f32 = 12.0;
/// How far the panel is displaced while it slides into place. It comes from the canvas side, so the
/// rail is never covered, and the rail's own transition curve finishes the move in 140 ms.
pub const AI_PANEL_SLIDE: f32 = 14.0;
/// The face the burst's multiplier is set in on the strip.
const AI_BURST_SIZE: f32 = 10.0;
const AI_PANEL_RADIUS: f32 = 14.0;
const AI_BUBBLE_RADIUS: f32 = 10.0;
const AI_PANEL_PAD: f32 = 12.0;
const AI_HEADER_HEIGHT: f32 = 38.0;
const AI_INPUT_HEIGHT: f32 = 88.0;
const AI_PANEL_GAP: f32 = 8.0;
const AI_BUBBLE_PAD: f32 = 8.0;
const AI_MESSAGE_GAP: f32 = 8.0;
const AI_LOG_INSET: f32 = 8.0;
const AI_TITLE_SIZE: f32 = 14.0;
const AI_TITLE_GAP: f32 = 8.0;
const AI_STATUS_SIZE: f32 = 11.0;
const AI_CLOSE_SIZE: f32 = 14.0;
const AI_TEXT_SIZE: f32 = 13.0;
const AI_SEND_SIZE: f32 = 12.0;
/// The button's box, and the two squares at the panel's corners.
const AI_SEND_WIDTH: f32 = 56.0;
const AI_SEND_HEIGHT: f32 = 28.0;
const AI_CLOSE_SIDE: f32 = 24.0;
/// The `view` control beside the close button: wide enough for its word, the same height as the cross.
const AI_VIEW_WIDTH: f32 = 42.0;
const AI_INSET: f32 = 7.0;
const AI_SCROLLBAR_WIDTH: f32 = 2.0;
const AI_SCROLLBAR_MIN: f32 = 24.0;
/// The right-click copy menu's plate, and its inset from the panel edge.
const AI_COPY_MENU_WIDTH: f32 = 68.0;
const AI_COPY_MENU_HEIGHT: f32 = 26.0;
const AI_COPY_MENU_INSET: f32 = 4.0;
/// The discard control beside accept: wide enough for its word.
const AI_DISCARD_WIDTH: f32 = 64.0;
/// The two rows between the transcript and the input plate: a pending Patch's summary line and the
/// context disclosure. Fixed heights so layout, hit test and damage need not know their text.
const AI_SUMMARY_HEIGHT: f32 = 16.0;
/// Up to five wrapped lines at the status size; a long host or a truncated manifest still fits.
const AI_DISCLOSURE_HEIGHT: f32 = 66.0;
const AI_ROW_GAP: f32 = 4.0;

/// `#rrggbbaa`: the card, its two bubble fills, the ink on them, and the input plate.
const AI_PANEL_FILL: &str = "#1c1c1ce6";
const AI_BUBBLE_ASSISTANT: &str = "#ffffff12";
const AI_BUBBLE_USER: &str = "#3584e459";
const AI_TEXT: &str = "#f2f2f2";
const AI_MUTED: &str = "#ebebf59e";
const AI_ERROR: &str = "#ff7b72";
const AI_INPUT_FILL: &str = "#00000033";
const AI_BUTTON_MUTED: &str = "#ffffff26";

/// The panel's layout moved sideways by `dx`, which is how the whole card slides into place: one
/// value shifts every rectangle, and the clips move with the text they clip.
fn shifted(layout: &AiPanelLayout, dx: f32) -> AiPanelLayout {
    let shift = |rect: Rect| Rect {
        x: rect.x + dx,
        ..rect
    };
    AiPanelLayout {
        panel: shift(layout.panel),
        header: shift(layout.header),
        log: shift(layout.log),
        input: shift(layout.input),
        close: shift(layout.close),
        view: shift(layout.view),
        send: shift(layout.send),
        discard: shift(layout.discard),
        summary: shift(layout.summary),
        disclosure: shift(layout.disclosure),
        scrollbar: shift(layout.scrollbar),
    }
}

/// `rect` clipped to `window`, and whether anything was cut: a cut plate is drawn square, because a
/// rounded corner in the middle of the window would look like the bubble's own end.
fn trim_to(rect: Rect, window: Rect) -> (Rect, bool) {
    let x = rect.x.max(window.x);
    let y = rect.y.max(window.y);
    let right = (rect.x + rect.w).min(window.x + window.w);
    let bottom = (rect.y + rect.h).min(window.y + window.h);
    let trimmed = Rect {
        x,
        y,
        w: (right - x).max(0.0),
        h: (bottom - y).max(0.0),
    };
    let cut = (trimmed.w - rect.w).abs() > 0.01 || (trimmed.h - rect.h).abs() > 0.01;
    (trimmed, cut)
}

/// The pieces of a scrollbar strip a label's box leaves free: the rows above it and below it, and no
/// fragment shorter than two pixels, which reads as a speck rather than as a bar.
fn strip_segments(bar: Rect, label: Option<Rect>) -> Vec<Rect> {
    let Some(label) = label else {
        return vec![bar];
    };
    let top = label.y.max(bar.y);
    let bottom = (label.y + label.h).min(bar.y + bar.h);
    let mut segments = Vec::new();
    if top - bar.y >= 2.0 {
        segments.push(Rect {
            h: top - bar.y,
            ..bar
        });
    }
    if bar.y + bar.h - bottom >= 2.0 {
        segments.push(Rect {
            y: bottom,
            h: bar.y + bar.h - bottom,
            ..bar
        });
    }
    segments
}

/// The width a bubble's text may wrap at inside a log of `width`.
fn ai_bubble_wrap(width: f32) -> f32 {
    ((0.78 * width).min(width) - 2.0 * AI_BUBBLE_PAD).max(1.0)
}

/// The copy menu's plate for a right-click at `at`, clamped inside the panel so it never hangs off the
/// card. Shared by the drawing and the click that picks the copy label.
pub fn ai_copy_menu_rect(layout: &AiPanelLayout, at: [f32; 2]) -> Rect {
    let max_x = (layout.panel.x + layout.panel.w - AI_COPY_MENU_WIDTH - AI_COPY_MENU_INSET)
        .max(layout.panel.x + AI_COPY_MENU_INSET);
    let max_y = (layout.panel.y + layout.panel.h - AI_COPY_MENU_HEIGHT - AI_COPY_MENU_INSET)
        .max(layout.panel.y + AI_COPY_MENU_INSET);
    Rect {
        x: at[0].clamp(layout.panel.x + AI_COPY_MENU_INSET, max_x),
        y: (at[1] + 6.0).clamp(layout.panel.y + AI_COPY_MENU_INSET, max_y),
        w: AI_COPY_MENU_WIDTH,
        h: AI_COPY_MENU_HEIGHT,
    }
}

/// Where the AI panel and its controls are on one output.
///
/// The panel sits at the top-right of the interior, clear of whichever edge the rail is docked to: a
/// rail on the right pushes it left by the rail's own box, and a rail along the top or bottom pushes it
/// past the strip. It is not modal — the rail stays clickable beside it — so it has to leave the rail's
/// box alone rather than cover it.
pub fn ai_panel_layout(surface: (f32, f32), toolbar: Option<&Toolbar>) -> AiPanelLayout {
    ai_panel_layout_at(config::current().toolbar, surface, toolbar)
}

/// The same for a known edge, which is what the edge tests drive: the configuration is process-wide and
/// deciding the layout from it directly would leave no way to check the other three.
pub fn ai_panel_layout_at(
    position: ToolbarPosition,
    surface: (f32, f32),
    toolbar: Option<&Toolbar>,
) -> AiPanelLayout {
    let (w, h) = surface;
    let margin = AI_PANEL_MARGIN;
    let width = AI_PANEL_WIDTH.min((w - 2.0 * margin).max(0.0));
    let rail = toolbar.map(|toolbar| toolbar_bounds(toolbar, w, h));
    let (x, y, height) = match position {
        ToolbarPosition::Right => {
            let right = rail.map_or(w - margin, |rail| rail.x - AI_RAIL_GAP);
            (right - width, margin, (h - 2.0 * margin).max(0.0))
        }
        ToolbarPosition::Left => (w - margin - width, margin, (h - 2.0 * margin).max(0.0)),
        ToolbarPosition::Top => {
            let top = rail.map_or(margin, |rail| rail.y + rail.h + AI_RAIL_GAP);
            (w - margin - width, top, (h - margin - top).max(0.0))
        }
        ToolbarPosition::Bottom => {
            let bottom = rail.map_or(h - margin, |rail| rail.y - AI_RAIL_GAP);
            (w - margin - width, margin, (bottom - margin).max(0.0))
        }
    };
    let panel = Rect {
        x: x.max(0.0),
        y: y.max(0.0),
        w: width.max(0.0),
        h: height.max(0.0),
    };
    let inner_w = (panel.w - 2.0 * AI_PANEL_PAD).max(0.0);
    let header = Rect {
        x: panel.x + AI_PANEL_PAD,
        y: panel.y + AI_PANEL_PAD,
        w: inner_w,
        h: AI_HEADER_HEIGHT.min((panel.h - 2.0 * AI_PANEL_PAD).max(0.0)),
    };
    let input_h = AI_INPUT_HEIGHT.min((panel.h - 2.0 * AI_PANEL_PAD).max(0.0));
    let input = Rect {
        x: panel.x + AI_PANEL_PAD,
        y: panel.y + panel.h - AI_PANEL_PAD - input_h,
        w: inner_w,
        h: input_h,
    };
    let log_top = header.y + header.h + AI_PANEL_GAP;
    // Between the transcript and the input plate: the pending Patch summary, then the context
    // disclosure. Fixed heights keep the layout, the hit test and the damage box on one value.
    let footer = (input.y - AI_PANEL_GAP).max(log_top);
    let disclosure_h = AI_DISCLOSURE_HEIGHT.min((footer - log_top).max(0.0));
    let disclosure = Rect {
        x: panel.x + AI_PANEL_PAD,
        y: footer - disclosure_h,
        w: inner_w,
        h: disclosure_h,
    };
    let summary_bottom = (disclosure.y - AI_ROW_GAP).max(log_top);
    let summary_h = AI_SUMMARY_HEIGHT.min((summary_bottom - log_top).max(0.0));
    let summary = Rect {
        x: panel.x + AI_PANEL_PAD,
        y: summary_bottom - summary_h,
        w: inner_w,
        h: summary_h,
    };
    let log_bottom = (summary.y - AI_ROW_GAP).max(log_top);
    let log = Rect {
        x: panel.x + AI_PANEL_PAD,
        y: log_top,
        w: inner_w,
        h: (log_bottom - log_top).max(0.0),
    };
    let close = Rect {
        x: header.x + header.w - AI_CLOSE_SIDE - AI_INSET,
        y: header.y + AI_INSET,
        w: AI_CLOSE_SIDE.min(header.w.max(0.0)),
        h: AI_CLOSE_SIDE.min(header.h.max(0.0)),
    };
    let view = Rect {
        x: (close.x - AI_VIEW_WIDTH - AI_TITLE_GAP).max(header.x),
        y: header.y + AI_INSET,
        w: AI_VIEW_WIDTH.min(header.w.max(0.0)),
        h: AI_CLOSE_SIDE.min(header.h.max(0.0)),
    };
    let send = Rect {
        x: input.x + input.w - AI_SEND_WIDTH - AI_INSET,
        y: input.y + input.h - AI_SEND_HEIGHT - AI_INSET,
        w: AI_SEND_WIDTH.min(input.w.max(0.0)),
        h: AI_SEND_HEIGHT.min(input.h.max(0.0)),
    };
    let discard = Rect {
        x: (send.x - AI_DISCARD_WIDTH - AI_PANEL_GAP).max(input.x + AI_INSET),
        y: send.y,
        w: AI_DISCARD_WIDTH.min(input.w.max(0.0)),
        h: send.h,
    };
    let scrollbar = Rect {
        x: log.x + log.w - AI_SCROLLBAR_WIDTH,
        y: log.y,
        w: AI_SCROLLBAR_WIDTH,
        h: log.h,
    };
    AiPanelLayout {
        panel,
        header,
        log,
        input,
        close,
        view,
        send,
        discard,
        summary,
        disclosure,
        scrollbar,
    }
}

/// Everything the rail paints. A stretched block's width depends on the font, so the damage
/// accounting reserves the widest block `toolbar_pill` will build, as a strip on the output's edge
/// the rail is docked to; the strip only joins a damage box that reaches it.
pub fn toolbar_bounds(toolbar: &Toolbar, width: f32, height: f32) -> Rect {
    toolbar_bounds_at(config::current().toolbar, toolbar, width, height)
}

/// The strip the rail's own icons stand in, on the configured edge, with no drawer open: the part of the
/// screen a placed diagram may not be drawn under. [`toolbar_bounds`] is the *damage* box and reaches over
/// an open flyout, which is far too wide to reserve for a closed rail.
pub fn rail_strip(width: f32, height: f32) -> Rect {
    // The plate's thickness across the rail, and its inset from the edge it is docked to. Both are fixed
    // by the block metrics, not by which rows fit: a rail is one block wide however long it is.
    let across = TOOLBAR_BLOCK + 2.0 * (TOOLBAR_PAD + TOOLBAR_HAIRLINE);
    let inset = TOOLBAR_MARGIN - TOOLBAR_HAIRLINE;
    match config::current().toolbar {
        ToolbarPosition::Left => Rect {
            x: inset,
            y: 0.0,
            w: across.min(width),
            h: height,
        },
        ToolbarPosition::Right => Rect {
            x: (width - inset - across).max(0.0),
            y: 0.0,
            w: across.min(width),
            h: height,
        },
        ToolbarPosition::Top => Rect {
            x: 0.0,
            y: inset,
            w: width,
            h: across.min(height),
        },
        ToolbarPosition::Bottom => Rect {
            x: 0.0,
            y: (height - inset - across).max(0.0),
            w: width,
            h: across.min(height),
        },
    }
}

/// The damage box for a rail docked to `position`. The public [`toolbar_bounds`] uses the
/// configured edge; this is the one the edge tests drive directly.
pub fn toolbar_bounds_at(
    position: ToolbarPosition,
    toolbar: &Toolbar,
    width: f32,
    height: f32,
) -> Rect {
    let surface = (width, height);
    let layout = rail_layout(toolbar, surface, position);
    let origin = position.origin(surface, layout.column);
    // The plate reaches a pad outside the blocks and the hairline is stroked around a path, so it
    // reaches one logical pixel past. The box therefore holds every pixel the rail paints: any less
    // and part of the plate would fall outside a frame that repaints only the rail, keeping stale
    // pixels behind.
    let outer = TOOLBAR_PAD + TOOLBAR_HAIRLINE;
    let strip = toolbar_ceiling(width) + 2.0 * outer;
    let rail = if position.horizontal() {
        let strip = strip.min(height);
        let reach = layout
            .reach
            .max(layout.column + TOOLBAR_RESERVE)
            .min((width - origin.0).max(0.0));
        let y = match position {
            ToolbarPosition::Top => origin.1 - outer,
            _ => origin.1 - strip + outer,
        }
        .clamp(0.0, (height - strip).max(0.0));
        Rect {
            x: origin.0 - TOOLBAR_HAIRLINE,
            y,
            w: reach + 2.0 * TOOLBAR_HAIRLINE,
            h: strip,
        }
    } else {
        Rect {
            x: match position {
                ToolbarPosition::Left => origin.0 - outer,
                _ => origin.0 - toolbar_ceiling(width) - outer,
            },
            y: origin.1 - TOOLBAR_HAIRLINE,
            w: strip,
            h: layout.reach + 2.0 * TOOLBAR_HAIRLINE,
        }
    };
    if toolbar.open.is_some() {
        rail.union(color_strip_bounds(position, surface, layout.column))
    } else {
        rail
    }
}

/// Widths of the controls inside the selection action card, in logical pixels.
const ACTION_EDIT_W: f32 = 58.0;
const ACTION_DUPLICATE_W: f32 = 92.0;
/// The selection card's `space` control: five letters, between `duplicate` and `move to board`.
const ACTION_SPACE_W: f32 = 52.0;
/// The selection card's `ai` control: two letters, so a short plate.
const ACTION_AI_W: f32 = 46.0;

/// How wide the card's plates are when it has just appeared: a sliver at the bottom centre rather
/// than nothing, so the first frame of the opening already says where the bar will be.
const CARD_GROW_FLOOR: f32 = 0.22;
/// How far past its settled size a pop-out is drawn at the peak of its spring, the rail's own 1.1.
const CARD_GROW_LIMIT: f32 = 1.1;
/// The pill a control's hint is written in, above the card: its height, the gap under it, and the
/// padding each side of the word.
const CARD_HINT_H: f32 = 24.0;
const CARD_HINT_GAP: f32 = 8.0;
const CARD_HINT_PAD: f32 = 11.0;

/// The card's control rects in the order they sit along it, so the drawing, the hit test and the
/// hint all walk one list.
fn card_controls(layout: ActionCardLayout) -> [(CardControl, Rect); 5] {
    [
        (CardControl::Edit, layout.edit),
        (CardControl::Duplicate, layout.duplicate),
        (CardControl::Space, layout.space),
        (CardControl::Move, layout.move_),
        (CardControl::Ai, layout.ai),
    ]
}

fn card_control_rect(layout: ActionCardLayout, control: CardControl) -> Rect {
    card_controls(layout)
        .into_iter()
        .find(|(candidate, _)| *candidate == control)
        .map_or(layout.card, |(_, rect)| rect)
}

/// A rect's width and left edge scaled about `centre` by `factor`: the card opening about its own
/// middle, so the two ends move out together and the middle controls barely move at all.
fn scale_about(rect: Rect, centre: f32, factor: f32) -> Rect {
    Rect {
        x: centre + (rect.x - centre) * factor,
        w: rect.w * factor,
        ..rect
    }
}

/// The card and its controls after `grow`, and — when a pointer rests on one — that control's descrip-
/// tion pill. Both the drawing and the damage box are built from this, so a frame that paints the pill
/// and the frame that erases it agree about where it was.
struct CardFace {
    card: Rect,
    controls: [(CardControl, Rect); 5],
    hint: Option<Rect>,
}

fn card_face(
    layout: ActionCardLayout,
    mut size_text: impl FnMut(CardControl) -> f32,
    grow: f32,
    hint: Option<CardHint>,
) -> CardFace {
    // The rail clamps its pop-outs to 1.1, so a spring's overshoot is drawn and then settles; the card
    // overshoots by the same amount, or it would stop dead while every block beside it breathes.
    let factor = CARD_GROW_FLOOR + (1.0 - CARD_GROW_FLOOR) * grow.clamp(0.0, CARD_GROW_LIMIT);
    let centre = layout.card.x + layout.card.w / 2.0;
    let hint = hint.map(|hint| {
        let at = card_control_rect(layout, hint.control);
        let w = size_text(hint.control) + 2.0 * CARD_HINT_PAD;
        // The pill's left edge is where it settles; only its right edge moves while it opens, so the
        // word is uncovered from its first letter the way a block's caption is.
        let full = Rect {
            x: at.x + (at.w - w) / 2.0,
            y: layout.card.y - CARD_HINT_GAP - CARD_HINT_H,
            w,
            h: CARD_HINT_H,
        };
        Rect {
            w: full.w * hint.grow.clamp(0.0, CARD_GROW_LIMIT),
            ..full
        }
    });
    CardFace {
        card: scale_about(layout.card, centre, factor),
        controls: card_controls(layout)
            .map(|(control, rect)| (control, scale_about(rect, centre, factor))),
        hint,
    }
}

/// What the selection action card shows: which of its controls act on this selection, and whether the
/// linear editor is already open.
#[derive(Clone, Copy)]
struct CardState {
    can_edit: bool,
    editing: bool,
    can_duplicate: bool,
    can_space: bool,
}

/// One card at the bottom centre of the canvas, present only while a selection is held.
#[derive(Clone, Copy)]
struct ActionCardLayout {
    card: Rect,
    edit: Rect,
    duplicate: Rect,
    space: Rect,
    move_: Rect,
    ai: Rect,
}

fn action_card_layout(size: (f32, f32)) -> ActionCardLayout {
    let total = ACTION_EDIT_W
        + ACTION_DUPLICATE_W
        + ACTION_SPACE_W
        + MOVE_BUTTON_W
        + ACTION_AI_W
        + 4.0 * TOOLBAR_GAP;
    let x = ((size.0 - total) / 2.0).max(TOOLBAR_MARGIN);
    let y = (size.1 - TOOLBAR_MARGIN - MOVE_BUTTON_H).max(0.0);
    let duplicate_x = x + ACTION_EDIT_W + TOOLBAR_GAP;
    let space_x = duplicate_x + ACTION_DUPLICATE_W + TOOLBAR_GAP;
    let move_x = space_x + ACTION_SPACE_W + TOOLBAR_GAP;
    ActionCardLayout {
        card: Rect {
            x,
            y,
            w: total,
            h: MOVE_BUTTON_H,
        },
        edit: Rect {
            x,
            y,
            w: ACTION_EDIT_W,
            h: MOVE_BUTTON_H,
        },
        duplicate: Rect {
            x: duplicate_x,
            y,
            w: ACTION_DUPLICATE_W,
            h: MOVE_BUTTON_H,
        },
        space: Rect {
            x: space_x,
            y,
            w: ACTION_SPACE_W,
            h: MOVE_BUTTON_H,
        },
        move_: Rect {
            x: move_x,
            y,
            w: MOVE_BUTTON_W,
            h: MOVE_BUTTON_H,
        },
        ai: Rect {
            x: move_x + MOVE_BUTTON_W + TOOLBAR_GAP,
            y,
            w: ACTION_AI_W,
            h: MOVE_BUTTON_H,
        },
    }
}

/// The card behind `edit` and `move to board`. Logical pixels, like the rail. This is where the card
/// rests; a frame of its opening is wider, which is what [`card_damage_bounds`] is for.
pub fn action_card_bounds(size: (f32, f32)) -> Rect {
    action_card_layout(size).card
}

/// Everywhere the card can be drawn, hint included: the resting plate grown to the peak of its spring,
/// plus the widest the hint pill gets. This is the box a frame has to repaint to erase a card that is
/// folding away.
pub fn card_damage_bounds(size: (f32, f32), hint: Option<Rect>) -> Rect {
    let card = action_card_bounds(size);
    let over = card.w * (CARD_GROW_LIMIT - 1.0) / 2.0;
    let plate = Rect {
        x: card.x - over,
        w: card.w + 2.0 * over,
        ..card
    };
    match hint {
        Some(hint) => plate.union(hint).grown(2.0),
        None => plate.grown(2.0),
    }
}

/// The `edit` control of the selection action card, in logical pixels.
pub fn action_card_edit_bounds(size: (f32, f32)) -> Rect {
    action_card_layout(size).edit
}

/// The `duplicate` control of the selection action card, in logical pixels.
pub fn action_card_duplicate_bounds(size: (f32, f32)) -> Rect {
    action_card_layout(size).duplicate
}

/// The `space` control of the selection action card, in logical pixels: equal gaps between the
/// closed shapes the selection holds.
pub fn action_card_space_bounds(size: (f32, f32)) -> Rect {
    action_card_layout(size).space
}

/// The `move to board` control of the selection action card, in logical pixels.
pub fn action_card_move_bounds(size: (f32, f32)) -> Rect {
    action_card_layout(size).move_
}

/// The `ai` control of the selection action card, in logical pixels: the conversation about what the
/// selection holds.
pub fn action_card_ai_bounds(size: (f32, f32)) -> Rect {
    action_card_layout(size).ai
}

/// The card's control under a point, in logical pixels, or `None` in a gap between controls. The
/// one list drawing, hit testing and the hint all walk, so a control cannot exist in one and not
/// in the others.
pub fn card_control_at(size: (f32, f32), x: f32, y: f32) -> Option<CardControl> {
    card_controls(action_card_layout(size))
        .into_iter()
        .find(|(_, rect)| rect.contains(x, y))
        .map(|(control, _)| control)
}

/// Byte offset of a character index in `text`.
fn char_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

/// The character offset nearest a point in a shaped layout, in the layout's own pixels relative to
/// its origin.
fn char_at_point(prepared: &PreparedText, text: &str, local_x: f32, local_y: f32) -> usize {
    let mut best = (0usize, f32::INFINITY);
    let mut byte = 0usize;
    let mut chars = 0usize;
    loop {
        let caret = caret_geometry(prepared, byte, 0);
        let cy = caret.top + caret.height * 0.5;
        let dx = local_x - caret.x;
        let dy = local_y - cy;
        let distance = dx * dx + dy * dy;
        if distance < best.1 {
            best = (chars, distance);
        }
        if byte >= text.len() {
            break;
        }
        let next = text[byte..].chars().next().unwrap();
        byte += next.len_utf8();
        chars += 1;
    }
    best.0
}

/// The visual spans of a selected byte range in a shaped layout, relative to the text's origin.
fn selection_spans(prepared: &PreparedText, text: &str, start: usize, end: usize) -> Vec<Rect> {
    let start = cursor_at_byte(text, start);
    let end = cursor_at_byte(text, end);
    let mut spans = Vec::new();
    for run in prepared.buffer.layout_runs() {
        // `run.highlight` compares the cursors' line with the run's and counts any other line as
        // selected (its start condition is `cursor_start.line != line_i`), so only the runs between the
        // two cursors' lines answer to it — as cosmic-text's own editor does before drawing highlights.
        // Walking every run painted each paragraph outside the selection whole.
        if run.line_i < start.line || run.line_i > end.line {
            continue;
        }
        for (x, w) in run.highlight(start, end) {
            if w > 0.0 {
                spans.push(Rect {
                    x,
                    y: run.line_top,
                    w,
                    h: run.line_height,
                });
            }
        }
    }
    spans
}

/// The paragraph line and byte offset within it that cosmic-text's cursors use for a whole-text
/// byte offset. Newlines separate paragraphs in the buffer, so the byte after a newline belongs to
/// the next line at offset zero.
fn cursor_at_byte(text: &str, byte: usize) -> Cursor {
    let mut line = 0;
    let mut offset = byte;
    for line_text in text.split('\n') {
        let len = line_text.len();
        if offset <= len {
            return Cursor::new(line, offset);
        }
        offset = offset.saturating_sub(len + 1);
        line += 1;
    }
    Cursor::new(line, offset)
}

/// Where the caret and its line box sit in a shaped line.
struct CaretGeometry {
    /// Left edge of the caret.
    x: f32,
    /// Top and height of the line box the caret spans, and its baseline.
    top: f32,
    height: f32,
    baseline: f32,
    /// Start and end of the preedit's underline, when there is a preedit.
    preedit: Option<(f32, f32)>,
}

/// Place the caret at a byte offset in the shaped text, and the preedit that starts there. The
/// offset is resolved to a paragraph and a byte within it before cosmic-text is asked for a
/// position: glyph offsets inside a `LayoutRun` are line-local, so comparing them with a whole-text
/// offset put every caret on the last line.
fn caret_geometry(prepared: &PreparedText, at: usize, preedit_len: usize) -> CaretGeometry {
    let mut geometry = CaretGeometry {
        x: prepared.line_w,
        top: prepared.line_top,
        height: prepared.line_height,
        baseline: prepared.baseline,
        preedit: None,
    };
    // The buffer's lines are the paragraphs the newlines split; `at` is a byte into the whole text.
    let mut line = 0;
    let mut index = at;
    while let Some(buffer_line) = prepared.buffer.lines.get(line) {
        let len = buffer_line.text().len();
        if index <= len {
            break;
        }
        index = index.saturating_sub(len + 1);
        line += 1;
    }
    let cursor = Cursor::new(line, index);
    let mut found = false;
    for run in prepared.buffer.layout_runs() {
        if run.line_i != line {
            continue;
        }
        // A wrapped paragraph has several runs; only the run that holds the cursor answers.
        let Some(x) = run.cursor_position(&cursor) else {
            continue;
        };
        geometry.x = x;
        geometry.top = run.line_top;
        geometry.height = run.line_height;
        geometry.baseline = run.line_y;
        found = true;
        if preedit_len > 0 {
            for glyph in run
                .glyphs
                .iter()
                .filter(|glyph| glyph.start >= index && glyph.start < index + preedit_len)
            {
                let (x0, x1) = (glyph.x, glyph.x + glyph.w);
                geometry.preedit = Some(match geometry.preedit {
                    Some((a, b)) => (a.min(x0), b.max(x1)),
                    None => (x0, x1),
                });
            }
        }
        break;
    }
    if !found && let Some(run) = prepared.buffer.layout_runs().last() {
        // A cursor past the last line still belongs at the end of the text.
        geometry.x = run.line_w;
        geometry.top = run.line_top;
        geometry.height = run.line_height;
        geometry.baseline = run.line_y;
    }
    geometry
}

/// A rounded rectangle with a fill and an optional hairline edge, in device pixels. The
/// corners are cubic approximations of a circle, so a radius of half the height is a real
/// capsule.
/// The face of a swatch block: the chip keeps its place and the capsule unfurls around it.
fn draw_swatch(
    pixmap: &mut PixmapMut,
    control: &Control,
    block: Rect,
    square: Rect,
    scale: f32,
    wash: Option<&'static str>,
    colour: Option<&str>,
) {
    let radius = if control.stretched {
        TOOLBAR_BLOCK / 2.0
    } else {
        TOOLBAR_RADIUS
    } * scale;
    if control.stretched {
        round_rect(
            pixmap,
            block,
            radius,
            parse_hex(TOOLBAR_BLOCK_FILL),
            Some((parse_hex(TOOLBAR_BLOCK_EDGE), TOOLBAR_HAIRLINE * scale)),
        );
    }
    draw_chip(pixmap, square, scale, colour, control.block.active, wash);
}

/// The wash a block's face takes under the pointer: the selection outranks the press, and the press the
/// hover. One rule, so a swatch and a block cannot answer a press differently.
fn face_wash(active: bool, hovered: bool, pressed: bool) -> Option<&'static str> {
    if active {
        None
    } else if pressed {
        Some(TOOLBAR_PRESS_FILL)
    } else if hovered {
        Some(TOOLBAR_HOVER_FILL)
    } else {
        None
    }
}

/// One colour chip: the square, the edge that marks it, and — for no fill — the slash that says so.
/// The rail's swatches and the strip's chips are this same face, which is why they cannot drift apart.
fn draw_chip(
    pixmap: &mut PixmapMut,
    square: Rect,
    scale: f32,
    colour: Option<&str>,
    active: bool,
    wash: Option<&'static str>,
) {
    if let Some(wash) = wash {
        round_rect(
            pixmap,
            square.grown(2.0 * scale),
            TOOLBAR_RADIUS * scale,
            parse_hex(wash),
            None,
        );
    }
    let ink = match colour {
        Some(colour) => parse_hex(colour),
        None => parse_hex(TOOLBAR_NO_FILL_FILL),
    };
    round_rect(
        pixmap,
        square,
        TOOLBAR_RADIUS * scale,
        ink,
        Some((
            parse_hex(if active {
                TOOLBAR_ACCENT
            } else {
                TOOLBAR_SWATCH_EDGE
            }),
            if active { 2.0 } else { TOOLBAR_HAIRLINE } * scale,
        )),
    );
    if colour.is_some() {
        return;
    }
    // A slash from corner to corner, inset so it stays inside the rounded corner.
    let inset = TOOLBAR_BLOCK * 0.24 * scale;
    let mut slash = PathBuilder::new();
    slash.move_to(square.x + inset, square.y + inset);
    slash.line_to(square.x + square.w - inset, square.y + square.h - inset);
    let Some(path) = slash.finish() else {
        return;
    };
    let c = parse_hex(TOOLBAR_FOREGROUND);
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
    paint.anti_alias = true;
    let stroke = SkStroke {
        // Heavier than a hairline: one device pixel of the label colour vanished into a swatch's own
        // wash, which is how the mark stopped reading as a mark.
        width: 1.5 * TOOLBAR_HAIRLINE.max(1.0) * scale,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    pixmap.stroke_path(
        &path,
        &paint,
        &stroke,
        tiny_skia::Transform::identity(),
        None,
    );
}

fn round_rect(
    pixmap: &mut PixmapMut,
    box_: Rect,
    radius: f32,
    fill: [u8; 4],
    edge: Option<([u8; 4], f32)>,
) {
    let Some(path) = rounded_rect_path(box_, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(fill[0], fill[1], fill[2], fill[3]);
    paint.anti_alias = true;
    pixmap.fill_path(
        &path,
        &paint,
        tiny_skia::FillRule::Winding,
        Transform::identity(),
        None,
    );
    if let Some((edge, width)) = edge {
        let mut paint = Paint::default();
        paint.set_color_rgba8(edge[0], edge[1], edge[2], edge[3]);
        paint.anti_alias = true;
        let stroke = SkStroke {
            width,
            line_cap: LineCap::Round,
            ..Default::default()
        };
        pixmap.stroke_path(
            &path,
            &paint,
            &stroke,
            tiny_skia::Transform::identity(),
            None,
        );
    }
}

/// Path of a rounded rectangle. tiny-skia has no rounded-rect helper, and quadratic corners
/// are visibly too flat at a capsule's radius, so the corners are cubic circle segments.
fn rounded_rect_path(box_: Rect, radius: f32) -> Option<tiny_skia::Path> {
    let Rect { x, y, w, h } = box_;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w / 2.0).min(h / 2.0);
    // Cubic control-point distance that approximates a quarter circle.
    let k = r * 0.552_285;
    let (right, bottom) = (x + w, y + h);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(right - r, y);
    pb.cubic_to(right - r + k, y, right, y + r - k, right, y + r);
    pb.line_to(right, bottom - r);
    pb.cubic_to(
        right,
        bottom - r + k,
        right - r + k,
        bottom,
        right - r,
        bottom,
    );
    pb.line_to(x + r, bottom);
    pb.cubic_to(x + r - k, bottom, x, bottom - r + k, x, bottom - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// The box an icon is drawn in. Without a badge it is the square inset by [`ICON_INSET`], as the
/// whole set was drawn before the keys had a face. With one, the icon gives the bottom-left corner
/// to the badge: it is a little smaller and sits at the square's top right, clear of the glyph.
fn icon_box(square: Rect, badged: bool, scale: f32) -> Rect {
    if badged {
        let side = BADGE_ICON_SIDE * scale;
        Rect {
            x: square.x + square.w - ICON_INSET * scale - side,
            y: square.y + BADGE_ICON_TOP * scale,
            w: side,
            h: side,
        }
    } else {
        square.grown(-ICON_INSET * scale)
    }
}

/// Where a key badge sits: the bottom-left inside of its square. `width` is the shaped width of the
/// glyph, in logical pixels, so the box is the text's own size rather than a guess from its length.
fn badge_box(square: Rect, scale: f32, width: f32) -> Rect {
    let height = BADGE_TEXT_SIZE * LINE_HEIGHT_SCALE * scale;
    Rect {
        x: square.x + BADGE_INSET * scale,
        y: square.y + square.h - BADGE_INSET * scale - height,
        w: width * scale,
        h: height,
    }
}

/// The eraser's outline and band, in the box an icon is drawn in: a block lying at about 30° up
/// from the horizontal, with the band across the end its sleeve grips. The four corners and the
/// band's two ends are returned so the drawing and the test that checks it read the same figure.
fn eraser_icon(box_: Rect) -> ([[f32; 2]; 4], [[f32; 2]; 2]) {
    let (cx, cy) = (box_.x + box_.w / 2.0, box_.y + box_.h / 2.0);
    // Half the block's length and half its thickness. The angle is 30°: enough slant to read as
    // an object lying on the block rather than as another square tool.
    let (a, b) = (box_.w * 0.46, box_.h * 0.20);
    let (sin, cos) = (0.5, 0.866_025_4);
    let along = [cos * a, -sin * a];
    let across = [sin * b, cos * b];
    let corners = [
        [cx + along[0] + across[0], cy + along[1] + across[1]],
        [cx + along[0] - across[0], cy + along[1] - across[1]],
        [cx - along[0] + across[0], cy - along[1] + across[1]],
        [cx - along[0] - across[0], cy - along[1] - across[1]],
    ];
    // The band is a third of the way along the block from its upper end, where a sleeve would
    // meet the rubber.
    let (band_x, band_y) = (cx + along[0] * 0.35, cy + along[1] * 0.35);
    let band = [
        [band_x + across[0], band_y + across[1]],
        [band_x - across[0], band_y - across[1]],
    ];
    (corners, band)
}

/// An icon, drawn inside the square of its block: geometry, in the block's foreground colour, in the
/// interface's own stroke language. The shape tools' icons call the code their shapes are drawn by,
/// from the same two points, so an icon cannot drift from what its tool draws. A badged block draws
/// its icon in the top-right of the square and leaves the bottom-left to its key.
fn draw_icon(
    pixmap: &mut PixmapMut,
    icon: Icon,
    square: Rect,
    scale: f32,
    color: &str,
    badged: bool,
) {
    let c = parse_hex(color);
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
    paint.anti_alias = true;
    let box_ = icon_box(square, badged, scale);
    if box_.w <= 0.0 || box_.h <= 0.0 {
        return;
    }
    let (x, y, w, h) = (box_.x, box_.y, box_.w, box_.h);
    let stroke = SkStroke {
        width: ICON_STROKE * scale,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    // A stroke or a shape is drawn in logical pixels by the code that draws the real one, so the
    // icon is the same drawing, only smaller. An icon is interface, not canvas: it takes the output's
    // scale and no view, so it stays the same size however the drawing is zoomed.
    let icon_screen = Screen {
        scale,
        view: View::default(),
    };
    let l = Rect {
        x: x / scale,
        y: y / scale,
        w: w / scale,
        h: h / scale,
    };
    if let Some(kind) = match icon {
        Icon::Circle => Some(ShapeKind::Circle),
        Icon::Rect => Some(ShapeKind::Rect),
        Icon::Diamond => Some(ShapeKind::Diamond),
        Icon::Line => Some(ShapeKind::Line),
        Icon::Arrow => Some(ShapeKind::Arrow),
        _ => None,
    } {
        // A line runs corner to corner; a closed shape fills the box it is given.
        let (from, to) = match kind {
            ShapeKind::Line | ShapeKind::Arrow => ([l.x, l.y + l.h], [l.x + l.w, l.y]),
            _ => ([l.x, l.y], [l.x + l.w, l.y + l.h]),
        };
        draw_shape(
            pixmap,
            &Shape {
                file: None,
                roundness: None,
                points: Vec::new(),
                kind,
                color: color.into(),
                width: ICON_STROKE,
                from,
                to,
                rotate: 0.0,
                id: 0,
                attach: [None, None],
                fill: None,
                exact: false,
            },
            icon_screen,
            Ink::Precise,
        );
        return;
    }
    if icon == Icon::Sparkle {
        // A four-point star: the shape every assistant in the platform's own furniture uses, drawn
        // with pinched points rather than a glyph so it cannot arrive as tofu.
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let reach = w.min(h) * 0.5;
        let pinch = reach * 0.28;
        let mut star = PathBuilder::new();
        star.move_to(cx, cy - reach);
        star.line_to(cx + pinch, cy - pinch);
        star.line_to(cx + reach, cy);
        star.line_to(cx + pinch, cy + pinch);
        star.line_to(cx, cy + reach);
        star.line_to(cx - pinch, cy + pinch);
        star.line_to(cx - reach, cy);
        star.line_to(cx - pinch, cy - pinch);
        star.close();
        if let Some(path) = star.finish() {
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        return;
    }
    if icon == Icon::More {
        // Three dots: the macOS way of saying "there is more here".
        for at in [0.3, 0.5, 0.7] {
            let mut dot = PathBuilder::new();
            dot.push_circle(x + w * at, y + h / 2.0, ICON_STROKE * 0.9 * scale);
            if let Some(path) = dot.finish() {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
        return;
    }
    if icon == Icon::Scrim {
        // A square, half of it solid: what the backdrop does, in one glyph.
        if let Some(square) = rounded_rect_path(box_, 2.0 * scale) {
            pixmap.stroke_path(
                &square,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                None,
            );
            let mut half = PathBuilder::new();
            half.move_to(x, y + h * 0.5);
            half.line_to(x + w, y + h * 0.5);
            if let Some(path) = half.finish() {
                pixmap.stroke_path(
                    &path,
                    &paint,
                    &stroke,
                    tiny_skia::Transform::identity(),
                    None,
                );
            }
            let mut solid = PathBuilder::new();
            solid.move_to(x + w * 0.25, y + h * 0.25);
            solid.line_to(x + w * 0.75, y + h * 0.25);
            solid.line_to(x + w * 0.75, y + h * 0.75);
            solid.line_to(x + w * 0.25, y + h * 0.75);
            solid.close();
            if let Some(path) = solid.finish() {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
        return;
    }
    if icon == Icon::Note {
        // A note: a rounded square with two lines of text on it. `fraction` is where the line sits
        // down the icon: naming it `y` would shadow the box's own top and draw at the pixmap's corner.
        for (fraction, width) in [(0.32, 0.64), (0.5, 0.48)] {
            let mut line = PathBuilder::new();
            line.move_to(x + w * 0.18, y + h * fraction);
            line.line_to(x + w * (0.18 + width), y + h * fraction);
            if let Some(path) = line.finish() {
                pixmap.stroke_path(
                    &path,
                    &paint,
                    &stroke,
                    tiny_skia::Transform::identity(),
                    None,
                );
            }
        }
        if let Some(square) = rounded_rect_path(box_, 3.0 * scale) {
            pixmap.stroke_path(
                &square,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                None,
            );
        }
        return;
    }
    if icon == Icon::Cross {
        // A cross: two lines through the middle of the box.
        for (from, to) in [((0.25, 0.25), (0.75, 0.75)), ((0.75, 0.25), (0.25, 0.75))] {
            let mut line = PathBuilder::new();
            line.move_to(x + w * from.0, y + h * from.1);
            line.line_to(x + w * to.0, y + h * to.1);
            if let Some(path) = line.finish() {
                pixmap.stroke_path(
                    &path,
                    &paint,
                    &stroke,
                    tiny_skia::Transform::identity(),
                    None,
                );
            }
        }
        return;
    }
    if icon == Icon::Pencil {
        // A pencil: a body running up the box and a filled tip at its foot.
        let mut body = PathBuilder::new();
        body.move_to(x + w * 0.3, y + h * 0.8);
        body.line_to(x + w * 0.75, y + h * 0.2);
        if let Some(path) = body.finish() {
            pixmap.stroke_path(
                &path,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                None,
            );
        }
        let mut tip = PathBuilder::new();
        tip.move_to(x + w * 0.3, y + h * 0.8);
        tip.line_to(x + w * 0.42, y + h * 0.78);
        tip.line_to(x + w * 0.32, y + h * 0.68);
        tip.close();
        if let Some(path) = tip.finish() {
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        return;
    }
    if icon == Icon::Hand {
        // A palm with three fingers and a thumb: a hand, drawn in the same stroke language as the
        // rest of the set.
        let mut hand = PathBuilder::new();
        for at in [0.28, 0.5, 0.72] {
            hand.move_to(x + w * at, y + h * 0.42);
            hand.line_to(x + w * at, y + h * 0.95);
        }
        hand.move_to(x + w * 0.06, y + h * 0.62);
        hand.line_to(x + w * 0.3, y + h * 0.5);
        hand.move_to(x + w * 0.28, y + h * 0.42);
        hand.line_to(x + w * 0.28, y + h * 0.2);
        hand.move_to(x + w * 0.5, y + h * 0.42);
        hand.line_to(x + w * 0.5, y + h * 0.1);
        hand.move_to(x + w * 0.72, y + h * 0.42);
        hand.line_to(x + w * 0.72, y + h * 0.22);
        hand.move_to(x + w * 0.28, y + h * 0.95);
        hand.line_to(x + w * 0.72, y + h * 0.95);
        if let Some(path) = hand.finish() {
            pixmap.stroke_path(
                &path,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                None,
            );
        }
        return;
    }
    if icon == Icon::Pen {
        draw_stroke(
            pixmap,
            &Stroke {
                color: color.into(),
                width: ICON_STROKE,
                points: vec![
                    [l.x + l.w * 0.05, l.y + l.h * 0.8],
                    [l.x + l.w * 0.35, l.y + l.h * 0.25],
                    [l.x + l.w * 0.65, l.y + l.h * 0.75],
                    [l.x + l.w * 0.95, l.y + l.h * 0.2],
                ],
                attach: [None, None],
            },
            icon_screen,
            Ink::Precise,
        );
        return;
    }
    let mut path = PathBuilder::new();
    let mut filled: Vec<tiny_skia::Path> = Vec::new();
    match icon {
        // Drawn and returned above, before a path is built.
        Icon::Sparkle => {}
        Icon::Bucket => {
            // A tilted pail with a drip: a filled interior is the one thing this tool changes.
            path.move_to(x + w * 0.22, y + h * 0.34);
            path.line_to(x + w * 0.78, y + h * 0.22);
            path.line_to(x + w * 0.86, y + h * 0.66);
            path.line_to(x + w * 0.4, y + h * 0.82);
            path.close();
            path.move_to(x + w * 0.32, y + h * 0.33);
            path.quad_to(x + w * 0.5, y + h * 0.02, x + w * 0.74, y + h * 0.25);
            if let Some(drop) = PathBuilder::from_circle(x + w * 0.14, y + h * 0.72, w * 0.08)
                .or_else(|| {
                    let mut pb = PathBuilder::new();
                    pb.push_circle(x + w * 0.14, y + h * 0.72, w * 0.08);
                    pb.finish()
                })
            {
                filled.push(drop);
            }
        }
        Icon::Eraser => {
            let (corners, band) = eraser_icon(box_);
            path.move_to(corners[0][0], corners[0][1]);
            for corner in &corners[1..] {
                path.line_to(corner[0], corner[1]);
            }
            path.close();
            path.move_to(band[0][0], band[0][1]);
            path.line_to(band[1][0], band[1][1]);
        }
        Icon::Undo | Icon::Redo => {
            let undo = icon == Icon::Undo;
            let cy = y + h * 0.4;
            let (tip, base, shaft, tail, far) = if undo {
                (
                    x + w * 0.1,
                    x + w * 0.3,
                    x + w * 0.62,
                    x + w * 0.55,
                    x + w * 0.96,
                )
            } else {
                (
                    x + w * 0.9,
                    x + w * 0.7,
                    x + w * 0.38,
                    x + w * 0.45,
                    x + w * 0.04,
                )
            };
            path.move_to(base, cy);
            path.line_to(shaft, cy);
            path.cubic_to(far, cy, far, y + h * 0.85, tail, y + h * 0.85);
            let mut head = PathBuilder::new();
            head.move_to(tip, cy);
            head.line_to(base, cy - h * 0.2);
            head.line_to(base, cy + h * 0.2);
            head.close();
            if let Some(head) = head.finish() {
                filled.push(head);
            }
        }
        Icon::Text => {
            path.move_to(x, y + h * 0.15);
            path.line_to(x + w, y + h * 0.15);
            path.move_to(x + w / 2.0, y + h * 0.15);
            path.line_to(x + w / 2.0, y + h);
        }
        Icon::Selection => {
            // The marquee's own look: a hairline frame with a grip at each corner.
            if let Some(frame) = rounded_rect_path(box_, 0.0) {
                let thin = SkStroke {
                    width: TOOLBAR_HAIRLINE * scale,
                    ..Default::default()
                };
                pixmap.stroke_path(
                    &frame,
                    &paint,
                    &thin,
                    tiny_skia::Transform::identity(),
                    None,
                );
            }
            for corner in [[x, y], [x + w, y], [x + w, y + h], [x, y + h]] {
                let mut dot = PathBuilder::new();
                dot.push_circle(corner[0], corner[1], ICON_STROKE * scale);
                if let Some(dot) = dot.finish() {
                    filled.push(dot);
                }
            }
        }
        // Both are drawn and returned before this match: see the blocks above.
        Icon::Cross | Icon::Pencil => {}
        Icon::Smaller => {
            path.move_to(x + w * 0.2, y + h / 2.0);
            path.line_to(x + w * 0.8, y + h / 2.0);
        }
        Icon::Larger => {
            path.move_to(x + w * 0.2, y + h / 2.0);
            path.line_to(x + w * 0.8, y + h / 2.0);
            path.move_to(x + w / 2.0, y + h * 0.2);
            path.line_to(x + w / 2.0, y + h * 0.8);
        }
        Icon::Lock => {
            // The body, and the shackle over it: the block's end state, not its first act.
            if let Some(body) = rounded_rect_path(
                Rect {
                    x: x + w * 0.12,
                    y: y + h * 0.45,
                    w: w * 0.76,
                    h: h * 0.55,
                },
                2.0 * scale,
            ) {
                path.push_path(&body);
            }
            let (arm, top, arc) = (w * 0.3, h * 0.3, h * 0.1);
            path.move_to(x + arm, y + h * 0.45);
            path.line_to(x + arm, y + top);
            path.cubic_to(x + arm, y + arc, x + w - arm, y + arc, x + w - arm, y + top);
            path.line_to(x + w - arm, y + h * 0.45);
        }
        Icon::Board => {
            // Two plates, one behind the other: a drawing that is not the screen it is shown on.
            for (dx, dy) in [(0.0, 0.3), (0.3, 0.0)] {
                if let Some(plate) = rounded_rect_path(
                    Rect {
                        x: x + w * dx * 0.6,
                        y: y + h * dy * 0.6,
                        w: w * 0.7,
                        h: h * 0.7,
                    },
                    2.0 * scale,
                ) {
                    path.push_path(&plate);
                }
            }
        }
        Icon::Round => {
            // A line that turns through a rounded elbow.
            path.move_to(x + w * 0.2, y + h * 0.82);
            path.line_to(x + w * 0.2, y + h * 0.52);
            path.quad_to(x + w * 0.2, y + h * 0.18, x + w * 0.54, y + h * 0.18);
            path.line_to(x + w * 0.82, y + h * 0.18);
        }
        Icon::Link => {
            // Two chain links, overlapping at the middle.
            for dx in [0.1, 0.4] {
                if let Some(link) = rounded_rect_path(
                    Rect {
                        x: x + w * dx,
                        y: y + h * 0.38,
                        w: w * 0.5,
                        h: h * 0.28,
                    },
                    h * 0.14,
                ) {
                    path.push_path(&link);
                }
            }
        }
        Icon::Clear => {
            if let Some(square) = rounded_rect_path(
                Rect {
                    x: x + w * 0.15,
                    y: y + h * 0.15,
                    w: w * 0.7,
                    h: h * 0.7,
                },
                2.0 * scale,
            ) {
                path.push_path(&square);
            }
        }
        Icon::Grid => {
            for at in [0.2, 0.5, 0.8] {
                path.move_to(x + w * at, y + h * 0.1);
                path.line_to(x + w * at, y + h * 0.9);
                path.move_to(x + w * 0.1, y + h * at);
                path.line_to(x + w * 0.9, y + h * at);
            }
        }
        Icon::Dots => {
            for dy in [0.25, 0.5, 0.75] {
                for dx in [0.25, 0.5, 0.75] {
                    let mut dot = PathBuilder::new();
                    dot.push_circle(x + w * dx, y + h * dy, ICON_STROKE * 0.7 * scale);
                    if let Some(dot) = dot.finish() {
                        filled.push(dot);
                    }
                }
            }
        }
        Icon::Find => {
            // A lens and a short handle: the ring is a stroked circle, the handle a line leaving it at
            // two o'clock. Both stay inside the icon box, so the badge keeps its corner.
            let mut lens = PathBuilder::new();
            lens.push_circle(x + w * 0.44, y + h * 0.44, w * 0.26);
            if let Some(lens) = lens.finish() {
                path.push_path(&lens);
            }
            path.move_to(x + w * 0.64, y + h * 0.64);
            path.line_to(x + w * 0.8, y + h * 0.8);
        }
        Icon::Plus => {
            path.move_to(x + w / 2.0, y + h * 0.2);
            path.line_to(x + w / 2.0, y + h * 0.8);
            path.move_to(x + w * 0.2, y + h / 2.0);
            path.line_to(x + w * 0.8, y + h / 2.0);
        }
        Icon::Shared => {
            // The same plate side by side with itself: one board on two screens.
            for dx in [0.0, 0.44] {
                if let Some(plate) = rounded_rect_path(
                    Rect {
                        x: x + w * dx,
                        y: y + h * 0.15,
                        w: w * 0.56,
                        h: h * 0.7,
                    },
                    2.0 * scale,
                ) {
                    path.push_path(&plate);
                }
            }
        }
        // Drawn by the branches above.
        Icon::Pen
        | Icon::More
        | Icon::Scrim
        | Icon::Note
        | Icon::Hand
        | Icon::Circle
        | Icon::Rect
        | Icon::Diamond
        | Icon::Line
        | Icon::Arrow => return,
    }
    if let Some(path) = path.finish() {
        pixmap.stroke_path(
            &path,
            &paint,
            &stroke,
            tiny_skia::Transform::identity(),
            None,
        );
    }
    for path in filled {
        pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// This crate's rectangle as the one tiny-skia takes, which rejects a negative or non-finite one.
fn sk_rect(r: Rect) -> Option<tiny_skia::Rect> {
    tiny_skia::Rect::from_xywh(r.x, r.y, r.w, r.h)
}

/// A shape, in device pixels: its outline stroked with its own pen width, and the head of an arrow
/// filled, because a stroked triangle would read as a hollow head rather than as an arrow.
/// Whether a mark is drawn as the geometry stores it or as a hand would have traced it. `Precise` is
/// everything the interface draws: a rail icon is the same figure as the tool it names, and a control
/// is not a mark on the drawing.
#[derive(Clone, Copy)]
enum Ink {
    Precise,
    /// The seed the mark's wander and bow are derived from — the element's own, never a copy's.
    Sketch(u64),
}

/// Emit canvas-space sketch commands through the view. This is the module boundary: `sketch` knows the
/// canvas, `Screen` owns the mapping, and nothing else converts.
fn sketch_path(segs: &[Seg], screen: Screen) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    for seg in segs {
        match *seg {
            Seg::Move(p) => {
                let p = screen.point(p);
                pb.move_to(p[0], p[1]);
            }
            Seg::Line(p) => {
                let p = screen.point(p);
                pb.line_to(p[0], p[1]);
            }
            Seg::Quad(c, p) => {
                let (c, p) = (screen.point(c), screen.point(p));
                pb.quad_to(c[0], c[1], p[0], p[1]);
            }
            Seg::Cubic(a, b, p) => {
                let (a, b, p) = (screen.point(a), screen.point(b), screen.point(p));
                pb.cubic_to(a[0], a[1], b[0], b[1], p[0], p[1]);
            }
        }
    }
    pb.finish()
}

/// The shape's body as hand-drawn commands, in canvas coordinates. An arrow adds the outline of its
/// head, which is traced over the head's fill.
///
/// Public so the tests can compare the trace two elements give their shared geometry; the renderer's
/// own drawing path reaches it through `Renderer`.
pub fn sketched_shape(s: &Shape, seed: u64) -> Vec<Seg> {
    let box_ = rect_of(s.from, s.to);
    let mut segs = match s.kind {
        ShapeKind::Circle => sketch::ellipse(
            [box_.x + box_.w / 2.0, box_.y + box_.h / 2.0],
            [box_.w / 2.0, box_.h / 2.0],
            s.width,
            seed,
        ),
        ShapeKind::Rect => match s.roundness {
            Some(kind) if kind >= 2 => {
                let radius = crate::canvas::rounded_rect_radius(box_, kind);
                sketch::outline(&sketch::rounded_rect_outline(box_, radius), s.width, seed)
            }
            _ => sketch::closed(
                &[
                    [box_.x, box_.y],
                    [box_.x + box_.w, box_.y],
                    [box_.x + box_.w, box_.y + box_.h],
                    [box_.x, box_.y + box_.h],
                ],
                s.width,
                seed,
            ),
        },
        ShapeKind::Diamond => {
            let (cx, cy) = (box_.x + box_.w / 2.0, box_.y + box_.h / 2.0);
            sketch::closed(
                &[
                    [cx, box_.y],
                    [box_.x + box_.w, cy],
                    [cx, box_.y + box_.h],
                    [box_.x, cy],
                ],
                s.width,
                seed,
            )
        }
        // An image is painted from its asset into the box; there is no outline to trace.
        ShapeKind::Image => Vec::new(),
        ShapeKind::Line | ShapeKind::Arrow => {
            let vertices = s.linear_vertices();
            let mut segs = if s.is_round() {
                sketch::rounded_line(&vertices, s.width, seed)
            } else {
                let mut segs = Vec::new();
                for pair in vertices.windows(2) {
                    // The seed comes from the segment's own endpoints, not its index: two elements
                    // that share a sub-segment then draw the identical wobble there and read as one
                    // line, while distinct segments still get distinct marks.
                    let segment_seed = sketch::segment_seed(pair[0], pair[1]);
                    segs.extend(sketch::line(pair[0], pair[1], s.width, segment_seed));
                }
                segs
            };
            if s.kind == ShapeKind::Arrow
                && let Some(head) = arrow_head(s)
            {
                segs.extend(sketch::closed(&head, s.width, seed ^ HEAD_SALT));
            }
            segs
        }
    };
    if segs.is_empty() {
        segs.push(Seg::Move(s.from));
    }
    if s.kind.is_closed() && s.turn_angle() != 0.0 {
        for seg in &mut segs {
            *seg = match *seg {
                Seg::Move(p) => Seg::Move(s.to_world(p)),
                Seg::Line(p) => Seg::Line(s.to_world(p)),
                Seg::Quad(c, p) => Seg::Quad(s.to_world(c), s.to_world(p)),
                Seg::Cubic(a, b, p) => Seg::Cubic(s.to_world(a), s.to_world(b), s.to_world(p)),
            };
        }
    }
    segs
}

/// The three corners of an arrow's head in canvas coordinates: the tip, then the two barbs. `None`
/// when the arrow is too short to have a direction.
fn arrow_head(s: &Shape) -> Option<[[f32; 2]; 3]> {
    let vertices = s.linear_vertices();
    if vertices.len() < 2 {
        return None;
    }
    let (from, to) = (vertices[vertices.len() - 2], vertices[vertices.len() - 1]);
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let len = (dx * dx + dy * dy).sqrt();
    if len <= f32::EPSILON {
        return None;
    }
    let (ux, uy) = (dx / len, dy / len);
    let (head, half) = (s.head_len(), s.head_half());
    let base = [s.to[0] - ux * head, s.to[1] - uy * head];
    let (px, py) = (-uy * half, ux * half);
    Some([
        s.to,
        [base[0] + px, base[1] + py],
        [base[0] - px, base[1] - py],
    ])
}

const HEAD_SALT: u64 = 0x9ddf_ea08_eb38_2d69;

fn draw_shape(pixmap: &mut PixmapMut, s: &Shape, screen: Screen, ink: Ink) {
    draw_shape_with(pixmap, s, screen, ink, None);
}

impl Renderer {
    /// Where the assets the document names live. The renderer only reads them; writing is the asset
    /// store's job at import.
    pub fn set_assets(&mut self, dir: PathBuf) {
        self.images.set_dir(dir);
    }

    /// One shape as a frame draws it: a picture from the asset cache, everything else from the
    /// sketch cache. Both the committed raster and a live gesture go through here, so a picture
    /// under the pointer is the same picture the release writes.
    fn draw_shape_live(
        &mut self,
        pixmap: &mut PixmapMut,
        s: &Shape,
        screen: Screen,
        sketch: &mut SketchCache,
    ) {
        if s.kind == ShapeKind::Image {
            self.draw_image(pixmap, s, screen);
        } else {
            draw_shape_cached(pixmap, s, screen, sketch);
        }
    }

    /// A picture in its box at `screen`. The pixels are asked for at exactly the box's device size,
    /// so this is one blit; a shape whose asset is gone (or was never written) is a placeholder
    /// rather than an empty rectangle, because an empty rectangle and a white picture look alike.
    fn draw_image(&mut self, pixmap: &mut PixmapMut, s: &Shape, screen: Screen) {
        let box_ = rect_of(s.from, s.to);
        if box_.w < 0.5 || box_.h < 0.5 {
            return;
        }
        let origin = screen.point([box_.x, box_.y]);
        let w_px = (box_.w * screen.scale).round().max(1.0) as u32;
        let h_px = (box_.h * screen.scale).round().max(1.0) as u32;
        let turn = s.turn_angle().to_degrees();
        let spin = if turn == 0.0 {
            Transform::identity()
        } else {
            Transform::from_rotate_at(turn, w_px as f32 / 2.0, h_px as f32 / 2.0)
        };
        let transform = Transform::from_translate(origin[0], origin[1]).pre_concat(spin);
        let source = s
            .file
            .as_deref()
            .and_then(|name| self.images.get(name, (w_px, h_px)));
        match source {
            Some(bitmap) => {
                let paint = PixmapPaint {
                    quality: tiny_skia::FilterQuality::Bilinear,
                    ..Default::default()
                };
                pixmap.draw_pixmap(0, 0, bitmap.as_ref(), &paint, transform, None);
            }
            None => self.draw_missing_image(pixmap, screen, box_, (w_px as f32, h_px as f32), spin),
        }
    }

    /// The dashed box and label of an image whose asset is not on disk. Drawn in device space from
    /// the box's own device size, so the dashes do not change length with the zoom.
    fn draw_missing_image(
        &mut self,
        pixmap: &mut PixmapMut,
        screen: Screen,
        box_: Rect,
        size: (f32, f32),
        spin: Transform,
    ) {
        let (w, h) = size;
        let c = parse_hex(MISSING_IMAGE_INK);
        let mut paint = Paint::default();
        paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
        paint.anti_alias = true;
        let stroke = SkStroke {
            width: (1.5 * screen.scale).max(1.0),
            line_cap: LineCap::Butt,
            ..Default::default()
        };
        let origin = screen.point([box_.x, box_.y]);
        let (dash, gap) = (6.0 * screen.scale, 4.0 * screen.scale);
        let mut pb = PathBuilder::new();
        let sides = [
            ([0.0, 0.0], [w, 0.0]),
            ([w, 0.0], [w, h]),
            ([w, h], [0.0, h]),
            ([0.0, h], [0.0, 0.0]),
        ];
        for (from, to) in sides {
            let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
            let len = (dx * dx + dy * dy).sqrt();
            if len <= f32::EPSILON {
                continue;
            }
            let (ux, uy) = (dx / len, dy / len);
            let mut at = 0.0;
            while at < len {
                let end = (at + dash).min(len);
                pb.move_to(from[0] + ux * at, from[1] + uy * at);
                pb.line_to(from[0] + ux * end, from[1] + uy * end);
                at = end + gap;
            }
        }
        let transform = Transform::from_translate(origin[0], origin[1]).pre_concat(spin);
        if let Some(path) = pb.finish() {
            pixmap.stroke_path(&path, &paint, &stroke, transform, None);
        }
        // The words are drawn unrotated and clipped to the box: they are a diagnostic, and a turned
        // label is harder to read than a straight one.
        let (tw, th) = self.measure_text(MISSING_IMAGE_LABEL, MISSING_IMAGE_TEXT, None);
        let item = TextItem {
            x: box_.x + box_.w / 2.0 - tw / 2.0,
            y: box_.y + box_.h / 2.0 - th / 2.0,
            color: MISSING_IMAGE_INK.to_string(),
            size: MISSING_IMAGE_TEXT,
            text: MISSING_IMAGE_LABEL.to_string(),
            link: None,
            container: None,
        };
        let clip = Rect {
            x: origin[0],
            y: origin[1],
            w,
            h,
        };
        self.draw_text_clipped(pixmap, &item, screen, None, None, Some(clip));
    }
}

/// The committed path: the same drawing, with the hand-drawn commands taken from the frame's
/// content-keyed cache instead of being generated again.
fn draw_shape_cached(pixmap: &mut PixmapMut, s: &Shape, screen: Screen, sketch: &mut SketchCache) {
    draw_shape_with(pixmap, s, screen, Ink::Sketch(s.seed()), Some(sketch));
}

fn draw_shape_with(
    pixmap: &mut PixmapMut,
    s: &Shape,
    screen: Screen,
    ink: Ink,
    sketch: Option<&mut SketchCache>,
) {
    if s.is_empty() {
        return;
    }
    // A figure keeps the geometry's own edges. The AI tool's map is drawn this way: it is read for the
    // structure the model answered with, and a hand trace over a diagram only makes it harder to read.
    let ink = if s.exact { Ink::Precise } else { ink };
    let c = parse_hex(&s.color);
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
    paint.anti_alias = true;
    let stroke = SkStroke {
        width: screen.len(s.width),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    // The fill follows the hand-drawn outline, not the machine path it was traced from: a fill laid on
    // the exact curve shows a crisp second outline, one that the wobbling border only floats over.
    let fill_path = if matches!(ink, Ink::Sketch(_)) {
        sketch_fill_path(s, screen)
    } else {
        closed_shape_path(s, screen)
    };
    if let Some(fill) = s.fill.as_deref()
        && let Some(path) = fill_path
    {
        let c = parse_hex(fill);
        let mut inside = Paint::default();
        inside.set_color_rgba8(c[0], c[1], c[2], c[3]);
        inside.anti_alias = true;
        pixmap.fill_path(
            &path,
            &inside,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    let Ink::Sketch(seed) = ink else {
        draw_exact_shape(pixmap, s, screen, &paint, &stroke);
        return;
    };
    if s.kind == ShapeKind::Arrow {
        // The head is filled with the exact triangle and then outlined by hand: filling the two
        // traced passes instead would fill six slivers rather than one head.
        fill_arrow_head(pixmap, s, screen, &paint);
    }
    let path = match sketch {
        Some(cache) => sketch_path(cache.shape(s, seed), screen),
        None => sketch_path(&sketched_shape(s, seed), screen),
    };
    let Some(path) = path else {
        return;
    };
    pixmap.stroke_path(
        &path,
        &paint,
        &stroke,
        tiny_skia::Transform::identity(),
        None,
    );
}

/// The head of an arrow, filled with the shape's colour. Shared by both inks: a filled head is a
/// filled head, and only its outline is traced.
fn fill_arrow_head(pixmap: &mut PixmapMut, s: &Shape, screen: Screen, paint: &Paint) {
    let Some(corners) = arrow_head(s) else {
        return;
    };
    let mut pb = PathBuilder::new();
    let tip = screen.point(corners[0]);
    pb.move_to(tip[0], tip[1]);
    for corner in &corners[1..] {
        let p = screen.point(*corner);
        pb.line_to(p[0], p[1]);
    }
    pb.close();
    if let Some(path) = pb.finish() {
        pixmap.fill_path(
            &path,
            paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// The closed path a sketched shape's colour fills: its own outline as the *first* hand-drawn trace
/// wanders it, in device pixels and turned with the shape. `None` for a line or arrow.
fn sketch_fill_path(s: &Shape, screen: Screen) -> Option<tiny_skia::Path> {
    let box_ = rect_of(s.from, s.to);
    if box_.w.abs() < 1.0 || box_.h.abs() < 1.0 {
        return None;
    }
    let canvas = match s.kind {
        ShapeKind::Circle => sketch::ellipse_fill(
            [box_.x + box_.w / 2.0, box_.y + box_.h / 2.0],
            [box_.w / 2.0, box_.h / 2.0],
            s.width,
            s.seed(),
        ),
        ShapeKind::Rect => match s.roundness {
            Some(kind) if kind >= 2 => {
                let radius = crate::canvas::rounded_rect_radius(box_, kind);
                sketch::outline_fill(
                    &sketch::rounded_rect_outline(box_, radius),
                    s.width,
                    s.seed(),
                )
            }
            _ => sketch::closed_fill(
                &[
                    [box_.x, box_.y],
                    [box_.x + box_.w, box_.y],
                    [box_.x + box_.w, box_.y + box_.h],
                    [box_.x, box_.y + box_.h],
                ],
                s.width,
                s.seed(),
            ),
        },
        ShapeKind::Diamond => {
            let (cx, cy) = (box_.x + box_.w / 2.0, box_.y + box_.h / 2.0);
            sketch::closed_fill(
                &[
                    [cx, box_.y],
                    [box_.x + box_.w, cy],
                    [cx, box_.y + box_.h],
                    [box_.x, cy],
                ],
                s.width,
                s.seed(),
            )
        }
        // A picture is not filled: its own pixels are the fill.
        ShapeKind::Image => return None,
        ShapeKind::Line | ShapeKind::Arrow => return None,
    };
    if canvas.len() < 3 {
        return None;
    }
    let mut pb = PathBuilder::new();
    let first = screen.point(canvas[0]);
    pb.move_to(first[0], first[1]);
    for point in &canvas[1..] {
        let point = screen.point(*point);
        pb.line_to(point[0], point[1]);
    }
    pb.close();
    let path = pb.finish()?;
    if s.turn_angle() == 0.0 {
        return Some(path);
    }
    let centre = screen.point(s.centre());
    path.transform(Transform::from_rotate_at(
        s.turn_angle().to_degrees(),
        centre[0],
        centre[1],
    ))
}

/// The exact closed path of a circle, rectangle or diamond, turned about its centre. `None` for a
/// line or arrow, and for a box too small to have an inside.
fn closed_shape_path(s: &Shape, screen: Screen) -> Option<tiny_skia::Path> {
    if !s.kind.is_closed() {
        return None;
    }
    let from = screen.point(s.from);
    let to = screen.point(s.to);
    let box_ = rect_of(from, to);
    let rect = sk_rect(box_)?;
    let mut pb = PathBuilder::new();
    match s.kind {
        ShapeKind::Circle => pb.push_oval(rect),
        ShapeKind::Rect => match s.roundness {
            // The fill must reach the same rounded corners the outline is traced around, so it is the
            // exact rounded rectangle, built at the same radius and then turned with the path.
            Some(kind) if kind >= 2 => {
                let canvas = rect_of(s.from, s.to);
                let radius = screen.len(crate::canvas::rounded_rect_radius(canvas, kind));
                push_rounded_rect_path(&mut pb, box_, radius);
            }
            _ => pb.push_rect(rect),
        },
        _ => {
            let (cx, cy) = (box_.x + box_.w / 2.0, box_.y + box_.h / 2.0);
            pb.move_to(cx, box_.y);
            pb.line_to(box_.x + box_.w, cy);
            pb.line_to(cx, box_.y + box_.h);
            pb.line_to(box_.x, cy);
            pb.close();
        }
    }
    let path = pb.finish()?;
    if s.turn_angle() != 0.0 {
        let centre = screen.point(s.centre());
        path.transform(Transform::from_rotate_at(
            s.turn_angle().to_degrees(),
            centre[0],
            centre[1],
        ))
    } else {
        Some(path)
    }
}

/// A rounded rectangle as four cubic quarter arcs (the `KAPPA` approximation of a circle), in device
/// pixels. The radius is clamped to half the short side so a small box cannot invert its corners.
fn push_rounded_rect_path(pb: &mut PathBuilder, box_: Rect, radius: f32) {
    const KAPPA: f32 = 0.552_284_8;
    let (x, y, w, h) = (box_.x, box_.y, box_.w, box_.h);
    let r = radius.max(0.0).min(w.min(h) / 2.0);
    let k = KAPPA * r;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
}

/// The exact outline of a shape: today's geometry, unchanged, for the rail's icons and for anything
/// that has to be a figure rather than a mark.
fn draw_exact_shape(
    pixmap: &mut PixmapMut,
    s: &Shape,
    screen: Screen,
    paint: &Paint,
    stroke: &SkStroke,
) {
    match s.kind {
        // An image's pixels are its body; the exact path draws nothing over them.
        ShapeKind::Image => {}
        ShapeKind::Circle | ShapeKind::Rect | ShapeKind::Diamond => {
            if let Some(path) = closed_shape_path(s, screen) {
                pixmap.stroke_path(&path, paint, stroke, tiny_skia::Transform::identity(), None);
            }
        }
        ShapeKind::Line | ShapeKind::Arrow => {
            let vertices = s.linear_vertices();
            if vertices.len() >= 2 {
                let mut pb = PathBuilder::new();
                let first = screen.point(vertices[0]);
                pb.move_to(first[0], first[1]);
                for point in &vertices[1..] {
                    let point = screen.point(*point);
                    pb.line_to(point[0], point[1]);
                }
                if let Some(path) = pb.finish() {
                    pixmap.stroke_path(
                        &path,
                        paint,
                        stroke,
                        tiny_skia::Transform::identity(),
                        None,
                    );
                }
            }
            if s.kind == ShapeKind::Arrow {
                fill_arrow_head(pixmap, s, screen, paint);
            }
        }
    }
}

fn draw_stroke(pixmap: &mut PixmapMut, s: &Stroke, screen: Screen, ink: Ink) {
    draw_stroke_with(pixmap, s, screen, ink, None);
}

/// The committed path: the same drawing, with the hand-drawn commands taken from the frame's
/// content-keyed cache instead of being generated again.
fn draw_stroke_cached(
    pixmap: &mut PixmapMut,
    s: &Stroke,
    screen: Screen,
    sketch: &mut SketchCache,
) {
    draw_stroke_with(pixmap, s, screen, Ink::Sketch(s.seed()), Some(sketch));
}

fn draw_stroke_with(
    pixmap: &mut PixmapMut,
    s: &Stroke,
    screen: Screen,
    ink: Ink,
    sketch: Option<&mut SketchCache>,
) {
    let c = parse_hex(&s.color);
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], c[3]);
    paint.anti_alias = true;
    let width = screen.len(s.width);
    let transform = Transform::identity();
    let stroke = SkStroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };

    match s.points.as_slice() {
        [] => {}
        [only] => {
            // A dot has no direction to wander, so it stays a disc of the pen's own width.
            let mut pb = PathBuilder::new();
            let p = screen.point(*only);
            pb.push_circle(p[0], p[1], width / 2.0);
            if let Some(path) = pb.finish() {
                pixmap.fill_path(&path, &paint, tiny_skia::FillRule::Winding, transform, None);
            }
        }
        points => {
            let path = match ink {
                Ink::Precise => smoothed_path(points, screen),
                Ink::Sketch(seed) => match sketch {
                    Some(cache) => sketch_path(cache.stroke(points, s.width, seed), screen),
                    None => sketch_path(&sketch::stroke(points, s.width, seed), screen),
                },
            };
            let Some(path) = path else {
                return;
            };
            pixmap.stroke_path(&path, &paint, &stroke, transform, None);
        }
    }
}

/// The path a stroke is drawn along: a quadratic curve through the midpoint of every
/// pair of consecutive samples, with the interior samples as control points, so a slow
/// drag does not render as a chain of straight segments. The stored samples are never
/// modified. Two samples are a straight line; the caller draws a single sample as a dot.
pub fn smoothed_path(points: &[[f32; 2]], screen: Screen) -> Option<tiny_skia::Path> {
    let (first, rest) = points.split_first()?;
    let (fx, fy) = {
        let p = screen.point(*first);
        (p[0], p[1])
    };
    let mut pb = PathBuilder::new();
    pb.move_to(fx, fy);
    for w in rest.windows(2) {
        let a = screen.point(w[0]);
        let mid = screen.point([(w[0][0] + w[1][0]) / 2.0, (w[0][1] + w[1][1]) / 2.0]);
        pb.quad_to(a[0], a[1], mid[0], mid[1]);
    }
    if let Some(last) = rest.last() {
        let p = screen.point(*last);
        pb.line_to(p[0], p[1]);
    }
    pb.finish()
}

/// `at` is in device pixels and `scale` is the output's, so the marker keeps its size at any zoom.
fn draw_eraser_marker(pixmap: &mut PixmapMut, at: [f32; 2], scale: f32) {
    let mut pb = PathBuilder::new();
    pb.push_circle(at[0], at[1], ERASER_MARKER_RADIUS * scale);
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    paint.set_color_rgba8(255, 255, 255, 220);
    let stroke = SkStroke {
        width: 2.0 * scale,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    pixmap.stroke_path(
        &path,
        &paint,
        &stroke,
        tiny_skia::Transform::identity(),
        None,
    );
}

/// Blend `Color` (alpha included) into a premultiplied buffer using src-over.
#[allow(clippy::too_many_arguments)]
fn blend(
    pixmap: &mut PixmapMut,
    clip_w: u32,
    clip_h: u32,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    c: Color,
) {
    let a = c.a() as f32 / 255.0;
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    for py in y..y + h as i32 {
        for px in x..x + w as i32 {
            if px < 0 || py < 0 || px >= clip_w as i32 || py >= clip_h as i32 {
                continue;
            }
            let idx = (py * clip_w as i32 + px) as usize;
            let dst = pixmap.pixels_mut()[idx];
            let out_a = (c.a() as f32 + dst.alpha() as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            // A source channel contributes s * a in premultiplied space; clamp to alpha to keep the invariant.
            let ch = |s: u8, d: u8| {
                (s as f32 * a + d as f32 * inv)
                    .round()
                    .clamp(0.0, out_a as f32) as u8
            };
            let out = PremultipliedColorU8::from_rgba(
                ch(c.r(), dst.red()),
                ch(c.g(), dst.green()),
                ch(c.b(), dst.blue()),
                out_a,
            )
            .unwrap();
            pixmap.pixels_mut()[idx] = out;
        }
    }
}

/// Fill a solid rectangle (cursor, underline).
fn fill(pixmap: &mut PixmapMut, x: f32, y: f32, w: f32, h: f32, color: Color) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut pb = PathBuilder::new();
    pb.push_rect(rect);
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r(), color.g(), color.b(), color.a());
    pixmap.fill_path(
        &path,
        &paint,
        tiny_skia::FillRule::Winding,
        Transform::identity(),
        None,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{Note, View};

    const EDGES: [ToolbarPosition; 4] = [
        ToolbarPosition::Left,
        ToolbarPosition::Right,
        ToolbarPosition::Top,
        ToolbarPosition::Bottom,
    ];

    /// A block's painted rectangle on an output, from the layout the frame draws.
    fn block_rect(
        position: ToolbarPosition,
        surface: (f32, f32),
        pill: &ToolbarPill,
        control: &Control,
    ) -> Rect {
        position.place(
            position.origin(surface, pill.column),
            RailRect {
                along: control.along,
                across: control.across,
                along_extent: control.along_extent,
                across_extent: control.across_extent,
            },
        )
    }

    fn on_screen(rect: Rect, surface: (f32, f32), what: &str) {
        assert!(
            rect.x >= -TOOLBAR_HAIRLINE
                && rect.y >= -TOOLBAR_HAIRLINE
                && rect.x + rect.w <= surface.0 + TOOLBAR_HAIRLINE
                && rect.y + rect.h <= surface.1 + TOOLBAR_HAIRLINE,
            "{what} is off screen: {rect:?} on {surface:?}"
        );
    }

    /// Every edge lays the rail out as a real column or row: the blocks keep their upright squares,
    /// a stretched capsule grows toward the interior, the origin is inside the output, the first
    /// block sits on the edge it is docked to, and every block answers a press at its centre.
    #[test]
    fn the_rail_docks_to_every_edge() {
        let surface = (900.0, 1000.0);
        let rail = rail_for_legend();
        for position in EDGES {
            let mut renderer = Renderer::new();
            let pill = renderer.toolbar_pill(&rail, surface, position);
            let origin = position.origin(surface, pill.column);
            assert!(
                origin.0 >= 0.0
                    && origin.0 <= surface.0
                    && origin.1 >= 0.0
                    && origin.1 <= surface.1,
                "{position:?} put the rail's origin off screen: {origin:?}"
            );
            on_screen(
                toolbar_bounds_at(position, &rail, surface.0, surface.1),
                surface,
                "the rail's damage box",
            );
            let blocks: Vec<&Control> = pill
                .controls
                .iter()
                .filter(|control| control.block.column == 0)
                .collect();
            assert!(blocks.len() > 4, "the rail has no blocks on {position:?}");
            for control in &blocks {
                let rect = block_rect(position, surface, &pill, control);
                on_screen(rect, surface, "a rail block");
                let action = control.block.action.expect("a rail block is an action");
                assert_eq!(
                    renderer.toolbar_hit_at(
                        position,
                        &rail,
                        surface.0,
                        surface.1,
                        rect.x + rect.w / 2.0,
                        rect.y + rect.h / 2.0
                    ),
                    Some(action),
                    "{position:?}: no hit on {action:?} at its own centre"
                );
            }
            // The rail is a line of squares along its edge. A side rail advances down a column and
            // a top or bottom rail along a row; neither rotates a block.
            let (first, second) = (blocks[0], blocks[1]);
            let (a, b) = (
                block_rect(position, surface, &pill, first),
                block_rect(position, surface, &pill, second),
            );
            assert!(
                (a.w - TOOLBAR_BLOCK).abs() < f32::EPSILON
                    && (a.h - TOOLBAR_BLOCK).abs() < f32::EPSILON,
                "{position:?}: a block was rotated out of its square: {a:?}"
            );
            if position.horizontal() {
                assert!((a.y - b.y).abs() < f32::EPSILON, "a row stepped vertically");
                assert!(b.x > a.x, "a top or bottom rail does not advance sideways");
            } else {
                assert!(
                    (a.x - b.x).abs() < f32::EPSILON,
                    "a column stepped sideways"
                );
                assert!(b.y > a.y, "a side rail does not advance down");
            }
            // A stretched capsule grows toward the interior and keeps its text upright: across the
            // rail on a side, along it on a top or bottom edge. It is laid out from the same square,
            // so the block itself never rotates.
            let hovered = Toolbar {
                hover: Some(ToolbarAction::Tool(Tool::Pen)),
                grow: 1.0,
                ..rail_for_legend()
            };
            let hovered_pill = renderer.toolbar_pill(&hovered, surface, position);
            let pen = hovered_pill
                .controls
                .iter()
                .find(|control| control.block.action == Some(ToolbarAction::Tool(Tool::Pen)))
                .expect("the pen block");
            assert!(
                pen.stretched,
                "{position:?}: the hovered pen did not stretch"
            );
            if position.horizontal() {
                assert!(pen.along_extent > TOOLBAR_BLOCK);
                assert_eq!(pen.across_extent, TOOLBAR_BLOCK);
            } else {
                assert!(pen.across_extent > TOOLBAR_BLOCK);
                assert_eq!(pen.along_extent, TOOLBAR_BLOCK);
            }
            // The first block is on the edge the rail is docked to.
            let centre = (a.x + a.w / 2.0, a.y + a.h / 2.0);
            let near = |edge: f32| edge < 100.0;
            match position {
                ToolbarPosition::Left => assert!(centre.0 < 100.0, "left rail at {centre:?}"),
                ToolbarPosition::Right => {
                    assert!(centre.0 > surface.0 - 100.0, "right rail at {centre:?}")
                }
                ToolbarPosition::Top => assert!(near(centre.1), "top rail at {centre:?}"),
                ToolbarPosition::Bottom => {
                    assert!(centre.1 > surface.1 - 100.0, "bottom rail at {centre:?}")
                }
            }
        }
    }

    /// A panel opens toward the interior on every edge: its rows sit between the rail and the middle
    /// of the output, each row answers a press, and the plate and damage box stay on screen.
    #[test]
    fn every_edge_opens_its_panel_toward_the_interior() {
        let surface = (900.0, 1000.0);
        for position in EDGES {
            let rail = Toolbar {
                more: true,
                ..rail_for_legend()
            };
            let mut renderer = Renderer::new();
            let pill = renderer.toolbar_pill(&rail, surface, position);
            let origin = position.origin(surface, pill.column);
            if position == ToolbarPosition::Left {
                for control in pill
                    .controls
                    .iter()
                    .filter(|control| control.block.column > 0)
                {
                    eprintln!(
                        "DBG {:?} across {} width {} label {:?}",
                        control.block.action,
                        control.across,
                        control.across_extent,
                        control.block.label
                    );
                }
            }
            let card = position.place(
                origin,
                pill.panel
                    .expect("an open drawer has one card behind its rows"),
            );
            on_screen(card, surface, "the drawer's card");
            for control in pill
                .controls
                .iter()
                .filter(|control| control.block.column > 0)
            {
                let row = block_rect(position, surface, &pill, control);
                assert!(
                    row.x >= card.x - 0.01
                        && row.y >= card.y - 0.01
                        && row.x + row.w <= card.x + card.w + 0.01
                        && row.y + row.h <= card.y + card.h + 0.01,
                    "{position:?}: a panel control hangs outside its card"
                );
            }
            // The card sits clear of the rail's own plate, so it reads as a separate panel.
            let gap = TOOLBAR_PANEL_X;
            match position {
                ToolbarPosition::Left => {
                    assert!(
                        card.x >= origin.0 + gap - 0.01,
                        "{position:?}: the card {card:?} overlaps origin {origin:?} gap {gap}"
                    )
                }
                ToolbarPosition::Right => {
                    assert!(
                        card.x + card.w <= origin.0 - gap + 0.01,
                        "{position:?}: the card overlaps"
                    )
                }
                ToolbarPosition::Top => {
                    assert!(
                        card.y >= origin.1 + gap - 0.01,
                        "{position:?}: the card overlaps"
                    )
                }
                ToolbarPosition::Bottom => {
                    assert!(
                        card.y + card.h <= origin.1 - gap + 0.01,
                        "{position:?}: the card overlaps"
                    )
                }
            }
            let (corridor, owner) = pill.corridor.expect("an open drawer has a corridor");
            assert_eq!(owner, ToolbarAction::More);
            on_screen(
                position.place(origin, corridor),
                surface,
                "the drawer's corridor",
            );
            on_screen(
                toolbar_bounds_at(position, &rail, surface.0, surface.1),
                surface,
                "the open drawer's damage box",
            );
            let row = pill
                .controls
                .iter()
                .find(|control| control.block.action == Some(ToolbarAction::Scrim))
                .expect("the drawer's backdrop row");
            let row_rect = block_rect(position, surface, &pill, row);
            on_screen(row_rect, surface, "a drawer row");
            match position {
                ToolbarPosition::Left => {
                    assert!(
                        row_rect.x >= origin.0 + TOOLBAR_BLOCK,
                        "the drawer opened left"
                    )
                }
                ToolbarPosition::Right => assert!(
                    row_rect.x + row_rect.w <= origin.0 - TOOLBAR_BLOCK,
                    "the drawer opened right"
                ),
                ToolbarPosition::Top => assert!(
                    row_rect.y >= origin.1 + TOOLBAR_BLOCK,
                    "the drawer opened up"
                ),
                ToolbarPosition::Bottom => assert!(
                    row_rect.y + row_rect.h <= origin.1 - TOOLBAR_BLOCK,
                    "the drawer opened down"
                ),
            }
            assert_eq!(
                renderer.toolbar_hit_at(
                    position,
                    &rail,
                    surface.0,
                    surface.1,
                    row_rect.x + row_rect.w / 2.0,
                    row_rect.y + row_rect.h / 2.0
                ),
                Some(ToolbarAction::Scrim),
                "{position:?}: the drawer's row does not answer its own press"
            );
            // The whole drawer fits on a normal output whichever edge it opens from, and each of
            // its rows answers at its own centre.
            for action in DRAWER {
                let row = pill
                    .controls
                    .iter()
                    .find(|control| control.block.action == Some(action))
                    .unwrap_or_else(|| panic!("{position:?}: the drawer lost {action:?}"));
                let rect = block_rect(position, surface, &pill, row);
                on_screen(rect, surface, "a drawer row");
                assert_eq!(
                    renderer.toolbar_hit_at(
                        position,
                        &rail,
                        surface.0,
                        surface.1,
                        rect.x + rect.w / 2.0,
                        rect.y + rect.h / 2.0
                    ),
                    Some(action),
                    "{position:?}: {action:?} does not answer its own press"
                );
            }
            // An open menu must not swallow the rail's way out: `Esc` keeps its own press even when
            // the drawer hangs over the blocks beside it.
            let lock = pill
                .controls
                .iter()
                .find(|control| control.block.action == Some(ToolbarAction::Lock))
                .expect("the lock block");
            let rect = block_rect(position, surface, &pill, lock);
            assert_eq!(
                renderer.toolbar_hit_at(
                    position,
                    &rail,
                    surface.0,
                    surface.1,
                    rect.x + rect.w / 2.0,
                    rect.y + rect.h / 2.0
                ),
                Some(ToolbarAction::Lock),
                "{position:?}: the open drawer shadowed the lock block"
            );
            // The boards list is a panel too and follows the same edge.
            let panels = [(
                Toolbar {
                    boards_open: true,
                    boards: vec![crate::canvas::BoardRow {
                        name: "laptop".into(),
                        current: true,
                    }],
                    ..rail_for_legend()
                },
                ToolbarAction::Board(0),
            )];
            for (panel_rail, action) in panels {
                let pill = renderer.toolbar_pill(&panel_rail, surface, position);
                let row = pill
                    .controls
                    .iter()
                    .find(|control| control.block.action == Some(action))
                    .unwrap_or_else(|| panic!("{position:?}: no row for {action:?}"));
                let rect = block_rect(position, surface, &pill, row);
                on_screen(rect, surface, "a panel row");
                assert_eq!(
                    renderer.toolbar_hit_at(
                        position,
                        &panel_rail,
                        surface.0,
                        surface.1,
                        rect.x + rect.w / 2.0,
                        rect.y + rect.h / 2.0
                    ),
                    Some(action),
                    "{position:?}: {action:?} does not answer its own press"
                );
            }
        }
    }

    /// Who is in the drawer is one list, and both of the rules that close it are built from that list.
    #[test]
    fn the_drawer_and_its_closing_rules_name_the_same_controls() {
        let rail = crate::render::tests::rail_for_legend();
        let blocks = drawer_blocks(&rail, &[]);
        assert_eq!(
            blocks.len(),
            DRAWER.len(),
            "a control in the drawer has no block, or the other way round"
        );
        for block in &blocks {
            let action = block.action.expect("a drawer control is an action");
            assert!(DRAWER.contains(&action), "{action:?} is not in DRAWER");
        }
        // Picking one of them closes the drawer; picking anything else leaves the rule out of it.
        for action in DRAWER {
            assert!(picks_from_panel(action));
        }
        assert!(!picks_from_panel(ToolbarAction::More));
        assert!(!picks_from_panel(ToolbarAction::Tool(Tool::Pen)));
        // And it stays open once opened, like the boards list: the pointer leaving is not a pick.
        assert!(panel_stays_open(
            Some(ToolbarAction::More),
            Some(ToolbarAction::More)
        ));
        assert!(panel_stays_open(Some(DRAWER[0]), Some(ToolbarAction::More)));
        assert!(panel_stays_open(None, Some(ToolbarAction::More)));
        assert!(panel_stays_open(
            Some(ToolbarAction::Tool(Tool::Pen)),
            Some(ToolbarAction::More)
        ));
        assert!(panel_stays_open(
            Some(ToolbarAction::Color(0)),
            Some(ToolbarAction::More)
        ));
    }

    /// Every list opened from the rail stays until it is dismissed; the pointer leaving it is not a
    /// dismissal. The drawer is the same kind as the boards list.
    #[test]
    fn the_boards_list_stays_open_when_the_pointer_leaves() {
        for hover in [
            None,
            Some(ToolbarAction::Tool(Tool::Hand)),
            Some(ToolbarAction::Lock),
            Some(ToolbarAction::Board(0)),
        ] {
            assert!(
                panel_stays_open(hover, Some(ToolbarAction::Boards)),
                "the boards list closed with {hover:?} under the pointer"
            );
            assert!(
                panel_stays_open(hover, Some(ToolbarAction::More)),
                "the drawer closed with {hover:?} under the pointer"
            );
        }
    }

    /// The opening moves the drawn rows only: the layout and the hits are the settled panel, at every
    /// frame of it, so a click during the 140 ms lands where the row will be.
    #[test]
    fn a_panel_opening_does_not_move_its_layout() {
        let rail = |opening: f32| Toolbar {
            boards_open: true,
            panel_grow: opening,
            boards: vec![crate::canvas::BoardRow {
                name: "office".into(),
                current: true,
            }],
            ..crate::render::tests::rail_for_legend()
        };
        // A fresh renderer per end of the transition: the layout cache is keyed by `same_layout`, which
        // deliberately ignores the opening, so one renderer would serve the first answer to both.
        let layout = |opening: f32| {
            let mut renderer = Renderer::new();
            let pill = renderer.toolbar_pill(
                &rail(opening),
                (900.0, 1000.0),
                crate::config::ToolbarPosition::Left,
            );
            pill.controls
                .iter()
                .map(|control| (control.block.action, control.along, control.across_extent))
                .collect::<Vec<_>>()
        };
        assert_eq!(layout(0.0), layout(1.0), "the opening moved the controls");
        // And the press lands on the same control at both ends of it.
        let mut renderer = Renderer::new();
        for (x, y) in [(20.0, 400.0), (50.0, 400.0), (50.0, 300.0)] {
            assert_eq!(
                renderer.toolbar_hit(&rail(0.0), 900.0, 1000.0, x, y),
                renderer.toolbar_hit(&rail(1.0), 900.0, 1000.0, x, y),
                "the hit at ({x},{y}) changed while the panel opened"
            );
        }
    }

    /// A hovered control with no label must not stretch: there would be nothing under the wider capsule,
    /// and the wider hit box would reach into the panel's column.
    #[test]
    fn a_hovered_readout_does_not_stretch() {
        let rail = Toolbar {
            hover: Some(ToolbarAction::Size),
            ..crate::render::tests::rail_for_legend()
        };
        let mut renderer = Renderer::new();
        let pill =
            renderer.toolbar_pill(&rail, (900.0, 1000.0), crate::config::ToolbarPosition::Left);
        let readout = pill
            .controls
            .iter()
            .find(|control| matches!(control.block.mark, Mark::Value(_)))
            .expect("the rail has no width readout");
        assert_eq!(
            readout.across_extent, TOOLBAR_BLOCK,
            "the readout stretched"
        );
        assert!(!readout.stretched);
    }

    /// A press outside an open panel dismisses it, and a press on the panel's block or one of its rows is
    /// the panel's own business: the board list is opened by a click, so it must close on the next one
    /// elsewhere rather than outlive it.
    #[test]
    fn a_press_outside_the_panel_dismisses_it() {
        let boards = Some(ToolbarAction::Boards);
        assert!(press_dismisses_panel(
            Some(ToolbarAction::Tool(Tool::Pen)),
            boards
        ));
        assert!(press_dismisses_panel(Some(ToolbarAction::Lock), boards));
        assert!(press_dismisses_panel(Some(ToolbarAction::Size), boards));
        assert!(
            press_dismisses_panel(Some(ToolbarAction::More), boards),
            "another list's block was not a press outside this one"
        );
        assert!(!press_dismisses_panel(Some(ToolbarAction::Boards), boards));
        assert!(!press_dismisses_panel(
            Some(ToolbarAction::Board(0)),
            boards
        ));
        assert!(!press_dismisses_panel(
            Some(ToolbarAction::NewBoard),
            boards
        ));
        assert!(
            !press_dismisses_panel(None, boards),
            "a press on the canvas"
        );
        assert!(!press_dismisses_panel(
            Some(ToolbarAction::Tool(Tool::Pen)),
            None
        ));
    }

    /// An open list's walkway stops at the rail's blocks: with the width list open over the boards block's
    /// row, the block answers for itself rather than for the readout that owns the list.
    #[test]
    fn an_open_list_does_not_shadow_the_rail_beside_it() {
        let rail = Toolbar {
            size_open: true,
            rename: None,
            delete_confirm: None,
            ..crate::render::tests::rail_for_legend()
        };
        let (w, h) = (900.0, 1000.0);
        let mut renderer = Renderer::new();
        let position = crate::config::ToolbarPosition::Left;
        let pill = renderer.toolbar_pill(&rail, (w, h), position);
        let boards = pill
            .controls
            .iter()
            .find(|control| control.block.action == Some(ToolbarAction::Boards))
            .expect("the boards block is not on the rail");
        let (ox, oy) = position.origin((w, h), pill.column);
        for x in [4.0, 12.0, 20.0, 28.0] {
            assert_eq!(
                renderer.toolbar_hit(&rail, w, h, ox + x, oy + boards.along + 5.0),
                Some(ToolbarAction::Boards),
                "the width list answered for the boards block at x={x}"
            );
        }
        // The walkway is the gap beside the rail's blocks, over the whole height the list spans: without it
        // the pointer would cross a dead zone on its way from the readout into a row.
        let row_y = |action: ToolbarAction| {
            pill.controls
                .iter()
                .find(|control| control.block.action == Some(action))
                .map(|control| control.along)
                .unwrap_or_else(|| panic!("{action:?} is not on the rail"))
        };
        for y in [row_y(ToolbarAction::Size), boards.along] {
            for x in [TOOLBAR_BLOCK + 1.0, TOOLBAR_DRAWER_X - 1.0] {
                assert_eq!(
                    renderer.toolbar_hit(&rail, w, h, ox + x, oy + y + 5.0),
                    Some(ToolbarAction::Size),
                    "the walkway at x={x}, y={y} is not the list's"
                );
            }
        }
        // And the panel's column is its rows.
        for (step, action) in [
            (ToolbarAction::SizeStep(-1.0), ToolbarAction::SizeStep(-1.0)),
            (ToolbarAction::SizeStep(1.0), ToolbarAction::SizeStep(1.0)),
        ] {
            assert_eq!(
                renderer.toolbar_hit(
                    &rail,
                    w,
                    h,
                    ox + TOOLBAR_DRAWER_X + TOOLBAR_GAP + TOOLBAR_PAD + 6.0,
                    oy + row_y(step) + 5.0
                ),
                Some(action),
                "the panel's column at {step:?} is not its row"
            );
        }
    }

    /// The width list is the second panel no hover state closes; the drawer is the only one left that
    /// leaves with the pointer.
    #[test]
    fn the_width_list_stays_open_when_the_pointer_leaves() {
        for hover in [
            None,
            Some(ToolbarAction::Tool(Tool::Pen)),
            Some(ToolbarAction::Boards),
        ] {
            assert!(
                panel_stays_open(hover, Some(ToolbarAction::Size)),
                "the width list closed with {hover:?} under the pointer"
            );
        }
        assert!(panel_stays_open(None, Some(ToolbarAction::More)));
    }

    /// A width step is a command you may want to repeat: it applies without putting its list away. Every
    /// other pick still closes the panel it came from.
    #[test]
    fn a_width_step_keeps_its_list_open() {
        assert!(!closes_panel_on_pick(ToolbarAction::SizeStep(-1.0)));
        assert!(!closes_panel_on_pick(ToolbarAction::SizeStep(1.0)));
        assert!(closes_panel_on_pick(ToolbarAction::Board(0)));
        assert!(
            !closes_panel_on_pick(ToolbarAction::NewBoard),
            "the foot row names a board in the list, so the list must stay up while it is typed"
        );
        assert!(!closes_panel_on_pick(ToolbarAction::Scrim));
        assert!(!closes_panel_on_pick(ToolbarAction::Backdrop(
            Backdrop::Grid
        )));
        assert!(!closes_panel_on_pick(ToolbarAction::Tool(Tool::Pen)));
    }

    /// The backdrop modes are distinct paintings: nothing, a 24-point grid, a 24-point dot matrix,
    /// and the dim scrim.
    #[test]
    fn every_backdrop_mode_paints_what_it_says() {
        let paint = |mode, view| {
            let mut pixmap = Pixmap::new(120, 120).unwrap();
            paint_backdrop(&mut pixmap.as_mut(), mode, 1.0, view);
            pixmap
        };
        let alpha =
            |pm: &Pixmap, x: usize, y: usize| pm.data()[(y * pm.width() as usize + x) * 4 + 3];
        let origin = View::default();

        assert_eq!(alpha(&paint(Backdrop::Transparent, origin), 24, 24), 0);
        assert_eq!(alpha(&paint(Backdrop::Black, origin), 24, 24), 230);
        // The paper under a pattern is the dim scrim: a mark lifts it, and the space between marks is
        // the same 90% black `dim` paints.
        assert!(
            alpha(&paint(Backdrop::Grid, origin), 24, 50) > 230,
            "no grid line"
        );
        assert_eq!(
            alpha(&paint(Backdrop::Grid, origin), 40, 50),
            230,
            "the paper between the lines is not the scrim"
        );
        assert!(
            alpha(&paint(Backdrop::Dots, origin), 12, 12) > 230,
            "no dot at the first cell"
        );
        assert_eq!(
            alpha(&paint(Backdrop::Dots, origin), 24, 24),
            230,
            "the paper at a cell corner is not the scrim"
        );

        // The pattern is canvas paper: a pan moves it and a zoom changes the cell.
        let panned = View {
            zoom: 1.0,
            offset: [10.0, 0.0],
        };
        assert!(
            alpha(&paint(Backdrop::Grid, panned), 10, 50) > 0,
            "the grid did not follow the pan"
        );
        assert!(
            alpha(&paint(Backdrop::Dots, panned), 22, 12) > 0,
            "the dots did not follow the pan"
        );
        let zoomed = View {
            zoom: 2.0,
            offset: [0.0, 0.0],
        };
        assert!(
            alpha(&paint(Backdrop::Grid, zoomed), 48, 50) > 0,
            "the grid did not follow the zoom"
        );
        assert_eq!(
            alpha(&paint(Backdrop::Grid, zoomed), 24, 50),
            230,
            "the grid cell did not double with the zoom"
        );

        assert_eq!(Backdrop::Black.next(), Backdrop::Transparent);
        assert_eq!(Backdrop::Transparent.next(), Backdrop::Grid);
        assert_eq!(Backdrop::Grid.next(), Backdrop::Dots);
        assert_eq!(Backdrop::Dots.next(), Backdrop::Black);
    }

    /// A snapped end reports its target for the accent outline and its world point for the solid
    /// anchor, and both are inside the box the frame has to damage.
    #[test]
    fn a_snap_marks_its_target_and_its_endpoint() {
        let target = Shape {
            file: None,
            roundness: None,
            points: Vec::new(),
            kind: ShapeKind::Rect,
            color: "#ffffff".into(),
            width: 3.0,
            from: [50.0, 20.0],
            to: [150.0, 120.0],
            rotate: 0.0,
            id: 7,
            attach: [None, None],
            fill: None,
            exact: false,
        };
        let mut ann = Board::default();
        ann.add_shape(target.clone());
        let overlay = Overlay {
            shape: Some(Shape {
                file: None,
                roundness: None,
                points: Vec::new(),
                kind: ShapeKind::Line,
                color: "#ffffff".into(),
                width: 2.0,
                from: [50.0, 70.0],
                to: [250.0, 70.0],
                rotate: 0.0,
                id: 0,
                attach: [
                    Some(crate::canvas::Attachment {
                        shape: 7,
                        at: [-1.0, 0.0],
                    }),
                    None,
                ],
                fill: None,
                exact: false,
            }),
            ..Default::default()
        };
        assert_eq!(snap_target_ids(&overlay), vec![7]);
        assert_eq!(snap_anchor_points(&overlay), vec![[50.0, 70.0]]);
        let bounds = snap_hint_bounds(&ann, &overlay).expect("no snap bounds");
        assert!(bounds.contains(50.0, 20.0) && bounds.contains(150.0, 120.0));
        assert!(bounds.contains(50.0, 70.0));

        // The target's outline is repainted in the accent, and the end carries a solid dot.
        let mut buf = vec![0u8; 400 * 200 * 4];
        Renderer::new().render(
            &mut buf,
            400,
            200,
            1.0,
            View::default(),
            &ann,
            &overlay,
            None,
        );
        let pixel = |x: u32, y: u32| {
            let i = ((y * 400 + x) * 4) as usize;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        assert!(
            pixel(50, 20)[2] > pixel(50, 20)[0],
            "target is not accented"
        );
        assert!(pixel(50, 70)[3] > 0, "the anchor dot is not painted");
    }

    /// A live connector is overlay content: its box has to be part of the damage the frame reports,
    /// or the connector's old stroke stays behind while the shape is dragged.
    #[test]
    fn a_live_connector_joins_the_transient_damage() {
        let connector = Shape {
            file: None,
            roundness: None,
            points: Vec::new(),
            kind: ShapeKind::Line,
            color: "#ffffff".into(),
            width: 3.0,
            from: [10.0, 20.0],
            to: [400.0, 200.0],
            rotate: 0.0,
            id: 0,
            attach: [
                Some(crate::canvas::Attachment {
                    shape: 1,
                    at: [1.0, 0.0],
                }),
                None,
            ],
            fill: None,
            exact: false,
        };
        let overlay = Overlay {
            connectors: vec![LiveConnector::Shape(ItemId::Shape(0), connector.clone())],
            ..Default::default()
        };
        let bounds = transient_bounds(&overlay).expect("a live connector has no box");
        assert!(bounds.contains(10.0, 20.0) && bounds.contains(400.0, 200.0));
        assert!(bounds.w >= connector.from[0].abs() && bounds.h > 0.0);
    }

    /// The four backdrop options are one horizontal row level with the `backdrop` row, and each is
    /// the action that sets its mode.
    #[test]
    fn the_backdrop_options_share_the_rows_height_to_its_right() {
        let mut renderer = Renderer::new();
        let rail = Toolbar {
            more: true,
            ..crate::render::tests::rail_for_legend()
        };
        let position = crate::config::ToolbarPosition::Left;
        let pill = renderer.toolbar_pill(&rail, (900.0, 1000.0), position);
        let row = pill
            .controls
            .iter()
            .find(|control| control.block.action == Some(ToolbarAction::Scrim))
            .expect("the backdrop row");
        let options: Vec<_> = pill
            .controls
            .iter()
            .filter(|control| matches!(control.block.action, Some(ToolbarAction::Backdrop(_))))
            .collect();
        assert_eq!(options.len(), Backdrop::ALL.len());
        for (index, control) in options.iter().enumerate() {
            assert_eq!(control.along, row.along, "an option left the backdrop row");
            assert_eq!(control.block.column, 2 + index as u8);
            assert_eq!(
                control.block.action,
                Some(ToolbarAction::Backdrop(Backdrop::ALL[index]))
            );
        }
        let (ox, oy) = position.origin((900.0, 1000.0), pill.column);
        for (index, mode) in Backdrop::ALL.iter().enumerate() {
            let x = ox + (2.0 + index as f32) * TOOLBAR_DRAWER_X + TOOLBAR_BLOCK / 2.0;
            let y = oy + row.along + TOOLBAR_BLOCK / 2.0;
            assert_eq!(
                renderer.toolbar_hit(&rail, 900.0, 1000.0, x, y),
                Some(ToolbarAction::Backdrop(*mode)),
                "the {mode:?} option has no hit target"
            );
        }
    }

    /// The panel hangs off the block that opens it and never shares that block's band, and its plate is the
    /// box the layout computed with its rows: what is painted and what is hit are one geometry.
    #[test]
    fn the_panel_clears_the_block_that_opens_it() {
        let mut renderer = Renderer::new();
        let rail = |more: bool| Toolbar {
            more,
            ..crate::render::tests::rail_for_legend()
        };
        let position = crate::config::ToolbarPosition::Left;
        let pill = |renderer: &mut Renderer, more: bool| {
            renderer.toolbar_pill(&rail(more), (900.0, 1000.0), position)
        };
        let closed = pill(&mut renderer, false);
        let open = pill(&mut renderer, true);
        assert!(closed.corridor.is_none(), "a shut drawer has no panel");
        let row_y = |pill: &ToolbarPill, action: Option<ToolbarAction>| {
            pill.controls
                .iter()
                .find(|c| c.block.action == action)
                .map(|c| c.along)
        };
        let more = row_y(&open, Some(ToolbarAction::More)).expect("the more block");
        let rows: Vec<f32> = open
            .controls
            .iter()
            .filter(|c| c.block.column == 1)
            .map(|c| c.along)
            .collect();
        assert_eq!(rows.len(), drawer_blocks(&rail(true), &[]).len());
        // One row is level with the block's own row, so the block and its list are one control and the
        // corridor the block's hit box builds leads into a row rather than into an empty strip.
        assert!(
            rows.iter().any(|y| *y <= more && more < *y + TOOLBAR_BLOCK),
            "no row shares the more block's band: {rows:?} against {more}"
        );
        // The plate holds its rows, and both are inside the column and the reserve the rail declares.
        let panel = open.corridor.expect("an open drawer has a panel").0;
        for y in &rows {
            assert!(*y >= panel.along && *y + TOOLBAR_BLOCK <= panel.along + panel.along_extent);
        }
        assert!(panel.across >= 0.0 && panel.across + panel.across_extent <= TOOLBAR_RESERVE);
        assert!(
            panel.along >= 0.0 && panel.along + panel.along_extent <= open.column,
            "the panel's plate left the rail's column"
        );
        // A row states its name and key without the pointer on it: an icon-only row would have to be
        // probed one at a time to be read. The backdrop row is the exception: its four mode buttons
        // beside it are the readable state, so it shrinks to its square.
        for control in open
            .controls
            .iter()
            .filter(|c| c.block.column == 1 && c.block.action != Some(ToolbarAction::Scrim))
        {
            assert!(
                control.across_extent > TOOLBAR_BLOCK,
                "{:?} is icon-only at rest",
                control.block.label
            );
        }
        // And the block that opened the panel takes no state mark for it: the accent means the item that is
        // on in the list it belongs to, and this block is not armed.
        let blocks = toolbar_blocks(&rail(true), 1000.0);
        let more_block = blocks
            .iter()
            .find(|b| b.action == Some(ToolbarAction::More))
            .expect("the more block");
        assert!(!more_block.active, "the more block is accented while open");
        // On the rail, the accent still means the armed tool and a colour in hand, and nothing else: this
        // block and the panel are not lists of things that can be "on".
        for block in blocks.iter().filter(|b| b.active && b.column == 0) {
            assert!(
                matches!(
                    block.action,
                    Some(ToolbarAction::Tool(_))
                        | Some(ToolbarAction::Color(_))
                        | Some(ToolbarAction::FillColor(_))
                ),
                "{:?} is accented on the rail",
                block.action
            );
        }
        // In the panel the accent marks the backdrop option that is on. The four options sit to the
        // right of the backdrop row, at that row's height.
        let option_active = |mode: Backdrop| {
            open.controls
                .iter()
                .find(|control| control.block.action == Some(ToolbarAction::Backdrop(mode)))
                .map(|control| control.block.active)
        };
        for mode in Backdrop::ALL {
            assert_eq!(
                option_active(mode),
                Some(mode == rail(true).backdrop),
                "the {mode:?} option does not show whether it is on"
            );
        }
        // And the rail's own blocks do not move when the panel opens.
        assert_eq!(
            row_y(&closed, Some(ToolbarAction::More)),
            row_y(&open, Some(ToolbarAction::More)),
            "the more block moved"
        );
        assert_eq!(
            row_y(&closed, Some(ToolbarAction::Lock)),
            row_y(&open, Some(ToolbarAction::Lock)),
            "the rail moved"
        );
    }

    /// The panel is a window over an unbounded list: it shows the rows the rail can hold, keeps one
    /// row for `new board`, and leaves the rest reachable by scrolling.
    #[test]
    fn the_boards_panel_windows_a_long_list() {
        let toolbar = Toolbar {
            boards_open: true,
            board_scroll: 3,
            boards: (0..20)
                .map(|i| crate::canvas::BoardRow {
                    name: format!("board {i}"),
                    current: i == 3,
                })
                .collect(),
            ..crate::render::tests::rail_for_legend()
        };
        let rows = board_rows(&toolbar, 6);
        assert_eq!(
            rows.len(),
            6,
            "five board rows and the row that creates one"
        );
        assert_eq!(rows[0].action, Some(ToolbarAction::Board(3)));
        assert_eq!(rows[4].action, Some(ToolbarAction::Board(7)));
        assert_eq!(
            rows.last().and_then(|row| row.action),
            Some(ToolbarAction::NewBoard),
            "the row that creates a board is the last one, so it is the row level with the block"
        );
        assert!(rows[0].active, "the board on screen is marked");
    }

    /// The last window starts at the last full page, not past the end of the list.
    #[test]
    fn the_boards_panel_stops_at_a_full_last_page() {
        let toolbar = Toolbar {
            boards_open: true,
            board_scroll: 999,
            boards: (0..10)
                .map(|i| crate::canvas::BoardRow {
                    name: format!("board {i}"),
                    current: false,
                })
                .collect(),
            ..crate::render::tests::rail_for_legend()
        };
        let rows = board_rows(&toolbar, 5);
        assert_eq!(rows[0].action, Some(ToolbarAction::Board(6)));
        assert_eq!(rows[3].action, Some(ToolbarAction::Board(9)));
    }

    /// A board's row shows its two buttons only while the pointer is on the row or on one of them: the
    /// row makes room for them, and its own hit stops where they begin.
    #[test]
    fn every_board_row_reveals_its_buttons_under_the_pointer() {
        let boards = vec![
            crate::canvas::BoardRow {
                name: "laptop".into(),
                current: true,
            },
            crate::canvas::BoardRow {
                name: "monitor".into(),
                current: false,
            },
        ];
        let rail = |hover: Option<ToolbarAction>| Toolbar {
            boards_open: true,
            boards: boards.clone(),
            hover,
            ..crate::render::tests::rail_for_legend()
        };
        // The row's box and its screen origin, from the layout the frame draws.
        let row = |toolbar: &Toolbar| {
            let mut renderer = Renderer::new();
            let position = crate::config::ToolbarPosition::Left;
            let pill = renderer.toolbar_pill(toolbar, (900.0, 1000.0), position);
            let control = pill
                .controls
                .iter()
                .find(|control| control.block.action == Some(ToolbarAction::Board(0)))
                .expect("no row for the first board")
                .clone();
            let (ox, oy) = position.origin((900.0, 1000.0), pill.column);
            (
                ox + control.across,
                oy + control.along,
                control.across_extent,
            )
        };
        let hit = |toolbar: &Toolbar, x: f32, y: f32| {
            let mut renderer = Renderer::new();
            renderer.toolbar_hit(toolbar, 900.0, 1000.0, x, y)
        };
        // Away from the row: nothing to press beside the name.
        let away = rail(None);
        let (x, y, w) = row(&away);
        assert_eq!(hit(&away, x + 8.0, y + 8.0), Some(ToolbarAction::Board(0)));
        assert_eq!(hit(&away, x + w + 8.0, y + 8.0), None);
        // On the row: the two buttons at its right end, and the name's own box stops before them.
        let on = rail(Some(ToolbarAction::Board(0)));
        let (x, y, w) = row(&on);
        assert_eq!(
            hit(&on, x + w - 2.0 * TOOLBAR_BLOCK + 8.0, y + 8.0),
            Some(ToolbarAction::AskDeleteBoard(0))
        );
        assert_eq!(
            hit(&on, x + w - TOOLBAR_BLOCK + 8.0, y + 8.0),
            Some(ToolbarAction::RenameBoard(0))
        );
        assert_eq!(
            hit(&on, x + w - 2.5 * TOOLBAR_BLOCK, y + 8.0),
            Some(ToolbarAction::Board(0)),
            "the name's box did not stop before the buttons"
        );
        // On a button: both stay up, or the row would flicker as the pointer reached for them.
        let held = rail(Some(ToolbarAction::AskDeleteBoard(0)));
        let (x, y, w) = row(&held);
        assert_eq!(
            hit(&held, x + w - TOOLBAR_BLOCK + 8.0, y + 8.0),
            Some(ToolbarAction::RenameBoard(0)),
            "the buttons went away as the pointer reached one"
        );
        assert!(board_actions(&held, 0).is_some());
        assert!(board_actions(&rail(None), 0).is_none());

        // Once the X is pressed the row asks in place: its two slots become `no` and `yes`, and
        // they answer even with the pointer nowhere near the row.
        let asking = Toolbar {
            delete_confirm: Some("laptop".into()),
            ..rail(None)
        };
        let (x, y, w) = row(&asking);
        assert_eq!(
            hit(&asking, x + w - 2.0 * TOOLBAR_BLOCK + 8.0, y + 8.0),
            Some(ToolbarAction::CancelDeleteBoard)
        );
        assert_eq!(
            hit(&asking, x + w - TOOLBAR_BLOCK + 8.0, y + 8.0),
            Some(ToolbarAction::DeleteBoard(0))
        );
        assert!(board_actions(&asking, 0).is_some());
    }

    /// A document's last board has nothing to delete: its row shows the rename alone.
    #[test]
    fn the_delete_button_is_absent_on_the_only_board() {
        let toolbar = Toolbar {
            boards_open: true,
            boards: vec![crate::canvas::BoardRow {
                name: "laptop".into(),
                current: true,
            }],
            hover: Some(ToolbarAction::Board(0)),
            ..crate::render::tests::rail_for_legend()
        };
        assert_eq!(board_actions(&toolbar, 0), Some((false, true)));
    }

    /// The question replaces the name in the row itself, with the two button slots now meaning
    /// `no` and `yes`.
    #[test]
    fn a_delete_question_uses_the_board_row_itself() {
        let boards = vec![crate::canvas::BoardRow {
            name: "laptop".into(),
            current: true,
        }];
        let toolbar = Toolbar {
            boards_open: true,
            boards,
            delete_confirm: Some("laptop".into()),
            ..crate::render::tests::rail_for_legend()
        };
        let rows = board_rows(&toolbar, 8);
        assert_eq!(rows[0].label, "delete laptop?");
        assert_eq!(rows[0].action, Some(ToolbarAction::Board(0)));
        assert_eq!(board_actions(&toolbar, 0), Some((true, true)));
        // The cached layout must see the question: the confirmation changes the row's label and
        // reserved button slots even when the pointer did not move.
        let plain = Toolbar {
            delete_confirm: None,
            ..toolbar.clone()
        };
        assert!(!same_layout(&toolbar, &plain));
    }

    /// Delete is a pick that closes the list; the rename is the one row press that leaves it open,
    /// because the row it edits is in the list.
    #[test]
    fn a_rename_press_keeps_its_list_and_a_delete_press_closes_it() {
        assert!(picks_from_panel(ToolbarAction::DeleteBoard(0)));
        assert!(picks_from_panel(ToolbarAction::RenameBoard(0)));
        assert!(picks_from_panel(ToolbarAction::AskDeleteBoard(0)));
        assert!(picks_from_panel(ToolbarAction::CancelDeleteBoard));
        assert!(closes_panel_on_pick(ToolbarAction::DeleteBoard(0)));
        assert!(!closes_panel_on_pick(ToolbarAction::RenameBoard(0)));
        assert!(
            !closes_panel_on_pick(ToolbarAction::AskDeleteBoard(0)),
            "asking must leave the row in place"
        );
        assert!(!closes_panel_on_pick(ToolbarAction::CancelDeleteBoard));
        assert!(panel_stays_open(
            Some(ToolbarAction::RenameBoard(0)),
            Some(ToolbarAction::Boards)
        ));
    }

    /// The row being edited draws the buffer, not the name it started from.
    #[test]
    fn the_edited_row_draws_the_buffer_instead_of_its_name() {
        let mut toolbar = Toolbar {
            boards_open: true,
            boards: vec![crate::canvas::BoardRow {
                name: "laptop".into(),
                current: true,
            }],
            ..crate::render::tests::rail_for_legend()
        };
        let row = board_rows(&toolbar, 8)
            .into_iter()
            .find(|row| row.action == Some(ToolbarAction::Board(0)))
            .expect("no row for the first board");
        assert_eq!(row_label(&toolbar, &row), "laptop");
        toolbar.rename = Some(crate::canvas::BoardEdit {
            index: 0,
            new: false,
            grow: 1.0,
            text: "left".into(),
            cursor: 4,
            preedit: String::new(),
            caret: true,
        });
        assert_eq!(row_label(&toolbar, &row), "left");
    }

    /// The block whose list is open keeps its square: the list says what it is, so a caption growing
    /// from the block would push against the list's own rows.
    #[test]
    fn the_block_that_opened_a_panel_does_not_stretch() {
        let width = |boards_open: bool| {
            let toolbar = Toolbar {
                boards_open,
                boards: vec![crate::canvas::BoardRow {
                    name: "laptop".into(),
                    current: true,
                }],
                hover: Some(ToolbarAction::Boards),
                ..crate::render::tests::rail_for_legend()
            };
            let mut renderer = Renderer::new();
            let pill = renderer.toolbar_pill(
                &toolbar,
                (900.0, 1000.0),
                crate::config::ToolbarPosition::Left,
            );
            pill.controls
                .iter()
                .find(|control| control.block.action == Some(ToolbarAction::Boards))
                .expect("no block for the boards list")
                .across_extent
        };
        assert_eq!(width(true), TOOLBAR_BLOCK, "the open block grew a caption");
        assert!(
            width(false) > TOOLBAR_BLOCK,
            "the block under the pointer did not say what it does"
        );
    }

    /// The row an edit is in is measured from what is typed, and a document's only board makes room
    /// for its rename alone: the capsule and the name's clip follow the text, not the name it started
    /// from.
    #[test]
    fn a_row_being_edited_is_measured_from_its_buffer() {
        let row = |text: Option<&str>, boards: usize| {
            let mut toolbar = Toolbar {
                boards_open: true,
                boards: (0..boards)
                    .map(|i| crate::canvas::BoardRow {
                        name: format!("Board {i}"),
                        current: i == 0,
                    })
                    .collect(),
                hover: Some(ToolbarAction::Board(0)),
                ..crate::render::tests::rail_for_legend()
            };
            toolbar.rename = text.map(|text| crate::canvas::BoardEdit {
                index: 0,
                new: false,
                text: text.into(),
                cursor: text.chars().count(),
                preedit: String::new(),
                caret: true,
                grow: 1.0,
            });
            let mut renderer = Renderer::new();
            let pill = renderer.toolbar_pill(
                &toolbar,
                (900.0, 1000.0),
                crate::config::ToolbarPosition::Left,
            );
            pill.controls
                .iter()
                .find(|control| control.block.action == Some(ToolbarAction::Board(0)))
                .expect("no row for the first board")
                .across_extent
        };
        let short = row(Some("Board 1"), 2);
        let long = row(Some("a much longer name"), 2);
        assert!(
            long > short,
            "the row was measured from the name it started from"
        );
        // One board, one button: no empty slot where a delete would be.
        assert_eq!(
            row(None, 2) - row(None, 1),
            TOOLBAR_BLOCK,
            "the last board's row kept room for a button it does not show"
        );
    }

    /// A different list of boards is a different rail: reusing the previous layout would draw the panel
    /// with the rows of a board that is no longer there, and make those rows unclickable.
    #[test]
    fn a_changed_board_list_is_a_different_layout() {
        let rail = |name: &str, open: bool| Toolbar {
            boards_open: open,
            boards: vec![crate::canvas::BoardRow {
                name: name.into(),
                current: true,
            }],
            ..crate::render::tests::rail_for_legend()
        };
        assert!(same_layout(&rail("office", true), &rail("office", true)));
        assert!(
            !same_layout(&rail("office", true), &rail("desk", true)),
            "a renamed list reused the layout"
        );
        assert!(
            !same_layout(&rail("office", true), &rail("office", false)),
            "a shut panel reused the open one's layout"
        );
        let scrolled = Toolbar {
            board_scroll: 1,
            ..rail("office", true)
        };
        assert!(
            !same_layout(&rail("office", true), &scrolled),
            "a scrolled board window reused the previous rows"
        );
    }

    /// The rail is as tall as the controls that fit: the palette, the tools and the size group fill from the
    /// top while there is room, the foot always stays, and what does not fit is a row of the drawer.
    #[test]
    fn a_short_output_folds_its_tools_into_the_drawer() {
        let rail = crate::render::tests::rail_for_legend();
        let (tall, nothing_folded) = fitted_blocks(&rail, 1000.0);
        assert!(
            nothing_folded.is_empty(),
            "a tall output folded {} blocks",
            nothing_folded.len()
        );
        let (short, folded) = fitted_blocks(&rail, 500.0);
        assert!(!folded.is_empty(), "a 500 pt output folded nothing");
        assert!(
            column_of(&short) < column_of(&tall),
            "the rail did not get shorter"
        );
        // The foot is the way in and the way out, so it never folds.
        for action in [
            ToolbarAction::Boards,
            ToolbarAction::More,
            ToolbarAction::Lock,
        ] {
            assert!(
                short.iter().any(|block| block.action == Some(action)),
                "{action:?} left the rail"
            );
        }
        // A folded block is an ordinary block in the second column, so it is one of the drawer's rows.
        let drawer = drawer_blocks(
            &Toolbar {
                more: true,
                ..rail.clone()
            },
            &folded,
        );
        assert_eq!(drawer.len(), DRAWER.len() + folded.len());
        for block in &folded {
            assert!(
                drawer.iter().any(|row| row.action == block.action),
                "{:?} folded and is in no row",
                block.action
            );
        }
        assert!(
            drawer.iter().all(|row| row.column == 1),
            "a folded block was drawn on the rail"
        );
    }

    /// A row of names states the name and nothing else: a glyph repeated beside every board is an icon the
    /// reader has to identify before they can read the list, and it was covering the first glyphs of the
    /// name besides. The row that creates a board keeps its plus, which does say what it does.
    #[test]
    fn a_row_of_boards_states_its_name_and_no_icon() {
        let toolbar = Toolbar {
            boards_open: true,
            boards: vec![crate::canvas::BoardRow {
                name: "office".into(),
                current: true,
            }],
            ..crate::render::tests::rail_for_legend()
        };
        let rows = board_rows(&toolbar, 8);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].mark, Mark::None, "a board row draws an icon");
        assert_eq!(
            rows[1].mark,
            Mark::Icon(Icon::Plus),
            "the row that creates a board lost its plus"
        );
    }

    /// A block's text starts after that block's own square — in the panel's column too, where measuring from
    /// the rail's own edge put every name inside its icon — and a row of names, which has no square, starts
    /// a pad inside its own capsule so the name is centred in it.
    #[test]
    fn a_labels_text_starts_after_its_own_block() {
        let left = crate::config::ToolbarPosition::Left;
        let capsule = |x| Rect {
            x,
            y: 0.0,
            w: TOOLBAR_BLOCK,
            h: TOOLBAR_BLOCK,
        };
        assert_eq!(
            label_origin(left, capsule(0.0), false, 20.0),
            TOOLBAR_BLOCK + TOOLBAR_LABEL_GAP
        );
        assert!(
            label_origin(left, capsule(TOOLBAR_DRAWER_X), false, 20.0)
                >= TOOLBAR_DRAWER_X + TOOLBAR_BLOCK,
            "a panel row's text starts inside its own square"
        );
        assert_eq!(
            label_origin(left, capsule(TOOLBAR_DRAWER_X), true, 20.0),
            TOOLBAR_DRAWER_X + TOOLBAR_LABEL_PAD
        );
        let right = crate::config::ToolbarPosition::Right;
        assert_eq!(
            label_origin(
                right,
                Rect {
                    x: 100.0,
                    y: 0.0,
                    w: 140.0,
                    h: TOOLBAR_BLOCK,
                },
                false,
                20.0
            ),
            100.0 + 140.0 - TOOLBAR_BLOCK - TOOLBAR_LABEL_GAP - 20.0,
            "a right rail's label ends before its square"
        );
    }

    /// The `more` block reports the drawer's own controls, and only while the drawer is shut: its one
    /// list is the drawer's, so the two cannot disagree. The legend uses the one-word captions because
    /// four full labels and keys do not fit the line the rail reserves for it.
    #[test]
    fn the_more_block_lists_what_is_in_the_drawer() {
        let rail = |more: bool| Toolbar {
            more,
            ..crate::render::tests::rail_for_legend()
        };
        let closed = drawer_legend(&rail(false), &[]).expect("a list while the drawer is shut");
        let residents: Vec<String> = drawer_blocks(&rail(false), &[])
            .iter()
            .filter_map(|block| block.action.and_then(drawer_caption))
            .map(str::to_string)
            .collect();
        assert!(!residents.is_empty(), "the drawer has no residents");
        for name in residents {
            assert!(closed.contains(&name), "{closed} does not name {name}");
        }
        assert_eq!(
            drawer_legend(&rail(true), &[]),
            None,
            "the list repeated the drawer"
        );
    }

    /// The rail with the pen armed, for the tests that only need a toolbar to look at.
    fn rail_for_legend() -> Toolbar {
        Toolbar {
            tool: Tool::Pen,
            color: crate::canvas::PALETTE[0].to_string(),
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
            ai_attention: crate::ai::Attention::Idle,
            roundness: false,
            open: None,
            fill: None,
            palette_grow: 1.0,
            search: None,
        }
    }

    /// The identity view at a given output scale, for the tests that only care about the document., so a switch of the backdrop cannot reuse it.
    #[test]
    fn the_raster_is_rebuilt_when_the_backdrop_changes() {
        let key = |backdrop: Backdrop| BaseKey {
            width: 100,
            height: 100,
            scale: 1.0,
            view: View::default(),
            skip: vec![],
            backdrop,
        };
        // `BaseKey` is what the cached raster's identity is made of, so a different backing is a
        // different raster.
        assert!(!key(Backdrop::Black).eq(&key(Backdrop::Transparent)));
        assert!(key(Backdrop::Black).eq(&key(Backdrop::Black)));
    }

    #[test]
    fn ai_transcript_selection_maps_clicks_and_clamps_the_copy_menu() {
        let mut renderer = Renderer::new();
        let view = AiView {
            messages: vec![
                crate::canvas::AiMessageView {
                    user: false,
                    repair: false,
                    text: "hello".into(),
                    streaming: false,
                },
                crate::canvas::AiMessageView {
                    user: true,
                    repair: false,
                    text: "buy milk".into(),
                    streaming: false,
                },
            ],
            ..Default::default()
        };
        let layout = ai_panel_layout((900.0, 700.0), None);
        let wrap = ai_bubble_wrap(layout.log.w);
        let (natural, text_h) = renderer.ai_measure(0, "hello", wrap);
        let bubble = Rect {
            x: layout.log.x,
            y: layout.log.y + AI_LOG_INSET,
            w: natural.min(wrap) + 2.0 * AI_BUBBLE_PAD,
            h: text_h + 2.0 * AI_BUBBLE_PAD,
        };
        let end = renderer
            .ai_selection_at(
                &view,
                &layout,
                bubble.x + AI_BUBBLE_PAD + natural,
                bubble.y + AI_BUBBLE_PAD + text_h / 2.0,
                1.0,
            )
            .expect("a point in the first bubble");
        assert_eq!(end, 5, "the end of the first message");
        let (natural2, text_h2) = renderer.ai_measure(1, "buy milk", wrap);
        let bubble2 = Rect {
            x: layout.log.x + layout.log.w - (natural2.min(wrap) + 2.0 * AI_BUBBLE_PAD),
            y: bubble.y + bubble.h + AI_MESSAGE_GAP,
            w: natural2.min(wrap) + 2.0 * AI_BUBBLE_PAD,
            h: text_h2 + 2.0 * AI_BUBBLE_PAD,
        };
        let second = renderer
            .ai_selection_at(
                &view,
                &layout,
                bubble2.x + AI_BUBBLE_PAD + natural2,
                bubble2.y + AI_BUBBLE_PAD + text_h2 / 2.0,
                1.0,
            )
            .expect("a point in the second bubble");
        assert_eq!(
            second,
            6 + 8,
            "the end of the second message after the separator"
        );
        let menu = ai_copy_menu_rect(&layout, [layout.panel.x + 2000.0, layout.panel.y + 2000.0]);
        assert!(layout.panel.contains(menu.x, menu.y));
        assert!(layout.panel.contains(menu.x + menu.w, menu.y + menu.h));
    }

    /// The caret of a wrapped layout: the offset of each line's own text has to land on that line, or
    /// the caret sticks at the end of the last one.
    #[test]
    fn the_caret_follows_the_line_a_wrapped_offset_is_on() {
        let mut renderer = Renderer::new();
        let screen = Screen {
            scale: 1.0,
            view: View::default(),
        };
        let mut note = Note::new(0.0, 0.0, "#f6d32d", "2026/10/14".into());
        note.w = 200.0;
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda";
        let prepared = renderer.prepare_text(
            text,
            &note.text_item(),
            screen,
            Some(note.text_box().w),
            Markup::Raw,
        );
        let lines: Vec<(usize, f32, f32)> = prepared
            .buffer
            .layout_runs()
            .map(|run| {
                (
                    run.glyphs.last().map_or(0, |glyph| glyph.end),
                    run.line_top,
                    run.line_w,
                )
            })
            .collect();
        assert!(lines.len() > 2, "the fixture did not wrap: {}", lines.len());
        let mut tops: Vec<f32> = lines.iter().map(|(_, top, _)| *top).collect();
        tops.dedup();
        assert_eq!(tops.len(), lines.len(), "the fixture's lines share a top");
        for (end, top, width) in lines {
            let caret = caret_geometry(&prepared, end, 0);
            assert_eq!(
                caret.top, top,
                "the caret at byte {end} was drawn on another line"
            );
            assert!(
                caret.x <= width + 0.5 && caret.x <= note.text_box().w + 0.5,
                "the caret at byte {end} went past its line: {} > {width}",
                caret.x
            );
        }
    }

    /// A selected range paints one span per shaped line, and selecting only part of a line paints a
    /// shorter span than selecting the whole line.
    #[test]
    fn a_selection_is_painted_once_per_line_or_wrapped_run() {
        let mut renderer = Renderer::new();
        let screen = screen(1.0);
        let item = text_item("one two\nthree");
        let text = "one two\nthree";
        let prepared = renderer.prepare_text(text, &item, screen, None, Markup::Raw);
        let all = selection_spans(&prepared, text, 0, text.len());
        assert_eq!(all.len(), 2, "one span per line: {all:?}");
        assert!(all.iter().all(|span| span.w > 0.0 && span.h > 0.0));
        let partial = selection_spans(&prepared, text, 4, 11);
        assert_eq!(
            partial.len(),
            2,
            "the range crosses the newline: {partial:?}"
        );
        assert!(
            partial[0].w < all[0].w,
            "a partial line paints less: {partial:?}"
        );
    }

    /// A selection names the paragraphs it covers, not every line of the text: cosmic-text's
    /// `highlight` compares the cursor's line with the run's and treats a different line as selected,
    /// so a caller that walks every run paints every other paragraph whole. Selecting a word in one
    /// line of a bubble lit every other line of it.
    #[test]
    fn a_selection_paints_only_the_lines_it_names() {
        let mut renderer = Renderer::new();
        let screen = screen(1.0);
        let text = "hello world\nsecond line";
        let item = text_item(text);
        let prepared = renderer.prepare_text(text, &item, screen, None, Markup::Raw);
        let all = selection_spans(&prepared, text, 0, text.len());
        assert_eq!(all.len(), 2, "one span per line: {all:?}");
        // "second" is bytes 12..18: the second paragraph alone.
        let second = selection_spans(&prepared, text, 12, 18);
        assert_eq!(
            second.len(),
            1,
            "selecting in the second line lit another line: {second:?}"
        );
        assert!(
            (second[0].y - all[1].y).abs() < 0.01,
            "not on the second line: {second:?}"
        );
        assert!(second[0].w < all[1].w, "the whole line was lit: {second:?}");
        // And the other way round: a word in the first paragraph leaves the second unlit.
        let first = selection_spans(&prepared, text, 0, 5);
        assert_eq!(
            first.len(),
            1,
            "selecting in the first line lit another line: {first:?}"
        );
        assert!(
            first[0].w < all[0].w,
            "the whole first line was lit: {first:?}"
        );
        // A range across the newline still paints both ends partially.
        let across = selection_spans(&prepared, text, 6, 17);
        assert_eq!(
            across.len(),
            2,
            "a cross-line selection lost a line: {across:?}"
        );
        assert!(across[0].w < all[0].w && across[1].w < all[1].w);
    }

    /// A click on a wrapped visual line resolves to that line's own characters, not the last line.
    #[test]
    fn a_click_on_a_wrapped_line_lands_on_that_lines_text() {
        let mut renderer = Renderer::new();
        let screen = screen(1.0);
        let mut note = Note::new(0.0, 0.0, "#f6d32d", "2026/10/14".into());
        note.w = 200.0;
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda";
        let item = note.text_item();
        let wrap = note.text_box().w;
        let lines: Vec<(usize, f32, f32)> = {
            let prepared = renderer.prepare_text(text, &item, screen, Some(wrap), Markup::Raw);
            prepared
                .buffer
                .layout_runs()
                .map(|run| {
                    let start = run.glyphs.first().map_or(0, |glyph| glyph.start);
                    let caret = caret_geometry(&prepared, start, 0);
                    (
                        start,
                        item.x + caret.x + 1.0,
                        item.y + run.line_top + run.line_height * 0.5,
                    )
                })
                .collect()
        };
        assert!(lines.len() > 2, "the fixture did not wrap: {lines:?}");
        for (start, x, y) in lines {
            let expected = text[..start].chars().count();
            let found = renderer.text_caret_at(text, &item, Some(wrap), screen, [x, y]);
            assert_eq!(found, expected, "click near byte {start} landed at {found}");
        }
    }

    /// A selected range paints a background behind its glyphs, so it reads as selected on screen.
    #[test]
    fn a_selected_text_range_paints_more_ink_than_a_caret_alone() {
        let item = text_item("abcd");
        let plain = TextOverlay {
            item: item.clone(),
            buffer: TextBuffer::new("abcd"),
            index: None,
            note: None,
            preedit: String::new(),
        };
        let mut selected = plain.clone();
        selected.buffer.select_range(0, 4);
        let render = |edit: &TextOverlay| {
            let mut buffer = vec![0; 200 * 100 * 4];
            Renderer::new().render(
                &mut buffer,
                200,
                100,
                1.0,
                View::default(),
                &Board::default(),
                &Overlay {
                    text: Some(edit.clone()),
                    ..Default::default()
                },
                None,
            );
            buffer
        };
        let lit = |buffer: &[u8]| {
            buffer
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel.iter().any(|channel| *channel > 0))
                .count()
        };
        let plain = render(&plain);
        let selected = render(&selected);
        assert!(
            lit(&selected) > lit(&plain) + 100,
            "selection adds background pixels: {} vs {}",
            lit(&selected),
            lit(&plain)
        );
    }

    /// The identity view at a given output scale, for the tests that only care about the document.
    fn screen(scale: f32) -> Screen {
        Screen {
            scale,
            view: View::default(),
        }
    }
    use crate::canvas::{Selection, TextBuffer, Transform};

    fn text_item(text: &str) -> TextItem {
        TextItem {
            container: None,
            x: 10.0,
            y: 10.0,
            color: "#ffffff".into(),
            size: 24.0,
            text: text.into(),
            link: None,
        }
    }

    fn render_cached(
        renderer: &mut Renderer,
        cache: &mut FrameCache,
        annotations: &Board,
        buffer: &mut [u8],
    ) {
        renderer.render_with_cache(
            buffer,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            annotations,
            &Overlay::default(),
            None,
            cache,
            &[],
        );
    }

    /// A document with a stroke and a text item, so a frame has something of both kinds to fill
    /// in from the cache.
    fn document() -> Board {
        Board {
            strokes: vec![Stroke {
                color: "#e01b24".into(),
                width: 4.0,
                points: vec![[10.0, 50.0], [190.0, 60.0]],
                attach: [None, None],
            }],
            texts: vec![text_item("cached text")],
            shapes: vec![],
            notes: vec![],
        }
    }

    #[test]
    fn warm_text_cache_matches_cold_text_cache() {
        let mut renderer = Renderer::new();
        let mut cache = FrameCache::default();
        let annotations = Board {
            strokes: vec![],
            texts: vec![text_item("cached text")],
            shapes: vec![],
            notes: vec![],
        };
        let mut cold = vec![0; 200 * 100 * 4];
        let mut warm = vec![0; 200 * 100 * 4];
        render_cached(&mut renderer, &mut cache, &annotations, &mut cold);
        render_cached(&mut renderer, &mut cache, &annotations, &mut warm);
        assert_eq!(cold, warm);
    }

    /// The shapes the renderer draws a document into, which a test needs when it wants the raster
    /// path rather than the whole-surface one.
    fn render_damaged(
        renderer: &mut Renderer,
        cache: &mut FrameCache,
        annotations: &Board,
        buffer: &mut [u8],
    ) {
        renderer.render_with_cache(
            buffer,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            annotations,
            &Overlay::default(),
            Some(crate::canvas::Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 100.0,
            }),
            cache,
            &[],
        );
    }

    #[test]
    fn the_document_raster_is_reused_until_it_is_invalidated() {
        // What a frame costs stands or falls on this: a localized frame builds the raster and the
        // next one fills from it instead of rasterising the document again. A whole-surface frame
        // deliberately keeps no raster — it draws the document into the buffer instead — so the
        // reuse this test is about is the localized frame's.
        let mut renderer = Renderer::new();
        let mut cache = FrameCache::default();
        let annotations = document();
        let mut first = vec![0; 200 * 100 * 4];
        render_damaged(&mut renderer, &mut cache, &annotations, &mut first);
        assert!(cache.base.matches(&BaseKey {
            width: 200,
            height: 100,
            scale: 1.0,
            view: View::default(),
            skip: Vec::new(),
            backdrop: Backdrop::Transparent,
        }));

        let mut second = vec![0; 200 * 100 * 4];
        render_damaged(&mut renderer, &mut cache, &annotations, &mut second);
        assert_eq!(first, second, "a reused raster draws the same pixels");

        // Invalidating drops it, and the frame that follows is built from the document again.
        cache.invalidate();
        assert!(cache.base.key.is_none());
        let mut rebuilt = vec![0; 200 * 100 * 4];
        render_damaged(&mut renderer, &mut cache, &annotations, &mut rebuilt);
        assert_eq!(first, rebuilt, "a rebuilt raster draws the same pixels");
    }

    #[test]
    fn a_changed_document_reaches_the_next_frame_after_invalidation() {
        let mut renderer = Renderer::new();
        let mut cache = FrameCache::default();
        let before = document();
        let mut stale = vec![0; 200 * 100 * 4];
        render_cached(&mut renderer, &mut cache, &before, &mut stale);

        let mut after = before.clone();
        after.texts[0].text = "after".into();
        cache.invalidate();
        let mut warm = vec![0; 200 * 100 * 4];
        render_cached(&mut renderer, &mut cache, &after, &mut warm);
        let mut cold = vec![0; 200 * 100 * 4];
        let mut cold_cache = FrameCache::default();
        render_cached(&mut renderer, &mut cold_cache, &after, &mut cold);
        assert_eq!(cold, warm);
        assert_ne!(stale, warm, "the old document may not survive the change");
    }

    #[test]
    fn the_box_under_edit_is_left_out_of_the_raster() {
        // The live text is the overlay's, so the committed text has to be absent from the raster:
        // a live text that has become shorter would otherwise leave glyphs behind.
        let mut renderer = Renderer::new();
        let mut cache = FrameCache::default();
        let annotations = document();
        let mut with_item = vec![0; 200 * 100 * 4];
        render_cached(&mut renderer, &mut cache, &annotations, &mut with_item);
        let mut without_item = vec![0; 200 * 100 * 4];
        renderer.render_with_cache(
            &mut without_item,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            &annotations,
            &Overlay::default(),
            None,
            &mut cache,
            &[crate::canvas::ItemId::Text(0)],
        );
        assert_ne!(
            with_item, without_item,
            "the edited item's pixels are not in the raster"
        );
        // The stroke that is not under edit survives in both.
        assert!(without_item.chunks(4).any(|p| p[3] != 0));
    }

    #[test]
    fn a_changed_text_item_is_reshaped_without_invalidating_the_layout_cache() {
        // The layout cache compares the text and the size itself, so the shaped lines survive a
        // change; it is the document raster that has to be dropped, which is what
        // `App::doc_changed` does for the whole output.
        let mut renderer = Renderer::new();
        let mut cache = FrameCache::default();
        let mut annotations = Board {
            strokes: vec![],
            texts: vec![text_item("before")],
            shapes: vec![],
            notes: vec![],
        };
        let mut first = vec![0; 200 * 100 * 4];
        render_cached(&mut renderer, &mut cache, &annotations, &mut first);
        annotations.texts[0].text = "after".into();
        cache.base.invalidate();
        let mut warm = vec![0; 200 * 100 * 4];
        render_cached(&mut renderer, &mut cache, &annotations, &mut warm);
        let mut cold = vec![0; 200 * 100 * 4];
        let mut fresh_cache = FrameCache::default();
        render_cached(&mut renderer, &mut fresh_cache, &annotations, &mut cold);
        assert_eq!(cold, warm);
    }

    #[test]
    fn warm_toolbar_cache_matches_cold_toolbar_render() {
        let mut renderer = Renderer::new();
        let annotations = Board::default();
        let overlay = Overlay {
            toolbar: Some(Toolbar {
                tool: Tool::Pen,
                color: "#e01b24".to_string(),
                size: 3.0,
                hover: None,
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
                ai_attention: crate::ai::Attention::Idle,
                roundness: false,
                open: None,
                fill: None,
                palette_grow: 1.0,
                search: None,
            }),
            ..Default::default()
        };
        let mut cold = vec![0; 640 * 400 * 4];
        renderer.render(
            &mut cold,
            640,
            400,
            1.0,
            View::default(),
            &annotations,
            &overlay,
            None,
        );
        let mut warm = vec![0; 640 * 400 * 4];
        renderer.render(
            &mut warm,
            640,
            400,
            1.0,
            View::default(),
            &annotations,
            &overlay,
            None,
        );
        assert_eq!(cold, warm);
    }

    #[test]
    fn localized_new_text_uses_the_same_safe_damage_path() {
        let mut renderer = Renderer::new();
        let annotations = Board::default();
        let item = text_item("new text");
        let overlay = Overlay {
            text: Some(TextOverlay {
                item: item.clone(),
                buffer: TextBuffer::new("new text"),
                index: None,
                note: None,
                preedit: String::new(),
            }),
            ..Default::default()
        };
        let bounds = renderer.text_edit_bounds("new text", &item, screen(1.0));
        let mut expected = vec![0; 200 * 100 * 4];
        renderer.render(
            &mut expected,
            200,
            100,
            1.0,
            View::default(),
            &annotations,
            &overlay,
            None,
        );
        let mut actual = vec![0; 200 * 100 * 4];
        let mut cache = FrameCache::default();
        renderer.render_with_cache(
            &mut actual,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            &annotations,
            &overlay,
            Some(bounds),
            &mut cache,
            &[],
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn localized_text_edit_skips_the_stale_document_text() {
        let mut renderer = Renderer::new();
        let old_document = Board {
            strokes: vec![],
            texts: vec![text_item("before")],
            shapes: vec![],
            notes: vec![],
        };
        let mut new_document = old_document.clone();
        new_document.texts[0].text = "after".into();
        let edit = TextOverlay {
            item: old_document.texts[0].clone(),
            buffer: TextBuffer::new("after"),
            index: Some(0),
            note: None,
            preedit: String::new(),
        };
        let overlay = Overlay {
            text: Some(edit),
            ..Default::default()
        };
        let old_bounds = renderer.text_edit_bounds("before", &old_document.texts[0], screen(1.0));
        let new_bounds = renderer.text_edit_bounds("after", &new_document.texts[0], screen(1.0));
        let damage = old_bounds.union(new_bounds);

        let mut old_frame = vec![0; 200 * 100 * 4];
        renderer.render(
            &mut old_frame,
            200,
            100,
            1.0,
            View::default(),
            &old_document,
            &Overlay::default(),
            None,
        );
        let expected_overlay = Overlay {
            text: Some(TextOverlay {
                item: new_document.texts[0].clone(),
                buffer: TextBuffer::new("after"),
                index: None,
                note: None,
                preedit: String::new(),
            }),
            ..Default::default()
        };
        let mut expected = vec![0; 200 * 100 * 4];
        renderer.render(
            &mut expected,
            200,
            100,
            1.0,
            View::default(),
            &Board::default(),
            &expected_overlay,
            None,
        );

        let mut actual = old_frame;
        let mut cache = FrameCache::default();
        renderer.render_with_cache(
            &mut actual,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            &old_document,
            &overlay,
            Some(damage),
            &mut cache,
            &[crate::canvas::ItemId::Text(0)],
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn a_live_gesture_draws_its_element_once() {
        // The raster leaves the held element out and the overlay draws it with the live
        // transform, so a dragged element is painted exactly once. A frame drawn that way has to
        // be pixel-identical to the same frame drawn from a document that already holds the moved
        // element and nothing live: twice the ink, or none, would show up as a difference.
        let stored = document();
        let held = [ItemId::Stroke(0)];
        let transform = Transform::Translate {
            dx: 40.0,
            dy: -10.0,
        };
        let mut renderer = Renderer::new();
        let live = Overlay {
            selection: Some(Selection {
                items: held.to_vec(),
                transform: Some(transform),
            }),
            ..Default::default()
        };
        let mut dragged = vec![0; 200 * 100 * 4];
        renderer.render_with_cache(
            &mut dragged,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            &stored,
            &live,
            None,
            &mut FrameCache::default(),
            &held,
        );

        let mut moved = stored.clone();
        moved.strokes[0] = transform.stroke(&stored.strokes[0]);
        let settled = Overlay {
            selection: Some(Selection {
                items: held.to_vec(),
                transform: None,
            }),
            ..Default::default()
        };
        let mut committed = vec![0; 200 * 100 * 4];
        renderer.render_with_cache(
            &mut committed,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            &moved,
            &settled,
            None,
            &mut FrameCache::default(),
            &[],
        );
        // The two marks are the same pen over the same path, but not the same mark: the live one
        // wanders from where the element started and the committed one from where it landed, so they
        // differ by their wander and settle when the gesture is released. What must not differ is
        // where the ink is and how much of it there is — twice the ink would be a double draw.
        let ink = |buf: &[u8]| buf.as_chunks::<4>().0.iter().filter(|p| p[3] != 0).count();
        let ink_box = |buf: &[u8]| {
            let mut out: Option<(u32, u32, u32, u32)> = None;
            for y in 0..100u32 {
                for x in 0..200u32 {
                    if buf[((y * 200 + x) * 4 + 3) as usize] == 0 {
                        continue;
                    }
                    out = Some(match out {
                        None => (x, y, x, y),
                        Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                    });
                }
            }
            out.expect("something was painted")
        };
        assert_eq!(ink_box(&dragged), ink_box(&committed));
        let (live, settled) = (ink(&dragged), ink(&committed));
        let off = live.abs_diff(settled);
        assert!(
            off * 10 <= settled,
            "the live frame painted {live} to the committed {settled}"
        );
    }

    #[test]
    fn a_live_shape_is_drawn_once_and_not_by_the_raster() {
        // A shape being dragged out is the overlay's, so it is left out of the raster and drawn
        // live. Painting it twice, or not at all, would show up against the same frame drawn from
        // a document that already holds it.
        let held = [ItemId::Shape(0)];
        let shape = Shape {
            file: None,
            roundness: None,
            points: Vec::new(),
            kind: ShapeKind::Circle,
            color: "#e01b24".into(),
            width: 3.0,
            from: [40.0, 20.0],
            to: [160.0, 80.0],
            rotate: 0.0,
            id: 0,
            attach: [None, None],
            fill: None,
            exact: false,
        };
        let mut renderer = Renderer::new();
        let stored = Board {
            strokes: vec![],
            texts: vec![],
            shapes: vec![shape.clone()],
            notes: vec![],
        };
        let live = Overlay {
            shape: Some(shape.clone()),
            ..Default::default()
        };
        let mut transient = vec![0; 200 * 100 * 4];
        renderer.render_with_cache(
            &mut transient,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            &stored,
            &live,
            None,
            &mut FrameCache::default(),
            &held,
        );
        let settled = Overlay::default();
        let mut committed = vec![0; 200 * 100 * 4];
        renderer.render_with_cache(
            &mut committed,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            &stored,
            &settled,
            None,
            &mut FrameCache::default(),
            &[],
        );
        assert_eq!(transient, committed);

        // The raster holds no shape while the gesture holds it: a frame that draws only the
        // raster is blank where the shape is.
        let mut cache = FrameCache::default();
        let mut only_raster = vec![0; 200 * 100 * 4];
        renderer.render_with_cache(
            &mut only_raster,
            200,
            100,
            1.0,
            1.0,
            View::default(),
            &stored,
            &settled,
            None,
            &mut cache,
            &held,
        );
        assert_eq!(
            only_raster.iter().filter(|b| **b != 0).count(),
            0,
            "a skipped shape is absent from the raster"
        );

        // And the live shape is what the damage box covers, head and all.
        let box_ = transient_bounds(&live).expect("a live shape has a box");
        assert!(box_.contains(40.0, 50.0) && box_.contains(160.0, 50.0));
    }

    /// Brightness of one pixel: an icon is drawn in the block's foreground colour, which is near
    /// white, while a block's own fill and its hairline edge are dark or blue.
    fn near_white(buf: &[u8], w: u32, x: u32, y: u32) -> bool {
        let i = ((y * w + x) * 4) as usize;
        buf[i] > 150 && buf[i + 1] > 150 && buf[i + 2] > 150
    }

    fn rail_state() -> Toolbar {
        Toolbar {
            tool: Tool::Pen,
            color: crate::canvas::PALETTE[0].to_string(),
            size: 3.0,
            hover: None,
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
            ai_attention: crate::ai::Attention::Idle,
            roundness: false,
            open: None,
            fill: None,
            palette_grow: 1.0,
            search: None,
        }
    }

    /// A drawer tool is still the rail's state: while it is armed the `more` block wears its icon
    /// and accent, and choosing a rail tool puts the ellipsis back.
    #[test]
    fn an_armed_drawer_tool_takes_over_the_more_icon() {
        let mut rail = rail_for_legend();
        rail.tool = Tool::Bucket;
        let more = |rail: &Toolbar| {
            toolbar_blocks(rail, 1000.0)
                .into_iter()
                .find(|block| block.action == Some(ToolbarAction::More))
                .expect("the more block")
        };
        let armed = more(&rail);
        assert!(matches!(armed.mark, Mark::Icon(Icon::Bucket)));
        assert!(
            armed.active,
            "the drawer block does not show its armed tool"
        );
        rail.tool = Tool::Pen;
        let rest = more(&rail);
        assert!(matches!(rest.mark, Mark::Icon(Icon::More)));
        assert!(!rest.active);
    }

    #[test]
    fn every_block_draws_an_icon_in_its_square() {
        // Every function's block shows a picture of what it does, at scale 1 and at scale 2: a
        // 30 pt block with a 1.5 pt stroke has to carry ink at both.
        let rail = rail_state();
        for scale in [1.0, 2.0] {
            let rail = rail.clone();
            // Logical size, and the device buffer the renderer is given for it.
            let (w, h) = (640.0, 1600.0);
            let (wd, hd) = ((w * scale) as u32, (h * scale) as u32);
            let mut renderer = Renderer::new();
            let position = crate::config::ToolbarPosition::Left;
            let pill = renderer
                .cached_toolbar_pill(&rail, (w, h), position)
                .unwrap();
            let mut buf = vec![0; (wd * hd * 4) as usize];
            renderer.render(
                &mut buf,
                wd,
                hd,
                scale,
                View::default(),
                &Board::default(),
                &Overlay {
                    toolbar: Some(rail),
                    ..Default::default()
                },
                None,
            );
            let (ox, oy) = position.origin((w, h), pill.column);
            let mut icons = 0;
            for control in &pill.controls {
                let Mark::Icon(icon) = control.block.mark else {
                    continue;
                };
                icons += 1;
                // The inside of the square, so neither the block's edge nor the cap of its
                // rounded corner can be mistaken for the icon.
                let (x0, y0) = (
                    ((ox + 3.0) * scale) as u32,
                    ((oy + control.along + 3.0) * scale) as u32,
                );
                let (x1, y1) = (
                    ((ox + TOOLBAR_BLOCK - 3.0) * scale) as u32,
                    ((oy + control.along + TOOLBAR_BLOCK - 3.0) * scale) as u32,
                );
                let ink = (y0..y1)
                    .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                    .filter(|(x, y)| near_white(&buf, wd, *x, *y))
                    .count();
                assert!(ink > 0, "{icon:?} drew nothing at scale {scale}");
            }
            assert_eq!(
                icons, 14,
                "every function has an icon, and only functions do"
            );
        }
    }

    #[test]
    fn the_pen_icon_is_the_exact_figure_and_not_a_mark() {
        // The rail is interface, so its icon is the tool's own drawing in the exact ink. This compares
        // the icon against that exact drawing: routing the icon through `Ink::Sketch` anywhere would
        // make the two disagree.
        let (scale, square) = (
            1.0,
            Rect {
                x: 10.0,
                y: 10.0,
                w: TOOLBAR_BLOCK,
                h: TOOLBAR_BLOCK,
            },
        );
        let mut icon = Pixmap::new(60, 60).unwrap();
        draw_icon(
            &mut icon.as_mut(),
            Icon::Pen,
            square,
            scale,
            "#ffffffee",
            false,
        );
        let l = square.grown(-ICON_INSET * scale);
        let mut exact = Pixmap::new(60, 60).unwrap();
        draw_stroke(
            &mut exact.as_mut(),
            &Stroke {
                color: "#ffffffee".into(),
                width: ICON_STROKE,
                points: vec![
                    [l.x + l.w * 0.05, l.y + l.h * 0.8],
                    [l.x + l.w * 0.35, l.y + l.h * 0.25],
                    [l.x + l.w * 0.65, l.y + l.h * 0.75],
                    [l.x + l.w * 0.95, l.y + l.h * 0.2],
                ],
                attach: [None, None],
            },
            Screen {
                scale,
                view: View::default(),
            },
            Ink::Precise,
        );
        assert_eq!(icon.data(), exact.data());
    }

    /// The width list is the two steps, in reading order, and the readout itself is a control that says
    /// nothing: it has no key, so its label is empty and its mark is the value.
    #[test]
    fn the_width_list_is_the_two_steps() {
        let toolbar = Toolbar {
            size_open: true,
            rename: None,
            delete_confirm: None,
            ..crate::render::tests::rail_for_legend()
        };
        let rows = size_rows(&toolbar);
        let actions: Vec<Option<ToolbarAction>> = rows.iter().map(|row| row.action).collect();
        assert_eq!(
            actions,
            vec![
                Some(ToolbarAction::SizeStep(-1.0)),
                Some(ToolbarAction::SizeStep(1.0))
            ]
        );
        assert_eq!(rows[0].label, "smaller width ([)");
        assert!(rows.iter().all(|row| row.column == 1));
        assert!(picks_from_panel(ToolbarAction::SizeStep(1.0)));
        assert!(!picks_from_panel(ToolbarAction::Size));
    }

    /// The readout is a rail block with an action and no label: a click opens the list, so it must be
    /// hit and it must not stretch into a capsule with nothing in it.
    #[test]
    fn the_width_readout_is_a_control_with_no_label() {
        let blocks = toolbar_blocks(&crate::render::tests::rail_for_legend(), 1000.0);
        let readout = blocks
            .iter()
            .find(|block| matches!(block.mark, Mark::Value(_)))
            .expect("the rail has no width readout");
        assert_eq!(readout.action, Some(ToolbarAction::Size));
        assert!(readout.label.is_empty());
    }

    #[test]
    fn every_block_states_the_key_that_applies_it() {
        // A block's face carries its primary key, and its stretched text ends with the full key —
        // and that key has to be one this daemon actually handles.
        use crate::input::{
            color_for_keysym, panel_action_for_keysym, size_step_for_keysym, tool_for_keysym,
        };
        use smithay_client_toolkit::seat::keyboard::Keysym;
        let keysym_of = |key: &str| match key {
            "[" => Some(Keysym::bracketleft),
            "]" => Some(Keysym::bracketright),
            "1" => Some(Keysym::_1),
            "2" => Some(Keysym::_2),
            "3" => Some(Keysym::_3),
            "4" => Some(Keysym::_4),
            "5" => Some(Keysym::_5),
            "Esc" => Some(Keysym::Escape),
            "P" => Some(Keysym::P),
            "E" => Some(Keysym::E),
            "B" => Some(Keysym::B),
            "Shift+B" => Some(Keysym::B),
            "T" => Some(Keysym::T),
            "V" => Some(Keysym::V),
            "O" => Some(Keysym::O),
            "R" => Some(Keysym::R),
            "D" => Some(Keysym::D),
            "L" => Some(Keysym::L),
            "A" => Some(Keysym::A),
            "H" => Some(Keysym::H),
            "N" => Some(Keysym::N),
            "M" => Some(Keysym::M),
            "C" => Some(Keysym::C),
            "F" => Some(Keysym::F),
            "/" => Some(Keysym::slash),
            _ => None,
        };
        let blocks = toolbar_blocks(&rail_state(), 1000.0);
        assert_eq!(blocks.len(), 17);
        let mut stated = 0;
        for block in &blocks {
            let Some(action) = block.action else {
                // An actionless block can only be a readout: it shows a value and says nothing.
                assert!(block.label.is_empty());
                assert!(matches!(block.mark, Mark::Value(_)));
                continue;
            };
            let Some(key) = key_of(action) else {
                // A control with no key states no key, and states what it does instead. The width
                // readout is the exception: its value is its face and it says nothing on its capsule.
                if !matches!(action, ToolbarAction::FillColor(_)) {
                    assert!(
                        block.label.is_empty(),
                        "'{}' states a key it has not",
                        block.label
                    );
                    assert!(matches!(block.mark, Mark::Value(_)));
                }
                continue;
            };
            assert!(
                block.label.ends_with(&format!("({key})")),
                "'{}' does not end with its key ({key})",
                block.label
            );
            stated += 1;
            let keysym = keysym_of(key).unwrap_or_else(|| panic!("'{key}' is not a key we draw"));
            let shift = key == "Shift+B";
            let applies = match action {
                ToolbarAction::Tool(tool) => tool_for_keysym(keysym) == Some(tool),
                ToolbarAction::Color(index) => color_for_keysym(keysym) == Some(index),
                ToolbarAction::SizeStep(dir) => {
                    size_step_for_keysym(keysym).is_some_and(|step| step == dir)
                }
                ToolbarAction::Lock => keysym == Keysym::Escape,
                ToolbarAction::More => {
                    panel_action_for_keysym(keysym, shift) == Some(ToolbarAction::More)
                }
                ToolbarAction::Scrim => {
                    panel_action_for_keysym(keysym, shift) == Some(ToolbarAction::Scrim)
                }
                ToolbarAction::Boards => {
                    panel_action_for_keysym(keysym, shift) == Some(ToolbarAction::Boards)
                }
                ToolbarAction::Shared => {
                    panel_action_for_keysym(keysym, shift) == Some(ToolbarAction::Shared)
                }
                ToolbarAction::Ai => {
                    panel_action_for_keysym(keysym, shift) == Some(ToolbarAction::Ai)
                }
                ToolbarAction::Search => {
                    panel_action_for_keysym(keysym, shift) == Some(ToolbarAction::Search)
                }
                // A row of the boards panel states its name and no key: it is picked from the list the
                // `boards` block opened, and that block carries the key.
                ToolbarAction::Board(_)
                | ToolbarAction::NewBoard
                | ToolbarAction::DeleteBoard(_)
                | ToolbarAction::RenameBoard(_) => keysym == Keysym::C || keysym == Keysym::c,
                // These live in the drawer (closed here) and name no single key: their block labels
                // are never walked by this test.
                ToolbarAction::Link
                | ToolbarAction::Round
                | ToolbarAction::AiStop
                | ToolbarAction::AskDeleteBoard(_)
                | ToolbarAction::CancelDeleteBoard
                | ToolbarAction::Undo
                | ToolbarAction::Redo => false,
                ToolbarAction::FillColor(_) | ToolbarAction::SearchPick(_) => {
                    unreachable!("no key, filtered above")
                }
                ToolbarAction::Backdrop(_) => false,
                ToolbarAction::Size => unreachable!("no key, filtered above"),
            };
            assert!(applies, "'{}' names a key that does not do it", block.label);
        }
        // Fifteen blocks apply something: the active colour, eleven tools, boards, the drawer's control
        // and lock. Both panel switches are in the drawer, which is closed in this rail, and the width
        // readout applies nothing of its own.
        assert_eq!(stated, 15);
    }

    /// A face mark is a lone key. The capsule names the full key, a chord and any alternate included.
    #[test]
    fn a_block_badge_names_its_primary_key_only() {
        assert_eq!(badge_of(ToolbarAction::Tool(Tool::Pen)), Some("P"));
        assert_eq!(badge_of(ToolbarAction::Tool(Tool::Selection)), Some("V"));
        assert_eq!(badge_of(ToolbarAction::Tool(Tool::Text)), Some("T"));
        assert_eq!(badge_of(ToolbarAction::Color(0)), Some("1"));
        assert_eq!(badge_of(ToolbarAction::SizeStep(-1.0)), Some("["));
        assert_eq!(badge_of(ToolbarAction::SizeStep(1.0)), Some("]"));
        assert_eq!(badge_of(ToolbarAction::Lock), Some("Esc"));
        assert_eq!(badge_of(ToolbarAction::More), Some("M"));
        assert_eq!(badge_of(ToolbarAction::Shared), Some("F"));
        // A row in the drawer has no letter of its own to wear, and a pick out of a panel names the
        // key that opened the list rather than one of its own.
        assert_eq!(badge_of(ToolbarAction::Link), None);
        assert_eq!(badge_of(ToolbarAction::Size), None);
        assert_eq!(badge_of(ToolbarAction::Board(0)), None);
        assert_eq!(badge_of(ToolbarAction::Backdrop(Backdrop::Grid)), None);
        // Whatever the face shows is exactly what the stretched text ends with.
        for action in [
            ToolbarAction::Tool(Tool::Selection),
            ToolbarAction::Color(2),
            ToolbarAction::Lock,
        ] {
            let key = badge_of(action).expect("a badged action");
            assert!(labelled(action, "does it").ends_with(&format!("({key})")));
        }
    }

    /// The badge and the icon are drawn in the same 30 pt square, so their boxes must stay apart.
    #[test]
    fn a_key_badge_does_not_reach_its_icon() {
        let mut renderer = Renderer::new();
        for key in ["P", "1", "Esc", "[", "]"] {
            for scale in [1.0, 2.0] {
                let square = Rect {
                    x: 10.0 * scale,
                    y: 10.0 * scale,
                    w: TOOLBAR_BLOCK * scale,
                    h: TOOLBAR_BLOCK * scale,
                };
                let width = renderer.text_width(key, BADGE_TEXT_SIZE);
                let badge = badge_box(square, scale, width);
                let icon = icon_box(square, true, scale);
                // The icon is stroked about its box; even that reach must stop short of the glyph.
                let stroke = icon.grown(ICON_STROKE * scale / 2.0);
                assert!(
                    !badge.intersects(stroke),
                    "'{key}' badge {badge:?} meets its icon {stroke:?} at scale {scale}"
                );
                assert!(square.contains(badge.x, badge.y));
                assert!(square.contains(badge.x + badge.w, badge.y + badge.h));
            }
        }
    }

    /// The eraser is a slanted block with a band, not the empty rounded square that read as a
    /// second rectangle tool.
    #[test]
    fn the_history_icons_paint_a_solid_arrow() {
        for icon in [Icon::Undo, Icon::Redo] {
            let mut pixmap = Pixmap::new(60, 60).unwrap();
            draw_icon(
                &mut pixmap.as_mut(),
                icon,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 60.0,
                    h: 60.0,
                },
                1.0,
                "#ffffffff",
                false,
            );
            let painted = pixmap
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[3] > 200)
                .count();
            assert!(painted > 40, "{icon:?} painted only {painted} pixels");
        }
    }

    #[test]
    fn the_eraser_icon_is_a_slanted_block_with_a_band() {
        let square = Rect {
            x: 10.0,
            y: 10.0,
            w: TOOLBAR_BLOCK,
            h: TOOLBAR_BLOCK,
        };
        let box_ = icon_box(square, false, 1.0);
        let (corners, band) = eraser_icon(box_);
        // The figure lies at an angle: its highest corner is on the right of the box and its
        // lowest on the left.
        let top = corners
            .iter()
            .min_by(|a, b| a[1].partial_cmp(&b[1]).unwrap())
            .unwrap();
        let bottom = corners
            .iter()
            .max_by(|a, b| a[1].partial_cmp(&b[1]).unwrap())
            .unwrap();
        let middle = box_.x + box_.w / 2.0;
        assert!(top[0] > middle, "the block does not slant up to the right");
        assert!(
            bottom[0] < middle,
            "the block does not slant up to the right"
        );
        for corner in corners {
            assert!(box_.contains(corner[0], corner[1]));
        }
        // The band is drawn across the block, so the block's middle carries ink the old hollow
        // square left blank.
        let mut icon = Pixmap::new(60, 60).unwrap();
        draw_icon(
            &mut icon.as_mut(),
            Icon::Eraser,
            square,
            1.0,
            "#ffffffff",
            false,
        );
        let mid = [
            (band[0][0] + band[1][0]) / 2.0,
            (band[0][1] + band[1][1]) / 2.0,
        ];
        assert!(
            near_white(icon.data(), 60, mid[0] as u32, mid[1] as u32),
            "the band is missing"
        );
    }

    #[test]
    fn cards_sit_in_each_configured_slot_and_stay_on_screen() {
        let surface = (900.0, 1000.0);
        for position in [
            CardPosition::TopLeft,
            CardPosition::TopRight,
            CardPosition::TopCenter,
            CardPosition::BottomLeft,
            CardPosition::BottomRight,
            CardPosition::BottomCenter,
        ] {
            let cards = cards_layout(surface, position);
            assert_eq!(cards.position, position);
            for rect in [cards.zoom, cards.history, cards.undo, cards.redo] {
                assert!(rect.x >= 0.0 && rect.y >= 0.0);
                assert!(rect.x + rect.w <= surface.0);
                assert!(rect.y + rect.h <= surface.1);
            }
            assert_eq!(cards.history.x - (cards.zoom.x + cards.zoom.w), TOOLBAR_GAP);
            if position.left() {
                assert_eq!(cards.zoom.x, TOOLBAR_MARGIN);
            }
            if position.top() {
                assert_eq!(cards.zoom.y, TOOLBAR_MARGIN);
            }
        }
    }

    #[test]
    fn the_history_cards_hit_only_when_their_action_is_available() {
        let mut renderer = Renderer::new();
        let mut toolbar = crate::render::tests::rail_for_legend();
        toolbar.can_undo = true;
        toolbar.can_redo = true;
        let surface = (900.0, 1000.0);
        let cards = cards_layout(surface, CardPosition::BottomRight);
        let centre = |r: Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let (x, y) = centre(cards.undo);
        assert_eq!(
            renderer.toolbar_hit_at(ToolbarPosition::Left, &toolbar, surface.0, surface.1, x, y),
            Some(ToolbarAction::Undo)
        );
        let (x, y) = centre(cards.redo);
        assert_eq!(
            renderer.toolbar_hit_at(ToolbarPosition::Left, &toolbar, surface.0, surface.1, x, y),
            Some(ToolbarAction::Redo)
        );
        toolbar.can_undo = false;
        let (x, y) = centre(cards.undo);
        assert_eq!(
            renderer.toolbar_hit_at(ToolbarPosition::Left, &toolbar, surface.0, surface.1, x, y),
            None
        );
    }

    #[test]
    fn short_rules_mark_the_rail_families() {
        assert!(separates(
            Some(ToolbarAction::Color(0)),
            Some(ToolbarAction::Tool(Tool::Pen))
        ));
        // The two swatches are one family: no rule between them, and one after the fill swatch.
        assert!(!separates(
            Some(ToolbarAction::Color(0)),
            Some(ToolbarAction::FillColor(None))
        ));
        assert!(separates(
            Some(ToolbarAction::FillColor(Some(1))),
            Some(ToolbarAction::Tool(Tool::Pen))
        ));
        assert!(!separates(
            Some(ToolbarAction::Color(0)),
            Some(ToolbarAction::Color(1))
        ));
        assert!(!separates(
            Some(ToolbarAction::Tool(Tool::Pen)),
            Some(ToolbarAction::Tool(Tool::Eraser))
        ));
        assert!(separates(
            Some(ToolbarAction::Boards),
            Some(ToolbarAction::More)
        ));
        assert!(!separates(
            Some(ToolbarAction::More),
            Some(ToolbarAction::Lock)
        ));
        assert!(!separates(
            Some(ToolbarAction::Tool(Tool::Pen)),
            Some(ToolbarAction::Size)
        ));
    }

    #[test]
    fn the_stroke_strip_shows_only_the_active_chip_until_opened() {
        let mut toolbar = crate::render::tests::rail_for_legend();
        let mut renderer = Renderer::new();
        let surface = (900.0, 1000.0);
        let closed = renderer.toolbar_pill(&toolbar, surface, ToolbarPosition::Left);
        let colours = closed
            .controls
            .iter()
            .filter(|control| matches!(control.block.action, Some(ToolbarAction::Color(_))))
            .count();
        assert_eq!(colours, 1, "more than the active chip stayed on the rail");

        toolbar.open = Some(Palette::Stroke);
        let open = renderer.toolbar_pill(&toolbar, surface, ToolbarPosition::Left);
        let origin = ToolbarPosition::Left.origin(surface, open.column);
        let strip = palette_strip(&open, &toolbar, origin, ToolbarPosition::Left)
            .expect("the opened strip is missing");
        assert_eq!(strip.chips.len(), 4);
        let first = strip.chips[0].1;
        assert!(
            strip.plate.x >= origin.0 + TOOLBAR_BLOCK + TOOLBAR_PAD,
            "the strip overlaps the rail plate"
        );
        for (index, rect) in &strip.chips {
            assert_eq!(rect.y, first.y, "the colours are not one horizontal row");
            assert!(rect.x > first.x || *index == strip.chips[0].0);
            let x = rect.x + rect.w / 2.0;
            let y = rect.y + rect.h / 2.0;
            assert_eq!(
                renderer.toolbar_hit_at(
                    ToolbarPosition::Left,
                    &toolbar,
                    surface.0,
                    surface.1,
                    x,
                    y
                ),
                Some(ToolbarAction::Color(
                    index.expect("a stroke chip is a colour")
                ))
            );
        }
        // The gaps and padding are part of the open card too: only the card edge folds it.
        let gap = strip.chips[0].1.x + TOOLBAR_BLOCK + TOOLBAR_GAP / 2.0;
        let gap_y = strip.chips[0].1.y + TOOLBAR_BLOCK / 2.0;
        assert!(
            !strip
                .chips
                .iter()
                .any(|(_, rect)| rect.contains(gap, gap_y))
        );
        assert_eq!(
            renderer.toolbar_over_palette(&toolbar, surface.0, surface.1, gap, gap_y),
            Some(Palette::Stroke)
        );
        let corridor = origin.0 + TOOLBAR_BLOCK + TOOLBAR_PAD / 2.0;
        assert_eq!(
            renderer.toolbar_over_palette(&toolbar, surface.0, surface.1, corridor, gap_y),
            Some(Palette::Stroke)
        );
        assert_eq!(
            renderer.toolbar_over_palette(
                &toolbar,
                surface.0,
                surface.1,
                strip.plate.x - TOOLBAR_BLOCK,
                gap_y
            ),
            None
        );
    }

    /// The rail's cached layout is reused only when nothing that decides a block has changed. A fill
    /// pick repaints the fill swatch's face, and an open strip adds chips: both must miss the cache.
    #[test]
    fn the_rail_reopens_its_layout_for_a_fill_or_an_open_palette() {
        let rail = rail_for_legend();
        let mut filled = rail.clone();
        filled.fill = Some(2);
        assert!(
            !same_layout(&rail, &filled),
            "a fill pick reuses the old layout"
        );
        let mut opened = rail.clone();
        opened.open = Some(Palette::Fill);
        assert!(
            !same_layout(&rail, &opened),
            "an open strip reuses the old layout"
        );
    }

    /// The palette group is two swatches: the stroke colour in hand and the fill colour in hand. The
    /// fill one always has a face, and states that it holds no fill rather than holding a colour.
    #[test]
    fn the_palette_group_holds_a_stroke_and_a_fill_swatch() {
        let mut rail = rail_for_legend();
        let blocks = toolbar_blocks(&rail, 1000.0);
        assert_eq!(blocks.len(), 17, "a drawn block cannot be hit");
        assert_eq!(blocks[0].action, Some(ToolbarAction::Color(0)));
        assert_eq!(blocks[1].action, Some(ToolbarAction::FillColor(None)));
        assert_eq!(blocks[1].mark, Mark::Fill(None));
        assert_eq!(blocks[1].label, "no fill");
        assert!(!blocks[1].active, "an empty hand is accented");
        rail.fill = Some(1);
        let blocks = toolbar_blocks(&rail, 1000.0);
        assert_eq!(blocks[1].mark, Mark::Fill(Some(1)));
        assert_eq!(blocks[1].label, "fill colour 2");
        assert!(blocks[1].active, "a fill in hand carries no accent");
    }

    /// The fill strip is the five choices the swatch is not showing: the four other colours and the
    /// crossed-out square, which always comes last. A stroke strip has no such entry, because a stroke is
    /// always a colour.
    #[test]
    fn the_fill_strip_offers_four_colours_and_no_fill() {
        let mut toolbar = rail_for_legend();
        toolbar.fill = Some(0);
        toolbar.open = Some(Palette::Fill);
        let mut renderer = Renderer::new();
        let surface = (900.0, 1000.0);
        let pill = renderer.toolbar_pill(&toolbar, surface, ToolbarPosition::Left);
        let origin = ToolbarPosition::Left.origin(surface, pill.column);
        let strip = palette_strip(&pill, &toolbar, origin, ToolbarPosition::Left)
            .expect("the opened fill strip is missing");
        assert_eq!(strip.palette, Palette::Fill);
        assert_eq!(strip.chips.len(), 5);
        let picked: Vec<_> = strip.chips.iter().map(|(index, _)| *index).collect();
        assert_eq!(picked, vec![Some(1), Some(2), Some(3), Some(4), None]);
        for (index, rect) in &strip.chips {
            let hit = renderer.toolbar_hit_at(
                ToolbarPosition::Left,
                &toolbar,
                surface.0,
                surface.1,
                rect.x + rect.w / 2.0,
                rect.y + rect.h / 2.0,
            );
            assert_eq!(hit, Some(ToolbarAction::FillColor(*index)));
        }
        let gap = strip.chips[0].1.x + TOOLBAR_BLOCK + TOOLBAR_GAP / 2.0;
        assert_eq!(
            renderer.toolbar_over_palette(&toolbar, surface.0, surface.1, gap, strip.plate.y + 4.0),
            Some(Palette::Fill)
        );
        // The anchor is the fill swatch, not the stroke one: the card opens beside the block it belongs
        // to, one row along the rail past the stroke swatch it sits under.
        let stroke = rail_for_legend();
        let mut stroke_toolbar = stroke.clone();
        stroke_toolbar.open = Some(Palette::Stroke);
        let pill = renderer.toolbar_pill(&stroke_toolbar, surface, ToolbarPosition::Left);
        let origin = ToolbarPosition::Left.origin(surface, pill.column);
        let stroke_strip = palette_strip(&pill, &stroke_toolbar, origin, ToolbarPosition::Left)
            .expect("the opened stroke strip is missing");
        assert!(
            strip.plate.y > stroke_strip.plate.y,
            "the fill strip is not under its own swatch"
        );
    }

    /// The matched characters are painted in the accent, in the hit's own row: the one thing a search card
    /// shows that a plain list of names does not.
    #[test]
    fn the_matched_characters_of_a_hit_are_painted_in_the_accent() {
        let surface = (900.0, 900.0);
        let (w, h) = (surface.0 as u32, surface.1 as u32);
        let mut toolbar = rail_for_legend();
        toolbar.search = Some(crate::canvas::Search {
            query: crate::canvas::TextBuffer::new("milk"),
            hits: vec![crate::canvas::SearchHit {
                item: ItemId::Text(0),
                preview: "buy Milk and eggs".into(),
                at: 4,
                len: 4,
            }],
            // Focus on nothing, so the row under test is not accent-filled and the match's own ink is
            // the only accent in it.
            focus: 9,
            ..Default::default()
        });
        let mut renderer = Renderer::new();
        let pill = renderer.toolbar_pill(&toolbar, surface, ToolbarPosition::Left);
        let origin = ToolbarPosition::Left.origin(surface, pill.column);
        let row = pill
            .controls
            .iter()
            .find(|control| control.block.action == Some(ToolbarAction::SearchPick(0)))
            .expect("the hit has no row");
        // The row's own block is one square; its text runs across the whole card, so the band scanned is
        // the card's width at the row's height.
        let card = pill.panel.expect("the search card is not open");
        let card = ToolbarPosition::Left.place(origin, card);
        let rect = Rect {
            x: card.x,
            y: ToolbarPosition::Left
                .place(
                    origin,
                    RailRect {
                        along: row.along,
                        across: row.across,
                        along_extent: TOOLBAR_BLOCK,
                        across_extent: TOOLBAR_BLOCK,
                    },
                )
                .y,
            w: card.w,
            h: TOOLBAR_BLOCK,
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        renderer.render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            &Overlay {
                toolbar: Some(toolbar),
                ..Default::default()
            },
            None,
        );
        let mut accent = 0;
        for y in rect.y as u32..(rect.y + rect.h) as u32 {
            for x in rect.x as u32..(rect.x + rect.w) as u32 {
                let i = ((y * w + x) * 4) as usize;
                let (r, g, b) = (buf[i], buf[i + 1], buf[i + 2]);
                if b > 120 && b as u16 > r as u16 + 60 && g < 190 {
                    accent += 1;
                }
            }
        }
        assert!(
            accent > 4,
            "the matched characters are not in the accent ({accent})"
        );
    }

    /// The drawer's search row opens a card of its own: it must not be handled as a pick that closes the
    /// panel, or the card would be closed in the same call that opened it.
    #[test]
    fn the_search_row_is_not_a_pick_that_closes_a_panel() {
        assert!(
            picks_from_panel(ToolbarAction::Search),
            "the drawer owns the row"
        );
        assert!(!closes_panel_on_pick(ToolbarAction::Search));
    }

    /// `new board` names the board before it exists: the foot row reads the typed name while that edit is
    /// open, and the row's action is still the one that started it.
    #[test]
    fn the_foot_row_reads_the_name_a_new_board_is_given() {
        let mut rail = rail_for_legend();
        rail.boards = vec![crate::canvas::BoardRow {
            name: "office".into(),
            current: true,
        }];
        let rows = board_rows(&rail, 6);
        assert_eq!(rows.last().unwrap().action, Some(ToolbarAction::NewBoard));
        assert_eq!(row_label(&rail, rows.last().unwrap()), "new board");
        rail.rename = Some(crate::canvas::BoardEdit {
            index: 1,
            new: true,
            text: "garden".into(),
            cursor: 6,
            preedit: String::new(),
            caret: true,
            grow: 1.0,
        });
        let rows = board_rows(&rail, 6);
        assert_eq!(row_label(&rail, rows.last().unwrap()), "garden");
        // A rename of an existing board is the board's row, not the foot one.
        rail.rename = Some(crate::canvas::BoardEdit {
            index: 0,
            new: false,
            grow: 1.0,
            text: "shed".into(),
            cursor: 4,
            preedit: String::new(),
            caret: true,
        });
        let rows = board_rows(&rail, 6);
        assert_eq!(row_label(&rail, &rows[0]), "shed");
        assert_eq!(row_label(&rail, rows.last().unwrap()), "new board");
    }

    /// The panel's controls are told apart by where they are drawn, and the retry counts only while a
    /// failure is showing. This is the mapping the pointer takes: an I-beam over the field, a warm-up over
    /// every button.
    #[test]
    fn the_panel_tells_its_controls_apart_by_where_they_are() {
        let surface = (900.0, 900.0);
        let layout = ai_panel_layout(surface, None);
        let at = |rect: Rect| (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        let (x, y) = at(layout.input);
        assert_eq!(ai_button_in(&layout, None, x, y), Some(AiButton::Input));
        let (x, y) = at(layout.send);
        assert_eq!(ai_button_in(&layout, None, x, y), Some(AiButton::Send));
        let (x, y) = at(layout.view);
        assert_eq!(ai_button_in(&layout, None, x, y), Some(AiButton::View));
        let (x, y) = at(layout.close);
        assert_eq!(ai_button_in(&layout, None, x, y), Some(AiButton::Close));
        // Off the card is nothing; over the transcript is the panel but no control.
        assert_eq!(ai_button_in(&layout, None, 1.0, 1.0), None);
        let (x, y) = at(layout.log);
        assert_eq!(ai_button_in(&layout, None, x, y), None);
        // The retry is a control only where it is drawn.
        let retry = Rect {
            x: layout.log.x,
            y: layout.log.y,
            w: 20.0,
            h: 20.0,
        };
        let (x, y) = at(retry);
        assert_eq!(ai_button_in(&layout, None, x, y), None);
        assert_eq!(
            ai_button_in(&layout, Some(retry), x, y),
            Some(AiButton::Retry)
        );
    }

    /// The search lives in the drawer, beside `link text to board`, and states the key that opens it.
    #[test]
    fn the_drawer_holds_the_search_and_states_its_key() {
        let mut rail = rail_for_legend();
        rail.more = true;
        let rows = toolbar_blocks(&rail, 1000.0);
        let row = rows
            .iter()
            .find(|block| block.action == Some(ToolbarAction::Search))
            .expect("the drawer has no search row");
        assert!(row.label.ends_with("(/)"), "{}", row.label);
        assert_eq!(badge_of(ToolbarAction::Search), Some("/"));
        assert!(DRAWER.contains(&ToolbarAction::Search));
        // A typed query changes the card's rows, so it must miss the layout cache.
        let mut typed = rail.clone();
        typed.search = Some(crate::canvas::Search {
            query: crate::canvas::TextBuffer::new("milk"),
            ..Default::default()
        });
        assert!(
            !same_layout(&rail, &typed),
            "a typed query reuses the old layout"
        );
    }

    /// A bottom rail opens its cards away from the edge, so the fill strip — one chip wider than the
    /// stroke's — has to fit above the rail and inside the output on the edge where it could fall off.
    #[test]
    fn the_fill_strip_on_a_bottom_rail_opens_upward_and_inside_the_output() {
        let surface = (900.0, 400.0);
        let mut toolbar = rail_for_legend();
        toolbar.fill = Some(0);
        toolbar.open = Some(Palette::Fill);
        let mut renderer = Renderer::new();
        let pill = renderer.toolbar_pill(&toolbar, surface, ToolbarPosition::Bottom);
        let origin = ToolbarPosition::Bottom.origin(surface, pill.column);
        let strip = palette_strip(&pill, &toolbar, origin, ToolbarPosition::Bottom)
            .expect("the opened fill strip is missing");
        let control = pill
            .controls
            .iter()
            .find(|control| control.block.action == Some(ToolbarAction::FillColor(Some(0))))
            .expect("the fill swatch is not on the rail");
        let swatch = ToolbarPosition::Bottom.place(
            origin,
            RailRect {
                along: control.along,
                across: control.across,
                along_extent: TOOLBAR_BLOCK,
                across_extent: TOOLBAR_BLOCK,
            },
        );
        assert_eq!(strip.chips.len(), 5);
        assert!(
            strip.plate.y + strip.plate.h <= swatch.y,
            "the strip is not above the rail it belongs to"
        );
        assert!(
            strip.plate.y >= TOOLBAR_MARGIN,
            "the strip is off the top edge"
        );
        assert!(
            strip.plate.x >= TOOLBAR_MARGIN
                && strip.plate.x + strip.plate.w <= surface.0 - TOOLBAR_MARGIN,
            "the strip runs off the output: {strip:?}",
            strip = strip.plate
        );
        for (index, rect) in &strip.chips {
            assert_eq!(
                renderer.toolbar_hit_at(
                    ToolbarPosition::Bottom,
                    &toolbar,
                    surface.0,
                    surface.1,
                    rect.x + rect.w / 2.0,
                    rect.y + rect.h / 2.0,
                ),
                Some(ToolbarAction::FillColor(*index))
            );
        }
    }

    /// The fill swatch and the fill strip are painted, and the last chip is a crossed square rather than a
    /// colour: the one thing the rail could not say before. A colour chip is the palette colour itself.
    #[test]
    fn the_fill_swatch_and_its_strip_are_painted() {
        let surface = (900.0, 1000.0);
        let (w, h) = (surface.0 as u32, surface.1 as u32);
        let mut toolbar = rail_for_legend();
        toolbar.fill = Some(0);
        toolbar.open = Some(Palette::Fill);
        let mut renderer = Renderer::new();
        let pill = renderer.toolbar_pill(&toolbar, surface, ToolbarPosition::Left);
        let origin = ToolbarPosition::Left.origin(surface, pill.column);
        let strip = palette_strip(&pill, &toolbar, origin, ToolbarPosition::Left).unwrap();
        let mut buf = vec![0u8; (w * h * 4) as usize];
        renderer.render(
            &mut buf,
            w,
            h,
            1.0,
            View::default(),
            &Board::default(),
            &Overlay {
                toolbar: Some(toolbar.clone()),
                ..Default::default()
            },
            None,
        );
        let pixel = |buf: &Vec<u8>, x: f32, y: f32| -> [u8; 4] {
            let i = ((y as u32 * w + x as u32) * 4) as usize;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let colors = config::current().colors.clone();
        // The swatch on the rail is the same face as a chip, holding the colour in hand.
        let control = pill
            .controls
            .iter()
            .find(|control| control.block.action == Some(ToolbarAction::FillColor(Some(0))))
            .expect("the fill swatch is not on the rail");
        let swatch = ToolbarPosition::Left.place(
            origin,
            RailRect {
                along: control.along,
                across: control.across,
                along_extent: TOOLBAR_BLOCK,
                across_extent: TOOLBAR_BLOCK,
            },
        );
        assert_eq!(
            pixel(&buf, swatch.x + swatch.w / 2.0, swatch.y + swatch.h / 2.0),
            parse_hex(&colors[0]),
            "the fill swatch is not the colour in hand"
        );
        for (index, rect) in &strip.chips {
            let centre = pixel(&buf, rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            match index {
                Some(index) => {
                    let want = parse_hex(&colors[*index]);
                    assert_eq!(centre, want, "chip {index} is not its colour");
                }
                None => {
                    // The square is a wash of foreground, and the slash crosses it: the left middle is
                    // that wash, and the diagonal through the middle carries the lighter stroke.
                    let wash = pixel(&buf, rect.x + 6.0, rect.y + rect.h / 2.0);
                    assert!(
                        (40..120).contains(&wash[0]),
                        "the no-fill chip's wash is not a visible grey: {wash:?}"
                    );
                    let mut lighter = 0;
                    for step in 0..(rect.w as u32) {
                        let at = pixel(&buf, rect.x + step as f32, rect.y + step as f32);
                        if at[0] > wash[0] + 40 && at[1] > wash[1] + 40 && at[2] > wash[2] + 40 {
                            lighter += 1;
                        }
                    }
                    assert!(lighter > 2, "the no-fill chip carries no slash");
                }
            }
        }
    }
}
