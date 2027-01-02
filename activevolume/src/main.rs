//! Volume plugin for OpenDeck (KDE Plasma, PipeWire):
//! - Focused App Volume: the app in the focused window (lockable to one app)
//! - System Output / Microphone: the default output and input devices

mod audio;
mod focus;
mod icons;
mod locks;

use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use deck_sdk::{Deck, EventExt, key, xml_escape};
use serde_json::{Value, json};

use audio::{Device, DeviceKind, Stream};
use focus::WindowInfo;

// Focused-app action: "dev.deckplugins.activevolume.dial" (anything not below).
const OUT_ACTION: &str = "dev.deckplugins.activevolume.output";
const IN_ACTION: &str = "dev.deckplugins.activevolume.input";
const LONG_PRESS: Duration = Duration::from_millis(500);
/// The picker closes, and a brief pick ends, after this long without input.
const IDLE: Duration = Duration::from_secs(5);
/// How many focused apps to remember, before filtering for ones with sound.
const HISTORY: usize = 40;

const SPEAKER_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path fill="#cfd8dc" d="M8 18h8l10-9v30l-10-9H8z"/><path fill="none" stroke="#cfd8dc" stroke-width="3.5" stroke-linecap="round" d="M32 17a10 10 0 0 1 0 14M37 12a17 17 0 0 1 0 24"/></svg>"##;
const MIC_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><rect x="17" y="5" width="14" height="25" rx="7" fill="#cfd8dc"/><path d="M11 22a13 13 0 0 0 26 0" fill="none" stroke="#cfd8dc" stroke-width="3.5" stroke-linecap="round"/><path d="M24 35v7M17 43h14" stroke="#cfd8dc" stroke-width="3.5" stroke-linecap="round"/></svg>"##;
const LOCK_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="18" viewBox="0 0 14 18"><path d="M3.5 8V5.5a3.5 3.5 0 0 1 7 0V8" fill="none" stroke="#ffcc80" stroke-width="2"/><rect x="1" y="8" width="12" height="9" rx="2" fill="#ffcc80"/></svg>"##;

enum Msg {
    Deck(Value),
    Focus(WindowInfo),
    AudioChanged,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    App,
    Device(DeviceKind),
}

impl Kind {
    fn from_action(action: &str) -> Kind {
        match action {
            OUT_ACTION => Kind::Device(DeviceKind::Output),
            IN_ACTION => Kind::Device(DeviceKind::Input),
            _ => Kind::App,
        }
    }
}

struct Instance {
    context: Value,
    action: String,
    kind: Kind,
    controller: String,
    settings: Value,
    last_render: String,
    locked: Option<Choice>,
    mode: Mode,
    /// When the dial or key went down. None again once the dial is turned, so
    /// that letting go after a turn is not a press.
    press_at: Option<Instant>,
}

/// An app the dial can be pointed at instead of the focused one.
#[derive(Clone, Debug)]
enum Choice {
    /// Back to following focus (first entry of the picker; unlocks).
    Follow,
    Win(WindowInfo),
    /// A favourite, matched by audio name or executable.
    Fav(String),
}

/// Dial state on top of following focus or a lock.
enum Mode {
    Normal,
    /// Turning scrolls `list`; press picks for a while, hold locks.
    Picking {
        list: Vec<Choice>,
        pos: usize,
        since: Instant,
    },
    /// Controls `choice` until the dial has been idle for `IDLE`.
    Brief {
        choice: Choice,
        since: Instant,
    },
}

/// Same application: same process when known, else same window class.
fn same_app(a: &WindowInfo, b: &WindowInfo) -> bool {
    if a.pid > 1 && b.pid > 1 { a.pid == b.pid } else { !a.resource_class.is_empty() && a.resource_class == b.resource_class }
}

fn same_choice(a: &Choice, b: &Choice) -> bool {
    match (a, b) {
        (Choice::Follow, Choice::Follow) => true,
        (Choice::Win(x), Choice::Win(y)) => same_app(x, y),
        (Choice::Fav(x), Choice::Fav(y)) => x == y,
        _ => false,
    }
}

/// Move a newly focused window to the front of the history, one entry per app.
fn push_recent(recent: &mut Vec<WindowInfo>, w: &WindowInfo) {
    recent.retain(|r| !same_app(r, w));
    recent.insert(0, w.clone());
    recent.truncate(HISTORY);
}

