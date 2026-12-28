//! Official warnings: which service covers a place, and what it says now.
//!
//! | Where | Service | Asked for |
//! |---|---|---|
//! | Finland | FMI | the whole country; regions by code |
//! | Germany | DWD, through Bright Sky | the place |
//! | Norway | MET Norway | the place |
//! | USA | National Weather Service | the place |
//! | Canada | ECCC | the place |
//! | 36 more, nearly all in Europe | MeteoAlarm | the whole country; areas by code or outline |
//!
//! None of them needs a key or an account.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::DateTime;
use serde_json::{Value, json};

use crate::{emma, municipalities};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    Fmi,
    /// The country's name in MeteoAlarm's addresses.
    MeteoAlarm(&'static str),
    /// These are asked about one place, "60.17" and "24.94".
    Dwd(String, String),
    MetNorway(String, String),
    Nws(String, String),
    Eccc(String, String),
}

/// Countries in MeteoAlarm that don't have a better source here.
const METEOALARM: [(&str, &str); 36] = [
    ("AD", "andorra"),
    ("AT", "austria"),
    ("BE", "belgium"),
    ("BA", "bosnia-herzegovina"),
    ("BG", "bulgaria"),
    ("HR", "croatia"),
    ("CY", "cyprus"),
    ("CZ", "czechia"),
    ("DK", "denmark"),
    ("EE", "estonia"),
    ("FR", "france"),
    ("GR", "greece"),
    ("HU", "hungary"),
    ("IS", "iceland"),
    ("IE", "ireland"),
    ("IL", "israel"),
    ("IT", "italy"),
    ("LV", "latvia"),
    ("LT", "lithuania"),
    ("LU", "luxembourg"),
    ("MT", "malta"),
    ("MD", "moldova"),
    ("ME", "montenegro"),
    ("NL", "netherlands"),
    ("MK", "republic-of-north-macedonia"),
    ("PL", "poland"),
    ("PT", "portugal"),
    ("RO", "romania"),
    ("RS", "serbia"),
    ("SK", "slovakia"),
    ("SI", "slovenia"),
    ("ES", "spain"),
    ("SE", "sweden"),
    ("CH", "switzerland"),
    ("UA", "ukraine"),
    ("GB", "united-kingdom"),
];

impl Source {
    /// The whole name, for the list in the settings.
    fn full_name(&self) -> &'static str {
        match self {
            Source::Fmi => "Finnish Meteorological Institute (FMI)",
            // MeteoAlarm's terms ask for exactly this.
            Source::MeteoAlarm(_) => "EUMETNET – MeteoAlarm",
            Source::Dwd(..) => "Deutscher Wetterdienst (DWD), through Bright Sky",
            Source::MetNorway(..) => "MET Norway",
            Source::Nws(..) => "National Weather Service (NWS)",
            Source::Eccc(..) => "Environment and Climate Change Canada (ECCC)",
        }
    }
    /// Whether its warnings come with codes of areas instead of outlines.
    fn needs_areas(&self) -> bool {
        matches!(self, Source::MeteoAlarm(c) if !["andorra", "estonia", "israel", "sweden", "ukraine", "united-kingdom"].contains(c))
    }
    /// For the key.
    pub fn name(&self) -> &'static str {
        match self {
            Source::Fmi => "FMI",
            Source::MeteoAlarm(_) => "MeteoAlarm",
            Source::Dwd(..) => "DWD",
            Source::MetNorway(..) => "MET",
            Source::Nws(..) => "NWS",
            Source::Eccc(..) => "ECCC",
        }
    }
    /// The page where people read the same warnings.
    pub fn page(&self, fi: bool) -> String {
        match self {
            Source::Fmi if fi => "https://www.ilmatieteenlaitos.fi/varoitukset".into(),
            Source::Fmi => "https://en.ilmatieteenlaitos.fi/warnings".into(),
            Source::MeteoAlarm(name) => {
                let code = METEOALARM.iter().find(|(_, n)| n == name).map_or("", |(c, _)| *c);
                format!("https://meteoalarm.org/en/live/region/{}", if code == "GB" { "UK" } else { code })
            }
            Source::Dwd(..) => "https://www.dwd.de/EN/weather/warnings/warnings_node.html".into(),
            Source::MetNorway(lat, lon) => forecast_page(lat, lon), // has the warnings on it
            Source::Nws(lat, lon) => format!("https://forecast.weather.gov/MapClick.php?lat={lat}&lon={lon}"),
            Source::Eccc(lat, lon) => format!("https://weather.gc.ca/index_e.html?layers=alert&center={lat},{lon}"),
        }
    }
    fn url(&self) -> String {
        match self {
            Source::Fmi => "https://alerts.fmi.fi/cap/feed/atom_en-GB.xml".into(),
            Source::MeteoAlarm(country) => format!("https://feeds.meteoalarm.org/feeds/meteoalarm-legacy-atom-{country}"),
            Source::Dwd(lat, lon) => format!("https://api.brightsky.dev/alerts?lat={lat}&lon={lon}"),
            Source::MetNorway(lat, lon) => format!("https://api.met.no/weatherapi/metalerts/2.0/current.json?lat={lat}&lon={lon}&lang=en"),
            Source::Nws(lat, lon) => format!("https://api.weather.gov/alerts/active?point={lat},{lon}"),
            // A box with no size: every area that touches the place.
            Source::Eccc(lat, lon) => {
                format!("https://api.weather.gc.ca/collections/weather-alerts/items?f=json&limit=500&bbox={lon},{lat},{lon},{lat}")
            }
        }
    }
    fn parse(&self, text: &str) -> Result<Feed, String> {
        match self {
            Source::Fmi => return parse_fmi(text),
            Source::MeteoAlarm(_) => return parse_meteoalarm(text),
            _ => {}
        }
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        match self {
            Source::Dwd(..) => read_list(&v["alerts"], dwd),
            Source::MetNorway(..) => read_list(&v["features"], met_norway),
            Source::Nws(..) => read_list(&v["features"], nws),
            _ => read_list(&v["features"], eccc),
        }
    }
}

/// The forecast for any place in the world, from MET Norway and NRK.
pub fn forecast_page(lat: &str, lon: &str) -> String {
    format!("https://www.yr.no/en/forecast/daily-table/{lat},{lon}")
}

/// What a key wants warnings for.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub source: Source,
    /// Shown at the bottom of the key.
    pub label: String,
    /// Area codes the place belongs to, as its source writes them.
    codes: Vec<String>,
    /// For warnings that come with an outline.
    point: Option<emma::Point>,
    /// The whole country.
    all: bool,
}

impl Target {
    /// A Finnish region such as FI-19, or "all" for the whole country.
    pub fn finland(region: &str) -> Target {
        let name = match region {
            "all" => "Finland",
            "FI-01" => "Åland",
            "FI-02" => "Etelä-Karjala",
            "FI-03" => "Etelä-Pohjanmaa",
            "FI-04" => "Etelä-Savo",
            "FI-05" => "Kainuu",
            "FI-06" => "Kanta-Häme",
            "FI-07" => "Keski-Pohjanmaa",
            "FI-08" => "Keski-Suomi",
            "FI-09" => "Kymenlaakso",
            "FI-10" => "Lappi",
            "FI-11" => "Pirkanmaa",
            "FI-12" => "Pohjanmaa",
            "FI-13" => "Pohjois-Karjala",
            "FI-14" => "Pohjois-Pohjanmaa",
            "FI-15" => "Pohjois-Savo",
            "FI-16" => "Päijät-Häme",
            "FI-17" => "Satakunta",
            "FI-18" => "Uusimaa",
            "FI-19" => "Varsinais-Suomi",
            other => other,
        };
        Target { source: Source::Fmi, label: name.into(), codes: vec![region.into()], point: None, all: region == "all" }
    }
    /// The source for a place, or nothing if its country has none.
    /// `region` is that of a place in Finland; without it there is none either.
    pub fn at(country: &str, lat: f64, lon: f64, region: Option<&str>, label: &str) -> Option<Target> {
        let point = (lon, lat);
        // Two decimals are about 1 km. weather.gov refuses trailing zeros.
        let (la, lo) = ((lat * 100.0).round() / 100.0, (lon * 100.0).round() / 100.0);
        let (la, lo) = (format!("{}", la + 0.0), format!("{}", lo + 0.0));
        let mut codes = vec![];
        let source = match country {
            "AX" => {
                codes.push("FI-01".into());
                Source::Fmi
            }
            "FI" => {
                codes.push(region?.into());
                Source::Fmi
            }
            "DE" => Source::Dwd(la, lo),
            "NO" | "SJ" => Source::MetNorway(la, lo),
            "US" | "PR" | "VI" | "GU" | "MP" | "AS" => Source::Nws(la, lo),
            "CA" => Source::Eccc(la, lo),
            _ => {
                let (_, name) = METEOALARM.iter().find(|(c, _)| *c == country)?;
                // Empty until the areas have been downloaded ("areasChanged").
                codes.extend(emma::table().iter().flat_map(|t| t.areas_at(country, point)).map(|a| a.code.clone()));
                Source::MeteoAlarm(name)
            }
        };
        Some(Target { source, label: label.into(), codes, point: Some(point), all: false })
    }
    /// The areas it needs are being downloaded for the first time.
    pub fn waiting(&self) -> bool {
        self.codes.is_empty() && self.source.needs_areas() && emma::loading()
    }
}

