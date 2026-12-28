//! Focused-window tracking on KDE Plasma (Wayland and X11).
//!
//! Wayland gives ordinary clients no way to ask which window has focus, so we
//! ask the compositor: a tiny KWin script listens for `windowActivated` and
//! calls back into a D-Bus service this plugin owns on the session bus.

use std::sync::mpsc::Sender;

use zbus::blocking::Connection;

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
    let conn = zbus::blocking::connection::Builder::session()
        .map_err(|e| e.to_string())?
        .name(names().0)
        .map_err(|e| e.to_string())?
        .serve_at(OBJECT_PATH, FocusService { on_focus: Box::new(move |w| { let _ = tx.send(make(w)); }) })
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| format!("D-Bus session connection failed: {e}"))?;

    load_kwin_script(&conn)?;
    Ok(conn)
}

static LOADS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn runtime_dir() -> std::path::PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

fn unload(conn: &Connection, name: &str) {
    let _ = conn.call_method(Some("org.kde.KWin"), "/Scripting", Some("org.kde.kwin.Scripting"), "unloadScript", &(name,));
}

/// (Re)load the KWin script. Safe to call again if focus events stop arriving.
///
/// Every load uses a script name of its own. KWin can keep a dead copy
/// registered under a name after unloading it; loading the same name again
/// then hands back that dead copy, which never sends anything. The names in
/// use are kept in a small file so the next start can unload them.
pub fn load_kwin_script(conn: &Connection) -> Result<(), String> {
    let (bus, base) = names();
    let dir = runtime_dir();
    let state = dir.join(format!("{base}.loaded"));

    // Unload what earlier runs (and the old fixed name) left behind.
    let old = std::fs::read_to_string(&state).unwrap_or_default();
    for name in old.lines().map(str::trim).filter(|l| !l.is_empty()).chain([base.as_str()]) {
        unload(conn, name);
    }

    let name = format!("{base}-{}-{}", std::process::id(), LOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let path = dir.join(format!("{base}.js"));
    std::fs::write(&path, SCRIPT.replace("@BUS@", &bus)).map_err(|e| format!("write KWin script: {e}"))?;
    let path = path.to_string_lossy().to_string();
    let reply = conn
        .call_method(Some("org.kde.KWin"), "/Scripting", Some("org.kde.kwin.Scripting"), "loadScript", &(path.as_str(), name.as_str()))
        .map_err(|e| format!("KWin scripting is not available (is this KDE Plasma?): {e}"))?;
    let id: i32 = reply.body().deserialize().map_err(|e| e.to_string())?;
    if id < 0 {
        return Err("KWin refused to load the focus script".into());
    }
    let _ = std::fs::write(&state, format!("{name}\n"));
    conn.call_method(Some("org.kde.KWin"), format!("/Scripting/Script{id}").as_str(), Some("org.kde.kwin.Script"), "run", &())
        .map_err(|e| format!("KWin script run failed: {e}"))?;
    Ok(())
}