impl Instance {
    fn picks_favorites(&self) -> bool {
        self.settings["pickFrom"].as_str() == Some("favorites")
    }
    fn favorites(&self) -> Vec<String> {
        self.settings["favorites"].as_str().unwrap_or("").split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
    }
    fn recent_count(&self) -> usize {
        let s = &self.settings["recentCount"];
        s.as_u64().map(|v| v as usize).or_else(|| s.as_str()?.parse().ok()).unwrap_or(5).clamp(2, 10)
    }
    fn step(&self) -> i64 {
        let s = &self.settings["step"];
        s.as_f64().map(|v| v as i64).or_else(|| s.as_str()?.parse().ok()).unwrap_or(2).clamp(1, 25)
    }
    fn max(&self) -> u32 {
        if self.settings["allowBoost"].as_bool().unwrap_or(false) { 150 } else { 100 }
    }
    fn fallback_previous(&self) -> bool {
        self.settings["fallback"].as_str().unwrap_or("previous") == "previous"
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Status {
    Focused,
    Previous,
    Locked,
    Brief,
    Picking,
    NoAudio,
    NoFocus,
    Device,
    NoDevice,
}

struct View {
    name: String,
    icon: String,
    volume: Option<u32>,
    muted: bool,
    status: Status,
    hint: String,
    /// Replaces the volume text (e.g. "Focus" for the picker's first entry).
    value: Option<String>,
}

/// What a press or touch should do once we know whether it was long.
#[derive(Clone, Copy)]
enum Gesture {
    Short,
    Long,
}

struct App {
    deck: Deck,
    locks: locks::Locks,
    instances: HashMap<String, Instance>,
    focused: Option<WindowInfo>,
    previous: Option<WindowInfo>,
    /// Recently focused apps, newest first.
    recent: Vec<WindowInfo>,
    streams: Vec<Stream>,
    outputs: Vec<Device>,
    inputs: Vec<Device>,
    icons: icons::Icons,
    speaker_icon: String,
    mic_icon: String,
    focus_error: Option<String>,
}

/// Normalise names for loose matching: "org.mozilla.firefox" → "firefox".
fn norm(s: &str) -> String {
    let s = s.trim().trim_end_matches(".desktop");
    let last = s.rsplit('.').next().unwrap_or(s);
    last.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// Which playback streams belong to a window's application.
fn streams_for<'a>(w: &WindowInfo, streams: &'a [Stream]) -> Vec<&'a Stream> {
    if w.pid > 1 {
        // The window's process or any of its children (Chromium, Electron and
        // Firefox often play audio from a helper process).
        let by_pid: Vec<&Stream> = streams.iter().filter(|s| s.pids.iter().any(|&p| audio::is_descendant(p, w.pid))).collect();
        if !by_pid.is_empty() {
            return by_pid;
        }
    }
    let names: Vec<String> =
        [&w.desktop_file, &w.resource_class, &w.resource_name].iter().map(|s| norm(s)).filter(|s| s.len() >= 3).collect();
    if names.is_empty() {
        return Vec::new();
    }
    streams
        .iter()
        .filter(|s| [&s.binary, &s.app_name, &s.app_id, &s.icon_name].iter().map(|x| norm(x)).any(|x| x.len() >= 3 && names.contains(&x)))
        .collect()
}

fn steam_window_id(w: &WindowInfo) -> Option<u32> {
    [&w.resource_class, &w.desktop_file, &w.resource_name].iter().find_map(|s| {
        let lower = s.to_ascii_lowercase();
        let n = lower.strip_prefix("steam_app_").or_else(|| lower.strip_prefix("steam-"))?;
        n.trim_end_matches(".desktop").parse::<u32>().ok()
    })
}

fn steam_scope_id(scope: &str) -> Option<u32> {
    let tail = scope.split_once("/app-steam-app")?.1;
    tail.split_once('-')?.0.parse().ok()
}

fn steam_icon(w: &WindowInfo, streams: &[&Stream]) -> Option<String> {
    let id = steam_window_id(w).or_else(|| {
        std::iter::once(w.pid).chain(streams.iter().flat_map(|s| s.pids.iter().copied())).filter(|&p| p > 1).find_map(|p| {
            let scope = std::fs::read_to_string(format!("/proc/{p}/cgroup")).ok()?;
            steam_scope_id(&scope)
        })
    })?;
    Some(format!("steam_icon_{id}"))
}

fn steam_title(w: &WindowInfo) -> Option<String> {
    let id = steam_window_id(w)?;
    static TITLES: std::sync::LazyLock<std::sync::Mutex<HashMap<u32, String>>> = std::sync::LazyLock::new(Default::default);
    let mut titles = TITLES.lock().ok()?;
    if let Some(t) = titles.get(&id) {
        return Some(t.clone());
    }
    let root = std::path::PathBuf::from(std::env::var_os("HOME")?).join(".local/share/Steam");
    let libs = std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")).unwrap_or_default();
    for lib in std::iter::once(root).chain(
        libs.lines().filter(|l| l.trim_start().starts_with("\"path\"")).filter_map(|l| l.split('"').nth(3)).map(std::path::PathBuf::from),
    ) {
        if !lib.is_absolute() {
            continue;
        }
        if let Ok(acf) = std::fs::read_to_string(lib.join(format!("steamapps/appmanifest_{id}.acf")))
            && let Some(t) =
                acf.lines().find(|l| l.trim_start().starts_with("\"name\"")).and_then(|l| l.split('"').nth(3)).filter(|n| !n.is_empty())
        {
            titles.insert(id, t.into());
            return Some(t.into());
        }
    }
    (!w.caption.is_empty()).then(|| w.caption.clone())
}
fn favorite_matches(s: &Stream, label: &str) -> bool {
    let key = label.trim().to_lowercase();
    !key.is_empty() && [&s.binary, &s.app_name, &s.app_id].iter().any(|a| a.to_lowercase() == key)
}
fn process_alive(pid: u32) -> bool {
    pid <= 1 || std::path::Path::new(&format!("/proc/{pid}")).exists()
}

impl App {
    fn devices(&self, kind: DeviceKind) -> &[Device] {
        match kind {
            DeviceKind::Output => &self.outputs,
            DeviceKind::Input => &self.inputs,
        }
    }

    fn devices_mut(&mut self, kind: DeviceKind) -> &mut Vec<Device> {
        match kind {
            DeviceKind::Output => &mut self.outputs,
            DeviceKind::Input => &mut self.inputs,
        }
    }

    fn window_name(&mut self, w: &WindowInfo) -> String {
        if let Some(title) = steam_title(w) {
            return title;
        }
        let meta = self.icons.app_meta(&w.desktop_file, &w.resource_class, &w.resource_name);
        if let Some(n) = meta.name.filter(|n| !n.is_empty()) {
            return n;
        }
        let base = if !w.resource_class.is_empty() { &w.resource_class } else { &w.caption };
        let base = base.rsplit('.').next().unwrap_or(base);
        let mut c = base.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => "Unknown".into(),
        }
    }

    fn window_icon(&mut self, w: &WindowInfo, streams: &[&Stream]) -> String {
        let meta = self.icons.app_meta(&w.desktop_file, &w.resource_class, &w.resource_name);
        let icon_name = meta.icon.unwrap_or_default();
        let stream_icon = streams.first().map(|s| s.icon_name.clone()).unwrap_or_default();
        let class_lower = w.resource_class.to_lowercase();
        let game_icon = steam_icon(w, streams).unwrap_or_default();
        // Windows and sounds may name an icon, but not a file.
        let name = |s| if str::contains(s, '/') { "" } else { s };
        let cands = [
            game_icon.as_str(),
            icon_name.as_str(),
            name(&w.desktop_file),
            name(&stream_icon),
            name(&w.resource_class),
            name(&class_lower),
        ];
        self.icons.icon_uri(&cands).unwrap_or_else(|| self.speaker_icon.clone())
    }

    /// Remember the focused window as "previous" once it is seen playing audio.
    fn note_audio_owner(&mut self) {
        if let Some(f) = &self.focused
            && !streams_for(f, &self.streams).is_empty()
        {
            self.previous = Some(f.clone());
        }
    }