#[derive(Debug, Default)]
pub struct Alert {
    /// Codes of the areas it covers. Finnish ones are regions, also when the
    /// warning names only municipalities.
    pub areas: Vec<String>,
    /// Outlines, from services that give no codes.
    pub outlines: Vec<Vec<emma::Point>>,
    /// The service was asked about the place itself.
    pub here: bool,
    /// Areas it names that couldn't be recognised.
    pub unknown: Vec<String>,
    pub start: i64,
    pub end: i64,
    /// 1 yellow, 2 orange, 3 red, and in Germany 4 violet.
    pub level: usize,
    pub event: String,
    /// The Finnish name, from FMI.
    pub finnish: String,
    /// The codes are MeteoAlarm's, and may be newer than our table.
    pub emma: bool,
    /// The rest is for the list in the settings: when it was issued, by whom, and
    /// the original words.
    pub sent: Option<i64>,
    pub by: String,
    pub title: String,
    pub text: String,
    pub area: String,
    /// Where the original is, from a service that sends only a part of it.
    pub link: String,
}

/// The warnings now in force, and how many entries couldn't be read.
#[derive(Debug, Default)]
pub struct Feed {
    alerts: Vec<Alert>,
    unread: usize,
}

impl Alert {
    /// In force now or starting within `hours`.
    fn soon(&self, now: i64, hours: i64) -> bool {
        self.end > now && self.start <= now + hours * 3600
    }
    fn covers(&self, t: &Target) -> bool {
        t.all
            || self.here
            || self.areas.iter().any(|a| t.codes.contains(a))
            || t.point.is_some_and(|p| self.outlines.iter().any(|o| emma::inside(o, p)))
    }
    /// It may cover the place, but that can't be told.
    fn unclear(&self, t: &Target) -> bool {
        !self.covers(t) && (!self.unknown.is_empty() || t.codes.is_empty() && !self.areas.is_empty() || !self.new_codes().is_empty())
    }
    /// The codes that aren't in our table. An outline is enough without them.
    fn new_codes(&self) -> Vec<&str> {
        if !self.emma || !self.outlines.is_empty() {
            return vec![];
        }
        self.areas.iter().map(String::as_str).filter(|c| !emma::known(c)).collect()
    }
}

impl Feed {
    /// Whether a key may be missing a warning: an entry couldn't be read, or a
    /// warning the key would otherwise show has an area that isn't recognised.
    pub fn incomplete(&self, t: &Target, now: i64, hours: i64, minimum: usize) -> bool {
        self.unread > 0 || self.alerts.iter().any(|a| a.unclear(t) && a.soon(now, hours) && a.level >= minimum)
    }
    /// The warnings a key shows, and whether its lowest level hides others.
    pub fn select(&self, t: &Target, now: i64, hours: i64, minimum: usize) -> (Vec<&Alert>, bool) {
        let soon = || self.alerts.iter().filter(|a| a.soon(now, hours));
        let filtered = soon().any(|a| a.level < minimum && (a.covers(t) || a.unclear(t)));
        let mut list: Vec<_> = soon().filter(|a| a.covers(t) && a.level >= minimum).collect();
        list.sort_by_key(|a| (a.start > now, std::cmp::Reverse(a.level), a.start));
        if !t.all {
            // One warning can come in parts, for different areas.
            let mut seen = HashSet::new();
            list.retain(|a| seen.insert((&a.event, a.level, a.start, a.end)));
        }
        (list, filtered)
    }
    /// The names of all areas that weren't recognised, for the log.
    fn unknown(&self) -> BTreeSet<String> {
        let new = |a: &Alert| a.new_codes().first().map(|_| format!("{} ({})", a.area, a.areas.join(", ")));
        self.alerts.iter().flat_map(|a| a.unknown.iter().cloned().chain(new(a))).collect()
    }
}

/// For the keys: a warning that goes on in another of the same kind and level is
/// one. FMI has one for each day. In a whole country they may be different places.
/// They have only what a key shows.
pub fn joined(list: &[&Alert], t: &Target) -> Vec<Alert> {
    let mut all: Vec<Alert> = vec![];
    for a in list {
        let near = |b: &&mut Alert| !t.all && b.event == a.event && b.level == a.level && a.start <= b.end + 300 && b.start <= a.end + 300;
        match all.iter_mut().find(near) {
            Some(b) => (b.start, b.end) = (b.start.min(a.start), b.end.max(a.end)),
            None => all.push(Alert {
                event: a.event.clone(),
                finnish: a.finnish.clone(),
                start: a.start,
                end: a.end,
                level: a.level,
                ..Default::default()
            }),
        }
    }
    all
}

/// The original text and what to do, if there is any advice.
fn words(description: &str, instruction: &str) -> String {
    [description, instruction].iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n")
}
fn field<'a>(n: roxmltree::Node<'a, '_>, key: &str) -> &'a str {
    n.children().find(|x| x.has_tag_name(key)).and_then(|x| x.text()).unwrap_or("").trim()
}
fn time(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp())
}
/// CAP's severity as a colour, for services that give no colour of their own.
fn level(severity: &str) -> usize {
    match severity {
        "Extreme" => 3,
        "Severe" => 2,
        _ => 1,
    }
}

