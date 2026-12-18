//! The configuration file's settings reach the frame: the palette paints the rail's chips and the
//! note border is stroked at the thickness the file gives.
//!
//! This file has one test because the configuration is process-wide and loaded once: a second test
//! would race for the same `OnceLock` and the same environment variable.

use std::fs;

use sgraffito::canvas::{Board, Note, Overlay, Tool, Toolbar, View};
use sgraffito::render::Renderer;

#[test]
fn config_paints_the_palette_and_the_note_border() {
    let dir = std::env::temp_dir().join(format!("sgraffito-config-render-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("sgraffito")).unwrap();
    fs::write(
        dir.join("sgraffito/config.toml"),
        "border = 4\ncards = \"top left\"\nfont = \"  DejaVu Serif  \"\ncolors = [\"#010203\", \"#0a0b0c\", \"#0d0e0f\", \"#101112\", \"#131415\"]\n",
    )
    .unwrap();
    // SAFETY: this test binary has no other test and no other thread that reads the environment.
    unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };

    let config = sgraffito::config::init();
    assert_eq!(config.border, 4.0);
    assert_eq!(config.colors[0], "#010203", "the file was not loaded");
    assert_eq!(config.cards, sgraffito::config::CardPosition::TopLeft);
    assert_eq!(
        config.font, "DejaVu Serif",
        "the font family was not trimmed"
    );

    // The rail's first chip is filled with the configured colour.
    let (w, h) = (500u32, 400u32);
    let mut toolbar_frame = vec![0u8; (w * h * 4) as usize];
    let toolbar = Overlay {
        toolbar: Some(Toolbar {
            tool: Tool::Pen,
            color: config.colors[0].clone(),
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
            backdrop: sgraffito::canvas::Backdrop::Black,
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
        }),
        ..Default::default()
    };
    Renderer::new().render(
        &mut toolbar_frame,
        w,
        h,
        1.0,
        View::default(),
        &Board::default(),
        &toolbar,
        None,
    );
    let painted = toolbar_frame
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[0] == 1 && pixel[1] == 2 && pixel[2] == 3);
    assert!(painted, "the configured chip colour is not on the rail");

    // A note's border is `border` logical pixels thick. The note is white, so its ink is the dark
    // one; a one-pixel default would leave one pixel in from the edge white.
    let (w, h) = (200u32, 200u32);
    let mut note_frame = vec![0u8; (w * h * 4) as usize];
    let board = Board {
        notes: vec![Note::new(20.0, 20.0, "#ffffff", "2026/11/18".into())],
        ..Default::default()
    };
    Renderer::new().render(
        &mut note_frame,
        w,
        h,
        1.0,
        View::default(),
        &board,
        &Overlay::default(),
        None,
    );
    let at = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        [note_frame[i], note_frame[i + 1], note_frame[i + 2]]
    };
    assert!(
        at(21, 60).iter().all(|channel| *channel < 100),
        "the note border is not four pixels thick: {:?}",
        at(21, 60)
    );
    assert!(
        at(30, 60).iter().all(|channel| *channel > 200),
        "the note's fill is not white: {:?}",
        at(30, 60)
    );

    fs::remove_dir_all(&dir).unwrap();
}

/// The `[ai]` table is read by `load_from`, which takes its path and touches no process-wide state, so
/// this test can run beside the one above.
#[test]
fn the_ai_table_is_read_and_its_key_is_never_printed() {
    let dir = std::env::temp_dir().join(format!("sgraffito-ai-config-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");

    fs::write(
        &path,
        "[ai]\nbase_url = \"  http://127.0.0.1:8765  \"\nmodel = \"  test  \"\napi_key = \"  sk-secret  \"\ntimeout_secs = 30\n",
    )
    .unwrap();
    let config = sgraffito::config::load_from(&path);
    assert_eq!(config.ai.base_url, "http://127.0.0.1:8765", "trimmed");
    assert_eq!(config.ai.model, "test");
    assert_eq!(config.ai.api_key, "sk-secret");
    assert_eq!(config.ai.timeout, std::time::Duration::from_secs(30));
    let printed = format!("{config:?}");
    assert!(
        !printed.contains("sk-secret"),
        "the key was printed: {printed}"
    );
    assert!(
        printed.contains("<set>"),
        "the key is not even marked: {printed}"
    );

    // A timeout that is not a positive number keeps the default; one out of range is clamped.
    fs::write(&path, "[ai]\ntimeout_secs = -4\n").unwrap();
    assert_eq!(
        sgraffito::config::load_from(&path).ai.timeout,
        std::time::Duration::from_secs(180)
    );
    fs::write(&path, "[ai]\ntimeout_secs = 3600\n").unwrap();
    assert_eq!(
        sgraffito::config::load_from(&path).ai.timeout,
        std::time::Duration::from_secs(600)
    );

    // An empty model stays empty in the file's terms; resolution is what turns it into the default.
    fs::write(&path, "[ai]\nmodel = \"\"\n").unwrap();
    let config = sgraffito::config::load_from(&path);
    assert!(config.ai.model.is_empty());
    assert_eq!(
        config.ai.timeout,
        std::time::Duration::from_secs(180),
        "an omitted timeout is the default"
    );

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_ai_key_sources_are_read_and_the_command_output_is_trimmed() {
    let dir = std::env::temp_dir().join(format!("sgraffito-ai-key-sources-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");

    fs::write(
        &path,
        "[ai]\napi_key = \"  sk-plain  \"\napi_key_env = \"  API_KEYS  \"\napi_key_command = \"  echo sk-$((40+2))  \"\n",
    )
    .unwrap();
    let config = sgraffito::config::load_from(&path);
    assert_eq!(config.ai.api_key_env, "API_KEYS");
    assert_eq!(
        config.ai.api_key_from_command, "sk-42",
        "shell command output is trimmed and runs through sh"
    );
    assert_eq!(config.ai.api_key, "sk-plain");
    let printed = format!("{config:?}");
    assert!(!printed.contains("sk-42"), "command key printed: {printed}");
    assert!(
        !printed.contains("sk-plain"),
        "plaintext key printed: {printed}"
    );

    // Empty, failing and whitespace-only commands leave no command key, and plaintext survives.
    for (command, why) in [
        ("true", "empty output"),
        ("exit 3", "non-zero exit"),
        ("printf '   '", "whitespace-only output"),
    ] {
        fs::write(
            &path,
            format!("[ai]\napi_key = \"sk-plain\"\napi_key_command = {command:?}\n"),
        )
        .unwrap();
        let config = sgraffito::config::load_from(&path);
        assert_eq!(config.ai.api_key_from_command, "", "{why}");
        assert_eq!(config.ai.api_key, "sk-plain", "{why}");
        let printed = format!("{config:?}");
        assert!(
            !printed.contains("sk-"),
            "a key was printed for {why}: {printed}"
        );
    }

    // A command that fails after printing a key must not leak it through the config either.
    fs::write(
        &path,
        "[ai]\napi_key_command = \"echo sk-command-secret; exit 1\"\n",
    )
    .unwrap();
    let config = sgraffito::config::load_from(&path);
    assert_eq!(config.ai.api_key_from_command, "");
    let printed = format!("{config:?}");
    assert!(!printed.contains("sk-command-secret"), "{printed}");

    fs::remove_dir_all(&dir).unwrap();
}
