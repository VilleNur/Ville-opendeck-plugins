//! Reads system sensors straight from /proc and /sys: no extra tools needed.
//!
//! Rates and percentages are computed from the difference between two
//! samples, so the first sample after start reports zeros for those.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Debug, Default)]
pub struct Gpu {
    pub busy: f64,
    pub edge: Option<f64>,
    pub junction: Option<f64>,
    pub mem_temp: Option<f64>,
    pub power_w: Option<f64>,
    pub power_cap_w: Option<f64>,
    pub fan_rpm: Option<f64>,
    pub clock_mhz: Option<f64>,
    pub vram_used: u64,
    pub vram_total: u64,
}

#[derive(Clone, Debug)]
pub struct Battery {
    pub name: String,
    pub pct: Option<f64>,
    pub charging: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// Whether the usage and speed figures were measured. They need an earlier
    /// sample, taken long enough ago; otherwise they are zero without meaning it.
    pub measured: bool,
    pub cpu_pct: f64,
    pub cpu_temp: Option<f64>,
    pub cpu_ghz: Option<f64>,
    pub gpu: Option<Gpu>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    /// Bytes per second, summed over physical network interfaces.
    pub net_rx: f64,
    pub net_tx: f64,
    /// The interface with the most traffic.
    pub net_iface: String,
    /// Bytes per second, summed over physical disks.
    pub disk_read: f64,
    pub disk_write: f64,
    pub busiest_disk: String,
    pub nvme_temp: Option<f64>,
    pub ram_temp: Option<f64>,
    /// Apps using the most CPU (processes grouped by name), in % of the whole CPU.
    pub top: Vec<(String, f64)>,
    pub batteries: Vec<Battery>,
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn read_f64(path: impl AsRef<Path>) -> Option<f64> {
    read(path)?.parse().ok()
}

struct Hwmon {
    name: String,
    path: PathBuf,
    device: Option<PathBuf>,
}

fn hwmons() -> Vec<Hwmon> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir("/sys/class/hwmon") {
        for e in rd.flatten() {
            let path = e.path();
            let name = read(path.join("name")).unwrap_or_default();
            let device = fs::canonicalize(path.join("device")).ok();
            out.push(Hwmon { name, path, device });
        }
    }
    out
}

/// Temperature in °C from `tempN_input` whose label matches, else temp1.
fn temp_labeled(dir: &Path, labels: &[&str]) -> Option<f64> {
    for n in 1..=16 {
        if let Some(l) = read(dir.join(format!("temp{n}_label")))
            && labels.iter().any(|x| l.eq_ignore_ascii_case(x))
        {
            return read_f64(dir.join(format!("temp{n}_input"))).map(|v| v / 1000.0);
        }
    }
    None
}

#[derive(Default)]
struct Paths {
    cpu_temp: Option<(PathBuf, Vec<&'static str>)>,
    gpu_dev: Option<PathBuf>,
    gpu_hwmon: Option<PathBuf>,
    nvme: Vec<PathBuf>,
    dimms: Vec<PathBuf>,
}

fn discover() -> Paths {
    let mut p = Paths::default();
    // Discrete GPU: the amdgpu card with the most VRAM.
    let mut best: Option<(u64, PathBuf)> = None;
    if let Ok(rd) = fs::read_dir("/sys/class/drm") {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }
            let dev = e.path().join("device");
            let Some(total) = read(dev.join("mem_info_vram_total")).and_then(|s| s.parse::<u64>().ok()) else { continue };
            if best.as_ref().is_none_or(|(t, _)| total > *t) {
                best = Some((total, fs::canonicalize(&dev).unwrap_or(dev)));
            }
        }
    }
    p.gpu_dev = best.map(|b| b.1);
    for h in hwmons() {
        match h.name.as_str() {
            "k10temp" | "zenpower" => p.cpu_temp = Some((h.path, vec!["Tctl", "Tdie"])),
            "coretemp" if p.cpu_temp.is_none() => p.cpu_temp = Some((h.path, vec!["Package id 0"])),
            "amdgpu" if h.device.is_some() && h.device == p.gpu_dev => p.gpu_hwmon = Some(h.path),
            "nvme" => p.nvme.push(h.path),
            "spd5118" | "jc42" => p.dimms.push(h.path),
            _ => {}
        }
    }
    p
}

#[derive(Default, Clone, Copy)]
struct CpuTimes {
    busy: u64,
    total: u64,
}

fn cpu_times() -> CpuTimes {
    let s = read("/proc/stat").unwrap_or_default();
    let Some(line) = s.lines().next() else { return CpuTimes::default() };
    let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    // user nice system idle iowait irq softirq steal (guest is inside user).
    let total: u64 = v.iter().take(8).sum();
    let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
    CpuTimes { busy: total.saturating_sub(idle), total }
}

