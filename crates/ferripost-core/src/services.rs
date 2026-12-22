use crate::{
    AccountId, AppError, CalendarId, EventId, FolderId, MessageId, SettingsKey, SettingsValue,
};
use std::{future::Future, pin::Pin};

pub type ServiceFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, AppError>> + Send + 'a>>;

pub trait MailService: Send + Sync {
    fn messages(&self, folder: FolderId) -> ServiceFuture<'_, Vec<MessageId>>;
}
pub trait CalendarService: Send + Sync {
    fn events(&self, calendar: CalendarId) -> ServiceFuture<'_, Vec<EventId>>;
}
pub trait AiService: Send + Sync {
    fn summarize(&self, message: MessageId) -> ServiceFuture<'_, String>;
}
pub trait SecurityService: Send + Sync {
    fn is_locked(&self) -> bool;
    fn lock(&self) -> ServiceFuture<'_, ()>;
}
#[derive(Clone, Debug)]
pub struct HybridSearchQuery {
    pub text: String,
    pub account: Option<AccountId>,
    pub limit: std::num::NonZeroUsize,
}
pub struct SearchHit {
    pub message: MessageId,
    pub score: f32,
    /// The words of the question stand in the mail.
    pub by_words: bool,
    /// The mail is about the same as the question.
    pub by_meaning: bool,
}
pub trait SearchService: Send + Sync {
    fn search(&self, query: HybridSearchQuery) -> ServiceFuture<'_, Vec<SearchHit>>;
}
pub trait AccountsService: Send + Sync {
    fn accounts(&self) -> ServiceFuture<'_, Vec<AccountId>>;
}
pub trait SystemService: Send + Sync {
    fn setting(&self, key: SettingsKey) -> ServiceFuture<'_, Option<SettingsValue>>;
    fn set(&self, value: SettingsValue) -> ServiceFuture<'_, ()>;
}
pub trait AppServices: Send + Sync {
    fn mail(&self) -> &dyn MailService;
    fn calendar(&self) -> &dyn CalendarService;
    fn ai(&self) -> &dyn AiService;
    fn security(&self) -> &dyn SecurityService;
    fn search(&self) -> &dyn SearchService;
    fn accounts(&self) -> &dyn AccountsService;
    fn system(&self) -> &dyn SystemService;
}
