//! Search, command palette, keyboard help, category overrides and empty states.

pub(crate) mod card;
pub mod folder_menu;
pub mod help_overlay;
pub mod override_menu;
pub mod palette;
pub mod palette_router;
pub mod sheet_empty;
pub mod template_menu;
pub mod time_menu;
pub mod unsubscribe_dialog;

pub use folder_menu::FolderMenu;
pub use help_overlay::HelpOverlay;
pub use override_menu::{
    AiCategory, OVERRIDE_OPTIONS, OverrideEvent, OverrideMenu, OverrideOption,
    move_override_selection, override_option_for_key,
};
pub(crate) use palette::PaletteAction;
pub use palette::{PaletteEntry, PaletteSection, PaperPalette, SearchHit};
pub use palette_router::{
    MailboxKind, PaletteCommand, PaletteQueryRoute, PaletteSelection, reconcile_palette_selection,
    route_palette_query, searchable,
};
pub use sheet_empty::sheet_empty;
pub use template_menu::TemplateMenu;
pub use time_menu::{TimeMenu, TimeMenuEvent};
pub use unsubscribe_dialog::UnsubscribeDialog;
