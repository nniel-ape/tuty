use super::WorkspaceView;
use anyhow::{Context as _, Result, anyhow, ensure};
use block2::RcBlock;
use gpui_kit::{Context, Window};
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSError, NSString, NSURL};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};
use tokio::sync::oneshot;
use tuty_extension::FileLocation;

pub(super) fn is_preview(location: &FileLocation) -> bool {
    location.position.is_none()
        && location
            .path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

pub(super) fn open(
    location: FileLocation,
    root: PathBuf,
    window: &mut Window,
    cx: &mut Context<WorkspaceView>,
) {
    let path = cx.background_executor().spawn(async move {
        let path =
            tuty_editor::resolve_link_path(&location.path, location.directory.as_deref(), &root)
                .with_context(|| location.path.display().to_string())?;
        ensure!(path.metadata()?.is_file(), "Expected a regular file");
        Ok(path)
    });
    cx.spawn_in(window, async move |view, cx| {
        let result = match path.await {
            Ok(path) => open_in_default_browser(&path).await,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            let _ = view.update_in(cx, |view, _, cx| {
                view.message = format!("Could not open HTML in the browser: {error:#}");
                cx.notify();
            });
        }
    })
    .detach();
}

async fn open_in_default_browser(path: &Path) -> Result<()> {
    let (sender, receiver) = oneshot::channel();
    {
        let workspace = NSWorkspace::sharedWorkspace();
        let https = NSURL::URLWithString(&NSString::from_str("https://example.com"))
            .context("Invalid browser lookup URL")?;
        // Query the HTTPS handler. The file's Launch Services association can be an editor.
        let browser = workspace
            .URLForApplicationToOpenURL(&https)
            .context("No default browser is available")?;
        let file = NSURL::from_file_path(path).context("Invalid HTML file path")?;
        let sender = Mutex::new(Some(sender));
        let completion = RcBlock::new(move |_: *mut NSRunningApplication, error: *mut NSError| {
            // SAFETY: AppKit provides either null or a live NSError for this callback.
            let result = unsafe { error.as_ref() }.map_or(Ok(()), |error| {
                Err(anyhow!("{}", error.localizedDescription()))
            });
            if let Some(sender) = sender.lock().unwrap().take() {
                let _ = sender.send(result);
            }
        });
        workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
            &NSArray::<NSURL>::from_slice(&[&file]),
            &browser,
            &NSWorkspaceOpenConfiguration::configuration(),
            Some(&completion),
        );
    }
    receiver.await.context("Browser launch did not complete")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuty_editor::Link;

    #[test]
    fn terminal_html_previews_keep_source_locations_in_the_editor() {
        for (link, preview) in [
            ("/tmp/report.html", true),
            ("./preview.HTM", true),
            ("file:///tmp/one%20two.html", true),
            ("index.html:42:3", false),
            ("file:///tmp/index.html#L42", false),
            ("src/main.rs", false),
        ] {
            let Some(Link::File(location)) = Link::parse(link) else {
                panic!("expected local link: {link}");
            };
            assert_eq!(is_preview(&location), preview, "{link}");
        }
    }
}
