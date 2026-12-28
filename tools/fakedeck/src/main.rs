//! fakedeck — a test harness that plays OpenDeck's side of the plugin protocol.
//!
//! It launches a plugin binary the way OpenDeck does, feeds it events from a
//! small script, prints what the plugin sends back, and renders touch-strip
//! feedback with the same renderer OpenDeck uses (streamdeck-strip-render), so
//! plugins can be checked without the hardware.
//!
//! Usage: fakedeck <plugin.sdPlugin dir> <script file> [output dir]
//!
//! Script commands (one per line, `#` comments):
//!   appear <Encoder|Keypad> <ctx> <action-uuid> [settings-json]
//!   disappear <ctx>
//!   rotate <ctx> <ticks>          dialdown <ctx>          keydown <ctx>
//!   tap <ctx> [hold]              pi <ctx>                settings <ctx> <json>
//!   hold <ctx> [ms]               (long press of a dial or key, default 800 ms)
//!   press <ctx>                   release <ctx>           (for other things in between)
//!   toplugin <ctx> <json>         sleep <ms>              snap <ctx> <name>
//!   run <shell command>           (runs a command, e.g. to focus a window)
//!   wake                          (what deck-sdk reports after a suspend)

use std::collections::HashMap;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: fakedeck <plugin dir> <script> [out dir]");
        std::process::exit(2);
    }
    let plugin_dir = PathBuf::from(&args[1]).canonicalize().expect("plugin dir");
    let script = std::fs::read_to_string(&args[2]).expect("read script");
    let out_dir = PathBuf::from(args.get(3).cloned().unwrap_or_else(|| ".".into()));
    std::fs::create_dir_all(&out_dir).ok();

    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(plugin_dir.join("manifest.json")).expect("manifest")).expect("manifest json");
    let uuid = plugin_dir.file_name().unwrap().to_string_lossy().to_string();
    let code = manifest["CodePathLin"].as_str().expect("CodePathLin");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let info = json!({"application": {"platform": "linux", "version": "fakedeck"}, "plugin": {"uuid": uuid, "version": manifest["Version"]},
        "devices": [{"id": "fake", "name": "Stream Deck Plus", "size": {"rows": 2, "columns": 4}, "type": 7}]});
    let mut child = Command::new(plugin_dir.join(code))
        .current_dir(&plugin_dir)
        .args(["-port", &port.to_string(), "-pluginUUID", &uuid, "-registerEvent", "registerPlugin", "-info", &info.to_string()])
        .spawn()
        .expect("spawn plugin");

    let (stream, _) = listener.accept().unwrap();
    let mut ws = tungstenite::accept(stream).unwrap();
    let reg = ws.read().unwrap();
    println!("<< {}", reg.to_text().unwrap_or(""));
    ws.get_ref().set_read_timeout(Some(Duration::from_millis(5))).unwrap();

    let mut ctxs: HashMap<String, Ctx> = HashMap::new();

    let pump = |ws: &mut tungstenite::WebSocket<std::net::TcpStream>, ctxs: &mut HashMap<String, Ctx>, ms: u64| {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            match ws.read() {
                Ok(Message::Text(t)) => handle_plugin_msg(t.as_str(), ctxs, &plugin_dir),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(e) => {
                    println!("!! connection error: {e}");
                    return;
                }
            }
        }
    };

    for raw in script.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        println!(">> {line}");
        let mut parts = line.splitn(5, ' ');
        let cmd = parts.next().unwrap();
        let rest: Vec<&str> = parts.collect();
        let send = |ws: &mut tungstenite::WebSocket<std::net::TcpStream>, v: Value| {
            ws.send(Message::text(v.to_string())).unwrap();
        };
        let ev = |ctxs: &HashMap<String, Ctx>, name: &str, ctx: &str, payload: Value| {
            let c = &ctxs[ctx];
            let mut p = json!({"controller": c.controller, "settings": c.settings, "coordinates": {"row": 0, "column": 0}});
            if let (Value::Object(m), Value::Object(extra)) = (&mut p, payload) {
                m.extend(extra);
            }
            json!({"event": name, "action": c.action, "context": ctx, "device": "fake", "payload": p})
        };
        match cmd {
            "appear" => {
                let (controller, ctx, action) = (rest[0], rest[1], rest[2]);
                let settings: Value = rest.get(3).and_then(|s| serde_json::from_str(s).ok()).unwrap_or(json!({}));
                let strip = if controller == "Encoder" {
                    let act = manifest["Actions"].as_array().unwrap().iter().find(|a| a["UUID"] == action).expect("action in manifest");
                    load_layout(&plugin_dir, act["Encoder"]["layout"].as_str().unwrap_or("$X1"))
                } else {
                    None
                };
                ctxs.insert(ctx.into(), Ctx { action: action.into(), controller: controller.into(), settings, strip, key_image: None });
                let e = ev(&ctxs, "willAppear", ctx, json!({}));
                send(&mut ws, e);
            }
            "disappear" => {
                let e = ev(&ctxs, "willDisappear", rest[0], json!({}));
                send(&mut ws, e);
            }
            "rotate" => {
                let e = ev(&ctxs, "dialRotate", rest[0], json!({"ticks": rest[1].parse::<i64>().unwrap(), "pressed": false}));
                send(&mut ws, e);
            }
            "dialdown" => {
                let e = ev(&ctxs, "dialDown", rest[0], json!({}));
                send(&mut ws, e);
                let e = ev(&ctxs, "dialUp", rest[0], json!({}));
                send(&mut ws, e);
            }
            "keydown" => {
                let e = ev(&ctxs, "keyDown", rest[0], json!({}));
                send(&mut ws, e);
                let e = ev(&ctxs, "keyUp", rest[0], json!({}));
                send(&mut ws, e);
            }
            "press" | "release" => {
                let dial = ctxs[rest[0]].controller == "Encoder";
                let name = match (dial, cmd) {
                    (true, "press") => "dialDown",
                    (true, _) => "dialUp",
                    (false, "press") => "keyDown",
                    (false, _) => "keyUp",
                };
                let e = ev(&ctxs, name, rest[0], json!({}));
                send(&mut ws, e);
            }
            "hold" => {
                // Press, keep holding for <ms>, release (dial or key).
                let (down, up) = if ctxs[rest[0]].controller == "Encoder" { ("dialDown", "dialUp") } else { ("keyDown", "keyUp") };
                let e = ev(&ctxs, down, rest[0], json!({}));
                send(&mut ws, e);
                pump(&mut ws, &mut ctxs, rest.get(1).and_then(|m| m.parse().ok()).unwrap_or(800));
                let e = ev(&ctxs, up, rest[0], json!({}));
                send(&mut ws, e);
            }
            "tap" => {
                let e = ev(&ctxs, "touchTap", rest[0], json!({"tapPos": [100, 50], "hold": rest.get(1) == Some(&"hold")}));
                send(&mut ws, e);
            }
            "pi" => {
                let c = &ctxs[rest[0]];
                send(&mut ws, json!({"event": "propertyInspectorDidAppear", "action": c.action, "context": rest[0], "device": "fake"}));
            }
            "settings" => {
                let s: Value = serde_json::from_str(&rest[1..].join(" ")).unwrap();
                ctxs.get_mut(rest[0]).unwrap().settings = s;
                let e = ev(&ctxs, "didReceiveSettings", rest[0], json!({}));
                send(&mut ws, e);
            }
            "toplugin" => {
                let p: Value = serde_json::from_str(&rest[1..].join(" ")).unwrap();
                let c = &ctxs[rest[0]];
                send(&mut ws, json!({"event": "sendToPlugin", "action": c.action, "context": rest[0], "payload": p}));
            }
            "wake" => send(&mut ws, json!({"event": "systemDidWakeUp"})),
            "sleep" => pump(&mut ws, &mut ctxs, rest[0].parse().unwrap()),
            "snap" => {
                pump(&mut ws, &mut ctxs, 50);
                snap(ctxs.get_mut(rest[0]).unwrap(), &out_dir.join(rest[1]));
            }
            "run" => {
                let status = Command::new("sh").arg("-c").arg(rest.join(" ")).status();
                println!("   (exit {:?})", status.map(|s| s.code()));
            }
            other => println!("!! unknown command {other}"),
        }
        pump(&mut ws, &mut ctxs, 30);
    }
    pump(&mut ws, &mut ctxs, 200);
    let _ = child.kill();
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

fn snap(c: &mut Ctx, path: &Path) {
    if let Some(r) = &mut c.strip {
        let img = r.get_image();
        img.save(path.with_extension("png")).unwrap();
        println!("   saved strip render {}", path.with_extension("png").display());
    } else if let Some(uri) = &c.key_image {
        let (head, data) = uri.split_once(',').unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
        if head.contains("svg") {
            std::fs::File::create(path.with_extension("svg")).unwrap().write_all(&bytes).unwrap();
            let mut opt = resvg::usvg::Options::default();
            opt.fontdb_mut().load_system_fonts();
            let tree = resvg::usvg::Tree::from_data(&bytes, &opt).unwrap();
            let s = tree.size();
            let mut pm = resvg::tiny_skia::Pixmap::new(s.width() as u32, s.height() as u32).unwrap();
            resvg::render(&tree, resvg::tiny_skia::Transform::default(), &mut pm.as_mut());
            pm.save_png(path.with_extension("png")).unwrap();
        } else {
            std::fs::write(path.with_extension("png"), bytes).unwrap();
        }
        println!("   saved key image {}", path.with_extension("png").display());
    } else {
        println!("   nothing to snap yet");
    }
}
