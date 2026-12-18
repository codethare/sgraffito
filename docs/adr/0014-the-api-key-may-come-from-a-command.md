# The API key may come from an environment variable or a command

Writing an OpenAI key in plaintext in `config.toml` leaves a credential in a file that is easy to
copy between machines and into a repository, while the daemon's own environment is not always
available when the compositor starts it. `[ai]` gains two optional key sources: `api_key_env` names
an environment variable read on every request, and `api_key_command` is a shell command run once
when the daemon loads the configuration, whose trimmed stdout is the key. The legacy plaintext
`api_key` is still accepted as the last fallback, but the documented path is one of the two sources.

## Reference

No external app; this follows sgraffito's existing `[ai]` resolution rules and the configuration
rule that an invalid value logs why and leaves the default in place.

## Observed behavior

- Precedence is `api_key_command` > `api_key_env` > `OPENCODE_GO_API_KEY` >
  `OPENCODE_ZEN_API_KEY` > `OPENCODE_API_KEY` > plaintext `api_key`. A source that is unset, empty,
  whitespace-only, failed or timed out counts as absent and the next source is tried.
- `api_key_command` runs `sh -c "<command>"` with the daemon's environment, once at startup while
  the configuration is loaded, with a 5-second timeout; a child that does not finish is killed.
  Stdout is trimmed of surrounding whitespace and must be non-empty.
- `api_key_env` names a variable read whenever a prompt resolves (not cached at startup), like the
  built-in `OPENCODE_*` variables; the daemon reads its own inherited environment, so the variable
  must be exported before the daemon starts.
- When both new fields are set, `api_key_command` wins and one state-only log line records the
  conflict.
- A command failure (spawn error, non-zero exit, timeout, unreadable or empty output) logs the
  source field and the failure kind; command text, stdout and stderr never enter a log line or a
  `Debug` representation.
- A key from `api_key_command` or `api_key_env` derives the Go base (`[ai].base_url` overrides it),
  the same as a key from the plaintext `api_key`; the built-in Zen variable keeps its Zen base.

## Data model

- `AiFile`: optional `api_key_env: Option<String>` and `api_key_command: Option<String>`, trimmed
  like the other `[ai]` strings.
- `AiConfig`: `api_key_env` keeps the variable name; the command's resolved output lives in
  `api_key_from_command` (empty when the command is unset, failed, timed out or printed nothing);
  the plaintext fallback stays in `api_key`. Neither key field is shown by `Debug` beyond
  `<set>`/empty.
- The command string is not kept after loading, so it cannot leak through later state.
- No file-format or document schema change; this is configuration only.

## Deliberate deviations

- Running a command from a configuration file is an explicit local-code-execution surface. It is
  opt-in through a separately named field, executes once at startup rather than on every request
  (the `ai::resolve` seam runs on the UI thread and is called more than once per prompt), has a
  timeout, and inherits the daemon's environment rather than the request sandbox's empty one.
- Plaintext `api_key` is kept for backward compatibility rather than removed.
- A shell (`sh -c`) is used instead of direct exec because the motivating command relies on `~`
  expansion and may use pipes; the inherited environment is needed by commands such as
  `secret-tool` or `pass`.

## Verification

- `tests/config.rs`: parsing and trimming of `api_key_env` and of the command's stdout, command
  success and trim, failure and empty output as absent, legacy plaintext still read, `Debug` never
  prints any key; `tests/log.rs` checks a malformed TOML line never logs a key or command text.
- `tests/ai.rs`: precedence across command/env/built-in/plaintext, absent-source fallthrough,
  per-prompt env resolution, Go base derivation and `base_url` override, error messages naming the
  new fields; `src/config.rs` unit tests cover the shell, timeout, background-child and large-output
  behavior of the command runner.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