/// Adds the regions an area belongs to, or its name to `unknown`. FMI gives a
/// region code, or a municipality number when only part of a region is meant.
/// Sea areas have codes of their own, and lakes (Saimaa) only a name.
fn read_area(area: roxmltree::Node, regions: &mut Vec<String>, unknown: &mut Vec<String>) {
    let name = field(area, "areaDesc");
    let codes: Vec<_> = area.children().filter(|n| n.has_tag_name("geocode")).map(|n| (field(n, "valueName"), field(n, "value"))).collect();
    let mut understood = codes.is_empty() && name.split(", ").all(|n| n.contains("Lake "));
    let mut missing = false;
    for (kind, value) in &codes {
        let region = match *kind {
            "ISO 3166-2" => municipalities::REGIONS.iter().map(|(r, _)| *r).find(|r| r == value),
            "FI-kuntanumero" => municipalities::region_of(value),
            other => {
                understood |= other == "METAREA";
                continue;
            }
        };
        understood |= region.is_some();
        missing |= region.is_none();
        if let Some(r) = region.filter(|r| !regions.iter().any(|x| x == r)) {
            regions.push(r.into());
        }
    }
    if missing || !understood {
        let codes: Vec<_> = codes.iter().map(|(kind, value)| format!("{kind} {value}")).collect();
        unknown.push(format!("{name} ({})", if codes.is_empty() { "no code".into() } else { codes.join(", ") }));
    }
}
/// An entry that can't be read is counted, not dropped silently: the key must
/// not say "No alerts" when it may have missed one.
fn parse_fmi(xml: &str) -> Result<Feed, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let root = doc.root_element();
    if !root.has_tag_name(("http://www.w3.org/2005/Atom", "feed")) {
        return Err("invalid feed".into());
    }
    if field(root, "id") != "https://alerts.fmi.fi/cap/feed/atom_en-GB.xml" || field(root, "updated").is_empty() {
        return Err("unexpected FMI feed".into());
    }
    let mut alerts = vec![];
    let mut unread = vec![];
    let mut removed = HashSet::new();
    for entry in root.children().filter(|n| n.has_tag_name("entry")) {
        let Some(a) = entry.descendants().find(|n| n.has_tag_name("alert")) else {
            unread.push("");
            continue;
        };
        if field(a, "status") != "Actual" || field(a, "scope") != "Public" {
            continue;
        }
        if matches!(field(a, "msgType"), "Cancel" | "Update") {
            for r in field(a, "references").split_whitespace() {
                if let Some(id) = r.split(',').nth(1) {
                    removed.insert(id);
                }
            }
        }
        if !matches!(field(a, "msgType"), "Alert" | "Update") {
            continue;
        }
        let id = field(a, "identifier");
        let Some(i) = a.children().find(|n| n.has_tag_name("info") && field(*n, "language").starts_with("en")) else {
            unread.push(id);
            continue;
        };
        let finnish = a.children().find(|n| n.has_tag_name("info") && field(*n, "language").starts_with("fi"));
        let ts = |k| DateTime::parse_from_rfc3339(field(i, k)).ok().map(|d| d.timestamp());
        let (Some(start), Some(end)) = (ts("onset").or_else(|| ts("effective")), ts("expires")) else {
            unread.push(id);
            continue;
        };
        let (mut areas, mut unknown) = (vec![], vec![]);
        for area in i.children().filter(|n| n.has_tag_name("area")) {
            read_area(area, &mut areas, &mut unknown);
        }
        if !i.children().any(|n| n.has_tag_name("area")) {
            unknown.push("a warning without an area".into());
        }
        alerts.push((
            id,
            Alert {
                areas,
                unknown,
                start,
                end,
                level: level(field(i, "severity")),
                event: field(i, "event").trim_end_matches(" warning").to_string(),
                finnish: finnish.map(|n| field(n, "event").to_string()).unwrap_or_default(),
                sent: time(field(a, "sent")),
                by: field(i, "senderName").into(),
                title: [field(i, "headline"), field(i, "event")].into_iter().find(|s| !s.is_empty()).unwrap_or("").into(),
                text: words(field(i, "description"), field(i, "instruction")),
                area: i.children().filter(|n| n.has_tag_name("area")).map(|n| field(n, "areaDesc")).collect::<Vec<_>>().join(", "),
                ..Default::default()
            },
        ));
    }
    Ok(Feed {
        alerts: alerts.into_iter().filter(|(id, _)| !removed.contains(id)).map(|(_, a)| a).collect(),
        unread: unread.iter().filter(|id| !removed.contains(*id)).count(),
    })
}
/// The only place original warnings are fetched from.
const ORIGINALS: &str = "https://feeds.meteoalarm.org/";

/// MeteoAlarm's own feed of one country. Every entry is one area of a warning.
fn parse_meteoalarm(xml: &str) -> Result<Feed, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let root = doc.root_element();
    if !root.has_tag_name(("http://www.w3.org/2005/Atom", "feed")) || !field(root, "id").starts_with("tag:meteoalarm.org,") {
        return Err("unexpected MeteoAlarm feed".into());
    }
    let mut feed = Feed::default();
    for e in root.children().filter(|n| n.has_tag_name("entry")) {
        if field(e, "status") != "Actual" || field(e, "scope") != "Public" || !matches!(field(e, "message_type"), "Alert" | "Update") {
            continue;
        }
        let start = time(field(e, "onset")).or_else(|| time(field(e, "effective")));
        let (Some(start), Some(end)) = (start, time(field(e, "expires"))) else {
            feed.unread += 1;
            continue;
        };
        // "Orange Snow-ice Warning issued for France - Ariège". The title is always
        // in English. Its colour is the official one; the severity often differs.
        let mut words = field(e, "title").split(" Warning issued for ").next().unwrap_or("").splitn(2, ' ');
        let colour = match words.next().unwrap_or("") {
            "Green" => continue, // no warning
            "Yellow" => Some(1),
            "Orange" => Some(2),
            "Red" => Some(3),
            _ => None,
        };
        let event = match (colour, words.next()) {
            (Some(_), Some("Coastalevent")) => "Coastal".into(),
            (Some(_), Some(kind)) => kind.replace("-temperature", " temp").replace('-', ", "), // "Snow, ice"
            _ => field(e, "event").to_string(),
        };
        let mut a = Alert {
            start,
            end,
            level: colour.unwrap_or_else(|| level(field(e, "severity"))),
            event,
            emma: true,
            sent: time(field(e, "sent")),
            title: field(e, "title").into(),
            area: field(e, "areaDesc").into(),
            ..Default::default()
        };
        for p in e.children().filter(|n| n.has_tag_name("polygon")) {
            let ring: Vec<_> = p
                .text()
                .unwrap_or("")
                .split_whitespace()
                .filter_map(|p| {
                    let (lat, lon) = p.split_once(',')?;
                    Some((lon.parse().ok()?, lat.parse().ok()?))
                })
                .collect();
            a.outlines.extend((ring.len() > 2).then_some(ring));
        }
        // France and Hungary give another kind of code, but the link always has this one.
        for link in e.children().filter(|n| n.has_tag_name("link")) {
            let href = link.attribute("href").unwrap_or("");
            if let Some((_, code)) = href.split_once("geocode=EMMA_ID:") {
                a.areas.push(code.split('&').next().unwrap_or("").to_string());
            } else if link.attribute("type") == Some("application/cap+xml") && href.starts_with(ORIGINALS) {
                a.link = href.into();
            }
        }
        for g in e.children().filter(|n| n.has_tag_name("geocode") && field(*n, "valueName") == "EMMA_ID") {
            a.areas.push(field(g, "value").to_string());
        }
        a.areas.sort();
        a.areas.dedup();
        if a.outlines.is_empty() && a.areas.is_empty() {
            a.unknown.push(format!("{} (no code)", a.area));
        }
        a.areas.retain(|c| !emma::sea(c));
        feed.alerts.push(a);
    }
    Ok(feed)
}

/// `read` gives a warning, `None` for an entry that isn't one, or an error for
/// one that can't be read. Without a list the whole answer is wrong.
fn read_list(list: &Value, read: fn(&Value) -> Result<Option<Alert>, ()>) -> Result<Feed, String> {
    let mut feed = Feed::default();
    for entry in list.as_array().ok_or("unexpected answer")? {
        match read(entry) {
            Ok(alert) => feed.alerts.extend(alert),
            Err(()) => feed.unread += 1,
        }
    }
    Ok(feed)
}
/// The first of these fields that has a time.
fn first_time(p: &Value, keys: &[&str]) -> Result<i64, ()> {
    keys.iter().find_map(|k| time(p[*k].as_str()?)).ok_or(())
}
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn either<'a>(v: &'a Value, key: &str, other: &str) -> &'a str {
    if string(v, key).is_empty() { string(v, other) } else { string(v, key) }
}
/// MET Norway gives no time of issue, but its identifiers have it:
/// "2.49.0.1.578.0.261228100000.0817_1_0" is from 28 December 2026 at 10:00 UTC.
fn norwegian_time(id: &str) -> Option<i64> {
    let digits = id.split('.').find(|p| p.len() == 12 && p.bytes().all(|b| b.is_ascii_digit()))?;
    Some(chrono::NaiveDateTime::parse_from_str(&format!("20{digits}"), "%Y%m%d%H%M%S").ok()?.and_utc().timestamp())
}

