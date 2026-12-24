use mirra_core::{ConnectionType, DeviceInfo, DeviceState, MirraError, Result};
use plist::{Dictionary, Value};
use std::io::Cursor;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const USBMUXD_PROTOCOL_PLIST: u32 = 1;
const USBMUXD_MSG_PLIST: u32 = 8;
const USBMUXD_HEADER_LEN: usize = 16;

static NEXT_TAG: AtomicU32 = AtomicU32::new(1);

#[derive(Debug, Clone)]
pub struct UsbmuxdDevice {
    pub device_id: u32,
    pub udid: String,
    pub connection_type: ConnectionType,
    pub product_id: Option<u32>,
    pub ip_address: Option<String>,
}

impl UsbmuxdDevice {
    pub fn into_device_info(self, paired: bool) -> DeviceInfo {
        let name = format!("iPhone ({})", &self.udid[..self.udid.len().min(8)]);
        DeviceInfo {
            udid: self.udid,
            device_id: Some(self.device_id),
            name,
            product_type: self.product_id.map(|id| format!("Apple-PID-0x{id:04X}")),
            ios_version: None,
            connection: self.connection_type,
            ip_address: self.ip_address,
            state: if paired {
                DeviceState::Paired
            } else {
                DeviceState::NeedsTrust
            },
        }
    }
}

/// Pure-Rust client speaking the Apple `usbmuxd` binary-framed plist protocol.
/// On Windows, Apple Mobile Device Service listens on `127.0.0.1:27015`.
#[derive(Debug, Clone)]
pub struct UsbmuxdClient {
    endpoint: String,
    timeout: Duration,
}

