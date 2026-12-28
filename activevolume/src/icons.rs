//! Application name and icon lookup via .desktop files and the icon theme.
//! Icons are rasterised to small PNG `data:` URIs so OpenDeck can draw them on
//! the touch strip and keys without reading files outside the plugin folder.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use base64::Engine;

const ICON_PX: u32 = 96;

#[derive(Clone, Default)]
pub struct AppMeta {
    pub name: Option<String>,
    pub icon: Option<String>,
}

#[derive(Default)]
pub struct Icons {
    meta: HashMap<String, AppMeta>,
    uris: HashMap<String, Option<String>>,
    data_dirs: Vec<PathBuf>,
    themes: Vec<String>,
    wmclass_index: Option<HashMap<String, PathBuf>>,
}

impl Icons {
    pub fn new() -> Icons {
        let home = std::env::var("HOME").unwrap_or_default();
        let mut data_dirs = vec![PathBuf::from(
            std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{home}/.local/share")),
        )];
        let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        data_dirs.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
        for extra in [format!("{home}/.local/share/flatpak/exports/share"), "/var/lib/flatpak/exports/share".into()] {
            let p = PathBuf::from(extra);
            if !data_dirs.contains(&p) {
                data_dirs.push(p);
            }
        }
        data_dirs.retain(|d| d.is_dir());

        let mut themes = Vec::new();
        if let Ok(kdeglobals) = std::fs::read_to_string(format!("{home}/.config/kdeglobals")) {
            let mut in_icons = false;
            for line in kdeglobals.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    in_icons = line == "[Icons]";
                } else if in_icons && let Some(t) = line.strip_prefix("Theme=") {
                    themes.push(t.trim().to_string());
                }
            }
        }
        for t in ["breeze", "breeze-dark", "hicolor", "Adwaita"] {
            if !themes.iter().any(|x| x == t) {
                themes.push(t.to_string());
            }
        }
        Icons { data_dirs, themes, ..Default::default() }
    }

    /// Look up the display name and icon name for a window.
    pub fn app_meta(&mut self, desktop_file: &str, class: &str, name: &str) -> AppMeta {
        let key = format!("{desktop_file}|{class}|{name}");
        if let Some(m) = self.meta.get(&key) {
            return m.clone();
        }
        let meta = self.find_desktop(desktop_file, class, name).map(|p| parse_desktop(&p)).unwrap_or_default();
        self.meta.insert(key, meta.clone());
        meta
    }

    /// PNG data URI for the first icon name that resolves.
    pub fn icon_uri(&mut self, candidates: &[&str]) -> Option<String> {
        for c in candidates.iter().filter(|c| !c.is_empty()) {
            if let Some(found) = self.uris.get(*c) {
                if found.is_some() {
                    return found.clone();
                }
                continue;
            }
            let uri = self.find_icon_file(c).and_then(|p| rasterise_file(&p));
            self.uris.insert(c.to_string(), uri.clone());
            if uri.is_some() {
                return uri;
            }
        }
        None
    }

    fn find_desktop(&mut self, desktop_file: &str, class: &str, name: &str) -> Option<PathBuf> {
        let mut ids: Vec<String> = Vec::new();
        for raw in [desktop_file, class, name] {
            let raw = raw.trim().trim_end_matches(".desktop");
            // A window or sound names itself: it must not lead outside the folders.
            // Some windows give the full path of their .desktop file.
            let raw = match raw.rsplit_once('/') {
                None => raw,
                Some((dir, file)) if self.data_dirs.iter().any(|d| d.join("applications") == Path::new(dir)) => file,
                Some(_) => continue,
            };
            if raw.is_empty() {
                continue;
            }
            for v in [raw.to_string(), raw.to_lowercase()] {
                if !ids.contains(&v) {
                    ids.push(v);
                }
            }
        }
        for id in &ids {
            for dir in &self.data_dirs {
                let p = dir.join("applications").join(format!("{id}.desktop"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        // Fall back to matching StartupWMClass or a reverse-DNS suffix (org.foo.Bar ↔ bar).
        let index = self.wmclass_index.get_or_insert_with(|| build_wmclass_index(&self.data_dirs));
        for id in &ids {
            if let Some(p) = index.get(&id.to_lowercase()) {
                return Some(p.clone());
            }
        }
        None
    }

    fn find_icon_file(&self, icon: &str) -> Option<PathBuf> {
        let p = Path::new(icon);
        // From an app's .desktop file: the caller drops those that windows and sounds give.
        if p.is_absolute() {
            return p.is_file().then(|| p.to_path_buf());
        }
        if icon.contains('/') {
            return None;
        }
        let sizes = ["scalable", "256x256", "128x128", "96x96", "64x64", "48x48", "512x512", "32x32"];
        for theme in &self.themes {
            for dir in &self.data_dirs {
                let base = dir.join("icons").join(theme);
                if !base.is_dir() {
                    continue;
                }
                // freedesktop layout: <size>/apps/<icon>.{svg,png}
                for size in sizes {
                    for ext in ["svg", "png"] {
                        let f = base.join(size).join("apps").join(format!("{icon}.{ext}"));
                        if f.is_file() {
                            return Some(f);
                        }
                    }
                }
                // Breeze layout: apps/<size>/<icon>.svg
                for size in ["64", "48", "32", "22"] {
                    let f = base.join("apps").join(size).join(format!("{icon}.svg"));
                    if f.is_file() {
                        return Some(f);
                    }
                }
            }
        }
        for dir in &self.data_dirs {
            for ext in ["svg", "png"] {
                let f = dir.join("pixmaps").join(format!("{icon}.{ext}"));
                if f.is_file() {
                    return Some(f);
                }
            }
        }
        None
    }
}

#[test]
fn names_stay_in_their_folders() {
    let root = std::env::temp_dir().join(format!("activevolume-icons-{}", std::process::id()));
    let share = root.join("share");
    std::fs::create_dir_all(share.join("applications")).unwrap();
    std::fs::create_dir_all(share.join("pixmaps")).unwrap();
    for f in ["share/applications/app.desktop", "outside.desktop", "share/pixmaps/app.png", "outside.png"] {
        std::fs::write(root.join(f), "").unwrap();
    }
    let mut icons = Icons { data_dirs: vec![share], ..Default::default() };
    assert!(icons.find_desktop("app", "", "").is_some() && icons.find_desktop("../../outside", "", "").is_none());
    // Some windows give the whole path.
    let path = |f: &str| root.join(f).to_string_lossy().into_owned();
    assert!(icons.find_desktop(&path("share/applications/app.desktop"), "", "").is_some());
    assert!(icons.find_desktop(&path("outside.desktop"), "", "").is_none());
    assert!(icons.find_icon_file("app").is_some() && icons.find_icon_file("../../outside").is_none());
    std::fs::remove_dir_all(root).unwrap();
}

fn build_wmclass_index(dirs: &[PathBuf]) -> HashMap<String, PathBuf> {
    let mut map = HashMap::new();
    for dir in dirs.iter().rev() {
        let Ok(entries) = std::fs::read_dir(dir.join("applications")) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("desktop") {
                continue;
            }
            if let Some(last) = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit('.').next()) {
                map.entry(last.to_lowercase()).or_insert_with(|| path.clone());
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                for line in text.lines() {
                    if let Some(c) = line.strip_prefix("StartupWMClass=") {
                        map.insert(c.trim().to_lowercase(), path.clone());
                    }
                }
            }
        }
    }
    map
}

fn parse_desktop(path: &Path) -> AppMeta {
    let mut meta = AppMeta::default();
    let Ok(text) = std::fs::read_to_string(path) else { return meta };
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if meta.name.is_none() && let Some(v) = line.strip_prefix("Name=") {
            meta.name = Some(v.trim().to_string());
        } else if meta.icon.is_none() && let Some(v) = line.strip_prefix("Icon=") {
            meta.icon = Some(v.trim().to_string());
        }
    }
    meta
}

/// No icon is larger than this.
const LARGEST: u64 = 5 << 20;

fn rasterise_file(path: &Path) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > LARGEST {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    if path.extension().and_then(|e| e.to_str()) == Some("svg") {
        svg_to_png_uri(&data)
    } else {
        let img = image::load_from_memory(&data).ok()?;
        let img = if img.width() > ICON_PX || img.height() > ICON_PX {
            img.resize(ICON_PX, ICON_PX, image::imageops::FilterType::Lanczos3)
        } else {
            img
        };
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).ok()?;
        Some(png_uri(&out.into_inner()))
    }
}

pub fn svg_to_png_uri(data: &[u8]) -> Option<String> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(data, &opt).ok()?;
    let size = tree.size();
    let scale = ICON_PX as f32 / size.width().max(size.height());
    let mut pixmap = resvg::tiny_skia::Pixmap::new(ICON_PX, ICON_PX)?;
    let dx = (ICON_PX as f32 - size.width() * scale) / 2.0;
    let dy = (ICON_PX as f32 - size.height() * scale) / 2.0;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_translate(dx, dy).pre_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(png_uri(&pixmap.encode_png().ok()?))
}

fn png_uri(png: &[u8]) -> String {
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
}
