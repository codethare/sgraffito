//! The AI panel's non-UI half: endpoint resolution, the Mermaid slice it understands, and the layout it
//! commits. Nothing here needs a compositor, a network or a key.

use std::collections::HashMap;
use std::time::Duration;

use sgraffito::ai::{
    AiSettings, Dir, MAX_MINDMAP_NODES, MapKind, MindNode, Syntax, extract_mermaid, fit_kind,
    inferred_kind, layout_hint, layout_mindmap, next_view, parse_diagram, parse_mindmap,
    resolve_with, status_message, view_cycle,
};
use sgraffito::canvas::{Board, ShapeKind};
use sgraffito::config::{AiConfig, Config, DEFAULT_AI_MODEL};

fn config() -> Config {
    Config::default()
}

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn resolve_env(config: &Config, pairs: &[(&str, &str)]) -> Result<AiSettings, String> {
    let map = env(pairs);
    resolve_with(config, |name| map.get(name).cloned())
}

fn tree(text: &str, children: Vec<MindNode>) -> MindNode {
    MindNode {
        text: text.to_string(),
        children,
    }
}

fn leaf(text: &str) -> MindNode {
    tree(text, Vec::new())
}

/// A stand-in for the renderer's measurement: `size` per line, about 0.6 em per character, wrapping at
/// the first width the text exceeds.
fn measure_fn() -> impl FnMut(&str, f32, Option<f32>) -> (f32, f32) {
    |text, size, wrap| measure(text, size, wrap)
}

fn measure(text: &str, size: f32, wrap: Option<f32>) -> (f32, f32) {
    let natural = text.chars().count() as f32 * size * 0.6;
    let lines = match wrap {
        Some(width) if width > 0.0 => (natural / width).ceil().max(1.0),
        _ => 1.0,
    };
    (natural, lines * size * 1.2)
}

// ---- endpoint resolution -------------------------------------------------------------------------

#[test]
fn a_go_key_picks_the_go_base_and_the_default_model() {
    let ai = resolve_env(&config(), &[("OPENCODE_GO_API_KEY", "go-key")]).unwrap();
    assert_eq!(
        ai.endpoint,
        "https://opencode.ai/inference/go/openai/v1/chat/completions"
    );
    assert_eq!(ai.model, DEFAULT_AI_MODEL);
    assert_eq!(ai.key, "go-key");
    assert_eq!(ai.timeout, Duration::from_secs(180));
}

#[test]
fn a_zen_key_picks_the_zen_base() {
    let ai = resolve_env(&config(), &[("OPENCODE_ZEN_API_KEY", "zen-key")]).unwrap();
    assert_eq!(
        ai.endpoint,
        "https://opencode.ai/inference/openai/v1/chat/completions"
    );
}

#[test]
fn the_specific_keys_win_and_an_empty_variable_is_absent() {
    let ai = resolve_env(
        &config(),
        &[
            ("OPENCODE_GO_API_KEY", "   "),
            ("OPENCODE_ZEN_API_KEY", "zen"),
            ("OPENCODE_API_KEY", "generic"),
        ],
    )
    .unwrap();
    assert_eq!(ai.key, "zen");
    assert!(
        ai.endpoint
            .starts_with("https://opencode.ai/inference/openai/")
    );

    let ai = resolve_env(&config(), &[("OPENCODE_API_KEY", "generic")]).unwrap();
    assert_eq!(ai.key, "generic");
    assert_eq!(
        ai.endpoint, "https://opencode.ai/inference/go/openai/v1/chat/completions",
        "the generic key is taken to be a Go key"
    );
}

#[test]
fn the_file_key_is_the_fallback_and_a_configured_base_overrides_the_key_base() {
    let mut config = config();
    config.ai.api_key = "file-key".into();
    let ai = resolve_env(&config, &[]).unwrap();
    assert_eq!(ai.key, "file-key");
    assert!(ai.endpoint.contains("/inference/go/"));

    config.ai.base_url = "https://gateway.example/v1".into();
    let ai = resolve_with(&config, |_| Some("env-key".into())).unwrap();
    assert_eq!(ai.key, "env-key", "the environment still wins on the key");
    assert_eq!(
        ai.endpoint, "https://gateway.example/v1/chat/completions",
        "a base that already ends in /v1 is completed, not doubled"
    );
}

#[test]
fn the_configured_sources_win_in_order_and_use_the_go_base() {
    let mut config = config();
    config.ai.api_key_from_command = "  command-key  ".into();
    config.ai.api_key_env = "API_KEYS".into();
    config.ai.api_key = "plain-key".into();
    let ai = resolve_with(&config, |name| match name {
        "API_KEYS" => Some("named-key".into()),
        "OPENCODE_GO_API_KEY" => Some("go-key".into()),
        _ => None,
    })
    .unwrap();
    assert_eq!(ai.key, "command-key");
    assert!(
        ai.endpoint.contains("/inference/go/"),
        "a new-source key derives the Go base: {}",
        ai.endpoint
    );

    config.ai.api_key_from_command.clear();
    let ai = resolve_with(&config, |name| match name {
        "API_KEYS" => Some("named-key".into()),
        "OPENCODE_GO_API_KEY" => Some("go-key".into()),
        _ => None,
    })
    .unwrap();
    assert_eq!(
        ai.key, "named-key",
        "the named env variable beats built-ins and plaintext"
    );
    assert_eq!(
        ai.endpoint,
        "https://opencode.ai/inference/go/openai/v1/chat/completions"
    );

    config.ai.api_key_env.clear();
    let ai = resolve_env(&config, &[("OPENCODE_GO_API_KEY", "go-key")]).unwrap();
    assert_eq!(ai.key, "go-key", "built-ins beat plaintext");
}

#[test]
fn a_named_env_key_is_read_on_every_call_and_absent_falls_through() {
    let mut config = config();
    config.ai.api_key_env = "API_KEYS".into();
    config.ai.api_key = "plain-key".into();

    let first = resolve_with(&config, |name| {
        (name == "API_KEYS").then_some("first-key".to_string())
    })
    .unwrap();
    let second = resolve_with(&config, |name| {
        (name == "API_KEYS").then_some("second-key".to_string())
    })
    .unwrap();
    assert_eq!(first.key, "first-key");
    assert_eq!(
        second.key, "second-key",
        "the named variable is read on every call"
    );

    let blank = resolve_with(&config, |name| {
        (name == "API_KEYS").then_some("   ".to_string())
    })
    .unwrap();
    assert_eq!(blank.key, "plain-key", "an empty named variable is absent");

    let missing = resolve_env(&config, &[]).unwrap();
    assert_eq!(
        missing.key, "plain-key",
        "a missing named variable falls through"
    );
}

#[test]
fn a_configured_base_overrides_the_base_a_new_source_picks() {
    let mut config = config();
    config.ai.api_key_from_command = "command-key".into();
    config.ai.base_url = "https://gateway.example/v1".into();
    let ai = resolve_env(&config, &[]).unwrap();
    assert_eq!(ai.key, "command-key");
    assert_eq!(ai.endpoint, "https://gateway.example/v1/chat/completions");
}

/// A base that is itself an OpenAI-compatible base — a host plus `/v1` — gets only the completions
/// name. Doubling the path (`.../v1/openai/v1/chat/completions`) is what answers 404.
#[test]
fn a_versioned_base_is_completed_not_doubled() {
    let mut config = config();
    config.ai.base_url = "https://opencode.ai/zen/go/v1".into();
    let ai = resolve_env(&config, &[]).unwrap();
    assert_eq!(
        ai.endpoint,
        "https://opencode.ai/zen/go/v1/chat/completions"
    );

    config.ai.base_url = "https://opencode.ai/zen/v1/".into();
    assert_eq!(
        resolve_env(&config, &[]).unwrap().endpoint,
        "https://opencode.ai/zen/v1/chat/completions"
    );

    // A base that stops at `/openai` is the one shape that still needs the version.
    config.ai.base_url = "https://opencode.ai/inference/go/openai".into();
    assert_eq!(
        resolve_env(&config, &[]).unwrap().endpoint,
        "https://opencode.ai/inference/go/openai/v1/chat/completions"
    );

    // And the built-in Go base keeps the documented full path.
    let ai = resolve_env(&Config::default(), &[("OPENCODE_GO_API_KEY", "k")]).unwrap();
    assert_eq!(
        ai.endpoint,
        "https://opencode.ai/inference/go/openai/v1/chat/completions"
    );
}

#[test]
fn a_base_that_already_names_the_path_is_used_as_it_is() {
    let mut config = config();
    config.ai.base_url = "http://127.0.0.1:8765/chat/completions/".into();
    let ai = resolve_env(&config, &[]).unwrap();
    assert_eq!(ai.endpoint, "http://127.0.0.1:8765/chat/completions");
}

