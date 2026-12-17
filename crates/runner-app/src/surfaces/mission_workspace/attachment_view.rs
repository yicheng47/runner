use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{img, svg, AnyElement, ClipboardItem, FocusHandle, Image, KeyDownEvent, ObjectFit};
use runner_app::ui::{Button, ButtonSize, IconButton};
use runner_core::attachments::{items, Attachment, AttachmentSource};

use super::attachments::{file_chip, thumbnail};
use super::*;
use crate::i18n::{t, text, tf, tn};
use crate::surfaces::files::{
    self,
    image::{format_dimensions_and_size, DecodedImage, ImageCanvas},
};

#[derive(Default)]
pub(super) struct FeedAttachments {
    expanded: HashSet<String>,
    previews: RefCell<HashMap<PathBuf, Preview>>,
    decode: Arc<futures::lock::Mutex<()>>,
    viewer: Option<Viewer>,
}

#[derive(Clone)]
enum Preview {
    Loading,
    Missing,
    Ready(Arc<Image>),
}

struct Viewer {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    root: PathBuf,
    header: String,
    images: Arc<Vec<Attachment>>,
    index: usize,
    canvas: Option<Entity<ImageCanvas>>,
    missing: bool,
}

fn image_pixels(path: PathBuf) -> Option<image::DynamicImage> {
    Some(AttachmentSource::new(path, true).inspect().ok()??.pixels)
}

fn reveal(path: PathBuf, cx: &mut App) {
    if !path.is_file() {
        return;
    }
    #[cfg(windows)]
    files::reveal_in_explorer(&path, cx);
    #[cfg(not(windows))]
    cx.background_spawn(async move {
        let _ = files::reveal(path);
    })
    .detach();
}

fn bounds(width: u32, height: u32) -> (f32, f32) {
    let scale = (240.0 / width as f32).min(120.0 / height as f32);
    (
        (width as f32 * scale).max(1.),
        (height as f32 * scale).max(1.),
    )
}

impl MissionWorkspace {
    fn attachment_preview(&self, path: &Path, cx: &mut Context<Self>) -> Preview {
        let mut previews = self.feed_attachments.previews.borrow_mut();
        if let Some(preview) = previews.get(path) {
            return preview.clone();
        }
        let path = path.to_path_buf();
        previews.insert(path.clone(), Preview::Loading);
        let generation = self.generation;
        let decode = self.feed_attachments.decode.clone();
        let task = cx.background_spawn(async move {
            let _guard = decode.lock().await;
            let preview = image_pixels(path.clone())
                .and_then(|image| thumbnail(&image))
                .map_or(Preview::Missing, Preview::Ready);
            (path, preview)
        });
        cx.spawn(async move |weak, cx| {
            let (path, preview) = task.await;
            let _ = weak.update(cx, |this, cx| {
                if this.generation == generation {
                    this.feed_attachments
                        .previews
                        .borrow_mut()
                        .insert(path, preview);
                    cx.notify();
                }
            });
        })
        .detach();
        Preview::Loading
    }