    /// The window (or stand-in for a favourite) and stream indexes of a choice.
    fn choice_target(&self, c: &Choice) -> (Option<WindowInfo>, Vec<u32>) {
        match c {
            Choice::Follow => (None, Vec::new()),
            Choice::Win(w) => (Some(w.clone()), streams_for(w, &self.streams).iter().map(|s| s.index).collect()),
            Choice::Fav(label) => (
                Some(WindowInfo { resource_class: label.clone(), ..Default::default() }),
                self.streams.iter().filter(|s| favorite_matches(s, label)).map(|s| s.index).collect(),
            ),
        }
    }

    /// What the picker and strip taps offer: favourites, or the most recently
    /// focused apps that have sound right now.
    fn choices(&self, inst: &Instance) -> Vec<Choice> {
        if inst.picks_favorites() {
            return inst.favorites().into_iter().map(Choice::Fav).collect();
        }
        self.recent
            .iter()
            .filter(|w| process_alive(w.pid) && !streams_for(w, &self.streams).is_empty())
            .take(inst.recent_count())
            .cloned()
            .map(Choice::Win)
            .collect()
    }

    /// The choice shown on the dial right now, if it is not following focus.
    fn shown_choice(inst: &Instance) -> Option<&Choice> {
        match &inst.mode {
            Mode::Picking { list, pos, .. } => list.get(*pos),
            Mode::Brief { choice, .. } => Some(choice),
            Mode::Normal => inst.locked.as_ref(),
        }
    }

    /// The window an app instance controls right now, and the indexes of its streams.
    fn target(&self, inst: &Instance) -> (Option<WindowInfo>, Vec<u32>, Status) {
        let ids = |v: Vec<&Stream>| v.iter().map(|s| s.index).collect::<Vec<_>>();
        match &inst.mode {
            Mode::Picking { list, pos, .. } => {
                let (w, i) = list.get(*pos).map(|c| self.choice_target(c)).unwrap_or_default();
                return (w, i, Status::Picking);
            }
            Mode::Brief { choice, .. } => {
                let (w, i) = self.choice_target(choice);
                return (w, i, Status::Brief);
            }
            Mode::Normal => {}
        }
        if let Some(l) = &inst.locked {
            let (w, i) = self.choice_target(l);
            return (w, i, Status::Locked);
        }
        let focused_streams = self.focused.as_ref().map(|f| streams_for(f, &self.streams)).unwrap_or_default();
        if let Some(f) = &self.focused
            && !focused_streams.is_empty()
        {
            return (Some(f.clone()), ids(focused_streams), Status::Focused);
        }
        if inst.fallback_previous()
            && let Some(p) = &self.previous
        {
            let s = streams_for(p, &self.streams);
            if !s.is_empty() {
                return (Some(p.clone()), ids(s), Status::Previous);
            }
        }
        match &self.focused {
            Some(f) => (Some(f.clone()), Vec::new(), Status::NoAudio),
            None => (None, Vec::new(), Status::NoFocus),
        }
    }

    fn view(&mut self, ctx: &str) -> View {
        let inst = &self.instances[ctx];
        if let Kind::Device(kind) = inst.kind {
            let icon = if kind == DeviceKind::Output { self.speaker_icon.clone() } else { self.mic_icon.clone() };
            let label = if kind == DeviceKind::Output { "default output" } else { "default input" };
            let devs = self.devices(kind);
            return match devs.iter().find(|d| d.is_default).or(devs.first()) {
                Some(d) => View {
                    name: inst.settings["label"].as_str().map(str::trim).filter(|l| !l.is_empty()).unwrap_or(&d.short).to_string(),
                    icon,
                    volume: Some(d.volume),
                    muted: d.muted,
                    status: Status::Device,
                    hint: if devs.len() > 1 { format!("{label} · {} devices", devs.len()) } else { label.to_string() },
                    value: None,
                },
                None => View {
                    name: if kind == DeviceKind::Output { "Output".into() } else { "Microphone".into() },
                    icon,
                    volume: None,
                    muted: false,
                    status: Status::NoDevice,
                    hint: "no device found".into(),
                    value: None,
                },
            };
        }
        let (win, idx, status) = self.target(inst);
        let silent = idx.is_empty();
        let hint = match &inst.mode {
            Mode::Picking { list, pos, .. } => match list.get(*pos) {
                Some(Choice::Follow) if inst.locked.is_some() => format!("{}/{} · unlock", pos + 1, list.len()),
                Some(Choice::Follow) => format!("{}/{} · focused app", pos + 1, list.len()),
                _ => format!("{}/{} · hold: lock", pos + 1, list.len()),
            },
            Mode::Brief { since, .. } => {
                let left = IDLE.saturating_sub(since.elapsed()).as_secs_f64().ceil().max(1.0);
                format!("picked · back in {left:.0} s")
            }
            Mode::Normal if self.focus_error.is_some() && status != Status::Locked => "focus tracking failed".to_string(),
            Mode::Normal => match status {
                Status::Focused => "focused app",
                Status::Previous => "last app with sound",
                Status::Locked if silent => "locked · not playing",
                Status::Locked => "locked",
                Status::NoAudio => "not playing audio",
                _ => "waiting for focus",
            }
            .to_string(),
        };
        let fav_name = match Self::shown_choice(inst) {
            Some(Choice::Fav(label)) => Some(label.clone()),
            _ => None,
        };
        let follow_entry = status == Status::Picking && matches!(Self::shown_choice(inst), Some(Choice::Follow));
        if follow_entry {
            return View {
                name: "Follow focus".into(),
                icon: self.speaker_icon.clone(),
                volume: None,
                muted: false,
                status,
                hint,
                value: Some("Focus".into()),
            };
        }
        let Some(win) = win else {
            return View {
                name: "Active app".into(),
                icon: self.speaker_icon.clone(),
                volume: None,
                muted: false,
                status,
                hint,
                value: None,
            };
        };
        let streams: Vec<Stream> = self.streams.iter().filter(|s| idx.contains(&s.index)).cloned().collect();
        let refs: Vec<&Stream> = streams.iter().collect();
        let name = fav_name.unwrap_or_else(|| self.window_name(&win));
        let icon = self.window_icon(&win, &refs);
        let volume = streams.iter().map(|s| s.volume).max();
        let muted = !streams.is_empty() && streams.iter().all(|s| s.muted);
        View { name, icon, volume, muted, status, hint, value: None }
    }

    fn render_all(&mut self) {
        let keys: Vec<String> = self.instances.keys().cloned().collect();
        for k in keys {
            self.render(&k);
        }
    }

