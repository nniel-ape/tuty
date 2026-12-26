//! Search in small batches so PTY output never waits for a full history scan.
use super::*;
#[derive(Serialize, Deserialize)]
pub struct Find {
    pub text: String,
    pub sensitive: bool,
    pub index: usize,
}
#[derive(Default, Serialize, Deserialize)]
pub struct Matches {
    /// Exact viewport for a history hit. Live output can move it before a scroll round trip.
    pub viewport: Option<Box<Screen>>,
    pub revision: u64,
    pub count: usize,
    pub index: usize,
    pub offset: usize,
    /// Inclusive cell ranges relative to the returned viewport.
    pub spans: Vec<(usize, usize, bool)>,
}
pub(super) fn find(session: &terminal::Session, query: Find) -> Result<Matches, ErrorCode> {
    if query.text.is_empty() || query.text.len() > 4096 {
        return Err(ErrorCode::InvalidRequest);
    }
    let (revision, (first, rows, width)) = {
        let state = session.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.terminal.revision(), state.terminal.search_geometry())
    };
    let mut scan = Scan::default();
    let needle = if query.sensitive {
        query.text
    } else {
        query.text.to_lowercase()
    };
    for row in first..rows as i32 {
        let (text, map, wrap) = {
            let state = session.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.terminal.revision() != revision {
                return Err(ErrorCode::StaleScreen);
            }
            state.terminal.search_row(row)
        };
        scan.row(
            &needle,
            query.sensitive,
            text,
            map,
            (row - first) as usize * width,
            wrap,
        );
    }
    let mut hits = scan.finish(query.index, revision, (-first) as usize, rows, width);
    if hits.offset != 0 {
        let state = session.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.terminal.revision() != revision {
            return Err(ErrorCode::StaleScreen);
        }
        hits.viewport = Some(Box::new(
            state.terminal.screen(hits.offset, state.status.clone()),
        ));
    }
    Ok(hits)
}

#[derive(Default)]
struct Scan {
    text: String,
    map: Vec<usize>,
    hits: Vec<(usize, usize)>,
}
impl Scan {
    fn row(
        &mut self,
        needle: &str,
        sensitive: bool,
        text: String,
        map: Vec<usize>,
        base: usize,
        wrap: bool,
    ) {
        for (i, c) in text.char_indices() {
            if sensitive {
                self.text.push(c)
            } else {
                self.text.extend(c.to_lowercase())
            }
            self.map.resize(self.text.len(), base + map[i]);
        }
        let mut consumed = 0;
        for (i, _) in self.text.match_indices(needle) {
            consumed = i + needle.len();
            self.hits.push((self.map[i], self.map[consumed - 1]));
        }
        if wrap {
            let keep = consumed.max(self.text.len().saturating_sub(needle.len() - 1));
            let keep = self.text.ceil_char_boundary(keep);
            self.text.drain(..keep);
            self.map.drain(..keep);
        } else {
            self.text.clear();
            self.map.clear();
        }
    }
    fn finish(
        self,
        index: usize,
        revision: u64,
        history: usize,
        rows: usize,
        width: usize,
    ) -> Matches {
        let count = self.hits.len();
        if count == 0 {
            return Matches {
                revision,
                ..Default::default()
            };
        }
        let index = index % count;
        let top = (self.hits[index].0 / width)
            .saturating_sub(rows / 2)
            .min(history);
        let start = top * width;
        let end = start + rows * width;
        let spans = self
            .hits
            .into_iter()
            .enumerate()
            .filter(|(_, (a, b))| *a < end && *b >= start)
            .map(|(i, (a, b))| (a.saturating_sub(start), b.min(end - 1) - start, i == index))
            .take(65536)
            .collect();
        Matches {
            viewport: None,
            revision,
            count,
            index,
            offset: history - top,
            spans,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_history_limits_results_to_the_viewport() {
        let mut scan = Scan::default();
        for row in 0..10_000 {
            scan.row("а", false, "А".into(), vec![0, 0], row * 80, false);
        }
        let result = scan.finish(5000, 42, 10_000, 24, 80);
        assert_eq!(result.count, 10_000);
        assert_eq!(result.spans.len(), 24);
        assert_eq!(result.spans[12], (960, 960, true));
    }
    #[test]
    fn wraps_and_unicode() {
        let mut scan = Scan::default();
        scan.row("界a", false, "界".into(), vec![0; 3], 0, true);
        scan.row("界a", false, "A".into(), vec![0], 2, false);
        let hits = scan.finish(1, 5, 0, 2, 2);
        assert_eq!(hits.spans, [(0, 2, true)]);
    }
}
