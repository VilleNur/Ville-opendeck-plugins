//! Updates waiting in Upkeep, shown only on a key that would otherwise say "Quiet".
use super::*;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64};
use std::thread::Thread;
#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub name: String,
    pub latest: String,
}
impl Update {
    fn id(&self) -> String {
        format!("{} {}", self.name, self.latest)
    }
}
static WAITING: Mutex<Vec<Update>> = Mutex::new(Vec::new());
static ENABLED: AtomicBool = AtomicBool::new(false);
static READER: OnceLock<Thread> = OnceLock::new();
/// Until when to look often, because Upkeep was opened from the key.
static BUSY_UNTIL: AtomicI64 = AtomicI64::new(0);
const EVERY: Duration = Duration::from_secs(300);
const EVERY_BUSY: Duration = Duration::from_secs(15);
const BUSY_FOR: i64 = 900;
pub fn home(p: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(p)
}
/// What `upkeep status --json` lists: updates ready to install, and those done by hand.
fn parse(json: &[u8]) -> Option<Vec<Update>> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let text = |i: &Value, k: &str| i[k].as_str().unwrap_or("").to_string();
    let items = v["ready"].as_array()?.iter().chain(v["manual"].as_array()?);
    Some(items.map(|i| Update { name: text(i, "name"), latest: text(i, "latest") }).collect())
}
/// Ask Upkeep what its last check found. The command doesn't use the network, and
/// is there only with *Add the upkeep command* on in Upkeep's settings.
fn read() -> Option<Vec<Update>> {
    let upkeep = home(".local/bin/upkeep");
    if !upkeep.exists() {
        return Some(Vec::new());
    }
    let out = Command::new("/usr/bin/timeout").arg("30").arg(upkeep).args(["status", "--json"]).stderr(Stdio::null()).output().ok()?;
    parse(&out.stdout)
}
/// Read the updates now and then, in the background.
pub fn start() {
    let reader = std::thread::spawn(|| {
        loop {
            if ENABLED.load(Ordering::Relaxed)
                && let Some(new) = read()
            {
                let mut old = WAITING.lock().unwrap();
                if *old != new {
                    *old = new;
                    drop(old);
                    super::wake();
                }
            }
            let busy = Timestamp::now().as_second() < BUSY_UNTIL.load(Ordering::Relaxed);
            std::thread::park_timeout(if busy { EVERY_BUSY } else { EVERY });
        }
    });
    let _ = READER.set(reader.thread().clone());
}
pub fn look_again() {
    if let Some(t) = READER.get() {
        t.unpark();
    }
}
pub fn enable(on: bool) {
    if ENABLED.swap(on, Ordering::Relaxed) != on && on {
        look_again();
    }
}
pub fn waiting() -> Vec<Update> {
    WAITING.lock().unwrap().clone()
}
/// Updates that haven't been hidden on the key.
pub fn shown(d: &Data) -> Vec<&Update> {
    d.github.iter().filter(|u| !d.hidden.contains(&u.id())).collect()
}
/// Hide the updates waiting now. A newer version has another id, so it shows again.
pub fn hide(d: &mut Data) {
    d.hidden = d.github.iter().map(Update::id).collect();
    super::save(d);
}
/// Open Upkeep's window.
pub fn open() {
    let app = home(".local/share/dev.afk.upkeep/stable");
    if let Ok(mut child) = deck_sdk::separate_command("sh")
        .arg(app.join("upkeep-start.sh"))
        .arg(&app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(1500));
        alerts::raise_window("upkeep", &[]);
    });
    BUSY_UNTIL.store(Timestamp::now().as_second() + BUSY_FOR, Ordering::Relaxed);
    look_again();
}
/// A long name in two lines, split at the space nearest its middle. A note in
/// brackets at the end is left out.
fn lines(name: &str) -> Vec<&str> {
    let name = name.split_once(" (").map_or(name, |(n, _)| n);
    let mid = name.len() as i32 / 2;
    match name.match_indices(' ').min_by_key(|(i, _)| (*i as i32 - mid).abs()) {
        Some((i, _)) if name.chars().count() > 9 => vec![&name[..i], &name[i + 1..]],
        _ => vec![name],
    }
}
/// A calm card that never flashes, or nothing when no update is to be shown.
pub fn face(d: &Data) -> Option<String> {
    const COLOR: &str = "#9fb0c8";
    let shown = shown(d);
    let (big, detail) = match shown[..] {
        [] => return None,
        [one] => (one.name.clone(), one.latest.clone()),
        _ => (shown.len().to_string(), "updates".to_string()),
    };
    let mut b = format!(r#"<rect x="3" y="4" width="138" height="136" rx="12" fill="{COLOR}" opacity="0.08"/>"#);
    b += &fit(33, 17, COLOR, "Upkeep");
    let l = lines(&big);
    let first = if l.len() > 1 { 71 } else { 86 };
    for (i, part) in l.iter().enumerate() {
        b += &fit(first + 28 * i as i32, if l.len() > 1 { 24 } else { 37 }, "#d5dde8", part);
    }
    b += &fit(124, 15, COLOR, &detail);
    Some(wrap(&b))
}
#[cfg(test)]
fn update(name: &str, latest: &str) -> Update {
    Update { name: name.into(), latest: latest.into() }
}
#[test]
fn reads_the_status() {
    let json = br#"{"version":"0.1.12","counts":{"apps":4},"ready":[{"key":"pcsx2","name":"PCSX2","installed":"1","latest":"2"}],
        "manual":[{"key":"yorae","name":"Yorae","installed":"1.0","latest":"1.1","detail":"x"}],
        "held":[{"key":"fd","name":"fd","installed":"1","latest":"2"}],"failing":[]}"#;
    assert_eq!(parse(json), Some(vec![update("PCSX2", "2"), update("Yorae", "1.1")]));
    assert_eq!(parse(br#"{"ready":[],"manual":[]}"#), Some(vec![]));
    // A failed read must not look like "no updates".
    assert_eq!(parse(b""), None);
    assert_eq!(parse(b"{}"), None);
}
#[test]
fn faces() {
    let mut d = Data::default();
    assert!(face(&d).is_none());
    d.github = vec![update("PCSX2", "2.8")];
    let f = face(&d).unwrap();
    assert!(f.contains(">PCSX2<") && f.contains(">2.8<"));
    d.github = vec![update("PCSX2", "2.8"), update("Yorae", "1.1")];
    let f = face(&d).unwrap();
    assert!(f.contains(">2<") && f.contains(">updates<"));
    // Hidden ones stay away; a newer version of one comes back alone.
    d.hidden = d.github.iter().map(Update::id).collect();
    assert!(face(&d).is_none());
    d.github[1].latest = "1.2".into();
    let f = face(&d).unwrap();
    assert!(f.contains(">Yorae<") && f.contains(">1.2<"));
}
#[test]
fn long_names_take_two_lines() {
    assert_eq!(lines("PCSX2"), ["PCSX2"]);
    assert_eq!(lines("Breath of Fire II"), ["Breath of", "Fire II"]);
    assert_eq!(lines("Breath of Fire IV (Yorae)"), ["Breath of", "Fire IV"]);
    assert_eq!(lines("DuckStationQt"), ["DuckStationQt"]);
}
