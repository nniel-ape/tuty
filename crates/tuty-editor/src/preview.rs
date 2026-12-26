//! Local image and document previews. Only the displayed PDF page is rasterized.
#[cfg(target_os = "macos")]
mod pdf;
use super::{Buffer, Editor, Link, name};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        text::{TextView, TextViewState},
    },
    prelude::FluentBuilder,
    *,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) fn supported(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "ico" | "svg" | "pdf"
    )
}

pub(super) fn is_pdf(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("pdf"))
}

pub(super) struct Preview {
    focus: FocusHandle,
    path: PathBuf,
    raster: Option<Arc<RenderImage>>,
    page: usize,
    pages: usize,
    zoom: usize,
    task: Option<Task<()>>,
    error: Option<String>,
    scroll: ScrollHandle,
}

impl Focusable for Preview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Preview {
    pub(super) fn relocate(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.path = path;
        self.task = None;
        if is_pdf(&self.path) && self.raster.is_none() {
            self.load(self.page, cx);
        }
        cx.notify();
    }

    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut preview = Self {
            focus: cx.focus_handle(),
            path,
            raster: None,
            page: 1,
            pages: 1,
            zoom: 100,
            task: None,
            error: None,
            scroll: ScrollHandle::new(),
        };
        cx.on_release(|preview, cx| preview.release(cx)).detach();
        if is_pdf(&preview.path) {
            preview.load(1, cx);
        }
        preview
    }

    fn release(&mut self, cx: &mut App) {
        if let Some(image) = self.raster.take() {
            cx.drop_image(image, None);
        }
    }

    fn load(&mut self, number: usize, cx: &mut Context<Self>) {
        if !(1..=self.pages).contains(&number) || self.task.is_some() {
            return;
        }
        self.error = None;
        #[cfg(target_os = "macos")]
        {
            let path = self.path.clone();
            let render = cx
                .background_executor()
                .spawn(async move { pdf::render(&path, number) });
            self.task = Some(cx.spawn(async move |view, cx| {
                let result = render.await;
                let _ = view.update(cx, |v, cx| {
                    v.task = None;
                    match result {
                        Ok((image, count)) => {
                            v.release(cx);
                            v.raster = Some(Arc::new(image));
                            v.page = number;
                            v.pages = count;
                            v.scroll.set_offset(point(px(0.), px(0.)));
                        }
                        Err(e) => v.error = Some(format!("{e:#}")),
                    }
                    cx.notify();
                });
            }));
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.error = Some("PDF preview requires macOS".into());
        }
        cx.notify();
    }

    fn zoom(&mut self, percent: usize, cx: &mut Context<Self>) {
        self.zoom = percent.clamp(50, 400);
        cx.notify();
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let pdf = is_pdf(&self.path);
        let source = if pdf {
            self.raster.clone().map(ImageSource::from)
        } else {
            Some(ImageSource::from(self.path.clone()))
        };
        let label = if pdf {
            format!("Page {} of {}", self.page, self.pages)
        } else {
            name(&self.path)
        };
        let zoom = self.zoom as f32 / 100.;
        let tools = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap_1()
            .h(px(32.))
            .text_sm()
            .bg(theme.sidebar)
            .border_t_1()
            .border_color(theme.border)
            .when(pdf, |d| {
                d.child(
                    Button::new("pdf-previous")
                        .small()
                        .ghost()
                        .icon(IconName::ChevronLeft)
                        .accessibility_label("Previous page")
                        .disabled(self.page <= 1 || self.task.is_some())
                        .on_click(cx.listener(|v, _, _, cx| v.load(v.page - 1, cx))),
                )
                .child(
                    div()
                        .id("pdf-page")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(label.clone())
                        .child(label.clone()),
                )
                .child(
                    Button::new("pdf-next")
                        .small()
                        .ghost()
                        .icon(IconName::ChevronRight)
                        .accessibility_label("Next page")
                        .disabled(self.page >= self.pages || self.task.is_some())
                        .on_click(cx.listener(|v, _, _, cx| v.load(v.page + 1, cx))),
                )
            })
            .child(
                Button::new("zoom-out")
                    .small()
                    .ghost()
                    .icon(IconName::Minus)
                    .accessibility_label("Zoom out")
                    .disabled(self.zoom <= 50)
                    .on_click(cx.listener(|v, _, _, cx| v.zoom(v.zoom - 25, cx))),
            )
            .child(
                Button::new("zoom-fit")
                    .small()
                    .ghost()
                    .label(if self.zoom == 100 {
                        "Fit".to_string()
                    } else {
                        format!("{}%", self.zoom)
                    })
                    .tooltip("Fit to view")
                    .on_click(cx.listener(|v, _, _, cx| v.zoom(100, cx))),
            )
            .child(
                Button::new("zoom-in")
                    .small()
                    .ghost()
                    .icon(IconName::Plus)
                    .accessibility_label("Zoom in")
                    .disabled(self.zoom >= 400)
                    .on_click(cx.listener(|v, _, _, cx| v.zoom(v.zoom + 25, cx))),
            );
        div()
            .id("media-preview")
            .test_support()
            .role(Role::Group)
            .aria_label(label)
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "left" | "pageup" if v.page > 1 => v.load(v.page - 1, cx),
                    "right" | "pagedown" if v.page < v.pages => v.load(v.page + 1, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .children(self.error.as_ref().map(|message| {
                div()
                    .p_3()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(message.clone())
            }))
            .child(
                div().flex_1().min_h_0().overflow_hidden().child(
                    div()
                        .id("media-scroll")
                        .size_full()
                        .overflow_scroll()
                        .track_scroll(&self.scroll)
                        .child(
                            div()
                                .w(relative(zoom.max(1.)))
                                .h(relative(zoom.max(1.)))
                                .p_3()
                                .flex()
                                .items_center()
                                .justify_center()
                                .children(source.map(|source| {
                                    img(source)
                                        .object_fit(ObjectFit::Contain)
                                        .w(relative(zoom.min(1.)))
                                        .h(relative(zoom.min(1.)))
                                        .with_fallback(|| {
                                            div()
                                                .p_3()
                                                .child("Cannot decode image")
                                                .into_any_element()
                                        })
                                }))
                                .when(self.task.is_some() && self.raster.is_none(), |d| {
                                    d.child("Loading page…")
                                }),
                        ),
                ),
            )
            .child(tools)
    }
}

