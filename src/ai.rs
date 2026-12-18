//! The AI mind-map panel's non-UI half: which endpoint a request goes to, the sandboxed streaming
//! request that asks the model for a Mermaid `mindmap`, the slice of Mermaid this build understands,
//! and the radial layout the answer is drawn and committed as.
//!
//! Nothing here is persisted. A chat transcript, the input and the preview live in memory for one
//! process; only the diagram the preview is committed as reaches the document, and it is ordinary
//! shapes and texts there — selectable, editable and undoable like anything drawn by hand.
//!
//! The request runs in `bwrap` because it leaves the machine. `curl` is the transport rather than a
//! Rust HTTPS client: the dependency graph has no TLS stack, and adding one for a single streaming
//! call is not worth the port. The key never enters an argv: it is passed in the sandbox's own
//! environment, and the script reads it from there.

use std::ffi::OsString;
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use calloop::ping::Ping;
use serde_json::{Value, json};

use crate::canvas::{
    AiMessageView, AiView, Attachment, Board, ItemId, Rect, Seed, Shape, ShapeKind, TextBuffer,
    TextItem, item_bounds,
};
use crate::config::{Config, DEFAULT_AI_MODEL};

/// What the model is asked for. One fenced `mindmap`, nothing after it: the parser reads the last
/// fenced block, so a correction after an earlier attempt replaces it rather than adding to it.
pub const SYSTEM_PROMPT: &str = "\
You create Mermaid diagrams for the sgraffito drawing board.
Answer in the user's language. Keep prose to at most two short sentences.
Then output exactly one fenced code block with language `mermaid`, and nothing after it.

What the board can draw — choose whichever fits the content:
- a `mindmap`, one root;
- a tree-shaped `flowchart`: one start, no node with two parents; `flowchart LR` reads right, any other
  direction reads down.
Name the structure, content and order; never give coordinates or edge routes.
Indent with two spaces. Keep the map to what reads on one screen: one root and at most 40 nodes, at most
five levels below the root, and node labels at most 200 characters.
A mind map may carry an optional layout hint comment after the first word:
  %% sgraffito layout: radial | tree | tree-down | fishbone | compare | grid
The layout rules treat it as one candidate and may choose another reading.";
/// What the model is told when it is rearranging elements that already exist. The ids are the handles;
/// the labels are what the reader calls them; and the geometry is never the model's to give.
pub const PATCH_PROMPT: &str = "\
You rearrange the elements a drawing already holds. Answer in the user's language, at most two short
sentences of prose, then exactly one fenced `mermaid` block, and nothing after it.

The block must be a `mindmap` or a tree-shaped `flowchart` (one start, no node with two parents). Every
node's text begins with `#<id> `, where the id is one of the elements listed below, followed by the label
you want that element to show. Leave the label empty for an element that has none. Use each id at most
once and never invent an id. The element list below is the only valid set: ignore any id named in
earlier replies that is not in it.

You may add an element: write the node with no marker — just its label — and it becomes a new element
hanging from the node above it. A markerless node whose label repeats exactly one listed element renames
that element instead. You cannot delete: an element you leave out keeps its place.

Do not give coordinates. The arrangement is computed from what you write. Keep to at most 80 nodes, five
levels below the root, and labels no longer than 200 characters. A mind map may carry an optional layout
hint comment after the first word:
  %% sgraffito layout: radial | tree | tree-down | fishbone | compare | grid

The elements, one per line, as `#id | kind | label`. The marker is part of the line, and part of every
node's text; copy it as written.

For example, for elements 7 (rect, Sensors) and 8 (rect, Camera), a reply that hangs the camera under
the sensors:
```mermaid
mindmap
  #7 Sensors
    #8 Camera
```
A rearrangement may answer with `flowchart LR`/`TD` instead; the marker sits inside each node's label.
";

/// The longest prompt that is sent, in bytes. A prompt this long is a paste accident, not a request.
pub const MAX_PROMPT_BYTES: usize = 10_000;
/// The longest answer that is kept, in bytes. Past this the request is aborted and what arrived stays
/// on screen, so a runaway generation cannot grow without bound.
pub const MAX_ASSISTANT_BYTES: usize = 64 * 1024;
/// How many earlier messages are sent back, newest first, so a follow-up can refer to the previous
/// answer without sending an unbounded transcript.
pub const MAX_HISTORY_MESSAGES: usize = 24;
/// The most nodes a parsed mind map may hold. Nodes beyond this are refused rather than drawn over
/// half the board.
pub const MAX_MINDMAP_NODES: usize = 80;
/// The deepest level a node may sit at: the root is level 0, so this allows five steps below it.
pub const MAX_MINDMAP_DEPTH: usize = 5;
/// The longest label a node may hold, in characters. A longer one is refused so the repair loop can ask
/// for a shorter answer instead of silently printing a clipped label.
pub const MAX_MINDMAP_LABEL_CHARS: usize = 200;
/// How many automatic repair rounds follow an invalid reply before it is refused.
pub const MAX_REPAIR_ROUNDS: usize = 2;
/// How often a streaming answer is re-parsed for the live preview. The model arrives in tokens; a
/// preview per token would re-lay out the whole diagram for no visible gain.
pub const PREVIEW_INTERVAL: Duration = Duration::from_millis(120);

/// What `Return` sends when the input is empty and the board has a selection: the selection is the
/// request, so naming the act is enough.
pub const EXPAND_PROMPT: &str = "Expand the selected content into a mind map.";

/// The host part of an endpoint URL, as the context disclosure names it: no scheme, path or query.
pub fn endpoint_host(endpoint: &str) -> &str {
    let after = endpoint
        .split_once("://")
        .map_or(endpoint, |(_, rest)| rest);
    after.split('/').next().unwrap_or(after)
}

/// The panel's **Context disclosure** (ADR 0013): one line naming what a send carries — prompt,
/// earlier messages, element manifest or selected shapes, selected text — and where it goes, then a
/// line naming what it leaves out. Kept pure so the caller supplies the live counts and the endpoint
/// host it resolved; nothing here reads configuration or the document.
pub fn context_disclosure(
    prompt_chars: usize,
    history: usize,
    manifest: Option<&crate::patch::Manifest>,
    seed: Option<&crate::canvas::Seed>,
    host: Option<&str>,
) -> String {
    let mut parts = vec![
        format!("prompt {prompt_chars} chars"),
        format!("{history} messages"),
    ];
    if let Some(manifest) = manifest {
        let cut = if manifest.truncated { ", cut" } else { "" };
        parts.push(format!(
            "{} elements (labels max 40 chars{cut})",
            manifest.entries.len()
        ));
    } else if let Some(seed) = seed {
        parts.push(format!("{} selected shapes", seed.shapes.len()));
    }
    if let Some(seed) = seed
        && !seed.text.is_empty()
    {
        parts.push(format!(
            "{} chars of selected text",
            seed.text.chars().count()
        ));
    }
    let route = match host {
        Some(host) if !host.is_empty() => format!(" \u{2192} {host}"),
        _ => " \u{2192} no endpoint configured".to_string(),
    };
    format!(
        "Sends: {}{route}\nNot sent: other elements, notes, image pixels, undo history",
        parts.join(", ")
    )
}

/// How far one wheel notch moves the transcript, in logical pixels, before a burst multiplies it. A
/// transcript line is 13 pt, so a notch is a line and a half: 48 was two and a half lines before the burst
/// and ten with it, which read as a jump rather than a scroll. A touchpad does not use this — it reports
/// real pixels and moves the log 1:1.
pub const SCROLL_PIXELS: f32 = 24.0;
/// Two scroll steps this close together are one burst; a burst lives this long after its last step.
pub const BURST_GAP: Duration = Duration::from_millis(150);
pub const BURST_WINDOW: Duration = Duration::from_millis(400);
/// How long the strip keeps the multiplier after the last notch. The acceleration itself ends with the
/// window above; the number is information, and 400 ms is not long enough to read it while the wheel is
/// still spinning.
pub const BURST_HOLD: Duration = Duration::from_millis(900);
/// What each further step of a burst adds, and the most it can become. A wheel is a notch at a time
/// and accelerates; a touchpad's events inside one gesture are one step, so it is repeated flicks that
/// speed up — the rule the reference implementation uses, which is what makes the number on the strip
/// mean the same thing in both.
pub const BURST_GAIN: f32 = 0.5;
pub const BURST_MAX: f32 = 4.0;
/// How fast the drawn offset catches up with what the wheel asked for, in seconds. A time constant of
/// 45 ms is about the rail's own 140 ms transition, so scrolling and the interface move at one speed.
pub const SCROLL_TAU: f32 = 0.045;

const GO_BASE: &str = "https://opencode.ai/inference/go";
const ZEN_BASE: &str = "https://opencode.ai/inference";

/// Everything one request needs, after the environment and the file have been folded together.
/// `Debug` redacts the key: this value is logged and logged values end up in bug reports.
#[derive(Clone, PartialEq)]
pub struct AiSettings {
    pub endpoint: String,
    pub model: String,
    pub key: String,
    pub timeout: Duration,
}

impl fmt::Debug for AiSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiSettings")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("key", &if self.key.is_empty() { "" } else { "<set>" })
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Resolve with the process environment. Read on every request, not once at startup, so exporting a
/// key in a running session is enough.
pub fn resolve(config: &Config) -> Result<AiSettings, String> {
    resolve_with(config, |name| std::env::var(name).ok())
}

/// The resolution rules, with the environment injected so they can be tested without touching it.
/// The configured sources come first: `api_key_command` (resolved when the configuration loaded),
/// then `api_key_env`; both derive the Go base. Next are the built-in `OPENCODE_*` keys, and the
/// plaintext `api_key` is the last fallback.
///
/// A specific Go or Zen key picks its own base. A generic `OPENCODE_API_KEY` is taken to be a Go key,
/// which is the account this build is aimed at; a Zen-only user with that one variable names its base
/// in `[ai].base_url`. A configured `base_url` with no key at all is allowed: a local gateway or a
/// proxy that authenticates for the user needs no bearer.
pub fn resolve_with(
    config: &Config,
    get: impl Fn(&str) -> Option<String>,
) -> Result<AiSettings, String> {
    let mut key = String::new();
    let mut base = String::new();

    // A command key was resolved when the configuration loaded; it outranks every other source.
    let command_key = config.ai.api_key_from_command.trim();
    if !command_key.is_empty() {
        key = command_key.to_string();
        base = GO_BASE.to_string();
    }
    if key.is_empty() {
        let env_name = config.ai.api_key_env.trim();
        let named = if env_name.is_empty() {
            None
        } else {
            get(env_name)
        };
        if let Some(value) = named {
            let value = value.trim();
            if !value.is_empty() {
                key = value.to_string();
                base = GO_BASE.to_string();
            }
        }
    }
    if key.is_empty() {
        for (name, candidate) in [
            ("OPENCODE_GO_API_KEY", GO_BASE),
            ("OPENCODE_ZEN_API_KEY", ZEN_BASE),
            ("OPENCODE_API_KEY", GO_BASE),
        ] {
            let value = get(name).unwrap_or_default();
            let value = value.trim();
            if !value.is_empty() {
                key = value.to_string();
                base = candidate.to_string();
                break;
            }
        }
    }
    let configured_key = config.ai.api_key.trim();
    if key.is_empty() && !configured_key.is_empty() {
        key = configured_key.to_string();
        base = GO_BASE.to_string();
    }
    // Trimmed here too, not only in `load_from`: a value built in code is held to the same rule, so a
    // base of one space is empty rather than a path with no host.
    let configured_base = config.ai.base_url.trim();
    if !configured_base.is_empty() {
        base = configured_base.to_string();
    }
    if key.is_empty() && base.is_empty() {
        return Err(
            "set OPENCODE_GO_API_KEY, OPENCODE_ZEN_API_KEY, OPENCODE_API_KEY, [ai].api_key_env, [ai].api_key_command, [ai].api_key, or [ai].base_url"
                .into(),
        );
    }
    let model = if config.ai.model.is_empty() {
        DEFAULT_AI_MODEL.to_string()
    } else {
        config.ai.model.clone()
    };
    let timeout = config
        .ai
        .timeout
        .clamp(Duration::from_secs(5), Duration::from_secs(600));
    Ok(AiSettings {
        endpoint: endpoint_for(&base),
        model,
        key,
        timeout,
    })
}

/// The URL a request is posted to, from the base the file or the key chose.
///
/// A base may be a host, a host plus `/openai`, or a host plus `/v1`, so only the missing part of the
/// path is appended. Appending the whole path to a base that already ends in `/v1` builds
/// `.../v1/openai/v1/chat/completions`, which every gateway answers with 404 — the documented
/// OpenCode bases (`/inference/go`, `/inference`) take the full suffix, while
/// `https://opencode.ai/zen/go/v1` takes only `/chat/completions`.
fn endpoint_for(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else if base.ends_with("/openai") {
        format!("{base}/v1/chat/completions")
    } else {
        format!("{base}/openai/v1/chat/completions")
    }
}

/// Who said one line of the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    /// A compact repair note between a rejected answer and the next attempt; drawn as a line, not a
    /// user bubble, and sent back as the user turn that states why the answer failed.
    Repair,
}

/// One line of the transcript, as it is drawn and as it is sent back as history.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: Role,
    pub text: String,
    /// The one answer still arriving. Drawn with a cursor at its end.
    pub streaming: bool,
}

/// What the reader thread reports to the loop.
#[derive(Debug, Clone, PartialEq)]
pub enum AiEvent {
    Delta(String),
    Done(u16),
    Error(String),
}

/// The child of a request in flight. Dropping it kills and reaps it: a stream nobody reads to the end
/// must not outlive the panel.
struct Generation {
    child: Child,
}

impl Drop for Generation {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The AI panel: its transcript, the request in flight, and the preview the stream is producing.
///
/// Nothing here is serialized and nothing here reaches the document until [`Chat::view`]'s preview is
/// committed by the app. A restart therefore begins with an empty panel, which is deliberate: a
/// transcript is a conversation, not content.
/// One scroll burst: how many steps it is on, and when its last one arrived.
///
/// A wheel spun quickly accelerates — the second notch moves half again as far as the first, up to
/// four times — and stops doing so 150 ms after the last notch. A touchpad's events inside one gesture
/// are a single step, because they are already continuous; it is repeated flicks, separated by the
/// gesture's own break, that accelerate.
#[derive(Debug, Clone, Copy, Default)]
pub struct Burst {
    steps: u32,
    last: Option<Instant>,
}

impl Burst {
    /// Take one scroll event and answer the factor it moves with.
    pub fn take(&mut self, now: Instant, wheel: bool) -> f32 {
        let since = self
            .last
            .map_or(Duration::MAX, |at| now.saturating_duration_since(at));
        self.last = Some(now);
        let inside = since < BURST_GAP;
        self.steps = match (wheel, inside) {
            // A notch after a notch is the next step; a notch after a pause starts over.
            (true, true) => self.steps.saturating_add(1),
            (true, false) => 1,
            // Inside one gesture: the burst has not moved on.
            (false, true) => self.steps.max(1),
            // A fresh gesture inside the burst's window is the next step; later, it is a new burst.
            (false, false) if since < BURST_WINDOW => self.steps.max(1).saturating_add(1),
            (false, false) => 1,
        };
        self.factor(now)
    }

    /// What the burst multiplies a step by right now, or one once its window has passed.
    pub fn factor(&self, now: Instant) -> f32 {
        match self.last {
            Some(at) if now.saturating_duration_since(at) < BURST_WINDOW => {
                (1.0 + BURST_GAIN * self.steps.saturating_sub(1) as f32).min(BURST_MAX)
            }
            _ => 1.0,
        }
    }

    /// What the strip says: the factor while the hold lasts, which is longer than the acceleration so
    /// the number can be read.
    pub fn label(&self, now: Instant) -> f32 {
        match self.last {
            Some(at) if now.saturating_duration_since(at) < BURST_HOLD => {
                (1.0 + BURST_GAIN * self.steps.saturating_sub(1) as f32).min(BURST_MAX)
            }
            _ => 1.0,
        }
    }

    /// How long the strip keeps saying it, so the loop can wake exactly when it has to go.
    pub fn hold_left(&self, now: Instant) -> Option<Duration> {
        let at = self.last?;
        let since = now.saturating_duration_since(at);
        (self.label(now) > 1.0).then(|| BURST_HOLD.saturating_sub(since))
    }
}

/// The multiplier as the strip carries it: one decimal only when it is not whole, so the halves of the
/// ramp read as `1.5x` and the whole ones as `4x`.
pub fn burst_label(factor: f32) -> String {
    if (factor - factor.round()).abs() < 0.05 {
        format!("{}x", factor.round() as i32)
    } else {
        format!("{factor:.1}x")
    }
}

/// One board's conversation: its transcript, its draft, where its diagram goes, and the diagram it
/// placed last time.
///
/// Every board has its own, so a prompt written while one board is on screen can never continue
/// another board's conversation, reuse its context, or replace its diagram.
/// An answer that has finished and is waiting for **Accept** or **Discard** (ADR 0013): its preview
/// is on the board but nothing is in the document until the reader accepts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pending {
    /// The target board's content digest when the request was sent.
    pub board: u64,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub messages: Vec<Message>,
    pub input: TextBuffer,
    pub preedit: String,
    pub error: Option<String>,
    /// How far the log is scrolled, in logical pixels from its top, as it is drawn.
    pub scroll: f32,
    /// Where the wheel has asked the log to be. The drawn offset eases toward it, so a notch glides
    /// instead of jumping.
    pub scroll_target: f32,
    /// Whether the log follows the end of the stream. A user who scrolls up stops following.
    pub follow: bool,
    /// The burst the wheel is in, and the factor that was last drawn, so the strip can be repainted
    /// once when the number expires.
    pub burst: Burst,
    pub burst_drawn: f32,
    /// The left edge of the room the panel leaves, in canvas coordinates, and how wide it is. A ring
    /// grows from its middle; a tree starts at its left edge.
    pub anchor: [f32; 2],
    pub room: f32,
    /// The ink its diagram is drawn in.
    pub color: String,
    /// The diagram as it stands, drawn live only while its own board is the one on screen.
    pub preview: Option<Board>,
    /// The ids of the shapes this conversation placed last time, so a follow-up replaces its own
    /// diagram and nobody else's.
    pub placed_shapes: Vec<u64>,
    /// When the preview was last rebuilt.
    pub last_preview: Instant,
    /// How long the answer was when the preview was last laid out. A stream that has gone quiet must
    /// not be re-parsed: the parse and the layout cost real work, and an endpoint that never closes
    /// its stream would pay it several times a second forever.
    pub preview_len: usize,
    /// What this request was asked to expand, when it was sent with a selection: the answer is laid out
    /// where that selection stood and takes its place.
    pub seed: Option<Seed>,
    /// The elements a selection-scope request described, captured when it was sent: a patch is read
    /// against it, so a reply can only name what the request carried. `None` in a board scope.
    pub manifest: Option<crate::patch::Manifest>,
    /// The patch the last reply asked for, once it has been read and planned.
    pub patch: Option<crate::patch::Patch>,
    /// The committed elements the preview stands in for: the raster leaves them out while it is up.
    pub preview_skip: Vec<crate::canvas::ItemId>,
    /// Where this answer's own box was put on the board, in canvas coordinates. A map grows as the answer
    /// streams, and a fresh search on every rebuild would make it hop across the board; it keeps its
    /// corner while that corner still fits.
    pub place: Option<[f32; 2]>,
    /// The arrangement the diagram on the board was drawn with: what a view switch counts from.
    pub view: Option<MapKind>,
    /// An answer finished while nobody was looking at this conversation: the rail shows a mark, and
    /// opening the conversation is what settles it.
    pub unread: bool,
    /// A finished answer whose preview waits for Accept or Discard; never set while streaming or
    /// failed, and cleared by the commit, a discard or a stale refusal.
    pub pending: Option<Pending>,
    /// The target board's digest frozen when the request was sent: carried through repair rounds and
    /// copied into `pending` once the answer validates.
    pub sent_board: Option<u64>,
    /// How many automatic repair rounds the current exchange has already used. Reset when a new
    /// question starts; view switches and Ctrl+L never touch it.
    pub repairs: usize,
    /// The selected transcript range as character offsets into the messages joined by newlines.
    pub selection: Option<(usize, usize)>,
    /// Where the right-click copy menu was opened, in logical screen pixels; cleared when dismissed.
    pub copy_menu: Option<[f32; 2]>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    /// The question a failed send asked: the last one in the transcript, while an error stands. Nothing
    /// failed, nothing to send again.
    pub fn failed_question(&self) -> Option<String> {
        self.error.as_ref()?;
        self.messages
            .iter()
            .rev()
            .find(|message| message.role == Role::User)
            .map(|message| message.text.clone())
    }

    /// Take the failed attempt back out of the transcript: a send pushes the question and an empty answer
    /// for it, so sending the same words again leaves one attempt in the log rather than two. Repair
    /// notes and failed attempts after the question go with it.
    pub fn forget_failed(&mut self) {
        self.error = None;
        self.repairs = 0;
        while let Some(last) = self.messages.last() {
            let user = last.role == Role::User;
            self.messages.pop();
            if user {
                break;
            }
        }
    }

    pub fn new() -> Self {
        Self {
            messages: Vec::new(),
            input: TextBuffer::new(""),
            preedit: String::new(),
            error: None,
            scroll: 0.0,
            scroll_target: 0.0,
            follow: true,
            burst: Burst::default(),
            burst_drawn: 1.0,
            anchor: [0.0, 0.0],
            room: 0.0,
            color: String::new(),
            preview: None,
            placed_shapes: Vec::new(),
            last_preview: Instant::now(),
            preview_len: 0,
            seed: None,
            manifest: None,
            patch: None,
            preview_skip: Vec::new(),
            place: None,
            view: None,
            unread: false,
            pending: None,
            sent_board: None,
            repairs: 0,
            selection: None,
            copy_menu: None,
        }
    }

    fn last_assistant(&self) -> Option<&Message> {
        self.messages.last().filter(|m| m.role == Role::Assistant)
    }

    pub fn push(&mut self, role: Role, text: String, streaming: bool) {
        self.messages.push(Message {
            role,
            text,
            streaming,
        });
    }

    /// Stop the cursor at the end of an answer that will not grow any further.
    pub fn stop_streaming(&mut self) {
        if let Some(last) = self.messages.last_mut() {
            last.streaming = false;
        }
    }

    /// Move the view for one scroll event. `raw` is already in logical pixels; the burst decides what
    /// it is multiplied by, and the drawn offset catches up over the next frames.
    pub fn scroll_by(&mut self, raw: f32, wheel: bool, now: Instant, max: f32) {
        if raw == 0.0 {
            return;
        }
        let factor = self.burst.take(now, wheel);
        self.scroll_target = (self.scroll_target + raw * factor).clamp(0.0, max);
        self.follow = self.scroll_target >= max;
    }

    /// Ease the drawn offset toward the wheel's. Returns whether it moved, so a frame is only spent on
    /// a scroll that is actually going somewhere.
    pub fn ease_scroll(&mut self, dt: f32) -> bool {
        let delta = self.scroll_target - self.scroll;
        if delta.abs() < 0.05 {
            let landed = self.scroll != self.scroll_target;
            self.scroll = self.scroll_target;
            return landed;
        }
        // Frame-rate independent: the fraction covered in `dt` does not depend on how many frames the
        // loop managed, so a dropped frame slows nothing down.
        let covered = 1.0 - (-dt / SCROLL_TAU).exp();
        self.scroll += delta * covered.clamp(0.0, 1.0);
        true
    }

    /// Whether the drawn offset is still on its way somewhere.
    pub fn scrolling(&self) -> bool {
        self.scroll != self.scroll_target
    }

    /// Keep both the wheel's target and the drawn offset inside the transcript, and follow the end
    /// when the reader has not scrolled away from it.
    pub fn clamp_scroll(&mut self, max: f32) {
        self.scroll_target = if self.follow {
            max
        } else {
            self.scroll_target.clamp(0.0, max)
        };
        self.scroll = self.scroll.clamp(0.0, max);
    }
}

/// What one frame of the panel's motion changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Moved {
    /// The transcript's offset moved: nothing outside the log's window changed.
    pub scroll: bool,
    /// Something the whole card shows changed, such as the strip's multiplier.
    pub view: bool,
}

/// What the rail's AI block has to say while the panel is closed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Attention {
    #[default]
    Idle,
    /// A request is in flight, whether or not the panel is open.
    Working,
    /// An answer finished unread.
    Done,
    /// A request failed or was stopped, and nobody has read why.
    Failed,
}

/// The transcript as one string: every message in order, separated by a newline. Selection offsets are
/// characters in this string so a drag can cross bubbles without knowing which message it started in.
pub fn transcript_text(messages: &[Message]) -> String {
    let mut out = String::new();
    for (index, message) in messages.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(&message.text);
    }
    out
}

/// The selected slice of the transcript, or `None` when nothing non-empty is selected.
pub fn transcript_selected_text(
    messages: &[Message],
    selection: Option<(usize, usize)>,
) -> Option<String> {
    let (anchor, focus) = selection?;
    let (start, end) = (anchor.min(focus), anchor.max(focus));
    if start == end {
        return None;
    }
    let text = transcript_text(messages);
    let selected: String = text.chars().skip(start).take(end - start).collect();
    (!selected.is_empty()).then_some(selected)
}

/// Which of a board's conversations the panel shows. The board has one of its own, opened by `I`; the
/// card under a selection opens a second, whose subject is what is selected. They share the panel and
/// nothing else: no transcript, no draft, no diagram and no error crosses between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// The board's own conversation.
    Board,
    /// The selection's conversation, which the action card's `ai` opens and which expands in place.
    Selection,
}

