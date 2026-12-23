//! deck: a paned front for Claude Code. The answer gets the big pane, each
//! tool call one line in the log beside it, and the status line keeps the
//! bottom row. When a stop hook sends an answer back, only the rewrite is
//! shown, with one line in the log saying so.

use crate::claude::{Claude, Event, BUS, WAKE};
use crate::{bridge, claude, session};
use crust::{seq, style, Crust, Cursor, Input, Pane, Popup};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

const USAGE: &str = "deck: a paned front for Claude Code

Usage:
  deck              start a new session in this directory
  deck <tag>        open the session with this bookmark tag
  deck --new <tag>  start a new session in this directory, under this tag
  deck <id>         open the session with this id

Keys:
";

/// The prompt fleet types into a session's window to hand it its messages.
const WAKE_PROMPT: &str = "Check fleet messages";

/// The prompt that draws a grey line: what is above it is done with.
const DONE: &str = "//";

/// Where a session's line is kept, so it is still there when deck opens
/// again: ~/.deck/done/<session id>, newer than the transcript.
fn done_file(id: &str) -> PathBuf {
    let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".deck/done").join(id)
}

fn done_turn(log_at: usize) -> Turn {
    Turn { prompt: DONE.into(), answer: Some(String::new()), said: None, failed: false, log_at, drawn: None, at: 0 }
}

/// The keys, for `deck --help` and the C-? popup.
const KEYS: &[(&str, &str)] = &[
    ("Enter", "send (while Claude works, it waits its turn, in purple)"),
    ("C-Enter", "send the purple prompts now; blue once Claude reads them"),
    ("S-Enter, C-J", "a new line in the prompt; so does \\ before Enter"),
    ("Esc", "stop the turn Claude is on"),
    ("Up, Down", "the row above or below, else earlier prompts that start as typed"),
    ("! command", "run it in a shell; Claude reads what it printed and answers"),
    ("/model", "pick the model in a popup; /model sonnet switches at once"),
    ("/effort", "pick how hard Claude thinks in a popup; /effort high sets it at once"),
    ("/login", "sign in to Claude again, in the browser; the session goes on"),
    ("//", "a grey line under the answers: this task is done"),
    ("C-A, C-E", "to the start or end of the prompt"),
    ("C-U, C-K", "delete to the start or end of the prompt"),
    ("C-Backspace", "delete a word"),
    ("C-G", "edit the prompt in $EDITOR"),
    ("PgUp, PgDn", "scroll the answers"),
    ("C-F", "find in the answers; C-F, Enter finds the next"),
    ("C-PgUp, C-PgDn", "scroll the tool log"),
    ("C-O, C-T", "the last turn's tool calls in full, and back"),
    ("C-Y", "copy the last answer, as drawn"),
    ("C-S-Y", "copy what the answer pane shows"),
    ("C-W, C-S-W", "answer pane a tenth wider, narrower"),
    ("C-B", "pick the answer pane's colour (prism)"),
    ("C-S-B", "the next look: plain, the bridge, the matrix (green in glass); it stays for the next start"),
    ("C-V", "what this session still waits for you to do or decide"),
    ("C-Space", "an empty answer pane to start afresh; PgUp still shows what was there"),
    ("C-L", "draw the screen again"),
    ("C-?", "this help"),
    ("C-D", "quit; a popup asks first while Claude or a command of its runs, and always under gluon"),
];

/// What the /model popup offers: the name shown, and the id it sends. A new
/// model goes in here; `/model <alias>` reaches it before that.
const MODELS: &[(&str, &str)] = &[
    ("Opus 5.5", "claude-opus-5-5"),
    ("Opus 5", "claude-opus-5"),
    ("Sonnet 5.5", "claude-sonnet-5-5"),
    ("Sonnet 5", "claude-sonnet-5"),
    ("Haiku 5.5", "claude-haiku-5-5"),
    ("Fable 5.2", "claude-fable-5-2"),
    ("Fable 5.1", "claude-fable-5-1"),
    ("default", "default"),
];

/// What the /effort popup offers, least first.
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

const VERSION: &str = env!("CARGO_PKG_VERSION");

const BLUE: u8 = 39;
/// The session's name, in the purple fleet and Claude Code's status line use.
const PURPLE: u8 = 13;
const CODE: u8 = 179;
const GREEN: u8 = 78;
const RED: u8 = 203;
const AMBER: u8 = 214;
const WAIT: u8 = 141;
/// fleet's state colours, so a session reads the same here as in its row.
const WORKING: u8 = AMBER;
const YOURS: u8 = 46;
const IDLE: u8 = 69;
const OFF: u8 = 60;
/// An open ETA: fleet shows it in the working colour; RED once it has passed.
const ETA: u8 = WORKING;
/// Background tasks in the bar.
const BG: u8 = 209;
/// C-D during a turn shows this first; a second C-D stops the turn and quits.

struct Tool {
    id: String,
    name: String,
    what: String,
    input: Value,
    /// None while it runs.
    failed: Option<bool>,
    output: String,
}

enum Line {
    Prompt(String),
    Tool(Tool),
    Note(String),
    Rewrite(String),
    /// A call to Anthropic failed and is tried again.
    Retry(String),
    /// Why Anthropic may be slow: no start after a minute, or a large read.
    Slow(String),
    /// The prompt went to Anthropic; the seconds from Enter until
    /// Anthropic took it, once it has.
    Ack(Option<f32>),
    Stopped,
    Ended,
}

struct Turn {
    prompt: String,
    answer: Option<String>,
    /// What Claude wrote back to a prompt it read inside the turn, before
    /// going on with its work.
    said: Option<String>,
    failed: bool,
    /// Where its lines start in the log.
    log_at: usize,
    /// The answer as drawn, and the width it was drawn for.
    drawn: Option<(usize, String)>,
    /// When the answer came, in seconds since 1970; 0 when not known.
    at: i64,
}

pub struct App {
    s: session::Session,
    claude: Claude,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    running: bool,
    /// Under gluon: its tab names, at the start of the top bar.
    tab_line: Option<String>,
    /// Under gluon: what was on screen when Ctrl+A came here, for Claude
    /// with the next prompt.
    seen: String,
    /// Under gluon: another tab is in front, so the end of a turn shows a
    /// box as when another window is.
    hidden: bool,
    /// Under gluon's Home tab: deck's rows, as (the row above the first,
    /// how many), and the columns left of it. None is the whole screen.
    area: Option<(u16, u16, u16)>,
    /// The terminal's size when the panes were laid out.
    size: (u16, u16),
    /// Under gluon: deck drew outside its area (a popup, the editor), so
    /// the rest of the screen wants drawing again.
    over: bool,
    /// Under gluon's Home tab: false while one of its boxes has the keys,
    /// so the cursor stays hidden.
    focus: bool,
    model: String,
    /// A model picked with /model, until Claude Code has answered the pick.
    picked: Option<String>,
    /// A prompt was read inside the running turn, and Claude has not
    /// written since.
    asked: bool,
    /// Where the last reply under a prompt starts in the turn's `said`,
    /// while that reply is the latest thing Claude did.
    said_cut: Option<usize>,
    /// Why the running turn fails, until it ends.
    why: Option<String>,
    /// The bar has said why Anthropic is slow on this turn's prompt.
    slow: bool,
    /// How hard Claude thinks: settings.json's effortLevel at start, then
    /// the last /effort sent. Claude Code does not say it in its stream.
    effort: String,
    version: String,
    context: u64,
    window: u64,
    limits: Option<(f64, f64, u64)>,
    turns: Vec<Turn>,
    /// How many turns were there at the last C-SPACE. They stay in the
    /// pane, above its first row; PgUp shows them.
    clear_at: usize,
    /// Where the log stood when the last turn ended.
    turn_end: usize,
    log: Vec<Line>,
    waiting: VecDeque<String>,
    /// Prompts sent mid-turn with C-Enter that Claude has not read yet.
    pushed: VecDeque<String>,
    /// Background tasks that run now, a few words on each.
    bg: Vec<String>,
    asks: VecDeque<(String, String, Value)>,
    busy: Option<Instant>,
    /// Since when Claude has been idle and running; None once paused.
    quiet: Option<Instant>,
    /// How long idle before Claude is paused: DECK_PARK seconds, else 60.
    park: Duration,
    /// When the glass dims: once fleet would call the session idle. None
    /// while Claude works, once dimmed, or with the dim off.
    dim_at: Option<Instant>,
    /// When fleet calls the quiet session idle; None once it is, or in a turn.
    idle_at: Option<Instant>,
    /// fleet's `idle_mins`, read once at the start.
    idle: Duration,
    /// When the step Claude is on began: a tool call, its end, or a note.
    step: Instant,
    /// Where the turn has got to, for the bar when no tool runs: "sending"
    /// until Claude Code sends the request, then "asking Anthropic",
    /// "thinking" or "writing". Red after a failed call, until the next stage.
    phase: String,
    trouble: bool,
    /// Where this turn's "sent to Anthropic" line is in the log.
    ack: Option<usize>,
    /// deck was built again since it started; the foot says so.
    old: bool,
    /// A restart waits for one empty look at the keys: the next wait is
    /// zero, and only a wait that brings nothing lets it go ahead.
    due: bool,
    /// Set when deck ends its loop to start again on the new binary.
    again: bool,
    /// A turn ended since the last wake; a restart may come now.
    turn_over: bool,
    /// The clock time of the session's open ETA, as fleet shows it; read
    /// at the start and at the end of each turn.
    eta: String,
    /// A thin line above the prompt.
    rule: Pane,
    /// The black row between the prompt and the status line.
    blank: Pane,
    ended: Option<String>,
    /// The fleet mailboxes deck watches, under gluon; else none.
    mail: Vec<PathBuf>,
    /// Under gluon, where quitting deck ends gluon too.
    hosted: bool,
    errors: String,
    status: String,
    input: Vec<char>,
    at: usize,
    history: Vec<String>,
    back: usize,
    /// What was typed before Up went back through the history.
    draft: String,
    detail: bool,
    /// The answer pane's share of the screen, in tenths (5 to 9).
    width: u16,
    /// A short note in the top bar until the next key, such as "copied".
    flash: Option<String>,
    /// The session's background in fleet, for the answer pane.
    colour: Option<String>,
    /// The last text C-F looked for.
    found: String,
    /// True while another window is in front, so the end of a turn shows
    /// a box (herald, through notify-send).
    away: bool,
    rows: u16,
    bar: Pane,
    answer: Pane,
    side: Option<Pane>,
    /// The column between the answer and the log, in the answer's colour.
    gap: Option<Pane>,
    line: Pane,
    foot: Pane,
    /// The bridge look (C-S-B), on deck's own screen while ~/.deck/bridge
    /// exists; under gluon, gluon draws its own.
    bridge: Option<bridge::Bridge>,
    /// The matrix look: the bridge in green through glass's tint, and the
    /// Matrix decode on. Under gluon, gluon sets it.
    pub matrix: bool,
    /// The sidebar's labels as written, so they are written again only
    /// when they change.
    labels: String,
    /// Under gluon's bridge look: the sidebar parts beside Claude that
    /// deck labels (bridge::info).
    side_parts: Option<Vec<bridge::Part>>,
    /// The widths of the note and the version in the top bar of the bridge
    /// look: the picture leaves them holes.
    spans: (u16, u16),
}

/// The deck program: start, the main loop, finish.
pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            print!("{USAGE}");
            return KEYS.iter().for_each(|(k, what)| println!("  {k:<16}  {what}"));
        }
        Some("-v" | "--version") => return println!("deck {VERSION}"),
        _ => {}
    }
    let opened = match (args.first().map(String::as_str), args.get(1)) {
        (Some("-n" | "--new"), Some(tag)) => session::new_tagged(tag).and_then(|s| open(s, None, None)),
        (arg, _) => start(arg, None, None),
    };
    let mut app = opened.unwrap_or_else(|e| quit(&e));
    // deck sits in the session's folder, so a terminal opened "here" (tile's
    // exec-here reads this process's folder) starts there too.
    let _ = std::env::set_current_dir(&app.s.cwd);
    while app.running {
        let wait = app.before_wait();
        let key = Input::getchr(Some(wait));
        app.after_wait(key);
    }
    // The session to open again: its tag while that still names it, else its id.
    let again = app.again.then(|| {
        let s = &app.s;
        s.tags.iter().find(|t| session::find(Some(t.as_str())).is_ok_and(|f| f.id == s.id)).cloned().unwrap_or(s.id.clone())
    });
    if again.is_some() {
        app.claude.end();
    }
    finish(app);
    if let Some(arg) = again {
        restart(&arg);
    }
}

/// Run the rebuilt deck in this process on the same session, as `deck
/// <tag>` by hand would. The pid stays, so the window and fleet keep it.
fn restart(arg: &str) -> ! {
    use std::os::unix::process::CommandExt;
    let err = match fs::read_link("/proc/self/exe") {
        Ok(p) => Command::new(p.to_string_lossy().trim_end_matches(" (deleted)")).arg(arg).exec(),
        Err(e) => e,
    };
    quit(&format!("deck could not restart: {err}. Run: deck {arg}"))
}

/// Open the session `arg` names (a tag or an id), or a new one in `dir`
/// (else in the current directory), start Claude Code in it and draw the
/// screen. With `mail`, a bookmark tag, deck asks Claude to read each
/// fleet message for that tag as it lands (gluon does this).
pub fn start(arg: Option<&str>, dir: Option<&str>, mail: Option<&str>) -> Result<App, String> {
    open(session::find(arg)?, dir, mail)
}

fn open(mut s: session::Session, dir: Option<&str>, mail: Option<&str>) -> Result<App, String> {
    if s.resume {
        if let Some(pid) = session::open_elsewhere(&s.id) {
            return Err(format!("That session is open in Claude Code already (pid {pid}). Close it there first."));
        }
    } else if let Some(d) = dir {
        s.cwd = d.to_string();
    }
    let mut last = if s.resume { session::last(&s.id) } else { session::Last::default() };
    // Under gluon (the only caller with `mail`), the folder holds only its sessions.
    if mail.is_some() {
        last = session::with_earlier(&s.id, &s.cwd, last);
    }
    let errors = format!("{}/deck-{}.err", std::env::var("XDG_RUNTIME_DIR").unwrap_or("/tmp".into()), std::process::id());
    let file = fs::File::create(&errors).map_err(|e| format!("{errors}: {e}"))?;
    // HL_RAW: the style hook leaves the HyperList drawing to deck, which
    // knows the pane's width.
    let mut env = vec![("CC_SESSION_ID", s.id.clone()), ("HL_RAW", "1".to_string())];
    if !s.tags.is_empty() {
        env.push(("CC_RESUME_TAGS", s.tags.join(" ")));
    }
    // fleet types its prompt into the window of a session without this,
    // where the keys would land in whatever pane of gluon has them.
    if mail.is_some() {
        env.push(("FLEET_SELF_WAKE", "1".to_string()));
    }
    let (tx, rx) = mpsc::channel();
    let claude = Claude::start(&s.id, s.resume, &s.cwd, &env, file, tx.clone())
        .map_err(|e| format!("Could not start Claude Code: {e}"))?;

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        Crust::disable_focus_reports();
        Crust::disable_modifier_keys();
        print!("{}", style::tint_seq(None));
        Crust::cleanup();
        default_hook(p);
    }));
    Crust::init();
    Crust::set_app_identity(&title(&s));
    Crust::enable_bracketed_paste();
    Crust::enable_ctrl_shift_keys();
    Crust::enable_focus_reports();

    let mut app = App::new(s, last, claude, tx, rx, errors);
    if let Some(tag) = mail {
        app.mail = watch_mail(tag);
        app.hosted = true;
        // A message that landed while deck was down is asked for at the
        // first wait, as one landing now would be.
        BUS.store(true, Ordering::SeqCst);
    } else if bridge_file().exists() {
        app.bridge = bridge::Bridge::new();
        app.matrix = app.bridge.is_some() && bridge::is_matrix(&bridge_file());
        if app.matrix {
            print!("{}", style::tint_seq(Some(bridge::MATRIX)));
        }
    }
    app.layout();
    // The key reader catches the wake-up signal only once it has started.
    // Start it, then take what came before, so nothing waits for a key.
    Input::peek_pending();
    WAKE.store(false, Ordering::SeqCst);
    app.drain();
    app.run_status();
    Ok(app)
}

/// The two mailboxes fleet's bus hook reads for `tag` (sessions write to
/// bus, the phone to relay), watched by a thread that sleeps in read()
/// until a file lands in one. Without ~/.fleet there is nothing to watch.
#[cfg(target_os = "linux")]
fn watch_mail(tag: &str) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let fleet = PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".fleet");
    if !fleet.is_dir() {
        return Vec::new();
    }
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return Vec::new();
    }
    let dirs: Vec<PathBuf> = ["bus", "relay"].iter().map(|r| fleet.join(r).join(tag)).collect();
    for d in &dirs {
        let _ = fs::create_dir_all(d);
        if let Ok(p) = std::ffi::CString::new(d.as_os_str().as_bytes()) {
            unsafe { libc::inotify_add_watch(fd, p.as_ptr(), libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO) };
        }
    }
    let watched = dirs.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) } > 0 {
            // Syncthing closes its hidden temp file before it renames it:
            // wake for the real file only.
            if watched.iter().any(|d| fs::read_dir(d).is_ok_and(|r| r.flatten().any(|e| !hidden(&e.path())))) {
                BUS.store(true, Ordering::SeqCst);
                claude::wake();
            }
        }
    });
    dirs
}

