pub mod agent_status;
pub mod avatar;
pub mod button;
pub mod copy_value_button;
pub mod duplicate_subject_overlay;
pub mod field;
pub mod file_drop;
pub mod list;
pub(crate) mod markdown;
pub mod menu;
pub mod model_field;
pub mod overlay;
pub mod resize;
pub mod scrollbar;
pub mod select;
pub mod session_control;
pub mod session_overlay;
pub mod settings;
pub mod surfaces;
pub mod toggle;
pub mod tooltip;
pub mod work_card;
pub mod workspace_header;

use gpui::{Pixels, Window};

pub(crate) fn app_zoom(window: &Window) -> f32 {
    zoom_from_rem_size(window.rem_size())
}

fn zoom_from_rem_size(rem_size: Pixels) -> f32 {
    f32::from(rem_size) / 16.
}

pub use avatar::{avatar_bg, cells_for_seed, hue_for_seed, AvatarHue, RoleAvatar};
pub use button::{
    focus_ring, focus_ring_with_offset, Button, ButtonSize, ButtonVariant, IconButton,
    IconButtonSize, PressHandler,
};
pub use copy_value_button::CopyValueButton;
pub use duplicate_subject_overlay::{DuplicateSubjectKind, DuplicateSubjectOverlay};
pub use field::{
    effective_working_dir, working_dir_placeholder, working_dir_text_field, BrowseField, Field,
    FieldError, FieldValidation, Label, TextField, TextFieldKind, WorkingDirField,
};
pub use file_drop::file_drop_target;
pub use list::{
    clamp_page, count_label, page_window, EmptyStateCard, PageHandler, PageWindowItem, Pager,
    PaginatedListPage, SearchHandler, SearchInput, DEFAULT_PAGE_SIZE,
};
pub use menu::{
    ContextMenu, MenuAction, MenuItem, MenuKey, MenuState, MenuTriggerLabel, PopoverMenu,
};
pub use model_field::ModelField;
pub use overlay::{ConfirmDialog, ConfirmDialogState, Drawer, Modal, OverlayWidth};
pub use scrollbar::{
    app_scrollbar_gutter, terminal_scrollbar_gutter, viewer_bottom_clearance,
    viewer_corner_clearance, viewer_horizontal_scrollbar_gutter, viewer_right_inset, Scrollbar,
    ScrollbarKind, ScrollbarLanes, ScrollbarMetrics,
};
pub use select::{
    runtime_select_options, RuntimeSelect, SelectHandler, SelectLeading, SelectOption, SelectState,
    StyledSelect,
};
pub use session_control::{SessionControl, SessionControlKind, SessionControlVariant};
pub use session_overlay::{SessionOverlay, SessionOverlayKind};
pub use settings::{
    PaneHeader, SegmentHandler, SegmentOption, SegmentedControl, SettingsCard, SettingsHeader,
    SettingsRow, StepHandler, Stepper,
};
pub use surfaces::{
    inset_banner_stack, pill, status_badge, tone_surface_bg, tone_surface_border,
    workspace_banner_stack, Badge, Card, InlineAlert, RuntimeBadge, Tone, WorkspaceBanner,
};
pub use toggle::{Toggle, ToggleHandler};
pub use tooltip::Tooltip;
#[cfg(any(windows, target_os = "linux"))]
pub use workspace_header::CAPTION_BUTTON_WIDTH;
pub use workspace_header::{WorkspaceHeader, WORKSPACE_HEADER_HEIGHT};

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::zoom_from_rem_size;

    #[test]
    fn app_zoom_tracks_the_window_rem_size() {
        assert_eq!(zoom_from_rem_size(px(12.8)), 0.8);
        assert_eq!(zoom_from_rem_size(px(16.)), 1.);
        assert_eq!(zoom_from_rem_size(px(24.)), 1.5);
    }
}