    fn render(&mut self, ctx: &str) {
        if !self.instances.contains_key(ctx) {
            return;
        }
        let v = self.view(ctx);
        let inst = self.instances.get_mut(ctx).unwrap();
        let max = inst.max();
        if inst.controller == "Encoder" {
            let (value, value_color) = match (v.volume, v.muted, v.status) {
                _ if v.value.is_some() => (v.value.clone().unwrap_or_default(), "#4fc3f7"),
                (_, true, _) => ("Muted".to_string(), "#ff6b5e"),
                (Some(vol), false, _) => (format!("{vol}%"), if vol > 100 { "#ffb74d" } else { "#ffffff" }),
                (None, _, Status::NoFocus) => ("—".to_string(), "#9e9e9e"),
                (None, _, Status::NoDevice) => ("—".to_string(), "#9e9e9e"),
                (None, _, _) => ("No audio".to_string(), "#9e9e9e"),
            };
            let fill = if v.muted {
                "#5f6368"
            } else if v.volume.unwrap_or(0) > 100 {
                "#ffb74d"
            } else if v.status == Status::Device && inst.kind == Kind::Device(DeviceKind::Input) {
                "#81c784"
            } else {
                "#4fc3f7"
            };
            let hint_color = match v.status {
                Status::Picking => "#4fc3f7",
                Status::Previous | Status::Locked | Status::Brief => "#ffcc80",
                _ => "#8a8a8a",
            };
            let bar = (v.volume.unwrap_or(0) as f64 * 100.0 / max as f64).min(100.0);
            let fb = json!({
                "icon": v.icon,
                "title": {"value": v.name},
                "value": {"value": value, "color": value_color},
                "indicator": {"value": bar, "bar_fill_c": fill},
                "hint": {"value": v.hint, "color": hint_color},
                "lock": {"value": deck_sdk::svg_data_uri(LOCK_SVG), "enabled": v.status == Status::Locked},
            });
            let fb = deck_sdk::strip(fb, &inst.settings);
            let sig = fb.to_string();
            if sig != inst.last_render {
                inst.last_render = sig;
                self.deck.set_feedback(&inst.context, fb);
            }
        } else {
            let svg = deck_sdk::style(key_svg(&v, max, inst.kind == Kind::Device(DeviceKind::Input)), &inst.settings);
            if svg != inst.last_render {
                self.deck.set_image(&inst.context, &deck_sdk::svg_data_uri(&svg));
                inst.last_render = svg;
            }
        }
    }

    fn snap(current: u32, ticks: i64, step: i64, max: u32) -> u32 {
        // Snap to the step grid first, so 37% with step 2 goes 38 → 40 → 42.
        let base = ((current as f64 / step as f64).round() as i64) * step;
        (base + ticks * step).clamp(0, max as i64) as u32
    }

