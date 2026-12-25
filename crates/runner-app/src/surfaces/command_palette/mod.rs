mod catalog;
mod render;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use gpui::{
    point, px, App, Context, Entity, FocusHandle, KeyDownEvent, ScrollHandle, Subscription,
    WeakEntity, Window, WindowAppearance,
};
use runner_app::ui::TextField;

use crate::app_settings::{record_palette_recent, TERMINAL_FONT_SIZE_DEFAULT};
use crate::theme::{ThemeIntent, ThemeVariant};
use crate::*;

pub(crate) use catalog::PaletteScope;
use catalog::{
    build_visible_palette, local_search_items, remote_search_items, root_command_items,
    settings_items, switch_computer_items, switch_theme_items, ActiveScopes, PaletteDestination,
    PaletteItem, RootCatalogContext, VisiblePalette,
};

#[derive(Clone, Debug)]
pub(crate) struct PaletteShellContext {
    pub(crate) right_sidebar: crate::surfaces::side_panel::RightSidebarAvailability,
    pub(crate) pin_state: Option<bool>,
    pub(crate) shown_computer: String,
    pub(crate) this_computer: String,
    pub(crate) this_computer_glyph: &'static str,
    pub(crate) reconnect_computer: Option<String>,
    pub(crate) signed_in: bool,
    pub(crate) switch_all_hosts: Option<crate::surfaces::remote_client::SwitchAllHostsEntry>,
    pub(crate) switch_computer_entries: Vec<crate::surfaces::remote_client::SwitchComputerEntry>,
}

impl Default for PaletteShellContext {
    fn default() -> Self {
        Self {
            right_sidebar: Default::default(),
            pin_state: None,
            shown_computer: String::new(),
            this_computer: String::new(),
            this_computer_glyph: "laptop.svg",
            reconnect_computer: None,
            signed_in: false,
            switch_all_hosts: None,
            switch_computer_entries: Vec::new(),
        }
    }
}

fn visible_update_info(cx: &App) -> (bool, Option<String>) {
    cx.try_global::<GlobalUpdater>()
        .and_then(|updater| crate::surfaces::update_ui::visible_update_state(updater.0.read(cx)))
        .map_or((false, None), |state| {
            let version = state.info().map(|info| info.version().to_owned());
            (true, version)
        })
}

fn ready_update_version(cx: &App) -> Option<String> {
    cx.try_global::<GlobalUpdater>()
        .and_then(|updater| crate::surfaces::update_ui::visible_update_state(updater.0.read(cx)))
        .and_then(|state| match state {
            runner_app::updater::UpdateState::Ready { info, .. } => Some(info.version().to_owned()),
            _ => None,
        })
}

pub(crate) struct CommandPaletteState {
    shell: WeakEntity<NativeRoot>,
    app_store: Entity<AppStore>,
    input: Entity<TextField>,
    input_focus: FocusHandle,
    scope: PaletteScope,
    direct_entry: bool,
    active_scopes: ActiveScopes,
    persisted_theme: ThemeVariant,
    query: String,
    items: Vec<PaletteItem>,
    active_index: usize,
    list_scroll: ScrollHandle,
    open: bool,
    selection_epoch: u64,
    input_sync_epoch: u64,
    previous_focus: Option<FocusHandle>,
    remote_data: Option<(
        Option<runner_core::companion::Overview>,
        crate::surfaces::front_page::FrontPageClient,
    )>,
    shell_context: PaletteShellContext,
    _input_subscription: Subscription,
}

impl CommandPaletteState {
    pub(crate) fn set_shell_context(
        &mut self,
        context: PaletteShellContext,
        cx: &mut Context<Self>,
    ) {
        self.shell_context = context;
        if self.open {
            self.locale_changed(cx);
        }
    }

    pub(crate) fn set_remote_data(
        &mut self,
        data: Option<(
            Option<runner_core::companion::Overview>,
            crate::surfaces::front_page::FrontPageClient,
        )>,
        cx: &mut Context<Self>,
    ) {
        self.remote_data = data;
        if self.open && self.remote_data.is_some() {
            self.locale_changed(cx);
        }
    }

