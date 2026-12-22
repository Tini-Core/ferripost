use std::num::NonZeroI64;
use thiserror::Error;

macro_rules! row_ids {
    ($($id:ident),+) => {$(
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
        pub struct $id(pub NonZeroI64);
        impl TryFrom<i64> for $id {
            type Error = AppError;
            fn try_from(value: i64) -> Result<Self, AppError> {
                NonZeroI64::new(value).map(Self).ok_or(AppError::InvalidInput)
            }
        }
    )+};
}
row_ids!(
    AccountId, FolderId, MessageId, OutboxId, TaskId, CalendarId, EventId
);

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ThreadKey(pub String);
/// Migration 015 keys drafts by thread, not by an integer row ID.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DraftId(pub ThreadKey);
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct EmailAddress(String);

impl EmailAddress {
    /// A single address, with display names already removed by the MIME parser.
    pub fn parse(address: &str) -> Result<Self, AppError> {
        let (local, domain) = address.split_once('@').ok_or(AppError::InvalidInput)?;
        if local.is_empty()
            || domain.is_empty()
            || domain.contains('@')
            || address
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || "<>,;".contains(c))
        {
            return Err(AppError::InvalidInput);
        }
        Ok(Self(address.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct Sha256Fingerprint(pub [u8; 32]);
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub enum PgpFingerprint {
    V4([u8; 20]),
    V6([u8; 32]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    De,
    En,
}
impl Language {
    pub fn pick<T>(self, de: T, en: T) -> T {
        match self {
            Self::De => de,
            Self::En => en,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("{en}")]
pub struct UserFacingError {
    pub de: String,
    pub en: String,
}
impl UserFacingError {
    pub fn localized(&self, language: Language) -> &str {
        match language {
            Language::De => &self.de,
            Language::En => &self.en,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AppError {
    #[error(transparent)]
    User(#[from] UserFacingError),
    #[error("invalid input")]
    InvalidInput,
    #[error("service unavailable")]
    Unavailable,
    #[error("operation denied by policy")]
    PolicyDenied,
    #[error("operation cancelled")]
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SettingsKey {
    Language,
    SidebarOpen,
    ShowList,
    ShowRail,
    LocalOnly,
    RemoteImagesDefault,
    EncryptDefault,
    Autocrypt,
    KeyLookup,
    PostQuantum,
    AiPolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsValue {
    Language(Option<Language>),
    SidebarOpen(bool),
    ShowList(bool),
    ShowRail(bool),
    LocalOnly(bool),
    RemoteImagesDefault(crate::RemoteImages),
    EncryptDefault(bool),
    Autocrypt(bool),
    KeyLookup(crate::KeyLookup),
    PostQuantum(bool),
    AiPolicy(crate::AiPolicy),
}

impl SettingsValue {
    pub fn key(self) -> SettingsKey {
        match self {
            Self::Language(_) => SettingsKey::Language,
            Self::SidebarOpen(_) => SettingsKey::SidebarOpen,
            Self::ShowList(_) => SettingsKey::ShowList,
            Self::ShowRail(_) => SettingsKey::ShowRail,
            Self::LocalOnly(_) => SettingsKey::LocalOnly,
            Self::RemoteImagesDefault(_) => SettingsKey::RemoteImagesDefault,
            Self::EncryptDefault(_) => SettingsKey::EncryptDefault,
            Self::Autocrypt(_) => SettingsKey::Autocrypt,
            Self::KeyLookup(_) => SettingsKey::KeyLookup,
            Self::PostQuantum(_) => SettingsKey::PostQuantum,
            Self::AiPolicy(_) => SettingsKey::AiPolicy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_identifiers_and_single_addresses() {
        assert!(MessageId::try_from(0).is_err());
        assert!(EmailAddress::parse("test@example.invalid").is_ok());
        for value in ["@example.invalid", "a@", "a@b@c", "a@b\r\nBcc:x@y"] {
            assert!(EmailAddress::parse(value).is_err());
        }
    }
}
