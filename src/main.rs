//! `sgraffito` command line and daemon entry point.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use calloop::EventLoop;
use calloop::ping;
use calloop::signals::{Signal, Signals};
use calloop_wayland_source::WaylandSource;
use sgraffito::app::{App, IDLE_WAIT, log};
use sgraffito::store;
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shell::wlr_layer::LayerShell;
use smithay_client_toolkit::shm::Shm;
use wayland_client::Connection;
use wayland_client::globals::registry_queue_init;

const MAX_COMMAND_BYTES: usize = 4096;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

const USAGE: &str = "\
sgraffito — doodle and sticky notes on the Wayland wallpaper layer

Usage:
  sgraffito daemon             run the daemon in the foreground (start it from your compositor)
  sgraffito toggle             switch between locked and edit mode
  sgraffito edit               enter edit mode
  sgraffito lock               go back to the locked mode
  sgraffito clear              erase every annotation
  sgraffito --version          print the version, the build profile, and the date this file was written
  sgraffito boards             list the boards, marking the one picked last
  sgraffito board <name>       show a board on every screen
  sgraffito board new [name]   create a board and show it
  sgraffito share on|off       one board for every screen, or one board per screen
  sgraffito ai                 open the AI mind-map panel in edit mode
  sgraffito image <path> [--at X Y] [--board NAME]
                               place a PNG on the board

The AI panel turns a sentence into a Mermaid mind map on the board: bind `sgraffito ai`, or press
`I` in edit mode to open it. It asks the OpenCode endpoint named by `OPENCODE_GO_API_KEY`,
`OPENCODE_ZEN_API_KEY` or `OPENCODE_API_KEY`, or by the `[ai]` key sources and `base_url` in the
configuration file, through `bwrap` and `curl`. The answer is drawn while it streams and committed
as ordinary shapes and text.

Boards are what a drawing belongs to, so a drawing made on one screen is still there when only
another one is connected: `sgraffito board office` before leaving the desk, and the laptop shows the
office board next time it starts. The rail's `boards` block (C) picks a board in edit mode, and the
drawer's `boards: every screen` row (F) decides whether a pick moves one screen or all of them.

Compositor key binding example (sway):
  bindsym $mod+d exec sgraffito toggle
  bindsym $mod+Shift+d exec sgraffito clear
  bindsym $mod+o exec sgraffito board office
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("{}", sgraffito::build_line());
            return ExitCode::SUCCESS;
        }
        Some("daemon") => run_daemon(),
        Some("toggle") => send_command("toggle"),
        Some("edit") => send_command("edit"),
        Some("lock") => send_command("lock"),
        Some("clear") => send_command("clear"),
        Some("ai") => send_command("ai"),
        Some("boards") => list_boards(),
        // The rest of the line is the command: a board name keeps its spaces, an image path keeps
        // its spaces, and `board new` takes the rest of the line as the name it creates.
        Some("board") | Some("share") | Some("image") => send_command(&args.join(" ")),
        Some(other) => {
            eprintln!("unknown subcommand '{other}'");
            print!("{USAGE}");
            return ExitCode::from(2);
        }
        None => {
            print!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sgraffito: {e}");
            ExitCode::FAILURE
        }
    }
}

fn socket_path() -> anyhow::Result<PathBuf> {
    let dir = std::env::var("XDG_RUNTIME_DIR").map_err(|_| {
        anyhow::anyhow!("missing $XDG_RUNTIME_DIR, cannot locate the control socket")
    })?;
    Ok(PathBuf::from(dir).join("sgraffito.sock"))
}

/// One request to the daemon, returning its reply line. The reply is one line starting with `ok` or
/// `error:`; an error is this CLI's error too, because a command that failed must not exit zero.
fn request(cmd: &str) -> anyhow::Result<String> {
    let path = socket_path()?;
    let mut stream = UnixStream::connect(&path).map_err(|e| {
        anyhow::anyhow!(
            "cannot connect to {} (is the daemon running?): {e}",
            path.display()
        )
    })?;
    writeln!(stream, "{cmd}")?;
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    let response = response.trim_end();
    if let Some(err) = response.strip_prefix("error:") {
        anyhow::bail!("{cmd} failed:{err}");
    }
    if !response.starts_with("ok") {
        anyhow::bail!("{cmd} got an unexpected response '{response}'");
    }
    Ok(response.to_string())
}

fn send_command(cmd: &str) -> anyhow::Result<()> {
    println!("{}", request(cmd)?);
    Ok(())
}

/// `boards` answers one line of tab-separated names with `*` on the board picked last. A list is read
/// one line per board rather than as a sentence, so the marker is printed in front of the name.
fn list_boards() -> anyhow::Result<()> {
    let response = request("boards")?;
    let list = response.strip_prefix("ok").unwrap_or_default().trim();
    if list.is_empty() {
        println!("no boards yet");
        return Ok(());
    }
    for entry in list.split('\t').filter(|entry| !entry.is_empty()) {
        match entry.strip_prefix('*') {
            Some(name) => println!("* {name}"),
            None => println!("  {entry}"),
        }
    }
    Ok(())
}

struct ControlRequest {
    command: String,
    reply: mpsc::Sender<String>,
}

