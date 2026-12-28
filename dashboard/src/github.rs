//! Updates for software from GitHub (Upkeep's apps and the Fancy Tasks NG
//! taskbar), shown only on a key that would otherwise say "Quiet".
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
    /// "upkeep", or "fancy" for the taskbar.
    pub by: String,
}
impl Update {
    fn id(&self) -> String {
        format!("{} {}", self.name, self.latest)
    }
}
static WAITING: Mutex<Vec<Update>> = Mutex::new(Vec::new());
static ENABLED: AtomicBool = AtomicBool::new(false);
static READER: OnceLock<Thread> = OnceLock::new();
/// Until when to look often, because an updater was opened from the key.
static BUSY_UNTIL: AtomicI64 = AtomicI64::new(0);
const EVERY: Duration = Duration::from_secs(300);
const EVERY_BUSY: Duration = Duration::from_secs(15);
const BUSY_FOR: i64 = 900;
pub fn home(p: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(p)
}
fn parse(json: &[u8]) -> Option<Vec<Update>> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let text = |i: &Value, k: &str| i[k].as_str().unwrap_or("").to_string();
    Some(v["items"].as_array()?.iter().map(|i| Update { name: text(i, "name"), latest: text(i, "latest"), by: text(i, "by") }).collect())
}
/// Read the daily check's result in the background. `github-updates status`
/// doesn't use the network and leaves out what has been installed since.
pub fn start() {
    let reader = std::thread::spawn(|| {
        loop {
            if ENABLED.load(Ordering::Relaxed)
                && let Ok(out) = Command::new("/usr/bin/timeout")
                    .arg("30")
                    .arg(home(".local/bin/github-updates"))
                    .arg("status")
                    .stderr(Stdio::null())
                    .output()
                && let Some(new) = parse(&out.stdout)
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
/// Upkeep's window while any of its apps wait, otherwise the taskbar's own
/// updater, which shows the changes and asks first.
fn command(d: &Data) -> Vec<String> {
    let path = |p: &str| home(p).to_string_lossy().into_owned();
    if shown(d).iter().any(|u| u.by == "upkeep") {
        let app = path(".local/share/dev.afk.upkeep/stable");
        vec!["sh".into(), format!("{app}/upkeep-start.sh"), app]
    } else {
        vec!["konsole".into(), "--hold".into(), "-e".into(), path(".local/bin/fancytasks-ng"), "update".into()]
    }
}
pub fn open(d: &Data) {
    let cmd = command(d);
    if let Ok(mut child) =
        deck_sdk::separate_command(&cmd[0]).args(&cmd[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    if cmd[0] == "sh" {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(1500));
            alerts::raise_window("upkeep", &[]);
        });
    }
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
    let (upkeep, bar): (Vec<_>, Vec<_>) = shown.into_iter().partition(|u| u.by == "upkeep");
    let (title, big, detail) = match upkeep[..] {
        [] if bar.is_empty() => return None,
        [] => ("Update", "Taskbar".to_string(), "new version".to_string()),
        [one] => ("Upkeep", one.name.clone(), one.latest.clone()),
        _ => ("Upkeep", upkeep.len().to_string(), "updates".to_string()),
    };
    let detail = if !upkeep.is_empty() && !bar.is_empty() { "+ taskbar".into() } else { detail };
    let mut b = format!(r#"<rect x="3" y="4" width="138" height="136" rx="12" fill="{COLOR}" opacity="0.08"/>"#);
    b += &fit(33, 17, COLOR, title);
    let l = lines(&big);
    let first = if l.len() > 1 { 71 } else { 86 };
    for (i, part) in l.iter().enumerate() {
        b += &fit(first + 28 * i as i32, if l.len() > 1 { 24 } else { 37 }, "#d5dde8", part);
    }
    b += &fit(124, 15, COLOR, &detail);
    Some(wrap(&b))
}
#[cfg(test)]
fn update(name: &str, latest: &str, by: &str) -> Update {
    Update { name: name.into(), latest: latest.into(), by: by.into() }
}
#[test]
fn reads_the_status() {
    let json = br#"{"checked":"x","count":1,"items":[{"name":"PCSX2","installed":"1","latest":"2","by":"upkeep"}],"failed":[]}"#;
    assert_eq!(parse(json), Some(vec![update("PCSX2", "2", "upkeep")]));
    // A failed read must not look like "no updates".
    assert_eq!(parse(b""), None);
    assert_eq!(parse(b"{}"), None);
}
#[test]
fn faces_and_what_a_tap_opens() {
    let bar = update("Fancy Tasks NG", "abc", "fancy");
    let mut d = Data::default();
    assert!(face(&d).is_none());
    d.github = vec![bar.clone()];
    assert!(face(&d).unwrap().contains(">Taskbar<"));
    assert_eq!(command(&d)[0], "konsole");
    d.github = vec![update("PCSX2", "2.8", "upkeep"), bar];
    let f = face(&d).unwrap();
    assert!(f.contains(">PCSX2<") && f.contains(">+ taskbar<"));
    assert_eq!(command(&d)[0], "sh");
    d.github = vec![update("PCSX2", "2.8", "upkeep"), update("Yorae", "1.1", "upkeep")];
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