impl UsbmuxdClient {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            timeout: Duration::from_secs(3),
        }
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    async fn connect_raw(&self) -> Result<TcpStream> {
        let stream = if let Ok(sock_addr) = self.endpoint.parse::<std::net::SocketAddr>() {
            crate::wireless::tunnel::connect_tuned_tcp(sock_addr, self.timeout, 4 * 1024 * 1024)
                .await
                .map_err(|e| MirraError::UsbmuxdUnreachable {
                    endpoint: self.endpoint.clone(),
                    reason: e.to_string(),
                })?
        } else {
            let s = timeout(self.timeout, TcpStream::connect(&self.endpoint))
                .await
                .map_err(|_| MirraError::UsbmuxdUnreachable {
                    endpoint: self.endpoint.clone(),
                    reason: "connection timed out".to_string(),
                })?
                .map_err(|e| MirraError::UsbmuxdUnreachable {
                    endpoint: self.endpoint.clone(),
                    reason: e.to_string(),
                })?;
            let _ = s.set_nodelay(true);
            s
        };
        Ok(stream)
    }

    /// Probes whether `usbmuxd` accepts TCP connections.
    pub async fn ping(&self) -> Result<()> {
        let _stream = self.connect_raw().await?;
        Ok(())
    }

    /// Lists all USB and Wi-Fi devices currently tracked by `usbmuxd`.
    pub async fn list_devices(&self) -> Result<Vec<UsbmuxdDevice>> {
        let mut stream = self.connect_raw().await?;
        let mut req = Dictionary::new();
        req.insert("MessageType".into(), Value::String("ListDevices".into()));
        req.insert(
            "ClientVersionString".into(),
            Value::String("Mirra-0.1".into()),
        );
        req.insert("ProgName".into(), Value::String("mirra".into()));

        send_plist_packet(&mut stream, &Value::Dictionary(req)).await?;
        let resp = recv_plist_packet(&mut stream, self.timeout).await?;

        let dict = resp.as_dictionary().ok_or_else(|| MirraError::Protocol {
            stage: "usbmuxd::list_devices".into(),
            message: "expected plist dictionary".into(),
        })?;

        let mut devices = Vec::new();
        if let Some(list) = dict.get("DeviceList").and_then(|v| v.as_array()) {
            for item in list {
                if let Some(dev) = parse_usbmuxd_device_entry(item) {
                    devices.push(dev);
                }
            }
        }
        Ok(devices)
    }

    /// Checks whether a valid pairing record exists for `udid` inside `usbmuxd`.
    pub async fn has_pair_record(&self, udid: &str) -> Result<bool> {
        Ok(self.read_pair_record_bytes(udid).await.is_ok())
    }

    /// Reads the raw XML/binary `PairRecordData` plist bytes for `udid` from `usbmuxd`.
    /// Used to authenticate direct unicast Wi-Fi `lockdownd` (TCP 62078) connections without mDNS.
    pub async fn read_pair_record_bytes(&self, udid: &str) -> Result<Vec<u8>> {
        let mut stream = self.connect_raw().await?;
        let mut req = Dictionary::new();
        req.insert("MessageType".into(), Value::String("ReadPairRecord".into()));
        req.insert("PairRecordID".into(), Value::String(udid.to_string()));
        req.insert(
            "ClientVersionString".into(),
            Value::String("Mirra-0.1".into()),
        );
        req.insert("ProgName".into(), Value::String("mirra".into()));

        send_plist_packet(&mut stream, &Value::Dictionary(req)).await?;
        let resp = recv_plist_packet(&mut stream, self.timeout).await?;

        let dict = resp.as_dictionary().ok_or_else(|| MirraError::Protocol {
            stage: "usbmuxd::read_pair_record".into(),
            message: "expected plist dictionary".into(),
        })?;

        dict.get("PairRecordData")
            .and_then(|v| v.as_data())
            .map(|b| b.to_vec())
            .ok_or_else(|| MirraError::Protocol {
                stage: "usbmuxd::read_pair_record".into(),
                message: format!("No PairRecordData found in usbmuxd for {udid}"),
            })
    }

    /// Opens a direct raw TCP tunnel to `device_port` on the given iOS `device_id`.
    pub async fn connect_device_port(&self, device_id: u32, device_port: u16) -> Result<TcpStream> {
        let mut stream = self.connect_raw().await?;
        let mut req = Dictionary::new();
        req.insert("MessageType".into(), Value::String("Connect".into()));
        req.insert("DeviceID".into(), Value::Integer((device_id as i64).into()));
        // Apple usbmuxd expects the TCP port in network byte order (big-endian u16 stored as integer).
        let port_be = u16::from_be(device_port);
        req.insert("PortNumber".into(), Value::Integer((port_be as i64).into()));
        req.insert(
            "ClientVersionString".into(),
            Value::String("Mirra-0.1".into()),
        );
        req.insert("ProgName".into(), Value::String("mirra".into()));

        send_plist_packet(&mut stream, &Value::Dictionary(req)).await?;
        let resp = recv_plist_packet(&mut stream, self.timeout).await?;

        let dict = resp.as_dictionary().ok_or_else(|| MirraError::Protocol {
            stage: "usbmuxd::connect".into(),
            message: "expected plist dictionary".into(),
        })?;

        let code = dict
            .get("Number")
            .and_then(|v| v.as_signed_integer())
            .unwrap_or(-1);

        if code != 0 {
            let reason = match code {
                2 => "device not connected",
                3 => "connection refused (service/port not listening on iPhone)",
                _ => "unknown usbmuxd error",
            };
            return Err(MirraError::Protocol {
                stage: "usbmuxd::connect".into(),
                message: format!(
                    "connect to device {device_id}:{device_port} failed (code {code}: {reason})"
                ),
            });
        }

        let _ = stream.set_nodelay(true);
        Ok(stream)
    }
}

pub fn encode_plist_packet(payload: &Value, tag: u32) -> Result<Vec<u8>> {
    let mut xml_buf = Vec::new();
    plist::to_writer_xml(&mut xml_buf, payload).map_err(|e| MirraError::Protocol {
        stage: "usbmuxd::encode".into(),
        message: e.to_string(),
    })?;

    let total_len = (USBMUXD_HEADER_LEN + xml_buf.len()) as u32;
    let mut packet = Vec::with_capacity(total_len as usize);
    packet.extend_from_slice(&total_len.to_le_bytes());
    packet.extend_from_slice(&USBMUXD_PROTOCOL_PLIST.to_le_bytes());
    packet.extend_from_slice(&USBMUXD_MSG_PLIST.to_le_bytes());
    packet.extend_from_slice(&tag.to_le_bytes());
    packet.extend_from_slice(&xml_buf);
    Ok(packet)
}

fn send_plist_packet<'a>(
    stream: &'a mut TcpStream,
    payload: &Value,
) -> impl std::future::Future<Output = Result<u32>> + Send + 'a {
    let tag = NEXT_TAG.fetch_add(1, Ordering::Relaxed);
    let encoded = encode_plist_packet(payload, tag);
    async move {
        let packet = encoded?;
        stream.write_all(&packet).await?;
        stream.flush().await?;
        Ok(tag)
    }
}

