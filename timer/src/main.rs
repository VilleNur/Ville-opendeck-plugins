//! Countdown Timer — tap to start, tap again to add time, hold to cancel.
//! Holding the key while no timer is set starts one that ends at the next full hour.
//!
//! A running timer is stored as the moment it ends, in a small state file, so
//! it survives a plugin restart, a reboot and sleep. It also keeps running
//! (and alerts) while its key is on another profile. It follows a key that is
//! moved, and ends with a key that is deleted.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use deck_sdk::{EventExt, svg_data_uri, xml_escape};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Value, json};

const HOLD: Duration = Duration::from_millis(500);
const MAX_MS: i64 = 24 * 3600 * 1000;
/// A timer that ended while the plugin wasn't running still alerts, unless it is older than this.
const LATE_MS: i64 = 3600 * 1000;

/// Times are unix milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
enum State {
    #[default]
    Idle,
    Running {
        end: i64,
        total: i64,
    },
    Paused {
        left: i64,
        total: i64,
    },
    /// Ended at `at`; the alert began at `alert` (later if the plugin wasn't running).
    Done {
        at: i64,
        alert: i64,
        total: i64,
    },
}

impl State {
    fn to_json(self) -> Value {
        match self {
            State::Idle => Value::Null,
            State::Running { end, total } => json!({"end": end, "total": total}),
            State::Paused { left, total } => json!({"left": left, "total": total}),
            State::Done { at, alert, total } => json!({"at": at, "alert": alert, "total": total}),
        }
    }
    fn from_json(v: &Value) -> State {
        let n = |k: &str| v[k].as_i64();
        let total = n("total").unwrap_or(1).max(1);
        if let Some(end) = n("end") {
            State::Running { end, total }
        } else if let Some(left) = n("left") {
            State::Paused { left, total }
        } else if let (Some(at), Some(alert)) = (n("at"), n("alert")) {
            State::Done { at, alert, total }
        } else {
            State::Idle
        }
    }
}

fn opt<'a>(s: &'a Value, k: &str, d: &'a str) -> &'a str {
    s[k].as_str().filter(|v| !v.is_empty()).unwrap_or(d)
}
fn on(s: &Value, k: &str) -> bool {
    s[k] != false
}
/// A number the settings page saved as a number or as text ("1.5" or "1,5").
fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().replace(',', ".").parse().ok()).filter(|n: &f64| n.is_finite() && *n > 0.0)
}
/// A length setting in milliseconds: minutes, or "custom" with its own field.
fn length(s: &Value, k: &str) -> Option<i64> {
    let minutes = if s[k] == "custom" { number(&s[format!("{k}Custom")]) } else { number(&s[k]) }?;
    Some(((minutes * 60_000.0) as i64).clamp(1000, MAX_MS))
}
fn step(s: &Value) -> i64 {
    length(s, "step").unwrap_or(5 * 60_000)
}
/// What the first tap starts with: its own setting, else the same as each tap.
fn first(s: &Value) -> i64 {
    length(s, "first").unwrap_or_else(|| step(s))
}

fn add(left: i64, ms: i64) -> i64 {
    (left + ms).min(MAX_MS)
}
fn toggle_pause(st: State, now: i64) -> State {
    match st {
        State::Running { end, total } => State::Paused { left: (end - now).max(1), total },
        State::Paused { left, total } => State::Running { end: now + left, total },
        other => other,
    }
}
/// The state after a short press.
fn tap(st: State, s: &Value, now: i64) -> State {
    let start = |ms| State::Running { end: now + ms, total: ms };
    match st {
        State::Idle => start(first(s)),
        State::Done { total, .. } if opt(s, "doneTap", "stop") == "again" => start(total),
        State::Done { .. } => State::Idle,
        State::Paused { .. } => toggle_pause(st, now),
        State::Running { end, total } => match opt(s, "tap", "add") {
            "pause" => toggle_pause(st, now),
            "restart" => start(total),
            "none" => st,
            _ => start(add(end - now, step(s))),
        },
    }
}
/// The next time the local clock shows a multiple of `every` minutes (60: the next :00).
fn next_mark(now: i64, every: i64, zone: &TimeZone) -> i64 {
    let offset = Timestamp::from_millisecond(now).map_or(0, |t| zone.to_offset(t).seconds() as i64 * 1000);
    let every = every * 60_000;
    ((now + offset).div_euclid(every) + 1) * every - offset
}
/// The state after holding the key, or `None` when holding does nothing.
fn hold(st: State, s: &Value, now: i64) -> Option<State> {
    let action = opt(s, "hold", "cancel");
    match st {
        State::Idle => {
            let every = match opt(s, "idleHold", "hour") {
                "hour" => 60,
                "half" => 30,
                _ => return None,
            };
            let end = next_mark(now, every, &TimeZone::system());
            Some(State::Running { end, total: end - now })
        }
        _ if action == "none" => None,
        State::Done { .. } => Some(State::Idle),
        State::Running { total, .. } | State::Paused { total, .. } => Some(match action {
            "pause" => toggle_pause(st, now),
            "restart" => State::Running { end: now + total, total },
            _ => State::Idle,
        }),
    }
}

fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}
fn hhmm(ms: i64) -> String {
    Timestamp::from_millisecond(ms).map(|t| t.to_zoned_datetime(TimeZone::system()).strftime("%H:%M").to_string()).unwrap_or_default()
}
/// Time left, rounded up so a fresh 5-minute timer reads 5:00 and 0:00 means over.
fn clock(left_ms: i64) -> String {
    let s = (left_ms.max(0) + 999) / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}
/// A length in words: "5 min", "30 s", "1 h 30 min".
fn words(ms: i64) -> String {
    let s = ms / 1000;
    let parts: Vec<String> =
        [(s / 3600, "h"), (s / 60 % 60, "min"), (s % 60, "s")].iter().filter(|p| p.0 > 0).map(|(n, u)| format!("{n} {u}")).collect();
    parts.join(" ")
}

/// How long the key flashes after the end, in ms.
fn flash_ms(s: &Value) -> i64 {
    match opt(s, "flash", "60") {
        "off" => 0,
        "always" => i64::MAX,
        n => n.parse::<i64>().unwrap_or(60).saturating_mul(1000),
    }
}
fn flashing(st: State, s: &Value, now: i64) -> bool {
    matches!(st, State::Done { alert, .. } if now - alert < flash_ms(s))
}

fn color(s: &Value) -> &str {
    match opt(s, "color", "#54e6a1") {
        c if c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit()) => c,
        _ => "#54e6a1",
    }
}

const IDLE_SYMBOL: &str = r##"<g fill="none" stroke="#e6edf3" stroke-width="5" stroke-linecap="round" stroke-linejoin="round" opacity="0.2"><circle cx="72" cy="78" r="28"/><path d="M72 62v16l10 7M63 38h18M72 38v12"/></g>"##;

