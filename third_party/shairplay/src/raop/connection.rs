//! Per-connection state and RTSP request handling.

use super::MAX_NONCE_LEN;
use super::handlers_ap1 as handlers;
use super::rtsp;
use super::types::*;
#[cfg(feature = "fairplay")]
use crate::crypto::fairplay::FairPlay;
use crate::crypto::pairing::Pairing;
use crate::crypto::rsa::RsaKey;
use crate::net::server::{ConnectionHandler, HttpdCallbacks};
use crate::proto::digest;
use crate::proto::http::{HttpRequest, HttpResponse};
use std::net::SocketAddr;
use std::sync::Arc;

/// Shared state passed to each connection.
pub(crate) struct RaopShared {
    pub(crate) rsakey: Arc<RsaKey>,
    pub(crate) pairing: Arc<Pairing>,
    pub(crate) hwaddr: Vec<u8>,
    pub(crate) password: String,
    #[cfg(feature = "pipewire-auth-setup-compat")]
    pub(crate) pipewire_auth_setup_compat: bool,
    pub(crate) handler: Arc<dyn AudioHandler>,
    #[cfg(feature = "ap2")]
    pub(crate) pairing_store: Arc<dyn PairingStore>,
    /// Accessory's long-term Ed25519 identity seed (random, persisted via the store).
    #[cfg(feature = "ap2")]
    pub(crate) identity_seed: [u8; 32],
    pub(crate) output_sample_rate: Option<u32>,
    /// Only consulted by the AP2 mixdown path; dead in AP1-only builds.
    #[cfg_attr(not(feature = "ap2"), allow(dead_code))]
    pub(crate) output_max_channels: Option<u8>,
    #[cfg(feature = "ap2")]
    pub(crate) pin: Option<String>,
    #[cfg(feature = "video")]
    pub(crate) video_handler: Option<Arc<dyn crate::raop::video::VideoHandler>>,
    #[cfg(feature = "video")]
    pub(crate) mirroring_fps: i64,
    /// Set when phones must enter a PIN shown on this receiver before they may mirror.
    #[cfg(feature = "video")]
    pub(crate) screen_pin: Option<Arc<crate::raop::screen_pin::ScreenPin>>,
    /// Number of mirroring streams running now.
    #[cfg(feature = "video")]
    pub(crate) live_streams: Arc<std::sync::atomic::AtomicUsize>,
    /// Shared video encryption keys — set by audio SETUP, read by video SETUP.
    #[cfg(feature = "video")]
    pub(crate) video_ekey: Arc<std::sync::RwLock<Option<[u8; 16]>>>,
    #[cfg(feature = "video")]
    pub(crate) video_eiv: Arc<std::sync::RwLock<Option<[u8; 16]>>>,
    #[cfg(feature = "ap2")]
    pub(crate) pairing_id: String,
    /// Accessory device id (`hwaddr_airplay(hwaddr)`), computed once at build.
    #[cfg(feature = "ap2")]
    pub(crate) device_id: String,
    #[cfg(feature = "ap2")]
    pub(crate) airplay_name: String,
    /// Stop-handle for the currently-active audio session. iOS opens parallel
    /// connections (Happy Eyeballs) and switches between them; registering each
    /// new session here — and stopping the previous — keeps only the newest
    /// playout feeding the output (avoids overlapping / post-disconnect audio).
    #[cfg(feature = "ap2")]
    pub(crate) active_audio: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(feature = "hls")]
    pub(crate) hls_handler: Option<Arc<dyn crate::raop::hls::HlsHandler>>,
}

#[cfg(feature = "ap2")]
impl RaopShared {
    /// Feature bits of this receiver, as advertised everywhere.
    pub(crate) fn features(&self) -> u64 {
        crate::net::features::receiver_features_for_pairing(self.pin.is_some())
            | self.legacy_pairing_bit()
    }

    #[cfg(feature = "video")]
    fn legacy_pairing_bit(&self) -> u64 {
        if self.screen_pin.is_some() {
            crate::net::features::LEGACY_PAIRING
        } else {
            0
        }
    }

    #[cfg(not(feature = "video"))]
    fn legacy_pairing_bit(&self) -> u64 {
        0
    }

    /// The AirPlay 2 advertisement, for mDNS and for senders that ask over HTTP.
    pub(crate) fn service_info(
        &self,
        name: &str,
        port: u16,
    ) -> crate::net::mdns::AirPlayServiceInfo {
        let (_, vk) = crate::crypto::pairing_homekit::identity_keypair(&self.identity_seed);
        #[allow(unused_mut)]
        let mut info = crate::net::mdns::AirPlayServiceInfo::new_airplay2(
            name,
            port,
            &self.hwaddr,
            !self.password.is_empty(),
            &hex::encode(vk.as_bytes()),
            &self.pairing_id,
            self.pin.is_some(),
            self.pairing_store.has_any_pairing(),
        );
        #[cfg(feature = "video")]
        if self.screen_pin.is_some() {
            info.require_screen_pin(self.features());
        }
        info
    }

