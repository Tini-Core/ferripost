//! The chat port every text model implements.

use ferripost_core::{AppError, ServiceFuture};
use tokio_util::sync::CancellationToken;

use crate::providers::{DispatchContext, LlmRequest, LlmResult};

/// The chat-completion port of the text models (both HTTP providers
/// implement it). Every dispatch structurally requires a [`DispatchContext`]
/// carrying the most restrictive [`ferripost_core::ProtectedMailClass`] (P0-1).
pub trait ChatComplete: Send + Sync {
    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult>;

    /// Streaming completion; `on_delta` receives each text delta. An empty
    /// one says that the model is thinking.
    fn stream<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        on_delta: &'a mut (dyn FnMut(&str) + Send),
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult>;
}

impl ChatComplete for crate::providers::ChatCompletionsProvider {
    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        Box::pin(async move {
            self.complete_request(req, ctx, cancel)
                .await
                .map_err(AppError::from)
        })
    }

    fn stream<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        on_delta: &'a mut (dyn FnMut(&str) + Send),
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        Box::pin(async move {
            self.stream_request(req, ctx, on_delta, cancel)
                .await
                .map_err(AppError::from)
        })
    }
}

impl ChatComplete for crate::providers::ResponsesProvider {
    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        Box::pin(async move {
            self.complete_request(req, ctx, cancel)
                .await
                .map_err(AppError::from)
        })
    }

    fn stream<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        on_delta: &'a mut (dyn FnMut(&str) + Send),
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        Box::pin(async move {
            self.stream_request(req, ctx, on_delta, cancel)
                .await
                .map_err(AppError::from)
        })
    }
}