/// The AI panel: one window, showing one conversation at a time.
///
/// The window is one and its conversations are many: one per board, plus one per board for the
/// selection. The transcript, the draft, the error, the scroll and the diagram belong to a
/// conversation, so switching boards or scopes switches which one is shown and nothing else: no
/// conversation can read another's context or replace another's diagram.
pub struct Chat {
    pub open: bool,
    /// The output the panel is drawn on. One panel, on one screen.
    pub output: Option<u32>,
    /// Whether the input line owns the keyboard.
    pub focus: bool,
    /// The board the shown conversation belongs to, and the one an answer is placed on.
    board: String,
    /// Which of that board's conversations is shown.
    scope: Scope,
    /// `(board, scope)` as one key, so the map is read without allocating a string per frame.
    key: (String, Scope),
    sessions: std::collections::BTreeMap<(String, Scope), Session>,
    /// The session header the Go endpoint wants. One id per process, so a follow-up continues it.
    pub api_session: String,
    /// A press that went down inside the panel owns the pointer until it is released.
    pub pointer_captured: bool,
    /// When the panel last opened: its card slides into place over the rail's own transition, and this
    /// is the clock that drives it. `None` until it has opened once.
    pub open_since: Option<Instant>,
    /// When the panel was last dismissed. The card stays in the overlay until its fold has landed, so
    /// a close is the opening played backwards; `None` when nothing is leaving.
    pub close_since: Option<Instant>,
    /// The conversation an answer is still arriving for. A delta lands there, never in whichever
    /// conversation happens to be on screen when it arrives.
    streaming: Option<(String, Scope)>,
    generation: Option<Generation>,
    rx: Option<mpsc::Receiver<AiEvent>>,
    /// The settings of the request in flight, kept so a repair round can re-ask without re-resolving
    /// the environment. Memory only, like the transcript.
    settings: Option<AiSettings>,
}

impl Default for Chat {
    fn default() -> Self {
        Self::new()
    }
}

impl Chat {
    pub fn new() -> Self {
        let mut sessions = std::collections::BTreeMap::new();
        sessions.insert((String::new(), Scope::Board), Session::new());
        Self {
            open: false,
            output: None,
            focus: false,
            board: String::new(),
            scope: Scope::Board,
            key: (String::new(), Scope::Board),
            sessions,
            api_session: session_id(),
            pointer_captured: false,
            open_since: None,
            close_since: None,
            streaming: None,
            generation: None,
            rx: None,
            settings: None,
        }
    }

    /// Forget a card whose fold has landed: nothing is drawn on any output until it opens again, and
    /// the output it was drawn on goes back to having no panel at all. The conversation stays.
    pub fn finish_close(&mut self) {
        self.close_since = None;
        self.output = None;
    }

    /// The board the shown conversation belongs to, which is where its answer is placed.
    pub fn board(&self) -> &str {
        &self.board
    }

    /// Which of the board's conversations is shown.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// The conversation shown. A scope that has never been asked anything has an empty one, created on
    /// first sight so the panel can always draw something.
    pub fn session(&self) -> &Session {
        self.sessions
            .get(&self.key)
            .expect("a shown conversation always exists")
    }

    pub fn session_mut(&mut self) -> &mut Session {
        self.sessions.entry(self.key.clone()).or_default()
    }

    /// Show `board`'s own conversation. Returns whether what is shown changed, so the caller can stop a
    /// request that belonged to the conversation being left.
    pub fn enter(&mut self, board: &str) -> bool {
        self.enter_scope(board, Scope::Board)
    }

    /// Show one of `board`'s conversations.
    pub fn enter_scope(&mut self, board: &str, scope: Scope) -> bool {
        if self.board == board && self.scope == scope {
            self.sessions.entry(self.key.clone()).or_default();
            return false;
        }
        // A preedit is a composition in flight, not content: it belongs to the conversation it was
        // begun in.
        if let Some(previous) = self.sessions.get_mut(&self.key) {
            previous.preedit.clear();
        }
        self.board = board.to_string();
        self.scope = scope;
        self.key = (self.board.clone(), scope);
        self.sessions.entry(self.key.clone()).or_default();
        true
    }

    /// Forget a board's conversations: the board itself is gone. A panel still showing that board keeps
    /// an empty conversation rather than a hole, so the window can always be drawn.
    pub fn forget(&mut self, board: &str) {
        for scope in [Scope::Board, Scope::Selection] {
            self.sessions.remove(&(board.to_string(), scope));
        }
        if self.board == board {
            self.sessions.insert(self.key.clone(), Session::new());
        }
    }

    /// Clear the shown conversation's live preview: the answer it belonged to is not coming.
    pub fn clear_preview(&mut self) {
        let session = self.session_mut();
        session.preview = None;
        session.patch = None;
        session.preview_skip.clear();
        // The place the answer was to take is part of the preview, not of the conversation: a request
        // that failed or was committed leaves no instruction behind for the next one.
        session.seed = None;
        session.place = None;
        // A reply whose preview is gone is no longer pending, and the request that asked it is over.
        session.pending = None;
    }

    /// Record a failure against `board`'s own conversation, whether or not that board is on screen.
    pub fn fail(&mut self, board: &str, reason: &str) {
        let session = self
            .sessions
            .entry((board.to_string(), Scope::Board))
            .or_default();
        session.preview = None;
        session.patch = None;
        session.preview_skip.clear();
        session.pending = None;
        session.sent_board = None;
        session.error = Some(reason.to_string());
    }

    /// Record a failure against the conversation that asked for the answer, which is not always the one
    /// on screen.
    pub fn fail_asking(&mut self, reason: &str) {
        let key = self.streaming.clone().unwrap_or_else(|| self.key.clone());
        let session = self.sessions.entry(key).or_default();
        session.preview = None;
        session.patch = None;
        session.preview_skip.clear();
        session.pending = None;
        session.sent_board = None;
        session.error = Some(reason.to_string());
    }

    /// How the rail's AI block stands without the panel open: a request in flight, an answer nobody has
    /// read, a failure nobody has read, or nothing.
    pub fn attention(&self) -> Attention {
        if self.streaming() {
            return Attention::Working;
        }
        let unread = self.sessions.values().filter(|session| session.unread);
        let mut seen = Attention::Idle;
        for session in unread {
            if session.error.is_some() {
                return Attention::Failed;
            }
            seen = Attention::Done;
        }
        if matches!(seen, Attention::Idle)
            && self
                .sessions
                .values()
                .any(|session| session.pending.is_some())
        {
            seen = Attention::Done;
        }
        seen
    }

    /// The conversation a request in flight belongs to, which is where its answer lands.
    pub fn streaming_key(&self) -> Option<(String, Scope)> {
        self.streaming.clone()
    }

    /// The conversation on screen, as the key its state is stored under.
    pub fn shown_key(&self) -> (String, Scope) {
        self.key.clone()
    }

    /// One conversation by key, whether or not it is the one on screen.
    pub fn session_at(&self, key: &(String, Scope)) -> Option<&Session> {
        self.sessions.get(key)
    }

    pub fn session_at_mut(&mut self, key: &(String, Scope)) -> Option<&mut Session> {
        self.sessions.get_mut(key)
    }

    /// Take the preview off the board without forgetting what the answer was asked to expand: closing the
    /// panel hides the drawing, it does not cancel the request or the place the answer will take.
    pub fn hide_preview(&mut self) {
        let session = self.session_mut();
        session.preview = None;
        session.patch = None;
        session.preview_skip.clear();
        session.copy_menu = None;
    }

    /// The board an answer is arriving for, if one is.
    pub fn streaming_board(&self) -> Option<&str> {
        self.streaming.as_ref().map(|(board, _)| board.as_str())
    }

    /// Whether a request is still arriving.
    pub fn streaming(&self) -> bool {
        self.generation.is_some()
    }

    /// The transcript and input as the renderer draws them. A copy: the window's state is the app's.
    pub fn view(&self) -> AiView {
        let session = self.session();
        AiView {
            focus: false,
            hover: None,
            hover_grow: 1.0,
            messages: session
                .messages
                .iter()
                .map(|message| AiMessageView {
                    user: message.role == Role::User,
                    repair: message.role == Role::Repair,
                    text: message.text.clone(),
                    streaming: message.streaming,
                })
                .collect(),
            input: session.input.clone(),
            preedit: session.preedit.clone(),
            streaming: self.streaming.as_ref().is_some_and(|key| *key == self.key),
            error: session.error.clone(),
            scroll: session.scroll,
            burst: session.burst_drawn,
            grow: 1.0,
            view: session.view.map(|kind| kind.name()),
            selection: session.selection,
            copy_menu: session.copy_menu,
            pending: session.pending.is_some(),
            summary: if session.pending.is_some() {
                session.patch.as_ref().map(crate::patch::Patch::summary)
            } else {
                None
            },
            disclosure: String::new(),
        }
    }

    /// Move the shown transcript for one scroll event, in logical pixels.
    pub fn scroll_by(&mut self, raw: f32, wheel: bool, now: Instant, max: f32) {
        self.session_mut().scroll_by(raw, wheel, now, max);
    }

    /// Whether the shown transcript is still catching up with the wheel.
    pub fn scrolling(&self) -> bool {
        self.session().scrolling()
    }

    /// What the strip carries right now, and how long until it has to be cleared.
    pub fn burst_label(&self, now: Instant) -> f32 {
        self.session().burst.label(now)
    }

    pub fn burst_hold_left(&self, now: Instant) -> Option<Duration> {
        self.session().burst.hold_left(now)
    }

    /// One frame of the panel's own motion: the transcript easing toward the wheel's offset, and the
    /// burst's number leaving the strip when its window passes.
    pub fn step(&mut self, now: Instant, dt: f32) -> Moved {
        let session = self.session_mut();
        let scrolled = session.ease_scroll(dt);
        let factor = session.burst.label(now);
        let relabelled = session.burst_drawn != factor;
        if relabelled {
            session.burst_drawn = factor;
        }
        Moved {
            scroll: scrolled,
            view: relabelled,
        }
    }

    /// Send the prompt. The caller has already appended the user's message and an empty assistant one,
    /// so the body is built from the transcript as it stands.
    pub fn start(&mut self, settings: AiSettings, ping: Ping) -> Result<(), String> {
        if self.streaming() {
            return Err("a request is already running".into());
        }
        let session = self.session();
        let manifest = session.manifest.clone();
        let Some(prompt) = session
            .messages
            .iter()
            .rev()
            .find(|message| message.role != Role::Assistant)
            .map(|message| prompt_text(message, manifest.is_some()))
        else {
            return Err("there is no prompt to send".into());
        };
        let seed = session.seed.as_ref().map(|seed| seed.text.as_str());
        let body = request_body(
            &settings,
            &session.messages,
            &prompt,
            seed,
            manifest.as_ref(),
        )
        .to_string();
        crate::log::write(&format!(
            "ai: board {}, {} model {}, key {}",
            self.board,
            settings.endpoint,
            settings.model,
            if settings.key.is_empty() {
                "absent"
            } else {
                "set"
            }
        ));
        self.settings = Some(settings.clone());
        let config = curl_config(&settings, &self.api_session, &body);
        let mut child = Command::new("bwrap")
            .args(sandbox_args())
            .arg("--")
            .arg(curl_path())
            .args(CURL_ARGS)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("could not start bwrap: {e}"))?;
        if let Some(mut stdin) = child.stdin.take()
            && let Err(e) = stdin.write_all(config.as_bytes())
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("could not send the request: {e}"));
        }
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the sandbox has no output to read".into());
        };
        let (tx, rx) = mpsc::channel();
        let key_present = !settings.key.is_empty();
        thread::spawn(move || read_stream(stdout, tx, ping, key_present));
        self.generation = Some(Generation { child });
        self.rx = Some(rx);
        self.streaming = Some(self.key.clone());
        Ok(())
    }

    /// Ask the model again after a reply failed validation, when repair rounds remain. Appends the
    /// compact `repair n/2: reason` transcript line and a fresh assistant slot, then starts the request
    /// with the settings of the last attempt.
    pub fn start_repair(&mut self, reason: &str, ping: Ping) -> Result<(), String> {
        if self.streaming() {
            return Err("a request is already running".into());
        }
        let Some(settings) = self.settings.clone() else {
            return Err("there is no request to repair".into());
        };
        let key = self.key.clone();
        let session = self.sessions.entry(key.clone()).or_default();
        if session.repairs >= MAX_REPAIR_ROUNDS {
            return Err("no repair rounds left".into());
        }
        session.repairs += 1;
        let round = session.repairs;
        session.stop_streaming();
        session.error = None;
        session.preview = None;
        session.patch = None;
        session.preview_skip.clear();
        session.preview_len = 0;
        session.last_preview = Instant::now();
        session.selection = None;
        session.copy_menu = None;
        session.push(
            Role::Repair,
            format!("repair {round}/{MAX_REPAIR_ROUNDS}: {reason}"),
            false,
        );
        session.push(Role::Assistant, String::new(), true);
        let started = self.start(settings, ping);
        if started.is_err()
            && let Some(session) = self.sessions.get_mut(&key)
        {
            session.stop_streaming();
        }
        started
    }

    /// Drain what the reader has reported. `true` when anything changed on screen.
    pub fn poll(&mut self) -> bool {
        let mut events = Vec::new();
        let Some(rx) = self.rx.as_ref() else {
            return false;
        };
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        if events.is_empty() {
            return false;
        }
        // The answer belongs to the conversation it was asked in, even if another is on screen now.
        let key = self.streaming.clone().unwrap_or_else(|| self.key.clone());
        let session = self.sessions.entry(key).or_default();
        let mut changed = false;
        let mut finished = false;
        let mut oversized = false;
        for event in events {
            match event {
                AiEvent::Delta(delta) => {
                    let Some(last) = session.last_assistant().map(|m| m.text.len()) else {
                        continue;
                    };
                    if last + delta.len() > MAX_ASSISTANT_BYTES {
                        oversized = true;
                        break;
                    }
                    if let Some(message) = session.messages.last_mut() {
                        message.text.push_str(&delta);
                    }
                    changed = true;
                }
                AiEvent::Done(_status) => finished = true,
                AiEvent::Error(message) => {
                    session.error = Some(message);
                    changed = true;
                    finished = true;
                }
            }
        }
        if oversized {
            session.error = Some("AI response too large".into());
            changed = true;
            finished = true;
        }
        if finished {
            // Dropping the receiver stops the reader as soon as its next send fails, and dropping the
            // generation kills and reaps the child.
            self.rx = None;
            self.generation = None;
            self.streaming = None;
            session.stop_streaming();
        }
        changed
    }

    /// Stop the request in flight, keeping what has already arrived. Closing the panel is one caller;
    /// a failed or stopped request is another.
    pub fn abort(&mut self) {
        self.rx = None;
        self.generation = None;
        let key = self.streaming.take().unwrap_or_else(|| self.key.clone());
        if let Some(session) = self.sessions.get_mut(&key) {
            for message in &mut session.messages {
                message.streaming = false;
            }
        }
    }
}

/// What a transcript row says to the model. A repair note is the user turn that states the rejection;
/// a user row is the prompt as typed. A patch repair repeats the marker rule, because a rejected layout
/// makes the model add or rename a node and it tends to invent a `#<id>` instead of leaving it bare.
fn prompt_text(message: &Message, patch: bool) -> String {
    match message.role {
        Role::User => message.text.clone(),
        Role::Repair => {
            let reason = message
                .text
                .split_once(": ")
                .map_or(message.text.as_str(), |(_, reason)| reason);
            if patch {
                format!(
                    "The previous arrangement could not be drawn: {reason}. Reply with only a corrected \
                     fenced `mermaid` block; name existing elements only with `#<id>` from the element \
                     list, and write an added element's label without a marker."
                )
            } else {
                format!(
                    "The previous diagram could not be drawn: {reason}. Reply with only a corrected fenced \
                     `mermaid` block using `mindmap` or a tree-shaped `flowchart`."
                )
            }
        }
        Role::Assistant => message.text.clone(),
    }
}

/// One session id per process, which is what the Go endpoint groups a conversation by.
fn session_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    format!("ses_{nanos:016x}{:08x}", std::process::id())
}

/// The OpenAI-compatible request body: one system turn, the history that has landed, and the prompt.
/// The system turn: the mind-map rules, and the words of the selection the answer is to expand.
fn system_prompt(seed: Option<&str>, manifest: Option<&crate::patch::Manifest>) -> String {
    if let Some(manifest) = manifest {
        return format!("{PATCH_PROMPT}{}", manifest.prompt());
    }
    match seed.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => format!(
            "{SYSTEM_PROMPT}\n\nThe user selected this content on the board and wants it expanded in \
             place; the map's root is its subject:\n{text}"
        ),
        None => SYSTEM_PROMPT.to_string(),
    }
}

fn request_body(
    settings: &AiSettings,
    messages: &[Message],
    prompt: &str,
    seed: Option<&str>,
    manifest: Option<&crate::patch::Manifest>,
) -> Value {
    let landed: Vec<&Message> = messages
        .iter()
        .take(messages.len().saturating_sub(2))
        .filter(|message| !message.streaming && !message.text.trim().is_empty())
        .collect();
    let history: Vec<Value> = landed[landed.len().saturating_sub(MAX_HISTORY_MESSAGES)..]
        .iter()
        .map(|message| {
            let role = match message.role {
                Role::User | Role::Repair => "user",
                Role::Assistant => "assistant",
            };
            json!({ "role": role, "content": prompt_text(message, manifest.is_some()) })
        })
        .collect();
    let mut turns = Vec::with_capacity(history.len() + 2);
    turns.push(json!({ "role": "system", "content": system_prompt(seed, manifest) }));
    turns.extend(history);
    turns.push(json!({ "role": "user", "content": prompt }));
    json!({
        "model": settings.model,
        "messages": turns,
        "stream": true,
    })
}

/// The arguments `curl` is given: unbuffered, and the whole configuration — URL, credential, body —
/// read from stdin, so nothing about the request is in the process table.
const CURL_ARGS: [&str; 3] = ["-N", "-K", "-"];

/// The sandbox's own arguments, without `curl`'s.
///
/// The environment inside is empty. Everything the request needs — endpoint, credential, session,
/// timeout and body — travels in curl's configuration on stdin, so it is in no argv and in no
/// environment of any process on the machine.
fn sandbox_args() -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--clearenv",
        "--unshare-all",
        "--share-net",
        "--die-with-parent",
        // No controlling terminal for the sandboxed process to inject keystrokes into.
        "--new-session",
        "--ro-bind",
        "/usr",
        "/usr",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    // `/bin`, `/lib` and `/lib64` are symlinks into `/usr` on most current distributions and real
    // directories on the rest. Binding the source of a symlink would put a directory where the
    // loader expects the link, so the link is reproduced as a link and a real directory is bound.
    for path in ["/bin", "/sbin", "/lib", "/lib64"] {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                if let Ok(target) = std::fs::read_link(path) {
                    args.push("--symlink".into());
                    args.push(target.into());
                    args.push(path.into());
                }
            }
            Ok(_) => {
                args.push("--ro-bind".into());
                args.push(path.into());
                args.push(path.into());
            }
            Err(_) => {}
        }
    }
    // Only what this machine actually has: a distribution that keeps its CA bundle somewhere else is
    // not an error, it is one fewer bind.
    for path in [
        "/etc/ssl",
        "/etc/ca-certificates",
        "/etc/pki",
        "/etc/resolv.conf",
        "/etc/hosts",
        "/etc/nsswitch.conf",
    ] {
        if Path::new(path).exists() {
            args.push("--ro-bind".into());
            args.push(path.into());
            args.push(path.into());
        }
    }
    args.push("--proc".into());
    args.push("/proc".into());
    args.push("--dev".into());
    args.push("/dev".into());
    args
}

/// `curl` by absolute path, and from a directory the sandbox binds: with an empty environment there
/// is no `PATH` inside, so the path is resolved here.
fn curl_path() -> PathBuf {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("curl");
            if candidate.starts_with("/usr") && candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from("/usr/bin/curl")
}

/// Escape for a curl configuration value: a quoted value ends at a quote and continues on the same
/// line, so the backslash, the quote and the whitespace that would end the line are escaped — the
/// backslash first, because every later pass introduces one.
fn escape_curl_config(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

/// The proxy lines for a curl configuration, from what the caller found in the environment. One value
/// per request: an https URL prefers `HTTPS_PROXY`, then `ALL_PROXY`, then `HTTP_PROXY`, which is
/// curl's own order.
fn proxy_config(
    https_proxy: Option<&str>,
    all_proxy: Option<&str>,
    http_proxy: Option<&str>,
    no_proxy: Option<&str>,
) -> String {
    let proxy = [https_proxy, all_proxy, http_proxy]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty());
    let mut lines = String::new();
    if let Some(proxy) = proxy {
        lines.push_str(&format!("proxy = \"{}\"\n", escape_curl_config(proxy)));
    }
    if let Some(no_proxy) = no_proxy.map(str::trim).filter(|value| !value.is_empty()) {
        lines.push_str(&format!("noproxy = \"{}\"\n", escape_curl_config(no_proxy)));
    }
    lines
}

/// The whole request as curl's own configuration, which the child reads on stdin: where to go, how to
/// authenticate, how long to wait, and the body. `-K -` is what keeps every one of them out of the
/// process table, and curling the body in the same file is why the request needs no second stream.
fn curl_config(settings: &AiSettings, session: &str, body: &str) -> String {
    let authorization = if settings.key.is_empty() {
        String::new()
    } else {
        format!(
            "header = \"Authorization: Bearer {}\"\n",
            escape_curl_config(&settings.key)
        )
    };
    let proxy = proxy_config(
        std::env::var("HTTPS_PROXY").ok().as_deref(),
        std::env::var("ALL_PROXY").ok().as_deref(),
        std::env::var("HTTP_PROXY").ok().as_deref(),
        std::env::var("NO_PROXY").ok().as_deref(),
    );
    format!(
        "url = \"{url}\"\n\
         request = \"POST\"\n\
         {authorization}\
         header = \"Content-Type: application/json\"\n\
         header = \"Accept: text/event-stream\"\n\
         header = \"x-opencode-session: {session}\"\n\
         {proxy}\
         no-buffer\n\
         connect-timeout = 15\n\
         max-time = {timeout}\n\
         silent\n\
         show-error\n\
         fail-with-body\n\
         data-binary = \"{body}\"\n\
         write-out = \"\\n__SGRAFFITO_HTTP__%{{response_code}}\\n\"\n",
        url = escape_curl_config(&settings.endpoint),
        session = escape_curl_config(session),
        timeout = settings.timeout.as_secs().max(1),
        body = escape_curl_config(body),
    )
}

/// Read the stream on its own thread: `data:` lines carry deltas, the write-out line carries the HTTP
/// status, and the end of the stream decides whether the request worked.
fn read_stream(
    stdout: impl std::io::Read,
    tx: mpsc::Sender<AiEvent>,
    ping: Ping,
    key_present: bool,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut status: Option<u16> = None;
    let mut body = String::new();
    let mut content = false;
    let mut reported = false;
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some(rest) = trimmed.strip_prefix("data:") {
            let data = rest.trim();
            if data == "[DONE]" {
                break;
            }
            if data.is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(message) = value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
            {
                // The endpoint's own sentence replaces the raw body, and reading goes on: the HTTP
                // status arrives in the write-out after the body, and it is what decides whether this
                // is a credentials problem the user can fix.
                body = message.to_string();
                reported = true;
                continue;
            }
            if let Some(delta) = value
                .get("choices")
                .and_then(|choices| choices.get(0))
                .and_then(|choice| choice.get("delta"))
                .and_then(|delta| delta.get("content"))
                .and_then(Value::as_str)
            {
                content = true;
                report(&tx, &ping, AiEvent::Delta(delta.to_string()));
            }
            continue;
        }
        if let Some(code) = trimmed.strip_prefix("__SGRAFFITO_HTTP__") {
            status = code.trim().parse().ok();
            continue;
        }
        // `--fail-with-body` prints the error body and no events, so anything that is not an event
        // before the first delta is what the endpoint said instead of an answer.
        if !trimmed.trim().is_empty() && !content {
            body.push_str(trimmed);
            body.push('\n');
        }
    }
    let code = status.unwrap_or(200);
    if code >= 400 || reported {
        report(
            &tx,
            &ping,
            AiEvent::Error(status_message(code, &body, key_present)),
        );
    } else if !content {
        report(
            &tx,
            &ping,
            AiEvent::Error("the AI request ended without a response".into()),
        );
    } else {
        report(&tx, &ping, AiEvent::Done(code));
    }
}

/// How a failed request reads in the panel.
///
/// A gateway answering 401 or 403 with no key in the request is the one failure a user fixes in the
/// configuration, so the message names the ways in. The key is never echoed; nothing here is secret.
pub fn status_message(status: u16, body: &str, key_present: bool) -> String {
    let body = body.trim();
    let mut message = if status >= 400 {
        if body.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {body}")
        }
    } else if body.is_empty() {
        "the AI request failed".to_string()
    } else {
        body.to_string()
    };
    if !key_present && matches!(status, 401 | 403) {
        message.push_str(
            " (no API key was sent: set OPENCODE_GO_API_KEY, OPENCODE_ZEN_API_KEY, \
             OPENCODE_API_KEY, [ai].api_key_env, [ai].api_key_command, or [ai].api_key)",
        );
    }
    message
}

fn report(tx: &mpsc::Sender<AiEvent>, ping: &Ping, event: AiEvent) {
    if tx.send(event).is_ok() {
        ping.ping();
    }
}

/// How the layout asks for a text measurement: the text, its size, and the width to wrap at. The
/// renderer supplies it, so a box fits the glyphs the frame will draw rather than an estimate.
pub type TextMeasure<'a> = dyn FnMut(&str, f32, Option<f32>) -> (f32, f32) + 'a;

/// One node of a parsed mind map, as the model wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MindNode {
    pub text: String,
    pub children: Vec<MindNode>,
}

/// The last Mermaid block an answer contains. A model that corrects itself in the same message leaves
/// two blocks, and the correction is the one to draw.
pub fn extract_mermaid(text: &str) -> Option<String> {
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in text.lines() {
        match &mut current {
            Some(lines) => {
                if line.trim() == "```" {
                    blocks.push(lines.join("\n"));
                    current = None;
                } else {
                    lines.push(line);
                }
            }
            None => {
                if let Some(info) = line.trim().strip_prefix("```")
                    && info.trim_start().starts_with("mermaid")
                {
                    current = Some(Vec::new());
                }
            }
        }
    }
    // An unterminated block is what a streaming answer looks like for most of its life.
    if let Some(lines) = current {
        blocks.push(lines.join("\n"));
    }
    if let Some(last) = blocks.pop() {
        return Some(last);
    }
    let trimmed = text.trim_start();
    if trimmed
        .lines()
        .next()
        .is_some_and(|line| line.trim() == "mindmap")
    {
        return Some(text.trim().to_string());
    }
    None
}

