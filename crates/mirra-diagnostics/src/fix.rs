use crate::model::FixAction;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct FixExecutionResult {
    pub action_id: String,
    pub succeeded: bool,
    pub message: String,
}

/// Builds the exact `netsh` argument list for adding the scoped AirPlay inbound firewall rule
/// so the user-visible preview and executed command are 100% identical.
pub fn build_firewall_netsh_args(rtsp_port: u16) -> Vec<String> {
    let mut args = vec![
        "advfirewall".to_string(),
        "firewall".to_string(),
        "add".to_string(),
        "rule".to_string(),
        "name=Mirra AirPlay".to_string(),
        "dir=in".to_string(),
        "action=allow".to_string(),
        "protocol=TCP".to_string(),
        format!("localport={rtsp_port}"),
        "remoteip=localsubnet".to_string(),
        "profile=private".to_string(),
    ];
    if let Ok(exe) = std::env::current_exe() {
        args.push(format!("program={}", exe.display()));
    }
    args
}

pub fn build_firewall_netsh_preview(rtsp_port: u16) -> String {
    let args = build_firewall_netsh_args(rtsp_port);
    let formatted: Vec<String> = args
        .into_iter()
        .map(|a| {
            if a.contains(' ') {
                format!("\"{a}\"")
            } else {
                a
            }
        })
        .collect();
    format!("netsh {}", formatted.join(" "))
}

/// Executes a vetted, non-destructive FixAction after explicit user confirmation.
pub fn apply_fix(action: &FixAction) -> FixExecutionResult {
    if action.id == "start_amds" {
        #[cfg(target_os = "windows")]
        {
            return match Command::new("sc.exe")
                .args(["start", "Apple Mobile Device Service"])
                .output()
            {
                Ok(out) if out.status.success() => FixExecutionResult {
                    action_id: action.id.clone(),
                    succeeded: true,
                    message: "Started Apple Mobile Device Service.".into(),
                },
                Ok(out) => FixExecutionResult {
                    action_id: action.id.clone(),
                    succeeded: false,
                    message: format!(
                        "Failed (may require Administrator terminal): {}",
                        String::from_utf8_lossy(&out.stdout).trim()
                    ),
                },
                Err(e) => FixExecutionResult {
                    action_id: action.id.clone(),
                    succeeded: false,
                    message: e.to_string(),
                },
            };
        }
        #[cfg(not(target_os = "windows"))]
        return FixExecutionResult {
            action_id: action.id.clone(),
            succeeded: false,
            message: "Not applicable on non-Windows hosts.".into(),
        };
    }

    if let Some(port_str) = action
        .id
        .strip_prefix("add_firewall_rule:")
        .or_else(|| (action.id == "add_firewall_rule").then_some("7000"))
    {
        let Ok(port) = port_str.parse::<u16>() else {
            return FixExecutionResult {
                action_id: action.id.clone(),
                succeeded: false,
                message: format!("Invalid firewall port in action '{}'", action.id),
            };
        };
        if port == 0 {
            return FixExecutionResult {
                action_id: action.id.clone(),
                succeeded: false,
                message: "Refusing to open TCP port 0 in Windows Firewall.".into(),
            };
        }

        #[cfg(target_os = "windows")]
        {
            let args = build_firewall_netsh_args(port);
            return match Command::new("netsh").args(&args).output() {
                Ok(out) if out.status.success() => FixExecutionResult {
                    action_id: action.id.clone(),
                    succeeded: true,
                    message: format!(
                        "Added scoped Private/LocalSubnet Windows Firewall rule 'Mirra AirPlay' (TCP {port})."
                    ),
                },
                Ok(out) => FixExecutionResult {
                    action_id: action.id.clone(),
                    succeeded: false,
                    message: format!(
                        "Failed (run PowerShell as Administrator to add Firewall rule): {}",
                        String::from_utf8_lossy(&out.stdout).trim()
                    ),
                },
                Err(e) => FixExecutionResult {
                    action_id: action.id.clone(),
                    succeeded: false,
                    message: e.to_string(),
                },
            };
        }
        #[cfg(not(target_os = "windows"))]
        return FixExecutionResult {
            action_id: action.id.clone(),
            succeeded: false,
            message: "Not applicable on non-Windows hosts.".into(),
        };
    }

    FixExecutionResult {
        action_id: action.id.clone(),
        succeeded: false,
        message: format!("Unknown fix action '{}'", action.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firewall_preview_matches_executed_args_and_is_localsubnet_scoped() {
        let args = build_firewall_netsh_args(7000);
        let preview = build_firewall_netsh_preview(7000);
        assert!(args.iter().any(|a| a == "localport=7000"));
        assert!(args.iter().any(|a| a == "remoteip=localsubnet"));
        assert!(args.iter().any(|a| a == "profile=private"));
        assert!(!args.iter().any(|a| a.contains("7100")));
        assert!(preview.contains("localport=7000"));
        assert!(preview.contains("remoteip=localsubnet"));
        assert!(preview.contains("profile=private"));
    }
}
