//! Minimal Stream Deck / OpenDeck plugin SDK.
//!
//! OpenDeck launches a plugin binary with the standard Stream Deck arguments
//! (`-port`, `-pluginUUID`, `-registerEvent`, `-info`). The plugin connects to
//! `ws://localhost:<port>`, registers itself, then exchanges JSON events.
//!
//! This crate owns the WebSocket on one IO thread. Incoming events arrive on a
//! channel; outgoing events are queued through a cheap, cloneable [`Deck`].

pub mod kwin;
mod resume;
use resume::Resume;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};

/// Launch arguments passed by OpenDeck.
#[derive(Debug, Clone, Default)]
pub struct Args {
    pub port: u16,
    pub plugin_uuid: String,
    pub register_event: String,
    pub info: Value,
}

impl Args {
    pub fn parse() -> Args {
        let mut args = Args::default();
        let mut it = std::env::args().skip(1);
        while let Some(flag) = it.next() {
            let value = it.next().unwrap_or_default();
            match flag.as_str() {
                "-port" => args.port = value.parse().unwrap_or(0),
                "-pluginUUID" => args.plugin_uuid = value,
                "-registerEvent" => args.register_event = value,
                "-info" => args.info = serde_json::from_str(&value).unwrap_or(Value::Null),
                _ => {}
            }
        }
        args
    }
}

/// Handle for sending events to OpenDeck. Clone freely, send from any thread.
#[derive(Clone)]
pub struct Deck {
    tx: Sender<String>,
    /// Wakes the IO thread, which otherwise sleeps until OpenDeck sends something.
    wake: Arc<UnixStream>,
    pub plugin_uuid: String,
}

impl Deck {
    /// For tests: a Deck without OpenDeck, and the messages sent to it.
    pub fn unconnected() -> (Deck, Receiver<String>) {
        let (tx, sent) = mpsc::channel();
        let (wake, _) = UnixStream::pair().unwrap();
        (Deck { tx, wake: Arc::new(wake), plugin_uuid: String::new() }, sent)
    }

    pub fn send(&self, v: Value) {
        if self.tx.send(v.to_string()).is_ok() {
            // Non-blocking: if the pipe is full a wake-up is already pending.
            let _ = (&*self.wake).write(&[1]);
        }
    }

    pub fn set_image(&self, context: &Value, image: &str) {
        self.send(json!({"event": "setImage", "context": context, "payload": {"image": image, "target": 0}}));
    }

    pub fn set_title(&self, context: &Value, title: &str) {
        self.send(json!({"event": "setTitle", "context": context, "payload": {"title": title, "target": 0}}));
    }

    pub fn set_feedback(&self, context: &Value, payload: Value) {
        self.send(json!({"event": "setFeedback", "context": context, "payload": payload}));
    }

    pub fn set_feedback_layout(&self, context: &Value, layout: &str) {
        self.send(json!({"event": "setFeedbackLayout", "context": context, "payload": {"layout": layout}}));
    }

    pub fn set_settings(&self, context: &Value, settings: &Value) {
        self.send(json!({"event": "setSettings", "context": context, "payload": settings}));
    }

    /// Settings shared by all keys of the plugin. OpenDeck answers the first of
    /// these with `didReceiveGlobalSettings`.
    pub fn get_global_settings(&self) {
        self.send(json!({"event": "getGlobalSettings", "context": self.plugin_uuid}));
    }

    pub fn set_global_settings(&self, settings: &Value) {
        self.send(json!({"event": "setGlobalSettings", "context": self.plugin_uuid, "payload": settings}));
    }

    pub fn send_to_pi(&self, context: &Value, action: &str, payload: Value) {
        self.send(json!({"event": "sendToPropertyInspector", "context": context, "action": action, "payload": payload}));
    }

    pub fn show_alert(&self, context: &Value) {
        self.send(json!({"event": "showAlert", "context": context}));
    }

    pub fn show_ok(&self, context: &Value) {
        self.send(json!({"event": "showOk", "context": context}));
    }

    /// Open a web page in the browser.
    pub fn open_url(&self, url: &str) {
        self.send(json!({"event": "openUrl", "payload": {"url": url}}));
    }

    pub fn log(&self, message: &str) {
        eprintln!("{message}");
        self.send(json!({"event": "logMessage", "payload": {"message": message}}));
    }
}

