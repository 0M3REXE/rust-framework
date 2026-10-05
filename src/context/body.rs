//! Response bodies read in their request's context.

use std::pin::Pin;
use std::task::{self, Poll};

use axum::body::{Body, Bytes};
use http_body::{Body as HttpBody, Frame, SizeHint};
use tracing::Span;

use super::Context;

/// A response body that's read in its request's context and span.
///
/// The kernel runs the handler in the request's context, but a streamed
/// body, such as an event stream's, is read after the handler returns, by
/// the server. Reading it here keeps helpers such as `view()` and `url()`
/// working while it streams, and tags what it logs with the request.
pub(crate) struct InContext {
    body: Body,
    context: Context,
    span: Span,
}

impl InContext {
    /// The body, in the context, when it needs it: only a body of unknown
    /// length is produced as it's read. One that's already complete is sent
    /// as it is.
    pub(crate) fn wrap(body: Body, context: Context, span: Span) -> Body {
        if body.size_hint().exact().is_some() {
            return body;
        }
        Body::new(Self { body, context, span })
    }
}

impl HttpBody for InContext {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = self.get_mut();
        let _entered = this.span.enter();
        this.context
            .clone()
            .sync_scope(|| Pin::new(&mut this.body).poll_frame(cx))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