fn net_counters() -> HashMap<String, (u64, u64)> {
    let mut out = HashMap::new();
    for line in read("/proc/net/dev").unwrap_or_default().lines().skip(2) {
        let Some((name, rest)) = line.split_once(':') else { continue };
        let name = name.trim();
        // Physical interfaces only (they have a device); skips lo, bridges, VPNs, containers.
        if !Path::new(&format!("/sys/class/net/{name}/device")).exists() {
            continue;
        }
        let f: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        if f.len() >= 9 {
            out.insert(name.to_string(), (f[0], f[8]));
        }
    }
    out
}

fn disk_counters() -> HashMap<String, (u64, u64)> {
    let mut out = HashMap::new();
    for line in read("/proc/diskstats").unwrap_or_default().lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 10 {
            continue;
        }
        let name = f[2];
        // Whole physical disks only: not partitions, zram, loop or device-mapper.
        if !Path::new(&format!("/sys/block/{name}/device")).exists() {
            continue;
        }
        let sectors = |i: usize| f[i].parse::<u64>().unwrap_or(0);
        out.insert(name.to_string(), (sectors(5) * 512, sectors(9) * 512));
    }
    out
}

/// A process: its PID and start time (PIDs are reused).
type Proc = (u32, u64);

/// App name and CPU ticks (utime + stime) of every process.
fn proc_ticks() -> HashMap<Proc, (String, u64)> {
    let mut out = HashMap::new();
    let Ok(rd) = fs::read_dir("/proc") else { return out };
    for e in rd.flatten() {
        let fname = e.file_name();
        let Some(pid) = fname.to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(stat) = read(format!("/proc/{pid}/stat")) else { continue };
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else { continue };
        let comm = &stat[open + 1..close];
        let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        // After ")": state(0) … utime(11) stime(12) … starttime(19).
        let n = |i: usize| rest.get(i).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        out.insert((pid, n(19)), (app_name(comm), n(11) + n(12)));
    }
    out
}

/// The four apps that used the most CPU between two scans, in % of `total` ticks.
/// Each process is compared with itself before grouping: comparing the groups'
/// sums would lose an app's use whenever one of its processes ends. A process
/// that wasn't there before has done all its work since.
fn top_apps(before: &HashMap<Proc, (String, u64)>, now: &HashMap<Proc, (String, u64)>, total: u64) -> Vec<(String, f64)> {
    let mut apps: HashMap<&str, u64> = HashMap::new();
    for (id, (name, t)) in now {
        *apps.entry(name).or_default() += t.saturating_sub(before.get(id).map_or(0, |b| b.1));
    }
    let mut v: Vec<(String, f64)> =
        apps.into_iter().filter(|(_, d)| *d > 0).map(|(k, d)| (k.to_string(), d as f64 * 100.0 / total as f64)).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v.truncate(4);
    v
}

/// Group helper processes under their app: "Web Content" etc. stay as they are,
/// but "brave", "chrome_crashpad…" style names are cut at the first separator.
fn app_name(comm: &str) -> String {
    let base = comm.split([':', '/']).next().unwrap_or(comm).trim();
    if base.is_empty() { comm.to_string() } else { base.to_string() }
}

fn meminfo() -> HashMap<String, u64> {
    let mut m = HashMap::new();
    for line in read("/proc/meminfo").unwrap_or_default().lines() {
        if let Some((k, v)) = line.split_once(':')
            && let Some(n) = v.split_whitespace().next().and_then(|x| x.parse::<u64>().ok())
        {
            m.insert(k.to_string(), n * 1024);
        }
    }
    m
}

fn cpu_ghz() -> Option<f64> {
    let rd = fs::read_dir("/sys/devices/system/cpu").ok()?;
    let mut sum = 0.0;
    let mut n = 0.0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("cpu")
            && name[3..].bytes().all(|b| b.is_ascii_digit())
            && name.len() > 3
            && let Some(khz) = read_f64(e.path().join("cpufreq/scaling_cur_freq"))
        {
            sum += khz;
            n += 1.0;
        }
    }
    (n > 0.0).then_some(sum / n / 1e6)
}

