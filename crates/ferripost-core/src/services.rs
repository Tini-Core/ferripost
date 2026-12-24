use crate::{AccountId, AppError, MessageId};
use std::{future::Future, pin::Pin};

pub type ServiceFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, AppError>> + Send + 'a>>;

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
