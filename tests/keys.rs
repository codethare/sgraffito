use sgraffito::ai::Scope;
use sgraffito::app::{MAX_PASTE_BYTES, Tool, read_selection, text_mime};
use sgraffito::canvas::Caret;
use sgraffito::canvas::ToolbarAction;
use sgraffito::input::{
    BoardListKey, EditAction, RenameKey, SearchKey, ai_scope_for_keysym, batch_changes,
    board_list_key, bytes_to_delete, color_for_keysym, edit_action, panel_action_for_keysym,
    rename_key, search_key, size_step_for_keysym, tool_for_keysym, wants_sampling,
};
use smithay_client_toolkit::seat::keyboard::Keysym;

#[test]
fn maps_letters_to_tools_both_cases() {
    assert_eq!(tool_for_keysym(Keysym::p), Some(Tool::Pen));
    assert_eq!(tool_for_keysym(Keysym::P), Some(Tool::Pen));
    assert_eq!(tool_for_keysym(Keysym::e), Some(Tool::Eraser));
    assert_eq!(tool_for_keysym(Keysym::b), Some(Tool::Bucket));
    assert_eq!(tool_for_keysym(Keysym::B), Some(Tool::Bucket));
    assert_eq!(tool_for_keysym(Keysym::t), Some(Tool::Text));
    assert_eq!(tool_for_keysym(Keysym::v), Some(Tool::Selection));
    assert_eq!(tool_for_keysym(Keysym::V), Some(Tool::Selection));
    assert_eq!(tool_for_keysym(Keysym::s), None);
    assert_eq!(tool_for_keysym(Keysym::S), None);
    assert_eq!(tool_for_keysym(Keysym::o), Some(Tool::Circle));
    assert_eq!(tool_for_keysym(Keysym::r), Some(Tool::Rect));
    assert_eq!(tool_for_keysym(Keysym::d), Some(Tool::Diamond));
    assert_eq!(tool_for_keysym(Keysym::l), Some(Tool::Line));
    assert_eq!(tool_for_keysym(Keysym::a), Some(Tool::Arrow));
    assert_eq!(tool_for_keysym(Keysym::A), Some(Tool::Arrow));
    assert_eq!(tool_for_keysym(Keysym::x), None);
}

#[test]
fn v_selects_and_s_no_longer_does() {
    // Select moved to `V`; `S` is no longer another way in, and no tool names it.
    assert_eq!(tool_for_keysym(Keysym::v), Some(Tool::Selection));
    assert_eq!(tool_for_keysym(Keysym::V), Some(Tool::Selection));
    assert_eq!(tool_for_keysym(Keysym::s), None);
    assert_eq!(tool_for_keysym(Keysym::S), None);
    assert_eq!(Tool::Selection.key(), "V");
    // `Ctrl+V` remains the text paste: the paste is decided before the tool map is reached, and
    // the edit action knows the chord too.
    assert_eq!(edit_action(Keysym::v, true, false), EditAction::Paste);
    assert_eq!(edit_action(Keysym::V, true, false), EditAction::Paste);
}

#[test]
fn maps_digits_to_palette_indices() {
    assert_eq!(color_for_keysym(Keysym::_1), Some(0));
    assert_eq!(color_for_keysym(Keysym::_5), Some(4));
    assert_eq!(color_for_keysym(Keysym::_6), None);
}

#[test]
fn drops_subpixel_jitter_but_keeps_real_motion() {
    assert!(!wants_sampling([10.0, 10.0], [10.0, 10.0]));
    assert!(!wants_sampling([10.0, 10.0], [10.5, 10.0]));
    assert!(wants_sampling([10.0, 10.0], [11.0, 10.0]));
    assert!(wants_sampling([10.0, 10.0], [10.0, 12.0]));
}

#[test]
fn maps_brackets_to_size_directions() {
    assert_eq!(size_step_for_keysym(Keysym::bracketleft), Some(-1.0));
    assert_eq!(size_step_for_keysym(Keysym::bracketright), Some(1.0));
    assert_eq!(size_step_for_keysym(Keysym::p), None);
}