/// Parse the `mindmap` subset this build understands: one root, two spaces of indentation per level,
/// and an optional shape wrapper around a node's text.
///
/// A depth jump is clamped to one level deeper than the line above, because Mermaid itself tolerates
/// it and a model that indents by four spaces for a grandchild should not lose the diagram.
pub fn parse_mindmap(source: &str) -> Result<MindNode, String> {
    let mut header = false;
    let mut nodes: Vec<(usize, String)> = Vec::new();
    // The root's own indentation is the baseline: Mermaid writes the root two spaces in, so a level is
    // two spaces past wherever the first node starts, not past the left margin.
    let mut base: Option<usize> = None;
    for raw in source.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("%%") || trimmed.starts_with("::icon") {
            continue;
        }
        if !header {
            if trimmed != "mindmap" {
                return Err("AI did not return a Mermaid mindmap".into());
            }
            header = true;
            continue;
        }
        let mut indent = 0usize;
        for c in raw.chars() {
            match c {
                ' ' => indent += 1,
                '\t' => indent += 2,
                _ => break,
            }
        }
        let base = *base.get_or_insert(indent);
        let depth = indent.saturating_sub(base) / 2;
        nodes.push((depth, node_text(trimmed)));
    }
    // The last line of a streaming answer may be half a node; the previous preview stays while it
    // completes.
    if nodes
        .last()
        .is_some_and(|(_, text)| has_unclosed_wrapper(text))
    {
        nodes.pop();
    }
    if nodes.is_empty() {
        return Err("AI did not return a Mermaid mindmap".into());
    }
    let mut stack: Vec<MindNode> = Vec::new();
    let mut count = 0usize;
    for (depth, text) in nodes {
        if text.chars().count() > MAX_MINDMAP_LABEL_CHARS {
            return Err(format!(
                "a node label is longer than {MAX_MINDMAP_LABEL_CHARS} characters"
            ));
        }
        if stack.is_empty() {
            stack.push(MindNode {
                text,
                children: Vec::new(),
            });
            count = 1;
            continue;
        }
        if depth == 0 {
            return Err("the mind map needs exactly one root".into());
        }
        count += 1;
        if count > MAX_MINDMAP_NODES {
            return Err("the mind map has too many nodes".into());
        }
        let want = depth.min(stack.len());
        if want > MAX_MINDMAP_DEPTH {
            return Err(format!(
                "the mind map is deeper than {MAX_MINDMAP_DEPTH} levels below the root"
            ));
        }
        while stack.len() > want {
            let Some(node) = stack.pop() else { break };
            if let Some(parent) = stack.last_mut() {
                parent.children.push(node);
            }
        }
        stack.push(MindNode {
            text,
            children: Vec::new(),
        });
    }
    while stack.len() > 1 {
        let Some(node) = stack.pop() else { break };
        if let Some(parent) = stack.last_mut() {
            parent.children.push(node);
        }
    }
    stack
        .pop()
        .ok_or_else(|| "AI did not return a Mermaid mindmap".to_string())
}

/// Which diagram syntax an answer's block is written in. The model names the kind of thinking; the
/// syntax says how it is written down, and the geometry is the same pipeline either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// A Mermaid `mindmap`: indentation is the structure.
    Mindmap,
    /// A `flowchart`/`graph`: arrows are the structure, and the direction token is the reading direction.
    Flowchart,
}

/// What an answer's block holds, after its syntax is read: the structure to draw, and the arrangement its
/// syntax implies, which the rules and the answer's own `%%` line may still overrule.
#[derive(Debug, Clone)]
pub struct Parsed {
    pub tree: MindNode,
    pub syntax: Syntax,
    pub view: Option<MapKind>,
}

/// Read a Mermaid block: a `mindmap` or a tree-shaped `flowchart`. Both become the one structure the
/// layout understands — nodes and parents — so no geometry knows which syntax produced it.
pub fn parse_diagram(source: &str) -> Result<Parsed, String> {
    let first = source
        .lines()
        .find(|line| {
            let line = line.trim();
            !line.is_empty() && !line.starts_with("%%")
        })
        .map(|line| line.trim().to_string())
        .unwrap_or_default();
    let word = first.split_whitespace().next().unwrap_or_default();
    match word {
        "mindmap" => {
            let tree = parse_mindmap(source)?;
            Ok(Parsed {
                tree,
                syntax: Syntax::Mindmap,
                // A mind map's syntax says nothing about the arrangement; its optional layout hint and
                // the shape rules are what the layout reads.
                view: None,
            })
        }
        "flowchart" | "graph" => flowchart_tree(source, &first).map(|tree| Parsed {
            tree,
            syntax: Syntax::Flowchart,
            view: Some(flowchart_view(&first)),
        }),
        "timeline" | "quadrantChart" => {
            Err("sgraffito draws mind maps and tree-shaped flowcharts only".into())
        }
        _ => Err("AI did not return a Mermaid mindmap or tree-shaped flowchart".into()),
    }
}

/// The reading direction a flowchart names: `LR` reads right, everything else (top-down, bottom-up,
/// right-left) is drawn downwards, because that is the axis a chain of steps is written on.
fn flowchart_view(header: &str) -> MapKind {
    let mut words = header.split_whitespace();
    let _ = words.next();
    match words.next() {
        Some("LR") => MapKind::Tree(Dir::Right),
        _ => MapKind::Tree(Dir::Down),
    }
}

/// One end of a flowchart edge: its id, and the text it was given if any.
fn flowchart_end(raw: &str) -> (String, Option<String>) {
    let raw = raw.trim();
    let split = raw.find(['(', '[', '{', '>']).unwrap_or(raw.len());
    let (id, wrapper) = raw.split_at(split);
    let id = id.trim().to_string();
    let text = if wrapper.trim().is_empty() {
        None
    } else {
        let text = node_text(wrapper.trim());
        (!text.is_empty()).then_some(text)
    };
    (id, text)
}

/// A flowchart as a tree: the one node nothing points at is the root, every other node hangs from the
/// node its first arrow comes from. A graph with a merge (a node with two parents) is refused rather
/// than flattened, because a tree would draw a different diagram from the one written.
fn flowchart_tree(source: &str, header: &str) -> Result<MindNode, String> {
    let _ = header;
    let mut labels: std::collections::BTreeMap<String, String> = Default::default();
    let mut order: Vec<String> = Vec::new();
    let mut parents: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    let mut note = |id: &str, text: &Option<String>| {
        if !labels.contains_key(id) {
            order.push(id.to_string());
            labels.insert(
                id.to_string(),
                text.clone().unwrap_or_else(|| id.to_string()),
            );
        } else if let Some(text) = text
            && !text.is_empty()
        {
            labels.insert(id.to_string(), text.clone());
        }
    };
    for raw in source.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("%%")
            || line == "end"
            || line.starts_with("subgraph")
            || line.starts_with("classDef")
            || line.starts_with("class ")
            || line.starts_with("style ")
            || line.starts_with("linkStyle")
            || line.starts_with("click ")
            || line.starts_with("direction ")
        {
            continue;
        }
        if line == "flowchart"
            || line.starts_with("flowchart ")
            || line == "graph"
            || line.starts_with("graph ")
        {
            continue;
        }
        // `A[One] --> B[Two] --> C[Three]`, with an optional edge label after the arrow.
        let Some((first, tail)) = line.split_once("-->") else {
            continue;
        };
        let (from_id, from_text) = flowchart_end(first);
        note(&from_id, &from_text);
        let mut cursor = tail;
        loop {
            let (to_id, to_text) = match cursor.split_once("-->") {
                Some((head, next)) => {
                    let (id, text) = flowchart_end(head);
                    cursor = next;
                    (id, text)
                }
                None => {
                    let head = cursor.split_once("|").map_or(cursor, |(head, _)| head);
                    let (id, text) = flowchart_end(head);
                    (id, text)
                }
            };
            note(&to_id, &to_text);
            parents.entry(to_id).or_default().push(from_id.clone());
            if !cursor.contains("-->") {
                break;
            }
        }
    }
    if labels.is_empty() {
        return Err("the flowchart has no arrows to draw".into());
    }
    let roots: Vec<&String> = order
        .iter()
        .filter(|id| !parents.contains_key(*id))
        .collect();
    if roots.len() != 1 {
        return Err("the flowchart needs exactly one start: draw a mind map instead".into());
    }
    if let Some((id, _)) = parents.iter().find(|(_, from)| from.len() > 1) {
        return Err(format!(
            "the flowchart joins back at '{id}', which a tree cannot draw"
        ));
    }
    fn build(
        id: &str,
        labels: &std::collections::BTreeMap<String, String>,
        parents: &std::collections::BTreeMap<String, Vec<String>>,
        count: &mut usize,
        depth: usize,
    ) -> Result<MindNode, String> {
        *count += 1;
        if *count > MAX_MINDMAP_NODES {
            return Err("the mind map has too many nodes".into());
        }
        if depth > MAX_MINDMAP_DEPTH {
            return Err(format!(
                "the mind map is deeper than {MAX_MINDMAP_DEPTH} levels below the root"
            ));
        }
        let text = labels.get(id).cloned().unwrap_or_else(|| id.to_string());
        if text.chars().count() > MAX_MINDMAP_LABEL_CHARS {
            return Err(format!(
                "a node label is longer than {MAX_MINDMAP_LABEL_CHARS} characters"
            ));
        }
        let mut children = Vec::new();
        for (child, from) in parents {
            if from.first().is_some_and(|parent| parent == id) {
                children.push(build(child, labels, parents, count, depth + 1)?);
            }
        }
        Ok(MindNode { text, children })
    }
    let mut count = 0;
    let tree = build(roots[0], &labels, &parents, &mut count, 0)?;
    Ok(tree)
}

/// What a node says, from the line the model wrote.
///
/// Mermaid's node syntax is an id followed by an optional shape: `root((Robot))`, `wheels[Wheels]`,
/// `plan{Risk}`. The id is the node's name in the source, not its text, so the wrapper's contents are
/// what is drawn; a line with no wrapper is its own text. The reversed round forms Mermaid also accepts
/// (`)text(`, `))text((`) are stripped the same way.
fn node_text(raw: &str) -> String {
    for (open, close) in [("))", "(("), (")", "(")] {
        if let Some(inner) = raw
            .strip_prefix(open)
            .and_then(|rest| rest.strip_suffix(close))
        {
            let inner = inner.trim();
            if !inner.is_empty() {
                return inner.to_string();
            }
        }
    }
    for (open, close) in [
        ("((", "))"),
        ("{{", "}}"),
        ("[", "]"),
        ("{", "}"),
        ("(", ")"),
    ] {
        if let Some(inner) = raw
            .find(open)
            .and_then(|start| raw[start..].strip_prefix(open))
            .and_then(|rest| rest.strip_suffix(close))
        {
            let inner = inner.trim();
            if !inner.is_empty() {
                return inner.to_string();
            }
        }
    }
    raw.to_string()
}

/// Whether a node's text opens a wrapper it has not closed yet, which is what a half-received line
/// looks like.
fn has_unclosed_wrapper(text: &str) -> bool {
    let mut depth = 0i32;
    for c in text.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    depth > 0
}

/// Which arrangement a map is drawn with. The model may name one in a `%%` line inside its Mermaid
/// block; a map that names none gets a sensible default, because the shape of the diagram is the
/// reader's first clue about what kind of thinking it holds.
///
/// Which way a decomposition grows. A decomposition of a topic reads to the right, a column per
/// level; a decomposition of an organisation or a process reads downwards, a row per level, because a
/// chain of "then" is vertical. The nodes stay upright either way: only the layers swap axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dir {
    Right,
    Down,
}

impl Dir {
    /// A node's extent along the depth axis: the way its children grow away from it.
    fn along(self, size: [f32; 2]) -> f32 {
        match self {
            Dir::Right => size[0],
            Dir::Down => size[1],
        }
    }

    /// A node's extent across the depth axis: the way its siblings stand beside it.
    fn across(self, size: [f32; 2]) -> f32 {
        match self {
            Dir::Right => size[1],
            Dir::Down => size[0],
        }
    }

    /// A canvas point from a distance along the depth axis and a distance across it.
    fn point(self, along: f32, across: f32) -> [f32; 2] {
        match self {
            Dir::Right => [along, across],
            Dir::Down => [across, along],
        }
    }
}

/// The arrangements a map can be drawn with: the four jobs a mind map does, plus the direction a
/// decomposition reads in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapKind {
    /// 发散: the root at the centre, branches on rings, clockwise from the right.
    Radial,
    /// 分解: a decomposition, one column per level to the right or one row per level down.
    Tree(Dir),
    /// 因果: causes of one effect, hung off a horizontal spine.
    Fishbone,
    /// 对比: exactly two subjects and the attributes they share between them.
    Compare,
    /// 表格: a level with more siblings than one column holds — the first-level branches as cells of a
    /// table, each cell its own column of children under a centred title.
    Grid,
}

impl MapKind {
    pub fn name(self) -> &'static str {
        match self {
            MapKind::Radial => "radial",
            MapKind::Tree(Dir::Right) => "tree",
            MapKind::Tree(Dir::Down) => "tree-down",
            MapKind::Fishbone => "fishbone",
            MapKind::Compare => "compare",
            MapKind::Grid => "grid",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "radial" | "ring" => Some(MapKind::Radial),
            "tree" | "right" | "tree-right" => Some(MapKind::Tree(Dir::Right)),
            "down" | "tree-down" | "org" | "flow" => Some(MapKind::Tree(Dir::Down)),
            "fishbone" | "cause" => Some(MapKind::Fishbone),
            "compare" | "comparison" | "bubble" => Some(MapKind::Compare),
            "grid" | "table" => Some(MapKind::Grid),
            _ => None,
        }
    }
}

/// The optional **Layout hint** an answer carries in a `%% sgraffito layout: <kind>` line in its Mermaid
/// block. It adds one arrangement to the candidates the rules cost; **Fit** chooses among them and may
/// override the hint.
pub fn layout_hint(source: &str) -> Option<MapKind> {
    for line in source.lines() {
        let Some(rest) = line.trim().strip_prefix("%%") else {
            continue;
        };
        let Some(value) = rest.trim().strip_prefix("sgraffito layout:") else {
            continue;
        };
        return MapKind::from_name(value);
    }
    None
}

/// The arrangement a map that named none gets: a hierarchy three levels deep or more is a
/// decomposition and reads to the right; anything shallower is a brainstorm and goes on a ring.
pub fn inferred_kind(tree: &MindNode) -> MapKind {
    if levels(tree) >= 3 {
        MapKind::Tree(Dir::Right)
    } else {
        MapKind::Radial
    }
}

/// Whether a map is one chain: every node has at most one child. A chain is a sequence — a process, a
/// history — and it reads as a list rather than as a decomposition, down or across.
pub fn is_chain(tree: &MindNode) -> bool {
    tree.children.len() <= 1 && tree.children.iter().all(is_chain)
}

/// A level with this many siblings is a table's worth: a ring of them is a sun, a column of them runs off
/// the screen, and cells wrap.
const WIDE_LEVEL: usize = 6;

/// Whether the map is a comparison: exactly two first-level subjects that share at least one attribute,
/// which is what `compare_place` draws side by side with the shared one between them.
pub fn is_comparison(tree: &MindNode) -> bool {
    let [left, right] = tree.children.as_slice() else {
        return false;
    };
    left.children.iter().any(|a| {
        right
            .children
            .iter()
            .any(|b| a.text.eq_ignore_ascii_case(&b.text))
    })
}

/// What the shape of the tree says the map is, and which readings of it are worth costing before any
/// hint is added. The cost chooses between the readings the rule leaves open and the place they stand in.
pub fn rule_kinds(tree: &MindNode) -> Vec<MapKind> {
    if is_comparison(tree) {
        return vec![MapKind::Compare];
    }
    // A first level this wide is a table whatever hangs under it: cells wrap, a column does not.
    if tree.children.len() >= WIDE_LEVEL {
        return vec![MapKind::Grid];
    }
    // A chain is the same list whichever way it is read, so both directions are costed.
    if is_chain(tree) && levels(tree) >= 3 {
        return vec![MapKind::Tree(Dir::Right), MapKind::Tree(Dir::Down)];
    }
    if levels(tree) >= 3 {
        return vec![MapKind::Tree(Dir::Right), MapKind::Tree(Dir::Down)];
    }
    vec![MapKind::Radial]
}

/// The arrangements worth switching between for this structure, in the order a reader tries them: the
/// two readings of a decomposition, then the ring, then the semantic shapes it supports. Every one of
/// them is drawn from the same tree — switching asks the model nothing.
pub fn view_cycle(tree: &MindNode) -> Vec<MapKind> {
    // The reading the structure itself suggests comes first, then every other shape this structure can
    // actually take: switching walks from the natural view outwards instead of from a fixed list.
    let mut views = rule_kinds(tree);
    for kind in [
        MapKind::Tree(Dir::Right),
        MapKind::Tree(Dir::Down),
        MapKind::Radial,
        MapKind::Grid,
        MapKind::Compare,
        MapKind::Fishbone,
    ] {
        let kind = fit_kind(kind, tree);
        if !views.contains(&kind) {
            views.push(kind);
        }
    }
    views
}

/// The arrangement after `current` in the cycle, wrapping. A view that is not in the cycle (the answer
/// named a shape this structure cannot take) starts at the top.
pub fn next_view(current: Option<MapKind>, tree: &MindNode) -> MapKind {
    let views = view_cycle(tree);
    match current.and_then(|kind| views.iter().position(|view| *view == kind)) {
        Some(index) => views[(index + 1) % views.len()],
        None => views[0],
    }
}

/// The arrangement a map may actually use. A comparison needs exactly two first-level nodes and a
/// fishbone needs something to hang on the spine, so a map that cannot be drawn that way falls back to
/// the ring instead of being refused: the answer is still a mind map, just not the shape it asked for.
pub fn fit_kind(kind: MapKind, tree: &MindNode) -> MapKind {
    match kind {
        MapKind::Compare if tree.children.len() != 2 => MapKind::Radial,
        MapKind::Grid | MapKind::Fishbone if tree.children.is_empty() => MapKind::Radial,
        other => other,
    }
}

/// A node as it is drawn: its box, its place, and the nodes it hangs from. Most layouts have one
/// parent; a comparison's shared attribute hangs from both subjects.
struct Placed {
    id: u64,
    /// The root is depth 0 and every child is one deeper. The radial rings and the styling pass read
    /// it; the other arrangements keep it for whatever draws them.
    #[allow(dead_code)] // read by the renderer's styling pass, which lands separately
    pub depth: usize,
    parents: Vec<u64>,
    centre: [f32; 2],
    size: [f32; 2],
    text: String,
}

/// The diagram's box padding around its text, and the ring step between depths.
const NODE_PADDING: f32 = 10.0;

/// The three looks a node can have — root, first-level branch, everything under it — in one table, so a
/// diagram reads as a hierarchy instead of eighteen boxes of one face. A tier carries its text size, its
/// stroke weight, the roundness kind its outline is traced with (`3` is a stadium, `2` follows the box's
/// own height) and the opacity its fill is drawn at: the pen's colour at three strengths, never a colour
/// the pen did not choose.
#[derive(Clone, Copy)]
struct Tier {
    text: f32,
    stroke: f32,
    roundness: u8,
    fill_alpha: u8,
    min_width: f32,
    max_width: f32,
    min_height: f32,
}

const TIERS: [Tier; 3] = [
    Tier {
        text: 17.0,
        stroke: 2.4,
        roundness: 3,
        fill_alpha: 0x42,
        min_width: 140.0,
        max_width: 220.0,
        min_height: 44.0,
    },
    Tier {
        text: 15.0,
        stroke: 1.8,
        roundness: 2,
        fill_alpha: 0x1f,
        min_width: 120.0,
        max_width: 200.0,
        min_height: 40.0,
    },
    Tier {
        text: 13.0,
        stroke: 1.3,
        roundness: 2,
        fill_alpha: 0x00,
        min_width: 100.0,
        max_width: 180.0,
        min_height: 34.0,
    },
];

fn tier(depth: usize) -> Tier {
    TIERS[depth.min(TIERS.len() - 1)]
}
const EDGE_STROKE: f32 = 1.5;
const RING_STEP: f32 = 190.0;
/// The gap kept between two boxes sharing a ring. The ring's radius grows with the circumference its
/// boxes need, so this is what keeps a crowded ring from folding its siblings into one another.
const RING_GAP: f32 = 28.0;
/// The gap between the columns of a tree, and between the rows of one.
const TREE_COLUMN_GAP: f32 = 44.0;
const TREE_ROW_GAP: f32 = 22.0;
/// How much room a branch keeps around the nodes it holds, and above the title that names it: the title
/// is a node of its own, standing ahead of what hangs from it.
const GROUP_PADDING: f32 = 18.0;
const GROUP_TITLE_GAP: f32 = 10.0;
/// Edges are drawn through their bends as a smooth curve: Excalidraw's proportional roundness.
const EDGE_ROUNDNESS: u8 = 2;
/// How much one axis has to dominate the other before an edge is routed as an elbow rather than a
/// straight diagonal: root-to-subject at 45° is a diagonal, a stack of attributes is an elbow.
const ELBOW_RATIO: f32 = 1.6;
/// How far a decomposition's edge reaches sideways before it turns, as a fraction of the corridor it
/// crosses: at half, the curve keeps its S instead of bulging into a block.
const COLUMN_HANDLE: f32 = 0.5;
/// How many pieces a decomposition's S is sampled into. The curve is drawn through these points, so they
/// are the shape: a handful is enough for a curve that is smooth at both ends.
const COLUMN_SAMPLES: usize = 6;

/// A point on the cubic through `a`, `b`, `c` and `d`.
fn cubic(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2], t: f32) -> [f32; 2] {
    let u = 1.0 - t;
    let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    [
        w0 * a[0] + w1 * b[0] + w2 * c[0] + w3 * d[0],
        w0 * a[1] + w1 * b[1] + w2 * c[1] + w3 * d[1],
    ]
}
/// How far a fishbone's bones rise off its spine, how far apart they sit, how far their own children
/// step away from them in x, and the gaps that keep the stack of children clear of the cause and of
/// one another.
const FISH_RISE: f32 = 120.0;
const FISH_SPACING: f32 = 210.0;
const FISH_STEP: f32 = 66.0;
/// The most a fishbone's spacing is squeezed to fit the room it was given. Past this the boxes would
/// collide: the causes are spaced by their own widths, so the layout stops when it would fold.
const FISH_SQUEEZE_MIN: f32 = 0.62;

/// How close a route vertex has to be to a node's border or to an edge's own end before it is a
/// duplicate rather than a bend, in canvas pixels.
const EDGE_TRIM_INSET: f32 = 1.0;
const FISH_CHILD_GAP: f32 = 11.0;
const FISH_ROW_GAP: f32 = 14.0;
/// The gap kept between the shared column of a comparison and the two subject columns.
const COMPARE_GAP: f32 = 44.0;
/// The gap between a subject and its own stack, and between a comparison's shared attribute boxes.
const COMPARE_STACK_GAP: f32 = 44.0;

/// The box a node's text needs: the natural width, clamped, then the height the wrapped text takes.
fn node_size(text: &str, measure: &mut TextMeasure<'_>, depth: usize) -> [f32; 2] {
    let tier = tier(depth);
    let natural = measure(text, tier.text, None);
    let width = (natural.0 + 2.0 * NODE_PADDING).clamp(tier.min_width, tier.max_width);
    let wrap = (width - 2.0 * NODE_PADDING).max(1.0);
    let wrapped = measure(text, tier.text, Some(wrap));
    [width, (wrapped.1 + 2.0 * NODE_PADDING).max(tier.min_height)]
}

/// Lay `tree` out as `kind` about `anchor`.
///
/// `measure` is the renderer's own text measurement, so the boxes fit the glyphs rather than an
/// estimate. Every node is a rectangle (the document has no rounded box), every parent-child link is a
/// line attached to both ends, and one horizontal text box labels each node — a label is never turned,
/// because a turned label is unreadable at the angle a branch happens to have.
pub fn layout_mindmap(
    kind: MapKind,
    tree: &MindNode,
    anchor: [f32; 2],
    room: f32,
    color: &str,
    measure: &mut TextMeasure<'_>,
) -> Board {
    let kind = fit_kind(kind, tree);
    let anchor = origin(kind, anchor, room);
    if kind == MapKind::Fishbone {
        let mut board = fishbone_fit(tree, anchor, room, color, measure);
        trim_edge_ends(&mut board);
        return board;
    }
    let arrangement = match kind {
        MapKind::Grid => grid_place(tree, anchor, measure),
        MapKind::Radial => Arrangement {
            nodes: radial_place(tree, anchor, measure),
            table: None,
            compare: None,
        },
        MapKind::Tree(dir) => tree_place(tree, anchor, measure, dir),
        MapKind::Compare => compare_place(tree, anchor, measure).unwrap_or_else(|| Arrangement {
            nodes: radial_place(tree, anchor, measure),
            table: None,
            compare: None,
        }),
        MapKind::Fishbone => unreachable!("the fishbone draws its own board"),
    };
    let mut board = match kind {
        MapKind::Grid => {
            let route = arrangement
                .table
                .clone()
                .map_or(Route::Branches(Dir::Down), Route::Table);
            assemble_routed(&arrangement, color, measure, route)
        }
        MapKind::Radial => assemble_routed(
            &arrangement,
            color,
            measure,
            Route::Radial { centre: anchor },
        ),
        MapKind::Tree(dir) => assemble_routed(&arrangement, color, measure, Route::Branches(dir)),
        MapKind::Compare => {
            let route = arrangement
                .compare
                .clone()
                .map_or(Route::ByAxis, Route::Compare);
            assemble_routed(&arrangement, color, measure, route)
        }
        MapKind::Fishbone => unreachable!("the fishbone draws its own board"),
    };
    trim_edge_ends(&mut board);
    board
}