/// A dot file is no message. Syncthing writes each file first as
/// `.syncthing.<name>.tmp`; taking that one made Syncthing fetch the file
/// again, so a phone message came twice (11 Dec 2026).
fn hidden(p: &Path) -> bool {
    p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

#[cfg(not(target_os = "linux"))]
fn watch_mail(_: &str) -> Vec<PathBuf> {
    Vec::new()
}

/// The messages in the mailboxes of `addrs`, oldest first, taken as fleet's
/// bus hook takes them: deleted, and logged where fleet shows them. A phone
/// message with a ! line stays for the hook, which runs it only when it is
/// one of the session's open moves.
fn take_mail(fleet: &Path, addrs: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut log = String::new();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    for root in ["bus", "relay"] {
        for addr in addrs {
            let Ok(dir) = fs::read_dir(fleet.join(root).join(addr)) else { continue };
            let mut files: Vec<PathBuf> = dir.flatten().map(|e| e.path()).filter(|p| !hidden(p)).collect();
            files.sort();
            for f in files {
                let Ok(text) = fs::read_to_string(&f) else { continue };
                let text = text.trim();
                if root == "relay" && text.lines().any(|l| l.trim().starts_with('!')) {
                    continue;
                }
                if fs::remove_file(&f).is_err() || text.is_empty() {
                    continue;
                }
                let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
                log.push_str(&format!("{now}\t{addr}\t{line}\n"));
                out.push(text.to_string());
            }
        }
    }
    if !log.is_empty() {
        let _ = fs::OpenOptions::new().append(true).create(true).open(fleet.join("log")).and_then(|mut f| f.write_all(log.as_bytes()));
    }
    out
}

/// End Claude Code and give the terminal back.
pub fn finish(mut app: App) {
    app.claude.stop(app.busy.is_some());
    if let Some(b) = &mut app.bridge {
        b.hide();
    }
    if app.matrix && !app.hosted {
        print!("{}", style::tint_seq(None));
    }
    Crust::disable_focus_reports();
    Crust::disable_modifier_keys();
    Crust::disable_bracketed_paste();
    Crust::cleanup();
    let _ = fs::remove_file(&app.errors);
}

fn quit(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}

/// The session's tag, or the start of its id.
fn name(s: &session::Session) -> String {
    match s.tags.first() {
        Some(t) => format!("#{t}"),
        None => s.id[..8].to_string(),
    }
}

/// The window's title: "Deck #notes".
fn title(s: &session::Session) -> String {
    format!("Deck {}", name(s))
}

/// The local time, as "15:05".
fn clock() -> String {
    // SAFETY: localtime_r fills the tm it is given and keeps nothing.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    }
}

/// True once the binary this deck runs from was rebuilt, so the bottom
/// row can say so. One readlink per draw of that row.
fn rebuilt() -> bool {
    fs::read_link("/proc/self/exe").is_ok_and(|p| p.to_string_lossy().ends_with(" (deleted)"))
}

/// Under gluon: true once deck was built after the gluon that runs it, so
/// the deck inside gluon is older than the one on disk. The deck on PATH
/// is looked up once; then two stats per draw of the bottom row.
fn behind_deck() -> bool {
    static DECK: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    let deck = DECK.get_or_init(|| {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|d| d.join("deck")).find(|p| p.is_file())
    });
    deck.as_deref().is_some_and(|d| newer(d, Path::new("/proc/self/exe")))
}

/// True when `a` was written after `b`.
fn newer(a: &Path, b: &Path) -> bool {
    let time = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    time(a).zip(time(b)).is_some_and(|(a, b)| a > b)
}

impl App {
    /// One turn of the main loop is `before_wait`, a wait of at most the
    /// seconds it gives for a key, then `after_wait` with the key or None.
    /// While Claude works the bar shows the time, so it wakes once a
    /// second; otherwise it sleeps until a key, until Claude's output
    /// arrives (the reader then sends SIGWINCH, read as "RESIZE"), or
    /// once to pause an idle Claude. Hidden under gluon, the bar is not on
    /// screen, so Claude's output alone wakes it while it works.
    pub fn before_wait(&self) -> u64 {
        if self.due {
            return 0;
        }
        let wait = match (self.busy, self.quiet) {
            (Some(_), _) if self.hidden => 86400,
            (Some(_), _) => 1,
            (None, Some(t)) => self.park.saturating_sub(t.elapsed()).as_secs().max(1),
            (None, None) => 86400,
        };
        // Once more when the glass dims, and once when the bar turns idle.
        [self.dim_at, self.idle_at].into_iter().flatten()
            .fold(wait, |w, t| w.min(t.saturating_duration_since(Instant::now()).as_secs().max(1)))
    }

    pub fn after_wait(&mut self, key: Option<String>) {
        let (was_old, due) = (self.old, std::mem::take(&mut self.due));
        // Nothing came in the zero wait: no key or wake is queued, so the
        // restart loses nothing.
        if due && key.is_none() && self.free_to_restart() {
            self.again = true;
            self.running = false;
            return;
        }
        if let Some(k) = key.as_deref() {
            if k == "RESIZE" {
                if Crust::terminal_size() != self.size {
                    self.layout();
                }
            } else if k == "FOCUS_IN" || k == "FOCUS_OUT" {
                self.away = k == "FOCUS_OUT";
            } else if self.key(k) {
                self.running = false;
                return;
            }
        }
        // Cleared before the drain, so an event sent after it wakes again.
        WAKE.store(false, Ordering::SeqCst);
        let mut drew = key.is_some() | self.drain();
        // A minute and Anthropic has not started: say what may hold it up,
        // once a turn. The facts come from a thread: one read of the
        // transcript's end and one call to Anthropic's status page.
        if !self.slow && self.busy.is_some() && self.phase == "asking Anthropic" && self.step.elapsed() >= SLOW {
            self.slow = true;
            let (tx, id, secs) = (self.tx.clone(), self.s.id.clone(), self.step.elapsed().as_secs());
            std::thread::spawn(move || {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let _ = tx.send(Event::Slow(slow_text(secs, session::last_call(&id), anthropic_status(), now)));
                claude::wake();
            });
        }
        // A message landed: ask Claude to read it, as fleet's typed prompt
        // would, but whichever pane has the keys. While Claude works,
        // fleet's stop hook hands it over at the end of the turn, so only
        // a message still in the mailbox then is asked for.
        if self.busy.is_none()
            && self.ended.is_none()
            && BUS.swap(false, Ordering::SeqCst)
            && self.mail.iter().any(|d| fs::read_dir(d).is_ok_and(|mut f| f.next().is_some()))
        {
            self.send(WAKE_PROMPT.to_string());
            drew = true;
        }
        // Idle long enough: pause Claude. With a job of its own running it
        // stays awake, and is asked again after the same wait.
        if self.busy.is_none() && self.quiet.is_some_and(|t| t.elapsed() >= self.park) {
            self.quiet = (!self.claude.pause()).then(Instant::now);
        }
        // Idle as fleet counts it: glass dims this window until a key is
        // pressed in it, once per quiet spell.
        if self.busy.is_none() && self.dim_at.is_some_and(|t| Instant::now() >= t) {
            self.dim_at = None;
            print!("{}", style::dim_seq(true));
        }
        if self.busy.is_none() && self.idle_at.is_some_and(|t| Instant::now() >= t) {
            self.idle_at = None;
        }
        // A rebuild shows at the next wake, not after the turn. Once old,
        // deck stays old, so the check stops; under gluon it never runs.
        if !self.hosted && !self.old && rebuilt() {
            self.draw_foot();
            drew = true;
        }
        // Old: start again on the new binary, the moment it turns old or a
        // turn ends, when that loses nothing. A key or wake that came
        // meanwhile is handled first, and the check made again after it.
        let turn_over = std::mem::take(&mut self.turn_over);
        self.due = self.old && (due || !was_old || turn_over) && self.free_to_restart();
        let before = (self.bar.text().to_string(), self.labels.clone());
        self.draw_bar();
        // The cursor goes back only after something was written. An idle
        // wake that changed nothing writes nothing, so the terminal and the
        // X server stay asleep.
        if drew || (self.bar.text(), &self.labels) != (before.0.as_str(), &before.1) {
            self.place_cursor();
        }
    }

    pub fn running(&self) -> bool { self.running }

    /// Nothing is lost by a restart now: no turn, no command of Claude's,
    /// nothing typed or asked, and a session that can be opened again.
    /// Under gluon the binary is gluon's, so never. The /proc read comes
    /// last, so it runs only when all else holds.
    fn free_to_restart(&self) -> bool {
        !self.hosted
            && self.busy.is_none()
            && self.bg.is_empty()
            && self.input.is_empty()
            && self.asks.is_empty()
            && self.ended.is_none()
            && (self.s.resume || !self.turns.is_empty())
            && !self.claude.has_children()
    }

    /// Under gluon: the tab names to start the top bar with.
    pub fn set_tab_line(&mut self, tabs: Option<String>) {
        self.tab_line = tabs;
    }

    /// Draw everything again from nothing, after another tab had the
    /// screen; it also takes up a resize made meanwhile.
    pub fn repaint(&mut self) {
        self.layout();
    }

