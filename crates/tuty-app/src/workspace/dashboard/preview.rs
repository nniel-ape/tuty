use crate::terminal::{color, colors::TerminalColors, private_glyph, run};
use gpui_kit::*;
use std::collections::HashMap;
use tuty_protocol::{ColorSources, Preview};

/// Prepare invariant work once per revision on the polling worker.
pub(in crate::workspace) struct Sample {
    pub frame: Preview,
    pub description: SharedString,
    columns: usize,
}

impl Sample {
    pub fn new(frame: Preview) -> Self {
        let mut columns = usize::from(frame.columns);
        let mut description = String::new();
        for line in &frame.lines {
            let start = description.len();
            let mut width = 0;
            for cell in line {
                width += usize::from(cell.width);
                description.push_str(&cell.text);
            }
            columns = columns.max(width);
            description.truncate(start + description[start..].trim_end().len());
            if description.len() > start {
                description.push('\n');
            }
        }
        description.pop();
        Self {
            frame,
            description: description.into(),
            columns,
        }
    }
}

pub(in crate::workspace) struct Renderer {
    pub colors: TerminalColors,
    pub family: SharedString,
    pub base_size: Pixels,
    pub symbol_fallback: Option<FontFallbacks>,
}

impl Renderer {
    pub(in crate::workspace) fn paint(
        &self,
        sample: &Sample,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let frame = &sample.frame;
        let Self {
            colors,
            family,
            base_size,
            symbol_fallback,
        } = self;
        let area = bounds.inset(px(7.));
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
        let columns = sample.columns;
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
        // Cropping must not move the cursor-relative window as the grid scrolls.
        let clip = window.content_mask().bounds.intersect(&area);
        let start = (((clip.top() - origin.y) / line_height).floor() as usize).min(line_count);
        let end = (((clip.bottom() - origin.y) / line_height).ceil() as usize).min(line_count);
        if start >= end {
            return;
        }
        let lines = &frame.lines[first + start..first + end];
        let origin = origin + point(px(0.), line_height * start as f32);
        let skip = frame.lines[..first + start]
            .iter()
            .map(Vec::len)
            .sum::<usize>();
        let mut sources = ColorSources::decode(&frame.color_sources)
            .chain(std::iter::repeat(ColorSources::default()))
            .skip(skip);
        let default_bg = colors.terminal_palette().background;
        let mut glyphs = HashMap::new();
        window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
            for (row, line) in lines.iter().enumerate() {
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
            // One layer for the card instead of one per cell. Shape full cell
            // strings so fallback, emoji and combining glyphs keep their positions.
            window.paint_layer(|window| {
                let mut sources = ColorSources::decode(&frame.color_sources)
                    .chain(std::iter::repeat(ColorSources::default()))
                    .skip(skip);
                for (row, line) in lines.iter().enumerate() {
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
                            let glyph = glyphs.entry(cell.text.as_str()).or_insert_with(|| {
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
                            let baseline = y + (line_height + glyph.ascent - glyph.descent) / 2.;
                            for run in &glyph.runs {
                                for part in &run.glyphs {
                                    let at = point(x, baseline) + part.position;
                                    if part.is_emoji {
                                        let _ =
                                            window.paint_emoji(at, run.font_id, part.id, font_size);
                                    } else {
                                        let _ = window.paint_glyph(
                                            at,
                                            run.font_id,
                                            part.id,
                                            font_size,
                                            color(fg),
                                        );
                                    }
                                }
                            }
                        }
                        x += cell_width * f32::from(cell.width);
                    }
                }
            });
        });
    }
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
    use super::{fit_scale, px, size};

    #[test]
    fn fits_subpixel_cells_in_narrow_cards() {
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