/// Connect to OpenDeck, register, and start the IO thread.
///
/// Returns the outgoing handle and a receiver of incoming events. When OpenDeck
/// closes the connection the process exits, as Stream Deck plugins are expected to.
pub fn connect(args: &Args) -> Result<(Deck, Receiver<Value>), Box<dyn std::error::Error>> {
    let stream = TcpStream::connect(("127.0.0.1", args.port))?;
    stream.set_nodelay(true)?;
    let url = format!("ws://localhost:{}", args.port);
    let (mut ws, _) = tungstenite::client::client(url.as_str(), Resume(stream)).map_err(|e| e.to_string())?;
    ws.send(Message::text(json!({"event": args.register_event, "uuid": args.plugin_uuid}).to_string()))?;
    // Reads only start once the socket has data; the timeout just ends a burst
    // (or a frame that arrives in pieces) without blocking writes for long.
    ws.get_ref().0.set_read_timeout(Some(Duration::from_millis(8)))?;

    let (out_tx, out_rx) = mpsc::channel::<String>();
    let (in_tx, in_rx) = mpsc::channel::<Value>();
    let (wake_rx, wake_tx) = UnixStream::pair()?;
    wake_rx.set_nonblocking(true)?;
    wake_tx.set_nonblocking(true)?;
    std::thread::Builder::new().name("deck-io".into()).spawn(move || io_loop(ws, wake_rx, out_rx, in_tx))?;

    Ok((Deck { tx: out_tx, wake: Arc::new(wake_tx), plugin_uuid: args.plugin_uuid.clone() }, in_rx))
}

/// How long the IO thread sleeps when nothing happens; it also bounds how late
/// a suspend/resume is noticed.
const IDLE_WAIT_MS: i32 = 2000;

/// Sleep until the socket has data, a message was queued, or the idle wait ends.
/// Returns whether the socket is readable.
fn wait(sock: &TcpStream, wake: &UnixStream) -> bool {
    let mut fds = [
        libc::pollfd { fd: sock.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: wake.as_raw_fd(), events: libc::POLLIN, revents: 0 },
    ];
    // SAFETY: fds is a valid array of two pollfd structs for the duration of the call.
    let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, IDLE_WAIT_MS) };
    if n <= 0 {
        return false; // timeout, or interrupted (EINTR): just go round again
    }
    if fds[1].revents != 0 {
        let mut buf = [0u8; 64];
        while matches!((&*wake).read(&mut buf), Ok(n) if n > 0) {}
    }
    // Errors and hang-ups count as readable, so the read below reports them.
    fds[0].revents != 0
}

fn io_loop(mut ws: WebSocket<Resume<TcpStream>>, wake: UnixStream, out_rx: Receiver<String>, in_tx: Sender<Value>) {
    let mut wall = std::time::SystemTime::now();
    let mut mono = std::time::Instant::now();
    loop {
        if mono.elapsed() >= Duration::from_secs(1) {
            if wall.elapsed().unwrap_or_default() > mono.elapsed() + Duration::from_secs(3) {
                let _ = in_tx.send(json!({"event":"systemDidWakeUp"}));
            }
            wall = std::time::SystemTime::now();
            mono = std::time::Instant::now();
        }
        // tungstenite may already hold a complete frame from the last read, so
        // read until the socket runs dry before waiting again.
        let mut readable = wait(&ws.get_ref().0, &wake);
        while readable {
            match ws.read() {
                Ok(Message::Text(text)) => {
                    if let Ok(v) = serde_json::from_str::<Value>(text.as_str())
                        && in_tx.send(v).is_err()
                    {
                        std::process::exit(0);
                    }
                }
                Ok(Message::Close(_)) => std::process::exit(0),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    readable = false
                }
                Err(e) => {
                    eprintln!("websocket closed: {e}");
                    std::process::exit(0);
                }
            }
        }
        while let Ok(msg) = out_rx.try_recv() {
            if let Err(e) = ws.send(Message::text(msg)) {
                eprintln!("websocket send failed: {e}");
                std::process::exit(0);
            }
        }
    }
}

/// Small helpers for reading event fields.
pub trait EventExt {
    fn event(&self) -> &str;
    fn action(&self) -> &str;
    fn context(&self) -> Value;
    fn settings(&self) -> Value;
    fn controller(&self) -> &str;
}