    /// Register a newly-started audio session, stopping the previous one so only
    /// the latest connection's playout feeds the audio output.
    pub(crate) fn set_active_audio(&self, stop: Box<dyn FnOnce() + Send>) {
        let prev = self
            .active_audio
            .lock()
            .ok()
            .and_then(|mut g| g.replace(stop));
        if let Some(prev) = prev {
            prev();
        }
    }
}

fn socket_ip_bytes(address: SocketAddr) -> Vec<u8> {
    match address.ip() {
        std::net::IpAddr::V4(ip) => ip.octets().to_vec(),
        std::net::IpAddr::V6(ip) => ip.octets().to_vec(),
    }
}

fn new_raop_connection(
    shared: Arc<RaopShared>,
    local: SocketAddr,
    remote: SocketAddr,
) -> handlers::RaopConnection {
    handlers::RaopConnection {
        raop_rtp: None,
        #[cfg(feature = "fairplay")]
        fairplay: FairPlay::new(),
        pairing: shared.pairing.create_session(),
        local_addr: socket_ip_bytes(local),
        remote_addr: socket_ip_bytes(remote),
        remote_socket: remote,
        nonce: digest::generate_nonce(MAX_NONCE_LEN),
        #[cfg(feature = "ap2")]
        srp_server: None,
        #[cfg(feature = "ap2")]
        pair_verify: None,
        #[cfg(feature = "ap2")]
        ap2_shared_secret: None,
        #[cfg(feature = "ap2")]
        pair_verify_secret: None,
        #[cfg(feature = "ap2")]
        is_ap2: false,
        #[cfg(feature = "ap2")]
        playout_cmd: None,
        #[cfg(feature = "ap2")]
        event_sender: None,
        #[cfg(feature = "video")]
        ekey: None,
        #[cfg(feature = "video")]
        eiv: None,
        #[cfg(feature = "video")]
        pin_pairing: None,
        #[cfg(feature = "video")]
        pin_verified: false,
        #[cfg(feature = "video")]
        phone_key: None,
        #[cfg(feature = "video")]
        phone_model: None,
        #[cfg(feature = "video")]
        phone_facts: Default::default(),
        #[cfg(feature = "video")]
        video_task: None,
        #[cfg(feature = "hls")]
        hls_state: crate::raop::hls::HlsState::new(),
        shared,
    }
}

impl HttpdCallbacks for RaopShared {
    fn conn_init(
        self: Arc<Self>,
        local: SocketAddr,
        remote: SocketAddr,
    ) -> Option<Box<dyn ConnectionHandler>> {
        let remote_str = remote.ip().to_string();
        self.handler.on_client_connected(&remote_str);
        Some(Box::new(RaopConnectionHandler {
            conn: new_raop_connection(self, local, remote),
            remote_addr: remote_str,
            connected_at: std::time::Instant::now(),
            #[cfg(feature = "ap2")]
            cipher: None,
            #[cfg(feature = "ap2")]
            pending_secret: None,
        }))
    }
}

struct RaopConnectionHandler {
    conn: handlers::RaopConnection,
    remote_addr: String,
    /// Connection-start instant, used to log per-request elapsed time for
    /// connect-latency diagnostics (AP2 PTP-sync wait vs AP1 fast path).
    connected_at: std::time::Instant,
    #[cfg(feature = "ap2")]
    cipher: Option<crate::crypto::chacha_transport::EncryptedChannel>,
    #[cfg(feature = "ap2")]
    pending_secret: Option<Vec<u8>>,
}

impl Drop for RaopConnectionHandler {
    fn drop(&mut self) {
        self.conn
            .shared
            .handler
            .on_client_disconnected(&self.remote_addr);
    }
}

impl ConnectionHandler for RaopConnectionHandler {
    #[cfg(feature = "pipewire-auth-setup-compat")]
    fn request_body_policy(
        &self,
        request: &HttpRequest,
    ) -> Result<crate::net::server::RequestBodyPolicy, crate::error::ProtocolError> {
        rtsp::request_body_policy(&self.conn, request)
    }

    fn conn_request(&mut self, request: &HttpRequest) -> HttpResponse {
        // Connect-latency timeline: one line per RTSP request, elapsed since the
        // connection opened. `/feedback` is a ~2s keep-alive heartbeat, so it drops
        // to `debug` to keep the connect sequence readable; everything else at info.
        let elapsed_ms = self.connected_at.elapsed().as_millis() as u64;
        let method = request.method().unwrap_or("");
        let url = request.url().unwrap_or("");
        if url == "/feedback" {
            tracing::debug!(elapsed_ms, method, url, "RTSP request");
        } else {
            tracing::info!(elapsed_ms, method, url, "RTSP request");
        }
        let resp = rtsp::dispatch(&mut self.conn, request);

        // Queue encryption activation for AFTER this response is sent
        #[cfg(feature = "ap2")]
        if self.cipher.is_none()
            && let Some(secret) = &self.conn.ap2_shared_secret
        {
            self.pending_secret = Some(secret.clone());
        }

        resp
    }