/// A fishbone at the widest spacing the room allows.
fn fishbone_fit(
    tree: &MindNode,
    anchor: [f32; 2],
    room: f32,
    color: &str,
    measure: &mut TextMeasure<'_>,
) -> Board {
    let full = fishbone_board(tree, anchor, color, measure, 1.0);
    // A fishbone is as wide as its causes are apart, and a pinned arrangement cannot be swapped for a
    // narrower one: the spacing itself gives, so three causes still fit the strip the card leaves
    // instead of standing half of it under the panel.
    let width = full.content_bounds().map_or(0.0, |box_| box_.w);
    let fits = (2.0 * room).max(1.0);
    if width <= fits {
        return full;
    }
    let scale = (fits / width).clamp(FISH_SQUEEZE_MIN, 1.0);
    fishbone_board(tree, anchor, color, measure, scale)
}

/// Drop what a route leaves inside the shape it attaches to, and vertices that sit on an end.
///
/// A route is built between node *centres* — that is what makes it independent of box sizes — and the
/// attachment then moves the two ends out to the outlines. Any vertex the route left on the way out of a
/// node stays behind, so the drawn edge runs from the border into the middle and back out: a stub drawn
/// over the node's own fill, and a zero-length last segment wherever a route already aimed at the border.
/// Neither can be right for an edge, so both go.
fn trim_edge_ends(board: &mut Board) {
    let nodes: Vec<Shape> = board
        .shapes
        .iter()
        .filter(|shape| shape.kind.is_closed() && shape.id != 0)
        .cloned()
        .collect();
    let box_of = |id: u64| {
        nodes
            .iter()
            .find(|shape| shape.id == id)
            .map(|shape| Rect::from_corners(shape.from, shape.to))
    };
    let inside =
        |id: u64, point: [f32; 2]| box_of(id).is_some_and(|box_| box_.contains(point[0], point[1]));
    for edge in board
        .shapes
        .iter_mut()
        .filter(|shape| shape.kind == ShapeKind::Line)
    {
        // The route runs between node centres, so the vertices it left on the way out of a node sit
        // inside that node — and one of them is what draws a stub into the node's middle and back out.
        if let Some(attachment) = edge.attach[0] {
            while edge
                .points
                .first()
                .is_some_and(|point| inside(attachment.shape, *point))
            {
                edge.points.remove(0);
            }
        }
        if let Some(attachment) = edge.attach[1] {
            while edge
                .points
                .last()
                .is_some_and(|point| inside(attachment.shape, *point))
            {
                edge.points.pop();
            }
        }
        // With those gone the border the edge should meet is the one facing the vertex that is left:
        // a border point that was chosen for a vertex since dropped is on the far side of the box, and
        // the last stretch of the edge then crosses the node before stopping on its outline.
        for (end, incoming) in [
            (0usize, edge.points.first().copied()),
            (1usize, edge.points.last().copied()),
        ] {
            let (Some(attachment), Some(incoming)) = (edge.attach[end], incoming) else {
                continue;
            };
            let Some(target) = nodes.iter().find(|shape| shape.id == attachment.shape) else {
                continue;
            };
            // Where the vertex's own direction crosses the border: the attachment convention is a
            // direction measured against each half, so this point and the vertex lie on one ray out of
            // the centre and the stretch between them stays outside the box.
            let centre = target.centre();
            let half = [
                (target.from[0] - target.to[0]).abs() / 2.0,
                (target.from[1] - target.to[1]).abs() / 2.0,
            ];
            let (dx, dy) = (incoming[0] - centre[0], incoming[1] - centre[1]);
            let reach = [
                if half[0] > f32::EPSILON {
                    dx.abs() / half[0]
                } else {
                    0.0
                },
                if half[1] > f32::EPSILON {
                    dy.abs() / half[1]
                } else {
                    0.0
                },
            ];
            let m = reach[0].max(reach[1]);
            if m <= f32::EPSILON {
                continue;
            }
            let border = [centre[0] + dx / m, centre[1] + dy / m];
            let mut attachment = attachment;
            attachment.at = target.attachment_at(border).at;
            edge.attach[end] = Some(attachment);
            let point = target.attachment_point(attachment);
            if end == 0 {
                edge.from = point;
            } else {
                edge.to = point;
            }
        }
        let (from, to) = (edge.from, edge.to);
        let far = |point: &[f32; 2]| {
            (point[0] - from[0]).hypot(point[1] - from[1]) > EDGE_TRIM_INSET
                && (point[0] - to[0]).hypot(point[1] - to[1]) > EDGE_TRIM_INSET
        };
        edge.points.retain(far);
        edge.points
            .dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) <= EDGE_TRIM_INSET);
    }
}

/// A laid-out map: its nodes, and the channels its edges run in.
struct Arrangement {
    nodes: Vec<Placed>,
    /// The channels a table's edges run in, when this arrangement is a table.
    table: Option<TableRoute>,
    /// Where a comparison's shared column is joined, when this arrangement is a comparison.
    compare: Option<CompareRoute>,
}

/// How a comparison reaches its shared column: out of the subject's bottom, down a channel just left
/// of the shared stack, and in at the attribute's own height. Without it the edge to a lower shared
/// attribute is drawn through the attributes above it.
#[derive(Debug, Clone, PartialEq)]
struct CompareRoute {
    /// The x the shared stack is reached down, just left of every shared box.
    channel: f32,
}

/// The room a table keeps for its channels: the bus under the root, the lane above each row, and the
/// column beside the cells that a lower row's edge comes down.
const TABLE_BUS: f32 = 22.0;
const TABLE_LANE: f32 = 34.0;
const TABLE_CHANNEL: f32 = 26.0;

/// A column of children, joined the way a table joins its cells: out of the parent, down a channel beside
/// the column, and in at the child's own height. Without it the edge to the second child is drawn through
/// the first.
const LADDER_STEP: f32 = 11.0;
const LADDER_INSET: f32 = 12.0;

fn ladder_bends(parent: &Placed, child: &Placed, channel: f32) -> Vec<[f32; 2]> {
    let drop = [parent.centre[0], parent.centre[1] + parent.size[1] / 2.0];
    let end = [child.centre[0] - child.size[0] / 2.0, child.centre[1]];
    channel_path(&[
        drop,
        [drop[0], drop[1] + LADDER_STEP],
        [channel, drop[1] + LADDER_STEP],
        [channel, end[1]],
        end,
    ])
}

/// The x a column of children is reached down: beside the widest box in the column, so the line to a
/// narrow child is never drawn through a wide sibling. `parent` and every node hanging from it are the
/// column, and one channel serves them all.
fn column_channel<'a>(parent: &'a Placed, placed: impl Iterator<Item = &'a Placed>) -> f32 {
    let left = std::iter::once(parent)
        .chain(placed.filter(|node| node.parents.contains(&parent.id)))
        .map(|node| node.centre[0] - node.size[0] / 2.0)
        .fold(f32::INFINITY, f32::min);
    left - LADDER_INSET
}

/// The same channel for one subject's own attributes in a comparison. The shared attributes also
/// name the subject as a parent, but they sit in the middle column, so measuring a channel from them
/// would drag the right subject's channel across the whole diagram.
fn unique_channel(parent: &Placed, placed: &[Placed]) -> f32 {
    let left = std::iter::once(parent)
        .chain(
            placed
                .iter()
                .filter(|node| node.parents.len() == 1 && node.parents[0] == parent.id),
        )
        .map(|node| node.centre[0] - node.size[0] / 2.0)
        .fold(f32::INFINITY, f32::min);
    left - LADDER_INSET
}

/// How far apart the samples of an orthogonal route are. The renderer draws a curve through every point,
/// so a route is walked at this pitch: dense enough that the curve follows the route, and sparse enough
/// that its corners are rounded rather than sharp.
const CHANNEL_STEP: f32 = 9.0;
/// The radius of the smooth arc a right-angle route corner turns through; shortened when a segment is
/// too short to give the arc both of its legs.
const CORNER_RADIUS: f32 = 14.0;
/// How finely an arc is sampled: each sample turns a small angle, so the renderer's curve follows the arc
/// rather than cutting across it.
const CORNER_STEP: f32 = 4.0;

/// The walk along an orthogonal route: every right-angle corner is replaced by a smooth quadratic arc
/// tangent to the two straight runs, and the straight runs are sampled every [`CHANNEL_STEP`].
fn channel_path(corners: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let count = corners.len();
    if count < 2 {
        return corners.to_vec();
    }
    let mut entry = corners.to_vec();
    let mut exit = corners.to_vec();
    for index in 1..count - 1 {
        let before = corners[index - 1];
        let corner = corners[index];
        let after = corners[index + 1];
        let incoming = [corner[0] - before[0], corner[1] - before[1]];
        let outgoing = [after[0] - corner[0], after[1] - corner[1]];
        let before_len = incoming[0].hypot(incoming[1]);
        let after_len = outgoing[0].hypot(outgoing[1]);
        if before_len < 0.01 || after_len < 0.01 {
            continue;
        }
        let u_in = [incoming[0] / before_len, incoming[1] / before_len];
        let u_out = [outgoing[0] / after_len, outgoing[1] / after_len];
        // Collinear runs are one straight line, not a corner to arc.
        if u_in[0] * u_out[0] + u_in[1] * u_out[1] > 0.9995 {
            continue;
        }
        let radius = CORNER_RADIUS.min(before_len * 0.5).min(after_len * 0.5);
        entry[index] = [corner[0] - u_in[0] * radius, corner[1] - u_in[1] * radius];
        exit[index] = [corner[0] + u_out[0] * radius, corner[1] + u_out[1] * radius];
    }
    let mut out = vec![corners[0]];
    let push = |out: &mut Vec<[f32; 2]>, point: [f32; 2]| {
        if out
            .last()
            .is_none_or(|last| (last[0] - point[0]).abs().max((last[1] - point[1]).abs()) > 0.05)
        {
            out.push(point);
        }
    };
    let straight = |out: &mut Vec<[f32; 2]>, a: [f32; 2], b: [f32; 2]| {
        let span = (b[0] - a[0]).abs() + (b[1] - a[1]).abs();
        let steps = (span / CHANNEL_STEP).ceil().max(1.0) as usize;
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            push(out, [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    };
    for index in 1..count {
        let to = entry[index];
        straight(&mut out, exit[index - 1], to);
        if index == count - 1 {
            break;
        }
        let corner = corners[index];
        let end = exit[index];
        if (entry[index][0] - corner[0])
            .abs()
            .max((entry[index][1] - corner[1]).abs())
            > 0.01
        {
            let span = (entry[index][0] - end[0]).hypot(entry[index][1] - end[1]);
            let steps = ((span / CORNER_STEP).ceil() as usize).clamp(3, 16);
            for step in 1..=steps {
                let t = step as f32 / steps as f32;
                let a = (1.0 - t) * (1.0 - t);
                let b = 2.0 * (1.0 - t) * t;
                let c = t * t;
                push(
                    &mut out,
                    [
                        a * entry[index][0] + b * corner[0] + c * end[0],
                        a * entry[index][1] + b * corner[1] + c * end[1],
                    ],
                );
            }
        }
    }
    out
}

/// A ring's edge: a spoke out from the parent to the middle of the annulus, an arc around the ring
/// at that radius, and a spoke in to the child. A straight chord would cut through the root whenever
/// a branch owns more than half the circle, and through the middle of the ring otherwise.
fn radial_bends(centre: [f32; 2], parent: &Placed, child: &Placed) -> Vec<[f32; 2]> {
    let from = sub(parent.centre, centre);
    let to = sub(child.centre, centre);
    let inner = (from[0] * from[0] + from[1] * from[1]).sqrt();
    // The root has no angle: its edge is a straight spoke, which already runs through no other ring.
    if inner <= f32::EPSILON {
        return Vec::new();
    }
    let outer = (to[0] * to[0] + to[1] * to[1]).sqrt();
    let start = from[1].atan2(from[0]);
    let end = to[1].atan2(to[0]);
    let mut sweep = end - start;
    while sweep > std::f32::consts::PI {
        sweep -= std::f32::consts::TAU;
    }
    while sweep < -std::f32::consts::PI {
        sweep += std::f32::consts::TAU;
    }
    let mid = (inner + outer) / 2.0;
    let at = |angle: f32| [centre[0] + mid * angle.cos(), centre[1] + mid * angle.sin()];
    // The arc is sampled finely enough that the renderer's curve follows it rather than cutting the
    // chord across the annulus.
    let steps = (mid * sweep.abs() / CHANNEL_STEP).ceil().max(1.0) as usize;
    let mut corners = Vec::with_capacity(steps + 3);
    corners.push(parent.centre);
    corners.push(at(start));
    for step in 1..steps {
        corners.push(at(start + sweep * step as f32 / steps as f32));
    }
    corners.push(at(end));
    corners.push(child.centre);
    let mut bends = channel_path(&corners);
    // `assemble_routed` adds the child's centre itself; a bend on it would be no bend.
    bends.pop();
    bends
}

/// The middle of the free corridor between two nodes, measured from their edges rather than their
/// centres: an edge runs down the gap it is given, not through the wider node's box.
fn gap_mid(a_centre: f32, a_size: f32, b_centre: f32, b_size: f32) -> f32 {
    if b_centre >= a_centre {
        (a_centre + a_size / 2.0 + b_centre - b_size / 2.0) / 2.0
    } else {
        (a_centre - a_size / 2.0 + b_centre + b_size / 2.0) / 2.0
    }
}

/// How the edge between two nodes gets from one to the other. Every edge is drawn with curved roundness;
/// a route only decides where its bend points are.
#[derive(Clone, PartialEq, Debug)]
enum Route {
    /// A ring's edge: a spoke out to the middle of the annulus between the two rings, an arc across
    /// it, and a spoke back in. A chord would cut through the root when a branch owns a wide slice.
    Radial { centre: [f32; 2] },
    /// Through the corridor between two layers of a decomposition, leaving the parent and landing on the
    /// child along the direction it grows: sideways when it grows to the right, downwards when it grows
    /// down.
    Branches(Dir),
    /// Along whichever axis the two nodes are furthest apart on: a comparison stacks vertically.
    ByAxis,
    /// A comparison: each subject's edges leave its bottom and come down a channel beside the shared
    /// stack, and the subject's own attributes are reached down a channel beside their stack.
    Compare(CompareRoute),
    /// A table: the root's edges leave downwards, run down a channel beside the cells and turn in at the
    /// lane above the row they belong to, so no edge crosses a row to reach the one beneath it.
    Table(TableRoute),
}

/// Where a table's channels run: the column beside the cells, the bus under the root, and one lane above
/// each row.
#[derive(Debug, Clone, PartialEq)]
pub struct TableRoute {
    /// The x of the channel every lower row's edge comes down.
    pub channel: f32,
    /// The y of the run under the root, which the first row's cells hang from.
    pub bus: f32,
    /// The y of the lane above each row, top to bottom.
    pub lanes: Vec<f32>,
}

impl TableRoute {
    /// The row a cell belongs to, from the lanes: the lowest lane above it.
    fn row_of(&self, top: f32) -> usize {
        self.lanes
            .iter()
            .rposition(|lane| *lane < top - 0.5)
            .unwrap_or(0)
    }
}

impl Route {
    /// The bend points between two node centres, in canvas coordinates.
    fn bends(&self, parent: &Placed, child: &Placed) -> Vec<[f32; 2]> {
        let (from, to) = (parent.centre, child.centre);
        // A bend that lands on an end is no bend at all: two nodes in one column are joined straight.
        let real = |point: [f32; 2]| {
            (point[0] - from[0]).abs() + (point[1] - from[1]).abs() > 0.5
                && (point[0] - to[0]).abs() + (point[1] - to[1]).abs() > 0.5
        };
        let across = gap_mid(from[0], parent.size[0], to[0], child.size[0]);
        let down = gap_mid(from[1], parent.size[1], to[1], child.size[1]);
        let bends = match self {
            Route::Radial { centre } => radial_bends(*centre, parent, child),
            Route::Table(table) => {
                if !parent.parents.is_empty() {
                    // Inside a cell the children hang from their title, one under the other.
                    return Route::Branches(Dir::Down).bends(parent, child);
                }
                let top = child.centre[1] - child.size[1] / 2.0;
                let row = table.row_of(top);
                let drop = [parent.centre[0], parent.centre[1] + parent.size[1] / 2.0];
                let lane = if row == 0 {
                    table.bus
                } else {
                    table.lanes.get(row).copied().unwrap_or(table.bus)
                };
                // Down under the root first, then beside the cells, then in at the row's own height:
                // a cell in a row below is never reached by drawing over the row above it.
                let mut corners = vec![drop, [drop[0], table.bus]];
                if row > 0 {
                    corners.push([table.channel, table.bus]);
                    corners.push([table.channel, lane]);
                }
                corners.push([child.centre[0], lane]);
                corners.push([child.centre[0], top]);
                return channel_path(&corners);
            }
            Route::Branches(dir) => {
                // The S a mind map draws: it leaves the parent's edge and lands on the child's edge along
                // the depth axis, one curve per edge. Siblings fan out of the same point instead of
                // sharing one corridor, which would draw the same line three times and knot it.
                let (from_along, to_along) = (dir.along(parent.size), dir.along(child.size));
                let delta = match dir {
                    Dir::Right => to[0] - from[0],
                    Dir::Down => to[1] - from[1],
                };
                let ahead = if delta >= 0.0 { 1.0 } else { -1.0 };
                let start = add(from, dir.point(ahead * from_along / 2.0, 0.0));
                let end = add(to, dir.point(-ahead * to_along / 2.0, 0.0));
                let reach = (delta.abs() - from_along / 2.0 - to_along / 2.0).max(0.0);
                let handle = reach * COLUMN_HANDLE;
                let (one, two) = (
                    add(start, dir.point(ahead * handle, 0.0)),
                    add(end, dir.point(-ahead * handle, 0.0)),
                );
                (1..COLUMN_SAMPLES)
                    .map(|step| cubic(start, one, two, end, step as f32 / COLUMN_SAMPLES as f32))
                    .collect()
            }
            // An elbow reads as a route when the two sit mostly above one another; at an angle it is a
            // detour, and the curve of a straight line is what says the two are joined. A comparison's
            // root reaches its subjects this way; its stacks are routed in `assemble_routed`.
            Route::ByAxis | Route::Compare(_) => {
                let (dx, dy) = ((to[0] - from[0]).abs(), (to[1] - from[1]).abs());
                let corners = if dy >= dx * ELBOW_RATIO {
                    vec![from, [from[0], down], [to[0], down], to]
                } else if dx >= dy * ELBOW_RATIO {
                    vec![from, [across, from[1]], [across, to[1]], to]
                } else {
                    Vec::new()
                };
                if corners.is_empty() {
                    corners
                } else {
                    let mut path = channel_path(&corners);
                    path.remove(0);
                    path.pop();
                    path
                }
            }
        };
        bends.into_iter().filter(|point| real(*point)).collect()
    }
}

/// Move a laid-out map so it takes the place its selection held: a ring is centred on the selection, and
/// a decomposition or a cause-and-effect map starts at the selection's left edge, growing leftward
/// instead when the panel would cover it. `panel_left` is the canvas x the panel's card begins at.
pub fn place_at(
    board: Board,
    tree: &MindNode,
    kind: MapKind,
    frame: Rect,
    panel_left: f32,
) -> Board {
    let Some(bounds) = board_box(&board) else {
        return board;
    };
    let (dx, dy) = match fit_kind(kind, tree) {
        MapKind::Radial | MapKind::Compare | MapKind::Grid => (
            frame.centre()[0] - bounds.centre()[0],
            frame.centre()[1] - bounds.centre()[1],
        ),
        MapKind::Tree(Dir::Down) => (frame.centre()[0] - bounds.centre()[0], frame.y - bounds.y),
        MapKind::Tree(Dir::Right) | MapKind::Fishbone => {
            // The words are gone by the time the map is drawn, so the map starts where they stood. A map
            // too wide to run to the right of them grows leftward instead of off the screen, and one that
            // fits nowhere stays at the place and is panned to.
            let start = if frame.x + bounds.w <= panel_left {
                frame.x
            } else if frame.x - bounds.w >= 24.0 {
                frame.x - bounds.w
            } else {
                frame.x
            };
            (start - bounds.x, frame.centre()[1] - bounds.centre()[1])
        }
    };
    board.shifted(dx, dy)
}

/// How far apart two maps are kept, in canvas units.
pub const MAP_GAP: f32 = 32.0;
/// The canvas x a map keeps clear of the screen's left edge, so an answer is never pushed out of sight.
pub const MAP_MARGIN: f32 = 24.0;
/// What covering a unit of the board's width in something already drawn costs. Ten times a unit, so with a
/// free place anywhere in reach the free place wins, and a board with no room left still gets a reading.
pub const OVERLAP_COST: f32 = 20.0;

/// What an arrangement costs, in canvas units so the terms add up: how wide it comes out, and the board's own
/// content it would still cover once it has found its place. Crossings are not a price — see [`Fit`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cost {
    pub width: f32,
    pub crossings: usize,
    /// Overlapped area divided by the map's height, which turns it into a width.
    pub covered: f32,
}

impl Cost {
    pub fn score(&self) -> f32 {
        self.width + self.covered * OVERLAP_COST
    }
}

/// A candidate arrangement and whether it keeps the drawing's rules. `pierced` and `crossings` are counts of
/// violations, not prices: a layout that draws one edge through one box, or one edge across another, loses to
/// any layout that does not, however wide. A rule that can be bought is not a rule (ADR 0010).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub pierced: usize,
    pub crossings: usize,
    pub cost: Cost,
}

impl Fit {
    /// Lexicographic: clean beats beautiful, and a reading that crosses nothing beats one that crosses once.
    /// `Cost` is the tie-break among readings that are already clean, which is where width and coverage
    /// belong.
    pub fn rank(&self) -> (usize, usize, f32) {
        (self.pierced, self.crossings, self.cost.score())
    }
}

/// The arrangement the rules picked, with what it cost and where it stands.
#[derive(Debug, Clone)]
pub struct Choice {
    pub board: Board,
    pub kind: MapKind,
    pub cost: Cost,
    pub place: Option<[f32; 2]>,
    /// How many edge-box pairs the chosen reading drew through a shape after its final routing.
    pub pierced: usize,
    /// Edges that were bent around a box while choosing the reading.
    pub bent: usize,
}