    fn adjust(&mut self, ctx: &str, ticks: i64) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let (max, step, context) = (inst.max(), inst.step(), inst.context.clone());
        if let Kind::Device(kind) = inst.kind {
            let Some(d) = self.devices_mut(kind).iter_mut().find(|d| d.is_default) else {
                self.deck.show_alert(&context);
                return;
            };
            let new = Self::snap(d.volume, ticks, step, max);
            if new != d.volume {
                audio::set_device_volume(kind, &d.name, new);
                d.volume = new;
            }
            if ticks > 0 && d.muted {
                audio::set_device_mute(kind, &d.name, false);
                d.muted = false;
            }
            self.render_all();
            return;
        }
        let (_, idx, _) = self.target(inst);
        if idx.is_empty() {
            self.deck.show_alert(&context);
            return;
        }
        let current = self.streams.iter().filter(|s| idx.contains(&s.index)).map(|s| s.volume).max().unwrap_or(0);
        let new = Self::snap(current, ticks, step, max);
        for s in self.streams.iter_mut().filter(|s| idx.contains(&s.index)) {
            if s.volume != new {
                audio::set_volume(s.index, new);
                s.volume = new;
            }
            if ticks > 0 && s.muted {
                audio::set_mute(s.index, false);
                s.muted = false;
            }
        }
        self.render_all();
    }

    fn toggle_mute(&mut self, ctx: &str) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let context = inst.context.clone();
        if let Kind::Device(kind) = inst.kind {
            match self.devices_mut(kind).iter_mut().find(|d| d.is_default) {
                Some(d) => {
                    d.muted = !d.muted;
                    audio::set_device_mute(kind, &d.name, d.muted);
                }
                None => self.deck.show_alert(&context),
            }
            self.render_all();
            return;
        }
        let (_, idx, _) = self.target(inst);
        if idx.is_empty() {
            self.deck.show_alert(&context);
            return;
        }
        let mute = !self.streams.iter().filter(|s| idx.contains(&s.index)).all(|s| s.muted);
        for s in self.streams.iter_mut().filter(|s| idx.contains(&s.index)) {
            audio::set_mute(s.index, mute);
            s.muted = mute;
        }
        self.render_all();
    }

    /// App: reset to 100% and unmute.
    fn reset(&mut self, ctx: &str) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let (_, idx, _) = self.target(inst);
        for s in self.streams.iter_mut().filter(|s| idx.contains(&s.index)) {
            audio::set_volume(s.index, 100);
            audio::set_mute(s.index, false);
            s.volume = 100;
            s.muted = false;
        }
        self.render_all();
    }

    /// App: lock onto the app currently shown, or unlock.
    fn toggle_lock(&mut self, ctx: &str) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let context = inst.context.clone();
        let new_lock = if inst.locked.is_some() {
            None
        } else {
            match self.target(inst).0 {
                Some(w) => Some(Choice::Win(w)),
                None => {
                    self.deck.show_alert(&context);
                    return;
                }
            }
        };
        let inst = self.instances.get_mut(ctx).unwrap();
        inst.mode = Mode::Normal;
        inst.locked = new_lock;
        self.deck.show_ok(&context);
        self.render_all();
    }

    /// Output / input: make the next device the default.
    fn next_device(&mut self, ctx: &str) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let Kind::Device(kind) = inst.kind else { return };
        let context = inst.context.clone();
        let devs = audio::list_devices(kind);
        if devs.len() < 2 {
            self.deck.show_alert(&context);
            return;
        }
        // list_devices puts the default first, so the next one is index 1 —
        // but cycle by name order so repeated presses visit every device.
        let mut names: Vec<&Device> = devs.iter().collect();
        names.sort_by(|a, b| a.name.cmp(&b.name));
        let cur = names.iter().position(|d| d.is_default).unwrap_or(0);
        let next = names[(cur + 1) % names.len()];
        audio::set_default_device(kind, &next.name);
        self.refresh();
    }

    fn press(&mut self, ctx: &str, g: Gesture) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let dial = inst.controller == "Encoder";
        match (inst.kind, g) {
            (Kind::App, _) if dial => self.dial_press(ctx, g),
            (_, Gesture::Short) => self.toggle_mute(ctx),
            (Kind::App, Gesture::Long) => self.toggle_lock(ctx),
            (Kind::Device(_), Gesture::Long) => self.next_device(ctx),
        }
    }

    /// App dial. Picker open: press picks for a while, hold locks.
    /// Otherwise: press opens the picker, hold mutes.
    fn dial_press(&mut self, ctx: &str, g: Gesture) {
        let Some(inst) = self.instances.get_mut(ctx) else { return };
        if let Mode::Picking { list, pos, .. } = &inst.mode {
            let choice = list.get(*pos).cloned().unwrap_or(Choice::Follow);
            inst.mode = Mode::Normal;
            match (choice, g) {
                (Choice::Follow, _) => {
                    inst.locked = None;
                    self.deck.show_ok(&inst.context);
                }
                (c, Gesture::Short) => inst.mode = Mode::Brief { choice: c, since: Instant::now() },
                (c, Gesture::Long) => {
                    inst.locked = Some(c);
                    self.deck.show_ok(&inst.context);
                }
            }
            self.render(ctx);
            return;
        }
        match g {
            Gesture::Short => self.open_picker(ctx),
            Gesture::Long => {
                self.keep_brief(ctx);
                self.toggle_mute(ctx);
            }
        }
    }

    fn open_picker(&mut self, ctx: &str) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let choices = self.choices(inst);
        let current = match &inst.mode {
            Mode::Brief { choice, .. } => Some(choice.clone()),
            _ => inst.locked.clone(),
        };
        if choices.is_empty() && current.is_none() {
            self.deck.show_alert(&inst.context);
            return;
        }
        let controlled = self.target(inst).0;
        let mut list = vec![Choice::Follow];
        list.extend(choices);
        // Start on what the dial controls now, so one notch moves to another app.
        let pos = current
            .as_ref()
            .and_then(|c| list.iter().position(|x| same_choice(x, c)))
            .or_else(|| controlled.as_ref().and_then(|w| list.iter().position(|x| matches!(x, Choice::Win(v) if same_app(v, w)))))
            .unwrap_or(if list.len() > 1 { 1 } else { 0 });
        self.instances.get_mut(ctx).unwrap().mode = Mode::Picking { list, pos, since: Instant::now() };
        self.render(ctx);
    }

    /// Any use of the dial during a brief pick restarts its countdown.
    fn keep_brief(&mut self, ctx: &str) {
        if let Some(Instance { mode: Mode::Brief { since, .. }, .. }) = self.instances.get_mut(ctx) {
            *since = Instant::now();
        }
    }

    /// Turning while the picker is open moves through it. Returns whether it was open.
    fn scroll_picker(&mut self, ctx: &str, ticks: i64) -> bool {
        let Some(Instance { mode: Mode::Picking { list, pos, since }, .. }) = self.instances.get_mut(ctx) else { return false };
        *pos = (*pos as i64 + ticks).rem_euclid(list.len() as i64) as usize;
        *since = Instant::now();
        self.render(ctx);
        true
    }

    /// Close idle pickers, end idle brief picks and update their countdowns.
    /// Returns whether any dial is still in one of those modes.
    fn tick(&mut self) -> bool {
        let mut active = false;
        let mut touched = Vec::new();
        for (k, inst) in self.instances.iter_mut() {
            let since = match &inst.mode {
                Mode::Picking { since, .. } | Mode::Brief { since, .. } => *since,
                Mode::Normal => continue,
            };
            if since.elapsed() >= IDLE {
                inst.mode = Mode::Normal;
            } else {
                active = true;
            }
            touched.push(k.clone());
        }
        for k in touched {
            self.render(&k);
        }
        active
    }

    fn refresh(&mut self) {
        self.streams = audio::list_streams();
        let need = |k: DeviceKind| self.instances.values().any(|i| i.kind == Kind::Device(k));
        let (need_out, need_in) = (need(DeviceKind::Output), need(DeviceKind::Input));
        if need_out {
            self.outputs = audio::list_devices(DeviceKind::Output);
        }
        if need_in {
            self.inputs = audio::list_devices(DeviceKind::Input);
        }
        // Drop locks on apps that have quit.
        for inst in self.instances.values_mut() {
            if let Some(Choice::Win(l)) = &inst.locked
                && !process_alive(l.pid)
            {
                inst.locked = None;
            }
            if let Mode::Brief { choice: Choice::Win(w), .. } = &inst.mode
                && !process_alive(w.pid)
            {
                inst.mode = Mode::Normal;
            }
        }
        self.keep_locks();
        self.note_audio_owner();
        self.render_all();
    }

    fn keep_locks(&mut self) {
        self.locks.keep(self.instances.iter().map(|(ctx, i)| (ctx.as_str(), i.locked.as_ref())));
    }

    fn pi_status(&mut self, ctx: &str) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let (context, action, kind) = (inst.context.clone(), inst.action.clone(), inst.kind);
        let v = self.view(ctx);
        let payload = match kind {
            Kind::Device(k) => json!({
                "status": format!("Default {}: {}", if k == DeviceKind::Output { "output" } else { "input" }, v.name),
                "devices": self.devices(k).iter().map(|d| format!("{}{} — {}%{}", if d.is_default {"● "} else {""}, d.description, d.volume, if d.muted {" (muted)"} else {""})).collect::<Vec<_>>(),
            }),
            Kind::App => {
                let focused = self.focused.as_ref().map(|f| format!("{} — pid {}, class \"{}\"", f.caption, f.pid, f.resource_class));
                let controlling = match v.volume {
                    Some(vol) => format!(
                        "{} — {}%{}{}",
                        v.name,
                        vol,
                        if v.muted { " (muted)" } else { "" },
                        if v.status == Status::Locked { " [locked]" } else { "" }
                    ),
                    None => format!("{} (no audio stream){}", v.name, if v.status == Status::Locked { " [locked]" } else { "" }),
                };
                json!({
                    "status": self.focus_error.clone().unwrap_or_else(|| "Focus tracking active (KWin script)".into()),
                    "focused": focused.unwrap_or_else(|| "none yet".into()),
                    "controlling": controlling,
                    "apps":self.streams.iter().map(|s|&s.app_name).collect::<Vec<_>>(), "streams": self.streams.iter().map(|s| format!("{} [{}] {}%{}", s.app_name, s.binary, s.volume, if s.muted {" muted"} else {""})).collect::<Vec<_>>(),
                })
            }
        };
        self.deck.send_to_pi(&context, &action, payload);
    }

    fn handle_deck(&mut self, ev: Value) {
        let ctx = key(&ev["context"]);
        match ev.event() {
            "willAppear" => {
                let action = ev.action().to_string();
                let kind = Kind::from_action(&action);
                let inst = Instance {
                    context: ev.context(),
                    kind,
                    action,
                    controller: ev.controller().to_string(),
                    settings: ev.settings(),
                    last_render: String::new(),
                    locked: if kind == Kind::App { self.locks.get(&ctx) } else { None },
                    mode: Mode::Normal,
                    press_at: None,
                };
                let is_device = matches!(inst.kind, Kind::Device(_));
                self.instances.insert(ctx.clone(), inst);
                if is_device {
                    self.refresh();
                } else {
                    self.render(&ctx);
                }
            }
            "willDisappear" => {
                self.instances.remove(&ctx);
            }
            "didReceiveSettings" => {
                if let Some(inst) = self.instances.get_mut(&ctx) {
                    inst.settings = ev.settings();
                    inst.mode = Mode::Normal;
                    inst.last_render.clear();
                }
                self.render(&ctx);
            }
            "dialRotate" => {
                let ticks = ev["payload"]["ticks"].as_i64().unwrap_or(0);
                if ticks != 0 {
                    if let Some(inst) = self.instances.get_mut(&ctx) {
                        inst.press_at = None;
                    }
                    if !self.scroll_picker(&ctx, ticks) {
                        self.keep_brief(&ctx);
                        self.adjust(&ctx, ticks);
                    }
                }
            }
            "dialDown" | "keyDown" => {
                if let Some(inst) = self.instances.get_mut(&ctx) {
                    inst.press_at = Some(Instant::now());
                }
            }
            "dialUp" | "keyUp" => {
                let held = self.instances.get_mut(&ctx).and_then(|i| i.press_at.take()).map(|t| t.elapsed() >= LONG_PRESS);
                match held {
                    Some(true) => self.press(&ctx, Gesture::Long),
                    Some(false) => self.press(&ctx, Gesture::Short),
                    None => {}
                }
            }
            "touchTap" => {
                let hold = ev["payload"]["hold"].as_bool().unwrap_or(false);
                let kind = self.instances.get(&ctx).map(|i| i.kind);
                match (kind, hold) {
                    (Some(Kind::App), false) => {
                        // Tap mutes whatever the dial controls now (focused, briefly picked or locked app).
                        if let Some(i) = self.instances.get_mut(&ctx)
                            && matches!(i.mode, Mode::Picking { .. })
                        {
                            i.mode = Mode::Normal;
                        }
                        self.keep_brief(&ctx);
                        self.toggle_mute(&ctx);
                    }
                    (Some(_), false) => self.toggle_mute(&ctx),
                    (Some(Kind::App), true) => {
                        if let Some(i) = self.instances.get_mut(&ctx)
                            && matches!(i.mode, Mode::Picking { .. })
                        {
                            i.mode = Mode::Normal;
                        }
                        self.keep_brief(&ctx);
                        self.reset(&ctx);
                    }
                    (Some(Kind::Device(_)), true) => self.next_device(&ctx),
                    (None, _) => {}
                }
            }
            "propertyInspectorDidAppear" => self.pi_status(&ctx),
            "sendToPlugin" => {
                if ev["payload"]["request"].as_str() == Some("status") {
                    self.refresh();
                    self.pi_status(&ctx);
                }
            }
            "systemDidWakeUp" => self.refresh(),
            _ => {}
        }
    }
}

