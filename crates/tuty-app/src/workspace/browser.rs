use super::{WorkspaceView, scenes::Source};
use anyhow::{Context as _, Result, anyhow, ensure};
use block2::RcBlock;
use gpui_kit::{Context, Window};
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSError, NSString, NSURL};
use std::{path::PathBuf, sync::Mutex};
use tokio::sync::oneshot;
use tuty_editor::FileLink;
use tuty_extension::Intent;
use tuty_protocol::WorkspaceId;

pub(super) fn open(
    host: &mut WorkspaceView,
    link: FileLink,
    workspace: WorkspaceId,
    root: PathBuf,
    source: Source,
    window: &mut Window,
    cx: &mut Context<WorkspaceView>,
) {
    let markdown = link.is_markdown();
    if markdown && host.navigation.is_some() {
        return;
    }
    let origin = host.origin();
    let navigation = host.next_navigation;
    let scene_selected_at = host.scene_selected_at;
    let target = cx.background_executor().spawn(async move {
        let name = link.location.path.clone();
        let link = link
            .resolve(&root)
            .with_context(|| name.display().to_string())?;
        ensure!(
            link.location.path.metadata()?.is_file(),
            "Expected a regular file"
        );
        Ok(link)
    });
    let task = cx.spawn_in(window, async move |view, cx| {
        let target = target.await;
        // A Layout click can come from a different project than keyboard focus.
        // Revalidate the pane and presentation after resolving the file.
        if markdown
            && !view
                .update_in(cx, |view, _, _| {
                    view.next_navigation == navigation
                        && view.origin() == origin
                        && (origin.scene.is_none()
                            || (view.scene_selected_at == scene_selected_at
                                && view
                                    .layout
                                    .as_ref()
                                    .and_then(|layout| source.resolve(layout))
                                    .is_some_and(|(item, _)| item.id == workspace)))
                })
                .unwrap_or(false)
        {
            return;
        }

        let result = match target {
            // Hidden driver tests inspect the exact Foundation URL without
            // launching an external application or logging terminal contents.
            #[cfg(all(debug_assertions, feature = "ui-driver"))]
            Ok(link) if link.is_html() && crate::background_test() => file_url(&link).map(|url| {
                let _ = view.update_in(cx, |view, _, cx| {
                    view.message = url
                        .absoluteString()
                        .map_or_else(String::new, |s| s.to_string());
                    cx.notify();
                });
            }),
            Ok(link) if link.is_html() => open_in_default_browser(&link).await,
            Ok(link) => {
                let intent = if link.is_markdown() {
                    Intent::PreviewMarkdown(link.location.path)
                } else {
                    Intent::Open(link.location)
                };
                let _ = view.update_in(cx, |view, window, cx| {
                    if markdown || view.active().is_some_and(|active| active.id == workspace) {
                        view.open_extension::<tuty_editor::Editor>(
                            workspace,
                            Some(intent),
                            window,
                            cx,
                        );
                    }
                });
                return;
            }
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            let _ = view.update_in(cx, |view, _, cx| {
                view.message = format!("Could not open terminal link: {error:#}");
                cx.notify();
            });
        }
    });
    if markdown {
        host.terminal_preview = Some(task);
    } else {
        task.detach();
    }
}

fn file_url(link: &FileLink) -> Result<objc2::rc::Retained<NSURL>> {
    let url = link.browser_url().context("Invalid HTML file path")?;
    NSURL::URLWithString(&NSString::from_str(url.as_str())).context("Invalid local URL")
}

async fn open_in_default_browser(link: &FileLink) -> Result<()> {
    let (sender, receiver) = oneshot::channel();
    {
        let workspace = NSWorkspace::sharedWorkspace();
        let https = NSURL::URLWithString(&NSString::from_str("https://example.com"))
            .context("Invalid browser lookup URL")?;
        // Query the HTTPS handler. The file's Launch Services association can be an editor.
        let browser = workspace
            .URLForApplicationToOpenURL(&https)
            .context("No default browser is available")?;
        let file = file_url(link)?;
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
    fn capture_native_browser_url_without_launching_an_application() {
        for (raw, expected) in [
            ("/tmp/a b.HTML#я 2", "file:///tmp/a%20b.HTML#%D1%8F%202"),
            ("/tmp/a#b.htm?q=я 2", "file:///tmp/a%23b.htm?q=%D1%8F%202"),
            (
                "file:///tmp/a%23b.html?q=a%20b&x=1#intro%202",
                "file:///tmp/a%23b.html?q=a%20b&x=1#intro%202",
            ),
        ] {
            let Some(Link::File(link)) = Link::parse(raw) else {
                panic!("{raw}")
            };
            let url = file_url(&link).unwrap();
            assert!(url.isFileURL());
            assert_eq!(url.absoluteString().unwrap().to_string(), expected);
        }
    }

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
            assert_eq!(location.is_html(), preview, "{link}");
        }
    }
}
