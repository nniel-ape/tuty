//! The global Codex CLI preference lives outside Tuty's appearance store.
use super::hooks_path;
use crate::settings::*;
use anyhow::{Context as _, Result, ensure};
use nix::fcntl::OFlag;
use std::{fs, io::Write, path::Path};
use std::{
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
};
use toml::de::DeTable;

const CHANGED: &str = "Codex config changed. Reload before editing.";
const UNSUPPORTED: &str = "Unsupported Codex [tui] terminal_title. Expected an array of strings.";

// Codex 0.180 calls the spinner "activity" and also accepts "spinner".
// Work with source spans so comments, quoting, line endings and unknown items survive.
fn title(source: &str, toggle: bool) -> Result<(bool, Option<String>)> {
    let doc = DeTable::parse(source).map_err(|_| anyhow::anyhow!("Invalid Codex config.toml."))?;
    let tui = doc.get_ref().get("tui");
    let field = match tui {
        None => None,
        Some(t) => t
            .get_ref()
            .as_table()
            .context(UNSUPPORTED)?
            .get("terminal_title"),
    };
    let Some(field) = field else {
        if !toggle {
            return Ok((true, None));
        }
        let mut next = source.to_owned();
        let nl = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let key = r#"terminal_title = ["thread-name", "project-name"]"#;
        if let Some(t) = tui {
            let span = t.span();
            let header = &source[span.clone()];
            if header.starts_with('[') {
                if let Some(offset) = source[span.end..].find('\n') {
                    next.insert_str(span.end + offset + 1, &format!("{key}{nl}"));
                } else {
                    next.push_str(&format!("{nl}{key}"));
                }
            } else if header.starts_with('{') {
                let comma = if t.get_ref().as_table().is_some_and(|table| table.is_empty()) {
                    ""
                } else {
                    ", "
                };
                next.insert_str(span.start + 1, &format!("{key}{comma}"));
            } else {
                // Implicit table created by dotted keys.
                let start = source.len() - source.trim_start_matches('\u{feff}').len();
                next.insert_str(start, &format!("tui.{key}{nl}"));
            }
        } else {
            if !source.is_empty() && !source.ends_with('\n') {
                next.push_str(nl);
            }
            next.push_str(&format!("[tui]{nl}{key}{nl}"));
        }
        return Ok((true, Some(next)));
    };
    let items = field.get_ref().as_array().context(UNSUPPORTED)?;
    let mut remove = Vec::new();
    for item in items.iter() {
        let value = item.get_ref().as_str().context(UNSUPPORTED)?;
        if matches!(value, "spinner" | "activity") {
            remove.push(item.span());
        }
    }
    let enabled = !remove.is_empty();
    if !toggle {
        return Ok((enabled, None));
    }
    let mut next = source.to_owned();
    if enabled {
        for span in remove.into_iter().rev() {
            // A preceding comma can stay as a legal trailing comma. Skip commas in comments.
            let mut at = span.end;
            while at < field.span().end {
                match source.as_bytes()[at] {
                    b'#' => at += source[at..].find('\n').context(UNSUPPORTED)?,
                    b',' => {
                        let space = usize::from(source[at + 1..].starts_with(' '));
                        next.replace_range(at..at + 1 + space, "");
                        break;
                    }
                    b']' => break,
                    _ => at += 1,
                }
            }
            next.replace_range(span, "");
        }
    } else {
        next.insert_str(
            field.span().start + 1,
            if items.is_empty() {
                r#""spinner""#
            } else {
                r#""spinner", "#
            },
        );
    }
    Ok((enabled, Some(next)))
}

#[derive(PartialEq)]
pub(in crate::settings) struct Snapshot {
    source: String,
    // Detect replacements and chmod even if the text didn't change.
    identity: Option<(u64, u64, u32)>,
}

fn read(path: &Path) -> Result<Snapshot> {
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)
    {
        Ok(file) => file,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && path.parent().is_some_and(Path::is_dir) =>
        {
            return Ok(Snapshot {
                source: String::new(),
                identity: None,
            });
        }
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1,
        "Codex config must be a regular file without hard links."
    );
    ensure!(
        meta.mode() & 0o7000 == 0,
        "Unsupported Codex config permissions."
    );
    ensure!(!meta.permissions().readonly(), "Codex config is read-only.");
    let mut source = String::new();
    file.read_to_string(&mut source)?;
    Ok(Snapshot {
        source,
        identity: Some((meta.dev(), meta.ino(), meta.mode())),
    })
}

