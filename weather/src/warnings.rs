//! The warnings key: official warnings for a place anywhere, with optional
//! forecast risks from Open-Meteo. A risk that is also in a warning shares its card.

#[path = "panels.rs"]
mod panels;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use deck_sdk::{Deck, EventExt, svg_data_uri, xml_escape};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;

use crate::api;
use crate::feeds::{self, Alert, Feeds, Target};
use crate::home::{self, Home};
use crate::radar::Radars;
use crate::risks::{Risk, Rules};

pub const ACTION: &str = "dev.deckplugins.weather.warnings";
/// Pressing this long is a hold.
pub const HOLD: Duration = Duration::from_millis(500);
/// By level. Only Germany has the last one.
pub const COLORS: [&str; 5] = ["#63dec1", "#ffdc51", "#ff983e", "#ff5e68", "#c98bff"];

pub fn face(title: &str, event: &str, time: &str, color: &str, s: &Value) -> String {
    let title_size = (225 / title.chars().count().max(1)).clamp(9, 15);
    let time_size = (225 / time.chars().count().max(1)).clamp(9, 14);
    let title = xml_escape(title);
    let time = xml_escape(time);
    let mut body = String::new();
    let mut lines = vec![String::new()];
    for word in event.split_whitespace() {
        if !lines.last().unwrap().is_empty() && lines.last().unwrap().chars().count() + word.chars().count() > 13 {
            lines.push(String::new())
        }
        let l = lines.last_mut().unwrap();
        if !l.is_empty() {
            l.push(' ')
        }
        l.push_str(word);
    }
    for (j, l) in lines.iter().take(3).enumerate() {
        let y = 79 + j * 21 - lines.len().min(3) * 10 + 10;
        let size = (195 / l.chars().count().max(1)).clamp(10, 21);
        body += &format!(r#"<text x="72" y="{y}" font-size="{size}">{}</text>"#, xml_escape(l));
    }
    deck_sdk::style(
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144"><rect width="144" height="144" rx="14" fill="#101925"/><rect width="144" height="33" fill="{color}"/><g text-anchor="middle" font-family="Noto Sans" font-weight="700" fill="white"><text x="72" y="23" font-size="{title_size}" fill="#101925">{title}</text>{body}<text x="72" y="129" font-size="{time_size}" fill="{color}">{time}</text></g></svg>"##
        ),
        s,
    )
}
/// The Finnish region chosen in the settings; empty if none has been. A place
/// (`area`) goes before it.
fn region(s: &Value) -> &str {
    if s["area"].is_object() { "" } else { s["region"].as_str().unwrap_or("") }
}
/// What the key shows warnings for.
#[derive(Debug, Clone, PartialEq)]
enum Choice {
    Nothing,
    /// Its country is still being looked up.
    Looking(String),
    /// The country has no source.
    NoSource(String),
    Target(Target),
}
fn choice(s: &Value) -> Choice {
    match (region(s), home::target(&s["area"])) {
        ("", None) if home::unfinished(&s["area"]) => Choice::Looking(s["area"]["place"].as_str().unwrap_or("").into()),
        ("", None) => Choice::Nothing,
        ("", Some(None)) => Choice::NoSource(s["area"]["place"].as_str().unwrap_or("").into()),
        ("", Some(Some(t))) => Choice::Target(t),
        (region, _) => Choice::Target(Target::finland(region)),
    }
}
/// The town the forecast is for: the chosen place, or the main town of a region.
fn linked(s: &Value) -> Option<(String, f64, f64)> {
    if let Some((lat, lon)) = home::coords(&s["area"]) {
        return Some((s["area"]["place"].as_str().unwrap_or("").into(), lat, lon));
    }
    let (name, lat, lon) = match region(s) {
        "FI-01" => ("Åland", 60.098, 19.934),
        "FI-02" => ("Lappeenranta", 61.058, 28.189),
        "FI-03" => ("Seinäjoki", 62.79, 22.84),
        "FI-04" => ("Mikkeli", 61.688, 27.273),
        "FI-05" => ("Kajaani", 64.227, 27.728),
        "FI-06" => ("Hämeenlinna", 60.996, 24.464),
        "FI-07" => ("Kokkola", 63.838, 23.13),
        "FI-08" => ("Jyväskylä", 62.242, 25.748),
        "FI-09" => ("Kouvola", 60.868, 26.704),
        "FI-10" => ("Rovaniemi", 66.503, 25.729),
        "FI-11" => ("Tampere", 61.498, 23.76),
        "FI-12" => ("Vaasa", 63.096, 21.616),
        "FI-13" => ("Joensuu", 62.601, 29.764),
        "FI-14" => ("Oulu", 65.012, 25.469),
        "FI-15" => ("Kuopio", 62.893, 27.678),
        "FI-16" => ("Lahti", 60.983, 25.662),
        "FI-17" => ("Pori", 61.486, 21.798),
        "FI-18" => ("Helsinki", 60.1699, 24.9384),
        "FI-19" => ("Turku", 60.4515, 22.2687),
        _ => return None,
    };
    Some((name.into(), lat, lon))
}
pub fn minimum(s: &Value) -> usize {
    match s["severity"].as_str() {
        Some("orange") => 2,
        Some("red") => 3,
        _ => 1,
    }
}
/// Where the forecast is for. The whole of Finland needs a town of its own, and
/// has nothing until one is chosen.
fn forecast_query(s: &Value) -> Option<api::Query> {
    let (lat, lon) =
        linked(s).map(|(_, lat, lon)| (lat, lon)).or_else(|| home::coords(&s["forecastCity"]).filter(|_| region(s) == "all"))?;
    Some(api::Query { lat: home::about(lat), lon: home::about(lon), temp_unit: "celsius".into(), wind_unit: "ms".into() })
}

