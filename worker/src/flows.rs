//! Operator network actions on a VM's tap (plan T32): block or throttle its
//! traffic with nftables, each rule expiring on its own, and packet capture.
//!
//! Why a `bridge` table: a VM's tap is a port of the host bridge, and
//! traffic between VMs on the bridge never reaches the `inet` hooks. Each
//! rule carries a `procurator expires=<unix time>` comment; [`sweep`]
//! deletes the expired ones every few seconds, at start too, so a worker
//! restart leaves none behind. The table is the worker's own, apart from
//! any firewall the host has.

use std::fmt::Write as _;
use std::net::Ipv4Addr;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;

const TABLE: &str = "procurator_flows";
/// Rules for traffic from the VM sit in these chains, rules for traffic to
/// it in the others; `forward` sees VM to VM, `input` and `output` VM to host.
const FROM_VM: [&str; 2] = ["forward", "input"];
const TO_VM: [&str; 2] = ["forward", "output"];
const EXPIRES: &str = "procurator expires=";
/// How often expired rules are looked for.
const SWEEP_EVERY: Duration = Duration::from_secs(5);
/// Longest filter and capture accepted.
const MAX_FILTER_SECS: u32 = 86_400;
const MAX_CAPTURE_SECS: u32 = 60;
const MAX_CAPTURE_BYTES: u32 = 16 * 1024 * 1024;

/// What a filter does to the matched traffic.
#[derive(Debug, Clone, Copy)]
pub enum Verdict {
    Block,
    /// Drops what goes over this many kilobytes per second.
    Throttle(u32),
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Adds the rules filtering `tap`'s traffic with `peer` (all of it when
/// none) for `seconds`; returns what was done.
///
/// # Errors
///
/// When the arguments are out of range or `nft` fails.
pub async fn filter(
    tap: &str,
    peer: Option<Ipv4Addr>,
    verdict: Verdict,
    seconds: u32,
) -> Result<String, String> {
    if seconds == 0 || seconds > MAX_FILTER_SECS {
        return Err(format!("seconds must be 1 to {MAX_FILTER_SECS}"));
    }
    let action = match verdict {
        Verdict::Block => String::from("drop"),
        Verdict::Throttle(0) => return Err(String::from("a throttle needs a rate above 0")),
        Verdict::Throttle(kbytes) => format!("limit rate over {kbytes} kbytes/second drop"),
    };
    let expires = now() + u64::from(seconds);
    let mut script = format!(
        "table bridge {TABLE} {{\n\
         \tchain forward {{ type filter hook forward priority -10; policy accept; }}\n\
         \tchain input {{ type filter hook input priority -10; policy accept; }}\n\
         \tchain output {{ type filter hook output priority -10; policy accept; }}\n\
         }}\n"
    );
    let peer_to = peer.map_or_default(|ip| format!(" ip daddr {ip}"));
    let peer_from = peer.map_or_default(|ip| format!(" ip saddr {ip}"));
    for chain in FROM_VM {
        let _ = writeln!(
            script,
            "add rule bridge {TABLE} {chain} iifname \"{tap}\"{peer_to} {action} comment \"{EXPIRES}{expires}\""
        );
    }
    for chain in TO_VM {
        let _ = writeln!(
            script,
            "add rule bridge {TABLE} {chain} oifname \"{tap}\"{peer_from} {action} comment \"{EXPIRES}{expires}\""
        );
    }
    nft_script(&script).await?;
    let whom = peer.map_or_else(
        || String::from("all traffic"),
        |ip| format!("traffic with {ip}"),
    );
    let what = match verdict {
        Verdict::Block => String::from("blocked"),
        Verdict::Throttle(kbytes) => format!("throttled to {kbytes} kB/s"),
    };
    Ok(format!("{whom} on {tap} {what} for {seconds} s"))
}

/// Runs an nft script from stdin.
async fn nft_script(script: &str) -> Result<(), String> {
    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("nft: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .await
            .map_err(|e| format!("nft: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .await
        .map_err(|e| format!("nft: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "nft failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Deletes the rules whose time is up. A missing table means no filters.
async fn sweep_once() -> Result<usize, String> {
    let output = Command::new("nft")
        .args(["-j", "list", "table", "bridge", TABLE])
        .stderr(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("nft: {e}"))?;
    if !output.status.success() {
        return Ok(0);
    }
    let listing: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("nft -j: {e}"))?;
    let now = now();
    let mut deleted = 0;
    for item in listing["nftables"].as_array().into_iter().flatten() {
        let rule = &item["rule"];
        let expired = rule["comment"]
            .as_str()
            .and_then(|comment| comment.strip_prefix(EXPIRES))
            .and_then(|at| at.parse::<u64>().ok())
            .is_some_and(|at| at <= now);
        let (Some(chain), Some(handle)) = (rule["chain"].as_str(), rule["handle"].as_u64()) else {
            continue;
        };
        if !expired {
            continue;
        }
        nft_script(&format!(
            "delete rule bridge {TABLE} {chain} handle {handle}\n"
        ))
        .await?;
        deleted += 1;
    }
    Ok(deleted)
}

/// Deletes expired filter rules every few seconds, until the worker stops.
/// Stops for good when `nft` cannot run (a host without nftables).
pub async fn sweep() {
    let mut ticks = tokio::time::interval(SWEEP_EVERY);
    loop {
        ticks.tick().await;
        match sweep_once().await {
            Ok(0) => {}
            Ok(deleted) => tracing::info!(deleted, "expired flow filters removed"),
            Err(error) if error.starts_with("nft: ") => {
                tracing::warn!(%error, "flow filters unavailable: no nft");
                return;
            }
            Err(error) => tracing::warn!(%error, "flow filter sweep failed"),
        }
    }
}

/// The packets on `tap` for `seconds`, as pcap, cut at `max_bytes`.
///
/// # Errors
///
/// When the arguments are out of range or tcpdump cannot run.
pub async fn capture(tap: &str, seconds: u32, max_bytes: u32) -> Result<Vec<u8>, String> {
    if seconds == 0 || seconds > MAX_CAPTURE_SECS {
        return Err(format!("seconds must be 1 to {MAX_CAPTURE_SECS}"));
    }
    let limit = usize::try_from(max_bytes.clamp(1, MAX_CAPTURE_BYTES)).unwrap_or(usize::MAX);
    let mut child = Command::new("tcpdump")
        .args(["-i", tap, "-U", "-n", "-s", "0", "-w", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("tcpdump: {e}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| String::from("tcpdump: no output"))?;
    let mut pcap = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let deadline = tokio::time::sleep(Duration::from_secs(u64::from(seconds)));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => break,
            read = stdout.read(&mut chunk) => match read {
                Ok(0) => break,
                Ok(n) => {
                    pcap.extend_from_slice(&chunk[..n]);
                    if pcap.len() >= limit {
                        pcap.truncate(limit);
                        break;
                    }
                }
                Err(e) => return Err(format!("tcpdump: {e}")),
            },
        }
    }
    let _ = child.start_kill();
    let output = child
        .wait_with_output()
        .await
        .map_err(|e| format!("tcpdump: {e}"))?;
    if pcap.is_empty() {
        return Err(format!(
            "tcpdump wrote nothing: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(pcap)
}
