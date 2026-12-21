//! Folder roles, loopback detection, meeting links and burst coalescing.

mod coalesce;
mod conference;
mod folder_roles;
mod local_host;
mod text;

pub use coalesce::*;
pub use conference::*;
pub use folder_roles::*;
pub use local_host::*;
pub use text::*;