/// How long the last good forecast is shown when new ones fail.
pub const KEEP_FORECAST: i64 = 2 * 3600;
/// A forecast this late for its next download is stale too. That happens when
/// no key has shown it for a while.
const OVERDUE: Duration = Duration::from_secs(60);

struct Forecast {
    /// When to download again.
    next: Instant,
    /// The last download failed.
    failed: bool,
    /// Failures in a row.
    fails: u32,
    /// The computer has slept since the last download.
    slept: bool,
    /// The last good forecast, and when it came (Unix time, which also counts sleep).
    good: Option<(i64, api::Weather)>,
}
impl Forecast {
    /// Take in a download. A failed one keeps the last good forecast.
    fn new(result: Result<api::Weather, String>, old: Option<Forecast>, now: i64) -> Forecast {
        let failed = result.is_err();
        let fails = if failed { old.as_ref().map_or(0, |f| f.fails) + 1 } else { 0 };
        Forecast {
            next: Instant::now() + if failed { api::retry_after(fails) } else { Duration::from_secs(300) },
            failed,
            fails,
            slept: false,
            good: result.ok().map(|w| (now, w)).or_else(|| old?.good),
        }
    }
    fn stale(&self) -> bool {
        self.failed || self.slept || self.next.elapsed() > OVERDUE
    }
    fn weather(&self, now: i64) -> Option<&api::Weather> {
        self.good.as_ref().filter(|(at, _)| !self.stale() || (now - at).abs() < KEEP_FORECAST).map(|(_, w)| w)
    }
    /// What the key says when there is no risk to show.
    fn state(&self, now: i64) -> &'static str {
        match (self.weather(now), self.stale()) {
            (None, _) => "Offline",
            (_, true) => "Stale",
            _ => "No risks",
        }
    }
}

