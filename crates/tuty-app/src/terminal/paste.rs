//! Clipboard contents become terminal input locally. Only text crosses IPC.
use super::{Command, TerminalView};
use anyhow::{Context as _, Result, ensure};
use gpui_kit::{ClipboardEntry, ClipboardItem, Context, Image};
use std::path::Path;
use tuty_protocol::Input;

pub(crate) enum Kind {
    Normal,
    RightClick {
        column: usize,
        row: usize,
        alt: bool,
        control: bool,
    },
}

impl Kind {
    pub(crate) fn input(self, text: String) -> Input {
        match self {
            Self::Normal => Input::Paste(text),
            Self::RightClick {
                column,
                row,
                alt,
                control,
            } => Input::RightClickPaste {
                text,
                column,
                row,
                alt,
                control,
            },
        }
    }
}

enum Content {
    Text(String),
    Image(Image),
}

fn content(item: ClipboardItem) -> Result<Option<Content>> {
    let mut files = Vec::new();
    for entry in &item.entries {
        if let ClipboardEntry::ExternalPaths(paths) = entry {
            for path in paths.paths() {
                files.push(quote(path)?);
            }
        }
    }
    if !files.is_empty() {
        return Ok(Some(Content::Text(files.join(" "))));
    }
    if let Some(text) = item.text() {
        return Ok(Some(Content::Text(text)));
    }
    Ok(item.entries.into_iter().find_map(|entry| match entry {
        ClipboardEntry::Image(image) => Some(Content::Image(image)),
        _ => None,
    }))
}

fn quote(path: &Path) -> Result<String> {
    let text = path.to_str().context("File path is not UTF-8")?;
    ensure!(
        !text.contains(char::is_control),
        "File path contains control characters"
    );
    if text
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
    {
        Ok(text.to_owned())
    } else {
        Ok(format!("'{}'", text.replace('\'', "'\\''")))
    }
}

/// Run on the connection worker before processing any subsequent keystrokes.
pub(crate) fn save(image: Image, directory: &Path) -> Result<String> {
    let decoded = image::load_from_memory(&image.bytes)?;
    let mut file = tempfile::Builder::new()
        .prefix("tuty-paste-")
        .suffix(".png")
        .tempfile_in(directory)?;
    let text = quote(file.path())?;
    ensure!(
        text.len() <= tuty_protocol::MAX_INPUT,
        "Image path is too long"
    );
    decoded.write_to(file.as_file_mut(), image::ImageFormat::Png)?;
    // The consumer may open this path after the window or GUI has closed.
    file.keep()?;
    Ok(text)
}

impl TerminalView {
    pub(super) fn paste_item(&mut self, item: ClipboardItem, kind: Kind, cx: &mut Context<Self>) {
        match content(item) {
            Ok(Some(Content::Text(text))) => self.send_input(kind.input(text), cx),
            Ok(Some(Content::Image(image))) => {
                self.queue_input(true, |id| Command::PasteImage { id, image, kind }, cx);
            }
            Ok(None) => {}
            Err(error) => {
                self.message = format!("Cannot paste: {error}");
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Content, content, quote, save};
    use gpui_kit::{ClipboardEntry, ClipboardItem, ExternalPaths, Image, ImageFormat};
    use std::{io::Cursor, os::unix::fs::PermissionsExt, path::Path};

    #[test]
    fn files_precede_text_and_text_precedes_images() {
        let mut item = ClipboardItem::new_string("caption".into());
        item.entries
            .insert(0, ClipboardEntry::Image(Image::empty()));
        assert!(
            matches!(content(item.clone()).unwrap(), Some(Content::Text(text)) if text == "caption")
        );
        let files = ["/tmp/a.png", "/tmp/фото a'$()"]
            .into_iter()
            .map(Into::into)
            .collect();
        item.entries
            .push(ClipboardEntry::ExternalPaths(ExternalPaths(files)));
        let Some(Content::Text(text)) = content(item).unwrap() else {
            panic!("expected paths")
        };
        assert_eq!(text, r"/tmp/a.png '/tmp/фото a'\''$()'");
        assert!(quote(Path::new("/tmp/a\nb")).is_err());
    }

    #[test]
    fn images_become_unique_private_png_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for (src, format) in [
            (image::ImageFormat::Png, ImageFormat::Png),
            (image::ImageFormat::Jpeg, ImageFormat::Jpeg),
            (image::ImageFormat::Tiff, ImageFormat::Tiff),
        ] {
            let mut bytes = Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(5, 3)
                .write_to(&mut bytes, src)
                .unwrap();
            let image = Image::from_bytes(format, bytes.into_inner());
            assert!(save(image.clone(), &dir.path().join("missing")).is_err());
            let path = save(image, dir.path()).unwrap();
            assert!(!paths.contains(&path));
            let data = std::fs::read(&path).unwrap();
            assert_eq!(image::guess_format(&data).unwrap(), image::ImageFormat::Png);
            assert_eq!(image::image_dimensions(&path).unwrap(), (5, 3));
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            paths.push(path);
        }
        assert!(save(Image::empty(), dir.path()).is_err());
        assert_eq!(dir.path().read_dir().unwrap().count(), 3);
    }
}
