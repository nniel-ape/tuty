//! Interpret explicit user navigation without passing terminal output to a shell.
use std::path::{Path, PathBuf};
use tuty_extension::FileLocation;
use url::Url;

#[derive(Clone, Debug)]
pub enum Link {
    File(FileLink),
    Web(String),
}

/// Keep navigation metadata out of the filename and the editor's source position.
#[derive(Clone, Debug)]
pub struct FileLink {
    pub location: FileLocation,
    query: Option<String>,
    fragment: Option<String>,
    // Plain text is ambiguous. A literal file in the same directory wins.
    literal_suffix: Option<String>,
}

fn html(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

fn markdown(path: &Path) -> bool {
    crate::files::language(path) == "markdown"
}

impl FileLink {
    pub fn is_html(&self) -> bool {
        self.location.position.is_none() && html(&self.location.path)
    }

    pub fn is_markdown(&self) -> bool {
        self.location.position.is_none() && markdown(&self.location.path)
    }

    /// Resolve ambiguous plain text in each search directory before moving on.
    pub fn resolve(mut self, root: &Path) -> std::io::Result<Self> {
        let path = &self.location.path;
        let mut literal = false;
        let resolved = search(
            path,
            self.location.directory.as_deref(),
            root,
            |candidate| {
                if let Some(suffix) = &self.literal_suffix {
                    let mut full = candidate.as_os_str().to_owned();
                    full.push(suffix);
                    match Path::new(&full).canonicalize() {
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidFilename
                            ) => {}
                        result => {
                            literal = true;
                            return result;
                        }
                    }
                }
                candidate.canonicalize()
            },
        )?;
        if literal {
            self.query = None;
            self.fragment = None;
        }
        self.literal_suffix = None;
        self.location.path = resolved;
        self.location.directory = None;
        Ok(self)
    }

    /// Construct a local URL only from the resolved path. The URL serializer
    /// escapes Unicode and spaces while retaining existing query/fragment escapes.
    pub fn browser_url(&self) -> Option<Url> {
        if !self.is_html() {
            return None;
        }
        let mut url = Url::from_file_path(&self.location.path).ok()?;
        url.set_query(self.query.as_deref());
        url.set_fragment(self.fragment.as_deref());
        Some(url)
    }
}

fn number_suffix(text: &str) -> Option<(&str, usize)> {
    let (path, number) = text.rsplit_once(':')?;
    let n: usize = number.parse().ok()?;
    Some((path, n.max(1)))
}

fn line_anchor(fragment: &str) -> Option<(usize, usize)> {
    let line = fragment.strip_prefix('L')?;
    let line = if let Some((first, last)) = line.split_once('-') {
        last.strip_prefix('L')
            .unwrap_or(last)
            .parse::<usize>()
            .ok()?;
        first
    } else {
        line
    };
    Some((line.parse::<usize>().ok()?.max(1), 1))
}

fn coordinates(text: &str) -> (&str, Option<(usize, usize)>) {
    if let Some((path, fragment)) = text.rsplit_once('#')
        && let Some(at) = line_anchor(fragment)
    {
        return (path, Some(at));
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
        let token = token.trim_end_matches(':');
        let mut query = None;
        let mut fragment = None;
        let mut literal_suffix = None;
        let (path, position) = if token.starts_with("file:") {
            let url = Url::parse(token).ok()?;
            let mut path = url.to_file_path().ok()?;
            let mut position = url.fragment().and_then(line_anchor);
            if position.is_none() && url.fragment().is_none() && url.query().is_none() {
                let (raw, at) = coordinates(token);
                if at.is_some() {
                    path = Url::parse(raw).ok()?.to_file_path().ok()?;
                    position = at;
                }
            }
            if position.is_none() {
                query = url.query().map(str::to_owned);
                fragment = url.fragment().map(str::to_owned);
            }
            (path, position)
        } else {
            let (base, suffix) = token
                .match_indices(['?', '#'])
                .find_map(|(i, _)| {
                    // Ignore delimiters far from an extension without rescanning
                    // the entire prefix for each character of a long OSC target.
                    if !token.as_bytes()[i.saturating_sub(9)..i].contains(&b'.') {
                        return None;
                    }
                    let path = Path::new(&token[..i]);
                    (html(path) || markdown(path)).then(|| token.split_at(i))
                })
                .unwrap_or((token, ""));
            let (raw, position) = if suffix.is_empty() {
                coordinates(token)
            } else {
                let (search, hash) = suffix
                    .split_once('#')
                    .map_or((suffix, None), |(q, h)| (q, Some(h)));
                let position = hash.and_then(line_anchor);
                if position.is_none() {
                    query = search.strip_prefix('?').map(str::to_owned);
                    fragment = hash.map(str::to_owned);
                    if !suffix.contains('/') {
                        literal_suffix = Some(suffix.to_owned());
                    }
                }
                (base, position)
            };
            (local_path(raw)?, position)
        };
        Some(Self::File(FileLink {
            location: FileLocation {
                path,
                directory: None,
                position,
            },
            literal_suffix,
            query,
            fragment,
        }))
    }
}

