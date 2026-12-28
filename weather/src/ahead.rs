//! The view *Coming weather*: one to three columns, each for a time chosen in the
//! settings. Fewer columns are larger. A key can have two pages of it.

use super::*;
use crate::api::{Change, Day, Hour, Radar};

pub const PAGES: [&str; 2] = ["aheadA", "aheadB"];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Column {
    Now,
    /// The next real change of weather, whenever it comes.
    Change,
    /// The full hour nearest to so many hours from now.
    In(usize),
    /// So many days from today.
    Day(usize),
}

fn column(id: &str) -> Option<Column> {
    Some(match id {
        "now" => Column::Now,
        "change" => Column::Change,
        "today" => Column::Day(0),
        "tomorrow" => Column::Day(1),
        _ => match (id.strip_suffix('h'), id.strip_prefix("day")) {
            (Some(h), _) => Column::In(h.parse().ok().filter(|h| (1..=24).contains(h))?),
            (_, Some(d)) => Column::Day(d.parse().ok().filter(|d| (2..=6).contains(d))?),
            _ => return None, // "none"
        },
    })
}

/// What a page shows, from left to right.
pub fn columns(s: &Value, page: &str) -> Vec<Column> {
    let normal = if page == PAGES[1] { ["tomorrow", "day2", "day3"] } else { ["now", "1h", "tomorrow"] };
    let list: Vec<_> = (0..3).filter_map(|i| column(s[format!("{page}{}", i + 1)].as_str().unwrap_or(normal[i]))).collect();
    if list.is_empty() { vec![Column::Now] } else { list }
}
/// Whether a page tells about this moment, and not only about later.
pub fn tells_now(s: &Value, page: &str) -> bool {
    columns(s, page).iter().any(|c| matches!(c, Column::Now | Column::Change))
}
/// Whether a page shows an hour that the radar can see.
pub fn uses_radar(s: &Value, page: &str) -> bool {
    tells_now(s, page) || columns(s, page).contains(&Column::In(1))
}
/// Whether a page has no hours, and so no night.
pub fn only_days(s: &Value, page: &str) -> bool {
    columns(s, page).iter().all(|c| matches!(c, Column::Day(_)))
}

/// Days have a colour of their own, so that they aren't taken for hours.
fn day_color(s: &Value) -> &'static str {
    match s["dayColor"].as_str() {
        Some("amber") => "#ffd98a",
        Some("mint") => "#8fe6d8",
        Some("none") => LABEL_COLOR,
        _ => "#d3bcff",
    }
}

