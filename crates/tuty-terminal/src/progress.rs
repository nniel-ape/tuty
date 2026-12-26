//! VTE consumes unknown OSC commands without forwarding them to Handler.
//! Observe progress, agent reports and RIS, leaving the original byte stream untouched.
use std::time::{Duration, Instant};
use tuty_protocol::{ClearReason, Progress, ProgressSource};

const TTL: Duration = Duration::from_secs(15);

use tuty_protocol::ProgressSnapshot as Snapshot;

#[derive(Default)]
enum Parse {
    #[default]
    Ground,
    Escape,
    Osc,
    Terminator,
}

#[derive(Default)]
pub(super) struct Tracker {
    state: Parse,
    bytes: Vec<u8>,
    pub agents: crate::agents::Reports,
    current: Snapshot,
    deadline: Option<Instant>,
}

impl Tracker {
    fn expire(&mut self, now: Instant) {
        if self.deadline.is_some_and(|end| now >= end) {
            self.deadline = None;
            self.current.progress = None;
            self.current.reason = Some(ClearReason::Expired);
            self.current.revision += 1;
        }
    }

    pub fn snapshot(&mut self) -> (Snapshot, Option<Instant>) {
        self.expire(Instant::now());
        (self.current, self.deadline)
    }

    pub fn set_cli(&mut self, value: Option<Progress>) -> Snapshot {
        self.set(
            value,
            ProgressSource::Cli,
            ClearReason::Explicit,
            Instant::now(),
        );
        self.current
    }

    fn set(
        &mut self,
        mut value: Option<Progress>,
        source: ProgressSource,
        reason: ClearReason,
        now: Instant,
    ) {
        self.expire(now);
        if let Some(Progress::Paused { percent } | Progress::Error { percent }) = &mut value
            && percent.is_none()
        {
            *percent = self.current.progress.and_then(Progress::percent);
        }
        self.deadline = value.map(|_| now + TTL);
        if self.current.progress == value && (value.is_none() || self.current.source == source) {
            return;
        }
        self.current = Snapshot {
            revision: self.current.revision + 1,
            progress: value,
            source,
            reason: value.is_none().then_some(reason),
        };
    }

    pub(super) fn feed(&mut self, mut bytes: &[u8]) {
        use Parse::*;
        while !bytes.is_empty() {
            if matches!(self.state, Ground) {
                let Some(i) = bytes.iter().position(|&b| b == 27) else {
                    return;
                };
                bytes = &bytes[i + 1..];
                self.state = Escape;
                continue;
            }
            let byte = bytes[0];
            bytes = &bytes[1..];
            self.state = match (&self.state, byte) {
                (Osc, 27) => Terminator,
                (Osc, 7) | (Terminator, b'\\') => {
                    self.agents.report(&self.bytes);
                    if let Some(value) = parse(&self.bytes) {
                        self.set(
                            value,
                            ProgressSource::Osc,
                            ClearReason::Explicit,
                            Instant::now(),
                        );
                    }
                    Ground
                }
                (_, 27) => Escape,
                (Escape | Terminator, b']') => {
                    self.bytes.clear();
                    Osc
                }
                (Escape | Terminator, b'c') => {
                    self.agents.reset();
                    self.set(
                        None,
                        ProgressSource::Osc,
                        ClearReason::Reset,
                        Instant::now(),
                    );
                    Ground
                }
                (Osc, 32..=126) if self.bytes.len() < 2048 => {
                    self.bytes.push(byte);
                    Osc
                }
                _ => Ground,
            };
        }
    }
}

// Outer None means malformed or unrelated. Inner None is an explicit clear.
fn parse(bytes: &[u8]) -> Option<Option<Progress>> {
    if bytes.len() > 24 {
        return None;
    }
    let mut fields = bytes.strip_prefix(b"9;4;")?.split(|&b| b == b';');
    let state = fields.next()?;
    let percent = match fields.next() {
        None | Some(b"") => None,
        Some(raw) => Some(
            std::str::from_utf8(raw)
                .ok()?
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= 100)?,
        ),
    };
    if fields.next().is_some() {
        return None;
    }
    Some(match state {
        b"0" => None,
        b"1" => Some(Progress::Normal { percent: percent? }),
        b"2" => Some(Progress::Error { percent }),
        b"3" => Some(Progress::Indeterminate),
        b"4" => Some(Progress::Paused { percent }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_reports_and_invalid_commands() {
        let mut t = Tracker::default();
        for b in b"text\x1b]9;4;1;65\x1b\\\x1b]9;4;4\x07" {
            t.feed(&[*b]);
        }
        assert_eq!(
            t.current.progress,
            Some(Progress::Paused { percent: Some(65) })
        );
        let before = t.current;
        t.feed(b"\x1b]9;4;0\x1bX\x1b]9;4;1;101\x07\x1b]9;4;1;3;4\x07\x1b]9;4;5\x07\x1b]9;4;1;00000000000000000000000000000002\x07");
        assert_eq!(before, t.current);
        t.feed(b"\x1b]9;4;2;0\x07");
        assert_eq!(
            t.current.progress,
            Some(Progress::Error { percent: Some(0) })
        );
        t.feed(b"\x1b]9;4;3;0\x07");
        assert_eq!(t.current.progress, Some(Progress::Indeterminate));
        t.feed(b"\x1b]9;4;0\x07");
        assert_eq!(t.current.reason, Some(ClearReason::Explicit));
        t.feed(b"\x1b]9;4;1;100\x07\x1bc");
        assert_eq!(t.current.reason, Some(ClearReason::Reset));
    }

    #[test]
    fn refresh_extends_deadline_without_publishing() {
        for source in [ProgressSource::Cli, ProgressSource::Osc] {
            let mut t = Tracker::default();
            let start = Instant::now();
            let value = Some(Progress::Normal { percent: 100 });
            t.set(value, source, ClearReason::Explicit, start);
            t.set(
                value,
                source,
                ClearReason::Explicit,
                start + Duration::from_secs(5),
            );
            t.expire(start + TTL);
            assert_eq!(t.current.revision, 1);
            t.expire(start + Duration::from_secs(20));
            assert_eq!(t.current.reason, Some(ClearReason::Expired));
            assert_eq!(t.current.progress, None);
        }
    }
}
