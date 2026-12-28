//! fakedeck — a test harness that plays OpenDeck's side of the plugin protocol.
//!
//! It launches a plugin binary the way OpenDeck does, feeds it events from a
//! small script, prints what the plugin sends back, and renders touch-strip
//! feedback with the same renderer OpenDeck uses (streamdeck-strip-render), so
//! plugins can be checked without the hardware.
//!
//! Usage: fakedeck [--allow-shell] <plugin.sdPlugin dir> <script file> [output dir]
//!
//! It runs the plugin, and with --allow-shell the script's own commands, as you.
//! So use only plugins and scripts you trust.
//!
//! Script commands (one per line, `#` comments):
//!   appear <Encoder|Keypad> <ctx> <action-uuid> [settings-json]
//!   disappear <ctx>
//!   rotate <ctx> <ticks>          dialdown <ctx>          keydown <ctx>
//!   tap <ctx> [hold]              pi <ctx>                settings <ctx> <json>
//!   hold <ctx> [ms]               (long press of a dial or key, default 800 ms)
//!   press <ctx>                   release <ctx>           (for other things in between)
//!   toplugin <ctx> <json>         sleep <ms>              snap <ctx> <name>
//!   run <shell command>           (e.g. to focus a window; needs --allow-shell)
//!   wake                          (what deck-sdk reports after a suspend)

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};
use streamdeck_strip_render::strip_renderer::StripRenderer;
use tungstenite::Message;

struct Ctx {
    action: String,
    controller: String,
    settings: Value,
    strip: Option<StripRenderer>,
    key_image: Option<String>,
}

type Socket = tungstenite::WebSocket<TcpStream>;
type Ctxs = HashMap<String, Ctx>;

/// How long the plugin may take to connect.
const START_LIMIT: Duration = Duration::from_secs(10);

