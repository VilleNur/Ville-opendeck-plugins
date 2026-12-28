//! Weather and official warnings for OpenDeck: two actions in one program.
//!
//! This file is the weather key and dial, with live Open-Meteo data. `warnings`
//! is the warnings key. They share the forecasts, the warnings (`feeds`) and the
//! place chosen last (`home`).
//!
//! Key: press cycles the views chosen in the settings; hold to refresh. Dial:
//! turn to scrub through the next 24 hours and the coming
//! days, press or tap to jump back to now, long-touch to refresh. Most of this
//! can be changed in the settings.

mod ahead;
mod api;
mod emma;
mod feeds;
mod home;
mod icons;
mod municipalities;
mod radar;
mod risks;
mod warnings;
mod web;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use deck_sdk::{Deck, EventExt, svg_data_uri, xml_escape};
use serde_json::{Value, json};

use api::{Nowcast, PrecipKind, Query, Weather};
use feeds::{Alert, Feeds, Target};
use home::{Home, coords, place_of};
use radar::Radars;
use risks::{Risk, Rules};

/// Sends an event to both actions.
pub type Notify = Arc<dyn Fn(Value) + Send + Sync>;

const ACTION: &str = "dev.deckplugins.weather.current";
/// In the order they are shown unless the settings say otherwise.
const VIEWS: [&str; 6] = ["current", "aheadA", "aheadB", "rainwind", "sun", "simple"];
/// Those of a new key.
const FIRST_VIEWS: [&str; 4] = ["current", "aheadA", "aheadB", "rainwind"];
/// How long an old forecast tells about the coming hours and days when new ones
/// fail. What it says about now is dropped sooner (`warnings::KEEP_FORECAST`).
const KEEP_LATER: i64 = 12 * 3600;
/// A forecast the warnings key downloaded this recently is used as is.
const SHARED_MAX_AGE: Duration = Duration::from_secs(180);

enum Msg {
    Deck(Value),
    Fetched(Query, Box<Result<Weather, String>>),
}

/// Download unless the shared cache is younger than this.
struct Fetch(Query, Duration);

struct Instance {
    context: Value,
    controller: String,
    settings: Value,
    view: usize,
    dial_pos: usize,
    /// The last press or turn, or when the view changed by itself.
    last_input: Instant,
    key_down_at: Option<Instant>,
    last_render: String,
    /// Where the official warnings come from, if the key shows them.
    target: Option<Target>,
}

/// A forecast risk as a key or dial says it.
struct Named {
    /// With the time it starts, such as "High gusts 15:00". One that an official
    /// warning confirms has "!!" instead, as both don't fit in large letters.
    text: String,
    both: bool,
    /// The worst warning is the one that confirms it.
    in_worst: bool,
}

impl Instance {
    /// After every change of the settings.
    fn find_target(&mut self) {
        self.target = if self.official() { home::target(&self.settings).flatten() } else { None };
    }
    /// Mark official warnings on every view.
    fn official(&self) -> bool {
        self.settings["official"] == true
    }
    fn s(&self, k: &str) -> Option<&str> {
        self.settings[k].as_str().filter(|s| !s.is_empty())
    }
    fn number(&self, k: &str, normal: u64) -> u64 {
        self.s(k).and_then(|v| v.parse().ok()).unwrap_or(normal)
    }
    fn is_dial(&self) -> bool {
        self.controller == "Encoder"
    }
    fn dial_hours(&self) -> usize {
        self.number("dialHours", 24).min(48) as usize
    }
    fn dial_days(&self) -> usize {
        self.number("dialDays", 6).min(7) as usize
    }
    /// Seconds until a key goes to the next view by itself.
    fn rotation(&self) -> Option<u64> {
        Some(self.number("rotation", 0)).filter(|r| *r > 0)
    }
    /// When the key or dial changes without being touched.
    fn turns_at(&self) -> Option<Instant> {
        let secs = if self.is_dial() {
            if self.dial_pos == 0 { 0 } else { self.number("back", 30) }
        } else if let Some(r) = self.rotation() {
            if self.views().len() > 1 { r } else { 0 }
        } else if self.view.is_multiple_of(self.views().len()) {
            0
        } else {
            self.number("back", 0) // a key stays where it was left
        };
        (secs > 0).then(|| self.last_input + Duration::from_secs(secs))
    }
    fn turn(&mut self) {
        if self.is_dial() {
            self.dial_pos = 0;
        } else if self.rotation().is_some() {
            self.view = (self.view + 1) % self.views().len();
        } else {
            self.view = 0;
        }
        self.last_input = Instant::now();
    }
    /// Rain or snow that starts or stops soon, if it is wanted beside the
    /// current weather.
    fn rain_soon(&self, w: &Weather, radar: Option<&api::Radar>) -> Option<Nowcast> {
        if self.settings["rainLine"] == false { None } else { self.nowcast(w, radar) }
    }
    fn nowcast(&self, w: &Weather, radar: Option<&api::Radar>) -> Option<Nowcast> {
        w.nowcast(radar, self.rain_from())
    }
    /// mm/h that count as rain.
    fn rain_from(&self) -> f64 {
        self.s("rainFrom").and_then(|r| r.parse().ok()).filter(|r: &f64| r.is_finite()).unwrap_or(api::WET_RATE)
    }
    fn rain_span(&self) -> i64 {
        self.number("rainSpan", 2).clamp(1, 3) as i64 * 60
    }
    /// The forecast risks, those that an official warning confirms first.
    fn risks(&self, w: &Weather, warned: Option<&Official>, radar: Option<&api::Radar>) -> Vec<Named> {
        let Some(q) = self.query().filter(|_| self.settings["risk"] == true) else { return vec![] };
        let now = api::now_secs();
        let alerts = warned.map_or(&[][..], |o| &o.alerts);
        let say = |r: Risk| {
            let name = if self.fi() { r.finnish() } else { r.name };
            let both = alerts.iter().any(|a| r.agrees(a, now));
            let text = match r.start.filter(|t| *t > now) {
                _ if both => format!("!! {name}"),
                Some(t) => format!("{name} {}", hhmm(&api::minute_string(t + w.utc_offset))),
                None => name.into(),
            };
            Named { text, both, in_worst: alerts.first().is_some_and(|a| r.agrees(a, now)) }
        };
        let mut list: Vec<_> = Rules::new(&self.settings).find(w, &q, radar, self.rain_from()).into_iter().map(say).collect();
        list.sort_by_key(|r| !r.both);
        list
    }
    /// What to download, or nothing if no place has been chosen yet.
    fn query(&self) -> Option<Query> {
        let (lat, lon) = coords(&self.settings)?;
        Some(Query {
            lat: home::about(lat),
            lon: home::about(lon),
            temp_unit: one_of(self.s("tempUnit"), &["celsius", "fahrenheit"]),
            wind_unit: one_of(self.s("windUnit"), &["ms", "kmh", "mph", "kn"]),
        })
    }
    fn place(&self) -> String {
        self.s("place").unwrap_or_default().to_string()
    }
    /// Take the remembered place, but keep a label the key already has.
    fn take_place(&mut self, home: &Value) {
        for k in ["lat", "lon", "country", "region"] {
            if !home[k].is_null() {
                self.settings[k] = home[k].clone();
            }
        }
        if self.s("place").is_none() {
            self.settings["place"] = home["place"].clone();
        }
        self.find_target();
        self.last_render.clear();
    }
    fn fi(&self) -> bool {
        self.s("lang") == Some("fi")
    }
    fn decimals(&self) -> bool {
        self.settings["decimals"].as_bool().unwrap_or(false)
    }
    fn mono(&self) -> bool {
        self.s("font") == Some("mono")
    }
    fn refresh_every(&self) -> Duration {
        let r = &self.settings["refresh"];
        let m = r.as_f64().or_else(|| r.as_str()?.parse().ok()).filter(|m| m.is_finite()).unwrap_or(10.0);
        Duration::from_secs((m.clamp(10.0, 120.0) * 60.0) as u64)
    }
    fn views(&self) -> Vec<&'static str> {
        let chosen: Vec<&'static str> = match self.settings["views"].as_array() {
            Some(a) => {
                let mut list = vec![];
                for v in a.iter().filter_map(|x| VIEWS.iter().find(|v| x.as_str() == Some(v))) {
                    if !list.contains(v) {
                        list.push(*v);
                    }
                }
                list
            }
            None => FIRST_VIEWS.to_vec(),
        };
        if chosen.is_empty() { vec!["current"] } else { chosen }
    }
}

#[derive(Default)]
struct Entry {
    data: Option<Weather>,
    /// When it came: Unix time, which also counts sleep.
    at: Option<i64>,
    fetched_at: Option<Instant>,
    error: Option<String>,
    in_flight: bool,
    last_attempt: Option<Instant>,
    /// Failures in a row.
    fails: u32,
}
impl Entry {
    /// The forecast, unless it is older than so many seconds.
    fn weather(&self, keep: i64) -> Option<&Weather> {
        self.data.as_ref().filter(|_| self.at.is_none_or(|t| (api::now_secs() - t).abs() < keep))
    }
    /// What to say without one, and since when.
    fn missing(&self, fi: bool) -> (&'static str, Option<String>) {
        if self.fails == 0 {
            return (tr(fi, "Loading…", "Ladataan…"), None);
        }
        let since = self.data.as_ref().zip(self.at).map(|(w, at)| {
            let local = |t: i64| api::minute_string(t + w.utc_offset);
            let (then, now) = (local(at), local(api::now_secs()));
            let day = if then[..10] == now[..10] { String::new() } else { format!("{} ", weekday_name(&then, fi)) };
            if fi { format!("{day}{} alkaen", hhmm(&then)) } else { format!("since {day}{}", hhmm(&then)) }
        });
        (tr(fi, "Offline", "Ei yhteyttä"), since)
    }
    /// Time left before trying again after a failure.
    fn retry_in(&self) -> Option<Duration> {
        let since = self.last_attempt.map_or(Duration::MAX, |t| t.elapsed());
        (self.error.is_some() && !self.in_flight).then(|| api::retry_after(self.fails).saturating_sub(since))
    }
}