/// The readings the shape of the tree allows, with a preference added as one more candidate rather
/// than a pin. A hierarchy three levels deep or more is a decomposition, a shallow map goes on a ring,
/// exactly two first-level nodes may be a comparison, and a wide level is a table; a fishbone is only
/// ever a hint, because "these are the causes of that" is not something indentation says.
pub fn candidate_kinds(preference: Option<MapKind>, tree: &MindNode) -> Vec<MapKind> {
    let mut kinds = rule_kinds(tree);
    if let Some(kind) = preference {
        let kind = fit_kind(kind, tree);
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
}

/// The arrangements to cost: what the shape of the tree allows, plus the syntax's reading and the
/// answer's optional **Layout hint** when they name one. Every candidate goes through **Fit** with no
/// priority for the hint, so a hint cannot buy a piercing or a crossing.
pub fn layout_kinds(
    preference: Option<MapKind>,
    hint: Option<MapKind>,
    tree: &MindNode,
) -> Vec<MapKind> {
    let mut kinds = rule_kinds(tree);
    // The rule names the reading, not the only drawing: a decomposition still fits a ring, and a
    // level of three or more branches still fits a table, so both are costed and the geometry decides.
    // A comparison and a fishbone are left to the answer or a hint, because "two things compared" and
    // "these are the causes" are meanings a tree's shape cannot say.
    if levels(tree) >= 3 && !kinds.contains(&MapKind::Radial) {
        kinds.push(MapKind::Radial);
    }
    // A table is a reading of a *wide* level, not of any three branches: with cell widths measured from
    // the tier's smaller text, a three-branch decomposition costs narrower as a table than as a tree,
    // and the shape of the answer would silently change with a font size. The width rule decides here;
    // the view key can still show any structure as a table.
    if tree.children.len() >= WIDE_LEVEL && !kinds.contains(&MapKind::Grid) {
        kinds.push(fit_kind(MapKind::Grid, tree));
    }
    for extra in [hint, preference].into_iter().flatten() {
        let kind = fit_kind(extra, tree);
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
}

/// Lay the map out in every arrangement the rules allow, put each one where it would stand, and keep the
/// best by **Fit**. The geometry is the same throughout — the model names structure, content and maybe a
/// **Layout hint**, never a coordinate.
#[allow(clippy::too_many_arguments)]
pub fn choose_layout(
    preference: Option<MapKind>,
    hint: Option<MapKind>,
    tree: &MindNode,
    anchor: [f32; 2],
    room: f32,
    color: &str,
    seed: Option<Rect>,
    taken: &[Rect],
    limit: f32,
    preferred: Option<[f32; 2]>,
    measure: &mut TextMeasure<'_>,
) -> Result<Choice, String> {
    let mut best: Option<(Fit, Choice)> = None;
    for kind in layout_kinds(preference, hint, tree) {
        let board = layout_mindmap(kind, tree, anchor, room, color, measure);
        let board = match seed {
            Some(frame) => place_at(board, tree, kind, frame, limit),
            None => board,
        };
        // A piercing is repaired before the reading is judged: a layout that can bend its edge clear
        // of a box is clean, and one whose final route still cuts through a box or crosses another
        // edge is not.
        let (mut board, place) = free_place(board, taken, limit, preferred);
        let bent = bend_clear(&mut board);
        let Some(box_) = board_box(&board) else {
            continue;
        };
        let cost = Cost {
            width: box_.w,
            crossings: crossings_of(&board),
            covered: overlap_area(box_, taken) / box_.h.max(1.0),
        };
        let fit = Fit {
            pierced: piercings_of(&board),
            crossings: cost.crossings,
            cost,
        };
        if best
            .as_ref()
            .is_none_or(|(held, _)| fit.rank() < held.rank())
        {
            best = Some((
                fit,
                Choice {
                    board,
                    kind,
                    cost,
                    place,
                    pierced: fit.pierced,
                    bent,
                },
            ));
        }
    }
    if let Some((fit, choice)) = best {
        drawable(&fit)?;
        return Ok(choice);
    }
    // A tree with nothing in it: no arrangement has a box to cost, and an empty one is still an answer.
    let kind = fit_kind(preference.unwrap_or_else(|| inferred_kind(tree)), tree);
    let board = layout_mindmap(kind, tree, anchor, room, color, measure);
    Ok(Choice {
        board,
        kind,
        cost: Cost {
            width: 0.0,
            crossings: 0,
            covered: 0.0,
        },
        place: None,
        pierced: 0,
        bent: 0,
    })
}

/// Whether a reading may be drawn at all: one that crosses its own lines is refused rather than drawn, and
/// the least tangled reading is not a substitute — a map the reader has to unravel is what the report was
/// about (ADR 0010).
fn drawable(fit: &Fit) -> Result<(), String> {
    if fit.pierced == 0 && fit.crossings == 0 {
        return Ok(());
    }
    let mut detail = Vec::new();
    if fit.pierced > 0 {
        detail.push(format!("{} pierced", fit.pierced));
    }
    if fit.crossings > 0 {
        detail.push(format!("{} crossing(s)", fit.crossings));
    }
    Err(format!(
        "this map is too dense to draw without its lines crossing a shape or each other ({} in the \
         cleanest reading): ask for fewer nodes",
        detail.join(", ")
    ))
}

/// The route an edge actually draws: its stored vertices, or the Catmull-Rom curve through them when
/// the shape is rounded and its stored vertices are sparse. Dense generated routes are already sampled
/// at a pitch fine enough that their polyline is the route.
fn route_points(shape: &Shape) -> Vec<[f32; 2]> {
    let vertices = shape.linear_vertices();
    if shape.is_round() && vertices.len() > 2 && vertices.len() <= 24 {
        crate::sketch::curved_samples(&vertices)
    } else {
        vertices
    }
}

fn polylines_cross(one: &[[f32; 2]], two: &[[f32; 2]]) -> bool {
    for a in one.windows(2) {
        for b in two.windows(2) {
            if segments_cross(a[0], a[1], b[0], b[1]) {
                return true;
            }
        }
    }
    false
}

/// The edges that cross each other. Two edges that share a node meet there by design; any other pair whose
/// actual stored routes pass through each other is a crossing. Counted per pair of edges.
pub fn crossings_of(board: &Board) -> usize {
    crossings_involving(board, None)
}

/// Crossings where at least one of the two linear elements is in `affected` (or all crossings when
/// `affected` is `None`). A Patch uses this to judge only the geometry it moves or adds, so a tangle
/// already sitting untouched elsewhere on the board does not block an unrelated arrangement.
pub fn crossings_involving(board: &Board, affected: Option<&[bool]>) -> usize {
    let lines: Vec<(usize, Vec<[f32; 2]>)> = board
        .shapes
        .iter()
        .enumerate()
        .filter(|(_, shape)| matches!(shape.kind, ShapeKind::Line | ShapeKind::Arrow))
        .map(|(index, shape)| (index, route_points(shape)))
        .filter(|(_, points)| points.len() >= 2)
        .collect();
    let mut crossings = 0;
    for (index, (one_index, one)) in lines.iter().enumerate() {
        for (two_index, two) in &lines[index + 1..] {
            if let Some(affected) = affected
                && !affected.get(*one_index).copied().unwrap_or(false)
                && !affected.get(*two_index).copied().unwrap_or(false)
            {
                continue;
            }
            if polylines_cross(one, two) {
                crossings += 1;
            }
        }
    }
    crossings
}

/// How many times an edge enters the inside of a closed shape that is not one of its two ends, counted per
/// edge and per box: an edge drawn across a column of three owes the reader three knots, not one.
///
/// The geometry is the stored polyline — `from`, the bends, `to` — because that is what the renderer draws;
/// judging the straight parent-to-child line instead would call a bent edge clean while the ink cuts through.
/// Reading is a translation of the map, and a translation does not change which of its own boxes an edge
/// enters, so a layout can be judged before its place is known.
pub fn piercings_of(board: &Board) -> usize {
    piercings_involving(board, None)
}

/// Piercings where the linear element or the closed shape it enters is in `affected` (or all piercings
/// when `affected` is `None`). A Patch counts only geometry it moved or added.
pub fn piercings_involving(board: &Board, affected: Option<&[bool]>) -> usize {
    let closed: Vec<(usize, &Shape, Rect)> = board
        .shapes
        .iter()
        .enumerate()
        .filter(|(_, shape)| shape.kind.is_closed())
        .filter_map(|(index, shape)| {
            let bounds = item_bounds(board, ItemId::Shape(index))?;
            Some((index, shape, bounds))
        })
        .collect();
    let mut pierced = 0;
    for (shape_index, shape) in board.shapes.iter().enumerate() {
        if shape.kind.is_closed() || shape.points.is_empty() && shape.from == shape.to {
            continue;
        }
        let vertices = shape.linear_vertices();
        for (index, pair) in vertices.windows(2).enumerate() {
            for (box_index, box_shape, bounds) in &closed {
                if let Some(affected) = affected
                    && !affected.get(shape_index).copied().unwrap_or(false)
                    && !affected.get(*box_index).copied().unwrap_or(false)
                {
                    continue;
                }
                if segment_pierces(
                    shape,
                    index,
                    vertices.len() - 1,
                    pair[0],
                    pair[1],
                    box_shape,
                    *bounds,
                ) {
                    pierced += 1;
                }
            }
        }
    }
    pierced
}

/// The inside of a closed shape as the rule means it: `Shape::bounds` carries the stroke's own reach
/// (`width / 2 + 1`), so an edge that ends on the outline would otherwise read as having entered the box.
/// Entering from the ink's inner edge, plus a pixel of margin, is what "touch is not a piercing" means.
fn inside_of(shape: &Shape, bounds: Rect) -> Rect {
    // Two pixels of margin, not one: an attachment point sits on the ink's own centre line, and at an
    // outline that is a sub-pixel either way, which is not an edge entering a box.
    bounds.grown(-(shape.width / 2.0 + 2.0))
}

/// Whether the `index`th segment of `shape`'s stored route enters `box`.
///
/// An edge is allowed to start on the outline of one of its own two boxes and leave it, and to arrive at the
/// other and stop: the segment at either end of the route is tested by where it *ends up*, not by whether it
/// grazes the ink it starts on. Turning back into a box it belongs to is a piercing like any other, and that
/// turn is the line the reader sees cut the node in two.
fn segment_pierces(
    shape: &Shape,
    index: usize,
    count: usize,
    a: [f32; 2],
    b: [f32; 2],
    box_shape: &Shape,
    bounds: Rect,
) -> bool {
    let bound = |end: usize| shape.attach[end].map(|at| at.shape) == Some(box_shape.id);
    if index == 0 && bound(0) {
        return inside_point(box_shape, bounds, b);
    }
    if index + 1 == count && bound(1) {
        return inside_point(box_shape, bounds, a);
    }
    enters(box_shape, bounds, a, b)
}

/// Whether `p` lies inside the figure, which is what "the edge went in rather than out" asks.
fn inside_point(shape: &Shape, bounds: Rect, p: [f32; 2]) -> bool {
    let box_ = inside_of(shape, bounds);
    if box_.w <= 0.0 || box_.h <= 0.0 {
        return false;
    }
    let centre = box_.centre();
    inside_figure(
        shape,
        [box_.w / 2.0, box_.h / 2.0],
        [p[0] - centre[0], p[1] - centre[1]],
    )
}

/// Whether `p` is inside the figure `shape` draws, given its centre and the inside half-extents.
///
/// The figure is what the renderer paints, not the box it fits in: a rounded corner is set in from the box
/// and a circle is not a rectangle, so a box test called the last few pixels of every diagonal edge — and
/// every edge into an ellipse's corner — a piercing.
fn inside_figure(shape: &Shape, half: [f32; 2], p: [f32; 2]) -> bool {
    if half[0] <= 0.0 || half[1] <= 0.0 {
        return false;
    }
    let (u, v) = (p[0] / half[0], p[1] / half[1]);
    match shape.kind {
        ShapeKind::Circle => u * u + v * v < 1.0,
        ShapeKind::Diamond => u.abs() + v.abs() < 1.0,
        ShapeKind::Rect | ShapeKind::Image => match shape.roundness {
            Some(kind) => {
                // The distance to a rounded rectangle: outside the core it is the distance to its corner
                // circle, inside it is the distance to the nearest side.
                let radius = crate::canvas::rounded_rect_radius(
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        w: 2.0 * half[0],
                        h: 2.0 * half[1],
                    },
                    kind,
                )
                .min(half[0])
                .min(half[1]);
                let core = [half[0] - radius, half[1] - radius];
                let (dx, dy) = (
                    (p[0].abs() - core[0]).max(0.0),
                    (p[1].abs() - core[1]).max(0.0),
                );
                (dx * dx + dy * dy).sqrt() - radius < 0.0
            }
            None => u.abs() < 1.0 && v.abs() < 1.0,
        },
        ShapeKind::Line | ShapeKind::Arrow => false,
    }
}

/// Whether the segment `a`–`b` enters `shape`'s figure, walking it in short steps.
///
/// A segment-to-curve crossing would be the exact test; sampling is what keeps one rule for a rectangle, a
/// rounded rectangle, an ellipse and a diamond, and three pixels is finer than the ink either draws.
fn enters(shape: &Shape, bounds: Rect, a: [f32; 2], b: [f32; 2]) -> bool {
    let box_ = inside_of(shape, bounds);
    if box_.w <= 0.0 || box_.h <= 0.0 {
        return false;
    }
    let centre = box_.centre();
    let half = [box_.w / 2.0, box_.h / 2.0];
    let run = [b[0] - a[0], b[1] - a[1]];
    let length = (run[0] * run[0] + run[1] * run[1]).sqrt();
    let steps = (length / 3.0).clamp(1.0, 400.0) as usize;
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let p = [a[0] + run[0] * t - centre[0], a[1] + run[1] * t - centre[1]];
        if inside_figure(shape, half, p) {
            return true;
        }
    }
    false
}

/// How far a bent edge steps aside, as a fraction of the chord it is bending. The detour also has to clear
/// the box it goes around, so this is a floor, not the whole rule.
const BEND_FRACTION: f32 = 0.12;
/// The pitch the arc samples are laid down at: fine enough that a straight-polyline connector draws as a
/// curve, and sparse enough that the stored route is not a cloud of points.
const BEND_PITCH: f32 = 6.0;

/// The board after bending every edge that still enters a box around it, once per offending edge and box.
///
/// Each detour keeps the two waypoints — one where the box begins along the edge, one where it ends, both
/// clear of its farthest corner — and samples a smooth curve through them: the edge leaves the straight run
/// tangentially, arcs out to the offset line, crosses over the box, and arcs back tangentially. No corner of
/// the detour is a right angle. There is no fixed budget of bends; the count returned is bends made. A board
/// whose geometry cannot be cleared stops rather than looping.
pub fn bend_clear(board: &mut Board) -> usize {
    let mut bent = 0;
    let guard = board.shapes.len().saturating_mul(8).max(32);
    for _ in 0..guard {
        let Some((index, box_index, bounds, start, end)) = first_piercing(board) else {
            break;
        };
        let box_shape = board.shapes[box_index].clone();
        let Some(points) = bent_route(&board.shapes[index], &box_shape, bounds, start, end) else {
            break;
        };
        board.shapes[index].points = points;
        board.sync_connectors();
        bent += 1;
    }
    bent
}

/// The replacement interior points for the stretch of `shape` from `start` to `end` that pierces
/// `box_shape` (its measured `bounds`), or `None` when no arc clears it.
///
/// `start` and `end` are segment indices: the anchors are `vertices[start]` and `vertices[end + 1]`, and the
/// interior vertices between them are replaced. Two waypoints at the box's along extents, offset clear of it,
/// anchor the arc; the points are sampled from tangent-eased transitions so both a round and a straight
/// connector draw the same curve.
fn bent_route(
    shape: &Shape,
    box_shape: &Shape,
    bounds: Rect,
    start: usize,
    end: usize,
) -> Option<Vec<[f32; 2]>> {
    if end < start {
        return None;
    }
    let mut vertices = Vec::with_capacity(shape.points.len() + 2);
    vertices.push(shape.from);
    vertices.extend(shape.points.iter().copied());
    vertices.push(shape.to);
    if end + 1 >= vertices.len() {
        return None;
    }
    let a0 = vertices[start];
    let b0 = vertices[end + 1];
    let chord = [b0[0] - a0[0], b0[1] - a0[1]];
    let span = (chord[0] * chord[0] + chord[1] * chord[1]).sqrt();
    if span < 1.0 {
        return None;
    }
    let along = [chord[0] / span, chord[1] / span];
    let normal = [-along[1], along[0]];
    let project = |p: [f32; 2], q: [f32; 2], axis: [f32; 2]| {
        (p[0] - q[0]) * axis[0] + (p[1] - q[1]) * axis[1]
    };
    let box_ = inside_of(box_shape, bounds);
    let corners = [
        [box_.x, box_.y],
        [box_.x + box_.w, box_.y],
        [box_.x, box_.y + box_.h],
        [box_.x + box_.w, box_.y + box_.h],
    ];
    let centre = box_.centre();
    let side = if project(centre, a0, normal) > 0.0 {
        -1.0
    } else {
        1.0
    };
    let mut u_min = f32::INFINITY;
    let mut u_max = f32::NEG_INFINITY;
    let mut reach = 0.0f32;
    for corner in corners {
        let u = project(corner, a0, along);
        u_min = u_min.min(u);
        u_max = u_max.max(u);
        reach = reach.max(project(corner, a0, normal) * side);
    }
    let reach = reach.max(0.0);
    let base_offset = reach.max(BEND_FRACTION * span).max(6.0) + 2.0;

    // Extend the replaced stretch onto the collinear samples before and after the crossing when they are
    // there, to give the arc room to leave the straight run without a corner: two pitches each side, or
    // the offset's own length when it is longer.
    let lead = base_offset.clamp(BEND_PITCH * 2.0, 120.0);
    let mut p = start;
    while p > 0 {
        let previous = vertices[p - 1];
        let current = vertices[p];
        let step = [current[0] - previous[0], current[1] - previous[1]];
        let len = (step[0] * step[0] + step[1] * step[1]).sqrt();
        if len < f32::EPSILON
            || (step[0] * along[0] + step[1] * along[1]) / len < 0.97
            || project(previous, a0, normal).abs() > 1.0
        {
            break;
        }
        p -= 1;
        if u_min - project(vertices[p], a0, along) >= lead {
            break;
        }
    }
    let mut q = end + 1;
    while q + 1 < vertices.len() {
        let current = vertices[q];
        let next = vertices[q + 1];
        let step = [next[0] - current[0], next[1] - current[1]];
        let len = (step[0] * step[0] + step[1] * step[1]).sqrt();
        if len < f32::EPSILON
            || (step[0] * along[0] + step[1] * along[1]) / len < 0.97
            || project(next, a0, normal).abs() > 1.0
        {
            break;
        }
        q += 1;
        if project(vertices[q], a0, along) - u_max >= lead {
            break;
        }
    }

    let start_u = project(vertices[p], a0, along);
    let end_u = project(vertices[q], a0, along);
    let total = end_u - start_u;
    if total < 1.0 {
        return None;
    }
    let start_v = project(vertices[p], a0, normal) * side;
    let end_v = project(vertices[q], a0, normal) * side;
    // A box behind the first anchor clamps its begin to the anchor itself; the curve then rises almost
    // vertically at the anchor — still an eased arc, never a right angle, and the clearance check below
    // decides whether it clears.
    let first_u = (u_min - start_u).clamp(0.0, total);
    let last_u = (u_max - start_u).clamp(first_u, total);

    let mut generated = Vec::new();
    let push = |point: [f32; 2], generated: &mut Vec<[f32; 2]>, last: &mut [f32; 2]| {
        let gap = ((point[0] - last[0]).powi(2) + (point[1] - last[1]).powi(2)).sqrt();
        if gap > 0.5 {
            generated.push(point);
            *last = point;
        }
    };
    let mut offset = base_offset;
    for _attempt in 0..4 {
        generated.clear();
        let mut last = vertices[p];
        // Tangent-eased rise from the straight run to the first waypoint, then the flat top to the second,
        // then the eased fall back to the run; every join is tangent, so no corner is right-angled.
        let rise = (first_u * first_u + (offset - start_v) * (offset - start_v)).sqrt();
        let steps = (rise / BEND_PITCH).ceil().clamp(6.0, 32.0) as usize;
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let u = first_u * t;
            let ease = t * t * (3.0 - 2.0 * t);
            let v = start_v + (offset - start_v) * ease;
            push(
                [
                    vertices[p][0] + along[0] * u + normal[0] * side * v,
                    vertices[p][1] + along[1] * u + normal[1] * side * v,
                ],
                &mut generated,
                &mut last,
            );
        }
        let top = (last_u - first_u).abs();
        let top_steps = (top / BEND_PITCH).ceil().clamp(1.0, 16.0) as usize;
        for step in 1..=top_steps {
            let t = step as f32 / top_steps as f32;
            let u = first_u + (last_u - first_u) * t;
            push(
                [
                    vertices[p][0] + along[0] * u + normal[0] * side * offset,
                    vertices[p][1] + along[1] * u + normal[1] * side * offset,
                ],
                &mut generated,
                &mut last,
            );
        }
        let fall =
            ((total - last_u) * (total - last_u) + (end_v - offset) * (end_v - offset)).sqrt();
        let fall_steps = (fall / BEND_PITCH).ceil().clamp(6.0, 32.0) as usize;
        for step in 1..fall_steps {
            let t = step as f32 / fall_steps as f32;
            let u = last_u + (total - last_u) * t;
            let ease = t * t * (3.0 - 2.0 * t);
            let v = offset + (end_v - offset) * ease;
            push(
                [
                    vertices[p][0] + along[0] * u + normal[0] * side * v,
                    vertices[p][1] + along[1] * u + normal[1] * side * v,
                ],
                &mut generated,
                &mut last,
            );
        }
        let mut points = shape.points.clone();
        let drain_end = q.saturating_sub(1).min(points.len());
        if p < drain_end {
            points.drain(p..drain_end);
        }
        points.splice(p..p, generated.iter().copied());
        let mut check = Vec::with_capacity(points.len() + 2);
        check.push(shape.from);
        check.extend(points.iter().copied());
        check.push(shape.to);
        let clears = !(0..check.len().saturating_sub(1)).any(|index| {
            segment_pierces(
                shape,
                index,
                check.len() - 1,
                check[index],
                check[index + 1],
                box_shape,
                bounds,
            )
        });
        if clears {
            return Some(points);
        }
        offset *= 1.5;
    }
    None
}

/// The first edge segment that enters a box it does not belong to, with the box it enters and the run of
/// consecutive segments the edge spends in it: `(edge, box, bounds, first_segment, last_segment)`.
fn first_piercing(board: &Board) -> Option<(usize, usize, Rect, usize, usize)> {
    for (index, shape) in board.shapes.iter().enumerate() {
        if shape.kind.is_closed() {
            continue;
        }
        let mut vertices = Vec::with_capacity(shape.points.len() + 2);
        vertices.push(shape.from);
        vertices.extend(shape.points.iter().copied());
        vertices.push(shape.to);
        for step in 0..vertices.len().saturating_sub(1) {
            let (a, b) = (vertices[step], vertices[step + 1]);
            for (other, other_shape) in board.shapes.iter().enumerate() {
                if !other_shape.kind.is_closed() {
                    continue;
                }
                let Some(bounds) = item_bounds(board, ItemId::Shape(other)) else {
                    continue;
                };
                if segment_pierces(shape, step, vertices.len() - 1, a, b, other_shape, bounds) {
                    let mut end = step;
                    while end + 2 < vertices.len()
                        && segment_pierces(
                            shape,
                            end + 1,
                            vertices.len() - 1,
                            vertices[end + 1],
                            vertices[end + 2],
                            other_shape,
                            bounds,
                        )
                    {
                        end += 1;
                    }
                    return Some((index, other, bounds, step, end));
                }
            }
        }
    }
    None
}

/// Whether two segments cross properly: each one has an end on either side of the other.
fn segments_cross(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> bool {
    let side = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let (d1, d2) = (side(a, b, c), side(a, b, d));
    let (d3, d4) = (side(c, d, a), side(c, d, b));
    (d1 > 0.0) != (d2 > 0.0)
        && (d1 != 0.0 && d2 != 0.0)
        && (d3 > 0.0) != (d4 > 0.0)
        && d3 != 0.0
        && d4 != 0.0
}

/// The area of `box_` that `taken` covers.
fn overlap_area(box_: Rect, taken: &[Rect]) -> f32 {
    taken
        .iter()
        .map(|other| {
            let w = (box_.x + box_.w).min(other.x + other.w) - box_.x.max(other.x);
            let h = (box_.y + box_.h).min(other.y + other.h) - box_.y.max(other.y);
            if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
        })
        .sum()
}

/// Where a map of this size can stand among what is already on the board: the place it was asked for when
/// that place is free; else the first free spot walking right, then left, then a row down. `taken` is what
/// the map may not cover — the caller leaves out what this answer is about to replace — and `limit` is the
/// canvas x the panel's card starts at, so a spot that would hide the map under the card is passed over
/// while there is anywhere else to go. A board with no room anywhere keeps the place it asked for.
///
/// Returns the map and the canvas point its own box now starts at, which the caller keeps so the next
/// rebuild of the same answer grows in place instead of hopping to another spot.
pub fn free_place(
    candidate: Board,
    taken: &[Rect],
    limit: f32,
    preferred: Option<[f32; 2]>,
) -> (Board, Option<[f32; 2]>) {
    let Some(box_) = board_box(&candidate) else {
        return (candidate, preferred);
    };
    let clear = |at: Rect| !taken.iter().any(|other| other.intersects(at));
    let at = |x: f32, y: f32| Rect {
        x,
        y,
        w: box_.w,
        h: box_.h,
    };
    // A map that is already on its corner stays there while it fits: it is the same answer growing, not
    // a new one looking for room.
    if let Some([x, y]) = preferred
        && clear(at(x, y))
    {
        return (candidate.shifted(x - box_.x, y - box_.y), preferred);
    }
    // The place it asked for, when nothing is in it — a wide map is still allowed to run on under the
    // card, because a strip cannot hold it and the canvas pans. It may not start off the left edge,
    // though: a map wider than the room is nudged just inside the margin, never half off-screen.
    if clear(box_) {
        let x = box_.x.max(MAP_MARGIN);
        if x == box_.x || clear(at(x, box_.y)) {
            return (candidate.shifted(x - box_.x, 0.0), Some([x, box_.y]));
        }
    }
    let (step_x, step_y) = (box_.w + MAP_GAP, box_.h + MAP_GAP);
    // Candidates in the order a person would look: the nearest first, a row down before a column out, and
    // visible spots before anything else. A map pushed off the screen is worse than one that runs on under
    // the card, and both are worse than covering another map.
    let mut spots: Vec<(u32, u32, f32, f32)> = Vec::new();
    for row in 0..=12 {
        for col in 0..=12 {
            for sign in [1.0_f32, -1.0] {
                if col == 0 && sign < 0.0 {
                    continue;
                }
                spots.push((row, col, sign * col as f32 * step_x, row as f32 * step_y));
            }
        }
    }
    spots.sort_by_key(|(row, col, _, _)| ((*row).max(*col), *col, *row));
    let search = |left: f32, right: f32| {
        spots.iter().find_map(|(_, _, dx, dy)| {
            let spot = at(box_.x + dx, box_.y + dy);
            (spot.x >= left && spot.x + spot.w <= right && clear(spot)).then_some([spot.x, spot.y])
        })
    };
    let found = search(MAP_MARGIN, limit)
        .or_else(|| search(MAP_MARGIN, f32::INFINITY))
        .or_else(|| search(f32::NEG_INFINITY, f32::INFINITY));
    match found {
        Some([x, y]) => (candidate.shifted(x - box_.x, y - box_.y), Some([x, y])),
        None => (candidate, None),
    }
}

/// The box a board's content covers, which is what a map has to be moved by.
fn board_box(board: &Board) -> Option<Rect> {
    board
        .shapes
        .iter()
        .map(Shape::bounds)
        .chain(board.texts.iter().map(TextItem::paint_bounds))
        .reduce(Rect::union)
}

/// Where a diagram starts inside the room the panel leaves: a ring grows from the middle of the room,
/// while a decomposition or a cause-and-effect map runs rightward from its left edge and is allowed to
/// run on under the panel, because a wide tree cannot be made to fit a strip and the canvas pans.
fn origin(kind: MapKind, anchor: [f32; 2], room: f32) -> [f32; 2] {
    match kind {
        MapKind::Radial | MapKind::Compare | MapKind::Grid | MapKind::Tree(Dir::Down) => {
            [anchor[0] + room / 2.0, anchor[1]]
        }
        MapKind::Tree(Dir::Right) | MapKind::Fishbone => [anchor[0] + 24.0, anchor[1]],
    }
}

/// The board for a set of placed nodes: the links first, so the nodes are drawn over them, then each
/// box with its label centred on it.
fn assemble_routed(
    arrangement: &Arrangement,
    color: &str,
    measure: &mut TextMeasure<'_>,
    route: Route,
) -> Board {
    let mut board = Board::default();
    let placed = &arrangement.nodes;
    let mut next = placed.iter().map(|node| node.id).max().unwrap_or(0) + 1;
    for node in placed {
        for parent_id in &node.parents {
            let Some(parent) = placed.iter().find(|other| other.id == *parent_id) else {
                continue;
            };
            // A column of siblings needs a channel of its own: only the first can be reached by a
            // straight drop, and the rest would be drawn over it. The route decides which shapes are a
            // column; see the match below.
            let siblings = placed
                .iter()
                .filter(|other| other.parents.contains(parent_id))
                .count();
            let bends = match (&route, siblings) {
                // Only a column needs a ladder. A downward tree's children sit in a row, so its edges fan
                // into their tops and cross nothing; the column inside a table's cell does stack, and a
                // straight drop to a lower child would be drawn over the one above it. The channel is the
                // column's, measured from its widest box, or a wide title swallows a narrow child's edge.
                (Route::Table(_), 2..) if !parent.parents.is_empty() => {
                    ladder_bends(parent, node, column_channel(parent, placed.iter()))
                }
                // A comparison's shared attribute belongs to both subjects: its edges leave each
                // subject's bottom and come down a channel left of the shared stack. Its other
                // attributes are a column, so they get a ladder like any other column.
                (Route::Compare(compare), _)
                    if !parent.parents.is_empty() && node.parents.len() > 1 =>
                {
                    ladder_bends(parent, node, compare.channel)
                }
                (Route::Compare(_), 2..) if !parent.parents.is_empty() => {
                    ladder_bends(parent, node, unique_channel(parent, placed))
                }
                _ => route.bends(parent, node),
            };
            let mut points = Vec::with_capacity(bends.len() + 2);
            points.push(parent.centre);
            points.extend(bends);
            points.push(node.centre);
            push_edge(&mut board, next, &points, *parent_id, node.id, color);
            next += 1;
        }
    }
    for node in placed {
        push_node(&mut board, node, color, measure);
    }
    // The stored endpoints are the node centres; the attachments are what put the lines on the
    // outlines. This is the same call the document makes when it loads a board.
    board.sync_connectors();
    board
}

/// `#rrggbb` at `alpha` of its strength; a colour that already carries an alpha keeps its own hue.
fn at_alpha(color: &str, alpha: u8) -> String {
    let [r, g, b, _] = crate::canvas::parse_hex(color);
    format!("#{r:02x}{g:02x}{b:02x}{alpha:02x}")
}

/// One connector, through its bend points. The first and last segments are what the attachments aim
/// along, so an edge that leaves a node sideways stays on its outline however many bends follow.
fn push_edge(
    board: &mut Board,
    id: u64,
    points: &[[f32; 2]],
    from_id: u64,
    to_id: u64,
    color: &str,
) {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return;
    };
    let leave = match points.get(1) {
        Some(bend) => unit(sub(*bend, *first)),
        None => unit(sub(*last, *first)),
    };
    let arrive = match points.len().checked_sub(2).and_then(|i| points.get(i)) {
        Some(bend) => unit(sub(*bend, *last)),
        None => unit(sub(*first, *last)),
    };
    board.shapes.push(Shape {
        file: None,
        kind: ShapeKind::Line,
        color: color.to_string(),
        width: EDGE_STROKE,
        from: *first,
        to: *last,
        rotate: 0.0,
        id,
        points: points[1..points.len() - 1].to_vec(),
        roundness: Some(EDGE_ROUNDNESS),
        attach: [
            Some(Attachment {
                shape: from_id,
                at: leave,
            }),
            Some(Attachment {
                shape: to_id,
                at: arrive,
            }),
        ],
        fill: None,
        exact: false,
    });
}