#[test]
fn failed_download_keeps_the_forecast_for_a_while() {
    let thunder = || api::Weather { current: api::Current { code: 95, ..Default::default() }, ..Default::default() };
    let query = forecast_query(&serde_json::json!({"region": "FI-18"})).unwrap();
    let risk = |f: &Forecast, now| {
        f.weather(now).and_then(|w| Rules::new(&Value::Null).find(w, &query, None, api::WET_RATE).first().map(|r| r.name))
    };
    let fail = |old, now| Forecast::new(Err("504".into()), old, now);
    let f = Forecast::new(Ok(thunder()), None, 1000);
    assert_eq!((risk(&f, 1000), f.state(1000)), (Some("Thunder"), "No risks"));
    // Two failures in a row; the time counts from the good one.
    let f = fail(Some(fail(Some(f), 1300)), 1360);
    let wait = f.next.duration_since(Instant::now()).as_secs();
    assert!(f.fails == 2 && (8..=10).contains(&wait), "{wait}");
    let end = 1000 + KEEP_FORECAST;
    assert_eq!((risk(&f, end - 1), f.state(end - 1)), (Some("Thunder"), "Stale"));
    assert_eq!((risk(&f, end), f.state(end)), (None, "Offline"));
    // A new forecast replaces it, also when the risk is over.
    let f = Forecast::new(Ok(api::Weather::default()), Some(f), 1420);
    assert_eq!((risk(&f, 1420), f.state(1420)), (None, "No risks"));
    assert_eq!(fail(None, 0).state(0), "Offline");
    // Also marked after a sleep, or when no key has shown it for a while.
    let slept = Forecast { slept: true, ..Forecast::new(Ok(thunder()), None, 1000) };
    assert_eq!((risk(&slept, 1300), slept.state(1300)), (Some("Thunder"), "Stale"));
    let late = |by| Forecast { next: Instant::now().checked_sub(by).unwrap(), ..Forecast::new(Ok(thunder()), None, 1000) };
    assert_eq!(late(Duration::from_secs(5)).state(1300), "No risks");
    assert_eq!(late(OVERDUE).state(1300), "Stale");
    assert_eq!(late(OVERDUE).state(end), "Offline");
}

#[test]
fn only_the_whole_country_has_a_town_of_its_own() {
    let tampere = serde_json::json!({"lat": 61.498, "lon": 23.76});
    let lat =
        |region: &str| forecast_query(&serde_json::json!({"region": region, "forecastCity": tampere, "linkCity": false})).unwrap().lat;
    assert_eq!((lat("all").as_str(), lat("FI-18").as_str()), ("61.498", "60.17"));
    // Nothing chosen yet: no place is guessed.
    assert!(forecast_query(&serde_json::json!({"model": true, "forecastCity": tampere})).is_none());
    assert!(forecast_query(&serde_json::json!({"region": "all"})).is_none());
}

/// Everything the loop waits for, in one queue: it sleeps until one arrives
/// or the next timer (rotation, repaint, fetch) is due.
pub enum Msg {
    Deck(Value),
    City(api::Query, Box<Result<api::Weather, String>>),
}

/// Time left until `at` (zero if past).
fn until(at: Instant) -> Duration {
    at.saturating_duration_since(Instant::now())
}

struct Key {
    context: Value,
    settings: Value,
    choice: Choice,
    /// Which card is shown, and since when.
    pos: usize,
    reset: Instant,
    /// Since when it is held down, until that becomes a hold.
    pressed: Option<Instant>,
    /// The picture sent last.
    last: String,
}
impl Key {
    /// What holding the key opens, or nothing if it is switched off or no place
    /// has been chosen.
    fn page(&self) -> Option<String> {
        match (self.settings["hold"] == "none", &self.choice) {
            (true, _) | (_, Choice::Nothing | Choice::Looking(_)) => None,
            (_, Choice::Target(t)) => Some(t.source.page(false)),
            // No official source: the forecast is the next best.
            (_, Choice::NoSource(_)) => home::forecast_page(&self.settings["area"]),
        }
    }
    fn turn_page(&mut self) {
        self.last.clear();
        self.pos += 1;
        self.reset = Instant::now();
    }
    fn new(context: Value, settings: Value) -> Key {
        Key { choice: choice(&settings), context, settings, pos: 0, reset: Instant::now(), pressed: None, last: String::new() }
    }
    /// Take the remembered place if the key has none, so that it isn't asked again.
    fn take_place(&mut self, home: &Arc<Home>, deck: &Deck) {
        if matches!(self.choice, Choice::Looking(_)) && home.complete(&mut self.settings["area"]) {
            self.choice = choice(&self.settings);
            deck.set_settings(&self.context, &self.settings);
        }
        if self.choice != Choice::Nothing || !home.known() {
            return;
        }
        let Some(place) = home.place() else { return };
        self.settings["area"] = place;
        self.choice = choice(&self.settings);
        deck.set_settings(&self.context, &self.settings);
    }
}

