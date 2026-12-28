//! Weather condition icons, drawn as plain SVG shapes (no text, no external
//! files) on a 64×64 grid, plus WMO weather-code labels.

const SUN: &str = "#FFC94A";
const MOON: &str = "#E8E3B8";
const CLOUD: &str = "#E3E8EE";
const CLOUD_DARK: &str = "#9AA5B1";
const RAIN: &str = "#4FC3F7";
const SNOW: &str = "#FFFFFF";
const ICE: &str = "#A5E8FF";
const BOLT: &str = "#FFD54F";

#[derive(Clone, Copy, PartialEq)]
enum Sky {
    Clear,
    Partly,
    Cloudy,
    Fog,
}

#[derive(Clone, Copy, PartialEq)]
enum Fall {
    None,
    Drizzle,
    Rain,
    Freezing,
    Snow,
    Thunder,
}

fn classify(code: u32) -> (Sky, Fall) {
    match code {
        0 | 1 => (Sky::Clear, Fall::None),
        2 => (Sky::Partly, Fall::None),
        3 => (Sky::Cloudy, Fall::None),
        45 | 48 => (Sky::Fog, Fall::None),
        51..=55 => (Sky::Cloudy, Fall::Drizzle),
        56 | 57 | 66 | 67 => (Sky::Cloudy, Fall::Freezing),
        61..=65 => (Sky::Cloudy, Fall::Rain),
        80..=82 => (Sky::Partly, Fall::Rain),
        71..=77 => (Sky::Cloudy, Fall::Snow),
        85 | 86 => (Sky::Partly, Fall::Snow),
        95..=99 => (Sky::Cloudy, Fall::Thunder),
        _ => (Sky::Cloudy, Fall::None),
    }
}