#[test]
fn a_focused_escape_only_ends_the_text_edit() {
    // Escape ends the text box, focused or not, preedit or not; the daemon locks on the next one.
    assert_eq!(
        edit_action(Keysym::Escape, false, false),
        EditAction::EndText
    );
    assert_eq!(
        edit_action(Keysym::Escape, false, true),
        EditAction::EndText
    );
    assert_eq!(
        edit_action(Keysym::Escape, true, false),
        EditAction::EndText
    );
}

#[test]
fn a_preedit_gives_the_input_method_every_key_but_escape() {
    for keysym in [
        Keysym::BackSpace,
        Keysym::Return,
        Keysym::p,
        Keysym::_1,
        Keysym::Left,
        Keysym::v,
    ] {
        assert_eq!(edit_action(keysym, false, true), EditAction::InputMethod);
        assert_eq!(edit_action(keysym, true, true), EditAction::InputMethod);
    }
    assert_eq!(
        edit_action(Keysym::BackSpace, false, false),
        EditAction::Backspace
    );
    assert_eq!(
        edit_action(Keysym::Return, false, false),
        EditAction::Newline
    );
    assert_eq!(edit_action(Keysym::p, false, false), EditAction::Local);
}

#[test]
fn the_arrow_keys_move_the_caret() {
    for (keysym, caret) in [
        (Keysym::Left, Caret::Left),
        (Keysym::Right, Caret::Right),
        (Keysym::Up, Caret::Up),
        (Keysym::Down, Caret::Down),
    ] {
        assert_eq!(edit_action(keysym, false, false), EditAction::Move(caret));
    }
}

#[test]
fn control_v_pastes_and_control_c_copies_the_selected_text() {
    assert_eq!(edit_action(Keysym::v, true, false), EditAction::Paste);
    assert_eq!(edit_action(Keysym::V, true, false), EditAction::Paste);
    assert_eq!(edit_action(Keysym::c, true, false), EditAction::Copy);
    assert_eq!(edit_action(Keysym::C, true, false), EditAction::Copy);
    // Without Control they are text; with it, anything else is left to the ordinary path.
    assert_eq!(edit_action(Keysym::v, false, false), EditAction::Local);
    assert_eq!(edit_action(Keysym::c, false, false), EditAction::Local);
    assert_eq!(edit_action(Keysym::x, true, false), EditAction::Local);
}

#[test]
fn the_clipboard_mime_preference_is_utf8_first() {
    let offered = |mimes: &[&str]| mimes.iter().map(|m| (*m).to_string()).collect::<Vec<_>>();
    assert_eq!(
        text_mime(&offered(&["text/plain;charset=utf-8", "UTF8_STRING"])).as_deref(),
        Some("text/plain;charset=utf-8")
    );
    assert_eq!(
        text_mime(&offered(&["UTF8_STRING", "text/plain"])).as_deref(),
        Some("UTF8_STRING")
    );
    assert_eq!(
        text_mime(&offered(&["text/plain", "image/png"])).as_deref(),
        Some("text/plain")
    );
    // A selection with no plain text is not pasteable.
    assert_eq!(text_mime(&offered(&["image/png"])), None);
    assert_eq!(text_mime(&[]), None);
}

#[test]
fn a_pasted_selection_loses_its_carriage_returns() {
    assert_eq!(read_selection(&b"one\r\ntwo\rthree"[..]), "one\ntwothree");
    // Invalid UTF-8 is replaced rather than dropped, so the box keeps a character for it.
    assert_eq!(read_selection(&[0xff, b'a'][..]), "\u{fffd}a");
    // The read is capped: a selection cannot grow the box without bound.
    let huge = vec![b'x'; (MAX_PASTE_BYTES + 16) as usize];
    assert_eq!(read_selection(&huge[..]).len(), MAX_PASTE_BYTES as usize);
}