fn dwd(a: &Value) -> Result<Option<Alert>, ()> {
    if a["status"].as_str().is_some_and(|s| s != "actual") {
        return Ok(None);
    }
    Ok(Some(Alert {
        here: true,
        start: first_time(a, &["onset", "effective"])?,
        // Some have no end yet: they are in force for as long as they are listed.
        end: first_time(a, &["expires"]).unwrap_or(i64::MAX / 2),
        // DWD's levels 1 to 4: yellow, orange, red and violet.
        level: match a["severity"].as_str() {
            Some("extreme") => 4,
            Some("severe") => 3,
            Some("moderate") => 2,
            _ => 1,
        },
        event: capital(&a["event_en"].as_str().or_else(|| a["event_de"].as_str()).ok_or(())?.to_lowercase()),
        sent: a["effective"].as_str().and_then(time),
        title: either(a, "headline_en", "headline_de").into(),
        text: words(either(a, "description_en", "description_de"), either(a, "instruction_en", "instruction_de")),
        ..Default::default()
    }))
}

fn met_norway(f: &Value) -> Result<Option<Alert>, ()> {
    let p = &f["properties"];
    if p["status"].as_str().is_some_and(|s| s != "Actual") || p["type"] == "Cancel" {
        return Ok(None);
    }
    let when = &f["when"]["interval"];
    Ok(Some(Alert {
        here: true,
        start: when[0].as_str().and_then(time).ok_or(())?,
        end: when[1].as_str().and_then(time).ok_or(()).or_else(|()| first_time(p, &["eventEndingTime"]))?,
        // "2; yellow; Moderate"
        level: match p["awareness_level"].as_str().unwrap_or("").chars().next() {
            Some('4') => 3,
            Some('3') => 2,
            _ => 1,
        },
        event: p["eventAwarenessName"].as_str().or_else(|| p["event"].as_str()).ok_or(())?.to_string(),
        sent: norwegian_time(p["id"].as_str().unwrap_or("")),
        title: string(p, "title").into(),
        text: words(&words(string(p, "description"), string(p, "consequences")), string(p, "instruction")),
        area: string(p, "area").into(),
        ..Default::default()
    }))
}

fn nws(f: &Value) -> Result<Option<Alert>, ()> {
    let p = &f["properties"];
    if p["status"] != "Actual" || p["messageType"] == "Cancel" {
        return Ok(None);
    }
    Ok(Some(Alert {
        here: true,
        start: first_time(p, &["onset", "effective"])?,
        // "expires" is only when this message is replaced by the next one.
        end: first_time(p, &["ends", "expires"])?,
        level: level(p["severity"].as_str().unwrap_or("")),
        // "Wind Advisory" and "Winter Storm Watch" say how serious it is.
        event: p["event"].as_str().ok_or(())?.trim_end_matches(" Warning").to_string(),
        sent: p["sent"].as_str().and_then(time),
        by: string(p, "senderName").into(),
        title: either(p, "headline", "event").into(),
        text: words(string(p, "description"), string(p, "instruction")),
        area: string(p, "areaDesc").into(),
        ..Default::default()
    }))
}

fn eccc(f: &Value) -> Result<Option<Alert>, ()> {
    let p = &f["properties"];
    if p["status_en"] == "ended" {
        return Ok(None);
    }
    Ok(Some(Alert {
        here: true,
        start: first_time(p, &["validity_datetime", "publication_datetime"])?,
        end: first_time(p, &["event_end_datetime", "expiration_datetime"])?,
        level: match p["risk_colour_en"].as_str() {
            Some("red") => 3,
            Some("orange") => 2,
            _ => 1,
        },
        // The whole name: the licence allows no changes to a warning.
        event: capital(p["alert_short_name_en"].as_str().or_else(|| p["alert_name_en"].as_str()).ok_or(())?),
        sent: p["publication_datetime"].as_str().and_then(time),
        title: capital(string(p, "alert_name_en")),
        text: string(p, "alert_text_en").trim().into(),
        area: string(p, "feature_name_en").into(),
        ..Default::default()
    }))
}

fn curl(url: &str) -> std::process::Command {
    let mut curl = crate::web::curl(url, 18);
    curl.args(["-f", "--max-filesize", "33554432"]);
    curl
}

/// What MeteoAlarm's feed leaves out of a warning: who issued it, and the text.
#[derive(Debug, Clone, Default, PartialEq)]
struct Original {
    by: String,
    title: String,
    text: String,
}
fn parse_original(xml: &str) -> Option<Original> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let infos: Vec<_> = doc.root_element().children().filter(|n| n.has_tag_name("info")).collect();
    let english = infos.iter().find(|n| field(**n, "language").to_lowercase().starts_with("en"));
    let i = *english.or(infos.first())?;
    Some(Original {
        by: field(i, "senderName").into(),
        title: field(i, "headline").into(),
        text: words(field(i, "description"), field(i, "instruction")),
    })
}
fn fetch_original(link: &str) -> Option<Original> {
    let o = curl(link).output().ok().filter(|o| o.status.success())?;
    parse_original(std::str::from_utf8(&o.stdout).ok()?)
}

/// Download warnings. `etag` is the tag of the version the caller still has: if
/// that is the newest one, the server sends no data and this returns `None`.
/// Otherwise the new tag comes with the feed (empty if the server gave none).
fn fetch(source: &Source, url: &str, etag: &str) -> Result<Option<(Feed, String)>, String> {
    let mut curl = curl(url);
    // One more line after the feed.
    curl.args(["-w", "\n%{http_code} %header{etag}"]);
    if !etag.is_empty() {
        curl.args(["-H", &format!("If-None-Match: {etag}")]);
    }
    let o = curl.output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    let end = o.stdout.iter().rposition(|b| *b == b'\n').ok_or("no answer from curl")?;
    let line = String::from_utf8_lossy(&o.stdout[end + 1..]);
    match line.split_once(' ') {
        Some(("200", new)) => {
            let feed = source.parse(std::str::from_utf8(&o.stdout[..end]).map_err(|e| e.to_string())?)?;
            let new = new.trim();
            let good =
                new.len() <= 256 && new.bytes().all(|b| (0x20..0x7f).contains(&b)) && (new.starts_with('"') || new.starts_with("W/\""));
            Ok(Some((feed, if good { new.into() } else { String::new() })))
        }
        Some(("304", _)) if !etag.is_empty() => Ok(None),
        _ => Err("unexpected answer".into()),
    }
}

const EVERY: Duration = Duration::from_secs(300);
/// Download the whole feed at least this often, so that a wrong "nothing new"
/// from the server can't hide a warning for long.
const FULL_EVERY: Duration = Duration::from_secs(3600);
/// A feed this late for its next download is stale too. That happens when no
/// key has shown it for a while.
const OVERDUE: Duration = Duration::from_secs(60);

struct State {
    feed: Option<Arc<Feed>>,
    etag: String,
    /// When the whole feed was downloaded.
    at: Option<Instant>,
    due: Instant,
    busy: bool,
    failed: bool,
    /// Failures in a row.
    fails: u32,
}
impl State {
    fn new() -> State {
        State { feed: None, etag: String::new(), at: None, due: Instant::now(), busy: false, failed: false, fails: 0 }
    }
    /// The tag to ask with, or nothing if the whole feed is due.
    fn tag(&self) -> &str {
        if self.at.is_some_and(|t| t.elapsed() < FULL_EVERY) { &self.etag } else { "" }
    }
    fn take(&mut self, source: &Source, result: Result<Option<(Feed, String)>, String>) {
        self.busy = false;
        // Log only changes, or the log grows all day.
        let news = self.failed != result.is_err() || self.feed.is_none();
        self.failed = result.is_err();
        self.fails = if self.failed { self.fails + 1 } else { 0 };
        self.due = Instant::now() + if self.failed { crate::api::retry_after(self.fails) } else { EVERY };
        match result {
            Ok(new) => {
                if news {
                    eprintln!("{} warnings: ok", source.name());
                }
                let Some((feed, etag)) = new else { return };
                let old = self.feed.as_ref();
                if feed.unread > 0 && old.is_none_or(|d| d.unread != feed.unread) {
                    eprintln!("{} warnings: {} entries could not be read", source.name(), feed.unread);
                }
                let unknown = feed.unknown();
                if !unknown.is_empty() && old.is_none_or(|d| d.unknown() != unknown) {
                    let names: Vec<_> = unknown.into_iter().take(20).collect();
                    eprintln!("{} warnings: areas not recognised: {}", source.name(), names.join("; "));
                }
                if feed.alerts.iter().any(|a| !a.new_codes().is_empty()) {
                    emma::look_again();
                }
                (self.etag, self.at) = (etag, Some(Instant::now()));
                self.feed = Some(Arc::new(feed));
            }
            Err(e) => {
                if news {
                    eprintln!("{} warnings: failed: {e}", source.name());
                }
                // In case the server refused the tag, ask for the whole feed next.
                self.etag.clear();
            }
        }
    }
}