fn read_command(stream: &mut UnixStream) -> io::Result<String> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let count = reader.read(&mut chunk)?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "command ended before newline",
            ));
        }
        if let Some(newline) = chunk[..count].iter().position(|byte| *byte == b'\n') {
            let end = newline + 1;
            if line.len() + end > MAX_COMMAND_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "command line is too long",
                ));
            }
            line.extend_from_slice(&chunk[..end]);
            break;
        }
        if line.len() + count > MAX_COMMAND_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "command line is too long",
            ));
        }
        line.extend_from_slice(&chunk[..count]);
    }
    let line = String::from_utf8(line)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(line.trim_end().to_string())
}

fn serve_client(mut stream: UnixStream, requests: mpsc::Sender<ControlRequest>, ping: ping::Ping) {
    let _ = stream.set_read_timeout(Some(CLIENT_TIMEOUT));
    let response = match read_command(&mut stream) {
        Ok(command) => {
            let (reply, response) = mpsc::channel();
            match requests.send(ControlRequest { command, reply }) {
                Ok(()) => {
                    ping.ping();
                    response
                        .recv_timeout(REPLY_TIMEOUT)
                        .unwrap_or_else(|_| "error: daemon did not respond".into())
                }
                Err(_) => "error: daemon is shutting down".into(),
            }
        }
        Err(error) => format!("error: failed to read the command: {error}"),
    };
    let _ = writeln!(stream, "{response}");
    let _ = stream.flush();
}

/// Serve the control socket until told to stop. The listener stays blocking, so the thread sleeps
/// in `accept()` and an idle daemon has no timer of its own; `wake_control_server` makes that call
/// return at shutdown. Polling here instead cost 100 wakeups a second, and with them 0.85% of a
/// core, for a socket nothing was using.
fn spawn_control_server(
    listener: UnixListener,
    requests: mpsc::Sender<ControlRequest>,
    ping: ping::Ping,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    // A shutdown's own connection is only here to unblock this call.
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let requests = requests.clone();
                    let ping = ping.clone();
                    thread::spawn(move || serve_client(stream, requests, ping));
                }
                Err(error) => {
                    // A listener that cannot accept must not spin.
                    log(&format!("accept failed: {error}"));
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    })
}

fn run_daemon() -> anyhow::Result<()> {
    sgraffito::log::init();
    let path = socket_path()?;
    // Exit if a daemon is already running; otherwise reuse the path after removing a stale socket.
    if UnixStream::connect(&path).is_ok() {
        anyhow::bail!("a daemon is already running ({})", path.display());
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;

    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();

    let registry_state = RegistryState::new(&globals);
    let compositor_state = CompositorState::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let data_device_manager = DataDeviceManagerState::bind(&globals, &qh)?;
    let output_state = OutputState::new(&globals, &qh);
    let seat_state = SeatState::new(&globals, &qh);

    // The ping is how a worker gets the loop's attention, so it exists before the app does.
    let (ping, ping_source) = ping::make_ping()?;
    let mut app = App::new(
        conn.clone(),
        qh,
        registry_state,
        compositor_state,
        layer_shell,
        output_state,
        seat_state,
        shm,
        data_device_manager,
        ping.clone(),
    )?;
    log(&format!(
        "daemon started, mode {:?}, annotations {}",
        app.mode(),
        store::path()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    ));
    if cfg!(debug_assertions) {
        // Drawing and text shaping are not optimised in a debug build, and the difference is not subtle:
        // measured here, an AI panel frame costs 126 ms against 5 ms, which reads as a stutter and a busy
        // core rather than as a slow build.
        log("this is a debug build: drawing costs many times what `cargo build --release` does");
    }

    let mut event_loop: EventLoop<App> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    WaylandSource::new(conn.clone(), event_queue).insert(handle.clone())?;

    let (requests, request_rx) = mpsc::channel::<ControlRequest>();
    handle.insert_source(ping_source, move |_, _, app: &mut App| {
        while let Ok(request) = request_rx.try_recv() {
            let response = app.command(&request.command);
            let _ = request.reply.send(response);
        }
    })?;

    handle.insert_source(
        Signals::new(&[Signal::SIGINT, Signal::SIGTERM])?,
        |_, signal, app: &mut App| {
            log(&format!("got {signal:?}, shutting down"));
            app.request_exit();
        },
    )?;

    let stop = Arc::new(AtomicBool::new(false));
    let control_thread = spawn_control_server(listener, requests, ping, stop.clone());

    // `tick` reports how long the loop may wait: a frame while the toolbar is opening, the idle
    // wait otherwise.
    let mut wait = IDLE_WAIT;
    while !app.exiting() {
        if let Err(e) = event_loop.dispatch(Some(wait), &mut app) {
            log(&format!("event loop error: {e}"));
            break;
        }
        wait = app.tick();
    }

    stop.store(true, Ordering::Relaxed);
    // Make the thread's blocked `accept` return; the connection is dropped unserved.
    let _ = UnixStream::connect(&path);
    let _ = control_thread.join();
    app.shutdown();
    drop(app);
    let _ = std::fs::remove_file(&path);
    log("daemon exited");
    Ok(())
}