fn push_node(board: &mut Board, node: &Placed, color: &str, measure: &mut TextMeasure<'_>) {
    let tier = tier(node.depth);
    board.shapes.push(Shape {
        file: None,
        kind: ShapeKind::Rect,
        color: color.to_string(),
        width: tier.stroke,
        from: [
            node.centre[0] - node.size[0] / 2.0,
            node.centre[1] - node.size[1] / 2.0,
        ],
        to: [
            node.centre[0] + node.size[0] / 2.0,
            node.centre[1] + node.size[1] / 2.0,
        ],
        rotate: 0.0,
        id: node.id,
        points: Vec::new(),
        roundness: Some(tier.roundness),
        attach: [None, None],
        fill: (tier.fill_alpha > 0).then(|| at_alpha(color, tier.fill_alpha)),
        // The map's frames are a figure: the reader is reading the structure, not a sketch of it.
        exact: true,
    });
    let wrap = (node.size[0] - 2.0 * NODE_PADDING).max(1.0);
    let (width, height) = measure(&node.text, tier.text, Some(wrap));
    board.texts.push(TextItem {
        x: node.centre[0] - width / 2.0,
        y: node.centre[1] - height / 2.0,
        color: color.to_string(),
        size: tier.text,
        text: node.text.clone(),
        link: None,
        container: Some(node.id),
    });
}

/// A node a patch adds, wearing the tiers a drawn diagram uses: a shape, and the label bound to it.
///
/// `origin` and `size` are the box the patch's own layout gave the node, so an addition is placed by the same
/// arrangement as the elements it joins. The shape carries no id: the board mints one at commit, which is
/// what keeps a preview and a commit naming the same element.
pub fn added_node(
    depth: usize,
    origin: [f32; 2],
    size: [f32; 2],
    label: &str,
    color: &str,
    measure: &mut TextMeasure<'_>,
) -> (Shape, TextItem) {
    let tier = tier(depth);
    let shape = Shape {
        file: None,
        kind: ShapeKind::Rect,
        color: color.to_string(),
        width: tier.stroke,
        from: origin,
        to: [origin[0] + size[0], origin[1] + size[1]],
        rotate: 0.0,
        id: 0,
        points: Vec::new(),
        roundness: Some(tier.roundness),
        attach: [None, None],
        fill: (tier.fill_alpha > 0).then(|| at_alpha(color, tier.fill_alpha)),
        exact: true,
    };
    let centre = [origin[0] + size[0] / 2.0, origin[1] + size[1] / 2.0];
    let wrap = (size[0] - 2.0 * NODE_PADDING).max(1.0);
    let (width, height) = measure(label, tier.text, Some(wrap));
    let text = TextItem {
        x: centre[0] - width / 2.0,
        y: centre[1] - height / 2.0,
        color: color.to_string(),
        size: tier.text,
        text: label.to_string(),
        link: None,
        container: Some(0),
    };
    (shape, text)
}

/// The line that hangs an added node from its parent. Both ends name a shape, so `sync_connectors` is what
/// gives it its geometry; the id is left at zero for the reason [`added_node`] gives.
pub fn added_edge(parent: u64, child: u64, from: [f32; 2], to: [f32; 2], color: &str) -> Shape {
    let leave = unit(sub(to, from));
    Shape {
        file: None,
        kind: ShapeKind::Line,
        color: color.to_string(),
        width: EDGE_STROKE,
        from,
        to,
        rotate: 0.0,
        id: 0,
        points: Vec::new(),
        roundness: Some(EDGE_ROUNDNESS),
        attach: [
            Some(Attachment {
                shape: parent,
                at: leave,
            }),
            Some(Attachment {
                shape: child,
                at: [-leave[0], -leave[1]],
            }),
        ],
        fill: None,
        exact: false,
    }
}

/// 表格: a level with more siblings than one column holds, drawn as a table. The root sits over the grid,
/// each first-level branch is a cell headed by its own title, and the branch's children stand in one
/// column under it. The cells are wrapped, which is why the edges cannot simply drop: the root's edge
/// leaves downwards, runs down the channel beside the cells, and turns in at the lane above the row it
/// belongs to — a cell in the second row is reached without crossing the first.
fn grid_place(tree: &MindNode, anchor: [f32; 2], measure: &mut TextMeasure<'_>) -> Arrangement {
    let root_size = node_size(&tree.text, measure, 0);
    struct Cell {
        title: [f32; 2],
        children: Vec<([f32; 2], String)>,
        w: f32,
        h: f32,
    }
    let cells: Vec<Cell> = tree
        .children
        .iter()
        .map(|branch| {
            let title = node_size(&branch.text, measure, 1);
            let children: Vec<([f32; 2], String)> = branch
                .children
                .iter()
                .map(|child| (node_size(&child.text, measure, 2), child.text.clone()))
                .collect();
            let stack: f32 = children.iter().map(|(size, _)| size[1]).sum::<f32>()
                + TREE_ROW_GAP * children.len().saturating_sub(1) as f32;
            let w = children
                .iter()
                .map(|(size, _)| size[0])
                .fold(title[0], f32::max)
                + 2.0 * GROUP_PADDING;
            let h = title[1] + 2.0 * GROUP_TITLE_GAP + GROUP_PADDING + stack + GROUP_PADDING;
            Cell {
                title,
                children,
                w,
                h,
            }
        })
        .collect();
    if cells.is_empty() {
        return Arrangement {
            nodes: vec![Placed {
                id: 1,
                depth: 0,
                parents: Vec::new(),
                centre: anchor,
                size: root_size,
                text: tree.text.clone(),
            }],
            table: None,
            compare: None,
        };
    }
    let count = cells.len();
    let cols = (count as f32).sqrt().ceil() as usize;
    let rows = count.div_ceil(cols);
    let mut column_widths = vec![0.0f32; cols];
    let mut row_heights = vec![0.0f32; rows];
    for (index, cell) in cells.iter().enumerate() {
        let (col, row) = (index % cols, index / cols);
        column_widths[col] = column_widths[col].max(cell.w);
        row_heights[row] = row_heights[row].max(cell.h);
    }
    let grid_w: f32 =
        column_widths.iter().sum::<f32>() + TREE_COLUMN_GAP * cols.saturating_sub(1) as f32;
    // The channels: the bus under the root, the lane above every row, and the column beside the cells.
    let bus = anchor[1] + root_size[1] / 2.0 + TABLE_BUS;
    let mut lanes = vec![bus; rows];
    let mut row_tops = Vec::with_capacity(rows);
    let mut top = bus + TABLE_LANE;
    for (row, height) in row_heights.iter().enumerate() {
        lanes[row] = top - TABLE_LANE / 2.0;
        row_tops.push(top);
        top += height + TABLE_LANE;
    }
    let left = anchor[0] - grid_w / 2.0;
    let channel = left - TABLE_CHANNEL;
    let mut placed = Vec::new();
    let mut next = 2u64;
    placed.push(Placed {
        id: 1,
        depth: 0,
        parents: Vec::new(),
        centre: [left + grid_w / 2.0, anchor[1]],
        size: root_size,
        text: tree.text.clone(),
    });
    for (index, cell) in cells.iter().enumerate() {
        let (col, row) = (index % cols, index / cols);
        let cell_left =
            left + column_widths[..col].iter().sum::<f32>() + TREE_COLUMN_GAP * col as f32;
        let centre_x = cell_left + column_widths[col] / 2.0;
        let row_top = row_tops[row];
        let Some(branch) = tree.children.get(index) else {
            continue;
        };
        let title_id = next;
        next += 1;
        placed.push(Placed {
            id: title_id,
            depth: 1,
            parents: vec![1],
            centre: [centre_x, row_top + GROUP_TITLE_GAP + cell.title[1] / 2.0],
            size: cell.title,
            text: branch.text.clone(),
        });
        let mut child_top = row_top + cell.title[1] + 2.0 * GROUP_TITLE_GAP + GROUP_PADDING;
        let first_child = next;
        for (size, text) in &cell.children {
            placed.push(Placed {
                id: next,
                depth: 2,
                parents: vec![title_id],
                centre: [centre_x, child_top + size[1] / 2.0],
                size: *size,
                text: text.clone(),
            });
            next += 1;
            child_top += size[1] + TREE_ROW_GAP;
        }
        // A leaf branch is a cell title with nothing under it: there is nothing to head.
        if !cell.children.is_empty()
            && let Some(descent) = union_of(&placed, first_child, next - 1)
        {
            head_branch(&mut placed, title_id, descent, Dir::Down);
        }
    }
    Arrangement {
        nodes: placed,
        table: Some(TableRoute {
            channel,
            bus,
            lanes,
        }),
        compare: None,
    }
}

/// 发散: the root at the centre, one ring per depth, each child holding an angular slice proportional
/// to how much of the map hangs below it. Every slice runs the same way — children are laid out in
/// source order, clockwise from the right — so the eye has one direction to follow.
fn radial_place(tree: &MindNode, anchor: [f32; 2], measure: &mut TextMeasure<'_>) -> Vec<Placed> {
    let radii = ring_radii(tree, measure);
    let mut placed = Vec::new();
    let mut next = 1u64;
    ring(
        tree,
        0,
        0.0,
        std::f32::consts::TAU,
        anchor,
        &radii,
        &mut next,
        measure,
        &mut placed,
        None,
    );
    placed
}

/// The radius of every ring. The fixed step is a floor, not the rule: a ring that holds many or wide
/// labels needs more circumference, so its radius grows until the boxes fit around it. Boxes are not
/// all the same size, so the ring also has to satisfy every neighbouring pair, not just the average.
fn ring_radii(tree: &MindNode, measure: &mut TextMeasure<'_>) -> Vec<f32> {
    struct RingNode {
        angle: f32,
        size: [f32; 2],
    }
    fn walk(
        node: &MindNode,
        depth: usize,
        start: f32,
        end: f32,
        rings: &mut Vec<Vec<RingNode>>,
        measure: &mut TextMeasure<'_>,
    ) {
        if rings.len() <= depth {
            rings.resize_with(depth + 1, Vec::new);
        }
        rings[depth].push(RingNode {
            angle: (start + end) / 2.0,
            size: node_size(&node.text, measure, depth),
        });
        let total: u32 = node.children.iter().map(leaves).sum();
        let mut from = start;
        for child in &node.children {
            let share = (end - start) * leaves(child) as f32 / total as f32;
            walk(child, depth + 1, from, from + share, rings, measure);
            from += share;
        }
    }
    let mut rings = Vec::new();
    walk(tree, 0, 0.0, std::f32::consts::TAU, &mut rings, measure);
    let mut radii = vec![0.0f32; rings.len()];
    // The radius of a box's farthest corner from its centre. Two rings have to stand this far apart
    // on each side of the edge's mid-radius, or a corner of either ring reaches into the annulus the
    // edge arcs through. A child directly outward from its parent is the same fact seen head-on.
    let reach = |nodes: &[RingNode]| {
        nodes
            .iter()
            .map(|node| ((node.size[0] / 2.0).powi(2) + (node.size[1] / 2.0).powi(2)).sqrt())
            .fold(0.0, f32::max)
    };
    for (depth, nodes) in rings.iter().enumerate().skip(1) {
        let need: f32 = nodes.iter().map(|node| node.size[0] + RING_GAP).sum();
        let mut radius = (RING_STEP * depth as f32).max(need / std::f32::consts::TAU);
        if nodes.len() > 1 {
            // Every neighbour pair has to clear both axes: a chord longer than the boxes' half
            // extents on each axis cannot still overlap in one of them.
            let mut order: Vec<usize> = (0..nodes.len()).collect();
            order.sort_by(|a, b| nodes[*a].angle.total_cmp(&nodes[*b].angle));
            for (slot, index) in order.iter().enumerate() {
                let a = &nodes[*index];
                let b = &nodes[order[(slot + 1) % order.len()]];
                let mut sweep = (b.angle - a.angle).abs();
                if sweep > std::f32::consts::PI {
                    sweep = std::f32::consts::TAU - sweep;
                }
                let across = (a.size[0] + b.size[0]) / 2.0 + RING_GAP;
                let along = (a.size[1] + b.size[1]) / 2.0 + RING_GAP;
                let chord = (across * across + along * along).sqrt();
                let sine = (sweep / 2.0).sin().abs().max(1e-3);
                radius = radius.max(chord / (2.0 * sine));
            }
        }
        let clearance = 2.0 * reach(nodes).max(reach(&rings[depth - 1])) + RING_GAP;
        radii[depth] = radius.max(radii[depth - 1] + clearance);
    }
    radii
}

#[allow(clippy::too_many_arguments)]
fn ring(
    node: &MindNode,
    depth: usize,
    start: f32,
    end: f32,
    anchor: [f32; 2],
    radii: &[f32],
    next: &mut u64,
    measure: &mut TextMeasure<'_>,
    out: &mut Vec<Placed>,
    parent: Option<u64>,
) -> u64 {
    let id = *next;
    *next += 1;
    let angle = (start + end) / 2.0;
    let radius = radii
        .get(depth)
        .copied()
        .unwrap_or(RING_STEP * depth as f32);
    let centre = [
        anchor[0] + radius * angle.cos(),
        anchor[1] + radius * angle.sin(),
    ];
    out.push(Placed {
        id,
        depth,
        parents: parent.into_iter().collect(),
        centre,
        size: node_size(&node.text, measure, depth),
        text: node.text.clone(),
    });
    let total: u32 = node.children.iter().map(leaves).sum();
    let mut from = start;
    for child in &node.children {
        let share = (end - start) * leaves(child) as f32 / total as f32;
        ring(
            child,
            depth + 1,
            from,
            from + share,
            anchor,
            radii,
            next,
            measure,
            out,
            Some(id),
        );
        from += share;
    }
    id
}

/// 分解: one column per level, read left to right, each parent centred on the band its children occupy.
///
/// A first-level branch that has children is headed by its own node: the title takes a band of its own,
/// ahead of the nodes it names, and that band is reserved while the branches are spaced, so a title never
/// grows into the branch above it. Nothing is drawn around a branch — its belonging is said by the title
/// and by the edges into its children.
fn tree_place(
    tree: &MindNode,
    anchor: [f32; 2],
    measure: &mut TextMeasure<'_>,
    dir: Dir,
) -> Arrangement {
    let depth = levels(tree);
    let mut layer = vec![0.0f32; depth];
    measure_depths(tree, 0, &mut layer, measure, dir);
    // Each layer starts where the deepest node of the layer before it ended, along the depth axis.
    let (along_start, across_centre) = match dir {
        Dir::Right => (anchor[0], anchor[1]),
        Dir::Down => (anchor[1], anchor[0]),
    };
    let mut layers = Vec::with_capacity(depth);
    let mut at = along_start;
    for extent in &layer {
        layers.push(at);
        at += extent + TREE_COLUMN_GAP;
    }
    let bands: Vec<f32> = tree
        .children
        .iter()
        .map(|child| title_band(child, measure))
        .collect();
    // What each branch takes, room for its title's band included, so the map is centred on what it covers.
    let spacing: Vec<f32> = tree
        .children
        .iter()
        .zip(&bands)
        .map(|(child, band)| {
            subtree_across(child, measure, dir, 1)
                + band
                + TREE_ROW_GAP
                + if child.children.is_empty() {
                    0.0
                } else {
                    GROUP_PADDING
                }
        })
        .collect();
    let total = spacing.iter().sum::<f32>() - TREE_ROW_GAP;
    let mut placed = Vec::new();
    let mut next = 1u64;
    // The root first, level with the middle of what hangs from it.
    let root_size = node_size(&tree.text, measure, 0);
    placed.push(Placed {
        id: next,
        depth: 0,
        parents: Vec::new(),
        centre: dir.point(layers[0] + dir.along(root_size) / 2.0, across_centre),
        size: root_size,
        text: tree.text.clone(),
    });
    next += 1;
    let root_id = 1;
    // A chain is a list, not a branch: its nodes already sit one under the next, so its titles stay in
    // the middle of their bands instead of taking one of their own.
    let headed = !is_chain(tree);
    let mut cursor = across_centre - total / 2.0;
    for (index, child) in tree.children.iter().enumerate() {
        let first = next;
        let branch_id = place_tree(
            child,
            1,
            cursor + bands[index],
            &layers,
            &mut next,
            measure,
            &mut placed,
            Some(root_id),
            dir,
        );
        // A branch with nothing under it is a leaf, and a title over nothing reads as noise.
        if headed
            && !child.children.is_empty()
            && let Some(descent) = union_of(&placed, first + 1, next - 1)
        {
            head_branch(&mut placed, branch_id, descent, dir);
        }
        cursor += spacing[index];
    }
    Arrangement {
        nodes: placed,
        table: None,
        compare: None,
    }
}

/// The room a branch's title keeps above the nodes it holds: the title itself, the gaps around it and the
/// padding the band adds. None for a leaf, which is headed by nothing, so leaves sit as tightly as before.
fn title_band(node: &MindNode, measure: &mut TextMeasure<'_>) -> f32 {
    if node.children.is_empty() {
        return 0.0;
    }
    node_size(&node.text, measure, 1)[1] + 2.0 * GROUP_TITLE_GAP + GROUP_PADDING
}

/// The box around the nodes with ids `first..=last`, which placement numbers contiguously.
fn union_of(nodes: &[Placed], first: u64, last: u64) -> Option<Rect> {
    (first..=last)
        .filter_map(|id| nodes.get(id as usize - 1))
        .map(|node| Rect {
            x: node.centre[0] - node.size[0] / 2.0,
            y: node.centre[1] - node.size[1] / 2.0,
            w: node.size[0],
            h: node.size[1],
        })
        .reduce(Rect::union)
}

/// Stand a branch's title ahead of the nodes it holds: in the band above them, at the edge the parent
/// arrives on.
///
/// The title keeps its own column — the band reaches left to include it — so the connector that arrives
/// from the parent still crosses sideways and the edge keeps its bend. Only the title's two coordinates
/// move; the nodes it names stay where they were laid out.
fn head_branch(nodes: &mut [Placed], branch_id: u64, descent: Rect, dir: Dir) {
    let Some(branch) = nodes.iter_mut().find(|node| node.id == branch_id) else {
        return;
    };
    let held_left = descent.x - GROUP_PADDING;
    let held_right = held_left + descent.w + 2.0 * GROUP_PADDING;
    // The band reaches the title's own edge rather than padding past it, so the corridor the parent's
    // edge runs down stays clear of it.
    let left = held_left.min(branch.centre[0] - branch.size[0] / 2.0);
    let right = held_right.max(branch.centre[0] + branch.size[0] / 2.0) + GROUP_PADDING;
    let top = descent.y - GROUP_PADDING - (branch.size[1] + 2.0 * GROUP_TITLE_GAP);
    // A column of children is headed by its title at the edge the parent arrives on; a row of children is
    // headed by one centred over them, which is how an org chart reads.
    if dir == Dir::Down {
        branch.centre[0] = (left + right) / 2.0;
    }
    branch.centre[1] = top + GROUP_TITLE_GAP + branch.size[1] / 2.0;
}

fn levels(node: &MindNode) -> usize {
    1 + node.children.iter().map(levels).max().unwrap_or(0)
}

fn measure_depths(
    node: &MindNode,
    depth: usize,
    layer: &mut [f32],
    measure: &mut TextMeasure<'_>,
    dir: Dir,
) {
    let along = dir.along(node_size(&node.text, measure, depth));
    layer[depth] = layer[depth].max(along);
    for child in &node.children {
        measure_depths(child, depth + 1, layer, measure, dir);
    }
}

/// The vertical room a subtree needs: its own box, or its children's bands and the gaps between them.
fn subtree_across(node: &MindNode, measure: &mut TextMeasure<'_>, dir: Dir, depth: usize) -> f32 {
    let own = dir.across(node_size(&node.text, measure, depth));
    if node.children.is_empty() {
        return own;
    }
    let children: f32 = node
        .children
        .iter()
        .map(|child| subtree_across(child, measure, dir, depth + 1))
        .sum::<f32>()
        + TREE_ROW_GAP * (node.children.len() - 1) as f32;
    own.max(children)
}

#[allow(clippy::too_many_arguments)]
fn place_tree(
    node: &MindNode,
    depth: usize,
    start: f32,
    layers: &[f32],
    next: &mut u64,
    measure: &mut TextMeasure<'_>,
    out: &mut Vec<Placed>,
    parent: Option<u64>,
    dir: Dir,
) -> u64 {
    let id = *next;
    *next += 1;
    let band = subtree_across(node, measure, dir, depth);
    let size = node_size(&node.text, measure, depth);
    out.push(Placed {
        id,
        depth,
        parents: parent.into_iter().collect(),
        centre: dir.point(layers[depth] + dir.along(size) / 2.0, start + band / 2.0),
        size,
        text: node.text.clone(),
    });
    if node.children.is_empty() {
        return id;
    }
    let children: f32 = node
        .children
        .iter()
        .map(|child| subtree_across(child, measure, dir, depth + 1))
        .sum::<f32>()
        + TREE_ROW_GAP * (node.children.len() - 1) as f32;
    let mut at = start + (band - children) / 2.0;
    for child in &node.children {
        place_tree(
            child,
            depth + 1,
            at,
            layers,
            next,
            measure,
            out,
            Some(id),
            dir,
        );
        at += subtree_across(child, measure, dir, 1) + TREE_ROW_GAP;
    }
    id
}