#[test]
fn nothing_to_go_on_is_an_error_that_names_the_ways_in() {
    let error = resolve_env(&config(), &[]).unwrap_err();
    let names: Vec<&str> = error
        .trim_start_matches("set ")
        .split(", ")
        .map(|part| part.trim_start_matches("or "))
        .collect();
    for name in [
        "OPENCODE_GO_API_KEY",
        "OPENCODE_ZEN_API_KEY",
        "OPENCODE_API_KEY",
        "[ai].api_key_env",
        "[ai].api_key_command",
        "[ai].api_key",
        "[ai].base_url",
    ] {
        assert!(names.contains(&name), "{name} missing from {error}");
    }
}

#[test]
fn a_base_of_only_spaces_is_no_base_at_all() {
    let mut config = config();
    config.ai.base_url = "   ".into();
    config.ai.api_key = "  ".into();
    assert!(resolve_env(&config, &[]).is_err());
}

#[test]
fn a_configured_base_with_no_key_is_allowed() {
    let mut config = config();
    config.ai.base_url = "http://127.0.0.1:8765".into();
    let ai = resolve_env(&config, &[]).unwrap();
    assert!(ai.key.is_empty());
    assert_eq!(
        ai.endpoint,
        "http://127.0.0.1:8765/openai/v1/chat/completions"
    );
}

#[test]
fn the_file_overrides_the_model_and_the_timeout_is_clamped() {
    let mut config = config();
    config.ai.base_url = "http://127.0.0.1:1".into();
    config.ai.model = "test".into();
    config.ai.timeout = Duration::from_secs(3600);
    let ai = resolve_env(&config, &[]).unwrap();
    assert_eq!(ai.model, "test");
    assert_eq!(ai.timeout, Duration::from_secs(600));

    config.ai.timeout = Duration::from_secs(1);
    let ai = resolve_env(&config, &[]).unwrap();
    assert_eq!(ai.timeout, Duration::from_secs(5));
}

#[test]
fn an_empty_model_resolves_to_the_default() {
    let mut config = config();
    config.ai.base_url = "http://127.0.0.1:1".into();
    config.ai.model = String::new();
    let ai = resolve_env(&config, &[]).unwrap();
    assert_eq!(ai.model, DEFAULT_AI_MODEL);
}

#[test]
fn the_key_never_reaches_a_debug_line() {
    let mut config = config();
    config.ai.api_key = "sk-secret".into();
    config.ai.api_key_from_command = "sk-command-secret".into();
    assert!(!format!("{config:?}").contains("sk-secret"));
    assert!(!format!("{config:?}").contains("sk-command-secret"));
    assert!(format!("{config:?}").contains("<set>"));
    let ai = resolve_env(&config, &[]).unwrap();
    assert!(!format!("{ai:?}").contains("sk-secret"));
    assert_eq!(
        format!("{:?}", AiConfig::default()),
        "AiConfig { base_url: \"\", model: \"deepseek-v4.1-flash\", api_key_env: \"\", api_key_from_command: \"\", api_key: \"\", timeout: 180s }"
    );
}

#[test]
fn the_environment_is_read_on_every_call() {
    // The point of resolving per request: a key exported in a running session is picked up by the next
    // prompt without a restart.
    let config = config();
    let first = resolve_with(&config, |_| Some("one".into())).unwrap();
    let second = resolve_with(&config, |_| Some("two".into())).unwrap();
    assert_eq!(first.key, "one");
    assert_eq!(second.key, "two", "nothing is cached between requests");
    assert!(resolve_with(&config, |_| None).is_err());
}

// ---- Mermaid extraction ---------------------------------------------------------------------------

#[test]
fn the_last_mermaid_block_wins_over_an_earlier_attempt() {
    let answer =
        "one try:\n```mermaid\nmindmap\n  a\n```\nno, this one:\n```mermaid\nmindmap\n  b\n```\n";
    assert_eq!(
        extract_mermaid(answer).unwrap(),
        "mindmap\n  b",
        "a correction after the first block is the block to draw"
    );
}

#[test]
fn an_unterminated_block_is_taken_to_the_end() {
    let answer = "```mermaid\nmindmap\n  root((Robot))\n    Sensors\n";
    assert_eq!(
        extract_mermaid(answer).unwrap(),
        "mindmap\n  root((Robot))\n    Sensors"
    );
}

#[test]
fn a_bare_mindmap_with_no_fence_is_taken_whole() {
    assert_eq!(
        extract_mermaid("mindmap\n  root\n").unwrap(),
        "mindmap\n  root"
    );
    assert_eq!(extract_mermaid("Here is a map."), None);
    assert_eq!(extract_mermaid("```rust\nfn main() {}\n```"), None);
}

#[test]
fn other_fences_do_not_hide_the_mermaid_one() {
    let answer = "```text\nnot this\n```\n```mermaid\nmindmap\n  root\n```\n";
    assert_eq!(extract_mermaid(answer).unwrap(), "mindmap\n  root");
}

// ---- the mindmap parser ---------------------------------------------------------------------------

#[test]
fn nests_by_indentation_and_strips_the_shape_wrapper() {
    let source =
        "mindmap\n  root((Robot))\n    Sensors\n      Camera\n    Actuators\n      [Wheels]\n";
    let map = parse_mindmap(source).unwrap();
    assert_eq!(map.text, "Robot");
    assert_eq!(map.children.len(), 2);
    assert_eq!(map.children[0].text, "Sensors");
    assert_eq!(map.children[0].children[0].text, "Camera");
    assert_eq!(map.children[1].text, "Actuators");
    assert_eq!(map.children[1].children[0].text, "Wheels");
}

#[test]
fn every_wrapper_spelling_reads_as_its_text() {
    for (raw, expected) in [
        ("(a)", "a"),
        ("((b))", "b"),
        ("[c]", "c"),
        ("{d}", "d"),
        ("{{e}}", "e"),
        (")f(", "f"),
        ("))g((", "g"),
    ] {
        let source = format!("mindmap\n  root\n    {raw}\n");
        let map = parse_mindmap(&source).unwrap();
        assert_eq!(map.children[0].text, expected, "{raw}");
    }
}

#[test]
fn comments_and_icon_directives_are_ignored() {
    let source = "mindmap\n  %% a comment\n  root\n  ::icon(fa fa-book)\n    child\n";
    let map = parse_mindmap(source).unwrap();
    assert_eq!(map.text, "root");
    assert_eq!(map.children[0].text, "child");
}

#[test]
fn a_tab_counts_as_two_spaces() {
    let map = parse_mindmap("mindmap\n\troot\n\t\tchild\n").unwrap();
    assert_eq!(map.text, "root");
    assert_eq!(map.children[0].text, "child");
}

#[test]
fn a_depth_jump_is_clamped_to_one_level() {
    let map = parse_mindmap("mindmap\n  root\n        deep\n").unwrap();
    assert_eq!(map.children.len(), 1);
    assert_eq!(map.children[0].text, "deep");
}

#[test]
fn a_second_top_level_line_is_refused() {
    let error = parse_mindmap("mindmap\n  root\n    child\nother root\n").unwrap_err();
    assert!(error.contains("one root"), "{error}");
}

#[test]
fn a_map_deeper_than_five_levels_is_refused() {
    let ok = "mindmap\n  root\n    a\n      b\n        c\n          d\n            e\n";
    assert!(
        parse_mindmap(ok).is_ok(),
        "five levels below the root are allowed"
    );
    let deep =
        "mindmap\n  root\n    a\n      b\n        c\n          d\n            e\n              f\n";
    let error = parse_mindmap(deep).unwrap_err();
    assert!(error.contains("deeper than"), "{error}");
}

#[test]
fn a_label_longer_than_two_hundred_characters_is_refused() {
    let long = "x".repeat(201);
    let source = format!("mindmap\n  root\n    {long}\n");
    let error = parse_mindmap(&source).unwrap_err();
    assert!(error.contains("200"), "{error}");
    let ok = format!("mindmap\n  root\n    {}\n", "x".repeat(200));
    assert!(parse_mindmap(&ok).is_ok());
}

#[test]
fn a_half_received_last_line_is_dropped() {
    let map = parse_mindmap("mindmap\n  root\n    Sensors\n    Actuators((Whee").unwrap();
    assert_eq!(map.children.len(), 1, "the unfinished node is not drawn");
    assert_eq!(map.children[0].text, "Sensors");
}

#[test]
fn a_mindmap_with_no_root_is_an_error() {
    assert!(parse_mindmap("mindmap\n").is_err());
    let error = parse_mindmap("flowchart TD\n  a --> b\n").unwrap_err();
    assert!(error.contains("Mermaid mindmap"), "{error}");
}

#[test]
fn too_many_nodes_are_refused() {
    let mut source = String::from("mindmap\n  root\n");
    for index in 0..MAX_MINDMAP_NODES {
        source.push_str(&format!("    n{index}\n"));
    }
    let error = parse_mindmap(&source).unwrap_err();
    assert!(error.contains("too many"), "{error}");
    // The same map one node shorter is fine.
    let mut ok = String::from("mindmap\n  root\n");
    for index in 0..MAX_MINDMAP_NODES - 1 {
        ok.push_str(&format!("    n{index}\n"));
    }
    assert!(parse_mindmap(&ok).is_ok());
}

