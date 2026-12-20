//! Login, sessions, the audit log, commands and views over HTTP. A token
//! (`console <config> token <user>`) logs its user in for
//! `session_hours`: the session id travels in an `HttpOnly`,
//! `SameSite=Strict` cookie. Every request that changes something must
//! carry `X-Procurator: 1`, which a cross-site form cannot send. A user
//! must still be in the directory the control plane serves; commands need
//! one of `command_groups`, and every attempt is audited.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::Deserialize;
use tokio::sync::watch;

use super::store::{AccessStore, StoreError};
use crate::atlas::Directory;
use crate::config::AccessConfig;
use crate::operate::{Operator, Output, read_logs, resolve};
use bytes::Bytes;

const COOKIE: &str = "procurator_session";
const MUTATION_HEADER: &str = "x-procurator";

/// What the reads open to anyone without `[access]` (and to a logged-in
/// user with it) need: the map, to resolve targets, and the thread that
/// reaches the workers.
#[derive(Clone)]
pub struct Reads {
    /// The map's snapshot: command and read targets are read against it.
    atlas: watch::Receiver<Bytes>,
    /// Runs commands and worker reads; none without a control plane address.
    operator: Option<Operator>,
}

impl Reads {
    #[must_use]
    pub fn new(atlas: watch::Receiver<Bytes>, operator: Option<Operator>) -> Self {
        Self { atlas, operator }
    }
}

/// What the routes share.
#[derive(Clone)]
pub struct Access {
    store: AccessStore,
    directory: watch::Receiver<Directory>,
    reads: Reads,
    config: Arc<AccessConfig>,
}

impl Access {
    #[must_use]
    pub fn new(
        store: AccessStore,
        directory: watch::Receiver<Directory>,
        reads: Reads,
        config: AccessConfig,
    ) -> Self {
        Self {
            store,
            directory,
            reads,
            config: Arc::new(config),
        }
    }
}

/// Who may read and act: logged-in users (`[access]`), or anyone, read-only.
pub enum Gate {
    Login(Access),
    Open(Reads),
}

