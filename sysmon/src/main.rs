//! System Monitor — CPU, GPU, VRAM, RAM, network, disk, temperatures, top
//! apps and device batteries on a Stream Deck+ dial (or a key), with live
//! graphs. Pages can be switched off in the settings.
//!
//! Dial: turn to change page, press to go to the first page, tap the strip
//! for the next page, long-touch to reset the peaks.
//! Key: press for the next page, hold to reset the peaks.

mod sensors;

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use deck_sdk::{Deck, EventExt, svg_data_uri, xml_escape};
use sensors::{Sampler, Snapshot};
use serde_json::{Value, json};

const VIEWS: [&str; 10] = ["overview", "cpu", "gpu", "vram", "ram", "net", "disk", "temps", "top", "batteries"];
const HISTORY: usize = 600;
const DETAIL_LAYOUT: &str = "layouts/sysmon.json";
const ROWS_LAYOUT: &str = "layouts/sysmon-rows.json";
const LONG_PRESS: Duration = Duration::from_millis(600);

const C_CPU: &str = "#4fc3f7";
const C_GPU: &str = "#81c784";
const C_VRAM: &str = "#aed581";
const C_RAM: &str = "#ce93d8";
const C_RX: &str = "#ffb74d";
const C_TX: &str = "#4dd0e1";
const C_DISK_R: &str = "#f48fb1";
const C_DISK_W: &str = "#80cbc4";
const C_TEXT: &str = "#eef2f5";
const C_SUB: &str = "#c5d0d8";
const C_LABEL: &str = "#9fb3c2";
const C_WARN: &str = "#ffa726";
const C_HOT: &str = "#ef5350";

// ---------- history and peaks ----------

#[derive(Default)]
struct History {
    series: HashMap<&'static str, VecDeque<f64>>,
}

impl History {
    fn push(&mut self, key: &'static str, v: f64) {
        let q = self.series.entry(key).or_default();
        q.push_back(v);
        while q.len() > HISTORY {
            q.pop_front();
        }
    }
    /// Add a sample to the graphs. Usage and speeds only when they were
    /// measured, or the graph would dip to a zero that never happened.
    fn record(&mut self, s: &Snapshot) {
        if let Some(g) = &s.gpu {
            self.push("gpu", g.busy);
            if g.vram_total > 0 {
                self.push("vram", g.vram_used as f64 / g.vram_total as f64);
            }
        }
        if s.mem_total > 0 {
            self.push("ram", s.mem_used as f64 / s.mem_total as f64);
        }
        if s.measured {
            self.push("cpu", s.cpu_pct);
            self.push("rx", s.net_rx);
            self.push("tx", s.net_tx);
            self.push("read", s.disk_read);
            self.push("write", s.disk_write);
        }
    }
    fn last(&self, key: &str, n: usize) -> Vec<f64> {
        self.series.get(key).map(|q| q.iter().skip(q.len().saturating_sub(n)).copied().collect()).unwrap_or_default()
    }
}

#[derive(Default, Clone, Copy)]
struct Peaks {
    cpu: f64,
    cpu_temp: f64,
    gpu: f64,
    gpu_temp: f64,
    vram: u64,
    ram: u64,
    rx: f64,
    tx: f64,
    read: f64,
    write: f64,
}

impl Peaks {
    fn update(&mut self, s: &Snapshot) {
        self.cpu = self.cpu.max(s.cpu_pct);
        self.cpu_temp = self.cpu_temp.max(s.cpu_temp.unwrap_or(0.0));
        if let Some(g) = &s.gpu {
            self.gpu = self.gpu.max(g.busy);
            self.gpu_temp = self.gpu_temp.max(g.junction.or(g.edge).unwrap_or(0.0));
            self.vram = self.vram.max(g.vram_used);
        }
        self.ram = self.ram.max(s.mem_used);
        self.rx = self.rx.max(s.net_rx);
        self.tx = self.tx.max(s.net_tx);
        self.read = self.read.max(s.disk_read);
        self.write = self.write.max(s.disk_write);
    }
}

// ---------- settings ----------

struct Opts {
    fahrenheit: bool,
    bits: bool,
    cpu_warn: f64,
    gpu_warn: f64,
    window: usize,
}

fn num(settings: &Value, key: &str, default: f64) -> f64 {
    let v = &settings[key];
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|n| n.is_finite()).unwrap_or(default)
}

fn interval_ms(settings: &Value) -> u64 {
    num(settings, "interval", 1000.0).clamp(250.0, 5000.0) as u64
}

fn opts(settings: &Value) -> Opts {
    let interval = interval_ms(settings) as f64 / 1000.0;
    let window_s = num(settings, "window", 60.0).clamp(10.0, 600.0);
    Opts {
        fahrenheit: settings["tempUnit"].as_str() == Some("f"),
        bits: settings["netUnit"].as_str() == Some("bits"),
        cpu_warn: num(settings, "cpuWarn", 85.0),
        gpu_warn: num(settings, "gpuWarn", 95.0),
        window: ((window_s / interval).round() as usize).clamp(5, HISTORY),
    }
}

/// The view a key shows at `page` (pages wrap like the dial does).
fn on_page(settings: &Value, page: usize) -> &'static str {
    let vs = views(settings);
    vs[page % vs.len()]
}