#[test]
fn delete_length_excludes_the_preedit() {
    // 6 bytes of committed text and an empty preedit: all six go.
    assert_eq!(bytes_to_delete(6, 0), 6);
    // The same request with a 3-byte preedit: only the committed part is dropped.
    assert_eq!(bytes_to_delete(6, 3), 3);
    // A request shorter than the preedit never deletes committed content.
    assert_eq!(bytes_to_delete(2, 6), 0);
}

#[test]
fn each_tool_has_its_own_pointer_shape() {
    use sgraffito::app::{handle_cursor, tool_cursor};
    use sgraffito::canvas::Handle;
    use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
    // The shapes have to differ, or a tool change would not show on the pointer.
    assert_eq!(tool_cursor(Tool::Pen), Shape::Crosshair);
    assert_eq!(tool_cursor(Tool::Text), Shape::Text);
    assert_ne!(tool_cursor(Tool::Eraser), tool_cursor(Tool::Pen));
    assert_ne!(tool_cursor(Tool::Eraser), tool_cursor(Tool::Text));
    // The selection tool creates nothing, so it keeps the plain arrow until the pointer is over
    // something a press would act on.
    assert_eq!(tool_cursor(Tool::Selection), Shape::Default);
    // Every tool that draws where the pointer is gets the crosshair, the shape tools included.
    for tool in [
        Tool::Circle,
        Tool::Rect,
        Tool::Diamond,
        Tool::Line,
        Tool::Arrow,
    ] {
        assert_eq!(tool_cursor(tool), Shape::Crosshair, "{tool:?}");
    }
    assert_eq!(handle_cursor(Handle::Se), Shape::NwseResize);
    assert_eq!(handle_cursor(Handle::Nw), Shape::NwseResize);
    assert_eq!(handle_cursor(Handle::Ne), Shape::NeswResize);
    assert_eq!(handle_cursor(Handle::Sw), Shape::NeswResize);
    assert_eq!(handle_cursor(Handle::E), Shape::EwResize);
    assert_eq!(handle_cursor(Handle::W), Shape::EwResize);
    assert_eq!(handle_cursor(Handle::N), Shape::NsResize);
    assert_eq!(handle_cursor(Handle::S), Shape::NsResize);
}

#[test]
fn only_delete_removes_a_selection() {
    use sgraffito::input::deletes_selection;
    assert!(deletes_selection(Keysym::Delete));
    assert!(deletes_selection(Keysym::KP_Delete));
    // `Backspace` deletes a character inside a text box: it must not delete a cluster outside one.
    assert!(!deletes_selection(Keysym::BackSpace));
    assert!(!deletes_selection(Keysym::d));
    assert!(!deletes_selection(Keysym::Escape));
}

#[test]
fn the_hand_tool_has_its_own_key() {
    assert_eq!(tool_for_keysym(Keysym::h), Some(Tool::Hand));
    assert_eq!(tool_for_keysym(Keysym::H), Some(Tool::Hand));
}

#[test]
fn the_two_finger_swipe_pans_and_the_wheel_zooms() {
    use sgraffito::input::{AxisIntent, axis_intent};
    use wayland_client::protocol::wl_pointer::AxisSource;
    // The protocol's own source is what tells them apart, so nothing has to be guessed.
    assert_eq!(axis_intent(Some(AxisSource::Finger)), AxisIntent::Pan);
    assert_eq!(axis_intent(Some(AxisSource::Wheel)), AxisIntent::Zoom);
    // A source neither of them — a smooth axis, a tilt, or a compositor that sends none — is left
    // alone rather than guessed at.
    assert_eq!(
        axis_intent(Some(AxisSource::Continuous)),
        AxisIntent::Ignore
    );
    assert_eq!(axis_intent(None), AxisIntent::Ignore);
}