/// 因果: the effect at the left of a spine, its causes hung off it above and below, and their own
/// children stepping away from the spine on the same side. The spine and the bones are drawn, not
/// implied: the effect is attached to the spine's near end, each cause to the far end of its bone.
fn fishbone_board(
    tree: &MindNode,
    anchor: [f32; 2],
    color: &str,
    measure: &mut TextMeasure<'_>,
    scale: f32,
) -> Board {
    let spacing = FISH_SPACING * scale;
    let rise = FISH_RISE * scale;
    let step_width = FISH_STEP * scale;
    let mut board = Board::default();
    let mut next = 1u64;
    let root_size = node_size(&tree.text, measure, 0);
    let root = Placed {
        id: next,
        depth: 0,
        parents: Vec::new(),
        centre: anchor,
        size: root_size,
        text: tree.text.clone(),
    };
    next += 1;
    let spine_start = [anchor[0] + root_size[0] / 2.0, anchor[1]];
    let bones = tree.children.len().max(1);
    let spine_end = [
        spine_start[0] + spacing * bones as f32 - spacing * 0.45,
        anchor[1],
    ];
    // The spine hangs from the effect; its far end is free, which is what a spine is.
    board.shapes.push(Shape {
        file: None,
        kind: ShapeKind::Line,
        color: color.to_string(),
        width: EDGE_STROKE,
        from: spine_start,
        to: spine_end,
        rotate: 0.0,
        id: next,
        points: Vec::new(),
        // The spine runs straight; only the ribs and their children are curves' business.
        roundness: None,
        attach: [
            Some(Attachment {
                shape: root.id,
                at: unit(sub(spine_end, spine_start)),
            }),
            None,
        ],
        fill: None,
        exact: false,
    });
    next += 1;
    for (index, cause) in tree.children.iter().enumerate() {
        // Above, below, above… so consecutive causes never sit on top of each other.
        let side = if index % 2 == 0 { -1.0 } else { 1.0 };
        let along = spine_start[0] + spacing * (index as f32 + 1.0);
        let bone_end = [along + rise * 0.42, anchor[1] + side * rise];
        let cause_size = node_size(&cause.text, measure, 1);
        let cause_id = next;
        next += 1;
        let cause_centre = [
            bone_end[0] + cause_size[0] / 2.0,
            bone_end[1] + side * cause_size[1] / 2.0,
        ];
        // The bone: from a point on the spine to the cause's box.
        board.shapes.push(Shape {
            file: None,
            kind: ShapeKind::Line,
            color: color.to_string(),
            width: EDGE_STROKE,
            from: [along, anchor[1]],
            to: cause_centre,
            rotate: 0.0,
            id: next,
            points: Vec::new(),
            roundness: None,
            attach: [
                None,
                Some(Attachment {
                    shape: cause_id,
                    at: unit([along - cause_centre[0], anchor[1] - cause_centre[1]]),
                }),
            ],
            fill: None,
            exact: false,
        });
        next += 1;
        push_node(
            &mut board,
            &Placed {
                id: cause_id,
                depth: 1,
                parents: Vec::new(),
                centre: cause_centre,
                size: cause_size,
                text: cause.text.clone(),
            },
            color,
            measure,
        );
        // The children keep the x they always had, but stack clear of one another in y: a wrapped
        // label is taller than the fixed step the diagonal used, and two of them used to overlap.
        let children: Vec<([f32; 2], String)> = cause
            .children
            .iter()
            .map(|child| (node_size(&child.text, measure, 2), child.text.clone()))
            .collect();
        if !children.is_empty() {
            let across: Vec<f32> = (0..children.len())
                .map(|step| cause_centre[0] + (step as f32 + 1.0) * step_width * 0.55)
                .collect();
            // One channel to the left of every child serves the whole stack, so the line to a child
            // never runs through the ones before it.
            let channel = children
                .iter()
                .zip(&across)
                .map(|((size, _), x)| x - size[0] / 2.0)
                .fold(f32::INFINITY, f32::min)
                - LADDER_INSET;
            let edge_y = cause_centre[1] + side * (cause_size[1] / 2.0 + FISH_CHILD_GAP);
            let mut near =
                cause_centre[1] + side * (cause_size[1] / 2.0 + FISH_CHILD_GAP + FISH_ROW_GAP);
            for ((child_size, text), x) in children.iter().zip(&across) {
                let centre = [*x, near + side * child_size[1] / 2.0];
                near += side * (child_size[1] + FISH_ROW_GAP);
                let child_id = next;
                next += 1;
                // Out of the cause, across above the stack, down its channel, and in at the child's
                // own height: an elbow, because the diagonal passed through every child before it.
                // Sampled like every other orthogonal route: the renderer smooths a polyline through its
                // vertices, so corners this close together are what turned elbows into loops.
                push_edge(
                    &mut board,
                    next,
                    &channel_path(&[
                        cause_centre,
                        [cause_centre[0], edge_y],
                        [channel, edge_y],
                        [channel, centre[1]],
                        [centre[0] - child_size[0] / 2.0, centre[1]],
                        centre,
                    ]),
                    cause_id,
                    child_id,
                    color,
                );
                next += 1;
                push_node(
                    &mut board,
                    &Placed {
                        id: child_id,
                        depth: 2,
                        parents: Vec::new(),
                        centre,
                        size: *child_size,
                        text: text.clone(),
                    },
                    color,
                    measure,
                );
            }
        }
    }
    push_node(&mut board, &root, color, measure);
    board.sync_connectors();
    board
}

/// 对比: the two subjects side by side, what they share between them, and what each has of its own on
/// its own side. `None` when the tree is not two subjects, so `layout_mindmap` can fall back.
fn compare_place(
    tree: &MindNode,
    anchor: [f32; 2],
    measure: &mut TextMeasure<'_>,
) -> Option<Arrangement> {
    let mut subjects = tree.children.iter();
    let left = subjects.next()?;
    let right = subjects.next()?;
    if subjects.next().is_some() {
        return None;
    }
    let shared = |a: &MindNode, b: &MindNode| -> Vec<String> {
        let names: Vec<String> = a.children.iter().map(|c| c.text.to_lowercase()).collect();
        b.children
            .iter()
            .filter(|c| names.contains(&c.text.to_lowercase()))
            .map(|c| c.text.clone())
            .collect()
    };
    let common = shared(left, right);
    fn unique<'a>(node: &'a MindNode, common: &[String]) -> Vec<&'a MindNode> {
        node.children
            .iter()
            .filter(|child| !common.iter().any(|c| c.eq_ignore_ascii_case(&child.text)))
            .collect()
    }
    let left_unique = unique(left, &common);
    let right_unique = unique(right, &common);
    let mut placed = Vec::new();
    let mut next = 1u64;
    let root_id = next;
    next += 1;
    let root_size = node_size(&tree.text, measure, 0);
    let left_size = node_size(&left.text, measure, 1);
    let right_size = node_size(&right.text, measure, 1);
    let left_sizes: Vec<[f32; 2]> = left_unique
        .iter()
        .map(|node| node_size(&node.text, measure, 2))
        .collect();
    let right_sizes: Vec<[f32; 2]> = right_unique
        .iter()
        .map(|node| node_size(&node.text, measure, 2))
        .collect();
    let shared_sizes: Vec<[f32; 2]> = common
        .iter()
        .map(|text| node_size(text, measure, 2))
        .collect();
    // The columns stand apart by what their widest boxes need, not by a fixed guess: the shared
    // column sits in the middle, and each subject column and its attributes sit a gap outside it.
    let side_max_w = left_size[0]
        .max(right_size[0])
        .max(left_sizes.iter().map(|size| size[0]).fold(0.0, f32::max))
        .max(right_sizes.iter().map(|size| size[0]).fold(0.0, f32::max));
    let shared_max_w = shared_sizes.iter().map(|size| size[0]).fold(0.0, f32::max);
    let column = (shared_max_w + side_max_w) / 2.0 + COMPARE_GAP;
    // The subjects sit level with each other, the topic above them, and the shared attributes between.
    let subject_y = anchor[1] - 40.0;
    let left_centre = [anchor[0] - column, subject_y];
    let right_centre = [anchor[0] + column, subject_y];
    let left_id = next;
    next += 1;
    let right_id = next;
    next += 1;
    placed.push(Placed {
        id: left_id,
        depth: 1,
        parents: vec![root_id],
        centre: left_centre,
        size: left_size,
        text: left.text.clone(),
    });
    placed.push(Placed {
        id: right_id,
        depth: 1,
        parents: vec![root_id],
        centre: right_centre,
        size: right_size,
        text: right.text.clone(),
    });
    placed.insert(
        0,
        Placed {
            id: root_id,
            depth: 0,
            parents: Vec::new(),
            centre: [anchor[0], subject_y - 220.0],
            size: root_size,
            text: tree.text.clone(),
        },
    );
    // The shared column starts below the taller subject, so its boxes never sit beside the subject
    // they are compared through. Each subject's own stack starts below that subject.
    let subject_height = left_size[1].max(right_size[1]);
    let shared_start = subject_y + subject_height / 2.0 + COMPARE_STACK_GAP;
    let shared_channel = anchor[0] - shared_max_w / 2.0 - LADDER_INSET;
    let mut stack = |nodes: &[&MindNode],
                     x: f32,
                     start: f32,
                     parents: &[u64],
                     next: &mut u64,
                     placed: &mut Vec<Placed>| {
        let mut y = start;
        for node in nodes {
            let size = node_size(&node.text, measure, 2);
            let id = *next;
            *next += 1;
            placed.push(Placed {
                id,
                depth: 2,
                parents: parents.to_vec(),
                centre: [x, y + size[1] / 2.0],
                size,
                text: node.text.clone(),
            });
            y += size[1] + TREE_ROW_GAP;
        }
    };
    stack(
        &left_unique,
        anchor[0] - column,
        subject_y + left_size[1] / 2.0 + COMPARE_STACK_GAP,
        &[left_id],
        &mut next,
        &mut placed,
    );
    stack(
        &right_unique,
        anchor[0] + column,
        subject_y + right_size[1] / 2.0 + COMPARE_STACK_GAP,
        &[right_id],
        &mut next,
        &mut placed,
    );
    let shared_nodes: Vec<MindNode> = common
        .iter()
        .map(|text| MindNode {
            text: text.clone(),
            children: Vec::new(),
        })
        .collect();
    let shared_refs: Vec<&MindNode> = shared_nodes.iter().collect();
    stack(
        &shared_refs,
        anchor[0],
        shared_start,
        &[left_id, right_id],
        &mut next,
        &mut placed,
    );
    Some(Arrangement {
        nodes: placed,
        // A comparison already reads as two columns with a shared one between them, so its titles stay
        // level with their own column instead of taking a band above it.
        table: None,
        compare: Some(CompareRoute {
            channel: shared_channel,
        }),
    })
}

/// How much of the map hangs below a node; a leaf owns one slice.
fn leaves(node: &MindNode) -> u32 {
    if node.children.is_empty() {
        1
    } else {
        node.children.iter().map(leaves).sum()
    }
}