/// How far ahead the key looks, in hours.
pub fn hours(s: &Value) -> i64 {
    s["hours"].as_str().and_then(|h| h.parse().ok()).unwrap_or(24).clamp(0, 120)
}

/// Answers a settings page that asks which warnings its key shows now.
fn tell(deck: &Deck, feeds: &Arc<Feeds>, context: &Value, action: &'static str, s: &Value, choice: &Choice) {
    let (deck, context) = (deck.clone(), context.clone());
    let send = move |answer: Value| deck.send_to_pi(&context, action, serde_json::json!({"warnings": answer}));
    match choice {
        Choice::Target(t) => feeds.tell(t, hours(s), minimum(s), send),
        Choice::Nothing => send(serde_json::json!({"state": "no place"})),
        Choice::Looking(_) => send(serde_json::json!({"state": "loading"})),
        Choice::NoSource(_) => send(serde_json::json!({"state": "no source"})),
    }
}
/// The same for a weather key, which has its place at another level.
pub fn tell_weather(deck: &Deck, feeds: &Arc<Feeds>, context: &Value, action: &'static str, s: &Value) {
    let place = if home::coords(s).is_some() { s.clone() } else { Value::Null };
    tell(deck, feeds, context, action, s, &choice(&serde_json::json!({"area": place})));
}