/// `max` is the volume at a full bar (150 when boost is allowed); a microphone has its own colour, as on the dials.
fn key_svg(v: &View, max: u32, mic: bool) -> String {
    let (line, color) = match (v.volume, v.muted) {
        (_, true) => ("Muted".to_string(), "#ff6b5e"),
        (Some(vol), false) => (format!("{vol}%"), if vol > 100 { "#ffb74d" } else { "#ffffff" }),
        (None, _) => ("—".to_string(), "#9e9e9e"),
    };
    let name = xml_escape(&truncate(&v.name, 14));
    let bar_w = (v.volume.unwrap_or(0) as f64 / max as f64).min(1.0) * 112.0;
    let fill = if v.muted {
        "#5f6368"
    } else if v.volume.unwrap_or(0) > 100 {
        "#ffb74d"
    } else if mic && v.status == Status::Device {
        "#81c784"
    } else {
        "#4fc3f7"
    };
    let slash =
        if v.muted { r##"<line x1="50" y1="14" x2="94" y2="58" stroke="#ff6b5e" stroke-width="6" stroke-linecap="round"/>"## } else { "" };
    let lock = if v.status == Status::Locked {
        r##"<g transform="translate(118 8) scale(1.3)"><path d="M3.5 8V5.5a3.5 3.5 0 0 1 7 0V8" fill="none" stroke="#ffcc80" stroke-width="2"/><rect x="1" y="8" width="12" height="9" rx="2" fill="#ffcc80"/></g>"##
    } else {
        ""
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="144" height="144" viewBox="0 0 144 144"><rect width="144" height="144" fill="#000"/><image x="48" y="10" width="48" height="48" href="{icon}" xlink:href="{icon}"/>{slash}{lock}<text x="72" y="82" font-family="Noto Sans, sans-serif" font-size="17" font-weight="600" fill="#e0e0e0" text-anchor="middle">{name}</text><text x="72" y="112" font-family="Noto Sans, sans-serif" font-size="26" font-weight="700" fill="{color}" text-anchor="middle">{line}</text><rect x="16" y="124" width="112" height="8" rx="4" fill="#333"/><rect x="16" y="124" width="{bar_w:.0}" height="8" rx="4" fill="{fill}"/></svg>"##,
        icon = v.icon,
    )
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).collect::<String>() + "…" }
}

