use crate::terminal::{color, colors::TerminalColors, private_glyph, run};
use gpui_kit::*;
use std::collections::HashMap;
use tuty_protocol::{ColorSources, Preview};

pub(super) struct Renderer {
    pub colors: TerminalColors,
    pub family: SharedString,
    pub base_size: Pixels,
    pub top_padding: Pixels,
    pub left_reserved: Pixels,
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
            left_reserved,
            symbol_fallback,
        } = self;
        let area = preview_area(bounds, *top_padding, *left_reserved);
        let base_font_size =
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
            .shape_line("M".into(), base_font_size, &[measure], None)
            .width
            .max(px(1.));
        let font_id = text.resolve_font(&font(family.clone()));
        let line_height = (text.ascent(font_id, base_font_size)
            + text.descent(font_id, base_font_size))
        .max(base_font_size * 1.18)
        .ceil();
        let columns = frame
            .lines
            .iter()
            .map(|line| {
                line.iter()
                    .map(|cell| usize::from(cell.width))
                    .sum::<usize>()
            })
            .max()
            .unwrap_or_default()
            .max(usize::from(frame.columns));
        let scale = fit_scale(
            area.size,
            cell_width * columns as f32,
            line_height,
            frame.lines.len(),
            frame.alternate_screen,
        );
        if scale <= 0. {
            return;
        }
        let font_size = base_font_size * scale;
        let cell_width = cell_width * scale;
        let line_height = line_height * scale;
        let origin = if frame.alternate_screen {
            area.origin
                + point(
                    (area.size.width - cell_width * columns as f32).max(px(0.)) / 2.,
                    (area.size.height - line_height * frame.lines.len() as f32).max(px(0.)) / 2.,
                )
        } else {
            area.origin
        };
        let line_count = if frame.alternate_screen {
            frame.lines.len()
        } else {
            ((area.size.height / line_height).floor() as usize).min(frame.lines.len())
        };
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
                let y = origin.y + line_height * row as f32;
                let mut x = origin.x;
                for cell in line {
                    let source = sources.next().unwrap_or_default();
                    let width = cell_width * f32::from(cell.width);
                    let bg = colors.resolve(source.background, cell.background, false);
                    if bg != default_bg {
                        window.paint_quad(fill(
                            Bounds::new(point(x, y), size(width, line_height)),
                            color(bg),
                        ));
                    }
                    x += width;
                }
            }
            let mut sources = ColorSources::decode(&frame.color_sources)
                .chain(std::iter::repeat(ColorSources::default()))
                .skip(skip);
            for (row, line) in frame.lines.iter().skip(first).take(line_count).enumerate() {
                let y = origin.y + line_height * row as f32;
                let mut x = origin.x;
                for cell in line {
                    let source = sources.next().unwrap_or_default();
                    if !cell.text.is_empty() && cell.text != " " {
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

fn preview_area(bounds: Bounds<Pixels>, top: Pixels, left_reserved: Pixels) -> Bounds<Pixels> {
    let width = (bounds.size.width - left_reserved).max(px(0.));
    let side = px(7.).min(width / 4.);
    let top = top.min(bounds.size.height * 0.45);
    let bottom = px(13.).min(bounds.size.height / 4.);
    Bounds::new(
        bounds.origin + point(left_reserved + side, top),
        size(width - side * 2., bounds.size.height - top - bottom),
    )
}

fn fit_scale(
    area: Size<Pixels>,
    width: Pixels,
    row_height: Pixels,
    rows: usize,
    alternate: bool,
) -> f32 {
    if rows == 0 || width <= px(0.) || area.height <= px(0.) {
        return 0.;
    }
    let height = row_height * if alternate { rows as f32 } else { 1. };
    (area.width / width).min(area.height / height).min(1.)
}

#[cfg(test)]
mod tests {
    use super::{Bounds, fit_scale, point, preview_area, px, size};

    #[test]
    fn short_stacked_pane_leaves_room_for_the_label_and_preview() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(540.), px(29.5)));
        let area = preview_area(bounds, px(6.), px(120.));
        assert!(area.left() > px(120.));
        assert!(area.size.height > px(16.));
        assert!(fit_scale(area.size, px(400.), px(12.), 25, true) > 0.);
    }

    #[test]
    fn fits_subpixel_cells_in_narrow_splits() {
        for width in [165., 21.] {
            let area = size(px(width), px(120.));
            let scale = fit_scale(area, px(960.), px(12.), 60, false);
            assert!((960. * scale - width).abs() < 0.001);
            assert!(6. * scale < 1.1);
        }
    }

    #[test]
    fn alternate_screen_also_fits_height() {
        assert_eq!(
            fit_scale(size(px(400.), px(60.)), px(300.), px(12.), 20, true),
            0.25
        );
        assert_eq!(
            fit_scale(size(px(400.), px(60.)), px(300.), px(12.), 20, false),
            1.
        );
    }
}
