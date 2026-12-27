use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    img, svg, AnyElement, ClipboardEntry, ClipboardItem, ExternalPaths, Image, ObjectFit,
    PathPromptOptions,
};
use runner_app::ui::{IconButton, IconButtonSize};
use runner_core::attachments::{
    self, AttachmentSource, RemoteUploadError, MAX_ATTACHMENTS, MAX_IMAGE_BYTES,
    MAX_UPLOAD_BATCH_BYTES, MAX_UPLOAD_FILES, MAX_UPLOAD_FILE_BYTES,
};

use super::*;
use crate::i18n::{t, text, tf};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Incoming {
    File(PathBuf),
    Pixels(Arc<Image>),
}

pub(crate) struct StagedRemoteBatch {
    pub(crate) sources: Vec<AttachmentSource>,
    pub(crate) _temporaries: Vec<tempfile::TempPath>,
}

pub(crate) fn stage_remote_upload_batch(
    incoming: Vec<Incoming>,
) -> Result<StagedRemoteBatch, RemoteUploadError> {
    if incoming.is_empty() {
        return Err(RemoteUploadError::Failed {
            detail: "No files to upload.".into(),
        });
    }
    if incoming.len() > MAX_UPLOAD_FILES {
        return Err(RemoteUploadError::TooManyFiles {
            max: MAX_UPLOAD_FILES,
        });
    }
    let mut sources = Vec::with_capacity(incoming.len());
    let mut temporaries = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut image_index: usize = 0;
    for item in incoming {
        match item {
            Incoming::File(path) => {
                let source = AttachmentSource::new(path, false);
                let validated = attachments::inspect_upload_source(&source)?;
                total_bytes = total_bytes.saturating_add(validated.size);
                if total_bytes > MAX_UPLOAD_BATCH_BYTES {
                    return Err(RemoteUploadError::BatchTooLarge {
                        max_bytes: MAX_UPLOAD_BATCH_BYTES,
                    });
                }
                sources.push(AttachmentSource {
                    path: source.path,
                    name: validated.name,
                    require_image: validated.is_image,
                });
            }
            Incoming::Pixels(image) => {
                image_index += 1;
                let name = format!("Screenshot-{image_index}.png");
                let format = image::guess_format(&image.bytes)
                    .map_err(|_| RemoteUploadError::InvalidImage { name: name.clone() })?;
                let pixels =
                    attachments::decode(&image.bytes, format).map_err(|err| match err {
                        attachments::AttachmentError::Dimensions => {
                            RemoteUploadError::ImageDimensions { name: name.clone() }
                        }
                        attachments::AttachmentError::Size => RemoteUploadError::FileTooLarge {
                            name: name.clone(),
                            max_bytes: MAX_UPLOAD_FILE_BYTES,
                        },
                        _ => RemoteUploadError::InvalidImage { name: name.clone() },
                    })?;
                let mut file = tempfile::Builder::new()
                    .prefix("runner-remote-")
                    .suffix(".png")
                    .tempfile()
                    .map_err(|_| RemoteUploadError::UnreadableFile { name: name.clone() })?;
                pixels
                    .write_to(&mut file, image::ImageFormat::Png)
                    .map_err(|_| RemoteUploadError::UnreadableFile { name: name.clone() })?;
                let size = file
                    .as_file()
                    .metadata()
                    .map_err(|_| RemoteUploadError::UnreadableFile { name: name.clone() })?
                    .len();
                if size > MAX_UPLOAD_FILE_BYTES {
                    return Err(RemoteUploadError::FileTooLarge {
                        name,
                        max_bytes: MAX_UPLOAD_FILE_BYTES,
                    });
                }
                total_bytes = total_bytes.saturating_add(size);
                if total_bytes > MAX_UPLOAD_BATCH_BYTES {
                    return Err(RemoteUploadError::BatchTooLarge {
                        max_bytes: MAX_UPLOAD_BATCH_BYTES,
                    });
                }
                let temp_path = file.into_temp_path();
                sources.push(AttachmentSource {
                    path: temp_path.to_path_buf(),
                    name,
                    require_image: true,
                });
                temporaries.push(temp_path);
            }
        }
    }
    Ok(StagedRemoteBatch {
        sources,
        _temporaries: temporaries,
    })
}

