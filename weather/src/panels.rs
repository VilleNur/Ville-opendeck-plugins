use super::*;
use crate::feeds::Alert;
#[derive(Clone)]
struct Panel {
    source: String,
    name: String,
    time: String,
    color: &'static str,
    /// The weather service and the forecast both say so.
    both: bool,
}
impl Panel {
    fn new(source: &str, name: &str, time: &str, color: &'static str) -> Panel {
        Panel { source: source.into(), name: name.into(), time: time.into(), color, both: false }
    }
}
fn label(x: i32, y: i32, width: i32, size: i32, color: &str, t: &str) -> String {
    let n = t.chars().count().max(1) as i32;
    let px = (width * 16 / (n * 10)).clamp(9, size);
    format!(r#"<text x="{x}" y="{y}" font-size="{px}" fill="{color}">{}</text>"#, xml_escape(t))
}
fn panel(p: &Panel, x: i32, y: i32, w: i32, h: i32) -> String {
    let Panel { source, name, time, color: c, both } = p;
    let strength = if *both { ".38" } else { ".12" };
    let m = x + w / 2;
    let mut r = format!(
        r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="8" fill="{c}" fill-opacity="{strength}"/><rect x="{}" y="{}" width="{}" height="3" rx="1" fill="{c}"/>"#,
        x + 5,
        y + 2,
        w - 10
    );
    // Without a heading the name has its room.
    let (gap_max, room, shift) =
        if source.is_empty() && !both { (if h < 60 { 21 } else { 26 }, 24, 0) } else { (21, 36, if h < 60 { 8 } else { 6 }) };
    r += &match (*both, source.as_str()) {
        (true, "") => label(m, y + 19, w - 4, 18, c, "!!"),
        (false, "") => String::new(),
        (false, _) => label(m, y + 17, w - 4, 13, c, source),
        (true, _) => label(m, y + 17, w - 4, 13, c, &format!("!! {source}")),
    };
    let mut lines = vec![String::new()];
    for word in name.split_whitespace() {
        let l = lines.last_mut().unwrap();
        if !l.is_empty() && l.chars().count() + word.chars().count() + 1 > if w < 100 { 9 } else { 16 } {
            lines.push(word.into())
        } else {
            if !l.is_empty() {
                l.push(' ')
            }
            l.push_str(word);
        }
    }
    let n = lines.len() as i32;
    let gap = ((h - room) / n).clamp(10, gap_max);
    for (i, l) in lines.iter().enumerate() {
        let mut line = l.chars().take(if w < 100 { 12 } else { 21 }).collect::<String>();
        if line.len() < l.len() {
            line.pop();
            line.push('…');
        }
        r += &label(m, y + h / 2 + shift + (2 * i as i32 + 1 - n) * gap / 2, w - 4, gap, "#ffffff", &line);
    }
    r += &label(m, y + h - 5, w - 6, 13, c, time);
    r
}
/// The cards of a key: the first is on top (or on the left), the others take turns.
pub(super) struct Panels {
    sides: bool,
    left: Vec<Panel>,
    /// The forecast's cards, when they have a side of their own.
    right: Vec<Panel>,
}

impl Panels {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source: &str,
        area: &str,
        list: &[&Alert],
        risks: &[Risk],
        place: &str,
        forecast: &str,
        official: &str,
        same_place: bool,
        now: i64,
        s: &Value,
    ) -> Panels {
        let sides = s["layout"] == "sides";
        // Who says it is told only when there is nothing to warn about, or when
        // something is wrong with it. A warning needs the room.
        let names = list.is_empty() && risks.is_empty();
        // Half a key is narrow.
        let format = if sides { "%H:%M" } else { "%a %H:%M" };
        // Said by both: one card for it, before others of its level. Only if the
        // forecast is for the place of the warnings.
        let agrees = |a: &Alert| same_place && risks.iter().any(|r| r.agrees(a, now));
        let mut alerts = list.to_vec();
        alerts.sort_by_key(|a| (std::cmp::Reverse(a.level), !agrees(a), a.start > now, a.start));
        let merged = risks.iter().filter(|r| same_place && list.iter().any(|a| r.agrees(a, now))).count();
        let risks: Vec<_> = risks.iter().filter(|r| !same_place || !list.iter().any(|a| r.agrees(a, now))).collect();
        let mut cards: Vec<_> = alerts
            .into_iter()
            .map(|a| {
                let both = agrees(a);
                let heading = match official {
                    // Half a key has no room for "MeteoAlarm stale".
                    "Stale" if sides && source.len() > 4 => "Stale".into(),
                    "Stale" => format!("{source} stale"),
                    _ => String::new(),
                };
                let mut stamp = when(a.start, a.end, now, format);
                if sides {
                    stamp = stamp.replace("From", "At");
                }
                let event = a.event.replace("Pedestrian weather", "Slippery").replace("Traffic weather", "Traffic");
                Panel { both, ..Panel::new(&heading, &event, &stamp, COLORS[a.level]) }
            })
            .collect();
        let bad = matches!(official, "Offline" | "Stale" | "Incomplete" | "No source");
        let state = Panel::new(
            if names || bad || official == "Loading" { source } else { "" },
            official,
            area,
            if bad { "#ff9977" } else { COLORS[0] },
        );
        let place: String = place.chars().take(if risks.is_empty() { 12 } else { 10 }).collect();
        // Risks from a forecast that couldn't be renewed are marked too.
        let heading = match forecast {
            "Stale" if sides => "Stale",
            "Stale" => "Forecast stale",
            _ if !names => "",
            _ => "Forecast",
        };
        let mut model: Vec<_> = risks
            .iter()
            .map(|r| {
                let at = if sides { "At" } else { "From" };
                let time = r.start.filter(|t| *t > now).map_or(place.clone(), |t| when(t, t, now, format).replace("From", at));
                Panel::new(heading, r.name, &time, "#ffb48a")
            })
            .collect();
        if model.is_empty() {
            // "No risks" would be wrong beside a warning that has taken one in.
            let state = if merged > 0 && forecast == "No risks" { "No other risks" } else { forecast };
            let heading = if names || !forecast.starts_with("No ") { "Forecast" } else { "" };
            model.push(Panel::new(heading, state, &place, if forecast == "Stale" { "#ff9977" } else { "#8dc7ff" }));
        }
        if official == "Incomplete" && !list.is_empty() {
            cards.push(state.clone());
        }
        if sides {
            if cards.is_empty() {
                cards.push(state);
            }
            return Panels { sides, left: cards, right: model };
        }
        let extra = s["model"] == true;
        // "No alerts" is left out when there is a risk to show.
        if list.is_empty() && (bad || official == "Loading" || !extra || risks.is_empty()) {
            cards.push(state);
        }
        if extra {
            cards.append(&mut model);
        }
        if cards.len() == 1 {
            cards.push(if bad {
                Panel::new("", "Others", "not known", COLORS[0])
            } else {
                Panel::new(if names { source } else { "" }, "No other", "alerts", COLORS[0])
            });
        }
        Panels { sides, left: cards, right: vec![] }
    }

    /// How many different pictures there are.
    pub fn count(&self) -> usize {
        match (self.sides, self.left.len(), self.right.len()) {
            // Every one is seen when both sides turn together.
            (true, l, r) if l % r == 0 || r % l == 0 => l.max(r),
            (true, l, r) => l * r,
            (false, l, _) => l - 1,
        }
    }

    pub fn draw(&self, pos: usize, s: &Value) -> String {
        let body = if self.sides {
            panel(&self.left[pos % self.left.len()], 0, 0, 71, 144) + &panel(&self.right[pos % self.right.len()], 73, 0, 71, 144)
        } else {
            panel(&self.left[0], 0, 0, 144, 84) + &panel(&self.left[1 + pos % (self.left.len() - 1)], 0, 86, 144, 58)
        };
        deck_sdk::style(
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144"><rect width="144" height="144" fill="#0b121e"/><g text-anchor="middle" font-family="Noto Sans" font-weight="700">{body}</g></svg>"##
            ),
            s,
        )
    }
}