/// Short device name: "G502 X LIGHTSPEED" → "G502 X", "Wacom Intuos Pro M" → "Intuos Pro M".
pub fn short_device_name(model: &str, maker: &str) -> String {
    let mut s = model.trim().to_string();
    // `get` is None where the cut would split a character, such as "ä".
    if let (Some(start), Some(rest)) = (s.get(..maker.len()), s.get(maker.len()..))
        && start.to_lowercase() == maker.to_lowercase()
    {
        s = rest.trim().to_string();
    }
    for brand in ["Wacom ", "Logitech ", "Razer ", "Corsair ", "SteelSeries "] {
        if let Some(rest) = s.strip_prefix(brand) {
            s = rest.to_string();
        }
    }
    for cut in [" LIGHTSPEED", " Lightspeed", " Wireless", " WIRELESS", " Gaming", " Mechanical", " RGB"] {
        if let Some(i) = s.find(cut) {
            s.truncate(i);
        }
    }
    s.trim().to_string()
}

fn batteries() -> Vec<Battery> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir("/sys/class/power_supply") else { return out };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if read(p.join("type")).as_deref() != Some("Battery") {
            continue;
        }
        let laptop = read(p.join("scope")).as_deref() != Some("Device");
        let model = read(p.join("model_name")).unwrap_or_default();
        let maker = read(p.join("manufacturer")).unwrap_or_default();
        let name = if laptop { "Laptop".to_string() } else { short_device_name(&model, &maker) };
        let pct = read_f64(p.join("capacity")).or_else(|| {
            // Some devices only report a level.
            match read(p.join("capacity_level"))?.as_str() {
                "Full" => Some(100.0),
                "High" => Some(80.0),
                "Normal" => Some(50.0),
                "Low" => Some(20.0),
                "Critical" => Some(5.0),
                _ => None,
            }
        });
        let charging = matches!(read(p.join("status")).as_deref(), Some("Charging") | Some("Full"));
        out.push(Battery { name: if name.is_empty() { "Device".into() } else { name }, pct, charging });
    }
    out
}

fn max_temp(dirs: &[PathBuf]) -> Option<f64> {
    dirs.iter().filter_map(|d| read_f64(d.join("temp1_input"))).map(|v| v / 1000.0).reduce(f64::max)
}

pub struct Sampler {
    paths: Paths,
    last: Option<Instant>,
    cpu: CpuTimes,
    net: HashMap<String, (u64, u64)>,
    disk: HashMap<String, (u64, u64)>,
    procs: HashMap<Proc, (String, u64)>,
    batteries: Vec<Battery>,
    batteries_at: Option<Instant>,
}

impl Sampler {
    pub fn new() -> Sampler {
        Sampler {
            paths: discover(),
            last: None,
            cpu: CpuTimes::default(),
            net: HashMap::new(),
            disk: HashMap::new(),
            procs: HashMap::new(),
            batteries: Vec::new(),
            batteries_at: None,
        }
    }

    /// Whether the per-process baseline for "Top apps" exists (it is dropped
    /// whenever a sample skips the process scan).
    pub fn has_top_baseline(&self) -> bool {
        !self.procs.is_empty()
    }

