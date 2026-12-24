//! Interpret explicit user navigation without passing terminal output to a shell.
use std::path::{Path, PathBuf};
use tuty_extension::FileLocation;
use url::Url;

#[derive(Clone, Debug)]
pub enum Link {
    File(FileLocation),
    Web(String),
}

fn number_suffix(text: &str) -> Option<(&str, usize)> {
    let (path, number) = text.rsplit_once(':')?;
    let n: usize = number.parse().ok()?;
    Some((path, n.max(1)))
}

fn coordinates(text: &str) -> (&str, Option<(usize, usize)>) {
    if let Some((path, fragment)) = text.rsplit_once("#L")
        && let Ok(line) = fragment
            .split('-')
            .next()
            .unwrap_or_default()
            .parse::<usize>()
    {
        return (path, Some((line.max(1), 1)));
    }
    let Some((path, n)) = number_suffix(text) else {
        return (text, None);
    };
    if let Some((path, line)) = number_suffix(path) {
        (path, Some((line, n)))
    } else {
        (path, Some((n, 1)))
    }
}

impl Link {
    /// Support compiler output, GitHub line anchors and local file URLs.
    /// Accept HTTP(S) URLs and local file references.
    pub fn parse(token: &str) -> Option<Self> {
        if token.is_empty() || token.chars().any(char::is_control) {
            return None;
        }
        if token.starts_with("https://") || token.starts_with("http://") {
            let url = Url::parse(token).ok()?;
            return Some(Self::Web(url.into()));
        }
        let (raw, position) = coordinates(token.trim_end_matches(':'));
        let path = if raw.starts_with("file:") {
            Url::parse(raw).ok()?.to_file_path().ok()?
        } else if let Some(relative) = raw.strip_prefix("~/") {
            PathBuf::from(std::env::var_os("HOME")?).join(relative)
        } else {
            if raw.is_empty() || raw.contains("://") || raw.starts_with('#') {
                return None;
            }
            raw.into()
        };
        Some(Self::File(FileLocation {
            path,
            directory: None,
            position,
        }))
    }
}

/// Resolve a local link from its output directory, then from the project root.
pub fn resolve(path: &Path, directory: Option<&Path>, root: &Path) -> std::io::Result<PathBuf> {
    if path.is_absolute() {
        return path.canonicalize();
    }
    if let Some(directory) = directory {
        match directory.join(path).canonicalize() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            other => return other,
        }
    }
    let resolved = root.join(path).canonicalize();
    if let Err(error) = &resolved
        && error.kind() == std::io::ErrorKind::NotFound
        && let Ok(suffix) = path.strip_prefix("a").or_else(|_| path.strip_prefix("b"))
    {
        return root.join(suffix).canonicalize();
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_decode_files_and_never_delegate_custom_schemes() {
        for (raw, path, at) in [
            ("src/lib.rs:22:6:", "src/lib.rs", (22, 6)),
            ("file:///tmp/one%20two.md#L4", "/tmp/one two.md", (4, 1)),
            ("./src/main.go:12", "./src/main.go", (12, 1)),
        ] {
            let Some(Link::File(file)) = Link::parse(raw) else {
                panic!()
            };
            assert_eq!(file.path, Path::new(path));
            assert_eq!(file.position, Some(at));
        }
        assert!(Link::parse("file://remote.invalid/path").is_none());
        assert!(Link::parse("custom://action").is_none());
        assert!(matches!(
            Link::parse("https://example.com:123"),
            Some(Link::Web(_))
        ));
    }
}