/// What is known of a source now.
pub struct Status {
    pub feed: Option<Arc<Feed>>,
    /// The last download failed, or is long overdue.
    pub stale: bool,
    /// When to ask again; nothing while a download is running.
    pub next: Option<Instant>,
}

/// The warnings of every source in use, shared by all keys.
pub struct Feeds {
    states: Mutex<HashMap<Source, State>>,
    /// Original warnings by their link, while the settings show them.
    originals: Mutex<HashMap<String, Original>>,
    /// Held while originals are fetched: whoever asks meanwhile gets the same ones.
    fetching: Mutex<()>,
    /// Told when a download has ended.
    notify: crate::Notify,
}
impl Feeds {
    pub fn new(notify: crate::Notify) -> Arc<Feeds> {
        Arc::new(Feeds { states: Mutex::default(), originals: Mutex::default(), fetching: Mutex::default(), notify })
    }
    /// The newest warnings there are. Starts a download when it is time for one,
    /// so whoever shows them has to ask again at `next`.
    pub fn get(self: &Arc<Feeds>, source: &Source) -> Status {
        if source.needs_areas() {
            emma::need();
        }
        let mut states = self.states.lock().unwrap();
        let s = states.entry(source.clone()).or_insert_with(State::new);
        let stale = s.failed || s.due.elapsed() > OVERDUE;
        if !s.busy && Instant::now() >= s.due {
            s.busy = true;
            let (feeds, source, etag) = (self.clone(), source.clone(), s.tag().to_string());
            std::thread::spawn(move || {
                let result =
                    std::panic::catch_unwind(|| fetch(&source, &source.url(), &etag)).unwrap_or_else(|_| Err("worker failed".into()));
                if let Some(s) = feeds.states.lock().unwrap().get_mut(&source) {
                    s.take(&source, result);
                }
                (feeds.notify)(json!({"event": "feedsChanged"}));
            });
        }
        Status { feed: s.feed.clone(), stale, next: (!s.busy).then_some(s.due) }
    }
    /// Sends the settings page the warnings its key shows, in the original words.
    /// Those that have to be fetched for that come in a second message.
    pub fn tell(self: &Arc<Feeds>, target: &Target, hours: i64, minimum: usize, send: impl Fn(Value) + Send + 'static) {
        let status = self.get(&target.source);
        let links: Vec<_> = {
            let now = crate::api::now_secs();
            let listed = status.feed.iter().flat_map(|f| f.select(target, now, hours, minimum).0);
            listed.filter(|a| !a.link.is_empty()).map(|a| a.link.clone()).take(MOST).collect()
        };
        let (feeds, target) = (self.clone(), target.clone());
        std::thread::spawn(move || {
            let missing: Vec<_> = {
                let mut have = feeds.originals.lock().unwrap();
                // Several pages may be asking, but old ones needn't stay for ever.
                if have.len() > 5 * MOST {
                    have.retain(|l, _| links.contains(l));
                }
                links.into_iter().filter(|l| !have.contains_key(l)).collect()
            };
            let list = |waiting: bool| {
                describe(&status, &target, crate::api::now_secs(), hours, minimum, &feeds.originals.lock().unwrap(), waiting)
            };
            send(list(!missing.is_empty()));
            if missing.is_empty() {
                return;
            }
            let turn = feeds.fetching.lock().unwrap_or_else(|e| e.into_inner());
            let missing: Vec<_> = {
                let have = feeds.originals.lock().unwrap();
                missing.into_iter().filter(|l| !have.contains_key(l)).collect()
            };
            let found: Vec<_> = std::thread::scope(|s| {
                let asked: Vec<_> = missing.iter().map(|l| s.spawn(|| fetch_original(l))).collect();
                missing.iter().zip(asked).filter_map(|(l, a)| Some((l.clone(), a.join().ok()??))).collect()
            });
            feeds.originals.lock().unwrap().extend(found);
            drop(turn);
            send(list(false));
        });
    }
    /// After the computer has slept, everything is old.
    pub fn woke(&self) {
        for s in self.states.lock().unwrap().values_mut() {
            (s.due, s.failed, s.fails) = (Instant::now(), true, 0);
        }
    }
}

/// The settings list no more warnings than this.
const MOST: usize = 20;

/// The list in the settings. `waiting` when more of the original texts is coming.
fn describe(
    status: &Status,
    t: &Target,
    now: i64,
    hours: i64,
    minimum: usize,
    originals: &HashMap<String, Original>,
    waiting: bool,
) -> Value {
    let mut answer = json!({"source": t.source.full_name(), "page": t.source.page(false), "hours": hours, "stale": status.stale});
    // The NWS has no such levels: the colours are made from its severity.
    answer["ownLevels"] = matches!(t.source, Source::Nws(..)).into();
    let Some(feed) = &status.feed else {
        answer["state"] = if status.stale { "offline" } else { "loading" }.into();
        return answer;
    };
    let (list, filtered) = feed.select(t, now, hours, minimum);
    let incomplete = feed.incomplete(t, now, hours, minimum);
    answer["state"] = match (incomplete, t.waiting()) {
        (true, true) => "loading",
        (true, false) => "incomplete",
        _ => "ok",
    }
    .into();
    answer["filtered"] = filtered.into();
    answer["more"] = list.len().saturating_sub(MOST).into();
    answer["list"] = list.iter().take(MOST).map(|a| {
        let o = originals.get(&a.link);
        let text = o.map_or(&a.text, |o| &o.text);
        json!({
            "event": a.event, "level": a.level, "start": a.start, "end": (a.end < i64::MAX / 2).then_some(a.end), "sent": a.sent, "area": a.area,
            "by": o.map_or(&a.by, |o| &o.by), "title": o.map(|o| &o.title).filter(|t| !t.is_empty()).unwrap_or(&a.title), "text": text,
            "waiting": waiting && o.is_none() && !a.link.is_empty(),
        })
    }).collect();
    answer
}

