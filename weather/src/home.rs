//! The place chosen last. Keys without a place of their own take it, so the
//! place is asked only the first time, for weather and warnings together.
//! OpenDeck keeps it in the plugin's global settings.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use deck_sdk::Deck;
use serde_json::{Value, json};

use crate::{api, emma};

pub struct Home {
    deck: Deck,
    state: Mutex<State>,
    /// Places whose country is being looked up, by their coordinates.
    lookups: Mutex<HashMap<String, Lookup>>,
    /// Told when there is a place to take ("homeChanged"), or a country has been
    /// found ("placeFound").
    notify: crate::Notify,
}
/// The country's ISO letters (empty if it has no source), and the region in Finland.
pub type Country = (String, Option<String>);
#[derive(Clone)]
enum Lookup {
    Busy,
    Found(Country),
    /// Not again before this, and how many times it has failed.
    Failed(Instant, u32),
}
#[derive(Default)]
struct State {
    place: Option<Value>,
    /// OpenDeck has said what the place is, or one has been chosen since.
    known: bool,
}

impl Home {
    pub fn new(deck: Deck, notify: crate::Notify) -> Arc<Home> {
        Arc::new(Home { deck, state: Mutex::default(), lookups: Mutex::default(), notify })
    }
    pub fn known(&self) -> bool {
        self.state.lock().unwrap().known
    }
    pub fn place(&self) -> Option<Value> {
        self.state.lock().unwrap().place.clone()
    }
    /// OpenDeck's answer at the start. A place chosen before it came stays.
    pub fn learn(&self, settings: &Value) {
        let mut s = self.state.lock().unwrap();
        if !s.known {
            *s = State { place: place_of(settings), known: true };
        }
    }
    pub fn remember(&self, place: Value) {
        let mut s = self.state.lock().unwrap();
        s.known = true;
        if s.place.as_ref() != Some(&place) {
            self.deck.set_global_settings(&place);
            s.place = Some(place);
            drop(s);
            (self.notify)(json!({"event": "homeChanged"}));
        }
    }
    /// Fill in the country of a place that was saved without one: by an older
    /// version, or typed as coordinates. Returns whether it changed. If the answer
    /// isn't here yet, "placeFound" tells when to ask again.
    pub fn complete(self: &Arc<Home>, place: &mut Value) -> bool {
        if !unfinished(place) {
            return false;
        }
        let Some((lat, lon)) = coords(place) else { return false };
        let at = format!("{lat:.4},{lon:.4}");
        let mut lookups = self.lookups.lock().unwrap();
        let fails = match lookups.get(&at) {
            Some(Lookup::Found(country)) => {
                fill(place, country);
                return true;
            }
            Some(Lookup::Busy) => return false,
            Some(Lookup::Failed(due, _)) if Instant::now() < *due => return false,
            Some(Lookup::Failed(_, fails)) => *fails,
            None => 0,
        };
        lookups.insert(at.clone(), Lookup::Busy);
        let (home, name) = (self.clone(), place["place"].as_str().unwrap_or("").to_string());
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(|| look_up(&name, lat, lon)).unwrap_or_else(|_| Err("worker failed".into()));
            let result = match result {
                Ok(country) => {
                    home.learn_country((lat, lon), &country);
                    Lookup::Found(country)
                }
                Err(e) => {
                    if fails == 0 {
                        eprintln!("Country of a place: {e}");
                    }
                    Lookup::Failed(Instant::now() + api::retry_after(fails + 1), fails + 1)
                }
            };
            home.lookups.lock().unwrap().insert(at, result);
            (home.notify)(json!({"event": "placeFound"}));
        });
        false
    }
    /// The remembered place may be the one that had no country.
    fn learn_country(&self, at: (f64, f64), country: &Country) {
        let mut s = self.state.lock().unwrap();
        if let Some(place) = &mut s.place
            && unfinished(place)
            && coords(place) == Some(at)
        {
            fill(place, country);
            self.deck.set_global_settings(place);
        }
    }
    #[cfg(test)]
    pub fn forget(&self) {
        *self.state.lock().unwrap() = State::default();
    }
}

/// A place that needs its country, or in Finland its region, looked up.
pub fn unfinished(place: &Value) -> bool {
    coords(place).is_some() && (!place["country"].is_string() || place["country"] == "FI" && !place["region"].is_string())
}
fn fill(place: &mut Value, (country, region): &Country) {
    place["country"] = country.as_str().into();
    if let Some(r) = region {
        place["region"] = r.as_str().into();
    }
}