#[derive(Clone, Debug)]
pub(super) struct DraftItem {
    pub source: AttachmentSource,
    preview: Option<Arc<Image>>,
    _temporary: Option<Arc<tempfile::TempPath>>,
}

impl PartialEq for DraftItem {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

impl Eq for DraftItem {}

pub(crate) fn clipboard_items(
    clipboard: Option<&ClipboardItem>,
    fallback_files: impl FnOnce() -> Vec<String>,
) -> Vec<Incoming> {
    let entries = clipboard.map(ClipboardItem::entries).unwrap_or_default();
    let mut files: Vec<_> = entries
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
            _ => None,
        })
        .flatten()
        .cloned()
        .map(Incoming::File)
        .collect();
    if files.is_empty() {
        files.extend(
            fallback_files()
                .into_iter()
                .map(|path| Incoming::File(path.into())),
        );
    }
    if !files.is_empty() {
        return files;
    }
    entries
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(Incoming::Pixels(Arc::new(image.clone()))),
            _ => None,
        })
        .collect()
}

pub(super) fn thumbnail(pixels: &image::DynamicImage) -> Option<Arc<Image>> {
    let mut bytes = Cursor::new(Vec::new());
    pixels
        .thumbnail(480, 240)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .ok()?;
    Some(Arc::new(Image::from_bytes(
        gpui::ImageFormat::Png,
        bytes.into_inner(),
    )))
}

fn rejection(error: attachments::AttachmentError) -> &'static str {
    use attachments::AttachmentError::*;
    match error {
        NotFile => "mission.attach_regular",
        Invalid => "mission.attach_invalid",
        Size => "mission.attach_size",
        Dimensions => "mission.attach_dimensions",
        Relative | Io(_) => "mission.attach_unreadable",
    }
}

fn stage(item: Incoming, name: String) -> Result<DraftItem, &'static str> {
    let unreadable = "mission.attach_unreadable";
    let invalid = "mission.attach_invalid";
    match item {
        Incoming::File(path) => {
            let mut source = AttachmentSource::new(path, false);
            let image = source.inspect().map_err(rejection)?;
            source.require_image = image.is_some();
            let preview = image
                .map(|image| thumbnail(&image.pixels).ok_or(invalid))
                .transpose()?;
            Ok(DraftItem {
                source,
                preview,
                _temporary: None,
            })
        }
        Incoming::Pixels(image) => {
            let format = image::guess_format(&image.bytes).map_err(|_| invalid)?;
            let pixels = attachments::decode(&image.bytes, format).map_err(rejection)?;
            let mut file = tempfile::Builder::new()
                .prefix("runner-")
                .suffix(".png")
                .tempfile()
                .map_err(|_| unreadable)?;
            pixels
                .write_to(&mut file, image::ImageFormat::Png)
                .map_err(|_| unreadable)?;
            if file.as_file().metadata().map_err(|_| unreadable)?.len() > MAX_IMAGE_BYTES {
                return Err("mission.attach_size");
            }
            let source = AttachmentSource {
                path: file.path().to_owned(),
                name,
                require_image: true,
            };
            Ok(DraftItem {
                source,
                preview: Some(thumbnail(&pixels).ok_or(invalid)?),
                _temporary: Some(Arc::new(file.into_temp_path())),
            })
        }
    }
}

fn prepare(incoming: Vec<Incoming>, count: usize) -> (Vec<DraftItem>, Vec<String>) {
    let mut ready = vec![];
    let mut errors = vec![];
    for item in incoming {
        let name = match &item {
            Incoming::File(path) => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            Incoming::Pixels(_) => format!("Screenshot-{}.png", count + ready.len() + 1),
        };
        let result = if count + ready.len() >= MAX_ATTACHMENTS {
            Err("mission.attach_limit")
        } else {
            stage(item, name.clone())
        };
        match result {
            Ok(item) => ready.push(item),
            Err(key) => errors.push(tf(
                "mission.attach_error",
                &[("name", name), ("reason", text(key).into())],
            )),
        }
    }
    (ready, errors)
}

fn file_name_parts(name: &str) -> (&str, &str) {
    let split = name.char_indices().rev().nth(8).map_or(0, |(i, _)| i);
    name.split_at(split)
}