    /// Take a sample. Without `want_top` it skips the costly read of every
    /// process. The batteries and the SSD temperature are read separately.
    pub fn sample(&mut self, want_top: bool) -> Snapshot {
        let now = Instant::now();
        let dt = self.last.map(|t| now.duration_since(t).as_secs_f64()).filter(|d| *d > 0.05);
        self.last = Some(now);
        let mut s = Snapshot { measured: dt.is_some(), ..Snapshot::default() };

        let cpu = cpu_times();
        let d_total = cpu.total.saturating_sub(self.cpu.total);
        if self.cpu.total > 0 && d_total > 0 {
            s.cpu_pct = (cpu.busy.saturating_sub(self.cpu.busy)) as f64 * 100.0 / d_total as f64;
        }
        self.cpu = cpu;
        s.cpu_ghz = cpu_ghz();
        if let Some((dir, labels)) = &self.paths.cpu_temp {
            s.cpu_temp = temp_labeled(dir, labels).or_else(|| read_f64(dir.join("temp1_input")).map(|v| v / 1000.0));
        }

        if let Some(dev) = &self.paths.gpu_dev {
            let mut g = Gpu {
                busy: read_f64(dev.join("gpu_busy_percent")).unwrap_or(0.0),
                vram_used: read(dev.join("mem_info_vram_used")).and_then(|x| x.parse().ok()).unwrap_or(0),
                vram_total: read(dev.join("mem_info_vram_total")).and_then(|x| x.parse().ok()).unwrap_or(0),
                ..Gpu::default()
            };
            if let Some(h) = &self.paths.gpu_hwmon {
                g.edge = temp_labeled(h, &["edge"]);
                g.junction = temp_labeled(h, &["junction"]);
                g.mem_temp = temp_labeled(h, &["mem"]);
                g.power_w = read_f64(h.join("power1_average")).or_else(|| read_f64(h.join("power1_input"))).map(|v| v / 1e6);
                g.power_cap_w = read_f64(h.join("power1_cap")).map(|v| v / 1e6);
                g.fan_rpm = read_f64(h.join("fan1_input"));
                g.clock_mhz = read_f64(h.join("freq1_input")).map(|v| v / 1e6);
            }
            s.gpu = Some(g);
        }

        let m = meminfo();
        s.mem_total = m.get("MemTotal").copied().unwrap_or(0);
        s.mem_used = s.mem_total.saturating_sub(m.get("MemAvailable").copied().unwrap_or(0));
        s.swap_total = m.get("SwapTotal").copied().unwrap_or(0);
        s.swap_used = s.swap_total.saturating_sub(m.get("SwapFree").copied().unwrap_or(0));

        let net = net_counters();
        if let Some(dt) = dt {
            let mut best = 0.0;
            for (name, (rx, tx)) in &net {
                if let Some((prx, ptx)) = self.net.get(name) {
                    let r = rx.saturating_sub(*prx) as f64 / dt;
                    let t = tx.saturating_sub(*ptx) as f64 / dt;
                    s.net_rx += r;
                    s.net_tx += t;
                    if r + t >= best {
                        best = r + t;
                        s.net_iface = name.clone();
                    }
                }
            }
        }
        if s.net_iface.is_empty() {
            s.net_iface = net.keys().min().cloned().unwrap_or_default();
        }
        self.net = net;

        let disk = disk_counters();
        if let Some(dt) = dt {
            let mut best = 0.0;
            for (name, (r, w)) in &disk {
                if let Some((pr, pw)) = self.disk.get(name) {
                    let rr = r.saturating_sub(*pr) as f64 / dt;
                    let ww = w.saturating_sub(*pw) as f64 / dt;
                    s.disk_read += rr;
                    s.disk_write += ww;
                    if rr + ww > best {
                        best = rr + ww;
                        s.busiest_disk = name.clone();
                    }
                }
            }
        }
        self.disk = disk;

        s.ram_temp = max_temp(&self.paths.dimms);

        if want_top {
            let procs = proc_ticks();
            if !self.procs.is_empty() && d_total > 0 {
                s.top = top_apps(&self.procs, &procs, d_total);
            }
            self.procs = procs;
        } else {
            self.procs.clear();
        }
        s
    }

    /// The hottest SSD. Not part of a sample: reading it wakes a sleeping drive.
    pub fn nvme_temp(&self) -> Option<f64> {
        max_temp(&self.paths.nvme)
    }

    /// The batteries, for a page that is about to show them. They change slowly,
    /// so they are read at most every 30 s.
    pub fn batteries(&mut self) -> Vec<Battery> {
        if self.batteries_at.is_none_or(|t| t.elapsed().as_secs() >= 30) {
            self.batteries = batteries();
            self.batteries_at = Some(Instant::now());
        }
        self.batteries.clone()
    }

    #[cfg(test)]
    pub fn with_nvme(dir: PathBuf) -> Sampler {
        Sampler { paths: Paths { nvme: vec![dir], ..Paths::default() }, ..Sampler::new() }
    }

    #[cfg(test)]
    pub fn with_batteries(batteries: Vec<Battery>) -> Sampler {
        Sampler { batteries, batteries_at: Some(Instant::now()), ..Sampler::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortens_device_names() {
        assert_eq!(short_device_name("G915 TKL LIGHTSPEED Wireless RGB Mechanical Gaming Keyboard", "Logitech"), "G915 TKL");
        assert_eq!(short_device_name("G502 X LIGHTSPEED", "Logitech"), "G502 X");
        assert_eq!(short_device_name("Wacom Intuos Pro M", ""), "Intuos Pro M");
    }

    #[test]
    fn top_apps_survive_ending_processes() {
        let scan = |p: &[(u32, u64, &str, u64)]| {
            p.iter().map(|&(pid, start, name, t)| ((pid, start), (name.to_string(), t))).collect::<HashMap<_, _>>()
        };
        let before = scan(&[(1, 1, "brave", 100), (2, 1, "brave", 900), (3, 1, "idle", 50)]);
        // Brave's busy process ended, one went on, and PID 2 is now a new compiler.
        let now = scan(&[(1, 1, "brave", 130), (2, 9, "rustc", 20), (3, 1, "idle", 50)]);
        assert_eq!(top_apps(&before, &now, 100), vec![("brave".to_string(), 30.0), ("rustc".to_string(), 20.0)]);
    }

    #[test]
    fn samples_this_machine() {
        let mut s = Sampler::new();
        assert!(!s.sample(true).measured);
        assert!(!s.sample(true).measured);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let snap = s.sample(true);
        assert!(snap.measured && snap.mem_total > 0);
        assert!((0.0..=100.0).contains(&snap.cpu_pct));
    }
}
