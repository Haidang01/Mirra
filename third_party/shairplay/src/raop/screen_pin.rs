//! Lets only phones whose user entered the PIN on our screen mirror to this receiver.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rand::Rng;

use crate::crypto::pairing_pin::PinPairing;
use crate::proto::http::HttpRequest;
use crate::raop::handlers_ap1::RaopConnection;

/// How long a PIN stays on screen.
const PIN_LIFETIME: Duration = Duration::from_secs(120);
/// Wrong entries accepted for one PIN.
const TRIES_PER_PIN: u32 = 3;
/// After this many wrong entries in a row nobody can pair for [`LOCKOUT`]. Paired phones still can
/// connect.
const TRIES_BEFORE_LOCKOUT: u32 = 6;
const LOCKOUT: Duration = Duration::from_secs(300);

/// Shows a PIN, or hides it when given `None`.
pub(crate) type ShowPin = Box<dyn Fn(Option<&str>) + Send + Sync>;

/// Content type and body, or nothing.
type Body = Option<(&'static str, Vec<u8>)>;
/// Status and reason phrase. The connection closes after it.
type Refusal = (u16, &'static str);

const REFUSED: Refusal = (470, "Connection Authorization Required");
const PLIST: &str = "application/x-apple-binary-plist";
const BYTES: &str = "application/octet-stream";

#[derive(Default)]
struct State {
    pin: Option<String>,
    /// Tells a PIN's timer whether a newer PIN replaced it.
    serial: u64,
    tries: u32,
    failures: u32,
    locked_until: Option<Instant>,
}

pub(crate) struct ScreenPin {
    show: ShowPin,
    state: Mutex<State>,
}

impl ScreenPin {
    pub(crate) fn new(show: ShowPin) -> Self {
        Self {
            show,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Shows a new PIN. Returns its serial, or `None` while locked.
    fn begin(&self) -> Option<u64> {
        let mut state = self.state();
        if state.locked_until.is_some_and(|until| Instant::now() < until) {
            tracing::warn!("Too many wrong PINs; pairing is blocked for a few minutes");
            return None;
        }
        let pin = format!("{:04}", rand::rngs::OsRng.gen_range(0..10_000));
        (self.show)(Some(&pin));
        state.pin = Some(pin);
        state.tries = 0;
        state.locked_until = None;
        state.serial += 1;
        Some(state.serial)
    }

    fn current(&self) -> Option<String> {
        self.state().pin.clone()
    }

    fn hide(&self, state: &mut State) {
        if state.pin.take().is_some() {
            (self.show)(None);
        }
    }

    fn expire(&self, serial: u64) {
        let mut state = self.state();
        if state.serial == serial {
            self.hide(&mut state);
        }
    }

    fn finished(&self, correct: bool) {
        let mut state = self.state();
        if correct {
            state.failures = 0;
            self.hide(&mut state);
            return;
        }
        state.tries += 1;
        state.failures += 1;
        if state.failures >= TRIES_BEFORE_LOCKOUT {
            state.failures = 0;
            state.locked_until = Some(Instant::now() + LOCKOUT);
            self.hide(&mut state);
        } else if state.tries >= TRIES_PER_PIN {
            self.hide(&mut state);
        }
    }
}

/// Handles pairing, and refuses mirroring to connections that did not pass it.
///
/// `None` means the request may go on to the ordinary handlers.
pub(crate) fn intercept(
    conn: &mut RaopConnection,
    request: &HttpRequest,
    method: &str,
    route: &str,
) -> Option<Result<Body, Refusal>> {
    let pin = conn.shared.screen_pin.clone()?;
    Some(match (method, route) {
        // Harmless, and some phones send them before they pair.
        ("OPTIONS", _) | ("GET", "/info") | ("POST", "/fp-setup") => return None,
        ("POST", "/pair-pin-start") => pin_start(conn, &pin),
        ("POST", "/pair-setup-pin") => pin_setup(conn, &pin, request),
        ("POST", "/pair-verify") => verify(conn, request),
        _ if conn.pin_verified => return None,
        _ => {
            tracing::info!(method, "Refused a device that has not entered the PIN");
            Err(REFUSED)
        }
    })
}

fn pin_start(conn: &RaopConnection, pin: &Arc<ScreenPin>) -> Result<Body, Refusal> {
    // Do not cover the picture of the phone in use because somebody else tapped this receiver.
    if conn.shared.live_streams.load(Ordering::Relaxed) > 0 {
        tracing::info!("Refused a new device while a phone is mirroring");
        return Err((503, "Service Unavailable"));
    }
    let serial = pin.begin().ok_or(REFUSED)?;
    tracing::info!("Showing a PIN to pair a new device");
    let pin = Arc::clone(pin);
    tokio::spawn(async move {
        tokio::time::sleep(PIN_LIFETIME).await;
        pin.expire(serial);
    });
    Ok(None)
}

fn pin_setup(
    conn: &mut RaopConnection,
    pin: &ScreenPin,
    request: &HttpRequest,
) -> Result<Body, Refusal> {
    let body: HashMap<String, plist::Value> = request
        .data()
        .and_then(|data| plist::from_bytes::<plist::Value>(data).ok())
        .and_then(plist::Value::into_dictionary)
        .map(|dict| dict.into_iter().collect())
        .ok_or(REFUSED)?;
    let data = |key: &str| body.get(key).and_then(plist::Value::as_data);
    let failed = |e: crate::error::CryptoError| {
        tracing::warn!("PIN pairing: {e}");
        REFUSED
    };

    let answer = if let Some(user) = body.get("user").and_then(plist::Value::as_string) {
        let shown = pin.current().ok_or(REFUSED)?;
        let pairing = PinPairing::new(user.as_bytes(), &shown).map_err(failed)?;
        let answer = [("pk", pairing.public_key().to_vec()), ("salt", pairing.salt().to_vec())];
        conn.pin_pairing = Some(pairing);
        answer.to_vec()
    } else if let (Some(key), Some(proof)) = (data("pk"), data("proof")) {
        // Taken out, so every guess needs a new exchange. The PIN must still be on screen.
        let mut pairing = conn.pin_pairing.take().ok_or(REFUSED)?;
        pin.current().ok_or(REFUSED)?;
        let checked = pairing.check_proof(key, proof);
        pin.finished(checked.is_ok());
        let proof = checked.map_err(failed)?;
        conn.pin_pairing = Some(pairing);
        vec![("proof", proof.to_vec())]
    } else if let (Some(key), Some(tag)) = (data("epk"), data("authTag")) {
        let mut pairing = conn.pin_pairing.take().ok_or(REFUSED)?;
        let (phone_key, ours, tag) = pairing
            .exchange_keys(key, tag, conn.shared.pairing.public_key())
            .map_err(failed)?;
        conn.shared.pairing_store.put(&hex::encode(phone_key), phone_key);
        tracing::info!("New device paired with the PIN");
        vec![("epk", ours.to_vec()), ("authTag", tag.to_vec())]
    } else {
        return Err(REFUSED);
    };

    let dict: plist::Dictionary = answer
        .into_iter()
        .map(|(key, value)| (key.to_string(), plist::Value::Data(value)))
        .collect();
    let mut out = Vec::new();
    plist::to_writer_binary(&mut out, &dict).map_err(|_| REFUSED)?;
    Ok(Some((PLIST, out)))
}

/// Proves that the phone owns a key stored by an earlier PIN entry.
fn verify(conn: &mut RaopConnection, request: &HttpRequest) -> Result<Body, Refusal> {
    conn.pin_verified = false;
    let (kind, data) = request
        .data()
        .and_then(|data| data.split_first_chunk::<4>())
        .ok_or(REFUSED)?;
    let failed = |e: crate::error::CryptoError| {
        tracing::warn!("Pair-verify: {e}");
        REFUSED
    };
    if kind[0] == 1 {
        let (ecdh, key) = data.split_first_chunk::<32>().ok_or(REFUSED)?;
        let key: &[u8; 32] = key.try_into().map_err(|_| REFUSED)?;
        if conn.shared.pairing_store.get(&hex::encode(key)) != Some(*key) {
            tracing::info!("Pair-verify from a device that has not entered the PIN");
            return Err(REFUSED);
        }
        conn.phone_key = Some(*key);
        conn.pairing = conn.shared.pairing.create_session();
        conn.pairing.handshake(ecdh, key).map_err(failed)?;
        let mut answer = conn.pairing.get_public_key().map_err(failed)?.to_vec();
        answer.extend(conn.pairing.get_signature().map_err(failed)?);
        Ok(Some((BYTES, answer)))
    } else {
        let signature = data.try_into().map_err(|_| REFUSED)?;
        conn.pairing.finish(signature).map_err(failed)?;
        conn.pair_verify_secret = conn.pairing.verified_secret();
        conn.pin_verified = conn.pair_verify_secret.is_some();
        Ok(Some((BYTES, Vec::new())))
    }
}

/// Counts as a running mirroring stream until dropped.
pub(crate) struct LiveStream(Arc<AtomicUsize>);

impl LiveStream {
    pub(crate) fn start(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(count))
    }
}

impl Drop for LiveStream {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Stops the task when dropped.
pub(crate) struct TaskGuard(pub(crate) tokio::task::JoinHandle<()>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::pairing::Pairing;
    use crate::crypto::pairing_pin::phone::Phone;
    use crate::net::server::{ConnectionHandler, HttpdCallbacks};
    use crate::raop::{AudioFormat, AudioHandler, AudioSession, RaopServer};

    const USER: &str = "AA:BB:CC:DD:EE:FF";

    struct NoAudio;
    impl AudioHandler for NoAudio {
        fn audio_init(&self, _format: AudioFormat) -> Box<dyn AudioSession> {
            unreachable!("no audio in these tests")
        }
    }

    type Shown = Arc<Mutex<Option<String>>>;

    fn server() -> (RaopServer, Shown) {
        let shown = Shown::default();
        let screen = Arc::clone(&shown);
        let server = RaopServer::builder()
            .hwaddr([2, 0, 0, 0, 0, 1])
            .screen_pin(move |pin| *screen.lock().unwrap() = pin.map(str::to_string))
            .build(Arc::new(NoAudio))
            .unwrap();
        (server, shown)
    }

    fn connect(server: &RaopServer) -> Box<dyn ConnectionHandler> {
        let address = "127.0.0.1:5000".parse().unwrap();
        server.shared().conn_init(address, address).unwrap()
    }

    /// Status and body.
    fn send(
        conn: &mut Box<dyn ConnectionHandler>,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let head = format!(
            "{method} {path} RTSP/1.0\r\nCSeq: 1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let mut request = HttpRequest::new();
        request.add_data(&[head.as_bytes(), body].concat()).unwrap();
        let response = conn.conn_request(&request);
        let data = response.get_data();
        let start = data.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        (response.status_code(), data[start..].to_vec())
    }

    fn plist_body(entries: &[(&str, plist::Value)]) -> Vec<u8> {
        let dict: plist::Dictionary = entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        let mut out = Vec::new();
        plist::to_writer_binary(&mut out, &dict).unwrap();
        out
    }

    fn field(body: &[u8], key: &str) -> Vec<u8> {
        let value: plist::Value = plist::from_bytes(body).unwrap();
        value.as_dictionary().unwrap()[key].as_data().unwrap().to_vec()
    }

    /// Sends the PIN entry; `Err` holds the status that refused it.
    fn enter_pin(
        conn: &mut Box<dyn ConnectionHandler>,
        pin: &str,
        phone_key: [u8; 32],
    ) -> Result<[u8; 32], u16> {
        let start = plist_body(&[("method", "pin".into()), ("user", USER.into())]);
        let (status, body) = send(conn, "POST", "/pair-setup-pin", &start);
        if status != 200 {
            return Err(status);
        }
        let phone = Phone::enter_pin(USER, pin, &field(&body, "salt"), &field(&body, "pk"));
        let data = |bytes: &[u8]| plist::Value::Data(bytes.to_vec());
        let proof = plist_body(&[("pk", data(&phone.public)), ("proof", data(&phone.proof))]);
        let (status, _) = send(conn, "POST", "/pair-setup-pin", &proof);
        if status != 200 {
            return Err(status);
        }
        let (key, tag) = phone.encrypt_own_key(phone_key);
        let keys = plist_body(&[("epk", data(&key)), ("authTag", data(&tag))]);
        let (status, body) = send(conn, "POST", "/pair-setup-pin", &keys);
        assert_eq!(status, 200);
        Ok(phone.decrypt_receiver_key(
            field(&body, "epk").try_into().unwrap(),
            field(&body, "authTag").try_into().unwrap(),
        ))
    }

    /// The phone's half of pair-verify. Returns the final status.
    fn pair_verify(conn: &mut Box<dyn ConnectionHandler>, phone: &Pairing, receiver: [u8; 32]) -> u16 {
        use crate::crypto::aes::AesCtr;
        use ed25519_dalek::{Signature, VerifyingKey};
        use sha2::{Digest, Sha512};
        use x25519_dalek::{PublicKey, StaticSecret};

        let secret = StaticSecret::from([0x42; 32]);
        let public = PublicKey::from(&secret).to_bytes();
        let first = [&[1, 0, 0, 0][..], &public, &phone.public_key()].concat();
        let (status, body) = send(conn, "POST", "/pair-verify", &first);
        if status != 200 {
            return status;
        }
        let theirs: [u8; 32] = body[..32].try_into().unwrap();
        let shared = secret.diffie_hellman(&PublicKey::from(theirs));
        let part = |salt: &str| -> [u8; 16] {
            let hash = Sha512::new().chain_update(salt).chain_update(shared.as_bytes()).finalize();
            hash[..16].try_into().unwrap()
        };
        let mut aes = AesCtr::new(&part("Pair-Verify-AES-Key"), &part("Pair-Verify-AES-IV"));
        let mut signature: [u8; 64] = body[32..].try_into().unwrap();
        aes.encrypt(&mut signature);
        // The key exchanged under the PIN must be the one that signs here.
        VerifyingKey::from_bytes(&receiver)
            .unwrap()
            .verify_strict(&[theirs, public].concat(), &Signature::from_bytes(&signature))
            .unwrap();
        let mut answer = phone.sign(&[public, theirs].concat());
        aes.encrypt(&mut answer);
        send(conn, "POST", "/pair-verify", &[&[0; 4][..], &answer].concat()).0
    }

    #[tokio::test]
    async fn a_phone_pairs_once_and_then_connects_without_a_pin() {
        let (server, shown) = server();
        let phone = Pairing::generate().unwrap();
        let mut conn = connect(&server);
        assert_eq!(send(&mut conn, "SETUP", "rtsp://x/1", b"").0, 470);
        assert_eq!(send(&mut conn, "POST", "/pair-pin-start", b"").0, 200);
        let pin = shown.lock().unwrap().clone().expect("the PIN is on screen");
        assert_eq!(pin.len(), 4);
        let receiver = enter_pin(&mut conn, &pin, phone.public_key()).unwrap();
        assert_eq!(*shown.lock().unwrap(), None, "the PIN disappears");
        // Pairing alone does not open the connection.
        assert_eq!(send(&mut conn, "RECORD", "rtsp://x/1", b"").0, 470);

        let mut conn = connect(&server);
        assert_eq!(pair_verify(&mut conn, &phone, receiver), 200);
        assert_ne!(send(&mut conn, "RECORD", "rtsp://x/1", b"").0, 470);

        let stranger = Pairing::generate().unwrap();
        assert_eq!(pair_verify(&mut connect(&server), &stranger, receiver), 470);
    }

    #[tokio::test]
    async fn other_ways_to_pair_are_closed() {
        let (server, _) = server();
        let mut conn = connect(&server);
        // Old and HomeKit "transient" pairing, which need no PIN.
        assert_eq!(send(&mut conn, "POST", "/pair-setup", &[1; 32]).0, 470);
        assert_eq!(send(&mut conn, "POST", "/pair-setup", &[0, 1, 0, 6, 1, 1, 19, 1, 16]).0, 470);
        assert_eq!(send(&mut conn, "POST", "/pair-verify", &[6, 1, 1]).0, 470);
        assert_eq!(send(&mut conn, "ANNOUNCE", "rtsp://x/1", b"v=0").0, 470);
        assert_eq!(send(&mut conn, "GET", "/info", b"").0, 200);
    }

    #[tokio::test]
    async fn guessing_locks_pairing() {
        let (server, shown) = server();
        for round in 0..TRIES_BEFORE_LOCKOUT / TRIES_PER_PIN {
            assert_eq!(send(&mut connect(&server), "POST", "/pair-pin-start", b"").0, 200, "{round}");
            for _ in 0..TRIES_PER_PIN {
                // Never equal to a PIN of four digits.
                assert_eq!(enter_pin(&mut connect(&server), "x", [1; 32]), Err(470));
            }
            assert_eq!(*shown.lock().unwrap(), None);
            assert_eq!(enter_pin(&mut connect(&server), "x", [1; 32]), Err(470));
        }
        assert_eq!(send(&mut connect(&server), "POST", "/pair-pin-start", b"").0, 470);
    }

    #[tokio::test]
    async fn no_pin_covers_a_running_picture() {
        let (server, shown) = server();
        let live = LiveStream::start(&server.shared().live_streams);
        assert_eq!(send(&mut connect(&server), "POST", "/pair-pin-start", b"").0, 503);
        assert_eq!(*shown.lock().unwrap(), None);
        drop(live);
        assert_eq!(send(&mut connect(&server), "POST", "/pair-pin-start", b"").0, 200);
    }

    #[tokio::test]
    async fn advertises_that_a_pin_is_needed() {
        let (server, _) = server();
        let info = server.service_info();
        let get = |txt: &[(String, String)], key: &str| {
            let found: Vec<_> = txt.iter().filter(|(k, _)| k == key).collect();
            assert_eq!(found.len(), 1, "{key}");
            found[0].1.clone()
        };
        assert_eq!(get(&info.airplay_txt, "pw"), "true");
        assert_eq!(get(&info.raop_txt, "pw"), "true");
        let features = get(&info.airplay_txt, "features");
        assert_eq!(features, get(&info.raop_txt, "ft"));
        let low = features.split(',').next().unwrap().trim_start_matches("0x");
        assert_ne!(u32::from_str_radix(low, 16).unwrap() & (1 << 27), 0);
    }
}
