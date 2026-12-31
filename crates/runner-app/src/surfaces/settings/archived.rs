use std::cmp::Reverse;
use std::collections::HashSet;
use std::rc::Rc;

use chrono::{DateTime, Datelike as _, Local, Utc};
use gpui::prelude::*;
use gpui::{
    div, rems, svg, AnyElement, Context, CursorStyle, Entity, FontWeight, KeyDownEvent, Render,
    SharedString, Subscription, WeakEntity, Window,
};
use runner_app::ui::{
    Button, ButtonSize, ButtonVariant, ConfirmDialog, ConfirmDialogState, PaneHeader,
    SegmentOption, SegmentedControl, SettingsCard, TextField,
};
use runner_core::protocol::model::Mission;
use runner_core::protocol::session::DirectSessionEntry;

use crate::app_store::{AppStore, StoreRefreshKind};
use crate::chat_icon::{ChatIcon, ChatIdentity};
use crate::surfaces::worktree_restore::{
    classify_restore_failure, render_restore_fallback_alert, RestoreFallbackPrompt,
};
use crate::theme;
use crate::NativeRoot;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ArchivedFilter {
    #[default]
    All,
    Missions,
    Chats,
}

impl ArchivedFilter {
    const ALL: [Self; 3] = [Self::All, Self::Missions, Self::Chats];

