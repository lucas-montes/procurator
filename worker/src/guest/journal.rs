//! One line of the guest agent's stream: a journal entry exported as JSON
//! (`journalctl --output=json`, `nix/lib/vm/guest-agent.nix`).

use std::borrow::Cow;

use serde::Deserialize;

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
}

/// journald exports non-UTF-8 or control-character messages as byte arrays.
#[derive(Deserialize)]
#[serde(untagged)]
enum Message<'a> {
    Text(#[serde(borrow)] Cow<'a, str>),
    Bytes(Vec<u8>),
}

/// Parses one exported entry; `None` when the line isn't one.
pub fn parse(line: &[u8]) -> Option<LogEntry> {
    let entry: Entry<'_> = serde_json::from_slice(line).ok()?;
    let at_us: i64 = entry
        .realtime
        .as_deref()
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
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
    Some(LogEntry::new(at_us, unit, priority, message))
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn reads_a_service_line() {
        let entry = parse(
            br#"{"__REALTIME_TIMESTAMP":"1700000000123456","_SYSTEMD_UNIT":"pcr-api.service","PRIORITY":"3","MESSAGE":"boom"}"#,
        )
        .unwrap();
        assert_eq!(entry.at_us(), 1_700_000_000_123_456);
        assert_eq!(entry.unit(), "pcr-api.service");
        assert_eq!(entry.priority(), 3);
        assert_eq!(entry.message(), "boom");
    }

    #[test]
    fn decodes_byte_messages_and_skips_garbage() {
        let entry = parse(br#"{"MESSAGE":[104,105]}"#).unwrap();
        assert_eq!(entry.message(), "hi");
        assert!(parse(b"not json").is_none());
    }
}