    /// Under gluon: true while another tab is in front.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
    }

    /// Under gluon's Home tab: draw in `rows` rows below row `top`, `left`
    /// columns in, as (top, rows, left), or on the whole screen with None.
    pub fn set_area(&mut self, area: Option<(u16, u16, u16)>) {
        self.area = area;
        self.layout();
    }

    /// Under gluon's bridge look: the sidebar parts beside Claude, which
    /// deck labels with the session, model, context, week and state; the
    /// status line and the state in the top bar go. None ends it.
    pub fn set_side(&mut self, parts: Option<Vec<bridge::Part>>) {
        if parts != self.side_parts {
            self.side_parts = parts;
            self.labels.clear();
        }
    }

    /// Under gluon's Home tab: the keys go to deck (true) or to one of
    /// Home's boxes; the bar shows the tab line set before. gluon calls it
    /// after set_side and set_area, so the line above the prompt is drawn
    /// here in its new colour, where the new layout put it.
    pub fn set_focus(&mut self, on: bool) {
        self.focus = on;
        let c = self.rule_colour();
        if self.rule.fg != c {
            self.rule.fg = c;
            self.rule.full_refresh();
        }
        self.draw_bar();
        self.place_cursor();
    }

    /// Light green above the prompt while deck has the keys under gluon,
    /// as gluon draws the frame of the box that has them; under the bridge
    /// look the light blue of its CLAUDE part (bridge::SKY, near 153).
    fn rule_colour(&self) -> u16 {
        match (self.focus && self.tab_line.is_some(), self.side_parts.is_some()) {
            (false, _) => 240,
            (true, false) => 156,
            (true, true) => 153,
        }
    }

    /// True once after deck drew outside its area.
    pub fn take_overdraw(&mut self) -> bool {
        std::mem::take(&mut self.over)
    }

    /// Under gluon: what the tab before had on screen. Claude gets it with
    /// the next prompt.
    pub fn attach(&mut self, what: &str, text: &str) {
        self.seen = format!("<on-screen app=\"{what}\">\n{text}\n</on-screen>\n");
    }

    /// A prompt from the app around deck (gluon's Ctrl+S), as if typed and
    /// sent with Enter: it waits in purple while Claude is busy. It goes in
    /// no history, and what is being typed stays.
    pub fn ask(&mut self, text: &str) {
        if self.ended.is_some() {
            return;
        }
        if self.busy.is_some() {
            self.waiting.push_back(text.to_string());
            self.fill_answer(true);
        } else {
            self.send(text.to_string());
        }
    }

    /// The session's id, so gluon can open it again next time.
    pub fn session_id(&self) -> &str {
        &self.s.id
    }

    fn new(s: session::Session, last: session::Last, claude: Claude, tx: Sender<Event>, rx: Receiver<Event>, errors: String) -> App {
        let colour = session::colour(&s.tags);
        let window = known_window(&last.model);
        let history = load_history(&s.cwd);
        let eta = session::eta(&s.id);
        let idle = session::idle_after();
        let mut app = App {
            s,
            claude,
            tx,
            rx,
            running: true,
            tab_line: None,
            seen: String::new(),
            hidden: false,
            area: None,
            size: (0, 0),
            over: false,
            focus: true,
            model: last.model,
            picked: None,
            asked: false,
            said_cut: None,
            why: None,
            slow: false,
            effort: settings_effort(),
            version: String::new(),
            context: last.context,
            window,
            limits: None,
            turns: Vec::new(),
            clear_at: 0,
            turn_end: 0,
            log: Vec::new(),
            waiting: VecDeque::new(),
            pushed: VecDeque::new(),
            bg: Vec::new(),
            asks: VecDeque::new(),
            busy: None,
            quiet: Some(Instant::now()),
            park: Duration::from_secs(std::env::var("DECK_PARK").ok().and_then(|v| v.parse().ok()).unwrap_or(60)),
            dim_at: None,
            idle_at: Some(Instant::now() + idle),
            idle,
            step: Instant::now(),
            phase: String::new(),
            ack: None,
            trouble: false,
            old: false,
            due: false,
            again: false,
            turn_over: false,
            eta,
            ended: None,
            mail: Vec::new(),
            hosted: false,
            errors,
            status: String::new(),
            input: Vec::new(),
            at: 0,
            back: history.len(),
            history,
            draft: String::new(),
            detail: false,
            flash: None,
            width: cache()["width"].as_u64().map_or(7, |w| w.clamp(5, 9) as u16),
            colour,
            found: String::new(),
            away: false,
            rows: 0,
            bar: Pane::new(1, 1, 1, 1, 255, 236),
            answer: Pane::new(1, 1, 1, 1, 231, 0),
            side: None,
            gap: None,
            line: Pane::new(1, 1, 1, 1, 231, 0),
            rule: Pane::new(1, 1, 1, 1, 240, 0),
            blank: Pane::new(1, 1, 1, 1, 240, 0),
            foot: Pane::new(1, 1, 1, 1, 252, 0),
            bridge: None,
            matrix: false,
            labels: String::new(),
            side_parts: None,
            spans: (0, 0),
        };
        for ((prompt, answer), at) in last.turns.into_iter().zip(last.times) {
            // A prompt with no answer had its turn cut short; a ! command needs none.
            let failed = answer.is_empty() && !prompt.starts_with("! ");
            app.turns.push(Turn { prompt: prompt.clone(), answer: Some(answer), said: None, failed, log_at: app.log.len(), drawn: None, at });
            app.log.push(Line::Prompt(prompt));
        }
        // The line drawn after the last answer is still the last thing here.
        let mark = done_file(&app.s.id);
        if mark.exists() && session::transcript(&app.s.id).is_none_or(|t| newer(&mark, &t)) {
            app.turns.push(done_turn(app.log.len()));
        }
        app
    }

    fn name(&self) -> String {
        name(&self.s)
    }

    // ------------------------------------------------------------------
    // Claude's side

    /// True when an event came, so something may have been drawn.
    fn drain(&mut self) -> bool {
        let (mut answer, mut log, mut status) = (false, false, false);
        let mut fresh = false;
        let mut got = false;
        while let Ok(e) = self.rx.try_recv() {
            got = true;
            match e {
                Event::Init { session, model, version } => {
                    self.s.id = session;
                    // The turn that changes the model still names the old one.
                    let model = self.picked.take().unwrap_or(model);
                    if self.window == 0 {
                        self.window = known_window(&model);
                    }
                    self.model = model;
                    self.version = version;
                    status = true;
                }
                Event::Tool { id, name, what, input } => {
                    self.said_cut = None;
                    self.step = Instant::now();
                    self.log.push(Line::Tool(Tool { id, name, what, input, failed: None, output: String::new() }));
                    log = true;
                    answer |= self.detail;
                }
                Event::Done { id, failed, output } => {
                    self.step = Instant::now();
                    // The tool's result goes back to the model next.
                    self.phase = "thinking".into();
                    if let Some(t) = self.log.iter_mut().rev().find_map(|l| match l {
                        Line::Tool(t) if t.id == id => Some(t),
                        _ => None,
                    }) {
                        t.failed = Some(failed);
                        t.output = output;
                    }
                    log = true;
                    answer |= self.detail;
                }
                // The first text after a prompt read inside the turn answers
                // that prompt, so it goes under it in the answer pane.
                Event::Note(t) if self.asked && self.turns.last().is_some_and(|t| t.answer.is_none()) => {
                    self.asked = false;
                    self.step = Instant::now();
                    if let Some(turn) = self.turns.last_mut() {
                        self.said_cut = Some(turn.said.as_ref().map_or(0, String::len));
                        turn.said = Some(match turn.said.take() {
                            Some(s) => format!("{s}\n\n{t}"),
                            None => t,
                        });
                    }
                    answer = true;
                }
                Event::Note(t) => {
                    self.said_cut = None;
                    self.step = Instant::now();
                    self.log.push(Line::Note(t));
                    log = true;
                }
                Event::Rewrite(t) => {
                    // The reply sent back was shown under a prompt: it goes to
                    // the log like any other answer a stop hook returned.
                    if let (Some(cut), Some(turn)) = (self.said_cut.take(), self.turns.last_mut()) {
                        if let Some(old) = unsay(&mut turn.said, cut) {
                            self.log.push(Line::Note(old));
                            answer = true;
                        }
                    }
                    self.log.push(Line::Rewrite(t));
                    log = true;
                }
                // A compaction sends its own request to Anthropic; the bar
                // says "compacting" until it ends.
                Event::Stage(s) if self.phase == "compacting" && (s == "asking Anthropic" || s == "compacting") => {}
                Event::Stage(s) => {
                    // The turn's first request gets a line in the log, which
                    // turns green once Anthropic takes it.
                    if self.ack.is_none() && s == "asking Anthropic" {
                        self.log.push(Line::Ack(None));
                        self.ack = Some(self.log.len() - 1);
                        log = true;
                    }
                    self.phase = s;
                    self.trouble = false;
                    self.step = Instant::now();
                    status = true;
                }
                Event::Began => {
                    let took = self.busy.map_or(0.0, |b| b.elapsed().as_secs_f32());
                    if let Some(Line::Ack(t @ None)) = self.ack.and_then(|i| self.log.get_mut(i)) {
                        *t = Some(took);
                        log = true;
                    }
                }
                // The fullest account wins: Claude Code's own words beat ours.
                Event::Why(t) => {
                    if self.why.is_none() || t != claude::REFUSED {
                        self.why = Some(t);
                    }
                }
                Event::Compacted(pre, post, secs) => {
                    self.log.push(Line::Slow(format!("compacted {}k tokens to {}k in {}:{:02}", pre / 1000, post / 1000, secs / 60, secs % 60)));
                    self.phase = "asking Anthropic".into();
                    self.step = Instant::now();
                    log = true;
                    status = true;
                }
                Event::Slow(t) => {
                    self.log.push(Line::Slow(t));
                    log = true;
                }
                Event::Reread(n) => {
                    // The transcript does not have this call yet, so its last
                    // one is from before the break. A new session has none,
                    // and there an empty cache is no news.
                    if let Some((_, at)) = session::last_call(&self.s.id) {
                        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                        self.log.push(Line::Slow(reread_text(n, at, now)));
                        log = true;
                    }
                }
                Event::Retry(t) => {
                    self.phase = "retrying".into();
                    self.trouble = true;
                    self.step = Instant::now();
                    self.log.push(Line::Retry(t));
                    log = true;
                    status = true;
                }
                Event::Stopped => {
                    self.log.push(Line::Stopped);
                    log = true;
                }
                // Only a prompt sent with C-Enter; the rest started a turn when sent.
                // Claude Code hands over several waiting prompts as one message.
                Event::Taken(text) if taken(&self.pushed, &text) > 0 => {
                    let n = taken(&self.pushed, &text);
                    let text = self.pushed.drain(..n).map(|p| shown(&p)).collect::<Vec<_>>().join("\n");
                    match self.turns.last_mut() {
                        // Read inside the running turn, whose answer covers both.
                        Some(t) if t.answer.is_none() => {
                            t.prompt = format!("{}\n{text}", t.prompt);
                            self.log.push(Line::Prompt(text));
                            self.asked = true;
                        }
                        // The turn had ended, so the prompt runs as the next one.
                        _ => self.start(text),
                    }
                    answer = true;
                    log = true;
                    status = true;
                }
                // A background task ended: one grey line where a prompt would be.
                Event::TaskEnd(line) => {
                    if task_ended(&mut self.turns, &line) {
                        self.start(line);
                    } else {
                        self.log.push(Line::Prompt(line));
                        answer = true;
                    }
                    log = true;
                }
                Event::Taken(_) => {}
                // Another session's message joins the prompt of the turn it came in.
                Event::Mail(text) => {
                    if let Some(t) = self.turns.last_mut().filter(|t| t.answer.is_none()) {
                        t.prompt = format!("{}\n{text}", t.prompt);
                    }
                    self.log.push(Line::Prompt(text));
                    answer = true;
                    log = true;
                }
                Event::Context(n) => self.context = n,
                Event::Limits { hours, week, week_reset } => self.limits = Some((hours, week, week_reset)),
                Event::Ask { id, tool, input } => {
                    if tool == "ExitPlanMode" {
                        self.claude.answer(&id, &input, false, "deck cannot show this dialog. Ask in plain text instead.");
                    } else {
                        let what = match tool.as_str() {
                            "AskUserQuestion" => input["questions"][0]["question"].as_str().unwrap_or("").to_string(),
                            _ => format!("Allow {tool}: {}?", claude::what(&tool, &input)),
                        };
                        self.notify(&what);
                        self.asks.push_back((id, tool, input));
                    }
                }
                Event::Bg(tasks) => {
                    self.bg = tasks;
                    status = true;
                }
                Event::Answer { text, failed, window } => {
                    let text = or_why(text, failed, self.why.take());
                    if window > 0 && window != self.window {
                        self.window = window;
                        remember_window(&self.model, window);
                    }
                    // The final text came as a note too; the answer pane has it.
                    if let Some(Line::Note(n)) = self.log.last() {
                        if n.trim() == text.trim() {
                            self.log.pop();
                        }
                    }
                    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                    self.notify(if failed && first.is_empty() { "stopped" } else { first });
                    // A script to run goes to the clipboard, ready to paste.
                    if let Some(cmd) = script_to_run(&text) {
                        crust::clipboard_copy(cmd, "clipboard");
                        self.flash = Some(format!("on the clipboard: {cmd}"));
                    }
                    self.asked = false;
                    self.said_cut = None;
                    fresh = end_turn(&mut self.turns, text, failed, self.turn_end);
                    self.turn_end = self.log.len();
                    answer = true;
                    log = true;
                    status = true;
                    // fleet's stop hook has kept or cleared the ETA by now.
                    self.eta = session::eta(&self.s.id);
                    // Prompts sent with C-Enter run next; the purple ones wait for them.
                    if let Some(text) = unechoed(&mut self.pushed) {
                        self.start(text);
                    } else if self.pushed.is_empty() {
                        self.busy = None;
                        self.turn_over = true;
                        self.quiet = Some(Instant::now());
                        if let Some(next) = self.waiting.pop_front() {
                            self.send(next);
                        }
                    }
                    // The glass dims once fleet would call the session idle, not
                    // when it turns YOURS: a session that waits for you stays
                    // bright. Under gluon one glass shows every tab, so it stays
                    // as it is. fleet's D and Ctrl-D keys switch it off in ~/.fleetrc.
                    self.idle_at = self.busy.is_none().then(|| Instant::now() + self.idle);
                    self.dim_at = if self.busy.is_none() && !self.hosted {
                        session::dim_after(self.s.tags.first().map(String::as_str)).map(|d| Instant::now() + d)
                    } else {
                        None
                    };
                }
                Event::Status(s) => {
                    self.status = s;
                    self.draw_foot();
                }
                Event::Gone => {
                    let text = fs::read_to_string(&self.errors).unwrap_or_default();
                    let tail: Vec<&str> = text.lines().rev().take(15).collect();
                    self.ended = Some(tail.into_iter().rev().collect::<Vec<_>>().join("\n"));
                    self.busy = None;
                    self.quiet = None;
                    self.asks.clear();
                    self.pushed.clear();
                    self.log.push(Line::Ended);
                    answer = true;
                    log = true;
                }
            }
        }
        if answer {
            self.fill_answer(false);
        }
        if log {
            self.fill_side();
        }
        if status {
            self.run_status();
        }
        if answer || log {
            self.draw_line();
        }
        if fresh {
            self.decode();
        }
        if self.asks.front().is_some_and(|a| a.1 == "AskUserQuestion") {
            self.ask_questions();
        }
        got
    }

    /// A box at the top right (herald), only while another window is in
    /// front. One notify-send per end of turn or question, never more.
    fn notify(&self, what: &str) {
        if !self.away && !self.hidden {
            return;
        }
        let what: String = what.chars().take(120).collect();
        let title = title(&self.s);
        std::thread::spawn(move || {
            let _ = Command::new("notify-send").args(["-a", "deck", &title, &what]).status();
        });
    }

    /// Claude's multiple-choice questions, one menu each. Esc on a menu
    /// answers none of them, and Claude is told so.
    fn ask_questions(&mut self) {
        let Some((id, _, mut input)) = self.asks.front().cloned() else { return };
        self.draw_line();
        let mut answers = serde_json::Map::new();
        for q in input["questions"].as_array().cloned().unwrap_or_default() {
            match self.ask_one(&q) {
                Some(a) => {
                    answers.insert(q["question"].as_str().unwrap_or("").to_string(), json!(a));
                }
                None => {
                    self.claude.answer(&id, &input, false, "The user closed the question without an answer.");
                    self.asks.pop_front();
                    return self.layout();
                }
            }
        }
        input["answers"] = Value::Object(answers);
        self.claude.answer(&id, &input, true, "");
        self.asks.pop_front();
        self.layout();
    }

    /// One question as a menu: its options, then "Type an answer". With
    /// several allowed, Enter ticks an option and "Done" sends the ticked.
    fn ask_one(&mut self, q: &Value) -> Option<String> {
        self.cover();
        let multi = q["multiSelect"].as_bool() == Some(true);
        let options: Vec<(String, String)> = q["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| (o["label"].as_str().unwrap_or("").to_string(), o["description"].as_str().unwrap_or("").to_string()))
            .collect();
        let (cols, rows) = Crust::terminal_size();
        let w = (cols as usize).saturating_sub(8).min(90);
        let head = word_wrap(q["question"].as_str().unwrap_or(""), w.saturating_sub(2));
        let first = head.len() + 1;
        let mut ticked = vec![false; options.len()];
        let mut at = first;
        loop {
            let mut items: Vec<String> = head.iter().map(|l| format!(" {}", style::bold(l))).collect();
            items.push(String::new());
            for (i, (label, about)) in options.iter().enumerate() {
                let tick = match (multi, ticked[i]) {
                    (false, _) => "",
                    (true, true) => "[x] ",
                    (true, false) => "[ ] ",
                };
                items.push(format!(" {tick}{}  {}", style::fg(label, GREEN), style::dim(about)));
            }
            items.push(style::dim(" Type an answer"));
            if multi {
                items.push(" Done".into());
            }
            let h = (items.len() as u16).min(rows.saturating_sub(4));
            let mut pop = Popup::centered(w as u16 + 2, h, 231, 236);
            pop.pane.index = at;
            at = pop.modal(&items.join("\n"))?;
            let n = at.checked_sub(first);
            match n {
                Some(i) if i < options.len() && !multi => return Some(options[i].0.clone()),
                Some(i) if i < options.len() => ticked[i] = !ticked[i],
                Some(i) if i == options.len() => {
                    self.line.set_text("");
                    self.line.refresh();
                    let typed = self.line.ask_or_cancel("Your answer: ", "");
                    self.line.prompt.clear();
                    match typed.map(|t| t.trim().to_string()) {
                        Some(t) if !t.is_empty() => return Some(t),
                        _ => self.draw_line(),
                    }
                }
                Some(_) => {
                    let chosen: Vec<&str> = options.iter().zip(&ticked).filter(|(_, &t)| t).map(|(o, _)| o.0.as_str()).collect();
                    if !chosen.is_empty() {
                        return Some(chosen.join(", "));
                    }
                }
                // The question's own rows: back to the first option.
                None => at = first,
            }
        }
    }

    fn send(&mut self, text: String) {
        if let Some(cmd) = text.strip_prefix('!') {
            return self.shell(cmd.trim());
        }
        if text == "/login" {
            return self.login();
        }
        if text == DONE {
            return self.done();
        }
        if let Some(level) = text.strip_prefix("/effort ").map(str::trim).filter(|l| EFFORTS.contains(l)) {
            self.effort = level.to_string();
        }
        // The bottom row shows a picked model at once. Claude Code names
        // the model only at the start of a turn, and an alias ("sonnet")
        // waits for that.
        if let Some(id) = picked_model(&text) {
            self.model = id.to_string();
            self.window = known_window(id);
            self.picked = Some(id.to_string());
            self.run_status();
        }
        let seen = std::mem::take(&mut self.seen);
        // fleet's wake: the messages go in the prompt itself. A model can
        // skip what the bus hook adds beside a prompt (Kimi did, three
        // times on 2026-11-05), and a compaction drops it.
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
        let addrs: Vec<&str> = std::iter::once(self.s.id.as_str()).chain(self.s.tags.iter().map(String::as_str)).collect();
        let mail = if text == WAKE_PROMPT { take_mail(&home.join(".fleet"), &addrs) } else { Vec::new() };
        if mail.is_empty() {
            self.claude.say(&format!("{seen}{text}"));
            return self.start(text);
        }
        let list = mail.iter().map(|m| format!("- {m}")).collect::<Vec<_>>().join("\n");
        self.claude.say(&format!("{seen}{} (from other local sessions or the fleet TUI):\n{list}", claude::MAIL));
        self.start(list);
    }

    /// C-Enter: the purple prompts go to Claude now. It reads them at its
    /// next tool call, or runs them as the next turn.
    fn push(&mut self) {
        self.enter();
        if self.busy.is_none() {
            return;
        }
        if self.waiting.is_empty() {
            return;
        }
        while let Some(text) = self.waiting.pop_front() {
            // A ! command runs now, and its output goes to Claude in blue.
            if let Some(cmd) = text.strip_prefix('!') {
                self.shell(cmd.trim());
                continue;
            }
            self.claude.say(&text);
            self.pushed.push_back(text);
        }
        // Blue now: Claude has them.
        self.fill_answer(true);
    }

    /// A new turn on screen, for a prompt Claude has.
    fn start(&mut self, text: String) {
        // A turn with no prompt answers a ! command, whose turn shows it.
        if !text.is_empty() {
            self.log.push(Line::Prompt(text.clone()));
        }
        self.turns.push(Turn { prompt: text, answer: None, said: None, failed: false, log_at: self.log.len(), drawn: None, at: 0 });
        self.busy = Some(Instant::now());
        self.dim_at = None;
        self.idle_at = None;
        if !self.hosted {
            print!("{}", style::dim_seq(false));
        }
        self.step = Instant::now();
        // Until Claude Code sends the request, deck alone has the prompt.
        self.phase = "sending".into();
        self.trouble = false;
        self.ack = None;
        self.slow = false;
        self.detail = false;
        self.fill_answer(true);
        self.fill_side();
    }

    /// The status line: the command in Claude Code's settings, fed what
    /// Claude Code would feed it. It runs after a turn, never on a timer.
    fn run_status(&self) {
        // The bridge look shows the session, model, context and limit in
        // its sidebar instead.
        if self.bridge.is_some() || self.side_parts.is_some() {
            return;
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let settings: Value = fs::read_to_string(format!("{home}/.claude/settings.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null);
        let mut input = json!({
            "session_id": self.s.id,
            "cwd": self.s.cwd,
            "version": self.version,
            "model": {"id": self.model, "display_name": model_name(&self.model)},
            "effort": {"level": self.effort},
            "workspace": {"current_dir": self.s.cwd, "project_dir": self.s.cwd},
            "context_window": {"context_window_size": self.window, "current_usage": {"input_tokens": self.context}},
        });
        if let Some((hours, week, reset)) = self.limits {
            input["rate_limits"] = json!({
                "five_hour": {"used_percentage": hours.round()},
                "seven_day": {"used_percentage": week.round(), "resets_at": reset},
            });
        }
        let tx = self.tx.clone();
        let Some(cmd) = settings["statusLine"]["command"].as_str().map(str::to_string) else {
            let pct = (self.window > 0).then(|| format!(" · {}%", self.context * 100 / self.window));
            let _ = tx.send(Event::Status(format!("{}{}", model_name(&self.model), pct.unwrap_or_default())));
            return claude::wake();
        };
        let id = self.s.id.clone();
        std::thread::spawn(move || {
            let child = Command::new("sh")
                .args(["-c", &cmd])
                .env("CC_SESSION_ID", id)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let Ok(mut child) = child else { return };
            if let Some(mut i) = child.stdin.take() {
                let _ = i.write_all(input.to_string().as_bytes());
            }
            if let Ok(out) = child.wait_with_output() {
                let text = String::from_utf8_lossy(&out.stdout);
                let _ = tx.send(Event::Status(text.lines().next().unwrap_or("").to_string()));
                claude::wake();
            }
        });
    }

    // ------------------------------------------------------------------
    // Keys

    /// True when the user quits.
    fn key(&mut self, k: &str) -> bool {
        self.flash = None;
        // Quitting stops a Claude at work, and under gluon ends gluon too,
        // so a popup asks first.
        // Asked only on C-D: has_children reads /proc.
        if k == "C-D" {
            let working = self.busy.is_some() || !self.bg.is_empty() || self.claude.has_children();
            if working || self.hosted {
                return self.sure_to_quit(working);
            }
        }
        if let Some((id, _, input)) = self.asks.front().cloned() {
            match k {
                "y" | "Y" | "n" | "N" | "ESC" => {
                    let allow = k.eq_ignore_ascii_case("y");
                    self.claude.answer(&id, &input, allow, "The user said no.");
                    self.asks.pop_front();
                    self.draw_line();
                }
                "C-D" => return true,
                _ => {}
            }
            return false;
        }
        match k {
            "ENTER" => self.enter(),
            "C-ENTER" => self.push(),
            "ESC" | "C-C" if self.busy.is_some() => self.claude.interrupt(),
            "C-C" => self.set_input(""),
            "C-D" => return true,
            "PgUP" => self.answer.pageup(),
            "PgDOWN" => self.answer.pagedown(),
            "C-HOME" => self.answer.top(),
            "C-END" => self.answer.bottom(),
            "C-PgUP" => self.side.iter_mut().for_each(Pane::pageup),
            "C-PgDOWN" => self.side.iter_mut().for_each(Pane::pagedown),
            "C-O" | "C-T" => {
                self.detail = !self.detail;
                self.fill_answer(true);
            }
            "C-L" => {
                // Drawn again from the start, so a /hl switch shows too.
                for t in &mut self.turns {
                    t.drawn = None;
                }
                self.layout();
            }
            "C-SPACE" => {
                self.clear_at = self.turns.len();
                self.fill_answer(true);
            }
            "C-G" => self.edit_input(),
            "C-Y" => self.copy_answer(),
            "C-S-Y" => self.copy_view(),
            "C-B" => self.pick_colour(),
            "C-S-B" if !self.hosted => self.cycle_look(),
            "C-?" => self.show_help(),
            "C-V" => self.show_open(),
            "C-J" | "S-ENTER" => {
                self.input.insert(self.at, '\n');
                self.at += 1;
            }
            "C-F" => self.find(),
            "UP" | "DOWN" => self.up_down(k == "UP"),
            "LEFT" => self.at = self.at.saturating_sub(1),
            "RIGHT" => self.at = (self.at + 1).min(self.input.len()),
            "HOME" | "C-A" => self.at = 0,
            "END" | "C-E" => self.at = self.input.len(),
            "BACK" if self.at > 0 => {
                self.at -= 1;
                self.input.remove(self.at);
            }
            "DEL" if self.at < self.input.len() => {
                self.input.remove(self.at);
            }
            "C-U" => {
                self.input.drain(..self.at);
                self.at = 0;
            }
            "C-K" => self.input.truncate(self.at),
            "C-W" => self.widen(1),
            "C-S-W" => self.widen(-1),
            "WBACK" => {
                let mut i = self.at;
                while i > 0 && self.input[i - 1] == ' ' {
                    i -= 1;
                }
                while i > 0 && self.input[i - 1] != ' ' {
                    i -= 1;
                }
                self.input.drain(i..self.at);
                self.at = i;
            }
            _ => {
                let text = match k.strip_prefix("PASTE\0") {
                    Some(p) => p.replace("\r\n", "\n").replace('\r', "\n"),
                    None if k.chars().count() == 1 => k.to_string(),
                    None => return false,
                };
                for c in text.chars() {
                    self.input.insert(self.at, c);
                    self.at += 1;
                }
            }
        }
        self.draw_line();
        false
    }

    /// The answer pane a tenth of the screen wider (or narrower), from half
    /// to nine tenths and round again, as w and W do in kastrup.
    fn widen(&mut self, step: i16) {
        self.width = (self.width as i16 - 5 + step).rem_euclid(5) as u16 + 5;
        let mut v = cache();
        v["width"] = json!(self.width);
        save_cache(&v);
        self.layout();
    }

    /// The last answer as drawn, HyperList and all, as plain text.
    fn copy_answer(&mut self) {
        let width = (self.answer.w as usize).saturating_sub(2);
        let last = self.turns.iter_mut().rev().find(|t| t.answer.as_deref().is_some_and(|a| !a.trim().is_empty()));
        let Some(t) = last else {
            self.flash = Some("no answer to copy".into());
            return;
        };
        let text = crust::strip_ansi(&drawn(t, width));
        let text = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
        self.copy(&text, "the answer");
    }

    /// What the answer pane shows, scrolled or not, as plain text.
    fn copy_view(&mut self) {
        let rows: Vec<String> = self.answer.visual_lines().iter()
            .skip(self.answer.ix)
            .take(self.answer.h as usize)
            .map(|l| crust::strip_ansi(l).trim_end().to_string())
            .collect();
        let text = rows.join("\n").trim_matches('\n').to_string();
        self.copy(&text, "the view");
    }

    /// Look for text in the answers: the next row that has it comes to the
    /// top of the pane. C-F then Enter looks again from there.
    fn find(&mut self) {
        self.line.set_text("");
        self.line.refresh();
        let asked = self.line.ask_or_cancel("Find: ", &self.found);
        self.line.prompt.clear();
        let Some(what) = asked.map(|w| w.trim().to_string()).filter(|w| !w.is_empty()) else {
            return;
        };
        let again = what == self.found;
        self.found = what.clone();
        let want = what.to_lowercase();
        let hits: Vec<usize> = self.answer.visual_lines().iter().enumerate()
            .filter(|(_, l)| crust::strip_ansi(l).to_lowercase().contains(&want))
            .map(|(i, _)| i)
            .collect();
        let from = self.answer.ix + usize::from(again);
        let Some(&row) = hits.iter().find(|&&i| i >= from).or(hits.first()) else {
            self.flash = Some(format!("no \"{what}\" in the answers"));
            return;
        };
        self.answer.ix = row;
        self.answer.refresh();
        let n = hits.iter().position(|&i| i == row).unwrap_or(0) + 1;
        self.flash = Some(format!("\"{what}\" {n} of {}", hits.len()));
    }

    /// Text to the clipboard. OSC 52 hands it to the terminal, so no
    /// program is started; glass takes about 12 KB of text that way.
    fn copy(&mut self, text: &str, what: &str) {
        if text.len().div_ceil(3) * 4 > 16_000 {
            self.flash = Some(format!("{what} is too long for the clipboard"));
            return;
        }
        crust::clipboard_copy(text, "clipboard");
        self.flash = Some(format!("copied {what}, {} lines", text.lines().count()));
    }

    /// The answer pane's colour, picked in prism and kept in ~/.fleetrc,
    /// where fleet's b keeps it too.
    fn pick_colour(&mut self) {
        let out = self.errors.replace(".err", ".prism");
        let mut cmd = Command::new("prism");
        cmd.args(["--pick", "--hex", &format!("--out={out}")]);
        if let Some(c) = &self.colour {
            cmd.arg(format!("#{c}"));
        }
        self.hand_over(&mut cmd);
        // prism writes "fg=#RRGGBB"; --pick fills the fg slot.
        let hex = fs::read_to_string(&out)
            .ok()
            .and_then(|s| s.lines().find_map(|l| l.strip_prefix("fg=")).map(|h| h.trim().trim_start_matches('#').to_lowercase()))
            .filter(|h| h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()));
        let _ = fs::remove_file(&out);
        self.flash = Some(match &hex {
            Some(h) if session::set_colour(&self.s.tags, h) => format!("colour #{h}"),
            Some(h) => format!("colour #{h} until deck quits: the session has no tag"),
            None => "no colour picked".into(),
        });
        if hex.is_some() {
            self.colour = hex;
        }
        self.layout();
    }

    /// A popup before quitting: y quits, any other key stays.
    fn sure_to_quit(&mut self, working: bool) -> bool {
        let what = if self.hosted { "quit gluon" } else { "quit" };
        let q = if working && self.busy.is_none() && !self.bg.is_empty() {
            format!("Still running: {}. Stop it and {what}?", bg_text(&self.bg))
        } else if working {
            format!("Claude is still at work. Stop it and {what}?")
        } else {
            "Quit gluon?".to_string()
        };
        let hint = "y quits, any other key stays";
        let w = crust::display_width(&q).max(hint.len()) as u16 + 2;
        self.cover();
        let mut pop = Popup::centered(w, 2, 231, 236);
        // No cursor while a popup is up; layout() puts it back after.
        print!("{}", seq::HIDE);
        pop.show(&format!(" {}\n {}", style::bold(&q), style::dim(hint)));
        let yes = matches!(Input::getchr(None).as_deref(), Some("y" | "Y"));
        self.layout();
        yes
    }

    /// The models /model offers, with the bar on the one in use. Esc picks none.
    fn pick_model(&mut self) -> Option<String> {
        let now = model_row(&self.model);
        let rows: Vec<(&str, &str)> = MODELS
            .iter()
            .enumerate()
            .map(|(i, (name, _))| (*name, if Some(i) == now { "in use" } else if *name == "default" { "the one in settings.json" } else { "" }))
            .collect();
        self.pick("Switch to", &rows, now).map(|i| MODELS[i].1.to_string())
    }

    /// The effort levels /effort offers, with the bar on the one in use.
    fn pick_effort(&mut self) -> Option<String> {
        let now = EFFORTS.iter().position(|e| *e == self.effort);
        let rows: Vec<(&str, &str)> = EFFORTS.iter().enumerate().map(|(i, e)| (*e, if Some(i) == now { "in use" } else { "" })).collect();
        self.pick("Think", &rows, now).map(|i| EFFORTS[i].to_string())
    }

    /// A popup of names with a note beside each; the bar starts on `now`.
    /// Gives the row picked, or None on Esc.
    fn pick(&mut self, title: &str, rows: &[(&str, &str)], now: Option<usize>) -> Option<usize> {
        self.cover();
        let mut items = vec![format!(" {}", style::bold(title)), String::new()];
        let wide = rows.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
        for (name, note) in rows {
            items.push(format!(" {}  {}", style::fg(&format!("{name:<wide$}"), GREEN), style::dim(note)));
        }
        let w = items.iter().map(|i| crust::display_width(i)).max().unwrap_or(0) as u16 + 2;
        let mut pop = Popup::centered(w, items.len() as u16, 231, 236);
        pop.pane.index = 2 + now.unwrap_or(0);
        // No cursor while a popup is up; layout() puts it back after.
        print!("{}", seq::HIDE);
        let at = pop.modal(&items.join("\n"));
        self.layout();
        at?.checked_sub(2).filter(|i| *i < rows.len())
    }

    /// The keys in a popup, as in the other Fe2O3 programs. Esc, q or Enter
    /// closes it.
    fn show_help(&mut self) {
        let mut t = format!(" {}\n", style::bold(&format!("deck v{VERSION}")));
        for (k, what) in KEYS {
            t += &format!("{}{what}\n", style::fg(&format!("  {k:<16}"), GREEN));
        }
        self.show_text(t.trim_end());
    }

    /// This session's open items, as fleet lists them: one run of
    /// `fleet --moves` per key press, nothing while the popup is shut.
    fn show_open(&mut self) {
        let out = Command::new("fleet").arg("--moves").stdin(Stdio::null()).output();
        let rows = match out {
            Ok(o) => String::from_utf8_lossy(&o.stdout).to_string(),
            Err(e) => return self.show_text(&format!(" fleet: {e}")),
        };
        // fleet names a session by its tag, else by its folder.
        let folder = self.s.cwd.rsplit('/').next().unwrap_or("").to_string();
        let name = self.s.tags.first().cloned().unwrap_or(folder);
        let (cols, _) = Crust::terminal_size();
        let mut t = format!(" {}\n", style::bold(&format!("Open in {name}")));
        let mine = open_rows(&rows, &name, (cols as usize).saturating_sub(12));
        if mine.is_empty() {
            t += "  nothing open\n";
        }
        for r in mine {
            t += &format!("  {r}\n");
        }
        self.show_text(t.trim_end());
    }

    /// A popup that shows `t` until a key closes it.
    fn show_text(&mut self, t: &str) {
        let (cols, rows) = Crust::terminal_size();
        let w = t.lines().map(crust::display_width).max().unwrap_or(0) as u16 + 4;
        let h = t.lines().count() as u16;
        self.cover();
        let mut pop = Popup::centered(w.min(cols.saturating_sub(4)), h.min(rows.saturating_sub(4)), 231, 236);
        print!("{}", seq::HIDE);
        pop.view(t);
        self.layout();
    }

    /// The prompt in $EDITOR (scribe if unset), as C-G does in Claude Code.
    /// The editor has the terminal until it quits; what it saved comes back.
    fn edit_input(&mut self) {
        let path = self.errors.replace(".err", ".md");
        if fs::write(&path, self.input.iter().collect::<String>()).is_err() {
            return;
        }
        let editor = std::env::var("EDITOR").unwrap_or_else(|_| "scribe".into());
        self.hand_over(Command::new("sh").args(["-c", &format!("{editor} \"$1\""), "sh", &path]));
        if let Ok(text) = fs::read_to_string(&path) {
            self.set_input(text.trim_end());
        }
        let _ = fs::remove_file(&path);
        self.layout();
    }

    /// The terminal to a program, such as the editor or prism, until it
    /// quits.
    fn hand_over(&mut self, cmd: &mut Command) -> Option<i32> {
        self.cover();
        Crust::disable_focus_reports();
        Crust::disable_modifier_keys();
        Crust::disable_bracketed_paste();
        Crust::cleanup();
        let code = cmd.status().ok().and_then(|s| s.code());
        Crust::init();
        Crust::set_app_identity(&title(&self.s));
        Crust::enable_bracketed_paste();
        Crust::enable_ctrl_shift_keys();
        Crust::enable_focus_reports();
        code
    }

    /// Something goes over the panes (a popup, the editor): gluon draws its
    /// screen again after it, and the bridge picture, which would cover it,
    /// is taken down until layout() puts it back.
    fn cover(&mut self) {
        self.over = true;
        if let Some(b) = &mut self.bridge {
            b.hide();
        }
    }

    /// C-S-B: the next look, kept for the next start. Plain, then the
    /// bridge, then the matrix look (the bridge in green through glass's
    /// tint, with the decode on), then plain again.
    fn cycle_look(&mut self) {
        let file = bridge_file();
        if self.matrix {
            self.matrix = false;
            print!("{}", style::tint_seq(None));
            if let Some(mut b) = self.bridge.take() {
                b.hide();
            }
            let _ = fs::remove_file(&file);
            self.flash = Some("the plain look".into());
            self.run_status();
        } else if let Some(mut b) = self.bridge.take() {
            // The picture goes up again after the tint, so it is green too.
            b.hide();
            self.matrix = true;
            print!("{}", style::tint_seq(Some(bridge::MATRIX)));
            self.bridge = bridge::Bridge::new();
            let _ = fs::write(&file, "matrix");
            self.flash = Some("the matrix look (green in glass); C-S-B goes back to plain".into());
        } else if let Some(b) = bridge::Bridge::new() {
            self.bridge = Some(b);
            let _ = file.parent().map(fs::create_dir_all);
            let _ = fs::write(&file, "");
            self.flash = Some("the bridge look; C-S-B for the matrix look".into());
        } else {
            self.flash = Some("the bridge look needs a terminal that shows pictures, as glass or kitty".into());
        }
        self.layout();
    }

    /// Up and Down move between the prompt's rows, and past the first or
    /// last row to the prompts sent before, as in Claude Code.
    fn up_down(&mut self, up: bool) {
        // A prompt Up brought back and then edited starts a new search.
        if self.history.get(self.back).is_some_and(|h| *h != self.input.iter().collect::<String>()) {
            self.back = self.history.len();
        }
        let rows = input_rows(&self.input, self.line.w as usize);
        let (r, col) = cursor_at(&rows, &self.input, self.at);
        let to = if up { r.checked_sub(1) } else { Some(r + 1).filter(|&n| n < rows.len()) };
        if let Some(n) = to {
            self.at = at_column(rows[n], &self.input, col);
        } else if up && self.back > 0 {
            if self.back == self.history.len() {
                self.draft = self.input.iter().collect();
            }
            if let Some(i) = search(&self.history, self.back, &self.draft, true) {
                self.back = i;
                let h = self.history[i].clone();
                self.set_input(&h);
            }
        } else if !up && self.back < self.history.len() {
            match search(&self.history, self.back, &self.draft, false) {
                Some(i) => {
                    self.back = i;
                    let h = self.history[i].clone();
                    self.set_input(&h);
                }
                None => {
                    self.back = self.history.len();
                    let d = std::mem::take(&mut self.draft);
                    self.set_input(&d);
                }
            }
        }
    }

    fn set_input(&mut self, s: &str) {
        self.input = s.chars().collect();
        self.at = self.input.len();
    }

    fn enter(&mut self) {
        // A backslash before Enter asks for a new line, as in Claude Code.
        if self.at > 0 && self.input[self.at - 1] == '\\' {
            self.input[self.at - 1] = '\n';
            return;
        }
        let text: String = self.input.iter().collect::<String>().trim().to_string();
        if text.is_empty() || self.ended.is_some() {
            return;
        }
        // /model and /effort alone pick in a popup; the pick goes on as
        // "/model <name>" or "/effort <level>".
        let picked = match text.as_str() {
            "/model" => Some(self.pick_model().map(|m| format!("/model {m}"))),
            "/effort" => Some(self.pick_effort().map(|e| format!("/effort {e}"))),
            _ => None,
        };
        let text = match picked {
            Some(Some(t)) => t,
            Some(None) => return self.layout(),
            None => text,
        };
        self.remember(&text);
        // A ! command waits in purple too, and runs when its turn comes.
        if self.busy.is_some() {
            self.waiting.push_back(text);
            self.fill_answer(true);
        } else {
            self.send(text);
        }
    }

    /// A sent prompt goes to Up and Down, and to Claude Code's own history
    /// file, so both find it again.
    fn remember(&mut self, text: &str) {
        if self.history.last().map(String::as_str) != Some(text) {
            self.history.push(text.to_string());
        }
        self.back = self.history.len();
        self.draft.clear();
        self.set_input("");
        let line = json!({"display": text, "pastedContents": {}, "timestamp": now_ms(),
                          "project": self.s.cwd, "sessionId": self.s.id});
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(history_file()) {
            let _ = f.write_all(format!("{line}\n").as_bytes());
        }
    }

    /// /login: Claude Code's sign-in, on the terminal, since `claude -p`
    /// has none. The running Claude Code reads the new login when its old
    /// one is refused, so the session goes on.
    fn login(&mut self) {
        let program = std::env::var("DECK_CLAUDE").unwrap_or_else(|_| "claude".into());
        let code = self.hand_over(Command::new(program).args(["auth", "login"]).current_dir(&self.s.cwd));
        let failed = code != Some(0);
        let answer = match code {
            Some(0) => "Signed in.".to_string(),
            Some(c) => format!("The sign-in failed, exit {c}."),
            None => "The sign-in did not run.".to_string(),
        };
        let prompt = "/login".to_string();
        self.turns.push(Turn { prompt: prompt.clone(), answer: Some(answer), said: None, failed, log_at: self.log.len(), drawn: None, at: now() });
        self.log.push(Line::Prompt(prompt));
        self.layout();
    }

    /// `//`: a grey line under the answers. Claude gets nothing.
    fn done(&mut self) {
        if self.turns.last().is_some_and(|t| t.prompt == DONE) {
            return;
        }
        let mark = done_file(&self.s.id);
        let _ = fs::create_dir_all(mark.parent().unwrap_or(Path::new(".")));
        let _ = fs::write(&mark, "");
        self.turns.push(done_turn(self.log.len()));
        self.layout();
    }

    /// `!` runs a command on the terminal itself, so a password prompt
    /// works. `script` keeps a copy of what it prints, which deck shows and
    /// Claude gets with the next prompt, as in Claude Code.
    fn shell(&mut self, cmd: &str) {
        let log = self.errors.replace(".err", ".sh");
        let mut run = Command::new("script");
        run.args(["-qec", cmd, &log]).current_dir(&self.s.cwd);
        let code = self.hand_over(&mut run);
        let out = typescript(&fs::read_to_string(&log).unwrap_or_default());
        let _ = fs::remove_file(&log);
        let tail: String = out.chars().rev().take(30_000).collect::<Vec<_>>().into_iter().rev().collect();
        let said = format!("<bash-input>{cmd}</bash-input>\n<bash-stdout>{tail}</bash-stdout>\n");
        let failed = code.is_some_and(|c| c != 0);
        let mut answer = format!("```\n{}\n```", last_lines(&out, SHOWN));
        if let Some(c) = code.filter(|_| failed) {
            answer += &format!("\nexit {c}");
        }
        // Sent with C-Enter while Claude works: it reads the output at its
        // next tool call, and the command waits in blue until then.
        if self.busy.is_some() {
            self.claude.say(&said);
            self.pushed.push_back(said);
            return self.layout();
        }
        let prompt = format!("! {cmd}");
        self.turns.push(Turn { prompt: prompt.clone(), answer: Some(answer), said: None, failed, log_at: self.log.len(), drawn: None, at: now() });
        self.log.push(Line::Prompt(prompt));
        // Claude reads what it printed at once, and answers.
        if self.ended.is_none() {
            self.claude.say(&said);
            self.start(String::new());
        }
        self.layout();
    }

    // ------------------------------------------------------------------
    // Screen

    fn layout(&mut self) {
        let (cols, all) = Crust::terminal_size();
        self.size = (cols, all);
        // The bridge look keeps the sidebar and a column beside it.
        let side = if self.bridge.is_some() { bridge::SIDE + 1 } else { 0 };
        let (top, rows, left) = self.area.unwrap_or((0, all, side));
        let (x, cols) = (left + 1, cols.saturating_sub(left));
        self.rows = rows;
        let n = self.input_height(cols);
        let h = rows.saturating_sub(4 + n).max(1);
        let sw = if cols >= 80 { cols * (10 - self.width) / 10 } else { 0 };
        let one = |p: &mut Pane| {
            p.wrap = false;
            p.scroll = false;
        };
        // In the bridge look the bars are the picture's, with the text in holes.
        let grey = if side > 0 { 0 } else { 236 };
        self.bar = Pane::new(x, top + 1, cols, 1, 255, grey);
        one(&mut self.bar);
        // One blank column keeps the answer's scroll mark off the log.
        self.answer = Pane::new(x, top + 2, cols - sw - u16::from(sw > 0), h, 231, 0);
        // The scroll marks in grey, quieter than the white text.
        self.answer.scroll_fg = Some(244);
        if let Some(hex) = &self.colour {
            self.answer.set_bg_hex(hex);
        }
        self.gap = (sw > 0).then(|| {
            let mut p = Pane::new(left + cols - sw, top + 2, 1, h, 252, 0);
            one(&mut p);
            if let Some(hex) = &self.colour {
                p.set_bg_hex(hex);
            }
            p
        });
        self.side = (sw > 0).then(|| {
            let mut p = Pane::new(left + cols - sw + 1, top + 2, sw, h, 246, 233);
            p.wrap = false;
            p
        });
        self.input_panes(n);
        // Dark grey sets the status line apart from the answer pane above it.
        self.foot = Pane::new(x, top + rows, cols, 1, 252, grey);
        one(&mut self.foot);
        // A cleared screen wants the picture and the labels again.
        if let Some(b) = &mut self.bridge {
            b.forget();
        }
        self.labels.clear();
        print!("{}", seq::HIDE);
        if self.area.is_none() {
            Crust::clear_screen();
        }
        self.gap.iter_mut().for_each(Pane::refresh);
        self.rule.refresh();
        self.blank.refresh();
        self.fill_answer(false);
        self.fill_side();
        self.draw_line();
        self.draw_foot();
        self.draw_bar();
        self.place_cursor();
    }

    /// The tool calls in the turn so far, and the one still running: the
    /// step Claude is on, so a long quiet spell shows what it waits for.
    fn turn_tools(&self) -> (usize, Option<&str>) {
        let start = self.turns.last().map_or(0, |t| t.log_at);
        let tools = self.log[start..].iter().filter(|l| matches!(l, Line::Tool(_))).count();
        let running = self.log[start..].iter().rev().find_map(|l| match l {
            Line::Tool(t) if t.failed.is_none() => Some(t.name.as_str()),
            _ => None,
        });
        (tools, running)
    }

    fn draw_bar(&mut self) {
        if self.bridge.is_some() {
            return self.draw_bridge_bar();
        }
        // At the prompt with an open ETA: the time is the state.
        let waits = self.busy.is_none() && self.asks.is_empty() && self.eta.contains(':');
        let state = if self.ended.is_some() {
            style::fg("✗ off · Claude Code ended", OFF)
        } else if !self.asks.is_empty() {
            style::styled("▲ YOURS · waiting for your answer", Some(YOURS), None, "b")
        } else if let Some(t0) = self.busy {
            let s = t0.elapsed().as_secs();
            let (tools, running) = self.turn_tools();
            let mut st = format!("● working {}:{:02} · {} tool{}", s / 60, s % 60, tools, if tools == 1 { "" } else { "s" });
            let p = self.step.elapsed().as_secs();
            let step = running.unwrap_or(if self.phase.is_empty() { "thinking" } else { &self.phase });
            st += &format!(" · {step} {}:{:02}", p / 60, p % 60);
            // Claude reads a prompt sent mid-turn only between two steps.
            if !self.pushed.is_empty() {
                st += &format!(" · {} sent, read when {step} ends", self.pushed.len());
            }
            if !self.waiting.is_empty() {
                st += &format!(" · {} waiting", self.waiting.len());
            }
            style::fg(&st, if self.trouble && running.is_none() { RED } else { WORKING })
        } else if waits {
            // Work of its own runs to that time: the clock says so alone.
            let c = if session::late(&self.eta, &clock()) { RED } else { ETA };
            style::fg(&format!("● ETA {}", self.eta), c)
        } else if self.idle_at.is_none() {
            style::fg("○ idle", IDLE)
        } else {
            style::styled("○ YOURS", Some(YOURS), None, "b")
        };
        let mut left = match &self.tab_line {
            // gluon's sidebar shows the state.
            Some(tabs) if self.side_parts.is_some() => tabs.clone(),
            // Under gluon the status line names the session already.
            Some(tabs) => format!("{tabs} {state}"),
            None => format!(" {}  {}  {}", style::bold("deck"), style::fg(&self.name(), PURPLE), state),
        };
        // Under gluon's bridge look too, after "▸ Claude", besides the sidebar.
        if !self.eta.is_empty() && self.ended.is_none() && !(waits && self.side_parts.is_none()) {
            let eta = if self.eta == "?" { "unknown" } else { &self.eta };
            let c = if session::late(&self.eta, &clock()) { RED } else { ETA };
            left += &style::fg(&format!(" · ETA {eta}"), c);
        }
        if !self.bg.is_empty() && self.ended.is_none() {
            // The task's words run as far as the bar has room, then "…".
            let room = (self.bar.w as usize).saturating_sub(crust::display_width(&left) + 4);
            left += &style::fg(&format!(" · {}", cut(&bg_text(&self.bg), room)), BG);
        }
        if let Some(f) = &self.flash {
            left += &style::dim(&format!(" · {f}"));
        }
        // No key legend here; ^? lists the keys, as the first screen says.
        self.bar.set_text(&left);
        self.bar.refresh();
        self.paint_side();
    }

    /// Under gluon's bridge look: the labels on the sidebar beside Claude,
    /// written when they changed. gluon draws the parts.
    fn paint_side(&mut self) {
        let Some(parts) = self.side_parts.as_deref().filter(|_| !self.hidden) else { return };
        let labels = bridge_labels(parts, &self.side());
        if labels != self.labels {
            print!("{labels}");
            self.labels = labels;
            self.place_cursor();
        }
    }

    /// What the bridge look's sidebar says now.
    fn side(&self) -> Side {
        Side {
            tag: self.name().to_uppercase(),
            model: format!("{} {}", model_name(&self.model), self.effort).trim().to_uppercase(),
            ctx: context_label(self.context, self.window),
            week: self.limits.map_or(String::new(), |l| format!("WEEK {:.0}%", l.1)),
            state: self.state_lines(),
        }
    }

    /// The top bar in the bridge look: a note after the corner while there
    /// is one, and deck's version at the right. The rest is in the sidebar.
    fn draw_bridge_bar(&mut self) {
        let w = self.bar.w as usize;
        let version = format!(" DECK {VERSION}{} ", if self.old { " RESTART" } else { "" });
        let vw = version.len();
        let note = self.flash.as_ref().map_or(String::new(), |f| format!(" {f} "));
        let note = crust::truncate_ansi(&note, w.saturating_sub(vw + CAP as usize + 1));
        let nw = crust::display_width(&note);
        let pad = " ".repeat(w.saturating_sub(nw + vw + CAP as usize));
        // Red when old.
        let vc = if self.old { bridge::RED } else { bridge::ORANGE };
        let text = bridge::on_bar(&note, bridge::ORANGE) + &pad + &bridge::on_bar(&version, vc);
        self.bar.set_text(&text);
        self.bar.refresh();
        self.spans = (nw as u16, vw as u16);
        self.paint_bridge();
    }

    /// What Claude is doing, as short lines for the bridge look's sidebar.
    fn state_lines(&self) -> Vec<String> {
        let w = bridge::SIDE as usize - 1;
        let time = |s: u64| format!("{}:{:02}", s / 60, s % 60);
        let mut v: Vec<String> = Vec::new();
        if self.ended.is_some() {
            v.push("OFF".into());
        } else if !self.asks.is_empty() {
            v.extend(["YOURS".into(), "WAITING FOR".into(), "YOUR ANSWER".into()]);
        } else if let Some(t0) = self.busy {
            let (tools, running) = self.turn_tools();
            let at = time(self.step.elapsed().as_secs());
            let step: String = running.unwrap_or(if self.phase.is_empty() { "think" } else { &self.phase }).chars().take(w - 1 - at.len()).collect();
            v.push("WORKING".into());
            v.push(time(t0.elapsed().as_secs()));
            v.push(format!("{tools} TOOL{}", if tools == 1 { "" } else { "S" }));
            v.push(format!("{} {at}", step.to_uppercase()));
            if !self.pushed.is_empty() {
                v.push(format!("{} SENT", self.pushed.len()));
            }
            if !self.waiting.is_empty() {
                v.push(format!("{} WAITING", self.waiting.len()));
            }
        } else if !self.eta.contains(':') {
            v.push(if self.idle_at.is_none() { "IDLE" } else { "YOURS" }.into());
        }
        if !self.bg.is_empty() && self.ended.is_none() {
            // The sidebar is narrow: thirty letters a task, as before.
            let short: Vec<String> = self.bg.iter().map(|t| t.chars().take(30).collect()).collect();
            v.push(bg_text(&short).to_uppercase());
        }
        if !self.eta.is_empty() && self.ended.is_none() {
            v.push(if self.eta == "?" { "ETA ?".into() } else { self.eta.clone() });
        }
        v
    }

    /// The bridge picture, sent when what it shows changed, and the
    /// sidebar's labels, written when they changed. draw_bar calls it
    /// last, after draw_foot when both draw.
    fn paint_bridge(&mut self) {
        if self.bridge.is_none() {
            return;
        }
        let (cols, rows) = self.size;
        let plan = bridge_plan(cols, rows, self.rule.y - 1, self.spans);
        let labels = bridge_labels(&plan.parts, &self.side());
        let Some(b) = &mut self.bridge else { return };
        if b.show(plan) || labels != self.labels {
            print!("{labels}");
            self.labels = labels;
        }
    }

    /// The status line, and deck's version at the right, as in the other
    /// Fe2O3 programs.
    fn draw_foot(&mut self) {
        // Under gluon the binary is gluon's: a rebuilt gluon says so itself,
        // and deck says when deck was rebuilt after it.
        self.old = if self.hosted { !rebuilt() && behind_deck() } else { rebuilt() };
        // In the bridge look this row is the bottom bar; the version is in
        // the top bar.
        if self.bridge.is_some() {
            self.foot.set_text("");
            self.foot.refresh();
            return self.place_cursor();
        }
        let old = self.old;
        // gluon's sidebar has what the status line would say.
        let status = if self.side_parts.is_some() { "" } else { &self.status };
        let fix = if self.hosted { "rebuild gluon" } else { "restart" };
        let version = if old { format!("deck v{VERSION} is old: {fix} ") } else { format!("deck v{VERSION} ") };
        // A space at the left edge gives the first letter room to breathe.
        let room = (self.foot.w as usize).saturating_sub(version.len() + 2);
        let status = if status.is_empty() { String::new() } else { format!(" {}", crust::truncate_ansi(status, room)) };
        let pad = " ".repeat((self.foot.w as usize).saturating_sub(version.len() + crust::display_width(&status)));
        // Amber when old, as in kastrup and tock.
        let version = if old { style::bold(&style::fg(&version, 208)) } else { style::dim(&version) };
        self.foot.set_text(&format!("{status}{pad}{version}"));
        self.foot.refresh();
        self.place_cursor();
    }

    /// The rows the prompt takes: as many as it has, up to a third of the
    /// screen, and then it scrolls.
    fn input_height(&self, cols: u16) -> u16 {
        if !self.asks.is_empty() {
            return 1;
        }
        let most = (self.rows as usize / 3).clamp(1, 10);
        input_rows(&self.input, cols as usize).len().min(most) as u16
    }

    /// The prompt grew or shrank by a row: the panes above give or take it.
    /// They are drawn whole, since the prompt wrote over rows they had.
    fn reshape(&mut self, n: u16) {
        let h = self.rows.saturating_sub(4 + n).max(1);
        let at_end = !self.answer.moredown;
        self.answer.h = h;
        self.answer.invalidate();
        if at_end {
            self.answer.bottom();
        } else {
            self.answer.refresh();
        }
        if let Some(side) = self.side.as_mut() {
            side.h = h;
            side.invalidate();
            side.bottom();
        }
        if let Some(gap) = self.gap.as_mut() {
            gap.h = h;
            gap.full_refresh();
        }
        self.input_panes(n);
        self.rule.refresh();
        self.blank.refresh();
    }

    /// The prompt's rows on black, a thin line above them, and a black
    /// row between them and the status line.
    fn input_panes(&mut self, n: u16) {
        let (x, cols) = (self.bar.x, self.bar.w);
        let top = self.area.map_or(0, |a| a.0);
        let y = (top + self.rows).saturating_sub(n + 1).max(top + 2);
        self.rule = Pane::new(x, y - 1, cols, 1, self.rule_colour(), 0);
        self.line = Pane::new(x, y, cols, n, 231, 0);
        self.blank = Pane::new(x, (top + self.rows).saturating_sub(1), cols, 1, 240, 0);
        for p in [&mut self.rule, &mut self.line] {
            p.wrap = false;
            p.scroll = false;
        }
        // The bridge look has its middle bar on this row.
        let line = if self.bridge.is_some() { "" } else { "─" };
        self.rule.set_text(&line.repeat(cols as usize));
    }

    fn draw_line(&mut self) {
        let n = self.input_height(self.bar.w);
        if n != self.line.h {
            self.reshape(n);
        }
        let w = self.line.w as usize;
        let text = if self.asks.front().is_some_and(|a| a.1 == "AskUserQuestion") {
            style::fg("Claude asks", AMBER) + "  Enter picks · Esc answers nothing"
        } else if let Some((_, tool, input)) = self.asks.front() {
            style::fg(&format!("Allow {tool}: {}?", claude::what(tool, input)), AMBER) + "  y yes · n no"
        } else {
            let rows = input_rows(&self.input, w);
            let top = self.input_top(&rows);
            let shown: Vec<String> = rows[top..].iter().take(self.line.h as usize).enumerate().map(|(i, &(s, e))| {
                let lead = if top + i == 0 { style::fg("› ", BLUE) } else { "  ".into() };
                lead + &self.input[s..e].iter().collect::<String>()
            }).collect();
            shown.join("\n")
        };
        self.line.set_text(&text);
        self.line.refresh();
        self.place_cursor();
    }

    /// The first row of the prompt in view: the cursor's row stays shown.
    fn input_top(&self, rows: &[(usize, usize)]) -> usize {
        let (r, _) = cursor_at(rows, &self.input, self.at);
        (r + 1).saturating_sub(self.line.h as usize)
    }

    pub fn place_cursor(&self) {
        if !self.focus || !self.asks.is_empty() || self.ended.is_some() {
            print!("{}", seq::HIDE);
        } else {
            let rows = input_rows(&self.input, self.line.w as usize);
            let (r, col) = cursor_at(&rows, &self.input, self.at);
            let y = self.line.y + (r - self.input_top(&rows)) as u16;
            Cursor::set(self.line.x + col as u16, y);
            print!("{}", seq::SHOW);
        }
        let _ = std::io::stdout().flush();
    }

    /// The answers, oldest first. The pane follows the end, as a terminal
    /// does, unless it was scrolled up to read; `end` sends it there anyway.
    fn fill_answer(&mut self, end: bool) {
        let at_end = end || !self.answer.moredown;
        let width = (self.answer.w as usize).saturating_sub(2);
        let (before, latest) = if self.detail {
            (String::new(), self.detail_text())
        } else {
            let mut blocks: Vec<String> = Vec::new();
            for t in &mut self.turns {
                blocks.push(turn_text(t, width));
            }
            let cut = self.clear_at.min(blocks.len());
            match &self.ended {
                Some(e) => blocks.push(style::fg("Claude Code ended.", RED) + "\n" + &style::dim(e)),
                None if blocks.is_empty() => blocks.push(style::dim(&if self.s.resume {
                    format!("Session {}. Type below; Enter sends, ^? shows the keys.", self.name())
                } else {
                    format!("New session in {}. Type below; Enter sends, ^? shows the keys.", self.s.cwd)
                })),
                None => {}
            }
            // Sent ones in blue, held ones in purple.
            let tail: Vec<String> = [(&self.pushed, BLUE), (&self.waiting, WAIT)]
                .into_iter()
                .filter(|(q, _)| !q.is_empty())
                .map(|(q, colour)| waiting_text(q.iter(), colour))
                .collect();
            let mut after = blocks.split_off(cut);
            if !tail.is_empty() {
                after.push(tail.join("\n"));
            }
            let (before, after) = (blocks.join("\n\n"), after.join("\n\n"));
            // After C-SPACE the pane starts where the old turns end.
            if cut > 0 { (String::new(), afresh(&before, &after, self.answer.h as usize)) } else { (before, after) }
        };
        let all = if before.is_empty() { latest } else { format!("{before}\n\n{latest}") };
        self.answer.set_text(&all);
        if at_end {
            self.answer.bottom();
        } else {
            self.answer.refresh();
        }
    }

    /// The Matrix decode, while ~/.deck/matrix exists (fx switches it) or
    /// the matrix look is on: a
    /// new answer comes up as green glyphs that settle into its letters,
    /// the top lines a little first, in under a second; keys typed meanwhile
    /// wait for it. Off, or with nobody looking, it costs one stat() per
    /// answer.
    fn decode(&mut self) {
        if self.hidden || self.away || self.detail || !(self.matrix || matrix_file().exists()) {
            return;
        }
        let width = (self.answer.w as usize).saturating_sub(2);
        let Some(body) = self.turns.last_mut().map(|t| drawn(t, width)) else { return };
        let start = Instant::now();
        let mut seed = now_ms() as u64 | 1;
        loop {
            let p = start.elapsed().as_secs_f32() / DECODE_S;
            if p >= 1.0 {
                break;
            }
            let frame = scramble(&body, p, &mut seed);
            if let Some(t) = self.turns.last_mut() {
                t.drawn = Some((width, frame));
            }
            self.fill_answer(false);
            std::thread::sleep(Duration::from_millis(40));
        }
        if let Some(t) = self.turns.last_mut() {
            t.drawn = Some((width, body));
        }
        self.fill_answer(false);
    }

    fn fill_side(&mut self) {
        let Some(side) = self.side.as_mut() else { return };
        let mut lines = Vec::new();
        for (i, l) in self.log.iter().enumerate() {
            if i > 0 && matches!(l, Line::Prompt(_)) {
                lines.push(String::new());
            }
            lines.push(log_line(l));
        }
        side.set_text(&lines.join("\n"));
        side.bottom();
    }

    /// The last turn's tool calls, each with what went in and came out.
    fn detail_text(&self) -> String {
        let start = self.turns.last().map_or(0, |t| t.log_at);
        let mut out = Vec::new();
        for l in &self.log[start..] {
            let Line::Tool(t) = l else { continue };
            out.push(log_line(l));
            let input = match t.name.as_str() {
                "Bash" => format!("$ {}", t.input["command"].as_str().unwrap_or("")),
                _ => {
                    let s = t.input.to_string();
                    s.chars().take(400).collect()
                }
            };
            out.push(style::fg(&input, CODE));
            let lines: Vec<&str> = t.output.lines().collect();
            for o in lines.iter().take(12) {
                out.push(style::dim(&format!("  {o}")));
            }
            if lines.len() > 12 {
                out.push(style::dim(&format!("  … {} more lines", lines.len() - 12)));
            }
            out.push(String::new());
        }
        if out.is_empty() {
            out.push(style::dim("No tool calls in this turn. C-O goes back."));
        }
        out.join("\n")
    }
}

/// The prompt in rows of `w` columns, each a range of `input`: "› " or two
/// spaces lead each row, and a newline starts a new one (it shows in none).
/// A row breaks after its last space, so a word moves whole to the next
/// row; only a word longer than a row is cut. One column stays free for
/// the cursor at the end of a row, and a space may take it.
fn input_rows(input: &[char], w: usize) -> Vec<(usize, usize)> {
    let room = w.saturating_sub(3).max(1);
    let mut rows = Vec::new();
    let (mut start, mut cols, mut gap) = (0, 0, None);
    for (i, &c) in input.iter().enumerate() {
        if c == '\n' {
            rows.push((start, i));
            (start, cols, gap) = (i + 1, 0, None);
            continue;
        }
        let cw = crust::cell_width(c);
        if cols + cw > room {
            if c == ' ' {
                rows.push((start, i + 1));
                (start, cols, gap) = (i + 1, 0, None);
                continue;
            }
            let cut = gap.unwrap_or(i);
            rows.push((start, cut));
            cols = input[cut..i].iter().map(|&c| crust::cell_width(c)).sum();
            (start, gap) = (cut, None);
        }
        cols += cw;
        if c == ' ' {
            gap = Some(i + 1);
        }
    }
    rows.push((start, input.len()));
    rows
}

/// The cursor's row, and its column counted from the pane's left edge.
fn cursor_at(rows: &[(usize, usize)], input: &[char], at: usize) -> (usize, usize) {
    let r = rows.iter().rposition(|&(s, _)| s <= at).unwrap_or(0);
    let s = rows[r].0;
    (r, 2 + input[s..at].iter().map(|&c| crust::cell_width(c)).sum::<usize>())
}

/// The place in a row nearest a column. A row that wraps into the next one
/// stops a character short, or the cursor would show on the next row.
fn at_column((s, e): (usize, usize), input: &[char], col: usize) -> usize {
    let last = if e < input.len() && input[e] != '\n' { e - 1 } else { e };
    let (mut i, mut x) = (s, 2);
    while i < last && x + crust::cell_width(input[i]) <= col {
        x += crust::cell_width(input[i]);
        i += 1;
    }
    i
}

/// Text in lines of at most `w` columns, broken between words.
fn word_wrap(text: &str, w: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if !line.is_empty() && crust::display_width(&line) + 1 + crust::display_width(word) > w.max(1) {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

/// An answer as drawn at `width`. It is drawn once per width, since the
/// HyperList drawing starts a program.
fn drawn(t: &mut Turn, width: usize) -> String {
    if t.drawn.as_ref().map(|d| d.0) != Some(width) {
        t.drawn = Some((width, render(t.answer.as_deref().unwrap_or(""), width)));
    }
    t.drawn.as_ref().map(|d| d.1.clone()).unwrap_or_default()
}

/// The end of a turn: `text` is its answer. True when a new answer is on
/// screen. Claude Code starts a turn of its own when an agent or a
/// background task reports; that answer gets a turn with no prompt, so
/// the answer before it stays. `log_at` is where such a turn's lines start.
/// The answers after C-SPACE: what was there, then what came since on
/// rows of its own, filled up to a whole pane. The pane shows its last
/// `rows` rows, so it starts at the new part and PgUp reaches the old.
fn afresh(before: &str, after: &str, rows: usize) -> String {
    let mut new: Vec<&str> = if after.is_empty() { Vec::new() } else { after.split('\n').collect() };
    new.resize(new.len().max(rows), "");
    format!("{before}\n{}", new.join("\n"))
}

/// Takes the reply that starts at byte `cut` off `said` and returns it.
fn unsay(said: &mut Option<String>, cut: usize) -> Option<String> {
    let s = said.take()?;
    if cut > s.len() || !s.is_char_boundary(cut) {
        *said = Some(s);
        return None;
    }
    let old = s[cut..].trim_start().to_string();
    let kept = s[..cut].trim_end();
    *said = (!kept.is_empty()).then(|| kept.to_string());
    Some(old)
}

/// The text of an ended turn: its answer, or why it failed without one.
fn or_why(text: String, failed: bool, why: Option<String>) -> String {
    match why {
        Some(w) if failed && text.trim().is_empty() => w,
        _ => text,
    }
}

/// How long Anthropic may take to start before deck says why it may wait.
const SLOW: Duration = Duration::from_secs(60);

/// The line on a session Anthropic had to read whole again.
fn reread_text(tokens: u64, last: u64, now: u64) -> String {
    format!("Anthropic read {}k tokens anew: none were cached after a {} min break", tokens / 1000, now.saturating_sub(last) / 60)
}

/// The line on a slow start: the tokens Anthropic must read, whether its
/// cache (one hour) still has them, and what Anthropic's status page says.
fn slow_text(secs: u64, last: Option<(u64, u64)>, status: Option<String>, now: u64) -> String {
    let mut parts = vec![format!("no start after {secs} s")];
    if let Some((tokens, at)) = last {
        let mins = now.saturating_sub(at) / 60;
        let cache = if mins >= 60 { "cache gone, all read anew" } else { "cache still warm" };
        parts.push(format!("{}k tokens to read", tokens / 1000));
        parts.push(format!("last answer {mins} min ago, {cache}"));
    }
    parts.push(format!("Anthropic: {}", status.unwrap_or_else(|| "status page did not answer".into())));
    parts.join(" · ")
}

/// The one line of Anthropic's status page ("All Systems Operational").
fn anthropic_status() -> Option<String> {
    let out = Command::new("curl").args(["-s", "-m", "5", "https://status.claude.com/api/v2/status.json"]).stdin(Stdio::null()).output().ok()?;
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    v["status"]["description"].as_str().map(str::to_string)
}

fn end_turn(turns: &mut Vec<Turn>, text: String, failed: bool, log_at: usize) -> bool {
    if turns.last().is_some_and(|t| t.answer.is_some()) {
        if text.trim().is_empty() {
            return false;
        }
        turns.push(Turn { prompt: String::new(), answer: None, said: None, failed: false, log_at, drawn: None, at: 0 });
    }
    let Some(t) = turns.last_mut() else { return false };
    // The turn ended on that reply: it is the answer.
    if t.said.as_deref().map(str::trim) == Some(text.trim()) {
        t.said = None;
    }
    t.answer = Some(text);
    t.failed = failed;
    t.drawn = None;
    t.at = now();
    !failed
}

fn turn_text(t: &mut Turn, width: usize) -> String {
    if t.prompt == DONE {
        return style::dim(&"─".repeat(width));
    }
    // The end of a background task ("· nap ended") shows in the tool log
    // beside it, so the answers leave it out.
    let prompt: Vec<String> = t.prompt.lines().filter(|l| !l.starts_with("· ")).map(prompt_line).collect();
    let body = match &t.answer {
        None => style::dim("…"),
        Some(a) if a.trim().is_empty() && t.failed => style::fg("✗ stopped", RED),
        Some(_) => stamped(drawn(t, width), &stamp(t.at, now()), width),
    };
    let body = match &t.said {
        Some(s) => format!("{s}\n\n{body}"),
        None => body,
    };
    if prompt.is_empty() {
        return body;
    }
    format!("{}\n\n{}", prompt.join("\n"), body)
}

/// The grey of an answer's time: darker than dimmed text, which glass
/// draws nearly white.
const STAMP: u8 = 242;

/// An answer with the time it came, in grey at the right end of its last
/// line, or on a line of its own when that one is full.
fn stamped(body: String, stamp: &str, width: usize) -> String {
    if stamp.is_empty() {
        return body;
    }
    let body = body.trim_end();
    let last = crust::display_width(&crust::strip_ansi(body.rsplit('\n').next().unwrap_or("")));
    // A line longer than the pane is wrapped by the pane, at a place not
    // known here: the time then gets a line of its own too.
    let (gap, used) = if last + 2 + stamp.len() <= width { ("", last) } else { ("\n", 0) };
    format!("{body}{gap}{}{}", " ".repeat(width.saturating_sub(used + stamp.len())), style::fg(stamp, STAMP))
}

/// The time `at` as "11:42", with the day in front ("14 Nov 11:42") when
/// that is another day than `now`'s. Empty when `at` is not known.
fn stamp(at: i64, now: i64) -> String {
    if at == 0 {
        return String::new();
    }
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (t, n) = (local(at), local(now));
    let time = format!("{:02}:{:02}", t.tm_hour, t.tm_min);
    if (t.tm_year, t.tm_yday) == (n.tm_year, n.tm_yday) {
        return time;
    }
    format!("{} {} {time}", t.tm_mday, MONTHS[t.tm_mon.clamp(0, 11) as usize])
}

/// Seconds since 1970.
fn now() -> i64 {
    (now_ms() / 1000) as i64
}

/// A time as the local clock and calendar show it.
fn local(at: i64) -> libc::tm {
    // SAFETY: localtime_r fills the tm it is given and keeps nothing.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&(at as libc::time_t), &mut tm);
        tm
    }
}

/// Prompts sent while Claude works, in their own colour until they go.
fn waiting_text<'a>(waiting: impl Iterator<Item = &'a String>, colour: u8) -> String {
    let lines: Vec<String> = waiting
        .flat_map(|p| shown(p).lines().map(|l| style::fg(&format!("› {l}"), colour)).collect::<Vec<_>>())
        .collect();
    lines.join("\n")
}

/// A ! command sent while Claude works shows as the command; its output
/// goes to Claude, not on the screen twice.
fn shown(p: &str) -> String {
    match p.strip_prefix("<bash-input>").and_then(|r| r.split_once("</bash-input>")) {
        Some((cmd, _)) => format!("! {cmd}"),
        None => p.to_string(),
    }
}

/// One line of a prompt. The end of a background task ("· nap ended") is
/// grey: Claude Code wrote it, not the user.
fn prompt_line(l: &str) -> String {
    if l.starts_with("· ") {
        style::dim(l)
    } else {
        style::fg(&format!("› {l}"), BLUE)
    }
}

/// A prompt in the log: its lines without the blank ones, up to ten.
fn prompt_lines(p: &str) -> String {
    const MOST: usize = 10;
    let lines: Vec<&str> = p.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut out: Vec<String> = lines
        .iter()
        .take(MOST)
        .enumerate()
        .map(|(i, l)| if l.starts_with("· ") { prompt_line(l) } else { style::fg(&format!("{} {l}", if i == 0 { "›" } else { " " }), BLUE) })
        .collect();
    if lines.len() > MOST {
        out.push(style::dim(&format!("  … {} more lines", lines.len() - MOST)));
    }
    out.join("\n")
}

fn log_line(l: &Line) -> String {
    let first = |s: &str| s.lines().next().unwrap_or("").to_string();
    match l {
        Line::Prompt(p) => prompt_lines(p),
        Line::Tool(t) => {
            let mark = match t.failed {
                None => style::fg("·", AMBER),
                Some(false) => style::fg("✓", GREEN),
                Some(true) => style::fg("✗", RED),
            };
            let name = t.name.rsplit("__").next().unwrap_or(&t.name);
            format!("{mark} {} {}", style::bold(name), t.what)
        }
        Line::Note(n) => style::dim(&format!("  {}", first(n))),
        Line::Rewrite(r) => style::fg(&format!("↻ rewrite: {r}"), AMBER),
        Line::Retry(t) => style::fg(&format!("⚠ {t}"), RED),
        Line::Slow(t) => style::fg(&format!("⚠ {t}"), AMBER),
        Line::Ack(None) => format!("{} sent to Anthropic", style::fg("·", AMBER)),
        Line::Ack(Some(t)) => format!("{} Anthropic has it ({t:.1} s)", style::fg("✓", GREEN)),
        Line::Stopped => style::fg("✗ stopped", RED),
        Line::Ended => style::fg("✗ Claude Code ended", RED),
    }
}

/// Where deck remembers each model's context window between runs.
fn cache_file() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let dir = std::env::var("XDG_CACHE_HOME").unwrap_or(format!("{home}/.cache"));
    format!("{dir}/deck.json")
}

/// The prompt before or after `from` that starts with what was typed
/// before Up, as in bare: "! " and Up goes back through the ! commands.
fn search(history: &[String], from: usize, typed: &str, up: bool) -> Option<usize> {
    if up {
        history[..from].iter().rposition(|h| h.starts_with(typed))
    } else {
        history.get(from + 1..)?.iter().position(|h| h.starts_with(typed)).map(|i| from + 1 + i)
    }
}

/// The first `! command` written as code in an answer: how an answer hands
/// over a script to run ("Your move: `! /tmp/fix.sh`").
fn script_to_run(text: &str) -> Option<&str> {
    text.split('`').skip(1).step_by(2).map(str::trim).find(|c| c.starts_with("! "))
}

fn history_file() -> String {
    format!("{}/.claude/history.jsonl", std::env::var("HOME").unwrap_or_default())
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// The prompts sent in `project`, oldest first, from the end of Claude
/// Code's history file: Up shows the same ones there and here.
fn load_history(project: &str) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(history_file()) else { return Vec::new() };
    let len = f.metadata().map_or(0, |m| m.len());
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(len.saturating_sub(1 << 20))).is_err() || f.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    history_in(&String::from_utf8_lossy(&buf), project)
}

