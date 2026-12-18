//! Read color data only. Never load Zed extension code.
use super::{TerminalColors, Theme};
use gpui_kit::{Global, Hsla, rgba};
use serde::Deserialize;
use serde_json_lenient::Value;
use std::{fs, path::Path};

pub(super) struct Catalog(pub Vec<Entry>);
impl Global for Catalog {}
pub(super) struct Entry {
    pub label: String,
    pub dark: bool,
    pub ui: Ui,
    pub colors: TerminalColors,
}
#[derive(Clone, Copy)]
pub(super) struct Ui {
    background: Hsla,
    text: Hsla,
    muted: Hsla,
    border: Hsla,
    panel: Hsla,
    surface: Hsla,
    hover: Hsla,
    selected: Hsla,
    accent: Hsla,
}
impl Ui {
    pub fn apply(self, t: &mut Theme) {
        let c = &mut t.colors;
        c.background = self.background;
        c.foreground = self.text;
        c.muted_foreground = self.muted;
        c.border = self.border;
        c.sidebar = self.panel;
        c.sidebar_foreground = self.text;
        c.sidebar_border = self.border;
        c.popover = self.surface;
        c.popover_foreground = self.text;
        c.muted = self.surface;
        c.accent = self.hover;
        c.accent_foreground = self.text;
        c.list_hover = self.hover;
        c.list_active = self.selected;
        c.sidebar_accent = self.selected;
        c.sidebar_accent_foreground = self.text;
        c.button_foreground = self.text;
        c.button_hover = self.hover;
        c.button_active = self.selected;
        c.button_primary = self.accent;
        c.button_primary_foreground = if self.accent.l > 0.6 {
            gpui_kit::black()
        } else {
            gpui_kit::white()
        };
        c.title_bar = self.background;
        c.title_bar_border = self.border;
        c.primary = self.accent;
        c.ring = self.accent;
    }
}
#[derive(Deserialize)]
struct Family {
    themes: Vec<Variant>,
}
#[derive(Deserialize)]
struct Variant {
    name: String,
    appearance: String,
    style: Value,
}

