//! A display stream has one base frame. Rows are immutable across publications.
use super::*;
use std::sync::Arc;
use tuty_protocol::{Cell, Rgb};

#[derive(Clone, Debug)]
pub struct Frame {
    meta: Screen,
    pub cells: Rows,
}
impl std::ops::Deref for Frame {
    type Target = Screen;
    fn deref(&self) -> &Screen {
        &self.meta
    }
}
impl std::ops::DerefMut for Frame {
    fn deref_mut(&mut self) -> &mut Screen {
        &mut self.meta
    }
}
#[derive(Clone, Debug)]
pub struct Rows {
    width: usize,
    rows: Vec<Arc<[Cell]>>,
}
impl Rows {
    pub fn len(&self) -> usize {
        self.rows.len() * self.width
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    pub fn get(&self, i: usize) -> Option<&Cell> {
        self.rows.get(i / self.width)?.get(i % self.width)
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Cell> + DoubleEndedIterator {
        (0..self.len()).map(|i| &self[i])
    }
    pub fn range(&self, range: std::ops::RangeInclusive<usize>) -> impl Iterator<Item = &Cell> {
        range.map(|i| &self[i])
    }
}
impl std::ops::Index<usize> for Rows {
    type Output = Cell;
    fn index(&self, i: usize) -> &Cell {
        &self.rows[i / self.width][i % self.width]
    }
}
impl std::ops::IndexMut<usize> for Rows {
    fn index_mut(&mut self, i: usize) -> &mut Cell {
        &mut Arc::make_mut(&mut self.rows[i / self.width])[i % self.width]
    }
}
impl From<Screen> for Frame {
    fn from(mut meta: Screen) -> Self {
        let width = usize::from(meta.size.columns);
        let rows = std::mem::take(&mut meta.cells)
            .chunks(width)
            .map(Arc::from)
            .collect();
        Self {
            meta,
            cells: Rows { width, rows },
        }
    }
}

// Small, extensible metadata header followed by binary replacement rows.
// A source index copies a row of the previous revision, including during scroll.
#[derive(Serialize, Deserialize)]
struct Header {
    base: Option<u64>,
    meta: Screen,
    sources: Vec<Option<u16>>,
}

fn pack(cells: &[Cell]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(cells.len() * 12);
    for c in cells {
        let Rgb(r, g, b) = c.foreground;
        let Rgb(x, y, z) = c.background;
        let flags = [
            c.bold,
            c.italic,
            c.underline,
            c.strike,
            c.wide,
            c.spacer,
            c.wrapline,
        ]
        .into_iter()
        .enumerate()
        .fold(0, |bits, (i, v)| bits | (u8::from(v) << i));
        bytes.extend([r, g, b, x, y, z, flags]);
        bytes.extend((c.text.len() as u32).to_be_bytes());
        bytes.extend(c.text.as_bytes());
    }
    bytes
}
fn unpack(mut bytes: &[u8], width: usize) -> Result<Arc<[Cell]>> {
    let mut row = Vec::with_capacity(width);
    for _ in 0..width {
        let mut head = [0; 11];
        bytes.read_exact(&mut head)?;
        let [r, g, b, x, y, z, f, a1, a2, a3, a4] = head;
        let len = u32::from_be_bytes([a1, a2, a3, a4]) as usize;
        let text = bytes.split_off(..len).context("truncated cell")?;
        row.push(Cell {
            text: std::str::from_utf8(text)?.to_owned(),
            foreground: Rgb(r, g, b),
            background: Rgb(x, y, z),
            bold: f & 1 != 0,
            italic: f & 2 != 0,
            underline: f & 4 != 0,
            strike: f & 8 != 0,
            wide: f & 16 != 0,
            spacer: f & 32 != 0,
            wrapline: f & 64 != 0,
        });
    }
    anyhow::ensure!(bytes.is_empty(), "trailing row data");
    Ok(row.into())
}

#[derive(Default)]
pub(super) struct Encoder {
    rows: Vec<Arc<[u8]>>,
    revision: Option<u64>,
}
impl Encoder {
    pub fn encode(&mut self, mut screen: Screen, dirty: &[bool], reset: bool) -> Result<Vec<u8>> {
        let width = usize::from(screen.size.columns);
        let base = if reset { None } else { self.revision };
        let mut sources = Vec::new();
        let mut next = Vec::new();
        let mut payload = Vec::new();
        let mut cells = screen.cells.chunks(width);
        let colors = std::mem::take(&mut screen.color_sources);
        let mut colors = colors.as_bytes().chunks(width * 2);
        let previous: std::collections::HashMap<&[u8], usize> =
            if base.is_some() && dirty.iter().all(|v| *v) {
                self.rows
                    .iter()
                    .enumerate()
                    .map(|(i, r)| (r.as_ref(), i))
                    .collect()
            } else {
                Default::default()
            };
        for (i, &changed) in dirty.iter().enumerate() {
            let mut source = Some(i);
            if changed {
                let mut row = pack(cells.next().context("missing changed row")?);
                row.extend(colors.next().context("missing colors")?);
                if base.is_none() || self.rows[i].as_ref() != row {
                    source = previous.get(row.as_slice()).copied();
                    if source.is_none() {
                        payload.extend((row.len() as u32).to_be_bytes());
                        payload.extend(&row);
                        next.push(Arc::from(row));
                    }
                }
            }
            if let Some(j) = source {
                next.push(self.rows[j].clone());
            }
            sources.push(source.map(|j| j as u16));
        }
        self.rows = next;

        self.revision = Some(screen.revision);
        screen.cells.clear();
        let mut frame = Vec::new();
        write_message(
            &mut frame,
            &Header {
                base,
                meta: screen,
                sources,
            },
        )?;
        frame.extend(payload);
        anyhow::ensure!(frame.len() <= LIMIT, "display frame too large");
        Ok(frame)
    }
}
pub(super) fn decode(mut bytes: &[u8], old: Option<&Frame>) -> Result<Option<Frame>> {
    let Header {
        base,
        mut meta,
        sources,
    } = read_message(&mut bytes)?;
    let width = usize::from(meta.size.columns);
    anyhow::ensure!(
        meta.size.is_valid()
            && sources.len() == usize::from(meta.size.rows)
            && meta.cells.is_empty()
            && meta.color_sources.is_empty(),
        "invalid frame geometry"
    );
    if base.is_some() && old.is_none_or(|f| Some(f.revision) != base || f.size != meta.size) {
        return Ok(None);
    }
    let mut rows = Vec::with_capacity(sources.len());
    for src in sources {
        if let Some(i) = src {
            anyhow::ensure!(base.is_some(), "missing snapshot row");
            let old = old.context("missing previous frame")?;
            let i = usize::from(i);
            rows.push(
                old.cells
                    .rows
                    .get(i)
                    .context("invalid row reference")?
                    .clone(),
            );
            meta.color_sources.push_str(
                old.color_sources
                    .get(i * width * 2..(i + 1) * width * 2)
                    .context("missing row colors")?,
            );
        } else {
            let mut len = [0; 4];
            bytes.read_exact(&mut len)?;
            let row = bytes
                .split_off(..u32::from_be_bytes(len) as usize)
                .context("short row")?;
            let (cells, colors) = row
                .split_at_checked(row.len().saturating_sub(width * 2))
                .context("missing color data")?;
            anyhow::ensure!(
                colors.len() == width * 2 && colors.is_ascii(),
                "invalid colors"
            );
            meta.color_sources.push_str(std::str::from_utf8(colors)?);
            rows.push(unpack(cells, width)?);
        }
    }
    anyhow::ensure!(bytes.is_empty(), "trailing frame data");
    Ok(Some(Frame {
        meta,
        cells: Rows { width, rows },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuty_terminal::Terminal;

    #[test]
    fn deltas_match_snapshots_and_reuse_shifted_rows() {
        let mut term = Terminal::new(Size {
            columns: 16,
            rows: 4,
            ..Size::default()
        });
        let mut encoder = Encoder::default();
        let mut old: Option<Frame> = None;
        for (i, output) in [
            "one\r\ntwo\r\nthree\r\nfour",
            "\r\nfive",
            "\x1b[2;3H界e\u{301}\x1b[31mred",
            "\x1b]2;working\x07\x1b[?1000h",
            "\x1b]8;;https://example.org\x07link\x1b]8;;\x07",
            "\x1b[?1049h\x1b[2Jalt",
            "\x1b[?1049l",
            "\x1b[?25l",
        ]
        .iter()
        .enumerate()
        {
            term.advance_in(output.as_bytes(), Path::new("/tmp"));
            let expected = term.screen(0, Status::Running);
            let (screen, dirty, full) =
                term.display(0, Status::Running, old.as_ref().map(|f| f.revision), false);
            let bytes = encoder.encode(screen, &dirty, full).unwrap();
            if i == 1 {
                assert!(decode(&bytes, None).unwrap().is_none());
                assert!(decode(&bytes[..bytes.len() - 1], old.as_ref()).is_err());
            }
            let frame = decode(&bytes, old.as_ref()).unwrap().unwrap();
            if i == 1 {
                assert!(Arc::ptr_eq(
                    &old.as_ref().unwrap().cells.rows[1],
                    &frame.cells.rows[0]
                ));
            }
            let mut actual = frame.meta.clone();
            actual.cells = frame.cells.iter().cloned().collect();
            assert_eq!(
                serde_json::to_value(expected).unwrap(),
                serde_json::to_value(actual).unwrap(),
                "step {i}"
            );
            old = Some(frame);
        }
    }

    #[test]
    fn local_edit_on_large_screen_sends_one_row() {
        let mut term = Terminal::new(Size {
            columns: 160,
            rows: 45,
            ..Size::default()
        });
        let mut encoder = Encoder::default();
        let (screen, dirty, full) = term.display(0, Status::Running, None, false);
        let snapshot = encoder.encode(screen, &dirty, full).unwrap();
        term.advance(b"x");
        let (screen, dirty, full) = term.display(0, Status::Running, encoder.revision, false);
        assert_eq!(dirty.iter().filter(|v| **v).count(), 1);
        let delta = encoder.encode(screen, &dirty, full).unwrap();
        println!(
            "160x45 snapshot {} B, edit {} B",
            snapshot.len(),
            delta.len()
        );
        assert!(delta.len() * 20 < snapshot.len());
    }
}
