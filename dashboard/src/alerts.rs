use super::*;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering};
pub static ENABLE: AtomicU8 = AtomicU8::new(0);
pub static HEALTH: AtomicU8 = AtomicU8::new(0);
/// Sources counted from desktop notifications: WhatsApp, Telegram, MailCraft.
pub const MSG: usize = 3;
pub const WA: usize = 0;
pub const TG: usize = 1;
pub const MAIL: usize = 2;
/// Pending packages, read from Cachy-Update's state instead of notifications.
pub const UPD: usize = 3;
/// Setting that turns each source on, in display order.
pub const IDS: [&str; 4] = ["wa", "tg", "mail", "updates"];
/// Desktop launcher file, and the text that identifies its window to KWin.
/// Always the full file name: gtk-launch adds ".desktop" only when the name
/// doesn't already end in it, so "org.telegram.desktop" alone isn't found.
const APPS: [(&str, &str); MSG] =
    [("zapfast.desktop", "zapfast"), ("org.telegram.desktop.desktop", "telegram"), ("io.github.billsecond.mailcraft.desktop", "mailcraft")];
/// Sources whose tray icon shows whether anything is unread: ZapFast adds a
/// count badge, Telegram switches to its "attention" icon, MailCraft adds a red dot.
pub const TRAY: [usize; MSG] = [WA, TG, MAIL];
/// The watcher answers in DOT. The main loop sets WANT_DOT for a source while it
/// holds alerts from it, so that its icon is checked more often.
pub static WANT_DOT: [AtomicBool; MSG] = [const { AtomicBool::new(false) }; MSG];
/// 0 unknown (no tray icon), 1 nothing unread, 2 unread.
pub static DOT: [AtomicU8; MSG] = [const { AtomicU8::new(0) }; MSG];
/// How soon to read MailCraft's icon after its notification: late enough for
/// the icon to have changed, and before [`follow_icon`]'s 15 s are over.
const AFTER_NOTICE: Duration = Duration::from_secs(8);
/// How soon to read it after its change signal. MailCraft changes the icon just
/// before it sends the notification; reading it at once counted that mail twice.
const AFTER_SIGNAL: Duration = Duration::from_secs(3);
/// Listen for notifications (sent to `tx`) and for MailCraft changing its tray
/// icon. `look` tells [`watch_dots`] how soon to read that icon.
pub fn monitor(tx: mpsc::Sender<usize>, look: mpsc::Sender<Duration>) {
    // Whether a bus name is MailCraft's. Names aren't reused while the bus runs.
    let mut mailcraft: HashMap<String, bool> = HashMap::new();
    // --profile outputs headers only. Never request notification bodies or history.
    loop {
        if ENABLE.load(Ordering::Relaxed) == 0 {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        let mut cmd = Command::new("/usr/bin/stdbuf");
        cmd.args([
            "-oL",
            "/usr/bin/dbus-monitor",
            "--session",
            "--profile",
            "type='method_call',interface='org.freedesktop.Notifications',member='Notify'",
            "type='method_call',interface='org.freedesktop.portal.Notification',member='AddNotification'",
            "type='signal',interface='org.kde.StatusNotifierItem',member='NewIcon'",
        ])
        .stdout(Stdio::piped());
        deck_sdk::end_with_plugin(&mut cmd);
        if let Ok(mut child) = cmd.spawn() {
            let out = child.stdout.take().unwrap();
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if HEALTH.swap(1, Ordering::Relaxed) != 1 {
                    super::wake();
                    // The icon may have changed while nothing was listening.
                    let _ = look.send(Duration::ZERO);
                }
                let mask = ENABLE.load(Ordering::Relaxed);
                if mask == 0 {
                    let _ = child.kill();
                    break;
                }
                if let Some(sender) = sender(&line)
                    && let Some(n) = identify(sender)
                    && mask & (1 << n) != 0
                {
                    let _ = tx.send(n);
                    if n == MAIL {
                        let _ = look.send(AFTER_NOTICE);
                    }
                } else if let Some(sender) = icon_sender(&line)
                    && mask & (1 << MAIL) != 0
                {
                    // Looked up once per name: other apps' icons may change often.
                    if mailcraft.len() > 1000 {
                        mailcraft.clear(); // names of programs that ended long ago
                    }
                    if !mailcraft.contains_key(sender)
                        && let Some(exe) = bus_pid(sender).and_then(exe_name)
                    {
                        mailcraft.insert(sender.into(), source_of(&exe) == Some(MAIL));
                    }
                    if mailcraft.get(sender) == Some(&true) {
                        let _ = look.send(AFTER_SIGNAL);
                    }
                }
            }
            let _ = child.wait();
        }
        // Nothing to listen for is no error.
        HEALTH.store(if ENABLE.load(Ordering::Relaxed) == 0 { 0 } else { 2 }, Ordering::Relaxed);
        super::wake();
        std::thread::sleep(Duration::from_secs(10));
    }
}
fn sender(line: &str) -> Option<&str> {
    let f: Vec<_> = line.split_whitespace().collect();
    if f.len() < 8 || f[0] != "mc" || !matches!(f[7], "Notify" | "AddNotification") || !f[3].starts_with(':') {
        return None;
    }
    Some(f[3])
}
/// The sender of a "my tray icon has changed" signal.
fn icon_sender(line: &str) -> Option<&str> {
    let f: Vec<_> = line.split_whitespace().collect();
    (f.len() >= 8 && f[0] == "sig" && f[7] == "NewIcon" && f[3].starts_with(':')).then(|| f[3])
}
fn bus_pid(name: &str) -> Option<u32> {
    // Any program can register a tray icon under any name; busctl would take this for an option.
    if name.starts_with('-') {
        return None;
    }
    let out = Command::new("/usr/bin/busctl")
        .args([
            "--user",
            "--timeout=2",
            "call",
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            "s",
            name,
        ])
        .output()
        .ok()?;
    std::str::from_utf8(&out.stdout).ok()?.split_whitespace().nth(1)?.parse::<u32>().ok()
}
fn exe_name(pid: u32) -> Option<String> {
    let exe = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    Some(exe.file_name()?.to_str()?.trim_end_matches(" (deleted)").to_lowercase())
}
fn source_of(exe: &str) -> Option<usize> {
    match exe {
        "zapfast" => Some(0),
        "telegram" | "telegram-desktop" => Some(1),
        "mailcraft" => Some(MAIL),
        _ => None,
    }
}
fn identify(name: &str) -> Option<usize> {
    source_of(&exe_name(bus_pid(name)?)?)
}
/// Whether a tray icon (ARGB32 rows, as StatusNotifierItem sends them) shows
/// a red dot: enough strongly red, opaque pixels. MailCraft's plain icon has none.
fn has_red_dot(argb: &[u8]) -> bool {
    let px = argb.len() / 4;
    let red = argb.as_chunks::<4>().0.iter().filter(|p| p[0] > 128 && p[1] >= 170 && p[2] <= 110 && p[3] <= 110).count();
    px > 0 && red * 500 >= px
}
/// Whether a square tray icon (ARGB32) has ZapFast's unread badge: a disc in
/// the top right (radius 0.3 of the width) with a clear ring around it. The
/// icon is usually one colour, so it is recognised by shape: the disc's rim is
/// solid and the ring empty. The count inside is cut out and not looked at.
fn has_badge(size: usize, argb: &[u8]) -> bool {
    let w = size as f32;
    let (radius, ring) = (w * 0.3, w / 20.0);
    let (mut rim, mut gap) = ((0, 0), (0, 0));
    for (i, p) in argb.as_chunks::<4>().0.iter().enumerate().take(size.saturating_mul(size)) {
        let (x, y) = ((i % size) as f32 + 0.5, (i / size) as f32 + 0.5);
        let d = (x - (w - radius)).hypot(y - radius);
        let solid = usize::from(p[0] > 128);
        if (radius * 0.82..radius * 0.96).contains(&d) {
            rim = (rim.0 + solid, rim.1 + 1);
        } else if (radius + ring * 0.3..radius + ring * 0.8).contains(&d) {
            gap = (gap.0 + solid, gap.1 + 1);
        }
    }
    rim.1 > 0 && gap.1 > 0 && rim.0 * 100 >= rim.1 * 95 && gap.0 * 100 <= gap.1 * 5
}
/// The bus name of a source's tray icon (it has the process id in it), or
/// `None` when the app has no tray icon (not running). Asks about every
/// tray icon, so the result is remembered by [`watch_dots`].
fn find_item(source: usize) -> Option<String> {
    let names = Command::new("/usr/bin/busctl")
        .args([
            "--user",
            "--timeout=2",
            "--json=short",
            "call",
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "ListNames",
        ])
        .output()
        .ok()?;
    let names: Value = serde_json::from_slice(&names.stdout).ok()?;
    names["data"][0]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find(|n| n.starts_with("org.kde.StatusNotifierItem-") && identify(n) == Some(source))
        .map(String::from)
}
/// Read MailCraft's tray icon: `Some(true)` red dot, `Some(false)` none,
/// `None` when MailCraft has no tray icon (not running).
#[cfg(test)]
fn mail_dot() -> Option<bool> {
    read_dot(&find_item(MAIL)?)
}
/// A tray icon's largest picture: its width and ARGB32 pixels. `None` if it
/// can't be read (the icon is gone, e.g. the app restarted under a new name).
fn read_pixmap(item: &str) -> Option<(usize, Vec<u8>)> {
    let out = Command::new("/usr/bin/busctl")
        .args([
            "--user",
            "--timeout=2",
            "--json=short",
            "get-property",
            item,
            "/StatusNotifierItem",
            "org.kde.StatusNotifierItem",
            "IconPixmap",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    let best = v["data"].as_array()?.iter().max_by_key(|i| i[0].as_u64().unwrap_or(0).saturating_mul(i[1].as_u64().unwrap_or(0)))?;
    let bytes = best[2].as_array()?.iter().filter_map(|b| b.as_u64().map(|b| b as u8)).collect();
    Some((best[0].as_u64()? as usize, bytes))
}
/// Whether MailCraft's tray icon shows the red dot.
fn read_dot(item: &str) -> Option<bool> {
    Some(has_red_dot(&read_pixmap(item)?.1))
}
/// Whether ZapFast's tray icon shows unread chats (muted and archived chats
/// are not in its count). The coloured icon has the same badge shape.
fn read_whatsapp(item: &str) -> Option<bool> {
    let (size, argb) = read_pixmap(item)?;
    Some(has_badge(size, &argb))
}
/// Telegram's tray icon as "bus name/object path", or `None` when it has none.
/// Telegram registers under a plain connection name, so ask the tray itself.
fn find_telegram_item() -> Option<String> {
    let out = Command::new("/usr/bin/busctl")
        .args([
            "--user",
            "--timeout=2",
            "--json=short",
            "get-property",
            "org.kde.StatusNotifierWatcher",
            "/StatusNotifierWatcher",
            "org.kde.StatusNotifierWatcher",
            "RegisteredStatusNotifierItems",
        ])
        .output()
        .ok()?;
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    v["data"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find(|i| i.split_once('/').and_then(|(name, _)| identify(name)) == Some(TG))
        .map(String::from)
}
/// Whether a Telegram tray icon name means unread messages. The "mute" icon
/// (only muted chats unread) counts as read: those chats send no alerts.
fn telegram_unread(icon: &str) -> Option<bool> {
    icon.starts_with("org.telegram.desktop").then(|| icon.contains("-attention"))
}
fn read_telegram(item: &str) -> Option<bool> {
    let (name, path) = item.split_once('/')?;
    let out = Command::new("/usr/bin/busctl")
        .args([
            "--user",
            "--timeout=2",
            "--json=short",
            "get-property",
            name,
            &format!("/{path}"),
            "org.kde.StatusNotifierItem",
            "IconName",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    telegram_unread(v["data"].as_str()?)
}
/// The watcher looks at this pace whether a tray icon is due.
const TICK: Duration = Duration::from_secs(4);
/// How often a tray icon is read. MailCraft's picture is large (256x256, about
/// 1 MB of text from busctl), so it is read when MailCraft says it has changed,
/// and otherwise only every 15 minutes in case that was missed. The others are
/// small: every 4 s while alerts from them are held, else every 16 s.
/// An app without an icon is looked for once a minute.
fn read_every(i: usize, held: bool, found: bool) -> Duration {
    Duration::from_secs(match (i, held, found) {
        (MAIL, _, true) => 15 * 60,
        (MAIL, _, false) => 60,
        (_, true, _) => 4,
        (_, false, true) => 16,
        (_, false, false) => 60,
    })
}
/// Keep [`DOT`] up to date, so unread messages show even when their
/// notification was missed. A tray icon's name is looked up once and reused,
/// so each check is one call. A duration received from `look` asks for
/// MailCraft's icon to be read that soon.
pub fn watch_dots(look: mpsc::Receiver<Duration>) {
    let mut items: [Option<String>; MSG] = Default::default();
    let mut last: [Option<Instant>; MSG] = [None; MSG];
    let mut mail_due: Option<Instant> = None;
    loop {
        let wait = mail_due.map_or(TICK, |t| t.saturating_duration_since(Instant::now()).min(TICK));
        match look.recv_timeout(wait) {
            Ok(soon) => {
                let at = Instant::now() + soon;
                mail_due = Some(mail_due.map_or(at, |t| t.min(at)));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        for i in TRAY {
            if ENABLE.load(Ordering::Relaxed) & (1 << i) == 0 {
                last[i] = None; // read at once when it is turned on again
                if i == MAIL {
                    mail_due = None; // or the wait above would be zero, over and over
                }
                continue;
            }
            let now = Instant::now();
            let asked = i == MAIL && mail_due.is_some_and(|t| now >= t);
            let every = read_every(i, WANT_DOT[i].load(Ordering::Relaxed), items[i].is_some());
            if !asked && last[i].is_some_and(|t| now - t < every) {
                continue;
            }
            last[i] = Some(now);
            if i == MAIL {
                mail_due = None;
            }
            let read = match i {
                WA => read_whatsapp,
                TG => read_telegram,
                _ => read_dot,
            };
            let mut dot = items[i].as_deref().and_then(read);
            if dot.is_none() {
                items[i] = if i == TG { find_telegram_item() } else { find_item(i) };
                dot = items[i].as_deref().and_then(read);
            }
            let v = match dot {
                None => 0,
                Some(false) => 1,
                Some(true) => 2,
            };
            if DOT[i].swap(v, Ordering::Relaxed) != v {
                super::wake();
            }
        }
    }
}
/// How long ZapFast may take to show its badge. While its window is hidden it
/// draws the badge only in its next round, up to 30 s after the notification
/// (0.22.1), and the icon is then read every 4 s.
const LATE_BADGE: i64 = 60;
/// Seconds after a tray icon appears until "nothing unread" is trusted.
pub const SETTLED: i64 = 120;
/// Bring a key's alerts in line with a tray icon (`dot` as in [`DOT`]).
/// - Nothing unread: the alerts end, however the messages were read. The grace
///   period lets the icon change after the notification, and drops alerts that
///   come without unread messages, such as calendar reminders. It is longer for
///   ZapFast while its badge hasn't been seen since the notification.
/// - Unread but nothing counted: show one alert. The notification was missed,
///   for example because it came before the plugin started. Not if the alerts
///   were cleared on the key: then it waits until the messages have been read.
///   An app that has just started shows nothing unread until it has connected,
///   so that doesn't count as read before [`SETTLED`].
pub fn follow_icon(k: &mut Key, i: usize, dot: u8, t: i64) {
    k.since[i] = if dot == 0 { None } else { k.since[i].or(Some(t)) };
    match dot {
        1 => {
            if k.since[i].is_some_and(|s| t - s >= SETTLED) {
                k.cleared[i] = false;
            }
            let grace = if i == WA && !k.badged[i] { LATE_BADGE } else { 15 };
            if k.events[i].last().is_some_and(|&v| t - v > grace) {
                k.events[i].clear();
            }
        }
        2 if k.events[i].is_empty() && !k.cleared[i] && on(&k.s, IDS[i]) => {
            k.events[i].push(t);
            note_alert(k, i, t);
            k.badged[i] = true;
        }
        2 => k.badged[i] = true,
        _ => {}
    }
}
/// The user has seen a source's alerts: drop them until something new comes.
pub fn clear(k: &mut Key, i: usize) {
    if !k.events[i].is_empty() {
        k.events[i].clear();
        k.cleared[i] = true;
    }
}
pub fn counts(k: &Key, d: &Data) -> [usize; 4] {
    let mut c = [0; 4];
    for i in 0..MSG {
        if on(&k.s, IDS[i]) {
            c[i] = k.events[i].len();
        }
    }
    if on(&k.s, "updates") {
        c[UPD] = d.updates.unwrap_or(0);
    }
    c
}
/// How the key shows new mail (the setting `mailStyle`).
#[derive(Clone, Copy, PartialEq)]
enum MailStyle {
    /// Like the messages: a row, flashing, and a tap opens it if it is the newest.
    Row,
    /// A row that doesn't flash.
    Calm,
    /// No row: a dot in the corner.
    Dot,
    /// No row: the number in the corner.
    Count,
}
fn mail_style(k: &Key) -> MailStyle {
    match opt(&k.s, "mailStyle", "") {
        "calm" => MailStyle::Calm,
        "dot" => MailStyle::Dot,
        "count" => MailStyle::Count,
        _ => MailStyle::Row,
    }
}
/// Mail that never flashes, and that a tap opens only after the messages.
fn is_calm(k: &Key, i: usize) -> bool {
    i == MAIL && mail_style(k) != MailStyle::Row
}
/// Mail that has no row, only something in the corner.
fn in_corner(k: &Key, i: usize) -> bool {
    i == MAIL && matches!(mail_style(k), MailStyle::Dot | MailStyle::Count)
}
/// A new alert has come: flash, unless it is calm mail.
pub fn note_alert(k: &mut Key, i: usize, t: i64) {
    if !is_calm(k, i) {
        k.last_alert = t;
    }
}
fn newest(k: &Key, d: &Data, among: impl Fn(usize) -> bool) -> Option<usize> {
    let c = counts(k, d);
    (0..4).filter(|&i| c[i] > 0 && among(i)).max_by_key(|&i| match i {
        UPD => 0,
        _ if is_calm(k, i) => 1,
        _ => k.events[i].last().copied().unwrap_or(0),
    })
}
/// What a tap opens.
pub fn latest(k: &Key, d: &Data) -> Option<usize> {
    newest(k, d, |_| true)
}
/// The same among those that have a row.
fn latest_row(k: &Key, d: &Data) -> Option<usize> {
    newest(k, d, |i| !in_corner(k, i))
}
/// An update check started from the key is running (the key says "Checking").
pub static CHECKING: AtomicBool = AtomicBool::new(false);
/// A check just finished: the main loop rereads the update count at once.
pub static CHECK_DONE: AtomicBool = AtomicBool::new(false);
/// When a check from the key last failed (Unix time), or 0 if the last one worked.
static FAILED_AT: AtomicI64 = AtomicI64::new(0);
/// No check takes this long; without a limit "Checking" could stay for ever.
pub const CHECK_LIMIT: &str = "300";
/// Whether the last check from the key failed and none has worked since.
/// `checked` is when Arch-Update last finished one.
pub fn check_failed(failed_at: i64, checked: Option<i64>) -> bool {
    failed_at != 0 && checked.is_none_or(|c| c < failed_at)
}
pub fn failed_at() -> i64 {
    FAILED_AT.load(Ordering::Relaxed)
}
/// Shortest time "Checking" stays up, so a quick check is still seen.
const CHECK_SHOWN: Duration = Duration::from_millis(1500);
/// Look for new packages, app updates, or both at once.
fn check_updates(packages: bool, apps: bool) {
    if !packages && !apps || CHECKING.swap(true, Ordering::Relaxed) {
        return; // nothing to look for, or one already running
    }
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let apps = apps.then(|| std::thread::spawn(github::check));
        // The service is a oneshot, so this returns when the check has finished.
        if packages {
            let ok = Command::new("/usr/bin/timeout")
                .args([CHECK_LIMIT, "systemctl", "--user", "start", "arch-update.service"])
                .status()
                .is_ok_and(|s| s.success());
            FAILED_AT.store(if ok { 0 } else { Timestamp::now().as_second() }, Ordering::Relaxed);
        }
        if let Some(apps) = apps {
            let _ = apps.join();
        }
        std::thread::sleep(CHECK_SHOWN.saturating_sub(started.elapsed()));
        CHECKING.store(false, Ordering::Relaxed);
        CHECK_DONE.store(true, Ordering::Relaxed);
        super::wake();
    });
}
/// KDE's default terminal (System Settings → Default Applications), if set.
fn kde_terminal() -> Option<String> {
    let out = Command::new("kreadconfig6").args(["--group", "General", "--key", "TerminalApplication"]).output().ok()?;
    let t = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!t.is_empty()).then_some(t)
}
/// The command that opens Cachy-Update's updater: it lists the packages and
/// asks before installing anything.
fn update_command(terminal: Option<&str>) -> Vec<String> {
    let mut cmd: Vec<String> = terminal.unwrap_or("konsole").split_whitespace().map(String::from).collect();
    cmd.extend(["-e".into(), "arch-update".into()]);
    cmd
}
fn run_update() {
    let cmd = update_command(kde_terminal().as_deref());
    if let Ok(mut child) =
        deck_sdk::separate_command(&cmd[0]).args(&cmd[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    {
        // Reap it whenever the window is closed.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}
pub fn press(k: &mut Key, d: &mut Data, held: bool) {
    let action = if held { opt(&k.s, "hold", "clear") } else { opt(&k.s, "tap", "latest") };
    match action {
        "clear" => {
            // GitHub updates are hidden only by a press that can see them.
            // With mail in the corner, the first press clears only the mail.
            if quiet(k, d) && latest(k, d).is_none() && !github::shown(d).is_empty() {
                github::hide(d);
            }
            (0..MSG).for_each(|i| clear(k, i))
        }
        // Asked for by name: with no app updates to look for, packages also when they are off.
        "check" => check_updates((on(&k.s, "updates") || !shows_apps(k)) && !d.absent[UPD], shows_apps(k)),
        "none" => {}
        _ => {
            let n = match action {
                "wa" => Some(0),
                "tg" => Some(1),
                "mail" => Some(MAIL),
                "updates" => Some(UPD),
                _ => latest(k, d),
            };
            if let Some(i) = n {
                if i == UPD {
                    // Updates are waiting: open the updater.
                    run_update();
                    return;
                }
                if show_app(i) && on(&k.s, "ack") {
                    clear(k, i);
                }
            } else if action == "latest"
                && let Some(i) = (0..MSG).find(|&i| is_off(k, d, i))
            {
                // Nothing waiting, but an app that should be running isn't: start it.
                show_app(i);
            } else if action == "latest"
                && quiet(k, d)
                && let Some(from) = github::shown(d).first().map(|u| u.from)
            {
                github::open(from);
            } else if action == "latest" {
                // Nothing waiting: look for new updates instead.
                check_updates(on(&k.s, "updates") && !d.absent[UPD], shows_apps(k));
            }
        }
    }
}
/// Show an app: ask its launcher (the running copy brings its window back,
/// even from the tray), then have KWin raise and unminimise the window in
/// case the app only flashed it in the taskbar.
fn show_app(i: usize) -> bool {
    let (launcher, needle) = APPS[i];
    let ok = deck_sdk::separate_command("/usr/bin/gtk-launch")
        .arg(launcher)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        raise_window(needle, &pids_of(i));
    });
    ok
}
/// Running processes of a source, found by executable name.
fn pids_of(i: usize) -> Vec<u32> {
    let Ok(dir) = fs::read_dir("/proc") else { return Vec::new() };
    dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|&p| exe_name(p).as_deref().and_then(source_of) == Some(i))
        .collect()
}
/// Which message apps have a running process.
pub fn running() -> [bool; MSG] {
    let mut up = [false; MSG];
    if let Ok(dir) = fs::read_dir("/proc") {
        for pid in dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok()) {
            if let Some(i) = exe_name(pid).as_deref().and_then(source_of) {
                up[i] = true;
            }
        }
    }
    up
}
/// How long an app must be missing before the key says so: long enough for
/// logging in, and for an app that restarts itself after an update.
const OFF_AFTER: i64 = 60;
pub fn note_running(d: &mut Data, up: [bool; MSG], t: i64) {
    for i in 0..MSG {
        d.missing[i] = if up[i] { None } else { d.missing[i].or(Some(t)) };
        d.off[i] = d.missing[i].is_some_and(|since| t - since >= OFF_AFTER);
    }
}
/// Which sources' apps aren't on this computer. One that runs is here, however it was installed.
pub fn absent(up: [bool; MSG], installed: impl Fn(usize) -> bool) -> [bool; 4] {
    std::array::from_fn(|i| !up.get(i).is_some_and(|u| *u) && !installed(i))
}
/// Whether a source's launcher, or Cachy-Update's command, can be found.
pub fn installed(i: usize) -> bool {
    let list = |var: &str, default: &str| std::env::var(var).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.into());
    let home = std::env::var("HOME").unwrap_or_default();
    if i == UPD {
        return format!("{}:/usr/bin:{home}/.local/bin", list("PATH", "")).split(':').any(|d| Path::new(d).join("arch-update").is_file());
    }
    let own = list("XDG_DATA_HOME", &format!("{home}/.local/share"));
    let all = list("XDG_DATA_DIRS", "/usr/local/share:/usr/share");
    format!("{own}:{all}:/usr/share:{own}/flatpak/exports/share:/var/lib/flatpak/exports/share")
        .split(':')
        .any(|d| Path::new(d).join("applications").join(APPS[i].0).exists())
}
/// Until 1.5 this plugin's frames had slightly other colours than those of the other plugins.
pub fn shared_colours(mut s: Value) -> Value {
    let new = match s["accent"].as_str() {
        Some("#65e7bd") => "#6bdcca",
        Some("#ffba64") => "#ffbf56",
        Some("#c7a6ff") => "#c2a2ff",
        _ => return s,
    };
    s["accent"] = new.into();
    s
}
/// Whether the key should say that this source's app isn't running.
fn is_off(k: &Key, d: &Data, i: usize) -> bool {
    i < MSG && !d.absent[i] && d.off[i] && on(&k.s, IDS[i]) && on(&k.s, "off")
}
fn raise_script(needle: &str, pids: &[u32]) -> String {
    let pids = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    format!(
        r#"(function () {{
    const pids = [{pids}];
    const hit = w => pids.indexOf(w.pid) >= 0
        || (String(w.resourceClass) + " " + String(w.desktopFileName)).toLowerCase().indexOf("{needle}") >= 0;
    const w = workspace.windowList().find(w => w.normalWindow && hit(w));
    if (!w) return;
    if (w.minimized) w.minimized = false;
    workspace.activeWindow = w;
}})();
"#
    )
}
/// Run a one-off KWin script that raises the app's window (Wayland gives
/// apps no other way to do it).
pub fn raise_window(needle: &str, pids: &[u32]) {
    use std::sync::atomic::AtomicU32;
    static RUNS: AtomicU32 = AtomicU32::new(0);
    let Some(dir) = deck_sdk::runtime_dir() else { return };
    // A fresh name each time: KWin can hand back a dead copy of a reused name.
    let name = format!("deckplugins-dashboard-raise-{}-{}", std::process::id(), RUNS.fetch_add(1, Ordering::Relaxed));
    let path = dir.join(format!("{name}.js"));
    if fs::write(&path, raise_script(needle, pids)).is_ok() {
        run_script(&path, &name);
    }
    let _ = fs::remove_file(path);
}
fn run_script(path: &std::path::Path, name: &str) {
    if let Ok(names) = deck_sdk::kwin::run(&kwin, &path.to_string_lossy(), name) {
        // KWin reads and runs the file after `run` returns; unload once it has.
        std::thread::sleep(Duration::from_secs(3));
        deck_sdk::kwin::unload(&kwin, &names);
    }
}
/// A call to KWin for `deck_sdk::kwin`.
fn kwin(path: &str, interface: &str, method: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("/usr/bin/busctl");
    cmd.args(["--user", "call", "org.kde.KWin", path, interface, method]);
    if !args.is_empty() {
        cmd.arg("s".repeat(args.len())).args(args);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(busctl_value(&String::from_utf8_lossy(&out.stdout)))
}
/// What `busctl call` printed, without the type in front and the quotes: `i 2`, or `s "…"`.
fn busctl_value(out: &str) -> String {
    let value = out.trim().split_once(' ').map_or("", |(_, v)| v);
    value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value).replace("\\\"", "\"")
}
#[test]
fn reads_what_busctl_prints() {
    assert_eq!(busctl_value("i 2\n"), "2");
    assert_eq!(busctl_value("s \"<node name=\\\"Script1\\\"/>\\n\"\n"), "<node name=\"Script1\"/>\\n");
    assert_eq!(busctl_value("\n"), "");
}
/// Whether the key is in its flashing period after a new alert (it then
/// alternates every second, so the main loop redraws each second).
pub fn flashing(k: &Key, d: &Data, t: i64) -> bool {
    newest(k, d, |i| !is_calm(k, i)).is_some() && on(&k.s, "pulse") && t - k.last_alert < setting(&k.s, "flashFor", 10)
}
const OFF_COLOR: &str = "#ff7b7b";
/// The key's top line; "Alerts" when there is nothing to point out.
fn status(k: &Key, d: &Data) -> &'static str {
    let health = HEALTH.load(Ordering::Relaxed);
    if CHECKING.load(Ordering::Relaxed) {
        "Checking"
    } else if IDS[..MSG].iter().any(|id| on(&k.s, id)) && health != 1 {
        if health == 2 { "Listen error" } else { "Connecting" }
    } else if (0..MSG).any(|i| is_off(k, d, i)) {
        "Not running"
    } else if on(&k.s, "updates") && !d.absent[UPD] && d.failed {
        "Check failed"
    } else if on(&k.s, "updates") && !d.absent[UPD] && d.stale {
        "Check stale"
    } else {
        "Alerts"
    }
}
/// Whether app updates can show on this key at all.
fn shows_apps(k: &Key) -> bool {
    on(&k.s, "github") && on_false(&k.s, "hide")
}
/// The key would only say "Quiet" (mail in the corner doesn't count), so GitHub updates may use it. With *Hide
/// empty rows* off it always shows its rows and is never quiet.
fn quiet(k: &Key, d: &Data) -> bool {
    shows_apps(k) && latest_row(k, d).is_none() && status(k, d) == "Alerts"
}
pub fn draw(k: &Key, d: &Data, t: i64) -> String {
    let c = counts(k, d);
    let latest = latest_row(k, d);
    let names = ["WhatsApp", "Telegram", "Mail", "Cachy"];
    let short = ["WA", "TG", "ML", "OS"];
    let colors = ["#6bdcca", "#60bfff", "#ffbf56", "#c2a2ff"]; // Mint, Sky, Amber and Lilac of all the plugins
    let mut body = String::new();
    let mut rows: Vec<_> = (0..4)
        .filter(|&i| on(&k.s, IDS[i]) && (!d.absent[i] || c[i] > 0))
        .filter(|&i| is_off(k, d, i) || !in_corner(k, i) && (!on_false(&k.s, "hide") || c[i] > 0))
        .collect();
    let corner = if c[MAIL] > 0 && in_corner(k, MAIL) { corner(k, c[MAIL], colors[MAIL]) } else { String::new() };
    let checking = CHECKING.load(Ordering::Relaxed);
    let status = status(k, d);
    if rows.is_empty() {
        if quiet(k, d)
            && let Some(face) = github::face(d)
        {
            return on_top(face, &corner);
        }
        let none = (0..4).all(|i| d.absent[i] || !on(&k.s, IDS[i])) && !shows_apps(k);
        let word = if checking {
            "Checking"
        } else if none {
            "No apps"
        } else {
            "Quiet"
        };
        return on_top(card(status, word, "", "#6bdcca", !corner.is_empty()), &corner);
    }
    let layout = opt(&k.s, "layout", "rows");
    if layout == "focus"
        && let Some(i) = latest
    {
        rows = vec![i]
    }
    let flash = t % 2 == 0 && flashing(k, d, t);
    let accent = latest.map(|i| colors[i]).unwrap_or(if status == "Not running" { OFF_COLOR } else { "#92a5bd" });
    // A long status makes room for the corner.
    body += &txt(if corner.is_empty() || status.len() < 9 { 72 } else { 60 }, 21, 15, accent, status);
    let h = 114 / rows.len() as i32;
    for (r, i) in rows.iter().copied().enumerate() {
        let off = is_off(k, d, i) && (c[i] == 0 || in_corner(k, i));
        let color = if off {
            OFF_COLOR
        } else if c[i] == 0 {
            "#8494a9"
        } else {
            colors[i]
        };
        let y = 26 + r as i32 * h;
        let value = if off {
            "off".into()
        } else if i == UPD && d.updates.is_none() {
            "?".into()
        } else {
            c[i].min(999).to_string()
        };
        let opacity = if c[i] == 0 && !off {
            "0.06"
        } else if flash && !is_calm(k, i) {
            "0.48"
        } else {
            "0.16"
        };
        let split = layout == "tiles" && rows.len() > 1;
        let w = if split { 140 / rows.len() as i32 } else { 140 };
        let x = if split { 2 + r as i32 * w } else { 2 };
        let y = if split { 26 } else { y };
        let height = if split { 114 } else { h };
        body += &format!(r#"<rect x="{x}" y="{y}" width="{}" height="{}" rx="8" fill="{color}" opacity="{opacity}"/>"#, w - 2, height - 3);
        if split || rows.len() == 1 {
            let mid = x + w / 2;
            body += &txt(
                mid,
                59,
                if split { if rows.len() > 3 { 14 } else { 16 } } else { 21 },
                color,
                if split { short[i] } else { names[i] },
            );
            body +=
                &txt(mid, 104, if split { if value.chars().count() > 1 || rows.len() > 3 { 20 } else { 30 } } else { 38 }, "white", &value);
        } else {
            // Four rows are tighter: slightly smaller text.
            let (ns, vs) = if rows.len() > 3 { (14, 17) } else { (16, 19) };
            body += &txt(49, y + height / 2 + 5, ns, color, names[i]);
            body += &txt(115, y + height / 2 + 6, vs, "white", &value);
        }
    }
    on_top(wrap(&body), &corner)
}
/// New mail as a dot or a number in the top right corner.
fn corner(k: &Key, n: usize, color: &str) -> String {
    if mail_style(k) == MailStyle::Dot {
        return format!(r#"<circle cx="127" cy="17" r="8" fill="{color}"/>"#);
    }
    let n = if n > 9 { "9+".into() } else { n.to_string() };
    format!(
        r##"<circle cx="124" cy="19" r="14" fill="{color}"/><text x="124" y="25" font-size="17" text-anchor="middle" font-family="Noto Sans" font-weight="700" fill="#101825">{n}</text>"##
    )
}
/// Draw something over a finished picture.
fn on_top(svg: String, extra: &str) -> String {
    svg.replacen("</svg>", &format!("{extra}</svg>"), 1)
}
#[test]
fn meta_only() {
    assert_eq!(sender("mc 10 5 :1.22 kde /path org.freedesktop.Notifications Notify"), Some(":1.22"));
    assert!(sender("sig 1 1 :1.2 bus path test NameLost").is_none());
}
#[test]
fn icon_signals() {
    let line = "sig 10 5 :1.22 <none> /StatusNotifierItem org.kde.StatusNotifierItem NewIcon";
    assert_eq!(icon_sender(line), Some(":1.22"));
    assert!(sender(line).is_none());
    assert!(icon_sender(&line.replace("NewIcon", "NewToolTip")).is_none());
    assert!(icon_sender("mc 10 5 :1.22 kde /path org.freedesktop.Notifications Notify").is_none());
}
#[test]
fn how_often_icons_are_read() {
    let secs = |i, held, found| read_every(i, held, found).as_secs();
    // MailCraft's large picture stays at 15 minutes, also while mail is waiting.
    assert_eq!((secs(MAIL, false, true), secs(MAIL, true, true), secs(MAIL, true, false)), (900, 900, 60));
    for i in [WA, TG] {
        assert_eq!((secs(i, true, true), secs(i, false, true), secs(i, false, false)), (4, 16, 60));
    }
    // A mail notification must have its icon read before follow_icon may drop it.
    assert!(AFTER_NOTICE + TICK < Duration::from_secs(15));
}
#[test]
fn match_running_messengers() {
    if let Ok(ids) = std::env::var("DECK_TEST_BUS") {
        for (i, id) in ids.split(',').enumerate() {
            assert_eq!(identify(id), Some(i));
        }
    }
}
#[test]
fn sources_by_executable() {
    assert_eq!(source_of("zapfast"), Some(0));
    assert_eq!(source_of("telegram"), Some(1));
    assert_eq!(source_of("mailcraft"), Some(MAIL));
    assert_eq!(source_of("firefox"), None);
}
#[test]
fn red_dot_detection() {
    // 10x10 grey icon: no dot. Then a 3x3 red patch: dot.
    let mut icon: Vec<u8> = [255u8, 90, 90, 100].repeat(100);
    assert!(!has_red_dot(&icon));
    for p in 0..9 {
        icon[p * 4..p * 4 + 4].copy_from_slice(&[255, 230, 40, 40]);
    }
    assert!(has_red_dot(&icon));
    // Transparent red does not count.
    for p in 0..9 {
        icon[p * 4] = 0;
    }
    assert!(!has_red_dot(&icon));
}
#[test]
fn gone_tray_icon_reads_as_unknown() {
    // A remembered name whose app has quit must fail, so the watcher looks again.
    assert_eq!(read_dot("org.kde.StatusNotifierItem-1-1"), None);
}
/// `DECK_TEST_MAILDOT=0|1`: MailCraft's tray icon right now has no dot / a dot.
#[test]
fn live_mail_dot() {
    if let Ok(v) = std::env::var("DECK_TEST_MAILDOT") {
        assert_eq!(mail_dot(), Some(v == "1"));
    }
}
#[test]
fn telegram_icon_names() {
    assert_eq!(telegram_unread("org.telegram.desktop-attention-symbolic"), Some(true));
    assert_eq!(telegram_unread("org.telegram.desktop-mute-symbolic"), Some(false));
    assert_eq!(telegram_unread("org.telegram.desktop-symbolic"), Some(false));
    assert_eq!(telegram_unread("something-else"), None);
}
/// Draws ZapFast's badge the way its own code does, with a cut-out bar as the count.
#[cfg(test)]
fn add_badge(size: usize, argb: &mut [u8]) {
    let (w, r) = (size as f32, size as f32 * 0.3);
    for (i, p) in argb.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i % size) as f32 + 0.5 - (w - r), (i / size) as f32 + 0.5 - r);
        let d = x.hypot(y);
        if d < r + w / 20.0 + 0.5 {
            p[0] = ((r - d + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
            if x.abs() < w * 0.22 && y.abs() < w * 0.08 {
                p[0] = 0;
            }
        }
    }
}
#[test]
fn whatsapp_badge_detection() {
    for size in [22, 32, 48, 64] {
        // A round one-colour icon and a fully solid one: no badge until it is drawn.
        let c = size as f32 / 2.0;
        let round: Vec<u8> = (0..size * size)
            .flat_map(|i| {
                let d = ((i % size) as f32 + 0.5 - c).hypot((i / size) as f32 + 0.5 - c);
                [if d < c { 255 } else { 0 }, 255, 255, 255]
            })
            .collect();
        for mut icon in [round, vec![255; size * size * 4], vec![0; size * size * 4]] {
            assert!(!has_badge(size, &icon), "{size}");
            add_badge(size, &mut icon);
            assert!(has_badge(size, &icon), "{size}");
        }
    }
    assert!(!has_badge(0, &[]));
}
/// `DECK_TEST_WA=0|1`: ZapFast's tray icon right now shows nothing unread /
/// unread. With 0, the badge is also drawn onto the real icon and must be found.
#[test]
fn live_whatsapp() {
    if let Ok(v) = std::env::var("DECK_TEST_WA") {
        let item = find_item(WA).unwrap();
        assert_eq!(read_whatsapp(&item), Some(v == "1"));
        let (size, mut icon) = read_pixmap(&item).unwrap();
        add_badge(size, &mut icon);
        assert!(has_badge(size, &icon));
    }
}
/// `DECK_TEST_TG=0|1`: Telegram's tray icon right now shows nothing unread / unread.
#[test]
fn live_telegram() {
    if let Ok(v) = std::env::var("DECK_TEST_TG") {
        assert_eq!(read_telegram(&find_telegram_item().unwrap()), Some(v == "1"));
    }
}
/// Tests that draw the key's status line share its flags, so they take turns.
#[cfg(test)]
static FACE: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[test]
fn shows_checking_while_a_check_runs() {
    let _turn = FACE.lock().unwrap();
    let quiet = Key { s: serde_json::json!({"hide": true}), ..Default::default() };
    let d = Data { updates: Some(0), ..Default::default() };
    assert!(draw(&quiet, &d, 0).contains(">Quiet<"));
    CHECKING.store(true, Ordering::Relaxed);
    let face = draw(&quiet, &d, 0);
    CHECKING.store(false, Ordering::Relaxed);
    assert!(face.contains(">Checking<") && !face.contains(">Quiet<"));
}
#[test]
fn app_updates_need_their_source_and_room() {
    let key = |s| Key { s, ..Default::default() };
    assert!(shows_apps(&key(serde_json::json!({"hide": true}))));
    assert!(!shows_apps(&key(serde_json::json!({}))) && !shows_apps(&key(serde_json::json!({"hide": true, "github": false}))));
}
#[test]
fn update_runs_in_kde_terminal() {
    assert_eq!(update_command(Some("ghostty")), ["ghostty", "-e", "arch-update"]);
    assert_eq!(update_command(None), ["konsole", "-e", "arch-update"]);
}
#[test]
fn raise_script_matches_app() {
    let s = raise_script("mailcraft", &[42]);
    assert!(s.contains("const pids = [42];"));
    assert!(s.contains("indexOf(\"mailcraft\")"));
}
#[test]
fn launchers_are_full_file_names() {
    for (launcher, _) in APPS {
        assert!(launcher.ends_with(".desktop"), "{launcher}");
    }
}

#[test]
fn says_when_an_app_is_off() {
    let _turn = FACE.lock().unwrap();
    let mut d = Data { updates: Some(0), ..Default::default() };
    let mut k = Key { s: serde_json::json!({"hide": true}), ..Default::default() };
    HEALTH.store(1, Ordering::Relaxed);
    // Missing for less than a minute (logging in, restarting): nothing yet.
    note_running(&mut d, [true, true, false], 100);
    note_running(&mut d, [true, true, false], 159);
    assert!(!is_off(&k, &d, MAIL));
    note_running(&mut d, [true, true, false], 160);
    assert_eq!(d.off, [false, false, true]);
    let face = draw(&k, &d, 160);
    assert!(face.contains(">Not running<") && face.contains(">Mail<") && face.contains(">off<"));
    assert!(!face.contains(">WhatsApp<"));
    // Alerts that are still waiting keep their number.
    k.events[MAIL] = vec![150];
    assert!(!draw(&k, &d, 160).contains(">off<"));
    k.events[MAIL].clear();
    // Turned off in the key's settings, for all apps or by leaving mail out.
    for s in [r#"{"off": false}"#, r#"{"mail": false}"#] {
        k.s = serde_json::from_str(s).unwrap();
        assert!(!is_off(&k, &d, MAIL) && !draw(&k, &d, 160).contains(">off<"));
    }
    // Running again: gone at once, and the minute starts over.
    note_running(&mut d, [true; MSG], 170);
    note_running(&mut d, [true, true, false], 175);
    assert_eq!(d.off, [false; MSG]);
}
#[test]
fn leaves_out_apps_that_are_not_installed() {
    let _turn = FACE.lock().unwrap();
    HEALTH.store(1, Ordering::Relaxed);
    assert_eq!(absent([false, true, false], |i| i == MAIL), [true, false, false, true], "one that runs is here");
    // A computer with only Telegram, which isn't running, and no Cachy-Update.
    let mut d = Data { off: [true; MSG], stale: true, failed: true, absent: [true, false, true, true], ..Default::default() };
    let mut k = Key { s: serde_json::json!({}), ..Default::default() };
    let face = draw(&k, &d, 160);
    assert!(face.contains(">Telegram<") && face.contains(">off<") && face.contains(">Not running<"));
    assert!(!face.contains(">WhatsApp<") && !face.contains(">Mail<") && !face.contains(">Cachy<"));
    d.off = [true, false, true];
    assert!(draw(&k, &d, 160).contains(">Alerts<"), "no old check of a program that isn't there");
    // An alert still counts, wherever it came from.
    k.events[WA] = vec![150];
    assert!(draw(&k, &d, 160).contains(">WhatsApp<"));
    k.events[WA].clear();
    d.absent = [true; 4];
    assert!(draw(&k, &d, 160).contains(">No apps<"));
}
#[test]
fn frames_have_the_shared_colours() {
    let of = |c: &str| shared_colours(serde_json::json!({"accent": c, "tap": "wa"}));
    assert_eq!(of("#65e7bd"), serde_json::json!({"accent": "#6bdcca", "tap": "wa"}));
    assert_eq!(of("#60bfff")["accent"], "#60bfff");
    assert_eq!(shared_colours(serde_json::json!({})), serde_json::json!({}));
}
/// `DECK_TEST_INSTALLED=1111`: which of ZapFast, Telegram, MailCraft and Cachy-Update are on this computer.
#[test]
fn live_installed() {
    if let Ok(v) = std::env::var("DECK_TEST_INSTALLED") {
        assert_eq!([0, 1, 2, 3].map(|i| if installed(i) { '1' } else { '0' }).iter().collect::<String>(), v);
    }
}
/// `DECK_TEST_RUNNING=110`: which of ZapFast, Telegram and MailCraft run right now.
#[test]
fn live_running() {
    if let Ok(v) = std::env::var("DECK_TEST_RUNNING") {
        assert_eq!(running().map(|b| if b { '1' } else { '0' }).iter().collect::<String>(), v);
    }
}
/// `DECK_TEST_FACE=file.svg`: write the key's face with MailCraft off, to look at it.
#[test]
fn off_face() {
    let _turn = FACE.lock().unwrap();
    if let Ok(f) = std::env::var("DECK_TEST_FACE") {
        HEALTH.store(1, Ordering::Relaxed);
        let d = Data { updates: Some(0), off: [false, false, true], ..Default::default() };
        let k = Key { s: serde_json::json!({"hide": f.contains("hide")}), ..Default::default() };
        fs::write(&f, draw(&k, &d, 1)).unwrap();
    }
}
/// GitHub updates show, open and hide only on a key that would say "Quiet".
#[test]
fn github_updates_only_when_quiet() {
    let _turn = FACE.lock().unwrap();
    HEALTH.store(1, Ordering::Relaxed);
    let github = vec![github::Update { name: "PCSX2".into(), latest: "2.8".into(), from: Default::default() }];
    let mut d = Data { updates: Some(0), github, ..Default::default() };
    let mut k = Key { s: serde_json::json!({"hide": true}), ..Default::default() };
    let shows = |k: &Key, d: &Data| draw(k, d, 1).contains(">PCSX2<");
    assert!(shows(&k, &d) && !flashing(&k, &d, 1));
    // Anything else wins, and looks exactly as it does without GitHub updates.
    let same = |k: &Key, d: &mut Data| {
        let with = draw(k, d, 1);
        let kept = std::mem::take(&mut d.github);
        assert_eq!(with, draw(k, d, 1));
        d.github = kept;
    };
    k.events[TG] = vec![1];
    same(&k, &mut d);
    // Clearing the message doesn't hide the updates behind it.
    press(&mut k, &mut d, true);
    assert!(d.hidden.is_empty() && shows(&k, &d));
    d.updates = Some(3);
    same(&k, &mut d);
    d.updates = Some(0);
    d.off[MAIL] = true;
    same(&k, &mut d);
    d.off[MAIL] = false;
    d.stale = true;
    same(&k, &mut d);
    d.stale = false;
    HEALTH.store(2, Ordering::Relaxed);
    same(&k, &mut d);
    HEALTH.store(1, Ordering::Relaxed);
    for s in [r#"{"hide": true, "github": false}"#, r#"{"hide": false}"#] {
        k.s = serde_json::from_str(s).unwrap();
        same(&k, &mut d);
    }
}
#[cfg(test)]
fn mail_key(style: &str, wa: Vec<i64>, mail: Vec<i64>) -> Key {
    Key { s: serde_json::json!({"hide": true, "github": false, "mailStyle": style}), events: [wa, vec![], mail], ..Default::default() }
}
#[test]
fn calm_mail_never_flashes_and_waits_for_messages() {
    let d = Data { updates: Some(2), ..Default::default() };
    for (style, calm) in [("", false), ("calm", true), ("dot", true), ("count", true)] {
        let mut k = mail_key(style, vec![], vec![]);
        // Counted from a notification, and from the icon alone.
        k.events[MAIL].push(100);
        note_alert(&mut k, MAIL, 100);
        assert_eq!(flashing(&k, &d, 101), !calm, "{style}");
        let mut missed = mail_key(style, vec![], vec![]);
        follow_icon(&mut missed, MAIL, 2, 100);
        assert_eq!((missed.events[MAIL].len(), flashing(&missed, &d, 101)), (1, !calm), "{style}");
        // Before the system updates, but after a message, however old.
        assert_eq!(latest(&k, &d), Some(MAIL));
        k.events[WA] = vec![50];
        assert_eq!(latest(&k, &d), Some(if calm { WA } else { MAIL }), "{style}");
        // A message flashes as ever, and stops when it has been read.
        note_alert(&mut k, WA, 200);
        assert!(flashing(&k, &d, 201));
        k.events[WA].clear();
        k.events[MAIL] = vec![100];
        assert_eq!(flashing(&k, &Data::default(), 201), !calm, "{style}");
    }
}
#[test]
fn mail_in_the_corner() {
    let _turn = FACE.lock().unwrap();
    HEALTH.store(1, Ordering::Relaxed);
    let mut d = Data { updates: Some(0), ..Default::default() };
    let face = |k: &Key, d: &Data| draw(k, d, 1000);
    for (style, n, shown) in [("dot", 3, None), ("count", 1, Some(">1<")), ("count", 9, Some(">9<")), ("count", 10, Some(">9+<"))] {
        let f = face(&mail_key(style, vec![], vec![1; n]), &d);
        assert!(f.contains(">Quiet<") && !f.contains(">Mail<") && f.contains("<circle"), "{style} {n}");
        assert!(shown.is_none_or(|s| f.contains(s)), "{style} {n}");
        // Beside a message, which gets the key to itself.
        let f = face(&mail_key(style, vec![1], vec![1; n]), &d);
        assert!(f.contains(">WhatsApp<") && !f.contains(">Mail<") && f.contains("<circle"));
        assert!(!face(&mail_key(style, vec![1], vec![]), &d).contains("<circle"));
    }
    for style in ["", "calm"] {
        let f = face(&mail_key(style, vec![], vec![1; 12]), &d);
        assert!(f.contains(">Mail<") && f.contains(">12<") && !f.contains("<circle"));
    }
    // MailCraft isn't running: that is still said on its row.
    d.off[MAIL] = true;
    assert!(face(&mail_key("dot", vec![], vec![1]), &d).contains(">off<"));
    d.off[MAIL] = false;
    // Over the GitHub updates. The first press clears the mail, the next hides them.
    d.github = vec![github::Update { name: "PCSX2".into(), latest: "2.8".into(), from: Default::default() }];
    let mut k = mail_key("dot", vec![], vec![1]);
    k.s["github"] = true.into();
    let f = face(&k, &d);
    assert!(f.contains(">PCSX2<") && f.contains("<circle"));
    press(&mut k, &mut d, true);
    let f = face(&k, &d);
    assert!(f.contains(">PCSX2<") && !f.contains("<circle") && d.hidden.is_empty());
    press(&mut k, &mut d, true);
    assert!(face(&k, &d).contains(">Quiet<") && !d.hidden.is_empty());
}
/// `DECK_TEST_FACES=dir`: write faces with each mail choice, to look at them.
#[test]
fn mail_faces() {
    let _turn = FACE.lock().unwrap();
    let Ok(dir) = std::env::var("DECK_TEST_FACES") else { return };
    HEALTH.store(1, Ordering::Relaxed);
    let github = vec![github::Update { name: "PCSX2".into(), latest: "2.8".into(), from: Default::default() }];
    for style in ["row", "calm", "dot", "count"] {
        let mail = |n| vec![1; n];
        let quiet = Data { updates: Some(0), ..Default::default() };
        let stale = || Data { updates: Some(3), stale: true, ..Default::default() };
        let mut framed = mail_key(style, vec![1; 2], mail(12));
        framed.s["accent"] = "#6bdcca".into();
        let mut git = mail_key(style, vec![], mail(3));
        git.s["github"] = true.into();
        let faces = [
            ("a", mail_key(style, vec![], mail(3)), quiet),
            ("b", mail_key(style, vec![1; 2], mail(12)), stale()),
            ("c", framed, Data { updates: Some(0), ..Default::default() }),
            ("d", git, Data { updates: Some(0), github: github.clone(), ..Default::default() }),
            ("e", mail_key(style, vec![], mail(3)), Data { updates: Some(0), stale: true, ..Default::default() }),
        ];
        for (name, k, d) in faces {
            fs::write(format!("{dir}/{style}-{name}.svg"), deck_sdk::style(draw(&k, &d, 1000), &k.s)).unwrap();
        }
    }
}