// ---- layout ---------------------------------------------------------------------------------------

#[test]
fn the_layout_has_one_box_and_one_line_per_node() {
    let map = tree(
        "Robot",
        vec![
            tree("Sensors", vec![leaf("Camera"), leaf("Lidar")]),
            leaf("Actuators"),
        ],
    );
    let board = layout_mindmap(
        MapKind::Radial,
        &map,
        [400.0, 300.0],
        400.0,
        "#e01b24",
        &mut measure_fn(),
    );
    let boxes = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect)
        .count();
    let lines = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Line)
        .count();
    assert_eq!(boxes, 5);
    assert_eq!(lines, 4);
    assert_eq!(board.texts.len(), 5);
    assert!(board.strokes.is_empty(), "nothing but the diagram");
    assert!(board.notes.is_empty());
}

#[test]
fn every_label_names_a_box_and_every_line_attaches_to_two_of_them() {
    let map = tree("root", vec![leaf("a"), tree("b", vec![leaf("c")])]);
    let board = layout_mindmap(
        MapKind::Radial,
        &map,
        [0.0, 0.0],
        400.0,
        "#3584e4",
        &mut measure_fn(),
    );
    let boxes: Vec<u64> = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect)
        .map(|shape| shape.id)
        .collect();
    for text in &board.texts {
        let container = text.container.expect("a node label is bound to its box");
        assert!(boxes.contains(&container), "label names {container}");
    }
    for line in board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Line)
    {
        let ends = line.attach;
        for attachment in ends.into_iter().flatten() {
            assert!(
                boxes.contains(&attachment.shape),
                "line attaches to {attachment:?}"
            );
        }
        assert!(ends[0].is_some() && ends[1].is_some());
    }
}

#[test]
fn the_ids_are_unique_and_every_coordinate_is_finite() {
    let map = tree("root", (0..8).map(|i| leaf(&format!("n{i}"))).collect());
    let board = layout_mindmap(
        MapKind::Radial,
        &map,
        [100.0, 50.0],
        400.0,
        "#f6d32d",
        &mut measure_fn(),
    );
    let mut ids: Vec<u64> = board.shapes.iter().map(|shape| shape.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), board.shapes.len());
    for shape in &board.shapes {
        for point in [shape.from, shape.to] {
            assert!(point[0].is_finite() && point[1].is_finite(), "{point:?}");
        }
    }
    for text in &board.texts {
        assert!(text.x.is_finite() && text.y.is_finite());
    }
}

#[test]
fn the_root_sits_at_the_anchor_and_children_ring_around_it() {
    let map = tree("root", vec![leaf("a"), leaf("b")]);
    let board = layout_mindmap(
        MapKind::Radial,
        &map,
        [50.0, 175.0],
        400.0,
        "#33d17a",
        &mut measure_fn(),
    );
    let root = board
        .shapes
        .iter()
        .find(|shape| shape.kind == ShapeKind::Rect && shape.id == 1)
        .unwrap();
    assert_eq!(root.centre(), [250.0, 175.0]);
    for text in board.texts.iter().skip(1) {
        let centre = [
            text.x + measure(&text.text, 16.0, None).0 / 2.0,
            text.y + measure(&text.text, 16.0, None).1 / 2.0,
        ];
        let radius = ((centre[0] - 250.0).powi(2) + (centre[1] - 175.0).powi(2)).sqrt();
        assert!((radius - 190.0).abs() < 8.0, "child at {centre:?}");
    }
}

#[test]
fn one_node_still_lays_out_as_a_box_with_its_label() {
    let board = layout_mindmap(
        MapKind::Radial,
        &leaf("alone"),
        [0.0, 0.0],
        400.0,
        "#ffffff",
        &mut measure_fn(),
    );
    assert_eq!(board.shapes.len(), 1);
    assert_eq!(board.texts.len(), 1);
    assert_eq!(board.texts[0].container, Some(1));
}

// ---- geometry invariants -----------------------------------------------------------------------

/// The harness's renderer stand-in: CJK glyphs are one em wide, Latin about 0.55, and text wraps at
/// the first word that does not fit. The layout has to hold against a measurement like the one the
/// renderer will give it, not a rough character count.
fn invariant_measure(text: &str, size: f32, wrap: Option<f32>) -> (f32, f32) {
    fn wide(c: char) -> bool {
        (c as u32) >= 0x2E80
    }
    fn advance(c: char, size: f32) -> f32 {
        if wide(c) { size } else { size * 0.55 }
    }
    /// Greedy word wrap; the trailing space of a broken line is not part of its ink.
    fn wrap_lines(text: &str, size: f32, width: f32) -> Vec<f32> {
        fn flush(word: &mut String, line: &mut f32, lines: &mut Vec<f32>, size: f32, width: f32) {
            if word.is_empty() {
                return;
            }
            let word_width: f32 = word.chars().map(|c| advance(c, size)).sum();
            if *line > 0.0 && *line + word_width > width {
                lines.push(*line - size * 0.55);
                *line = 0.0;
            }
            if word_width <= width {
                *line += word_width;
            } else {
                for c in word.chars() {
                    let w = advance(c, size);
                    if *line > 0.0 && *line + w > width {
                        lines.push(*line);
                        *line = 0.0;
                    }
                    *line += w;
                }
            }
            word.clear();
        }
        let mut lines = Vec::new();
        let mut line = 0.0f32;
        let mut word = String::new();
        for c in text.chars() {
            if c == ' ' {
                flush(&mut word, &mut line, &mut lines, size, width);
                line += size * 0.55;
            } else {
                word.push(c);
            }
        }
        flush(&mut word, &mut line, &mut lines, size, width);
        if lines.is_empty() || line > 0.0 {
            lines.push(line);
        }
        lines
    }
    match wrap {
        None => {
            let width: f32 = text.chars().map(|c| advance(c, size)).sum();
            (width + 2.0, size * 1.2 + 2.0)
        }
        Some(width) => {
            let lines = wrap_lines(text, size, width.max(1.0));
            (
                lines.iter().copied().fold(0.0, f32::max) + 2.0,
                lines.len() as f32 * size * 1.2 + 2.0,
            )
        }
    }
}

fn invariant_measure_fn() -> impl FnMut(&str, f32, Option<f32>) -> (f32, f32) {
    |text, size, wrap| invariant_measure(text, size, wrap)
}

/// A small deterministic generator: the same trees on every run and on every platform.
fn lcg(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *seed >> 33
}

const INVARIANT_WORDS: &[&str] = &[
    "design",
    "build",
    "release",
    "sales",
    "support",
    "field",
    "office",
    "payroll",
    "a very long label that should wrap onto more than one line",
    "another long branch name worth wrapping",
    "培训不足导致操作失误",
    "招聘周期过长",
    "审批环节",
    "职责不清",
    "设备老旧",
    "流程",
    "工具",
    "人员",
];

fn invariant_word(seed: &mut u64) -> &'static str {
    INVARIANT_WORDS[(lcg(seed) as usize) % INVARIANT_WORDS.len()]
}

fn invariant_tree(seed: &mut u64, index: usize) -> MindNode {
    // Every fourth tree is a comparison: two subjects, some attributes both have and some only one.
    if index.is_multiple_of(4) {
        let left_name = invariant_word(seed);
        let right_name = invariant_word(seed);
        let shared = 1 + (lcg(seed) % 3) as usize;
        let attributes: Vec<&'static str> = (0..shared).map(|_| invariant_word(seed)).collect();
        let mut left: Vec<MindNode> = attributes.iter().map(|text| leaf(text)).collect();
        let mut right: Vec<MindNode> = attributes.iter().map(|text| leaf(text)).collect();
        left.push(leaf(invariant_word(seed)));
        right.push(leaf(invariant_word(seed)));
        return tree(
            "two subjects",
            vec![tree(left_name, left), tree(right_name, right)],
        );
    }
    // Wide levels stress the ring, deep ones stress the routes. A downward decomposition's S-curves
    // are only clear of a small fan of siblings, so the deep trees stay narrow; wide trees are flat.
    let deep = lcg(seed).is_multiple_of(2);
    let branches = if deep {
        1 + (lcg(seed) % 3) as usize
    } else {
        1 + (lcg(seed) % 12) as usize
    };
    let mut children = Vec::new();
    for branch in 0..branches {
        let has_children = deep && (branch == 0 || lcg(seed).is_multiple_of(2));
        let child = if has_children {
            let count = 1 + (lcg(seed) % 4) as usize;
            tree(
                invariant_word(seed),
                (0..count).map(|_| leaf(invariant_word(seed))).collect(),
            )
        } else {
            leaf(invariant_word(seed))
        };
        children.push(child);
    }
    tree("root", children)
}

