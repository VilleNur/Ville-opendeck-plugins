//! The warning areas of European countries, to find the one a town is in.
//! MeteoAlarm names most areas by code (EMMA_ID) and gives no outline.
//!
//! The outlines belong to EUMETNET, so they are not in this repository: the
//! plugin downloads MeteoAlarm's geocodes file (31 MB) the first time a place
//! needs it, and keeps a simplified table (0.5 MB) in `~/.cache/deck-weather/`.
//! It looks for a newer file once a month, and when a warning has an unknown code.

use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::de::{Deserialize, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Value, json};

/// (longitude, latitude) in degrees.
pub type Point = (f64, f64);

pub struct Area {
    pub code: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub name: String,
    ring: Vec<Point>,
}

pub struct Table(Vec<Area>);

/// One outline a line: code|name|x y dx dy dx dy ..., in thousandths of a degree.
fn read(line: &str) -> Option<Area> {
    let mut parts = line.splitn(3, '|');
    let (code, name, steps) = (parts.next()?, parts.next()?, parts.next()?);
    let steps: Vec<i32> = steps.split(' ').filter_map(|n| n.parse().ok()).collect();
    let (mut x, mut y) = (0i32, 0i32);
    let ring: Vec<_> = steps
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[dx, dy]| {
            // The file may be damaged: no sum may overflow.
            (x, y) = (x.saturating_add(*dx), y.saturating_add(*dy));
            (f64::from(x) / 1000.0, f64::from(y) / 1000.0)
        })
        .collect();
    (ring.len() > 2 && code.len() >= 5 && code.is_ascii()).then(|| Area { code: code.into(), name: name.into(), ring })
}

/// Whether the point is inside the outline.
pub fn inside(ring: &[Point], (x, y): Point) -> bool {
    let mut hit = false;
    let mut last = ring.last().copied().unwrap_or_default();
    for &(x2, y2) in ring {
        let (x1, y1) = last;
        if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
            hit = !hit;
        }
        last = (x2, y2);
    }
    hit
}

/// How far the outline is from the point, in km.
fn distance(ring: &[Point], (x, y): Point) -> f64 {
    let (kx, ky) = (111.3 * y.to_radians().cos(), 111.3);
    let mut last = ring.last().copied().unwrap_or_default();
    let mut best = f64::MAX;
    for &p in ring {
        let (x1, y1) = ((last.0 - x) * kx, (last.1 - y) * ky);
        let (dx, dy) = ((p.0 - last.0) * kx, (p.1 - last.1) * ky);
        let length = dx * dx + dy * dy;
        let t = if length == 0.0 { 0.0 } else { (-(x1 * dx + y1 * dy) / length).clamp(0.0, 1.0) };
        best = best.min((x1 + t * dx).hypot(y1 + t * dy));
        last = p;
    }
    best
}

/// The outlines are only this exact, so a place this near a border gets the
/// warnings of both sides: one too many is better than one too few.
const BORDER_KM: f64 = 1.5;
/// A place outside every area (an islet such as Utö) belongs to the nearest one.
const NEAREST_KM: f64 = 100.0;

impl Table {
    fn parse(text: &str) -> Table {
        Table(text.lines().filter_map(read).collect())
    }

    /// The areas a place is in, the one it is really inside first.
    /// `country` is the first two letters of the codes.
    pub fn areas_at(&self, country: &str, at: Point) -> Vec<&Area> {
        let mut found: Vec<(f64, &Area)> = self
            .0
            .iter()
            .filter(|a| a.code.starts_with(country))
            .filter_map(|a| {
                // Most are far away, and need no exact answer.
                let (x, y) = a.ring[0];
                if (y - at.1).abs() > 8.0 || (x - at.0).abs() > 20.0 {
                    return None;
                }
                let km = if inside(&a.ring, at) { 0.0 } else { distance(&a.ring, at) };
                (km <= NEAREST_KM).then_some((km, a))
            })
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        let limit = found.first().map_or(0.0, |f| f.0.max(BORDER_KM));
        let mut list: Vec<&Area> = vec![];
        for (km, a) in found {
            if km <= limit && !list.iter().any(|b| b.code == a.code) {
                list.push(a);
            }
        }
        list
    }

