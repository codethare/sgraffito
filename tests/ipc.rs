use sgraffito::app::Command;

#[test]
fn parses_known_commands() {
    assert_eq!(Command::parse("toggle"), Ok(Command::Toggle));
    assert_eq!(Command::parse("edit"), Ok(Command::Edit));
    assert_eq!(Command::parse("lock"), Ok(Command::Lock));
    assert_eq!(Command::parse("clear"), Ok(Command::Clear));
}

#[test]
fn tolerates_trailing_newline_and_spaces() {
    assert_eq!(Command::parse("toggle\n"), Ok(Command::Toggle));
    assert_eq!(Command::parse("  lock  "), Ok(Command::Lock));
}

#[test]
fn rejects_empty_and_unknown() {
    assert!(Command::parse("").is_err());
    assert!(Command::parse("  ").is_err());
    let err = Command::parse("frobnicate").unwrap_err();
    assert!(err.contains("frobnicate"), "{err}");
    // An error must never look like a success response
    assert!(!err.starts_with("ok"));
}

#[test]
fn is_case_sensitive() {
    assert!(Command::parse("Toggle").is_err());
}

/// The boards are reachable from the command line because the locked surface is click-through: nothing
/// on it can be clicked, so switching boards has to be a key binding.
#[test]
fn parses_the_board_commands() {
    assert_eq!(Command::parse("boards"), Ok(Command::Boards));
    assert_eq!(
        Command::parse("board office"),
        Ok(Command::Board("office".into()))
    );
    assert_eq!(
        Command::parse("  board   news desk  "),
        Ok(Command::Board("news desk".into())),
        "a name keeps its spaces, so a board can be called what the user calls it"
    );
    assert_eq!(Command::parse("board new"), Ok(Command::NewBoard(None)));
    assert_eq!(
        Command::parse("board new office"),
        Ok(Command::NewBoard(Some("office".into())))
    );
    assert_eq!(
        Command::parse("board new two words"),
        Ok(Command::NewBoard(Some("two words".into())))
    );
    assert_eq!(Command::parse("share on"), Ok(Command::Share(true)));
    assert_eq!(Command::parse("share off"), Ok(Command::Share(false)));
}

#[test]
fn a_board_command_without_a_sensible_argument_is_refused() {
    for line in ["board", "board   ", "share", "share maybe", "share on off"] {
        assert!(Command::parse(line).is_err(), "'{line}' was accepted");
    }
    assert_eq!(
        Command::parse("board new "),
        Ok(Command::NewBoard(None)),
        "a trailing space after 'new' still names nothing, which is what an auto name is for"
    );
}

/// A board named `newton` is a board, not `new ton`: the word that creates one is a word of its own.
#[test]
fn the_word_that_creates_a_board_is_a_word_of_its_own() {
    assert_eq!(
        Command::parse("board newton"),
        Ok(Command::Board("newton".into()))
    );
}

/// The panel is reachable from a key binding too: the locked surface is click-through, so a compositor
/// shortcut is the only way in before edit mode is up.
#[test]
fn opens_the_ai_panel() {
    assert_eq!(Command::parse("ai"), Ok(Command::Ai));
    assert_eq!(Command::parse("  ai  "), Ok(Command::Ai));
}

/// A picture is placed by path, and the path may hold spaces: flags start at the first ` --`, so the
/// name is one argument rather than the first word of several.
#[test]
fn places_an_image_from_a_path() {
    assert_eq!(
        Command::parse("image /tmp/a.png"),
        Ok(Command::Image {
            path: "/tmp/a.png".into(),
            at: None,
            board: None,
        })
    );
    assert_eq!(
        Command::parse("  image /tmp/my shot.png --at 10 -20.5 --board ideas"),
        Ok(Command::Image {
            path: "/tmp/my shot.png".into(),
            at: Some([10.0, -20.5]),
            board: Some("ideas".into()),
        })
    );
    assert!(Command::parse("image").is_err(), "a path is required");
    assert!(Command::parse("image  ").is_err());
    assert!(
        Command::parse("image /tmp/a.png --at 10").is_err(),
        "--at needs two numbers"
    );
    assert!(Command::parse("image /tmp/a.png --board").is_err());
    assert!(Command::parse("image /tmp/a.png --nope").is_err());
}

/// A file manager publishes a path, not a picture: the `text/uri-list` body is decoded to the file
/// it names, and a link to another machine is not this machine's file.
#[test]
fn a_file_link_names_a_local_path() {
    use sgraffito::app::uri_path;
    assert_eq!(
        uri_path("file:///tmp/my%20shot.png"),
        Some(std::path::PathBuf::from("/tmp/my shot.png"))
    );
    assert_eq!(
        uri_path("file://localhost/tmp/a.png"),
        Some(std::path::PathBuf::from("/tmp/a.png"))
    );
    assert_eq!(
        uri_path("# copied\nfile:///tmp/a.png"),
        Some(std::path::PathBuf::from("/tmp/a.png"))
    );
    assert_eq!(uri_path("file://otherhost/tmp/a.png"), None);
    assert_eq!(uri_path("https://example.com/a.png"), None);
    assert_eq!(uri_path(""), None);
}

/// The binary has to say which build it is. A release build that predates a control looks exactly
/// like a current one, and the file's date is the only thing that tells them apart; without it a
/// missing control reads as a bug in the feature rather than as a stale artifact.
#[test]
fn the_binary_says_which_build_it_is() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_sgraffito"))
        .arg("--version")
        .output()
        .expect("the binary did not start");
    assert!(out.status.success(), "--version exited {}", out.status);
    let line = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
    assert!(line.starts_with("sgraffito "), "{line}");
    assert!(
        line.contains("(debug)") || line.contains("(release)"),
        "the profile is missing: {line}"
    );
    let date = line.rsplit(' ').next().unwrap_or_default();
    let parts: Vec<&str> = date.split('/').collect();
    assert_eq!(parts.len(), 3, "the build date is missing: {line}");
    assert!(
        parts.iter().all(|part| part.len() == 2 || part.len() == 4),
        "the build date is not yyyy/mm/dd: {line}"
    );
}

#[test]
fn a_build_with_no_date_says_only_what_it_knows() {
    assert_eq!(
        sgraffito::build_line_at("9.9.9", false, None),
        "sgraffito 9.9.9 (release)"
    );
    assert_eq!(
        sgraffito::build_line_at("9.9.9", true, Some(std::time::UNIX_EPOCH)),
        "sgraffito 9.9.9 (debug) built 1970/01/01"
    );
}
