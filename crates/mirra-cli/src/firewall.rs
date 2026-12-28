//! Waits for the user to answer Windows Firewall when Mirra listens for the first time.
//!
//! Until then Windows turns the iPhone away. It finds the receiver at once, over Bluetooth or the
//! network, and after a refused connection does not ask again until the receiver is announced anew.

use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::time::{Duration, Instant};
use tracing::{info, warn};
use windows::core::{w, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
};

/// Windows asks at once when it asks at all.
const ASKING: Duration = Duration::from_secs(2);
/// For reading the question and answering it.
const ANSWERING: Duration = Duration::from_secs(45);
const CHECK: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Allowed,
    /// What Windows notes while it asks, and when the user refuses.
    Blocked,
}

/// Makes Windows ask now, before the iPhone knows about the receiver on `port`, and waits for the
/// answer. Returns at once when the user was asked before.
pub fn wait_for_answer(port: u16) {
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    if answer_for(&program).is_some() {
        return;
    }
    let Ok(_listening) = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)) else {
        return;
    };
    let start = Instant::now();
    loop {
        std::thread::sleep(CHECK);
        let waited = start.elapsed();
        match answer_for(&program) {
            Some(Answer::Allowed) => {
                info!("Windows Firewall lets the iPhone in after {waited:.1?}");
                return;
            }
            None if waited > ASKING => return,
            Some(Answer::Blocked) if waited > ANSWERING => {
                warn!("Windows Firewall keeps the iPhone out");
                return;
            }
            _ => {}
        }
    }
}

fn answer_for(program: &Path) -> Option<Answer> {
    let program = program.to_string_lossy();
    let answers: Vec<_> = rules()
        .iter()
        .filter_map(|rule| answer_in(rule, &program))
        .collect();
    // Like Windows: one rule that blocks outweighs those that allow.
    [Answer::Blocked, Answer::Allowed]
        .into_iter()
        .find(|answer| answers.contains(answer))
}

/// What `rule` says about connections to `program`.
fn answer_in(rule: &str, program: &str) -> Option<Answer> {
    let value = |name: &str| {
        rule.split('|')
            .filter_map(|part| part.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    };
    let is_about = value("App")?.to_lowercase() == program.to_lowercase()
        && value("Dir") == Some("In")
        && value("Active") == Some("TRUE");
    match value("Action") {
        Some("Allow") if is_about => Some(Answer::Allowed),
        Some("Block") if is_about => Some(Answer::Blocked),
        _ => None,
    }
}

/// The rules of Windows Firewall, which every user may read.
fn rules() -> Vec<String> {
    const RULES: windows::core::PCWSTR = w!(
        "SYSTEM\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy\\FirewallRules"
    );
    let mut key = HKEY::default();
    let mut rules = Vec::new();
    let mut name = vec![0u16; 16_384];
    let mut data = vec![0u8; 65_536];
    // SAFETY: the buffers outlive the calls and their lengths are passed along; the key is closed
    // once, after its last use.
    unsafe {
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, RULES, 0, KEY_READ, &mut key) != ERROR_SUCCESS {
            return rules;
        }
        for index in 0.. {
            let mut name_len = name.len() as u32;
            let mut data_len = data.len() as u32;
            let read = RegEnumValueW(
                key,
                index,
                PWSTR(name.as_mut_ptr()),
                &mut name_len,
                None,
                None,
                Some(data.as_mut_ptr()),
                Some(&mut data_len),
            );
            if read != ERROR_SUCCESS {
                break;
            }
            let text: Vec<u16> = data[..data_len as usize]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|c| *c != 0)
                .collect();
            rules.push(String::from_utf16_lossy(&text));
        }
        let _ = RegCloseKey(key);
    }
    rules
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_user_answered() {
        let rule = |action: &str, dir: &str| {
            format!(
                "v2.10|Action={action}|Active=TRUE|Dir={dir}|Protocol=6|Profile=Private|App=C:\\programs\\mirra\\mirra.exe|Name=mirra.exe|"
            )
        };
        let program = "C:\\Programs\\Mirra\\mirra.exe";
        let answer = |rule: &str| answer_in(rule, program);
        assert_eq!(answer(&rule("Allow", "In")), Some(Answer::Allowed));
        assert_eq!(answer(&rule("Block", "In")), Some(Answer::Blocked));
        assert_eq!(answer(&rule("Allow", "Out")), None);
        assert_eq!(answer_in(&rule("Allow", "In"), "C:\\other.exe"), None);
        assert_eq!(answer("v2.10|Action=Allow|Active=TRUE|Dir=In|"), None);
    }

    #[test]
    fn finds_the_rules_of_this_pc() {
        let start = Instant::now();
        assert!(rules().iter().any(|rule| rule.contains("|Action=")));
        assert!(start.elapsed() < CHECK);
    }
}
