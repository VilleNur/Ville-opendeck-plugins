//! Locks outlive a change of profile and a restart of OpenDeck: both take the key away and bring it back. They are
//! saved in the runtime folder, which is emptied at log-out, and end with the app as before.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::focus::{WindowInfo, instance_name};
use crate::{Choice, process_alive};

#[derive(Default)]
pub struct Locks {
    /// None in tests.
    file: Option<PathBuf>,
    /// By context, also of keys that aren't on the deck now.
    all: BTreeMap<String, Value>,
}

/// When a process started, so that another one that got its number later isn't taken for it.
fn started(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

fn to_json(c: &Choice) -> Option<Value> {
    match c {
        Choice::Follow => None,
        Choice::Fav(name) => Some(json!({ "favourite": name })),
        // Without the window's title, which can be private.
        Choice::Win(w) => Some(json!({
            "pid": w.pid, "started": started(w.pid), "class": w.resource_class, "name": w.resource_name, "desktop": w.desktop_file,
        })),
    }
}

fn from_json(v: &Value) -> Option<Choice> {
    if let Some(name) = v["favourite"].as_str() {
        return Some(Choice::Fav(name.into()));
    }
    let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let pid = u32::try_from(v["pid"].as_u64()?).ok()?;
    (process_alive(pid) && started(pid) == v["started"].as_u64()).then(|| {
        Choice::Win(WindowInfo {
            pid,
            resource_class: text("class"),
            resource_name: text("name"),
            desktop_file: text("desktop"),
            ..Default::default()
        })
    })
}

impl Locks {
    pub fn saved() -> Locks {
        Locks::read(deck_sdk::runtime_dir().map(|d| d.join(format!("{}.locks", instance_name()))))
    }

    fn read(file: Option<PathBuf>) -> Locks {
        let text = file.as_ref().and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
        Locks { file, all: serde_json::from_slice(&text).unwrap_or_default() }
    }

    /// The lock a key had, if its app still runs.
    pub fn get(&self, ctx: &str) -> Option<Choice> {
        from_json(self.all.get(ctx)?)
    }

    /// Note the locks of the keys on the deck, and forget those of apps that have quit.
    pub fn keep<'a>(&mut self, shown: impl Iterator<Item = (&'a str, Option<&'a Choice>)>) {
        let mut all = self.all.clone();
        for (ctx, lock) in shown {
            match lock.and_then(to_json) {
                Some(v) => all.insert(ctx.into(), v),
                None => all.remove(ctx),
            };
        }
        all.retain(|_, v| from_json(v).is_some());
        if all != self.all {
            self.all = all;
            if let Some(f) = &self.file {
                let _ = std::fs::write(f, json!(self.all).to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_come_back_while_the_app_runs() {
        let file = std::env::temp_dir().join(format!("activevolume-locks-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut app = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let window = WindowInfo { pid: app.id(), resource_class: "player".into(), caption: "Private title".into(), ..Default::default() };
        let (win, fav) = (Choice::Win(window), Choice::Fav("Music".into()));
        let mut locks = Locks::read(Some(file.clone()));
        locks.keep([("a", Some(&win)), ("b", Some(&fav)), ("c", None)].into_iter());
        // Another profile: no keys here. Then a restart.
        locks.keep(std::iter::empty());
        assert!(!std::fs::read_to_string(&file).unwrap().contains("Private"));
        let mut locks = Locks::read(Some(file.clone()));
        assert!(matches!(locks.get("a"), Some(Choice::Win(w)) if w.pid == app.id() && w.resource_class == "player"));
        assert!(matches!(locks.get("b"), Some(Choice::Fav(f)) if f == "Music"));
        assert!(locks.get("c").is_none());
        // Unlocked: gone. The same number but another process: not that app.
        locks.keep([("b", None)].into_iter());
        assert!(locks.get("b").is_none());
        locks.all.insert("d".into(), json!({"pid": app.id(), "started": 1, "class": "player"}));
        assert!(locks.get("d").is_none());
        app.kill().unwrap();
        app.wait().unwrap();
        assert!(locks.get("a").is_none());
        locks.keep(std::iter::empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
        std::fs::write(&file, "damaged").unwrap();
        assert!(Locks::read(Some(file.clone())).all.is_empty());
        std::fs::remove_file(file).unwrap();
    }
}