    pub(super) fn render_feed_attachments(
        &self,
        event: &Event,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if event.kind != EventKind::Message {
            return None;
        }
        if self.client.is_remote() {
            let count = event.payload["attachment_count"].as_u64()?;
            return (count > 0).then(|| {
                let icon = svg()
                    .path("paperclip.svg")
                    .size(px(14.))
                    .text_color(theme::muted());
                #[cfg(test)]
                let icon = crate::theme_snapshot::record_text("MISSION_HOST_PAPERCLIP", icon);
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(theme::muted())
                    .text_size(theme::text_meta())
                    .child(icon)
                    .child(tn("mission.host_attachments", count as usize))
                    .into_any_element()
            });
        }
        let all: Vec<_> = items(&event.payload).collect();
        if all.is_empty() {
            return None;
        }
        let mission = self.mission.as_ref()?;
        let root = runner_core::event_log::mission_dir(
            &self.app_store.read(cx).app_data_dir,
            mission.crew_id.as_deref(),
            &mission.id,
        );
        let images = Arc::new(
            all.iter()
                .filter(|a| matches!(a, Attachment::Image { .. }))
                .cloned()
                .collect::<Vec<_>>(),
        );
        let collapsed = all.len() > 4 && !self.feed_attachments.expanded.contains(&event.id);
        let mut strip = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap(px(8.))
            .max_w_full();
        let mut image_index = 0;
        for (index, item) in all
            .iter()
            .enumerate()
            .take(if collapsed { 3 } else { all.len() })
        {
            let path = item.path(&root).filter(|p| p.is_file());
            let name = item.name().to_string();
            let tile = div()
                .id(SharedString::from(format!(
                    "mission-item-{}-{index}",
                    event.id
                )))
                .max_w_full()
                .flex_none()
                .rounded_md()
                .overflow_hidden()
                .bg(theme::raised());
            let tile = match item {
                Attachment::File { .. } => {
                    let label = if path.is_some() {
                        text("mission.local_file")
                    } else {
                        text("mission.file_missing")
                    };
                    let info = item
                        .path(&root)
                        .map_or_else(|| name.clone(), |p| format!("{name}\n{}", p.display()));
                    tile.child(file_chip(&name, label, path.is_none()))
                        .tooltip(move |_, cx| {
                            runner_app::ui::tooltip::tooltip_view(info.clone(), cx)
                        })
                        .when_some(path, |tile, path| {
                            tile.cursor_pointer()
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    reveal(path.clone(), cx);
                                    cx.notify();
                                }))
                        })
                }
                Attachment::Image { width, height, .. } => {
                    let current = image_index;
                    image_index += 1;
                    let preview = path
                        .as_ref()
                        .map_or(Preview::Missing, |p| self.attachment_preview(p, cx));
                    let (w, h) = bounds(*width, *height);
                    match preview {
                        Preview::Missing => tile
                            .child(file_chip(&name, text("mission.image_missing"), true))
                            .tooltip(move |_, cx| {
                                runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                            }),
                        Preview::Loading => tile.w(px(w)).h(px(h)),
                        Preview::Ready(image) => {
                            let images = images.clone();
                            let root = root.clone();
                            let author = match event.from.as_str() {
                                "human" => text("word.you").to_owned(),
                                "runner" => text("word.system").to_owned(),
                                handle => format!("@{handle}"),
                            };
                            let header = format!("{author} · {}", format_event_time(event));
                            tile.w(px(w))
                                .h(px(h))
                                .cursor_pointer()
                                .tooltip(move |_, cx| {
                                    runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                                })
                                .child(img(image).size_full().object_fit(ObjectFit::Contain))
                                .debug_selector(move || format!("MISSION_ATTACHMENT_IMAGE {index}"))
                                // Keep the Feed's mouse-down focus handler from replacing the return target.
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let focus = cx.focus_handle();
                                    let previous = window.focused(cx);
                                    this.feed_attachments.viewer = Some(Viewer {
                                        focus,
                                        previous,
                                        header: header.clone(),
                                        root: root.clone(),
                                        images: images.clone(),
                                        index: current,
                                        canvas: None,
                                        missing: false,
                                    });
                                    this.view_image(current, window, cx);
                                }))
                        }
                    }
                }
            };
            strip = strip.child(tile);
        }
        if collapsed {
            let id = event.id.clone();
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("mission-expand-{id}")))
                    .debug_selector(|| "MISSION_ATTACHMENT_MORE".into())
                    .cursor_pointer()
                    .w(px(84.))
                    .h(px(64.))
                    .rounded_md()
                    .bg(theme::raised())
                    .text_color(theme::accent())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(format!("+{}", all.len() - 3))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.feed_attachments.expanded.insert(id.clone());
                        this.remeasure_feed_doc(&id);
                        cx.notify();
                    })),
            );
        }
        Some(strip.into_any_element())
    }

    fn view_image(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(viewer) = self.feed_attachments.viewer.as_mut() else {
            return;
        };
        viewer.focus.focus(window, cx);
        viewer.index = index;
        viewer.canvas = None;
        viewer.missing = false;
        cx.notify();
        let images = viewer.images.clone();
        let root = viewer.root.clone();
        let decode = self.feed_attachments.decode.clone();
        let task = cx.background_spawn(async move {
            let _guard = decode.lock().await;
            let item = &images[index];
            let Attachment::Image { bytes, .. } = item else {
                return None;
            };
            let pixels = image_pixels(item.path(&root)?)?;
            Some(DecodedImage::from_pixels(pixels.into_rgba8(), *bytes))
        });
        let current = viewer.images.clone();
        cx.spawn(async move |weak, cx| {
            let decoded = task.await;
            let _ = weak.update(cx, |this, cx| {
                let Some(viewer) = this.feed_attachments.viewer.as_mut() else {
                    return;
                };
                if viewer.index == index && Arc::ptr_eq(&viewer.images, &current) {
                    viewer.missing = decoded.is_none();
                    viewer.canvas =
                        decoded.map(|image| cx.new(|cx| ImageCanvas::new_single(image, cx)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(viewer) = self.feed_attachments.viewer.take() {
            viewer
                .previous
                .as_ref()
                .unwrap_or(&self.root_focus)
                .focus(window, cx);
            cx.notify();
        }
    }

    fn viewer_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(viewer) = &self.feed_attachments.viewer else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" => self.close_viewer(window, cx),
            "left" if viewer.index > 0 => self.view_image(viewer.index - 1, window, cx),
            "right" if viewer.index + 1 < viewer.images.len() => {
                self.view_image(viewer.index + 1, window, cx)
            }
            "left" | "right" => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn render_attachment_viewer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let viewer = self.feed_attachments.viewer.as_ref()?;
        let item = &viewer.images[viewer.index];
        let Attachment::Image {
            name,
            width,
            height,
            bytes,
            ..
        } = item
        else {
            return None;
        };
        let path = item.path(&viewer.root).filter(|p| p.is_file());
        let available = path.is_some() && viewer.canvas.is_some();
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme::border())
            .text_size(theme::text_meta())
            .text_color(theme::muted())
            .child(div().flex_1().min_w(px(0.)).truncate().child(format!(
                "{} · {} · {}",
                viewer.header,
                name,
                format_dimensions_and_size(*width, *height, *bytes)
            )))
            .child(tf(
                "mission.image_position",
                &[
                    ("index", (viewer.index + 1).to_string()),
                    ("total", viewer.images.len().to_string()),
                ],
            ));
        if let Some(canvas) = viewer.canvas.clone() {
            let fit = canvas.clone();
            actions = actions
                .child(
                    Button::new("mission-image-fit", t("mission.image_fit"))
                        .size(ButtonSize::Sm)
                        .on_press(move |_, cx| fit.update(cx, |image, cx| image.reset_fit(cx))),
                )
                .child(
                    Button::new("mission-image-actual", "100%")
                        .size(ButtonSize::Sm)
                        .on_press(move |_, cx| {
                            canvas.update(cx, |image, cx| image.actual_size(cx))
                        }),
                );
        }
        let copy = path.clone();
        actions = actions
            .child(
                Button::new("mission-image-copy", t("mission.copy_image"))
                    .size(ButtonSize::Sm)
                    .disabled(!available)
                    .on_press(move |_, cx| {
                        let Some(path) = copy.clone() else { return };
                        let task = cx.background_spawn(async move {
                            let mut bytes = Cursor::new(Vec::new());
                            image_pixels(path)?
                                .write_to(&mut bytes, image::ImageFormat::Png)
                                .ok()?;
                            Some(Image::from_bytes(
                                gpui::ImageFormat::Png,
                                bytes.into_inner(),
                            ))
                        });
                        cx.spawn(async move |cx| {
                            if let Some(image) = task.await {
                                cx.update(|cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_image(&image))
                                });
                            }
                        })
                        .detach();
                    }),
            )
            .child(
                Button::new("mission-image-reveal", files::reveal_label())
                    .size(ButtonSize::Sm)
                    .disabled(!available)
                    .on_press(move |_, cx| {
                        if let Some(path) = &path {
                            reveal(path.clone(), cx);
                        }
                    }),
            )
            .child(
                IconButton::new("mission-image-close", "close.svg")
                    .aria_label(t("ui.close"))
                    .tooltip(t("ui.close"))
                    .on_press({
                        let root = cx.entity();
                        move |window, cx| root.update(cx, |this, cx| this.close_viewer(window, cx))
                    }),
            );
        let strip =
            div()
                .id("mission-image-filmstrip")
                .flex()
                .justify_center()
                .gap_2()
                .py_2()
                .overflow_x_scroll()
                .children(viewer.images.iter().enumerate().map(|(index, image)| {
                    let preview = image
                        .path(&viewer.root)
                        .filter(|p| p.is_file())
                        .map(|path| self.attachment_preview(&path, cx));
                    div()
                        .id(("mission-image-frame", index))
                        .debug_selector(move || format!("MISSION_IMAGE_FRAME {index}"))
                        .flex_none()
                        .w(px(78.))
                        .h(px(52.))
                        .rounded_md()
                        .border_2()
                        .border_color(if index == viewer.index {
                            theme::accent()
                        } else {
                            theme::border()
                        })
                        .overflow_hidden()
                        .child(match preview {
                            Some(Preview::Ready(image)) => img(image)
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                                .into_any_element(),
                            _ => div()
                                .text_size(theme::text_caption())
                                .child(image.name().to_owned())
                                .into_any_element(),
                        })
                        .when(index != viewer.index, |frame| {
                            frame.cursor_pointer().on_click(cx.listener(
                                move |this, _, window, cx| this.view_image(index, window, cx),
                            ))
                        })
                }));
        Some(
            div()
                .id("mission-attachment-viewer")
                .debug_selector({
                    let index = viewer.index;
                    move || format!("MISSION_ATTACHMENT_VIEWER {index}")
                })
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme::panel())
                .track_focus(&viewer.focus)
                .on_key_down(cx.listener(Self::viewer_key))
                .flex()
                .flex_col()
                .child(actions)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h(px(0.))
                        .items_center()
                        .justify_center()
                        .children(viewer.canvas.clone())
                        .children(viewer.canvas.is_none().then(|| {
                            text(if viewer.missing {
                                "mission.image_missing"
                            } else {
                                "ui.loading"
                            })
                        })),
                )
                .child(strip)
                .into_any_element(),
        )
    }
}