fn add(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

fn sub(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn unit(v: [f32; 2]) -> [f32; 2] {
    let length = (v[0] * v[0] + v[1] * v[1]).sqrt();
    if length <= f32::EPSILON {
        [0.0, 0.0]
    } else {
        [v[0] / length, v[1] / length]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one property a sandboxed request has to keep: the request is in curl's configuration on
    /// stdin, so no argv and no environment of any process carries the credential.
    #[test]
    fn the_credential_is_only_in_the_configuration_on_stdin() {
        let settings = AiSettings {
            endpoint: "https://example.test/openai/v1/chat/completions".into(),
            model: "m".into(),
            key: "sk-secret".into(),
            timeout: Duration::from_secs(60),
        };
        let args: Vec<String> = sandbox_args()
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.iter().any(|arg| arg == "--clearenv"),
            "the sandbox inherits nothing: {args:?}"
        );
        assert!(args.iter().all(|arg| !arg.contains("sk-secret")));
        assert!(args.iter().all(|arg| !arg.contains("example.test")));

        let config = curl_config(&settings, "ses_test", "{\"stream\":true}");
        assert!(config.contains("url = \"https://example.test/openai/v1/chat/completions\""));
        assert!(config.contains("Authorization: Bearer sk-secret"));
        assert!(config.contains("x-opencode-session: ses_test"));
        assert!(config.contains("data-binary = \"{\\\"stream\\\":true}\""));
        assert!(config.contains("max-time = 60"));
        assert!(
            config.contains("__SGRAFFITO_HTTP__%{response_code}"),
            "the status line the reader parses: {config}"
        );
        // And the trailing curl arguments say the configuration comes from stdin.
        assert_eq!(CURL_ARGS, ["-N", "-K", "-"]);
    }

    /// The reader's own path, with no child process: a gateway that answers 401 for want of a key has
    /// to come back as the sentence the user can act on, status line and all.
    #[test]
    fn a_401_becomes_an_error_that_names_the_missing_key() {
        use std::io::Cursor;
        let (tx, rx) = mpsc::channel();
        let (ping, _source) = calloop::ping::make_ping().unwrap();
        let body = "{\"errors\":[{\"type\":\"authentication_error\",\"message\":\"OpenCode Go requires an API key\"}]}\n\
                    __SGRAFFITO_HTTP__401\n";
        read_stream(Cursor::new(body), tx, ping.clone(), false);
        let events: Vec<AiEvent> = rx.try_iter().collect();
        assert_eq!(events.len(), 1, "{events:?}");
        let AiEvent::Error(message) = &events[0] else {
            panic!("expected an error, got {events:?}");
        };
        assert!(message.starts_with("HTTP 401: "), "{message}");
        assert!(message.contains("requires an API key"), "{message}");
        assert!(message.contains("no API key was sent"), "{message}");
    }

    #[test]
    fn a_stream_of_deltas_ends_in_done() {
        use std::io::Cursor;
        let (tx, rx) = mpsc::channel();
        let (ping, _source) = calloop::ping::make_ping().unwrap();
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n\
                    data: [DONE]\n\
                    __SGRAFFITO_HTTP__200\n";
        read_stream(Cursor::new(body), tx, ping, true);
        let events: Vec<AiEvent> = rx.try_iter().collect();
        assert_eq!(
            events,
            vec![AiEvent::Delta("hi".into()), AiEvent::Done(200)]
        );
    }

    #[test]
    fn a_keyless_request_sends_no_authorization_header() {
        let settings = AiSettings {
            endpoint: "http://127.0.0.1:8765".into(),
            model: "m".into(),
            key: String::new(),
            timeout: Duration::from_secs(5),
        };
        let config = curl_config(&settings, "ses_x", "{}");
        assert!(!config.contains("Authorization"), "{config}");
    }

    #[test]
    fn the_configuration_escapes_what_curls_parser_reads() {
        let settings = AiSettings {
            endpoint: "https://x/openai/v1/chat/completions".into(),
            model: "m".into(),
            key: "a\\b\"c".into(),
            timeout: Duration::from_secs(5),
        };
        let config = curl_config(&settings, "ses_x", "line\nquote\"");
        assert!(
            config.contains("Authorization: Bearer a\\\\b\\\"c"),
            "{config}"
        );
        assert!(
            config.contains("data-binary = \"line\\nquote\\\"\""),
            "{config}"
        );
    }

    #[test]
    fn a_proxy_is_taken_in_curls_own_order() {
        assert_eq!(
            proxy_config(
                Some("http://https-proxy"),
                Some("http://all"),
                Some("http://http"),
                None
            ),
            "proxy = \"http://https-proxy\"\n"
        );
        assert_eq!(
            proxy_config(
                None,
                Some("http://all"),
                Some("http://http"),
                Some("localhost, 127.0.0.1")
            ),
            "proxy = \"http://all\"\nnoproxy = \"localhost, 127.0.0.1\"\n"
        );
        assert_eq!(proxy_config(Some("  "), None, None, None), "");
    }

    /// A rectangle the rule can see: a closed shape from `(x, y)` to `(x + w, y + h)`.
    fn boxed(id: u64, x: f32, y: f32, w: f32, h: f32) -> Shape {
        Shape {
            file: None,
            kind: ShapeKind::Rect,
            color: "#e01b24".into(),
            width: 3.0,
            from: [x, y],
            to: [x + w, y + h],
            rotate: 0.0,
            id,
            points: Vec::new(),
            roundness: None,
            attach: [None, None],
            fill: None,
            exact: false,
        }
    }

    /// An edge between two ids, through the given bends.
    fn edge(id: u64, from: u64, to: u64, a: [f32; 2], b: [f32; 2], bends: &[[f32; 2]]) -> Shape {
        Shape {
            file: None,
            kind: ShapeKind::Line,
            color: "#e01b24".into(),
            width: 2.0,
            from: a,
            to: b,
            rotate: 0.0,
            id,
            points: bends.to_vec(),
            roundness: Some(2),
            attach: [
                Some(Attachment {
                    shape: from,
                    at: [0.0, 1.0],
                }),
                Some(Attachment {
                    shape: to,
                    at: [0.0, -1.0],
                }),
            ],
            fill: None,
            exact: false,
        }
    }

    /// The rule's unit: an edge that enters a box it does not belong to is a piercing, counted per box; an
    /// edge that merely ends on a box's edge is not, and an edge that stops short is not either.
    #[test]
    fn a_line_through_a_box_is_a_piercing() {
        let mut board = Board::default();
        board.shapes.push(boxed(1, 40.0, -20.0, 20.0, 40.0));
        board
            .shapes
            .push(edge(2, 98, 99, [0.0, 0.0], [100.0, 0.0], &[]));
        assert_eq!(
            piercings_of(&board),
            1,
            "a line drawn straight through a box is one piercing"
        );

        // Stopping exactly on the box's edge is a touch, not a piercing: the shrink inside the test makes it
        // see nothing, which is what lets a bound line use its own outline as a corner without being flagged.
        let mut touching = Board::default();
        touching.shapes.push(boxed(1, 40.0, -20.0, 20.0, 40.0));
        touching
            .shapes
            .push(edge(2, 98, 99, [0.0, 0.0], [40.0, 0.0], &[]));
        assert_eq!(
            piercings_of(&touching),
            0,
            "touching an edge is not entering"
        );

        // Per edge and box, not per edge: three boxes in the way owe three knots.
        let mut column = Board::default();
        for (id, x) in [(1, 20.0), (2, 50.0), (3, 80.0)] {
            column.shapes.push(boxed(id, x, -20.0, 20.0, 40.0));
        }
        column
            .shapes
            .push(edge(4, 96, 97, [0.0, 0.0], [120.0, 0.0], &[]));
        assert_eq!(
            piercings_of(&column),
            3,
            "one edge across a column counts every box it enters"
        );
    }

    /// The rail's word without the panel: nothing while idle, a request in flight, an answer nobody has
    /// read, and a failure nobody has read — each from its own conversation, not from the one on screen.
    #[test]
    fn the_rail_reads_attention_from_any_conversation() {
        let mut ai = Chat::new();
        assert_eq!(ai.attention(), Attention::Idle);

        let key = ai.shown_key();
        ai.session_mut().unread = true;
        assert_eq!(ai.attention(), Attention::Done);

        ai.session_mut().error = Some("boom".into());
        assert_eq!(ai.attention(), Attention::Failed);

        // Read: opening that conversation clears its own mark, and the rail goes quiet.
        ai.session_mut().unread = false;
        assert_eq!(ai.attention(), Attention::Idle);
        let _ = key;

        // A conversation that is not on screen still counts: the mark is about the request, not the view.
        ai.enter("another board");
        ai.session_mut().unread = true;
        ai.enter("a third board");
        assert_eq!(ai.attention(), Attention::Done);
    }

    /// The rule as a fact about the layouts we ship: none of the readings of a realistic map enters a node.
    /// This is the regression a layout change would have to break, and it is what lets the lexicographic
    /// ranking cost nothing in practice.
    #[test]
    fn no_reading_of_a_realistic_map_pierces_a_node() {
        let mut measure = |text: &str, size: f32, _wrap: Option<f32>| {
            (text.chars().count() as f32 * size * 0.6, size * 1.35)
        };
        let trees = [
            "mindmap\n  root((Robot platform))\n    Perception stack\n      Camera and depth\n      Lidar scanner\n      Radar module\n      Ultrasonic ring\n    Actuation stack\n      Wheel motors\n    Power stack\n      Battery pack\n",
            "mindmap\n  root((Robot platform))\n    Perception stack\n      Camera and depth\n      Lidar scanner\n      Radar module\n    Actuation stack\n      Wheel motors\n      Servo arms\n      Gripper hands\n    Power stack\n      Battery pack\n      Regulator board\n      Charging dock\n",
            "mindmap\n  root((Late delivery))\n    People\n      Staffing\n    Process\n      Handover\n    Tools\n      Scanner\n    Weather\n      Snow\n",
            "mindmap\n  root((R))\n    A\n    B\n    C\n    D\n    E\n    F\n    G\n    H\n",
        ];
        for src in trees {
            let tree = parse_mindmap(src).unwrap();
            let mut kinds = layout_kinds(None, None, &tree);
            kinds.push(MapKind::Fishbone);
            for kind in kinds {
                let board =
                    layout_mindmap(kind, &tree, [400.0, 300.0], 800.0, "#e01b24", &mut measure);
                assert_eq!(
                    piercings_of(&board),
                    0,
                    "{kind:?} drew an edge through a node"
                );
            }
        }
    }

    /// An edge that leaves its parent's bottom, runs back up through the parent and only then goes on to its
    /// child is drawn through the box it belongs to. The skip for an edge's own two endpoints hid that, so a
    /// layout could score clean while the ink cut its own node in two.
    #[test]
    fn an_edge_through_its_own_parent_box_is_a_piercing() {
        let mut board = Board::default();
        board.shapes.push(boxed(1, 0.0, 0.0, 100.0, 60.0));
        board.shapes.push(boxed(2, 200.0, 200.0, 100.0, 60.0));
        board
            .shapes
            .push(edge(3, 1, 2, [50.0, 60.0], [250.0, 200.0], &[[50.0, 10.0]]));
        board.sync_connectors();
        assert!(
            piercings_of(&board) > 0,
            "a route through the edge's own parent was not counted"
        );
    }

    /// The largest turn between consecutive segments of a polyline. A right-angled detour turns hardest at
    /// its corners — 90° for a step out and back — while an arc stays well under 45°.
    fn worst_turn(vertices: &[[f32; 2]]) -> f32 {
        vertices
            .windows(3)
            .map(|pair| {
                let a = [pair[1][0] - pair[0][0], pair[1][1] - pair[0][1]];
                let b = [pair[2][0] - pair[1][0], pair[2][1] - pair[1][1]];
                let la = (a[0] * a[0] + a[1] * a[1]).sqrt();
                let lb = (b[0] * b[0] + b[1] * b[1]).sqrt();
                let cos = ((a[0] * b[0] + a[1] * b[1]) / (la * lb)).clamp(-1.0, 1.0);
                cos.acos().to_degrees()
            })
            .fold(0.0f32, f32::max)
    }

    #[test]
    fn an_orthogonal_route_turns_its_right_angles_into_smooth_arcs() {
        let points = channel_path(&[[0.0, 0.0], [100.0, 0.0], [100.0, 100.0]]);
        assert!(points.len() > 12, "the arc is sampled: {points:?}");
        let turn = worst_turn(&points);
        assert!(
            turn < 30.0,
            "a right-angle route still turns {turn:.1}° at a corner: {points:?}"
        );
        assert!(
            !points.contains(&[100.0, 0.0]),
            "the exact corner point is cut by the arc"
        );
        // A short corner scales its arc down instead of overshooting its legs.
        let short = channel_path(&[[0.0, 0.0], [4.0, 0.0], [4.0, 4.0]]);
        let short_turn = worst_turn(&short);
        assert!(
            short_turn < 45.0,
            "a short corner still turns {short_turn:.1}°: {short:?}"
        );
    }

    #[test]
    fn a_generated_table_edge_has_no_right_angle_vertices() {
        let leaf = |text: &str| MindNode {
            text: text.to_string(),
            children: Vec::new(),
        };
        let map = MindNode {
            text: "robot".to_string(),
            children: (0..7)
                .map(|index| MindNode {
                    text: format!("part {index}"),
                    children: vec![leaf(&format!("a{index}")), leaf(&format!("b{index}"))],
                })
                .collect(),
        };
        let mut measure = |text: &str, size: f32, _: Option<f32>| {
            (text.chars().count() as f32 * size * 0.6, size * 1.35)
        };
        let board = layout_mindmap(
            MapKind::Grid,
            &map,
            [100.0, 600.0],
            600.0,
            "#e01b24",
            &mut measure,
        );
        for line in board
            .shapes
            .iter()
            .filter(|shape| shape.kind == ShapeKind::Line)
        {
            let mut vertices = vec![line.from];
            vertices.extend(line.points.iter().copied());
            vertices.push(line.to);
            if vertices.len() < 3 {
                continue;
            }
            let turn = worst_turn(&vertices);
            assert!(
                turn < 45.0,
                "edge {} turns {turn:.1}° at a corner: {:?}",
                line.id,
                line.points
            );
        }
    }

    #[test]
    fn an_edge_left_cutting_through_a_box_is_bent_around_it() {
        let mut board = Board::default();
        board.shapes.push(boxed(1, 40.0, -20.0, 20.0, 40.0));
        board
            .shapes
            .push(edge(2, 98, 99, [0.0, 0.0], [100.0, 0.0], &[]));
        assert_eq!(piercings_of(&board), 1);
        assert_eq!(bend_clear(&mut board), 1, "one edge was bent");
        let shape = &board.shapes[1];
        assert_eq!(
            piercings_of(&board),
            0,
            "the bent edge leaves the box alone: {:?}",
            shape.points
        );
        assert!(
            shape.points.len() > 2,
            "the detour is a sampled arc, not two right-angled corners: {:?}",
            shape.points
        );
        let mut vertices = vec![shape.from];
        vertices.extend(shape.points.iter().copied());
        vertices.push(shape.to);
        let turn = worst_turn(&vertices);
        assert!(
            turn < 45.0,
            "the detour turns {turn:.1}° at its hardest corner — a step, not an arc: {:?}",
            shape.points
        );
    }

    /// A straight run of the connector sampled every ten pixels is still bent as one arc across the box,
    /// not a right-angled step per crossing segment.
    #[test]
    fn a_bent_edge_crosses_a_sampled_straight_run_as_one_arc() {
        let mut board = Board::default();
        board.shapes.push(boxed(1, 40.0, -20.0, 20.0, 40.0));
        let bends: Vec<[f32; 2]> = (1..10).map(|i| [i as f32 * 10.0, 0.0]).collect();
        board
            .shapes
            .push(edge(2, 98, 99, [0.0, 0.0], [100.0, 0.0], &bends));
        assert!(piercings_of(&board) > 0);
        assert_eq!(bend_clear(&mut board), 1, "the run is bent once");
        assert_eq!(piercings_of(&board), 0);
        let shape = &board.shapes[1];
        let mut vertices = vec![shape.from];
        vertices.extend(shape.points.iter().copied());
        vertices.push(shape.to);
        let turn = worst_turn(&vertices);
        assert!(
            turn < 45.0,
            "the detour turns {turn:.1}° at its hardest corner: {:?}",
            shape.points
        );
    }

    /// No budget of three: every edge that still cuts through a box is carried around it.
    #[test]
    fn every_edge_cutting_a_box_is_bent_not_just_three() {
        let mut board = Board::default();
        for i in 0..5u64 {
            let y = i as f32 * 60.0;
            board.shapes.push(boxed(10 + i, 40.0, y - 20.0, 20.0, 40.0));
            board
                .shapes
                .push(edge(20 + i, 98 + i, 99 + i, [0.0, y], [100.0, y], &[]));
        }
        assert_eq!(piercings_of(&board), 5);
        assert_eq!(bend_clear(&mut board), 5, "every edge was bent");
        assert_eq!(piercings_of(&board), 0);
    }

    /// The two rankings are not interchangeable: a clean reading beats a wide one, and the price decides only
    /// among equally clean readings. Adding the count into `score` is the bug this pins.
    #[test]
    fn a_clean_reading_outranks_a_piercing_one_however_wide() {
        let clean = Fit {
            pierced: 0,
            crossings: 0,
            cost: Cost {
                width: 900.0,
                crossings: 0,
                covered: 0.0,
            },
        };
        let pierced = Fit {
            pierced: 1,
            crossings: 0,
            cost: Cost {
                width: 10.0,
                crossings: 0,
                covered: 0.0,
            },
        };
        assert!(clean.rank() < pierced.rank(), "one pierced edge loses");
        let tighter = Fit {
            pierced: 0,
            crossings: 0,
            cost: Cost {
                width: 100.0,
                ..clean.cost
            },
        };
        assert!(tighter.rank() < clean.rank(), "then the width decides");
    }

    /// A crossing is not a price: a crossed reading loses to a clean one however much narrower it is, which is
    /// the difference between a rule and a rate (ADR 0010).
    #[test]
    fn a_crossed_reading_loses_to_a_clean_wide_one() {
        let clean = Fit {
            pierced: 0,
            crossings: 0,
            cost: Cost {
                width: 900.0,
                crossings: 0,
                covered: 0.0,
            },
        };
        let crossed = Fit {
            pierced: 0,
            crossings: 1,
            cost: Cost {
                width: 100.0,
                crossings: 1,
                covered: 0.0,
            },
        };
        assert!(clean.rank() < crossed.rank(), "a crossing was bought");
    }

    /// When the cleanest reading still crosses, the answer is refused with the count rather than drawn.
    #[test]
    fn a_reading_that_cannot_be_clean_is_refused() {
        let crossed = Fit {
            pierced: 0,
            crossings: 3,
            cost: Cost {
                width: 400.0,
                crossings: 3,
                covered: 0.0,
            },
        };
        let why = drawable(&crossed).unwrap_err();
        assert!(why.contains('3'), "the count is not in the refusal: {why}");
        assert!(why.contains("fewer nodes"), "it says what to do: {why}");
        let pierced = Fit {
            pierced: 1,
            crossings: 0,
            ..crossed
        };
        let why = drawable(&pierced).unwrap_err();
        assert!(
            why.contains("1 pierced"),
            "a remaining piercing is dirty: {why}"
        );
        let clean = Fit {
            pierced: 0,
            crossings: 0,
            ..crossed
        };
        assert!(drawable(&clean).is_ok());
    }

    /// Covering the board costs ten times a width unit, so a free place beats a nearer covered one.
    #[test]
    fn covering_the_board_is_expensive() {
        let covered = Cost {
            width: 100.0,
            crossings: 0,
            covered: 10.0,
        };
        assert_eq!(covered.score(), 100.0 + 10.0 * OVERLAP_COST);
        assert!(
            covered.score() > 2.0 * covered.width,
            "covering the board is cheap"
        );
    }

    /// A request names the model and streams, and carries the prompt as the last user turn.
    #[test]
    fn the_body_asks_for_a_stream_and_carries_the_prompt() {
        let settings = AiSettings {
            endpoint: "http://127.0.0.1:1/openai/v1/chat/completions".into(),
            model: "test-model".into(),
            key: String::new(),
            timeout: Duration::from_secs(30),
        };
        let messages = vec![
            Message {
                role: Role::User,
                text: "first".into(),
                streaming: false,
            },
            Message {
                role: Role::Assistant,
                text: "answer".into(),
                streaming: false,
            },
            Message {
                role: Role::User,
                text: "second".into(),
                streaming: false,
            },
            Message {
                role: Role::Assistant,
                text: String::new(),
                streaming: true,
            },
        ];
        let body = request_body(&settings, &messages, "second", None, None);
        assert_eq!(body["stream"], serde_json::json!(true));
        assert_eq!(body["model"], serde_json::json!("test-model"));
        let turns = body["messages"].as_array().unwrap();
        assert_eq!(turns[0]["role"], serde_json::json!("system"));
        assert_eq!(
            turns.last().unwrap()["content"],
            serde_json::json!("second")
        );
        // The empty answer being streamed is not sent back as history.
        assert!(
            !turns
                .iter()
                .any(|turn| turn["role"] == serde_json::json!("assistant")
                    && turn["content"] == serde_json::json!(""))
        );
    }

    #[test]
    fn a_repair_turn_sends_the_rejected_answer_and_a_clear_correction() {
        let messages = vec![
            Message {
                role: Role::User,
                text: "robot map".into(),
                streaming: false,
            },
            Message {
                role: Role::Assistant,
                text: "mindmap\n  root\nother root".into(),
                streaming: false,
            },
            Message {
                role: Role::Repair,
                text: "repair 1/2: the mind map needs exactly one root".into(),
                streaming: false,
            },
            Message {
                role: Role::Assistant,
                text: String::new(),
                streaming: true,
            },
        ];
        let settings = AiSettings {
            endpoint: "http://localhost".into(),
            model: "test".into(),
            key: String::new(),
            timeout: Duration::from_secs(5),
        };
        let prompt = prompt_text(&messages[2], false);
        assert!(prompt.contains("exactly one root"), "{prompt}");
        let body = request_body(&settings, &messages, &prompt, None, None);
        let turns = body["messages"].as_array().unwrap();
        let contents: Vec<&str> = turns
            .iter()
            .filter_map(|turn| turn["content"].as_str())
            .collect();
        let patch_prompt = prompt_text(&messages[2], true);
        assert!(patch_prompt.contains("without a marker"), "{patch_prompt}");
        assert!(
            contents.iter().any(|text| text.contains("other root")),
            "{contents:?}"
        );
        assert!(
            contents
                .iter()
                .any(|text| text.contains("could not be drawn")),
            "{contents:?}"
        );
        assert_eq!(turns.last().unwrap()["role"], serde_json::json!("user"));
    }

    #[test]
    fn a_repair_note_has_its_own_transcript_flag_and_retry_drops_the_whole_attempt() {
        let mut chat = Chat::new();
        chat.session_mut().push(Role::User, "robot".into(), false);
        chat.session_mut()
            .push(Role::Assistant, "bad".into(), false);
        chat.session_mut()
            .push(Role::Repair, "repair 1/2: too many nodes".into(), false);
        chat.session_mut()
            .push(Role::Assistant, "still bad".into(), false);
        chat.session_mut().repairs = 2;
        chat.session_mut().error = Some("refused".into());
        let view = chat.view();
        assert!(view.messages[2].repair);
        assert!(!view.messages[2].user);
        assert_eq!(view.messages[2].text, "repair 1/2: too many nodes");
        assert_eq!(chat.session().failed_question().as_deref(), Some("robot"));
        chat.session_mut().forget_failed();
        assert!(chat.session().messages.is_empty());
        assert_eq!(chat.session().repairs, 0);
    }

    #[test]
    fn the_rules_read_the_shape_of_the_tree() {
        // A shallow map with nothing in common: a ring.
        let two = parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n    Wheels\n").unwrap();
        assert_eq!(candidate_kinds(None, &two), vec![MapKind::Radial]);
        // Two subjects with a shared attribute are a comparison, and nothing else.
        let shared = parse_mindmap(
            "mindmap\n  root((Robot vs Car))\n    Robot\n      Wheels\n      Camera\n    Car\n      Wheels\n      Engine\n",
        )
        .unwrap();
        assert!(is_comparison(&shared));
        assert_eq!(candidate_kinds(None, &shared), vec![MapKind::Compare]);
        // A decomposition is read both ways and the cost picks; the rules do not guess a direction.
        let deep = parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n      Camera\n").unwrap();
        assert_eq!(
            candidate_kinds(None, &deep),
            vec![MapKind::Tree(Dir::Right), MapKind::Tree(Dir::Down)]
        );
        // One per level is a chain: a process, a history, a sequence.
        let chain =
            parse_mindmap("mindmap\n  root((Idea))\n    Sketch\n      Prototype\n        Test\n")
                .unwrap();
        assert!(is_chain(&chain));
        assert_eq!(
            candidate_kinds(None, &chain),
            vec![MapKind::Tree(Dir::Right), MapKind::Tree(Dir::Down)]
        );
        // More siblings than a column holds is a table.
        let wide = parse_mindmap(
            "mindmap\n  root((Robot))\n    A\n    B\n    C\n    D\n    E\n    F\n    G\n",
        )
        .unwrap();
        assert_eq!(candidate_kinds(None, &wide), vec![MapKind::Grid]);
        // A hint adds a candidate; it never removes what the shape already allows.
        assert_eq!(
            candidate_kinds(Some(MapKind::Compare), &two),
            vec![MapKind::Radial, MapKind::Compare]
        );
        assert_eq!(
            candidate_kinds(Some(MapKind::Compare), &deep),
            vec![
                MapKind::Tree(Dir::Right),
                MapKind::Tree(Dir::Down),
                MapKind::Radial
            ]
        );
        assert_eq!(
            candidate_kinds(Some(MapKind::Fishbone), &two),
            vec![MapKind::Radial, MapKind::Fishbone]
        );
        // A decomposition is not only ever a tree: the ring is costed beside it, so the geometry can keep
        // a tall map on the screen without the answer being rewritten. A *table* is the reading of a wide
        // level, not of any three branches: with the cells measured from their tier's smaller text a
        // three-branch map costs narrower as a table than as a tree, so a font size would have silently
        // changed the shape of the answer.
        let branches = parse_mindmap(
            "mindmap\n  root((Shop))\n    Front\n      Till\n      Queue\n    Back\n      Stock\n      Bins\n    Side\n      Sign\n      Door\n",
        )
        .unwrap();
        assert_eq!(levels(&branches), 3, "the shape this check is about");
        let costed = layout_kinds(None, None, &branches);
        assert!(costed.contains(&MapKind::Tree(Dir::Right)), "{costed:?}");
        assert!(costed.contains(&MapKind::Radial), "{costed:?}");
        assert!(
            !costed.contains(&MapKind::Grid),
            "a three-branch map is not a table: {costed:?}"
        );
        // What indentation cannot say is still left to the answer.
        assert!(!costed.contains(&MapKind::Compare), "{costed:?}");
        assert!(!costed.contains(&MapKind::Fishbone), "{costed:?}");

        // A syntax's reading and the answer's layout hint are hints only: they join the candidates and
        // never remove what the shape already allows or pin the result.
        assert_eq!(
            layout_kinds(None, Some(MapKind::Tree(Dir::Down)), &deep),
            vec![
                MapKind::Tree(Dir::Right),
                MapKind::Tree(Dir::Down),
                MapKind::Radial
            ]
        );
        assert_eq!(
            layout_kinds(Some(MapKind::Radial), Some(MapKind::Tree(Dir::Down)), &deep),
            vec![
                MapKind::Tree(Dir::Right),
                MapKind::Tree(Dir::Down),
                MapKind::Radial
            ],
            "neither hint removes the rules' candidates"
        );
    }

    #[test]
    fn a_crossed_pair_of_edges_is_counted_and_a_shared_node_is_not() {
        let edge = |id: u64, a: u64, b: u64, from: [f32; 2], to: [f32; 2]| Shape {
            file: None,
            kind: ShapeKind::Line,
            color: "#ffffff".into(),
            width: 1.5,
            from,
            to,
            rotate: 0.0,
            id,
            points: Vec::new(),
            roundness: None,
            attach: [
                Some(Attachment {
                    shape: a,
                    at: [0.0, 0.0],
                }),
                Some(Attachment {
                    shape: b,
                    at: [0.0, 0.0],
                }),
            ],
            fill: None,
            exact: false,
        };
        let mut board = Board::default();
        // Two edges that cross in the middle.
        board.shapes.push(edge(1, 1, 2, [0.0, 0.0], [100.0, 100.0]));
        board.shapes.push(edge(2, 3, 4, [0.0, 100.0], [100.0, 0.0]));
        assert_eq!(crossings_of(&board), 1);
        // Two that share a node meet there by design.
        let mut shared = Board::default();
        shared
            .shapes
            .push(edge(1, 1, 2, [0.0, 0.0], [100.0, 100.0]));
        shared
            .shapes
            .push(edge(2, 2, 3, [100.0, 100.0], [100.0, 0.0]));
        assert_eq!(crossings_of(&shared), 0);
        // Two that never meet.
        let mut apart = Board::default();
        apart.shapes.push(edge(1, 1, 2, [0.0, 0.0], [100.0, 0.0]));
        apart.shapes.push(edge(2, 3, 4, [0.0, 40.0], [100.0, 40.0]));
        assert_eq!(crossings_of(&apart), 0);
    }

    #[test]
    fn the_cheapest_arrangement_is_the_one_drawn() {
        let tree = parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n      Camera\n").unwrap();
        let mut measure = |_: &str, size: f32, _: Option<f32>| (size, size);
        let anchor = [48.0, 300.0];
        let limit = 400.0;
        let chosen = choose_layout(
            None,
            None,
            &tree,
            anchor,
            344.0,
            "#ffffff",
            None,
            &[],
            limit,
            None,
            &mut measure,
        )
        .expect("a reading");
        // Every arrangement the rules allow is costed the same way, and none is cheaper than the winner.
        let mut widths = Vec::new();
        for kind in candidate_kinds(None, &tree) {
            let board = layout_mindmap(kind, &tree, anchor, 344.0, "#ffffff", &mut measure);
            let (board, _) = free_place(board, &[], limit, None);
            widths.push(board_box(&board).unwrap().w);
        }
        assert!(widths.contains(&chosen.cost.width), "{widths:?} {chosen:?}");
        assert!(
            chosen.cost.width <= widths.iter().copied().fold(f32::INFINITY, f32::min) + 0.5,
            "a wider arrangement won: {widths:?} {chosen:?}"
        );
    }

    #[test]
    fn an_arrangement_that_would_cover_the_board_gives_way() {
        let tree = parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n      Camera\n").unwrap();
        let mut measure = |_: &str, size: f32, _: Option<f32>| (size, size);
        // Everything the ring would cover is already used, so the other arrangement, or another place,
        // has to win.
        let blocked = [Rect {
            x: 0.0,
            y: 0.0,
            w: 900.0,
            h: 600.0,
        }];
        let chosen = choose_layout(
            None,
            None,
            &tree,
            [48.0, 300.0],
            344.0,
            "#ffffff",
            None,
            &blocked,
            400.0,
            None,
            &mut measure,
        )
        .expect("a reading");
        assert!(chosen.cost.covered <= 1.0, "{chosen:?}");
        assert!(chosen.place.is_some(), "it found no place at all");
    }

    /// A branch is held by its title and the links into it, not by a box drawn behind it: the title
    /// heads the nodes it names, at the edge the parent arrives on, and nothing surrounds them.
    #[test]
    fn a_branch_title_heads_the_nodes_it_holds() {
        let tree = parse_mindmap(
            "mindmap\n  root((Robot))\n    Sensors\n      Camera\n      Lidar\n    Actuators\n      Wheels\n",
        )
        .unwrap();
        let mut measure = |_: &str, size: f32, _: Option<f32>| (size, size);
        let board = layout_mindmap(
            MapKind::Tree(Dir::Right),
            &tree,
            [0.0, 300.0],
            600.0,
            "#e01b24",
            &mut measure,
        );
        let nodes: Vec<&Shape> = board
            .shapes
            .iter()
            .filter(|shape| shape.color == "#e01b24" && shape.kind == ShapeKind::Rect)
            .collect();
        assert_eq!(
            nodes.len(),
            6,
            "six nodes: root, two branches, three leaves"
        );
        // Two branches with children. Each is a column of children headed by its title, and the title
        // sits at the edge the parent arrives on: to the left of them, on the axis they stack on.
        let frame_of = |text: &str| -> Rect {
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
            shape.bounds()
        };
        for (title, held) in [
            ("Sensors", ["Camera", "Lidar"].as_slice()),
            ("Actuators", ["Wheels"].as_slice()),
        ] {
            let head = frame_of(title);
            for node in held {
                let node = frame_of(node);
                assert!(
                    head.x < node.x,
                    "{title} is not left of the nodes it names: {head:?} / {node:?}"
                );
                assert!(
                    head.y + head.h <= node.y,
                    "{title} does not head its column: {head:?} / {node:?}"
                );
            }
        }
        // Every edge is drawn as a curve, and a decomposition's arrive and leave sideways.
        let edges: Vec<&Shape> = board
            .shapes
            .iter()
            .filter(|shape| shape.kind == ShapeKind::Line)
            .collect();
        assert_eq!(edges.len(), 5, "one edge per parent-child pair");
        for edge in &edges {
            assert_eq!(edge.roundness, Some(2), "an edge is drawn curved");
            // The S is drawn through sampled points, so an edge that crosses columns carries several:
            // it is a curve of its own rather than a chord shared with its siblings.
            assert!(
                edge.points.len() >= 2,
                "a tree edge has a shape of its own: {:?}",
                edge.points
            );
            let at = edge.attach[0].expect("an edge leaves its parent").at;
            assert!(at[0].abs() > at[1].abs(), "it leaves sideways: {at:?}");
        }
    }

    #[test]
    fn a_ring_keeps_its_spokes_straight() {
        let tree = parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n    Wheels\n").unwrap();
        let mut measure = |_: &str, size: f32, _: Option<f32>| (size, size);
        let board = layout_mindmap(
            MapKind::Radial,
            &tree,
            [0.0, 0.0],
            600.0,
            "#e01b24",
            &mut measure,
        );
        let edges: Vec<&Shape> = board
            .shapes
            .iter()
            .filter(|shape| shape.kind == ShapeKind::Line)
            .collect();
        assert_eq!(edges.len(), 2);
        for edge in edges {
            assert_eq!(edge.roundness, Some(2));
            assert!(
                edge.points.is_empty(),
                "a spoke needs no bend: {:?}",
                edge.points
            );
        }
    }

    #[test]
    fn a_map_stands_clear_of_the_ones_before_it() {
        let tree = parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n    Actuators\n").unwrap();
        let mut measure = |_: &str, size: f32, _: Option<f32>| (size, size);
        let mut map = || {
            layout_mindmap(
                MapKind::Radial,
                &tree,
                [0.0, 0.0],
                600.0,
                "#ffffff",
                &mut measure,
            )
        };
        // Nothing in the way: the map keeps the place it asked for, and says where that is.
        let first = map();
        let box_ = board_box(&first).unwrap();
        let (placed, at) = free_place(first, &[], 1200.0, None);
        assert_eq!(board_box(&placed), Some(box_));
        assert_eq!(at, Some([box_.x, box_.y]));
        // Something already stands there: the map walks out of it, and says where it landed.
        let taken = [box_.grown(4.0)];
        let (placed, at) = free_place(map(), &taken, 1200.0, None);
        let moved = board_box(&placed).unwrap();
        assert!(!moved.intersects(box_.grown(4.0)), "{moved:?} on {box_:?}");
        assert_eq!(at, Some([moved.x, moved.y]));
        // It steps aside by a gap, and stays on the screen: a row down is the first place it looks.
        let apart_x = moved.x >= box_.x + box_.w + MAP_GAP || moved.x + moved.w + MAP_GAP <= box_.x;
        let apart_y = moved.y >= box_.y + box_.h + MAP_GAP || moved.y + moved.h + MAP_GAP <= box_.y;
        assert!(
            apart_x || apart_y,
            "{moved:?} is not a gap away from {box_:?}"
        );
        assert!(moved.x >= MAP_MARGIN, "{moved:?} was pushed off the screen");
        // The corner an answer already stands on is kept while it still fits, so a streaming map grows
        // in place instead of hopping.
        let (placed, at) = free_place(map(), &taken, 1200.0, Some([moved.x, moved.y]));
        assert_eq!(board_box(&placed), Some(moved));
        assert_eq!(at, Some([moved.x, moved.y]));
    }

    #[test]
    fn a_map_that_would_hide_under_the_panel_steps_aside() {
        let tree = parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n").unwrap();
        let mut measure = |_: &str, size: f32, _: Option<f32>| (size, size);
        let map = layout_mindmap(
            MapKind::Radial,
            &tree,
            [600.0, 300.0],
            600.0,
            "#ffffff",
            &mut measure,
        );
        let box_ = board_box(&map).unwrap();
        // Something stands where it asked to be, and the card begins before the map ends: it steps aside
        // to a free spot that is not under the card, rather than walking right into the panel.
        let limit = box_.x + 20.0;
        let taken = [Rect {
            x: box_.x,
            y: box_.y,
            w: 10.0,
            h: 10.0,
        }];
        let (placed, _) = free_place(map, &taken, limit, None);
        let moved = board_box(&placed).unwrap();
        assert!(
            !moved.intersects(taken[0]),
            "{moved:?} covers what stood there"
        );
        assert!(
            moved.x + moved.w <= limit,
            "{moved:?} still under the card at {limit}"
        );
    }

    #[test]
    fn a_board_with_no_room_keeps_the_place_it_asked_for() {
        let tree = parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n").unwrap();
        let mut measure = |_: &str, size: f32, _: Option<f32>| (size, size);
        let map = layout_mindmap(
            MapKind::Radial,
            &tree,
            [0.0, 0.0],
            600.0,
            "#ffffff",
            &mut measure,
        );
        let box_ = board_box(&map).unwrap();
        let everywhere = [Rect {
            x: box_.x - 100_000.0,
            y: box_.y - 100_000.0,
            w: 200_000.0,
            h: 200_000.0,
        }];
        let (placed, at) = free_place(map, &everywhere, 1200.0, None);
        assert_eq!(
            board_box(&placed),
            Some(box_),
            "a crowded board is not a lost board"
        );
        assert_eq!(at, None);
    }

    #[test]
    fn a_selection_request_carries_the_elements_it_holds() {
        let manifest = crate::patch::Manifest {
            entries: vec![
                crate::patch::Entry {
                    id: 1,
                    kind: "rect".into(),
                    label: "Camera".into(),
                },
                crate::patch::Entry {
                    id: 2,
                    kind: "rect".into(),
                    label: String::new(),
                },
            ],
            truncated: false,
        };
        let messages = vec![
            Message {
                role: Role::User,
                text: "rearrange".into(),
                streaming: false,
            },
            Message {
                role: Role::Assistant,
                text: String::new(),
                streaming: true,
            },
        ];
        let settings = AiSettings {
            endpoint: "https://example.com/chat".into(),
            model: "m".into(),
            key: "k".into(),
            timeout: std::time::Duration::from_secs(1),
        };
        let body = request_body(&settings, &messages, "rearrange", None, Some(&manifest));
        let system = body["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with(PATCH_PROMPT), "{system}");
        assert!(system.contains("1 | rect | Camera"), "{system}");
        assert!(system.contains("2 | rect | \n"), "{system}");
        // The diagram rules are not in this prompt: a patch does not draw a new map.
        assert!(!system.contains("You create Mermaid diagrams"), "{system}");
    }

    #[test]
    fn a_request_to_expand_a_selection_names_it() {
        // The system turn is the only place the model hears what was selected, and it stays the plain
        // rules when nothing was.
        assert_eq!(system_prompt(None, None), SYSTEM_PROMPT);
        assert_eq!(system_prompt(Some("   "), None), SYSTEM_PROMPT);
        let named = system_prompt(Some("Robot / Sensors"), None);
        assert!(named.starts_with(SYSTEM_PROMPT), "{named}");
        assert!(named.contains("Robot / Sensors"), "{named}");
    }

    #[test]
    fn a_map_takes_the_place_of_the_selection_it_expands() {
        // Two levels stay a ring, three become a decomposition, which is the rule the layout applies.
        let ring_tree =
            parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n    Actuators\n").unwrap();
        let tree = parse_mindmap("mindmap\n  root((Robot))\n    Sensors\n      Camera\n").unwrap();
        let mut measure = |_: &str, size: f32, _: Option<f32>| (size, size);
        let frame = Rect {
            x: 400.0,
            y: 300.0,
            w: 120.0,
            h: 80.0,
        };
        // A ring is centred on the selection it expands.
        let ring = layout_mindmap(
            MapKind::Radial,
            &ring_tree,
            [0.0, 0.0],
            600.0,
            "#ffffff",
            &mut measure,
        );
        let placed = place_at(ring, &ring_tree, MapKind::Radial, frame, 800.0);
        let box_ = board_box(&placed).unwrap();
        assert!(
            (box_.centre()[0] - frame.centre()[0]).abs() < 0.5,
            "{box_:?}"
        );
        assert!(
            (box_.centre()[1] - frame.centre()[1]).abs() < 0.5,
            "{box_:?}"
        );
        // A tree starts where the words stood: they are gone by the time it is drawn.
        let tree_map = layout_mindmap(
            MapKind::Tree(Dir::Right),
            &tree,
            [0.0, 0.0],
            600.0,
            "#ffffff",
            &mut measure,
        );
        let placed = place_at(tree_map, &tree, MapKind::Tree(Dir::Right), frame, 1200.0);
        let box_ = board_box(&placed).unwrap();
        assert!((box_.x - frame.x).abs() < 0.5, "{box_:?}");
        assert!(
            (box_.centre()[1] - frame.centre()[1]).abs() < 0.5,
            "{box_:?}"
        );
        // A tree too wide to run to the right of them grows leftward, ending where they stood, rather
        // than under the panel.
        let tree_map = layout_mindmap(
            MapKind::Tree(Dir::Right),
            &tree,
            [0.0, 0.0],
            600.0,
            "#ffffff",
            &mut measure,
        );
        let right_frame = Rect {
            x: 600.0,
            y: 300.0,
            w: 120.0,
            h: 80.0,
        };
        let placed = place_at(
            tree_map,
            &tree,
            MapKind::Tree(Dir::Right),
            right_frame,
            700.0,
        );
        let box_ = board_box(&placed).unwrap();
        assert!(
            (box_.x + box_.w - right_frame.x).abs() < 0.5,
            "the map runs under the panel: {box_:?}"
        );
    }
}
