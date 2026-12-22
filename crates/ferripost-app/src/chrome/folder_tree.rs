//! Folder navigation shows the unified views on top (multi-account only), below
//! them the folders per account. Spam is always last and dimmed — it never
//! belongs to the shared inbox; only those who open it deliberately see it.

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, App, Entity, IntoElement, SharedString, div, prelude::*, px, rgb};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::chrome::sidebar::{Sidebar, SidebarEvent, tooltip_for};
use crate::theme::{Palette, Theme};

/// The role of a folder (`FolderListItem['role']`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FolderRole {
    Inbox,
    Sent,
    Archive,
    Junk,
    Other,
}

impl FolderRole {
    /// The localized label for the fixed roles (`ROLE_LABEL`); user folders
    /// use their own name.
    pub fn label_key(self) -> Option<StringKey> {
        match self {
            Self::Inbox => Some(StringKey::FolderInbox),
            Self::Sent => Some(StringKey::FolderSent),
            Self::Archive => Some(StringKey::FolderArchive),
            Self::Junk => Some(StringKey::FolderJunk),
            Self::Other => None,
        }
    }
}

/// One folder of an account (`FolderListItem`).
#[derive(Clone, Debug, PartialEq)]
pub struct FolderEntry {
    pub id: u64,
    pub account_id: u64,
    pub name: String,
    /// The full path, split on `delimiter` for indentation.
    pub path: String,
    pub delimiter: Option<String>,
    pub role: FolderRole,
    pub unread_count: usize,
    pub thread_count: usize,
}

/// One account column of the tree (`AccountSummary`, as far as the tree reads
/// it).
#[derive(Clone, Debug, PartialEq)]
pub struct AccountEntry {
    pub id: u64,
    pub account_name: String,
    pub email: String,
    /// The account color as 24-bit sRGB.
    pub color: u32,
}

/// A folder with its indentation depth (`folderTreeEntries` output).
#[derive(Clone, Debug, PartialEq)]
pub struct TreeEntry {
    pub folder: FolderEntry,
    pub depth: usize,
}

fn segments(folder: &FolderEntry) -> usize {
    match &folder.delimiter {
        Some(delimiter) if !delimiter.is_empty() => folder.path.split(delimiter).count(),
        _ => 1,
    }
}

/// Order and indentation of an account's folder tree (as in Outlook): Inbox
/// with its subfolders, Sent, Archive, then the user's own folders
/// alphabetically by path — Spam always last. Drafts/Trash are not fully
/// synced and are deliberately missing.
pub fn folder_tree_entries(folders: &[FolderEntry]) -> Vec<TreeEntry> {
    let inbox = folders.iter().find(|f| f.role == FolderRole::Inbox);
    let under_inbox = |f: &FolderEntry| -> bool {
        match (inbox, &f.delimiter) {
            (Some(inbox), Some(delimiter)) if !delimiter.is_empty() => {
                f.path.starts_with(&format!("{}{delimiter}", inbox.path))
            }
            _ => false,
        }
    };
    let by_path = |a: &FolderEntry, b: &FolderEntry| {
        a.path
            .to_lowercase()
            .cmp(&b.path.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    };

    let mut out: Vec<TreeEntry> = Vec::new();
    if let Some(inbox) = inbox {
        out.push(TreeEntry {
            folder: inbox.clone(),
            depth: 0,
        });
        let inbox_segments = segments(inbox);
        let mut sub: Vec<&FolderEntry> = folders
            .iter()
            .filter(|f| f.role == FolderRole::Other && under_inbox(f))
            .collect();
        sub.sort_by(|a, b| by_path(a, b));
        for f in sub {
            out.push(TreeEntry {
                depth: segments(f).saturating_sub(inbox_segments),
                folder: f.clone(),
            });
        }
    }
    for role in [FolderRole::Sent, FolderRole::Archive] {
        let mut matching: Vec<&FolderEntry> = folders.iter().filter(|f| f.role == role).collect();
        matching.sort_by(|a, b| by_path(a, b));
        for f in matching {
            out.push(TreeEntry {
                folder: f.clone(),
                depth: 0,
            });
        }
    }
    let mut own: Vec<&FolderEntry> = folders
        .iter()
        .filter(|f| f.role == FolderRole::Other && !under_inbox(f))
        .collect();
    own.sort_by(|a, b| by_path(a, b));
    for f in own {
        out.push(TreeEntry {
            depth: segments(f).saturating_sub(1),
            folder: f.clone(),
        });
    }
    let mut junk: Vec<&FolderEntry> = folders
        .iter()
        .filter(|f| f.role == FolderRole::Junk)
        .collect();
    junk.sort_by(|a, b| by_path(a, b));
    for f in junk {
        out.push(TreeEntry {
            folder: f.clone(),
            depth: 0,
        });
    }
    out
}

/// One folder row (`FolderButton`): name, optional count, indented by depth;
/// junk rows are dimmed. Clicking emits [`SidebarEvent::SelectFolder`]
/// through the owning sidebar.
#[allow(clippy::too_many_arguments)]
fn folder_button(
    id: SharedString,
    label: &str,
    count: Option<usize>,
    depth: usize,
    junk: bool,
    active: bool,
    lang: Language,
    palette: &Palette,
    radius: f32,
    on_press: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector)
        .flex()
        .items_center()
        .gap_2()
        .w_full()
        .py_1()
        .pr_2()
        .pl(px(10. + depth as f32 * 14.))
        .rounded(px(radius))
        .cursor_pointer()
        .tooltip(tooltip_for(label.to_owned(), None, lang))
        .on_click(move |_, _, cx: &mut App| on_press(cx))
        .when(active, |el| {
            el.bg(rgb(palette.selected)).text_color(rgb(palette.accent))
        })
        .when(!active, |el| {
            el.text_color(rgb(if junk { palette.text3 } else { palette.text2 }))
                .hover(|el| el.bg(rgb(palette.hover)))
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .fs_md()
                .child(label.to_owned()),
        )
        .when_some(count.filter(|&c| c > 0), |el, count| {
            el.child(
                div()
                    .fs_xs()
                    .text_color(rgb(palette.text3))
                    .child(count.to_string()),
            )
        })
        .into_any_element()
}

/// The folder tree (`FolderTree`). `active_folder` is the open folder id;
/// `active_mbox`/`active_filter` mark the unified rows.
#[derive(Clone, Debug, Default)]
pub struct FolderTree {
    pub accounts: Vec<AccountEntry>,
    pub folders: Vec<FolderEntry>,
    /// false: only the fixed folders per account (Classic without folder view).
    pub show_user_folders: bool,
    pub active_folder: Option<u64>,
    pub active_unified: Option<UnifiedTarget>,
    pub spam_count: Option<usize>,
}

/// The unified rows above the accounts (`Target` with `folderId: null`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnifiedTarget {
    Inbox,
    Sent,
    Junk,
}