impl Editor {
    pub(super) fn toggle_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(buffer) = self.current_mut() {
            if buffer.markdown.is_some() {
                buffer.markdown = None;
            } else {
                let text = buffer.input.read(cx).value();
                buffer.markdown = Some(cx.new(|cx| {
                    TextViewState::markdown(&text, cx)
                        .scrollable(true)
                        .selectable(true)
                }));
            }
            self.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn markdown(
        &self,
        buffer: &Buffer,
        source: Entity<TextViewState>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let editor = cx.weak_entity();
        let base = buffer
            .source
            .path
            .parent()
            .unwrap_or(&self.root)
            .to_path_buf();
        let images = base.clone();
        let id = buffer.input.entity_id();
        let scroll = source.clone();
        div()
            .id(("markdown-preview", id))
            .test_support()
            .role(Role::Group)
            .aria_label("Markdown preview")
            .size_full()
            .overflow_hidden()
            .flex()
            .justify_center()
            .on_key_down(move |event, _, cx| {
                let key = &event.keystroke;
                if key.modifiers.alt || key.modifiers.control || key.modifiers.shift {
                    return;
                }
                let list = scroll.read(cx).list_state();
                let page = (list.viewport_bounds().size.height - px(36.)).max(px(36.));
                match (key.key.as_str(), key.modifiers.platform) {
                    ("home", _) | ("up", true) => list.scroll_to_reveal_item(0),
                    ("end", _) | ("down", true) => list.scroll_to_end(),
                    ("up", false) => list.scroll_by(-px(36.)),
                    ("down", false) => list.scroll_by(px(36.)),
                    ("pageup", false) => list.scroll_by(-page),
                    ("pagedown" | "space", false) => list.scroll_by(page),
                    _ => return,
                }
                scroll.update(cx, |_, cx| cx.notify());
                cx.stop_propagation();
            })
            .child(
                div().size_full().max_w(px(840.)).px_4().py_2().child(
                    // The view virtualizes the Markdown blocks within this fixed viewport.
                    TextView::new(&source)
                        .selectable(true)
                        .scrollable(true)
                        .size_full()
                        .image_source(move |uri| {
                            let path = uri.to_string();
                            if path.contains("://") {
                                ImageSource::from(uri.clone())
                            } else {
                                ImageSource::from(images.join(path))
                            }
                        })
                        .on_link_click(move |url, _, window, cx| match Link::parse(url) {
                            Some(Link::Web(url)) => cx.open_url(&url),
                            Some(Link::File(link)) => {
                                let mut location = link.location;
                                location.directory = Some(base.clone());
                                let _ = editor.update(cx, |v, cx| v.open(location, window, cx));
                            }
                            None => {}
                        }),
                ),
            )
            .into_any_element()
    }
}