    fn known(&self, code: &str) -> bool {
        self.0.iter().any(|a| a.code == code)
    }

    /// The country of a place saved without one, if it is clearly inside it.
    pub fn country_at(&self, at: Point) -> Option<&str> {
        let first = self.0.iter().find(|a| inside(&a.ring, at))?;
        // MeteoAlarm's codes use the ISO letters, also for Greece (GR).
        Some(&first.code[..2])
    }

    /// The ISO 3166-2 region of a place in Finland. Lapland and the north-east of
    /// North Ostrobothnia are split into municipalities there.
    pub fn finnish_region(&self, at: Point) -> Option<&'static str> {
        let code: u32 = self.areas_at("FI", at).first()?.code[2..].parse().ok()?;
        Some(match code {
            2..=19 | 21 | 22 | 42 => "FI-10",
            20 | 23..=25 => "FI-14",
            1 => "FI-13",
            26 => "FI-05",
            27 => "FI-15",
            28 => "FI-07",
            29 => "FI-12",
            30 => "FI-03",
            31 => "FI-17",
            32 => "FI-19",
            33 => "FI-06",
            34 => "FI-18",
            36 => "FI-09",
            37 => "FI-16",
            38 => "FI-11",
            39 => "FI-08",
            40 => "FI-02",
            41 => "FI-04",
            43 => "FI-01",
            _ => return None,
        })
    }
}

/// Sea areas have codes of their own, such as FI801 and Ireland's EI816.
/// Austria's 8xx are ordinary districts.
pub fn sea(code: &str) -> bool {
    code.len() == 5 && code.as_bytes()[2] == b'8' && !code.starts_with("AT")
}

// --- Making the table -------------------------------------------------------

/// Outlines keep this much of their shape, in degrees: about 500 m.
const TOLERANCE: f64 = 0.005;

