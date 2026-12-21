use gpui_kit::{Hsla, rgb};
use tuty_protocol::{PaletteColor, Rgb, TerminalPalette};

#[derive(Clone)]
pub(crate) struct TerminalColors {
    pub(crate) cursor: Option<u32>,
    pub(crate) foreground: u32,
    pub(crate) background: u32,
    pub(crate) ansi: [u32; 16],
    pub(crate) link_underline: Hsla,
    pub(crate) selection: Hsla,
    pub(crate) composition: Hsla,
}

impl TerminalColors {
    pub(crate) fn new(dark: bool) -> Self {
        if dark {
            Self {
                cursor: None,
                foreground: 0xdedede,
                background: 0x000000,
                ansi: [
                    0x000000, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
                    0x5c6370, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xffffff,
                ],
                link_underline: rgb(crate::settings::SOFT_ORANGE).into(),
                selection: rgb(0x35172d).into(),
                composition: rgb(0x343b48).into(),
            }
        } else {
            Self {
                cursor: None,
                foreground: 0x35172d,
                background: 0xfff8ee,
                ansi: [
                    0x282c34, 0xa62a36, 0x3e7027, 0x815b12, 0x145da0, 0x8c3999, 0x136b75, 0x536074,
                    0x626976, 0xc23a48, 0x4e7b35, 0x926000, 0x1466b5, 0x9b40a5, 0x16808c, 0x344055,
                ],
                link_underline: rgb(crate::settings::SOFT_ORANGE).into(),
                selection: rgb(0xe1cdd4).into(),
                composition: rgb(0xe4eafa).into(),
            }
        }
    }

    pub(crate) fn terminal_palette(&self) -> TerminalPalette {
        TerminalPalette {
            foreground: to_rgb(self.foreground),
            background: to_rgb(self.background),
            cursor: to_rgb(self.cursor.unwrap_or(self.foreground)),
            ansi: self.ansi.map(to_rgb),
        }
    }

    pub(crate) fn ansi_hsla(&self, index: usize) -> Hsla {
        rgb(self.ansi[index]).into()
    }

    pub(crate) fn foreground_hsla(&self) -> Hsla {
        rgb(self.foreground).into()
    }

    pub(crate) fn background_hsla(&self) -> Hsla {
        rgb(self.background).into()
    }

    pub(crate) fn resolve(&self, source: Option<PaletteColor>, fallback: Rgb, dim: bool) -> Rgb {
        let color = match source {
            Some(PaletteColor::Foreground) => Some(self.foreground),
            Some(PaletteColor::Background) => Some(self.background),
            Some(PaletteColor::Ansi(index) | PaletteColor::DimAnsi(index)) => {
                self.ansi.get(usize::from(index)).copied()
            }
            None => None,
        };
        let Some(color) = color else { return fallback };
        let Rgb(r, g, b) = to_rgb(color);
        if dim || matches!(source, Some(PaletteColor::DimAnsi(_))) {
            let Rgb(bg_r, bg_g, bg_b) = to_rgb(self.background);
            let mix = |value: u8, background: u8| {
                u16::midpoint(u16::from(value), u16::from(background)) as u8
            };
            Rgb(mix(r, bg_r), mix(g, bg_g), mix(b, bg_b))
        } else {
            Rgb(r, g, b)
        }
    }
}

fn to_rgb(color: u32) -> Rgb {
    Rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

#[cfg(test)]
mod tests {
    use super::{PaletteColor, Rgb, TerminalColors};

    #[test]
    fn colors_follow_the_theme_only_for_default_palette_roles() {
        let light = TerminalColors::new(false);
        let dark = TerminalColors::new(true);
        let explicit = Rgb(220, 223, 228);
        assert_eq!(light.resolve(None, explicit, false), explicit);
        assert_ne!(
            light.resolve(Some(PaletteColor::Foreground), explicit, false),
            dark.resolve(Some(PaletteColor::Foreground), explicit, false)
        );
        assert_ne!(
            light.resolve(Some(PaletteColor::Ansi(1)), explicit, false),
            light.resolve(Some(PaletteColor::Ansi(1)), explicit, true),
        );
    }
}