impl FolderTree {
    /// The unread count of the unified inbox: the sum over all inbox roles.
    pub fn unified_inbox_unread(&self) -> usize {
        self.folders
            .iter()
            .filter(|f| f.role == FolderRole::Inbox)
            .map(|f| f.unread_count)
            .sum()
    }

    pub fn render(
        &self,
        lang: Language,
        theme: Theme,
        palette: &Palette,
        entity: &Entity<Sidebar>,
    ) -> AnyElement {
        let multi = self.accounts.len() > 1;
        let radius = crate::chrome::control_radius(theme);
        let mut rows: Vec<gpui::AnyElement> = Vec::new();

        // Emit one folder selection through the owning sidebar.
        let select = |account_id: Option<u64>,
                      folder_id: Option<u64>,
                      special_use: Option<FolderRole>,
                      entity: &Entity<Sidebar>| {
            let entity = entity.clone();
            move |cx: &mut App| {
                cx.update_entity(&entity, |_, cx| {
                    cx.emit(SidebarEvent::SelectFolder {
                        account_id,
                        folder_id,
                        special_use,
                    })
                });
            }
        };

        if multi {
            let unified = [
                (
                    UnifiedTarget::Inbox,
                    FolderRole::Inbox,
                    t(lang, StringKey::FolderUnified).to_owned(),
                    Some(self.unified_inbox_unread()),
                    false,
                ),
                (
                    UnifiedTarget::Sent,
                    FolderRole::Sent,
                    t(lang, StringKey::FolderUnifiedSent).to_owned(),
                    None,
                    false,
                ),
                (
                    UnifiedTarget::Junk,
                    FolderRole::Junk,
                    t(lang, StringKey::FolderUnifiedJunk).to_owned(),
                    self.spam_count,
                    true,
                ),
            ];
            for (target, role, label, count, junk) in unified {
                rows.push(folder_button(
                    SharedString::from(format!("folder-unified-{target:?}").to_lowercase()),
                    &label,
                    count,
                    0,
                    junk,
                    self.active_folder.is_none() && self.active_unified == Some(target),
                    lang,
                    palette,
                    radius,
                    select(None, None, Some(role), entity),
                ));
            }
        }

        for account in &self.accounts {
            let visible: Vec<FolderEntry> = self
                .folders
                .iter()
                .filter(|f| f.account_id == account.id)
                .filter(|f| self.show_user_folders || f.role != FolderRole::Other)
                .cloned()
                .collect();
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .flex_none()
                            .rounded_full()
                            .bg(rgb(account.color)),
                    )
                    .child(
                        div()
                            .fs_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text2))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(if account.account_name.is_empty() {
                                account.email.clone()
                            } else {
                                account.account_name.clone()
                            }),
                    )
                    .into_any_element(),
            );
            for entry in folder_tree_entries(&visible) {
                let folder = &entry.folder;
                let label = folder
                    .role
                    .label_key()
                    .map_or_else(|| folder.name.clone(), |key| t(lang, key).to_owned());
                let count = if folder.role == FolderRole::Junk {
                    folder.thread_count
                } else {
                    folder.unread_count
                };
                let junk = folder.role == FolderRole::Junk;
                // An account's inbox is the account filter on the shared
                // view (folder_id None); every other folder opens by id.
                let folder_id = (folder.role != FolderRole::Inbox).then_some(folder.id);
                let special_use = (folder.role != FolderRole::Other).then_some(folder.role);
                rows.push(folder_button(
                    SharedString::from(format!("folder-{}", folder.id)),
                    &label,
                    Some(count),
                    entry.depth + 1,
                    junk,
                    self.active_folder == Some(folder.id),
                    lang,
                    palette,
                    radius,
                    select(Some(account.id), folder_id, special_use, entity),
                ));
            }
        }

        if self.show_user_folders
            && !self.folders.is_empty()
            && self.folders.iter().all(|f| f.role != FolderRole::Other)
        {
            rows.push(
                div()
                    .px_2()
                    .py_1()
                    .fs_xs()
                    .text_color(rgb(palette.text3))
                    .child(t(lang, StringKey::FoldersSyncing))
                    .into_any_element(),
            );
        }
        rows.push(
            div()
                .px_2()
                .py_1()
                .fs_xs()
                .text_color(rgb(palette.text3))
                .child(t(lang, StringKey::FoldersJunkNote))
                .into_any_element(),
        );

        div()
            .id("folder-tree")
            .flex()
            .flex_col()
            .w_full()
            .gap_1()
            .children(rows)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: u64, name: &str, path: &str, role: FolderRole) -> FolderEntry {
        FolderEntry {
            id,
            account_id: 1,
            name: name.to_owned(),
            path: path.to_owned(),
            delimiter: Some("/".to_owned()),
            role,
            unread_count: 0,
            thread_count: 0,
        }
    }

    #[test]
    fn tree_order_is_inbox_then_sent_archive_own_then_junk_last() {
        let folders = vec![
            folder(1, "INBOX", "INBOX", FolderRole::Inbox),
            folder(2, "Projects", "INBOX/Projects", FolderRole::Other),
            folder(3, "Sent", "Sent", FolderRole::Sent),
            folder(4, "Archive", "Archive", FolderRole::Archive),
            folder(5, "Receipts", "Receipts", FolderRole::Other),
            folder(6, "Junk", "Junk", FolderRole::Junk),
        ];
        let entries = folder_tree_entries(&folders);
        let ids: Vec<u64> = entries.iter().map(|e| e.folder.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6]);
        let depths: Vec<usize> = entries.iter().map(|e| e.depth).collect();
        assert_eq!(depths, vec![0, 1, 0, 0, 0, 0]);
    }

    #[test]
    fn own_folders_sort_alphabetically_and_nest_by_path() {
        let folders = vec![
            folder(1, "INBOX", "INBOX", FolderRole::Inbox),
            folder(2, "b", "b", FolderRole::Other),
            folder(3, "a", "a", FolderRole::Other),
            folder(4, "sub", "a/sub", FolderRole::Other),
        ];
        let entries = folder_tree_entries(&folders);
        let names: Vec<&str> = entries.iter().map(|e| e.folder.name.as_str()).collect();
        assert_eq!(names, vec!["INBOX", "a", "sub", "b"]);
        let depths: Vec<usize> = entries.iter().map(|e| e.depth).collect();
        assert_eq!(depths, vec![0, 0, 1, 0]);
    }

    #[test]
    fn unified_inbox_unread_sums_all_accounts() {
        let mut tree = FolderTree::default();
        let mut a = folder(1, "INBOX", "INBOX", FolderRole::Inbox);
        a.unread_count = 3;
        let mut b = folder(2, "INBOX", "INBOX", FolderRole::Inbox);
        b.account_id = 2;
        b.unread_count = 4;
        tree.folders = vec![a, b];
        assert_eq!(tree.unified_inbox_unread(), 7);
    }
}