pub(super) fn file_chip(name: &str, label: &'static str, missing: bool) -> gpui::Div {
    let (start, end) = file_name_parts(name);
    div()
        .w(px(204.))
        .max_w_full()
        .h(px(64.))
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(px(10.))
        .pr(px(8.))
        .rounded(px(7.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .child(
            div()
                .flex_none()
                .w(px(32.))
                .h(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(theme::panel())
                .child(
                    svg()
                        .path(if missing {
                            "link-2-off.svg"
                        } else {
                            "file-text.svg"
                        })
                        .size(px(18.))
                        .text_color(theme::muted()),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .debug_selector(|| "MISSION_FILE_NAME".into())
                        .flex()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_size(theme::text_ui())
                        .text_color(theme::text())
                        .child(div().min_w(px(0.)).truncate().child(start.to_owned()))
                        .child(
                            div()
                                .flex_none()
                                .debug_selector(|| "MISSION_FILE_SUFFIX".into())
                                .child(end.to_owned()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(theme::text_meta())
                        .text_color(theme::muted())
                        .when(!missing, |line| {
                            let link = svg()
                                .path("link-2.svg")
                                .size(px(12.))
                                .text_color(theme::faint());
                            #[cfg(test)]
                            let link =
                                crate::theme_snapshot::record_text("MISSION_FILE_LINK", link);
                            line.child(link)
                        })
                        .child(label),
                ),
        )
}

impl MissionWorkspace {
    pub(super) fn switch_draft(&mut self, next: Option<&str>) {
        let previous = std::mem::take(&mut self.composer);
        if let Some(id) = &self.mission_id {
            if previous != ComposerState::default() {
                self.drafts.insert(id.clone(), previous);
            }
        }
        self.composer = next
            .and_then(|id| self.drafts.remove(id))
            .unwrap_or_default();
    }

    pub(super) fn restore_draft_input(&self, cx: &mut Context<Self>) {
        let caret = self.composer.caret;
        self.composer_input.update(cx, |input, cx| {
            input.reset(self.composer.draft.clone(), cx);
            input.set_caret(caret, cx);
            input.set_disabled(self.composer.posting, cx);
        });
    }

    pub(super) fn paste_attachments(
        &mut self,
        _: &Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clipboard = cx.read_from_clipboard();
        let items = clipboard_items(clipboard.as_ref(), || {
            if cfg!(test) || !cfg!(any(windows, target_os = "macos")) {
                return Vec::new();
            }
            self.core(cx)
                .session_clipboard_file_paths()
                .unwrap_or_default()
        });
        if !items.is_empty() {
            cx.stop_propagation();
            self.queue_attachments(items, window, cx);
        }
    }

    pub(super) fn drop_attachments(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.queue_attachments(
            paths.paths().iter().cloned().map(Incoming::File).collect(),
            window,
            cx,
        );
    }

    fn queue_attachments(
        &mut self,
        items: Vec<Incoming>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.mission_id.clone() else {
            return;
        };
        if self.composer.posting
            || self.secondary_state(cx).secondary
            || self.mission_composer_roster().is_empty()
            || !self.remote_supports(&["post"])
            || self.archived()
            || !self
                .mission_view()
                .is_some_and(|m| m.status == MissionStatus::Running)
        {
            return;
        }
        self.composer_input
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        if self.client.is_remote() {
            self.composer.errors = vec![text("mission.attach_local").into()];
            cx.notify();
            return;
        }
        if self.composer.preparing {
            self.composer.pending.extend(items);
            return;
        }
        self.composer.errors.clear();
        self.composer.preparing = true;
        cx.notify();
        let mut count = self.composer.items.len();
        let mut batch = items;
        cx.spawn(async move |weak, cx| loop {
            let (ready, errors) = cx
                .background_spawn(async move { prepare(batch, count) })
                .await;
            let Ok(Some((next, total))) = weak.update(cx, |this, cx| {
                let draft = if this.mission_id.as_ref() == Some(&id) {
                    &mut this.composer
                } else {
                    this.drafts.get_mut(&id)?
                };
                draft.items.extend(ready);
                draft.errors.extend(errors);
                draft.preparing = !draft.pending.is_empty();
                let more = draft
                    .preparing
                    .then(|| (std::mem::take(&mut draft.pending), draft.items.len()));
                cx.notify();
                more
            }) else {
                break;
            };
            batch = next;
            count = total;
        })
        .detach();
    }

    pub(super) fn attach_files_button(&self, disabled: bool, cx: &Context<Self>) -> IconButton {
        let root = cx.entity();
        IconButton::new("mission-attach-files", "paperclip.svg")
            .disabled(disabled)
            .aria_label(t("mission.attach_files"))
            .tooltip(t("mission.attach_files"))
            .on_press(move |window, cx| {
                root.update(cx, |this, cx| {
                    let generation = this.generation;
                    let selected = cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: true,
                        prompt: Some(t("mission.attach_files")),
                    });
                    cx.spawn_in(window, async move |weak, cx| {
                        let result = selected.await;
                        let _ = weak.update_in(cx, |this, window, cx| {
                            if this.generation != generation {
                                return;
                            }
                            this.composer_input
                                .read(cx)
                                .focus_handle()
                                .focus(window, cx);
                            if let Ok(Ok(Some(paths))) = result {
                                this.queue_attachments(
                                    paths.into_iter().map(Incoming::File).collect(),
                                    window,
                                    cx,
                                );
                            }
                        });
                    })
                    .detach();
                })
            })
    }

    pub(super) fn attachment_notice(&self) -> Option<AnyElement> {
        (!self.composer.errors.is_empty() || self.composer.preparing).then(|| {
            div()
                .id("mission-attachment-notice")
                .max_h(px(66.))
                .overflow_y_scroll()
                .pb_2()
                .text_size(theme::text_meta())
                .text_color(theme::warning())
                .children(self.composer.errors.iter().map(|e| div().child(e.clone())))
                .children(
                    self.composer
                        .preparing
                        .then(|| t("mission.attach_preparing")),
                )
                .into_any_element()
        })
    }

    pub(super) fn on_attachment_tab(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        let count = self.composer.items.len();
        if event.keystroke.key != "tab"
            || modifiers.control
            || modifiers.platform
            || modifiers.alt
            || modifiers.function
            || count == 0
            || self.composer.preparing
            || self.composer.posting
            || self.composer_input.read(cx).is_composing()
        {
            return;
        }
        let buttons = &self.remove_attachment_focus[..count];
        let current = buttons
            .iter()
            .position(|button| button.is_focused(window))
            .unwrap_or(count);
        let step = if modifiers.shift { count } else { 1 };
        let next = (current + step) % (count + 1);
        if let Some(button) = buttons.get(next) {
            self.attachment_tray_scroll.scroll_to_item(next);
            button.focus(window, cx);
        } else {
            self.composer_input
                .read(cx)
                .focus_handle()
                .focus(window, cx);
        }
        cx.stop_propagation();
    }

    pub(super) fn render_draft_tray(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.composer.items.is_empty() {
            return None;
        }
        let locked = self.composer.posting || self.composer.preparing;
        Some(
            div()
                .id("mission-attachment-tray")
                .track_scroll(&self.attachment_tray_scroll)
                .max_h(px(136.))
                .overflow_y_scroll()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .children(self.composer.items.iter().enumerate().map(|(index, item)| {
                    let root = cx.entity();
                    let name = item.source.name.clone();
                    let info = if item.preview.is_some() {
                        name.clone()
                    } else {
                        format!("{}\n{}", name, item.source.path.display())
                    };
                    let remove = tf("mission.attach_remove", &[("name", name.clone())]);
                    let button = IconButton::new(("mission-remove-item", index), "close.svg")
                        .disabled(locked)
                        .focus_handle(self.remove_attachment_focus[index].clone())
                        .tooltip(format!("{remove}\n{info}"))
                        .aria_label(remove)
                        .on_press(move |window, cx| {
                            root.update(cx, |this, cx| {
                                if !this.composer.posting
                                    && !this.composer.preparing
                                    && index < this.composer.items.len()
                                {
                                    this.composer.items.remove(index);
                                    this.composer.errors.clear();
                                    this.composer_input
                                        .read(cx)
                                        .focus_handle()
                                        .focus(window, cx);
                                    cx.notify();
                                }
                            })
                        });
                    let tile = if let Some(image) = &item.preview {
                        div()
                            .relative()
                            .size(px(64.))
                            .overflow_hidden()
                            .rounded_md()
                            .bg(theme::raised())
                            .child(img(image.clone()).size_full().object_fit(ObjectFit::Cover))
                            .child(
                                div()
                                    .absolute()
                                    .right(px(3.))
                                    .top(px(3.))
                                    .bg(theme::panel())
                                    .rounded_full()
                                    .child(button.size(IconButtonSize::Xs)),
                            )
                    } else {
                        file_chip(&name, text("mission.local_file"), false).child(
                            div()
                                .flex_none()
                                .debug_selector(|| "MISSION_FILE_REMOVE".into())
                                .child(
                                    button
                                        .size(IconButtonSize::Compact)
                                        .icon_color(theme::muted()),
                                ),
                        )
                    };
                    tile.id(("mission-draft-item", index))
                        .flex_none()
                        .tooltip(move |_, cx| {
                            runner_app::ui::tooltip::tooltip_view(info.clone(), cx)
                        })
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::mission_workspace::composer_model::{key_down, update_draft, RosterEntry};

    #[test]
    fn native_files_win_then_pixels_then_text_even_when_the_text_is_a_path() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("截图 1.png");
        std::fs::write(&path, attachments::test_png()).unwrap();
        let text = ClipboardEntry::from(path.to_string_lossy().into_owned());
        let image = ClipboardEntry::Image(Image::from_bytes(
            gpui::ImageFormat::Png,
            attachments::test_png(),
        ));
        let paths = ClipboardEntry::ExternalPaths(ExternalPaths(
            [path.clone(), tmp.path().join("next")]
                .into_iter()
                .collect(),
        ));
        let mut clipboard = ClipboardItem {
            entries: vec![text],
        };
        assert!(clipboard_items(Some(&clipboard), Vec::new).is_empty());
        clipboard.entries.push(image);
        assert!(matches!(
            &clipboard_items(Some(&clipboard), Vec::new)[..],
            [Incoming::Pixels(_)]
        ));
        clipboard
            .entries
            .push(ClipboardEntry::ExternalPaths(ExternalPaths(
                Default::default(),
            )));
        for item in [None, Some(&clipboard)] {
            assert_eq!(
                clipboard_items(item, || vec![path.to_string_lossy().into_owned()]),
                [Incoming::File(path.clone())]
            );
        }
        clipboard.entries.push(paths);
        assert_eq!(
            clipboard_items(Some(&clipboard), || panic!("native paths must win")),
            vec![
                Incoming::File(path),
                Incoming::File(tmp.path().join("next"))
            ]
        );
    }

    #[test]
    fn valid_draft_items_survive_rejections_and_target_completion() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("résumé 1.txt");
        std::fs::write(&file, "sample").unwrap();
        let image = Incoming::Pixels(Arc::new(Image::from_bytes(
            gpui::ImageFormat::Png,
            attachments::test_png(),
        )));
        let (items, errors) = prepare(
            vec![
                Incoming::File(file.clone()),
                Incoming::File(tmp.path().join("gone")),
                image,
                Incoming::File(file.clone()),
            ],
            6,
        );
        assert_eq!(errors.len(), 2);
        assert!(errors[0].contains("gone"));
        assert!(errors[1].contains("résumé 1.txt"));
        assert_eq!(items[0].source.path, file);
        let staged = items[1].source.path.clone();
        assert!(staged.is_file());
        let roster = [RosterEntry {
            handle: "qa".into(),
            role: "qa".into(),
            runtime: "codex".into(),
        }];
        {
            let state = ComposerState {
                items,
                ..Default::default()
            };
            let mention = update_draft(&state, "@q".into(), 2);
            let selected = key_down(&mention, &roster, "enter", false);
            assert!(selected.post.is_none());
            assert_eq!(selected.state.targets, ["qa"]);
            assert_eq!(selected.state.items, state.items);
            let post = key_down(&selected.state, &roster, "enter", false)
                .post
                .unwrap();
            assert_eq!(post.text, "");
            assert_eq!(post.to.as_slice(), ["qa"]);
            let mut busy = selected.state;
            busy.preparing = true;
            assert!(key_down(&busy, &roster, "enter", false).post.is_none());
            assert!(staged.is_file());
        }
        assert!(!staged.exists());
        assert!(file.is_file());
        assert_eq!(
            file_name_parts("0123456789-very-long-name.txt"),
            ("0123456789-very-long", "-name.txt")
        );
    }
}
