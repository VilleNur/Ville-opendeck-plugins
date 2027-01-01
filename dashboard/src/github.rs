//! App updates waiting in Roll Call or Upkeep, shown only on a key that would otherwise say "Quiet".
use super::*;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::thread::Thread;
use std::time::SystemTime;
#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub name: String,
    pub latest: String,
    pub from: From,
}
/// The program that found an update, and that a tap opens.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum From {
    RollCall,
    #[default]
    Upkeep,
}
impl Update {
    fn id(&self) -> String {
        format!("{} {}", self.name, self.latest)
    }
}
static WAITING: Mutex<Vec<Update>> = Mutex::new(Vec::new());
static ENABLED: AtomicBool = AtomicBool::new(false);
static READER: OnceLock<Thread> = OnceLock::new();
/// When the saved lists had been saved, the last time they were read. Locked while reading.
static READ: Mutex<Saved> = Mutex::new([None, None]);
/// A changed list is read at once, so this is for what changes no file, such as a pause that ends.
const EVERY: Duration = Duration::from_secs(300);
/// When Roll Call and Upkeep last saved their lists.
type Saved = [Option<SystemTime>; 2];
fn saved(state: &Path) -> Saved {
    ["rollcall", "upkeep"].map(|app| std::fs::metadata(state.join(app).join("state.json")).and_then(|m| m.modified()).ok())
}
pub fn home(p: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(p)
}
/// What `upkeep status --json` lists: updates ready to install, and those done by hand. Roll Call answers in the same form.
fn parse(json: &[u8], from: From) -> Option<Vec<Update>> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let text = |i: &Value, k: &str| i[k].as_str().unwrap_or("").to_string();
    let items = v["ready"].as_array()?.iter().chain(v["manual"].as_array()?);
    Some(items.map(|i| Update { name: text(i, "name"), latest: text(i, "latest"), from }).collect())
}
/// Roll Call's helper program, which comes with the widget.
fn roll_call() -> PathBuf {
    home(".local/share/plasma/plasmoids/io.github.villenur.rollcall/contents/code/updates.py")
}
/// The updates, or nothing when they couldn't be read.
fn read() -> Option<Vec<Update>> {
    read_from(&roll_call(), &home(".local/bin/upkeep"))
}
/// Run a program that may take so many seconds.
fn ask(limit: &str, program: &Path, args: &[&str]) -> Option<std::process::Output> {
    Command::new("/usr/bin/timeout").arg(limit).arg(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()
}
/// Roll Call's list; the inner `None` when it isn't in use here.
fn from_roll_call(helper: &Path) -> Option<Option<Vec<Update>>> {
    if !helper.exists() {
        return Some(None);
    }
    let out = ask("30", "python3".as_ref(), &["-I", &helper.to_string_lossy(), "waiting"])?;
    match out.status.code() {
        // Installed, but it has never looked for updates.
        Some(0) if serde_json::from_slice::<Value>(&out.stdout).ok()?["checked"].as_f64()? <= 0.0 => Some(None),
        Some(0) => parse(&out.stdout, From::RollCall).map(Some),
        // A version from before this command.
        Some(2) => Some(None),
        _ => None,
    }
}
fn read_from(helper: &Path, upkeep: &Path) -> Option<Vec<Update>> {
    // Roll Call first: it also has the updates Upkeep finds, without the ones skipped or paused there.
    if let Some(list) = from_roll_call(helper)? {
        return Some(list);
    }
    // The command doesn't use the network, and is there only with *Add the upkeep command* on in Upkeep's settings.
    if !upkeep.exists() {
        return Some(Vec::new());
    }
    parse(&ask("30", upkeep, &["status", "--json"])?.stdout, From::Upkeep)
}
/// Have the program that `read` uses look for updates now. This one does use the network, and installs nothing.
fn check_from(helper: &Path, upkeep: &Path) {
    let limit = alerts::CHECK_LIMIT;
    if !matches!(from_roll_call(helper), Some(None)) {
        ask(limit, "python3".as_ref(), &["-I", &helper.to_string_lossy(), "check"]);
    } else if upkeep.exists() {
        ask(limit, upkeep, &["check"]);
    }
}
/// Look for updates now, and read what was found. If it fails, what was known stays.
pub fn check() {
    check_from(&roll_call(), &home(".local/bin/upkeep"));
    refresh();
}
fn refresh() {
    // One at a time, or a slow older answer could replace a newer one.
    let mut last = READ.lock().unwrap();
    // Before reading: a list saved meanwhile then counts as changed.
    *last = saved(&deck_sdk::state_home());
    let Some(new) = read() else { return };
    let mut old = WAITING.lock().unwrap();
    if *old != new {
        *old = new;
        drop(old);
        super::wake();
    }
}
/// Read the updates now and then, in the background.
pub fn start() {
    let reader = std::thread::spawn(|| {
        loop {
            if ENABLED.load(Ordering::Relaxed) {
                refresh();
            }
            std::thread::park_timeout(EVERY);
        }
    });
    let _ = READER.set(reader.thread().clone());
}
pub fn look_again() {
    if let Some(t) = READER.get() {
        t.unpark();
    }
}
/// Look again if a list was saved since it was last read. Cheap: it only asks for the files' times.
pub fn look_if_saved() {
    // Locked: it is being read right now, so the next time will do.
    if ENABLED.load(Ordering::Relaxed) && READ.try_lock().is_ok_and(|last| *last != saved(&deck_sdk::state_home())) {
        look_again();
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
/// Open the program that found the updates. Roll Call opens in a window of its own (`plasmawindowed`, part of Plasma);
/// a second start brings the same one back.
pub fn open(from: From) {
    let (mut cmd, window) = match from {
        From::RollCall => {
            let mut cmd = deck_sdk::separate_command("python3");
            cmd.arg("-I").arg(roll_call()).arg("open");
            (cmd, "plasmawindowed")
        }
        From::Upkeep => {
            let app = home(".local/share/dev.afk.upkeep/stable");
            let mut cmd = deck_sdk::separate_command("sh");
            cmd.arg(app.join("upkeep-start.sh")).arg(&app);
            (cmd, "upkeep")
        }
    };
    if let Ok(mut child) = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        alerts::raise_window(window, &[]);
    });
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
    let title = if shown[0].from == From::RollCall { "Roll Call" } else { "Upkeep" };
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
fn update(name: &str, latest: &str) -> Update {
    Update { name: name.into(), latest: latest.into(), from: From::Upkeep }
}
#[test]
fn reads_the_status() {
    let json = br#"{"version":"0.1.12","counts":{"apps":4},"ready":[{"key":"pcsx2","name":"PCSX2","installed":"1","latest":"2"}],
        "manual":[{"key":"yorae","name":"Yorae","installed":"1.0","latest":"1.1","detail":"x"}],
        "held":[{"key":"fd","name":"fd","installed":"1","latest":"2"}],"failing":[]}"#;
    let up = |b: &[u8]| parse(b, From::Upkeep);
    assert_eq!(up(json), Some(vec![update("PCSX2", "2"), update("Yorae", "1.1")]));
    assert_eq!(up(br#"{"ready":[],"manual":[]}"#), Some(vec![]));
    // A failed read must not look like "no updates".
    assert_eq!(up(b""), None);
    assert_eq!(up(b"{}"), None);
    let roll = br#"{"checked":1798805084.5,"ready":[{"name":"PCSX2","installed":"1","latest":"2"}],"manual":[]}"#;
    assert_eq!(parse(roll, From::RollCall), Some(vec![Update { from: From::RollCall, ..update("PCSX2", "2") }]));
}
#[test]
fn asks_roll_call_before_upkeep() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("deck-updates-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (helper, upkeep) = (dir.join("updates.py"), dir.join("upkeep"));
    let names = || read_from(&helper, &upkeep).map(|l| l.into_iter().map(|u| (u.name, u.from)).collect::<Vec<_>>());
    assert_eq!(names(), Some(vec![]), "neither is installed");
    std::fs::write(&upkeep, "#!/bin/sh\necho '{\"ready\":[{\"name\":\"U\",\"latest\":\"1\"}],\"manual\":[]}'\n").unwrap();
    std::fs::set_permissions(&upkeep, std::fs::Permissions::from_mode(0o755)).unwrap();
    let from_upkeep = Some(vec![("U".to_string(), From::Upkeep)]);
    assert_eq!(names(), from_upkeep);
    // What a check was asked of: both programs write it down.
    let log = dir.join("log");
    let checked = || {
        let _ = std::fs::remove_file(&log);
        check_from(&helper, &upkeep);
        std::fs::read_to_string(&log).unwrap_or_default()
    };
    std::fs::write(&upkeep, format!("#!/bin/sh\n[ $1 = check ] && echo upkeep >> '{}' && exit\necho '{{\"ready\":[{{\"name\":\"U\",\"latest\":\"1\"}}],\"manual\":[]}}'\n", log.display())).unwrap();
    assert_eq!((names(), checked().as_str()), (from_upkeep.clone(), "upkeep\n"));
    let says = |code: &str| {
        let note = format!("if sys.argv[1:] == ['check']: sys.exit(print('roll call', file=open({:?}, 'a')))", log.display().to_string());
        std::fs::write(&helper, format!("import sys\n{note}\nassert sys.argv[1:] == ['waiting']\n{code}\n")).unwrap()
    };
    says(r#"print('{"checked": 5.5, "ready": [], "manual": [{"name": "R", "latest": "2"}]}')"#);
    assert_eq!(names(), Some(vec![("R".to_string(), From::RollCall)]));
    says(r#"print('{"checked": 5, "ready": [], "manual": []}')"#);
    assert_eq!(names(), Some(vec![]), "skipped in Roll Call, so not shown from Upkeep either");
    assert_eq!(checked(), "roll call\n", "it asks Upkeep itself");
    says(r#"print('{"checked": 0, "ready": [], "manual": []}')"#);
    assert_eq!((names(), checked().as_str()), (from_upkeep.clone(), "upkeep\n"), "never used");
    says("sys.exit(2)");
    assert_eq!(names(), from_upkeep, "too old to know the command");
    says("sys.exit(1)");
    assert_eq!(names(), None, "a failed read keeps what was known");
    std::fs::remove_dir_all(&dir).unwrap();
}
#[test]
fn notices_a_saved_list() {
    let dir = std::env::temp_dir().join(format!("deck-saved-test-{}", std::process::id()));
    let mut old = saved(&dir);
    assert_eq!(old, [None, None], "neither is installed");
    for (app, second) in [("rollcall", 1), ("upkeep", 1), ("rollcall", 2), ("upkeep", 2)] {
        // As both programs do it: a new file takes the place of the old one.
        let (folder, new) = (dir.join(app), dir.join("new"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::File::create(&new).unwrap().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(second)).unwrap();
        std::fs::rename(&new, folder.join("state.json")).unwrap();
        let now = saved(&dir);
        assert_ne!(now, old, "{app} saved its list");
        assert_eq!(now, saved(&dir), "nothing was saved since");
        old = now;
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
#[test]
fn faces() {
    let mut d = Data::default();
    assert!(face(&d).is_none());
    d.github = vec![update("PCSX2", "2.8")];
    let f = face(&d).unwrap();
    assert!(f.contains(">PCSX2<") && f.contains(">2.8<") && f.contains(">Upkeep<"));
    d.github[0].from = From::RollCall;
    assert!(face(&d).unwrap().contains(">Roll Call<"));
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