/// The town search knows the country of a place that came from it. One that was
/// typed as coordinates is looked for on the map of the warning areas.
fn look_up(name: &str, lat: f64, lon: f64) -> Result<Country, String> {
    if cfg!(test) {
        return Err("not in tests".into());
    }
    if name.chars().count() >= 2
        && let Some(found) = same_town(&api::geocode(name, "en")?, lat, lon)
    {
        return Ok(found);
    }
    // Far from Europe there is no need to download its map.
    if !(27.0..=72.0).contains(&lat) || !(-32.0..=46.0).contains(&lon) {
        return Ok((String::new(), None));
    }
    let areas = emma::wait().ok_or("no map of the areas")?;
    let country = areas.country_at((lon, lat)).unwrap_or("").to_string();
    let region = if country == "FI" { areas.finnish_region((lon, lat)).map(String::from) } else { None };
    // Finland without a region has no source, and must not be looked up for ever.
    Ok(if country == "FI" && region.is_none() { (String::new(), None) } else { (country, region) })
}
/// The one of these towns that is at the place, within about 5 km.
fn same_town(towns: &[api::Place], lat: f64, lon: f64) -> Option<Country> {
    let near = |p: &&api::Place| (p.lat - lat).hypot((p.lon - lon) * lat.to_radians().cos()) < 0.045;
    let town = towns.iter().filter(near).find(|p| !p.country.is_empty() && (p.country != "FI" || p.region.is_some()))?;
    Some((town.country.clone(), town.region.map(String::from)))
}

/// The chosen place, or nothing if there is none (or it makes no sense).
pub fn coords(settings: &Value) -> Option<(f64, f64)> {
    let num = |k: &str| {
        let v = &settings[k];
        v.as_f64().or_else(|| v.as_str()?.trim().replace(',', ".").parse().ok())
    };
    let (lat, lon) = (num("lat")?, num("lon")?);
    (lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some((lat, lon))
}

/// Two decimals are about a kilometre: enough for the weather, and no more than
/// others need to know.
pub fn short(v: f64) -> String {
    format!("{}", (v * 100.0).round() / 100.0 + 0.0)
}

/// About 100 m, for the forecast. Kilometres would do for the weather itself, but
/// Open-Meteo corrects the temperature for the height, and on a mountainside
/// a kilometre is several degrees.
pub fn about(v: f64) -> String {
    format!("{}", (v * 1000.0).round() / 1000.0 + 0.0)
}

/// yr.no's page for a place.
pub fn forecast_page(settings: &Value) -> Option<String> {
    let (lat, lon) = coords(settings)?;
    Some(crate::feeds::forecast_page(&short(lat), &short(lon)))
}

/// The part of the settings that says where it is.
pub fn place_of(settings: &Value) -> Option<Value> {
    let (lat, lon) = coords(settings)?;
    let mut place = json!({"lat": lat, "lon": lon, "place": settings["place"].as_str().unwrap_or_default()});
    for k in ["country", "region"] {
        if settings[k].is_string() {
            place[k] = settings[k].clone();
        }
    }
    Some(place)
}

/// Where a place's warnings come from. `None` without a place, or when it is
/// `unfinished`; the inner `None` when its country has no source.
pub fn target(settings: &Value) -> Option<Option<crate::feeds::Target>> {
    let (lat, lon) = coords(settings).filter(|_| !unfinished(settings))?;
    let country = settings["country"].as_str().unwrap_or("");
    Some(crate::feeds::Target::at(country, lat, lon, settings["region"].as_str(), settings["place"].as_str().unwrap_or("")))
}

#[test]
fn the_country_of_an_old_place() {
    let town = |name: &str, lat, lon, country: &str, region| api::Place {
        name: name.into(),
        detail: String::new(),
        lat,
        lon,
        country: country.into(),
        region,
    };
    // Two towns of the same name, in different regions.
    let towns = [town("Helsinki", 61.12, 27.84, "FI", Some("FI-02")), town("Helsinki", 60.16952, 24.93545, "FI", Some("FI-18"))];
    assert_eq!(same_town(&towns, 60.16952, 24.93545), Some(("FI".into(), Some("FI-18".into()))));
    assert_eq!(same_town(&towns, 60.6, 24.93545), None);
    assert_eq!(same_town(&[town("X", 1.0, 2.0, "FI", None), town("X", 1.0, 2.0, "", None)], 1.0, 2.0), None);

    let (deck, sent) = Deck::unconnected();
    let home = Home::new(deck, Arc::new(|_| {}));
    let old = json!({"lat": 60.16952, "lon": 24.93545, "place": "Helsinki"});
    home.learn(&old);
    let mut key = old.clone();
    assert!(unfinished(&key) && target(&key).is_none() && !home.complete(&mut key) && key == old);
    let country = ("FI".to_string(), Some("FI-18".to_string()));
    home.learn_country((60.16952, 24.93545), &country);
    // The lookup that `complete` started must be over, or its answer could replace this one.
    while matches!(home.lookups.lock().unwrap().get("60.1695,24.9354"), Some(Lookup::Busy)) {
        std::thread::yield_now();
    }
    home.lookups.lock().unwrap().insert("60.1695,24.9354".into(), Lookup::Found(country));
    assert!(home.complete(&mut key) && !home.complete(&mut key));
    assert_eq!((&key["country"], &key["region"]), (&json!("FI"), &json!("FI-18")));
    assert_eq!(target(&key).unwrap().unwrap().source, crate::feeds::Source::Fmi);
    // The remembered place gets it too, for the keys to come.
    assert_eq!(home.place(), Some(key));
    assert!(sent.try_iter().any(|m| m.contains("setGlobalSettings") && m.contains("FI-18")));
    // Looked up without result: it has no source, and isn't asked about again.
    let nowhere = json!({"lat": 0, "lon": 0, "country": ""});
    assert!(!unfinished(&nowhere) && target(&nowhere) == Some(None) && !unfinished(&json!({})));
}