/// Douglas-Peucker, without recursion.
fn simplify(ring: &[Point]) -> Vec<Point> {
    let square = |a: Point, b: Point| (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2);
    let last = ring.len() - 1;
    let mut keep = vec![false; ring.len()];
    // A closed ring has the same first and last point: split it at the farthest one.
    let far = (0..ring.len()).rev().max_by(|a, b| square(ring[*a], ring[0]).total_cmp(&square(ring[*b], ring[0]))).unwrap_or(0);
    (keep[0], keep[last], keep[far]) = (true, true, true);
    let mut todo = vec![(0, far), (far, last)];
    while let Some((a, b)) = todo.pop() {
        if b < a + 2 {
            continue;
        }
        let ((x1, y1), (x2, y2)) = (ring[a], ring[b]);
        let (dx, dy) = (x2 - x1, y2 - y1);
        let length = dx * dx + dy * dy;
        let (mut worst, mut at) = (-1.0, a);
        for (i, &(x, y)) in ring.iter().enumerate().take(b).skip(a + 1) {
            let t = if length == 0.0 { 0.0 } else { (((x - x1) * dx + (y - y1) * dy) / length).clamp(0.0, 1.0) };
            let d = (x - x1 - t * dx).powi(2) + (y - y1 - t * dy).powi(2);
            if d > worst {
                (worst, at) = (d, i);
            }
        }
        if worst > TOLERANCE * TOLERANCE {
            keep[at] = true;
            todo.extend([(a, at), (at, b)]);
        }
    }
    ring.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

/// The table's lines for one area of the file. Left out: Germany, which has a
/// source of its own, and sea areas.
fn lines(feature: &Value) -> Option<(String, String)> {
    let p = &feature["properties"];
    let code = p["code"].as_str()?;
    let name = p["name"]
        .as_str()
        .unwrap_or("")
        .split(|c: char| c == '|' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if code.len() < 5 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) || code.starts_with("DE") || sea(code) {
        return None;
    }
    let shape = &feature["geometry"];
    let whole = std::slice::from_ref(&shape["coordinates"]);
    let parts = if shape["type"] == "MultiPolygon" { shape["coordinates"].as_array()?.as_slice() } else { whole };
    let mut rings: Vec<Vec<(i32, i32)>> = vec![];
    for part in parts {
        // The first ring is the outline, the others are holes.
        let ring: Vec<Point> = part[0]
            .as_array()?
            .iter()
            .filter_map(|p| Some((p[0].as_f64()?, p[1].as_f64()?)))
            .filter(|p| p.0.abs() <= 180.0 && p.1.abs() <= 90.0)
            .collect();
        if ring.len() < 3 {
            continue;
        }
        let mut points: Vec<_> = simplify(&ring)
            .into_iter()
            .map(|(x, y)| ((x * 1000.0).round_ties_even() as i32, (y * 1000.0).round_ties_even() as i32))
            .collect();
        points.dedup();
        rings.push(points);
    }
    // Tiny islands go, but never the whole area.
    if rings.iter().any(|r| r.len() >= 4) {
        rings.retain(|r| r.len() >= 4);
    } else {
        let biggest = rings.iter().rev().max_by_key(|r| r.len())?.clone();
        rings = vec![biggest];
    }
    let mut text = String::new();
    for ring in rings {
        text += &format!("{code}|{name}|");
        let mut last = (0, 0);
        let steps: Vec<_> = ring
            .iter()
            .map(|p| {
                let s = format!("{} {}", p.0 - last.0, p.1 - last.1);
                last = *p;
                s
            })
            .collect();
        text += &steps.join(" ");
        text.push('\n');
    }
    Some((code.into(), text))
}

/// Reads the file as it comes, one area at a time: whole it would need hundreds
/// of megabytes of memory.
struct File(Vec<(String, String)>);
impl<'de> Deserialize<'de> for File {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<File, D::Error> {
        struct Top;
        impl<'de> Visitor<'de> for Top {
            type Value = File;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a list of areas")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<File, M::Error> {
                let mut found = vec![];
                while let Some(key) = map.next_key::<String>()? {
                    if key == "features" {
                        found = map.next_value_seed(List)?;
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(File(found))
            }
        }
        struct List;
        impl<'de> DeserializeSeed<'de> for List {
            type Value = Vec<(String, String)>;
            fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
                d.deserialize_seq(self)
            }
        }
        impl<'de> Visitor<'de> for List {
            type Value = Vec<(String, String)>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("areas")
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
                let mut found = vec![];
                while let Some(feature) = seq.next_element::<Value>()? {
                    found.extend(lines(&feature));
                }
                Ok(found)
            }
        }
        d.deserialize_map(Top)
    }
}

fn convert(file: impl Read) -> Result<String, String> {
    let File(mut areas) = serde_json::from_reader(BufReader::with_capacity(1 << 16, file)).map_err(|e| e.to_string())?;
    areas.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(areas.into_iter().map(|a| a.1).collect())
}

// --- Getting the file -------------------------------------------------------

const SITE: &str = "https://gitlab.com";
/// MeteoAlarm's "documents" project, where its Redistribution Hub links to.
const LIST: &str = "/api/v4/projects/meteoalarm-pm-group%2Fdocuments/repository/tree?per_page=100";
const FILES: &str = "/meteoalarm-pm-group/documents/-/raw/master/";
const START: &str = "MeteoAlarm_Geocodes_";
/// More than this is not the file we know (31 MB).
const LARGEST: u64 = 100 << 20;
/// Fewer areas than this is not a whole file (1472 in 2026).
#[cfg(not(test))]
const FEWEST: usize = 1000;
#[cfg(test)]
const FEWEST: usize = 5;

