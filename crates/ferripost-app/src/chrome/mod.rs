//! Window chrome, navigation, commands, AI status, toasts and pane resizing.

//!
//! Shared color aliases and corner radii. The Paper theme uses square corners.

pub mod ai_status;
pub mod command_bar;
pub mod folder_tree;
pub mod pane_frame;
pub mod sidebar;
pub mod toast;
pub mod top_bar;

pub use ai_status::{AiHealth, AiStatus, AiStatusTone, AiStatusView, ai_status_view};
pub use command_bar::{CommandBar, CommandBarMode, Mbox};
pub use folder_tree::{FolderEntry, FolderTree};
pub use pane_frame::{
    COLLAPSE_DRAG, DragEnd, MIN_CONTENT, PaneDrag, PaneId, PaneInput, PaneLayout, PaneOutput,
    PaneSide, SIDEBAR_COLLAPSED, SIDEBAR_OPEN, STRIP_WIDTH, clamp_pane_width, key_step_width,
    layout_panes, pane_resize_handle, pane_strip,
};
pub use sidebar::{NavId, Sidebar, SidebarItem};
pub use toast::{
    Countdown, INFO_TOAST_MS, RESHOW_FRESH_MS, Toast, ToastAction, ToastKind, ToastQueue,
    remaining_fraction, seconds_left, show_ferris_eyes, swap_to_done, toast_alive, toast_host,
};
pub use top_bar::TopBar;

use crate::theme::Theme;

/// `--r-control`: 8 px, or 0 px in the square (Paper) theme.
pub fn control_radius(theme: Theme) -> f32 {
    if theme == Theme::Paper { 0. } else { 8. }
}

/// `--r-card`: 12 px, or 0 px in the square (Paper) theme.
pub fn card_radius(theme: Theme) -> f32 {
    if theme == Theme::Paper { 0. } else { 12. }
}

/// The type scale of `tokens.css` (at text-size scale 1) with a 13 px
/// readability floor (`MIN_FONT`).
pub mod font_size {
    pub const MIN_FONT: f32 = 13.;
    pub const XS: f32 = 13.;
    pub const SM: f32 = 13.;
    pub const MD: f32 = 14.;
    pub const BASE: f32 = 15.;
    pub const LG: f32 = 17.;
    pub const XL: f32 = 21.;

    pub fn scaled(base: f32, scale: f32) -> f32 {
        (base * scale).max(MIN_FONT)
    }
}
