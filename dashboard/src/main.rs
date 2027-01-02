mod alerts;
mod github;
use deck_sdk::{EventExt, svg_data_uri, xml_escape};
use jiff::Timestamp;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    process::Command,
    sync::{OnceLock, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};
#[derive(Default)]
struct Key {
    ctx: Value,
    s: Value,
    events: [Vec<i64>; alerts::MSG],
    /// Alerts cleared on the key while the app still shows them as unread.
    cleared: [bool; alerts::MSG],
    /// When the app's tray icon was first seen, or `None` without one.
    since: [Option<i64>; alerts::MSG],
    /// The app's icon has shown something unread since the latest notification.
    badged: [bool; alerts::MSG],
    last_alert: i64,
    down: Option<Instant>,
    last: String,
}
impl Key {
    /// Ready to come back later, with its alerts. Nothing listens for it meanwhile,
    /// so when it returns the tray icons are looked at afresh.
    fn put_away(self) -> Key {
        Key { events: self.events, cleared: self.cleared, badged: self.badged, last_alert: self.last_alert, ..Default::default() }
    }
}
#[derive(Default)]
struct Data {
    updates: Option<usize>,
    stale: bool,
    /// The last update check from the key failed.
    failed: bool,
    /// Message apps that aren't running, and when each was first seen missing.
    off: [bool; alerts::MSG],
    missing: [Option<i64>; alerts::MSG],
    /// Sources whose app isn't installed: the key leaves them out.
    absent: [bool; 4],
    /// Waiting GitHub updates, and the ones hidden on the key.
    github: Vec<github::Update>,
    hidden: Vec<String>,
    /// [`Key::cleared`] of each key, by context, as saved.
    cleared: HashMap<String, Vec<String>>,
}
/// What was hidden and cleared on the keys, so that it stays so after a restart.
fn state_file() -> std::path::PathBuf {
    deck_sdk::state_home().join("deckplugins/alerts.json")
}
fn save(d: &Data) {
    if cfg!(test) {
        return; // the tests press keys too, and this is the user's own file
    }
    let f = state_file();
    let tmp = f.with_extension("tmp");
    if let Some(dir) = f.parent() {
        let _ = deck_sdk::private_dir(dir);
    }
    if fs::write(&tmp, serde_json::json!({"hidden": d.hidden, "cleared": d.cleared}).to_string()).is_ok() {
        let _ = fs::rename(tmp, f);
    }
}
/// The saved state. An older version saved only the list of hidden updates.
fn restore(saved: &Value) -> Data {
    let list = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    Data {
        hidden: list(if saved.is_array() { saved } else { &saved["hidden"] }),
        cleared: saved["cleared"].as_object().map(|o| o.iter().map(|(id, v)| (id.clone(), list(v))).collect()).unwrap_or_default(),
        ..Default::default()
    }
}
/// Note which alerts are cleared on a key. Returns whether that is news.
fn note_cleared(d: &mut Data, id: &str, k: &Key) -> bool {
    let list: Vec<String> = (0..alerts::MSG).filter(|&i| k.cleared[i]).map(|i| alerts::IDS[i].to_string()).collect();
    if d.cleared.get(id).map_or(list.is_empty(), |old| *old == list) {
        return false;
    }
    if list.is_empty() {
        d.cleared.remove(id)
    } else {
        d.cleared.insert(id.into(), list)
    };
    true
}
/// A key that has come (back) to the deck, with what was cleared on it.
fn new_key(d: &Data, id: &str) -> Key {
    let saved = d.cleared.get(id);
    Key { cleared: std::array::from_fn(|i| saved.is_some_and(|c| c.iter().any(|x| x == alerts::IDS[i]))), ..Default::default() }
}
fn opt<'a>(s: &'a Value, k: &str, d: &'a str) -> &'a str {
    s[k].as_str().unwrap_or(d)
}
fn on(s: &Value, k: &str) -> bool {
    s[k] != false
}
/// Everything that can change a key, in one queue, so the loop sleeps until
/// something happens instead of checking on a timer.
enum Msg {
    Deck(Value),
    Notice(usize),
    /// A background thread changed shared state (update check, mail dot, listener health).
    Wake,
    Closed,
}
static WAKE: OnceLock<mpsc::Sender<Msg>> = OnceLock::new();
/// Ask the main loop to redraw now (from any thread).
pub fn wake() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.send(Msg::Wake);
    }
}
/// Seconds until the next redraw is needed. A flashing or counting face
/// changes every second; otherwise only the data refresh (every 10 s) is due.
fn sleep_secs(keys: &HashMap<String, Key>, data: &Data, t: i64, next: i64) -> u64 {
    let per_second = keys.values().any(|k| alerts::flashing(k, data, t));
    if per_second { 1 } else { (next - t).clamp(1, 10) as u64 }
}
fn on_false(s: &Value, k: &str) -> bool {
    s[k] == true
}
fn setting(s: &Value, k: &str, d: i64) -> i64 {
    s[k].as_i64().or_else(|| s[k].as_str()?.parse().ok()).unwrap_or(d).clamp(0, 10000000000)
}
fn txt(x: i32, y: i32, size: i32, color: &str, t: &str) -> String {
    format!(r#"<text x="{x}" y="{y}" font-size="{size}" fill="{color}">{}</text>"#, xml_escape(t))
}
fn wrap(body: &str) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144"><rect width="144" height="144" rx="12" fill="#101825"/><g text-anchor="middle" font-family="Noto Sans" font-weight="700">{body}</g></svg>"##
    )
}
fn fit(y: i32, max: i32, c: &str, t: &str) -> String {
    let v = if t.chars().count() > 19 { t.chars().take(17).collect::<String>() + "…" } else { t.into() };
    txt(72, y, (201 / v.chars().count().max(1) as i32).clamp(10, max), c, &v)
}
/// `crowded`: something is in the top right corner, so a long title moves aside.
fn card(title: &str, big: &str, detail: &str, color: &str, crowded: bool) -> String {
    let mut b = format!(
        r#"<rect x="3" y="4" width="138" height="136" rx="12" fill="{color}" opacity="0.10"/><rect x="50" y="7" width="44" height="4" rx="2" fill="{color}"/>"#,
    );
    b += &if crowded && title.len() > 8 { txt(56, 33, 16, color, title) } else { fit(33, 17, color, title) };
    b += &fit(86, 37, "#ffffff", big);
    b += &fit(122, 16, color, detail);
    wrap(&b)
}
fn updates(d: &mut Data, t: i64) {
    let base = deck_sdk::state_home().join("arch-update");
    d.updates = fs::read_to_string(base.join("last_updates_check")).ok().map(|s| s.lines().filter(|l| !l.trim().is_empty()).count());
    let checked = fs::read_to_string(base.join("last_updates_check_time")).ok().and_then(|s| s.lines().next()?.parse::<i64>().ok());
    d.stale = checked.is_none_or(|ts| t - ts > 7200);
    d.failed = alerts::check_failed(alerts::failed_at(), checked);
}
fn main() {
    deck_sdk::leave_plugin_dir();
    let (deck, rx) = match deck_sdk::connect(&deck_sdk::Args::parse()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("failed to connect to OpenDeck: {e}");
            std::process::exit(1);
        }
    };
    let (mtx, mrx) = mpsc::channel::<Msg>();
    let _ = WAKE.set(mtx.clone());
    {
        let m = mtx.clone();
        std::thread::spawn(move || {
            for e in rx {
                if m.send(Msg::Deck(e)).is_err() {
                    return;
                }
            }
            let _ = m.send(Msg::Closed);
        });
    }
    let (tx, notices) = mpsc::channel();
    let (look, looks) = mpsc::channel();
    {
        let look = look.clone();
        std::thread::spawn(move || alerts::monitor(tx, look));
    }
    {
        let m = mtx.clone();
        std::thread::spawn(move || {
            for n in notices {
                if m.send(Msg::Notice(n)).is_err() {
                    return;
                }
            }
        });
    }
    std::thread::spawn(move || alerts::watch_dots(looks));
    github::start();
    let mut keys: HashMap<String, Key> = HashMap::new();
    // Keys of a profile that isn't on the deck now, with what they had counted.
    let mut away: HashMap<String, Key> = HashMap::new();
    let mut data = restore(&fs::read(state_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
    let mut next = 0;
    let mut fresh: Vec<usize> = Vec::new();
    // Wake just after the next whole second, so second-by-second faces tick evenly.
    let mut wait = Duration::ZERO;
    loop {
        let msg = mrx.recv_timeout(wait);
        let t = Timestamp::now().as_second();
        match msg {
            Ok(Msg::Notice(i)) => fresh.push(i),
            Ok(Msg::Wake) => {}
            Ok(Msg::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(Msg::Deck(e)) => {
                let id = e.context().to_string();
                match e.event() {
                    "willAppear" | "didReceiveSettings" => {
                        let k = keys.entry(id.clone()).or_insert_with(|| away.remove(&id).unwrap_or_else(|| new_key(&data, &id)));
                        k.ctx = e.context();
                        k.s = alerts::shared_colours(e.settings());
                        k.last.clear();
                        next = 0;
                        for (i, key) in alerts::IDS[..alerts::MSG].iter().enumerate() {
                            if !on(&k.s, key) {
                                k.events[i].clear()
                            }
                        }
                    }
                    "willDisappear" => {
                        if let Some(k) = keys.remove(&id) {
                            away.insert(id, k.put_away());
                        }
                    }
                    "keyDown" => {
                        if let Some(k) = keys.get_mut(&id) {
                            k.down = Some(Instant::now())
                        }
                    }
                    "keyUp" => {
                        if let Some(k) = keys.get_mut(&id) {
                            let Some(start) = k.down.take() else { continue };
                            let held = start.elapsed() >= Duration::from_millis(650);
                            alerts::press(k, &mut data, held);
                        }
                    }
                    "systemDidWakeUp" => {
                        next = 0;
                        for k in keys.values_mut() {
                            k.down = None;
                            k.last.clear();
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut mask = 0;
        for k in keys.values() {
            for (i, id) in alerts::IDS[..alerts::MSG].iter().enumerate() {
                mask |= u8::from(on(&k.s, id)) << i;
            }
        }
        alerts::ENABLE.store(mask, Ordering::Relaxed);
        github::enable(keys.values().any(|k| on(&k.s, "github")));
        data.github = github::waiting();
        for i in fresh.drain(..) {
            for k in keys.values_mut().filter(|k| on(&k.s, alerts::IDS[i])) {
                k.events[i].push(t);
                k.badged[i] = false;
                alerts::note_alert(k, i, t);
            }
        }
        // The apps' tray icons know best what is unread.
        for i in alerts::TRAY {
            let dot = alerts::DOT[i].load(Ordering::Relaxed);
            keys.values_mut().for_each(|k| alerts::follow_icon(k, i, dot, t));
            let holding = keys.values().any(|k| !k.events[i].is_empty());
            alerts::WANT_DOT[i].store(holding, Ordering::Relaxed);
        }
        if keys.iter().fold(false, |news, (id, k)| note_cleared(&mut data, id, k) || news) {
            save(&data);
        }
        if keys.is_empty() {
            wait = Duration::from_secs(10);
            continue;
        }
        if alerts::CHECK_DONE.swap(false, Ordering::Relaxed) {
            next = 0; // reread the update count now
            github::look_again();
        }
        if t >= next || next - t > 15 {
            github::look_if_saved();
            let old = data.updates;
            updates(&mut data, t);
            let up = alerts::running();
            data.absent = alerts::absent(up, alerts::installed);
            if mask != 0 {
                // MailCraft started or quit: its tray icon came or went with it.
                if up[alerts::MAIL] != data.missing[alerts::MAIL].is_none() {
                    let _ = look.send(Duration::ZERO);
                }
                alerts::note_running(&mut data, up, t);
            }
            if data.updates > old && old.is_some() {
                for k in keys.values_mut().filter(|k| on(&k.s, "updates")) {
                    k.last_alert = t;
                }
            }
            next = t + 10;
        }
        for k in keys.values_mut() {
            let ttl = setting(&k.s, "expire", 0);
            if ttl > 0 {
                for i in 0..alerts::MSG {
                    if k.events[i].last().is_some_and(|v| t - v >= ttl * 60) {
                        alerts::clear(k, i);
                    }
                    k.events[i].retain(|v| t - v < ttl * 60);
                }
            }
            let svg = alerts::draw(k, &data, t);
            let svg = deck_sdk::style(svg, &k.s);
            if k.last != svg {
                deck.set_image(&k.ctx, &svg_data_uri(&svg));
                k.last = svg;
            }
        }
        wait = match sleep_secs(&keys, &data, t, next) {
            1 => Duration::from_millis(1005 - Timestamp::now().subsec_millisecond().min(999) as u64),
            n => Duration::from_secs(n),
        };
    }
}
#[test]
fn sleeps_until_needed() {
    let d = Data { updates: Some(0), ..Default::default() };
    let mut keys = HashMap::new();
    keys.insert("a".to_string(), Key { s: serde_json::json!({"pulse": true, "flashFor": "30"}), ..Default::default() });
    // Quiet: only the 10-second data refresh is due.
    assert_eq!(sleep_secs(&keys, &d, 100, 110), 10);
    assert_eq!(sleep_secs(&keys, &d, 100, 103), 3);
    // A fresh alert flashes: redraw every second until flashFor has passed.
    let k = keys.get_mut("a").unwrap();
    k.events[0] = vec![100];
    k.last_alert = 100;
    assert_eq!(sleep_secs(&keys, &d, 105, 110), 1);
    assert_eq!(sleep_secs(&keys, &d, 131, 140), 9);
}
#[test]
fn alert_clear() {
    let mut k = Key { events: [vec![1, 2], vec![3], vec![]], ..Default::default() };
    let mut d = Data { updates: Some(4), ..Default::default() };
    assert_eq!(alerts::latest(&k, &d), Some(1));
    alerts::press(&mut k, &mut d, true);
    assert_eq!(alerts::counts(&k, &d), [0, 0, 0, 4]);
}
#[test]
fn follows_the_tray_icon() {
    let mut k = Key::default();
    // Unread, but its notification was missed: one alert, not one per check.
    alerts::follow_icon(&mut k, alerts::WA, 2, 100);
    alerts::follow_icon(&mut k, alerts::WA, 2, 104);
    assert_eq!(k.events[alerts::WA], [100]);
    // Cleared on the key: stays away while still unread...
    alerts::clear(&mut k, alerts::WA);
    alerts::follow_icon(&mut k, alerts::WA, 2, 108);
    alerts::follow_icon(&mut k, alerts::WA, 0, 112);
    alerts::follow_icon(&mut k, alerts::WA, 2, 116);
    assert!(k.events[alerts::WA].is_empty());
    // ...also when the app has just started and hasn't connected yet...
    alerts::follow_icon(&mut k, alerts::WA, 1, 120);
    alerts::follow_icon(&mut k, alerts::WA, 2, 124);
    assert!(k.events[alerts::WA].is_empty());
    // ...and works again once the messages have been read.
    alerts::follow_icon(&mut k, alerts::WA, 1, 116 + alerts::SETTLED);
    alerts::follow_icon(&mut k, alerts::WA, 2, 324);
    assert_eq!(k.events[alerts::WA], [324]);
    // Read: ends after the grace period.
    alerts::follow_icon(&mut k, alerts::WA, 1, 330);
    assert_eq!(k.events[alerts::WA], [324]);
    alerts::follow_icon(&mut k, alerts::WA, 1, 340);
    assert!(k.events[alerts::WA].is_empty());
    // A source that is switched off stays quiet.
    k.s = serde_json::json!({"wa": false});
    alerts::follow_icon(&mut k, alerts::WA, 2, 350);
    assert!(k.events[alerts::WA].is_empty());
}
#[test]
fn cleared_alerts_stay_away_after_a_restart() {
    let mut d = restore(&serde_json::json!(["PCSX2 2.8"])); // the older file
    assert_eq!(d.hidden, ["PCSX2 2.8"]);
    let mut k = new_key(&d, "a");
    alerts::follow_icon(&mut k, alerts::TG, 2, 100);
    assert!(!note_cleared(&mut d, "a", &k));
    alerts::clear(&mut k, alerts::TG);
    assert!(note_cleared(&mut d, "a", &k) && !note_cleared(&mut d, "a", &k));
    let mut d = restore(&serde_json::json!({"hidden": d.hidden, "cleared": d.cleared}));
    assert_eq!(d.hidden, ["PCSX2 2.8"]);
    // Only that source, and only on that key.
    assert_eq!(new_key(&d, "b").cleared, [false; 3]);
    let mut k = new_key(&d, "a");
    alerts::follow_icon(&mut k, alerts::TG, 2, 200);
    alerts::follow_icon(&mut k, alerts::WA, 2, 200);
    assert!(k.events[alerts::TG].is_empty() && k.events[alerts::WA] == [200]);
    // Read: forgotten in the file too.
    alerts::follow_icon(&mut k, alerts::TG, 1, 200 + alerts::SETTLED);
    assert!(note_cleared(&mut d, "a", &k) && d.cleared.is_empty());
}
#[test]
fn waits_for_a_late_badge() {
    let mut k = Key { events: [vec![100], vec![], vec![100]], ..Default::default() };
    // Notified, but the icons show nothing yet: ZapFast's may still come.
    for i in [alerts::WA, alerts::MAIL] {
        alerts::follow_icon(&mut k, i, 1, 120);
    }
    assert_eq!(k.events, [vec![100], vec![], vec![]]);
    // The badge comes, and goes when the message is read.
    alerts::follow_icon(&mut k, alerts::WA, 2, 132);
    alerts::follow_icon(&mut k, alerts::WA, 1, 136);
    assert!(k.events[alerts::WA].is_empty());
    // It never comes (read elsewhere at once): the alert still ends.
    k.events[alerts::WA].push(300);
    k.badged[alerts::WA] = false;
    alerts::follow_icon(&mut k, alerts::WA, 1, 360);
    assert_eq!(k.events[alerts::WA], [300]);
    alerts::follow_icon(&mut k, alerts::WA, 1, 361);
    assert!(k.events[alerts::WA].is_empty());
}
#[test]
fn counts_survive_another_profile() {
    let k = Key {
        events: [vec![100, 101], vec![], vec![]],
        last_alert: 101,
        since: [Some(1); 3],
        down: Some(Instant::now()),
        last: "x".into(),
        ..Default::default()
    };
    let mut k = k.put_away();
    assert!(k.events[alerts::WA].len() == 2 && k.since == [None; 3] && k.down.is_none() && k.last.is_empty());
    // Read meanwhile: they go. Still unread: they stay.
    alerts::follow_icon(&mut k, alerts::WA, 2, 500);
    assert_eq!(k.events[alerts::WA].len(), 2);
    alerts::follow_icon(&mut k, alerts::WA, 1, 504);
    assert!(k.events[alerts::WA].is_empty());
}
#[test]
fn a_failed_check_is_told_until_one_works() {
    assert!(!alerts::check_failed(0, None) && !alerts::check_failed(0, Some(50)));
    assert!(alerts::check_failed(100, None) && alerts::check_failed(100, Some(50)));
    assert!(!alerts::check_failed(100, Some(160)));
    let d = Data { updates: Some(0), failed: true, ..Default::default() };
    alerts::HEALTH.store(1, Ordering::Relaxed);
    let face = |s: Value| alerts::draw(&Key { s, ..Default::default() }, &d, 100);
    assert!(face(serde_json::json!({})).contains("Check failed"));
    assert!(!face(serde_json::json!({"updates": false})).contains("Check failed"));
}
#[test]
fn a_quiet_tap_leaves_a_switched_off_source_alone() {
    let mut d = Data::default();
    let mut k = Key { s: serde_json::json!({"updates": false, "github": false, "off": false}), ..Default::default() };
    alerts::press(&mut k, &mut d, false);
    assert!(!alerts::CHECKING.load(Ordering::Relaxed));
}