fn curl(url: &str, seconds: u32) -> std::process::Command {
    let mut c = crate::web::curl(url, seconds);
    c.args(["-fL", "--proto-redir", "=https", "--max-redirs", "5"]);
    deck_sdk::end_with_plugin(&mut c);
    c
}

/// The date in the name of the newest file, such as "2026_11_13".
fn newest(site: &str) -> Result<String, String> {
    let o = curl(&format!("{site}{LIST}"), 18).args(["--max-filesize", "1048576"]).output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    let list: Value = serde_json::from_slice(&o.stdout).map_err(|e| e.to_string())?;
    let date = |f: &Value| {
        let d = f["name"].as_str()?.strip_prefix(START)?.strip_suffix(".json")?;
        (d.len() == 10 && d.bytes().all(|b| b.is_ascii_digit() || b == b'_')).then(|| d.to_string())
    };
    list.as_array().and_then(|l| l.iter().filter_map(date).max()).ok_or_else(|| "no file with areas in the list".into())
}

fn download(site: &str, date: &str) -> Result<String, String> {
    let mut child = curl(&format!("{site}{FILES}{START}{date}.json"), 300)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let text = convert(child.stdout.take().ok_or("no answer from curl")?.take(LARGEST));
    // It may still be sending, if the file made no sense.
    let _ = child.kill();
    let _ = child.wait();
    let text = text?;
    let mut codes: Vec<_> = text.lines().filter_map(|l| l.split('|').next()).collect();
    codes.dedup();
    if codes.len() < FEWEST { Err(format!("only {} areas in the file", codes.len())) } else { Ok(text) }
}

fn cached(dir: &Path) -> Option<(String, PathBuf)> {
    let dates = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|f| Some(f.ok()?.file_name().to_str()?.strip_prefix("areas-")?.strip_suffix(".txt")?.to_string()));
    dates.max().map(|d| (d.clone(), dir.join(format!("areas-{d}.txt"))))
}

struct Loaded {
    table: Table,
    /// How long ago the newest file was asked about.
    age: Duration,
}

/// The table from the cache, or a newer one if `check` says to look or there is none.
fn load(site: &str, dir: &Path, check: bool) -> Result<Loaded, String> {
    let mut old = cached(dir);
    if let Some((_, path)) = &old {
        let table = std::fs::read_to_string(path).map(|t| Table::parse(&t)).unwrap_or(Table(vec![]));
        if table.0.len() < FEWEST {
            old = None; // damaged
        } else if !check {
            let age = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).unwrap_or_default();
            return Ok(Loaded { table, age });
        }
    }
    let date = newest(site)?;
    if let Some((had, path)) = &old
        && *had == date
    {
        // The file's time says when we last looked.
        let _ = std::fs::File::options().write(true).open(path).and_then(|f| f.set_modified(SystemTime::now()));
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        return Ok(Loaded { table: Table::parse(&text), age: Duration::ZERO });
    }
    let text = download(site, &date)?;
    eprintln!("Alert areas: downloaded {date}");
    let path = dir.join(format!("areas-{date}.txt"));
    let part = dir.join(format!("areas-{date}.part{}", std::process::id()));
    // Without a cache it only has to be downloaded again next time.
    if deck_sdk::private_dir(dir).and_then(|()| std::fs::write(&part, &text)).and_then(|()| std::fs::rename(&part, &path)).is_ok()
        && let Some((had, old)) = old
        && had != date
    {
        let _ = std::fs::remove_file(old);
    }
    Ok(Loaded { table: Table::parse(&text), age: Duration::ZERO })
}

// --- Keeping it -------------------------------------------------------------

const DAY: Duration = Duration::from_secs(24 * 3600);
/// Look for a newer file this often...
const CHECK_EVERY: Duration = Duration::from_secs(30 * 24 * 3600);

