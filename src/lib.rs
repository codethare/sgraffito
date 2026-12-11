//! sgraffito: doodle and sticky notes on the Wayland wallpaper layer.

pub mod ai;
pub mod app;
pub mod asset;
pub mod canvas;
pub mod config;
pub mod input;
pub mod log;
pub mod markdown;
pub mod patch;
pub mod render;
pub mod sketch;
pub mod store;

/// What `--version` prints: the crate version, the profile this was built with, and the date the
/// running file was written.
///
/// The date is the load-bearing part. A release binary that was built before a feature existed has
/// no way to look different from a current one — the daemon's first line only says debug or release,
/// not how old — so a control added since then reads as missing rather than as stale. Naming the
/// file's own date answers "am I running the build I just made" without a build script, which would
/// stamp the clock into every build and make them non-reproducible.
pub fn build_line() -> String {
    let written = std::env::current_exe()
        .and_then(std::fs::metadata)
        .and_then(|meta| meta.modified())
        .ok();
    build_line_at(env!("CARGO_PKG_VERSION"), cfg!(debug_assertions), written)
}

/// The body of [`build_line`], with the version and the date handed in so both branches are testable.
pub fn build_line_at(version: &str, debug: bool, written: Option<std::time::SystemTime>) -> String {
    let profile = if debug { "debug" } else { "release" };
    match written {
        Some(at) => format!(
            "sgraffito {version} ({profile}) built {}",
            crate::canvas::date_stamp(at)
        ),
        None => format!("sgraffito {version} ({profile})"),
    }
}
