//! The forecast and town search of Open-Meteo, and MET Norway's radar. None of
//! them needs a key.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::web;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Query {
    pub lat: String,
    pub lon: String,
    pub temp_unit: String, // "celsius" | "fahrenheit"
    pub wind_unit: String, // "ms" | "kmh" | "mph" | "kn"
}

#[derive(Debug, Clone, Default)]
pub struct Current {
    pub temp: f64,
    pub feels: f64,
    pub humidity: f64,
    pub is_day: bool,
    pub code: u32,
    /// Percent.
    pub clouds: Option<f64>,
    pub wind: f64,
    pub wind_dir: f64,
    pub gusts: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Hour {
    /// Local time, "YYYY-MM-DDTHH:MM".
    pub time: String,
    pub temp: f64,
    pub code: u32,
    pub pop: Option<f64>,
    pub is_day: bool,
    pub wind: f64,
    /// The strongest gust of the hour before `time`.
    pub gusts: f64,
    /// What falls in the hour before `time`, in mm.
    pub precip: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Day {
    /// Local date, "YYYY-MM-DD".
    pub date: String,
    pub code: u32,
    pub tmax: f64,
    pub tmin: f64,
    pub pop: Option<f64>,
    pub precip: f64,
    pub sunrise: String,
    pub sunset: String,
}
impl Day {
    /// Minutes between sunrise and sunset. In the far north the sun may set
    /// after midnight, and a day without night lasts from 00:00 to 00:00.
    pub fn daylight(&self) -> i64 {
        let at = |t: &str| (day_number(t), minutes_of(t));
        let ((d1, m1), (d2, m2)) = (at(&self.sunrise), at(&self.sunset));
        ((d2 - d1) * 24 * 60 + m2 - m1).clamp(0, 24 * 60)
    }
}

/// 15 minutes from the forecast, or 5 from the radar; the amounts fall during
/// the minutes *ending* at `time`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Slot {
    pub time: String,
    pub minutes: i64,
    pub precip: f64,
    pub rain: f64,
    pub snow_cm: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PrecipKind {
    Rain,
    Sleet,
    Snow,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Nowcast {
    /// Falling now and stops at this local time.
    Ending { kind: PrecipKind, at: String },
    /// Falling now and still going after so many hours, as far as is known.
    Lasting { kind: PrecipKind, hours: i64 },
    /// Dry now, starts in this many minutes, at this local time.
    Starting { kind: PrecipKind, minutes: i64, at: String },
}

#[derive(Debug, Clone, Default)]
pub struct Weather {
    pub utc_offset: i64,
    pub current: Current,
    pub hourly: Vec<Hour>,
    pub daily: Vec<Day>,
    pub quarters: Vec<Slot>,
}

impl Slot {
    /// mm per hour.
    pub fn rate(&self) -> f64 {
        self.precip * 60.0 / self.minutes.max(1) as f64
    }
    fn kind(&self) -> PrecipKind {
        match (self.snow_cm > 0.0, self.rain > 0.0) {
            (true, true) => PrecipKind::Sleet,
            (true, false) => PrecipKind::Snow,
            _ => PrecipKind::Rain,
        }
    }
}

/// 0.4 mm/h: the "you'll notice it" threshold.
pub const WET_RATE: f64 = 0.4;

impl Weather {
    /// Hourly entries from the current local hour onward.
    pub fn upcoming_hours(&self) -> &[Hour] {
        let now = local_hour_string(self.utc_offset);
        let start = self.hourly.iter().position(|h| h.time >= now).unwrap_or(self.hourly.len());
        &self.hourly[start..]
    }

    /// Rain and snow from now on: the radar's 5-minute steps as far as they
    /// reach (up to 2 hours), and the forecast's 15 minutes after that.
    pub fn upcoming_slots(&self, radar: Option<&Radar>) -> Vec<Slot> {
        let now = local_minute_string(self.utc_offset);
        let mut slots: Vec<Slot> = radar
            .iter()
            .flat_map(|r| r.steps.iter().map(move |(start, rate)| (r, *start, *rate)))
            .map(|(r, start, rate)| {
                let time = minute_string(start + 300 + self.utc_offset);
                // The radar doesn't tell rain from snow.
                let same = self.quarters.iter().find(|q| q.time >= time).filter(|q| q.precip > 0.0);
                let kind = same.map_or(r.kind, Slot::kind);
                let precip = rate / 12.0;
                let part = |on: bool| if on { precip } else { 0.0 };
                Slot { time, minutes: 5, precip, rain: part(kind != PrecipKind::Snow), snow_cm: part(kind != PrecipKind::Rain) }
            })
            .filter(|s| s.time > now)
            .collect();
        let end = slots.last().map(|s| s.time.clone()).unwrap_or_default();
        for q in self.quarters.iter().filter(|q| q.time > now && q.time > end) {
            let mut q = q.clone();
            if !end.is_empty() {
                // One that the radar covers in part.
                let left = minutes_between(&end, &q.time).clamp(1, q.minutes);
                let part = left as f64 / q.minutes as f64;
                q.minutes = left;
                for v in [&mut q.precip, &mut q.rain, &mut q.snow_cm] {
                    *v *= part;
                }
            }
            slots.push(q);
        }
        slots
    }

    /// For how many of the next 3 hours rain is known by the minute. Fewer when the
    /// forecast is old and nothing newer could be downloaded.
    pub fn known_hours(&self, radar: Option<&Radar>) -> i64 {
        let now = local_minute_string(self.utc_offset);
        let end = self.upcoming_slots(radar).last().map_or(0, |s| minutes_between(&now, &s.time));
        ((end + 15) / 60).clamp(0, 3)
    }

    /// Rain or snow of at least `rate` mm/h starting or stopping within the next
    /// 3 hours.
    pub fn nowcast(&self, radar: Option<&Radar>, rate: f64) -> Option<Nowcast> {
        let mut slots = self.upcoming_slots(radar);
        let now = local_minute_string(self.utc_offset);
        slots.retain(|s| minutes_between(&now, &s.time) <= 180);
        let wet = steady(&slots, rate);
        let first = wet.iter().position(|w| *w)?;
        let hhmm = |t: &str| t.get(11..16).unwrap_or("").to_string();
        if first == 0 {
            // It stops when the last wet slot ends.
            let kind = slots[0].kind();
            return Some(match wet.iter().position(|w| !w) {
                Some(i) => Nowcast::Ending { kind, at: hhmm(&slots[i - 1].time) },
                None => Nowcast::Lasting { kind, hours: self.known_hours(radar).max(1) },
            });
        }
        // The slot before it ends when this one starts.
        let start = &slots[first - 1].time;
        Some(Nowcast::Starting { kind: slots[first].kind(), minutes: minutes_between(&now, start).max(5), at: hhmm(start) })
    }

    /// The weather now. The forecast is often wrong about whether it rains at this
    /// very moment, so where there is radar, that decides.
    pub fn code_now(&self, radar: Option<&Radar>, rate: f64) -> u32 {
        let code = self.current.code;
        if radar.is_none() || fall(code) == Fall::Thunder {
            return code;
        }
        let slots = self.upcoming_slots(radar);
        let Some(first) = slots.first().filter(|s| s.minutes == 5) else { return code };
        let wet = steady(&slots, rate.min(WET_RATE))[0];
        match (wet, fall(code)) {
            (true, Fall::None | Fall::Fog) => first.kind().code(slots.iter().take(2).map(Slot::rate).fold(0.0, f64::max)),
            (false, Fall::Rain | Fall::Snow | Fall::Freezing) => match self.current.clouds {
                Some(c) if c < 12.0 => 0,
                Some(c) if c < 37.0 => 1,
                Some(c) if c < 80.0 => 2,
                _ => 3,
            },
            _ => code,
        }
    }

    /// The weather of a coming hour. Rain and snow in the forecast don't count when
    /// the radar reaches over the whole hour and sees none. For light rain or snow half
    /// the hour is enough, if the 15-minute forecast has the rest dry.
    pub fn code_in(&self, h: &Hour, radar: Option<&Radar>, rate: f64) -> u32 {
        let (Some(r), Some(start)) = (radar, unix_time(&h.time, self.utc_offset)) else { return h.code };
        let light = matches!(h.code, 51 | 53 | 61 | 71 | 77 | 80 | 85);
        let seen = r.steps.last().is_some_and(|(at, _)| at + 300 >= start + if light { 1800 } else { 3600 });
        if !seen || !matches!(fall(h.code), Fall::Rain | Fall::Snow | Fall::Freezing) {
            return h.code;
        }
        let slots = self.upcoming_slots(radar);
        let wet = steady(&slots, rate.min(WET_RATE));
        let (from, to) = (minute_string(start + self.utc_offset), minute_string(start + 3600 + self.utc_offset));
        if slots.iter().zip(wet).any(|(s, wet)| wet && s.time > from && s.time <= to) { h.code } else { 3 }
    }

    /// Whether the forecast has rain or snow in the hours that the radar can see.
    pub fn falls_soon(&self) -> bool {
        let falls = |code| matches!(fall(code), Fall::Rain | Fall::Snow | Fall::Freezing);
        falls(self.current.code) || self.upcoming_hours().iter().take(3).any(|h| falls(h.code))
    }

    /// The hour a local time belongs to.
    pub fn hour_at(&self, time: &str) -> Option<&Hour> {
        self.hourly.iter().rev().find(|h| h.time.as_str() <= time).or(self.hourly.first())
    }

    /// The next real change of weather within so many hours: rain, snow, fog or
    /// thunder that comes or goes, or a clear sky that clouds over.
    pub fn next_change(&self, radar: Option<&Radar>, rate: f64, hours: i64) -> Option<Change> {
        let now = local_minute_string(self.utc_offset);
        let code = self.code_now(radar, rate);
        let in_minutes = |m: i64| minute_string(now_secs() + self.utc_offset + m * 60);
        // Rain and snow of the next hours are known more exactly than by the hour.
        let nowcast = self.nowcast(radar, rate);
        let soon = match &nowcast {
            Some(Nowcast::Starting { kind, minutes, .. }) if !wet(code) => {
                let time = in_minutes(*minutes);
                let hour = self.hour_at(&time).map_or(0, |h| h.code);
                Some((time, if wet(hour) { hour } else { kind.code(1.0) }))
            }
            Some(Nowcast::Ending { at, .. }) if wet(code) => {
                let time = in_minutes((minutes_of(&format!("{}{at}", &now[..11])) - minutes_of(&now)).rem_euclid(24 * 60));
                let dry = self.hourly.iter().find(|h| h.time >= time).map(|h| h.code).filter(|c| !wet(*c));
                Some((time, dry.unwrap_or(3)))
            }
            _ => None,
        };
        let known = self.quarters.last().map_or(0, |q| minutes_between(&now, &q.time)).min(180);
        let later = self.hourly.iter().find(|h| {
            let minutes = minutes_between(&now, &h.time);
            let b = fall(h.code);
            // Whether it falls has been settled above.
            let settled = minutes <= known && (wet(code) != wet(h.code) && b != Fall::Thunder && b != Fall::Freezing);
            minutes > 0 && minutes <= hours * 60 && changed(code, h.code) && !settled
        });
        let later = later.map(|h| (h.time.clone(), h.code));
        let by_radar = soon.is_some() && later.as_ref().is_none_or(|l| soon.as_ref().unwrap().0 <= l.0);
        let (time, code) = if by_radar { soon } else { later }?;
        Some(Change { time, code, nowcast: nowcast.filter(|_| by_radar) })
    }

    /// When what a change brings ends, if that is within 24 hours of its start.
    pub fn lasts_until(&self, c: &Change, radar: Option<&Radar>, rate: f64) -> Option<String> {
        self.first_hour(c, |h| changed(c.code, self.code_in(h, radar, rate)))
    }

    /// When rain or snow comes back after a change that ended it, within 24 hours.
    /// Clouds and fog don't end a dry spell.
    pub fn dry_until(&self, c: &Change, radar: Option<&Radar>, rate: f64) -> Option<String> {
        let slots = self.upcoming_slots(radar);
        let start = |s: &Slot| Some(minute_string(unix_time(&s.time, 0)? - s.minutes * 60));
        let soon = slots.iter().zip(steady(&slots, rate)).filter(|(_, wet)| *wet).filter_map(|(s, _)| start(s)).find(|t| *t >= c.time);
        let later = self.first_hour(c, |h| wet(self.code_in(h, radar, rate)));
        // Both, or the earlier one. Times are text that sorts.
        soon.into_iter().chain(later).min()
    }
    fn first_hour(&self, c: &Change, ends: impl Fn(&Hour) -> bool) -> Option<String> {
        let mut hours = self.hourly.iter().filter(|h| h.time > c.time).take_while(|h| minutes_between(&c.time, &h.time) <= 24 * 60);
        hours.find(|h| ends(h)).map(|h| h.time.clone())
    }

    /// How many mm fall from one time to another, or in the 24 hours after it.
    pub fn falls_between(&self, from: &str, to: Option<&str>) -> f64 {
        let inside = |h: &&Hour| h.time.as_str() > from && to.map_or(minutes_between(from, &h.time) <= 24 * 60, |to| h.time.as_str() <= to);
        self.hourly.iter().filter(inside).map(|h| h.precip).sum()
    }

    /// Daily entries from today onward.
    pub fn upcoming_days(&self) -> &[Day] {
        let today = &local_hour_string(self.utc_offset)[..10];
        let start = self.daily.iter().position(|d| d.date.as_str() >= today).unwrap_or(self.daily.len());
        &self.daily[start..]
    }
}

/// The weather that comes next.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// Local time, "YYYY-MM-DDTHH:MM".
    pub time: String,
    pub code: u32,
    /// Rain or snow that starts or stops, if that is the change.
    pub nowcast: Option<Nowcast>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fall {
    None,
    Fog,
    Rain,
    Snow,
    Freezing,
    Thunder,
}
fn fall(code: u32) -> Fall {
    match code {
        45 | 48 => Fall::Fog,
        56 | 57 | 66 | 67 => Fall::Freezing,
        51..=65 | 80..=82 => Fall::Rain,
        71..=77 | 85 | 86 => Fall::Snow,
        95..=99 => Fall::Thunder,
        _ => Fall::None,
    }
}
/// Whether anything falls.
pub fn wet(code: u32) -> bool {
    matches!(fall(code), Fall::Rain | Fall::Snow | Fall::Freezing | Fall::Thunder)
}
/// A real change of weather, not just a few clouds more.
fn changed(from: u32, to: u32) -> bool {
    fall(from) != fall(to) || fall(from) == Fall::None && sky(from).abs_diff(sky(to)) >= 2
}
/// 0 clear, 1 partly cloudy, 2 overcast.
fn sky(code: u32) -> u32 {
    match code {
        0 | 1 => 0,
        2 => 1,
        _ => 2,
    }
}
impl PrecipKind {
    /// The weather code for so many mm/h.
    fn code(self, rate: f64) -> u32 {
        match (self, rate) {
            (PrecipKind::Snow, r) if r >= 3.0 => 75,
            (PrecipKind::Snow, r) if r >= 1.0 => 73,
            (PrecipKind::Snow, _) => 71,
            (_, r) if r >= 7.6 => 65,
            (_, r) if r >= 2.5 => 63,
            (_, r) if r >= 0.5 => 61,
            _ => 51,
        }
    }
}

/// Which slots count as wet. The radar's 5-minute steps flicker, so a break of up
/// to 10 minutes doesn't end the rain, and 5 minutes alone don't start it unless
/// it pours.
fn steady(slots: &[Slot], rate: f64) -> Vec<bool> {
    let mut wet: Vec<bool> = slots.iter().map(|s| s.rate() >= rate - 0.001).collect();
    let runs = |wet: &[bool], value: bool| {
        let mut runs: Vec<std::ops::Range<usize>> = vec![];
        for (i, _) in wet.iter().enumerate().filter(|(_, w)| **w == value) {
            match runs.last_mut() {
                Some(r) if r.end == i => r.end = i + 1,
                _ => runs.push(i..i + 1),
            }
        }
        runs
    };
    let minutes = |r: &std::ops::Range<usize>| slots[r.clone()].iter().map(|s| s.minutes).sum::<i64>();
    for r in runs(&wet, false) {
        // Between two wet ones only.
        if r.start > 0 && r.end < slots.len() && minutes(&r) <= 10 {
            wet[r].fill(true);
        }
    }
    for r in runs(&wet, true) {
        // A run at the end may go on beyond it.
        if minutes(&r) <= 5 && r.end < slots.len() && slots[r.start].minutes == 5 && slots[r.start].rate() < 2.0 {
            wet[r].fill(false);
        }
    }
    wet
}

/// Rain on the way as the weather radar sees it: MET Norway's nowcast for the
/// Nordic countries, renewed every 5 minutes.
#[derive(Debug, Clone, PartialEq)]
pub struct Radar {
    /// Unix time.
    pub updated: i64,
    /// 5 minutes each: when they start (Unix time) and mm/h.
    pub steps: Vec<(i64, f64)>,
    /// For steps the forecast has as dry.
    kind: PrecipKind,
}

#[cfg(test)]
impl Radar {
    /// The same for 2 hours.
    pub fn even(now: i64, rate: f64) -> Radar {
        Radar { updated: now, steps: (0..24).map(|i| (now / 300 * 300 + i * 300, rate)).collect(), kind: PrecipKind::Rain }
    }
}

/// `None` where there is no radar.
pub fn radar(lat: &str, lon: &str) -> Result<Option<Radar>, String> {
    match web::json("https://api.met.no/weatherapi/nowcast/2.0/complete", &[("lat", lat), ("lon", lon)]) {
        Ok(v) => parse_radar(&v),
        Err(web::Error::Status(422)) => Ok(None), // outside the Nordic countries
        Err(e) => Err(format!("MET radar: {e}")),
    }
}

fn parse_radar(v: &Value) -> Result<Option<Radar>, String> {
    let p = &v["properties"];
    let time = |v: &Value| timestamp(v.as_str()?);
    let updated = time(&p["meta"]["updated_at"]).ok_or("MET radar: unexpected answer")?;
    let series = p["timeseries"].as_array().ok_or("MET radar: unexpected answer")?;
    match p["meta"]["radar_coverage"].as_str() {
        Some("ok") => {}
        Some("no coverage") => return Ok(None),
        _ => return Err("MET radar: not available now".into()),
    }
    let steps: Vec<_> =
        series.iter().map_while(|s| Some((time(&s["time"])?, s["data"]["instant"]["details"]["precipitation_rate"].as_f64()?))).collect();
    if steps.is_empty() {
        return Err("MET radar: no data".into());
    }
    let first = &series[0]["data"];
    let symbol = first["next_1_hours"]["summary"]["symbol_code"].as_str().unwrap_or("");
    let cold = first["instant"]["details"]["air_temperature"].as_f64().is_some_and(|t| t <= 0.5);
    let kind = match symbol {
        s if s.contains("sleet") => PrecipKind::Sleet,
        s if s.contains("snow") => PrecipKind::Snow,
        s if s.contains("rain") => PrecipKind::Rain,
        _ if cold => PrecipKind::Snow,
        _ => PrecipKind::Rain,
    };
    Ok(Some(Radar { updated, steps, kind }))
}

/// How long to wait after the `fails`th failure in a row. Short at first: after
/// a wake-up the network needs about 4 s, and the first try comes before that.
pub fn retry_after(fails: u32) -> Duration {
    Duration::from_secs(match fails {
        0 | 1 => 5,
        2 => 10,
        3 => 20,
        4 => 40,
        _ => 60,
    })
}

/// Forecasts shared between the weather and warnings keys: both ask for
/// the same place, so one download serves both. The raw response is kept in
/// `~/.cache/deck-weather/`, and a caller reuses it while it is younger than
/// `max_age` (pass zero to always download).
pub fn fetch_shared(q: &Query, max_age: Duration) -> Result<Weather, String> {
    let path = cache_path(q);
    if let Some(path) = &path
        && let Some(v) = read_cache(path, max_age)
        && let Ok(w) = parse(&v)
    {
        return Ok(w);
    }
    let v = download(q)?;
    if let Some(path) = &path {
        write_cache(path, &v);
    }
    parse(&v)
}

/// Where downloads are kept that can be made again.
pub fn cache_dir() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cache")))?;
    Some(base.join("deck-weather"))
}

fn cache_path(q: &Query) -> Option<std::path::PathBuf> {
    // Not the place itself, so that a list of the files doesn't tell it.
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (&q.lat, &q.lon, &q.temp_unit, &q.wind_unit).hash(&mut h);
    Some(cache_dir()?.join(format!("forecast-{:016x}.json", h.finish())))
}

/// The cached response, if it is younger than `max_age`.
fn read_cache(path: &std::path::Path, max_age: Duration) -> Option<Value> {
    if max_age.is_zero() {
        return None;
    }
    let age = std::fs::metadata(path).ok()?.modified().ok()?.elapsed().ok()?;
    if age >= max_age {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Forecasts older than this are of no use to anyone.
const KEEP_CACHED: Duration = Duration::from_secs(24 * 3600);
/// Remove old forecasts, also those of places no key has any more, and those of
/// versions before 2.8, which had the place in their names. Nothing else.
fn tidy_cache(dir: &std::path::Path, keep: Duration) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        // forecast-….json now, 60.17_24.94_….json before; .tmp… if the plugin was killed
        // while writing. The map of areas belongs to emma.rs.
        let ours = (name.starts_with("forecast-") || name.starts_with(|c: char| c == '-' || c.is_ascii_digit()) && name.contains('_'))
            && (name.ends_with(".json") || name.contains(".tmp"));
        let old = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a > keep);
        if ours && old {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// Write via a temporary file, so another reader never gets half a file.
fn write_cache(path: &std::path::Path, v: &Value) {
    if v["error"].as_bool() == Some(true) {
        return;
    }
    let Some(dir) = path.parent() else { return };
    if deck_sdk::private_dir(dir).is_err() {
        return;
    }
    tidy_cache(dir, KEEP_CACHED);
    let mut v = v.clone();
    if let Some(v) = v.as_object_mut() {
        ["latitude", "longitude", "elevation"].iter().for_each(|k| drop(v.remove(*k)));
    }
    // Both keys may be saving the same place at once.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp{}-{n}", std::process::id()));
    if std::fs::write(&tmp, v.to_string()).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn download(q: &Query) -> Result<Value, String> {
    web::json("https://api.open-meteo.com/v1/forecast", &[
        ("latitude", &q.lat),
        ("longitude", &q.lon),
        ("current", "temperature_2m,apparent_temperature,relative_humidity_2m,is_day,weather_code,cloud_cover,wind_speed_10m,wind_direction_10m,wind_gusts_10m"),
        ("hourly", "temperature_2m,weather_code,precipitation,precipitation_probability,is_day,wind_speed_10m,wind_gusts_10m"),
        ("daily", "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max,precipitation_sum,sunrise,sunset"),
        ("minutely_15", "precipitation,rain,snowfall"),
        ("forecast_minutely_15", "16"),
        ("past_minutely_15", "1"),
        ("timezone", "auto"),
        ("past_hours", "1"),
        ("forecast_hours", "49"),
        ("forecast_days", "8"),
        ("temperature_unit", &q.temp_unit),
        ("wind_speed_unit", &q.wind_unit),
    ])
    .map_err(|e| format!("Open-Meteo: {e}"))
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

fn parse(v: &Value) -> Result<Weather, String> {
    if v["error"].as_bool() == Some(true) {
        return Err(v["reason"].as_str().unwrap_or("Open-Meteo error").to_string());
    }
    let c = &v["current"];
    // Missing numbers count as 0 below, but a made-up 0° looks real.
    if !c["temperature_2m"].is_number() {
        return Err("Open-Meteo gave no temperature".into());
    }
    let current = Current {
        temp: f(&c["temperature_2m"]),
        feels: f(&c["apparent_temperature"]),
        humidity: f(&c["relative_humidity_2m"]),
        is_day: c["is_day"].as_i64() == Some(1),
        code: c["weather_code"].as_u64().unwrap_or(0) as u32,
        clouds: c["cloud_cover"].as_f64(),
        wind: f(&c["wind_speed_10m"]),
        wind_dir: f(&c["wind_direction_10m"]),
        gusts: f(&c["wind_gusts_10m"]),
    };
    let h = &v["hourly"];
    let times = h["time"].as_array().ok_or("missing hourly data")?;
    let hourly = times
        .iter()
        .enumerate()
        .map(|(i, t)| Hour {
            time: t.as_str().unwrap_or("").to_string(),
            temp: f(&h["temperature_2m"][i]),
            code: h["weather_code"][i].as_u64().unwrap_or(0) as u32,
            pop: h["precipitation_probability"][i].as_f64(),
            is_day: h["is_day"][i].as_i64() == Some(1),
            wind: f(&h["wind_speed_10m"][i]),
            gusts: f(&h["wind_gusts_10m"][i]),
            precip: f(&h["precipitation"][i]),
        })
        .collect();
    let d = &v["daily"];
    let dates = d["time"].as_array().ok_or("missing daily data")?;
    let daily = dates
        .iter()
        .enumerate()
        .map(|(i, t)| Day {
            date: t.as_str().unwrap_or("").to_string(),
            code: d["weather_code"][i].as_u64().unwrap_or(0) as u32,
            tmax: f(&d["temperature_2m_max"][i]),
            tmin: f(&d["temperature_2m_min"][i]),
            pop: d["precipitation_probability_max"][i].as_f64(),
            precip: f(&d["precipitation_sum"][i]),
            sunrise: d["sunrise"][i].as_str().unwrap_or("").to_string(),
            sunset: d["sunset"][i].as_str().unwrap_or("").to_string(),
        })
        .collect();
    let m = &v["minutely_15"];
    let quarters = m["time"]
        .as_array()
        .map(|times| {
            times
                .iter()
                .enumerate()
                .map(|(i, t)| Slot {
                    time: t.as_str().unwrap_or("").to_string(),
                    minutes: 15,
                    precip: f(&m["precipitation"][i]),
                    rain: f(&m["rain"][i]),
                    snow_cm: f(&m["snowfall"][i]),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Weather { utc_offset: v["utc_offset_seconds"].as_i64().unwrap_or(0), current, hourly, daily, quarters })
}

#[derive(Debug, Clone)]
pub struct Place {
    pub name: String,
    pub detail: String,
    pub lat: f64,
    pub lon: f64,
    /// ISO 3166-1, such as "FI". It decides where the warnings come from.
    pub country: String,
    /// The region (FI-19) of a place in Finland: exact, also near a border.
    pub region: Option<&'static str>,
}

/// GeoNames' numbers for FI-01 to FI-19.
const FINNISH_REGIONS: [u64; 19] = [
    9611689, 830699, 830682, 830695, 830664, 830705, 830675, 830685, 830703, 830603, 830704, 830676, 830686, 830667, 830690, 831040,
    831041, 830709, 830708,
];

/// Search for the text a settings page sent, and send the places back. Runs on
/// its own, so a slow download doesn't hold up the answer.
pub fn search_for_pi(deck: &deck_sdk::Deck, ev: &Value, action: &'static str) {
    let p = &ev["payload"];
    let Some(name) = p["search"].as_str().map(str::trim).filter(|n| (2..=100).contains(&n.chars().count())) else { return };
    let (deck, context, name) = (deck.clone(), ev["context"].clone(), name.to_string());
    let lang = p["lang"].as_str().unwrap_or("en").to_string();
    std::thread::spawn(move || {
        let payload = match geocode(&name, &lang) {
            Ok(places) => {
                let places: Vec<_> = places.iter().map(place_json).collect();
                serde_json::json!({"query": name, "places": places})
            }
            Err(e) => {
                eprintln!("{e}");
                serde_json::json!({"query": name, "error": "Search failed. Try again."})
            }
        };
        deck.send_to_pi(&context, action, payload);
    });
}

fn place_json(p: &Place) -> Value {
    let mut v = serde_json::json!({"name": p.name, "detail": p.detail, "lat": p.lat, "lon": p.lon, "country": p.country});
    if let Some(r) = p.region {
        v["region"] = r.into();
    }
    v
}

pub fn geocode(name: &str, lang: &str) -> Result<Vec<Place>, String> {
    web::json("https://geocoding-api.open-meteo.com/v1/search", &[("name", name), ("count", "8"), ("language", lang), ("format", "json")])
        .map(|v| places(&v))
        .map_err(|e| format!("Search failed: {e}"))
}

fn places(v: &Value) -> Vec<Place> {
    v["results"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|r| {
            let parts: Vec<&str> = ["admin1", "country"].iter().filter_map(|k| r[*k].as_str()).collect();
            Place {
                name: r["name"].as_str().unwrap_or("?").to_string(),
                detail: parts.join(", "),
                lat: f(&r["latitude"]),
                lon: f(&r["longitude"]),
                country: r["country_code"].as_str().unwrap_or("").to_string(),
                region: r["admin1_id"].as_u64().and_then(|id| {
                    let i = FINNISH_REGIONS.iter().position(|x| *x == id)?;
                    Some(crate::municipalities::REGIONS[i].0)
                }),
            }
        })
        .collect()
}

/// Current local time at the forecast location as "YYYY-MM-DDTHH:00".
pub fn local_hour_string(utc_offset: i64) -> String {
    minute_string((now_secs() + utc_offset).div_euclid(3600) * 3600)
}

/// Current local time at the location as "YYYY-MM-DDTHH:MM".
pub fn local_minute_string(utc_offset: i64) -> String {
    minute_string(now_secs() + utc_offset)
}

/// "YYYY-MM-DDTHH:MM"
pub fn minute_string(secs: i64) -> String {
    jiff::Timestamp::from_second(secs).unwrap_or_default().strftime("%Y-%m-%dT%H:%M").to_string()
}

#[cfg(test)]
thread_local! {
    /// The time for one test. The others run beside it.
    pub static TEST_NOW: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// Unix time; `WEATHER_NOW` (unix seconds) overrides it for tests.
pub fn now_secs() -> i64 {
    #[cfg(test)]
    if let Some(t) = TEST_NOW.get() {
        return t;
    }
    if let Some(t) = std::env::var("WEATHER_NOW").ok().and_then(|s| s.parse().ok()) {
        return t;
    }
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Minutes since midnight.
pub fn minutes_of(t: &str) -> i64 {
    let h: i64 = t.get(11..13).and_then(|x| x.parse().ok()).unwrap_or(0);
    let m: i64 = t.get(14..16).and_then(|x| x.parse().ok()).unwrap_or(0);
    h * 60 + m
}

/// Unix time of a local "YYYY-MM-DDTHH:MM".
pub fn unix_time(local: &str, utc_offset: i64) -> Option<i64> {
    (local.len() >= 16).then(|| day_number(local) * 86400 + minutes_of(local) * 60 - utc_offset)
}

/// Minutes from one "YYYY-MM-DDTHH:MM" to another.
pub fn minutes_between(a: &str, b: &str) -> i64 {
    (day_number(b) - day_number(a)) * 24 * 60 + minutes_of(b) - minutes_of(a)
}

/// Unix time of "2026-12-28T10:00:00+02:00". The last days of year 9999 mean "no end".
pub fn timestamp(s: &str) -> Option<i64> {
    if s.starts_with("9999-") { Some(i64::MAX / 2) } else { s.parse::<jiff::Timestamp>().ok().map(|t| t.as_second()) }
}

/// Days from 1970-01-01 to a "YYYY-MM-DD…" date.
fn day_number(date: &str) -> i64 {
    let day: Option<jiff::civil::Date> = date.get(..10).and_then(|d| d.parse().ok());
    day.map_or(0, |d| d.duration_since(jiff::civil::date(1970, 1, 1)).as_hours() / 24)
}

/// Weekday of a "YYYY-MM-DD" date, 0 = Monday.
pub fn weekday(date: &str) -> usize {
    // 1970-01-01 was a Thursday (index 3).
    (day_number(date) + 3).rem_euclid(7) as usize
}

#[cfg(test)]
mod tests {
    #[test]
    fn shared_cache_round_trip() {
        let dir = std::env::temp_dir().join(format!("deck-weather-shared-{}", std::process::id()));
        let path = dir.join("a.json");
        let v: Value = serde_json::json!({"current": {"temperature_2m": 1.5}});
        write_cache(&path, &v);
        assert_eq!(read_cache(&path, Duration::from_secs(60)), Some(v));
        // Zero means "always download"; an error response is never cached.
        assert_eq!(read_cache(&path, Duration::ZERO), None);
        let _ = std::fs::remove_file(&path);
        write_cache(&path, &serde_json::json!({"error": true, "reason": "x"}));
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn daylight_in_the_far_north() {
        let day = |rise: &str, set: &str| Day { sunrise: rise.into(), sunset: set.into(), ..Default::default() }.daylight();
        assert_eq!(day("2026-12-28T09:40", "2026-12-28T15:32"), 5 * 60 + 52);
        // Real answers for Rovaniemi in June, and for Utsjoki in December.
        assert_eq!(day("2026-06-06T00:35", "2026-06-07T00:04"), 23 * 60 + 29);
        assert_eq!(day("2026-06-07T00:00", "2026-06-08T00:00"), 24 * 60);
        assert_eq!(day("2026-12-28T00:00", "2026-12-28T00:00"), 0);
        assert_eq!(day("", ""), 0);
    }

    #[test]
    fn places_have_a_country_and_region() {
        let v = serde_json::json!({"results": [
            {"name": "Espoo", "latitude": 60.2052, "longitude": 24.6522, "country_code": "FI", "admin1_id": 830709, "admin1": "Uusimaa", "country": "Finland"},
            {"name": "Munich", "latitude": 48.13743, "longitude": 11.57549, "country_code": "DE", "admin1_id": 2951839, "admin1": "Bavaria", "country": "Germany"},
        ]});
        let found: Vec<_> = places(&v).iter().map(place_json).collect();
        assert_eq!(
            found[0],
            serde_json::json!({"name": "Espoo", "detail": "Uusimaa, Finland", "lat": 60.2052, "lon": 24.6522, "country": "FI", "region": "FI-18"})
        );
        assert_eq!((&found[1]["country"], &found[1]["region"]), (&"DE".into(), &Value::Null));
        assert!(places(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn times_with_and_without_a_zone() {
        assert_eq!(timestamp("2026-12-28T10:00:00+02:00"), timestamp("2026-12-28T08:00:00.5Z"));
        assert_eq!(timestamp("2027-03-28T00:59:59Z"), Some(1806195599));
        assert!(timestamp("9999-12-31T23:59:59Z") > timestamp("2100-01-01T00:00:00Z"));
        assert!(["", "2026-12-28", "2026-12-28T10:00:00", "2026-02-30T10:00:00Z"].iter().all(|t| timestamp(t).is_none()));
        assert_eq!((day_number("1970-01-01"), day_number("2028-02-29"), day_number("x")), (0, 21243, 0));
    }

    #[test]
    fn missing_temperature_is_an_error() {
        assert!(parse(&serde_json::json!({"current": {"temperature_2m": null}, "hourly": {"time": []}, "daily": {"time": []}})).is_err());
    }

    #[test]
    fn the_cache_does_not_tell_the_place() {
        use std::os::unix::fs::PermissionsExt;
        let name = |lon: &str| {
            cache_path(&Query { lat: "60.17".into(), lon: lon.into(), temp_unit: "celsius".into(), wind_unit: "ms".into() }).unwrap()
        };
        assert!(name("24.94") == name("24.94") && name("24.94") != name("24.95"));
        assert!(!name("24.94").to_string_lossy().contains("24.94"));

        let dir = std::env::temp_dir().join(format!("deck-weather-place-{}", std::process::id()));
        write_cache(&dir.join("a.json"), &serde_json::json!({"latitude": 60.17, "longitude": 24.94, "elevation": 9, "current": 1}));
        assert_eq!(std::fs::read_to_string(dir.join("a.json")).unwrap(), r#"{"current":1}"#);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);

        // Old forecasts go, the map of areas and other files stay.
        for f in ["60.17_24.94_celsius_ms.json", "forecast-1.tmp1-2", "forecast-1.json", "areas-2026_11_13.txt", "notes.json"] {
            std::fs::write(dir.join(f), "").unwrap();
            let long_ago = SystemTime::now() - KEEP_CACHED * 2;
            std::fs::File::options().write(true).open(dir.join(f)).unwrap().set_modified(long_ago).unwrap();
        }
        tidy_cache(&dir, KEEP_CACHED);
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["a.json", "areas-2026_11_13.txt", "notes.json"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    use super::*;

    fn w(slots: &[(&str, f64, f64, f64)]) -> Weather {
        Weather {
            quarters: slots
                .iter()
                .map(|(t, p, r, s)| Slot { time: t.to_string(), minutes: 15, precip: *p, rain: *r, snow_cm: *s })
                .collect(),
            ..Default::default()
        }
    }

    // utc_offset 0 and WEATHER_NOW pin "now" to 2026-12-15 16:05.
    const NOW: &str = "1797350700";

    #[test]
    fn nowcast_start_and_end() {
        TEST_NOW.set(NOW.parse().ok());
        assert_eq!(local_minute_string(0), "2026-12-15T16:05");
        let starting = w(&[("2026-12-15T16:15", 0.0, 0.0, 0.0), ("2026-12-15T16:30", 0.0, 0.0, 0.0), ("2026-12-15T16:45", 0.3, 0.0, 0.2)]);
        assert_eq!(starting.nowcast(None, WET_RATE), Some(Nowcast::Starting { kind: PrecipKind::Snow, minutes: 25, at: "16:30".into() }));
        let ending = w(&[("2026-12-15T16:15", 0.4, 0.4, 0.0), ("2026-12-15T16:30", 0.2, 0.2, 0.0), ("2026-12-15T16:45", 0.0, 0.0, 0.0)]);
        assert_eq!(ending.nowcast(None, WET_RATE), Some(Nowcast::Ending { kind: PrecipKind::Rain, at: "16:30".into() }));
        let dry = w(&[("2026-12-15T16:15", 0.0, 0.0, 0.0), ("2026-12-15T16:30", 0.05, 0.05, 0.0)]);
        assert_eq!(dry.nowcast(None, WET_RATE), None);
        let all_wet = w(&[("2026-12-15T16:15", 0.4, 0.2, 0.1), ("2026-12-15T16:30", 0.4, 0.2, 0.1)]);
        assert_eq!(all_wet.nowcast(None, WET_RATE), Some(Nowcast::Lasting { kind: PrecipKind::Sleet, hours: 1 }));
        // An old forecast doesn't reach 3 hours ahead any more.
        let reach = |quarters: i64| Weather {
            quarters: (1..=quarters)
                .map(|i| Slot { time: minute_string(1797350400 + i * 900), minutes: 15, ..Default::default() })
                .collect(),
            ..Default::default()
        };
        assert_eq!([16, 13, 9, 5, 2, 0].map(|n| reach(n).known_hours(None)), [3, 3, 2, 1, 0, 0]);
        assert_eq!(reach(0).known_hours(Some(&radar_of(&[0.0; 24]))), 2);
    }

    /// Radar steps from 16:05 on, for a computer in UTC.
    fn radar_of(rates: &[f64]) -> Radar {
        let start = NOW.parse::<i64>().unwrap() / 300 * 300;
        Radar {
            updated: start,
            steps: rates.iter().enumerate().map(|(i, r)| (start + i as i64 * 300, *r)).collect(),
            kind: PrecipKind::Rain,
        }
    }

    #[test]
    fn radar_goes_before_the_forecast() {
        TEST_NOW.set(NOW.parse().ok());
        let quarter = |t: &str, p: f64| (format!("2026-12-15T{t}"), p);
        let q = [
            quarter("16:15", 0.0),
            quarter("16:30", 0.0),
            quarter("16:45", 0.3),
            quarter("17:00", 0.3),
            quarter("17:15", 0.0),
            quarter("17:30", 0.0),
        ];
        let q: Vec<_> = q.iter().map(|(t, p)| (t.as_str(), *p, 0.0, *p)).collect();
        let w = w(&q);
        let say = |rates: &[f64]| w.nowcast(Some(&radar_of(rates)), WET_RATE);
        // The forecast alone says 25 minutes; the radar sees it in 10. It is snow,
        // as the forecast has it.
        assert_eq!(
            say(&[0.0, 0.0, 0.6, 0.8, 1.0, 1.0, 1.0]),
            Some(Nowcast::Starting { kind: PrecipKind::Rain, minutes: 10, at: "16:15".into() })
        );
        let slots = w.upcoming_slots(Some(&radar_of(&[0.0; 7])));
        // 7 radar steps to 16:40, the last 5 minutes of a quarter, then whole ones.
        assert_eq!(slots.iter().map(|s| s.minutes).collect::<Vec<_>>(), [5, 5, 5, 5, 5, 5, 5, 5, 15, 15, 15]);
        assert!((slots[7].precip - 0.1).abs() < 1e-9 && (slots[7].rate() - slots[8].rate()).abs() < 1e-9);
        // Dry on the radar; the forecast takes over where it ends.
        assert_eq!(say(&[0.0; 7]), Some(Nowcast::Starting { kind: PrecipKind::Snow, minutes: 35, at: "16:40".into() }));
        // One stray step is no rain, but a downpour is.
        assert_eq!(say(&[0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]), None);
        assert!(matches!(say(&[0.0, 5.0, 0.0, 0.0, 0.0]), Some(Nowcast::Starting { minutes: 5, .. })));
        // Ten dry minutes don't end it, fifteen do.
        let rain = [&[1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0][..], &[0.0; 6]].concat();
        assert_eq!(say(&rain), Some(Nowcast::Ending { kind: PrecipKind::Rain, at: "16:35".into() }));
        // Light rain counts only if it is asked for.
        let light = [0.2; 17];
        assert_eq!(w.nowcast(Some(&radar_of(&light)), WET_RATE), None);
        assert!(matches!(w.nowcast(Some(&radar_of(&light)), 0.1), Some(Nowcast::Lasting { .. })));
    }

    #[test]
    fn reads_the_radar() {
        // Cut down from a real answer for Bergen.
        let step = |t: &str, d: Value| serde_json::json!({"time": t, "data": d});
        let mut v = serde_json::json!({"properties": {"meta": {"updated_at": "2026-12-28T10:22:08Z", "radar_coverage": "ok"}, "timeseries": [
            step("2026-12-28T10:25:00Z", serde_json::json!({"instant": {"details": {"air_temperature": 0.1, "precipitation_rate": 0.0}}, "next_1_hours": {"summary": {"symbol_code": "cloudy"}}})),
            step("2026-12-28T10:30:00Z", serde_json::json!({"instant": {"details": {"precipitation_rate": 0.5}}})),
        ]}});
        let r = parse_radar(&v).unwrap().unwrap();
        assert_eq!((r.updated, r.steps, r.kind), (1798453328, vec![(1798453500, 0.0), (1798453800, 0.5)], PrecipKind::Snow));
        v["properties"]["meta"]["radar_coverage"] = "no coverage".into(); // Tallinn
        assert_eq!(parse_radar(&v), Ok(None));
        v["properties"]["meta"]["radar_coverage"] = "temporarily unavailable".into();
        assert!(parse_radar(&v).is_err() && parse_radar(&serde_json::json!({})).is_err());
    }

    #[test]
    fn radar_corrects_the_weather_now() {
        TEST_NOW.set(NOW.parse().ok());
        let code = |code, clouds, rates: &[f64]| {
            let w = Weather { current: Current { code, clouds, ..Default::default() }, ..Default::default() };
            w.code_now(Some(&radar_of(rates)), WET_RATE)
        };
        // Bergen on 2026-12-28: drizzle in the forecast, dry on the radar.
        assert_eq!(code(53, Some(100.0), &[0.0; 6]), 3);
        assert_eq!(code(53, Some(20.0), &[0.0; 6]), 1);
        assert_eq!(code(53, None, &[0.0; 6]), 3);
        assert_eq!(code(3, None, &[0.8; 6]), 61);
        assert_eq!(code(3, None, &[0.8, 3.0, 3.0, 3.0]), 63);
        // One stray step changes nothing, and neither does thunder without rain.
        assert_eq!(code(3, None, &[0.5, 0.0, 0.0, 0.0]), 3);
        assert_eq!(code(63, None, &[1.0; 6]), 63);
        assert_eq!(code(95, None, &[0.0; 6]), 95);
        let w = Weather { current: Current { code: 53, ..Default::default() }, ..Default::default() };
        assert_eq!(w.code_now(None, WET_RATE), 53);
        // The hours too, where the radar sees all of them: here until 18:05.
        let hour = |h: usize, code| Hour { time: format!("2026-12-15T{h}:00"), code, ..Default::default() };
        let (dry, rain) = (radar_of(&[0.0; 24]), radar_of(&[&[0.0; 14][..], &[1.0; 10]].concat()));
        let code = |h, code, radar: &Radar| w.code_in(&hour(h, code), Some(radar), WET_RATE);
        assert_eq!([(16, 65), (17, 65), (18, 65), (17, 95), (17, 45)].map(|(h, c)| code(h, c, &dry)), [3, 3, 65, 95, 45]);
        assert_eq!([16, 17].map(|h| code(h, 65, &rain)), [3, 65]);
        // Half of the hour is enough for light rain, unless the forecast has it by the minute.
        let half = radar_of(&[0.0; 18]); // until 17:35
        assert_eq!([51, 61, 63, 65].map(|c| code(17, c, &half)), [3, 3, 63, 65]);
        assert_eq!(code(17, 51, &radar_of(&[0.0; 16])), 51);
        let q = Slot { time: "2026-12-15T18:00".into(), minutes: 15, precip: 0.3, rain: 0.3, ..Default::default() };
        assert_eq!(Weather { quarters: vec![q], ..Default::default() }.code_in(&hour(17, 61), Some(&half), WET_RATE), 61);
        assert_eq!(w.code_in(&hour(17, 65), None, WET_RATE), 65);
        assert!(w.falls_soon() && !Weather::default().falls_soon());
    }

    #[test]
    fn finds_the_next_change() {
        TEST_NOW.set(NOW.parse().ok()); // 16:05
        let hour = |h: usize, code| Hour { time: format!("2026-12-{}T{:02}:00", 15 + h / 24, h % 24), code, ..Default::default() };
        let weather = |now, codes: &[u32]| Weather {
            current: Current { code: now, ..Default::default() },
            hourly: codes.iter().enumerate().map(|(i, c)| hour(16 + i, *c)).collect(),
            quarters: (1..=16).map(|i| Slot { time: minute_string(1797350400 + i * 900), minutes: 15, ..Default::default() }).collect(),
            ..Default::default()
        };
        let next = |w: &Weather, radar: Option<&Radar>| {
            w.next_change(radar, WET_RATE, 12).map(|c| (c.time[11..].to_string(), c.code, c.nowcast.is_some()))
        };
        // Partly cloudy is no real change, a clear sky is.
        assert_eq!(next(&weather(3, &[3, 3, 2, 2, 1, 0]), None), Some(("20:00".into(), 1, false)));
        assert_eq!(next(&weather(3, &[3; 12]), None), None);
        assert_eq!(next(&weather(3, &[3, 45, 45]), None), Some(("17:00".into(), 45, false)));
        // The hour says rain at 17, but the 15-minute forecast has none for 3 hours.
        assert_eq!(next(&weather(3, &[3, 61, 3, 3, 3, 63, 63]), None), Some(("21:00".into(), 63, false)));
        assert_eq!(next(&weather(3, &[3, 95]), None), Some(("17:00".into(), 95, false)));
        // The radar sees rain in 20 minutes, before the fog.
        let radar = radar_of(&[0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]);
        assert_eq!(next(&weather(3, &[3, 45]), Some(&radar)), Some(("16:25".into(), 61, true)));
        // Rain that stops, and what the sky is like after it.
        let radar = radar_of(&[1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(next(&weather(61, &[61, 2, 2]), Some(&radar)), Some(("16:20".into(), 2, true)));
        // How long it lasts, and how much falls until then.
        let mut w = weather(3, &[3, 3, 61, 63, 61, 3, 3]);
        w.hourly.iter_mut().for_each(|h| h.precip = 1.5);
        let c = Change { time: "2026-12-15T18:00".into(), code: 61, nowcast: None };
        let end = w.lasts_until(&c, None, WET_RATE);
        assert_eq!((end.as_deref(), w.falls_between(&c.time, end.as_deref())), (Some("2026-12-15T21:00"), 4.5));
        assert_eq!((weather(3, &[3, 61, 61]).lasts_until(&c, None, WET_RATE), w.falls_between(&c.time, None)), (None, 6.0));
        // Dry until it rains again, by the minute where that is known.
        let c = Change { time: "2026-12-15T16:20".into(), code: 0, nowcast: None };
        let dry = |codes: &[u32], radar: Option<&Radar>| weather(61, codes).dry_until(&c, radar, WET_RATE).map(|t| t[11..].to_string());
        assert_eq!(dry(&[61, 3, 45, 3, 61], None).as_deref(), Some("20:00"));
        assert_eq!(dry(&[61, 51, 61, 3, 61], Some(&radar_of(&[0.0; 24]))).as_deref(), Some("18:00"));
        let again = radar_of(&[&[1.0; 3][..], &[0.0; 6], &[1.0; 6], &[0.0; 9]].concat());
        assert_eq!(dry(&[61, 61, 3, 3], Some(&again)).as_deref(), Some("16:50"));
        assert_eq!(dry(&[61, 3, 3, 3], None), None);
        // Not further ahead than asked.
        assert_eq!(weather(3, &[3, 3, 3, 3, 3, 0]).next_change(None, WET_RATE, 4), None);
    }
}
