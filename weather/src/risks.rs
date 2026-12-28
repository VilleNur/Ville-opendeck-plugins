//! Risks in the forecast. These are the plugin's own rules, not official warnings.

use serde_json::Value;

use crate::api::{self, Query, Radar, Weather};
use crate::feeds::Alert;

/// Which risks count, from a key's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    hours: usize,
    thunder: bool,
    ice: bool,
    snow: bool,
    rain: bool,
    /// m/s.
    gust: Option<f64>,
    /// °C.
    heat: Option<f64>,
    cold: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Risk {
    pub name: &'static str,
    /// When it starts (Unix time), or nothing if it is here now.
    pub start: Option<i64>,
    /// When the last hour of it ends.
    pub end: i64,
}

impl Risk {
    /// An official warning is about the same thing, at the same time give or take
    /// an hour. Both then say so, which makes it more certain.
    pub fn agrees(&self, a: &Alert, now: i64) -> bool {
        self.is_about(&a.event) && self.start.unwrap_or(now) <= a.end.saturating_add(3600) && self.end >= a.start - 3600
    }
    /// The services have names of their own: "Gale-force gusts", "Snow, ice",
    /// "Traffic weather" (snow or ice on the roads, from FMI).
    fn is_about(&self, event: &str) -> bool {
        let event = event.to_lowercase();
        let has = |starts: &[&str]| event.split(|c: char| !c.is_alphabetic()).any(|w| starts.iter().any(|s| w.starts_with(s)));
        let is = |words: &[&str]| event.split(|c: char| !c.is_alphabetic()).any(|w| words.contains(&w));
        // The forecast is for a town.
        if is(&["sea", "seas", "ships", "marine", "coastal", "surf", "spray"]) {
            return false;
        }
        let winter = is(&["winter", "traffic"]);
        let ice = has(&["freezing", "glaze"]) && has(&["rain", "drizzle"]) || is(&["ice", "icy", "icing", "pedestrian"]);
        match self.name {
            "Thunder" => has(&["thunder", "lightning"]),
            "High gusts" => has(&["wind", "gust", "gale", "hurricane", "squall"]) && !is(&["chill"]) || is(&["storm"]) && !winter,
            "Freezing rain" => ice || winter,
            "Heavy snow" => has(&["snow", "blizzard"]) || winter,
            "Heavy rain" => has(&["rain", "shower", "downpour"]) && !ice,
            "Severe cold" => has(&["cold", "frost"]) || is(&["chill", "low"]) && has(&["wind", "temperature"]),
            _ => has(&["heat", "hot"]) || is(&["high"]) && has(&["temperature"]),
        }
    }
    pub fn finnish(&self) -> &'static str {
        match self.name {
            "Thunder" => "Ukkonen",
            "High gusts" => "Kovia puuskia",
            "Freezing rain" => "Jäätävä sade",
            "Heavy snow" => "Sakea lumisade",
            "Heavy rain" => "Rankkasade",
            "Severe cold" => "Kova pakkanen",
            _ => "Helle",
        }
    }
}

impl Rules {
    pub fn new(s: &Value) -> Rules {
        let on = |k: &str| s[k] != false;
        let limit = |k: &str, normal: f64| match s[k].as_str() {
            Some("off") => None,
            Some(v) => Some(v.parse().unwrap_or(normal)),
            None => Some(normal),
        };
        Rules {
            hours: s["riskHours"].as_str().and_then(|h| h.parse().ok()).unwrap_or(6).clamp(1, 24),
            thunder: on("riskThunder"),
            ice: on("riskIce"),
            snow: on("riskSnow"),
            rain: on("riskRain"),
            gust: limit("riskGust", 20.0),
            heat: limit("riskHeat", 30.0),
            cold: limit("riskCold", -20.0),
        }
    }

