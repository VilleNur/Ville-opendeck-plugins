//! Per-application volume through PipeWire's PulseAudio interface (`pactl`).
//!
//! `pactl` talks to pipewire-pulse, so this works on any PipeWire or
//! PulseAudio system without linking against libpulse.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::Duration;

use serde_json::Value;

/// The unit tests must never reach the real sound system.
const PACTL: &str = if cfg!(test) { "/bin/false" } else { "pactl" };

#[derive(Debug, Clone)]
pub struct Stream {
    pub index: u32,
    /// Every PID the stream can be attributed to: the client-reported
    /// `application.process.id` and the socket-credential `pipewire.sec.pid`
    /// (the host PID, which differs inside Flatpak sandboxes).
    pub pids: Vec<u32>,
    pub app_name: String,
    pub binary: String,
    pub app_id: String,
    pub icon_name: String,
    /// Volume in percent (the loudest channel).
    pub volume: u32,
    pub muted: bool,
}

pub fn list_streams() -> Vec<Stream> {
    let out = match Command::new(PACTL).args(["-f", "json", "list", "sink-inputs"]).output() {
        Ok(o) if o.status.success() => o.stdout,
        _ => return Vec::new(),
    };
    let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(&out) else { return Vec::new() };
    items.iter().filter_map(parse_stream).collect()
}

fn parse_stream(v: &Value) -> Option<Stream> {
    let index = v["index"].as_u64()? as u32;
    let props = &v["properties"];
    let prop = |k: &str| props[k].as_str().unwrap_or("").to_string();
    let mut pids = Vec::new();
    for k in ["application.process.id", "pipewire.sec.pid"] {
        if let Ok(p) = prop(k).parse::<u32>()
            && !pids.contains(&p)
        {
            pids.push(p);
        }
    }
    let volume = v["volume"]
        .as_object()
        .map(|chans| {
            chans
                .values()
                .filter_map(|c| c["value_percent"].as_str())
                .filter_map(|s| s.trim_end_matches('%').trim().parse::<u32>().ok())
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    let app_id = {
        let a = prop("pipewire.access.portal.app_id");
        if a.is_empty() { prop("application.id") } else { a }
    };
    Some(Stream {
        index,
        pids,
        app_name: prop("application.name"),
        binary: prop("application.process.binary"),
        app_id,
        icon_name: prop("application.icon_name"),
        volume,
        muted: v["mute"].as_bool().unwrap_or(false),
    })
}

pub fn set_volume(index: u32, percent: u32) {
    let _ = Command::new(PACTL)
        .args(["set-sink-input-volume", &index.to_string(), &format!("{percent}%")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn set_mute(index: u32, mute: bool) {
    let _ = Command::new(PACTL)
        .args(["set-sink-input-mute", &index.to_string(), if mute { "1" } else { "0" }])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Output (sink) or input (source) device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Output,
    Input,
}

impl DeviceKind {
    fn noun(self) -> &'static str {
        match self {
            DeviceKind::Output => "sink",
            DeviceKind::Input => "source",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Device {
    pub name: String,
    pub description: String,
    /// Short name for the strip (`node.nick`, e.g. "ALC1220 Digital").
    pub short: String,
    pub volume: u32,
    pub muted: bool,
    pub is_default: bool,
}

fn percent(v: &Value) -> u32 {
    v.as_object()
        .map(|chans| {
            chans
                .values()
                .filter_map(|c| c["value_percent"].as_str())
                .filter_map(|s| s.trim_end_matches('%').trim().parse::<u32>().ok())
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0)
}

/// Real devices of one kind (monitor sources are left out), default first.
pub fn list_devices(kind: DeviceKind) -> Vec<Device> {
    let default = Command::new(PACTL)
        .args([&format!("get-default-{}", kind.noun())])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let out = match Command::new(PACTL).args(["-f", "json", "list", &format!("{}s", kind.noun())]).output() {
        Ok(o) if o.status.success() => o.stdout,
        _ => return Vec::new(),
    };
    let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(&out) else { return Vec::new() };
    let mut devs: Vec<Device> = items
        .iter()
        .filter_map(|d| {
            let name = d["name"].as_str()?.to_string();
            if name.ends_with(".monitor") {
                return None;
            }
            Some(Device {
                is_default: name == default,
                description: d["description"].as_str().unwrap_or(&name).to_string(),
                short: d["properties"]["node.nick"].as_str().or(d["description"].as_str()).unwrap_or(&name).to_string(),
                volume: percent(&d["volume"]),
                muted: d["mute"].as_bool().unwrap_or(false),
                name,
            })
        })
        .collect();
    devs.sort_by_key(|d| !d.is_default);
    devs
}

fn pactl(args: &[&str]) {
    let _ = Command::new(PACTL).arg("--").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

pub fn set_device_volume(kind: DeviceKind, name: &str, percent: u32) {
    pactl(&[&format!("set-{}-volume", kind.noun()), name, &format!("{percent}%")]);
}

pub fn set_device_mute(kind: DeviceKind, name: &str, mute: bool) {
    pactl(&[&format!("set-{}-mute", kind.noun()), name, if mute { "1" } else { "0" }]);
}

pub fn set_default_device(kind: DeviceKind, name: &str) {
    pactl(&[&format!("set-default-{}", kind.noun()), name]);
}

/// Run `pactl subscribe` forever and call `notify` whenever a playback stream
/// or device appears, changes or goes away, or the default device changes.
pub fn watch<T: Send + 'static>(tx: Sender<T>, make: fn() -> T) {
    std::thread::Builder::new()
        .name("pactl-subscribe".into())
        .spawn(move || {
            loop {
                let mut cmd = Command::new(PACTL);
                cmd.arg("subscribe").stdout(Stdio::piped()).stderr(Stdio::null());
                deck_sdk::end_with_plugin(&mut cmd);
                if let Ok(mut child) = cmd.spawn() {
                    let stdout = child.stdout.take().unwrap();
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        // Streams, devices, and default-device changes ("server").
                        let relevant = line.contains("sink")
                            || (line.contains("source") && !line.contains("source-output"))
                            || line.contains("server");
                        if relevant && tx.send(make()).is_err() {
                            let _ = child.kill();
                            let _ = child.wait();
                            return;
                        }
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .expect("spawn pactl watcher");
}

/// Parent PID of a process, from /proc.
pub fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is in parentheses and may contain spaces; fields follow the last ')'.
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// True if `pid` is `ancestor` or one of its descendants.
pub fn is_descendant(mut pid: u32, ancestor: u32) -> bool {
    for _ in 0..64 {
        if pid == ancestor {
            return true;
        }
        match parent_pid(pid) {
            Some(p) if p > 1 && p != pid => pid = p,
            _ => return false,
        }
    }
    false
}