#[test]
fn one_wheel_notch_is_exactly_one_zoom_step() {
    use sgraffito::canvas::ZOOM_STEP;
    use sgraffito::input::zoom_factor;
    use smithay_client_toolkit::seat::pointer::AxisScroll;
    let notch = |value120: i32| AxisScroll {
        value120,
        ..Default::default()
    };
    let none = AxisScroll::default();
    // A classic wheel's notch.
    assert!((zoom_factor(notch(120), none) - ZOOM_STEP).abs() < 0.0001);
    // Backwards is the reciprocal, so a notch in and a notch out return to where you were.
    assert!((zoom_factor(notch(-120), none) * ZOOM_STEP - 1.0).abs() < 0.0001);
    // A high-resolution wheel's fraction of a notch.
    assert!((zoom_factor(notch(60), none) - ZOOM_STEP.sqrt()).abs() < 0.0001);
    // Nothing to zoom about.
    assert_eq!(zoom_factor(none, none), 1.0);
    // A wheel that only reports steps, the way older compositors send it.
    let steps = AxisScroll {
        discrete: -3,
        ..Default::default()
    };
    assert!((zoom_factor(steps, none) - ZOOM_STEP.powi(-3)).abs() < 0.0001);
}

#[test]
fn the_drawer_and_the_backdrop_have_their_own_keys() {
    use sgraffito::canvas::ToolbarAction;
    use sgraffito::input::panel_action_for_keysym;
    assert_eq!(
        panel_action_for_keysym(Keysym::m, false),
        Some(ToolbarAction::More)
    );
    assert_eq!(
        panel_action_for_keysym(Keysym::M, false),
        Some(ToolbarAction::More)
    );
    // `B` is the bucket; the backdrop keeps the mnemonic on `Shift+B`.
    assert_eq!(
        panel_action_for_keysym(Keysym::b, true),
        Some(ToolbarAction::Scrim)
    );
    assert_eq!(
        panel_action_for_keysym(Keysym::B, true),
        Some(ToolbarAction::Scrim)
    );
    assert_eq!(panel_action_for_keysym(Keysym::b, false), None);
    assert_eq!(tool_for_keysym(Keysym::b), Some(Tool::Bucket));
    // They collide with nothing else: no colour or size key is either of them.
    for keysym in [Keysym::m, Keysym::b] {
        assert_eq!(color_for_keysym(keysym), None);
        assert_eq!(size_step_for_keysym(keysym), None);
    }
}

#[test]
fn the_arrows_move_what_is_held() {
    use sgraffito::input::{Nav, nav_action};
    assert_eq!(
        nav_action(Keysym::Right, false),
        Some(Nav::Nudge {
            dx: 1,
            dy: 0,
            far: false
        })
    );
    assert_eq!(
        nav_action(Keysym::Left, true),
        Some(Nav::Nudge {
            dx: -1,
            dy: 0,
            far: true
        })
    );
    assert_eq!(
        nav_action(Keysym::Up, false),
        Some(Nav::Nudge {
            dx: 0,
            dy: -1,
            far: false
        })
    );
    assert_eq!(
        nav_action(Keysym::Down, true),
        Some(Nav::Nudge {
            dx: 0,
            dy: 1,
            far: true
        })
    );
    // Nothing else moves anything: a letter is a tool's, a digit is a colour's.
    assert_eq!(nav_action(Keysym::h, false), None);
    assert_eq!(nav_action(Keysym::_1, false), None);
}

#[test]
fn tab_walks_the_selection_and_shift_turns_it_around() {
    use sgraffito::input::{Nav, nav_action};
    assert_eq!(
        nav_action(Keysym::Tab, false),
        Some(Nav::Cycle { forward: true })
    );
    assert_eq!(
        nav_action(Keysym::Tab, true),
        Some(Nav::Cycle { forward: false })
    );
    // A layout that sends `Shift+Tab` as its own keysym walks backward whatever the modifier says.
    assert_eq!(
        nav_action(Keysym::ISO_Left_Tab, false),
        Some(Nav::Cycle { forward: false })
    );
}