fn views(settings: &Value) -> Vec<&'static str> {
    let chosen: Vec<&'static str> = match settings["views"].as_array() {
        Some(a) => VIEWS.iter().copied().filter(|v| a.iter().any(|x| x.as_str() == Some(v))).collect(),
        None => VIEWS.to_vec(),
    };
    if chosen.is_empty() { vec!["overview"] } else { chosen }
}

// ---------- formatting ----------

fn temp(c: Option<f64>, o: &Opts) -> String {
    match c {
        Some(c) if o.fahrenheit => format!("{:.0}°F", c * 9.0 / 5.0 + 32.0),
        Some(c) => format!("{c:.0}°C"),
        None => "–".into(),
    }
}

/// "62°" — for tight rows.
fn temp_short(c: Option<f64>, o: &Opts) -> String {
    let t = temp(c, o);
    t.trim_end_matches(['C', 'F']).to_string()
}

fn temp_color(c: Option<f64>, warn: f64) -> &'static str {
    match c {
        Some(c) if c >= warn => C_HOT,
        Some(c) if c >= warn - 10.0 => C_WARN,
        _ => C_TEXT,
    }
}

fn gb(bytes: u64) -> String {
    let g = bytes as f64 / 1024f64.powi(3);
    if g >= 100.0 { format!("{g:.0} GB") } else { format!("{g:.1} GB") }
}

fn rate(bytes_per_s: f64, bits: bool) -> String {
    let (v, units) =
        if bits { (bytes_per_s * 8.0, ["b/s", "Kb/s", "Mb/s", "Gb/s"]) } else { (bytes_per_s, ["B/s", "KB/s", "MB/s", "GB/s"]) };
    let mut v = v;
    let mut i = 0;
    while v >= 1000.0 && i < 3 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 || v >= 10.0 { format!("{v:.0} {}", units[i]) } else { format!("{v:.1} {}", units[i]) }
}

// ---------- pages ----------