fn draw(st: State, s: &Value, now: i64) -> String {
    let t = |y: f64, size: f64, weight: u32, color: &str, text: &str| {
        format!(
            r#"<text x="72" y="{y}" font-size="{size}" font-weight="{weight}" text-anchor="middle" fill="{color}">{}</text>"#,
            xml_escape(text)
        )
    };
    let name: String = opt(s, "label", "Timer").chars().take(12).collect();
    let name_size = if name.chars().count() > 9 { 13.0 } else { 16.0 };
    let accent = color(s);
    let look = opt(s, "look", "ring");
    let mut bg = "#0d1117";
    let mut under = String::new();
    // The part of the time that is left, as a ring, a falling level or nothing.
    let mut gauge = |part: f64, color: &str| {
        let part = part.clamp(0.0, 1.0);
        match look {
            "fill" => {
                let h = 144.0 * part;
                under = format!(r#"<rect x="0" y="{:.1}" width="144" height="{h:.1}" fill="{color}" opacity="0.32"/>"#, 144.0 - h);
            }
            "plain" => {}
            _ => {
                let (r, len) = (62.0, 2.0 * std::f64::consts::PI * 62.0);
                under = format!(r##"<circle cx="72" cy="72" r="{r}" fill="none" stroke="#263040" stroke-width="9"/>"##);
                if part > 0.0 {
                    under += &format!(
                        r#"<circle cx="72" cy="72" r="{r}" fill="none" stroke="{color}" stroke-width="9" stroke-linecap="round" stroke-dasharray="{:.1} {len:.1}" transform="rotate(-90 72 72)"/>"#,
                        len * part
                    );
                }
            }
        }
    };
    let big = |text: &str| match text.len() {
        0..=4 => 44.0,
        5 => 38.0,
        _ => 27.0,
    };
    let body = match st {
        // Only a faint stopwatch, so the key is quiet until it is used.
        State::Idle if opt(s, "idle", "symbol") != "text" => IDLE_SYMBOL.into(),
        State::Idle => {
            gauge(0.0, accent);
            let w = words(first(s));
            t(48.0, name_size, 700, accent, &name)
                + &t(84.0, if w.len() > 7 { 20.0 } else { 27.0 }, 800, "#e6edf3", &w)
                + &t(107.0, 14.0, 600, "#8b949e", "tap")
        }
        State::Running { end, total } => {
            let left = end - now;
            let c = if on(s, "warn") && left <= 60_000 && total > 60_000 { "#ffb35c" } else { accent };
            gauge(left as f64 / total as f64, c);
            let text = clock(left);
            let foot = if on(s, "until") { hhmm(end) } else { String::new() };
            t(48.0, name_size, 700, c, &name) + &t(87.0, big(&text), 800, "#ffffff", &text) + &t(109.0, 15.0, 600, "#a3adb8", &foot)
        }
        State::Paused { left, total } => {
            gauge(left as f64 / total as f64, "#6b7686");
            let text = clock(left);
            t(48.0, name_size, 700, "#a3adb8", &name)
                + &t(87.0, big(&text), 800, "#a3adb8", &text)
                + &t(109.0, 15.0, 700, "#ffb35c", "paused")
        }
        State::Done { at, alert, .. } => {
            let lit = flashing(st, s, now) && (now - alert) / 500 % 2 == 0;
            if lit {
                bg = "#d31010";
            } else {
                gauge(0.0, accent);
            }
            let ago = (now - at) / 60_000;
            let foot = match ago {
                0 => "now".into(),
                1..60 => format!("{ago} min ago"),
                _ => hhmm(at),
            };
            t(48.0, name_size, 700, if lit { "#ffffff" } else { "#ff7b7b" }, &name)
                + &t(84.0, 32.0, 800, "#ffffff", "DONE")
                + &t(107.0, 14.0, 600, "#e6edf3", &foot)
        }
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144"><rect width="144" height="144" fill="{bg}"/>{under}<g font-family="Noto Sans, Cantarell, sans-serif">{body}</g></svg>"##
    )
}

/// The end sound: file, volume (of 65536) and how long to repeat it (`None`: once).
fn sound(s: &Value) -> Option<(&'static str, &'static str, Option<Duration>)> {
    let file = match opt(s, "sound", "alarm") {
        "off" => return None,
        "bell" => "/usr/share/sounds/freedesktop/stereo/bell.oga",
        "chime" => "/usr/share/sounds/freedesktop/stereo/complete.oga",
        "ocean" => "/usr/share/sounds/ocean/stereo/alarm-clock-elapsed.oga",
        _ => "/usr/share/sounds/freedesktop/stereo/alarm-clock-elapsed.oga",
    };
    let volume = match opt(s, "volume", "normal") {
        "quiet" => "18000",
        "loud" => "65536",
        _ => "36000",
    };
    let repeat = match opt(s, "repeat", "10") {
        "once" => None,
        n => Some(Duration::from_secs(n.parse().unwrap_or(10))),
    };
    Some((file, volume, repeat))
}
fn player(volume: &str, file: &str) -> Command {
    let mut c = Command::new("/usr/bin/paplay");
    c.args([&format!("--volume={volume}"), file]).stdout(Stdio::null()).stderr(Stdio::null());
    deck_sdk::end_with_plugin(&mut c);
    c
}
/// Play the end sound until it is over or `stop` is set.
fn play(s: &Value, stop: Arc<AtomicBool>) {
    let Some((file, volume, repeat)) = sound(s) else { return };
    std::thread::spawn(move || {
        let began = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let Ok(mut child) = player(volume, file).spawn() else { return };
            let mut ok = false;
            loop {
                match child.try_wait() {
                    Ok(None) if stop.load(Ordering::Relaxed) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                    Ok(Some(status)) => {
                        ok = status.success();
                        break;
                    }
                    Err(_) => break,
                }
            }
            if !ok || repeat.is_none_or(|r| began.elapsed() >= r) {
                return;
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    });
}
fn notify(s: &Value, at: i64, total: i64) {
    if !on(s, "notify") {
        return;
    }
    let title = format!("{} is done", opt(s, "label", "Timer"));
    let body = format!("{} ended at {}", words(total), hhmm(at));
    std::thread::spawn(move || {
        let _ = Command::new("/usr/bin/notify-send").args(["--app-name=Timer", "--icon=chronometer", "--", &title, &body]).status();
    });
}

#[derive(Default)]
struct Timer {
    ctx: Value,
    settings: Value,
    state: State,
    /// Whether its key is on the deck now.
    shown: bool,
    /// When its key left the deck, or the plugin started; until [`deleted`] was asked.
    left: Option<Instant>,
    last: String,
    pressed: Option<Instant>,
    held: bool,
    /// Stops the sound that is playing.
    quiet: Arc<AtomicBool>,
}
impl Timer {
    fn silence(&mut self) {
        self.quiet.store(true, Ordering::Relaxed);
        self.quiet = Arc::default();
    }
    fn set(&mut self, state: State) {
        self.silence();
        self.state = state;
    }
    /// End the timer if its time is up. Returns whether it did.
    fn finish(&mut self, now: i64) -> bool {
        let State::Running { end, total } = self.state else { return false };
        if now < end {
            return false;
        }
        self.set(State::Done { at: end, alert: if now - end < LATE_MS { now } else { 0 }, total });
        if now - end < LATE_MS {
            play(&self.settings, self.quiet.clone());
            notify(&self.settings, end, total);
        }
        true
    }
}

/// `TIMER_STATE` replaces the path in tests.
fn state_file() -> PathBuf {
    std::env::var_os("TIMER_STATE").map(PathBuf::from).unwrap_or_else(|| deck_sdk::state_home().join("deckplugins/timer.json"))
}
fn load() -> HashMap<String, Timer> {
    let saved: Value = std::fs::read_to_string(state_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let Value::Object(saved) = saved else { return HashMap::new() };
    saved
        .into_iter()
        .map(|(id, v)| {
            (
                id,
                Timer {
                    state: State::from_json(&v["state"]),
                    settings: v["settings"].clone(),
                    left: Some(Instant::now()),
                    ..Default::default()
                },
            )
        })
        .collect()
}
fn save(timers: &HashMap<String, Timer>) -> std::io::Result<()> {
    let all: serde_json::Map<_, _> = timers
        .iter()
        .filter(|(_, t)| t.state != State::Idle)
        .map(|(id, t)| (id.clone(), json!({"state": t.state.to_json(), "settings": t.settings})))
        .collect();
    let path = state_file();
    if let Some(dir) = path.parent() {
        // The folder may be shared when TIMER_STATE chose it.
        if std::env::var_os("TIMER_STATE").is_some() { std::fs::create_dir_all(dir)? } else { deck_sdk::private_dir(dir)? }
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, Value::Object(all).to_string())?;
    std::fs::rename(tmp, path)
}

/// How soon after a key left the deck to ask whether it was deleted. OpenDeck
/// saves the profile right after it.
const ASK_AFTER: Duration = Duration::from_secs(3);
const ACTION: &str = "dev.deckplugins.timer.countdown";

/// The "device.profile" and the place of a key. The profile's name may have dots too.
fn place_of(id: &str) -> Option<(&str, &str)> {
    let (on, place) = id.strip_suffix(".0")?.rsplit_once('.')?;
    Some((on.strip_suffix(".Keypad")?, place))
}
/// Where OpenDeck saves the profile of a key, and the key's place there. A key
/// inside another action has no place of its own.
fn slot(id: &str) -> Option<(PathBuf, usize)> {
    let (on, place) = place_of(id)?;
    let (device, profile) = on.split_once('.')?;
    // A profile in a folder has a "/" in its name, but none leads out of the profiles.
    if device.contains('/') || profile.split('/').any(|p| p == "..") {
        return None;
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some((config.join(format!("opendeck/profiles/{device}/{profile}.json")), place.parse().ok()?))
}
/// Whether the saved profile no longer has a timer in this place. If that isn't
/// certain the answer is no, because the key may only be on another profile.
fn no_timer_in(profile: &Value, place: usize) -> bool {
    let Some(key) = profile["keys"].as_array().and_then(|k| k.get(place)) else { return false };
    key.is_null() || key["children"].is_null() && key["action"]["uuid"].as_str().is_some_and(|a| a != ACTION)
}
fn deleted(id: &str) -> bool {
    slot(id).is_some_and(|(file, place)| {
        std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).is_some_and(|p| no_timer_in(&p, place))
    })
}

/// When a key is moved, OpenDeck takes it away from its old place and at once
/// adds it to the new one. Returns the old place of the key that appeared as
/// `id`. When several keys left together it was a change of profile or an unplugged deck.
fn moved_from(timers: &HashMap<String, Timer>, id: &str, settings: &Value) -> Option<String> {
    let mut left = timers.iter().filter(|(_, t)| t.ctx != Value::Null && t.left.is_some_and(|l| l.elapsed() < Duration::from_secs(1)));
    let (old, t) = left.next().filter(|_| left.next().is_none())?;
    let profile = |id: &str| id.rsplit_once(".Keypad.").map(|(on, _)| on.to_string());
    let free = timers.get(id).is_none_or(|t| t.state == State::Idle);
    (old != id && free && t.state != State::Idle && t.settings == *settings && profile(old).is_some() && profile(old) == profile(id))
        .then(|| old.clone())
}

/// Sleep until a face can change, a timer ends or a held key becomes a hold.
fn next_wait(timers: &HashMap<String, Timer>, now: i64) -> Duration {
    let mut wait = 60_000;
    for t in timers.values() {
        if let Some(l) = t.left {
            wait = wait.min(ASK_AFTER.saturating_sub(l.elapsed()).as_millis() as i64 + 5);
        }
        match t.state {
            // Just after the shown second changes.
            State::Running { end, .. } => wait = wait.min((end - now).max(0) % 1000 + 5),
            State::Done { alert, .. } if flashing(t.state, &t.settings, now) => wait = wait.min(505 - (now - alert).max(0) % 500),
            State::Done { at, .. } => wait = wait.min(60_005 - (now - at).max(0) % 60_000),
            _ => {}
        }
        if let Some(p) = t.pressed
            && !t.held
            && hold(t.state, &t.settings, now).is_some()
        {
            wait = wait.min(HOLD.saturating_sub(p.elapsed()).as_millis() as i64 + 5);
        }
    }
    Duration::from_millis(wait.max(5) as u64)
}

fn main() {
    deck_sdk::leave_plugin_dir();
    let (deck, rx) = match deck_sdk::connect(&deck_sdk::Args::parse()) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("failed to connect to OpenDeck: {e}");
            std::process::exit(1);
        }
    };
    let mut timers = load();
    loop {
        let mut changed = false;
        match rx.recv_timeout(next_wait(&timers, now_ms())) {
            Ok(ev) => {
                let id = ev.context().as_str().map(String::from).unwrap_or_else(|| ev.context().to_string());
                match ev.event() {
                    "willAppear" => {
                        if let Some(old) = moved_from(&timers, &id, &ev.settings())
                            && let Some(t) = timers.remove(&old)
                        {
                            timers.insert(id.clone(), t);
                            changed = true;
                        }
                        let t = timers.entry(id).or_default();
                        (t.ctx, t.settings, t.shown, t.left) = (ev.context(), ev.settings(), true, None);
                        t.last.clear();
                        t.pressed = None;
                    }
                    // The timer itself goes on: the key may only be on another profile.
                    "willDisappear" => {
                        if let Some(t) = timers.get_mut(&id) {
                            t.shown = false;
                            t.left = Some(Instant::now());
                            t.pressed = None;
                        }
                    }
                    "didReceiveSettings" => {
                        if let Some(t) = timers.get_mut(&id) {
                            t.settings = ev.settings();
                            changed = t.state != State::Idle;
                        }
                    }
                    "keyDown" => {
                        if let Some(t) = timers.get_mut(&id) {
                            t.pressed = Some(Instant::now());
                            t.held = false;
                        }
                    }
                    "keyUp" => {
                        if let Some(t) = timers.get_mut(&id)
                            && t.pressed.take().is_some()
                            && !std::mem::take(&mut t.held)
                        {
                            t.set(tap(t.state, &t.settings, now_ms()));
                            changed = true;
                        }
                    }
                    // "Try the sound" on the settings page.
                    "sendToPlugin" if ev["payload"]["test"] == "sound" => {
                        if let Some(t) = timers.get_mut(&id) {
                            t.silence();
                            let mut s = t.settings.clone();
                            s["repeat"] = json!("once");
                            play(&s, t.quiet.clone());
                        }
                    }
                    "systemDidWakeUp" => timers.values_mut().for_each(|t| {
                        t.pressed = None;
                        t.last.clear();
                    }),
                    _ => {}
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let now = now_ms();
        for (id, t) in timers.iter_mut() {
            if t.left.is_some_and(|l| l.elapsed() >= ASK_AFTER) {
                t.left = None;
                if t.state != State::Idle && deleted(id) {
                    t.set(State::Idle);
                    changed = true;
                }
            }
            if !t.held
                && t.pressed.is_some_and(|p| p.elapsed() >= HOLD)
                && let Some(next) = hold(t.state, &t.settings, now)
            {
                t.held = true;
                t.set(next);
                changed = true;
            }
            changed |= t.finish(now);
        }
        if changed && let Err(e) = save(&timers) {
            deck.log(&format!("timer: could not save: {e}"));
        }
        for t in timers.values_mut().filter(|t| t.shown) {
            let svg = deck_sdk::style(draw(t.state, &t.settings, now), &t.settings);
            if svg != t.last {
                deck.set_image(&t.ctx, &svg_data_uri(&svg));
                t.last = svg;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MIN: i64 = 60_000;

    #[test]
    fn holding_without_an_action_does_not_keep_it_awake() {
        let wait = |s: Value| {
            let t = Timer { settings: s, pressed: Some(Instant::now() - HOLD), ..Default::default() };
            next_wait(&HashMap::from([(String::new(), t)]), 0).as_millis()
        };
        assert_eq!(wait(json!({"idleHold": "none"})), 60_000);
        assert_eq!(wait(json!({})), 5);
    }

    #[test]
    fn taps_start_and_add() {
        let s = json!({});
        let st = tap(State::Idle, &s, 0);
        assert_eq!(st, State::Running { end: 5 * MIN, total: 5 * MIN });
        // 2 minutes later 3 are left; a tap makes it 8 and the ring full again.
        assert_eq!(tap(st, &s, 2 * MIN), State::Running { end: 10 * MIN, total: 8 * MIN });
        let s = json!({"first": "25", "step": "custom", "stepCustom": "1,5"});
        let st = tap(State::Idle, &s, 0);
        assert_eq!(st, State::Running { end: 25 * MIN, total: 25 * MIN });
        assert_eq!(tap(st, &s, 0), State::Running { end: 26 * MIN + 30_000, total: 26 * MIN + 30_000 });
        // Never more than a day, and nonsense falls back to the default.
        let full = State::Running { end: MAX_MS, total: MAX_MS };
        assert_eq!(tap(full, &json!({}), 0), full);
        for bad in [json!({"step": "custom"}), json!({"step": "custom", "stepCustom": "-3"}), json!({"step": "x"})] {
            assert_eq!(step(&bad), 5 * MIN);
        }
    }

    #[test]
    fn other_press_choices() {
        let run = State::Running { end: 4 * MIN, total: 5 * MIN };
        let paused = State::Paused { left: 3 * MIN, total: 5 * MIN };
        assert_eq!(tap(run, &json!({"tap": "pause"}), MIN), paused);
        assert_eq!(tap(paused, &json!({}), 10 * MIN), State::Running { end: 13 * MIN, total: 5 * MIN });
        assert_eq!(tap(run, &json!({"tap": "restart"}), MIN), State::Running { end: 6 * MIN, total: 5 * MIN });
        assert_eq!(tap(run, &json!({"tap": "none"}), MIN), run);
        let done = State::Done { at: 0, alert: 0, total: 5 * MIN };
        assert_eq!(tap(done, &json!({}), MIN), State::Idle);
        assert_eq!(tap(done, &json!({"doneTap": "again"}), MIN), State::Running { end: 6 * MIN, total: 5 * MIN });
        assert_eq!(hold(run, &json!({}), MIN), Some(State::Idle));
        assert_eq!(hold(run, &json!({"hold": "pause"}), MIN), Some(paused));
        assert_eq!(hold(run, &json!({"hold": "restart"}), MIN), Some(State::Running { end: 6 * MIN, total: 5 * MIN }));
        assert_eq!(hold(run, &json!({"hold": "none"}), MIN), None);
        assert_eq!(hold(done, &json!({}), MIN), Some(State::Idle));
    }

    #[test]
    fn hold_when_idle_rings_at_the_full_hour() {
        let at = |h, m, s| {
            jiff::civil::date(2026, 12, 22).at(h, m, s, 0).to_zoned_datetime(TimeZone::system()).unwrap().timestamp().as_millisecond()
        };
        let now = at(16, 22, 30);
        let until = |end| Some(State::Running { end, total: end - now });
        assert_eq!(hold(State::Idle, &json!({}), now), until(at(17, 0, 0)));
        assert_eq!(hold(State::Idle, &json!({"idleHold": "half"}), now), until(at(16, 30, 0)));
        assert_eq!(hold(State::Idle, &json!({"idleHold": "none"}), now), None);
        // What a hold does to a running timer doesn't matter here.
        assert_eq!(hold(State::Idle, &json!({"hold": "none"}), now), until(at(17, 0, 0)));
        // At exactly :00 it means the next one, and it works across midnight.
        assert_eq!(next_mark(at(17, 0, 0), 60, &TimeZone::system()), at(18, 0, 0));
        assert_eq!(next_mark(at(23, 59, 59), 60, &TimeZone::system()), at(23, 59, 59) + 1000);
    }

    #[test]
    fn idle_key_is_only_a_symbol() {
        assert!(!draw(State::Idle, &json!({}), 0).contains("<text"));
        assert!(draw(State::Idle, &json!({"idle": "text"}), 0).contains(">5 min<"));
    }

    #[test]
    fn a_timer_follows_its_moved_key() {
        let s = json!({"step": "5"});
        let run = State::Running { end: 9, total: 5 };
        let key = |id: &str, state, left: Option<u64>| {
            let left = left.map(|ms| Instant::now() - Duration::from_millis(ms));
            (
                id.to_string(),
                Timer { ctx: json!(id), settings: json!({"step": "5"}), state, shown: left.is_none(), left, ..Default::default() },
            )
        };
        let from = |keys: Vec<(String, Timer)>, id: &str, s: &Value| moved_from(&HashMap::from_iter(keys), id, s);
        let (old, new) = ("d.Default.Keypad.2.0", "d.Default.Keypad.5.0");
        assert_eq!(from(vec![key(old, run, Some(10))], new, &s).as_deref(), Some(old));
        // The new place may have had a timer key before.
        assert_eq!(from(vec![key(old, run, Some(10)), key(new, State::Idle, Some(5000))], new, &s).as_deref(), Some(old));
        // Too late, still there, nothing running, other settings, another profile, or its own place.
        assert_eq!(from(vec![key(old, run, Some(1500))], new, &s), None);
        assert_eq!(from(vec![key(old, run, None)], new, &s), None);
        assert_eq!(from(vec![key(old, State::Idle, Some(10))], new, &s), None);
        assert_eq!(from(vec![key(old, run, Some(10))], new, &json!({})), None);
        assert_eq!(from(vec![key(old, run, Some(10))], "d.Games.Keypad.5.0", &s), None);
        assert_eq!(from(vec![key(old, run, Some(10))], old, &s), None);
        // An unplugged deck takes all keys away at once, and the new place has its own timer.
        assert_eq!(from(vec![key(old, run, Some(10)), key(new, State::Idle, Some(9))], new, &s), None);
        assert_eq!(from(vec![key(old, run, Some(10)), key(new, run, Some(5000))], new, &s), None);
    }

    #[test]
    fn a_deleted_key_is_recognised() {
        let p = json!({"keys": [null, {"action": {"uuid": ACTION}}, {"action": {"uuid": "other"}}, {"action": {"uuid": "opendeck.multiaction"}, "children": []}, {"action": 1}]});
        assert_eq!([0, 1, 2, 3, 4, 5].map(|i| no_timer_in(&p, i)), [true, false, true, false, false, false]);
        assert!(!no_timer_in(&json!({}), 0) && !no_timer_in(&Value::Null, 0));
        assert!(slot("d.Default.Keypad.2.0").unwrap().0.ends_with("opendeck/profiles/d/Default.json"));
        assert!(slot("d.Default.Keypad.2.1").is_none() && slot("x").is_none());
        // Profiles may have dots in their names, and folders, but lead nowhere else.
        assert!(slot("d.v1.5 games.Keypad.2.0").unwrap().0.ends_with("opendeck/profiles/d/v1.5 games.json"));
        assert!(slot("d.Work/Mail.Keypad.2.0").unwrap().0.ends_with("opendeck/profiles/d/Work/Mail.json"));
        assert!(slot("d.../../x.Keypad.2.0").is_none() && slot("d/e.P.Keypad.2.0").is_none());
    }

    #[test]
    fn full_hours_when_the_clocks_change() {
        let mark = |zone: &str, at: &str, every| {
            let zone = TimeZone::get(zone).unwrap();
            let end = next_mark(at.parse::<Timestamp>().unwrap().as_millisecond(), every, &zone);
            Timestamp::from_millisecond(end).unwrap().to_zoned_datetime(zone).strftime("%H:%M %:z").to_string()
        };
        // Helsinki: 03:00 becomes 04:00 in March, and 04:00 becomes 03:00 in October.
        assert_eq!(mark("Europe/Helsinki", "2027-03-28T00:30:00Z", 60), "04:00 +03:00");
        assert_eq!(mark("Europe/Helsinki", "2027-10-31T00:30:00Z", 60), "03:00 +02:00");
        // Zones that are not whole hours from UTC.
        assert_eq!(mark("Asia/Kathmandu", "2027-01-01T00:00:00Z", 60), "06:00 +05:45");
        assert_eq!(mark("America/St_Johns", "2027-01-01T00:00:00Z", 30), "21:00 -03:30");
    }

    #[test]
    fn state_survives_saving() {
        for st in [
            State::Idle,
            State::Running { end: 9, total: 5 },
            State::Paused { left: 3, total: 5 },
            State::Done { at: 1, alert: 2, total: 5 },
        ] {
            assert_eq!(State::from_json(&st.to_json()), st);
        }
    }

    #[test]
    fn texts() {
        assert_eq!(clock(5 * MIN), "5:00");
        assert_eq!(clock(5 * MIN - 1), "5:00");
        assert_eq!(clock(5 * MIN - 1000), "4:59");
        assert_eq!(clock(65 * MIN), "1:05:00");
        assert_eq!(clock(-5), "0:00");
        assert_eq!(words(90 * MIN), "1 h 30 min");
        assert_eq!(words(30_000), "30 s");
    }

    #[test]
    fn flashes_then_rests() {
        let done = State::Done { at: 0, alert: 0, total: MIN };
        assert!(flashing(done, &json!({}), 59_000) && !flashing(done, &json!({}), 60_000));
        assert!(!flashing(done, &json!({"flash": "off"}), 0));
        assert!(flashing(done, &json!({"flash": "always"}), MAX_MS));
        assert!(draw(done, &json!({}), 100).contains("#d31010"));
        assert!(!draw(done, &json!({}), 600).contains("#d31010"));
        assert!(draw(done, &json!({}), 3 * MIN).contains(">3 min ago<"));
    }

    #[test]
    fn wakes_when_the_second_changes() {
        let mut t = HashMap::new();
        assert_eq!(next_wait(&t, 0), Duration::from_secs(60));
        t.insert("a".into(), Timer { state: State::Running { end: 10_300, total: 20_000 }, ..Default::default() });
        assert_eq!(next_wait(&t, 0), Duration::from_millis(305));
    }

    #[test]
    fn end_sounds_exist() {
        for name in ["alarm", "bell", "chime", "ocean"] {
            let file = std::path::Path::new(sound(&json!({"sound": name})).unwrap().0);
            // Not every computer has every sound theme.
            assert!(file.exists() || !file.parent().unwrap().exists(), "{name}");
        }
        assert!(sound(&json!({"sound": "off"})).is_none());
    }
}