#[cfg(test)]
mod tests {
    use super::{Source, State, Target};
    fn fi(region: &str) -> Target {
        Target::finland(region)
    }
    #[test]
    fn cancellation() {
        let alert = r#"<entry><alert><status>Actual</status><scope>Public</scope><msgType>Alert</msgType><identifier>a</identifier><info><language>en-GB</language><onset>2026-01-01T10:00:00Z</onset><expires>2026-01-01T11:00:00Z</expires></info></alert></entry>"#;
        let cancel = "<entry><alert><status>Actual</status><scope>Public</scope><msgType>Cancel</msgType><references>x,a,ts</references></alert></entry>";
        let xml = |c: &str| {
            format!(
                r#"<feed xmlns="http://www.w3.org/2005/Atom"><id>https://alerts.fmi.fi/cap/feed/atom_en-GB.xml</id><updated>2026-01-01T11:00:00Z</updated>{alert}{c}</feed>"#
            )
        };
        let feed = super::parse_fmi(&xml("")).unwrap();
        assert_eq!((feed.alerts.len(), feed.unread), (1, 0));
        assert!(super::parse_fmi(&xml(cancel)).unwrap().alerts.is_empty());
        // Broken entries leave the good one, and are counted...
        let broken = |id: &str| alert.replace("<identifier>a<", &format!("<identifier>{id}<")).replace("2026-01-01T11:00:00Z", "soon");
        let feed = super::parse_fmi(&xml(&(broken("b") + "<entry/>"))).unwrap();
        assert_eq!((feed.alerts.len(), feed.unread), (1, 2));
        // ...unless they have been cancelled.
        let feed = super::parse_fmi(&xml(&(broken("b") + &cancel.replace("x,a,ts", "x,b,ts")))).unwrap();
        assert_eq!((feed.alerts.len(), feed.unread), (1, 0));
        assert!(super::parse_fmi("<feed/>").is_err());
    }
    const SAMPLE: &str = include_str!("../tests/fmi-areas.xml");
    #[test]
    fn unchanged_feed_is_not_downloaded_again() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        // Gives up after a while, or the test would hang if curl never came.
        let accept = || {
            (0..1000).find_map(|_| {
                let c = server.accept().ok();
                if c.is_none() {
                    std::thread::sleep(super::Duration::from_millis(10));
                }
                c
            })
        };
        let url = format!("http://{}/feed", server.local_addr().unwrap());
        // Answers one request, and returns the tag it was asked about.
        let ask = |etag: &str, status: &str, headers: &str, body: &str| {
            std::thread::scope(|s| {
                let asked = s.spawn(|| {
                    let mut c = accept().expect("curl did not connect").0;
                    let lines = BufReader::new(c.try_clone().unwrap()).lines().map_while(Result::ok);
                    let head: Vec<_> = lines.take_while(|l| !l.is_empty()).collect();
                    let length = if status.starts_with("304") { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
                    write!(c, "HTTP/1.1 {status}\r\nConnection: close\r\n{headers}{length}\r\n{body}").unwrap();
                    head.iter().find_map(|l| l.strip_prefix("If-None-Match: ").map(String::from))
                });
                (super::fetch(&Source::Fmi, &url, etag), asked.join().unwrap())
            })
        };
        let tag = "ETag: \"v1\"\r\n";
        let (feed, asked) = ask("", "200 OK", tag, SAMPLE);
        let (feed, etag) = feed.unwrap().unwrap();
        assert_eq!((etag.as_str(), asked), ("\"v1\"", None));
        assert_eq!(feed.alerts.len(), super::parse_fmi(SAMPLE).unwrap().alerts.len());
        let mut state = State::new();
        state.take(&Source::Fmi, Ok(Some((feed, etag.clone()))));
        assert_eq!(state.tag(), "\"v1\"");
        state.at = super::Instant::now().checked_sub(super::FULL_EVERY);
        assert_eq!(state.tag(), "");
        let (same, asked) = ask(&etag, "304 Not Modified", tag, "");
        assert!(same.unwrap().is_none());
        assert_eq!(asked.as_deref(), Some("\"v1\""));
        // A new feed, also from a server that gives no tag.
        assert_eq!(ask("\"v1\"", "200 OK", "ETag: W/\"v2\"\r\n", SAMPLE).0.unwrap().unwrap().1, "W/\"v2\"");
        for odd in ["", "ETag: *\r\n", "ETag: \"ä\"\r\n"] {
            assert_eq!(ask("\"v1\"", "200 OK", odd, SAMPLE).0.unwrap().unwrap().1, "", "{odd}");
        }
        // Nothing else may pass for "nothing new".
        assert!(ask("", "304 Not Modified", tag, "").0.is_err());
        for (status, body) in
            [("200 OK", ""), ("200 OK", "<feed"), ("204 No Content", ""), ("302 Found", ""), ("500 Oops", ""), ("404 Not Found", "")]
        {
            assert!(ask("\"v1\"", status, tag, body).0.is_err(), "{status}");
        }
    }

    #[test]
    fn real_warnings_find_their_region() {
        let feed = super::parse_fmi(SAMPLE).unwrap();
        let areas: Vec<_> = feed.alerts.iter().map(|a| a.areas.clone()).collect();
        assert_eq!(areas, [vec!["FI-10", "FI-14"], vec!["FI-14", "FI-05", "FI-10"], vec![], vec![]] as [Vec<&str>; 4]);
        // Sea areas and lakes are shown only for the whole country, and are no
        // reason to say "Incomplete".
        assert!(feed.unknown().is_empty());
        assert!(feed.alerts.iter().all(|a| a.covers(&fi("all")) && !a.covers(&fi("FI-19"))));
        assert!(!feed.incomplete(&fi("FI-19"), feed.alerts[0].start, 120, 1));
    }
    #[test]
    fn one_card_for_a_warning_in_parts() {
        let alert = |event: &str, level, start| super::Alert {
            areas: vec!["FI-14".into()],
            start,
            end: 90,
            level,
            event: event.into(),
            ..Default::default()
        };
        let alerts =
            vec![alert("Traffic", 1, 50), alert("Wind", 1, 50), alert("Traffic", 1, 50), alert("Traffic", 2, 50), alert("Traffic", 1, 10)];
        let feed = super::Feed { alerts, ..Default::default() };
        let show = |region, minimum| {
            let (list, filtered) = feed.select(&fi(region), 20, 1, minimum);
            (list.iter().map(|a| (a.event.as_str(), a.level, a.start)).collect::<Vec<_>>(), filtered)
        };
        // In force now first, then the most severe.
        assert_eq!(show("FI-14", 1), (vec![("Traffic", 1, 10), ("Traffic", 2, 50), ("Traffic", 1, 50), ("Wind", 1, 50)], false));
        assert_eq!(show("FI-14", 2), (vec![("Traffic", 2, 50)], true));
        assert_eq!(show("FI-19", 2), (vec![], false));
        // For the whole country they may be different places.
        assert_eq!(show("all", 1).0.len(), 5);
    }
    #[test]
    fn a_warning_that_goes_on_is_one() {
        let alert = |event: &str, level, start, end| super::Alert { event: event.into(), level, start, end, ..Default::default() };
        let h = 3600;
        let all = [
            alert("Wind", 1, 0, h),
            alert("Wind", 2, h, 2 * h),
            alert("Wind", 1, h, 2 * h),
            alert("Wind", 1, 2 * h + 60, 3 * h),
            alert("Wind", 1, 4 * h, 5 * h),
            alert("Rain", 1, h, 2 * h),
        ];
        let list = super::joined(&all.iter().collect::<Vec<_>>(), &fi("FI-19"));
        let short: Vec<_> = list.iter().map(|a| (a.event.as_str(), a.level, a.start / h, a.end / h)).collect();
        assert_eq!(super::joined(&all.iter().collect::<Vec<_>>(), &fi("all")).len(), 6);
        assert_eq!(short, [("Wind", 1, 0, 3), ("Wind", 2, 1, 2), ("Wind", 1, 4, 5), ("Rain", 1, 1, 2)]);
    }
    #[test]
    fn fmi_has_finnish_names() {
        // As in the feed of 2026-12-28.
        let xml = SAMPLE.replacen(
            "<cap:info>",
            "<cap:info><cap:language>fi-FI</cap:language><cap:event>Liikennesää</cap:event></cap:info><cap:info>",
            1,
        );
        let a = &super::parse_fmi(&xml).unwrap().alerts;
        assert_eq!((a[0].event.as_str(), a[0].finnish.as_str(), a[1].finnish.as_str()), ("Traffic weather", "Liikennesää", ""));
    }
    #[test]
    fn warning_for_turku_only() {
        let local = |number: &str| {
            let one = SAMPLE.split("<entry>").take(2).collect::<Vec<_>>().join("<entry>") + "</feed>";
            let (head, rest) = one.split_once("<cap:area>").unwrap();
            let tail = rest.rsplit_once("</cap:area>").unwrap().1;
            super::parse_fmi(&format!("{head}<cap:area><cap:areaDesc>Turku</cap:areaDesc>{number}</cap:area>{tail}")).unwrap()
        };
        let code = |kind: &str, value: &str| {
            format!("<cap:geocode><cap:valueName>{kind}</cap:valueName><cap:value>{value}</cap:value></cap:geocode>")
        };
        let feed = local(&code("FI-kuntanumero", "853"));
        let start = feed.alerts[0].start;
        assert!(feed.alerts[0].covers(&fi("FI-19")) && !feed.alerts[0].covers(&fi("FI-18")));
        assert!(!feed.incomplete(&fi("FI-19"), start, 0, 1) && !feed.incomplete(&fi("FI-18"), start, 0, 1));
        // An area that isn't recognised: a new municipality, another kind of
        // code, or none at all. The key must not say "No alerts".
        for codes in [code("FI-kuntanumero", "999"), code("ISO 3166-2", "FI"), code("NUTS3", "FI1C1"), String::new()] {
            let feed = local(&codes);
            assert_eq!((feed.alerts[0].areas.len(), feed.unknown().len()), (0, 1), "{codes}");
            assert!(feed.incomplete(&fi("FI-19"), start, 0, 1), "{codes}");
            // The whole country shows the warning itself. Otherwise only a
            // warning the key would show counts: not too low, late or old.
            assert!(!feed.incomplete(&fi("all"), start, 0, 1));
            assert!(!feed.incomplete(&fi("FI-19"), start, 0, 2) && feed.select(&fi("FI-19"), start, 0, 2).1);
            assert!(!feed.select(&fi("FI-19"), start, 0, 1).1);
            assert!(!feed.incomplete(&fi("FI-19"), start - 7200, 1, 1) && feed.incomplete(&fi("FI-19"), start - 7200, 2, 1));
            assert!(!feed.incomplete(&fi("FI-19"), feed.alerts[0].end, 120, 1));
        }
        // One recognised code is enough when an area has several.
        let both = local(&(code("NUTS3", "FI1C1") + &code("FI-kuntanumero", "853")));
        assert!(both.alerts[0].covers(&fi("FI-19")) && both.unknown().is_empty());
        // Two regions in one area: both count, and an unknown one is noticed.
        let two = local(&(code("FI-kuntanumero", "091") + &code("ISO 3166-2", "FI-19")));
        assert_eq!(two.alerts[0].areas, ["FI-18", "FI-19"]);
        let half = local(&(code("FI-kuntanumero", "091") + &code("FI-kuntanumero", "999")));
        assert!(half.incomplete(&fi("FI-19"), start, 0, 1) && !half.incomplete(&fi("FI-18"), start, 0, 1));
        assert!(local(&(code("METAREA", "B4E") + &code("FI-kuntanumero", "999"))).incomplete(&fi("FI-19"), start, 0, 1));
        // A warning without any area.
        let xml = SAMPLE.replace("cap:area>", "cap:other>");
        assert!(super::parse_fmi(&xml).unwrap().incomplete(&fi("FI-19"), start, 120, 1));
    }