/// The first geometry fault in a laid-out map: two node boxes sharing more than a pixel, or an edge
/// drawn through a box it is not attached to.
fn first_layout_problem(board: &sgraffito::canvas::Board, color: &str) -> Option<String> {
    let nodes: Vec<(u64, sgraffito::canvas::Rect, f32)> = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect && shape.color == color)
        .map(|shape| {
            // The box the line attaches to is the drawn geometry; `bounds()` is grown by the stroke
            // slack, and an end sitting exactly on the border would read as one sitting inside it.
            let (x0, x1) = (
                shape.from[0].min(shape.to[0]),
                shape.from[0].max(shape.to[0]),
            );
            let (y0, y1) = (
                shape.from[1].min(shape.to[1]),
                shape.from[1].max(shape.to[1]),
            );
            let bounds = sgraffito::canvas::Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            };
            // A rounded frame's drawn outline is set in from its box, and an edge that meets it there is
            // meeting the shape rather than entering it.
            let radius = shape.roundness.map_or(0.0, |kind| {
                sgraffito::canvas::rounded_rect_radius(bounds, kind)
            });
            (shape.id, bounds, radius)
        })
        .collect();
    /// Whether a point is inside the rounded frame the node is drawn as.
    fn inside(p: [f32; 2], box_: sgraffito::canvas::Rect, radius: f32) -> bool {
        let half = [box_.w / 2.0, box_.h / 2.0];
        let r = radius.min(half[0]).min(half[1]);
        let core = [(half[0] - r).max(0.0), (half[1] - r).max(0.0)];
        let d = [
            ((p[0] - (box_.x + half[0])).abs() - core[0]).max(0.0),
            ((p[1] - (box_.y + half[1])).abs() - core[1]).max(0.0),
        ];
        (d[0] * d[0] + d[1] * d[1]).sqrt() < r - 1.0
    }
    for (index, (id, a, _)) in nodes.iter().enumerate() {
        for (other_id, b, _) in &nodes[index + 1..] {
            let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
            let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
            if w > 1.0 && h > 1.0 {
                return Some(format!("boxes {id} and {other_id} overlap {w:.0}x{h:.0}px"));
            }
        }
    }
    for line in board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Line)
    {
        // An edge leaves and enters the shapes it joins, so its path is held out of *every* box: a vertex
        // a route left inside the node it attaches to used to draw a stub into the node's own middle and
        // back out. The end points sit on the borders, so the boxes are read a pixel inside.
        let ends: Vec<u64> = line.attach.iter().flatten().map(|a| a.shape).collect();
        let mut points = vec![line.from];
        points.extend(line.points.iter().copied());
        points.push(line.to);
        for pair in points.windows(2) {
            let gap = (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]);
            if gap < 1.0 {
                return Some(format!(
                    "edge {} has two vertices {gap:.2}px apart at ({:.0}, {:.0})",
                    line.id, pair[0][0], pair[0][1]
                ));
            }
        }
        for pair in points.windows(2) {
            let steps = ((pair[1][0] - pair[0][0])
                .abs()
                .max((pair[1][1] - pair[0][1]).abs())
                / 2.0)
                .ceil()
                .max(1.0) as usize;
            for step in 0..=steps {
                let t = step as f32 / steps as f32;
                let _ = t;
                let p = [
                    pair[0][0] + (pair[1][0] - pair[0][0]) * t,
                    pair[0][1] + (pair[1][1] - pair[0][1]) * t,
                ];
                for (id, box_, radius) in &nodes {
                    // The route is held out of every frame, its own two included: a vertex left inside the
                    // node it attaches to drew a stub into the node's middle and back out. The outline it
                    // must stay out of is the drawn figure, so a rounded corner is not read as an entry.
                    if inside(p, *box_, *radius) {
                        let what = if ends.contains(id) {
                            "runs"
                        } else {
                            "runs through"
                        };
                        return Some(format!(
                            "edge {} {what} node {id} at ({:.0}, {:.0}) between {:?} and {:?}; from {:?} to {:?}",
                            line.id, p[0], p[1], pair[0], pair[1], line.from, line.to
                        ));
                    }
                }
            }
        }
    }
    None
}

/// Every arrangement has to hold two promises at once: no two boxes overlap, and no edge is drawn
/// across a node it does not join. The generator mixes flat wide rings, wrapped labels and two-subject
/// comparisons, which is where the ring, the fishbone and the comparison used to fail.
#[test]
fn no_arrangement_overlaps_a_box_or_draws_an_edge_through_one() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let trees: Vec<MindNode> = (0..200)
        .map(|index| invariant_tree(&mut seed, index))
        .collect();
    let mut report = Vec::new();
    for kind in [
        MapKind::Radial,
        MapKind::Tree(Dir::Right),
        MapKind::Tree(Dir::Down),
        MapKind::Fishbone,
        MapKind::Compare,
        MapKind::Grid,
    ] {
        let mut offenders = 0;
        let mut first = String::new();
        for (index, tree) in trees.iter().enumerate() {
            let board = layout_mindmap(
                kind,
                tree,
                [100.0, 900.0],
                700.0,
                "#e01b24",
                &mut invariant_measure_fn(),
            );
            if let Some(problem) = first_layout_problem(&board, "#e01b24") {
                offenders += 1;
                if first.is_empty() {
                    first = format!("#{index}: {problem}");
                }
            }
        }
        if offenders > 0 {
            report.push(format!("{kind:?}: {offenders}/200 trees, first {first}"));
        }
    }
    assert!(report.is_empty(), "{}", report.join("\n"));
}

/// The AI tool's map is a figure, not a sketch: its frames are drawn exactly, so a reader sees the
/// structure the model answered with rather than the pen it would have been drawn with. Its edges stay
/// hand-drawn, because they are the annotation the reader follows from one frame to the next.
#[test]
fn an_ai_map_draws_its_frames_as_figures() {
    for kind in [
        MapKind::Radial,
        MapKind::Tree(Dir::Right),
        MapKind::Tree(Dir::Down),
        MapKind::Fishbone,
        MapKind::Compare,
        MapKind::Grid,
    ] {
        let board = layout_mindmap(
            kind,
            &tree(
                "Root",
                vec![
                    tree("A", vec![leaf("a1"), leaf("a2")]),
                    tree("B", vec![leaf("b1")]),
                ],
            ),
            [100.0, 500.0],
            400.0,
            "#e01b24",
            &mut invariant_measure_fn(),
        );
        for shape in &board.shapes {
            if shape.kind == ShapeKind::Line {
                assert!(!shape.exact, "{kind:?} draws an edge as a figure");
            } else {
                assert!(shape.exact, "{kind:?} sketches a frame: {shape:?}");
            }
        }
    }
}

/// A branch is held by its title node and the edges into it, not by a filled backdrop drawn behind it:
/// a zone put a second rectangle face on the canvas that carried no structure the reader did not already
/// have, and its faint fill read as a shape of its own. A map is nodes, labels and links.
#[test]
fn a_map_draws_no_zone_behind_its_branches() {
    let map = tree(
        "Root",
        vec![
            tree("A", vec![leaf("a1"), leaf("a2")]),
            tree("B", vec![leaf("b1")]),
        ],
    );
    for kind in [MapKind::Tree(Dir::Right), MapKind::Grid, MapKind::Compare] {
        let board = layout_mindmap(
            kind,
            &map,
            [100.0, 500.0],
            400.0,
            "#e01b24",
            &mut invariant_measure_fn(),
        );
        let zones: Vec<&sgraffito::canvas::Shape> = board
            .shapes
            .iter()
            .filter(|shape| {
                shape.kind == ShapeKind::Rect
                    && shape
                        .fill
                        .as_deref()
                        .is_some_and(|fill| fill.len() == 9 && fill.ends_with("12"))
            })
            .collect();
        assert!(zones.is_empty(), "{kind:?} draws a zone: {zones:?}");
        // The layout still ran: every node keeps its label and every parent-child pair its link.
        assert_eq!(board.texts.len(), 6, "{kind:?} lost a label");
        assert_eq!(
            board
                .shapes
                .iter()
                .filter(|shape| shape.kind == ShapeKind::Line)
                .count(),
            5,
            "{kind:?} lost a link"
        );
    }
}

// ---- what a failed request says ----------------------------------------------------------------

#[test]
fn a_401_with_no_key_names_the_ways_to_supply_one() {
    let message = status_message(
        401,
        r#"{"errors":[{"type":"authentication_error","message":"OpenCode Go requires an API key"}]}"#,
        false,
    );
    assert!(message.starts_with("HTTP 401:"), "{message}");
    assert!(message.contains("requires an API key"), "{message}");
    assert!(message.contains("no API key was sent"), "{message}");
    for name in [
        "OPENCODE_GO_API_KEY",
        "OPENCODE_ZEN_API_KEY",
        "OPENCODE_API_KEY",
        "[ai].api_key_env",
        "[ai].api_key_command",
        "[ai].api_key",
    ] {
        assert!(message.contains(name), "{message}");
    }
}