    pub(crate) fn close_for_target_change(&mut self, cx: &mut Context<Self>) {
        self.selection_epoch = self.selection_epoch.wrapping_add(1);
        self.input_sync_epoch = self.input_sync_epoch.wrapping_add(1);
        self.clear_theme_preview(cx);
        self.open = false;
        self.previous_focus = None;
        self.remote_data = None;
        cx.notify();
    }

    pub(crate) fn dismiss_without_focus(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.selection_epoch = self.selection_epoch.wrapping_add(1);
        self.input_sync_epoch = self.input_sync_epoch.wrapping_add(1);
        self.clear_theme_preview(cx);
        self.open = false;
        self.previous_focus = None;
        cx.notify();
    }

    pub(crate) fn new(
        shell: WeakEntity<NativeRoot>,
        app_store: Entity<AppStore>,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette = cx.entity();
        let input = cx.new(move |input_cx| {
            let key_palette = palette.clone();
            let mut input = TextField::new(
                input_cx.focus_handle(),
                "",
                crate::i18n::message(PaletteScope::Root.placeholder_key()),
                false,
            )
            .text_size(theme::text_title())
            .key_interceptor(Rc::new(move |event, window, cx| {
                key_palette.update(cx, |palette, palette_cx| {
                    palette.on_input_key_down(event, window, palette_cx)
                })
            }));
            input.set_bare(true, input_cx);
            input.set_right_padding(0., input_cx);
            input
        });
        let input_focus = input.read(cx).focus_handle();
        let input_subscription = cx.observe(&input, |this, input, cx| {
            let query = input.read(cx).text().to_owned();
            if query == this.query {
                return;
            }
            this.query = query;
            this.active_index = 0;
            this.list_scroll.set_offset(point(px(0.), px(0.)));
            if this.open && this.scope == PaletteScope::SwitchTheme {
                this.sync_theme_preview(cx);
            }
            cx.notify();
        });
        Self {
            shell,
            app_store,
            input,
            input_focus,
            scope: PaletteScope::Root,
            direct_entry: false,
            active_scopes: ActiveScopes::default(),
            persisted_theme: theme::active_variant(),
            query: String::new(),
            items: Vec::new(),
            active_index: 0,
            list_scroll: ScrollHandle::new(),
            open: false,
            selection_epoch: 0,
            input_sync_epoch: 0,
            previous_focus: None,
            remote_data: None,
            shell_context: PaletteShellContext::default(),
            _input_subscription: input_subscription,
        }
    }

    pub(crate) fn locale_changed(&mut self, cx: &mut Context<Self>) {
        let selected = self
            .visible_palette(cx)
            .get(self.active_index)
            .map(|item| item.destination.clone());
        let scope = self.scope;
        self.input.update(cx, |input, input_cx| {
            input.set_placeholder(crate::i18n::message(scope.placeholder_key()), input_cx);
        });
        self.items = self.build_scope_items(cx.entity_id(), cx);
        let visible = self.visible_palette(cx);
        self.active_index = selected
            .and_then(|selected| visible.position(|item| item.destination == selected))
            .unwrap_or(0);
        cx.notify();
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn is_open_in(&self, scope: PaletteScope) -> bool {
        self.open && self.scope == scope
    }

    pub(crate) fn right_sidebar_availability(
        &self,
    ) -> crate::surfaces::side_panel::RightSidebarAvailability {
        self.shell_context.right_sidebar
    }

    pub(crate) fn pin_state(&self) -> Option<bool> {
        self.shell_context.pin_state
    }

    #[cfg(test)]
    pub(crate) fn scope(&self) -> PaletteScope {
        self.scope
    }

    #[cfg(test)]
    pub(crate) fn contains_item(&self, id: &str) -> bool {
        self.items.iter().any(|item| item.id == id)
    }

    #[cfg(test)]
    pub(crate) fn item_label_for_test(&self, id: &str) -> Option<String> {
        self.items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.label.to_string())
    }

    #[cfg(test)]
    pub(crate) fn item_shortcut_for_test(&self, id: &str) -> Option<String> {
        self.items
            .iter()
            .find(|item| item.id == id)
            .and_then(|item| item.shortcut.clone())
    }

    #[cfg(test)]
    pub(crate) fn query_for_test(&self) -> &str {
        &self.query
    }

    #[cfg(test)]
    pub(crate) fn input_focused_for_test(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle().is_focused(window)
    }

