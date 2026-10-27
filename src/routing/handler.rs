use std::any::{TypeId, type_name};

/// A function that handles routes, such as `users::show`. The function
/// identifies its routes, so you can link to them with [`url::route`](crate::url::route).
///
/// `RouteHandler` is implemented for functions and closures with up to sixteen arguments. Unlike
/// Axum's `Handler`, it doesn't look at what the function returns, so a
/// handler can link to its own route, such as to its next page.
pub trait RouteHandler<T>: 'static {}

macro_rules! route_handler {
    ($($arg:ident),*) => {
        impl<F, R, $($arg),*> RouteHandler<($($arg,)*)> for F where F: FnOnce($($arg),*) -> R + 'static {}
    };
}

route_handler!();
route_handler!(A1);
route_handler!(A1, A2);
route_handler!(A1, A2, A3);
route_handler!(A1, A2, A3, A4);
route_handler!(A1, A2, A3, A4, A5);
route_handler!(A1, A2, A3, A4, A5, A6);
route_handler!(A1, A2, A3, A4, A5, A6, A7);
route_handler!(A1, A2, A3, A4, A5, A6, A7, A8);
route_handler!(A1, A2, A3, A4, A5, A6, A7, A8, A9);
route_handler!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10);
route_handler!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11);
route_handler!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12);
route_handler!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, A13);
route_handler!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, A13, A14);
route_handler!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, A13, A14, A15);
route_handler!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, A13, A14, A15, A16);

/// A handler's identity: its type, and its path for messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandlerId {
    pub(crate) type_id: TypeId,
    pub(crate) name: &'static str,
}

impl HandlerId {
    pub(crate) fn of<H: RouteHandler<T>, T>(handler: H) -> Self {
        drop(handler);

        Self {
            type_id: TypeId::of::<H>(),
            name: type_name::<H>(),
        }
    }
}

/// A function or closure that can handle requests: an async function whose arguments are extractors,
/// such as `Inject<T>`, `Params<T>` or `Session`, and which returns a response.
///
/// An argument that reads the request body, such as `Valid<T>`, `ValidRequest<T>`, `Json<T>`
/// or `Request`, must come last. When a function isn't a handler, add
/// [`#[debug_handler]`](macro@crate::routing::debug_handler) to it to see which part is wrong.
#[diagnostic::on_unimplemented(
    message = "this function can't handle requests",
    label = "not a handler",
    note = "an argument that reads the request body, such as `Valid<T>`, `ValidRequest<T>`, `Json<T>` or `Request`, must be the last argument",
    note = "every argument must be an extractor, such as `Inject<T>`, `Params<T>`, `Session` or `Auth<T>`, and the handler must be async and return a response",
    note = "add `#[laravel::routing::debug_handler]` to the handler to see which part is wrong"
)]
pub trait Handler<T>: axum::handler::Handler<T, ()> {}

impl<H: axum::handler::Handler<T, ()>, T> Handler<T> for H {}

#[doc(hidden)]
pub mod __debug {
    use axum::extract::{FromRequest, FromRequestParts};
    use axum::response::IntoResponse;

    #[diagnostic::on_unimplemented(
        message = "`{Self}` can't come before a handler's last argument",
        label = "this argument",
        note = "only the last argument may read the request body; if `{Self}` reads it, move it to the end"
    )]
    pub trait Argument: FromRequestParts<()> {}

    impl<T: FromRequestParts<()>> Argument for T {}

    #[diagnostic::on_unimplemented(
        message = "`{Self}` can't be a handler argument",
        label = "this argument",
        note = "a handler's arguments are extractors, such as `Inject<T>`, `Params<T>`, `Session`, `Valid<T>` or `Request`"
    )]
    pub trait LastArgument<M>: FromRequest<(), M> {}

    impl<T: FromRequest<(), M>, M> LastArgument<M> for T {}

    #[diagnostic::on_unimplemented(
        message = "a handler can't return `{Self}`",
        label = "this return type",
        note = "return a response, such as a `String`, `Json<T>`, `View`, `Redirect`, or `laravel::Result<T>` of one"
    )]
    pub trait Output: IntoResponse {}

    impl<T: IntoResponse> Output for T {}

    #[diagnostic::on_unimplemented(
        message = "this handler's future isn't `Send`",
        label = "called here",
        note = "the handler holds a value that isn't `Send`, such as an `Rc` or a `std::sync::MutexGuard`, across an `.await`; drop it before the `.await`"
    )]
    pub trait SendFuture: Future + Send {}

    impl<F: Future + Send> SendFuture for F {}

    pub const fn argument<T: Argument>() {}

    pub const fn last_argument<T: LastArgument<M>, M>() {}

    pub const fn output<T: Output>() {}

    pub fn send<F: SendFuture>(_future: F) {}

    pub fn value<T>() -> T {
        unreachable!("debug_handler checks are never run")
    }
}