fn history_in(text: &str, project: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for v in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let Some(d) = v["display"].as_str().filter(|d| !d.trim().is_empty()) else { continue };
        if v["project"].as_str() == Some(project) && out.last().map(String::as_str) != Some(d) {
            out.push(d.to_string());
        }
    }
    let skip = out.len().saturating_sub(200);
    out.split_off(skip)
}

/// How many lines of a ! command's output the answer pane shows: the
/// last ones. The terminal printed them all, and Claude gets them all.
const SHOWN: usize = 12;

/// The last `n` lines of `out`, after a line that counts the ones before.
fn last_lines(out: &str, n: usize) -> String {
    let lines: Vec<&str> = out.lines().collect();
    match lines.len().saturating_sub(n) {
        0 => out.to_string(),
        cut => format!("… {cut} lines before these\n{}", lines[cut..].join("\n")),
    }
}

/// What a command printed, from the log `script` keeps: its first and
/// last lines are script's own, a carriage return starts the line over,
/// and colour codes go.
fn typescript(raw: &str) -> String {
    let mut lines: Vec<String> = raw
        .lines()
        .filter(|l| !l.starts_with("Script started on ") && !l.starts_with("Script done on "))
        .map(|l| crust::strip_ansi(l.trim_end_matches('\r').rsplit('\r').next().unwrap_or("")))
        .collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn cache() -> Value {
    fs::read_to_string(cache_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).filter(Value::is_object).unwrap_or(json!({}))
}

fn save_cache(v: &Value) {
    let path = cache_file();
    if let Some(dir) = std::path::Path::new(&path).parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(&path, v.to_string());
}

/// Claude Code reports a model's context window only at the end of a turn,
/// so the last one seen stands in until then.
fn known_window(model: &str) -> u64 {
    cache()["windows"][model].as_u64().unwrap_or(0)
}

fn remember_window(model: &str, window: u64) {
    let mut v = cache();
    v["windows"][model] = json!(window);
    save_cache(&v);
}

/// "claude-opus-5-5" as "Opus 5.5".
/// While this file exists, deck on its own starts in the bridge look.
fn matrix_file() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".deck").join("matrix")
}