/// The routes. With login, every route; without, `/api/me` (anonymous),
/// `/api/views` (none) and the reads, open to anyone.
pub fn router(gate: Gate) -> Router {
    match gate {
        Gate::Login(access) => Router::new()
            .route("/api/login", post(login))
            .route("/api/logout", post(logout))
            .route("/api/me", get(me))
            .route("/api/audit", get(audit))
            .route("/api/commands/{name}", post(command))
            .route("/api/views", get(views).post(save_view))
            .route("/api/views/{id}", delete(delete_view))
            .route("/api/logs/vm", get(vm_logs))
            .with_state(access),
        Gate::Open(reads) => Router::new()
            .route(
                "/api/me",
                get(|| async { Json(serde_json::json!({ "login": false, "user": null })) }),
            )
            .route(
                "/api/views",
                get(|| async { Json(serde_json::json!({ "shared": [], "mine": [] })) }),
            )
            .route("/api/logs/vm", get(open_vm_logs))
            .with_state(reads),
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn failure(error: &StoreError) -> Response {
    tracing::warn!(%error, "console store");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "console store unavailable",
    )
        .into_response()
}

fn refuse(status: StatusCode, why: &'static str) -> Response {
    (status, why).into_response()
}

/// The session id from the cookie header.
fn session_id(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

/// Whether a changing request carries the header a cross-site form cannot.
fn same_site(headers: &HeaderMap) -> bool {
    headers
        .get(MUTATION_HEADER)
        .is_some_and(|value| value.as_bytes() == b"1")
}

/// The logged-in user, still in the directory; `Err` is the response.
/// Why a request has no user.
enum Denied {
    NotLoggedIn,
    Expired,
    NotInDirectory,
    Store(StoreError),
}

impl IntoResponse for Denied {
    fn into_response(self) -> Response {
        match self {
            Self::NotLoggedIn => refuse(StatusCode::UNAUTHORIZED, "not logged in"),
            Self::Expired => refuse(StatusCode::UNAUTHORIZED, "session expired"),
            Self::NotInDirectory => refuse(StatusCode::FORBIDDEN, "not in the directory"),
            Self::Store(error) => failure(&error),
        }
    }
}

async fn user(access: &Access, headers: &HeaderMap) -> Result<String, Denied> {
    let id = session_id(headers).ok_or(Denied::NotLoggedIn)?;
    let user = access
        .store
        .session_user(id, now())
        .await
        .map_err(Denied::Store)?
        .ok_or(Denied::Expired)?;
    if access.directory.borrow().user(&user).is_none() {
        return Err(Denied::NotInDirectory);
    }
    Ok(user)
}

/// Whether `user` belongs to a group allowed to run commands.
fn may_command(access: &Access, user: &str) -> bool {
    let directory = access.directory.borrow();
    directory.groups_of(user).any(|group| {
        access
            .config
            .command_groups()
            .iter()
            .any(|allowed| allowed == group)
    })
}

#[derive(Deserialize)]
struct LoginBody {
    token: String,
}

async fn login(
    State(access): State<Access>,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Response {
    if !same_site(&headers) {
        return refuse(StatusCode::FORBIDDEN, "missing X-Procurator header");
    }
    let user = match access.store.token_user(body.token.trim()).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            tracing::info!("console login refused: unknown token");
            return refuse(StatusCode::UNAUTHORIZED, "unknown token");
        }
        Err(error) => return failure(&error),
    };
    if access.directory.borrow().user(&user).is_none() {
        tracing::info!(%user, "console login refused: not in the directory");
        return refuse(StatusCode::FORBIDDEN, "not in the directory");
    }
    let secs = access.config.session_secs();
    let id = match access.store.open_session(&user, now() + secs).await {
        Ok(id) => id,
        Err(error) => return failure(&error),
    };
    tracing::info!(%user, "console login");
    let secure = if access.config.secure_cookie() {
        "; Secure"
    } else {
        ""
    };
    let cookie =
        format!("{COOKIE}={id}; Path=/; HttpOnly; SameSite=Strict; Max-Age={secs}{secure}");
    match HeaderValue::from_str(&cookie) {
        Ok(value) => (StatusCode::NO_CONTENT, [(header::SET_COOKIE, value)]).into_response(),
        Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "cookie"),
    }
}

async fn logout(State(access): State<Access>, headers: HeaderMap) -> Response {
    if !same_site(&headers) {
        return refuse(StatusCode::FORBIDDEN, "missing X-Procurator header");
    }
    if let Some(id) = session_id(&headers)
        && let Err(error) = access.store.close_session(id).await
    {
        return failure(&error);
    }
    let clear = format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0");
    match HeaderValue::from_str(&clear) {
        Ok(value) => (StatusCode::NO_CONTENT, [(header::SET_COOKIE, value)]).into_response(),
        Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "cookie"),
    }
}

