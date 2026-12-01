//! One line of the guest agent's stream: a journal entry exported as JSON
//! (`journalctl --output=json`, `nix/lib/vm/guest-agent.nix`). Health check
//! results are entries too, with `PROCURATOR_HEALTH_*` fields
//! (`nix/lib/system/vm.nix`).

use std::borrow::Cow;

use serde::Deserialize;

use super::health::ServiceHealth;
use super::logs::LogEntry;

#[derive(Deserialize)]
struct Entry<'a> {
    #[serde(rename = "MESSAGE", borrow, default)]
    message: Option<Message<'a>>,
    #[serde(rename = "__REALTIME_TIMESTAMP", borrow, default)]
    realtime: Option<Cow<'a, str>>,
    #[serde(rename = "_SYSTEMD_UNIT", borrow, default)]
    unit: Option<Cow<'a, str>>,
    #[serde(rename = "SYSLOG_IDENTIFIER", borrow, default)]
    identifier: Option<Cow<'a, str>>,
    #[serde(rename = "PRIORITY", borrow, default)]
    priority: Option<Cow<'a, str>>,
    #[serde(rename = "PROCURATOR_HEALTH_SERVICE", borrow, default)]
    health_service: Option<Cow<'a, str>>,
    #[serde(rename = "PROCURATOR_HEALTH_STATUS", borrow, default)]
    health_status: Option<Cow<'a, str>>,
    #[serde(rename = "PROCURATOR_HEALTH_FAILURES", borrow, default)]
    health_failures: Option<Cow<'a, str>>,
    #[serde(rename = "PROCURATOR_HEALTH_OUTPUT", borrow, default)]
    health_output: Option<Cow<'a, str>>,
}

/// journald exports non-UTF-8 or control-character messages as byte arrays.
#[derive(Deserialize)]
#[serde(untagged)]
enum Message<'a> {
    Text(#[serde(borrow)] Cow<'a, str>),
    Bytes(Vec<u8>),
}

/// What one line carries: always a log entry, and a health result when it
/// is one.
#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    entry: LogEntry,
    health: Option<ServiceHealth>,
}

impl Line {
    pub fn into_parts(self) -> (LogEntry, Option<ServiceHealth>) {
        (self.entry, self.health)
    }
}

/// Parses one exported entry; `None` when the line isn't one.
pub fn parse(line: &[u8]) -> Option<Line> {
    let entry: Entry<'_> = serde_json::from_slice(line).ok()?;
    let at_us: i64 = entry
        .realtime
        .as_deref()
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
    let health = match (&entry.health_service, &entry.health_status) {
        (Some(service), Some(status)) => Some(ServiceHealth::new(
            service.as_ref().to_owned(),
            status.as_ref().to_owned(),
            entry
                .health_failures
                .as_deref()
                .and_then(|value| value.parse().ok())
                .unwrap_or_default(),
            at_us / 1_000_000,
            entry
                .health_output
                .map_or_else(String::new, Cow::into_owned),
        )),
        _ => None,
    };
    let message = match entry.message {
        Some(Message::Text(text)) => text.into_owned(),
        Some(Message::Bytes(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        None => String::new(),
    };
    let unit = entry
        .unit
        .or(entry.identifier)
        .map_or_else(String::new, Cow::into_owned);
    let priority = entry
        .priority
        .as_deref()
        .and_then(|value| value.parse().ok())
        .unwrap_or(6);
    Some(Line {
        entry: LogEntry::new(at_us, unit, priority, message),
        health,
    })
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn reads_a_service_line() {
        let (entry, health) = parse(
            br#"{"__REALTIME_TIMESTAMP":"1700000000123456","_SYSTEMD_UNIT":"pcr-api.service","PRIORITY":"3","MESSAGE":"boom"}"#,
        )
        .unwrap()
        .into_parts();
        assert_eq!(entry.at_us(), 1_700_000_000_123_456);
        assert_eq!(entry.unit(), "pcr-api.service");
        assert_eq!(entry.priority(), 3);
        assert_eq!(entry.message(), "boom");
        assert!(health.is_none());
    }

    #[test]
    fn reads_a_health_result() {
        let (entry, health) = parse(
            br#"{"__REALTIME_TIMESTAMP":"1700000005000000","SYSLOG_IDENTIFIER":"procurator-health","MESSAGE":"health db failing: no response","PROCURATOR_HEALTH_SERVICE":"db","PROCURATOR_HEALTH_STATUS":"failing","PROCURATOR_HEALTH_FAILURES":"3","PROCURATOR_HEALTH_OUTPUT":"no response"}"#,
        )
        .unwrap()
        .into_parts();
        assert_eq!(entry.unit(), "procurator-health");
        let health = health.unwrap();
        assert_eq!(health.service(), "db");
        assert_eq!(health.status(), "failing");
        assert_eq!(health.failures(), 3);
        assert_eq!(health.checked_at(), 1_700_000_005);
        assert_eq!(health.output(), "no response");
    }

    #[test]
    fn decodes_byte_messages_and_skips_garbage() {
        let (entry, _) = parse(br#"{"MESSAGE":[104,105]}"#).unwrap().into_parts();
        assert_eq!(entry.message(), "hi");
        assert!(parse(b"not json").is_none());
    }
}