/// `tx` is the sending end of `rx`, for the downloads this starts.
pub fn run(deck: Deck, tx: mpsc::Sender<Msg>, rx: mpsc::Receiver<Msg>, feeds: Arc<Feeds>, home: Arc<Home>, radars: Arc<Radars>) {
    let mut keys: HashMap<String, Key> = HashMap::new();
    let mut forecasts: HashMap<api::Query, Forecast> = HashMap::new();
    let mut fetching = HashSet::new();
    let mut repaint = Instant::now() + Duration::from_secs(6);
    let mut wait = Duration::ZERO;
    loop {
        match rx.recv_timeout(wait) {
            Ok(Msg::City(q, r)) => {
                fetching.remove(&q);
                if forecasts.get(&q).map(|f| f.failed) != Some(r.is_err()) {
                    eprintln!("Open-Meteo fetch: {}", if r.is_ok() { "ok" } else { "failed" });
                }
                repaint = Instant::now() + Duration::from_secs(5);
                let f = Forecast::new(*r, forecasts.remove(&q), Timestamp::now().as_second());
                forecasts.insert(q, f);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(Msg::Deck(ev)) => {
                let id = ev.context().to_string();
                match ev.event() {
                    "willAppear" | "didReceiveSettings" => {
                        repaint = Instant::now() + Duration::from_secs(6);
                        let mut key = Key::new(ev.context(), ev.settings());
                        // A place chosen in the settings is also for keys to come.
                        if ev.event() == "didReceiveSettings"
                            && keys.get(&id).is_some_and(|k| home::coords(&k.settings["area"]) != home::coords(&key.settings["area"]))
                            && let Some(place) = home::place_of(&key.settings["area"])
                        {
                            home.remember(place);
                        }
                        key.take_place(&home, &deck);
                        keys.insert(id, key);
                    }
                    "areasChanged" => {
                        for k in keys.values_mut() {
                            k.choice = choice(&k.settings);
                        }
                    }
                    "didReceiveGlobalSettings" | "homeChanged" | "placeFound" => {
                        if ev.event() == "didReceiveGlobalSettings" {
                            home.learn(&ev.settings());
                        }
                        for k in keys.values_mut() {
                            k.take_place(&home, &deck);
                        }
                    }
                    "feedsChanged" => repaint = Instant::now() + Duration::from_secs(5),
                    "sendToPlugin" if ev["payload"]["warnings"] == true => {
                        if let Some(k) = keys.get(&id) {
                            tell(&deck, &feeds, &k.context, ACTION, &k.settings, &k.choice);
                        }
                    }
                    "sendToPlugin" => api::search_for_pi(&deck, &ev, ACTION),
                    "willDisappear" => {
                        keys.remove(&id);
                    }
                    "keyDown" => {
                        if let Some(k) = keys.get_mut(&id) {
                            if k.page().is_some() {
                                k.pressed = Some(Instant::now());
                            } else {
                                k.turn_page();
                            }
                        }
                    }
                    "keyUp" => {
                        // Not a hold, or `pressed` would be gone.
                        if let Some(k) = keys.get_mut(&id)
                            && k.pressed.take().is_some()
                        {
                            k.turn_page();
                        }
                    }
                    "systemDidWakeUp" => {
                        // Those too old to show start over as "Loading".
                        let now = Timestamp::now().as_second();
                        forecasts.retain(|_, f| {
                            f.slept = true;
                            f.fails = 0;
                            f.next = Instant::now();
                            f.weather(now).is_some()
                        });
                    }
                    _ => {}
                }
            }
        }
        let wanted: HashSet<_> =
            keys.values().filter(|k| k.settings["model"] == true).filter_map(|k| forecast_query(&k.settings)).collect();
        // Kept for a while without a key too: its page may come back into view.
        let now = Timestamp::now().as_second();
        forecasts.retain(|q, f| wanted.contains(q) || f.weather(now).is_some());
        for q in wanted.iter().cloned() {
            if forecasts.get(&q).is_none_or(|f| Instant::now() >= f.next) && fetching.insert(q.clone()) {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let r = std::panic::catch_unwind(|| api::fetch_shared(&q, Duration::from_secs(600)))
                        .unwrap_or_else(|_| Err("forecast worker failed".into()));
                    let _ = tx.send(Msg::City(q, Box::new(r)));
                });
            }
        }
        if keys.is_empty() {
            wait = Duration::from_secs(60);
            continue;
        }
        // Sleep until the next timer: a key's rotation or its return to the
        // first page, the once-a-minute repaint, or the next download. Results
        // and key presses wake it earlier.
        let retry = Instant::now() >= repaint;
        if retry {
            repaint = Instant::now() + Duration::from_secs(60);
        }
        let mut next = repaint;
        for k in keys.values_mut() {
            // Tries again if looking up its country has failed.
            if matches!(k.choice, Choice::Looking(_)) {
                k.take_place(&home, &deck);
            }
            if let Some(since) = k.pressed {
                if since.elapsed() < HOLD {
                    next = next.min(since + HOLD);
                } else {
                    k.pressed = None;
                    if let Some(page) = k.page() {
                        deck.open_url(&page);
                        deck.show_ok(&k.context);
                    }
                }
            }
            let (svg, asked) = draw(k, &feeds, &forecasts, &radars, now);
            next = asked.map_or(next, |t| next.min(t));
            next = rotation_due(&k.settings, k.pos, k.reset).map_or(next, |t| next.min(t));
            // The once-a-minute resend repairs a key OpenDeck missed.
            if retry || k.last != svg {
                deck.set_image(&k.context, &svg_data_uri(&svg));
                k.last = svg;
            }
        }
        for (q, f) in &forecasts {
            if wanted.contains(q) && !fetching.contains(q) {
                next = next.min(f.next);
            }
        }
        wait = until(next).max(Duration::from_millis(5));
    }
}