/// How long the Matrix decode takes, in seconds.
const DECODE_S: f32 = 0.9;
const GLYPHS: &[char] = &[
    '0', '1', '2', '3', '4', '5', '7', '8', '9', 'Z', 'T', 'H', 'K', 'N', 'X', ':', '.', '=', '*', '+', '-', '<', '>',
    '|', '¦', '"',
];

/// `text` (with its colours) at point `p` (0 to 1) of the Matrix decode:
/// a letter not yet settled is a green glyph, new each frame, bright just
/// before it settles. Spaces, lines and wide letters stay as they are, so
/// nothing moves. Escape sequences pass through; after a run of glyphs
/// the text's own colour comes back.
fn scramble(text: &str, p: f32, seed: &mut u64) -> String {
    let rows = text.lines().count().max(1) as f32;
    let mut out = String::with_capacity(text.len() * 2);
    let mut sgr = String::new(); // the colour the text is in now
    let mut green = false;
    let (mut row, mut col) = (0u32, 0u32);
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            let mut esc = String::from(c);
            match it.next() {
                Some('[') => {
                    esc.push('[');
                    for d in it.by_ref() {
                        esc.push(d);
                        if ('@'..='~').contains(&d) {
                            break;
                        }
                    }
                    if esc.ends_with('m') {
                        if esc == "\x1b[0m" || esc == "\x1b[m" {
                            sgr.clear();
                        } else {
                            sgr.push_str(&esc);
                        }
                    }
                }
                Some(']') => {
                    esc.push(']');
                    while let Some(d) = it.next() {
                        esc.push(d);
                        if d == '\x07' || (d == '\x1b' && it.peek() == Some(&'\\')) {
                            if d == '\x1b' {
                                esc.extend(it.next());
                            }
                            break;
                        }
                    }
                }
                Some(d) => esc.push(d),
                None => {}
            }
            // A colour change under a run of glyphs waits until it ends.
            if !(green && esc.ends_with('m')) {
                out.push_str(&esc);
            }
            continue;
        }
        if c == '\n' {
            (row, col) = (row + 1, 0);
        } else {
            col += 1;
        }
        // When this letter settles: a little later further down, the rest
        // spread at random, the same each frame.
        let h = (row.wrapping_mul(7919) ^ col.wrapping_mul(104_729)).wrapping_mul(2_654_435_761);
        let at = 0.3 * row as f32 / rows + 0.65 * (h >> 8) as f32 / (1u32 << 24) as f32;
        let mixed = p < at && (c.is_alphanumeric() || c.is_ascii_punctuation()) && (c as u32) < 0x1100;
        if mixed {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            let g = GLYPHS[(*seed % GLYPHS.len() as u64) as usize];
            let (r, gr, b) = if at - p < 0.08 { (190, 255, 200) } else { (0, 200, 70) };
            out.push_str(&style::set_fg_rgb(r, gr, b));
            out.push(g);
            green = true;
        } else {
            if green {
                out.push_str(style::RESET);
                out.push_str(&sgr);
                green = false;
            }
            out.push(c);
        }
    }
    if green {
        out.push_str(style::RESET);
    }
    out
}