#[test]
fn the_keyboard_zooms_and_has_a_way_back() {
    use sgraffito::input::{Nav, nav_action};
    for keysym in [Keysym::plus, Keysym::equal, Keysym::KP_Add] {
        assert_eq!(nav_action(keysym, false), Some(Nav::Zoom { dir: 1 }));
    }
    for keysym in [Keysym::minus, Keysym::KP_Subtract] {
        assert_eq!(nav_action(keysym, false), Some(Nav::Zoom { dir: -1 }));
    }
    assert_eq!(nav_action(Keysym::_0, false), Some(Nav::ResetView));
    // The colours are `1`-`5`; only `0` is the view's.
    for keysym in [Keysym::_1, Keysym::_5] {
        assert_eq!(nav_action(keysym, false), None);
    }
}

#[test]
fn enter_opens_what_is_held() {
    use sgraffito::input::{Nav, nav_action};
    assert_eq!(nav_action(Keysym::Return, false), Some(Nav::Open));
    assert_eq!(nav_action(Keysym::KP_Enter, false), Some(Nav::Open));
    // It is the only key that opens a box, and it is not a tool key.
    assert_eq!(tool_for_keysym(Keysym::Return), None);
}

#[test]
fn only_the_movement_keys_repeat() {
    use sgraffito::input::{Nav, nav_action};
    for keysym in [Keysym::Left, Keysym::Right, Keysym::Up, Keysym::Down] {
        assert!(nav_action(keysym, false).unwrap().repeats(), "{keysym:?}");
    }
    // A held key that walked the cancel stages, the selection or the view would be an accident.
    for keysym in [
        Keysym::Tab,
        Keysym::Escape,
        Keysym::Return,
        Keysym::_0,
        Keysym::plus,
    ] {
        assert!(
            nav_action(keysym, false).is_none_or(|nav| !nav.repeats()),
            "{keysym:?}"
        );
    }
    assert!(!Nav::ResetView.repeats());
}

#[test]
fn the_canvas_keys_collide_with_no_existing_shortcut() {
    use sgraffito::input::nav_action;
    for keysym in [
        Keysym::Tab,
        Keysym::ISO_Left_Tab,
        Keysym::Left,
        Keysym::Right,
        Keysym::Up,
        Keysym::Down,
        Keysym::plus,
        Keysym::equal,
        Keysym::minus,
        Keysym::_0,
        Keysym::Return,
    ] {
        assert!(nav_action(keysym, false).is_some(), "{keysym:?}");
        assert_eq!(tool_for_keysym(keysym), None, "{keysym:?}");
        assert_eq!(color_for_keysym(keysym), None, "{keysym:?}");
        assert_eq!(size_step_for_keysym(keysym), None, "{keysym:?}");
        assert_eq!(
            sgraffito::input::panel_action_for_keysym(keysym, false),
            None,
            "{keysym:?}"
        );
        assert!(!sgraffito::input::deletes_selection(keysym), "{keysym:?}");
    }
}

#[test]
fn s_spaces_the_selection_and_collides_with_nothing() {
    use sgraffito::input::{spaces_selection, tool_for_keysym};
    for keysym in [Keysym::s, Keysym::S] {
        assert!(spaces_selection(keysym), "{keysym:?}");
        assert_eq!(tool_for_keysym(keysym), None, "{keysym:?}");
        assert_eq!(color_for_keysym(keysym), None, "{keysym:?}");
        assert_eq!(size_step_for_keysym(keysym), None, "{keysym:?}");
        assert_eq!(
            sgraffito::input::panel_action_for_keysym(keysym, false),
            None,
            "{keysym:?}"
        );
        assert_eq!(
            sgraffito::input::panel_action_for_keysym(keysym, true),
            None,
            "Shift+{keysym:?}"
        );
        assert!(!sgraffito::input::deletes_selection(keysym), "{keysym:?}");
        assert_eq!(
            sgraffito::input::nav_action(keysym, false),
            None,
            "{keysym:?}"
        );
    }
    // Every other single letter that arms a tool or opens a panel stays where it is.
    assert!(!spaces_selection(Keysym::d) && !spaces_selection(Keysym::v));
}