fn save(path: &Path, original: Snapshot) -> Result<Snapshot> {
    let parent = path.parent().context("Missing Codex home")?;
    let (was_on, next) = title(&original.source, true)?;
    let next = next.context(UNSUPPORTED)?;
    ensure!(title(&next, false)?.0 != was_on, UNSUPPORTED);
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(next.as_bytes())?;
    if let Some((_, _, mode)) = original.identity {
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
    }
    temp.as_file().sync_all()?;
    // Serialize Tuty writers without creating a permanent lock file in CODEX_HOME.
    let directory = fs::File::open(parent)?;
    fs2::FileExt::try_lock_exclusive(&directory)?;
    ensure!(read(path)? == original, CHANGED);
    if original.identity.is_some() {
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    let saved = read(path)?;
    ensure!(
        saved.source == next,
        "Could not verify Codex config. Reload to check."
    );
    Ok(saved)
}

#[derive(Default)]
pub(in crate::settings) enum State {
    #[default]
    Unknown,
    Busy,
    Ready {
        snapshot: Snapshot,
        enabled: bool,
    },
    Error(String),
}

impl Panel {
    pub(super) fn load_codex_title(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.codex_title, State::Busy) {
            self.update_codex_title(None, cx);
        }
    }

    fn update_codex_title(&mut self, original: Option<Snapshot>, cx: &mut Context<Self>) {
        self.codex_title = State::Busy;
        cx.notify();
        cx.spawn(async move |panel, cx| {
            let result: Result<State> = cx
                .background_executor()
                .spawn(async move {
                    let path = hooks_path()?.with_file_name("config.toml");
                    ensure!(path.is_absolute(), "Expected an absolute Codex home.");
                    let snapshot = match original {
                        Some(original) => save(&path, original)?,
                        None => read(&path)?,
                    };
                    let enabled = title(&snapshot.source, false)?.0;
                    Ok(State::Ready { snapshot, enabled })
                })
                .await;
            let _ = panel.update(cx, |p, cx| {
                p.codex_title = result.unwrap_or_else(|e| State::Error(e.to_string()));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn codex_title_row(&self, cx: &Context<Self>) -> Row {
        let option = setting(
            "Codex title spinner",
            "Changes the global Codex CLI spinner and Action Required alert in all terminals. Reload Codex or start a new session. Tuty hides the leading spinner and hides the alert when the Waiting indicator is visible.",
        );
        let reload = Button::new("reload-codex-title")
            .small()
            .outline()
            .label("Reload config")
            .on_click(cx.listener(|p, _, window, cx| {
                // Both controls leave the focus tree while the file is in flight.
                p.search.read(cx).focus_handle(cx).focus(window, cx);
                p.load_codex_title(cx);
            }));
        let row = match &self.codex_title {
            State::Unknown | State::Busy => {
                option.row(div().text_sm().child("Reading or saving config…"))
            }
            State::Error(message) => option.row(reload).append(
                div()
                    .id("codex-title-error")
                    .test_support()
                    .role(Role::Status)
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(message.clone()),
            ),
            State::Ready { enabled, .. } => {
                let enabled = *enabled;
                let toggle = Switch::new("codex-title-spinner")
                    .accessibility_label(option.label)
                    .checked(enabled)
                    .on_change(cx.listener(move |p, _, window, cx| {
                        if let State::Ready {
                            enabled: current, ..
                        } = p.codex_title
                            && current == enabled
                            && let State::Ready { snapshot, .. } =
                                std::mem::take(&mut p.codex_title)
                        {
                            p.search.read(cx).focus_handle(cx).focus(window, cx);
                            p.update_codex_title(Some(snapshot), cx);
                        }
                    }));
                option.row(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(reload)
                        .child(toggle),
                )
            }
        };
        row.keywords("terminal_title activity config.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::{read, save, title};
    use std::os::unix::fs::symlink;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
    };

    fn flip(text: &str) -> String {
        let (before, result) = title(text, true).unwrap();
        let result = result.unwrap();
        assert_ne!(before, title(&result, false).unwrap().0);
        result
    }

    #[test]
    fn only_spinner_changes() {
        for input in [
            "tui.terminal_title = []",
            "[tui]\nterminal_title = [\"thread-name\",\"project\"] # user\n",
            "tui = { terminal_title=['future', 'project-name'] }",
            "[tui]\r\nterminal_title=[ # head\r\n 'é', # keep\r\n]\r\n[other]\r\na=1",
        ] {
            assert!(!title(input, false).unwrap().0);
            assert_eq!(flip(&flip(input)), input);
        }
        let source = "[tui]\nterminal_title=['activity' # ,keep\n, 'future', \"spinner\", 'project', 'spinner'] # end";
        assert_eq!(
            flip(source),
            "[tui]\nterminal_title=[ # ,keep\n'future', 'project', ] # end"
        );
        assert_eq!(
            flip("tui.terminal_title=['spinner']"),
            "tui.terminal_title=[]"
        );
    }

    #[test]
    fn defaults_keep_thread_and_project() {
        for input in [
            "",
            "[tui] # note\r\nother=1\r\n[x]\r\ny=2",
            "tui.other = 3",
            "tui={}",
            "tui={other=2}",
            "[other]\na=1",
            "[tui.child]\nx=1",
        ] {
            assert!(title(input, false).unwrap().0);
            let result = flip(input);
            assert!(result.contains(r#"terminal_title = ["thread-name", "project-name"]"#));
            assert!(!result.replace("\r\n", "").contains('\n') || !input.contains("\r\n"));
        }
    }

    #[test]
    fn safe_replacement_and_conflicts() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config.toml");
        let blank = read(&path).unwrap();
        assert!(!path.exists());
        let created = save(&path, blank).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(save(&path, created).is_err());
        let saved = save(&path, read(&path).unwrap()).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
        fs::write(&path, "# external").unwrap();
        assert!(save(&path, saved).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "# external");
        let link = home.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(read(&link).is_err());
        for bad in [
            "[",
            "tui = 3",
            "tui.terminal_title = 1",
            "tui.terminal_title = ['spinner', 1]",
        ] {
            fs::write(&path, bad).unwrap();
            assert!(save(&path, read(&path).unwrap()).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
    }
}
