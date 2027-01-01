//! Focused-window tracking on KDE Plasma (Wayland and X11).
//!
//! Wayland gives ordinary clients no way to ask which window has focus, so we
//! ask the compositor: a tiny KWin script listens for `windowActivated` and
//! calls back into a D-Bus service this plugin owns on the session bus.

use std::sync::mpsc::Sender;

use zbus::{Connection, block_on};

const BUS_NAME: &str = "dev.deckplugins.ActiveVolume";
const OBJECT_PATH: &str = "/Focus";
const SCRIPT_NAME: &str = "deckplugins-activevolume";

/// The bus name and KWin script name. `ACTIVEVOLUME_INSTANCE=test` gives a
/// second, independent copy, so a test run does not disturb the installed one.
fn names() -> (String, String) {
    match std::env::var("ACTIVEVOLUME_INSTANCE") {
        Ok(suffix) if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_alphanumeric()) => {
            (format!("{BUS_NAME}.{suffix}"), format!("{SCRIPT_NAME}-{suffix}"))
        }
        _ => (BUS_NAME.to_string(), SCRIPT_NAME.to_string()),
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowInfo {
    pub pid: u32,
    pub resource_class: String,
    pub resource_name: String,
    pub desktop_file: String,
    pub caption: String,
}

struct FocusService {
    on_focus: Box<dyn Fn(WindowInfo) + Send + Sync>,
}

#[zbus::interface(name = "dev.deckplugins.ActiveVolume")]
impl FocusService {
    /// Called by the KWin script. All arguments are strings so the JavaScript
    /// side never has to care about D-Bus integer types.
    fn activated(&self, pid: String, resource_class: String, resource_name: String, desktop_file: String, caption: String) {
        let info = WindowInfo {
            pid: pid.trim().parse::<f64>().map(|p| p as u32).unwrap_or(0),
            resource_class,
            resource_name,
            desktop_file,
            caption,
        };
        (self.on_focus)(info);
    }
}

const SCRIPT: &str = r#"
function deckSend(w) {
    if (!w || w.specialWindow || w.desktopWindow || w.dock) return;
    callDBus("@BUS@", "/Focus", "dev.deckplugins.ActiveVolume", "Activated",
        String(w.pid), String(w.resourceClass || ""), String(w.resourceName || ""),
        String(w.desktopFileName || ""), String(w.caption || ""));
}
workspace.windowActivated.connect(deckSend);
deckSend(workspace.activeWindow);
"#;

/// Start the D-Bus service and (re)load the KWin script. Keep the returned
/// connection alive for as long as focus events are wanted.
pub fn start<T: Send + Sync + 'static>(tx: Sender<T>, make: fn(WindowInfo) -> T) -> Result<Connection, String> {
    let conn = serve(zbus::connection::Builder::session(), Box::new(move |w| drop(tx.send(make(w)))))?;
    load_kwin_script(&conn)?;
    Ok(conn)
}

fn serve(bus: zbus::connection::Builder<'static>, on_focus: Box<dyn Fn(WindowInfo) + Send + Sync>) -> Result<Connection, String> {
    let bus = bus.name(names().0).serve_at(OBJECT_PATH, FocusService { on_focus });
    block_on(bus.build()).map_err(|e| format!("D-Bus session connection failed: {e}"))
}

static LOADS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A call to KWin for `deck_sdk::kwin`.
fn kwin(conn: &Connection, path: &str, interface: &str, method: &str, args: &[&str]) -> Result<String, String> {
    let to = Some("org.kde.KWin");
    let reply = match args {
        [] => block_on(conn.call_method(to, path, Some(interface), method, &())),
        [a] => block_on(conn.call_method(to, path, Some(interface), method, &(a,))),
        [a, b, ..] => block_on(conn.call_method(to, path, Some(interface), method, &(a, b))),
    };
    let body = reply.map_err(|e| e.to_string())?.body();
    Ok(body.deserialize::<i32>().map(|n| n.to_string()).or_else(|_| body.deserialize::<String>()).unwrap_or_default())
}

