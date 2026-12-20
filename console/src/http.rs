//! HTTP surface: one HTML shell (the UI routes by URL in `app.js`), its
//! assets (`app.js`, `app.css`, the atlas modules under `/assets/atlas/`), the model and atlas snapshots, each source's kept log lines (`/api/logs`), and one live SSE stream carrying
//! `state`, `message`, `log` and `atlas` (map changes) events. One stream per page matters: browsers allow
//! only six HTTP/1.1 connections per host. Read-only: there is no route that
//! changes the cluster; login, the audit log and views live in
//! `crate::access`.

use std::{convert::Infallible, net::SocketAddr};

use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{
        Html, IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::get,
};
use bytes::Bytes;
use futures::{Stream, stream};
use tokio::sync::{broadcast, watch};

use crate::model::{Backlog, Channels};

const INDEX: &str = include_str!("../assets/index.html");
const APP_JS: &str = include_str!("../assets/app.js");
const APP_CSS: &str = include_str!("../assets/app.css");

const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";

/// The atlas page's ES modules and stylesheet (`assets/atlas/`): file name,
/// content type, content.
const ATLAS: [(&str, &str, &str); 13] = [
    ("main.js", JS, include_str!("../assets/atlas/main.js")),
    ("graph.js", JS, include_str!("../assets/atlas/graph.js")),
    ("layout.js", JS, include_str!("../assets/atlas/layout.js")),
    ("canvas.js", JS, include_str!("../assets/atlas/canvas.js")),
    ("select.js", JS, include_str!("../assets/atlas/select.js")),
    ("inspect.js", JS, include_str!("../assets/atlas/inspect.js")),
    ("query.js", JS, include_str!("../assets/atlas/query.js")),
    ("views.js", JS, include_str!("../assets/atlas/views.js")),
    ("live.js", JS, include_str!("../assets/atlas/live.js")),
    ("logs.js", JS, include_str!("../assets/atlas/logs.js")),
    (
        "commands.js",
        JS,
        include_str!("../assets/atlas/commands.js"),
    ),
    (
        "overlays.js",
        JS,
        include_str!("../assets/atlas/overlays.js"),
    ),
    ("atlas.css", CSS, include_str!("../assets/atlas/atlas.css")),
];

#[derive(Clone)]
struct AppState {
    snapshot: watch::Receiver<Bytes>,
    messages: broadcast::Sender<Bytes>,
    logs: broadcast::Sender<Bytes>,
    /// Each source's kept log lines.
    backlog: Backlog,
    /// The map (`crate::atlas`) and its changes.
    atlas: watch::Receiver<Bytes>,
    atlas_deltas: broadcast::Sender<String>,
}

/// Serves the console until the listener fails.
///
/// # Errors
///
/// Returns the bind or serve error.
pub async fn serve(
    addr: SocketAddr,
    channels: Channels,
    (atlas, atlas_deltas): (watch::Receiver<Bytes>, broadcast::Sender<String>),
    gate: crate::access::Gate,
) -> std::io::Result<()> {
    let (snapshot, messages, logs, backlog) = channels.into_parts();
    let state = AppState {
        snapshot,
        messages,
        logs,
        backlog,
        atlas,
        atlas_deltas,
    };
    let router = Router::new()
        .route("/api/model", get(model))
        .route("/api/logs", get(log_backlog))
        .route("/api/atlas", get(atlas_snapshot))
        .route("/api/stream", get(live_stream))
        .route("/assets/app.js", get(app_js))
        .route("/assets/app.css", get(app_css))
        .route("/assets/atlas/{file}", get(atlas_asset))
        .route(ui::STYLESHEET_PATH, get(ui_css))
        .fallback(get(index))
        .with_state(state)
        .merge(crate::access::router(gate));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "console listening");
    axum::serve(listener, router).await
}

async fn index() -> Html<&'static str> {
    Html(INDEX)
}

async fn app_js() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, JS)], APP_JS)
}

async fn app_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, CSS)], APP_CSS)
}

/// One file of the atlas page; 404 for any other name.
async fn atlas_asset(Path(file): Path<String>) -> Response {
    let Some((_, kind, body)) = ATLAS.iter().find(|(name, _, _)| *name == file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    ([(header::CONTENT_TYPE, *kind)], *body).into_response()
}

/// The shared design system (`ui/css/`).
async fn ui_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, CSS)], ui::STYLESHEET)
}

async fn model(State(state): State<AppState>) -> impl IntoResponse {
    let body = state.snapshot.borrow().clone();
    ([(header::CONTENT_TYPE, "application/json")], body)
}

/// Every source's kept log lines, once, for a page that opens (live lines
/// follow on the stream).
async fn log_backlog(State(state): State<AppState>) -> Response {
    match state.backlog.read().await {
        Some(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
        None => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// The map's latest snapshot (`crate::atlas`).
async fn atlas_snapshot(State(state): State<AppState>) -> impl IntoResponse {
    let body = state.atlas.borrow().clone();
    ([(header::CONTENT_TYPE, "application/json")], body)
}

/// The snapshot now and on every change (`state`), plus live `message` and
/// `log` events. A browser that falls behind gets a `lagged` event with the
/// number of skipped events.
async fn live_stream(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut snapshot = state.snapshot;
    snapshot.mark_changed();
    let states = stream::unfold(snapshot, |mut receiver| async move {
        receiver.changed().await.ok()?;
        // Why: the event copies the text once; no second copy of the snapshot.
        let event = {
            let snapshot = receiver.borrow_and_update();
            Event::default()
                .event("state")
                .data(std::str::from_utf8(&snapshot).unwrap_or("{}"))
        };
        Some((Ok(event), receiver))
    });
    let messages = broadcast_events(state.messages.subscribe(), "message", utf8);
    let logs = broadcast_events(state.logs.subscribe(), "log", utf8);
    let atlas = broadcast_events(state.atlas_deltas.subscribe(), "atlas", String::as_str);
    let events = stream::select(
        states,
        stream::select(messages, stream::select(logs, atlas)),
    );
    Sse::new(events).keep_alive(KeepAlive::default())
}

fn broadcast_events<T: Clone + Send + 'static>(
    receiver: broadcast::Receiver<T>,
    name: &'static str,
    text: fn(&T) -> &str,
) -> impl Stream<Item = Result<Event, Infallible>> {
    stream::unfold(receiver, move |mut receiver| async move {
        let event = match receiver.recv().await {
            Ok(data) => Event::default().event(name).data(text(&data)),
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                Event::default().event("lagged").data(skipped.to_string())
            }
            Err(broadcast::error::RecvError::Closed) => return None,
        };
        Some((Ok(event), receiver))
    })
}

/// A kept line's text (the model writes them from `serde_json`: UTF-8).
fn utf8(line: &Bytes) -> &str {
    std::str::from_utf8(line).unwrap_or("{}")
}
