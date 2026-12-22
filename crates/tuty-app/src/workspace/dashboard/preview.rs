use crate::terminal::{color, colors::TerminalColors, private_glyph, run};
use gpui_kit::*;
use std::collections::HashMap;
use tuty_protocol::{ColorSources, Preview};

pub(super) struct Renderer {
    pub colors: TerminalColors,
    pub family: SharedString,
    pub base_size: Pixels,
    pub top_padding: Pixels,
    pub symbol_fallback: Option<FontFallbacks>,
}

impl Renderer {
    pub(super) fn paint(
        &self,
        frame: &Preview,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Self {
            colors,
            family,
            base_size,
            top_padding,
            symbol_fallback,
        } = self;
        let area = Bounds::new(
            bounds.origin + point(px(7.), *top_padding),
            size(
                (bounds.size.width - px(14.)).max(px(0.)),
                (bounds.size.height - *top_padding - px(13.)).max(px(0.)),
            ),
        );
        let font_size =
            (*base_size * (bounds.size.width / px(450.)).clamp(0.65, 0.88)).clamp(px(8.), px(12.));
        let measure = run(
            "M",
            family,
            colors.terminal_palette().foreground,
            false,
            false,
        );
        let text = window.text_system();
        let cell_width = text
            .shape_line("M".into(), font_size, &[measure], None)
            .width
            .max(px(1.));
        let font_id = text.resolve_font(&font(family.clone()));
        let line_height = (text.ascent(font_id, font_size) + text.descent(font_id, font_size))
            .max(font_size * 1.18)
            .ceil();
        let line_count = ((area.size.height / line_height).floor() as usize).min(frame.lines.len());
        let first = if frame.alternate_screen {
            0
        } else {
            frame
                .cursor_row
                .saturating_add(1)
                .saturating_sub(line_count)
                .min(frame.lines.len() - line_count)
        };
        let skip = frame.lines[..first].iter().map(Vec::len).sum::<usize>();
        let mut sources = ColorSources::decode(&frame.color_sources)
            .chain(std::iter::repeat(ColorSources::default()))
            .skip(skip);
        let default_bg = colors.terminal_palette().background;
        let mut glyphs = HashMap::new();
        window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
            for (row, line) in frame.lines.iter().skip(first).take(line_count).enumerate() {
                let y = area.top() + line_height * row as f32;
                let mut x = area.left();
                for cell in line {
                    let source = sources.next().unwrap_or_default();
                    let width = cell_width * f32::from(cell.width);
                    if x < area.right() {
                        let bg = colors.resolve(source.background, cell.background, false);
                        if bg != default_bg {
                            window.paint_quad(fill(
                                Bounds::new(point(x, y), size(width, line_height)),
                                color(bg),
                            ));
                        }
                    }
                    x += width;
                }
            }
            let mut sources = ColorSources::decode(&frame.color_sources)
                .chain(std::iter::repeat(ColorSources::default()))
                .skip(skip);
            for (row, line) in frame.lines.iter().skip(first).take(line_count).enumerate() {
                let y = area.top() + line_height * row as f32;
                let mut x = area.left();
                for cell in line {
                    let source = sources.next().unwrap_or_default();
                    if x < area.right() && !cell.text.is_empty() && cell.text != " " {
                        let fg = colors.resolve(
                            source.foreground,
                            cell.foreground,
                            source.dim_foreground,
                        );
                        let glyph = glyphs
                            .entry((cell.text.as_str(), fg.0, fg.1, fg.2))
                            .or_insert_with(|| {
                                let mut run = run(&cell.text, family, fg, false, false);
                                if private_glyph(&cell.text) {
                                    run.font.fallbacks = symbol_fallback.clone();
                                }
                                window.text_system().shape_line(
                                    cell.text.clone().into(),
                                    font_size,
                                    &[run],
                                    None,
                                )
                            });
                        let _ = glyph.paint(
                            point(x, y),
                            line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                    x += cell_width * f32::from(cell.width);
                }
            }
        });
    }
}