/// (Re)load the KWin script. Safe to call again if focus events stop arriving.
///
/// Every load uses a script name of its own. KWin can keep a dead copy
/// registered under a name after unloading it; loading the same name again
/// then hands back that dead copy, which never sends anything. The names in
/// use are kept in a small file so the next start can unload them.
pub fn load_kwin_script(conn: &Connection) -> Result<(), String> {
    load_from(conn, &deck_sdk::runtime_dir().ok_or("XDG_RUNTIME_DIR isn't set")?)
}
fn load_from(conn: &Connection, dir: &std::path::Path) -> Result<(), String> {
    let (bus, base) = names();
    let state = dir.join(format!("{base}.loaded"));

    let call = |path: &str, interface: &str, method: &str, args: &[&str]| kwin(conn, path, interface, method, args);

    // Unload what earlier runs (and the old fixed name) left behind.
    let old = std::fs::read_to_string(&state).unwrap_or_default();
    let old: Vec<_> = old.lines().map(str::trim).filter(|l| !l.is_empty()).chain([base.as_str()]).collect();
    deck_sdk::kwin::unload(&call, &old);

    let name = format!("{base}-{}-{}", std::process::id(), LOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let path = dir.join(format!("{base}.js"));
    std::fs::write(&path, SCRIPT.replace("@BUS@", &bus)).map_err(|e| format!("write KWin script: {e}"))?;
    let names = deck_sdk::kwin::run(&call, &path.to_string_lossy(), &name)
        .map_err(|e| format!("KWin scripting is not available (is this KDE Plasma?): {e}"))?;
    let _ = std::fs::write(&state, names.join("\n") + "\n");
    Ok(())
}

/// KWin's side, on a bus of the test's own: it takes the script, and "running" it
/// reports a window as the script would.
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::Duration;

    /// Numbers scripts by how many are loaded, from 7. Number 7 itself is stuck.
    #[derive(Default)]
    struct Scripting {
        loaded: Vec<String>,
    }
    #[zbus::interface(name = "org.kde.kwin.Scripting")]
    impl Scripting {
        #[zbus(name = "loadScript")]
        async fn load(&mut self, #[zbus(object_server)] objects: &zbus::ObjectServer, path: String, name: String) -> i32 {
            if !std::fs::read_to_string(path).is_ok_and(|s| s.contains("callDBus(\"dev.deckplugins")) {
                return -1;
            }
            self.loaded.push(name);
            let id = 6 + self.loaded.len() as i32;
            // Says false, and changes nothing, when the path is taken.
            objects.at(format!("/Scripting/Script{id}"), Script).await.unwrap();
            id
        }
        #[zbus(name = "unloadScript")]
        async fn unload(&mut self, #[zbus(object_server)] objects: &zbus::ObjectServer, name: String) -> bool {
            let Some(n) = self.loaded.iter().position(|l| *l == name) else { return false };
            self.loaded.remove(n);
            objects.remove::<Script, _>(format!("/Scripting/Script{}", 7 + n)).await.unwrap_or(false)
        }
    }
    struct Stuck;
    #[zbus::interface(name = "org.kde.kwin.Script")]
    impl Stuck {
        #[zbus(name = "run")]
        fn run(&self) {}
    }
    struct Script;
    #[zbus::interface(name = "org.kde.kwin.Script")]
    impl Script {
        #[zbus(name = "run")]
        async fn run(&self, #[zbus(connection)] c: &Connection) {
            let window = ("42", "firefox", "Navigator", "org.mozilla.firefox", "Ää – page");
            c.call_method(Some(names().0.as_str()), OBJECT_PATH, Some("dev.deckplugins.ActiveVolume"), "Activated", &window).await.unwrap();
        }
    }

    #[test]
    fn hears_which_window_has_focus() {
        let Ok(mut daemon) =
            Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address=1"]).stdout(Stdio::piped()).spawn()
        else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        let bus = || zbus::connection::Builder::address(address.trim());
        let kwin = bus().name("org.kde.KWin").serve_at("/Scripting", Scripting::default()).serve_at("/Scripting/Script7", Stuck);
        let _kwin = block_on(kwin.build()).unwrap();

        let dir = std::env::temp_dir().join(format!("activevolume-focus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let conn = serve(bus(), Box::new(move |w| drop(tx.send(w)))).unwrap();
        for _ in 0..2 {
            load_from(&conn, &dir).unwrap();
            let w = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!((w.pid, w.resource_class.as_str(), w.caption.as_str()), (42, "firefox", "Ää – page"));
        }
        // Also when nothing here is waiting for the bus.
        std::thread::sleep(Duration::from_millis(100));
        load_from(&conn, &dir).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        // After a reload the old copy may still be there: the new one takes its name.
        let (tx, rx) = std::sync::mpsc::channel();
        let new = serve(bus(), Box::new(move |w| drop(tx.send(w)))).unwrap();
        load_from(&new, &dir).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
        daemon.kill().unwrap();
        daemon.wait().unwrap();
    }
}
