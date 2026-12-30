//! Contained crashes, folder roles, free mail providers, loopback detection,
//! meeting links, the answering address, the clock and text helpers.

mod conference;
mod contain;
mod folder_roles;
mod freemail;
mod local_host;
mod sender_choice;
mod text;
mod time;

pub use conference::*;
pub use contain::*;
pub use folder_roles::*;
pub use freemail::*;
pub use local_host::*;
pub use sender_choice::*;
pub use text::*;
pub use time::*;
