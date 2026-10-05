//! Server-sent events: a response that pushes events to the browser over one
//! long-lived connection, for its `EventSource` API or htmx's SSE extension.

use std::convert::Infallible;
use std::time::Duration;

use axum::response::sse::{self, KeepAlive, Sse};
use futures_util::stream::{BoxStream, Stream, StreamExt};
use http::HeaderValue;

use crate::context::Context;
use crate::error::Error;
use crate::http::{IntoResponse, Response};
use crate::view::{Html, View};

/// A stream of server-sent events, as a response: PHP Laravel's
/// `response()->eventStream(..)`.
///
/// ```no_run
/// use laravel::http::sse::{Event, EventStream};
/// use laravel::stream::{self, Stream, StreamExt};
/// use laravel::view::{data, view};
///
/// # fn added_tasks() -> impl Stream<Item = String> + Send + 'static { stream::empty() }
/// async fn stream() -> EventStream {
///     EventStream::new(added_tasks().map(|task| {
///         Event::new("task-added", view("tasks.index", data! { task }).fragment("row"))
///     }))
/// }
/// ```
///
/// Views are rendered as their events are sent. One that fails to render is
/// reported, like any failure, and skipped: by then the response has begun,
/// so it can't become an error page. A comment is sent every 15 seconds on a
/// quiet stream, so proxies don't close it, and the stream ends when the
/// server begins to stop, so it doesn't hold up a deploy; browsers reconnect
/// by themselves.
#[must_use = "an event stream does nothing unless it's returned as a response"]
pub struct EventStream {
    events: BoxStream<'static, Event>,
    keep_alive: Duration,
}

impl EventStream {
    /// Send the stream's events.
    pub fn new(events: impl Stream<Item = Event> + Send + 'static) -> Self {
        Self {
            events: events.boxed(),
            keep_alive: Duration::from_secs(15),
        }
    }

    /// Send a comment this often on a quiet stream, so proxies don't close
    /// it: every 15 seconds by default.
    pub fn keep_alive(mut self, every: Duration) -> Self {
        self.keep_alive = every;
        self
    }
}

impl std::fmt::Debug for EventStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EventStream")
            .field("keep_alive", &self.keep_alive)
            .finish_non_exhaustive()
    }
}

impl IntoResponse for EventStream {
    fn into_response(self) -> Response {
        let context = Context::current();
        let events = self
            .events
            .filter_map(|event| std::future::ready(event.into_sse()))
            .map(Ok::<_, Infallible>);
        let events = match context.as_ref() {
            Some(context) => events.take_until(context.shutdown()).boxed(),
            None => events.boxed(),
        };

        let mut response = Sse::new(events)
            .keep_alive(KeepAlive::new().interval(self.keep_alive))
            .into_response();
        // Proxies such as nginx buffer responses by default, which would hold
        // events back.
        response
            .headers_mut()
            .insert("x-accel-buffering", HeaderValue::from_static("no"));
        response
    }
}

/// One server-sent event: data, usually with a name the page listens for.
#[derive(Debug, Clone)]
#[must_use = "an event does nothing unless it's sent in an event stream"]
pub struct Event {
    name: Option<String>,
    data: EventData,
    id: Option<String>,
}

impl Event {
    /// An event with a name, which the page listens for: with htmx,
    /// `sse-swap="name"`, or `hx-trigger="sse:name"`.
    pub fn new(name: impl Into<String>, data: impl Into<EventData>) -> Self {
        Self {
            name: Some(name.into()),
            data: data.into(),
            id: None,
        }
    }

    /// An event without a name, which browsers call `message`.
    pub fn message(data: impl Into<EventData>) -> Self {
        Self {
            name: None,
            data: data.into(),
            id: None,
        }
    }

    /// Give the event an ID. A browser that reconnects sends the last one it
    /// received as `Last-Event-ID`, so the stream can resume after it.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// The event for Axum, or `None`, reported, when it can't be sent.
    fn into_sse(self) -> Option<sse::Event> {
        let event = self.sse();
        if let Err(error) = &event
            && let Some(context) = Context::current()
        {
            context.report(error);
        }
        event.ok()
    }

    fn sse(self) -> crate::Result<sse::Event> {
        let fields = [("name", self.name.as_deref()), ("ID", self.id.as_deref())];
        for (field, value) in fields {
            if let Some(value) = value
                && value.contains(['\n', '\r', '\0'])
            {
                return Err(Error::msg(
                    500,
                    format!("an event's {field} can't contain line breaks: `{value}`"),
                ));
            }
        }

        let mut data = match self.data.0 {
            Data::Text(text) => text,
            Data::Html(html) => html.into_string(),
            Data::View(view) => view.render()?.into_string(),
        };
        // Browsers drop an event without data, so an empty one is sent as a
        // single line break, which still triggers the page's listeners.
        if data.is_empty() {
            data.push('\n');
        }

        let mut event = sse::Event::default();
        if let Some(name) = self.name {
            event = event.event(name);
        }
        event = event.data(data);
        if let Some(id) = self.id {
            event = event.id(id);
        }
        Ok(event)
    }
}

/// An event's data: text, `Html`, or a view, rendered as the event is sent.
#[derive(Debug, Clone)]
pub struct EventData(Data);

#[derive(Debug, Clone)]
enum Data {
    Text(String),
    Html(Html),
    View(Box<View>),
}

impl From<String> for EventData {
    fn from(text: String) -> Self {
        Self(Data::Text(text))
    }
}

impl From<&str> for EventData {
    fn from(text: &str) -> Self {
        Self(Data::Text(text.to_owned()))
    }
}

impl From<Html> for EventData {
    fn from(html: Html) -> Self {
        Self(Data::Html(html))
    }
}

impl From<View> for EventData {
    fn from(view: View) -> Self {
        Self(Data::View(Box::new(view)))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::stream;

    use super::*;
    use crate::Application;
    use crate::routing::Router;
    use crate::testing::MakesHttpRequests;

    #[tokio::test]
    async fn event_streams_end_when_the_server_begins_to_stop() {
        let app = Application::configure()
            .with_env(crate::config::Env::from_iter([("APP_KEY", "")]))
            .with_routing(|routing, _| {
                routing.api(|route: &mut Router| {
                    route.get("/forever", || async {
                        EventStream::new(stream::iter([Event::new("first", "1")]).chain(stream::pending()))
                    });
                });
            })
            .create();

        let stop = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            app.begin_shutdown();
        };
        let streamed = tokio::time::timeout(Duration::from_secs(5), app.get("/api/forever").send());
        let (response, ()) = tokio::join!(streamed, stop);

        let response = response.expect("the stream ends once the server begins to stop");
        assert_eq!(response.text(), "event: first\ndata: 1\n\n");
    }
}