fn bridge_file() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".deck").join("bridge")
}

/// Columns at the right end of the top bar that stay orange.
const CAP: u16 = 3;

/// The bridge look for deck's screen, `cols` by `rows`: the top bar, the
/// sidebar, the middle bar on the row above the prompt (`mid`, from 0) and
/// the bottom bar. The top bar leaves holes for a note and the version,
/// `spans` wide; the sidebar for its labels.
fn bridge_plan(cols: u16, rows: u16, mid: u16, (note, version): (u16, u16)) -> bridge::Plan {
    use bridge::{ORANGE, PERI, RED, SIDE};
    let mut p = bridge::Plan { cols, rows, mid, ..bridge::Plan::default() };
    p.parts.push((0, 2, ORANGE, None));
    // The session, the model, the context, the week's limit and the state
    // share what the corners leave above the middle bar.
    let info = bridge::info(2, mid.saturating_sub(2), RED);
    let after = info.last().map_or(2, |&(row, n, ..)| row + n);
    p.parts.extend(info);
    let join = mid.saturating_sub(2).max(after);
    let below = (mid + 2).max(join + 1);
    p.parts.push((join, below - join, ORANGE, None));
    let bottom = rows.saturating_sub(3).max(below);
    if bottom > below {
        p.parts.push((below, bottom - below, PERI, Some("")));
    }
    p.parts.push((bottom, rows.saturating_sub(bottom), ORANGE, None));
    p.holes = bridge::label_holes(&p.parts);
    let x = SIDE + 1;
    p.holes.push((0, x, note.min(cols.saturating_sub(x + CAP + version))));
    p.holes.push((0, cols.saturating_sub(CAP + version), version));
    p.holes.retain(|h| h.2 > 0);
    p
}