struct Store {
    table: Option<Arc<Table>>,
    busy: bool,
    fails: u32,
    /// Not before this; nothing if it may start at once.
    due: Option<Instant>,
    /// When the newest file was last asked about.
    checked: Option<Instant>,
}
static STORE: Mutex<Store> = Mutex::new(Store { table: None, busy: false, fails: 0, due: None, checked: None });
static NOTIFY: OnceLock<crate::Notify> = OnceLock::new();

/// `notify` is told ("areasChanged") when a download has ended.
pub fn start(notify: crate::Notify) {
    let _ = NOTIFY.set(notify);
}

/// The table, if it is here. `need` gets it.
#[cfg(not(test))]
pub fn table() -> Option<Arc<Table>> {
    STORE.lock().unwrap().table.clone()
}
#[cfg(test)]
pub fn table() -> Option<Arc<Table>> {
    static SAMPLE: std::sync::LazyLock<Arc<Table>> =
        std::sync::LazyLock::new(|| Arc::new(Table::parse(&convert(include_bytes!("../tests/areas.json").as_slice()).unwrap())));
    Some(SAMPLE.clone())
}

/// Get the table if it isn't here, or look for a newer one if it is time.
/// Costs nothing otherwise, so call it whenever a warning may need it.
pub fn need() {
    ask(CHECK_EVERY);
}
/// A warning has a code that isn't in the table: look for a newer one, but only
/// once a day, as the newest may not have it either.
pub fn look_again() {
    ask(DAY);
}
fn ask(every: Duration) {
    if cfg!(test) {
        return;
    }
    let mut s = STORE.lock().unwrap();
    let old = s.checked.is_some_and(|t| t.elapsed() > every);
    if s.busy || s.due.is_some_and(|t| Instant::now() < t) || s.table.is_some() && !old {
        return;
    }
    s.busy = true;
    let check = s.table.is_some();
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(|| load(SITE, &crate::api::cache_dir().ok_or("no home folder")?, check))
            .unwrap_or_else(|_| Err("worker failed".into()));
        let mut s = STORE.lock().unwrap();
        s.busy = false;
        match result {
            Ok(Loaded { table, age }) => {
                (s.table, s.fails, s.due) = (Some(Arc::new(table)), 0, None);
                s.checked = Instant::now().checked_sub(age).or(s.checked).or(Some(Instant::now()));
            }
            Err(e) => {
                if s.fails == 0 {
                    eprintln!("Alert areas: failed: {e}");
                }
                s.fails += 1;
                // It is a large file: don't keep a bad connection busy with it.
                s.due = Some(
                    Instant::now()
                        + Duration::from_secs(match s.fails {
                            1 => 5,
                            2 => 30,
                            3 => 120,
                            4 => 600,
                            _ => 3600,
                        }),
                );
            }
        }
        drop(s);
        if let Some(notify) = NOTIFY.get() {
            notify(json!({"event": "areasChanged"}));
        }
    });
}
/// Wait for the table. Only for threads that have nothing else to do.
pub fn wait() -> Option<Arc<Table>> {
    need();
    while table().is_none() && STORE.lock().unwrap().busy {
        std::thread::sleep(Duration::from_millis(100));
    }
    table()
}
/// The first download is still under way.
pub fn loading() -> bool {
    let s = STORE.lock().unwrap();
    s.table.is_none() && s.fails == 0 && !cfg!(test)
}
/// After the computer has slept.
pub fn woke() {
    STORE.lock().unwrap().due = None;
}
/// Whether the code is in the table. Without a table nothing can be said.
pub fn known(code: &str) -> bool {
    table().is_none_or(|t| t.known(code))
}

#[cfg(test)]
mod tests {
    use super::*;
    // tests/areas.json has squares drawn around a few towns, not MeteoAlarm's outlines.
    const SAMPLE: &str = include_str!("../tests/areas.json");