#[cfg(test)]
fn render(list: &[&Alert], risks: &[Risk], forecast: &str, official: &str, pos: usize, s: Value) -> String {
    Panels::new("FMI", "", list, risks, "Helsinki", forecast, official, true, 2, &s).draw(pos, &s)
}
#[test]
fn incomplete_feed_is_shown() {
    let a = Alert { start: 1, end: 3, level: 1, event: "Wind".into(), ..Default::default() };
    let risk = [Risk { name: "Thunder", start: None, end: 3602 }];
    let draw = |list: &[&Alert], layout: &str, pos| {
        render(list, &risk, "Off", "Incomplete", pos, serde_json::json!({"layout": layout, "model": true}))
    };
    // Without warnings it is there at once, with one it takes its turn after it.
    assert!(draw(&[], "priority", 0).contains("Incomplete"));
    assert!(draw(&[], "sides", 0).contains("Incomplete"));
    assert!((0..2).any(|p| draw(&[&a], "priority", p).contains("Incomplete")));
    assert!(draw(&[&a], "sides", 1).contains("Incomplete"));
}
#[test]
fn old_forecast_is_marked() {
    let thunder = [Risk { name: "Thunder", start: None, end: 3602 }];
    for layout in ["priority", "sides"] {
        let draw = |risks: &[Risk], forecast: &str| {
            render(&[], risks, forecast, "No alerts", 0, serde_json::json!({"layout": layout, "model": true}))
        };
        let old = draw(&thunder, "Stale").to_lowercase();
        assert!(old.contains("thunder") && old.contains("stale") && old.contains("helsinki"), "{layout}");
        assert!(!draw(&thunder, "No risks").to_lowercase().contains("stale"));
        assert!(draw(&[], "Stale").contains(">Stale<"));
    }
}
#[test]
fn severity_order() {
    let alert = |level, event: &str| Alert { start: 1, end: 3, level, event: event.into(), ..Default::default() };
    let s = render(&[&alert(1, "Yellow"), &alert(3, "Red")], &[], "Off", "No alerts", 0, serde_json::json!({}));
    assert!(s.find("Red").unwrap() < s.find("Yellow").unwrap());
}
#[test]
fn every_card_gets_its_turn() {
    let alert = |event: &str| Alert { start: 1, end: 3, level: 1, event: event.into(), ..Default::default() };
    let (a, b) = (alert("Fog"), alert("Dust"));
    let risks = [
        Risk { name: "Thunder", start: None, end: 3602 },
        Risk { name: "Heat", start: Some(7200), end: 10800 },
        Risk { name: "Gusts", start: None, end: 3602 },
    ];
    for layout in ["priority", "sides"] {
        let s = serde_json::json!({"layout": layout, "model": true});
        for list in [&[][..], &[&a], &[&a, &b]] {
            for risks in [&risks[..0], &risks[..1], &risks] {
                let p = Panels::new("FMI", "", list, risks, "Helsinki", "No risks", "No alerts", true, 2, &s);
                let all: String = (0..p.count()).map(|i| p.draw(i, &s)).collect();
                for name in list.iter().map(|a| a.event.as_str()).chain(risks.iter().map(|r| r.name)) {
                    assert!(all.contains(&format!(">{name}<")), "{layout}: {name}");
                }
                let pictures: HashSet<_> = (0..p.count()).map(|i| p.draw(i, &s)).collect();
                assert_eq!(pictures.len(), p.count(), "{layout}: the same picture twice in a round");
            }
        }
    }
    // One that comes later has its time instead of the place.
    assert!(render(&[], &risks[1..2], "No risks", "No alerts", 0, serde_json::json!({"model": true})).contains("From "));
}
#[test]
fn one_card_when_both_say_so() {
    let alert = |event: &str, level| Alert { start: 1, end: 9000, level, event: event.into(), ..Default::default() };
    let (fire, wind) = (alert("Forest fire", 1), alert("Wind", 1));
    let risks = [Risk { name: "High gusts", start: None, end: 3602 }, Risk { name: "Thunder", start: None, end: 3602 }];
    for layout in ["priority", "sides"] {
        let s = serde_json::json!({"layout": layout, "model": true});
        let all = |list: &[&Alert], risks: &[Risk], same_place| -> Vec<String> {
            let p = Panels::new("FMI", "", list, risks, "Helsinki", "No risks", "No alerts", same_place, 2, &s);
            (0..p.count()).map(|i| p.draw(i, &s)).collect()
        };
        let marked = all(&[&fire, &wind], &risks, true);
        // The one from both comes first among equals.
        assert!(marked[0].contains(">Wind<") && marked[0].contains(">!!<"), "{layout}");
        let marked = marked.concat();
        assert!(!marked.contains("gusts") && marked.contains(">Thunder<") && marked.contains("fire"), "{layout}");
        // With nothing left the forecast doesn't claim that there are no risks.
        let alone = all(&[&wind], &risks[..1], true).concat();
        assert!(alone.contains("No other") && !alone.contains(">No risks<"), "{layout}");
        // The forecast of another town says nothing about this place.
        let apart = all(&[&wind], &risks[..1], false).concat();
        assert!(apart.contains("gusts") && !apart.contains("!!"), "{layout}");
    }
}
#[test]
fn names_show_when_nothing_else_does() {
    let wind = Alert { start: 1, end: 9000, level: 1, event: "Wind".into(), ..Default::default() };
    let gusts = [Risk { name: "High gusts", start: None, end: 3602 }];
    for layout in ["priority", "sides"] {
        let s = serde_json::json!({"layout": layout, "model": true});
        let all = |list: &[&Alert], risks: &[Risk], forecast, official| -> String {
            let p = Panels::new("FMI", "", list, risks, "Helsinki", forecast, official, true, 2, &s);
            (0..p.count()).map(|i| p.draw(i, &s)).collect()
        };
        let clear = all(&[], &[], "No risks", "No alerts");
        assert!(clear.contains(">FMI<") && clear.contains(">Forecast<"), "{layout}");
        for svg in [
            all(&[], &gusts, "No risks", "No alerts"),
            all(&[&wind], &[], "No risks", "No alerts"),
            all(&[&wind], &gusts, "No risks", "No alerts"),
        ] {
            assert!(!svg.contains("FMI") && !svg.contains("Forecast"), "{layout}");
        }
        assert!(all(&[&wind], &gusts, "No risks", "No alerts").contains(">!!<"), "{layout}");
        assert!(all(&[&wind], &[], "No risks", "Stale").contains("FMI stale"), "{layout}");
        assert!(all(&[], &[], "No risks", "Offline").contains(">FMI<"), "{layout}");
        assert!(all(&[], &[], "Offline", "No alerts").contains(">Forecast<"), "{layout}");
    }
}
