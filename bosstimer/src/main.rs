//! Hourly Boss Timer — a clock key that lights up around a boss that spawns
//! every hour (default :00). From a few minutes before the spawn the key turns
//! bright yellow and steps toward red each minute, with a countdown to the
//! spawn and then the time left to join; afterwards it is a clock again.
//!
//! What a key press does is a setting: switch between the clock and the
//! minutes until the spawn (default), play a quick preview of the alert, or
//! nothing. Holding the key launches a Steam game (default The First
//! Descendant), also a setting.

use std::collections::HashMap;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use deck_sdk::{Deck, EventExt, svg_data_uri, xml_escape};
use serde_json::Value;

const ALERT_FROM: (u8, u8, u8) = (0xFF, 0xF1, 0x3B); // very bright yellow
const ALERT_TO: (u8, u8, u8) = (0xD3, 0x10, 0x10); // red
const HOLD: Duration = Duration::from_millis(500);
/// The First Descendant.
const DEFAULT_GAME: &str = "2074920";

/// The Steam app ID a hold starts or switches to, or `None` when holding does nothing.
fn hold_game(settings: &Value) -> Option<String> {
    if settings["hold"].as_str() == Some("none") {
        return None;
    }
    let id = match &settings["steamApp"] {
        Value::Number(n) => n.to_string(),
        Value::String(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => DEFAULT_GAME.to_string(),
    };
    (id.len() <= 10 && id.chars().all(|c| c.is_ascii_digit())).then_some(id)
}

/// Whether a cgroup line puts the process in Steam's scope for this game
/// ("…/app-steam-app2074920-215580.scope").
fn in_game_scope(cgroup: &str, id: &str) -> bool {
    cgroup.split("/app-steam-app").skip(1).any(|tail| tail.strip_prefix(id).is_some_and(|rest| rest.starts_with('-')))
}

/// Processes Steam started for the game; empty when it is not running.
fn game_pids(id: &str) -> Vec<u32> {
    let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
    dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|c| in_game_scope(&c, id)))
        .collect()
}

/// KWin script that raises the game's window: by Proton's window class
/// first, else any window of the game's processes.
fn focus_script(id: &str, pids: &[u32]) -> String {
    let pids = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    format!(
        r#"(function () {{
    const pids = [{pids}];
    const wins = workspace.windowList().filter(w => w.normalWindow);
    const w = wins.find(w => String(w.resourceClass).toLowerCase() === "steam_app_{id}")
        || wins.find(w => pids.indexOf(w.pid) >= 0);
    if (!w) return;
    if (w.minimized) w.minimized = false;
    workspace.activeWindow = w;
}})();
"#
    )
}

/// Bring the running game's window to the front through a one-off KWin script.
fn focus_game(id: &str, pids: &[u32]) -> Result<(), String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static RUNS: AtomicU32 = AtomicU32::new(0);
    let conn = zbus::block_on(zbus::Connection::session()).map_err(|e| e.to_string())?;
    // A fresh name each time: KWin can hand back a dead copy of a reused name.
    let name = format!("deckplugins-bosstimer-focus-{}-{}", std::process::id(), RUNS.fetch_add(1, Ordering::Relaxed));
    let file = deck_sdk::runtime_dir().ok_or("XDG_RUNTIME_DIR isn't set")?.join(format!("{name}.js"));
    std::fs::write(&file, focus_script(id, pids)).map_err(|e| e.to_string())?;
    let call = |path: &str, interface: &str, method: &str, args: &[&str]| kwin(&conn, path, interface, method, args);
    let done = deck_sdk::kwin::run(&call, &file.to_string_lossy(), &name);
    // KWin reads and runs the file after `run` returns; clean up once it has.
    let names = done.clone().unwrap_or_default();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        deck_sdk::kwin::unload(&|path, interface, method, args| kwin(&conn, path, interface, method, args), &names);
        let _ = std::fs::remove_file(file);
    });
    done.map(drop)
}