    #[test]
    fn towns_are_in_their_areas() {
        let table = table().unwrap();
        let name = |country: &str, lat, lon| table.areas_at(country, (lon, lat)).first().map(|a| a.name.clone());
        assert_eq!(name("FR", 43.949, 4.806).as_deref(), Some("Vaucluse")); // Avignon
        assert_eq!(name("AT", 47.237, 9.598).as_deref(), Some("Feldkirch")); // code 8xx, but no sea area
        // In the middle of the Atlantic, and in another country.
        assert_eq!(name("FR", 40.0, -40.0), None);
        assert_eq!(name("FR", 60.17, 24.94), None);
        assert_eq!(table.country_at((22.9, 60.4)), Some("FI"));
        assert_eq!(table.country_at((-74.0, 40.71)), None);
        assert_eq!(table.finnish_region((22.9, 60.4)), Some("FI-19"));
        // Near a border both sides count, and far out the nearest one.
        let codes = |lat, lon| table.areas_at("FR", (lon, lat)).iter().map(|a| a.code.clone()).collect::<Vec<_>>();
        assert_eq!(codes(44.0, 5.495), ["FR030", "FR031"]);
        assert_eq!(codes(44.0, 5.0), ["FR030"]);
        assert_eq!(codes(43.2, 5.0), ["FR030"]);
        assert!(sea("FI801") && sea("EI816") && !sea("AT804") && !sea("FR030") && !sea("PL2801"));
    }

    #[test]
    fn makes_the_table() {
        let text = convert(SAMPLE.as_bytes()).unwrap();
        // Sorted; no Germany, sea areas or bad entries; holes and extra points gone.
        let codes: Vec<_> = text.lines().map(|l| l.split('|').next().unwrap()).collect();
        assert_eq!(codes, ["AT804", "FI032", "FR030", "FR031", "FR031", "FR069"]);
        assert!(text.contains("FR030|Vaucluse|4500 43600 1000 0 0 700 -1000 0 0 -700\n"), "{text}");
        assert!(convert(&SAMPLE.as_bytes()[..SAMPLE.len() / 2]).is_err() && convert(b"<html>".as_slice()).is_err());
    }