    #[test]
    fn every_country_has_the_right_source() {
        let source = |country: &str, lat, lon| Target::at(country, lat, lon, None, "").map(|t| (t.source.name(), t.source.url()));
        assert_eq!(source("FI", 60.17, 24.94), None); // its region has to be found first
        assert_eq!(Target::at("AX", 60.098, 19.934, None, "").unwrap().codes, ["FI-01"]);
        assert_eq!(Target::at("FI", 60.17, 24.94, Some("FI-10"), "").unwrap().codes, ["FI-10"]);
        // weather.gov refuses "40.70", and "-0" is no longitude.
        assert_eq!(source("US", 40.7012, -73.9999).unwrap().1, "https://api.weather.gov/alerts/active?point=40.7,-74");
        assert!(source("DE", 52.52, -0.001).unwrap().1.ends_with("lon=0"));
        assert!(source("CA", 45.42, -75.7).unwrap().1.ends_with("bbox=-75.7,45.42,-75.7,45.42"));
        assert_eq!(source("NO", 69.65, 18.96).unwrap().0, "MET");
        assert!(source("FR", 43.949, 4.806).unwrap().1.ends_with("atom-france"));
        assert!(source("GB", 51.5, -0.12).unwrap().1.ends_with("atom-united-kingdom"));
        assert_eq!(source("BR", -23.5, -46.6), None);
        assert_eq!(source("", 0.0, 0.0), None);
    }