#[test]
fn a_focused_text_box_keeps_its_own_keys() {
    use sgraffito::input::EditAction;
    // What the box's own map says the canvas keys are: the arrows are the caret's and `Enter` is a
    // newline, which is why the canvas map is only reached with no box focused.
    assert_eq!(
        edit_action(Keysym::Left, false, false),
        EditAction::Move(Caret::Left)
    );
    assert_eq!(
        edit_action(Keysym::Down, false, false),
        EditAction::Move(Caret::Down)
    );
    assert_eq!(
        edit_action(Keysym::Return, false, false),
        EditAction::Newline
    );
    assert_eq!(edit_action(Keysym::Tab, false, false), EditAction::Local);
}

/// The boards panel and the mode that shares one board across screens have their own keys, and neither
/// collides with a tool, a colour or a size.
#[test]
fn the_boards_panel_and_the_shared_mode_have_their_own_keys() {
    use sgraffito::canvas::ToolbarAction;
    use sgraffito::input::panel_action_for_keysym;
    for (keysym, action) in [
        (Keysym::c, ToolbarAction::Boards),
        (Keysym::C, ToolbarAction::Boards),
        (Keysym::f, ToolbarAction::Shared),
        (Keysym::F, ToolbarAction::Shared),
    ] {
        assert_eq!(panel_action_for_keysym(keysym, false), Some(action));
        assert_eq!(tool_for_keysym(keysym), None);
        assert_eq!(color_for_keysym(keysym), None);
        assert_eq!(size_step_for_keysym(keysym), None);
    }
}

#[test]
fn a_rename_commits_on_enter_and_cancels_on_escape() {
    // `ok` is false while a modifier is held: a chord is not text.
    assert_eq!(rename_key(Keysym::Return, true), RenameKey::Commit);
    assert_eq!(rename_key(Keysym::Escape, true), RenameKey::Cancel);
    assert_eq!(rename_key(Keysym::BackSpace, true), RenameKey::Buffer);
    assert_eq!(rename_key(Keysym::V, true), RenameKey::Buffer);
    assert_eq!(rename_key(Keysym::Left, true), RenameKey::Buffer);
    assert_eq!(rename_key(Keysym::Right, true), RenameKey::Buffer);
    assert_eq!(
        rename_key(Keysym::Up, true),
        RenameKey::Ignore,
        "a name is one line: up and down have nowhere to go"
    );
    assert_eq!(rename_key(Keysym::p, true), RenameKey::Buffer);
    assert_eq!(rename_key(Keysym::p, false), RenameKey::Ignore);
}

#[test]
fn the_open_board_list_has_its_own_d_r_n_keys() {
    assert_eq!(board_list_key(Keysym::d), Some(BoardListKey::Delete));
    assert_eq!(board_list_key(Keysym::D), Some(BoardListKey::Delete));
    assert_eq!(board_list_key(Keysym::r), Some(BoardListKey::Rename));
    assert_eq!(board_list_key(Keysym::R), Some(BoardListKey::Rename));
    assert_eq!(board_list_key(Keysym::n), Some(BoardListKey::New));
    assert_eq!(board_list_key(Keysym::N), Some(BoardListKey::New));
    assert_eq!(board_list_key(Keysym::v), None);
}

/// `I` opens the AI panel, and the drawer is where its control lives: the key and the rail have to agree,
/// because the rail's block states the key that does the same thing.
/// The search's own four keys, and the one that opens it. Everything else belongs to the field: it is a
/// text row, so `/` typed inside it is a character, not a second toggle.
#[test]
fn the_search_takes_its_own_keys_and_slash_opens_it() {
    assert_eq!(
        panel_action_for_keysym(Keysym::slash, false),
        Some(ToolbarAction::Search)
    );
    assert_eq!(
        panel_action_for_keysym(Keysym::slash, true),
        Some(ToolbarAction::Search)
    );
    assert_eq!(search_key(Keysym::Up), Some(SearchKey::Up));
    assert_eq!(search_key(Keysym::Down), Some(SearchKey::Down));
    assert_eq!(search_key(Keysym::Return), Some(SearchKey::Pick));
    assert_eq!(search_key(Keysym::KP_Enter), Some(SearchKey::Pick));
    assert_eq!(search_key(Keysym::Escape), Some(SearchKey::Close));
    assert_eq!(search_key(Keysym::a), None);
    assert_eq!(search_key(Keysym::slash), None);
    assert_eq!(search_key(Keysym::BackSpace), None);
}