    /// A site with these answers, by the end of the address. Returns the requests.
    fn serve(answers: Vec<(&'static str, Vec<u8>)>) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (site, asked) = (format!("http://{}", server.local_addr().unwrap()), Arc::new(Mutex::new(vec![])));
        let log = asked.clone();
        std::thread::spawn(move || {
            for c in server.incoming() {
                let mut c = c.unwrap();
                let head: Vec<_> =
                    BufReader::new(c.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let path = head[0].split(' ').nth(1).unwrap().to_string();
                let body = answers.iter().find(|(end, _)| path.ends_with(end)).map(|a| a.1.clone());
                log.lock().unwrap().push(path);
                let status = if body.is_some() { "200 OK" } else { "404 Not Found" };
                let body = body.unwrap_or_default();
                let _ = write!(c, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len())
                    .and_then(|()| c.write_all(&body));
            }
        });
        (site, asked)
    }
    fn list(dates: &[&str]) -> Vec<u8> {
        let mut files: Vec<_> = dates.iter().map(|d| json!({"name": format!("{START}{d}.json")})).collect();
        files.extend(
            ["README.md", "MeteoAlarm_Geocodes-Aliases_2099_01_01.csv", "MeteoAlarm_Geocodes_../../x.json"].map(|n| json!({"name": n})),
        );
        Value::from(files).to_string().into_bytes()
    }

    #[test]
    fn downloads_once_and_again_when_there_is_a_newer_file() {
        let dir = std::env::temp_dir().join(format!("deck-weather-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = || {
            std::fs::read_dir(&dir)
                .map(|d| d.map(|f| f.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let count = |asked: &Arc<Mutex<Vec<String>>>| asked.lock().unwrap().len();
        let whole = SAMPLE.as_bytes().to_vec();
        // Nothing half done is kept: no list, a broken file, a short one, an error page.
        assert!(load(&serve(vec![]).0, &dir, false).is_err());
        for bad in [whole[..whole.len() / 2].to_vec(), br#"{"features": []}"#.to_vec(), b"<html>".to_vec()] {
            assert!(load(&serve(vec![("per_page=100", list(&["2026_11_13"])), ("2026_11_13.json", bad)]).0, &dir, false).is_err());
        }
        assert!(files().is_empty());
        let (site, asked) =
            serve(vec![("per_page=100", list(&["2025_08_12", "2026_11_13", "2026_02_20"])), ("2026_11_13.json", whole.clone())]);
        assert_eq!(load(&site, &dir, false).ok().unwrap().table.0.len(), 6);
        assert_eq!((files(), count(&asked)), (vec!["areas-2026_11_13.txt".to_string()], 2));
        // From now on it comes from the cache.
        assert!(load(&site, &dir, false).is_ok() && count(&asked) == 2);
        // Looking for a newer one costs only the list.
        assert!(load(&site, &dir, true).is_ok() && count(&asked) == 3);
        // The old one stays until the new one is complete.
        let newer = |body| serve(vec![("per_page=100", list(&["2026_11_13", "2027_02_01"])), ("2027_02_01.json", body)]).0;
        assert!(load(&newer(b"{".to_vec()), &dir, true).is_err());
        assert_eq!(files(), ["areas-2026_11_13.txt"]);
        assert!(load(&newer(whole), &dir, true).is_ok());
        assert_eq!(files(), ["areas-2027_02_01.txt"]);
        // A damaged cache is replaced.
        std::fs::write(dir.join("areas-2027_02_01.txt"), "FR030|Vau").unwrap();
        assert!(load(&site, &dir, false).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Downloads the real file: cargo test -p weather -- --ignored
    #[test]
    #[ignore = "downloads 31 MB"]
    fn the_real_file() {
        let dir = std::env::temp_dir().join(format!("deck-weather-real-{}", std::process::id()));
        let start = Instant::now();
        let table = load(SITE, &dir, false).unwrap_or_else(|e| panic!("{e}")).table;
        println!("{} outlines in {:?}, kept in {}", table.0.len(), start.elapsed(), dir.display());
        assert!(table.0.len() > 1700);
        let name = |country: &str, lat, lon| table.areas_at(country, (lon, lat)).first().map(|a| a.name.clone()).unwrap_or_default();
        assert_eq!(name("FR", 43.949, 4.806), "Vaucluse"); // Avignon
        assert_eq!(name("FR", 45.764, 4.836), "Rhône"); // Lyon
        assert_eq!(name("AT", 47.237, 9.598), "Feldkirch");
        assert_eq!(name("IT", 45.464, 9.190), "Lombardia"); // Milan
        let towns = [
            (60.098, 19.934),
            (61.058, 28.189),
            (62.79, 22.84),
            (61.688, 27.273),
            (64.227, 27.728),
            (60.996, 24.464),
            (63.838, 23.13),
            (62.242, 25.748),
            (60.868, 26.704),
            (66.503, 25.729),
            (61.498, 23.76),
            (63.096, 21.616),
            (62.601, 29.764),
            (65.012, 25.469),
            (62.893, 27.678),
            (60.983, 25.662),
            (61.486, 21.798),
            (60.1699, 24.9384),
            (60.4515, 22.2687),
        ];
        for (i, (lat, lon)) in towns.into_iter().enumerate() {
            assert_eq!(table.finnish_region((lon, lat)), Some(format!("FI-{:02}", i + 1).as_str()), "{lat} {lon}");
        }
        // Kuusamo and Utsjoki have areas of their own, and Utö is an island far out.
        assert_eq!(table.finnish_region((29.19, 65.966)), Some("FI-14"));
        assert_eq!(table.finnish_region((27.03, 69.91)), Some("FI-10"));
        assert_eq!(table.finnish_region((21.37, 59.78)), Some("FI-19"));
    }
}