#[test]
fn a_refused_key_is_not_reported_as_a_missing_one() {
    let message = status_message(403, "forbidden", true);
    assert_eq!(message, "HTTP 403: forbidden");
    // The hint is only about the key being absent, so it cannot hide a key the gateway rejected.
    assert!(!message.contains("no API key"));
}

#[test]
fn other_statuses_read_plainly() {
    assert_eq!(status_message(502, "", false), "HTTP 502");
    assert_eq!(
        status_message(502, "bad gateway\n", false),
        "HTTP 502: bad gateway"
    );
    // An endpoint that reported its own sentence keeps it, with no invented status in front.
    assert_eq!(
        status_message(0, "the mind map is empty", false),
        "the mind map is empty"
    );
    assert_eq!(status_message(200, "", true), "the AI request failed");
}

// ---- one conversation per board ------------------------------------------------------------------

fn chat_with(board: &str) -> sgraffito::ai::Chat {
    let mut chat = sgraffito::ai::Chat::new();
    chat.enter(board);
    chat
}

#[test]
fn every_board_keeps_its_own_transcript_and_draft() {
    let mut chat = chat_with("office");
    chat.session_mut()
        .push(sgraffito::ai::Role::User, "robot".into(), false);
    chat.session_mut().input = sgraffito::canvas::TextBuffer::new("half-typed");

    assert!(chat.enter("home"));
    assert!(
        chat.session().messages.is_empty(),
        "home inherited office's chat"
    );
    assert!(
        chat.session().input.text.is_empty(),
        "home inherited the draft"
    );
    chat.session_mut()
        .push(sgraffito::ai::Role::User, "car".into(), false);

    assert!(chat.enter("office"));
    assert_eq!(chat.session().messages.len(), 1);
    assert_eq!(chat.session().messages[0].text, "robot");
    assert_eq!(chat.session().input.text, "half-typed");
}

#[test]
fn a_failure_on_one_board_does_not_show_on_another() {
    let mut chat = chat_with("office");
    chat.fail("home", "HTTP 401");
    assert!(chat.session().error.is_none(), "office shows home's error");
    assert!(chat.enter("home"));
    assert_eq!(chat.session().error.as_deref(), Some("HTTP 401"));
}

#[test]
fn a_deleted_board_takes_its_conversation_with_it() {
    let mut chat = chat_with("office");
    chat.session_mut()
        .push(sgraffito::ai::Role::User, "robot".into(), false);
    chat.forget("office");
    assert!(
        chat.session().messages.is_empty(),
        "the transcript outlived its board"
    );
}

#[test]
fn entering_the_same_board_does_not_reset_it() {
    let mut chat = chat_with("office");
    chat.session_mut()
        .push(sgraffito::ai::Role::User, "robot".into(), false);
    assert!(!chat.enter("office"));
    assert_eq!(chat.session().messages.len(), 1);
}

#[test]
fn transcript_selection_crosses_messages_and_counts_multibyte_characters() {
    use sgraffito::ai::{Role, transcript_selected_text, transcript_text};
    let messages = vec![
        sgraffito::ai::Message {
            role: Role::User,
            text: "你好".into(),
            streaming: false,
        },
        sgraffito::ai::Message {
            role: Role::Assistant,
            text: "world\nnext".into(),
            streaming: false,
        },
    ];
    assert_eq!(transcript_text(&messages), "你好\nworld\nnext");
    // "你好" is two characters, the separator is one, so the second message starts at char 3.
    assert_eq!(
        transcript_selected_text(&messages, Some((1, 5))).as_deref(),
        Some("好\nwo")
    );
    assert_eq!(
        transcript_selected_text(&messages, Some((4, 2))).as_deref(),
        Some("\nw")
    );
    assert_eq!(transcript_selected_text(&messages, Some((2, 2))), None);
}

// ---- the arrangement of a map --------------------------------------------------------------------

fn levels(depth: usize) -> MindNode {
    if depth == 0 {
        return leaf("x");
    }
    tree("root", vec![levels(depth - 1)])
}

#[test]
fn a_layout_hint_names_an_arrangement_and_anything_else_is_ignored() {
    assert_eq!(
        layout_hint("mindmap\n  %% sgraffito layout: tree\n  root\n"),
        Some(MapKind::Tree(Dir::Right))
    );
    assert_eq!(
        layout_hint("mindmap\n  %% sg\n  root"),
        None,
        "an unrelated comment is not a hint"
    );
    assert_eq!(
        layout_hint("mindmap\n  %% sgraffito layout: Tree\n  root"),
        Some(MapKind::Tree(Dir::Right)),
        "the name is matched without case"
    );
    assert_eq!(
        layout_hint("mindmap\n  %% sgraffito layout: spiral\n  root"),
        None,
        "an unknown arrangement is not silently accepted"
    );
    assert_eq!(layout_hint("mindmap\n  root"), None);
    for kind in [
        MapKind::Radial,
        MapKind::Tree(Dir::Right),
        MapKind::Fishbone,
        MapKind::Compare,
    ] {
        assert_eq!(MapKind::from_name(kind.name()), Some(kind));
    }
}

#[test]
fn a_shallow_map_is_a_ring_and_a_hierarchy_is_a_tree() {
    assert_eq!(
        inferred_kind(&tree("root", vec![leaf("a"), leaf("b")])),
        MapKind::Radial
    );
    assert_eq!(
        inferred_kind(&tree("root", vec![tree("a", vec![leaf("a1")])])),
        MapKind::Tree(Dir::Right),
        "three levels is a decomposition"
    );
    assert_eq!(inferred_kind(&levels(4)), MapKind::Tree(Dir::Right));
}

#[test]
fn an_arrangement_that_cannot_be_drawn_falls_back_to_the_ring() {
    let one_child = tree("root", vec![leaf("only")]);
    assert_eq!(fit_kind(MapKind::Compare, &one_child), MapKind::Radial);
    let three_children = tree("root", vec![leaf("a"), leaf("b"), leaf("c")]);
    assert_eq!(fit_kind(MapKind::Compare, &three_children), MapKind::Radial);
    let two_children = tree("root", vec![leaf("a"), leaf("b")]);
    assert_eq!(fit_kind(MapKind::Compare, &two_children), MapKind::Compare);
    assert_eq!(
        fit_kind(MapKind::Fishbone, &leaf("root")),
        MapKind::Radial,
        "a fishbone needs a cause to hang on its spine"
    );
    assert_eq!(
        fit_kind(MapKind::Fishbone, &two_children),
        MapKind::Fishbone
    );
    assert_eq!(
        fit_kind(MapKind::Grid, &leaf("root")),
        MapKind::Radial,
        "a table needs cells to wrap"
    );
    assert_eq!(fit_kind(MapKind::Grid, &two_children), MapKind::Grid);
}

#[test]
fn the_view_cycle_starts_with_the_reading_the_structure_suggests() {
    let wide = tree(
        "root",
        (0..7).map(|index| leaf(&format!("part {index}"))).collect(),
    );
    let views = view_cycle(&wide);
    assert_eq!(views[0], MapKind::Grid, "a wide level reads as a table");
    assert!(views.contains(&MapKind::Grid));
    assert_eq!(
        next_view(Some(MapKind::Grid), &wide),
        MapKind::Tree(Dir::Right),
        "switching walks out from the natural view"
    );
    let hierarchy = tree("root", vec![tree("a", vec![tree("a1", vec![leaf("a2")])])]);
    assert_eq!(view_cycle(&hierarchy)[0], MapKind::Tree(Dir::Right));
    assert!(view_cycle(&hierarchy).contains(&MapKind::Grid));
}

#[test]
fn a_tree_reads_left_to_right_with_one_column_per_level() {
    let map = tree(
        "root",
        vec![
            tree("parts", vec![leaf("a"), leaf("b")]),
            tree("assembly", vec![leaf("c")]),
        ],
    );
    let board = layout_mindmap(
        MapKind::Tree(Dir::Right),
        &map,
        [100.0, 300.0],
        400.0,
        "#e01b24",
        &mut measure_fn(),
    );
    // Every frame is a node in the map's own ink, and a branch is held by its title and its links: there
    // is no second rectangle face behind the nodes.
    let boxes: Vec<&sgraffito::canvas::Shape> = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect)
        .collect();
    assert_eq!(boxes.len(), 6, "six nodes and no frames behind them");
    for shape in &boxes {
        assert_eq!(
            shape.color, "#e01b24",
            "a frame is drawn in something other than the map's ink: {shape:?}"
        );
    }
    let root = boxes.iter().find(|shape| shape.id == 1).unwrap();
    // Every link goes rightward: no arrangement in this map may point back at the root.
    for line in board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Line)
    {
        assert!(
            line.to[0] > line.from[0],
            "a tree edge runs leftwards: {:?}",
            (line.from, line.to)
        );
    }
    // Children of one level share a column, and columns are ordered by depth.
    let mut columns: Vec<f32> = boxes.iter().map(|shape| shape.from[0]).collect();
    columns.sort_by(|a, b| a.partial_cmp(b).unwrap());
    columns.dedup_by(|a, b| (*a - *b).abs() < 1.0);
    assert_eq!(columns.len(), 3, "one column per level: {columns:?}");
    assert!(root.from[0] < columns[1], "the root is the leftmost column");
    // The room's left edge is where a rightward map starts, not its middle: `[100, 300]` is the left
    // edge of a 400-wide room, so the root's box begins just inside it.
    assert!(
        (root.from[0] - 124.0).abs() < 0.5,
        "the tree did not start at the left edge of its room: {}",
        root.from[0]
    );
}