/// What the bridge look's sidebar says.
struct Side {
    tag: String,
    model: String,
    ctx: String,
    week: String,
    /// What Claude is doing, a line each.
    state: Vec<String>,
}

/// The sidebar's labels, black on their buttons, right-aligned: each
/// button's on its last row, the state at the foot of the red part. A
/// part without one is written blank in its colour.
fn bridge_labels(parts: &[bridge::Part], side: &Side) -> String {
    let w = bridge::SIDE as usize - 1;
    let line = |row: u16, text: &str, c: bridge::Rgb| {
        let text: String = text.chars().take(w).collect();
        Cursor::at(1, row + 1) + &bridge::on_bar(&format!("{text:>w$} "), c)
    };
    let mut s = String::new();
    for &(row, n, c, label) in parts {
        match label {
            Some("state") => {
                let k = n.min(bridge::STATE) as usize;
                let lines = &side.state[..side.state.len().min(k)];
                let blank = k - lines.len();
                for i in 0..k {
                    let text = if i < blank { "" } else { &lines[i - blank] };
                    s += &line(row + n - k as u16 + i as u16, text, c);
                }
            }
            Some(key) => {
                let text = match key {
                    "tag" => &side.tag,
                    "model" => &side.model,
                    "ctx" => &side.ctx,
                    "week" => &side.week,
                    _ => "",
                };
                s += &line(row + n - 1, text, c);
            }
            None => {}
        }
    }
    s
}

/// The context in use, in tokens and as a share of the window: "103K 10%".
fn context_label(tokens: u64, window: u64) -> String {
    let t = match tokens {
        0 => return String::new(),
        n if n >= 1_000_000 => format!("{}.{}M", n / 1_000_000, n % 1_000_000 / 100_000),
        n if n >= 1000 => format!("{}K", n / 1000),
        n => n.to_string(),
    };
    if window > 0 { format!("{t} {}%", tokens * 100 / window) } else { t }
}

/// The /model popup's row for the model in use, by its name.
fn model_row(id: &str) -> Option<usize> {
    let name = model_name(id);
    MODELS.iter().position(|(n, _)| *n == name)
}

/// The effortLevel in ~/.claude/settings.json, or "" when it sets none.
/// The rows of `fleet --moves` ("name age number text") that belong to
/// `name`, as "number text", folded at `width`.
fn open_rows(rows: &str, name: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for r in rows.lines() {
        let mut parts = r.split_whitespace();
        if parts.next() != Some(name) {
            continue;
        }
        let (Some(_age), Some(n)) = (parts.next(), parts.next()) else { continue };
        let mut line = format!("{n:>2}.");
        for word in parts {
            if line.chars().count() + 1 + word.chars().count() > width.max(20) {
                out.push(std::mem::replace(&mut line, "   ".into()));
            }
            line.push(' ');
            line += word;
        }
        out.push(line);
    }
    out
}

/// The model id in a "/model <id>" line; None for an alias or other text.
/// A text cut to `room` letters, the last one "…" when some were left out.
fn cut(text: &str, room: usize) -> String {
    if text.chars().count() <= room {
        return text.to_string();
    }
    let mut s: String = text.chars().take(room.saturating_sub(1)).collect();
    s.push('…');
    s
}

/// The background tasks for the top bar: "1 bg: spare server".
fn bg_text(bg: &[String]) -> String {
    format!("{} bg: {}", bg.len(), bg.join(", "))
}

/// A background task ended. Inside a turn it joins that turn's prompt.
/// Between turns Claude Code answers it with a turn of its own, so true:
/// deck must start one, or it pauses Claude in the middle of it.
fn task_ended(turns: &mut [Turn], line: &str) -> bool {
    match turns.last_mut().filter(|t| t.answer.is_none()) {
        Some(t) => {
            t.prompt = format!("{}\n{line}", t.prompt);
            false
        }
        None => true,
    }
}

/// The sent prompts Claude runs as its next turn without an echo: Claude
/// Code echoes no new turn that holds a ! command's output, nor the prompts
/// joined to it. None when an echo will come.
fn unechoed(pushed: &mut VecDeque<String>) -> Option<String> {
    if !pushed.iter().any(|p| p.starts_with("<bash-input>")) {
        return None;
    }
    Some(pushed.drain(..).map(|p| shown(&p)).collect::<Vec<_>>().join("\n"))
}

/// How many of the first sent prompts the echoed message holds: Claude Code
/// joins the ones that waited into one message, a line break between them.
fn taken(pushed: &VecDeque<String>, text: &str) -> usize {
    let bare = |s: &str| s.split_whitespace().collect::<String>();
    let (want, mut have) = (bare(text), String::new());
    for (i, p) in pushed.iter().enumerate() {
        have += &bare(p);
        if have == want {
            return i + 1;
        }
        if !want.starts_with(&have) {
            break;
        }
    }
    0
}

fn picked_model(text: &str) -> Option<&str> {
    text.strip_prefix("/model ").map(str::trim).filter(|m| m.starts_with("claude-"))
}

fn settings_effort() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    fs::read_to_string(format!("{home}/.claude/settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["effortLevel"].as_str().map(str::to_string))
        .unwrap_or_default()
}

fn model_name(id: &str) -> String {
    let rest = id.strip_prefix("claude-").unwrap_or(id);
    let mut parts = rest.split('-');
    let Some(family) = parts.next().filter(|f| !f.is_empty()) else { return "Claude".into() };
    let nums: Vec<&str> = parts.take_while(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit())).collect();
    let mut name: String = family[..1].to_uppercase() + &family[1..];
    if !nums.is_empty() {
        name = format!("{name} {}", nums.join("."));
    }
    name
}

/// An answer as the terminal shows it: the HyperList drawing when the user
/// has it on, else tables drawn with lines; then light markdown.
fn render(md: &str, width: usize) -> String {
    draw(md, width, hyperlist)
}

/// The HyperList hook turns a table into Items itself, so it gets the
/// markdown as written. Lines drawn first came back wrapped as Items.
fn draw(md: &str, width: usize, hl: fn(&str, usize) -> Option<String>) -> String {
    let src = md;
    let md = hl(md, width).unwrap_or_else(|| crust::text::format_markdown_tables(md, width));
    let mut out = Vec::new();
    let mut code = false;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
            continue;
        }
        let t = line.trim_start();
        if code {
            out.push(style::fg(line, CODE));
        } else if t.starts_with('#') {
            out.push(style::bold(t.trim_start_matches('#').trim()));
        } else {
            out.push(inline(line));
        }
    }
    link_urls(&out.join("\n"), src)
}

/// Each URL in `text` as an OSC 8 link, so glass opens all of it from any
/// of its rows. The HyperList hook cuts a URL longer than the width over
/// rows: a URL that ends its row goes on at the start of the next one when
/// `src` has the two parts as one URL.
fn link_urls(text: &str, src: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut links: Vec<Vec<(usize, usize, String)>> = vec![Vec::new(); lines.len()];
    let (mut i, mut from) = (0, 0);
    while i < lines.len() {
        let Some(p) = find_url(lines[i], from) else {
            (i, from) = (i + 1, 0);
            continue;
        };
        let mut parts = vec![(i, p, url_end(lines[i], p))];
        let mut url = lines[i][p..parts[0].2].to_string();
        while let Some(&(l, _, e)) = parts.last() {
            let Some(next) = lines.get(l + 1).filter(|_| e == lines[l].len()) else { break };
            let s = next.len() - next.trim_start_matches(' ').len();
            let n = url_end(next, s);
            if n == s || !src.contains(&format!("{url}{}", &next[s..n])) {
                break;
            }
            url.push_str(&next[s..n]);
            parts.push((l + 1, s, n));
        }
        // A comma or full stop right after a URL belongs to the sentence.
        let cut = url.len() - url.trim_end_matches([',', '.', ';', ':', '!', '?']).len();
        url.truncate(url.len() - cut);
        let last = parts.last_mut().unwrap();
        last.2 -= cut.min(last.2 - last.1);
        let (end_line, end) = (last.0, last.2);
        for &(l, s, e) in &parts {
            if e > s {
                links[l].push((s, e, url.clone()));
            }
        }
        // On the URL's own row the search goes on past its start; on the
        // row it ran on to, from its end, since p is a place in another row.
        (i, from) = (end_line, if end_line == i { end.max(p + 1) } else { end });
    }
    let linked: Vec<String> = lines
        .iter()
        .zip(links)
        .map(|(line, ls)| {
            let mut out = String::new();
            let mut at = 0;
            for (s, e, url) in ls {
                out.push_str(&line[at..s]);
                out.push_str(&style::hyperlink(&url, &line[s..e]));
                at = e;
            }
            out.push_str(&line[at..]);
            out
        })
        .collect();
    linked.join("\n")
}

/// Where the next http:// or https:// URL in `s` starts, from byte `from`.
fn find_url(s: &str, from: usize) -> Option<usize> {
    let mut at = from;
    // get(): a place past the end is no URL, never a crash at start.
    while let Some(i) = s.get(at..)?.find("http") {
        let p = at + i;
        if s[p..].starts_with("https://") || s[p..].starts_with("http://") {
            return Some(p);
        }
        at = p + 4;
    }
    None
}

/// Where the URL characters that start at byte `from` of `s` stop.
fn url_end(s: &str, from: usize) -> usize {
    s[from..].find(|c: char| c.is_whitespace() || "\x1b)]>\"'`".contains(c)).map_or(s.len(), |i| from + i)
}

/// `code` and **bold** inside a line.
fn inline(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    loop {
        let tick = rest.find('`').and_then(|i| rest[i + 1..].find('`').map(|j| (i, 1, j)));
        let star = rest.find("**").and_then(|i| rest[i + 2..].find("**").map(|j| (i, 2, j)));
        let Some((i, n, j)) = [tick, star].into_iter().flatten().min_by_key(|m| m.0) else { break };
        let inner = &rest[i + n..i + n + j];
        out.push_str(&rest[..i]);
        out.push_str(&if n == 1 { style::fg(inner, CODE) } else { style::bold(inner) });
        rest = &rest[i + n + j + n..];
    }
    out.push_str(rest);
    out
}

