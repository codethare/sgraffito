//! The daemon's log wiring: `init` opens the XDG state path and `write` puts a timestamped line in it.
//!
//! This is its own test binary because the logger is process-wide and initialised once; a second test
//! here would race the same `OnceLock` and environment variable.

use std::fs;

#[test]
fn init_writes_a_timestamped_line_under_the_state_home() {
    let dir = std::env::temp_dir().join(format!("sgraffito-log-init-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // SAFETY: this binary has one test and no other thread reads the environment.
    unsafe { std::env::set_var("XDG_STATE_HOME", &dir) };

    sgraffito::log::init();
    sgraffito::log::write("a line\non one record");

    let path = dir.join("sgraffito/sgraffito.log");
    let text = fs::read_to_string(&path).expect("the log file was not written");
    assert!(
        text.contains("[sgraffito] a line\\non one record"),
        "the event is not in the file: {text:?}"
    );
    assert!(
        text.starts_with("20"),
        "the line has no date prefix: {text:?}"
    );
    assert_eq!(text.lines().count(), 1, "one event became two lines");
    // A malformed [ai] line must not copy the command or key into the log: the TOML error
    // carries the offending source line, so the loader must log only the filename.
    let config_path = dir.join("bad-config.toml");
    fs::write(
        &config_path,
        "[ai]\napi_key = \"sk-plain-secret\napi_key_command = \"printf sk-command-secret\n",
    )
    .unwrap();
    let _ = sgraffito::config::load_from(&config_path);
    let text = fs::read_to_string(&path).expect("the log file was not written");
    assert!(text.contains("is not valid TOML"), "{text:?}");
    assert!(!text.contains("sk-plain-secret"), "leaked key: {text:?}");
    assert!(
        !text.contains("sk-command-secret"),
        "leaked command: {text:?}"
    );
    assert!(!text.contains("printf"), "leaked command text: {text:?}");

    // Both key-source fields set: the command wins, the conflict is logged without the command
    // text, and the resolved key never reaches the log.
    let conflict_path = dir.join("conflict-config.toml");
    fs::write(
        &conflict_path,
        "[ai]\napi_key_env = \"API_KEYS\"\napi_key_command = \"echo sk-conflict-secret\"\n",
    )
    .unwrap();
    let config = sgraffito::config::load_from(&conflict_path);
    assert_eq!(config.ai.api_key_from_command, "sk-conflict-secret");
    let text = fs::read_to_string(&path).expect("the log file was not written");
    assert!(text.contains("are both set"), "{text:?}");
    assert!(!text.contains("sk-conflict-secret"), "leaked key: {text:?}");
    assert!(
        !text.contains("echo sk-conflict-secret"),
        "leaked command text: {text:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}