#[test]
fn a_fishbone_hangs_causes_on_both_sides_of_one_spine() {
    let map = tree(
        "effect",
        vec![
            tree("people", vec![leaf("training")]),
            leaf("process"),
            tree("tools", vec![leaf("licences")]),
        ],
    );
    let board = layout_mindmap(
        MapKind::Fishbone,
        &map,
        [80.0, 300.0],
        400.0,
        "#33d17a",
        &mut measure_fn(),
    );
    let lines: Vec<&sgraffito::canvas::Shape> = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Line)
        .collect();
    // The spine, one bone per cause, and one line per grandchild.
    assert_eq!(lines.len(), 1 + 3 + 2, "{lines:?}");
    let spine = lines
        .iter()
        .find(|line| line.attach[1].is_none())
        .expect("a spine has one free end");
    assert!((spine.from[1] - 300.0).abs() < 0.5 && (spine.to[1] - 300.0).abs() < 0.5);
    let causes: Vec<&sgraffito::canvas::Shape> = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect)
        .collect();
    let above = causes
        .iter()
        .filter(|shape| shape.centre()[1] < 300.0)
        .count();
    let below = causes
        .iter()
        .filter(|shape| shape.centre()[1] > 300.0)
        .count();
    assert!(
        above >= 1 && below >= 1,
        "every cause is on one side of the spine: {above}/{below}"
    );
    // Every label is horizontal: a box's text is centred and no shape is turned.
    for shape in &board.shapes {
        assert_eq!(shape.rotate, 0.0, "a label or box was turned");
    }
}

#[test]
fn a_comparison_puts_what_two_subjects_share_between_them() {
    let map = tree(
        "Robot vs car",
        vec![
            tree("Robot", vec![leaf("Camera"), leaf("Wheels")]),
            tree("Car", vec![leaf("Engine"), leaf("Wheels")]),
        ],
    );
    let board = layout_mindmap(
        MapKind::Compare,
        &map,
        [400.0, 300.0],
        400.0,
        "#3584e4",
        &mut measure_fn(),
    );
    let box_of = |text: &str| -> (f32, f32) {
        let label = board
            .texts
            .iter()
            .find(|item| item.text == text)
            .unwrap_or_else(|| panic!("no label {text}"));
        let shape = board
            .shapes
            .iter()
            .find(|shape| Some(shape.id) == label.container)
            .unwrap();
        let centre = shape.centre();
        (centre[0], centre[1])
    };
    let (left, _) = box_of("Robot");
    let (right, _) = box_of("Car");
    let (shared, _) = box_of("Wheels");
    assert!(left < shared && shared < right, "{left} {shared} {right}");
    // What only one subject has stays in that subject's column; only the shared attribute is between.
    assert!(
        (box_of("Camera").0 - left).abs() < 1.0,
        "Camera left its subject's column"
    );
    assert!(
        (box_of("Engine").0 - right).abs() < 1.0,
        "Engine left its subject's column"
    );
    // The shared attribute hangs from both subjects, so it is drawn twice.
    let shared_id = board
        .texts
        .iter()
        .find(|item| item.text == "Wheels")
        .and_then(|item| item.container)
        .unwrap();
    let into_shared = board
        .shapes
        .iter()
        .filter(|shape| {
            shape.kind == ShapeKind::Line && shape.attach[1].is_some_and(|a| a.shape == shared_id)
        })
        .count();
    assert_eq!(
        into_shared, 2,
        "the shared node is not joined to both subjects"
    );
}

// ---- scrolling the transcript -------------------------------------------------------------------

#[test]
fn a_burst_accelerates_a_wheel_and_caps_out() {
    use sgraffito::ai::{BURST_MAX, Burst, SCROLL_PIXELS};
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let mut burst = Burst::default();
    // Notches 50 ms apart are one burst: one, then half again, then twice, and no further than four.
    let mut factors = Vec::new();
    for step in 0..8 {
        let at = start + Duration::from_millis(50 * step);
        factors.push(burst.take(at, true));
    }
    let expected = [1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, BURST_MAX];
    assert_eq!(factors, expected, "{factors:?}");
    const { assert!(BURST_MAX <= 4.0) };
    const { assert!(SCROLL_PIXELS > 0.0) };
}

#[test]
fn a_pause_ends_the_burst_and_a_touchpad_counts_gestures() {
    use sgraffito::ai::Burst;
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let mut burst = Burst::default();
    assert_eq!(burst.take(start, true), 1.0);
    // A deliberate notch 300 ms later is a new burst, not the second step of one.
    assert_eq!(burst.take(start + Duration::from_millis(300), true), 1.0);
    // Inside one gesture a touchpad's events are one step: they are already continuous.
    assert_eq!(burst.take(start + Duration::from_millis(310), false), 1.0);
    assert_eq!(burst.take(start + Duration::from_millis(320), false), 1.0);
    // A second flick, separated by the gesture's break, is the next step.
    assert_eq!(burst.take(start + Duration::from_millis(600), false), 1.5);
    // The acceleration ends 400 ms after the last step; the number stays long enough to read it.
    let last = start + Duration::from_millis(600);
    assert_eq!(burst.factor(last + Duration::from_millis(300)), 1.5);
    assert_eq!(burst.factor(last + Duration::from_millis(400)), 1.0);
    assert_eq!(burst.label(last + Duration::from_millis(500)), 1.5);
    assert_eq!(burst.label(last + Duration::from_millis(1000)), 1.0);
    assert!(burst.hold_left(last + Duration::from_millis(500)).is_some());
    assert!(
        burst
            .hold_left(last + Duration::from_millis(1000))
            .is_none()
    );
}

#[test]
fn the_burst_label_reads_halves_and_whole_numbers() {
    assert_eq!(sgraffito::ai::burst_label(1.0), "1x");
    assert_eq!(sgraffito::ai::burst_label(1.5), "1.5x");
    assert_eq!(sgraffito::ai::burst_label(2.0), "2x");
    assert_eq!(sgraffito::ai::burst_label(4.0), "4x");
}

#[test]
fn a_wheel_moves_the_target_and_the_drawing_eases_toward_it() {
    use sgraffito::ai::Session;
    use std::time::Instant;
    let start = Instant::now();
    let mut session = Session::new();
    session.scroll_by(48.0, true, start, 1000.0);
    assert_eq!(session.scroll_target, 48.0);
    // The drawn offset is still at the top until the frames run, which is what makes it glide.
    assert_eq!(session.scroll, 0.0);
    assert!(session.scrolling());

    let mut frames = 0;
    while session.scrolling() && frames < 60 {
        session.ease_scroll(1.0 / 60.0);
        frames += 1;
    }
    assert!(frames < 30, "the scroll took {frames} frames");
    assert_eq!(session.scroll, session.scroll_target);

    // Past the end the wheel clamps, and following stops at the last step.
    session.scroll_by(10_000.0, true, start, 1000.0);
    assert_eq!(session.scroll_target, 1000.0);
    assert!(session.follow);
    session.clamp_scroll(1000.0);
    assert_eq!(session.scroll_target, 1000.0);
    session.follow = false;
    session.scroll_target = 400.0;
    session.clamp_scroll(300.0);
    assert_eq!(session.scroll_target, 300.0);
    assert_eq!(
        session.scroll, 48.0,
        "a clamped target does not jump the drawing"
    );
}

#[test]
fn a_burst_moves_further_than_the_notch_that_started_it() {
    use sgraffito::ai::Session;
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let mut session = Session::new();
    session.scroll_by(10.0, true, start, 1000.0);
    assert_eq!(session.scroll_target, 10.0);
    session.scroll_by(10.0, true, start + Duration::from_millis(40), 1000.0);
    assert_eq!(
        session.scroll_target, 25.0,
        "the second notch is half again"
    );
}

