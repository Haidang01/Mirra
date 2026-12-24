use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionType {
    Usb,
    Wifi,
    Mock,
}

impl fmt::Display for ConnectionType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectionType::Usb => write!(f, "USB"),
            ConnectionType::Wifi => write!(f, "Wi-Fi"),
            ConnectionType::Mock => write!(f, "Mock"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceState {
    Discovered,
    Paired,
    NeedsTrust,
    NeedsDeveloperMode,
    Ready,
    Streaming,
    Disconnected,
}

impl fmt::Display for DeviceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeviceState::Discovered => write!(f, "Discovered"),
            DeviceState::Paired => write!(f, "Paired"),
            DeviceState::NeedsTrust => write!(f, "Needs Trust"),
            DeviceState::NeedsDeveloperMode => write!(f, "Dev Mode Off"),
            DeviceState::Ready => write!(f, "Ready"),
            DeviceState::Streaming => write!(f, "Streaming"),
            DeviceState::Disconnected => write!(f, "Disconnected"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub udid: String,
    pub device_id: Option<u32>,
    pub name: String,
    pub product_type: Option<String>,
    pub ios_version: Option<String>,
    pub connection: ConnectionType,
    pub ip_address: Option<String>,
    pub state: DeviceState,
}

impl DeviceInfo {
    pub fn short_udid(&self) -> String {
        if self.udid.len() <= 10 {
            self.udid.clone()
        } else {
            format!("{}…{}", &self.udid[..6], &self.udid[self.udid.len() - 4..])
        }
    }
}
