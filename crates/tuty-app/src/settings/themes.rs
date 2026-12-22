//! Read color data only. Never load Zed extension code.
use super::{TerminalColors, Theme};
use gpui_kit::{Global, Hsla, rgb, rgba};
use serde::Deserialize;
use serde_json_lenient::Value;
use std::{fs, path::Path};

pub(super) const DARK: &str = "Tuty Dark";
pub(super) const LIGHT: &str = "Tuty Porcelain";
const TANGERINE: u32 = 0xff621f;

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
    selection: Hsla,
    accent: Hsla,
    link: Hsla,
    highlight: Hsla,
}
fn luminance(color: Hsla) -> f32 {
    let c = color.to_rgb();
    let linear = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

impl Ui {
    pub fn apply(self, t: &mut Theme) {
        t.focus_ring = false;
        let focus = rgb(if t.is_dark() { 0x858585 } else { 0x707070 });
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
        c.list = self.surface;
        c.list_even = self.surface;
        c.list_active_border = self.accent;
        c.table_head = self.surface;
        c.table_head_foreground = self.text;
        c.selection = self.selection;
        c.link = self.link;
        c.link_hover = self.link;
        c.link_active = self.link;
        c.list_hover = self.hover;
        c.list_active = self.selected;
        c.sidebar_accent = self.selected;
        c.sidebar_accent_foreground = self.text;
        // Selected ghost buttons (including Settings navigation) use secondary_active.
        c.secondary_active = self.selected;
        c.secondary_foreground = self.text;
        c.button = self.surface;
        c.button_foreground = self.text;
        c.button_hover = self.hover;
        c.button_active = self.selected;
        c.button_primary = self.accent;
        c.button_primary_hover = self.highlight;
        c.button_primary_active = self.accent;
        c.button_primary_foreground = if luminance(self.accent) >= 0.175 {
            gpui_kit::black()
        } else {
            gpui_kit::white()
        };
        c.primary_foreground = c.button_primary_foreground;
        c.primary_hover = self.highlight;
        c.primary_active = self.accent;
        c.title_bar = self.background;
        c.title_bar_border = self.border;
        c.primary = self.accent;
        c.ring = focus.into();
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
        let accent = color("text.accent", TANGERINE, TANGERINE);
        let highlight = hex(&s["text.accent"])
            .map_or(rgb(super::SOFT_ORANGE), rgba)
            .into();
        let selected = color("element.selected", 0x35172d, 0xe1cdd4);
        let ui = Ui {
            background: color("background", 0x0a0a0a, 0xfff8ee),
            text: color(
                if s["text"].is_null() {
                    "foreground"
                } else {
                    "text"
                },
                0xdedede,
                0x35172d,
            ),
            muted: color("text.muted", 0xb0a9ac, 0x614650),
            border: color("border", 0x333333, 0xe0cdbf),
            panel: color(
                if s["panel.background"].is_null() {
                    "background"
                } else {
                    "panel.background"
                },
                0x0a0a0a,
                0xf9efe3,
            ),
            surface: color("elevated_surface.background", 0x1a1a1a, 0xffffff),
            hover: color("element.hover", 0x342018, 0xffdfca),
            selected,
            selection: selected,
            accent,
            highlight,
            link: color("link_text.hover", super::SOFT_ORANGE, 0x61243c),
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
        let mut dark = Entry::new(DARK.into(), true, &Value::Null);
        dark.ui = Ui {
            muted: rgb(0xacacac).into(),
            border: rgb(0x303030).into(),
            hover: rgb(0x1e1e1e).into(),
            selected: rgb(0x262626).into(),
            selection: rgb(0x404040).into(),
            accent: rgb(0xf47a42).into(),
            link: rgb(0xf59869).into(),
            highlight: rgb(0xf59869).into(),
            ..dark.ui
        };
        dark.colors.selection = dark.ui.selection;
        dark.colors.link_underline = dark.ui.link;
        let mut light = Entry::new(LIGHT.into(), false, &Value::Null);
        // Markdown derives its translucent underline from the link foreground.
        light.ui.link = rgb(0x873400).into();
        let mut plum = Entry::new("Tuty Aubergine".into(), true, &Value::Null);
        plum.ui = Ui {
            background: rgb(0x1c181e).into(),
            panel: rgb(0x221d25).into(),
            surface: rgb(0x2a242e).into(),
            border: rgb(0x39323d).into(),
            text: rgb(0xe5e1e6).into(),
            muted: rgb(0xb6afb9).into(),
            hover: rgb(0x2f2933).into(),
            selected: rgb(0x352e39).into(),
            selection: rgb(0x4a3f4f).into(),
            ..dark.ui
        };
        plum.colors.background = 0x1c181e;
        plum.colors.foreground = 0xe5e1e6;
        plum.colors.selection = plum.ui.selection;
        plum.colors.link_underline = plum.ui.link;
        Self(vec![dark, light, plum])
    }
    pub fn load() -> Self {
        Self::from_home(std::env::var_os("HOME").as_deref().map(Path::new))
    }
    pub(super) fn from_home(home: Option<&Path>) -> Self {
        let mut result = Self::builtin();
        let builtins = result.0.len();
        if let Some(home) = home {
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
        result.0[builtins..].sort_by(|a, b| a.label.cmp(&b.label));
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
    fn signature_theme_brand_roles_and_contrast() {
        let check = |fg: Hsla, bg: Hsla| {
            let a = luminance(fg) + 0.05;
            let b = luminance(bg) + 0.05;
            let ratio = a.max(b) / a.min(b);
            assert!(ratio >= 4.5, "{fg:?} on {bg:?}: {ratio}");
        };
        for entry in Catalog::builtin().0 {
            let mut theme = Theme::default();
            theme.mode = if entry.dark {
                gpui_kit::component::ThemeMode::Dark
            } else {
                gpui_kit::component::ThemeMode::Light
            };
            entry.ui.apply(&mut theme);
            let c = theme.colors;
            for bg in [c.sidebar, c.list_hover, c.sidebar_accent] {
                check(super::super::notification_text(&theme), bg);
                check(c.sidebar_foreground, bg);
                check(c.sidebar_accent_foreground, bg);
            }
            assert_eq!(c.secondary_active, c.list_active);
            assert_eq!(c.button_active, c.list_active);
            check(c.secondary_foreground, c.secondary_active);
            check(c.accent_foreground, c.accent);
            for bg in [c.button, c.button_hover, c.button_active] {
                check(c.button_foreground, bg);
            }
            assert!(!theme.focus_ring);
            assert_eq!(c.ring.s, 0.);
            let accent = Hsla::from(rgb(if entry.dark { 0xf47a42 } else { 0xff621f }));
            assert_eq!(c.primary, accent);
            assert_eq!(c.button_primary_foreground, gpui_kit::black());
            assert_eq!(c.link_hover, c.link);
            assert_eq!(c.link_active, c.link);
            assert_eq!(c.button_primary, c.primary);
            assert_eq!(
                c.button_primary_hover,
                Hsla::from(rgb(if entry.dark { 0xf59869 } else { 0xff854d }))
            );
            assert_eq!(
                c.link,
                if entry.dark {
                    c.button_primary_hover
                } else {
                    rgb(0x873400).into()
                }
            );
            assert_eq!(c.selection, entry.colors.selection);
            let (active, selection) = match entry.label.as_str() {
                "Tuty Dark" => (0x262626, 0x404040),
                "Tuty Aubergine" => (0x352e39, 0x4a3f4f),
                _ => (0xe1cdd4, 0xe1cdd4),
            };
            assert_eq!(c.sidebar_accent, Hsla::from(rgb(active)));
            assert_eq!(c.list_active, c.sidebar_accent);
            assert_eq!(c.selection, Hsla::from(rgb(selection)));
            assert_eq!(entry.colors.link_underline, c.button_primary_hover);
            for bg in [
                c.background,
                c.sidebar,
                c.popover,
                c.list_hover,
                c.list_active,
                c.selection,
                c.button,
                c.button_hover,
                c.button_active,
            ] {
                for fg in [
                    c.foreground,
                    c.muted_foreground,
                    c.link,
                    c.link_hover,
                    c.link_active,
                ] {
                    check(fg, bg);
                }
            }
            for bg in [
                c.button_primary,
                c.button_primary_hover,
                c.button_primary_active,
            ] {
                check(c.button_primary_foreground, bg);
            }
            for bg in [entry.colors.background_hsla(), entry.colors.selection] {
                check(entry.colors.foreground_hsla(), bg);
            }
        }
    }

    #[gpui_kit::test]
    fn signature_theme_porcelain_markdown_underline(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{
            component::{ThemeMode, text::TextView},
            *,
        };

        struct Preview;
        impl Render for Preview {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                TextView::markdown("preview", "[Design](docs/design.md)")
            }
        }

        cx.update(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Light, None, cx);
            Theme::update(cx, |theme| Catalog::builtin().base(false).ui.apply(theme));
        });
        let (_, cx) = cx.add_window_view(|_, _| Preview);
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let lines = window.painted_underlines();
            assert!(!lines.is_empty());
            for line in lines {
                assert_eq!(line.color, Hsla::from(rgb(0x873400)).opacity(0.4));
            }
        });
    }

    #[gpui_kit::test]
    fn signature_theme_markdown_table_header_contrast(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{
            component::{ThemeMode, text::TextView},
            *,
        };

        struct Preview;
        impl Render for Preview {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                // An uncolored underline exposes the text run's foreground in the painted scene.
                div()
                    .text_color(Theme::global(cx).foreground)
                    .child(TextView::markdown(
                        "preview",
                        "| <u>Area</u> | <u>Interaction</u> |\n| --- | --- |\n| Sidebar | Click |",
                    ))
            }
        }

        cx.update(gpui_kit::init);
        for entry in Catalog::builtin().0 {
            cx.update(|cx| {
                let mode = if entry.dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                Theme::change(mode, None, cx);
                Theme::update(cx, |theme| entry.ui.apply(theme));
            });
            let (_, cx) = cx.add_window_view(|_, _| Preview);
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let underlines = window.painted_underlines();
                assert_eq!(
                    underlines.len(),
                    2,
                    "{}: expected both headings",
                    entry.label
                );
                let quads = window.painted_quads();
                for underline in underlines {
                    let position = underline.bounds.center();
                    let fill = quads
                        .iter()
                        .filter(|quad| {
                            quad.order <= underline.order
                                && quad.bounds.contains(&position)
                                && quad.content_mask.bounds.contains(&position)
                        })
                        .filter_map(|quad| quad.background.as_solid())
                        .rfind(|color| color.a > 0.)
                        .expect("table header fill under the heading");
                    let fill = entry.ui.background.blend(fill);
                    let fg = luminance(fill.blend(underline.color)) + 0.05;
                    let bg = luminance(fill) + 0.05;
                    let ratio = fg.max(bg) / fg.min(bg);
                    assert!(
                        ratio >= 4.5,
                        "{}: header contrast {ratio:.2}:1",
                        entry.label
                    );
                }
            });
        }
    }

    #[test]
    fn signature_theme_imports_follow_builtins_sorted_by_label() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(".config/zed/themes");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("pair.json"),r#"{"themes":[{"name":"Zulu","appearance":"dark","style":{}},{"name":"Alpha","appearance":"light","style":{}}]}"#).unwrap();
        let catalog = Catalog::from_home(Some(root.path()));
        assert_eq!(
            catalog
                .0
                .iter()
                .map(|e| e.label.as_str())
                .collect::<Vec<_>>(),
            [
                "Tuty Dark",
                "Tuty Porcelain",
                "Tuty Aubergine",
                "Alpha · Zed/pair",
                "Zulu · Zed/pair"
            ]
        );
    }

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