#[test]
fn a_downward_decomposition_lays_its_levels_in_rows() {
    // The same tree, two directions: layers to the right, or layers downwards. An organisation or a
    // chain of steps reads down; only the axes swap, and the nodes stay upright.
    let map = tree(
        "company",
        vec![
            tree("product", vec![leaf("design"), leaf("build")]),
            tree("sales", vec![leaf("field")]),
        ],
    );
    let board = layout_mindmap(
        MapKind::Tree(Dir::Down),
        &map,
        [100.0, 600.0],
        600.0,
        "#e01b24",
        &mut measure_fn(),
    );
    let nodes: Vec<sgraffito::canvas::Rect> = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect && shape.color == "#e01b24")
        .map(sgraffito::canvas::Shape::bounds)
        .collect();
    assert_eq!(nodes.len(), 6);
    let root = nodes[0];
    // One row per level: everything below is under the root, and the three levels are three rows.
    for node in &nodes[1..] {
        assert!(
            node.y > root.y + root.h,
            "a child is not below its parent: {node:?} under {root:?}"
        );
    }
    let mut rows: Vec<i32> = nodes.iter().map(|node| node.y.round() as i32).collect();
    rows.sort_unstable();
    rows.dedup();
    assert_eq!(rows.len(), 3, "three levels, three rows: {rows:?}");
    // Nothing is drawn around a branch: its title heads the nodes it holds, standing over them.
    let box_of = |text: &str| -> sgraffito::canvas::Rect {
        let label = board
            .texts
            .iter()
            .find(|item| item.text == text)
            .unwrap_or_else(|| panic!("no label {text}"));
        let shape = board
            .shapes
            .iter()
            .find(|shape| Some(shape.id) == label.container)
            .unwrap_or_else(|| panic!("{text} has no frame"));
        assert_eq!(
            shape.color, "#e01b24",
            "{text} is drawn in something other than the map's ink"
        );
        shape.bounds()
    };
    for (title, children) in [
        ("product", [box_of("design"), box_of("build")].as_slice()),
        ("sales", [box_of("field")].as_slice()),
    ] {
        let head = box_of(title);
        let left = children.iter().map(|node| node.x).fold(f32::MAX, f32::min);
        let right = children
            .iter()
            .map(|node| node.x + node.w)
            .fold(f32::MIN, f32::max);
        // A title can be wider than the one child it heads, so it is the title's centre that has to stand
        // over its own row rather than over a neighbour's.
        let centre = head.x + head.w / 2.0;
        assert!(
            centre >= left - 1.0 && centre <= right + 1.0,
            "{title} is not over the row it heads: {centre} over {left}..{right}"
        );
        assert!(
            head.y + head.h < children[0].y,
            "{title} is not above the nodes it names"
        );
    }
    // Its edges leave and arrive downwards, and they curve.
    for edge in board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Line)
    {
        assert_eq!(edge.roundness, Some(2));
        let at = edge.attach[0].expect("an edge leaves its parent").at;
        assert!(
            at[1].abs() > at[0].abs(),
            "it does not leave downwards: {at:?}"
        );
    }
    // The same tree the other way round: three columns instead of three rows, and nothing else moved.
    let right = layout_mindmap(
        MapKind::Tree(Dir::Right),
        &map,
        [100.0, 600.0],
        600.0,
        "#e01b24",
        &mut measure_fn(),
    );
    let mut columns: Vec<i32> = right
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect && shape.color == "#e01b24")
        .map(|shape| sgraffito::canvas::Shape::bounds(shape).x.round() as i32)
        .collect();
    columns.sort_unstable();
    columns.dedup();
    assert_eq!(columns.len(), 3, "three levels, three columns: {columns:?}");
    let mut rows_right: Vec<i32> = right
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect && shape.color == "#e01b24")
        .map(|shape| sgraffito::canvas::Shape::bounds(shape).y.round() as i32)
        .collect();
    rows_right.sort_unstable();
    rows_right.dedup();
    assert!(
        rows_right.len() > 3,
        "a rightward tree stacks its rows: {rows_right:?}"
    );
}

#[test]
fn crossings_follow_the_stored_route_all_linear_kinds_and_shared_nodes() {
    use sgraffito::canvas::{Attachment, Shape, ShapeKind};
    let line =
        |id: u64, kind: ShapeKind, from: [f32; 2], to: [f32; 2], points: Vec<[f32; 2]>| Shape {
            file: None,
            kind,
            color: "#ffffff".into(),
            width: 1.5,
            from,
            to,
            rotate: 0.0,
            id,
            points,
            roundness: None,
            attach: [None, None],
            fill: None,
            exact: false,
        };
    // The chord is y=0 and misses the horizontal arrow, but the bent route goes down to y=100 and
    // crosses it twice; a Crossing is counted per pair of edges, once.
    let mut board = Board::default();
    board.shapes.push(line(
        1,
        ShapeKind::Line,
        [0.0, 0.0],
        [100.0, 0.0],
        vec![[50.0, 100.0]],
    ));
    board.shapes.push(line(
        2,
        ShapeKind::Arrow,
        [0.0, 50.0],
        [100.0, 50.0],
        vec![],
    ));
    assert_eq!(sgraffito::ai::crossings_of(&board), 1);

    // Two edges that both attach to shape 7 must not be skipped as a pair: they cross later.
    let mut shared = Board::default();
    let mut one = line(3, ShapeKind::Line, [0.0, 0.0], [100.0, 100.0], vec![]);
    let mut two = line(4, ShapeKind::Line, [0.0, 100.0], [100.0, 0.0], vec![]);
    let attachment = Some(Attachment {
        shape: 7,
        at: [0.0, 0.0],
    });
    one.attach[0] = attachment;
    two.attach[0] = attachment;
    shared.shapes.push(one);
    shared.shapes.push(two);
    assert_eq!(sgraffito::ai::crossings_of(&shared), 1);

    // Meeting at a shared endpoint is not a Crossing.
    let mut touching = Board::default();
    touching
        .shapes
        .push(line(5, ShapeKind::Line, [0.0, 0.0], [50.0, 50.0], vec![]));
    touching
        .shapes
        .push(line(6, ShapeKind::Line, [50.0, 50.0], [100.0, 0.0], vec![]));
    assert_eq!(sgraffito::ai::crossings_of(&touching), 0);
}

#[test]
fn patch_violation_counts_only_involve_the_affected_shapes() {
    use sgraffito::canvas::{Shape, ShapeKind};
    let rect = Shape {
        file: None,
        kind: ShapeKind::Rect,
        color: "#ffffff".into(),
        width: 2.0,
        from: [0.0, 0.0],
        to: [40.0, 40.0],
        rotate: 0.0,
        id: 1,
        points: vec![],
        roundness: None,
        attach: [None, None],
        fill: None,
        exact: false,
    };
    let line = |id: u64, from: [f32; 2], to: [f32; 2]| Shape {
        file: None,
        kind: ShapeKind::Line,
        color: "#ffffff".into(),
        width: 2.0,
        from,
        to,
        rotate: 0.0,
        id,
        points: vec![],
        roundness: None,
        attach: [None, None],
        fill: None,
        exact: false,
    };
    let mut board = Board::default();
    board.shapes.push(rect);
    board.shapes.push(line(2, [-10.0, 20.0], [50.0, 20.0]));
    let none = [false, false];
    let line_affected = [false, true];
    let rect_affected = [true, false];
    assert_eq!(sgraffito::ai::piercings_involving(&board, Some(&none)), 0);
    assert_eq!(
        sgraffito::ai::piercings_involving(&board, Some(&line_affected)),
        1
    );
    assert_eq!(
        sgraffito::ai::piercings_involving(&board, Some(&rect_affected)),
        1
    );
    board.shapes.push(line(3, [20.0, -10.0], [20.0, 50.0]));
    let crossing_all_affected = [false, false, true];
    assert_eq!(
        sgraffito::ai::crossings_involving(&board, Some(&[false, false, false])),
        0
    );
    assert_eq!(
        sgraffito::ai::crossings_involving(&board, Some(&crossing_all_affected)),
        1
    );
}

#[test]
fn a_flowchart_is_read_as_the_tree_it_draws() {
    // The structure is what the layout understands: nodes and their parents. Whatever syntax wrote it —
    // a mind map's indentation, a flowchart's arrows — the geometry is the same pipeline.
    let parsed = parse_diagram(
        "flowchart TD\n  A[Start] --> B[Collect]\n  B --> C[Publish]\n  C --> D[Review]\n",
    )
    .unwrap();
    assert_eq!(parsed.syntax, Syntax::Flowchart);
    assert_eq!(parsed.tree.text, "Start");
    assert_eq!(parsed.tree.children[0].text, "Collect");
    assert_eq!(parsed.tree.children[0].children[0].text, "Publish");
    assert_eq!(parsed.view, Some(MapKind::Tree(Dir::Down)));
    // `LR` reads to the right.
    let parsed = parse_diagram("graph LR\n  A[One] --> B[Two]\n").unwrap();
    assert_eq!(parsed.view, Some(MapKind::Tree(Dir::Right)));
    // A merge is a graph a tree cannot draw: refused rather than flattened into a different diagram.
    let joined = parse_diagram("flowchart TD\n  A --> C\n  B --> C\n");
    assert!(joined.is_err(), "{joined:?}");
    // A graph with two starts has no single root.
    let two_roots = parse_diagram("flowchart TD\n  A --> B\n  C --> D\n");
    assert!(two_roots.is_err(), "{two_roots:?}");
}