fn hex(v: &Value) -> Option<u32> {
    let raw = v.as_str()?.strip_prefix('#')?;
    let n = u32::from_str_radix(raw, 16).ok()?;
    match raw.len() {
        6 => Some((n << 8) | 255),
        8 => Some(n),
        3 | 4 => {
            let mut result = 0;
            for digit in raw.chars() {
                result = (result << 8) | (digit.to_digit(16)? * 17);
            }
            Some(if raw.len() == 3 {
                (result << 8) | 255
            } else {
                result
            })
        }
        _ => None,
    }
}
impl Entry {
    fn new(label: String, dark: bool, s: &Value) -> Self {
        let color = |k: &str, d: u32, l: u32| -> Hsla {
            rgba(hex(&s[k]).unwrap_or(((if dark { d } else { l }) << 8) | 255)).into()
        };
        let ui = Ui {
            background: color("background", 0x0a0a0a, 0xfafafa),
            text: color(
                if s["text"].is_null() {
                    "foreground"
                } else {
                    "text"
                },
                0xbbbbbb,
                0x303238,
            ),
            muted: color("text.muted", 0x888888, 0x676970),
            border: color("border", 0x333333, 0xdedee2),
            panel: color(
                if s["panel.background"].is_null() {
                    "background"
                } else {
                    "panel.background"
                },
                0x0a0a0a,
                0xf6f6f7,
            ),
            surface: color("elevated_surface.background", 0x1a1a1a, 0xffffff),
            hover: color("element.hover", 0x252525, 0xececef),
            selected: color("element.selected", 0x303033, 0xdde5f4),
            accent: color("text.accent", 0x78aaff, 0x235ecb),
        };
        let mut colors = TerminalColors::new(dark);
        let rgb = |v: &Value| hex(v).map(|n| n >> 8);
        if let Some(bg) = rgb(&s["terminal.background"]) {
            colors.background = bg;
        }
        if let Some(fg) = rgb(&s["terminal.foreground"]) {
            colors.foreground = fg;
        }
        let player = &s["players"][0];
        colors.cursor = rgb(&s["terminal.cursor"]).or_else(|| rgb(&player["cursor"]));
        if let Some(selection) = hex(&player["selection"]) {
            colors.selection = rgba(selection).into();
        }
        for (idx, name) in [
            "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
        ]
        .iter()
        .enumerate()
        {
            for (offset, prefix) in [(0, ""), (8, "bright_")] {
                if let Some(v) = rgb(&s[format!("terminal.ansi.{prefix}{name}")]) {
                    colors.ansi[idx + offset] = v;
                }
            }
        }
        Self {
            label,
            dark,
            ui,
            colors,
        }
    }
}
impl Catalog {
    pub fn builtin() -> Self {
        Self(vec![
            Entry::new("Tuty Dark".into(), true, &Value::Null),
            Entry::new("Tuty Light".into(), false, &Value::Null),
        ])
    }
    pub fn load() -> Self {
        let mut result = Self::builtin();
        if let Some(home) = std::env::var_os("HOME") {
            let home = Path::new(&home);
            result.scan(
                &home.join("Library/Application Support/Tuty/themes"),
                "Tuty",
            );
            result.scan(&home.join(".config/zed/themes"), "Zed");
            let extensions = home.join("Library/Application Support/Zed/extensions/installed");
            for dir in fs::read_dir(extensions).into_iter().flatten().flatten() {
                result.scan(
                    &dir.path().join("themes"),
                    &dir.file_name().to_string_lossy(),
                );
            }
        }
        result.0[2..].sort_by(|a, b| a.label.cmp(&b.label));
        result
    }
    fn scan(&mut self, dir: &Path, source: &str) {
        for file in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = file.path();
            if path.extension().is_none_or(|x| x != "json") || !path.is_file() {
                continue;
            }
            match fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|b| Ok(serde_json_lenient::from_slice::<Family>(&b)?))
            {
                Ok(family) => {
                    for v in family.themes {
                        if !matches!(v.appearance.as_str(), "dark" | "light")
                            || !v.style.is_object()
                        {
                            eprintln!("Invalid theme in {}", path.display());
                            continue;
                        }
                        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                        // The extension's primary theme often repeats its package name.
                        let origin = if source.strip_suffix("-theme") == Some(stem.as_ref()) {
                            source.to_owned()
                        } else {
                            format!("{source}/{stem}")
                        };
                        self.0.push(Entry::new(
                            format!("{} · {origin}", v.name),
                            v.appearance == "dark",
                            &v.style,
                        ));
                    }
                }
                Err(err) => eprintln!("Cannot load theme {}: {err}", path.display()),
            }
        }
    }
    pub fn find(&self, label: &str) -> Option<&Entry> {
        self.0.iter().find(|e| e.label == label)
    }
    pub fn base(&self, dark: bool) -> &Entry {
        &self.0[usize::from(!dark)]
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skips_broken_files_and_maps_both_variants() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("broken.json"), "{").unwrap();
        fs::write(
            dir.path().join("pair.json"),
            r##"{
          // User themes may contain comments and trailing commas.
          "themes":[
            {"name":"Ink","appearance":"dark","style":{
              "terminal.background":"#123",
              "terminal.ansi.bright_blue":"#123456ff",
              "players":[{"cursor":"#fff"}],
            }},
            {"name":"Paper","appearance":"light","style":{}},
          ],
        }"##,
        )
        .unwrap();
        fs::write(dir.path().join("second.json"),r##"{"themes":[{"name":"Ink","appearance":"dark","style":{"terminal.background":"#ffffff"}}]}"##).unwrap();
        let mut c = Catalog(vec![]);
        c.scan(dir.path(), "test");
        assert_eq!(c.0.len(), 3);
        assert_eq!(
            c.find("Ink · test/second").unwrap().colors.background,
            0xffffff
        );
        let ink = &c.find("Ink · test/pair").unwrap().colors;
        assert_eq!(ink.background, 0x112233);
        assert_eq!(ink.ansi[12], 0x123456);
        assert_eq!(ink.cursor, Some(0xffffff));
        assert_eq!(
            c.find("Paper · test/pair").unwrap().colors.background,
            TerminalColors::new(false).background
        );
    }
}