/// A call to KWin for `deck_sdk::kwin`.
fn kwin(conn: &zbus::Connection, path: &str, interface: &str, method: &str, args: &[&str]) -> Result<String, String> {
    let to = Some("org.kde.KWin");
    let reply = match args {
        [] => zbus::block_on(conn.call_method(to, path, Some(interface), method, &())),
        [a] => zbus::block_on(conn.call_method(to, path, Some(interface), method, &(a,))),
        [a, b, ..] => zbus::block_on(conn.call_method(to, path, Some(interface), method, &(a, b))),
    };
    let body = reply.map_err(|e| e.to_string())?.body();
    Ok(body.deserialize::<i32>().map(|n| n.to_string()).or_else(|_| body.deserialize::<String>()).unwrap_or_default())
}

/// Hold: switch to the game if it is running, otherwise start it.
fn start_or_focus(id: &str) -> Result<(), String> {
    let pids = game_pids(id);
    if pids.is_empty() {
        if launch(&format!("steam://rungameid/{id}")) { Ok(()) } else { Err("could not run steam".into()) }
    } else {
        focus_game(id, &pids)
    }
}

/// Ask Steam to start the game; Steam starts too if it is not running.
fn launch(url: &str) -> bool {
    match deck_sdk::separate_command("steam")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            // Reap it whenever it exits (at once if Steam was already running).
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

#[derive(Clone, Copy)]
struct Config {
    spawn_minute: i64,
    before: i64,
    after: i64,
    window: i64,
}

impl Config {
    fn from(settings: &Value) -> Config {
        let n = |k: &str, d: i64, lo: i64, hi: i64| {
            let v = &settings[k];
            v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str()?.trim().parse().ok()).unwrap_or(d).clamp(lo, hi)
        };
        Config {
            spawn_minute: n("spawnMinute", 0, 0, 59),
            before: n("before", 3, 0, 15),
            after: n("after", 3, 0, 30),
            window: n("window", 5, 1, 30),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Phase {
    /// Plain clock; minutes until the next spawn.
    Clock { next_in_min: i64 },
    /// Alert before the spawn: seconds left, colour step 0…1.
    Incoming { secs: i64, step: f64 },
    /// Alert after the spawn: seconds left in the entry window (≤0: over).
    Up { secs_left: i64, step: f64 },
    /// The alert is over but the entry window is still open: a calm countdown.
    Lingering { secs_left: i64 },
}

/// Where we are relative to the hourly spawn, given seconds since the top of the hour.
fn phase(cfg: Config, secs_into_hour: i64) -> Phase {
    let rel = (secs_into_hour - cfg.spawn_minute * 60).rem_euclid(3600); // seconds since last spawn
    let total = cfg.before + cfg.after;
    // Colour steps once per minute: first alert minute = 0.0, last = 1.0.
    let step = |elapsed: i64| if total <= 1 { 1.0 } else { ((elapsed / 60) as f64 / (total - 1) as f64).min(1.0) };
    if cfg.before > 0 && rel >= 3600 - cfg.before * 60 {
        let secs = 3600 - rel;
        Phase::Incoming { secs, step: step(cfg.before * 60 - secs) }
    } else if rel < cfg.after * 60 {
        Phase::Up { secs_left: cfg.window * 60 - rel, step: step(cfg.before * 60 + rel) }
    } else if rel < cfg.window * 60 {
        Phase::Lingering { secs_left: cfg.window * 60 - rel }
    } else {
        Phase::Clock { next_in_min: (3600 - rel + 59) / 60 }
    }
}

fn lerp(a: (u8, u8, u8), b: (u8, u8, u8), t: f64) -> String {
    let m = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t).round() as u8;
    format!("#{:02X}{:02X}{:02X}", m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

fn mmss(s: i64) -> String {
    let s = s.max(0);
    format!("{}:{:02}", s / 60, s % 60)
}

fn render(label: &str, clock: &str, secs: u32, ph: &Phase, show_minutes: bool, dim: bool) -> String {
    let label = label.to_uppercase();
    let t = |y: f64, size: f64, weight: u32, color: &str, s: &str| {
        format!(
            r#"<text x="72" y="{y}" font-size="{size}" font-weight="{weight}" text-anchor="middle" fill="{color}">{}</text>"#,
            xml_escape(s)
        )
    };
    // The line above the countdown, smaller when the name is long.
    let head = |color: &str, state: &str| {
        let s = format!("{label} {state}");
        t(32.0, (132.0 / (0.65 * s.chars().count() as f64)).clamp(8.0, 18.0).floor(), 800, color, &s)
    };
    let (bg, body) = match ph {
        Phase::Clock { next_in_min } if show_minutes => {
            ("#0d1117".to_string(), t(86.0, 64.0, 800, "#e6edf3", &next_in_min.to_string()) + &t(122.0, 24.0, 700, "#b0bac5", "MIN"))
        }
        Phase::Clock { .. } => {
            ("#0d1117".to_string(), t(74.0, 50.0, 700, "#e6edf3", clock) + &t(126.0, 40.0, 700, "#a3adb8", &format!(":{secs:02}")))
        }
        Phase::Lingering { secs_left } => (
            "#0d1117".to_string(),
            head("#ffcc80", "UP")
                + &t(88.0, 50.0, 800, "#e6edf3", &mmss(*secs_left))
                + &t(126.0, 17.0, 600, "#8b949e", &format!("Entry · {clock}")),
        ),
        Phase::Incoming { secs, step } => {
            let bg = if dim { "#111827".to_owned() } else { lerp(ALERT_FROM, ALERT_TO, *step) };
            let fg = if dim || *step > 0.6 { "#ffffff" } else { "#111111" };
            (bg, head(fg, "IN") + &t(88.0, 50.0, 800, fg, &mmss(*secs)) + &t(126.0, 17.0, 600, fg, clock))
        }
        Phase::Up { secs_left, step } => {
            let bg = if dim { "#111827".to_owned() } else { lerp(ALERT_FROM, ALERT_TO, *step) };
            let fg = if dim || *step > 0.6 { "#ffffff" } else { "#111111" };
            let (state, big) = if *secs_left > 0 { ("UP", mmss(*secs_left)) } else { ("CLOSED", "0:00".into()) };
            (bg, head(fg, state) + &t(88.0, 50.0, 800, fg, &big) + &t(126.0, 17.0, 600, fg, &format!("Entry · {clock}")))
        }
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144"><rect width="144" height="144" fill="{bg}"/><g font-family="Noto Sans, Cantarell, sans-serif">{body}</g></svg>"##
    )
}

/// Local (hour, minute, second); `BOSSTIMER_NOW=HH:MM:SS` pins it for tests.
fn local_hms() -> (u32, u32, u32) {
    if let Ok(s) = std::env::var("BOSSTIMER_NOW") {
        let p: Vec<u32> = s.split(':').filter_map(|x| x.parse().ok()).collect();
        if p.len() == 3 {
            return (p[0], p[1], p[2]);
        }
    }
    let now = jiff::ZonedDateTime::now();
    (now.hour() as u32, now.minute() as u32, now.second() as u32)
}

struct Instance {
    context: Value,
    settings: Value,
    last: String,
    /// Preview of the alert colours, started by a key press.
    demo_since: Option<Instant>,
    sounded: Option<i64>,
    /// When the key went down, and whether that press already became a hold.
    pressed: Option<Instant>,
    held: bool,
}

fn view(inst: &Instance, (h, m, s): (u32, u32, u32), dim: bool) -> String {
    let cfg = Config::from(&inst.settings);
    let label = inst.settings["label"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Boss");

    let clock = format!("{h:02}:{m:02}");
    if let Some(t0) = inst.demo_since {
        // Each alert minute shown for one second, starting with ~10 s to the spawn.
        let k = t0.elapsed().as_secs() as i64;
        let before = cfg.before.max(1);
        let secs_into_hour = cfg.spawn_minute * 60 - before * 60 + k * 60 + 50;
        return render(label, &clock, s, &phase(cfg, secs_into_hour.rem_euclid(3600)), false, dim);
    }
    let show_minutes = inst.settings["showMinutes"].as_bool().unwrap_or(false);
    render(label, &clock, s, &phase(cfg, (m * 60 + s) as i64), show_minutes, dim)
}

/// Time until the clock's next whole second, plus a few ms so the wake-up
/// lands just after the tick rather than just before it.
fn until_next_second(subsec_ms: u32) -> Duration {
    Duration::from_millis(1000 - subsec_ms.min(999) as u64 + 5)
}

/// Sleep until the face can change: the next second, a held key reaching
/// HOLD, or a quarter second while the alert preview plays.
fn next_wait(instances: &HashMap<String, Instance>) -> Duration {
    let mut wait = until_next_second(jiff::Timestamp::now().subsec_millisecond() as u32);
    for inst in instances.values() {
        if inst.demo_since.is_some() {
            wait = wait.min(Duration::from_millis(250));
        }
        if let Some(t) = inst.pressed
            && !inst.held
            && hold_game(&inst.settings).is_some()
        {
            wait = wait.min(HOLD.saturating_sub(t.elapsed()).max(Duration::from_millis(5)));
        }
    }
    wait
}

fn key(ctx: &Value) -> String {
    match ctx {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn in_flash_window(cfg: Config, rel: i64) -> bool {
    (cfg.before > 0 && rel >= 3540) || (cfg.after > 0 && rel < 60)
}

#[test]
fn pulse_boundaries() {
    let c = Config::from(&serde_json::json!({}));
    for (sec, expected) in [(3539, false), (3540, true), (3599, true), (0, true), (59, true), (60, false)] {
        assert_eq!(in_flash_window(c, sec), expected);
    }
    assert!(!in_flash_window(Config { before: 0, ..c }, 3599));
    assert!(!in_flash_window(Config { after: 0, ..c }, 0));
}

fn main() {
    deck_sdk::leave_plugin_dir();
    let args = deck_sdk::Args::parse();
    let (deck, rx): (Deck, _) = match deck_sdk::connect(&args) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("failed to connect to OpenDeck: {e}");
            std::process::exit(1);
        }
    };
    let mut instances: HashMap<String, Instance> = HashMap::new();
    loop {
        match rx.recv_timeout(next_wait(&instances)) {
            Ok(ev) => {
                let ctx = key(&ev["context"]);
                match ev.event() {
                    "willAppear" => {
                        instances.insert(
                            ctx,
                            Instance {
                                context: ev.context(),
                                settings: ev.settings(),
                                last: String::new(),
                                demo_since: None,
                                sounded: None,
                                pressed: None,
                                held: false,
                            },
                        );
                    }
                    "willDisappear" => {
                        instances.remove(&ctx);
                    }
                    "didReceiveSettings" => {
                        if let Some(i) = instances.get_mut(&ctx) {
                            i.settings = ev.settings();
                        }
                    }
                    "keyDown" | "dialDown" => {
                        if let Some(i) = instances.get_mut(&ctx) {
                            i.pressed = Some(Instant::now());
                            i.held = false;
                        }
                    }
                    // The press action runs on release, unless the press became a hold.
                    "keyUp" | "dialUp" => {
                        if let Some(i) = instances.get_mut(&ctx)
                            && i.pressed.take().is_some()
                            && !std::mem::take(&mut i.held)
                        {
                            match i.settings["press"].as_str().unwrap_or("minutes") {
                                "preview" => i.demo_since = if i.demo_since.is_some() { None } else { Some(Instant::now()) },
                                "none" => {}
                                _ => {
                                    // Clock ↔ minutes until the spawn; remembered across restarts.
                                    let on = !i.settings["showMinutes"].as_bool().unwrap_or(false);
                                    if !i.settings.is_object() {
                                        i.settings = serde_json::json!({});
                                    }
                                    i.settings["showMinutes"] = Value::Bool(on);
                                    deck.set_settings(&i.context, &i.settings);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        for inst in instances.values_mut() {
            // Launch while the key is still held, so the ✓ shows before letting go.
            if let Some(t) = inst.pressed
                && !inst.held
                && t.elapsed() >= HOLD
                && let Some(id) = hold_game(&inst.settings)
            {
                inst.held = true;
                match start_or_focus(&id) {
                    Ok(()) => deck.show_ok(&inst.context),
                    Err(e) => {
                        deck.log(&format!("bosstimer: hold failed: {e}"));
                        deck.show_alert(&inst.context);
                    }
                }
            }
            if let Some(t0) = inst.demo_since {
                let cfg = Config::from(&inst.settings);
                if t0.elapsed().as_secs() as i64 > cfg.before.max(1) + cfg.after + 1 {
                    inst.demo_since = None;
                }
            }
            let cfg = Config::from(&inst.settings);
            let (h, m, s) = local_hms();
            let sec = (m * 60 + s) as i64;
            let rel = (sec - cfg.spawn_minute * 60).rem_euclid(3600);
            let lead = match inst.settings["chime"].as_str() {
                Some("spawn") => 0,
                Some("before") if cfg.before > 0 => cfg.before * 60,
                _ => -1,
            };
            let stamp = jiff::Timestamp::now().as_second() / 60;
            if lead >= 0 && (rel + lead).rem_euclid(3600) < 2 && inst.sounded != Some(stamp) && inst.demo_since.is_none() {
                inst.sounded = Some(stamp);
                std::thread::spawn(|| {
                    let _ = std::process::Command::new("/usr/bin/paplay")
                        .args(["--volume=30000", "/usr/share/sounds/freedesktop/stereo/bell.oga"])
                        .status();
                });
            }
            let pulse = inst.settings["flash"] == true && (inst.demo_since.is_some() || in_flash_window(cfg, rel));
            // Alternate once per second, keeping the countdown legible throughout.
            let face = view(inst, (h, m, s), pulse && s % 2 == 1);
            let svg = deck_sdk::style(face, &inst.settings);
            if svg != inst.last {
                deck.set_image(&inst.context, &svg_data_uri(&svg));
                inst.last = svg;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CFG: Config = Config { spawn_minute: 0, before: 3, after: 3, window: 5 };

    #[test]
    fn names_are_escaped_once_and_fit() {
        let draw = |label: &str| render(label, "12:58", 0, &at(58, 0), false, false);
        assert!(draw("A&b").contains(">A&amp;B IN<"));
        assert!(draw("Boss").contains(r#"y="32" font-size="18""#));
        assert!(draw("Devourer of worlds").contains(r#"y="32" font-size="9""#));
    }

    #[test]
    fn holding_without_an_action_does_not_keep_it_awake() {
        // Longest of a few tries: the clock's own next second may be just as near.
        let wait = |hold: &str| {
            let settings = serde_json::json!({"hold": hold});
            let inst = Instance {
                context: Value::Null,
                settings,
                last: String::new(),
                demo_since: None,
                sounded: None,
                pressed: Some(Instant::now() - HOLD),
                held: false,
            };
            let map = HashMap::from([(String::new(), inst)]);
            (0..3)
                .map(|_| {
                    std::thread::sleep(Duration::from_millis(20));
                    next_wait(&map)
                })
                .max()
                .unwrap()
        };
        assert_eq!(wait("launch"), Duration::from_millis(5));
        assert!(wait("none") > Duration::from_millis(5));
    }

    fn at(m: i64, s: i64) -> Phase {
        phase(CFG, m * 60 + s)
    }

    #[test]
    fn wakes_just_after_each_second() {
        assert_eq!(until_next_second(0), Duration::from_millis(1005));
        assert_eq!(until_next_second(990), Duration::from_millis(15));
        assert_eq!(until_next_second(1500), Duration::from_millis(6)); // leap-second style overflow
    }

    #[test]
    fn phases_around_the_hour() {
        assert_eq!(at(37, 0), Phase::Clock { next_in_min: 23 });
        assert_eq!(at(56, 59), Phase::Clock { next_in_min: 4 });
        assert_eq!(at(57, 0), Phase::Incoming { secs: 180, step: 0.0 });
        assert_eq!(at(58, 30), Phase::Incoming { secs: 90, step: 0.2 });
        assert_eq!(at(59, 59), Phase::Incoming { secs: 1, step: 0.4 });
        assert_eq!(at(0, 0), Phase::Up { secs_left: 300, step: 0.6 });
        assert_eq!(at(2, 59), Phase::Up { secs_left: 121, step: 1.0 });
        // Alert over, boss still up until the 5-minute entry window closes.
        assert_eq!(at(3, 0), Phase::Lingering { secs_left: 120 });
        assert_eq!(at(4, 59), Phase::Lingering { secs_left: 1 });
        assert_eq!(at(5, 0), Phase::Clock { next_in_min: 55 });
    }

    #[test]
    fn custom_spawn_minute() {
        let cfg = Config { spawn_minute: 30, ..CFG };
        assert!(matches!(phase(cfg, 28 * 60), Phase::Incoming { secs: 120, .. }));
        assert!(matches!(phase(cfg, 0), Phase::Clock { next_in_min: 30 }));
    }

    #[test]
    fn hold_launches_first_descendant_by_default() {
        use serde_json::json;
        assert_eq!(hold_game(&json!({})).as_deref(), Some("2074920"));
        assert_eq!(hold_game(&json!({"steamApp": " 730 "})).as_deref(), Some("730"));
        assert_eq!(hold_game(&json!({"steamApp": 730})).as_deref(), Some("730"));
        assert_eq!(hold_game(&json!({"hold": "none"})), None);
        assert_eq!(hold_game(&json!({"steamApp": "730; rm"})), None);
    }

    #[test]
    fn finds_the_games_steam_scope() {
        let line = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-steam-app2074920-215580.scope\n";
        assert!(in_game_scope(line, "2074920"));
        assert!(!in_game_scope(line, "207492"));
        assert!(!in_game_scope(line, "20749201"));
        assert!(!in_game_scope("0::/user.slice/app.slice/app-steam.scope\n", "2074920"));
    }

    /// Talks to the real KWin, with an app ID no window has: `DECK_TEST_KWIN=1`.
    #[test]
    fn focus_script_loads_in_kwin() {
        if std::env::var_os("DECK_TEST_KWIN").is_some() {
            focus_game("1", &[]).unwrap();
            std::thread::sleep(Duration::from_secs(4));
        }
    }

    #[test]
    fn focus_script_names_the_game() {
        let s = focus_script("2074920", &[11, 12]);
        assert!(s.contains("\"steam_app_2074920\""));
        assert!(s.contains("const pids = [11,12];"));
    }

    #[test]
    fn no_lingering_when_the_alert_outlasts_the_window() {
        let cfg = Config { after: 5, window: 5, ..CFG };
        assert!(matches!(phase(cfg, 4 * 60 + 59), Phase::Up { secs_left: 1, .. }));
        assert_eq!(phase(cfg, 5 * 60), Phase::Clock { next_in_min: 55 });
    }

    #[test]
    fn clock_shows_seconds_and_lingering_counts_down() {
        let face = render("Boss", "18:03", 7, &Phase::Clock { next_in_min: 57 }, false, false);
        assert!(face.contains(">18:03<") && face.contains(">:07<"));
        let face = render("Boss", "18:03", 18, &Phase::Lingering { secs_left: 102 }, false, false);
        assert!(face.contains(">BOSS UP<") && face.contains(">1:42<") && face.contains("#0d1117"));
    }

    #[test]
    fn colours_go_yellow_to_red() {
        assert_eq!(lerp(ALERT_FROM, ALERT_TO, 0.0), "#FFF13B");
        assert_eq!(lerp(ALERT_FROM, ALERT_TO, 1.0), "#D31010");
    }
}