fn main() {
    deck_sdk::leave_plugin_dir();
    let args = deck_sdk::Args::parse();
    let (deck, deck_rx) = match deck_sdk::connect(&args) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("failed to connect to OpenDeck: {e}");
            std::process::exit(1);
        }
    };

    let (tx, rx) = mpsc::channel::<Msg>();
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for ev in deck_rx {
                if tx.send(Msg::Deck(ev)).is_err() {
                    break;
                }
            }
            std::process::exit(0);
        });
    }
    audio::watch(tx.clone(), || Msg::AudioChanged);

    let (conn, focus_error) = match focus::start(tx.clone(), Msg::Focus) {
        Ok(c) => (Some(c), None),
        Err(e) => {
            deck.log(&format!("activevolume: focus tracking unavailable: {e}"));
            (None, Some(e))
        }
    };

    let mut app = App {
        deck,
        locks: locks::Locks::saved(),
        instances: HashMap::new(),
        focused: None,
        previous: None,
        recent: Vec::new(),
        streams: audio::list_streams(),
        outputs: Vec::new(),
        inputs: Vec::new(),
        icons: icons::Icons::new(),
        speaker_icon: icons::svg_to_png_uri(SPEAKER_SVG.as_bytes()).unwrap_or_default(),
        mic_icon: icons::svg_to_png_uri(MIC_SVG.as_bytes()).unwrap_or_default(),
        focus_error,
    };

    // The script reports the active window as soon as it starts. If nothing
    // arrives, load it once more (see focus::load_kwin_script).
    let started = Instant::now();
    let mut focus_retried = false;

    // Coalesce bursts of audio change notifications into one refresh.
    let mut dirty_since: Option<Instant> = None;
    // A dial is picking or briefly controlling another app: wake for its timer.
    let mut timed = false;
    loop {
        let timeout = if dirty_since.is_some() {
            Duration::from_millis(25)
        } else if timed {
            Duration::from_millis(200)
        } else if app.focused.is_none() {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(30)
        };
        match rx.recv_timeout(timeout) {
            Ok(Msg::Deck(ev)) => {
                app.handle_deck(ev);
                app.keep_locks();
            }
            Ok(Msg::Focus(w)) => {
                if app.focused.as_ref() != Some(&w) {
                    push_recent(&mut app.recent, &w);
                    app.focused = Some(w);
                    app.refresh();
                }
            }
            Ok(Msg::AudioChanged) => {
                dirty_since.get_or_insert_with(Instant::now);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if let Some(t) = dirty_since
            && t.elapsed() >= Duration::from_millis(25)
        {
            dirty_since = None;
            app.refresh();
        }
        timed = app.tick();
        if !focus_retried
            && app.focused.is_none()
            && started.elapsed() >= Duration::from_secs(3)
            && let Some(c) = &conn
        {
            focus_retried = true;
            app.deck.log("activevolume: no focus event from KWin yet, reloading the script");
            if let Err(e) = focus::load_kwin_script(c) {
                app.focus_error = Some(e);
                app.render_all();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(index: u32, pids: Vec<u32>, binary: &str, app: &str) -> Stream {
        Stream {
            index,
            pids,
            app_name: app.into(),
            binary: binary.into(),
            app_id: String::new(),
            icon_name: String::new(),
            volume: 50,
            muted: false,
        }
    }

    #[test]
    fn steam_icons() {
        assert_eq!(steam_scope_id("0::/app.slice/app-steam-app3218350-163994.scope"), Some(3218350));
        assert_eq!(steam_scope_id("0::/app.slice/app-steam.scope"), None);
        let w = WindowInfo { resource_class: "steam_app_3218350".into(), ..Default::default() };
        assert_eq!(steam_icon(&w, &[]).as_deref(), Some("steam_icon_3218350"));
        if let Ok(pid) = std::env::var("TEST_MELVOR_PID") {
            let audio = stream(1, vec![pid.parse().unwrap()], "MelvorIdle2.x86_64", "Melvor2");
            let name = steam_icon(&WindowInfo::default(), &[&audio]).unwrap();
            assert_eq!(name, "steam_icon_3218350");
            assert!(icons::Icons::new().icon_uri(&[&name]).unwrap().starts_with("data:image/png;base64,"));
        }
    }
    #[test]
    fn local_game() {
        if std::env::var_os("DECK_TEST_STEAM").is_some() {
            let w = WindowInfo { resource_class: "steam_app_2074920".into(), ..Default::default() };
            assert_eq!(steam_title(&w).as_deref(), Some("The First Descendant"));
        }
    }
    #[test]
    fn favorite_is_exact() {
        let s = stream(1, vec![], "brave", "Brave Browser");
        assert!(favorite_matches(&s, "BRAVE"));
        assert!(!favorite_matches(&s, "brav"));
    }
    #[test]
    fn matches_child_process_audio() {
        // A browser-style setup: the window belongs to us, audio comes from a child process.
        let mut child = std::process::Command::new("sleep").arg("5").spawn().unwrap();
        let w = WindowInfo { pid: std::process::id(), resource_class: "zzz".into(), ..Default::default() };
        let streams = vec![stream(1, vec![child.id()], "sleep", "x"), stream(2, vec![1], "other", "other")];
        let got: Vec<u32> = streams_for(&w, &streams).iter().map(|s| s.index).collect();
        child.kill().ok();
        child.wait().ok();
        assert_eq!(got, vec![1]);
    }

    #[test]
    fn falls_back_to_name_matching() {
        let w = WindowInfo {
            pid: 0,
            resource_class: "org.mozilla.firefox".into(),
            desktop_file: "org.mozilla.firefox".into(),
            ..Default::default()
        };
        let streams = vec![stream(7, vec![999_999], "firefox", "Firefox"), stream(8, vec![999_998], "mpv", "mpv")];
        let got: Vec<u32> = streams_for(&w, &streams).iter().map(|s| s.index).collect();
        assert_eq!(got, vec![7]);
    }

    #[test]
    fn norm_strips_reverse_dns() {
        assert_eq!(norm("org.kde.elisa.desktop"), "elisa");
        assert_eq!(norm("Brave-browser"), "bravebrowser");
    }

    fn win(pid: u32, class: &str) -> WindowInfo {
        WindowInfo { pid, resource_class: class.into(), ..Default::default() }
    }

    #[test]
    fn recent_history_is_newest_first_one_per_app() {
        let mut r = Vec::new();
        for w in [win(10, "brave"), win(20, "discord"), win(10, "brave"), win(30, "spotify")] {
            push_recent(&mut r, &w);
        }
        let pids: Vec<u32> = r.iter().map(|w| w.pid).collect();
        assert_eq!(pids, vec![30, 10, 20]);
        for i in 0..100 {
            push_recent(&mut r, &win(1000 + i, "x"));
        }
        assert_eq!(r.len(), HISTORY);
    }

    #[test]
    fn same_app_uses_pid_then_class() {
        assert!(same_app(&win(5, "a"), &win(5, "b")));
        assert!(!same_app(&win(5, "a"), &win(6, "a")));
        assert!(same_app(&win(0, "a"), &win(0, "a")));
        assert!(!same_app(&win(0, ""), &win(0, "")));
    }

    #[test]
    fn key_bar_shows_boost_and_microphone() {
        let v = |volume| View {
            name: "x".into(),
            icon: String::new(),
            volume: Some(volume),
            muted: false,
            status: Status::Device,
            hint: String::new(),
            value: None,
        };
        assert!(key_svg(&v(75), 150, false).contains(r##"width="56" height="8" rx="4" fill="#4fc3f7""##));
        assert!(key_svg(&v(150), 150, false).contains(r##"width="112" height="8" rx="4" fill="#ffb74d""##));
        assert!(key_svg(&v(50), 100, true).contains(r##"width="56" height="8" rx="4" fill="#81c784""##));
    }

    #[test]
    fn turning_while_pressed_is_not_a_press() {
        let (deck, sent) = Deck::unconnected();
        let mut app = App {
            deck,
            locks: Default::default(),
            instances: HashMap::new(),
            focused: None,
            previous: None,
            recent: Vec::new(),
            streams: Vec::new(),
            outputs: Vec::new(),
            inputs: Vec::new(),
            icons: icons::Icons::new(),
            speaker_icon: String::new(),
            mic_icon: String::new(),
            focus_error: None,
        };
        let dial = |action: &str, mode| Instance {
            context: json!("d"),
            action: action.into(),
            kind: Kind::from_action(action),
            controller: "Encoder".into(),
            settings: json!({}),
            last_render: String::new(),
            locked: None,
            mode,
            press_at: None,
        };
        let send =
            |app: &mut App, event: &str, ticks: i64| app.handle_deck(json!({"event": event, "context": "d", "payload": {"ticks": ticks}}));
        // Nothing to control here, so each turn, press or hold gives one alert.
        let alerts = || sent.try_iter().filter(|m| m.contains("showAlert")).count();
        for action in [OUT_ACTION, IN_ACTION, "dev.deckplugins.activevolume.dial"] {
            app.instances.insert("d".into(), dial(action, Mode::Normal));
            for (turns, expected) in [(vec![], 1), (vec![1], 1), (vec![1, -1], 2), (vec![0], 1)] {
                send(&mut app, "dialDown", 0);
                turns.iter().for_each(|t| send(&mut app, "dialRotate", *t));
                send(&mut app, "dialUp", 0);
                assert_eq!(alerts(), expected, "{action}: press with turns {turns:?}");
            }
            send(&mut app, "dialRotate", 1);
            send(&mut app, "dialDown", 0);
            send(&mut app, "dialUp", 0);
            assert_eq!(alerts(), 2, "{action}: a turn before the press leaves it a press");
        }
        // In the list, a turn while pressed moves on and leaves it open.
        let list = vec![Choice::Follow, Choice::Fav("a".into()), Choice::Fav("b".into())];
        app.instances.insert("d".into(), dial("dev.deckplugins.activevolume.dial", Mode::Picking { list, pos: 1, since: Instant::now() }));
        for (event, ticks) in [("dialDown", 0), ("dialRotate", 1), ("dialUp", 0)] {
            send(&mut app, event, ticks);
        }
        assert!(matches!(app.instances["d"].mode, Mode::Picking { pos: 2, .. }));
        send(&mut app, "dialDown", 0);
        send(&mut app, "dialUp", 0);
        assert!(matches!(&app.instances["d"].mode, Mode::Brief { choice: Choice::Fav(f), .. } if f == "b"));
    }

    #[test]
    fn a_lock_survives_a_change_of_profile() {
        let (deck, _sent) = Deck::unconnected();
        let mut app = App {
            deck,
            locks: Default::default(),
            instances: HashMap::new(),
            focused: None,
            previous: None,
            recent: Vec::new(),
            streams: Vec::new(),
            outputs: Vec::new(),
            inputs: Vec::new(),
            icons: icons::Icons::new(),
            speaker_icon: String::new(),
            mic_icon: String::new(),
            focus_error: None,
        };
        let mut send = |event: &str, action: &str| {
            app.handle_deck(
                json!({"event": event, "action": action, "context": "d", "payload": {"controller": "Encoder", "settings": {}}}),
            );
            if event == "willAppear" && action == "dial" && app.instances["d"].locked.is_none() {
                app.instances.get_mut("d").unwrap().locked = Some(Choice::Fav("Music".into()));
            }
            app.keep_locks();
            app.instances.get("d").map(|i| i.locked.is_some())
        };
        assert_eq!(send("willAppear", "dial"), Some(true));
        assert_eq!(send("willDisappear", "dial"), None);
        assert!(matches!(app.locks.get("d"), Some(Choice::Fav(f)) if f == "Music"));
        // Another kind of dial in that place has no lock, and ends the old one.
        app.handle_deck(
            json!({"event": "willAppear", "action": OUT_ACTION, "context": "d", "payload": {"controller": "Encoder", "settings": {}}}),
        );
        assert!(app.instances["d"].locked.is_none());
        app.keep_locks();
        assert!(app.locks.get("d").is_none());
    }

    #[test]
    fn snaps_to_step_grid() {
        assert_eq!(App::snap(37, 1, 2, 100), 40);
        assert_eq!(App::snap(37, -1, 2, 100), 36);
        assert_eq!(App::snap(99, 3, 5, 100), 100);
        assert_eq!(App::snap(1, -2, 2, 100), 0);
    }
}
