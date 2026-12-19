//! Request spans apps log (`context/specs/request-spans.md`): one JSON line
//! per request handled (`span.kind` `server`) or made (`client`). The
//! worker counts them per caller and callee, with a latency histogram, and
//! keeps the newest per service so a trace can be put together.

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};

use serde::Deserialize;

use super::logs::LogEntry;
use super::requests::{EndpointStats, RequestCounters};

/// Who did not say: an unknown caller or peer.
const UNKNOWN: &str = "-";

/// A span line, as logged; fields named after OpenTelemetry's semantic
/// conventions.
#[derive(Deserialize)]
struct Line<'a> {
    #[serde(borrow)]
    trace_id: Cow<'a, str>,
    #[serde(borrow)]
    span_id: Cow<'a, str>,
    #[serde(borrow, default)]
    parent_span_id: Option<Cow<'a, str>>,
    #[serde(rename = "span.kind", borrow)]
    kind: Cow<'a, str>,
    #[serde(rename = "service.name", borrow, default)]
    service: Option<Cow<'a, str>>,
    #[serde(rename = "peer.service", borrow, default)]
    peer_service: Option<Cow<'a, str>>,
    #[serde(rename = "server.address", borrow, default)]
    server_address: Option<Cow<'a, str>>,
    #[serde(rename = "server.port", default)]
    server_port: Option<u16>,
    #[serde(rename = "http.request.method", borrow, default)]
    method: Option<Cow<'a, str>>,
    #[serde(rename = "http.route", borrow, default)]
    route: Option<Cow<'a, str>>,
    #[serde(rename = "http.response.status_code", default)]
    status: Option<u16>,
    #[serde(rename = "error.type", borrow, default)]
    error_type: Option<Cow<'a, str>>,
    duration_ms: f64,
    /// Unix milliseconds; absent: the journal entry's time.
    #[serde(default)]
    start_unix_ms: Option<i64>,
}

/// One kept span.
#[derive(Debug, Clone)]
pub struct Span {
    trace: String,
    id: String,
    parent: String,
    /// `server` or `client`.
    kind: String,
    service: String,
    /// `peer.service`, else `server.address[:port]`; empty: unknown.
    peer: String,
    method: String,
    route: String,
    status: u16,
    error_type: String,
    duration_ms: u64,
    start_unix_ms: i64,
}

impl Span {
    /// The span `entry` carries, if its message is one. The service is the
    /// unit's name when the line does not say.
    #[must_use]
    pub fn parse(entry: &LogEntry) -> Option<Self> {
        let message = entry.message();
        if !message.starts_with('{') {
            return None;
        }
        let line: Line<'_> = serde_json::from_str(message).ok()?;
        if line.kind != "server" && line.kind != "client" {
            return None;
        }
        let unit = entry
            .unit()
            .strip_suffix(".service")
            .unwrap_or(entry.unit());
        let peer = match (line.peer_service, line.server_address) {
            (Some(service), _) => service.into_owned(),
            (None, Some(address)) => match line.server_port {
                Some(port) => format!("{address}:{port}"),
                None => address.into_owned(),
            },
            (None, None) => String::new(),
        };
        Some(Self {
            trace: line.trace_id.into_owned(),
            id: line.span_id.into_owned(),
            parent: line.parent_span_id.map_or_default(Cow::into_owned),
            kind: line.kind.into_owned(),
            service: line
                .service
                .map_or_else(|| String::from(unit), Cow::into_owned),
            peer,
            method: line.method.map_or_default(Cow::into_owned),
            route: line.route.map_or_default(Cow::into_owned),
            status: line.status.unwrap_or_default(),
            error_type: line.error_type.map_or_default(Cow::into_owned),
            // Why the cast: a duration is never negative nor near 2^53 ms.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            duration_ms: line.duration_ms.max(0.0).round() as u64,
            start_unix_ms: line.start_unix_ms.unwrap_or(entry.at_us() / 1000),
        })
    }

    /// `server <caller> -> <callee>` or `client <caller> -> <callee>`.
    fn key(&self) -> String {
        let peer = if self.peer.is_empty() {
            UNKNOWN
        } else {
            &self.peer
        };
        if self.kind == "server" {
            format!("server {peer} -> {}", self.service)
        } else {
            format!("client {} -> {peer}", self.service)
        }
    }

    /// The status counted: a set `error.type` without one is a 500.
    fn counted_status(&self) -> u16 {
        match (self.status, self.error_type.is_empty()) {
            (0, false) => 500,
            (0, true) => 200,
            (status, _) => status,
        }
    }

    #[must_use]
    pub fn trace_id(&self) -> &str {
        &self.trace
    }

    #[must_use]
    pub fn span_id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn parent_span_id(&self) -> &str {
        &self.parent
    }

    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    #[must_use]
    pub fn peer(&self) -> &str {
        &self.peer
    }

    #[must_use]
    pub fn method(&self) -> &str {
        &self.method
    }

    #[must_use]
    pub fn route(&self) -> &str {
        &self.route
    }

    #[must_use]
    pub fn status(&self) -> u16 {
        self.status
    }

    #[must_use]
    pub fn error_type(&self) -> &str {
        &self.error_type
    }

    #[must_use]
    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    #[must_use]
    pub fn start_unix_ms(&self) -> i64 {
        self.start_unix_ms
    }
}

/// One VM's span counters and its newest spans per service.
#[derive(Debug)]
pub struct SpanStore {
    counters: RequestCounters,
    recent: BTreeMap<String, VecDeque<Span>>,
    /// Spans kept per service.
    keep: usize,
}

impl SpanStore {
    #[must_use]
    pub fn new(keep: usize) -> Self {
        Self {
            counters: RequestCounters::default(),
            recent: BTreeMap::new(),
            keep,
        }
    }

    /// Counts `span` and keeps it, dropping its service's oldest past `keep`.
    pub fn record(&mut self, span: Span) {
        self.counters
            .record(&span.key(), span.counted_status(), span.duration_ms);
        if self.keep == 0 {
            return;
        }
        let kept = match self.recent.get_mut(&span.service) {
            Some(kept) => kept,
            None => self.recent.entry(span.service.clone()).or_default(),
        };
        if kept.len() == self.keep {
            kept.pop_front();
        }
        kept.push_back(span);
    }

    /// The counters per key.
    pub fn counters(&self) -> impl Iterator<Item = (&str, &EndpointStats)> {
        self.counters.iter()
    }

    /// The kept spans of `trace_id`.
    pub fn trace<'s>(&'s self, trace_id: &'s str) -> impl Iterator<Item = &'s Span> {
        self.recent
            .values()
            .flatten()
            .filter(move |span| span.trace == trace_id)
    }
}