#[test]
fn i_opens_the_ai_panel_from_the_drawer() {
    assert_eq!(
        panel_action_for_keysym(Keysym::i, false),
        Some(ToolbarAction::Ai)
    );
    assert_eq!(
        panel_action_for_keysym(Keysym::I, false),
        Some(ToolbarAction::Ai)
    );
    assert_eq!(sgraffito::render::DRAWER[0], ToolbarAction::Ai);
    assert!(sgraffito::render::DRAWER.contains(&ToolbarAction::Ai));
    assert_eq!(
        sgraffito::render::DRAWER.len(),
        7,
        "one row per drawer control"
    );
}

#[test]
fn an_input_method_batch_that_carries_nothing_changes_nothing() {
    // An IME that answers every commit with an empty `done` must not cost a repaint or another commit:
    // the panel keeps a text-input session enabled whenever it is open, so a batch that redraws and
    // re-commits would answer itself forever.
    assert!(!batch_changes("", "", "", None));
    assert!(!batch_changes("", "", "", Some((0, 0))));
    assert!(!batch_changes("nihao", "nihao", "", None));
    // A preedit appearing, changing or clearing is a change, and so is text to insert or delete.
    assert!(batch_changes("", "n", "", None));
    assert!(batch_changes("nihao", "", "", None));
    assert!(batch_changes("ni", "nihao", "", None));
    assert!(batch_changes("", "", "你", None));
    assert!(batch_changes("ni", "ni", "", Some((2, 0))));
}

#[test]
fn i_and_shift_i_open_isolated_conversations() {
    // The board's own conversation and the selection's are told apart by the modifier alone, which is
    // the split `Shift+B` already uses for the backdrop.
    assert_eq!(ai_scope_for_keysym(Keysym::i, false), Some(Scope::Board));
    assert_eq!(ai_scope_for_keysym(Keysym::I, true), Some(Scope::Selection));
    // Caps lock sends `I` with no shift held: that is the board's panel, not a surprise second window.
    assert_eq!(ai_scope_for_keysym(Keysym::I, false), Some(Scope::Board));
    assert_eq!(ai_scope_for_keysym(Keysym::p, true), None);
}

#[test]
fn shift_arrows_extend_a_text_selection_and_ctrl_c_copies_it() {
    use sgraffito::input::{EditAction, edit_action_with_shift};
    for (keysym, caret) in [
        (Keysym::Left, Caret::Left),
        (Keysym::Right, Caret::Right),
        (Keysym::Up, Caret::Up),
        (Keysym::Down, Caret::Down),
    ] {
        assert_eq!(
            edit_action_with_shift(keysym, false, true, false),
            EditAction::Select(caret),
            "{keysym:?}"
        );
        assert_eq!(
            edit_action_with_shift(keysym, false, false, false),
            EditAction::Move(caret),
            "{keysym:?}"
        );
    }
    assert_eq!(
        edit_action_with_shift(Keysym::c, true, false, false),
        EditAction::Copy
    );
    assert_eq!(
        edit_action_with_shift(Keysym::C, true, true, false),
        EditAction::Copy
    );
    assert_eq!(
        edit_action_with_shift(Keysym::v, true, false, false),
        EditAction::Paste
    );
    assert_eq!(
        edit_action_with_shift(Keysym::Left, false, true, true),
        EditAction::InputMethod,
        "a preedit owns its keys"
    );
    assert_eq!(
        edit_action_with_shift(Keysym::Escape, false, true, true),
        EditAction::EndText
    );
}