    /// A MeteoAlarm feed with one entry for each of these areas.
    fn meteoalarm(entries: &[(&str, &str, &str)]) -> super::Feed {
        let entries: String = entries.iter().map(|(area, title, severity)| format!(
            r#"<entry>{area}<cap:areaDesc>X</cap:areaDesc><cap:event>Vindstyrka</cap:event><cap:expires>2026-12-29T00:00:00+01:00</cap:expires>
            <cap:onset>2026-12-28T05:00:07+00:00</cap:onset><cap:severity>{severity}</cap:severity><cap:scope>Public</cap:scope>
            <cap:message_type>Alert</cap:message_type><cap:status>Actual</cap:status><title>{title}</title></entry>"#)).collect();
        Source::MeteoAlarm("x").parse(&format!(
            r#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:cap="urn:oasis:names:tc:emergency:cap:1.2"><id>tag:meteoalarm.org,2021-02-19:FR</id>{entries}</feed>"#)).unwrap()
    }
    const NOON: i64 = 1798459200; // 2026-12-28 12:00 UTC
    #[test]
    fn meteoalarm_by_code_or_outline() {
        // France gives a NUTS code, and the real one only in the link.
        let link = |code: &str| {
            format!(
                r#"<cap:geocode><valueName>NUTS3</valueName><value>FR826</value></cap:geocode><link href="https://meteoalarm.org?geocode=EMMA_ID:{code}" hreflang="en"/>"#
            )
        };
        let avignon = Target::at("FR", 43.949, 4.806, None, "Avignon").unwrap();
        let lyon = Target::at("FR", 45.764, 4.836, None, "Lyon").unwrap();
        let orange = "Orange Snow-ice Warning issued for France - Vaucluse";
        let feed = meteoalarm(&[(&link("FR030"), orange, "Moderate")]);
        let (list, _) = feed.select(&avignon, NOON, 0, 1);
        // The colour in the title counts, not the severity.
        assert_eq!((list.len(), list[0].level, list[0].event.as_str()), (1, 2, "Snow, ice"));
        assert_eq!((list[0].start, list[0].end), (NOON - 7 * 3600 + 7, NOON + 11 * 3600));
        assert!(feed.select(&lyon, NOON, 0, 1).0.is_empty() && !feed.incomplete(&lyon, NOON, 0, 1));
        // A new code could be anywhere; a sea area is not on land.
        assert!(meteoalarm(&[(&link("FR999"), orange, "")]).incomplete(&lyon, NOON, 0, 1));
        assert!(!meteoalarm(&[(&link("FR801"), orange, "")]).incomplete(&lyon, NOON, 0, 1));
        assert_eq!(meteoalarm(&[(&link("FR999"), orange, "")]).unknown().into_iter().collect::<Vec<_>>(), ["X (FR999)"]);
        // Switzerland's areas aren't in the table: a code there can't be ruled out.
        let zurich = Target::at("CH", 47.37, 8.54, None, "").unwrap();
        assert!(meteoalarm(&[(&link("CH001"), orange, "")]).incomplete(&zurich, NOON, 0, 1));
        // Sweden gives outlines instead.
        let square = "<cap:polygon>57,17 57,19 58,19 58,17 57,17</cap:polygon>";
        let feed = meteoalarm(&[
            (square, "Yellow Wind Warning issued for Sweden - Gotland", "Severe"),
            (square, "Green Wind Warning issued for Sweden - Gotland", ""),
            (square, "Something new", "Severe"),
        ]);
        let visby = Target::at("SE", 57.63, 18.3, None, "Visby").unwrap();
        let list: Vec<_> = feed.select(&visby, NOON, 0, 1).0.iter().map(|a| (a.level, a.event.as_str())).collect();
        assert_eq!(list, [(2, "Vindstyrka"), (1, "Wind")]);
        let malmo = Target::at("SE", 55.6, 13.0, None, "").unwrap();
        assert!(feed.select(&malmo, NOON, 0, 1).0.is_empty() && !feed.incomplete(&malmo, NOON, 0, 1));
        assert!(Source::MeteoAlarm("x").parse("<feed/>").is_err());
    }

    /// Reads one entry of a service that is asked about a place.
    fn one(source: &Source, list: &str, entry: serde_json::Value) -> super::Feed {
        source.parse(&serde_json::json!({list: [entry]}).to_string()).unwrap()
    }
    #[test]
    fn services_asked_about_a_place() {
        use serde_json::json;
        let here = || (String::from("0"), String::from("0"));
        let (dwd, met, nws, eccc) = (
            Source::Dwd(here().0, here().1),
            Source::MetNorway(here().0, here().1),
            Source::Nws(here().0, here().1),
            Source::Eccc(here().0, here().1),
        );
        let show = |feed: &super::Feed| {
            let t = Target::at("US", 40.7, -74.0, None, "").unwrap();
            feed.select(&t, NOON, 48, 1).0.iter().map(|a| (a.level, a.event.clone(), a.start - NOON, a.end - NOON)).collect::<Vec<_>>()
        };
        let h = 3600;
        // Cut down from real answers of 2026-12-28.
        let a = json!({"status": "actual", "onset": "2026-12-28T08:00:00+00:00", "expires": "2026-12-28T17:00:00+00:00", "severity": "moderate", "event_en": "GALE-FORCE gusts", "event_de": "STURMBÖEN"});
        assert_eq!(show(&one(&dwd, "alerts", a.clone())), [(2, "Gale-force gusts".into(), -4 * h, 5 * h)]);
        let mut open = a;
        open["severity"] = json!("extreme");
        assert_eq!(show(&one(&dwd, "alerts", open.clone()))[0].0, 4);
        open["expires"] = json!(null);
        assert!(show(&one(&dwd, "alerts", open))[0].3 > 365 * 24 * h);
        let a = json!({"properties": {"status": "Actual", "type": "Alert", "awareness_level": "3; orange; Severe", "eventAwarenessName": "Heavy rain", "eventEndingTime": "2026-12-29T06:00:00+00:00"}, "when": {"interval": ["2026-12-28T06:00:00+00:00", "2026-12-29T06:00:00+00:00"]}});
        assert_eq!(show(&one(&met, "features", a)), [(2, "Heavy rain".into(), -6 * h, 18 * h)]);
        let a = json!({"properties": {"status": "Actual", "messageType": "Update", "severity": "Severe", "event": "Winter Storm Warning", "onset": "2026-12-28T10:00:00-05:00", "effective": "2026-12-28T04:00:00-05:00", "expires": "2026-12-28T16:00:00-05:00", "ends": "2026-12-29T10:00:00-05:00"}});
        assert_eq!(show(&one(&nws, "features", a.clone())), [(2, "Winter Storm".into(), 3 * h, 27 * h)]);
        // No separate end: the message's own.
        let mut b = a.clone();
        b["properties"]["ends"] = json!(null);
        assert_eq!(show(&one(&nws, "features", b))[0].3, 9 * h);
        let mut test = a.clone();
        test["properties"]["status"] = json!("Test");
        assert!(show(&one(&nws, "features", test)).is_empty());
        let a = json!({"properties": {"alert_short_name_en": "wind warning", "risk_colour_en": "orange", "status_en": "continued", "validity_datetime": "2026-12-28T14:00:00.000Z", "event_end_datetime": "2026-12-29T00:00:00.000Z"}});
        assert_eq!(show(&one(&eccc, "features", a.clone())), [(2, "Wind warning".into(), 2 * h, 12 * h)]);
        let mut ended = a;
        ended["properties"]["status_en"] = json!("ended");
        assert!(show(&one(&eccc, "features", ended)).is_empty());
        for (s, list) in [(&dwd, "alerts"), (&met, "features"), (&nws, "features"), (&eccc, "features")] {
            // An entry that can't be read is counted, and an error page is no feed.
            assert_eq!(one(s, list, json!({"status": "actual", "properties": {"status": "Actual"}})).unread, 1);
            assert!(s.parse("{\"detail\": \"no\"}").is_err() && s.parse("<html>").is_err());
        }
    }

    #[test]
    fn the_settings_list_has_the_original() {
        use super::{Feed, Original, Status, describe, norwegian_time, parse_original};
        use serde_json::json;
        let list = |feed: Feed, t: &Target, originals: &[(&str, Original)], waiting| {
            let status = Status { feed: Some(feed.into()), stale: false, next: None };
            describe(&status, t, NOON, 48, 1, &originals.iter().map(|(l, o)| (l.to_string(), o.clone())).collect(), waiting)
        };
        // MeteoAlarm's own feed has no text: it is in the original.
        let link = "https://feeds.meteoalarm.org/api/v1/warnings/feeds-france/1";
        let entry = format!(
            r#"<link href="https://meteoalarm.org?geocode=EMMA_ID:FR030"/><link type="application/cap+xml" href="{link}"/><cap:sent>2026-12-28T05:00:00+00:00</cap:sent>"#
        );
        let feed = || meteoalarm(&[(&entry, "Orange Wind Warning issued for France - Vaucluse", "")]);
        let avignon = Target::at("FR", 43.949, 4.806, None, "Avignon").unwrap();
        let first = list(feed(), &avignon, &[], true);
        assert_eq!(first["ownLevels"], false);
        assert_eq!((&first["source"], &first["state"], &first["hours"]), (&json!("EUMETNET – MeteoAlarm"), &json!("ok"), &json!(48)));
        let w = &first["list"][0];
        assert_eq!(
            (&w["event"], &w["level"], &w["sent"], &w["waiting"]),
            (&json!("Wind"), &json!(2), &json!(NOON - 7 * 3600), &json!(true))
        );
        assert_eq!(w["title"], "Orange Wind Warning issued for France - Vaucluse");
        let cap = r#"<alert xmlns="urn:oasis:names:tc:emergency:cap:1.2"><info><language>fr-FR</language><description>Vent</description></info>
            <info><language>en-GB</language><senderName>Météo-France</senderName><headline>Wind in Vaucluse</headline><description>Mistral &lt;100 km/h&gt;</description><instruction>Take care.</instruction></info></alert>"#;
        let original = parse_original(cap).unwrap();
        let w = list(feed(), &avignon, &[(link, original)], false)["list"][0].clone();
        assert_eq!(
            (&w["by"], &w["title"], &w["text"], &w["waiting"]),
            (&json!("Météo-France"), &json!("Wind in Vaucluse"), &json!("Mistral <100 km/h>\n\nTake care."), &json!(false))
        );
        assert!(parse_original("<html>").is_none());
        // Nothing is fetched from other addresses.
        let odd = entry.replace("feeds.meteoalarm.org", "example.com");
        assert_eq!(meteoalarm(&[(&odd, "Orange Wind Warning issued for France - X", "")]).alerts[0].link, "");
        // FMI sends everything at once.
        let xml = SAMPLE.replace("<cap:info>", "<cap:sent>2026-12-28T11:47:52+02:00</cap:sent><cap:info>")
            .replace("<cap:onset>", "<cap:senderName>Finnish Meteorological Institute</cap:senderName><cap:headline>Yellow warning</cap:headline><cap:description>Slippery.</cap:description><cap:onset>");
        for a in &super::parse_fmi(&xml).unwrap().alerts {
            assert_eq!((a.sent, a.title.as_str(), a.text.as_str()), (Some(NOON - 8 * 900 - 728), "Yellow warning", "Slippery."));
            assert!(a.by.ends_with("Institute") && !a.area.is_empty());
        }
        assert_eq!(super::parse_fmi(SAMPLE).unwrap().alerts[0].title, "Traffic weather warning");
        // One without an end, and nothing at all.
        let open = Feed { alerts: vec![super::Alert { here: true, end: i64::MAX / 2, level: 1, ..Default::default() }], unread: 0 };
        assert_eq!(list(open, &avignon, &[], false)["list"][0]["end"], json!(null));
        assert_eq!(list(Feed::default(), &avignon, &[], false)["list"], json!([]));
        let none = Status { feed: None, stale: true, next: None };
        assert_eq!(describe(&none, &avignon, NOON, 6, 1, &Default::default(), false)["state"], "offline");
        assert_eq!(norwegian_time("2.49.0.1.578.0.261228100000.0817_1_0"), Some(NOON - 2 * 3600));
        assert_eq!(norwegian_time("x"), None);
    }
}