struct App {
    deck: Deck,
    jobs: Sender<Fetch>,
    instances: HashMap<String, Instance>,
    cache: HashMap<Query, Entry>,
    home: Arc<Home>,
    feeds: Arc<Feeds>,
    radars: Arc<Radars>,
}

fn key(ctx: &Value) -> String {
    match ctx {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ---------- formatting ----------

fn num(v: f64, decimals: usize, fi: bool) -> String {
    let mut s = format!("{v:.decimals$}");
    if s.starts_with('-') && s[1..].chars().all(|c| c == '0' || c == '.') {
        s.remove(0); // no "-0"
    }
    if fi {
        s = s.replace('.', ",");
    }
    s.replacen('-', "−", 1)
}

fn temp(v: f64, decimals: bool, fi: bool) -> String {
    format!("{}°", num(v, if decimals { 1 } else { 0 }, fi))
}

fn wind_unit_label(u: &str) -> &'static str {
    match u {
        "kmh" => "km/h",
        "mph" => "mph",
        "kn" => "kn",
        _ => "m/s",
    }
}

fn wind(v: f64, unit: &str, fi: bool) -> String {
    num(v, if unit == "ms" { 1 } else { 0 }, fi)
}

fn pct(v: Option<f64>, fi: bool) -> String {
    match v {
        Some(p) if fi => format!("{p:.0} %"),
        Some(p) => format!("{p:.0}%"),
        None => "–".into(),
    }
}

fn weekday_name(date: &str, fi: bool) -> &'static str {
    const EN: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const FI: [&str; 7] = ["ma", "ti", "ke", "to", "pe", "la", "su"];
    let i = api::weekday(date);
    if fi { FI[i] } else { EN[i] }
}

fn short_date(date: &str) -> String {
    // "2026-12-17" → "17.12."
    let p: Vec<&str> = date.get(..10).unwrap_or("").split('-').collect();
    if p.len() == 3 { format!("{}.{}.", p[2].trim_start_matches('0'), p[1].trim_start_matches('0')) } else { String::new() }
}

/// A setting that has to be one of these; the first if it isn't.
fn one_of(v: Option<&str>, known: &[&str]) -> String {
    v.filter(|v| known.contains(v)).unwrap_or(known[0]).into()
}

fn hhmm(t: &str) -> &str {
    // It goes into pictures as it is, so nothing but a time gets through.
    t.get(11..16).filter(|t| t.bytes().all(|b| b.is_ascii_digit() || b == b':')).unwrap_or("")
}

fn tr(fi: bool, en: &'static str, fin: &'static str) -> &'static str {
    if fi { fin } else { en }
}

/// "Snow in ~20 min", "Rain until ~16:45" …
/// `short` is the key wording: no "~" and fewer letters, so it stays large.
fn nowcast_text(n: &Nowcast, fi: bool, short: bool) -> String {
    let approx = if short { "" } else { "~" };
    let kind = |k: PrecipKind| match k {
        PrecipKind::Rain => tr(fi, "Rain", "Sade"),
        PrecipKind::Sleet => tr(fi, "Sleet", "Räntä"),
        PrecipKind::Snow => tr(fi, "Snow", "Lumisade"),
    };
    match n {
        Nowcast::Ending { kind: k, at: t } => match (fi, short) {
            (true, _) => format!("{} {approx}{t} asti", kind(*k)),
            (false, true) => format!("{} till {t}", kind(*k)),
            (false, false) => format!("{} until ~{t}", kind(*k)),
        },
        Nowcast::Lasting { kind: k, hours } => match (fi, short) {
            (true, true) => format!("{} {hours}+ h", kind(*k)),
            (true, false) => format!("{} jatkuu {hours}+ h", kind(*k)),
            (false, _) => format!("{} for {hours}+ h", kind(*k)),
        },
        Nowcast::Starting { kind: k, minutes, at } => {
            let m = ((*minutes + 4) / 5 * 5).max(5);
            match (m <= 60, fi) {
                (true, false) => format!("{} in {approx}{m} min", kind(*k)),
                (true, true) => format!("{} {approx}{m} min päästä", kind(*k)),
                (false, false) => format!("{} from {approx}{at}", kind(*k)),
                (false, true) if short => format!("{} klo {at}", kind(*k)),
                (false, true) => format!("{} {approx}klo {at} alkaen", kind(*k)),
            }
        }
    }
}

/// When no rain or snow is on its way. `light` if some falls that doesn't count.
fn dry_text(w: &Weather, radar: Option<&api::Radar>, light: bool, fi: bool) -> String {
    match w.known_hours(radar) {
        _ if light => tr(fi, "Light, on and off", "Heikkoa, ajoittain").into(),
        0 => tr(fi, "Rain not known", "Sade ei tiedossa").into(),
        h if fi => format!("Poutaa {h} h"),
        h => format!("Dry for {h} h"),
    }
}

const NOWCAST_COLOR: &str = "#81d4fa";

// ---------- key rendering ----------

fn key_frame(body: &str, is_day: bool, warn: bool) -> String {
    let (top, bottom) = if is_day { ("#123a5c", "#0a1620") } else { ("#121a2e", "#06080d") };
    let warn = if warn { r##"<circle cx="134" cy="10" r="5" fill="#ffa726"/>"## } else { "" };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144"><defs><linearGradient id="bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/></linearGradient></defs><rect width="144" height="144" fill="url(#bg)"/><g font-family="Noto Sans, Cantarell, sans-serif" fill="#ffffff">{body}</g>{warn}</svg>"##
    )
}