    fn is_encrypted(&self) -> bool {
        #[cfg(feature = "ap2")]
        {
            self.cipher.is_some()
        }
        #[cfg(not(feature = "ap2"))]
        {
            false
        }
    }

    fn after_response(&mut self) {
        #[cfg(feature = "ap2")]
        if self.cipher.is_none()
            && let Some(secret) = self.pending_secret.take()
        {
            tracing::debug!(
                secret_len = secret.len(),
                "Activating cipher from pending_secret"
            );
            match crate::crypto::chacha_transport::EncryptedChannel::control(&secret) {
                Ok(ch) => {
                    tracing::info!("Encrypted RTSP transport activated");
                    self.cipher = Some(ch);
                }
                Err(e) => tracing::warn!("Failed to create cipher: {e}"),
            }
        }
    }

    fn decrypt_incoming(&mut self, data: &[u8]) -> Option<(Vec<u8>, usize)> {
        #[cfg(feature = "ap2")]
        if let Some(ch) = &mut self.cipher {
            return ch.decrypt_ctx.decrypt(data).ok();
        }
        Some((data.to_vec(), data.len()))
    }

    fn encrypt_outgoing(&mut self, data: &[u8]) -> Vec<u8> {
        #[cfg(feature = "ap2")]
        if let Some(ch) = &mut self.cipher {
            // Once the channel is encrypted the peer expects ciphertext; never
            // fall back to emitting plaintext (which would leak the response and
            // desync the stream). On the practically-impossible AEAD encrypt
            // failure, return no bytes so the connection tears down instead.
            return ch.encrypt_ctx.encrypt(data).unwrap_or_else(|e| {
                tracing::warn!("Outgoing encryption failed; dropping response: {e}");
                Vec::new()
            });
        }
        data.to_vec()
    }
}

// On drop, RTP session is cleaned up automatically (RaopRtp dropped → shutdown sent)

#[cfg(all(test, feature = "video"))]
mod tests {
    use super::*;
    use crate::raop::screen_pin::TaskGuard;
    use crate::raop::{AudioFormat, AudioHandler, AudioSession, RaopServer};

    #[derive(Default)]
    struct NoAudio {
        lookups: std::sync::atomic::AtomicUsize,
    }
    impl AudioHandler for NoAudio {
        fn audio_init(&self, _format: AudioFormat) -> Box<dyn AudioSession> {
            unreachable!("no audio in these tests")
        }
        fn on_lookup(&self) {
            self.lookups.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[tokio::test]
    async fn tells_when_a_phone_looks_the_receiver_up() {
        let audio = Arc::new(NoAudio::default());
        let server = RaopServer::builder()
            .hwaddr([2, 0, 0, 0, 0, 1])
            .build(audio.clone())
            .unwrap();
        let address = "127.0.0.1:5000".parse().unwrap();
        let mut conn = new_raop_connection(server.shared(), address, address);
        for line in ["GET /info?txtAirPlay&txtRAOP HTTP/1.1", "GET /info RTSP/1.0"] {
            let mut request = HttpRequest::new();
            let text = format!("{line}\r\nCSeq: 1\r\n\r\n");
            request.add_data(text.as_bytes()).unwrap();
            assert_eq!(rtsp::dispatch(&mut conn, &request).status_code(), 200);
        }
        assert_eq!(audio.lookups.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    /// Sends a TEARDOWN naming `streams`; returns whether the picture and the connection go on.
    fn after_teardown(streams: &[u64]) -> (bool, bool) {
        let server = RaopServer::builder()
            .hwaddr([2, 0, 0, 0, 0, 1])
            .build(Arc::new(NoAudio::default()))
            .unwrap();
        let address = "127.0.0.1:5000".parse().unwrap();
        let mut conn = new_raop_connection(server.shared(), address, address);
        conn.video_task = Some(TaskGuard(tokio::spawn(std::future::pending())));

        let mut dict = plist::Dictionary::new();
        if !streams.is_empty() {
            let named = streams.iter().map(|t| {
                let entry = [("type".to_string(), plist::Value::Integer((*t).into()))];
                plist::Value::Dictionary(entry.into_iter().collect())
            });
            dict.insert("streams".into(), plist::Value::Array(named.collect()));
        }
        let mut body = Vec::new();
        plist::to_writer_binary(&mut body, &dict).unwrap();
        let head = format!(
            "TEARDOWN rtsp://127.0.0.1/1 RTSP/1.0\r\nCSeq: 1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let mut request = HttpRequest::new();
        request.add_data(&[head.as_bytes(), &body].concat()).unwrap();
        let response = rtsp::dispatch(&mut conn, &request);
        assert_eq!(response.status_code(), 200);
        (conn.video_task.is_some(), !response.get_disconnect())
    }

    #[tokio::test]
    async fn the_picture_goes_on_when_only_the_sound_stops() {
        assert_eq!(after_teardown(&[96]), (true, true));
        assert_eq!(after_teardown(&[110]), (false, true));
        assert_eq!(after_teardown(&[96, 110]), (false, true));
        assert!(!after_teardown(&[]).1);
    }
}