/// The plugin's process. It ends with this, however fakedeck ends.
struct Plugin(Child);
impl Drop for Plugin {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn main() {
    let (flags, args): (Vec<String>, Vec<String>) = std::env::args().skip(1).partition(|a| a.starts_with("--"));
    if !(2..=3).contains(&args.len()) || flags.iter().any(|f| f != "--allow-shell") {
        eprintln!("usage: fakedeck [--allow-shell] <plugin dir> <script> [out dir]");
        std::process::exit(2);
    }
    let out = args.get(2).map_or(".", String::as_str);
    if let Err(e) = run(Path::new(&args[0]), Path::new(&args[1]), Path::new(out), !flags.is_empty()) {
        eprintln!("fakedeck: {e}");
        std::process::exit(1);
    }
}

fn run(plugin_dir: &Path, script: &Path, out_dir: &Path, allow_shell: bool) -> Result<(), String> {
    let script = std::fs::read_to_string(script).map_err(|e| format!("{}: {e}", script.display()))?;
    let lines = commands(&script, allow_shell)?;
    let plugin_dir = plugin_dir.canonicalize().map_err(|e| format!("{}: {e}", plugin_dir.display()))?;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let manifest = std::fs::read(plugin_dir.join("manifest.json")).map_err(|e| format!("manifest.json: {e}"))?;
    let manifest: Value = serde_json::from_slice(&manifest).map_err(|e| format!("manifest.json: {e}"))?;

    let (_plugin, ws) = start(&plugin_dir, &manifest)?;
    let mut deck = Deck { ws, ctxs: HashMap::new(), plugin_dir, manifest, out_dir: out_dir.into() };
    for (number, line) in lines {
        println!(">> {line}");
        deck.command(line).and_then(|()| deck.pump(30)).map_err(|e| format!("line {number}, \"{line}\": {e}"))?;
    }
    deck.pump(200)
}

/// The script's commands with their line numbers. Shell commands are refused
/// here, before anything runs.
fn commands(script: &str, allow_shell: bool) -> Result<Vec<(usize, &str)>, String> {
    let lines: Vec<_> =
        script.lines().map(str::trim).enumerate().map(|(i, l)| (i + 1, l)).filter(|(_, l)| !l.is_empty() && !l.starts_with('#')).collect();
    match lines.iter().find(|(_, l)| l.split(' ').next() == Some("run")) {
        Some((i, l)) if !allow_shell => {
            Err(format!("line {i}, \"{l}\": this runs a shell command. Add --allow-shell if you trust the script."))
        }
        _ => Ok(lines),
    }
}

/// Launch the plugin as OpenDeck does, and wait until it has registered.
fn start(plugin_dir: &Path, manifest: &Value) -> Result<(Plugin, Socket), String> {
    let text = |e: std::io::Error| e.to_string();
    let uuid = plugin_dir.file_name().unwrap_or_default().to_string_lossy().to_string();
    let code = manifest["CodePathLin"].as_str().ok_or("manifest.json has no CodePathLin")?;
    let listener = TcpListener::bind("127.0.0.1:0").map_err(text)?;
    let port = listener.local_addr().map_err(text)?.port();
    let info = json!({"application": {"platform": "linux", "version": "fakedeck"}, "plugin": {"uuid": uuid, "version": manifest["Version"]},
        "devices": [{"id": "fake", "name": "Stream Deck Plus", "size": {"rows": 2, "columns": 4}, "type": 7}]});
    let child = Command::new(plugin_dir.join(code))
        .current_dir(plugin_dir)
        .args(["-port", &port.to_string(), "-pluginUUID", &uuid, "-registerEvent", "registerPlugin", "-info", &info.to_string()])
        .spawn()
        .map_err(|e| format!("{code}: {e}"))?;
    let mut plugin = Plugin(child);

    listener.set_nonblocking(true).map_err(text)?;
    let since = Instant::now();
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
        if let Some(status) = plugin.0.try_wait().map_err(text)? {
            return Err(format!("the plugin ended before it connected ({status})"));
        }
        if since.elapsed() > START_LIMIT {
            return Err("the plugin didn't connect".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    stream.set_nonblocking(false).map_err(text)?;
    stream.set_read_timeout(Some(START_LIMIT)).map_err(text)?;
    let mut ws = tungstenite::accept(stream).map_err(|e| format!("the plugin's connection: {e}"))?;
    let reg = ws.read().map_err(|e| format!("the plugin didn't register: {e}"))?;
    println!("<< {}", reg.to_text().unwrap_or(""));
    ws.get_ref().set_read_timeout(Some(Duration::from_millis(5))).map_err(text)?;
    Ok((plugin, ws))
}

struct Deck {
    ws: Socket,
    ctxs: Ctxs,
    plugin_dir: PathBuf,
    manifest: Value,
    out_dir: PathBuf,
}
impl Deck {
    fn send(&mut self, v: Value) -> Result<(), String> {
        self.ws.send(Message::text(v.to_string())).map_err(|e| format!("the plugin doesn't listen: {e}"))
    }
    /// Take what the plugin sends for `ms`.
    fn pump(&mut self, ms: u64) -> Result<(), String> {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            match self.ws.read() {
                Ok(Message::Text(t)) => handle_plugin_msg(t.as_str(), &mut self.ctxs, &self.plugin_dir),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(format!("the plugin has gone: {e}")),
            }
        }
        Ok(())
    }
    fn ctx(&mut self, id: &str) -> Result<&mut Ctx, String> {
        self.ctxs.get_mut(id).ok_or_else(|| format!("nothing called \"{id}\" has appeared"))
    }
    fn event(&mut self, name: &str, id: &str, payload: Value) -> Result<(), String> {
        let c = self.ctx(id)?;
        let mut p = json!({"controller": c.controller, "settings": c.settings, "coordinates": {"row": 0, "column": 0}});
        if let (Value::Object(m), Value::Object(extra)) = (&mut p, payload) {
            m.extend(extra);
        }
        let e = json!({"event": name, "action": c.action, "context": id, "device": "fake", "payload": p});
        self.send(e)
    }
    fn command(&mut self, line: &str) -> Result<(), String> {
        let mut parts = line.splitn(5, ' ');
        let cmd = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        let arg = |i: usize| rest.get(i).copied().ok_or("something is missing after the command");
        let number = |s: &str| s.parse::<u64>().map_err(|_| format!("\"{s}\" is not a number"));
        let object = |s: &str| serde_json::from_str::<Value>(s).map_err(|e| format!("not JSON: {e}"));
        match cmd {
            "appear" => {
                let (controller, id, action) = (arg(0)?, arg(1)?, arg(2)?);
                let settings = rest.get(3).map_or(Ok(json!({})), |s| object(s))?;
                let known = self.manifest["Actions"].as_array().and_then(|l| l.iter().find(|a| a["UUID"] == action));
                let strip = if controller == "Encoder" {
                    let act = known.ok_or("the manifest has no such action")?;
                    load_layout(&self.plugin_dir, act["Encoder"]["layout"].as_str().unwrap_or("$X1"))
                } else {
                    None
                };
                self.ctxs.insert(id.into(), Ctx { action: action.into(), controller: controller.into(), settings, strip, key_image: None });
                self.event("willAppear", id, json!({}))
            }
            "disappear" => self.event("willDisappear", arg(0)?, json!({})),
            "rotate" => {
                let ticks: i64 = arg(1)?.parse().map_err(|_| "the ticks are not a number")?;
                self.event("dialRotate", arg(0)?, json!({"ticks": ticks, "pressed": false}))
            }
            "dialdown" => {
                self.event("dialDown", arg(0)?, json!({}))?;
                self.event("dialUp", arg(0)?, json!({}))
            }
            "keydown" => {
                self.event("keyDown", arg(0)?, json!({}))?;
                self.event("keyUp", arg(0)?, json!({}))
            }
            "press" | "release" | "hold" => {
                let id = arg(0)?;
                let (down, up) = if self.ctx(id)?.controller == "Encoder" { ("dialDown", "dialUp") } else { ("keyDown", "keyUp") };
                if cmd != "release" {
                    self.event(down, id, json!({}))?;
                }
                if cmd == "hold" {
                    self.pump(rest.get(1).map_or(Ok(800), |m| number(m))?)?;
                }
                if cmd != "press" { self.event(up, id, json!({})) } else { Ok(()) }
            }
            "tap" => self.event("touchTap", arg(0)?, json!({"tapPos": [100, 50], "hold": rest.get(1) == Some(&"hold")})),
            "pi" => {
                let action = self.ctx(arg(0)?)?.action.clone();
                self.send(json!({"event": "propertyInspectorDidAppear", "action": action, "context": arg(0)?, "device": "fake"}))
            }
            "settings" => {
                self.ctx(arg(0)?)?.settings = object(&rest[1..].join(" "))?;
                self.event("didReceiveSettings", arg(0)?, json!({}))
            }
            "toplugin" => {
                let action = self.ctx(arg(0)?)?.action.clone();
                self.send(json!({"event": "sendToPlugin", "action": action, "context": arg(0)?, "payload": object(&rest[1..].join(" "))?}))
            }
            "wake" => self.send(json!({"event": "systemDidWakeUp"})),
            "sleep" => self.pump(number(arg(0)?)?),
            "snap" => {
                self.pump(50)?;
                let path = self.out_dir.join(arg(1)?);
                snap(self.ctx(arg(0)?)?, &path)
            }
            // `commands` has checked that this is allowed.
            "run" => {
                let status = Command::new("sh").arg("-c").arg(rest.join(" ")).status();
                println!("   (exit {:?})", status.map(|s| s.code()));
                Ok(())
            }
            _ => Err("unknown command".into()),
        }
    }
}

fn load_layout(plugin_dir: &Path, layout: &str) -> Option<StripRenderer> {
    if layout.starts_with('$') {
        println!("   (built-in layout {layout} not emulated)");
        return None;
    }
    let text = std::fs::read_to_string(plugin_dir.join(layout)).expect("layout file");
    match streamdeck_strip_render::get_incremental_renderer(text, None) {
        Ok(r) => Some(r),
        Err(e) => {
            println!("!! layout rejected by OpenDeck's renderer: {e}");
            None
        }
    }
}

fn handle_plugin_msg(text: &str, ctxs: &mut HashMap<String, Ctx>, plugin_dir: &Path) {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let event = v["event"].as_str().unwrap_or("");
    let ctx = v["context"].as_str().unwrap_or("").to_string();
    let mut shown = text.to_string();
    if shown.len() > 300 {
        // Hide long data URIs.
        let mut s = v.clone();
        shorten(&mut s);
        shown = s.to_string();
    }
    println!("<< {shown}");
    let Some(c) = ctxs.get_mut(&ctx) else { return };
    match event {
        "setFeedback" => {
            if let Some(r) = &mut c.strip
                && let Err(e) = r.set_feedback(v["payload"].clone())
            {
                println!("!! setFeedback error: {e}");
            }
        }
        "setFeedbackLayout" => {
            c.strip = load_layout(plugin_dir, v["payload"]["layout"].as_str().unwrap_or(""));
        }
        "setImage" => c.key_image = v["payload"]["image"].as_str().map(String::from),
        "setSettings" => c.settings = v["payload"].clone(),
        _ => {}
    }
}

fn shorten(v: &mut Value) {
    match v {
        Value::String(s) if s.len() > 120 => *s = format!("{}…({} bytes)", s.chars().take(60).collect::<String>(), s.len()),
        Value::Object(m) => m.values_mut().for_each(shorten),
        Value::Array(a) => a.iter_mut().for_each(shorten),
        _ => {}
    }
}

fn snap(c: &mut Ctx, path: &Path) -> Result<(), String> {
    let png = path.with_extension("png");
    if let Some(r) = &mut c.strip {
        r.get_image().save(&png).map_err(|e| e.to_string())?;
        println!("   saved strip render {}", png.display());
    } else if let Some(uri) = &c.key_image {
        let (head, data) = uri.split_once(',').ok_or("the key's image is not a data URI")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| format!("the key's image: {e}"))?;
        if head.contains("svg") {
            std::fs::write(path.with_extension("svg"), &bytes).map_err(|e| e.to_string())?;
            let mut opt = resvg::usvg::Options::default();
            opt.fontdb_mut().load_system_fonts();
            let tree = resvg::usvg::Tree::from_data(&bytes, &opt).map_err(|e| format!("the key's image: {e}"))?;
            let s = tree.size();
            let mut pm = resvg::tiny_skia::Pixmap::new(s.width() as u32, s.height() as u32).ok_or("the key's image has no size")?;
            resvg::render(&tree, resvg::tiny_skia::Transform::default(), &mut pm.as_mut());
            pm.save_png(&png).map_err(|e| e.to_string())?;
        } else {
            std::fs::write(&png, bytes).map_err(|e| e.to_string())?;
        }
        println!("   saved key image {}", png.display());
    } else {
        println!("   nothing to snap yet");
    }
    Ok(())
}

#[test]
fn shell_commands_need_a_flag() {
    let script = "# run this\nwake\n\n run touch /tmp/x\n";
    assert!(commands(script, false).unwrap_err().starts_with("line 4,"));
    assert_eq!(commands(script, true).unwrap(), [(2, "wake"), (4, "run touch /tmp/x")]);
    assert_eq!(commands("wake\nrunning", false).unwrap().len(), 2);
}

/// Stand-ins for a plugin: one that ends, and one that never connects but ends with fakedeck.
#[test]
fn a_plugin_that_does_not_start() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("fakedeck-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (exe, script) = (dir.join("p"), dir.join("s.txt"));
    std::fs::write(&exe, "#!/bin/sh\nexit 3\n").unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&script, "wake").unwrap();
    std::fs::write(dir.join("manifest.json"), "{").unwrap();
    assert!(run(&dir, &script, &dir, false).unwrap_err().starts_with("manifest.json"));
    std::fs::write(dir.join("manifest.json"), r#"{"CodePathLin": "p"}"#).unwrap();
    let e = run(&dir, &script, &dir, false).unwrap_err();
    assert!(e.contains("ended before it connected"), "{e}");
    std::fs::remove_dir_all(dir).unwrap();

    let child = Command::new("sleep").arg("30").spawn().unwrap();
    let id = child.id();
    drop(Plugin(child));
    assert!(!Path::new(&format!("/proc/{id}")).exists());
}