async fn me(State(access): State<Access>, headers: HeaderMap) -> Response {
    let Ok(user) = user(&access, &headers).await else {
        return Json(serde_json::json!({ "login": true, "user": null })).into_response();
    };
    let directory = access.directory.borrow();
    let name = directory.user(&user).map_or("", |found| found.name());
    let groups: Vec<&str> = directory.groups_of(&user).collect();
    let commands = may_command(&access, &user);
    Json(serde_json::json!({
        "login": true,
        "user": { "id": user, "name": name },
        "groups": groups,
        "commands": commands,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct AuditQuery {
    limit: Option<u32>,
}

async fn audit(
    State(access): State<Access>,
    headers: HeaderMap,
    Query(query): Query<AuditQuery>,
) -> Response {
    if let Err(denied) = user(&access, &headers).await {
        return denied.into_response();
    }
    match access
        .store
        .audit_log(query.limit.unwrap_or(200).clamp(1, 1000))
        .await
    {
        Ok(entries) => Json(entries).into_response(),
        Err(error) => failure(&error),
    }
}

#[derive(Deserialize)]
struct CommandBody {
    target: String,
    #[serde(default)]
    parameters: serde_json::Value,
}

/// Runs a command: refused without login or the group, and audited
/// whether allowed, denied, refused or failed (`crate::operate`).
async fn command(
    State(access): State<Access>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(body): Json<CommandBody>,
) -> Response {
    if !same_site(&headers) {
        return refuse(StatusCode::FORBIDDEN, "missing X-Procurator header");
    }
    let parameters = body.parameters.to_string();
    let user = match user(&access, &headers).await {
        Ok(user) => user,
        Err(denied) => {
            let result = match &denied {
                Denied::NotLoggedIn | Denied::Expired => "denied: not logged in",
                Denied::NotInDirectory => "denied: not in the directory",
                Denied::Store(_) => return denied.into_response(),
            };
            tracing::info!(command = %name, target = %body.target, result, "console command");
            if let Err(error) = access
                .store
                .audit(
                    now(),
                    ("anonymous", &name, &body.target),
                    (&parameters, result),
                )
                .await
            {
                return failure(&error);
            }
            return denied.into_response();
        }
    };
    let ran = if may_command(&access, &user) {
        operate(&access, &name, &body).await
    } else {
        Ran::text(
            StatusCode::FORBIDDEN,
            String::from("denied: not in a command group"),
        )
    };
    let result = ran.summary();
    tracing::info!(%user, command = %name, target = %body.target, %result, "console command");
    if let Err(error) = access
        .store
        .audit(now(), (&user, &name, &body.target), (&parameters, &result))
        .await
    {
        return failure(&error);
    }
    ran.into_response()
}

/// What a command answered, for the browser and the audit log.
struct Ran {
    status: StatusCode,
    /// `ok: …`, `failed: …`, `refused: …` or `denied: …`.
    text: String,
    /// A download (a capture): file name and bytes.
    file: Option<(String, Vec<u8>)>,
}

impl Ran {
    fn text(status: StatusCode, text: String) -> Self {
        Self {
            status,
            text,
            file: None,
        }
    }

    /// The audit line: the first line of the answer, cut at 300 characters.
    fn summary(&self) -> String {
        let first = self.text.lines().next().unwrap_or_default();
        let mut summary: String = first.chars().take(300).collect();
        if summary.len() < self.text.len() {
            summary.push_str(" …");
        }
        if let Some((name, bytes)) = &self.file {
            let _ = write!(summary, " {name} ({} bytes)", bytes.len());
        }
        summary
    }

    fn into_response(self) -> Response {
        let Some((name, bytes)) = self.file else {
            return (self.status, self.text).into_response();
        };
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || ".-_".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        match HeaderValue::from_str(&format!("attachment; filename=\"{safe}\"")) {
            Ok(disposition) => (
                self.status,
                [
                    (
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("application/vnd.tcpdump.pcap"),
                    ),
                    (header::CONTENT_DISPOSITION, disposition),
                ],
                bytes,
            )
                .into_response(),
            Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "file name"),
        }
    }
}

/// Runs an allowed command: its target read against the current map.
async fn operate(access: &Access, name: &str, body: &CommandBody) -> Ran {
    let atlas: serde_json::Value =
        serde_json::from_slice(&access.reads.atlas.borrow()).unwrap_or_default();
    let call = match resolve(name, &body.target, &body.parameters, &atlas) {
        Ok(call) => call,
        Err(why) => return Ran::text(StatusCode::BAD_REQUEST, format!("refused: {why}")),
    };
    let Some(operator) = &access.reads.operator else {
        return Ran::text(
            StatusCode::SERVICE_UNAVAILABLE,
            String::from("failed: no control plane configured ([atlas] master_addr)"),
        );
    };
    match operator.run(call).await {
        Ok(Output::Text(text)) => Ran::text(StatusCode::OK, format!("ok: {text}")),
        Ok(Output::File { name, bytes }) => Ran {
            status: StatusCode::OK,
            text: String::from("ok:"),
            file: Some((name, bytes)),
        },
        Err(why) => Ran::text(StatusCode::BAD_GATEWAY, format!("failed: {why}")),
    }
}

#[derive(Deserialize)]
struct VmLogsQuery {
    /// The VM's atlas id, `vm:<key>`.
    target: String,
    /// One service's lines; absent: every unit's.
    #[serde(default)]
    service: String,
    /// The `next` of the previous page; absent: the newest lines.
    after: Option<u64>,
}

/// A page of a VM's journal, for a logged-in user (a read: no command
/// group, not audited).
async fn vm_logs(
    State(access): State<Access>,
    headers: HeaderMap,
    Query(query): Query<VmLogsQuery>,
) -> Response {
    if let Err(denied) = user(&access, &headers).await {
        return denied.into_response();
    }
    read_vm_logs(&access.reads, &query).await
}

/// A page of a VM's journal, for anyone (no `[access]`).
async fn open_vm_logs(State(reads): State<Reads>, Query(query): Query<VmLogsQuery>) -> Response {
    read_vm_logs(&reads, &query).await
}

/// Reads the page through the control plane's `getWorker`.
async fn read_vm_logs(reads: &Reads, query: &VmLogsQuery) -> Response {
    let call = {
        let atlas: serde_json::Value =
            serde_json::from_slice(&reads.atlas.borrow()).unwrap_or_default();
        read_logs(&query.target, &query.service, query.after, &atlas)
    };
    let call = match call {
        Ok(call) => call,
        Err(why) => return (StatusCode::BAD_REQUEST, why).into_response(),
    };
    let Some(operator) = &reads.operator else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "no control plane configured ([atlas] master_addr)",
        );
    };
    match operator.run(call).await {
        Ok(Output::Text(json)) => {
            ([(header::CONTENT_TYPE, "application/json")], json).into_response()
        }
        Ok(Output::File { .. }) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "unexpected file"),
        Err(why) => (StatusCode::BAD_GATEWAY, why).into_response(),
    }
}