/// Text through the HyperList display hook, when it is installed and on
/// (`/hl`). It wraps at `width` and marks the Items of a wrapped group with
/// "+". Claude Code leaves it to deck (HL_RAW), as twice over it garbles the
/// colour codes of the first pass.
fn hyperlist(md: &str, width: usize) -> Option<String> {
    let home = std::env::var("HOME").ok()?;
    let hook = format!("{home}/.claude/hooks/hyperlist-display-asm");
    if !std::path::Path::new(&hook).exists() || std::path::Path::new(&format!("{home}/.claude/hyperlist-display.off")).exists() {
        return None;
    }
    let mut child = Command::new(hook).env("HL_WIDTH", width.to_string()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let payload = json!({"delta": md, "index": 0, "final": true}).to_string();
    child.stdin.take()?.write_all(payload.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    v["hookSpecificOutput"]["displayContent"].as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_bar_counts_and_names_background_tasks() {
        assert_eq!(bg_text(&["spare server".to_string()]), "1 bg: spare server");
        assert_eq!(bg_text(&["a".to_string(), "b".to_string()]), "2 bg: a, b");
        assert_eq!(cut("1 bg: Wait for the release build", 40), "1 bg: Wait for the release build");
        assert_eq!(cut("1 bg: Wait for the release build", 12), "1 bg: Wait …");
    }

    #[test]
    fn prompts_that_waited_are_read_as_one_message() {
        let q: VecDeque<String> = ["one\n".to_string(), "two".into(), "three".into()].into();
        assert_eq!(taken(&q, "one"), 1);
        assert_eq!(taken(&q, "one\ntwo"), 2);
        assert_eq!(taken(&q, "one\ntwo\nthree\n"), 3);
        assert_eq!(taken(&q, "two"), 0);
        assert_eq!(taken(&q, "one\ntw"), 0);
    }

    use super::*;

    /// The HyperList hook's rows for the source in the test below.
    fn cut_rows(_: &str, _: usize) -> Option<String> {
        Some("See\n  https://example.com/a/very/long/path/t\n  hat/goes/on/and/on/index.html for it.\n  Then https://a.com/x, and\nhttps://b.org\nnext".into())
    }

    #[test]
    fn a_url_the_hook_cut_over_rows_is_one_link() {
        let url = "https://example.com/a/very/long/path/that/goes/on/and/on/index.html";
        let src = format!("See {url} for it. Then https://a.com/x, and\nhttps://b.org\nnext");
        let linked = draw(&src, 40, cut_rows);
        assert_eq!(crust::strip_ansi(&linked), cut_rows("", 0).unwrap());
        assert_eq!(linked.matches(&format!("\x1b]8;;{url}\x1b\\")).count(), 2);
        assert!(linked.contains(&style::hyperlink("https://a.com/x", "https://a.com/x")));
        assert!(linked.contains(&style::hyperlink("https://b.org", "https://b.org")));
    }

    #[test]
    fn mail_is_taken_but_a_phone_command_waits_for_the_hook() {
        let fleet = std::env::temp_dir().join(format!("deck-mail-{}", std::process::id()));
        for (dir, name, text) in [("bus/fw", "1", "read the brief\n"), ("relay/fw", "2", "! rm -rf x"), ("relay/fw", "3", "hi"), ("bus/other", "4", "not yours"), ("relay/fw", ".syncthing.5.tmp", "twice")] {
            fs::create_dir_all(fleet.join(dir)).unwrap();
            fs::write(fleet.join(dir).join(name), text).unwrap();
        }
        assert_eq!(take_mail(&fleet, &["id", "fw"]), vec!["read the brief", "hi"]);
        assert!(fleet.join("relay/fw/2").exists() && fleet.join("bus/other/4").exists());
        assert!(fleet.join("relay/fw/.syncthing.5.tmp").exists());
        assert!(!fleet.join("bus/fw/1").exists());
        assert_eq!(fs::read_to_string(fleet.join("log")).unwrap().lines().count(), 2);
        assert!(take_mail(&fleet, &["fw"]).is_empty());
        fs::remove_dir_all(&fleet).unwrap();
    }

    #[test]
    fn a_deck_built_after_gluon_is_newer() {
        let dir = std::env::temp_dir().join(format!("deck-newer-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (gluon, deck) = (dir.join("gluon"), dir.join("deck"));
        let t = std::time::SystemTime::now();
        fs::File::create(&gluon).unwrap().set_modified(t - Duration::from_secs(60)).unwrap();
        fs::File::create(&deck).unwrap().set_modified(t).unwrap();
        assert!(newer(&deck, &gluon) && !newer(&gluon, &deck));
        assert!(!newer(&dir.join("none"), &gluon));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_long_command_output_shows_its_last_lines() {
        assert_eq!(last_lines("a\nb", 3), "a\nb");
        assert_eq!(last_lines("a\nb\nc", 3), "a\nb\nc");
        assert_eq!(last_lines("a\nb\nc\nd\ne", 3), "… 2 lines before these\nc\nd\ne");
    }

    #[test]
    fn the_log_shows_every_line_of_a_prompt() {
        assert_eq!(crust::strip_ansi(&prompt_lines("1. yes\n\n2. half")), "› 1. yes\n  2. half");
        let long = (1..=12).map(|i| i.to_string()).collect::<Vec<_>>().join("\n");
        let shown = crust::strip_ansi(&prompt_lines(&long));
        assert_eq!(shown.lines().count(), 11);
        assert!(shown.ends_with("… 2 more lines"));
    }

    #[test]
    fn the_bridge_pieces_hold_all_its_colour() {
        // A 174 by 48 screen, the prompt one row high: the middle bar on row 44.
        let plan = bridge_plan(174, 48, 44, (8, 13));
        let c = bridge::picture(&plan, Some((11, 21)));
        let pieces = bridge::pieces(&plan);
        for y in 0..c.h {
            for x in 0..c.w {
                if c.rgba[(y * c.w + x) * 4 + 3] > 0 {
                    let (row, col) = ((y / 21) as u16, (x / 11) as u16);
                    let n = pieces.iter().filter(|q| row >= q.0 && row < q.0 + q.2 && col >= q.1 && col < q.1 + q.3).count();
                    assert_eq!(n, 1, "pixel {x},{y} in {n} pieces");
                }
            }
        }
        // The note after the corner, the version before the orange end;
        // the bottom bar has no holes.
        assert!(plan.holes.contains(&(0, 13, 8)));
        assert!(plan.holes.contains(&(0, 158, 13)));
        assert!(!plan.holes.iter().any(|h| h.0 == 47));
        let side = Side {
            tag: "#FE2O3".into(),
            model: "OPUS 5.5".into(),
            ctx: context_label(103_456, 1_000_000),
            week: "WEEK 3%".into(),
            state: vec!["WORKING".into(), "0:16".into()],
        };
        let labels = crust::strip_ansi(&bridge_labels(&plan.parts, &side));
        for want in ["     #FE2O3 ", "   103K 10% ", "    WEEK 3% ", "    WORKING ", "       0:16 "] {
            assert!(labels.contains(want), "{want:?} in {labels:?}");
        }
        // The state sits at the foot of the red part, right above the
        // curve into the middle bar (rows 42 and 43 are that curve).
        assert!(bridge_labels(&plan.parts, &side).contains(&(Cursor::at(1, 42) + &bridge::on_bar("       0:16 ", bridge::RED))));
    }

    #[test]
    fn a_bang_command_sent_mid_turn_shows_as_the_command() {
        let said = "<bash-input>ls -l</bash-input>\n<bash-stdout>a\nb</bash-stdout>\n".to_string();
        let text = crust::strip_ansi(&waiting_text([said, "!pwd".to_string()].iter(), BLUE));
        assert_eq!(text, "› ! ls -l\n› !pwd");
    }

    #[test]
    fn a_task_that_ends_between_turns_starts_one_and_inside_a_turn_joins_it() {
        let turn = |answer: Option<&str>| Turn { prompt: "p".into(), answer: answer.map(Into::into), said: None, failed: false, log_at: 0, drawn: None, at: 0 };
        assert!(task_ended(&mut [], "· nap ended"));
        assert!(task_ended(&mut [turn(Some("done"))], "· nap ended"));
        let mut open = [turn(None)];
        assert!(!task_ended(&mut open, "· nap ended"));
        assert_eq!(open[0].prompt, "p\n· nap ended");
    }

    #[test]
    fn a_command_still_unread_when_a_turn_ends_starts_the_next_one() {
        let mut q: VecDeque<String> = ["more".to_string()].into();
        assert_eq!(unechoed(&mut q), None);
        assert_eq!(q.len(), 1);
        q.push_front("<bash-input>gh auth</bash-input>\n<bash-stdout>ok</bash-stdout>\n".into());
        assert_eq!(unechoed(&mut q).as_deref(), Some("! gh auth\nmore"));
        assert!(q.is_empty());
    }

    #[test]
    fn a_waiting_prompt_is_drawn() {
        let text = crust::strip_ansi(&waiting_text(["one\ntwo".to_string(), "three".to_string()].iter(), WAIT));
        assert_eq!(text, "› one\n› two\n› three");
    }

    #[test]
    fn up_finds_the_prompts_that_start_as_typed() {
        let h: Vec<String> = ["! a.sh", "hello", "! b.sh", "hi"].map(String::from).to_vec();
        assert_eq!(search(&h, 4, "! ", true), Some(2));
        assert_eq!(search(&h, 2, "! ", true), Some(0));
        assert_eq!(search(&h, 0, "! ", true), None);
        assert_eq!(search(&h, 0, "! ", false), Some(2));
        assert_eq!(search(&h, 2, "! ", false), None);
        assert_eq!(search(&h, 4, "", true), Some(3));
        assert_eq!(search(&h, 3, "", false), None);
    }

    #[test]
    fn a_script_to_run_is_found_in_the_answer() {
        let text = "Fixed.\n\n1. Your move: run `! /tmp/fix.sh`, which prints ok.\n2. Your move: `! /tmp/b.sh`";
        assert_eq!(script_to_run(text), Some("! /tmp/fix.sh"));
        assert_eq!(script_to_run("```bash\n! not this\n```\nand `x != y`"), None);
        assert_eq!(script_to_run("no code here"), None);
    }

    #[test]
    fn after_a_clear_the_pane_starts_at_the_new_part() {
        let last = |text: &str, rows: usize| -> Vec<String> {
            let all: Vec<&str> = text.split('\n').collect();
            all[all.len().saturating_sub(rows)..].iter().map(|l| l.to_string()).collect()
        };
        assert_eq!(last(&afresh("old\nold", "", 3), 3), ["", "", ""]);
        assert_eq!(last(&afresh("old\nold", "new", 3), 3), ["new", "", ""]);
        assert_eq!(last(&afresh("old", "a\nb\nc\nd", 3), 3), ["b", "c", "d"]);
        assert!(afresh("old\nold", "new", 3).starts_with("old\nold\nnew"));
    }

    #[test]
    fn an_answer_ends_with_the_time_it_came() {
        let day = 86_400;
        assert_eq!(stamp(0, day), "");
        assert_eq!(stamp(1000 * day + 60, 1000 * day + 120).len(), 5);
        assert!(stamp(1000 * day, 1003 * day).len() > 8);
        assert_eq!(stamped("one\nshort".into(), "11:42", 12), format!("one\nshort  {}", style::fg("11:42", STAMP)));
        assert_eq!(stamped("a full line.".into(), "11:42", 12), format!("a full line.\n       {}", style::fg("11:42", STAMP)));
        assert_eq!(stamped("as it was".into(), "", 12), "as it was");
    }

    #[test]
    fn two_slashes_are_a_grey_line_as_wide_as_the_pane() {
        let text = crust::strip_ansi(&turn_text(&mut done_turn(0), 12));
        assert_eq!(text, "─".repeat(12));
        assert!(done_file("a/../b-1").ends_with(".deck/done/ab-1"));
    }

    #[test]
    fn history_is_the_projects_own_prompts() {
        let text = [
            r#"{"display":"one","project":"/a"}"#,
            r#"{"display":"other","project":"/b"}"#,
            r#"{"display":"two","project":"/a"}"#,
            r#"{"display":"two","project":"/a"}"#,
            r#"{"display":" ","project":"/a"}"#,
            "cut mid-line",
        ].join("\n");
        assert_eq!(history_in(&text, "/a"), vec!["one", "two"]);
    }

    #[test]
    fn a_shell_log_keeps_only_what_the_command_printed() {
        let raw = "Script started on 2026-10-27 [COMMAND=\"x\"]\nhi\r\n50%\r100%\r\n\x1b[01;34mboot\x1b[0m\r\n\nScript done on 2026-10-27 [COMMAND_EXIT_CODE=\"3\"]\n";
        assert_eq!(typescript(raw), "hi\n100%\nboot");
    }

    #[test]
    fn the_hyperlist_hook_gets_the_table_as_written() {
        let md = "Two.\n\n| # | Question |\n|---|---|\n| 1 | Yes? |";
        let seen = |m: &str, _: usize| Some(if m.contains("|---|") { "raw" } else { "drawn" }.to_string());
        assert_eq!(draw(md, 80, seen), "raw");
        assert!(draw(md, 80, |_, _| None).contains('│'));
    }

    #[test]
    fn the_matrix_decode_keeps_every_line_in_place_and_ends_on_the_text() {
        let text = render("**Bold** words and `code`\n\n- a list item, 42 %\n", 40);
        let mut seed = 7;
        assert_eq!(scramble(&text, 1.0, &mut seed), text);
        let start = scramble(&text, 0.0, &mut seed);
        let plain = |s: &str| crust::strip_ansi(s);
        assert_ne!(plain(&start), plain(&text));
        let widths = |s: &str| plain(s).lines().map(|l| (l.chars().count(), l.matches(' ').count())).collect::<Vec<_>>();
        assert_eq!(widths(&start), widths(&text));
    }

    #[test]
    fn a_url_that_runs_on_to_a_short_row_is_one_link() {
        // The URL starts further in than the row it runs on to is long; deck
        // 0.1.53 looked for the next URL past that row's end and quit.
        let text = "a long prefix of text here https://example.com/abcdefghij\n      oxy/>";
        let src = "a long prefix of text here https://example.com/abcdefghijoxy/>";
        let out = link_urls(text, src);
        assert_eq!(out.matches("https://example.com/abcdefghijoxy/").count(), 2);
    }

    #[test]
    fn model_names() {
        assert_eq!(model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_name("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(model_name(""), "Claude");
    }

    #[test]
    fn the_model_popup_finds_the_version_in_use() {
        assert_eq!(model_row("claude-opus-5-5"), Some(0));
        assert_eq!(model_row("claude-opus-5"), Some(1));
        assert_eq!(model_row("claude-fable-5-2"), Some(5));
        assert_eq!(model_row("claude-fable-5-1"), Some(6));
        assert_eq!(model_row("claude-haiku-4-5-20251001"), None);
    }

    #[test]
    fn inline_marks() {
        assert_eq!(inline("a `b` c"), format!("a {} c", style::fg("b", CODE)));
        assert_eq!(inline("**x** and `y`"), format!("{} and {}", style::bold("x"), style::fg("y", CODE)));
        assert_eq!(inline("one ` alone"), "one ` alone");
    }

    #[test]
    fn a_question_wraps_between_words() {
        assert_eq!(word_wrap("Should deck ring the bell?", 12), vec!["Should deck", "ring the", "bell?"]);
        assert_eq!(word_wrap("one\ntwo", 12), vec!["one", "two"]);
    }

    #[test]
    fn a_long_prompt_takes_more_rows() {
        let input: Vec<char> = "abcdefghij\nxy".chars().collect();
        // Eight columns: "› " and five characters, one column for the cursor.
        let rows = input_rows(&input, 8);
        assert_eq!(rows, vec![(0, 5), (5, 10), (11, 13)]);
        assert_eq!(cursor_at(&rows, &input, 13), (2, 4));
        assert_eq!(cursor_at(&rows, &input, 10), (1, 7));
        assert_eq!(cursor_at(&rows, &input, 5), (1, 2));
        // Up from the end of "xy" lands under it; from the right edge of a
        // wrapped row it stays on that row.
        assert_eq!(at_column(rows[1], &input, 4), 7);
        assert_eq!(at_column(rows[0], &input, 7), 4);
        assert_eq!(input_rows(&[], 8), vec![(0, 0)]);
    }

    #[test]
    fn a_model_line_names_the_model_for_the_bottom_row() {
        assert_eq!(picked_model("/model claude-fable-5-2 "), Some("claude-fable-5-2"));
        assert_eq!(picked_model("/model sonnet"), None);
        assert_eq!(picked_model("say /model claude-fable-5-2"), None);
    }

    #[test]
    fn the_open_popup_lists_this_session_only() {
        let rows = "fw     15m   6  reword the marked lines\nsystem 7h31m  2  restart fleet\nfw      2d   7  a b c";
        assert_eq!(open_rows(rows, "fw", 80), [" 6. reword the marked lines", " 7. a b c"]);
        assert_eq!(open_rows(rows, "fw", 20)[..2], [" 6. reword the", "    marked lines"]);
        assert!(open_rows(rows, "f", 80).is_empty());
    }

    #[test]
    fn an_answer_with_no_prompt_keeps_the_answer_before_it() {
        let turn = |answer: Option<&str>| Turn { prompt: "list them".into(), answer: answer.map(String::from), said: None, failed: false, log_at: 0, drawn: None, at: 0 };
        // The prompt's own answer fills its turn.
        let mut turns = vec![turn(None)];
        assert!(end_turn(&mut turns, "the list".into(), false, 3));
        assert_eq!(turns.len(), 1);
        // An agent reports: Claude Code answers again, with no prompt from deck.
        assert!(end_turn(&mut turns, "the agent is done".into(), false, 3));
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].answer.as_deref(), Some("the list"));
        assert_eq!((turns[1].prompt.as_str(), turns[1].answer.as_deref(), turns[1].log_at), ("", Some("the agent is done"), 3));
        // A turn of its own that says nothing changes nothing.
        assert!(!end_turn(&mut turns, " ".into(), false, 5));
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].answer.as_deref(), Some("the agent is done"));
    }

    #[test]
    fn a_reply_inside_the_turn_shows_under_its_prompt() {
        let mut t = Turn { prompt: "build it\ncan I close chrome?".into(), answer: None, said: Some("Yes, you can.".into()), failed: false, log_at: 0, drawn: None, at: 0 };
        let text = crust::strip_ansi(&turn_text(&mut t, 80));
        assert_eq!(text, "› build it\n› can I close chrome?\n\nYes, you can.\n\n…");
    }

    #[test]
    fn a_reply_a_stop_hook_sent_back_leaves_the_answers() {
        let mut said = Some("- **raw** first answer".to_string());
        assert_eq!(unsay(&mut said, 0).as_deref(), Some("- **raw** first answer"));
        assert_eq!(said, None);
        // An earlier reply in the same turn stays.
        let mut said = Some("Yes, you can.\n\n- **raw** first answer".to_string());
        assert_eq!(unsay(&mut said, "Yes, you can.".len()).as_deref(), Some("- **raw** first answer"));
        assert_eq!(said.as_deref(), Some("Yes, you can."));
    }

    #[test]
    fn the_answers_leave_out_the_ends_of_background_tasks() {
        let mut t = Turn { prompt: "build it\n· nap ended".into(), answer: None, said: None, failed: false, log_at: 0, drawn: None, at: 0 };
        assert_eq!(crust::strip_ansi(&turn_text(&mut t, 80)), "› build it\n\n…");
        let mut t = Turn { prompt: "· nap ended".into(), answer: None, said: None, failed: false, log_at: 0, drawn: None, at: 0 };
        assert_eq!(crust::strip_ansi(&turn_text(&mut t, 80)), "…");
        assert_eq!(crust::strip_ansi(&prompt_lines("build it\n· nap ended")), "› build it\n· nap ended");
    }

    #[test]
    fn a_slow_start_says_what_may_hold_it_up() {
        let now = 10_000_000;
        assert_eq!(reread_text(92_453, now - 200 * 60, now), "Anthropic read 92k tokens anew: none were cached after a 200 min break");
        let warm = slow_text(60, Some((261_402, now - 38 * 60)), Some("All Systems Operational".into()), now);
        assert_eq!(warm, "no start after 60 s · 261k tokens to read · last answer 38 min ago, cache still warm · Anthropic: All Systems Operational");
        let cold = slow_text(61, Some((261_402, now - 2 * 3600)), None, now);
        assert!(cold.contains("120 min ago, cache gone") && cold.ends_with("status page did not answer"));
        assert_eq!(slow_text(60, None, Some("Minor Service Outage".into()), now), "no start after 60 s · Anthropic: Minor Service Outage");
        assert_eq!(session::epoch("2026-12-22T13:31:08.123Z"), Some(1_797_946_268));
    }

    #[test]
    fn a_failed_turn_without_an_answer_says_why() {
        let why = || Some("flagged".to_string());
        assert_eq!(or_why(String::new(), true, why()), "flagged");
        assert_eq!(or_why(String::new(), true, None), "");
        assert_eq!(or_why("Done.".into(), false, why()), "Done.");
    }

    #[test]
    fn the_prompt_breaks_between_words() {
        let rows = |t: &str| input_rows(&t.chars().collect::<Vec<_>>(), 8);
        assert_eq!(rows("aaa bbb ccc"), vec![(0, 4), (4, 8), (8, 11)]);
        // A space at the edge ends its row instead of starting the next.
        assert_eq!(rows("abcde fg"), vec![(0, 6), (6, 8)]);
        assert_eq!(rows("abcdefghij"), vec![(0, 5), (5, 10)]);
    }
}