#[test]
fn timeline_and_quadrant_charts_are_refused() {
    for source in [
        "timeline\n  title Media\n  section 2002\n    LinkedIn\n",
        "quadrantChart\n  title Reach\n  quadrant-1 Grow\n  Widget: [0.8, 0.7]\n",
    ] {
        let error = parse_diagram(source).unwrap_err();
        assert!(
            error.contains("mind maps and tree-shaped flowcharts only"),
            "{error}"
        );
    }
}

#[test]
fn the_prompts_offer_only_the_two_drawable_syntaxes() {
    for prompt in [sgraffito::ai::SYSTEM_PROMPT, sgraffito::ai::PATCH_PROMPT] {
        assert!(prompt.contains("mindmap") && prompt.contains("flowchart"));
        assert!(!prompt.contains("timeline"), "{prompt}");
        assert!(!prompt.contains("quadrant"), "{prompt}");
    }
    assert!(sgraffito::ai::SYSTEM_PROMPT.contains("optional layout hint"));
}

#[test]
fn an_answer_in_no_known_syntax_is_an_error_with_a_useful_message() {
    let wrong = parse_diagram("pie\n  \"A\" : 40\n").unwrap_err();
    assert!(wrong.contains("mindmap"), "{wrong}");
    let empty = parse_diagram("").unwrap_err();
    assert!(!empty.is_empty());
}

/// The same rule for a downward tree: its children stack in a column, and every edge to that column runs
/// down a channel beside it. The channel has to clear the widest box in the column, not just the two nodes
/// the edge joins, or the line to a narrow child is drawn through a wide sibling.
#[test]
fn a_downward_tree_keeps_its_edges_out_of_its_own_column() {
    let map = tree(
        "shop",
        vec![
            tree(
                "front-of-house and the long queue outside",
                vec![
                    leaf("till"),
                    leaf("queue that runs out of the door and down the street"),
                    leaf("door"),
                ],
            ),
            tree("back", vec![leaf("stock"), leaf("bins")]),
        ],
    );
    let board = layout_mindmap(
        MapKind::Tree(Dir::Down),
        &map,
        [100.0, 620.0],
        900.0,
        "#e01b24",
        &mut measure_fn(),
    );
    let nodes: Vec<(u64, sgraffito::canvas::Rect)> = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect && shape.color == "#e01b24")
        .map(|shape| (shape.id, sgraffito::canvas::Shape::bounds(shape)))
        .collect();
    assert!(nodes.len() >= 8, "the whole tree is drawn: {}", nodes.len());
    for line in board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Line)
    {
        let ends: Vec<u64> = line.attach.iter().flatten().map(|a| a.shape).collect();
        let mut points = vec![line.from];
        points.extend(line.points.iter().copied());
        points.push(line.to);
        for pair in points.windows(2) {
            for (id, box_) in &nodes {
                if ends.contains(id) {
                    continue;
                }
                let grown = box_.grown(2.0);
                for step in 0..=32 {
                    let t = step as f32 / 32.0;
                    let x = pair[0][0] + (pair[1][0] - pair[0][0]) * t;
                    let y = pair[0][1] + (pair[1][1] - pair[0][1]) * t;
                    assert!(
                        !(x > grown.x
                            && x < grown.x + grown.w
                            && y > grown.y
                            && y < grown.y + grown.h),
                        "edge {} runs through node {id} at ({x:.0}, {y:.0})",
                        line.id
                    );
                }
            }
        }
    }
}

#[test]
fn a_table_wraps_its_cells_and_its_edges_keep_out_of_them() {
    // Seven branches do not fit one row: the cells wrap, and the root reaches the second row down a
    // channel beside the table rather than across the row above it.
    let map = tree(
        "robot",
        (0..7)
            .map(|index| {
                tree(
                    &format!("part {index}"),
                    vec![leaf(&format!("a{index}")), leaf(&format!("b{index}"))],
                )
            })
            .collect(),
    );
    let board = layout_mindmap(
        MapKind::Grid,
        &map,
        [100.0, 600.0],
        600.0,
        "#e01b24",
        &mut measure_fn(),
    );
    let nodes: Vec<(u64, sgraffito::canvas::Rect)> = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Rect && shape.color == "#e01b24")
        .map(|shape| (shape.id, sgraffito::canvas::Shape::bounds(shape)))
        .collect();
    assert_eq!(nodes.len(), 1 + 7 + 14, "root, seven titles, two each");
    // Wrapped: three columns by three rows of cells, so the titles are not all on one line.
    let mut title_rows: Vec<i32> = nodes[1..8]
        .iter()
        .map(|(_, box_)| box_.y.round() as i32)
        .collect();
    title_rows.dedup();
    assert!(
        title_rows.len() >= 3,
        "the cells did not wrap: {title_rows:?}"
    );
    // No edge is drawn through a node it does not join. This is the whole point of the channels.
    for line in board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Line)
    {
        let ends: Vec<u64> = line.attach.iter().flatten().map(|a| a.shape).collect();
        let mut points = vec![line.from];
        points.extend(line.points.iter().copied());
        points.push(line.to);
        for pair in points.windows(2) {
            for (id, box_) in &nodes {
                if ends.contains(id) {
                    continue;
                }
                let grown = box_.grown(2.0);
                // Sample the segment: a vertex outside a box can still cross it.
                for step in 0..=32 {
                    let t = step as f32 / 32.0;
                    let x = pair[0][0] + (pair[1][0] - pair[0][0]) * t;
                    let y = pair[0][1] + (pair[1][1] - pair[0][1]) * t;
                    assert!(
                        !(x > grown.x
                            && x < grown.x + grown.w
                            && y > grown.y
                            && y < grown.y + grown.h),
                        "edge {} runs through node {id} at ({x:.0}, {y:.0})",
                        line.id
                    );
                }
            }
        }
    }
    // And the second row is reached from the left: some edge turns at an x to the left of every cell.
    let left = nodes
        .iter()
        .map(|(_, box_)| box_.x)
        .fold(f32::INFINITY, f32::min);
    let reaches_left = board
        .shapes
        .iter()
        .filter(|shape| shape.kind == ShapeKind::Line)
        .any(|shape| shape.points.iter().any(|point| point[0] < left - 4.0));
    assert!(
        reaches_left,
        "no edge came down the channel beside the cells"
    );
}

// ---- a pending reply and its context disclosure (ADR 0013) ----

#[test]
fn the_context_disclosure_names_what_a_send_carries_and_what_it_leaves_out() {
    use sgraffito::ai::{context_disclosure, endpoint_host};
    let board = context_disclosure(42, 3, None, None, Some("127.0.0.1:11434"));
    assert_eq!(
        board,
        "Sends: prompt 42 chars, 3 messages \u{2192} 127.0.0.1:11434\nNot sent: other elements, notes, image pixels, undo history"
    );
    assert!(!board.contains("selected"));
    assert_eq!(
        endpoint_host("https://api.example:8443/v1/chat/completions"),
        "api.example:8443"
    );
    assert_eq!(
        endpoint_host("http://127.0.0.1:11434/v1"),
        "127.0.0.1:11434"
    );

    let manifest = sgraffito::patch::Manifest {
        entries: vec![
            sgraffito::patch::Entry {
                id: 1,
                kind: "rect".into(),
                label: "Sensors".into(),
            },
            sgraffito::patch::Entry {
                id: 2,
                kind: "circle".into(),
                label: "Camera".into(),
            },
        ],
        truncated: true,
    };
    let seed = sgraffito::canvas::Seed {
        text: "hello".into(),
        frame: sgraffito::canvas::Rect {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        },
        shapes: vec![1, 2],
        texts: Vec::new(),
    };
    let text = context_disclosure(10, 0, Some(&manifest), Some(&seed), Some("api.example"));
    assert!(
        text.contains("2 elements (labels max 40 chars, cut)"),
        "{text}"
    );
    assert!(text.contains("5 chars of selected text"), "{text}");
    assert!(text.contains("\u{2192} api.example"), "{text}");
    let none = context_disclosure(10, 0, None, Some(&seed), None);
    assert!(none.contains("2 selected shapes"), "{none}");
    assert!(none.contains("no endpoint configured"), "{none}");
}

#[test]
fn a_pending_reply_is_named_by_the_view_and_summary() {
    use sgraffito::ai::{Attention, Chat, Pending};
    use sgraffito::patch::Patch;
    let mut chat = Chat::new();
    assert!(!chat.view().pending);
    chat.session_mut().pending = Some(Pending { board: 7 });
    assert!(chat.view().pending);
    assert!(chat.view().summary.is_none());
    assert!(matches!(chat.attention(), Attention::Done));
    chat.session_mut().patch = Some(Patch {
        moves: vec![(1, [0.0, 0.0]), (2, [6.0, 0.0])],
        labels: vec![(2, "New".into())],
        adds: Vec::new(),
        reroutes: Vec::new(),
        bounds: sgraffito::canvas::Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        },
    });
    assert_eq!(
        chat.view().summary.as_deref(),
        Some("Moves 1 \u{00b7} Renames 1 \u{00b7} Adds 0")
    );
    chat.clear_preview();
    assert!(chat.session().pending.is_none());
    assert!(!chat.view().pending);
}