async fn views(State(access): State<Access>, headers: HeaderMap) -> Response {
    let shared = access.config.views();
    let Ok(user) = user(&access, &headers).await else {
        return Json(serde_json::json!({ "shared": shared, "mine": [] })).into_response();
    };
    let groups: Vec<String> = access
        .directory
        .borrow()
        .groups_of(&user)
        .map(String::from)
        .collect();
    let groups: Vec<&str> = groups.iter().map(String::as_str).collect();
    match access.store.views(&user, &groups).await {
        Ok(mine) => Json(serde_json::json!({ "shared": shared, "mine": mine })).into_response(),
        Err(error) => failure(&error),
    }
}

#[derive(Deserialize)]
struct ViewBody {
    name: String,
    share: String,
    settings: serde_json::Value,
}

async fn save_view(
    State(access): State<Access>,
    headers: HeaderMap,
    Json(body): Json<ViewBody>,
) -> Response {
    if !same_site(&headers) {
        return refuse(StatusCode::FORBIDDEN, "missing X-Procurator header");
    }
    let user = match user(&access, &headers).await {
        Ok(user) => user,
        Err(denied) => return denied.into_response(),
    };
    let name = body.name.trim();
    if name.is_empty() || name.len() > 80 {
        return refuse(
            StatusCode::BAD_REQUEST,
            "a view needs a name of 1 to 80 characters",
        );
    }
    if !["me", "team", "everyone"].contains(&body.share.as_str()) {
        return refuse(StatusCode::BAD_REQUEST, "share is me, team or everyone");
    }
    let groups: Vec<String> = access
        .directory
        .borrow()
        .groups_of(&user)
        .map(String::from)
        .collect();
    let groups: Vec<&str> = groups.iter().map(String::as_str).collect();
    let settings = body.settings.to_string();
    match access
        .store
        .save_view((&user, name), (&body.share, &groups), &settings)
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => failure(&error),
    }
}

async fn delete_view(
    State(access): State<Access>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Response {
    if !same_site(&headers) {
        return refuse(StatusCode::FORBIDDEN, "missing X-Procurator header");
    }
    let user = match user(&access, &headers).await {
        Ok(user) => user,
        Err(denied) => return denied.into_response(),
    };
    match access.store.delete_view(&user, id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => refuse(StatusCode::NOT_FOUND, "no such view of yours"),
        Err(error) => failure(&error),
    }
}