fn sun(cx: f64, cy: f64, r: f64) -> String {
    let mut s = format!(r#"<circle cx="{cx}" cy="{cy}" r="{r}" fill="{SUN}"/>"#);
    for i in 0..8 {
        let a = i as f64 * std::f64::consts::PI / 4.0;
        let (x1, y1) = (cx + a.cos() * (r + 4.0), cy + a.sin() * (r + 4.0));
        let (x2, y2) = (cx + a.cos() * (r + 9.0), cy + a.sin() * (r + 9.0));
        s += &format!(
            r#"<line x1="{x1:.1}" y1="{y1:.1}" x2="{x2:.1}" y2="{y2:.1}" stroke="{SUN}" stroke-width="3.5" stroke-linecap="round"/>"#
        );
    }
    s
}

fn moon(cx: f64, cy: f64, r: f64) -> String {
    // A crescent: outer arc, then an inner arc of a slightly offset circle.
    let (x1, y1) = (cx + r * 0.35, cy - r * 0.94);
    let (x2, y2) = (cx + r * 0.35, cy + r * 0.94);
    format!(
        r#"<path d="M{x1:.1} {y1:.1} A{r} {r} 0 1 0 {x2:.1} {y2:.1} A{ri:.1} {ri:.1} 0 0 1 {x1:.1} {y1:.1} Z" fill="{MOON}"/>"#,
        ri = r * 0.8
    )
}

fn cloud(dx: f64, dy: f64, scale: f64, color: &str) -> String {
    format!(
        r#"<path transform="translate({dx} {dy}) scale({scale})" d="M17 48 H48 A10 10 0 0 0 49.5 28.1 A14 14 0 0 0 22.6 25.4 A11.5 11.5 0 0 0 17 48 Z" fill="{color}"/>"#
    )
}

fn drops(color: &str, short: bool) -> String {
    let len = if short { 3.0 } else { 7.0 };
    [22.0, 32.0, 42.0]
        .iter()
        .map(|x| {
            format!(
                r#"<line x1="{x}" y1="52" x2="{:.1}" y2="{:.1}" stroke="{color}" stroke-width="3.5" stroke-linecap="round"/>"#,
                x - len * 0.4,
                52.0 + len
            )
        })
        .collect()
}

fn flakes() -> String {
    [(22.0, 55.0), (32.0, 59.0), (42.0, 55.0)]
        .iter()
        .map(|(x, y)| {
            let mut s = String::new();
            for a in [0.0f64, 60.0, 120.0] {
                let r = a.to_radians();
                let (ox, oy) = (r.cos() * 4.0, r.sin() * 4.0);
                s += &format!(
                    r#"<line x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="{SNOW}" stroke-width="2.2" stroke-linecap="round"/>"#,
                    x - ox,
                    y - oy,
                    x + ox,
                    y + oy
                );
            }
            s
        })
        .collect()
}

/// Inner SVG markup (64×64 coordinate space) for a WMO weather code.
pub fn icon_body(code: u32, is_day: bool) -> String {
    let (sky, fall) = classify(code);
    let celestial = |cx, cy, r| if is_day { sun(cx, cy, r) } else { moon(cx, cy, r) };
    let mut s = String::new();
    let lifted = fall != Fall::None;
    match sky {
        Sky::Clear => {
            s += &celestial(32.0, 32.0, if is_day { 12.0 } else { 17.0 });
            if code == 1 {
                s += &cloud(14.0, 18.0, 0.55, CLOUD);
            }
        }
        Sky::Partly => {
            s += &celestial(40.0, 20.0, if is_day { 9.0 } else { 12.0 });
            s += &cloud(-2.0, if lifted { -2.0 } else { 6.0 }, 1.0, CLOUD);
        }
        Sky::Cloudy => {
            s += &cloud(10.0, if lifted { -10.0 } else { -4.0 }, 0.8, CLOUD_DARK);
            s += &cloud(-4.0, if lifted { -2.0 } else { 6.0 }, 1.0, CLOUD);
        }
        Sky::Fog => {
            s += &cloud(0.0, -6.0, 1.0, CLOUD_DARK);
            for (y, x1, x2) in [(46.0, 12.0, 52.0), (53.0, 8.0, 46.0), (60.0, 16.0, 56.0)] {
                s += &format!(r#"<line x1="{x1}" y1="{y}" x2="{x2}" y2="{y}" stroke="{CLOUD}" stroke-width="3.5" stroke-linecap="round"/>"#);
            }
        }
    }
    match fall {
        Fall::None => {}
        Fall::Drizzle => s += &drops(RAIN, true),
        Fall::Rain => s += &drops(RAIN, false),
        Fall::Freezing => s += &drops(ICE, false),
        Fall::Snow => s += &flakes(),
        Fall::Thunder => {
            s += &format!(r#"<path d="M34 44 L25 56 H32 L28 64 L40 50 H33 L37 44 Z" fill="{BOLT}"/>"#);
            if code >= 96 {
                s += &format!(r#"<circle cx="18" cy="56" r="2.6" fill="{ICE}"/><circle cx="46" cy="58" r="2.6" fill="{ICE}"/>"#);
            }
        }
    }
    s
}

/// A standalone SVG document (for the touch strip).
pub fn icon_svg(code: u32, is_day: bool) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">{}</svg>"#,
        icon_body(code, is_day)
    )
}

/// An arrow showing where the wind blows *to* (meteorological direction is where it comes *from*).
pub fn wind_arrow(dir_from: f64, cx: f64, cy: f64, size: f64, color: &str) -> String {
    let rot = (dir_from + 180.0) % 360.0;
    let k = size / 64.0;
    format!(
        r#"<g transform="translate({cx} {cy}) rotate({rot:.0}) scale({k})"><path d="M0 -26 L14 4 L4 0 L4 24 L-4 24 L-4 0 L-14 4 Z" fill="{color}"/></g>"#
    )
}

pub fn compass(deg: f64, fi: bool) -> &'static str {
    const EN: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    const FI: [&str; 8] = ["P", "KO", "I", "KA", "E", "LO", "L", "LU"];
    let i = ((deg.rem_euclid(360.0) + 22.5) / 45.0).floor() as usize % 8;
    if fi { FI[i] } else { EN[i] }
}

pub fn label(code: u32, fi: bool) -> &'static str {
    let (en, fin) = match code {
        0 => ("Clear", "Selkeää"),
        1 => ("Mostly clear", "Melko selkeää"),
        2 => ("Partly cloudy", "Puolipilvistä"),
        3 => ("Overcast", "Pilvistä"),
        45 | 48 => ("Fog", "Sumua"),
        51 | 53 => ("Drizzle", "Tihkua"),
        55 => ("Heavy drizzle", "Runsas tihku"),
        56 | 57 => ("Freezing drizzle", "Jäätävä tihku"),
        61 => ("Light rain", "Heikko sade"),
        63 => ("Rain", "Sade"),
        65 => ("Heavy rain", "Rankkasade"),
        66 | 67 => ("Freezing rain", "Jäätävä sade"),
        71 => ("Light snow", "Heikko lumisade"),
        73 => ("Snow", "Lumisade"),
        75 => ("Heavy snow", "Runsas lumisade"),
        77 => ("Snow grains", "Lumijyväsiä"),
        80 => ("Showers", "Sadekuuroja"),
        81 => ("Rain showers", "Sadekuuroja"),
        82 => ("Heavy showers", "Rankat kuurot"),
        85 | 86 => ("Snow showers", "Lumikuuroja"),
        95 => ("Thunderstorm", "Ukkosta"),
        96 | 99 => ("Thunder & hail", "Ukkosta, rakeita"),
        _ => ("Unknown", "Tuntematon"),
    };
    if fi { fin } else { en }
}