enum Cell<'a> {
    Hour { head: String, color: &'static str, code: u32, is_day: bool, temp: f64, pop: Option<f64> },
    Day { head: String, day: &'a Day },
}

/// The bottom line about a change: how much falls and until when, or from when to
/// when it is dry. The icon above already says what comes.
fn change_line(inst: &Instance, w: &Weather, radar: Option<&Radar>, c: &Change, y: f64) -> String {
    let (fi, rate) = (inst.fi(), inst.rain_from());
    let line = |t: &str| text(72.0, y, fit(t, SUB), 700, "middle", NOWCAST_COLOR, t);
    // So near that the minutes count.
    if let Some(n @ Nowcast::Starting { minutes, .. }) = &c.nowcast
        && *minutes <= 60
    {
        return line(&nowcast_text(n, fi, true));
    }
    let falls = api::wet(c.code);
    let dry = !falls && api::wet(w.code_now(radar, rate));
    let until = if dry { w.dry_until(c, radar, rate) } else { w.lasts_until(c, radar, rate) };
    let far = until.as_ref().is_some_and(|t| api::minutes_between(&api::local_minute_string(w.utc_offset), t) >= 24 * 60);
    let till = until.as_ref().map(|t| {
        let day = if far { format!("{} ", weekday_name(t, fi)) } else { String::new() };
        if fi { format!("{day}{} asti", hhmm(t)) } else { format!("till {day}{}", hhmm(t)) }
    });

    if falls {
        let mm = w.falls_between(&c.time, until.as_deref());
        if mm >= 0.1 {
            let mm = num(mm, if mm < 1.0 { 1 } else { 0 }, fi);
            let time = till.unwrap_or_else(|| tr(fi, "in 24 h", "24 tunnissa").into());
            // The unit is small, as in the columns: it takes the room of two letters.
            let size = fit(&format!("{mm}xx {time}"), SUB);
            return format!(
                r##"<text x="72" y="{y}" font-size="{size}" font-weight="700" text-anchor="middle" fill="{NOWCAST_COLOR}">{mm}<tspan font-size="{}" dx="1">mm</tspan> {time}</text>"##,
                size * 0.6
            );
        }
    }
    // Both ends: "Dry till 16:00" under rain that goes on until 15:30 reads as dry now.
    let time = match (&until, till) {
        (Some(t), _) if !far => format!("{}–{}", hhmm(&c.time), hhmm(t)),
        (_, Some(till)) => till,
        _ => tr(fi, "for 24+ h", "yli 24 h").into(),
    };
    if dry {
        return line(&format!("{} {time}", tr(fi, "Dry", "Poutaa")));
    }
    let mut first = time.chars();
    line(&first.next().map_or(String::new(), |f| f.to_uppercase().chain(first).collect()))
}

/// The whole picture. A `risk` takes the bottom line, or a row of its own.
pub fn draw(inst: &Instance, w: &Weather, page: &str, radar: Option<&Radar>, risk: Option<&str>) -> String {
    let fi = inst.fi();
    let mono = inst.mono();
    let list = columns(&inst.settings, page);
    let (hours, days) = (w.upcoming_hours(), w.upcoming_days());
    let code = w.code_now(radar, inst.rain_from());
    let within = inst.number("soonHours", 12).clamp(3, 24) as usize;
    let change = list.contains(&Column::Change).then(|| w.next_change(radar, inst.rain_from(), within as i64)).flatten();
    let alone = list.len() == 1;
    // At 14:55 the hour from now is 16:00, not 15:00. The first of `hours` has begun.
    let late = usize::from(api::minutes_of(&api::local_minute_string(w.utc_offset)) % 60 >= 30);
    let of_hour = |h: &Hour, code: u32, time: &str, color| Cell::Hour {
        head: hhmm(time).into(),
        color,
        code,
        is_day: h.is_day,
        temp: h.temp,
        pop: h.pop,
    };
    let cell = |c: &Column| {
        Some(match c {
            Column::Now => Cell::Hour {
                head: tr(fi, "now", "nyt").into(),
                color: SUB_COLOR,
                code,
                is_day: w.current.is_day,
                temp: w.current.temp,
                pop: None,
            },
            Column::Change => match &change {
                Some(c) => {
                    let mut h = w.hour_at(&c.time)?.clone();
                    // The chance for the whole hour would argue with what is known to come.
                    h.pop = h.pop.filter(|_| c.nowcast.is_none());
                    of_hour(&h, c.code, &c.time, NOWCAST_COLOR)
                }
                // Something to compare with: halfway there.
                None => hours.get(within / 2).map(|h| of_hour(h, h.code, &h.time, SUB_COLOR))?,
            },
            Column::In(n) => {
                let mut h = hours.get(*n + late)?.clone();
                let code = w.code_in(&h, radar, inst.rain_from());
                // "100%" under a cloud that the radar has found to be dry.
                h.pop = h.pop.filter(|_| code == h.code);
                of_hour(&h, code, &h.time, LABEL_COLOR)
            }
            Column::Day(n) => {
                let day = days.get(*n)?;
                let name = weekday_name(&day.date, fi);
                let head = match n {
                    0 => tr(fi, "Today", "Tänään").into(),
                    1 if alone => tr(fi, "Tomorrow", "Huomenna").into(),
                    _ if alone => format!("{name} {}", short_date(&day.date)),
                    _ => name.into(),
                };
                Cell::Day { head, day }
            }
        })
    };
    let cells: Vec<_> = list.iter().filter_map(cell).collect();
    let same = || if fi { format!("Ei muutosta {within} h") } else { format!("Same for {within} h") };
    let bottom = |s: &str, y: f64, color: &str| text(72.0, y, fit(s, SUB), 700, "middle", color, s);
    // About the change, if the picture has room for it.
    let about = |y: f64| match (risk, &change) {
        (Some(r), _) => bottom(r, y, "#ffffff"),
        (None, Some(c)) => change_line(inst, w, radar, c, y),
        (None, None) => bottom(&same(), y, SUB_COLOR),
    };
    let days_in = day_color(&inst.settings);
    let mm = |d: &Day, x: f64, y: f64| {
        if d.precip < 0.5 {
            return String::new();
        }
        // The unit is wide: small enough for "23 mm" in every column.
        format!(
            r##"<text x="{x}" y="{y}" font-size="18" font-weight="700" text-anchor="middle" fill="#4fc3f7">{:.0}<tspan font-size="10" dx="1">mm</tspan></text>"##,
            d.precip
        )
    };

    if alone {
        return match cells.first() {
            Some(Cell::Day { head, day: d }) => {
                let rain = if d.precip >= 0.1 {
                    format!("{} · {} mm", pct(d.pop, fi), num(d.precip, 1, fi))
                } else {
                    format!("{} {}", tr(fi, "Precip", "Sade"), pct(d.pop, fi))
                };
                let (high, low) = (temp(d.tmax, false, fi), temp(d.tmin, false, fi));
                text(72.0, 26.0, fit(head, HEAD), 700, "middle", days_in, head)
                    + &icon_at(d.code, true, 4.0, 34.0, 62.0)
                    + &text(138.0, 66.0, temp_size(&high, 32.0, 68.0, mono), 700, "end", "#ff8a65", &high)
                    + &text(138.0, 100.0, temp_size(&low, 32.0, 68.0, mono), 700, "end", "#81d4fa", &low)
                    + &risk.map_or_else(|| bottom(&rain, 134.0, SUB_COLOR), |r| bottom(r, 134.0, "#ffffff"))
            }
            Some(Cell::Hour { head, color, code, is_day, temp: t, pop }) => {
                let t = temp(*t, false, fi);
                let line = match (list[0], pop) {
                    (Column::Now, _) => format!("{} {}", tr(fi, "Feels", "Tuntuu"), temp(w.current.feels, false, fi)),
                    (_, Some(p)) => format!("{} {}", tr(fi, "Precip", "Sade"), pct(Some(*p), fi)),
                    _ => String::new(),
                };
                text(72.0, 26.0, HEAD, 700, "middle", color, head)
                    + &icon_at(*code, *is_day, 4.0, 36.0, 66.0)
                    + &text(140.0, 86.0, temp_size(&t, 42.0, 68.0, mono), 700, "end", "#ffffff", &t)
                    + &match (list[0], risk) {
                        (Column::Change, _) => about(134.0),
                        (_, Some(r)) => bottom(r, 134.0, "#ffffff"),
                        _ => bottom(&line, 134.0, SUB_COLOR),
                    }
            }
            None => text(72.0, 76.0, 16.0, 400, "middle", "#b0bec5", "–"),
        };
    }

    let two = list.len() == 2;
    // With two columns the change has a line of its own at the bottom.
    let told = two && list.contains(&Column::Change);
    let tight = risk.is_some();
    let (width, first) = if two { (72.0, 36.0) } else { (48.0, 24.0) };
    let mut s = String::new();
    for (i, cell) in cells.iter().enumerate() {
        let x = first + i as f64 * width;
        let room = width - 4.0;
        // Heading, icon, temperature and chance of rain: where, and how large.
        let (head_y, head_size, icon) = match (two, told, tight) {
            (true, true, _) => (24.0, 21.0, 58.0),
            (true, _, false) => (23.0, 22.0, 50.0),
            (true, ..) => (21.0, 21.0, 40.0),
            (_, _, false) => (22.0, 19.0, 42.0),
            _ => (20.0, 19.0, 34.0),
        };
        match cell {
            Cell::Hour { head, color, code, is_day, temp: t, pop } => {
                let (y, size, pop_y, pop_size) = match (two, told, tight) {
                    (true, true, _) => (112.0, 29.0, 0.0, 0.0),
                    (true, _, false) => (109.0, 34.0, 136.0, 20.0),
                    (true, ..) => (91.0, 29.0, 114.0, 18.0),
                    (_, _, false) => (99.0, 27.0, 130.0, 18.0),
                    _ => (83.0, 24.0, 111.0, 17.0),
                };
                let t = temp(*t, false, fi);
                s += &text(x, head_y, fit_in(head, head_size, room - 1.0), 700, "middle", color, head);
                s += &icon_at(*code, *is_day, x - icon / 2.0, head_y + 3.0, icon);
                s += &text(x, y, temp_size(&t, size, room, mono), 700, "middle", "#ffffff", &t);
                if let Some(p) = pop.filter(|p| *p >= 10.0 && !told) {
                    let p = pct(Some(p), fi);
                    s += &text(x, pop_y, fit_in(&p, pop_size, room - 8.0), 700, "middle", "#4fc3f7", &p);
                }
            }
            Cell::Day { head, day: d } => {
                let (icon, high, low, size, mm_y) = match (two, told, tight) {
                    (true, true, _) => (44.0, 92.0, 116.0, 25.0, 0.0),
                    (true, _, false) => (46.0, 95.0, 120.0, 27.0, 140.0),
                    (true, ..) => (36.0, 79.0, 101.0, 23.0, 119.0),
                    (_, _, false) => (icon, 88.0, 113.0, 23.0, 137.0),
                    _ => (icon, 75.0, 97.0, 23.0, 117.0),
                };
                s += &text(x, head_y, fit_in(head, head_size, room - 1.0), 700, "middle", days_in, head);
                s += &icon_at(d.code, true, x - icon / 2.0, head_y + 2.0, icon);
                for (y, v, color) in [(high, d.tmax, "#ff8a65"), (low, d.tmin, "#81d4fa")] {
                    let t = temp(v, false, fi);
                    s += &text(x, y, temp_size(&t, size, room, mono), 700, "middle", color, &t);
                }
                if !told {
                    s += &mm(d, x, mm_y);
                }
            }
        }
    }
    if list == [Column::Now, Column::Change] {
        s += &format!(r#"<path d="M67 50l11 9l-11 9z" fill="{}"/>"#, if change.is_some() { NOWCAST_COLOR } else { SUB_COLOR });
    }
    s + &if told { about(138.0) } else { risk.map(|r| bottom(r, 139.0, "#ffffff")).unwrap_or_default() }
}

/// Keys from before 2.6 had views of their own for some of the columns, and others
/// that are gone. Returns whether anything changed.
pub fn update(s: &mut Value) -> bool {
    const GONE: [&str; 10] = ["hours", "days", "soon", "now", "rain", "feels", "wind", "today", "tomorrow", "warnings"];
    let Some(old) = s["views"].as_array().cloned() else { return false };
    if !old.iter().any(|v| v.as_str().is_some_and(|v| GONE.contains(&v))) {
        return false;
    }
    let mut free = PAGES.iter().filter(|p| !old.iter().any(|v| v == **p)).collect::<Vec<_>>().into_iter();
    let mut views: Vec<Value> = vec![];
    for v in old.iter().filter_map(Value::as_str) {
        let columns = match v {
            "hours" => Some(["3h", "6h", "9h"]),
            "days" if s["daysFrom"] == "today" => Some(["today", "tomorrow", "day2"]),
            "days" => Some(["tomorrow", "day2", "day3"]),
            "soon" => Some(["now", "change", "none"]),
            "today" => Some(["today", "none", "none"]),
            "tomorrow" => Some(["tomorrow", "none", "none"]),
            _ => None,
        };
        let new = match (columns, v) {
            (Some(columns), _) => {
                // A third one has no page left.
                let Some(page) = free.next() else { continue };
                for (i, c) in columns.iter().enumerate() {
                    s[format!("{page}{}", i + 1)] = json!(c);
                }
                page
            }
            (_, "now" | "feels") => "current",
            (_, "rain" | "wind") => "rainwind",
            (_, "warnings") => continue,
            (_, other) => other,
        };
        if !views.iter().any(|v| v == new) {
            views.push(new.into());
        }
    }
    s["views"] = views.into();
    s.as_object_mut().unwrap().remove("daysFrom");
    true
}

#[test]
fn the_columns_of_a_page() {
    use Column::*;
    assert_eq!(columns(&json!({}), "aheadA"), [Now, In(1), Day(1)]);
    assert_eq!(columns(&json!({}), "aheadB"), [Day(1), Day(2), Day(3)]);
    assert_eq!(columns(&json!({"aheadA1": "today", "aheadA2": "none", "aheadA3": "12h"}), "aheadA"), [Day(0), In(12)]);
    assert_eq!(columns(&json!({"aheadA1": "day99", "aheadA2": "none", "aheadA3": "0h"}), "aheadA"), [Now]);
    assert!(tells_now(&json!({}), "aheadA") && !tells_now(&json!({}), "aheadB"));
    // Hours have a night, and the radar sees the first of them.
    let hours = json!({"aheadA1": "1h", "aheadA2": "2h", "aheadA3": "tomorrow"});
    assert!(!tells_now(&hours, "aheadA") && uses_radar(&hours, "aheadA") && !only_days(&hours, "aheadA"));
    assert!(!uses_radar(&json!({}), "aheadB") && only_days(&json!({}), "aheadB"));
}

#[test]
fn old_views_become_new_ones() {
    let new = |mut s: Value| {
        assert!(update(&mut s) && !update(&mut s.clone()));
        s
    };
    assert_eq!(
        new(json!({"views": ["days", "hours"], "lat": 1})),
        json!({"views": ["aheadA", "aheadB"], "lat": 1, "aheadA1": "tomorrow", "aheadA2": "day2", "aheadA3": "day3", "aheadB1": "3h", "aheadB2": "6h", "aheadB3": "9h"})
    );
    assert_eq!(
        new(json!({"views": ["now", "feels", "wind", "rainwind", "warnings", "sun"]}))["views"],
        json!(["current", "rainwind", "sun"])
    );
    let s = new(json!({"views": ["days", "soon", "tomorrow"], "daysFrom": "today"}));
    assert_eq!(
        (&s["views"], &s["aheadA1"], &s["aheadB2"], &s["daysFrom"]),
        (&json!(["aheadA", "aheadB"]), &json!("today"), &json!("change"), &Value::Null)
    );
    // One that is in use already stays as it is.
    let s = new(json!({"views": ["aheadA", "tomorrow"], "aheadA1": "2h"}));
    assert_eq!(
        (&s["views"], &s["aheadA1"], &s["aheadB1"], &s["aheadB2"]),
        (&json!(["aheadA", "aheadB"]), &json!("2h"), &json!("tomorrow"), &json!("none"))
    );
    for mut s in [json!({}), json!({"views": []}), json!({"views": ["current", "simple"]})] {
        assert!(!update(&mut s));
    }
}
