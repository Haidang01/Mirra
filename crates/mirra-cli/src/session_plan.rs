//! Shared preflight & session mode planner for GUI Control Hub, CLI, and TUI.

use mirra_core::{
    CapabilityKind, CapabilitySnapshot, CapabilityState, MirraError, Result, SessionMode,
};
use mirra_diagnostics::CapabilityRegistry;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum PreflightDecision {
    Eligible,
    Blocked {
        mode: SessionMode,
        blocking_keys: Vec<CapabilityKind>,
        alternatives: Vec<SessionMode>,
        user_message: String,
    },
}

/// Evaluates whether `mode` is eligible under the given `CapabilitySnapshot` (pure function).
pub fn evaluate_preflight(mode: SessionMode, snapshot: &CapabilitySnapshot) -> PreflightDecision {
    let Some(dec) = snapshot.decision(mode) else {
        return PreflightDecision::Eligible;
    };

    // Only enforce host-level blocking capabilities (GPU, Media Foundation, H.264, HEVC)
    // in host preflight; device/network capabilities are checked during live device discovery/connect.
    let host_blockers: Vec<CapabilityKind> = dec
        .blocking_keys
        .iter()
        .copied()
        .filter(|k| {
            matches!(
                k,
                CapabilityKind::GpuRenderer
                    | CapabilityKind::MediaFoundationPlatform
                    | CapabilityKind::DecoderH264
                    | CapabilityKind::DecoderHevc
            )
        })
        .collect();

    if host_blockers.is_empty() {
        return PreflightDecision::Eligible;
    }

    // Check if the only blocker is Unknown vs definite Unavailable/RequiresSetup/Unsupported
    let all_usable = host_blockers
        .iter()
        .all(|k| snapshot.state_of(*k).is_usable());
    if all_usable {
        return PreflightDecision::Eligible;
    }

    PreflightDecision::Blocked {
        mode,
        blocking_keys: host_blockers,
        alternatives: dec.alternatives.clone(),
        user_message: dec.user_message.clone(),
    }
}

/// Convenience helper for CLI/GUI entrypoints that runs cached host preflight and converts
/// a blocked decision into a typed `MirraError::Video` / `MirraError::Window`.
pub fn ensure_host_preflight(registry: &CapabilityRegistry, mode: SessionMode) -> Result<()> {
    let snapshot = registry.get_host_snapshot(false);
    match evaluate_preflight(mode, &snapshot) {
        PreflightDecision::Eligible => Ok(()),
        PreflightDecision::Blocked {
            blocking_keys,
            user_message,
            ..
        } => {
            if blocking_keys.contains(&CapabilityKind::GpuRenderer) {
                Err(MirraError::Window(user_message))
            } else {
                let code = blocking_keys
                    .first()
                    .map(|k| format!("{k:?}"))
                    .unwrap_or_else(|| "CAPABILITY".to_string());
                let state = blocking_keys
                    .first()
                    .map(|k| snapshot.state_of(*k))
                    .unwrap_or(CapabilityState::Unknown);
                Err(MirraError::Video(format!(
                    "[PREFLIGHT:{code}:{state:?}] {user_message}"
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirra_core::{CapabilityKey, CapabilityResult};

    fn cap(kind: CapabilityKind, state: CapabilityState) -> CapabilityResult {
        CapabilityResult {
            key: CapabilityKey::host(kind),
            generation: 1,
            state,
            summary: String::new(),
            detail: None,
            evidence: vec![],
            action_ids: vec![],
        }
    }

    #[test]
    fn preflight_blocks_coredevice_when_hevc_missing_and_allows_wda_and_demo() {
        let snap = CapabilitySnapshot::from_results(
            1,
            vec![
                cap(CapabilityKind::GpuRenderer, CapabilityState::Available),
                cap(
                    CapabilityKind::MediaFoundationPlatform,
                    CapabilityState::Available,
                ),
                cap(CapabilityKind::DecoderH264, CapabilityState::Available),
                cap(CapabilityKind::DecoderHevc, CapabilityState::RequiresSetup),
            ],
        );
        assert!(matches!(
            evaluate_preflight(SessionMode::CoreDeviceUsb, &snap),
            PreflightDecision::Blocked { .. }
        ));
        assert!(matches!(
            evaluate_preflight(SessionMode::AirPlayViewOnly, &snap),
            PreflightDecision::Eligible
        ));
        assert!(matches!(
            evaluate_preflight(SessionMode::WdaMjpegUsb, &snap),
            PreflightDecision::Eligible
        ));
        assert!(matches!(
            evaluate_preflight(SessionMode::MockDemo, &snap),
            PreflightDecision::Eligible
        ));
    }
}