fn icon_at(code: u32, is_day: bool, x: f64, y: f64, size: f64) -> String {
    format!(r#"<svg x="{x}" y="{y}" width="{size}" height="{size}" viewBox="0 0 64 64">{}</svg>"#, icons::icon_body(code, is_day))
}

fn text(x: f64, y: f64, size: f64, weight: u32, anchor: &str, color: &str, s: &str) -> String {
    format!(
        r#"<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}" text-anchor="{anchor}" fill="{color}">{}</text>"#,
        xml_escape(s)
    )
}

/// Shrink long strings so they fit across a 144 px key (bold text is about
/// 0.56 em per character).
fn fit(s: &str, base: f64) -> f64 {
    fit_in(s, base, 136.0)
}
fn fit_in(s: &str, base: f64, room: f64) -> f64 {
    let n = s.chars().count() as f64;
    let max = room / (0.56 * base);
    if n <= max { base } else { base * max / n }
}

/// The largest size up to `base` at which a temperature is at most `room` px
/// wide. A lost minus sign turns −12.5° into 12.5°, so this goes by the widths
/// of the bold characters instead of a rough average.
fn temp_size(t: &str, base: f64, room: f64, mono: bool) -> f64 {
    let em = |c| match c {
        _ if mono => 0.6,
        '.' | ',' => 0.29,
        '°' => 0.43,
        '−' => 0.585,
        _ => 0.575,
    };
    base.min(room / t.chars().map(em).sum::<f64>())
}

// Key text is drawn on a 144 px canvas but shown at 120 px on the Stream
// Deck+, so secondary text has to be large, bold and bright to be readable.
const HEAD: f64 = 21.0;
const SUB: f64 = 19.0;
const LABEL_COLOR: &str = "#e6edf3";
const SUB_COLOR: &str = "#d0d9df";

fn ask_for_place(fi: bool) -> (&'static str, &'static str) {
    (tr(fi, "Choose place", "Valitse paikka"), tr(fi, "in settings", "asetuksista"))
}

/// The official warnings for a weather key's place now.
#[derive(Default)]
struct Official {
    /// The most urgent one: its level, name and time.
    top: Option<(usize, String, String)>,
    /// All of them, the worst first.
    alerts: Vec<Alert>,
}

/// `zone` is the place's, in seconds from UTC: the forecast is in that time too.
fn official(inst: &Instance, feeds: &Arc<Feeds>, zone: Option<i64>) -> Official {
    let Some(t) = &inst.target else { return Official::default() };
    let now = api::now_secs();
    let Some(feed) = feeds.get(&t.source).feed else { return Official::default() };
    let (list, _) = feed.select(t, now, warnings::hours(&inst.settings), warnings::minimum(&inst.settings));
    let mut alerts = feeds::joined(&list, t);
    // The worst one, also when it hasn't started yet.
    alerts.sort_by_key(|a| (std::cmp::Reverse(a.level), a.start));
    let fi = inst.fi();
    let top = alerts.first().map(|a| {
        let event = if fi && !a.finnish.is_empty() { &a.finnish } else { &a.event };
        (a.level, event.clone(), warnings::when_in(a.start, a.end, now, "%a %H:%M", zone, fi))
    });
    Official { top, alerts }
}

/// The top edge in the colour of the worst warning. A corner covered the text
/// of the views that have some there.
fn edge(svg: String, level: usize) -> String {
    let mark = format!(r#"<rect width="144" height="6" fill="{}"/>"#, warnings::COLORS[level]);
    // The icons have an </svg> of their own: the last one is the key's.
    let end = svg.rfind("</svg>").unwrap_or(svg.len());
    format!("{}{mark}{}", &svg[..end], &svg[end..])
}

/// "6 m/s (11)" with an arrow: the wind, and the gusts in brackets.
fn wind_line(c: &api::Current, unit: &str, y: f64) -> String {
    let t = format!("{:.0} {} ({:.0})", c.wind, wind_unit_label(unit), c.gusts);
    icons::wind_arrow(c.wind_dir, 19.0, y - 7.0, 27.0, "#4fc3f7") + &text(84.0, y, fit_in(&t, 21.0, 108.0), 700, "middle", SUB_COLOR, &t)
}

/// One of the two lines of the Now view, as chosen in the settings.
fn now_line(inst: &Instance, w: &Weather, what: &str, code: u32, y: f64, size: f64, color: &str) -> String {
    let (c, fi) = (&w.current, inst.fi());
    let line = match what {
        "wind" => return wind_line(c, inst.s("windUnit").unwrap_or("ms"), y),
        // Whole degrees, so that both have room.
        "feelshum" => {
            let feels = format!("{} {}", tr(fi, "Feels", "Tuntuu"), temp(c.feels, false, fi));
            let humidity = pct(Some(c.humidity), fi);
            let drop = format!(r##"<path d="M94 {} c5 7 7 10 7 13 a7 7 0 0 1 -14 0 c0 -3 2 -6 7 -13z" fill="#4fc3f7"/>"##, y - 18.0);
            return text(5.0, y, fit_in(&feels, 20.0, 79.0), 700, "start", color, &feels)
                + &drop
                + &text(141.0, y, fit_in(&humidity, 18.0, 37.0), 700, "end", color, &humidity);
        }
        "feels" => format!("{} {}", tr(fi, "Feels", "Tuntuu"), temp(c.feels, inst.decimals(), fi)),
        "words" => icons::label(code, fi).into(),
        "humidity" => format!("{} {}", tr(fi, "Humidity", "Kosteus"), pct(Some(c.humidity), fi)),
        "range" => match w.upcoming_days().first() {
            Some(d) => format!("{} / {}", temp(d.tmax, false, fi), temp(d.tmin, false, fi)),
            None => String::new(),
        },
        "place" => inst.place(),
        _ => String::new(),
    };
    text(72.0, y, fit(&line, size), 700, "middle", color, &line)
}

/// Bars for the next hours, standing on `base`: 5 minutes each from the radar,
/// 15 from the forecast. Also tells whether anything falls at all.
fn rain_bars(w: &Weather, radar: Option<&api::Radar>, span: i64, base: f64, top: f64, fi: bool) -> (String, bool) {
    let mut s = format!(r##"<line x1="10" y1="{base}" x2="134" y2="{base}" stroke="#455a64" stroke-width="1.5"/>"##);
    // The last full 5 minutes, so that the picture doesn't move every minute.
    let from = (api::now_secs() + w.utc_offset) / 300 * 300;
    let start = api::minute_string(from);
    let (mut falls, mut drawn) = (false, false);
    for q in w.upcoming_slots(radar) {
        let end = api::minutes_between(&start, &q.time);
        let (a, b) = ((end - q.minutes).max(0), end.min(span));
        if b <= a {
            continue;
        }
        drawn = true;
        // 4 mm/h (heavy) fills the chart; light amounts stay visible.
        let rate = q.rate();
        let wet = rate >= 0.08;
        falls |= wet;
        let h = if wet { ((rate / 4.0).sqrt() * top).clamp(4.0, top) } else { 2.0 };
        let color = match (q.snow_cm > 0.0, q.rain > 0.0) {
            _ if !wet => "#37474f",
            (true, true) => "#b3e5fc",
            (true, false) => "#ffffff",
            _ => "#4fc3f7",
        };
        let px = |m: i64| 10.0 + m as f64 * 124.0 / span as f64;
        let gap = if q.minutes > 5 { 3.0 } else { 1.0 };
        let width = (px(b) - px(a) - gap).max(1.0);
        s += &format!(
            r#"<rect x="{:.1}" y="{:.1}" width="{width:.1}" height="{h:.1}" rx="1" fill="{color}"/>"#,
            px(a) + gap / 2.0,
            base - h
        );
    }
    let y = base + 18.0;
    if drawn {
        s += &text(10.0, y, 15.0, 700, "start", "#b0bec5", tr(fi, "now", "nyt"));
        s += &text(136.0, y, 15.0, 700, "end", "#b0bec5", hhmm(&api::minute_string(from + span * 60)));
    }
    if radar.is_some() {
        s += &text(69.0, y, 14.0, 700, "middle", "#6bdcca", tr(fi, "radar", "tutka"));
    }
    (s, falls)
}

/// The icon and temperature at the top of the Now views.
fn now_top(inst: &Instance, w: &Weather, code: u32) -> String {
    // A long temperature gets a smaller icon, and a smaller font if that is not enough.
    let t = temp(w.current.temp, inst.decimals(), inst.fi());
    let base = if inst.decimals() { 32.0 } else { 40.0 };
    let (icon_y, icon, room) = if temp_size(&t, base, 79.0, inst.mono()) == base { (4.0, 66.0, 79.0) } else { (10.0, 54.0, 87.0) };
    icon_at(code, w.current.is_day, 2.0, icon_y, icon)
        + &text(140.0, 52.0, temp_size(&t, base, room, inst.mono()), 700, "end", "#ffffff", &t)
}

/// The key as it is sent: with the frame and font from the settings.
fn picture(inst: &Instance, entry: Option<&Entry>, warned: Option<&Official>, radar: Option<&api::Radar>) -> String {
    let svg = deck_sdk::style(render_key(inst, entry, warned, radar), &inst.settings);
    // Last, or a frame would hide it.
    match warned.and_then(|o| o.top.as_ref()) {
        Some((level, ..)) => edge(svg, *level),
        _ => svg,
    }
}

fn render_key(inst: &Instance, entry: Option<&Entry>, warned: Option<&Official>, radar: Option<&api::Radar>) -> String {
    let fi = inst.fi();
    let place = inst.place();
    let views = inst.views();
    let view = views[inst.view % views.len()];
    let now = entry.and_then(|e| e.weather(warnings::KEEP_FORECAST));
    let later = view == "sun" || ahead::PAGES.contains(&view) && !ahead::tells_now(&inst.settings, view);
    let Some(w) = now.or_else(|| entry.filter(|_| later)?.weather(KEEP_LATER)) else {
        if inst.query().is_none() {
            let (head, sub) = ask_for_place(fi);
            let body = text(72.0, 70.0, fit(head, HEAD), 700, "middle", LABEL_COLOR, head)
                + &text(72.0, 102.0, fit(sub, SUB), 700, "middle", SUB_COLOR, sub);
            return key_frame(&body, true, false);
        }
        let (msg, since) = entry.map_or((tr(fi, "Loading…", "Ladataan…"), None), |e| e.missing(fi));
        let sub = since.unwrap_or(place);
        let body =
            text(72.0, 70.0, HEAD, 700, "middle", LABEL_COLOR, msg) + &text(72.0, 102.0, fit(&sub, SUB), 700, "middle", SUB_COLOR, &sub);
        return key_frame(&body, true, false);
    };
    let warn = entry.map(|e| e.error.is_some()).unwrap_or(false);
    let c = &w.current;
    let dec = inst.decimals();
    let wu = inst.s("windUnit").unwrap_or("ms");
    let days = w.upcoming_days();
    let mut is_day = c.is_day;
    let risks = if now.is_some() { inst.risks(w, warned, radar) } else { vec![] };
    let risk = risks.into_iter().next().map(|r| r.text);
    // Every view says what the red is for: in place of its least important line.
    let named = |normal: &str| risk.clone().unwrap_or_else(|| normal.into());
    let named_color = |normal: &'static str| if risk.is_some() { "#ffffff" } else { normal };
    let code = w.code_now(radar, inst.rain_from());
    let body = match view {
        "current" => {
            let line = |t: &str, y, size, color| text(72.0, y, fit(t, size), 700, "middle", color, t);
            let middle = || now_line(inst, w, inst.s("line1").unwrap_or("feelshum"), code, 97.0, 24.0, "#ffffff");
            now_top(inst, w, code)
                + &match (inst.rain_soon(w, radar), &risk) {
                    // A risk moves up when rain has the bottom line.
                    (Some(n), risk) => {
                        risk.as_ref().map_or_else(middle, |r| line(r, 97.0, 24.0, "#ffffff"))
                            + &line(&nowcast_text(&n, fi, true), 131.0, 21.0, NOWCAST_COLOR)
                    }
                    (None, Some(r)) => middle() + &line(r, 131.0, 21.0, "#ffffff"),
                    (None, None) => middle() + &now_line(inst, w, inst.s("line2").unwrap_or("wind"), code, 131.0, 21.0, SUB_COLOR),
                }
        }
        "rainwind" => {
            let nowcast = inst.nowcast(w, radar);
            let near = match &nowcast {
                Some(Nowcast::Starting { minutes, .. }) => *minutes < inst.rain_span(),
                Some(Nowcast::Ending { .. } | Nowcast::Lasting { .. }) => true,
                None => false,
            };
            let (bars, falls) = rain_bars(w, radar, inst.rain_span(), 80.0, 48.0, fi);
            let say = match &nowcast {
                Some(n) => nowcast_text(n, fi, true),
                None => dry_text(w, radar, falls, fi),
            };
            // The bars show when it rains, too.
            let (say, say_color) = (named(&say), named_color(NOWCAST_COLOR));
            if near {
                text(72.0, 24.0, fit(&say, 20.0), 700, "middle", say_color, &say) + &bars + &wind_line(c, wu, 133.0)
            } else {
                let gusts = format!("{} {}", tr(fi, "Gusts", "Puuskat"), num(c.gusts, 0, fi));
                let speed = num(c.wind, 0, fi);
                icons::wind_arrow(c.wind_dir, 36.0, 42.0, 66.0, "#4fc3f7")
                    + &text(138.0, 52.0, fit_in(&speed, 44.0, 64.0), 700, "end", "#ffffff", &speed)
                    + &text(138.0, 76.0, 18.0, 700, "end", SUB_COLOR, wind_unit_label(wu))
                    + &text(72.0, 107.0, fit(&gusts, 21.0), 700, "middle", "#ffffff", &gusts)
                    + &text(72.0, 136.0, fit(&say, SUB), 700, "middle", say_color, &say)
            }
        }
        "simple" => {
            let t = temp(c.temp, dec, fi);
            let (icon, y, size) = if risk.is_some() { (48.0, 102.0, 56.0) } else { (60.0, 122.0, 62.0) };
            icon_at(code, c.is_day, 72.0 - icon / 2.0, 2.0, icon)
                + &text(72.0, y, temp_size(&t, size, 132.0, inst.mono()), 700, "middle", "#ffffff", &t)
                + &risk.as_ref().map(|r| text(72.0, 139.0, fit(r, SUB), 700, "middle", "#ffffff", r)).unwrap_or_default()
        }
        "sun" => match days.first() {
            Some(d) => {
                let (rise, set) = (hhmm(&d.sunrise), hhmm(&d.sunset));
                let len = d.daylight();
                // Without a sunrise or a sunset the times mean nothing.
                let (rise, set) = if len == 0 || len == 24 * 60 { ("–", "–") } else { (rise, set) };
                let below = match len {
                    0 => tr(fi, "Polar night", "Kaamos").to_string(),
                    1440 => tr(fi, "Midnight sun", "Yötön yö").to_string(),
                    _ => format!("{} h {} min", len / 60, len % 60),
                };
                let sun_icon = r##"<path d="M56 50 A16 16 0 0 1 88 50 Z" fill="#FFC94A"/><line x1="40" y1="51" x2="104" y2="51" stroke="#b0bec5" stroke-width="2.5" stroke-linecap="round"/>"##.to_string();
                let head = named(tr(fi, "Daylight", "Päivänvalo"));
                sun_icon
                    + &text(72.0, 24.0, fit(&head, HEAD), 700, "middle", LABEL_COLOR, &head)
                    + &text(6.0, 82.0, 17.0, 700, "start", SUB_COLOR, tr(fi, "Rise", "Nousu"))
                    + &text(138.0, 82.0, 24.0, 700, "end", "#ffe082", rise)
                    + &text(6.0, 110.0, 17.0, 700, "start", SUB_COLOR, tr(fi, "Set", "Lasku"))
                    + &text(138.0, 110.0, 24.0, 700, "end", "#ffab91", set)
                    + &text(72.0, 138.0, SUB, 700, "middle", SUB_COLOR, &below)
            }
            None => text(72.0, 76.0, 16.0, 400, "middle", "#b0bec5", "–"),
        },
        page => {
            is_day |= ahead::only_days(&inst.settings, page);
            ahead::draw(inst, w, page, radar, risk.as_deref())
        }
    };
    let svg = key_frame(&body, is_day, warn);
    if warn {
        deck_sdk::frame(svg, "#e3aa50")
    } else if risk.is_some() {
        // The colours for a blue background are hard to read on red.
        [("url(#bg)", "#922e23"), ("#ff8a65", "#ffd2bf"), ("#81d4fa", "#c9ecff"), ("#4fc3f7", "#a9e2ff"), ("#6bdcca", "#c5f5ec")]
            .iter()
            .fold(svg, |svg, (blue, red)| svg.replace(&format!("fill=\"{blue}\""), &format!("fill=\"{red}\"")))
    } else {
        svg
    }
}

// ---------- dial (touch strip) rendering ----------

fn render_strip(inst: &Instance, entry: Option<&Entry>, warned: Option<&Official>, radar: Option<&api::Radar>) -> Value {
    let fi = inst.fi();
    let place = inst.place();
    let Some(w) = entry.and_then(|e| e.weather(warnings::KEEP_FORECAST)) else {
        let (title, (msg, since)) = match entry {
            _ if inst.query().is_none() => {
                let (head, sub) = ask_for_place(fi);
                (head.to_string(), (sub, None))
            }
            Some(e) => (place, e.missing(fi)),
            None => (place, (tr(fi, "Loading…", "Ladataan…"), None)),
        };
        return json!({
            "icon": svg_data_uri(&icons::icon_svg(3, true)),
            "title": {"value": title},
            "value": {"value": msg, "font": {"size": 20}},
            "detail": {"value": ""},
            "detail2": {"value": since.unwrap_or_default()},
        });
    };
    let dec = inst.decimals();
    let wu = inst.s("windUnit").unwrap_or("ms");
    let wl = wind_unit_label(wu);
    let hours = w.upcoming_hours();
    let days = w.upcoming_days();
    let pos = inst.dial_pos;
    let stale = entry.map(|e| e.error.is_some()).unwrap_or(false);
    let sep = if place.is_empty() { "" } else { " · " };

    let mut detail2_color = "#90a4ae";
    let mut detail_color = "#e0e0e0";
    let dial_hours = inst.dial_hours();
    let (code, is_day, title, value, value_size, detail, detail2) = if pos == 0 || hours.is_empty() {
        let c = &w.current;
        let code = w.code_now(radar, inst.rain_from());
        // The icon tells the weather too, so a risk may take the place of its name.
        let risks = inst.risks(w, warned, radar);
        // The one that the warning on the bottom line is about isn't said twice.
        let both = risks.iter().any(|r| r.in_worst);
        let risk = risks.into_iter().find(|r| !r.in_worst).map(|r| r.text);
        if risk.is_some() {
            detail_color = "#ffb48a";
        }
        let nowcast = inst.rain_soon(w, radar).map(|n| nowcast_text(&n, fi, false));
        if nowcast.is_some() {
            detail2_color = NOWCAST_COLOR;
        }
        // A warning goes before the rain, which the icon shows too.
        let warning = warned.and_then(|o| o.top.as_ref()).map(|(level, event, time)| {
            detail2_color = warnings::COLORS[*level];
            let event = format!("{}{event}", if both { "!! " } else { "" });
            // The time goes if it would be cut off.
            if event.chars().count() + time.chars().count() > 21 { event } else { format!("{event} · {time}") }
        });
        (
            code,
            c.is_day,
            format!("{place}{sep}{}", tr(fi, "now", "nyt")),
            temp(c.temp, dec, fi),
            32.0,
            risk.unwrap_or_else(|| icons::label(code, fi).to_string()),
            warning.or(nowcast).unwrap_or_else(|| {
                format!(
                    "{} {} · {} {wl} {}",
                    tr(fi, "Feels", "Tuntuu"),
                    temp(c.feels, false, fi),
                    wind(c.wind, wu, fi),
                    icons::compass(c.wind_dir, fi)
                )
            }),
        )
    } else if pos <= dial_hours {
        let h = &hours[pos.min(hours.len() - 1)];
        let code = w.code_in(h, radar, inst.rain_from());
        let day_prefix =
            if h.time.get(..10) != hours[0].time.get(..10) { format!("{} ", weekday_name(&h.time, fi)) } else { String::new() };
        (
            code,
            h.is_day,
            format!("{place}{sep}{day_prefix}{}", hhmm(&h.time)),
            temp(h.temp, dec, fi),
            32.0,
            icons::label(code, fi).to_string(),
            // The chance is the forecast's, which the radar may have corrected.
            match h.pop.filter(|_| code == h.code) {
                Some(p) => format!("{} {} · {} {wl}", tr(fi, "Precip", "Sade"), pct(Some(p), fi), wind(h.wind, wu, fi)),
                None => format!("{} {} {wl}", tr(fi, "Wind", "Tuuli"), wind(h.wind, wu, fi)),
            },
        )
    } else {
        let i = (pos - dial_hours).min(days.len().saturating_sub(1));
        match days.get(i) {
            Some(d) => (
                d.code,
                true,
                format!("{place}{sep}{} {}", weekday_name(&d.date, fi), short_date(&d.date)),
                format!("{} / {}", temp(d.tmax, false, fi), temp(d.tmin, false, fi)),
                24.0,
                icons::label(d.code, fi).to_string(),
                if d.precip >= 0.1 {
                    format!("{} {} · {} mm", tr(fi, "Precip", "Sade"), pct(d.pop, fi), num(d.precip, 1, fi))
                } else {
                    format!("{} {}", tr(fi, "Precip", "Sade"), pct(d.pop, fi))
                },
            ),
            None => (3, true, place.clone(), "–".into(), 32.0, String::new(), String::new()),
        }
    };
    json!({
        "icon": svg_data_uri(&icons::icon_svg(code, is_day)),
        "title": {"value": title, "color": if stale { "#ffb74d" } else { "#b0bec5" }},
        "value": {"value": value, "font": {"size": value_size}},
        "detail": {"value": detail, "color": detail_color},
        "detail2": {"value": detail2, "color": detail2_color},
    })
}

impl App {
    /// Give the remembered place to the keys that have none. It goes into their
    /// own settings, so choosing another place later moves only that one key.
    fn fill_places(&mut self) {
        // The country is needed only for warnings.
        for inst in self.instances.values_mut().filter(|i| i.official()) {
            if self.home.complete(&mut inst.settings) {
                inst.find_target();
                self.deck.set_settings(&inst.context, &inst.settings);
            }
        }
        if !self.home.known() {
            return; // the answer is on its way
        }
        if self.home.place().is_none() {
            // Places chosen before the plugin remembered them.
            let first = self.instances.iter().filter_map(|(k, i)| Some((k, place_of(&i.settings)?))).min_by_key(|(k, _)| *k);
            let Some((_, place)) = first else { return };
            self.home.remember(place);
        }
        let Some(home) = self.home.place() else { return };
        for ctx in self.instances.iter().filter(|(_, i)| i.query().is_none()).map(|(k, _)| k.clone()).collect::<Vec<_>>() {
            let inst = self.instances.get_mut(&ctx).unwrap();
            inst.take_place(&home);
            self.deck.set_settings(&inst.context, &inst.settings);
            self.refresh_if_old(&ctx);
            self.render(&ctx);
        }
    }

    fn refresh_if_old(&mut self, ctx: &str) {
        if let Some((Some(q), every)) = self.instances.get(ctx).map(|i| (i.query(), i.refresh_every())) {
            self.ensure_fresh(&q, every);
        }
    }

    fn ensure_fresh(&mut self, q: &Query, every: Duration) {
        let e = self.cache.entry(q.clone()).or_default();
        if e.in_flight {
            return;
        }
        let stale = e.error.is_some() || e.fetched_at.map(|t| t.elapsed() >= every).unwrap_or(true);
        // After a failure, wait longer each time rather than hammering the API.
        let backoff = e.retry_in().is_some_and(|d| !d.is_zero());
        if stale && !backoff {
            e.in_flight = true;
            e.last_attempt = Some(Instant::now());
            // Reuse only a very fresh download (e.g. the warnings key's), so
            // what the key shows is never much older than its refresh time.
            let _ = self.jobs.send(Fetch(q.clone(), SHARED_MAX_AGE));
        }
    }

    fn force_refresh(&mut self, q: &Query) {
        let e = self.cache.entry(q.clone()).or_default();
        if !e.in_flight {
            e.in_flight = true;
            e.last_attempt = Some(Instant::now());
            let _ = self.jobs.send(Fetch(q.clone(), Duration::ZERO));
        }
    }

    fn render(&mut self, ctx: &str) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let entry = inst.query().and_then(|q| self.cache.get(&q));
        // Asked for only by those that show it, as this may start a download.
        let risky = inst.settings["risk"] == true && entry.and_then(|e| e.data.as_ref()).is_some_and(Weather::falls_soon);
        let shows_rain = risky
            || inst.is_dial()
            || inst.views().iter().any(|v| match *v {
                "current" | "rainwind" | "simple" => true,
                "sun" => false,
                page => ahead::uses_radar(&inst.settings, page),
            });
        let radar = coords(&inst.settings)
            .filter(|_| shows_rain && inst.settings["radar"] != false)
            .and_then(|(lat, lon)| self.radars.get(lat, lon));
        let radar = radar.as_ref();
        let zone = entry.and_then(|e| e.data.as_ref()).map(|w| w.utc_offset);
        let warned = inst.official().then(|| official(inst, &self.feeds, zone));
        if inst.is_dial() {
            let mut fb = render_strip(inst, entry, warned.as_ref(), radar);
            // Further on the title is the time, and only turns orange.
            if inst.dial_pos == 0 && entry.is_some_and(|e| e.error.is_some() && e.weather(warnings::KEEP_FORECAST).is_some()) {
                fb["title"]["value"] = json!(tr(inst.fi(), "Stale weather", "Vanha säätieto"));
            }
            let fb = deck_sdk::strip(fb, &inst.settings);
            let sig = fb.to_string();
            if sig != inst.last_render {
                self.deck.set_feedback(&inst.context, fb);
                self.instances.get_mut(ctx).unwrap().last_render = sig;
            }
        } else {
            let svg = picture(inst, entry, warned.as_ref(), radar);
            if svg != inst.last_render {
                self.deck.set_image(&inst.context, &svg_data_uri(&svg));
                self.instances.get_mut(ctx).unwrap().last_render = svg;
            }
        }
    }

    fn render_all(&mut self) {
        let keys: Vec<String> = self.instances.keys().cloned().collect();
        for k in keys {
            self.render(&k);
        }
    }

    /// Time until a failed download shown on a key is due again.
    fn next_retry(&self) -> Option<Duration> {
        self.instances.values().filter_map(|i| self.cache.get(&i.query()?)?.retry_in()).min()
    }

    fn tick(&mut self) {
        let wanted: Vec<(Query, Duration)> = self.instances.values().filter_map(|i| Some((i.query()?, i.refresh_every()))).collect();
        for (q, every) in wanted {
            self.ensure_fresh(&q, every);
        }
        self.render_all();
    }

    /// Holds, and views that change by themselves. Returns the time until the next.
    fn timers(&mut self) -> Duration {
        let mut next = Duration::MAX;
        for ctx in self.instances.keys().cloned().collect::<Vec<_>>() {
            let inst = self.instances.get_mut(&ctx).unwrap();
            if let Some(since) = inst.key_down_at {
                if let left @ 1.. = warnings::HOLD.saturating_sub(since.elapsed()).as_millis() {
                    next = next.min(Duration::from_millis(left as u64 + 1));
                } else {
                    inst.key_down_at = None;
                    self.held(&ctx);
                }
            }
            let inst = self.instances.get_mut(&ctx).unwrap();
            // Not under the finger.
            if inst.key_down_at.is_none() && inst.turns_at().is_some_and(|t| t <= Instant::now()) {
                inst.turn();
                self.render(&ctx);
            }
            if let Some(t) = self.instances[&ctx].turns_at() {
                next = next.min(t.saturating_duration_since(Instant::now()));
            }
        }
        next
    }

    /// What holding a key or the strip does.
    fn held(&mut self, ctx: &str) {
        let Some(inst) = self.instances.get(ctx) else { return };
        let context = inst.context.clone();
        let page = match inst.s("hold") {
            Some("none") => return,
            Some("forecast") => home::forecast_page(&inst.settings),
            Some("warnings") => home::target(&inst.settings).flatten().map(|t| t.source.page(inst.fi())),
            _ => {
                if let Some(q) = inst.query() {
                    self.force_refresh(&q);
                    self.deck.show_ok(&context);
                }
                return;
            }
        };
        match page {
            Some(url) => {
                self.deck.open_url(&url);
                self.deck.show_ok(&context);
            }
            None => self.deck.show_alert(&context),
        }
    }

    fn handle_deck(&mut self, ev: Value) {
        let ctx = key(&ev["context"]);
        match ev.event() {
            "willAppear" => {
                let mut settings = ev.settings();
                if ahead::update(&mut settings) {
                    self.deck.set_settings(&ev.context(), &settings);
                }
                let mut inst = Instance {
                    context: ev.context(),
                    controller: ev.controller().to_string(),
                    settings,
                    view: 0,
                    dial_pos: 0,
                    last_input: Instant::now(),
                    key_down_at: None,
                    last_render: String::new(),
                    target: None,
                };
                inst.find_target();
                self.instances.insert(ctx.clone(), inst);
                self.fill_places();
                self.refresh_if_old(&ctx);
                self.render(&ctx);
            }
            "didReceiveGlobalSettings" => {
                self.home.learn(&ev.settings());
                self.fill_places();
            }
            "homeChanged" => self.fill_places(),
            "placeFound" => {
                self.fill_places();
                self.render_all();
            }
            "areasChanged" => {
                self.instances.values_mut().for_each(Instance::find_target);
                self.render_all();
            }
            "feedsChanged" | "radarChanged" => self.render_all(),
            "willDisappear" => {
                self.instances.remove(&ctx);
            }
            "didReceiveSettings" => {
                if let Some(inst) = self.instances.get_mut(&ctx) {
                    let before = coords(&inst.settings);
                    inst.settings = ev.settings();
                    inst.find_target();
                    inst.last_render.clear();
                    if coords(&inst.settings) != before
                        && let Some(place) = place_of(&inst.settings)
                    {
                        self.home.remember(place);
                    }
                    self.fill_places();
                    self.refresh_if_old(&ctx);
                }
                self.render(&ctx);
            }
            "keyDown" => {
                if let Some(inst) = self.instances.get_mut(&ctx) {
                    inst.key_down_at = Some(Instant::now());
                }
            }
            "keyUp" => {
                let Some(inst) = self.instances.get_mut(&ctx) else { return };
                // After a hold there is nothing left to take.
                if inst.key_down_at.take().is_some() {
                    inst.view = (inst.view + 1) % inst.views().len();
                    inst.last_input = Instant::now();
                    self.render(&ctx);
                }
            }
            "dialRotate" => {
                let ticks = ev["payload"]["ticks"].as_i64().unwrap_or(0);
                if let Some(inst) = self.instances.get_mut(&ctx) {
                    let max = (inst.dial_hours() + inst.dial_days()) as i64;
                    inst.dial_pos = (inst.dial_pos as i64 + ticks).clamp(0, max) as usize;
                    inst.last_input = Instant::now();
                }
                self.render(&ctx);
            }
            "dialDown" | "touchTap" => {
                let hold = ev["payload"]["hold"].as_bool().unwrap_or(false);
                let Some(inst) = self.instances.get_mut(&ctx) else { return };
                if hold {
                    self.held(&ctx);
                } else if ev.event() == "dialDown" && inst.dial_pos == 0 {
                    let (q, c) = (inst.query(), inst.context.clone());
                    if let Some(q) = q {
                        self.force_refresh(&q);
                        self.deck.show_ok(&c);
                    }
                } else {
                    inst.dial_pos = 0;
                    self.render(&ctx);
                }
            }
            "sendToPlugin" => {
                let p = &ev["payload"];
                if p["search"].is_string() {
                    api::search_for_pi(&self.deck, &ev, ACTION);
                } else if p["warnings"] == true {
                    if let Some(i) = self.instances.get(&ctx) {
                        warnings::tell_weather(&self.deck, &self.feeds, &i.context, ACTION, &i.settings);
                    }
                } else if p["refresh"].as_bool() == Some(true)
                    && let Some(q) = self.instances.get(&ctx).and_then(|i| i.query())
                {
                    self.force_refresh(&q);
                }
            }
            "systemDidWakeUp" => {
                let qs: Vec<Query> = self.instances.values().filter_map(|i| i.query()).collect();
                for q in qs {
                    let e = self.cache.entry(q.clone()).or_default();
                    e.error = Some("Refreshing".into());
                    e.fails = 0;
                    self.force_refresh(&q);
                }
                self.render_all();
            }
            _ => {}
        }
    }

    fn on_fetched(&mut self, q: Query, result: Result<Weather, String>) {
        let e = self.cache.entry(q).or_default();
        e.in_flight = false;
        match result {
            Ok(w) => {
                e.data = Some(w);
                e.at = Some(api::now_secs());
                e.fetched_at = Some(Instant::now());
                e.error = None;
                e.fails = 0;
            }
            Err(err) => {
                self.deck.log(&format!("weather: {err}"));
                e.error = Some(err);
                e.fails += 1;
                e.last_attempt = Some(Instant::now()); // a try can take 15 s itself
            }
        }
        self.render_all();
    }
}

fn worker(jobs: mpsc::Receiver<Fetch>, tx: Sender<Msg>) {
    for Fetch(q, max_age) in jobs {
        // A crash here would leave every weather key waiting for good.
        let r = std::panic::catch_unwind(|| api::fetch_shared(&q, max_age)).unwrap_or_else(|_| Err("forecast worker failed".into()));
        let _ = tx.send(Msg::Fetched(q, Box::new(r)));
    }
}

#[derive(Debug, PartialEq)]
enum Recipient {
    Weather,
    Warnings,
    Both,
}
/// Which action an event is for. `warning_keys` remembers the warnings keys, for
/// events that don't name their action.
fn recipient(ev: &Value, warning_keys: &mut HashSet<String>) -> Recipient {
    if ev["context"].is_null() || matches!(ev.event(), "didReceiveGlobalSettings" | "systemDidWakeUp") {
        return Recipient::Both;
    }
    let ctx = key(&ev["context"]);
    if ev.action() == warnings::ACTION {
        warning_keys.insert(ctx);
        Recipient::Warnings
    } else if !ev.action().is_empty() {
        warning_keys.remove(&ctx); // another action has taken its place
        Recipient::Weather
    } else if warning_keys.contains(&ctx) {
        Recipient::Warnings
    } else {
        Recipient::Weather
    }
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
    let (warn_tx, warn_rx) = mpsc::channel::<warnings::Msg>();
    let notify: Notify = {
        let (tx, warn_tx) = (tx.clone(), warn_tx.clone());
        Arc::new(move |ev| {
            let _ = warn_tx.send(warnings::Msg::Deck(ev.clone()));
            let _ = tx.send(Msg::Deck(ev));
        })
    };
    emma::start(notify.clone());
    let feeds = Feeds::new(notify.clone());
    let radars = Radars::new(notify.clone());
    let home = Home::new(deck.clone(), notify.clone());
    {
        let (tx, warn_tx, feeds, radars) = (tx.clone(), warn_tx.clone(), feeds.clone(), radars.clone());
        std::thread::spawn(move || {
            let mut warning_keys = HashSet::new();
            for ev in deck_rx {
                if ev.event() == "systemDidWakeUp" {
                    feeds.woke();
                    radars.woke();
                    emma::woke();
                }
                match recipient(&ev, &mut warning_keys) {
                    Recipient::Both => notify(ev),
                    Recipient::Warnings => drop(warn_tx.send(warnings::Msg::Deck(ev))),
                    Recipient::Weather => drop(tx.send(Msg::Deck(ev))),
                }
            }
            std::process::exit(0);
        });
    }
    {
        let (deck, feeds, home, radars) = (deck.clone(), feeds.clone(), home.clone(), radars.clone());
        std::thread::spawn(move || {
            // Half a plugin would look alive: end it all, and deck-health starts it again.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| warnings::run(deck, warn_tx, warn_rx, feeds, home, radars)));
            eprintln!("the warnings key stopped");
            std::process::exit(1);
        });
    }
    let (job_tx, job_rx) = mpsc::channel::<Fetch>();
    {
        let tx = tx.clone();
        std::thread::spawn(move || worker(job_rx, tx));
    }

    let mut app = App { deck, jobs: job_tx, instances: HashMap::new(), cache: HashMap::new(), home, feeds, radars };
    app.deck.get_global_settings();
    let mut last_tick = Instant::now();
    loop {
        let retry = app.next_retry().unwrap_or(Duration::MAX).min(app.timers());
        match rx.recv_timeout(retry.clamp(Duration::from_millis(5), Duration::from_secs(5))) {
            Ok(Msg::Deck(ev)) => app.handle_deck(ev),
            Ok(Msg::Fetched(q, r)) => app.on_fetched(q, *r),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if last_tick.elapsed() >= Duration::from_secs(15) || app.next_retry().is_some_and(|d| d.is_zero()) {
            last_tick = Instant::now();
            app.tick();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use api::{Current, Hour};

    /// (left, right) edge of a text element, from the real widths of the bold font.
    fn edges(svg: &str, t: &str, mono: bool) -> (f64, f64) {
        let end = svg.find(&format!(">{t}</text>")).unwrap_or_else(|| panic!("{t} is not drawn"));
        let tag = &svg[svg[..end].rfind("<text ").unwrap()..end];
        let attr = |k: &str| tag.split_once(&format!(" {k}=\"")).unwrap().1.split('"').next().unwrap();
        let em = |c| match c {
            _ if mono => 0.6,
            '−' => 0.581,
            '°' => 0.424,
            '.' | ',' => 0.285,
            _ => 0.572,
        };
        let (x, size): (f64, f64) = (attr("x").parse().unwrap(), attr("font-size").parse().unwrap());
        let width = size * t.chars().map(em).sum::<f64>();
        let left = if attr("text-anchor") == "end" { x - width } else { x - width / 2.0 };
        (left, left + width)
    }

    #[test]
    fn asks_for_the_place_only_once() {
        let (deck, sent) = Deck::unconnected();
        let (jobs, _keep) = mpsc::channel();
        let nobody: Notify = Arc::new(|_| {});
        let (home, feeds, radars) = (Home::new(deck.clone(), nobody.clone()), Feeds::new(nobody.clone()), Radars::new(nobody));
        let mut app = App { deck, jobs, instances: HashMap::new(), cache: HashMap::new(), home, feeds, radars };
        let event = |name: &str, ctx: &str, settings: Value| json!({"event": name, "context": ctx, "payload": {"settings": settings}});
        let sent = || sent.try_iter().map(|m| serde_json::from_str::<Value>(&m).unwrap()).collect::<Vec<_>>();
        let saved =
            |msgs: &[Value], name: &str| msgs.iter().filter(|m| m["event"] == name).map(|m| m["payload"].clone()).collect::<Vec<_>>();
        app.handle_deck(event("willAppear", "a", json!({"views": ["current"]})));
        app.handle_deck(event("willAppear", "b", json!({"place": "Home"})));
        app.handle_deck(event("didReceiveGlobalSettings", "", json!({})));
        // Nothing is downloaded or saved before a place is chosen.
        assert!(app.cache.is_empty());
        let msgs = sent();
        assert!(saved(&msgs, "setSettings").is_empty() && saved(&msgs, "setGlobalSettings").is_empty());
        assert!(render_key(&app.instances["a"], None, None, None).contains("Choose place"));
        assert_eq!(render_strip(&app.instances["a"], None, None, None)["title"]["value"], "Choose place");
        // One choice is enough for both, and a label stays.
        let oulu = json!({"lat": 65.012, "lon": 25.469, "place": "Oulu"});
        app.handle_deck(event("didReceiveSettings", "a", oulu.clone()));
        let msgs = sent();
        assert_eq!(saved(&msgs, "setGlobalSettings"), std::slice::from_ref(&oulu));
        assert_eq!(saved(&msgs, "setSettings"), [json!({"lat": 65.012, "lon": 25.469, "place": "Home"})]);
        assert_eq!(app.cache.len(), 1);
        // Another place on one key leaves the others alone, but new keys get it.
        app.handle_deck(event("didReceiveSettings", "b", json!({"lat": "61,5", "lon": "23.76", "place": "Tampere"})));
        app.handle_deck(event("willAppear", "c", json!({})));
        assert_eq!(app.instances["a"].place(), "Oulu");
        assert_eq!(app.instances["c"].settings, json!({"lat": 61.5, "lon": 23.76, "place": "Tampere"}));
        // A place saved earlier isn't replaced by whichever key appears first.
        app.home.forget();
        sent();
        app.handle_deck(event("willAppear", "d", json!({"lat": 1, "lon": 2})));
        app.handle_deck(event("didReceiveGlobalSettings", "", oulu));
        assert!(saved(&sent(), "setGlobalSettings").is_empty());
        assert_eq!(app.home.place().unwrap()["place"], "Oulu");
    }

    #[test]
    fn retries_soon_and_then_less_often() {
        let mut e = Entry { last_attempt: Some(Instant::now()), ..Default::default() };
        assert_eq!(e.retry_in(), None);
        e.error = Some("no network".into());
        for (fails, secs) in [(1, 5), (2, 10), (3, 20), (4, 40), (5, 60), (99, 60)] {
            e.fails = fails;
            let left = e.retry_in().unwrap().as_secs_f64();
            assert!(left <= secs as f64 && left > secs as f64 - 1.0, "{fails}: {left}");
        }
        e.last_attempt = Instant::now().checked_sub(Duration::from_secs(61));
        assert_eq!(e.retry_in(), Some(Duration::ZERO));
        e.in_flight = true;
        assert_eq!(e.retry_in(), None);
    }

    #[test]
    fn the_minus_sign_stays_visible() {
        assert_eq!(temp(-12.5, true, false), "−12.5°");
        for v in [21.4, 100.4, -4.6, -9.6, -10.0, -12.5, -25.5, -38.8] {
            for (dec, mono) in [(false, false), (true, false), (false, true), (true, true)] {
                let render = |view: &str, code, page: &[&str]| {
                    let mut inst = Instance {
                        context: json!("k"),
                        controller: "Keypad".into(),
                        settings: json!({"views": [view], "decimals": dec, "font": if mono { "mono" } else { "" }}),
                        view: 0,
                        dial_pos: 0,
                        last_input: Instant::now(),
                        key_down_at: None,
                        last_render: String::new(),
                        target: None,
                    };
                    for i in 0..3 {
                        inst.settings[format!("aheadA{}", i + 1)] = json!(page.get(i).unwrap_or(&"none"));
                    }
                    // Far in the future, so these are the next hours whatever the time is.
                    let hourly =
                        (0..10).map(|h| Hour { time: format!("9999-01-01T{h:02}:00"), temp: v, code: 3, ..Default::default() }).collect();
                    let daily =
                        (1..5).map(|d| api::Day { date: format!("9999-01-{d:02}"), tmax: v, tmin: v, ..Default::default() }).collect();
                    let data = Weather {
                        current: Current { temp: v, feels: v, code, is_day: true, ..Default::default() },
                        hourly,
                        daily,
                        ..Default::default()
                    };
                    render_key(&inst, Some(&Entry { data: Some(data), ..Default::default() }), None, None)
                };
                let draw = |view: &str, code| render(view, code, &[]);
                let draw_page = |page: &[&str]| render("aheadA", 3, page);
                let (t, whole) = (temp(v, dec, false), temp(v, false, false));
                for code in [0, 2, 3, 45, 73, 95] {
                    let now = draw("current", code);
                    let icon: f64 = now
                        .split_once("<svg x=\"2\"")
                        .unwrap()
                        .1
                        .split_once("width=\"")
                        .unwrap()
                        .1
                        .split('"')
                        .next()
                        .unwrap()
                        .parse()
                        .unwrap();
                    // Beside the text, fog is the widest icon: 57.75 of its 64 units.
                    assert!(edges(&now, &t, mono).0 > 2.0 + icon * 57.75 / 64.0, "{t} is on icon {code}, mono {mono}");
                }
                let (left, right) = edges(&draw("simple", 3), &t, mono);
                assert!(left > 5.5 && right < 138.5, "{t} does not fit the simple view: {left}..{right}, mono {mono}");
                for page in [
                    vec!["now", "1h", "tomorrow"],
                    vec!["tomorrow", "3h", "day2"],
                    vec!["now", "change"],
                    vec!["now", "tomorrow"],
                    vec!["change"],
                    vec!["tomorrow"],
                ] {
                    let svg = draw_page(&page);
                    let mut columns: Vec<_> = svg
                        .split_inclusive("</text>")
                        .filter(|p| p.ends_with(&format!(">{whole}</text>")))
                        .map(|p| edges(p, &whole, mono))
                        .collect();
                    // High and low of a day are in one column.
                    columns.dedup();
                    assert_eq!(columns.len(), page.len(), "{page:?}");
                    assert!(columns[0].0 > 0.0 && columns.last().unwrap().1 < 144.0, "{whole} goes off the key, mono {mono}");
                    assert!(columns.windows(2).all(|c| c[1].0 - c[0].1 > 3.0), "{whole} touches the next column, mono {mono}");
                }
            }
        }
        // Ordinary temperatures keep their size.
        assert_eq!(temp_size("−9.6°", 32.0, 79.0, false), 32.0);
        assert_eq!(temp_size("21°", 40.0, 79.0, false), 40.0);
    }

    #[test]
    fn odd_settings_are_ignored() {
        let i = instance(
            "Keypad",
            json!({"lat": 60.16952, "lon": 24.93545, "refresh": "NaN", "rainFrom": "inf", "tempUnit": "x&y", "windUnit": "kn"}),
        );
        assert_eq!((i.refresh_every(), i.rain_from()), (Duration::from_secs(600), api::WET_RATE));
        let q = i.query().unwrap();
        assert_eq!([q.lat, q.lon, q.temp_unit, q.wind_unit], ["60.17", "24.935", "celsius", "kn"]);
        assert_eq!([hhmm("2026-12-28T15:30"), hhmm("2026-12-28T<b>30"), hhmm("")], ["15:30", "", ""]);
        assert_eq!(icons::compass(-45.0, false), "NW");
    }

    fn instance(controller: &str, settings: Value) -> Instance {
        Instance {
            context: json!("k"),
            controller: controller.into(),
            settings,
            view: 0,
            dial_pos: 0,
            last_input: Instant::now(),
            key_down_at: None,
            last_render: String::new(),
            target: None,
        }
    }

    #[test]
    fn views_keep_the_chosen_order() {
        assert_eq!(instance("Keypad", json!({"views": ["sun", "current", "gone", "sun"]})).views(), ["sun", "current"]);
        assert_eq!(instance("Keypad", json!({"views": []})).views(), ["current"]);
        assert_eq!(instance("Keypad", json!({})).views(), FIRST_VIEWS);
    }

    #[test]
    fn views_change_by_themselves_if_asked() {
        let secs = |i: &Instance| i.turns_at().map(|t| (t - i.last_input).as_secs());
        let mut key = instance("Keypad", json!({}));
        key.view = 1;
        assert_eq!(secs(&key), None);
        key.settings = json!({"back": "30"});
        assert_eq!(secs(&key), Some(30));
        key.turn();
        assert_eq!((key.view, secs(&key)), (0, None));
        key.settings = json!({"rotation": "10", "back": "30", "views": ["current", "sun"]});
        assert_eq!(secs(&key), Some(10));
        key.turn();
        assert_eq!(key.view, 1);
        key.turn();
        assert_eq!(key.view, 0);
        key.settings = json!({"rotation": "10", "views": ["sun"]});
        assert_eq!(secs(&key), None);
        let mut dial = instance("Encoder", json!({}));
        assert_eq!(secs(&dial), None);
        dial.dial_pos = 3;
        assert_eq!(secs(&dial), Some(30));
        dial.settings = json!({"back": "0"});
        assert_eq!(secs(&dial), None);
    }

    #[test]
    fn names_the_risk() {
        let hour = |h: usize, code| Hour { time: format!("9999-01-01T{h:02}:00"), code, ..Default::default() };
        let w = Weather { hourly: vec![hour(0, 3), hour(1, 95)], ..Default::default() };
        let at = |s: Value| instance("Keypad", s).risks(&w, None, None).into_iter().next().map(|r| r.text);
        assert_eq!(at(json!({"lat": 60, "lon": 22, "risk": true})).as_deref(), Some("Thunder 01:00"));
        assert_eq!(at(json!({"lat": 60, "lon": 22, "risk": true, "lang": "fi"})).as_deref(), Some("Ukkonen 01:00"));
        assert_eq!(at(json!({"lat": 60, "lon": 22, "risk": true, "riskThunder": false})), None);
        assert_eq!(at(json!({"lat": 60, "lon": 22})), None);
    }

    #[test]
    fn a_risk_and_a_warning_of_the_same() {
        let now = api::now_secs();
        let data =
            Weather { current: Current { temp: 5.0, gusts: 25.0, code: 3, is_day: true, ..Default::default() }, ..Default::default() };
        let entry = Entry { data: Some(data), ..Default::default() };
        let warned = |events: &[&str]| {
            let alerts: Vec<_> = events
                .iter()
                .map(|e| Alert { event: e.to_string(), start: now - 60, end: now + 7200, level: 2, ..Default::default() })
                .collect();
            Official { top: alerts.first().map(|a| (a.level, a.event.clone(), "To 18:00".into())), alerts }
        };
        let settings = |view: &str| json!({"lat": 60, "lon": 22, "risk": true, "official": true, "views": [view]});
        // Every view says what the red means, once.
        for view in VIEWS.iter().filter(|v| **v != "sun") {
            let svg = picture(&instance("Keypad", settings(view)), Some(&entry), Some(&warned(&["Wind"])), None);
            assert!(svg.contains("#922e23") && svg.matches("High gusts").count() == 1, "{view}");
            assert!(svg.contains(">!! High gusts<") && svg.contains("height=\"6\" fill=\"#ff983e\""), "{view}");
            let svg = picture(&instance("Keypad", settings(view)), Some(&entry), Some(&warned(&["Fog"])), None);
            assert!(svg.contains(">High gusts<") && svg.contains("height=\"6\" fill=\"#ff983e\""), "{view}");
        }
        let dial = |events: &[&str]| {
            let fb = render_strip(&instance("Encoder", settings("")), Some(&entry), Some(&warned(events)), None);
            (fb["detail"]["value"].as_str().unwrap().to_string(), fb["detail2"]["value"].as_str().unwrap().to_string())
        };
        assert_eq!(dial(&["Wind"]), ("Overcast".into(), "!! Wind · To 18:00".into()));
        assert_eq!(dial(&["Fog"]), ("High gusts".into(), "Fog · To 18:00".into()));
        assert_eq!(dial(&["Fog", "Wind"]), ("!! High gusts".into(), "Fog · To 18:00".into()));
    }

    #[test]
    fn the_warning_is_on_top_of_a_frame() {
        let entry = Entry { data: Some(Weather::default()), ..Default::default() };
        let warned = Official { top: Some((2, "Wind".into(), "To 18:00".into())), alerts: vec![] };
        let settings = json!({"lat": 60, "lon": 22, "official": true, "accent": "#6bdcca", "views": ["current"]});
        let svg = picture(&instance("Keypad", settings), Some(&entry), Some(&warned), None);
        assert!(svg.find("stroke=\"#6bdcca\"").unwrap() < svg.find("height=\"6\" fill=\"#ff983e\"").unwrap());
    }

    #[test]
    fn an_old_forecast_says_nothing_about_now() {
        let now = 1797350700; // 16:05
        api::TEST_NOW.set(Some(now));
        let old = |hours: i64, fails| {
            let hour = |i: i64| Hour { time: api::minute_string(now / 3600 * 3600 + i * 3600), temp: 7.0, code: 3, ..Default::default() };
            let quarters = (1..=16i64)
                .map(|i| api::Slot {
                    time: api::minute_string((now - hours * 3600) / 900 * 900 + i * 900),
                    minutes: 15,
                    ..Default::default()
                })
                .collect();
            let data = Weather {
                current: Current { temp: 7.0, code: 3, ..Default::default() },
                hourly: (0..12).map(hour).collect(),
                quarters,
                ..Default::default()
            };
            Entry { data: Some(data), at: Some(now - hours * 3600), error: Some("offline".into()), fails, ..Default::default() }
        };
        let key = |view: &str, e: &Entry| picture(&instance("Keypad", json!({"lat": 60, "lon": 22, "views": [view]})), Some(e), None, None);
        for view in ["current", "aheadA", "rainwind", "simple"] {
            assert!(!key(view, &old(1, 9)).contains("Offline"), "{view}");
            let gone = key(view, &old(3, 9));
            assert!(gone.contains(">Offline<") && gone.contains(">since ") && !gone.contains("7°"), "{view}");
            // Just after a sleep there has been no time to fail.
            assert!(key(view, &old(3, 0)).contains(">Loading…<"), "{view}");
        }
        // No more than it knows.
        assert!(
            key("rainwind", &old(1, 9)).contains(">Dry for 3 h<")
                && key("rainwind", &Entry { at: None, ..old(2, 9) }).contains(">Dry for 2 h<")
        );
        // The coming hours are still worth something.
        let later = |e: &Entry| {
            let s = json!({"lat": 60, "lon": 22, "views": ["aheadA"], "aheadA1": "3h", "aheadA2": "6h", "aheadA3": "9h"});
            picture(&instance("Keypad", s), Some(e), None, None)
        };
        assert!(later(&old(3, 9)).contains("7°") && later(&old(13, 9)).contains(">Offline<"));
        let dial = |e: &Entry| render_strip(&instance("Encoder", json!({"lat": 60, "lon": 22})), Some(e), None, None);
        assert_eq!((&dial(&old(1, 9))["value"]["value"], &dial(&old(3, 9))["value"]["value"]), (&json!("7°"), &json!("Offline")));
    }

    #[test]
    fn a_warning_abroad_is_in_the_time_of_the_place() {
        // 28 December 2026 at 12:00 UTC, in New York and in Finnish.
        let noon = 1798459200;
        let when = |zone, fi| warnings::when_in(noon + 3600, noon + 86400, noon, "%a %H:%M", Some(zone), fi);
        assert_eq!(when(-5 * 3600, false), "From 08:00");
        assert_eq!(when(12 * 3600, false), "From 01:00");
        assert_eq!(when(11 * 3600 + 1800, false), "From Tue 00:30");
        assert_eq!(when(11 * 3600 + 1800, true), "ti 00:30 alkaen");
        assert_eq!(warnings::when_in(noon, noon + 7200, noon + 60, "%a %H:%M", Some(7200), true), "16:00 asti");
    }

    #[test]
    fn the_change_tells_how_long_and_how_much() {
        api::TEST_NOW.set(Some(1797350700)); // 16:05
        let line = |now: u32, codes: &[u32], precip, fi| {
            let hour = |(i, c): (usize, &u32)| Hour {
                time: api::minute_string(1797350400 + (i as i64 + 1) * 3600),
                code: *c,
                precip,
                ..Default::default()
            };
            let quarters =
                (1..=16).map(|i| api::Slot { time: api::minute_string(1797350400 + i * 900), minutes: 15, ..Default::default() }).collect();
            let w = Weather {
                current: Current { code: now, ..Default::default() },
                hourly: codes.iter().enumerate().map(hour).collect(),
                quarters,
                ..Default::default()
            };
            let s = json!({"lat": 60, "lon": 22, "views": ["aheadA"], "aheadA1": "now", "aheadA2": "change", "aheadA3": "none", "lang": if fi { "fi" } else { "en" }});
            let svg = picture(&instance("Keypad", s), Some(&Entry { data: Some(w), ..Default::default() }), None, None);
            // Without the tags inside it.
            let last = svg.rsplit_once("<text").unwrap().1.split_once("</text>").unwrap().0;
            last.split('<').map(|p| p.split_once('>').unwrap().1).collect::<String>()
        };
        let rain = [3, 3, 3, 3, 3, 61, 63, 61, 3, 3];
        assert_eq!(line(3, &rain, 1.2, false), "4mm till 01:00");
        assert_eq!(line(3, &rain, 0.2, false), "0.6mm till 01:00");
        assert_eq!(line(3, &rain, 1.2, true), "4mm 01:00 asti");
        assert_eq!(line(3, &rain[..7], 1.2, false), "1mm in 24 h");
        assert_eq!(line(3, &[3, 45, 45, 3], 0.0, false), "18:00–20:00");
        assert_eq!(line(45, &[3; 4], 0.0, false), "For 24+ h");
        assert_eq!(line(3, &[3; 12], 0.0, false), "Same for 12 h");
        // So little in a whole day that the amount says nothing.
        assert_eq!(line(3, &[&[3; 6][..], &[51; 40]].concat(), 0.0, false), "For 24+ h");
        let mut long = [3; 42];
        long[5] = 45;
        long[6..40].fill(61);
        assert_eq!(line(45, &long[6..], 0.1, false), "2mm in 24 h");
        assert_eq!(line(3, &[&[3; 9][..], &[45; 20], &[3; 2]].concat(), 0.0, false), "Till Wed 22:00");
        assert_eq!(line(63, &[63, 63, 3, 3, 61], 0.0, false), "Dry 20:00–21:00");
    }

    #[test]
    fn drizzle_that_the_radar_does_not_see_ends_no_dry_spell() {
        api::TEST_NOW.set(Some(1797350700)); // 16:05
        let hour = |(i, c): (usize, &u32)| Hour {
            time: api::minute_string(1797350400 + i as i64 * 3600),
            code: *c,
            pop: Some(100.0),
            ..Default::default()
        };
        let w = Weather {
            current: Current { code: 61, ..Default::default() },
            hourly: [61, 51, 3, 61, 61].iter().enumerate().map(hour).collect(),
            ..Default::default()
        };
        let mut radar = api::Radar::even(1797350700, 0.0); // until 18:05
        radar.steps[..5].iter_mut().for_each(|s| s.1 = 1.0);
        radar.steps.truncate(20); // until 17:45
        let e = Entry { data: Some(w), ..Default::default() };
        let key = |second: &str| {
            let s = json!({"lat": 60, "lon": 22, "views": ["aheadA"], "aheadA1": "now", "aheadA2": second, "aheadA3": "none"});
            picture(&instance("Keypad", s), Some(&e), None, Some(&radar))
        };
        assert!(key("change").contains(">Dry 16:30–19:00<"));
        // The icon of 17:00 is dry too, without the chance of the forecast.
        assert!(key("1h").contains(">17:00<") && !key("1h").contains("100%") && key("3h").contains("100%"));
        let mut dial = instance("Encoder", json!({"lat": 60, "lon": 22}));
        dial.dial_pos = 1;
        assert_eq!(render_strip(&dial, Some(&e), None, Some(&radar))["detail2"]["value"], "Wind 0.0 m/s");
    }

    #[test]
    fn hours_ahead_are_the_nearest_ones() {
        let hourly: Vec<_> = (0..12).map(|i| Hour { time: api::minute_string(1797350400 + i * 3600), ..Default::default() }).collect();
        let e = Entry { data: Some(Weather { hourly, ..Default::default() }), ..Default::default() };
        let s = json!({"lat": 60, "lon": 22, "views": ["aheadA"], "aheadA1": "1h", "aheadA2": "3h", "aheadA3": "none"});
        for (minute, one, three) in [(5, "17:00", "19:00"), (29, "17:00", "19:00"), (30, "18:00", "20:00"), (55, "18:00", "20:00")] {
            api::TEST_NOW.set(Some(1797350400 + minute * 60));
            let svg = picture(&instance("Keypad", s.clone()), Some(&e), None, None);
            assert!(svg.contains(&format!(">{one}<")) && svg.contains(&format!(">{three}<")), "at 16:{minute:02}");
        }
    }
}