    const fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Missions => "missions",
            Self::Chats => "chats",
        }
    }

    const fn debug_selector(self) -> &'static str {
        match self {
            Self::All => "ARCHIVED_FILTER_ALL",
            Self::Missions => "ARCHIVED_FILTER_MISSIONS",
            Self::Chats => "ARCHIVED_FILTER_CHATS",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => crate::i18n::text("ui.all"),
            Self::Missions => crate::i18n::text("ui.missions"),
            Self::Chats => crate::i18n::text("ui.chats"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum ArchivedKind {
    Mission,
    Chat,
}

#[derive(Clone, Debug)]
struct ArchivedItem {
    kind: ArchivedKind,
    identity: Option<ChatIdentity>,
    id: String,
    project_id: Option<String>,
    title: String,
    cwd: Option<String>,
    archived_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
struct ArchivedRestoreFallback {
    item: ArchivedItem,
    prompt: RestoreFallbackPrompt,
}

impl ArchivedItem {
    fn icon(&self) -> ChatIcon {
        self.identity
            .as_ref()
            .map_or_else(|| ChatIcon::generic("rocket.svg"), ChatIdentity::icon)
    }

    fn should_auto_resume_on_restore(&self) -> bool {
        self.kind == ArchivedKind::Chat
            && !self.identity.as_ref().is_some_and(|identity| {
                runner_core::protocol::Runtime::parse(&identity.runtime)
                    .is_some_and(runner_core::protocol::Runtime::is_shell)
            })
    }
}

pub(crate) struct ArchivedPane {
    shell: WeakEntity<NativeRoot>,
    app_store: Entity<AppStore>,
    items: Option<Vec<ArchivedItem>>,
    error: Option<String>,
    loading: bool,
    query: String,
    search: Entity<TextField>,
    filter: ArchivedFilter,
    restoring: HashSet<(ArchivedKind, String)>,
    restore_fallback: Option<ArchivedRestoreFallback>,
    confirm: ConfirmDialogState,
    confirm_overlay: Entity<ArchivedConfirmOverlay>,
    _subscriptions: Vec<Subscription>,
}

impl ArchivedPane {
    pub(crate) fn new(
        shell: WeakEntity<NativeRoot>,
        app_store: Entity<AppStore>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|input_cx| {
            let mut input = TextField::new(
                input_cx.focus_handle(),
                "",
                crate::i18n::message("ui.search_archived"),
                false,
            )
            .text_size(theme::text_body());
            input.set_bare(true, input_cx);
            input
        });
        let search_subscription = cx.observe(&search, |this, input, cx| {
            let query = input.read(cx).text().to_owned();
            if this.query != query {
                this.query = query;
                cx.notify();
            }
        });
        let pane = cx.entity();
        let confirm_overlay = cx.new(|overlay_cx| ArchivedConfirmOverlay::new(pane, overlay_cx));
        Self {
            shell,
            app_store,
            items: None,
            error: None,
            loading: false,
            query: String::new(),
            search,
            filter: ArchivedFilter::All,
            restoring: HashSet::new(),
            restore_fallback: None,
            confirm: ConfirmDialogState::Closed,
            confirm_overlay,
            _subscriptions: vec![search_subscription],
        }
    }

    pub(crate) fn confirm_overlay(&self) -> Entity<ArchivedConfirmOverlay> {
        self.confirm_overlay.clone()
    }

    pub(crate) fn confirm_open(&self) -> bool {
        self.confirm.is_open()
    }

    pub(crate) fn is_composing(&self, cx: &gpui::App) -> bool {
        self.search.read(cx).is_composing()
    }

    pub(crate) fn search_field(&self) -> Entity<TextField> {
        self.search.clone()
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading || !self.restoring.is_empty() || self.confirm.is_submitting() {
            return;
        }
        self.loading = true;
        self.items = None;
        self.error = None;
        self.restore_fallback = None;
        let core = self.app_store.read(cx).client.clone();
        let task = cx.background_spawn(async move {
            let missions = core
                .mission_list_archived(None)
                .map_err(|error| error.to_string())?;
            let chats = core
                .session_list_archived()
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(merge_archived_items(&missions, &chats))
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(items) => {
                        this.items = Some(items);
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn filtered_items(&self) -> Vec<ArchivedItem> {
        self.items
            .as_deref()
            .map(|items| filter_archived_items(items, self.filter, &self.query))
            .unwrap_or_default()
    }

    fn set_filter(&mut self, filter: ArchivedFilter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
        }
    }

    fn open_item(&mut self, item: ArchivedItem, window: &mut Window, cx: &mut Context<Self>) {
        if item.kind == ArchivedKind::Mission {
            let shell = self.shell.clone();
            window.defer(cx, move |window, cx| {
                if let Some(shell) = shell.upgrade() {
                    shell.update(cx, |shell, shell_cx| {
                        if shell.remote_client.is_active() {
                            shell.return_to_this_computer(window, shell_cx);
                        }
                        shell.open_mission(item.id, window, shell_cx)
                    });
                }
            });
            return;
        }
        let core = self.app_store.read(cx).client.clone();
        let session_id = item.id;
        let shell = self.shell.clone();
        let task = cx.background_spawn(async move {
            core.session_get(&session_id)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("session not found: {session_id}"))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| match result {
                Ok(chat) => {
                    window.defer(cx, move |window, cx| {
                        if let Some(shell) = shell.upgrade() {
                            shell.update(cx, |shell, shell_cx| {
                                if shell.remote_client.is_active() {
                                    shell.return_to_this_computer(window, shell_cx);
                                }
                                shell.open_archived_chat(chat, window, shell_cx)
                            });
                        }
                    });
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn restore(&mut self, item: ArchivedItem, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_with_options(item, false, window, cx);
    }

    fn restore_with_options(
        &mut self,
        item: ArchivedItem,
        restore_in_main: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = (item.kind, item.id.clone());
        if !self.restoring.insert(key.clone()) {
            return;
        }
        if let Some(items) = self.items.as_mut() {
            items.retain(|row| (row.kind, row.id.as_str()) != (key.0, key.1.as_str()));
        }
        self.error = None;
        self.restore_fallback = None;
        let core = self.app_store.read(cx).client.clone();
        let shell = self.shell.clone();
        let task_item = item.clone();
        let task = cx.background_spawn(async move {
            let result = match task_item.kind {
                ArchivedKind::Mission => core
                    .mission_unarchive(task_item.id.clone(), restore_in_main)
                    .map(|_| ()),
                ArchivedKind::Chat => core.session_unarchive(&task_item.id, restore_in_main),
            };
            match result {
                Ok(()) => Ok(()),
                Err(error) => {
                    let raw = error.to_string();
                    let fallback = (!restore_in_main)
                        .then(|| {
                            classify_restore_failure(
                                &core,
                                task_item.cwd.as_deref(),
                                task_item.project_id.as_deref(),
                                &raw,
                            )
                        })
                        .flatten();
                    Err((raw, fallback))
                }
            }
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let resume_session_id = weak
                .update(cx, |this, cx| {
                    this.restoring.remove(&key);
                    match result {
                        Ok(()) => {
                            if let Some(items) = this.items.as_mut() {
                                items.retain(|row| {
                                    (row.kind, row.id.as_str()) != (item.kind, item.id.as_str())
                                });
                            }
                            this.app_store.update(cx, |store, cx| {
                                store.refresh(StoreRefreshKind::All, cx);
                                store.sync_worktree_checkouts(cx);
                            });
                            cx.notify();
                            item.should_auto_resume_on_restore()
                                .then(|| item.id.clone())
                        }
                        Err((error, fallback)) => {
                            if let Some(prompt) = fallback {
                                this.restore_fallback = Some(ArchivedRestoreFallback {
                                    item: item.clone(),
                                    prompt,
                                });
                                this.error = None;
                            } else {
                                this.error = Some(error);
                            }
                            let items = this.items.get_or_insert_default();
                            items.retain(|row| {
                                (row.kind, row.id.as_str()) != (item.kind, item.id.as_str())
                            });
                            items.push(item);
                            items.sort_by_key(|item| Reverse(item.archived_at));
                            cx.notify();
                            None
                        }
                    }
                })
                .ok()
                .flatten();
            if let Some(session_id) = resume_session_id {
                let _ = shell.update_in(cx, |shell, window, cx| {
                    shell.resume_restored_chat(&session_id, window, cx);
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn open_confirm(&mut self, cx: &mut Context<Self>) {
        if self.items.as_ref().is_some_and(|items| !items.is_empty()) {
            self.confirm.open();
            cx.notify();
        }
    }

    fn cancel_confirm(&mut self, cx: &mut Context<Self>) {
        let before = self.confirm;
        self.confirm.cancel();
        if self.confirm != before {
            cx.notify();
        }
    }

    fn delete_all(&mut self, cx: &mut Context<Self>) {
        if !self.confirm.submit() {
            return;
        }
        let Some(items) = self.items.clone().filter(|items| !items.is_empty()) else {
            self.confirm.finish();
            cx.notify();
            return;
        };
        self.error = None;
        self.restore_fallback = None;
        let core = self.app_store.read(cx).client.clone();
        let task = cx.background_spawn(async move {
            let mut failed = Vec::new();
            let mut first_error = None;
            for item in items {
                let result = match item.kind {
                    ArchivedKind::Mission => core.mission_delete(&item.id),
                    ArchivedKind::Chat => core.session_delete(&item.id),
                };
                if let Err(error) = result {
                    first_error.get_or_insert_with(|| error.to_string());
                    failed.push(item);
                }
            }
            (failed, first_error)
        });
        cx.spawn(async move |weak, cx| {
            let (failed, error) = task.await;
            let _ = weak.update(cx, |this, cx| {
                this.items = Some(failed);
                this.error = error;
                this.confirm.finish();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_filters(&self, cx: &mut Context<Self>) -> AnyElement {
        let pane = cx.entity();
        SegmentedControl::new(ArchivedFilter::ALL.into_iter().map(|filter| {
            let pane = pane.clone();
            SegmentOption::new(
                format!("archived-filter-{}", filter.key()),
                filter.label(),
                self.filter == filter,
                move |_, cx| {
                    pane.update(cx, |this, pane_cx| this.set_filter(filter, pane_cx));
                },
            )
            .debug_selector(filter.debug_selector())
        }))
        .debug_selector("ARCHIVED_FILTER_SEGMENTED")
        .into_any_element()
    }

    fn render_row(&self, item: ArchivedItem, cx: &mut Context<Self>) -> AnyElement {
        let pane = cx.entity();
        let open_pane = pane.clone();
        let key_pane = pane.clone();
        let restore_pane = pane;
        let open_item = item.clone();
        let key_item = item.clone();
        let restore_item = item.clone();
        let selector_id = item.id.clone();
        let restoring = self.restoring.contains(&(item.kind, item.id.clone()));
        let cwd = item.cwd.as_deref().map(cwd_basename);
        let icon = item.icon();
        div()
            .id(SharedString::from(format!(
                "archived-{}-{}",
                item.kind.key(),
                item.id
            )))
            .debug_selector(move || format!("ARCHIVED_ROW:{selector_id}"))
            .tab_index(0)
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_3()
            .cursor(CursorStyle::PointingHand)
            .hover(|row| row.bg(theme::with_alpha(theme::raised(), 0.4)))
            .focus(|row| row.bg(theme::with_alpha(theme::raised(), 0.4)))
            .child(icon.render(rems(14. / 16.), icon.color(theme::faint(), false), false))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(theme::text_body())
                    .font_weight(FontWeight::MEDIUM)
                    .child(item.title),
            )
            .children(cwd.map(|cwd| {
                div()
                    .max_w(rems(180. / 16.))
                    .flex_none()
                    .truncate()
                    .font_family(theme::UI_MONOSPACE_FONT)
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .child(cwd)
            }))
            .child(
                div()
                    .flex_none()
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .child(format_timestamp(item.archived_at, Local::now())),
            )
            .child(
                Button::new(
                    SharedString::from(format!("restore-{}-{}", item.kind.key(), item.id)),
                    crate::i18n::text("ui.restore"),
                )
                .debug_selector(format!("ARCHIVED_RESTORE:{}", item.id))
                .size(ButtonSize::Sm)
                .variant(ButtonVariant::Secondary)
                .disabled(restoring)
                .on_press(move |window, cx| {
                    restore_pane.update(cx, |this, pane_cx| {
                        this.restore(restore_item.clone(), window, pane_cx)
                    });
                }),
            )
            .on_click(move |_, window, cx| {
                open_pane.update(cx, |this, pane_cx| {
                    this.open_item(open_item.clone(), window, pane_cx)
                });
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" {
                    cx.stop_propagation();
                    key_pane.update(cx, |this, pane_cx| {
                        this.open_item(key_item.clone(), window, pane_cx)
                    });
                }
            })
            .into_any_element()
    }
}

impl ArchivedKind {
    fn key(self) -> &'static str {
        match self {
            Self::Mission => "mission",
            Self::Chat => "chat",
        }
    }
}

impl Render for ArchivedPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = cx.entity();
        let count = self.items.as_ref().map_or(0, Vec::len);
        let rows = self.filtered_items();
        let content = if self.items.is_none() {
            None
        } else if count == 0 {
            Some(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(rems(6. / 16.))
                    .rounded(rems(12. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .px_6()
                    .py(rems(48. / 16.))
                    .text_center()
                    .child(
                        svg()
                            .flex_none()
                            .path("archive.svg")
                            .size(rems(20. / 16.))
                            .text_color(theme::faint()),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_size(theme::text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .child(crate::i18n::text("ui.nothing_archived_yet")),
                    )
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::muted())
                            .child(
                                crate::i18n::text("ui.archive_a_chat_or_mission_from_the_sidebar_and_it_will_land_here"),
                            ),
                    )
                    .into_any_element(),
            )
        } else if rows.is_empty() {
            Some(
                SettingsCard::new(vec![div()
                    .px_4()
                    .py_6()
                    .text_center()
                    .text_size(theme::text_ui())
                    .text_color(theme::faint())
                    .child(crate::i18n::text("ui.no_archived_items_match"))
                    .into_any_element()])
                .into_any_element(),
            )
        } else {
            Some(
                SettingsCard::new(
                    rows.into_iter()
                        .map(|item| self.render_row(item, cx))
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
            )
        };
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                PaneHeader::new(
                    crate::i18n::text("ui.archived"),
                    crate::i18n::text(
                        "ui.everything_you_ve_archived_restore_anytime_or_delete_permanently",
                    ),
                )
                .action(
                    Button::new("archived-delete-all", crate::i18n::text("ui.delete_all"))
                        .icon("trash.svg")
                        .size(ButtonSize::Md)
                        .variant(ButtonVariant::Danger)
                        .disabled(
                            self.confirm.is_submitting() || self.items.is_none() || count == 0,
                        )
                        .on_press(move |_, cx| {
                            pane.update(cx, |this, pane_cx| this.open_confirm(pane_cx));
                        }),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .h_8()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(rems(6. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::bg())
                            .px(rems(10. / 16.))
                            .child(
                                svg()
                                    .flex_none()
                                    .path("search.svg")
                                    .size(rems(14. / 16.))
                                    .text_color(theme::faint()),
                            )
                            .child(div().min_w_0().flex_1().child(self.search.clone())),
                    )
                    .child(self.render_filters(cx)),
            )
            .children(
                self.error
                    .clone()
                    .filter(|_| !self.app_store.read(cx).daemon_disconnected)
                    .map(|error| {
                        runner_app::ui::InlineAlert::new(runner_app::ui::Tone::Danger, error)
                    }),
            )
            .children(
                self.restore_fallback
                    .as_ref()
                    .filter(|_| !self.app_store.read(cx).daemon_disconnected)
                    .map(|fallback| {
                        let restore_pane = cx.entity();
                        let dismiss_pane = cx.entity();
                        let busy = self
                            .restoring
                            .contains(&(fallback.item.kind, fallback.item.id.clone()));
                        render_restore_fallback_alert(
                            "archived",
                            &fallback.prompt,
                            busy,
                            move |window, cx| {
                                restore_pane.update(cx, |this, cx| {
                                    if let Some(fb) = this.restore_fallback.take() {
                                        this.restore_with_options(fb.item, true, window, cx);
                                    }
                                });
                            },
                            move |_, cx| {
                                dismiss_pane.update(cx, |this, cx| {
                                    this.restore_fallback = None;
                                    cx.notify();
                                });
                            },
                        )
                    }),
            )
            .children(content)
    }
}

pub(crate) struct ArchivedConfirmOverlay {
    pane: WeakEntity<ArchivedPane>,
    _subscription: Subscription,
}

impl ArchivedConfirmOverlay {
    fn new(pane: Entity<ArchivedPane>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&pane, |_, _, cx| cx.notify());
        Self {
            pane: pane.downgrade(),
            _subscription: subscription,
        }
    }
}

impl Render for ArchivedConfirmOverlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(pane) = self.pane.upgrade() else {
            return div().into_any_element();
        };
        let (open, count, busy) = {
            let pane_state = pane.read(cx);
            (
                pane_state.confirm.is_open(),
                pane_state.items.as_ref().map_or(0, Vec::len),
                pane_state.confirm.is_submitting(),
            )
        };
        if !open {
            return div().into_any_element();
        }
        let cancel_pane = pane.clone();
        let confirm_pane = pane;
        ConfirmDialog::new(
            crate::i18n::text("ui.delete_all_archived_items"),
            crate::i18n::tnf("format.this_permanently_deletes_all_archived_including_mission_event_logs_this_can_t", count, &[]),
            crate::i18n::text("ui.delete_all"),
            crate::i18n::text("ui.deleting"),
            busy,
            Rc::new(move |_, cx| {
                confirm_pane.update(cx, |pane, pane_cx| pane.delete_all(pane_cx));
            }),
            Rc::new(move |_, cx| {
                cancel_pane.update(cx, |pane, pane_cx| pane.cancel_confirm(pane_cx));
            }),
        )
        .into_any_element()
    }
}

fn chat_title(chat: &DirectSessionEntry) -> String {
    if let Some(title) = chat.preferred_title(None) {
        return title;
    }
    let timestamp = chat
        .started_at
        .or(chat.stopped_at)
        .map(|timestamp| format_timestamp(timestamp, Local::now()))
        .unwrap_or_else(|| "session".into());
    chat.handle.as_ref().map_or_else(
        || format!("{} · {timestamp}", chat.display_name),
        |handle| format!("@{handle} · {timestamp}"),
    )
}

fn merge_archived_items(missions: &[Mission], chats: &[DirectSessionEntry]) -> Vec<ArchivedItem> {
    let mut items = missions
        .iter()
        .filter_map(|mission| {
            mission.archived_at.map(|archived_at| ArchivedItem {
                kind: ArchivedKind::Mission,
                identity: None,
                id: mission.id.clone(),
                project_id: mission.project_id.clone(),
                title: mission.title.clone(),
                cwd: mission.cwd.clone(),
                archived_at,
            })
        })
        .chain(chats.iter().filter_map(|chat| {
            chat.archived_at.map(|archived_at| ArchivedItem {
                kind: ArchivedKind::Chat,
                identity: Some(ChatIdentity::direct(chat)),
                id: chat.session_id.clone(),
                project_id: chat.project_id.clone(),
                title: chat_title(chat),
                cwd: chat.cwd.clone(),
                archived_at,
            })
        }))
        .collect::<Vec<_>>();
    items.sort_by_key(|item| Reverse(item.archived_at));
    items
}

fn filter_archived_items(
    items: &[ArchivedItem],
    filter: ArchivedFilter,
    query: &str,
) -> Vec<ArchivedItem> {
    let query = query.trim().to_lowercase();
    items
        .iter()
        .filter(|item| match filter {
            ArchivedFilter::All => true,
            ArchivedFilter::Missions => item.kind == ArchivedKind::Mission,
            ArchivedFilter::Chats => item.kind == ArchivedKind::Chat,
        })
        .filter(|item| {
            query.is_empty()
                || item.title.to_lowercase().contains(&query)
                || item
                    .cwd
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&query)
        })
        .cloned()
        .collect()
}

fn cwd_basename(cwd: &str) -> String {
    cwd.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(cwd)
        .to_owned()
}

fn format_timestamp(timestamp: DateTime<Utc>, now: DateTime<Local>) -> String {
    let timestamp = timestamp.with_timezone(&Local);
    let same_day = timestamp.year() == now.year()
        && timestamp.month() == now.month()
        && timestamp.day() == now.day();
    localized_timestamp(timestamp, same_day)
}

fn localized_timestamp(timestamp: DateTime<Local>, time_only: bool) -> String {
    timestamp
        .format(crate::i18n::text(if time_only {
            "date.time24"
        } else {
            "date.short"
        }))
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use runner_core::protocol::model::{MissionStatus, SessionStatus};

    fn mission(id: &str, title: &str, cwd: &str, archived_at: &str) -> Mission {
        Mission {
            id: id.into(),
            crew_id: Some("crew".into()),
            project_id: None,
            title: title.into(),
            status: MissionStatus::Completed,
            goal_override: None,
            cwd: Some(cwd.into()),
            started_at: "2026-08-01T00:00:00Z".parse().unwrap(),
            stopped_at: None,
            pinned_at: None,
            archived_at: Some(archived_at.parse().unwrap()),
            linked_chat: None,
        }
    }

    fn chat(id: &str, title: Option<&str>, cwd: &str, archived_at: &str) -> DirectSessionEntry {
        DirectSessionEntry {
            claude_account: None,
            session_id: id.into(),
            project_id: None,
            role_id: None,
            handle: Some("coder".into()),
            agent_runtime: "codex".into(),
            agent_command: "codex".into(),
            agent_model: None,
            agent_effort: None,
            display_name: "Codex".into(),
            status: SessionStatus::Stopped,
            title: title.map(str::to_owned),
            live_title: None,
            cwd: Some(cwd.into()),
            execution_target: Default::default(),
            started_at: Some("2026-08-01T00:00:00Z".parse().unwrap()),
            stopped_at: None,
            resumable: true,
            native_fork: true,
            forkable: false,
            agent_session_key: None,
            pinned: false,
            archived_at: Some(archived_at.parse().unwrap()),
        }
    }

    #[test]
    fn merges_missions_and_chats_by_archive_recency() {
        let items = merge_archived_items(
            &[mission(
                "m1",
                "Mission",
                "/work/mission",
                "2026-08-20T01:00:00Z",
            )],
            &[chat(
                "c1",
                Some("Chat"),
                "/work/chat",
                "2026-08-21T01:00:00Z",
            )],
        );
        assert_eq!(
            items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c1", "m1"]
        );
    }

    #[test]
    fn archived_chat_marks_use_role_avatar_for_role_chats_and_runtime_fallback_otherwise() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let mut role_chat = chat(
            "c-role",
            Some("Role chat"),
            "/work/chat",
            "2026-08-21T01:00:00Z",
        );
        role_chat.role_id = Some("role".into());
        role_chat.handle = Some("coder".into());
        let role_items = merge_archived_items(&[], std::slice::from_ref(&role_chat));
        assert_eq!(role_items[0].icon().role_avatar_seed(), Some("coder"));

        // Deleted/missing role (role_id set without handle) falls back to runtime mark.
        let mut orphaned = role_chat.clone();
        orphaned.handle = None;
        let orphaned_items = merge_archived_items(&[], std::slice::from_ref(&orphaned));
        assert_eq!(orphaned_items[0].icon().role_avatar_seed(), None);
        assert_eq!(orphaned_items[0].icon().asset_path(), "openai.svg");

        let mut plain_chat = chat(
            "c1",
            Some("Renamed chat"),
            "/work/chat",
            "2026-08-21T01:00:00Z",
        );
        plain_chat.role_id = None;
        plain_chat.handle = None;
        for (runtime, path) in [
            ("claude-code", "claude.svg"),
            ("codex", "openai.svg"),
            ("trae", "trae.svg"),
            ("copilot", "copilot.svg"),
            ("pi", "pi.svg"),
            ("antigravity", "antigravity-icon.png"),
        ] {
            plain_chat.agent_runtime = runtime.into();
            let items = merge_archived_items(&[], std::slice::from_ref(&plain_chat));
            assert_eq!(
                items[0]
                    .identity
                    .as_ref()
                    .map(|identity| identity.runtime.as_str()),
                Some(runtime)
            );
            assert_eq!(items[0].icon().role_avatar_seed(), None);
            assert_eq!(items[0].icon().asset_path(), path);
            assert_eq!(
                items[0].icon().color(theme::faint(), false),
                theme::with_alpha(theme::text(), 0.45)
            );
        }
        plain_chat.agent_runtime = "unknown".into();
        let items = merge_archived_items(
            &[mission(
                "m1",
                "Mission",
                "/work/mission",
                "2026-08-20T01:00:00Z",
            )],
            &[plain_chat],
        );
        assert_eq!(items[0].icon().asset_path(), "message-square.svg");
        assert_eq!(items[1].icon().asset_path(), "rocket.svg");
        assert_eq!(items[1].icon().color(theme::faint(), false), theme::faint());
    }

    #[test]
    fn filters_by_kind_title_and_cwd() {
        let items = merge_archived_items(
            &[mission(
                "m1",
                "Release",
                "/work/runner",
                "2026-08-20T01:00:00Z",
            )],
            &[chat(
                "c1",
                Some("Investigate"),
                "/work/quill",
                "2026-08-21T01:00:00Z",
            )],
        );
        assert_eq!(
            filter_archived_items(&items, ArchivedFilter::Missions, "release").len(),
            1
        );
        assert_eq!(
            filter_archived_items(&items, ArchivedFilter::Chats, "quill").len(),
            1
        );
        assert!(filter_archived_items(&items, ArchivedFilter::Missions, "quill").is_empty());
    }

    #[test]
    fn untitled_chat_uses_sidebar_style_label() {
        let chat = chat("c1", None, "/work", "2026-08-21T01:00:00Z");
        assert!(chat_title(&chat).starts_with("@coder · "));
    }

    #[test]
    fn archived_timestamps_follow_the_display_language() {
        let date = "2026-10-16T13:45:00Z"
            .parse::<DateTime<Utc>>()
            .unwrap()
            .with_timezone(&Local);
        crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
            assert_eq!(localized_timestamp(date, false), "Oct 16")
        });
        crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
            assert_eq!(localized_timestamp(date, false), "10月16日")
        });
        let now = Local::now();
        assert!(!format_timestamp(now.with_timezone(&Utc), now).is_empty());
    }

    struct ArchivedHost(Entity<ArchivedPane>);

    impl Render for ArchivedHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .p_6()
                .bg(theme::bg())
                .child(self.0.clone())
        }
    }

    fn git_cmd(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn archived_restore_fallback_handles_gone_and_ambiguous_branches() {
        let mut cx = gpui::TestAppContext::single();
        let cx = &mut cx;
        let temp = tempfile::Builder::new()
            .prefix("1213-m2-arch-restore-")
            .tempdir()
            .unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("apps/web")).unwrap();
        git_cmd(&repo, &["init", "-b", "main"]);
        git_cmd(&repo, &["config", "user.name", "Runner Test"]);
        git_cmd(&repo, &["config", "user.email", "test@runner.local"]);
        std::fs::write(repo.join("apps/web/index.ts"), "export {};\n").unwrap();
        git_cmd(&repo, &["add", "."]);
        git_cmd(&repo, &["commit", "-m", "initial"]);

        let wt_gone = repo.join(".worktrees/gone-branch");
        let wt_ambig = repo.join(".worktrees/feat-dup");
        git_cmd(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat/gone-branch",
                wt_gone.to_str().unwrap(),
            ],
        );
        git_cmd(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat/dup",
                wt_ambig.to_str().unwrap(),
            ],
        );
        git_cmd(&repo, &["branch", "feat-dup", "main"]);

        std::fs::remove_dir_all(&wt_gone).unwrap();
        std::fs::remove_dir_all(&wt_ambig).unwrap();
        git_cmd(&repo, &["worktree", "prune"]);
        git_cmd(&repo, &["branch", "-D", "feat/gone-branch"]);

        let store = crate::app_store::test_lifecycle_store(cx, temp.path());
        let core = store.read_with(cx, |store, _| store.test_core.clone());
        let project = runner_daemon::repo::project::create(
            &core.db.get().unwrap(),
            "RestoreRepo",
            Some(&repo.to_string_lossy()),
        )
        .unwrap();
        {
            let conn = core.db.get().unwrap();
            let gone_sub = wt_gone.join("apps/web");
            conn.execute_batch(
                "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('crew', 'Crew', '2026-11-17T00:00:00Z', '2026-11-17T00:00:00Z');",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions(id,title,status,agent_runtime,agent_command,project_id,cwd,archived_at)
                 VALUES ('c-gone','Gone chat','stopped','claude-code','claude',?1,?2,'2026-11-17T00:01:00Z')",
                [project.id.as_str(), gone_sub.to_string_lossy().as_ref()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO missions(id,crew_id,project_id,title,status,cwd,started_at,archived_at)
                 VALUES ('m-ambig','crew',?1,'Ambiguous mission','completed',?2,'2026-11-17T00:00:00Z','2026-11-17T00:02:00Z')",
                [project.id.as_str(), wt_ambig.to_string_lossy().as_ref()],
            )
            .unwrap();
        }

        let shell = cx.add_window(|window, cx| {
            NativeRoot::new(
                "arch-restore".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            )
        });
        let shell_weak = shell.entity(cx).unwrap().downgrade();
        let pane_win = cx.add_window(|_, cx| {
            let pane = cx.new(|cx| ArchivedPane::new(shell_weak, store.clone(), cx));
            pane.update(cx, |pane, cx| pane.refresh(cx));
            ArchivedHost(pane)
        });
        let pane = pane_win.read_with(cx, |host, _| host.0.clone()).unwrap();
        let mut visual = gpui::VisualTestContext::from_window(pane_win.into(), cx);

        fn wait_until(
            visual: &gpui::VisualTestContext,
            label: &str,
            mut pred: impl FnMut() -> bool,
        ) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                visual.run_until_parked();
                if pred() {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for {label}"
                );
                std::thread::yield_now();
            }
        }

        wait_until(&visual, "archived items loaded", || {
            pane.read_with(&visual, |p, _| {
                p.items.as_ref().is_some_and(|i| i.len() == 2)
            })
        });

        // 1. Gone branch on archived Claude chat: offers Restore in main checkout + history warning.
        let gone_item = pane.read_with(&visual, |p, _| {
            p.items
                .as_ref()
                .unwrap()
                .iter()
                .find(|item| item.id == "c-gone")
                .unwrap()
                .clone()
        });
        pane_win
            .update(&mut visual, |host, window, cx| {
                host.0.update(cx, |p, cx| p.restore(gone_item, window, cx));
            })
            .unwrap();
        wait_until(&visual, "gone fallback banner", || {
            pane.read_with(&visual, |p, _| p.restore_fallback.is_some())
        });
        let gone_msg = pane.read_with(&visual, |p, _| {
            p.restore_fallback
                .as_ref()
                .unwrap()
                .prompt
                .message
                .resolve()
        });
        assert!(gone_msg.contains("no longer exists"), "{gone_msg}");
        assert!(
            gone_msg.to_lowercase().contains("without its history"),
            "{gone_msg}"
        );
        visual.run_until_parked();
        assert!(visual.debug_bounds("RESTORE_FALLBACK_BANNER").is_some());
        assert!(visual.debug_bounds("RESTORE_IN_MAIN_BUTTON").is_some());

        pane_win
            .update(&mut visual, |host, window, cx| {
                host.0.update(cx, |p, cx| {
                    let fb = p.restore_fallback.take().unwrap();
                    p.restore_with_options(fb.item, true, window, cx);
                });
            })
            .unwrap();
        wait_until(&visual, "c-gone restored into main/apps/web", || {
            let row = runner_daemon::repo::session::get_row(&core.db.get().unwrap(), "c-gone")
                .unwrap()
                .unwrap();
            row.archived_at.is_none()
        });
        wait_until(&visual, "c-gone post-restore resume settled", || {
            shell
                .read_with(&visual, |root, _| {
                    !root.chat_lifecycle.has_transition("c-gone") && root.toasts.active().is_some()
                })
                .unwrap()
        });
        let restored_chat =
            runner_daemon::repo::session::get_row(&core.db.get().unwrap(), "c-gone")
                .unwrap()
                .unwrap();
        assert_eq!(
            runner_core::app_paths::normalize_checkout_path(std::path::Path::new(
                restored_chat.cwd.as_deref().unwrap()
            )),
            runner_core::app_paths::normalize_checkout_path(&repo.join("apps/web"))
        );

        // 2. Ambiguous branch on archived mission: lists candidate branches and restores to main root.
        let ambig_item = pane.read_with(&visual, |p, _| {
            p.items
                .as_ref()
                .unwrap()
                .iter()
                .find(|item| item.id == "m-ambig")
                .unwrap()
                .clone()
        });
        pane_win
            .update(&mut visual, |host, window, cx| {
                host.0.update(cx, |p, cx| p.restore(ambig_item, window, cx));
            })
            .unwrap();
        wait_until(&visual, "ambiguous fallback banner", || {
            pane.read_with(&visual, |p, _| p.restore_fallback.is_some())
        });
        let ambig_msg = pane.read_with(&visual, |p, _| {
            p.restore_fallback
                .as_ref()
                .unwrap()
                .prompt
                .message
                .resolve()
        });
        assert!(ambig_msg.contains("feat/dup"), "{ambig_msg}");
        assert!(ambig_msg.contains("feat-dup"), "{ambig_msg}");
        assert!(
            ambig_msg.to_lowercase().contains("without its history"),
            "{ambig_msg}"
        );

        pane_win
            .update(&mut visual, |host, window, cx| {
                host.0.update(cx, |p, cx| {
                    let fb = p.restore_fallback.take().unwrap();
                    p.restore_with_options(fb.item, true, window, cx);
                });
            })
            .unwrap();
        wait_until(&visual, "m-ambig restored into main root", || {
            let mission = runner_daemon::repo::mission::get(&core.db.get().unwrap(), "m-ambig")
                .unwrap()
                .unwrap();
            mission.archived_at.is_none()
        });
        wait_until(&visual, "store refresh idle after fallback restore", || {
            store.read_with(&visual, |s, _| s.refresh_idle())
        });
        let restored_mission =
            runner_daemon::repo::mission::get(&core.db.get().unwrap(), "m-ambig")
                .unwrap()
                .unwrap();
        assert_eq!(
            runner_core::app_paths::normalize_checkout_path(std::path::Path::new(
                restored_mission.cwd.as_deref().unwrap()
            )),
            runner_core::app_paths::normalize_checkout_path(&repo)
        );
    }

    #[test]
    fn archived_filter_uses_shared_segmented_control_and_updates_filtered_rows() {
        use crate::theme_snapshot::{assert_border, assert_fill_color, assert_text, ThemeGuard};
        use crate::{AppRoute, SettingsPane};
        use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};

        let _theme = ThemeGuard::new();
        theme::set_active_variant(theme::ThemeVariant::RunnerLight);
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "arch-filter".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            let shell_weak = cx.entity().downgrade();
            let pane = cx.new(|cx| {
                let mut pane = ArchivedPane::new(shell_weak, store.clone(), cx);
                pane.items = Some(merge_archived_items(
                    &[mission(
                        "m1",
                        "Release",
                        "/work/runner",
                        "2026-08-20T01:00:00Z",
                    )],
                    &[chat(
                        "c1",
                        Some("Investigate"),
                        "/work/quill",
                        "2026-08-21T01:00:00Z",
                    )],
                ));
                pane
            });
            root.route = AppRoute::Settings;
            root.settings_page.pane = SettingsPane::Archived;
            root.settings_page.archived = Some(pane);
            root
        });
        let pane = host
            .read_with(&cx, |root, _| root.settings_page.archived.clone().unwrap())
            .unwrap();
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1200.), px(800.)));
        visual.run_until_parked();

        assert_fill_color(&mut visual, "ARCHIVED_FILTER_SEGMENTED", Some(theme::bg()));
        assert_border(
            &mut visual,
            "ARCHIVED_FILTER_SEGMENTED",
            theme::border_strong(),
        );
        assert_fill_color(
            &mut visual,
            "ARCHIVED_FILTER_ALL",
            Some(theme::seg_selected()),
        );
        assert_border(
            &mut visual,
            "ARCHIVED_FILTER_ALL",
            theme::seg_selected_border(),
        );
        assert_text(&mut visual, "ARCHIVED_FILTER_ALL", theme::text());
        assert_fill_color(
            &mut visual,
            "ARCHIVED_FILTER_MISSIONS",
            Some(gpui::transparent_black()),
        );
        assert_text(&mut visual, "ARCHIVED_FILTER_MISSIONS", theme::muted());
        assert!(visual.debug_bounds("ARCHIVED_ROW:m1").is_some());
        assert!(visual.debug_bounds("ARCHIVED_ROW:c1").is_some());

        let missions = visual.debug_bounds("ARCHIVED_FILTER_MISSIONS").unwrap();
        visual.simulate_click(missions.center(), Modifiers::default());
        visual.run_until_parked();
        assert_eq!(
            pane.read_with(&visual, |p, _| p.filter),
            ArchivedFilter::Missions
        );
        assert_fill_color(
            &mut visual,
            "ARCHIVED_FILTER_MISSIONS",
            Some(theme::seg_selected()),
        );
        assert_fill_color(
            &mut visual,
            "ARCHIVED_FILTER_ALL",
            Some(gpui::transparent_black()),
        );
        assert!(visual.debug_bounds("ARCHIVED_ROW:m1").is_some());
        assert!(visual.debug_bounds("ARCHIVED_ROW:c1").is_none());

        // Ctrl+Tab does not traverse out of Missions; real Tab moves focus to Chats.
        let missions_focus = host
            .update(&mut visual, |_, window, cx| window.focused(cx).unwrap())
            .unwrap();
        visual.simulate_keystrokes("ctrl-tab");
        visual.run_until_parked();
        assert_eq!(
            host.update(&mut visual, |_, window, cx| window.focused(cx))
                .unwrap(),
            Some(missions_focus.clone())
        );

        visual.simulate_keystrokes("tab");
        visual.run_until_parked();
        let chats_focus = host
            .update(&mut visual, |_, window, cx| window.focused(cx).unwrap())
            .unwrap();
        assert_ne!(chats_focus, missions_focus);

        // Shift+Space is ignored; plain Space activates Chats.
        visual.simulate_keystrokes("shift-space");
        visual.run_until_parked();
        assert_eq!(
            pane.read_with(&visual, |p, _| p.filter),
            ArchivedFilter::Missions
        );

        visual.simulate_keystrokes("space");
        visual.run_until_parked();
        assert_eq!(
            pane.read_with(&visual, |p, _| p.filter),
            ArchivedFilter::Chats
        );
        assert_fill_color(
            &mut visual,
            "ARCHIVED_FILTER_CHATS",
            Some(theme::seg_selected()),
        );
        assert!(visual.debug_bounds("ARCHIVED_ROW:m1").is_none());
        assert!(visual.debug_bounds("ARCHIVED_ROW:c1").is_some());

        // Shift-Tab moves focus back to Missions and Enter activates it.
        visual.simulate_keystrokes("shift-tab");
        visual.run_until_parked();
        assert_eq!(
            host.update(&mut visual, |_, window, cx| window.focused(cx))
                .unwrap(),
            Some(missions_focus)
        );
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        assert_eq!(
            pane.read_with(&visual, |p, _| p.filter),
            ArchivedFilter::Missions
        );
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    enum RestoreRpc {
        UnarchiveChat { id: String, restore_in_main: bool },
        UnarchiveMission { id: String, restore_in_main: bool },
        ResumeChat { id: String, restore_in_main: bool },
    }

    enum ResumeBehavior {
        Succeed,
        Fail(runner_core::protocol::ClientError),
    }

    struct ControlledRestoreTransport {
        inner: runner_daemon::daemon::InProcessTransport,
        core: runner_daemon::AppCore,
        calls: std::sync::Mutex<Vec<RestoreRpc>>,
        fail_unarchive: std::sync::Mutex<std::collections::HashMap<String, String>>,
        resume_behavior: std::sync::Mutex<ResumeBehavior>,
    }

    impl ControlledRestoreTransport {
        fn new(core: runner_daemon::AppCore) -> Self {
            Self {
                inner: runner_daemon::daemon::InProcessTransport(core.clone()),
                core,
                calls: std::sync::Mutex::new(Vec::new()),
                fail_unarchive: std::sync::Mutex::new(std::collections::HashMap::new()),
                resume_behavior: std::sync::Mutex::new(ResumeBehavior::Succeed),
            }
        }

        fn calls(&self) -> Vec<RestoreRpc> {
            self.calls.lock().unwrap().clone()
        }

        fn clear_calls(&self) {
            self.calls.lock().unwrap().clear();
        }

        fn set_resume_behavior(&self, behavior: ResumeBehavior) {
            *self.resume_behavior.lock().unwrap() = behavior;
        }
    }

    impl runner_core::protocol::Transport for ControlledRestoreTransport {
        fn call(
            &self,
            request: runner_core::protocol::Request,
        ) -> runner_core::protocol::ClientResult<runner_core::protocol::Response> {
            match &request {
                runner_core::protocol::Request::session_unarchive {
                    session_id,
                    restore_in_main,
                } => {
                    self.calls.lock().unwrap().push(RestoreRpc::UnarchiveChat {
                        id: session_id.clone(),
                        restore_in_main: restore_in_main.unwrap_or(false),
                    });
                    if let Some(error) =
                        self.fail_unarchive.lock().unwrap().get(session_id).cloned()
                    {
                        return Ok(runner_core::protocol::Response::session_unarchive(Err(
                            runner_core::protocol::ClientError::msg(error),
                        )));
                    }
                }
                runner_core::protocol::Request::mission_unarchive {
                    id,
                    restore_in_main,
                } => {
                    self.calls
                        .lock()
                        .unwrap()
                        .push(RestoreRpc::UnarchiveMission {
                            id: id.clone(),
                            restore_in_main: restore_in_main.unwrap_or(false),
                        });
                }
                runner_core::protocol::Request::session_resume {
                    session_id,
                    restore_in_main,
                    ..
                } => {
                    self.calls.lock().unwrap().push(RestoreRpc::ResumeChat {
                        id: session_id.clone(),
                        restore_in_main: restore_in_main.unwrap_or(false),
                    });
                    let behavior = self.resume_behavior.lock().unwrap();
                    match &*behavior {
                        ResumeBehavior::Fail(error) => {
                            return Ok(runner_core::protocol::Response::session_resume(Err(
                                error.clone()
                            )));
                        }
                        ResumeBehavior::Succeed => {
                            let conn = self.core.db.get().unwrap();
                            let row =
                                runner_daemon::repo::session::get_row_tolerant(&conn, session_id)
                                    .unwrap()
                                    .expect("resumed session row");
                            assert!(
                                row.archived_at.is_none(),
                                "session_resume must only run after unarchive committed"
                            );
                            conn.execute(
                                "UPDATE sessions SET status = 'running', stopped_at = NULL WHERE id = ?1",
                                [session_id.as_str()],
                            )
                            .unwrap();
                            drop(conn);
                            self.core.events.emit(
                                "session/updated",
                                &serde_json::json!({ "session_id": session_id }),
                            );
                            return Ok(runner_core::protocol::Response::session_resume(Ok(
                                runner_core::protocol::session::SpawnedSession {
                                    id: session_id.clone(),
                                    mission_id: None,
                                    role_id: row.role_id,
                                    handle: "codex".into(),
                                    pid: Some(4242),
                                },
                            )));
                        }
                    }
                }
                _ => {}
            }
            self.inner.call(request)
        }

        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            self.inner.subscribe()
        }
    }

    fn wait_for(
        visual: &mut gpui::VisualTestContext,
        label: &str,
        mut pred: impl FnMut(&mut gpui::VisualTestContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            visual.run_until_parked();
            if pred(visual) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {label}"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn restoring_archived_chat_unarchives_then_resumes_once_and_appears_in_active_view() {
        use crate::app_settings::{PresetKind, SidebarSelection};
        use crate::{AppRoute, SettingsPane};
        use gpui::{px, size, TestAppContext, VisualTestContext};

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::Builder::new()
            .prefix("1933-auto-resume-")
            .tempdir()
            .unwrap();
        let project_dir = temp.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();

        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |store, _| store.test_core.clone());
        let transport = std::sync::Arc::new(ControlledRestoreTransport::new(core.clone()));
        store.update(&mut cx, |store, _| {
            store.client = runner_core::protocol::DaemonClient::new(transport.clone());
            store
                .settings
                .sidebar
                .select(SidebarSelection::View(PresetKind::Active));
            let active = store.settings.sidebar.view_mut(PresetKind::Active).unwrap();
            active.statuses.running = true;
            active.statuses.stopped = false;
            active.statuses.attention = true;
        });

        let project = runner_daemon::repo::project::create(
            &core.db.get().unwrap(),
            "ResumeProject",
            Some(&project_dir.to_string_lossy()),
        )
        .unwrap();
        core.db
            .get()
            .unwrap()
            .execute(
                "INSERT INTO sessions(id,title,status,agent_runtime,agent_command,agent_session_key,project_id,cwd,archived_at)
                 VALUES ('c-auto','Archived project chat','stopped','codex','codex','saved-conv-1933',?1,?2,'2026-12-30T01:00:00Z')",
                [project.id.as_str(), project_dir.to_string_lossy().as_ref()],
            )
            .unwrap();

        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "auto-resume-host".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            // Simulate restoring when no chat tab is currently open.
            root.tabs.clear_active();
            root.enter_settings_route(Some("archived"), window, cx);
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1200.), px(800.)));

        let pane = host
            .read_with(&visual, |root, _| {
                assert_eq!(root.route, AppRoute::Settings);
                assert_eq!(root.settings_page.pane, SettingsPane::Archived);
                root.settings_page.archived.clone().unwrap()
            })
            .unwrap();
        wait_for(&mut visual, "archived item loaded", |visual| {
            store.read_with(visual, |s, _| s.refresh_idle())
                && pane.read_with(visual, |p, _| {
                    p.items
                        .as_ref()
                        .is_some_and(|items| items.iter().any(|item| item.id == "c-auto"))
                })
        });
        let item = pane.read_with(&visual, |p, _| {
            p.items
                .as_ref()
                .unwrap()
                .iter()
                .find(|item| item.id == "c-auto")
                .unwrap()
                .clone()
        });

        // Seed a stale Running cache entry (e.g. stopped and archived externally while
        // AppStore had not refreshed yet) to prove daemon lookup decides eligibility.
        store.update(&mut visual, |store, _| {
            let mut stale = chat(
                "c-auto",
                Some("Archived project chat"),
                &project_dir.to_string_lossy(),
                "2026-12-30T01:00:00Z",
            );
            stale.project_id = Some(project.id.clone());
            stale.status = SessionStatus::Running;
            stale.archived_at = None;
            store.sessions.push(stale);
        });

        // Trigger Restore twice before the first unarchive settles to verify single dispatch.
        host.update(&mut visual, |root, window, cx| {
            let pane = root.settings_page.archived.clone().unwrap();
            pane.update(cx, |p, cx| {
                p.restore(item.clone(), window, cx);
                p.restore(item.clone(), window, cx);
            });
        })
        .unwrap();
        assert!(
            !transport
                .calls()
                .iter()
                .any(|call| matches!(call, RestoreRpc::ResumeChat { .. })),
            "resume must not dispatch before unarchive succeeds"
        );

        wait_for(
            &mut visual,
            "restored chat running in store and tabs",
            |visual| {
                let db_running = runner_daemon::repo::session::get_row_tolerant(
                    &core.db.get().unwrap(),
                    "c-auto",
                )
                .unwrap()
                .is_some_and(|row| {
                    row.archived_at.is_none() && row.status == SessionStatus::Running
                });
                db_running
                    && host
                        .read_with(visual, |root, cx| {
                            let s = root.app_store.read(cx);
                            s.refresh_idle()
                                && !root.chat_lifecycle.has_transition("c-auto")
                                && s.sessions.iter().any(|entry| {
                                    entry.session_id == "c-auto"
                                        && entry.status == SessionStatus::Running
                                        && entry.archived_at.is_none()
                                })
                                && root.tabs.tabs().iter().any(|tab| {
                                    tab.all_session_ids().iter().any(|id| id == "c-auto")
                                })
                        })
                        .unwrap()
            },
        );

        assert_eq!(
            transport.calls(),
            vec![
                RestoreRpc::UnarchiveChat {
                    id: "c-auto".into(),
                    restore_in_main: false,
                },
                RestoreRpc::ResumeChat {
                    id: "c-auto".into(),
                    restore_in_main: false,
                },
            ]
        );

        let db_row =
            runner_daemon::repo::session::get_row_tolerant(&core.db.get().unwrap(), "c-auto")
                .unwrap()
                .unwrap();
        assert_eq!(db_row.id, "c-auto");
        assert!(db_row.archived_at.is_none());
        assert_eq!(db_row.status, SessionStatus::Running);
        assert_eq!(db_row.agent_session_key.as_deref(), Some("saved-conv-1933"));

        pane.read_with(&visual, |p, _| {
            assert!(p.error.is_none());
            assert!(p.items.as_ref().is_some_and(|items| items.is_empty()));
        });

        // Return to Active without changing view or filters; the chat appears once.
        host.update(&mut visual, |root, window, cx| {
            root.leave_settings(window, cx);
        })
        .unwrap();
        let tab_ids = host
            .read_with(&visual, |root, cx| {
                let settings = &root.app_store.read(cx).settings.sidebar;
                assert_eq!(settings.current, SidebarSelection::View(PresetKind::Active));
                let active_view = settings.view(PresetKind::Active);
                assert!(active_view.statuses.running);
                assert!(!active_view.statuses.stopped);
                root.tabs
                    .tabs()
                    .iter()
                    .filter(|tab| tab.all_session_ids().iter().any(|id| id == "c-auto"))
                    .map(|tab| tab.id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(tab_ids.len(), 1);
        let title_selector: &'static str =
            Box::leak(format!("ACTIVE_TITLE {}", tab_ids[0]).into_boxed_str());
        wait_for(
            &mut visual,
            "restored chat visible in Active sidebar",
            |visual| visual.debug_bounds(title_selector).is_some(),
        );
    }

    #[test]
    fn failed_or_cancelled_restore_never_resumes_and_worktree_fallback_and_missions_behave_correctly(
    ) {
        use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::Builder::new()
            .prefix("1933-restore-guards-")
            .tempdir()
            .unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("apps/web")).unwrap();
        git_cmd(&repo, &["init", "-b", "main"]);
        git_cmd(&repo, &["config", "user.name", "Runner Test"]);
        git_cmd(&repo, &["config", "user.email", "test@runner.local"]);
        std::fs::write(repo.join("apps/web/index.ts"), "export {};\n").unwrap();
        git_cmd(&repo, &["add", "."]);
        git_cmd(&repo, &["commit", "-m", "initial"]);

        let wt_cancel = repo.join(".worktrees/cancel-branch");
        let wt_accept = repo.join(".worktrees/accept-branch");
        git_cmd(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat/cancel-branch",
                wt_cancel.to_str().unwrap(),
            ],
        );
        git_cmd(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat/accept-branch",
                wt_accept.to_str().unwrap(),
            ],
        );
        std::fs::remove_dir_all(&wt_cancel).unwrap();
        std::fs::remove_dir_all(&wt_accept).unwrap();
        git_cmd(&repo, &["worktree", "prune"]);
        git_cmd(&repo, &["branch", "-D", "feat/cancel-branch"]);
        git_cmd(&repo, &["branch", "-D", "feat/accept-branch"]);

        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |store, _| store.test_core.clone());
        let transport = std::sync::Arc::new(ControlledRestoreTransport::new(core.clone()));
        transport
            .fail_unarchive
            .lock()
            .unwrap()
            .insert("c-fail".into(), "unarchive permission denied".into());
        store.update(&mut cx, |store, _| {
            store.client = runner_core::protocol::DaemonClient::new(transport.clone());
        });

        let project = runner_daemon::repo::project::create(
            &core.db.get().unwrap(),
            "GuardsRepo",
            Some(&repo.to_string_lossy()),
        )
        .unwrap();
        {
            let conn = core.db.get().unwrap();
            let cancel_sub = wt_cancel.join("apps/web");
            let accept_sub = wt_accept.join("apps/web");
            conn.execute_batch(
                "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('crew', 'Crew', '2026-12-30T00:00:00Z', '2026-12-30T00:00:00Z');",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions(id,title,status,agent_runtime,agent_command,agent_session_key,project_id,cwd,archived_at)
                 VALUES ('c-fail','Fail chat','stopped','codex','codex','key-fail',?1,?2,'2026-12-30T01:00:00Z'),
                        ('c-cancel','Cancel chat','stopped','codex','codex','key-cancel',?1,?3,'2026-12-30T01:01:00Z'),
                        ('c-wt','Fallback chat','stopped','codex','codex','key-wt',?1,?4,'2026-12-30T01:02:00Z'),
                        ('c-shell','Legacy shell','stopped','shell','/bin/sh',NULL,?1,?2,'2026-12-30T01:03:00Z'),
                        ('c-running','Already running','running','codex','codex','key-run',?1,?2,'2026-12-30T01:04:00Z')",
                [
                    project.id.as_str(),
                    repo.to_string_lossy().as_ref(),
                    cancel_sub.to_string_lossy().as_ref(),
                    accept_sub.to_string_lossy().as_ref(),
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO missions(id,crew_id,project_id,title,status,cwd,started_at,archived_at)
                 VALUES ('m-ok','crew',?1,'Archived mission','completed',?2,'2026-12-30T00:00:00Z','2026-12-30T01:05:00Z')",
                [project.id.as_str(), repo.to_string_lossy().as_ref()],
            )
            .unwrap();
        }

        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "restore-guards-host".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.enter_settings_route(Some("archived"), window, cx);
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1200.), px(900.)));

        let pane = host
            .read_with(&visual, |root, _| {
                root.settings_page.archived.clone().unwrap()
            })
            .unwrap();
        wait_for(&mut visual, "all 6 archived items loaded", |visual| {
            pane.read_with(visual, |p, _| {
                p.items.as_ref().is_some_and(|items| items.len() == 6)
            })
        });

        let item_by_id = |visual: &VisualTestContext, id: &str| {
            pane.read_with(visual, |p, _| {
                p.items
                    .as_ref()
                    .unwrap()
                    .iter()
                    .find(|item| item.id == id)
                    .unwrap()
                    .clone()
            })
        };

        // 1. Unsuccessful restore never calls session_resume.
        let fail_item = item_by_id(&visual, "c-fail");
        host.update(&mut visual, |root, window, cx| {
            root.settings_page
                .archived
                .clone()
                .unwrap()
                .update(cx, |p, cx| p.restore(fail_item, window, cx));
        })
        .unwrap();
        wait_for(&mut visual, "c-fail error displayed", |visual| {
            pane.read_with(visual, |p, _| {
                p.restoring.is_empty()
                    && p.error
                        .as_deref()
                        .is_some_and(|err| err.contains("unarchive permission denied"))
            })
        });
        assert_eq!(
            transport.calls(),
            vec![RestoreRpc::UnarchiveChat {
                id: "c-fail".into(),
                restore_in_main: false,
            }]
        );
        assert!(
            runner_daemon::repo::session::get_row_tolerant(&core.db.get().unwrap(), "c-fail")
                .unwrap()
                .unwrap()
                .archived_at
                .is_some()
        );

        // 2. Cancelled worktree fallback never calls session_resume.
        transport.clear_calls();
        let cancel_item = item_by_id(&visual, "c-cancel");
        host.update(&mut visual, |root, window, cx| {
            root.settings_page
                .archived
                .clone()
                .unwrap()
                .update(cx, |p, cx| p.restore(cancel_item, window, cx));
        })
        .unwrap();
        wait_for(&mut visual, "c-cancel fallback banner shown", |visual| {
            pane.read_with(visual, |p, _| {
                p.restoring.is_empty()
                    && p.restore_fallback
                        .as_ref()
                        .is_some_and(|fb| fb.item.id == "c-cancel")
            })
        });
        pane.update(&mut visual, |p, cx| {
            p.restore_fallback = None;
            cx.notify();
        });
        visual.run_until_parked();
        assert_eq!(
            transport.calls(),
            vec![RestoreRpc::UnarchiveChat {
                id: "c-cancel".into(),
                restore_in_main: false,
            }]
        );
        assert!(runner_daemon::repo::session::get_row_tolerant(
            &core.db.get().unwrap(),
            "c-cancel"
        )
        .unwrap()
        .unwrap()
        .archived_at
        .is_some());

        // 3. Accepted worktree fallback unarchives to main checkout, then resumes once.
        transport.clear_calls();
        let wt_item = item_by_id(&visual, "c-wt");
        host.update(&mut visual, |root, window, cx| {
            root.settings_page
                .archived
                .clone()
                .unwrap()
                .update(cx, |p, cx| p.restore(wt_item, window, cx));
        })
        .unwrap();
        wait_for(&mut visual, "c-wt fallback button visible", |visual| {
            visual.debug_bounds("RESTORE_IN_MAIN_BUTTON").is_some()
        });
        assert_eq!(
            transport.calls(),
            vec![RestoreRpc::UnarchiveChat {
                id: "c-wt".into(),
                restore_in_main: false,
            }]
        );
        let fallback_btn = visual.debug_bounds("RESTORE_IN_MAIN_BUTTON").unwrap();
        visual.simulate_click(fallback_btn.center(), Modifiers::default());
        wait_for(
            &mut visual,
            "c-wt unarchived and resumed after fallback",
            |visual| {
                host.read_with(visual, |root, cx| {
                    let s = root.app_store.read(cx);
                    s.refresh_idle()
                        && !root.chat_lifecycle.has_transition("c-wt")
                        && s.sessions.iter().any(|entry| {
                            entry.session_id == "c-wt" && entry.status == SessionStatus::Running
                        })
                })
                .unwrap()
            },
        );
        assert_eq!(
            transport.calls(),
            vec![
                RestoreRpc::UnarchiveChat {
                    id: "c-wt".into(),
                    restore_in_main: false,
                },
                RestoreRpc::UnarchiveChat {
                    id: "c-wt".into(),
                    restore_in_main: true,
                },
                RestoreRpc::ResumeChat {
                    id: "c-wt".into(),
                    restore_in_main: false,
                },
            ]
        );
        let wt_row =
            runner_daemon::repo::session::get_row_tolerant(&core.db.get().unwrap(), "c-wt")
                .unwrap()
                .unwrap();
        assert_eq!(
            runner_core::app_paths::normalize_checkout_path(std::path::Path::new(
                wt_row.cwd.as_deref().unwrap()
            )),
            runner_core::app_paths::normalize_checkout_path(&repo.join("apps/web"))
        );
        assert_eq!(wt_row.agent_session_key.as_deref(), Some("key-wt"));

        // 4. Mission restore never triggers a chat resume.
        transport.clear_calls();
        let mission_item = item_by_id(&visual, "m-ok");
        host.update(&mut visual, |root, window, cx| {
            root.settings_page
                .archived
                .clone()
                .unwrap()
                .update(cx, |p, cx| p.restore(mission_item, window, cx));
        })
        .unwrap();
        wait_for(&mut visual, "m-ok restored without resume", |visual| {
            host.read_with(visual, |root, cx| {
                root.app_store.read(cx).refresh_idle()
                    && runner_daemon::repo::mission::get(&core.db.get().unwrap(), "m-ok")
                        .unwrap()
                        .unwrap()
                        .archived_at
                        .is_none()
            })
            .unwrap()
        });
        assert_eq!(
            transport.calls(),
            vec![RestoreRpc::UnarchiveMission {
                id: "m-ok".into(),
                restore_in_main: false,
            }]
        );

        // 5. Normal resume eligibility: shell rows and already-running chats never dispatch session_resume.
        transport.clear_calls();
        let shell_item = item_by_id(&visual, "c-shell");
        let running_item = item_by_id(&visual, "c-running");
        host.update(&mut visual, |root, window, cx| {
            let archived = root.settings_page.archived.clone().unwrap();
            archived.update(cx, |p, cx| p.restore(shell_item, window, cx));
            archived.update(cx, |p, cx| p.restore(running_item, window, cx));
        })
        .unwrap();
        wait_for(
            &mut visual,
            "shell and already-running rows unarchived cleanly",
            |visual| {
                host.read_with(visual, |root, cx| {
                    pane.read(cx).restoring.is_empty()
                        && root.app_store.read(cx).refresh_idle()
                        && !root.chat_lifecycle.has_transition("c-shell")
                        && !root.chat_lifecycle.has_transition("c-running")
                        && runner_daemon::repo::session::get_row_tolerant(
                            &core.db.get().unwrap(),
                            "c-shell",
                        )
                        .unwrap()
                        .unwrap()
                        .archived_at
                        .is_none()
                        && runner_daemon::repo::session::get_row_tolerant(
                            &core.db.get().unwrap(),
                            "c-running",
                        )
                        .unwrap()
                        .unwrap()
                        .archived_at
                        .is_none()
                })
                .unwrap()
            },
        );
        assert!(
            !transport
                .calls()
                .iter()
                .any(|call| matches!(call, RestoreRpc::ResumeChat { .. })),
            "shell and already-running rows must not dispatch session_resume: {:?}",
            transport.calls()
        );
        host.read_with(&visual, |root, _| {
            assert!(
                root.toasts.active().is_none(),
                "skipping already-running/shell resume must not show an error toast"
            );
        })
        .unwrap();
    }

    #[test]
    fn failed_resume_after_restore_keeps_chat_unarchived_surfaces_error_and_allows_retry() {
        use crate::surfaces::agent_recovery::RecoveryAction;
        use crate::surfaces::front_page::FrontPageTarget;
        use crate::toast::ToastTone;
        use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};
        use runner_core::protocol::{ClientError, Runtime, RuntimeVersionGate};

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::Builder::new()
            .prefix("1933-resume-failure-")
            .tempdir()
            .unwrap();
        let project_dir = temp.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();

        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |store, _| store.test_core.clone());
        let transport = std::sync::Arc::new(ControlledRestoreTransport::new(core.clone()));
        transport.set_resume_behavior(ResumeBehavior::Fail(ClientError::msg(
            "binary codex not found",
        )));
        store.update(&mut cx, |store, _| {
            store.client = runner_core::protocol::DaemonClient::new(transport.clone());
        });

        let project = runner_daemon::repo::project::create(
            &core.db.get().unwrap(),
            "RetryProject",
            Some(&project_dir.to_string_lossy()),
        )
        .unwrap();
        core.db
            .get()
            .unwrap()
            .execute(
                "INSERT INTO sessions(id,title,status,agent_runtime,agent_command,agent_session_key,project_id,cwd,archived_at)
                 VALUES ('c-retry','Retry chat','stopped','codex','codex','saved-conv-retry',?1,?2,'2026-12-30T01:00:00Z'),
                        ('c-gated','Gated chat','stopped','codex','codex','saved-conv-gated',?1,?2,'2026-12-30T01:01:00Z')",
                [project.id.as_str(), project_dir.to_string_lossy().as_ref()],
            )
            .unwrap();

        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "resume-failure-host".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.enter_settings_route(Some("archived"), window, cx);
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1200.), px(900.)));

        let pane = host
            .read_with(&visual, |root, _| {
                root.settings_page.archived.clone().unwrap()
            })
            .unwrap();
        wait_for(
            &mut visual,
            "c-retry and c-gated loaded in Archived",
            |visual| {
                visual.debug_bounds("ARCHIVED_RESTORE:c-retry").is_some()
                    && visual.debug_bounds("ARCHIVED_RESTORE:c-gated").is_some()
            },
        );

        // 1. Restore c-retry while resume fails: stays unarchived, error toast is visible, store refreshes for retry.
        let restore_btn = visual.debug_bounds("ARCHIVED_RESTORE:c-retry").unwrap();
        visual.simulate_click(restore_btn.center(), Modifiers::default());
        wait_for(
            &mut visual,
            "c-retry unarchived with visible resume error",
            |visual| {
                host.read_with(visual, |root, cx| {
                    let s = root.app_store.read(cx);
                    s.refresh_idle()
                        && !root.chat_lifecycle.has_transition("c-retry")
                        && root.toasts.active().is_some_and(|toast| {
                            toast.tone == ToastTone::Error
                                && toast.message.contains("binary codex not found")
                        })
                        && s.sessions.iter().any(|entry| {
                            entry.session_id == "c-retry"
                                && entry.status == SessionStatus::Stopped
                                && entry.archived_at.is_none()
                        })
                        && root
                            .tabs
                            .tabs()
                            .iter()
                            .any(|tab| tab.all_session_ids().iter().any(|id| id == "c-retry"))
                })
                .unwrap()
            },
        );
        assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
        pane.read_with(&visual, |p, _| {
            assert!(
                p.error.is_none(),
                "restore succeeded; resume error must stay distinct from restore error"
            );
            assert!(p
                .items
                .as_ref()
                .is_some_and(|items| !items.iter().any(|item| item.id == "c-retry")));
        });
        let row_after_fail =
            runner_daemon::repo::session::get_row_tolerant(&core.db.get().unwrap(), "c-retry")
                .unwrap()
                .unwrap();
        assert!(row_after_fail.archived_at.is_none());
        assert_eq!(row_after_fail.status, SessionStatus::Stopped);
        assert_eq!(
            row_after_fail.agent_session_key.as_deref(),
            Some("saved-conv-retry")
        );

        // 2. Resolve the resume failure, open the restored chat, and retry Resume from the stopped card.
        transport.set_resume_behavior(ResumeBehavior::Succeed);
        host.update(&mut visual, |root, window, cx| {
            root.agent_tasks.minimums.clear();
            root.leave_settings(window, cx);
            let tab_id = root
                .tabs
                .tabs()
                .iter()
                .find(|tab| tab.all_session_ids().iter().any(|id| id == "c-retry"))
                .unwrap()
                .id
                .clone();
            root.set_route(crate::AppRoute::Chat, cx);
            root.activate_tab(&tab_id, window, cx);
        })
        .unwrap();
        wait_for(
            &mut visual,
            "stopped card Resume button visible",
            |visual| visual.debug_bounds("BUTTON:ended-c-retry-resume").is_some(),
        );
        let retry_btn = visual.debug_bounds("BUTTON:ended-c-retry-resume").unwrap();
        visual.simulate_click(retry_btn.center(), Modifiers::default());
        wait_for(&mut visual, "c-retry resumed on retry", |visual| {
            host.read_with(visual, |root, cx| {
                let s = root.app_store.read(cx);
                s.refresh_idle()
                    && s.sessions.iter().any(|entry| {
                        entry.session_id == "c-retry" && entry.status == SessionStatus::Running
                    })
            })
            .unwrap()
        });
        let row_after_retry =
            runner_daemon::repo::session::get_row_tolerant(&core.db.get().unwrap(), "c-retry")
                .unwrap()
                .unwrap();
        assert_eq!(row_after_retry.status, SessionStatus::Running);
        assert_eq!(
            row_after_retry.agent_session_key.as_deref(),
            Some("saved-conv-retry")
        );
        assert_eq!(
            transport.calls(),
            vec![
                RestoreRpc::UnarchiveChat {
                    id: "c-retry".into(),
                    restore_in_main: false,
                },
                RestoreRpc::ResumeChat {
                    id: "c-retry".into(),
                    restore_in_main: false,
                },
                RestoreRpc::ResumeChat {
                    id: "c-retry".into(),
                    restore_in_main: false,
                },
            ]
        );

        // 3. Version-gate failure during auto-resume preserves normal agent recovery state.
        transport.clear_calls();
        let gate = RuntimeVersionGate {
            runtime: Runtime::Codex,
            installed_version: "0.147.0".into(),
            min_version: "0.164.0".into(),
        };
        transport.set_resume_behavior(ResumeBehavior::Fail(ClientError {
            message: "Codex 0.147.0 is older than 0.164.0".into(),
            version_gate: Some(gate.clone()),
            worktree_error: None,
            upload_error: None,
            remote_dispatch: None,
            wsl_settings_hint: false,
        }));
        host.update(&mut visual, |root, window, cx| {
            root.enter_settings_route(Some("archived"), window, cx);
        })
        .unwrap();
        wait_for(&mut visual, "c-gated restore button visible", |visual| {
            visual.debug_bounds("ARCHIVED_RESTORE:c-gated").is_some()
        });
        let gated_btn = visual.debug_bounds("ARCHIVED_RESTORE:c-gated").unwrap();
        visual.simulate_click(gated_btn.center(), Modifiers::default());
        wait_for(
            &mut visual,
            "c-gated unarchived and version gate recorded",
            |visual| {
                host.read_with(visual, |root, cx| {
                    let s = root.app_store.read(cx);
                    s.refresh_idle()
                        && !root.chat_lifecycle.has_transition("c-gated")
                        && root
                            .agent_tasks
                            .gates
                            .get(&(FrontPageTarget::Local, "c-gated".into()))
                            .is_some_and(|recorded| {
                                recorded.gate == gate && recorded.action == RecoveryAction::Resume
                            })
                })
                .unwrap()
            },
        );
        host.update(&mut visual, |root, window, cx| {
            root.leave_settings(window, cx);
            let tab_id = root
                .tabs
                .tabs()
                .iter()
                .find(|tab| tab.all_session_ids().iter().any(|id| id == "c-gated"))
                .unwrap()
                .id
                .clone();
            root.set_route(crate::AppRoute::Chat, cx);
            root.activate_tab(&tab_id, window, cx);
        })
        .unwrap();
        wait_for(
            &mut visual,
            "agent recovery overlay visible for c-gated",
            |visual| {
                visual
                    .debug_bounds("AGENT_RECOVERY_UPDATE:c-gated")
                    .is_some()
            },
        );
    }
}