fn local_path(raw: &str) -> Option<PathBuf> {
    if let Some(relative) = raw.strip_prefix("~/") {
        return Some(PathBuf::from(std::env::var_os("HOME")?).join(relative));
    }
    if raw.is_empty()
        || raw.contains("://")
        || raw.starts_with('#')
        || (raw.contains(':') && Url::parse(raw).is_ok())
    {
        return None;
    }
    Some(raw.into())
}

/// Resolve a local link from its output directory, then from the project root.
pub fn resolve(path: &Path, directory: Option<&Path>, root: &Path) -> std::io::Result<PathBuf> {
    search(path, directory, root, Path::canonicalize)
}

fn search(
    path: &Path,
    directory: Option<&Path>,
    root: &Path,
    mut lookup: impl FnMut(&Path) -> std::io::Result<PathBuf>,
) -> std::io::Result<PathBuf> {
    if path.is_absolute() {
        return lookup(path);
    }
    if let Some(directory) = directory {
        match lookup(&directory.join(path)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            other => return other,
        }
    }
    let resolved = lookup(&root.join(path));
    if let Err(error) = &resolved
        && error.kind() == std::io::ErrorKind::NotFound
        && let Ok(suffix) = path.strip_prefix("a").or_else(|_| path.strip_prefix("b"))
    {
        return lookup(&root.join(suffix));
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(token: &str) -> FileLink {
        let Some(Link::File(link)) = Link::parse(token) else {
            panic!("{token}")
        };
        link
    }

    #[test]
    fn separate_preview_suffixes_from_explicit_positions() {
        for token in [
            "page.html#section",
            "page.html?x=1#section:12",
            "page.html?q=12:45",
        ] {
            let link = file(token);
            assert_eq!(link.location.path, Path::new("page.html"));
            assert!(link.is_html());
        }
        for token in [
            "README.md",
            "notes.MARKDOWN#intro",
            "file:///tmp/x.md?raw=1",
        ] {
            assert!(file(token).is_markdown());
        }
        for (token, pos) in [
            ("notes.md#L42", (42, 1)),
            ("notes.md:42:2", (42, 2)),
            ("page.html?raw#L42-L46", (42, 1)),
            ("file:///tmp/page.html:42:8", (42, 8)),
            ("file:///tmp/notes.md#L42", (42, 1)),
        ] {
            let link = file(token);
            assert_eq!(link.location.position, Some(pos));
            assert!(!link.is_markdown() && !link.is_html());
        }
    }

    #[test]
    fn directory_priority_and_literal_filename_precedence() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("out");
        std::fs::create_dir(&output).unwrap();
        let resolve = |token| {
            let mut link = file(token);
            link.location.directory = Some(output.clone());
            link.resolve(root.path()).unwrap()
        };
        let write = |path: PathBuf| {
            std::fs::write(&path, "fixture").unwrap();
            path.canonicalize().unwrap()
        };
        let fallback = write(root.path().join("test.html"));
        assert_eq!(resolve("test.html#intro").location.path, fallback);
        write(root.path().join("test.html#intro"));
        let local = write(output.join("test.html"));
        assert_eq!(resolve("test.html#intro").location.path, local);
        for name in [
            "test.html#intro",
            "test.html?raw",
            "a#b?c.html",
            "page%23.html",
        ] {
            let literal = write(output.join(name));
            let link = resolve(name);
            assert_eq!(link.location.path, literal);
            assert!(link.fragment.is_none() && link.query.is_none());
        }
        let encoded = write(output.join("a#b?.html"));
        let token = Url::from_file_path(&encoded).unwrap();
        let link = resolve(&format!("{token}?a=b#intro"));
        assert_eq!(link.location.path, encoded);
        assert!(
            link.browser_url()
                .unwrap()
                .as_str()
                .ends_with("a%23b%3F.html?a=b#intro")
        );
        assert!(file("missing.html#intro").resolve(root.path()).is_err());
    }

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
            assert_eq!(file.location.path, Path::new(path));
            assert_eq!(file.location.position, Some(at));
        }
        assert!(Link::parse("file://remote.invalid/path").is_none());
        assert!(Link::parse("custom://action").is_none());
        assert!(Link::parse("javascript:action.html#intro").is_none());
        assert!(Link::parse("file://remote.invalid/path.html?x=1#intro").is_none());
        assert!(matches!(
            Link::parse("https://example.com:123"),
            Some(Link::Web(_))
        ));
    }
}