    /// The risks from now on, the most dangerous first. `q` tells the units, and
    /// `rate` is how many mm/h on the radar count as rain.
    pub fn find(&self, w: &Weather, q: &Query, radar: Option<&Radar>, rate: f64) -> Vec<Risk> {
        let ms = |v: f64| {
            v * match q.wind_unit.as_str() {
                "kmh" => 1.0 / 3.6,
                "mph" => 0.44704,
                "kn" => 0.51444,
                _ => 1.0,
            }
        };
        let celsius = |v: f64| if q.temp_unit == "fahrenheit" { (v - 32.0) / 1.8 } else { v };
        // Now, and then the hours, of which the first is the one that has begun.
        let c = &w.current;
        let mut times = vec![(None, w.code_now(radar, rate), ms(c.gusts), celsius(c.temp))];
        let hours = w.upcoming_hours();
        for (i, h) in hours.iter().take(self.hours).enumerate() {
            let start = if i == 0 { None } else { api::unix_time(&h.time, w.utc_offset) };
            // The gusts of an hour come with the time it ends.
            let gusts = hours.get(i + 1).map_or(0.0, |h| h.gusts);
            times.push((start, w.code_in(h, radar, rate), ms(gusts), celsius(h.temp)));
        }
        let first = |name, on: bool, test: &dyn Fn(u32, f64, f64) -> bool| {
            let mut at = times.iter().filter(|(_, code, gust, temp)| on && test(*code, *gust, *temp)).map(|(start, ..)| *start);
            let start = at.next()?;
            let end = at.last().unwrap_or(start).unwrap_or_else(api::now_secs) + 3600;
            Some(Risk { name, start, end })
        };
        // Rounding noise must not decide ("20.0" from 72 km/h).
        let over = |v: f64, limit: Option<f64>| limit.is_some_and(|l| v >= l - 0.01);
        [
            first("Thunder", self.thunder, &|c, _, _| matches!(c, 95 | 96 | 99)),
            first("High gusts", true, &|_, g, _| over(g, self.gust)),
            first("Freezing rain", self.ice, &|c, _, _| matches!(c, 56 | 57 | 66 | 67)),
            first("Heavy snow", self.snow, &|c, _, _| matches!(c, 75 | 86)),
            first("Heavy rain", self.rain, &|c, _, _| matches!(c, 65 | 82)),
            first("Severe cold", true, &|_, _, t| self.cold.is_some_and(|l| t <= l + 0.01)),
            first("Heat", true, &|_, _, t| over(t, self.heat)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

#[test]
fn finds_risks_in_the_coming_hours() {
    use crate::api::{Current, Hour};
    use serde_json::json;
    let hour = |h: usize, code, gusts, temp| Hour { time: format!("9999-01-01T{h:02}:00"), code, gusts, temp, ..Default::default() };
    let w = Weather {
        current: Current { code: 3, gusts: 8.0, temp: 5.0, ..Default::default() },
        // The gusts of 21 m/s come between 01:00 and 02:00. Those before 00:00 are over.
        hourly: vec![hour(0, 3, 30.0, 5.0), hour(1, 3, 9.0, 5.0), hour(2, 95, 21.0, 5.0), hour(3, 75, 5.0, -21.0)],
        ..Default::default()
    };
    let q = |temp: &str, wind: &str| Query { lat: "0".into(), lon: "0".into(), temp_unit: temp.into(), wind_unit: wind.into() };
    let find = |s: Value| Rules::new(&s).find(&w, &q("celsius", "ms"), None, api::WET_RATE);
    let names = |s: Value| find(s).iter().map(|r| r.name).collect::<Vec<_>>();
    assert_eq!(names(json!({})), ["Thunder", "High gusts", "Heavy snow", "Severe cold"]);
    let at = |h| api::unix_time(&format!("9999-01-01T{h:02}:00"), 0);
    assert_eq!(find(json!({}))[0].start, at(2));
    assert_eq!(find(json!({}))[1].start, at(1));
    assert_eq!(names(json!({"riskHours": "2"})), ["High gusts"]);
    assert_eq!(names(json!({"riskThunder": false, "riskGust": "off", "riskCold": "-25", "riskHeat": "5"})), ["Heavy snow", "Heat"]);
    // Here now: no time.
    assert_eq!(find(json!({"riskGust": "8"}))[1].start, None);
    // Other units: 21 mph is 9.4 m/s, and 5 °F is −15 °C.
    let names = |s: Value| Rules::new(&s).find(&w, &q("fahrenheit", "mph"), None, api::WET_RATE).iter().map(|r| r.name).collect::<Vec<_>>();
    assert_eq!(names(json!({"riskGust": "9", "riskCold": "-30", "riskHours": "3"})), ["Thunder", "High gusts"]);
    assert_eq!(names(json!({"riskGust": "15", "riskCold": "-15", "riskHours": "3"})), ["Thunder", "Severe cold"]);
}

#[test]
fn the_radar_goes_before_the_forecast() {
    use crate::api::{Current, Hour};
    let now = 1797350700; // 16:05
    api::TEST_NOW.set(Some(now));
    let hour = |h: i64, code| Hour { time: api::minute_string(now / 3600 * 3600 + h * 3600), code, ..Default::default() };
    let w = Weather {
        current: Current { code: 65, ..Default::default() },
        hourly: vec![hour(0, 65), hour(1, 3), hour(2, 3), hour(3, 82)],
        ..Default::default()
    };
    let q = Query { lat: "0".into(), lon: "0".into(), temp_unit: "celsius".into(), wind_unit: "ms".into() };
    let start = |radar: Option<&Radar>| {
        Rules::new(&serde_json::json!({"riskCold": "off"})).find(&w, &q, radar, api::WET_RATE).first().map(|r| r.start)
    };
    assert_eq!(start(None), Some(None));
    // Nothing falls now; later than the radar sees, the forecast counts.
    assert_eq!(start(Some(&Radar::even(now, 0.0))), Some(Some(now / 3600 * 3600 + 3 * 3600)));
    assert_eq!(start(Some(&Radar::even(now, 9.0))), Some(None));
}

#[test]
fn knows_the_same_danger_by_other_names() {
    let about = |name, event: &str| Risk { name, start: None, end: 0 }.is_about(event);
    // All seen in the services' feeds on 2026-12-28, or in their lists of names.
    for (name, events) in [
        ("High gusts", &["Wind", "Orange Wind", "Gale-force gusts", "High Wind", "Gale 18-24 m/s", "Storm", "Les Suêtes wind"][..]),
        ("Heavy snow", &["Traffic weather", "snow-ice", "Blizzard", "Winter Storm", "Snowfall", "Blowing snow"]),
        ("Freezing rain", &["Freezing rain", "Pedestrian weather", "Snow, ice", "Traffic weather"]),
        ("Heavy rain", &["Rain", "Rainfall", "Heavy rain"]),
        ("Thunder", &["Thunderstorm", "Severe Thunderstorm"]),
        ("Severe cold", &["Cold weather", "Extreme Cold", "Wind Chill", "Low temperature"]),
        ("Heat", &["Hot weather", "Extreme Heat", "High temperature"]),
    ] {
        for e in events {
            assert!(about(name, e), "{e} is {name}");
        }
    }
    for (name, event) in [
        ("High gusts", "Wind for sea areas"),
        ("High gusts", "Thunderstorm"),
        ("High gusts", "Winter Storm"),
        ("High gusts", "Wind Chill"),
        ("Heavy rain", "Freezing rain"),
        ("Freezing rain", "Severe icing on ships"),
        ("Freezing rain", "Freezing fog"),
        ("Heat", "High Wind"),
        ("Severe cold", "Low Water"),
        ("Heavy snow", "Flood"),
        ("Heavy snow", "Air Quality Alert"),
    ] {
        assert!(!about(name, event), "{event} is not {name}");
    }
}

#[test]
fn agrees_only_at_the_same_time() {
    let h = 3600;
    let gusts = Risk { name: "High gusts", start: Some(10 * h), end: 13 * h };
    let wind = |start, end| Alert { event: "Wind".into(), start, end, ..Default::default() };
    assert!(gusts.agrees(&wind(12 * h, 20 * h), 9 * h) && gusts.agrees(&wind(0, i64::MAX), 9 * h));
    assert!(gusts.agrees(&wind(14 * h, 20 * h), 9 * h)); // an hour apart
    assert!(!gusts.agrees(&wind(15 * h, 20 * h), 9 * h) && !gusts.agrees(&wind(0, 8 * h), 9 * h));
}