async fn recv_plist_packet(stream: &mut TcpStream, io_timeout: Duration) -> Result<Value> {
    let mut header = [0u8; USBMUXD_HEADER_LEN];
    timeout(io_timeout, stream.read_exact(&mut header))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "usbmuxd::recv_header".into(),
            message: "timed out reading usbmuxd header".into(),
        })??;

    let total_len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if total_len < USBMUXD_HEADER_LEN || total_len > 8 * 1024 * 1024 {
        return Err(MirraError::Protocol {
            stage: "usbmuxd::recv_header".into(),
            message: format!("invalid usbmuxd packet length: {total_len}"),
        });
    }

    let body_len = total_len - USBMUXD_HEADER_LEN;
    let mut body = vec![0u8; body_len];
    timeout(io_timeout, stream.read_exact(&mut body))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "usbmuxd::recv_body".into(),
            message: "timed out reading usbmuxd body".into(),
        })??;

    plist::from_reader(Cursor::new(body)).map_err(|e| MirraError::Protocol {
        stage: "usbmuxd::decode_plist".into(),
        message: e.to_string(),
    })
}

fn parse_usbmuxd_device_entry(val: &Value) -> Option<UsbmuxdDevice> {
    let dict = val.as_dictionary()?;
    let device_id = dict.get("DeviceID")?.as_unsigned_integer()? as u32;
    let props = dict.get("Properties")?.as_dictionary()?;
    let udid = props.get("SerialNumber")?.as_string()?.to_string();
    let conn_str = props
        .get("ConnectionType")
        .and_then(|v| v.as_string())
        .unwrap_or("USB");

    let connection_type = if conn_str.eq_ignore_ascii_case("Network") {
        ConnectionType::Wifi
    } else {
        ConnectionType::Usb
    };

    let product_id = props
        .get("ProductID")
        .and_then(|v| v.as_unsigned_integer())
        .map(|v| v as u32);

    let ip_address = props
        .get("NetworkAddress")
        .and_then(|v| v.as_data())
        .and_then(parse_sockaddr_bytes)
        .map(|ip| ip.to_string());

    Some(UsbmuxdDevice {
        device_id,
        udid,
        connection_type,
        product_id,
        ip_address,
    })
}

/// Parses BSD/Apple `sockaddr_in` / `sockaddr_in6` raw bytes from `usbmuxd` NetworkAddress.
pub fn parse_sockaddr_bytes(bytes: &[u8]) -> Option<IpAddr> {
    if bytes.len() >= 8 && (bytes[1] == 2 || bytes[0] == 2) {
        // AF_INET = 2 (macOS/iOS sockaddr_in has [len, family, port_hi, port_lo, a, b, c, d])
        let ip = Ipv4Addr::new(bytes[4], bytes[5], bytes[6], bytes[7]);
        return Some(IpAddr::V4(ip));
    }
    if bytes.len() >= 24 && (bytes[1] == 30 || bytes[1] == 10 || bytes[0] == 23) {
        // AF_INET6 (30 on Darwin, 10 on Linux, 23 on Windows)
        let mut octets = [0u8; 16];
        octets.copy_from_slice(&bytes[8..24]);
        return Some(IpAddr::V6(Ipv6Addr::from(octets)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_usbmuxd_plist_header() {
        let mut req = Dictionary::new();
        req.insert("MessageType".into(), Value::String("ListDevices".into()));
        let pkt = encode_plist_packet(&Value::Dictionary(req), 42).unwrap();
        let len = u32::from_le_bytes(pkt[0..4].try_into().unwrap()) as usize;
        let proto = u32::from_le_bytes(pkt[4..8].try_into().unwrap());
        let msg = u32::from_le_bytes(pkt[8..12].try_into().unwrap());
        let tag = u32::from_le_bytes(pkt[12..16].try_into().unwrap());

        assert_eq!(len, pkt.len());
        assert_eq!(proto, 1);
        assert_eq!(msg, 8);
        assert_eq!(tag, 42);
    }

    #[test]
    fn parses_darwin_ipv4_sockaddr() {
        let sockaddr = [16u8, 2, 0, 0, 192, 168, 1, 55, 0, 0, 0, 0, 0, 0, 0, 0];
        let ip = parse_sockaddr_bytes(&sockaddr).unwrap();
        assert_eq!(ip.to_string(), "192.168.1.55");
    }
}