/// The key's picture, and when its warnings have to be asked for again.
fn draw(
    k: &mut Key,
    feeds: &Arc<Feeds>,
    forecasts: &HashMap<api::Query, Forecast>,
    radars: &Arc<Radars>,
    now: i64,
) -> (String, Option<Instant>) {
    let Key { settings: s, choice, pos, reset, .. } = k;
    let s = &*s;
    let (target, status) = match choice {
        Choice::Nothing => return (face("Warnings", "Choose place", "in settings", "#a5c1de", s), None),
        Choice::Looking(place) => return (face("Warnings", "Loading", place, "#a5c1de", s), None),
        // Only the label of this one is used.
        Choice::NoSource(place) => (Target::finland(place), None),
        Choice::Target(t) => (t.clone(), Some(feeds.get(&t.source))),
    };
    let covered = status.is_some();
    let source = if covered { target.source.name() } else { "Official" };
    let (data, failed, asked) = status.map_or((None, false, None), |s| (s.feed, s.stale, s.next));
    let (horizon, lowest) = (hours(s), minimum(s));
    let (list, filtered) = data.as_ref().map(|d| d.select(&target, now, horizon, lowest)).unwrap_or_default();
    let list = feeds::joined(&list, &target);
    let list: Vec<_> = list.iter().collect();
    // Some warnings may be missing from an otherwise good download.
    let partial = !failed && data.as_ref().is_some_and(|d| d.incomplete(&target, now, horizon, lowest));
    // Which ones are for this place can't be told before the areas have come.
    let waiting = partial && target.waiting();
    let partial = partial && !waiting;
    let extra = s["model"] == true;
    let city = forecast_query(s);
    let model = city.as_ref().and_then(|q| forecasts.get(q));
    let name = linked(s).map(|p| p.0).unwrap_or_else(|| s["forecastCity"]["name"].as_str().unwrap_or("").into());
    let risks = match (extra, &city, model.and_then(|f| f.weather(now))) {
        (true, Some(q), Some(w)) => {
            // The radar is asked only when it could make a difference.
            let at = q.lat.parse().ok().zip(q.lon.parse().ok()).filter(|_| w.falls_soon());
            let radar = at.and_then(|(lat, lon)| radars.get(lat, lon));
            Rules::new(s).find(w, q, radar.as_ref(), api::WET_RATE)
        }
        _ => vec![],
    };
    let forecast = match extra {
        true if city.is_none() => "Choose city",
        true => model.map_or("Loading", |f| f.state(now)),
        false => "Off",
    };
    // Only then can the two mean the same thing.
    let same_place = linked(s).is_some();
    let layout = s["layout"].as_str().unwrap_or("priority");
    let official = if !covered {
        "No source"
    } else if failed {
        if data.is_some() { "Stale" } else { "Offline" }
    } else if data.is_none() || waiting {
        "Loading"
    } else if partial {
        "Incomplete"
    } else if filtered {
        "Only milder"
    } else {
        "No alerts"
    };
    let label = cut(&target.label, if layout == "priority" { 17 } else { 12 });
    let panels = matches!(layout, "sides" | "priority")
        .then(|| panels::Panels::new(source, &label, &list, &risks, &name, forecast, official, same_place, now, s));
    // The rest is for one card at a time.
    let agrees = |a: &Alert| same_place && risks.iter().any(|r| r.agrees(a, now));
    let both: Vec<bool> = list.iter().map(|a| agrees(a)).collect();
    let risks: Vec<_> = risks.iter().filter(|r| !same_place || !list.iter().any(|a| r.agrees(a, now))).collect();
    let count = panels.as_ref().map_or(list.len() + risks.len(), |p| p.count());
    if rotation_due(s, *pos, *reset).is_some_and(|t| t <= Instant::now()) {
        *pos = if seconds(s, "rotation", 0) > 0 { *pos + 1 } else { 0 };
        *reset = Instant::now();
    }
    *pos %= count.max(1);
    let svg = if let Some(p) = panels {
        p.draw(*pos, s)
    } else if let Some(a) = list.get(*pos) {
        let future = a.start > now;
        let title = if failed {
            format!("{source} STALE")
        } else if both[*pos] {
            format!("!! {} {}/{count}", if future { "SOON" } else { "NOW" }, *pos + 1)
        } else {
            format!(
                "{} {} {}/{count}",
                if partial { source } else { "" },
                if partial {
                    "PART"
                } else if future {
                    "SOON"
                } else {
                    "NOW"
                },
                *pos + 1
            )
        };
        face(title.trim(), &a.event, &when(a.start, a.end, now, "%a %H:%M"), COLORS[a.level], s)
    } else if let Some(r) = risks.get(*pos - list.len()) {
        let below = if !covered {
            "No official source".into()
        } else if failed {
            format!("{source} offline")
        } else if partial {
            format!("{source} incomplete")
        } else {
            let place = name.chars().take(10).collect::<String>();
            r.start.filter(|t| *t > now).map_or(place.clone(), |t| format!("{place} {}", clock(t, "%H:%M")))
        };
        face(if forecast == "Stale" { "Forecast stale" } else { "Risk" }, r.name, &below, "#fdb67b", s)
    } else if !covered {
        face("Warnings", "No source", &label, "#ffb65c", s)
    } else if failed {
        face(source, "Unavailable", "Retrying", "#ffb65c", s)
    } else if data.is_none() || waiting {
        face(source, "Loading", &label, "#a5c1de", s)
    } else if partial {
        face(source, "Incomplete", &format!("Check {source}"), "#ffb65c", s)
    } else {
        let clear = format!("{source} {}", if filtered { "· only milder" } else { "clear" });
        match forecast {
            "Loading" => face(&clear, "Forecast", "Loading…", "#a5c1de", s),
            "Offline" => face(&clear, "Forecast", "Unavailable", "#fdb67b", s),
            "Stale" | "Choose city" => face(&clear, "Forecast", forecast, "#fdb67b", s),
            _ => {
                let none = ["No warnings", "No warnings", "No orange/red", "No red alerts"][lowest];
                let ahead = if horizon == 0 { "now".into() } else { format!("{horizon} h") };
                face(if filtered { &clear } else { source }, none, &format!("{label} · {ahead}"), COLORS[0], s)
            }
        }
    };
    (svg, asked)
}

fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.into();
    }
    text.chars().take(most - 1).chain(['…']).collect()
}

fn clock(at: i64, format: &str) -> String {
    Timestamp::from_second(at).map(|t| t.to_zoned_datetime(TimeZone::system()).strftime(format).to_string()).unwrap_or_default()
}

/// "From Tue 14:00" or "To 18:00", in this computer's time.
pub fn when(start: i64, end: i64, now: i64, format: &str) -> String {
    when_in(start, end, now, format, None, false)
}
/// The same in a time zone (seconds from UTC, or this computer's), and in Finnish.
pub fn when_in(start: i64, end: i64, now: i64, format: &str, zone: Option<i64>, fi: bool) -> String {
    let local = |at: i64| {
        let t = Timestamp::from_second(at.saturating_add(zone.unwrap_or(0))).ok()?;
        Some(t.to_zoned_datetime(if zone.is_some() { TimeZone::UTC } else { TimeZone::system() }).datetime())
    };
    let future = start > now;
    let Some(t) = local(if future { start } else { end }) else {
        return if fi { "Toistaiseksi" } else { "Until further notice" }.into();
    };
    // Today needs no weekday.
    let today = local(now).is_some_and(|n| n.date() == t.date());
    let format = if today { format.trim_start_matches("%a ") } else { format };
    if fi {
        let day = crate::weekday_name(&t.strftime("%Y-%m-%d").to_string(), true);
        return format!("{} {}", t.strftime(&format.replace("%a", day)), if future { "alkaen" } else { "asti" });
    }
    format!("{} {}", if future { "From" } else { "To" }, t.strftime(format))
}

fn seconds(s: &Value, k: &str, normal: u64) -> u64 {
    s[k].as_str().and_then(|v| v.parse().ok()).unwrap_or(normal)
}

/// When a key's page changes on its own: every `rotation` seconds, or when that
/// is off, back to the first page `back` seconds after the last press.
fn rotation_due(s: &Value, pos: usize, reset: Instant) -> Option<Instant> {
    let secs = match (seconds(s, "rotation", 0), pos) {
        (0, 0) => 0,
        (0, _) => seconds(s, "back", 30),
        (cycle, _) => cycle,
    };
    (secs > 0).then(|| reset + Duration::from_secs(secs))
}

