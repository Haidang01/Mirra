use chrono::{DateTime, Utc};
use mirra_core::CapabilitySnapshot;
use serde::{Deserialize, Serialize};
use std::fmt;

pub const REPORT_SCHEMA_V2: &str = "mirra.diagnostic_report.v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
    Skipped,
}

impl fmt::Display for CheckStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckStatus::Pass => write!(f, "PASS"),
            CheckStatus::Warn => write!(f, "WARN"),
            CheckStatus::Fail => write!(f, "FAIL"),
            CheckStatus::Skipped => write!(f, "SKIP"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckLayer {
    L1UsbAndAppleServices,
    L2DiscoveryAndPairing,
    L3DeveloperMode,
    L4CoreDeviceTunnel,
    L5WdaRunner,
    L6FirewallAndMdns,
    L7WifiAndNetwork,
    L8GpuAndMediaDecoder,
}

impl CheckLayer {
    pub fn label(&self) -> &'static str {
        match self {
            CheckLayer::L1UsbAndAppleServices => "L1: USB & Apple Services",
            CheckLayer::L2DiscoveryAndPairing => "L2: Device Discovery & Pairing",
            CheckLayer::L3DeveloperMode => "L3: Developer Mode & Trust",
            CheckLayer::L4CoreDeviceTunnel => "L4: iOS 17+ CoreDevice / DDI",
            CheckLayer::L5WdaRunner => "L5: WebDriverAgent (WDA)",
            CheckLayer::L6FirewallAndMdns => "L6: Windows Firewall & mDNS",
            CheckLayer::L7WifiAndNetwork => "L7: Local Wi-Fi & Network",
            CheckLayer::L8GpuAndMediaDecoder => "L8: GPU & Media Foundation",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixAction {
    pub id: String,
    pub description: String,
    pub requires_admin: bool,
    pub command_preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticCheck {
    pub code: String,
    pub layer: CheckLayer,
    pub title: String,
    pub status: CheckStatus,
    pub summary: String,
    pub details: Option<String>,
    pub remediation: Option<String>,
    pub fix_action: Option<FixAction>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticReport {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    pub generated_at: DateTime<Utc>,
    pub os: String,
    pub arch: String,
    pub checks: Vec<DiagnosticCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<CapabilitySnapshot>,
    pub redacted: bool,
}

fn default_schema_version() -> String {
    REPORT_SCHEMA_V2.to_string()
}

impl DiagnosticReport {
    pub fn count_by_status(&self, status: CheckStatus) -> usize {
        self.checks.iter().filter(|c| c.status == status).count()
    }

    pub fn has_failures(&self) -> bool {
        self.count_by_status(CheckStatus::Fail) > 0
    }

    pub fn fixable_actions(&self) -> Vec<&FixAction> {
        self.checks
            .iter()
            .filter_map(|c| c.fix_action.as_ref())
            .collect()
    }

    /// Returns a privacy-safe copy with UDIDs, private IPv4/IPv6, user paths, emails, tokens,
    /// and device names redacted for bug reports (ADR-09 / F16).
    pub fn redacted(&self) -> Self {
        let mut clone = self.clone();
        clone.redacted = true;
        for check in &mut clone.checks {
            check.summary = redact_sensitive(&check.summary);
            if let Some(d) = &check.details {
                check.details = Some(redact_sensitive(d));
            }
            if let Some(r) = &check.remediation {
                check.remediation = Some(redact_sensitive(r));
            }
        }
        if let Some(caps) = &mut clone.capabilities {
            for res in &mut caps.results {
                res.summary = redact_sensitive(&res.summary);
                if let Some(d) = &res.detail {
                    res.detail = Some(redact_sensitive(d));
                }
            }
            for dec in &mut caps.decisions {
                dec.user_message = redact_sensitive(&dec.user_message);
            }
        }
        clone
    }
}

pub fn redact_sensitive(input: &str) -> String {
    // Strip PEM / private key / pairing secret blocks immediately before tokenizing
    if input.contains("BEGIN PRIVATE KEY")
        || input.contains("BEGIN RSA PRIVATE KEY")
        || input.contains("BEGIN EC PRIVATE KEY")
        || input.contains("alt_irk")
        || input.contains("HostPrivateKey")
        || input.contains("RootPrivateKey")
    {
        return "<REDACTED-SECRET-MATERIAL>".to_string();
    }

    let mut out = String::with_capacity(input.len());
    for token in input.split_inclusive(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '"' | '\'')
    }) {
        let trimmed = token.trim_end_matches(|c: char| {
            c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '"' | '\'')
        });
        let suffix = &token[trimmed.len()..];

        if is_private_ipv4(trimmed) {
            out.push_str("<LAN-IP>");
            out.push_str(suffix);
        } else if is_sensitive_ipv6(trimmed) {
            out.push_str("<IPV6-ADDR>");
            out.push_str(suffix);
        } else if looks_like_udid(trimmed) {
            let clean = trimmed.trim_matches(|c| matches!(c, '(' | ')' | '\'' | '"'));
            let tail = &clean[clean.len().saturating_sub(4)..];
            out.push_str(&format!("<UDID-****{tail}>"));
            out.push_str(suffix);
        } else if looks_like_email(trimmed) {
            out.push_str("<EMAIL>");
            out.push_str(suffix);
        } else if looks_like_user_path(trimmed) {
            out.push_str("<USER-PATH>");
            out.push_str(suffix);
        } else if looks_like_url_with_query_or_creds(trimmed) {
            out.push_str(&redact_url(trimmed));
            out.push_str(suffix);
        } else {
            out.push_str(token);
        }
    }
    out
}

fn is_private_ipv4(s: &str) -> bool {
    let clean = s.trim_end_matches('.').split(':').next().unwrap_or(s);
    if let Ok(ip) = clean.parse::<std::net::Ipv4Addr>() {
        ip.is_private() || ip.is_link_local()
    } else {
        false
    }
}

fn is_sensitive_ipv6(s: &str) -> bool {
    let clean = s
        .trim_matches(|c| c == '[' || c == ']')
        .split('%')
        .next()
        .unwrap_or(s);
    if !clean.contains(':') {
        return false;
    }
    if let Ok(ip) = clean.parse::<std::net::Ipv6Addr>() {
        !ip.is_loopback() && !ip.is_unspecified()
    } else {
        false
    }
}

fn looks_like_email(s: &str) -> bool {
    if let Some((local, domain)) = s.split_once('@') {
        !local.is_empty() && domain.contains('.') && !domain.contains('/') && domain.len() >= 3
    } else {
        false
    }
}

fn looks_like_user_path(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains(":\\users\\")
        || lower.starts_with("/users/")
        || lower.starts_with("/home/")
        || lower.contains("\\appdata\\")
}

fn looks_like_url_with_query_or_creds(s: &str) -> bool {
    (s.starts_with("http://") || s.starts_with("https://")) && (s.contains('?') || s.contains('@'))
}

fn redact_url(s: &str) -> String {
    let without_query = s.split('?').next().unwrap_or(s);
    if let Some((scheme, rest)) = without_query.split_once("://") {
        if let Some((_, host_and_path)) = rest.split_once('@') {
            return format!("{scheme}://<REDACTED-CREDS>@{host_and_path}");
        }
    }
    format!("{without_query}?<REDACTED-QUERY>")
}

fn looks_like_udid(s: &str) -> bool {
    let clean = s.trim_matches(|c| c == '(' || c == ')' || c == '\'' || c == '"');
    // Classic 40-hex UDID or modern 00008110-001A2B3C4D5E6F7A (25 chars with hyphen)
    let is_legacy = clean.len() == 40 && clean.chars().all(|c| c.is_ascii_hexdigit());
    let is_modern = clean.len() == 25
        && clean.as_bytes()[8] == b'-'
        && clean
            .chars()
            .enumerate()
            .all(|(i, c)| i == 8 || c.is_ascii_hexdigit());
    is_legacy || is_modern
}

/// Exports a privacy-redacted JSON snapshot of streaming telemetry.
/// Strips any private IPs, UDIDs, emails, user paths, or secret material from `last_error`.
pub fn export_safe_telemetry_json(snapshot: &mirra_core::TelemetrySnapshot) -> String {
    let mut sanitized = snapshot.clone();
    sanitized.last_error = sanitized.last_error.as_deref().map(redact_sensitive);
    serde_json::to_string_pretty(&sanitized).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_telemetry_export_redacts_secrets_and_preserves_unavailable_optical_confidence() {
        let mut snap = mirra_core::TelemetrySnapshot::default();
        snap.session_epoch = 4;
        snap.unique_frames_presented = 120;
        snap.last_error = Some(
            "Peer 192.168.1.88 udid 00008120-000A1B2C3D4E201E failed at C:\\Users\\Minh\\AppData\\Local\\Mirra"
                .to_string(),
        );
        let json = export_safe_telemetry_json(&snap);
        assert!(!json.contains("192.168.1.88"));
        assert!(!json.contains("00008120-000A1B2C3D4E201E"));
        assert!(!json.contains("Minh"));
        assert!(json.contains("<LAN-IP>"));
        assert!(json.contains("<UDID-****201E>"));
        assert!(json.contains("\"capture_to_display_confidence\": \"unavailable\""));
    }

    #[test]
    fn redacts_udid_and_private_ip_only() {
        let raw = "Connected device 00008110-001A2B3C4D5E6F7A at 192.168.1.42 via 127.0.0.1:27015";
        let masked = redact_sensitive(raw);
        assert!(masked.contains("<UDID-****6F7A>"));
        assert!(masked.contains("<LAN-IP>"));
        assert!(masked.contains("127.0.0.1:27015"));
    }

    #[test]
    fn privacy_gauntlet_redacts_ipv6_paths_emails_urls_and_keys() {
        let cases = [
            (
                "Device IP fe80::1a2b:3c4d:5e6f:7890%12 online",
                "fe80::",
                "<IPV6-ADDR>",
            ),
            (
                "Saved at C:\\Users\\Alice\\AppData\\Local\\Mirra\\config.json",
                "Alice",
                "<USER-PATH>",
            ),
            (
                "Apple ID user.name@icloud.com detected",
                "icloud.com",
                "<EMAIL>",
            ),
            (
                "Endpoint https://admin:s3cr3t@192.168.1.9:8100/status?token=abc123",
                "s3cr3t",
                "<REDACTED-CREDS>",
            ),
            (
                "-----BEGIN PRIVATE KEY----- MIIEvA...",
                "MIIEvA",
                "<REDACTED-SECRET-MATERIAL>",
            ),
            (
                "Pairing contains alt_irk=deadbeef",
                "deadbeef",
                "<REDACTED-SECRET-MATERIAL>",
            ),
            (
                "Peer (10.0.0.55) paired with (00008110-001A2B3C4D5E6F7A).",
                "10.0.0.55",
                "<LAN-IP>",
            ),
        ];
        for (input, forbidden, expected_marker) in cases {
            let masked = redact_sensitive(input);
            assert!(
                !masked.contains(forbidden),
                "leaked '{forbidden}' in masked output: {masked}"
            );
            assert!(
                masked.contains(expected_marker),
                "expected marker '{expected_marker}' in masked output: {masked}"
            );
        }
    }
}