struct Detail {
    title: String,
    badge: String,
    badge_color: &'static str,
    value: String,
    value_color: &'static str,
    detail: String,
    detail_color: &'static str,
    detail2: String,
    /// Main value on keys (system fonts, so arrows work there).
    key_value: Option<String>,
    /// Shorter second line for keys.
    key_detail: String,
    color: &'static str,
    series: Vec<f64>,
    series2: Option<(Vec<f64>, &'static str)>,
}

struct Row {
    label: String,
    value: String,
    frac: Option<f64>,
    color: &'static str,
    value_color: &'static str,
}

enum Page {
    Detail(Box<Detail>),
    Rows(String, Vec<Row>),
}

fn page(view: &str, s: &Snapshot, h: &History, p: &Peaks, o: &Opts) -> Page {
    let n = o.window;
    match view {
        "cpu" => {
            let load = std::fs::read_to_string("/proc/loadavg")
                .ok()
                .and_then(|l| l.split_whitespace().next().map(String::from))
                .unwrap_or_default();
            Page::Detail(Box::new(Detail {
                title: "CPU".into(),
                badge: temp(s.cpu_temp, o),
                badge_color: temp_color(s.cpu_temp, o.cpu_warn),
                value: format!("{:.0}%", s.cpu_pct),
                value_color: C_TEXT,
                detail: match s.cpu_ghz {
                    Some(g) => format!("{g:.2} GHz · load {load}"),
                    None => format!("Load {load}"),
                },
                detail_color: C_TEXT,
                key_value: None,
                detail2: format!("Peak {:.0}% · {}", p.cpu, temp(Some(p.cpu_temp), o)),
                key_detail: s.cpu_ghz.map(|g| format!("{g:.2} GHz")).unwrap_or_default(),
                color: C_CPU,
                series: h.last("cpu", n).into_iter().map(|v| v / 100.0).collect(),
                series2: None,
            }))
        }
        "gpu" => match &s.gpu {
            Some(g) => {
                let hot = g.junction.or(g.edge);
                let mut d1 = Vec::new();
                if let Some(w) = g.power_w {
                    d1.push(format!("{w:.0} W"));
                }
                if let Some(c) = g.clock_mhz {
                    d1.push(format!("{:.2} GHz", c / 1000.0));
                }
                let mut d2 = Vec::new();
                if let Some(f) = g.fan_rpm {
                    d2.push(if f < 1.0 { "Fan off".to_string() } else { format!("Fan {f:.0} rpm") });
                }
                if g.mem_temp.is_some() {
                    d2.push(format!("VRAM {}", temp(g.mem_temp, o)));
                }
                Page::Detail(Box::new(Detail {
                    title: "GPU".into(),
                    badge: temp(hot, o),
                    badge_color: temp_color(hot, o.gpu_warn),
                    value: format!("{:.0}%", g.busy),
                    value_color: C_TEXT,
                    detail: d1.join(" · "),
                    detail_color: C_TEXT,
                    key_value: None,
                    detail2: d2.join(" · "),
                    key_detail: g.power_w.map(|w| format!("{w:.0} W")).unwrap_or_default(),
                    color: C_GPU,
                    series: h.last("gpu", n).into_iter().map(|v| v / 100.0).collect(),
                    series2: None,
                }))
            }
            None => Page::Rows(
                "GPU".into(),
                vec![Row { label: "No GPU data".into(), value: String::new(), frac: None, color: C_GPU, value_color: C_SUB }],
            ),
        },
        "vram" => match &s.gpu {
            Some(g) if g.vram_total > 0 => {
                let frac = g.vram_used as f64 / g.vram_total as f64;
                Page::Detail(Box::new(Detail {
                    title: "VRAM".into(),
                    badge: format!("{:.0}%", frac * 100.0),
                    badge_color: C_SUB,
                    value: gb(g.vram_used),
                    value_color: C_TEXT,
                    detail: format!("of {}", gb(g.vram_total)),
                    detail_color: C_TEXT,
                    key_value: None,
                    detail2: format!("Peak {}", gb(p.vram)),
                    key_detail: format!("of {}", gb(g.vram_total)),
                    color: C_VRAM,
                    series: h.last("vram", n),
                    series2: None,
                }))
            }
            _ => Page::Rows(
                "VRAM".into(),
                vec![Row { label: "No GPU data".into(), value: String::new(), frac: None, color: C_VRAM, value_color: C_SUB }],
            ),
        },
        "ram" => {
            let frac = if s.mem_total > 0 { s.mem_used as f64 / s.mem_total as f64 } else { 0.0 };
            let mut d2 = vec![format!("Swap {}", gb(s.swap_used))];
            if s.ram_temp.is_some() {
                d2.push(temp(s.ram_temp, o));
            }
            Page::Detail(Box::new(Detail {
                title: "RAM".into(),
                badge: format!("{:.0}%", frac * 100.0),
                badge_color: C_SUB,
                value: gb(s.mem_used),
                value_color: C_TEXT,
                detail: format!("of {} · peak {}", gb(s.mem_total), gb(p.ram)),
                detail_color: C_TEXT,
                key_value: None,
                detail2: d2.join(" · "),
                key_detail: format!("of {}", gb(s.mem_total)),
                color: C_RAM,
                series: h.last("ram", n),
                series2: None,
            }))
        }
        "net" => {
            let rx = h.last("rx", n);
            let tx = h.last("tx", n);
            let max = rx.iter().chain(tx.iter()).copied().fold(64_000.0, f64::max);
            Page::Detail(Box::new(Detail {
                title: "Download".into(),
                badge: s.net_iface.clone(),
                badge_color: C_LABEL,
                value: rate(s.net_rx, o.bits),
                value_color: C_RX,
                detail: format!("Upload {}", rate(s.net_tx, o.bits)),
                detail_color: C_TX,
                key_value: Some(format!("↓ {}", rate(s.net_rx, o.bits))),
                detail2: format!("Peak {} / {}", rate(p.rx, o.bits), rate(p.tx, o.bits)),
                key_detail: format!("↑ {}", rate(s.net_tx, o.bits)),
                color: C_RX,
                series: rx.into_iter().map(|v| v / max).collect(),
                series2: Some((tx.into_iter().map(|v| v / max).collect(), C_TX)),
            }))
        }
        "disk" => {
            let r = h.last("read", n);
            let w = h.last("write", n);
            let max = r.iter().chain(w.iter()).copied().fold(1_000_000.0, f64::max);
            Page::Detail(Box::new(Detail {
                title: "Disk read".into(),
                badge: s.busiest_disk.clone(),
                badge_color: C_LABEL,
                value: rate(s.disk_read, false),
                value_color: C_DISK_R,
                detail: format!("Write {}", rate(s.disk_write, false)),
                detail_color: C_DISK_W,
                key_value: Some(format!("R {}", rate(s.disk_read, false))),
                detail2: format!("Peak {} / {}", rate(p.read, false), rate(p.write, false)),
                key_detail: format!("W {}", rate(s.disk_write, false)),
                color: C_DISK_R,
                series: r.into_iter().map(|v| v / max).collect(),
                series2: Some((w.into_iter().map(|v| v / max).collect(), C_DISK_W)),
            }))
        }
        "temps" => {
            let gpu_hot = s.gpu.as_ref().and_then(|g| g.junction.or(g.edge));
            let vram = s.gpu.as_ref().and_then(|g| g.mem_temp);
            let candidates = [
                ("CPU", s.cpu_temp, o.cpu_warn),
                ("GPU hot spot", gpu_hot, o.gpu_warn),
                ("SSD", s.nvme_temp, 70.0),
                ("RAM", s.ram_temp, 75.0),
                ("VRAM", vram, 95.0),
            ];
            let rows: Vec<Row> = candidates
                .into_iter()
                .filter(|(_, t, _)| t.is_some())
                .take(4)
                .map(|(label, t, warn)| {
                    let c = temp_color(t, warn);
                    Row {
                        label: label.into(),
                        value: temp(t, o),
                        frac: t.map(|v| v / 100.0),
                        color: if c == C_TEXT { C_CPU } else { c },
                        value_color: c,
                    }
                })
                .collect();
            Page::Rows("Temps".into(), rows)
        }
        "top" => {
            let top = s.top.first().map(|t| t.1).unwrap_or(1.0).max(1.0);
            let rows = if s.top.is_empty() {
                vec![Row { label: "Measuring…".into(), value: String::new(), frac: None, color: C_CPU, value_color: C_SUB }]
            } else {
                s.top
                    .iter()
                    .map(|(name, pct)| Row {
                        label: name.clone(),
                        value: format!("{pct:.1}%"),
                        frac: Some(pct / top),
                        color: C_CPU,
                        value_color: C_TEXT,
                    })
                    .collect()
            };
            Page::Rows("Top apps".into(), rows)
        }
        "batteries" => {
            let rows = if s.batteries.is_empty() {
                vec![Row { label: "No batteries".into(), value: String::new(), frac: None, color: C_GPU, value_color: C_SUB }]
            } else {
                s.batteries
                    .iter()
                    .take(4)
                    .map(|b| {
                        let color = match b.pct {
                            Some(p) if p <= 15.0 => C_HOT,
                            Some(p) if p <= 30.0 => C_WARN,
                            _ => C_GPU,
                        };
                        let value = match b.pct {
                            Some(p) => format!("{}{p:.0}%", if b.charging { "⚡" } else { "" }),
                            None => "?".into(),
                        };
                        Row {
                            label: b.name.clone(),
                            value,
                            frac: b.pct.map(|p| p / 100.0),
                            color,
                            value_color: if color == C_GPU { C_TEXT } else { color },
                        }
                    })
                    .collect()
            };
            Page::Rows("Batteries".into(), rows)
        }
        _ => {
            // Overview.
            let mut rows = vec![Row {
                label: "CPU".into(),
                value: format!("{:.0}%  {}", s.cpu_pct, temp_short(s.cpu_temp, o)),
                frac: Some(s.cpu_pct / 100.0),
                color: C_CPU,
                value_color: temp_color(s.cpu_temp, o.cpu_warn),
            }];
            if let Some(g) = &s.gpu {
                let hot = g.junction.or(g.edge);
                rows.push(Row {
                    label: "GPU".into(),
                    value: format!("{:.0}%  {}", g.busy, temp_short(hot, o)),
                    frac: Some(g.busy / 100.0),
                    color: C_GPU,
                    value_color: temp_color(hot, o.gpu_warn),
                });
            }
            let mf = if s.mem_total > 0 { s.mem_used as f64 / s.mem_total as f64 } else { 0.0 };
            rows.push(Row { label: "RAM".into(), value: gb(s.mem_used), frac: Some(mf), color: C_RAM, value_color: C_TEXT });
            if let Some(g) = s.gpu.as_ref().filter(|g| g.vram_total > 0) {
                rows.push(Row {
                    label: "VRAM".into(),
                    value: gb(g.vram_used),
                    frac: Some(g.vram_used as f64 / g.vram_total as f64),
                    color: C_VRAM,
                    value_color: C_TEXT,
                });
            }
            Page::Rows("Overview".into(), rows)
        }
    }
}

// ---------- drawing ----------

/// Area graph of 0…1 values across `w`, from `bottom` up to `height` px.
fn area(series: &[f64], w: f64, bottom: f64, height: f64, color: &str, fill: bool) -> String {
    if series.len() < 2 {
        return String::new();
    }
    let n = series.len() as f64 - 1.0;
    let pts: Vec<(f64, f64)> = series.iter().enumerate().map(|(i, v)| (i as f64 / n * w, bottom - v.clamp(0.0, 1.0) * height)).collect();
    let line: String = pts.iter().enumerate().map(|(i, (x, y))| format!("{}{x:.1} {y:.1}", if i == 0 { "M" } else { " L" })).collect();
    let mut out = String::new();
    if fill {
        out += &format!(r#"<path d="{line} L{w:.1} {bottom:.1} L0 {bottom:.1} Z" fill="{color}" fill-opacity="0.22"/>"#);
    }
    out += &format!(r#"<path d="{line}" fill="none" stroke="{color}" stroke-opacity="0.85" stroke-width="2" stroke-linejoin="round"/>"#);
    out
}

fn strip_graph(d: &Detail) -> String {
    let mut body = area(&d.series, 200.0, 100.0, 66.0, d.color, true);
    if let Some((s2, c2)) = &d.series2 {
        body += &area(s2, 200.0, 100.0, 66.0, c2, false);
    }
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100" viewBox="0 0 200 100">{body}</svg>"#)
}

/// Where the bars of a page with rows go.
struct Bars {
    /// The first row, and the distance between rows.
    top: f64,
    step: f64,
    /// The bar in its row.
    x: f64,
    offset: f64,
    w: f64,
    h: f64,
    /// Width and height of the picture.
    size: (f64, f64),
}

fn rows_bars(rows: &[Row], b: &Bars) -> String {
    let Bars { top, step, x, offset, w, h, size: (wide, total) } = *b;
    let mut body = String::new();
    for (i, r) in rows.iter().enumerate() {
        if let Some(f) = r.frac {
            let y = top + i as f64 * step + offset;
            body += &format!(r##"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="1.5" fill="#263238"/>"##);
            if f > 0.0 {
                // At least 2 px so a small value is still visible (and never a 0-width rect).
                let fw = (w * f.clamp(0.0, 1.0)).max(2.0);
                body += &format!(r#"<rect x="{x}" y="{y}" width="{fw:.1}" height="{h}" rx="1.5" fill="{}"/>"#, r.color);
            }
        }
    }
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{wide}" height="{total}" viewBox="0 0 {wide} {total}">{body}</svg>"#)
}

fn strip_feedback(page: &Page) -> (&'static str, Value) {
    match page {
        Page::Detail(d) => (
            DETAIL_LAYOUT,
            json!({
                "graph": {"value": svg_data_uri(&strip_graph(d))},
                "title": {"value": d.title, "color": d.color},
                "badge": {"value": d.badge, "color": d.badge_color},
                "value": {"value": d.value, "color": d.value_color},
                "detail": {"value": d.detail, "color": d.detail_color},
                "detail2": {"value": d.detail2},
            }),
        ),
        Page::Rows(_, rows) => {
            let mut fb = json!({"bars": {"value": svg_data_uri(&rows_bars(rows, &Bars { top: 2.0, step: 24.5, x: 8.0, offset: 20.0, w: 184.0, h: 3.0, size: (200.0, 100.0) }))}});
            for i in 0..4 {
                let (l, v, c) = rows.get(i).map(|r| (r.label.as_str(), r.value.as_str(), r.value_color)).unwrap_or(("", "", C_TEXT));
                fb[format!("l{i}")] = json!({"value": l});
                fb[format!("r{i}")] = json!({"value": v, "color": c});
            }
            (ROWS_LAYOUT, fb)
        }
    }
}

/// Font size so `s` fits `width` px (bold text ≈ 0.58 em per character).
fn fit(s: &str, base: f64, width: f64) -> f64 {
    let n = s.chars().count().max(1) as f64;
    base.min(width / (0.58 * n))
}

/// Label for a key row: as large as fits `avail` px (18 down to 14), then cut with "…".
fn key_label(label: &str, avail: f64) -> (String, f64) {
    let n = label.chars().count().max(1) as f64;
    let size = (avail / (0.58 * n)).min(18.0);
    if size >= 14.0 {
        return (label.to_string(), size);
    }
    let keep = ((avail / (0.58 * 14.0)) as usize).saturating_sub(1).max(3);
    (label.chars().take(keep).collect::<String>().trim_end().to_string() + "…", 14.0)
}

fn key_svg(page: &Page, dots: (usize, usize)) -> String {
    let t = |x: f64, y: f64, size: f64, anchor: &str, color: &str, s: &str| {
        format!(
            r#"<text x="{x}" y="{y}" font-size="{size:.1}" font-weight="700" text-anchor="{anchor}" fill="{color}">{}</text>"#,
            xml_escape(s)
        )
    };
    let mut body = String::new();
    match page {
        Page::Detail(d) => {
            body += &area(&d.series, 144.0, 144.0, 62.0, d.color, true);
            if let Some((s2, c2)) = &d.series2 {
                body += &area(s2, 144.0, 144.0, 62.0, c2, false);
            }
            // Keys say "Network"/"Disk"; the arrows/R-W in the value say the rest.
            let title = match d.title.as_str() {
                "Download" => "Network",
                "Disk read" => "Disk",
                t => t,
            };
            // Drop the badge (interface/disk name) when it would collide with the title.
            if title.chars().count() + d.badge.chars().count() <= 11 {
                body += &t(8.0, 26.0, fit(title, 21.0, 70.0), "start", d.color, title);
                body += &t(136.0, 26.0, fit(&d.badge, 21.0, 64.0), "end", d.badge_color, &d.badge);
            } else {
                body += &t(8.0, 26.0, fit(title, 21.0, 128.0), "start", d.color, title);
            }
            let v = d.key_value.as_deref().unwrap_or(&d.value);
            body += &t(72.0, 80.0, fit(v, 44.0, 132.0), "middle", d.value_color, v);
            body += &t(72.0, 112.0, fit(&d.key_detail, 20.0, 132.0), "middle", d.detail_color, &d.key_detail);
        }
        Page::Rows(title, rows) => {
            if rows.len() <= 3 {
                body += &t(72.0, 24.0, fit(title, 19.0, 130.0), "middle", C_LABEL, title);
            }
            let (top, step) = if rows.len() <= 3 { (52.0, 32.0) } else { (24.0, 33.0) };
            // One label size per page (the smallest any row needs), so rows line up.
            let shown: Vec<(&Row, f64, f64)> = rows
                .iter()
                .take(4)
                .map(|r| {
                    let vsize = fit(&r.value, 18.0, 80.0);
                    let avail = 132.0 - r.value.chars().count() as f64 * 0.58 * vsize - 12.0;
                    (r, vsize, avail)
                })
                .collect();
            let lsize = shown.iter().map(|(r, _, avail)| key_label(&r.label.replace(" hot spot", ""), *avail).1).fold(18.0, f64::min);
            for (i, (r, vsize, avail)) in shown.iter().enumerate() {
                let y = top + i as f64 * step;
                // Each row's own size is ≥ lsize, so its label (cut if needed) fits at lsize.
                let (label, _) = key_label(&r.label.replace(" hot spot", ""), *avail);
                body += &t(6.0, y, lsize, "start", C_SUB, &label);
                body += &t(138.0, y, *vsize, "end", r.value_color, &r.value);
            }
            let bars = rows_bars(rows, &Bars { top, step, x: 6.0, offset: 6.0, w: 132.0, h: 4.0, size: (144.0, 144.0) });
            body += bars.trim_start_matches(|c| c != '>').trim_start_matches('>').trim_end_matches("</svg>");
        }
    }
    // Page dots along the bottom edge.
    let (i, n) = dots;
    if n > 1 {
        let w = 6.0 * n as f64 + 4.0 * (n as f64 - 1.0);
        let x0 = 72.0 - w / 2.0;
        for k in 0..n {
            let op = if k == i { 0.9 } else { 0.25 };
            body += &format!(r##"<circle cx="{:.1}" cy="139" r="2.5" fill="#ffffff" fill-opacity="{op}"/>"##, x0 + 3.0 + k as f64 * 10.0);
        }
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144"><rect width="144" height="144" fill="#0d1117"/><g font-family="Noto Sans, Cantarell, sans-serif">{body}</g></svg>"##
    )
}

// ---------- plugin ----------

struct Instance {
    context: Value,
    controller: String,
    settings: Value,
    page: usize,
    last_input: Instant,
    last_page_change: Instant,
    press_at: Option<Instant>,
    layout: &'static str,
    last: String,
}

struct App {
    deck: Deck,
    instances: HashMap<String, Instance>,
    /// The page each key or dial was on when another profile took its place.
    left_on: HashMap<String, usize>,
    sampler: Sampler,
    snap: Snapshot,
    history: History,
    peaks: Peaks,
    last_sample: Option<Instant>,
}

impl App {
    /// Whether any key is showing this page right now. The costly read of
    /// every process for "top" only runs while it is on screen.
    fn showing(&self, view: &str) -> bool {
        self.instances.values().any(|i| on_page(&i.settings, i.page) == view)
    }

    fn sample(&mut self) {
        let top = self.showing("top");
        let mut s = self.sampler.sample(top);
        if !s.measured {
            keep_measured(&mut s, &self.snap);
        }
        self.history.record(&s);
        self.peaks.update(&s);
        self.snap = s;
        self.last_sample = Some(Instant::now());
    }

    fn render(&mut self, ctx: &str) {
        let Some(inst) = self.instances.get_mut(ctx) else { return };
        let vs = views(&inst.settings);
        inst.page %= vs.len();
        let o = opts(&inst.settings);
        if vs[inst.page] == "batteries" {
            // Here and not in `sample`, so that they are there when the page opens.
            self.snap.batteries = self.sampler.batteries();
        }
        if vs[inst.page] == "temps" && self.snap.nvme_temp.is_none() {
            // The same, once per sample.
            self.snap.nvme_temp = self.sampler.nvme_temp();
        }
        let pg = page(vs[inst.page], &self.snap, &self.history, &self.peaks, &o);
        if inst.controller == "Encoder" {
            let (layout, fb) = strip_feedback(&pg);
            if inst.layout != layout {
                self.deck.set_feedback_layout(&inst.context, layout);
                inst.layout = layout;
                inst.last.clear();
            }
            let fb = deck_sdk::strip(fb, &inst.settings);
            let sig = fb.to_string();
            if sig != inst.last {
                self.deck.set_feedback(&inst.context, fb);
                inst.last = sig;
            }
        } else {
            let svg = deck_sdk::style(key_svg(&pg, (inst.page, vs.len())), &inst.settings);
            if svg != inst.last {
                self.deck.set_image(&inst.context, &svg_data_uri(&svg));
                inst.last = svg;
            }
        }
    }

    fn render_all(&mut self) {
        let keys: Vec<String> = self.instances.keys().cloned().collect();
        for k in keys {
            self.render(&k);
        }
    }

    fn turn(&mut self, ctx: &str, delta: i64) {
        if let Some(inst) = self.instances.get_mut(ctx) {
            let n = views(&inst.settings).len() as i64;
            inst.page = (inst.page as i64 + delta).rem_euclid(n) as usize;
            inst.last_input = Instant::now();
            inst.last_page_change = Instant::now();
        }
        self.render(ctx);
    }

    fn first(&mut self, ctx: &str) {
        if let Some(inst) = self.instances.get_mut(ctx) {
            inst.page = 0;
            inst.last_input = Instant::now();
            inst.last_page_change = Instant::now();
        }
        self.render(ctx);
    }

    fn reset_peaks(&mut self, context: &Value) {
        self.peaks = Peaks::default();
        self.peaks.update(&self.snap);
        self.deck.show_ok(context);
        self.render_all();
    }

    fn handle(&mut self, ev: Value) {
        let ctx = deck_sdk::key(&ev["context"]);
        match ev.event() {
            "systemDidWakeUp" => {
                self.last_sample = None;
                self.sampler = Sampler::new();
            }
            "willAppear" => {
                let first = self.instances.is_empty();
                self.instances.insert(
                    ctx.clone(),
                    Instance {
                        context: ev.context(),
                        controller: ev.controller().to_string(),
                        settings: ev.settings(),
                        page: self.left_on.remove(&ctx).unwrap_or(0),
                        last_input: Instant::now(),
                        last_page_change: Instant::now(),
                        press_at: None,
                        layout: "",
                        last: String::new(),
                    },
                );
                if first {
                    self.sample();
                }
                self.render(&ctx);
            }
            "willDisappear" => {
                if let Some(i) = self.instances.remove(&ctx) {
                    self.left_on.insert(ctx, i.page);
                }
            }
            "didReceiveSettings" => {
                if let Some(i) = self.instances.get_mut(&ctx) {
                    i.settings = ev.settings();
                    i.last.clear();
                }
                self.render(&ctx);
            }
            "dialRotate" => self.turn(&ctx, ev["payload"]["ticks"].as_i64().unwrap_or(0)),
            "dialDown" => self.first(&ctx),
            "touchTap" => {
                if ev["payload"]["hold"].as_bool().unwrap_or(false) {
                    self.reset_peaks(&ev.context());
                } else {
                    self.turn(&ctx, 1);
                }
            }
            "keyDown" => {
                if let Some(i) = self.instances.get_mut(&ctx) {
                    i.press_at = Some(Instant::now());
                }
            }
            "keyUp" => {
                let held = self.instances.get_mut(&ctx).and_then(|i| i.press_at.take()).map(|t| t.elapsed());
                if held.is_some_and(|d| d >= LONG_PRESS) {
                    self.reset_peaks(&ev.context());
                } else {
                    self.turn(&ctx, 1);
                }
            }
            _ => {}
        }
    }

    /// How long the main loop may sleep: until the next sample or page timer is due.
    /// Input from OpenDeck wakes it earlier.
    fn next_wait(&self) -> Duration {
        let mut wait = IDLE_WAIT;
        if self.instances.is_empty() {
            return wait;
        }
        let every = Duration::from_millis(self.instances.values().map(|i| interval_ms(&i.settings)).min().unwrap_or(1000));
        wait = wait.min(self.last_sample.map_or(Duration::ZERO, |t| every.saturating_sub(t.elapsed())));
        for inst in self.instances.values() {
            let cycle = num(&inst.settings, "cycle", 0.0);
            let back = num(&inst.settings, "back", 0.0);
            if cycle > 0.0 {
                // Both the last page change and the last input must be `cycle` old.
                wait = wait.min(remaining(cycle, inst.last_page_change).max(remaining(cycle, inst.last_input)));
            } else if back > 0.0 && inst.page != 0 {
                wait = wait.min(remaining(back, inst.last_input));
            }
        }
        wait
    }

    /// Auto-cycle and auto-return, per instance.
    fn timers(&mut self) {
        let mut changed = Vec::new();
        for (k, inst) in self.instances.iter_mut() {
            let cycle = num(&inst.settings, "cycle", 0.0);
            let back = num(&inst.settings, "back", 0.0);
            let n = views(&inst.settings).len();
            if cycle > 0.0 && inst.last_page_change.elapsed().as_secs_f64() >= cycle && inst.last_input.elapsed().as_secs_f64() >= cycle {
                inst.page = (inst.page + 1) % n;
                inst.last_page_change = Instant::now();
                changed.push(k.clone());
            } else if cycle <= 0.0 && back > 0.0 && inst.page != 0 && inst.last_input.elapsed().as_secs_f64() >= back {
                inst.page = 0;
                inst.last_page_change = Instant::now();
                changed.push(k.clone());
            }
        }
        for k in changed {
            self.render(&k);
        }
    }
}

/// Show the last measured usage and speeds until there are new ones.
fn keep_measured(s: &mut Snapshot, old: &Snapshot) {
    (s.cpu_pct, s.net_rx, s.net_tx, s.disk_read, s.disk_write) = (old.cpu_pct, old.net_rx, old.net_tx, old.disk_read, old.disk_write);
    s.busiest_disk = old.busiest_disk.clone();
    if !old.net_iface.is_empty() {
        s.net_iface = old.net_iface.clone();
    }
}

/// Longest sleep of the main loop when nothing is due sooner.
const IDLE_WAIT: Duration = Duration::from_secs(5);

/// Time left until `secs` have passed since `since` (zero if already past).
fn remaining(secs: f64, since: Instant) -> Duration {
    Duration::from_secs_f64(secs.clamp(0.0, 86_400.0)).saturating_sub(since.elapsed())
}

#[test]
fn odd_numbers_and_names() {
    for bad in ["NaN", "inf", "-inf", "x"] {
        assert_eq!(num(&json!({"cycle": bad}), "cycle", 7.0), 7.0);
    }
    assert!(remaining(1e300, Instant::now()) <= Duration::from_secs(86_400));
    assert_eq!(sensors::short_device_name("Wacom Intuos Pro M", "WACOM"), "Intuos Pro M");
    // The maker's name ends in the middle of the "ä".
    assert_eq!(sensors::short_device_name("Kä 1", "Ka"), "Kä 1");
}

fn main() {
    deck_sdk::leave_plugin_dir();
    let args = deck_sdk::Args::parse();
    let (deck, rx) = match deck_sdk::connect(&args) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("failed to connect to OpenDeck: {e}");
            std::process::exit(1);
        }
    };
    let mut app = App {
        deck,
        instances: HashMap::new(),
        left_on: HashMap::new(),
        sampler: Sampler::new(),
        snap: Snapshot::default(),
        history: History::default(),
        peaks: Peaks::default(),
        last_sample: None,
    };
    loop {
        // At least 5 ms, so a timer that is due right now can't spin the loop.
        match rx.recv_timeout(app.next_wait().max(Duration::from_millis(5))) {
            Ok(ev) => app.handle(ev),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if app.instances.is_empty() {
            continue;
        }
        let every = Duration::from_millis(app.instances.values().map(|i| interval_ms(&i.settings)).min().unwrap_or(1000));
        // A page that just came into view samples at once, so "Top apps"
        // has its baseline and shows numbers one interval later.
        let needs_baseline = app.showing("top") && !app.sampler.has_top_baseline();
        if needs_baseline || app.last_sample.is_none_or(|t| t.elapsed() >= every) {
            app.sample();
            app.render_all();
        }
        app.timers();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_rates() {
        assert_eq!(rate(0.0, false), "0 B/s");
        assert_eq!(rate(1_234_567.0, false), "1.2 MB/s");
        assert_eq!(rate(12_345_678.0, false), "12 MB/s");
        assert_eq!(rate(1_250_000.0, true), "10 Mb/s");
    }

    #[test]
    fn view_filter_keeps_order_and_never_empty() {
        assert_eq!(views(&json!({"views": ["temps", "cpu"]})), vec!["cpu", "temps"]);
        assert_eq!(views(&json!({"views": []})), vec!["overview"]);
        assert_eq!(views(&json!({})).len(), VIEWS.len());
    }

    #[test]
    fn batteries_show_as_soon_as_the_page_opens() {
        let (deck, sent) = Deck::unconnected();
        let mouse = sensors::Battery { name: "Mouse".into(), pct: Some(77.0), charging: false };
        let mut app = App {
            deck,
            instances: HashMap::new(),
            left_on: HashMap::new(),
            sampler: Sampler::with_batteries(vec![mouse]),
            snap: Snapshot::default(),
            history: History::default(),
            peaks: Peaks::default(),
            last_sample: None,
        };
        let event = |name: &str| json!({"event": name, "context": "d", "payload": {"controller": "Encoder", "settings": {"views": ["cpu", "batteries"]}, "ticks": 1}});
        app.handle(event("willAppear"));
        sent.try_iter().for_each(drop);
        // Also after a sample was taken on another page.
        for _ in 0..2 {
            app.handle(event("dialRotate"));
            let page = sent.try_iter().collect::<String>();
            assert!(page.contains("Mouse") && page.contains("77%"), "{page}");
            app.handle(event("dialRotate"));
            app.sample();
            sent.try_iter().for_each(drop);
        }
        // Back from another profile, it is still on the page it was left on.
        app.handle(event("dialRotate"));
        app.handle(event("willDisappear"));
        sent.try_iter().for_each(drop);
        app.handle(event("willAppear"));
        assert!(sent.try_iter().collect::<String>().contains("Mouse"));
    }

    #[test]
    fn ssd_temperature_is_read_only_when_shown() {
        let dir = std::env::temp_dir().join(format!("sysmon-ssd-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let set = |t: &str| std::fs::write(dir.join("temp1_input"), t).unwrap();
        set("41000");
        let (deck, sent) = Deck::unconnected();
        let mut app = App {
            deck,
            instances: HashMap::new(),
            left_on: HashMap::new(),
            sampler: Sampler::with_nvme(dir.clone()),
            snap: Snapshot::default(),
            history: History::default(),
            peaks: Peaks::default(),
            last_sample: None,
        };
        let event = |name: &str| json!({"event": name, "context": "d", "payload": {"controller": "Encoder", "settings": {"views": ["cpu", "temps"]}, "ticks": 1}});
        app.handle(event("willAppear"));
        app.sample();
        app.render_all();
        assert_eq!(app.snap.nvme_temp, None);
        sent.try_iter().for_each(drop);
        // There as soon as the page opens, and new after each sample.
        app.handle(event("dialRotate"));
        let first = sent.try_iter().collect::<String>();
        set("52000");
        app.sample();
        app.render_all();
        let second = sent.try_iter().collect::<String>();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(first.contains("SSD") && first.contains("41°"), "{first}");
        assert!(second.contains("52°"), "{second}");
    }

    #[test]
    fn unmeasured_samples_leave_no_zero() {
        let mut h = History::default();
        let old = Snapshot { measured: true, cpu_pct: 40.0, net_rx: 5.0, mem_total: 2, mem_used: 1, ..Default::default() };
        h.record(&old);
        let mut s = Snapshot { mem_total: 2, mem_used: 1, ..Default::default() };
        keep_measured(&mut s, &old);
        h.record(&s);
        assert_eq!((s.cpu_pct, s.net_rx), (40.0, 5.0));
        assert_eq!((h.last("rx", 9), h.last("cpu", 9), h.last("ram", 9).len()), (vec![5.0], vec![40.0], 2));
    }

    #[test]
    fn remaining_time() {
        let t = Instant::now() - Duration::from_secs(3);
        assert!(remaining(2.0, t).is_zero());
        let left = remaining(10.0, t);
        assert!(left > Duration::from_secs(6) && left <= Duration::from_secs(7));
    }

    #[test]
    fn page_lookup_wraps() {
        let s = json!({"views": ["cpu", "top"]});
        assert_eq!(on_page(&s, 0), "cpu");
        assert_eq!(on_page(&s, 1), "top");
        assert_eq!(on_page(&s, 2), "cpu");
        assert_eq!(on_page(&json!({}), 8), "top");
    }

    #[test]
    fn temperature_colours() {
        assert_eq!(temp_color(Some(70.0), 85.0), C_TEXT);
        assert_eq!(temp_color(Some(78.0), 85.0), C_WARN);
        assert_eq!(temp_color(Some(90.0), 85.0), C_HOT);
    }
}