    pub(crate) fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_in(PaletteScope::Root, false, window, cx);
    }

    pub(crate) fn open_search_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_in(PaletteScope::Search, true, window, cx);
    }

    pub(crate) fn open_switch_computer_direct(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_in(PaletteScope::SwitchComputer, true, window, cx);
    }

    fn resolved_persisted_theme(&self, window: &Window, cx: &App) -> ThemeVariant {
        let settings = &self.app_store.read(cx).settings;
        let system_is_light = matches!(
            window.appearance(),
            WindowAppearance::Light | WindowAppearance::VibrantLight
        );
        theme::resolve_variant(
            settings.app_theme,
            system_is_light,
            settings.light_app_theme,
            settings.dark_app_theme,
        )
    }

    fn defer_input_reset_for_scope(
        &mut self,
        scope: PaletteScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input_sync_epoch = self.input_sync_epoch.wrapping_add(1);
        let sync_epoch = self.input_sync_epoch;
        let palette = cx.weak_entity();
        let input = self.input.clone();
        // Push/pop can run inside `TextField`'s key interceptor while `input` is already borrowed.
        window.defer(cx, move |_, cx| {
            let current = palette
                .upgrade()
                .is_some_and(|palette| palette.read(cx).input_sync_epoch == sync_epoch);
            if !current {
                return;
            }
            input.update(cx, |input, input_cx| {
                input.set_placeholder(crate::i18n::message(scope.placeholder_key()), input_cx);
                input.reset("", input_cx);
            });
        });
    }

    pub(crate) fn open_in(
        &mut self,
        scope: PaletteScope,
        direct_entry: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open {
            return;
        }
        self.selection_epoch = self.selection_epoch.wrapping_add(1);
        self.input_sync_epoch = self.input_sync_epoch.wrapping_add(1);
        self.previous_focus = window.focused(cx);
        self.active_scopes = ActiveScopes::from_contexts(&window.context_stack());
        self.persisted_theme = self.resolved_persisted_theme(window, cx);
        self.scope = scope;
        self.direct_entry = direct_entry;
        self.query.clear();
        self.items = self.build_scope_items(cx.entity_id(), cx);
        self.active_index = self.initial_active_index(cx);
        self.list_scroll.set_offset(point(px(0.), px(0.)));
        if self.active_index > 0 {
            self.scroll_active_into_view(cx);
        }
        self.input.update(cx, |input, input_cx| {
            input.set_placeholder(crate::i18n::message(scope.placeholder_key()), input_cx);
            input.reset("", input_cx);
        });
        self.open = true;
        self.input_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn push_scope(
        &mut self,
        scope: PaletteScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_theme_preview(cx);
        if scope == PaletteScope::SwitchTheme {
            self.persisted_theme = self.resolved_persisted_theme(window, cx);
        }
        if scope == PaletteScope::SwitchComputer {
            let shell = self.shell.clone();
            window.defer(cx, move |_, cx| {
                let _ = shell.update(cx, |root, root_cx| {
                    root.remote_client.refresh_computers(root_cx);
                });
            });
        }
        self.scope = scope;
        self.direct_entry = false;
        self.query.clear();
        self.items = self.build_scope_items(cx.entity_id(), cx);
        self.active_index = self.initial_active_index(cx);
        self.list_scroll.set_offset(point(px(0.), px(0.)));
        if self.active_index > 0 {
            self.scroll_active_into_view(cx);
        }
        self.defer_input_reset_for_scope(scope, window, cx);
        self.input_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn pop_to_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scope == PaletteScope::Root {
            return;
        }
        self.clear_theme_preview(cx);
        self.scope = PaletteScope::Root;
        self.direct_entry = false;
        self.query.clear();
        self.items = self.build_scope_items(cx.entity_id(), cx);
        self.active_index = 0;
        self.list_scroll.set_offset(point(px(0.), px(0.)));
        self.defer_input_reset_for_scope(PaletteScope::Root, window, cx);
        self.input_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.selection_epoch = self.selection_epoch.wrapping_add(1);
        self.input_sync_epoch = self.input_sync_epoch.wrapping_add(1);
        self.clear_theme_preview(cx);
        self.open = false;
        if let Some(focus) = self.previous_focus.take() {
            focus.focus(window, cx);
        }
        cx.notify();
    }

    fn initial_active_index(&self, cx: &App) -> usize {
        match self.scope {
            PaletteScope::SwitchTheme => {
                let target = self.persisted_theme;
                self.visible_palette(cx)
                    .position(|item| item.destination.theme_variant() == Some(target))
                    .unwrap_or(0)
            }
            PaletteScope::SwitchComputer => self
                .visible_palette(cx)
                .position(|item| item.is_checked)
                .unwrap_or(0),
            _ => 0,
        }
    }

    fn build_scope_items(&self, owner: gpui::EntityId, cx: &App) -> Vec<PaletteItem> {
        let store = self.app_store.read(cx);
        match self.scope {
            PaletteScope::Root => {
                let (update_visible, update_version) = if self.remote_data.is_none() {
                    visible_update_info(cx)
                } else {
                    (false, None)
                };
                let remote_client = self.remote_data.as_ref().map(|(_, client)| client);
                root_command_items(&RootCatalogContext {
                    settings: &store.settings,
                    active_scopes: self.active_scopes,
                    active_variant: self.persisted_theme,
                    command_status: if self.remote_data.is_none() {
                        store.runner_command_status()
                    } else {
                        None
                    },
                    update_visible,
                    update_version,
                    remote_client,
                    right_sidebar: self.shell_context.right_sidebar,
                    pin_state: self.shell_context.pin_state,
                    shown_computer: self.shell_context.shown_computer.clone(),
                    this_computer: self.shell_context.this_computer.clone(),
                    this_computer_glyph: self.shell_context.this_computer_glyph,
                    reconnect_computer: self.shell_context.reconnect_computer.clone(),
                })
            }
            PaletteScope::Search => {
                if let Some((overview, _)) = &self.remote_data {
                    overview
                        .as_ref()
                        .map(remote_search_items)
                        .unwrap_or_default()
                } else {
                    local_search_items(
                        &store.missions,
                        &store.sessions,
                        &store.roles,
                        &store.crews,
                        &store.projects,
                    )
                }
            }
            PaletteScope::SwitchComputer => switch_computer_items(
                self.shell_context.signed_in,
                self.shell_context.switch_all_hosts.as_ref(),
                &self.shell_context.switch_computer_entries,
            ),
            PaletteScope::SwitchTheme => switch_theme_items(
                &store.settings,
                self.persisted_theme,
                store.theme_preview_for(owner),
            ),
            PaletteScope::Settings => {
                let ready_version = ready_update_version(cx);
                settings_items(ready_version.as_deref())
            }
        }
    }

    fn remote_computer(&self) -> Option<&str> {
        self.remote_data
            .as_ref()
            .and_then(|(_, client)| match &client.target {
                crate::surfaces::front_page::FrontPageTarget::Remote { computer, .. } => {
                    Some(computer.as_str())
                }
                crate::surfaces::front_page::FrontPageTarget::Local => None,
            })
    }

    fn resolved_persisted_theme_fallback(&self, cx: &App) -> ThemeVariant {
        let settings = &self.app_store.read(cx).settings;
        theme::resolve_variant(
            settings.app_theme,
            self.persisted_theme.is_light(),
            settings.light_app_theme,
            settings.dark_app_theme,
        )
    }

    pub(super) fn visible_palette(&self, cx: &App) -> VisiblePalette {
        let store = self.app_store.read(cx);
        let recents: &[String] = match self.scope {
            PaletteScope::Root => &store.settings.palette_recent_commands,
            PaletteScope::Search => store
                .settings
                .palette_recent_places_for(self.remote_computer()),
            _ => &[],
        };
        build_visible_palette(&self.items, &self.query, recents)
    }

    fn set_theme_preview(&mut self, preview: Option<ThemeVariant>, cx: &mut Context<Self>) {
        let owner = cx.entity_id();
        let changed = self.app_store.update(cx, |store, store_cx| {
            store.set_theme_preview(owner, preview, store_cx)
        });
        if !changed {
            return;
        }
        let target = preview.unwrap_or_else(|| self.resolved_persisted_theme_fallback(cx));
        let previous = theme::active_variant();
        if previous != target {
            theme::set_active_variant(target);
            self.app_store.update(cx, |store, store_cx| {
                store.theme_changed(previous, store_cx)
            });
        }
        let palette =
            crate::surfaces::app_shell::terminal_style_for(&self.app_store.read(cx).settings, cx)
                .palette;
        self.app_store.read(cx).bridge.set_palette(palette);
        if self.scope == PaletteScope::SwitchTheme {
            self.items = self.build_scope_items(cx.entity_id(), cx);
        }
        cx.refresh_windows();
    }

    fn clear_theme_preview(&mut self, cx: &mut Context<Self>) {
        self.set_theme_preview(None, cx);
    }

    fn sync_theme_preview(&mut self, cx: &mut Context<Self>) {
        if self.scope != PaletteScope::SwitchTheme {
            return;
        }
        let highlighted = self
            .visible_palette(cx)
            .get(self.active_index)
            .and_then(|item| item.destination.theme_variant());
        let preview = highlighted.filter(|variant| *variant != self.persisted_theme);
        self.set_theme_preview(preview, cx);
    }

    fn on_input_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.keystroke.key == "escape" {
            if self.scope == PaletteScope::Root
                || (matches!(
                    self.scope,
                    PaletteScope::Search | PaletteScope::SwitchComputer
                ) && self.direct_entry)
            {
                self.dismiss(window, cx);
            } else {
                self.pop_to_root(window, cx);
            }
            return true;
        }
        if event.keystroke.key == "backspace"
            && self.scope != PaletteScope::Root
            && self.query.is_empty()
            && !(event.keystroke.modifiers.platform
                || event.keystroke.modifiers.control
                || event.keystroke.modifiers.alt
                || event.keystroke.modifiers.function)
        {
            self.pop_to_root(window, cx);
            return true;
        }
        let visible = self.visible_palette(cx);
        let filtered_len = visible.len();
        if filtered_len == 0 {
            return false;
        }
        match event.keystroke.key.as_str() {
            "down" => {
                self.active_index = (self.active_index + 1) % filtered_len;
                self.list_scroll
                    .scroll_to_item(visible.scroll_child_index(self.active_index));
                if self.scope == PaletteScope::SwitchTheme {
                    self.sync_theme_preview(cx);
                }
                cx.notify();
                true
            }
            "up" => {
                self.active_index = (self.active_index + filtered_len - 1) % filtered_len;
                self.list_scroll
                    .scroll_to_item(visible.scroll_child_index(self.active_index));
                if self.scope == PaletteScope::SwitchTheme {
                    self.sync_theme_preview(cx);
                }
                cx.notify();
                true
            }
            "enter" => {
                self.select(
                    self.active_index,
                    event.keystroke.modifiers.shift,
                    window,
                    cx,
                );
                true
            }
            _ => false,
        }
    }

    fn scroll_active_into_view(&self, cx: &App) {
        let visible = self.visible_palette(cx);
        if !visible.is_empty() {
            let clamped = self.active_index.min(visible.len().saturating_sub(1));
            self.list_scroll
                .scroll_to_item(visible.scroll_child_index(clamped));
        }
    }

    fn record_recent_in_store(
        app_store: &Entity<AppStore>,
        remote_computer: Option<&str>,
        destination: &PaletteDestination,
        recent_key: &str,
        cx: &mut App,
    ) {
        let is_place = matches!(
            destination,
            PaletteDestination::Mission(_)
                | PaletteDestination::Chat(_)
                | PaletteDestination::Role(_)
                | PaletteDestination::Crew(_)
        );
        let key = match destination {
            PaletteDestination::ApplyDarkTheme(_) | PaletteDestination::ApplyLightTheme(_) => {
                "switch-theme"
            }
            PaletteDestination::SettingsPage(_) => "settings",
            PaletteDestination::SelectComputer(_) | PaletteDestination::SelectAllHosts => {
                "switch-computer"
            }
            _ => recent_key,
        };
        if key.is_empty() {
            return;
        }
        app_store.update(cx, |store, store_cx| {
            store.update_settings(
                |settings| {
                    if is_place {
                        if let Some(computer) = remote_computer {
                            record_palette_recent(
                                settings
                                    .palette_recent_remote_places
                                    .entry(computer.to_owned())
                                    .or_default(),
                                key,
                            )
                        } else {
                            record_palette_recent(&mut settings.palette_recent_places, key)
                        }
                    } else {
                        record_palette_recent(&mut settings.palette_recent_commands, key)
                    }
                },
                true,
                store_cx,
            );
        });
    }

    pub(super) fn select(
        &mut self,
        index: usize,
        new_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.visible_palette(cx).get(index).cloned() else {
            return;
        };

        if let PaletteDestination::OpenScope(next_scope) = item.destination {
            let computer = self.remote_computer().map(str::to_owned);
            Self::record_recent_in_store(
                &self.app_store,
                computer.as_deref(),
                &item.destination,
                &item.recent_key,
                cx,
            );
            self.push_scope(next_scope, window, cx);
            return;
        }

        let destination = item.destination;
        let recent_key = item.recent_key;
        let applying_theme = matches!(
            destination,
            PaletteDestination::ApplyDarkTheme(_) | PaletteDestination::ApplyLightTheme(_)
        );

        self.selection_epoch = self.selection_epoch.wrapping_add(1);
        self.input_sync_epoch = self.input_sync_epoch.wrapping_add(1);
        let selection_epoch = self.selection_epoch;
        if applying_theme {
            // Clear the in-memory preview slot without bouncing the active theme before persisting.
            let owner = cx.entity_id();
            self.app_store.update(cx, |store, store_cx| {
                store.set_theme_preview(owner, None, store_cx)
            });
        } else {
            self.clear_theme_preview(cx);
        }
        self.open = false;
        let previous_focus = self.previous_focus.take();
        if let Some(focus) = previous_focus.as_ref() {
            focus.focus(window, cx);
        } else if let Some(shell) = self.shell.upgrade() {
            let root_focus = shell.read(cx).root_focus.clone();
            root_focus.focus(window, cx);
        }

        let expected = self
            .remote_data
            .as_ref()
            .map(|(_, client)| client.target.clone())
            .unwrap_or(crate::surfaces::front_page::FrontPageTarget::Local);
        if !self
            .shell
            .upgrade()
            .is_some_and(|shell| shell.read(cx).front_page_client(cx).target == expected)
        {
            cx.notify();
            return;
        }
        let host_control = matches!(
            destination,
            PaletteDestination::SelectComputer(_)
                | PaletteDestination::SelectAllHosts
                | PaletteDestination::OpenThisComputerSettings(_)
                | PaletteDestination::KeymapAction(
                    catalog::KeymapCommand::ReturnToThisComputer
                        | catalog::KeymapCommand::ReconnectComputer
                )
        );
        if !host_control {
            if let Some((_, client)) = &self.remote_data {
                let current = self.shell.upgrade().is_some_and(|shell| {
                    shell.read(cx).front_page_client(cx).target == client.target && client.valid()
                });
                if !current {
                    cx.notify();
                    return;
                }
            }
        }

        let remote_computer = self.remote_computer().map(str::to_owned);

        if let PaletteDestination::KeymapAction(command) = destination {
            if let Some((_, client)) = &self.remote_data {
                let client = client.clone();
                let shell = self.shell.clone();
                let palette = cx.weak_entity();
                let app_store = self.app_store.clone();
                window.defer(cx, move |window, cx| {
                    if !palette
                        .upgrade()
                        .is_some_and(|palette| palette.read(cx).selection_epoch == selection_epoch)
                    {
                        return;
                    }
                    let valid = shell.upgrade().is_some_and(|shell| {
                        shell.read(cx).front_page_client(cx).target == expected
                            && (host_control || client.valid())
                    });
                    if valid {
                        Self::record_recent_in_store(
                            &app_store,
                            remote_computer.as_deref(),
                            &destination,
                            &recent_key,
                            cx,
                        );
                        match command {
                            catalog::KeymapCommand::ReturnToThisComputer => {
                                if let Some(shell) = shell.upgrade() {
                                    shell.update(cx, |root, root_cx| {
                                        root.return_to_this_computer(window, root_cx);
                                    });
                                }
                            }
                            catalog::KeymapCommand::ReconnectComputer => {
                                if let Some(shell) = shell.upgrade() {
                                    shell.update(cx, |root, root_cx| {
                                        root.remote_client.reconnect_current(root_cx);
                                    });
                                }
                            }
                            _ => window.dispatch_action(command.boxed_action(), cx),
                        }
                    }
                });
            } else {
                Self::record_recent_in_store(&self.app_store, None, &destination, &recent_key, cx);
                window.dispatch_action(command.boxed_action(), cx);
            }
            cx.notify();
            return;
        }

        let recent_destination = destination.clone();
        let defer_navigation = self.remote_data.is_some() || host_control;
        let navigate = move |shell: &mut NativeRoot,
                             window: &mut Window,
                             shell_cx: &mut Context<NativeRoot>| {
            match destination {
                PaletteDestination::OpenScope(_) | PaletteDestination::KeymapAction(_) => true,
                PaletteDestination::NewProject => {
                    shell.open_new_project_inline(true, window, shell_cx);
                    true
                }
                PaletteDestination::SelectAllHosts => {
                    shell.choose_all_hosts(window, shell_cx);
                    true
                }
                PaletteDestination::SelectComputer(computer_id) => {
                    let all_hosts = shell.all_hosts_picker_state(shell_cx);
                    let (_, entries) = shell
                        .remote_client
                        .switch_computer_entries_for(&all_hosts, shell_cx);
                    if let Some(entry) = entries
                        .into_iter()
                        .find(|entry| entry.computer.id == computer_id)
                    {
                        if entry.offline {
                            shell.remote_client.open_offline_computer(
                                entry.computer,
                                new_window,
                                window,
                                shell_cx,
                            );
                        } else {
                            shell.choose_computer(entry.computer, new_window, window, shell_cx);
                        }
                    }
                    true
                }
                PaletteDestination::OpenThisComputerSettings(pane) => {
                    shell.remote_client.ui.picker_open = false;
                    shell.enter_settings_pane(pane, window, shell_cx);
                    shell_cx.notify();
                    true
                }
                PaletteDestination::IncreaseTerminalFontSize => {
                    let next = shell
                        .settings(shell_cx)
                        .terminal_font_size
                        .saturating_add(1);
                    shell.set_terminal_font_size(next, shell_cx);
                    true
                }
                PaletteDestination::DecreaseTerminalFontSize => {
                    let next = shell
                        .settings(shell_cx)
                        .terminal_font_size
                        .saturating_sub(1);
                    shell.set_terminal_font_size(next, shell_cx);
                    true
                }
                PaletteDestination::ResetTerminalFontSize => {
                    shell.set_terminal_font_size(TERMINAL_FONT_SIZE_DEFAULT, shell_cx);
                    true
                }
                PaletteDestination::ToggleLightDarkMode => {
                    let next = if shell.resolved_theme_variant(window, shell_cx).is_light() {
                        ThemeIntent::Dark
                    } else {
                        ThemeIntent::Light
                    };
                    shell.set_theme_intent(next, shell_cx);
                    shell.sync_theme(window, shell_cx);
                    shell_cx.refresh_windows();
                    true
                }
                PaletteDestination::SwitchToDarkMode => {
                    shell.set_theme_intent(ThemeIntent::Dark, shell_cx);
                    shell.sync_theme(window, shell_cx);
                    shell_cx.refresh_windows();
                    true
                }
                PaletteDestination::SwitchToLightMode => {
                    shell.set_theme_intent(ThemeIntent::Light, shell_cx);
                    shell.sync_theme(window, shell_cx);
                    shell_cx.refresh_windows();
                    true
                }
                PaletteDestination::UseSystemMode => {
                    shell.set_theme_intent(ThemeIntent::Auto, shell_cx);
                    shell.sync_theme(window, shell_cx);
                    shell_cx.refresh_windows();
                    true
                }
                #[cfg(target_os = "macos")]
                PaletteDestination::ToggleWindowMaterial => {
                    let next = match shell.settings(shell_cx).window_material {
                        runner_app::appearance::WindowMaterial::Glass => {
                            runner_app::appearance::WindowMaterial::Solid
                        }
                        runner_app::appearance::WindowMaterial::Solid => {
                            runner_app::appearance::WindowMaterial::Glass
                        }
                    };
                    shell.set_window_material(next, shell_cx);
                    true
                }
                PaletteDestination::CheckForUpdates => {
                    crate::surfaces::update_ui::check_for_updates_from_menu(
                        shell, window, shell_cx,
                    );
                    true
                }
                PaletteDestination::ShowUpdate => {
                    shell.show_update_from_keyboard(window, shell_cx);
                    true
                }
                PaletteDestination::InstallRunnerCommand => {
                    shell.install_runner_command(shell_cx);
                    true
                }
                PaletteDestination::UninstallRunnerCommand => {
                    shell.uninstall_runner_command(shell_cx);
                    true
                }
                PaletteDestination::ApplyDarkTheme(dark) => {
                    let current_is_light =
                        shell.resolved_theme_variant(window, shell_cx).is_light();
                    shell.update_app_settings(shell_cx, true, |settings| {
                        let mut changed = false;
                        if settings.dark_app_theme != dark {
                            settings.dark_app_theme = dark;
                            changed = true;
                        }
                        if current_is_light && settings.app_theme != ThemeIntent::Dark {
                            settings.app_theme = ThemeIntent::Dark;
                            changed = true;
                        }
                        changed
                    });
                    shell.sync_theme(window, shell_cx);
                    shell_cx.refresh_windows();
                    shell_cx.notify();
                    true
                }
                PaletteDestination::ApplyLightTheme(light) => {
                    let current_is_light =
                        shell.resolved_theme_variant(window, shell_cx).is_light();
                    shell.update_app_settings(shell_cx, true, |settings| {
                        let mut changed = false;
                        if settings.light_app_theme != light {
                            settings.light_app_theme = light;
                            changed = true;
                        }
                        if !current_is_light && settings.app_theme != ThemeIntent::Light {
                            settings.app_theme = ThemeIntent::Light;
                            changed = true;
                        }
                        changed
                    });
                    shell.sync_theme(window, shell_cx);
                    shell_cx.refresh_windows();
                    shell_cx.notify();
                    true
                }
                PaletteDestination::SettingsPage(pane) => {
                    shell.enter_settings_pane(pane, window, shell_cx);
                    true
                }
                PaletteDestination::Mission(mission_id) => {
                    shell.open_mission(mission_id, window, shell_cx);
                    true
                }
                PaletteDestination::Chat(session_id) => {
                    shell.open_chat_session(&session_id, window, shell_cx)
                }
                PaletteDestination::Role(handle) => {
                    shell.open_role_detail(handle, window, shell_cx);
                    true
                }
                PaletteDestination::Crew(crew_id) => {
                    shell.open_crew_editor(crew_id, window, shell_cx);
                    true
                }
            }
        };

        if defer_navigation {
            let client = self.remote_data.as_ref().map(|(_, client)| client.clone());
            let shell = self.shell.clone();
            let palette = cx.weak_entity();
            let app_store = self.app_store.clone();
            // Remote navigation and host switching refresh or close this palette entity.
            window.defer(cx, move |window, cx| {
                if !palette
                    .upgrade()
                    .is_some_and(|palette| palette.read(cx).selection_epoch == selection_epoch)
                {
                    return;
                }
                let navigated = shell.upgrade().and_then(|shell| {
                    shell.update(cx, |shell, shell_cx| {
                        if shell.front_page_client(shell_cx).target != expected
                            || (!host_control
                                && client.as_ref().is_some_and(|client| !client.valid()))
                        {
                            return None;
                        }
                        Some(navigate(shell, window, shell_cx))
                    })
                });
                match navigated {
                    Some(true) => {
                        Self::record_recent_in_store(
                            &app_store,
                            remote_computer.as_deref(),
                            &recent_destination,
                            &recent_key,
                            cx,
                        );
                    }
                    Some(false) => {
                        let _ = palette.update(cx, |palette, cx| {
                            if palette.selection_epoch != selection_epoch {
                                return;
                            }
                            palette.open = true;
                            palette.previous_focus = previous_focus;
                            palette.input_focus.focus(window, cx);
                            cx.notify();
                        });
                    }
                    None => {}
                }
            });
            cx.notify();
            return;
        }

        let navigated = self.shell.upgrade().is_some_and(|shell| {
            shell.update(cx, |shell, shell_cx| navigate(shell, window, shell_cx))
        });
        if navigated {
            Self::record_recent_in_store(
                &self.app_store,
                None,
                &recent_destination,
                &recent_key,
                cx,
            );
        } else {
            self.open = true;
            self.previous_focus = previous_focus;
            self.input_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn set_active(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.active_index == index {
            return;
        }
        self.active_index = index;
        if self.scope == PaletteScope::SwitchTheme {
            self.sync_theme_preview(cx);
        }
        cx.notify();
    }
}
