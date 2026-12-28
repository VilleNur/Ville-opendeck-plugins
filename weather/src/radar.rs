//! Keeps MET Norway's radar nowcast fresh for the weather keys that use it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::api::{self, Radar};

const EVERY: Duration = Duration::from_secs(300);
/// Ask again this seldom where there is no radar.
const NONE_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Rain moves on: older than this it is no better than the forecast.
const MAX_AGE: i64 = 30 * 60;

struct State {
    data: Option<Radar>,
    due: Instant,
    busy: bool,
    fails: u32,
}

pub struct Radars {
    places: Mutex<HashMap<(String, String), State>>,
    /// Told when a download has ended.
    notify: crate::Notify,
}

impl Radars {
    pub fn new(notify: crate::Notify) -> Arc<Radars> {
        Arc::new(Radars { places: Mutex::default(), notify })
    }
    /// The newest radar data for a place, if it has any. Starts a download when
    /// it is time for one.
    pub fn get(self: &Arc<Radars>, lat: f64, lon: f64) -> Option<Radar> {
        // Roughly the Nordic countries; nobody else needs to be asked about.
        if !(54.0..=72.0).contains(&lat) || !(3.0..=33.0).contains(&lon) {
            return None;
        }
        let at = (format!("{lat:.2}"), format!("{lon:.2}"));
        let mut places = self.places.lock().unwrap();
        let s = places.entry(at.clone()).or_insert_with(|| State { data: None, due: Instant::now(), busy: false, fails: 0 });
        if !s.busy && Instant::now() >= s.due {
            s.busy = true;
            let radars = self.clone();
            std::thread::spawn(move || {
                let result =
                    std::panic::catch_unwind(|| api::radar(&at.0, &at.1)).unwrap_or_else(|_| Err("MET radar: worker failed".into()));
                if let Some(s) = radars.places.lock().unwrap().get_mut(&at) {
                    s.take(result);
                }
                (radars.notify)(json!({"event": "radarChanged"}));
            });
        }
        s.data.clone().filter(|r| (api::now_secs() - r.updated).abs() < MAX_AGE)
    }
    /// After the computer has slept.
    pub fn woke(&self) {
        for s in self.places.lock().unwrap().values_mut() {
            (s.due, s.fails) = (Instant::now(), 0);
        }
    }
}

impl State {
    fn take(&mut self, result: Result<Option<Radar>, String>) {
        self.busy = false;
        self.due = Instant::now()
            + match &result {
                Ok(Some(_)) => EVERY,
                Ok(None) => NONE_EVERY,
                Err(_) => api::retry_after(self.fails + 1),
            };
        match result {
            Ok(data) => (self.data, self.fails) = (data, 0),
            // The old data stays until it is too old.
            Err(e) => {
                if self.fails == 0 {
                    eprintln!("{e}");
                }
                self.fails += 1;
            }
        }
    }
}
