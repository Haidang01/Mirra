//! Video (screen mirroring) support for AirPlay 2.
//!
//! The library receives encrypted H.264/H.265 video packets, decrypts them,
//! and delivers raw NAL units to the application via [`VideoSession`].
//! The application is responsible for decoding and rendering.

use bytes::Bytes;

/// Classification of a video packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketKind {
    /// AVC (H.264) decoder configuration record.
    AvcC,
    /// HEVC (H.265) decoder configuration record.
    HvcC,
    /// Encoded video payload (decrypted by the library).
    Payload,
    /// Auxiliary binary plist data.
    Plist,
    /// Unknown packet type.
    Other(u16),
}

/// A decrypted video packet delivered to the application.
#[derive(Debug)]
pub struct VideoPacket {
    /// Packet classification.
    pub kind: PacketKind,
    /// Presentation timestamp (NTP-based, in stream time units).
    pub timestamp: u64,
    /// The phone turned its screen off and sends no picture until it is on again. Only set on
    /// decoder configurations.
    pub screen_off: bool,
    /// Packet payload (raw NAL units for Payload, config bytes for AvcC/HvcC).
    pub payload: Bytes,
}

/// What a phone says about itself, besides its model.
#[derive(Clone, Default)]
pub struct PhoneFacts {
    /// The name its user gave it.
    pub name: Option<String>,
    pub os_version: Option<String>,
    pub os_build: Option<String>,
    pub address: Option<std::net::IpAddr>,
}

/// Factory for creating video sessions. Implement this to receive video data.
pub trait VideoHandler: Send + Sync + 'static {
    /// Called right before `video_init` with the key of a phone that entered the PIN.
    fn phone_verified(&self, _public_key: &[u8; 32]) {}
    /// Called right before `video_init` with what the phone is, for example `iPhone15,3`.
    fn phone_model(&self, _model: Option<&str>) {}
    /// Called right after `phone_model`.
    fn phone_facts(&self, _facts: PhoneFacts) {}
    /// Called when a new video stream is established.
    fn video_init(&self) -> Box<dyn VideoSession>;
}

/// Per-stream video session receiving decrypted video packets.
///
/// Created by [`VideoHandler::video_init`]. Dropped when the stream ends.
pub trait VideoSession: Send + Sync {
    /// Called for each decrypted video packet.
    fn on_video(&mut self, packet: VideoPacket);

    /// Called when the video stream ends (client disconnected or error).
    fn on_video_end(&mut self) {}
}