#[test]
fn rotation_timers() {
    let t = Instant::now();
    let rot = serde_json::json!({"rotation": "10"});
    assert_eq!(rotation_due(&rot, 0, t), Some(t + Duration::from_secs(10)));
    let still = serde_json::json!({"rotation": "0"});
    assert_eq!(rotation_due(&still, 0, t), None);
    assert_eq!(rotation_due(&still, 2, t), Some(t + Duration::from_secs(30)));
    assert_eq!(rotation_due(&serde_json::json!({"back": "60"}), 2, t), Some(t + Duration::from_secs(60)));
    assert_eq!(rotation_due(&serde_json::json!({"back": "0"}), 2, t), None);
}
#[test]
fn location_modes() {
    use serde_json::json;
    for i in 1..=19 {
        assert!(linked(&json!({"region": format!("FI-{i:02}")})).is_some());
    }
    let mut s = json!({"region":"FI-11","forecastCity":{"lat":60.1,"lon":22.0},"severity":"orange"});
    assert_eq!(forecast_query(&s).unwrap().lat, "61.498");
    assert_eq!(minimum(&s), 2);
    s["region"] = json!("all");
    assert_eq!(forecast_query(&s).unwrap().lat, "60.1");
    // A place goes before a region, and the forecast follows it.
    s["area"] = json!({"place": "New York", "country": "US", "lat": 40.714, "lon": -74.0});
    assert_eq!(forecast_query(&s).unwrap().lat, "40.714");
    assert!(matches!(choice(&s), Choice::Target(t) if t.source.name() == "NWS"));
    s["area"]["country"] = json!("BR");
    assert_eq!(choice(&s), Choice::NoSource("New York".into()));
    // Kept from before places had a country: it is looked up first.
    assert_eq!(choice(&json!({"area": {"lat": 60.16952, "lon": 24.93545, "place": "Helsinki"}})), Choice::Looking("Helsinki".into()));
    assert_eq!(
        choice(&json!({"area": {"lat": 60.16952, "lon": 24.93545, "place": "Helsinki", "country": "FI", "region": "FI-18"}})),
        Choice::Target(Target::at("FI", 60.16952, 24.93545, Some("FI-18"), "Helsinki").unwrap())
    );
    assert_eq!(choice(&json!({"region": "FI-18"})), Choice::Target(Target::finland("FI-18")));
    assert_eq!(choice(&json!({})), Choice::Nothing);
}

#[test]
fn a_new_key_takes_the_remembered_place() {
    use serde_json::json;
    let (deck, sent) = Deck::unconnected();
    let home = Home::new(deck.clone(), Arc::new(|_| {}));
    let mut key = Key::new(json!("k"), json!({"hours": "6"}));
    key.take_place(&home, &deck); // OpenDeck hasn't answered yet
    assert_eq!(key.choice, Choice::Nothing);
    home.learn(&json!({"lat": 60.16952, "lon": 24.93545, "place": "Helsinki", "country": "FI", "region": "FI-18"}));
    key.take_place(&home, &deck);
    assert!(matches!(&key.choice, Choice::Target(t) if t.label == "Helsinki" && t.source.name() == "FMI"));
    assert!(sent.try_iter().any(|m| m.contains("setSettings") && m.contains("Helsinki") && m.contains("hours")));
    // One with a region keeps it.
    let mut key = Key::new(json!("k"), json!({"region": "FI-10"}));
    key.take_place(&home, &deck);
    assert_eq!(key.choice, Choice::Target(Target::finland("FI-10")));
}

#[test]
fn holding_opens_the_official_page() {
    use serde_json::json;
    let page = |s: Value| Key::new(json!("k"), s).page();
    let place = |country: &str, hold: &str| json!({"hold": hold, "area": {"place": "X", "country": country, "lat": 51.5074, "lon": -0.1}});
    assert_eq!(page(json!({"region": "FI-18"})).unwrap(), "https://en.ilmatieteenlaitos.fi/warnings");
    assert_eq!(page(place("GB", "")).unwrap(), "https://meteoalarm.org/en/live/region/UK");
    assert_eq!(page(place("US", "open")).unwrap(), "https://forecast.weather.gov/MapClick.php?lat=51.51&lon=-0.1");
    // No official source: the forecast.
    assert_eq!(page(place("BR", "open")).unwrap(), "https://www.yr.no/en/forecast/daily-table/51.51,-0.1");
    assert_eq!(page(place("US", "none")), None);
    assert_eq!(page(json!({})), None);
}

#[test]
fn until_further_notice() {
    let (now, day) = (1797350700, 86400);
    assert_eq!(when(now, now + 60, now + 30, "%a %H:%M").len(), "To 16:05".len());
    assert_eq!(when(now + 2 * day, now + 3 * day, now, "%a %H:%M").len(), "From Thu 16:05".len());
    assert_eq!(when(0, i64::MAX / 2, 10, "%H:%M"), "Until further notice");
}