impl EventExt for Value {
    fn event(&self) -> &str {
        self["event"].as_str().unwrap_or("")
    }
    fn action(&self) -> &str {
        self["action"].as_str().unwrap_or("")
    }
    fn context(&self) -> Value {
        self["context"].clone()
    }
    fn settings(&self) -> Value {
        match &self["payload"]["settings"] {
            Value::Object(_) => self["payload"]["settings"].clone(),
            _ => json!({}),
        }
    }
    fn controller(&self) -> &str {
        self["payload"]["controller"].as_str().unwrap_or("Keypad")
    }
}

/// A key's or dial's context as text, to find it by.
pub fn key(ctx: &Value) -> String {
    match ctx {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Escape text for inclusion in SVG/XML.
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// Turn an SVG document into a `data:` URI usable with `setImage`/`setFeedback`.
pub fn svg_data_uri(svg: &str) -> String {
    use base64_lite::encode;
    format!("data:image/svg+xml;base64,{}", encode(svg.as_bytes()))
}

/// Tiny base64 encoder so the SDK has no extra dependency.
pub mod base64_lite {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    pub fn encode(input: &[u8]) -> String {
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
            out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
        }
        out
    }
}

pub fn accent(s: &Value) -> Option<&str> {
    let c = s["accent"].as_str()?;
    (c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())).then_some(c)
}
pub fn style(mut svg: String, s: &Value) -> String {
    if let Some(c) = accent(s) {
        svg = frame(svg, c);
    }
    let font = match s["font"].as_str() {
        Some("mono") => "Noto Sans Mono",
        Some("sans") => "Noto Sans",
        _ => return svg,
    };
    svg.replace("font-family=\"Noto Sans,", &format!("font-family=\"{font},"))
        .replace("font-family=\"Noto Sans\"", &format!("font-family=\"{font}\""))
}
pub fn frame(mut svg: String, c: &str) -> String {
    if let Some(i) = svg.rfind("</svg>") {
        svg.insert_str(i, &format!(r#"<rect x="3" y="3" width="138" height="138" rx="14" fill="none" stroke="{c}" stroke-width="5"/>"#));
    }
    svg
}
pub fn strip(mut fb: Value, s: &Value) -> Value {
    if let Some(c) = accent(s) {
        for k in ["title", "label", "name", "title0", "title1"] {
            if fb[k].is_object() {
                fb[k]["color"] = json!(c);
            }
        }
    }
    fb
}

/// Work from the home folder instead of the plugin's own folder. OpenDeck
/// starts plugins inside their install folder, which reinstalling replaces;
/// a program a plugin started (a terminal, an app) would be left in a folder
/// that no longer exists, and some tools then fail ("getcwd: cannot access
/// parent directories"). Call at the start of `main`.
pub fn leave_plugin_dir() {
    if let Some(home) = std::env::var_os("HOME") {
        let _ = std::env::set_current_dir(home);
    }
}
/// The folder for short-lived files that only this user can reach. `None` without
/// one: the shared /tmp is no place for a script that KWin will run.
pub fn runtime_dir() -> Option<PathBuf> {
    let own = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute());
    // SAFETY: getuid has no conditions and can't fail.
    own.or_else(|| Some(PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() })))).filter(|p| p.is_dir())
}
/// `XDG_STATE_HOME`, or ~/.local/state.
pub fn state_home() -> PathBuf {
    let own = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    own.unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"))
}
/// Create a folder of ours, readable only by this user.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}
/// Make a helper program end when this plugin does, also when the plugin is killed
/// (as a reload does). Otherwise the helper stays behind. Linux ties this to the
/// thread that starts the helper, so start it from one that lives as long as the plugin.
pub fn end_with_plugin(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    let parent = std::process::id();
    // SAFETY: only prctl and getppid run between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(std::io::ErrorKind::BrokenPipe.into()); // the plugin has ended
            }
            Ok(())
        });
    }
}
/// A command that starts `program` in a systemd scope of its own. Without this, an app
/// opened from a key belongs to OpenDeck's service and is closed when OpenDeck restarts.
/// Runs `program` directly where systemd-run or the program itself isn't found.
pub fn separate_command(program: &str) -> std::process::Command {
    let found = |p: &str| match p.contains('/') {
        true => std::path::Path::new(p).is_file(),
        false => std::env::var_os("PATH").is_some_and(|v| std::env::split_paths(&v).any(|d| d.join(p).is_file())),
    };
    if !found("/usr/bin/systemd-run") || !found(program) {
        return std::process::Command::new(program);
    }
    let mut cmd = std::process::Command::new("/usr/bin/systemd-run");
    cmd.args(["--user", "--scope", "--collect", "--quiet", "--slice=app.slice", "--", program]);
    cmd
}
