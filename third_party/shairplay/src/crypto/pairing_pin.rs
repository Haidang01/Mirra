//! Pairing with a PIN shown on the receiver, for legacy (non-HomeKit) screen mirroring.
//!
//! The iPhone proves with SRP-6a (SHA-1, 2048-bit group) that its user knows the PIN, then both
//! sides exchange their Ed25519 keys encrypted with AES-128-GCM. After that the ordinary
//! pair-verify is enough and no PIN is asked again.

use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{AeadInPlace, KeyInit, consts::U16};
use aes_gcm::{AesGcm, aes::Aes128};
use num_bigint::BigUint;
use rand::RngCore;
use sha1::{Digest, Sha1};
use sha2::Sha512;
use subtle::ConstantTimeEq;

use crate::error::CryptoError;

type Gcm = AesGcm<Aes128, U16>;

/// RFC 5054, 2048-bit group. The generator is 2.
const N_HEX: &[u8] = b"\
AC6BDB41324A9A9BF166DE5E1389582FAF72B6651987EE07FC3192943DB56050\
A37329CBB4A099ED8193E0757767A13DD52312AB4B03310DCD7F48A9DA04FD50\
E8083969EDB767B0CF6095179A163AB3661A05FBD5FAAAE82918A9962F0B93B8\
55F97993EC975EEAA80D740ADBF4FF747359D041D5C33EA71D281E446B14773B\
CA97B43A23FB801676BD207A436C6481F1D2B9078717461A5B9D32E688F87748\
544523B524B0D57D5EA77A2775D2ECFA032CFBDBF52FB3786160279004E57AE6\
AF874E7303CE53299CCC041C7BC308D82A5698F3A8D0C38271AE35F8E9DBFBB6\
94B5C803D89F7AE435DE236D525F54759B65E372FCD68EF20FA7111F9E4AFF73";
const N_LEN: usize = 256;
const MAX_USER_LEN: usize = 128;

fn error(what: &str) -> CryptoError {
    CryptoError::PairingHandshake(what.into())
}

fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    let mut hash = Sha1::new();
    for part in parts {
        hash.update(part);
    }
    hash.finalize().into()
}

/// First half of `SHA-512(label || key)`.
fn derive(label: &str, key: &[u8]) -> [u8; 16] {
    let mut hash = Sha512::new();
    hash.update(label.as_bytes());
    hash.update(key);
    let mut out = [0u8; 16];
    out.copy_from_slice(&hash.finalize()[..16]);
    out
}

fn pad(number: &BigUint) -> Vec<u8> {
    let bytes = number.to_bytes_be();
    let mut out = vec![0u8; N_LEN.saturating_sub(bytes.len())];
    out.extend_from_slice(&bytes);
    out
}

fn modulus() -> Result<BigUint, CryptoError> {
    BigUint::parse_bytes(N_HEX, 16).ok_or_else(|| error("bad SRP group"))
}

/// `H(salt || H(user ":" pin))`
fn password_key(salt: &[u8], user: &[u8], pin: &str) -> BigUint {
    BigUint::from_bytes_be(&sha1(&[salt, &sha1(&[user, b":", pin.as_bytes()])]))
}

/// `H(PAD(a) || PAD(b))`
fn hash_padded(a: &BigUint, b: &BigUint) -> BigUint {
    BigUint::from_bytes_be(&sha1(&[&pad(a), &pad(b)]))
}

fn session_key(secret: &BigUint) -> [u8; 40] {
    let secret = secret.to_bytes_be();
    let mut key = [0u8; 40];
    key[..20].copy_from_slice(&sha1(&[&secret, &[0, 0, 0, 0]]));
    key[20..].copy_from_slice(&sha1(&[&secret, &[0, 0, 0, 1]]));
    key
}

fn client_proof(n: &BigUint, user: &[u8], salt: &[u8], a: &[u8], b: &[u8], key: &[u8]) -> [u8; 20] {
    let mut group = sha1(&[&n.to_bytes_be()]);
    for (x, y) in group.iter_mut().zip(sha1(&[&[2]])) {
        *x ^= y;
    }
    sha1(&[&group, &sha1(&[user]), salt, a, b, key])
}

/// The cipher and nonce for message `count` (1 from the phone, 2 from us).
fn key_exchange_cipher(session_key: &[u8], count: u8) -> (Gcm, [u8; 16]) {
    let key = derive("Pair-Setup-AES-Key", session_key);
    let mut iv = derive("Pair-Setup-AES-IV", session_key);
    iv[15] = iv[15].wrapping_add(count);
    (Gcm::new(GenericArray::from_slice(&key)), iv)
}

fn encrypt_key(session_key: &[u8], count: u8, mut data: [u8; 32]) -> Option<([u8; 32], [u8; 16])> {
    let (cipher, iv) = key_exchange_cipher(session_key, count);
    let tag = cipher
        .encrypt_in_place_detached(GenericArray::from_slice(&iv), b"", &mut data)
        .ok()?;
    Some((data, tag.into()))
}

fn decrypt_key(session_key: &[u8], count: u8, mut data: [u8; 32], tag: &[u8; 16]) -> Option<[u8; 32]> {
    let (cipher, iv) = key_exchange_cipher(session_key, count);
    cipher
        .decrypt_in_place_detached(
            GenericArray::from_slice(&iv),
            b"",
            &mut data,
            GenericArray::from_slice(tag),
        )
        .ok()?;
    Some(data)
}

/// Receiver side of one PIN entry.
pub(crate) struct PinPairing {
    n: BigUint,
    user: Vec<u8>,
    salt: [u8; 16],
    verifier: BigUint,
    private: BigUint,
    public: Vec<u8>,
    session_key: Option<[u8; 40]>,
}

impl PinPairing {
    /// Step 1: `user` is the name the phone sent.
    pub(crate) fn new(user: &[u8], pin: &str) -> Result<Self, CryptoError> {
        if user.is_empty() || user.len() > MAX_USER_LEN {
            return Err(error("bad user name"));
        }
        let n = modulus()?;
        let g = BigUint::from(2u8);
        let mut salt = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut salt);
        // Leading zero bytes are hashed differently by some SRP libraries, so avoid them.
        salt[0] |= 0x80;
        let verifier = g.modpow(&password_key(&salt, user, pin), &n);
        let k = hash_padded(&n, &g);
        loop {
            let mut private = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut private);
            let private = BigUint::from_bytes_be(&private);
            let public = ((&k * &verifier + g.modpow(&private, &n)) % &n).to_bytes_be();
            if public.len() == N_LEN {
                return Ok(Self {
                    n,
                    user: user.to_vec(),
                    salt,
                    verifier,
                    private,
                    public,
                    session_key: None,
                });
            }
        }
    }

    pub(crate) fn salt(&self) -> &[u8] {
        &self.salt
    }

    pub(crate) fn public_key(&self) -> &[u8] {
        &self.public
    }

    /// Step 2: checks the phone's proof that it knows the PIN. Returns our own proof.
    pub(crate) fn check_proof(&mut self, a: &[u8], proof: &[u8]) -> Result<[u8; 20], CryptoError> {
        let a_number = BigUint::from_bytes_be(a);
        if a.len() > N_LEN || &a_number % &self.n == BigUint::ZERO {
            return Err(error("bad public key"));
        }
        let u = hash_padded(&a_number, &BigUint::from_bytes_be(&self.public));
        let secret = (&a_number * self.verifier.modpow(&u, &self.n) % &self.n)
            .modpow(&self.private, &self.n);
        let key = session_key(&secret);
        let expected = client_proof(&self.n, &self.user, &self.salt, a, &self.public, &key);
        if !bool::from(expected.ct_eq(proof)) {
            return Err(error("wrong PIN"));
        }
        self.session_key = Some(key);
        Ok(sha1(&[a, &expected, &key]))
    }

    /// Step 3: swaps Ed25519 keys. Returns the phone's key, then ours encrypted, then its tag.
    pub(crate) fn exchange_keys(
        &mut self,
        encrypted: &[u8],
        tag: &[u8],
        our_key: [u8; 32],
    ) -> Result<([u8; 32], [u8; 32], [u8; 16]), CryptoError> {
        let session_key = self
            .session_key
            .take()
            .ok_or_else(|| error("the PIN was not checked yet"))?;
        let bad_length = |_| error("bad key length");
        let encrypted: [u8; 32] = encrypted.try_into().map_err(bad_length)?;
        let tag: [u8; 16] = tag.try_into().map_err(bad_length)?;
        let phone_key = decrypt_key(&session_key, 1, encrypted, &tag)
            .ok_or_else(|| error("the phone's key did not decrypt"))?;
        let (ours, our_tag) =
            encrypt_key(&session_key, 2, our_key).ok_or_else(|| error("encryption failed"))?;
        Ok((phone_key, ours, our_tag))
    }
}

/// The phone's side, for tests.
#[cfg(test)]
pub(crate) mod phone {
    use super::*;

    pub(crate) struct Phone {
        pub(crate) public: Vec<u8>,
        pub(crate) proof: [u8; 20],
        key: [u8; 40],
    }

    impl Phone {
        pub(crate) fn enter_pin(user: &str, pin: &str, salt: &[u8], b: &[u8]) -> Self {
            let n = modulus().unwrap();
            let g = BigUint::from(2u8);
            let private = BigUint::from_bytes_be(&[0x5A; 32]);
            let a = g.modpow(&private, &n);
            let b_number = BigUint::from_bytes_be(b);
            let x = password_key(salt, user.as_bytes(), pin);
            let u = hash_padded(&a, &b_number);
            // S = (B - k * g^x) ^ (a + u * x)
            let kgx = hash_padded(&n, &g) * g.modpow(&x, &n) % &n;
            let secret = ((b_number + &n - kgx) % &n).modpow(&(private + u * x), &n);
            let key = session_key(&secret);
            let public = a.to_bytes_be();
            Self {
                proof: client_proof(&n, user.as_bytes(), salt, &public, b, &key),
                public,
                key,
            }
        }

        pub(crate) fn encrypt_own_key(&self, key: [u8; 32]) -> ([u8; 32], [u8; 16]) {
            encrypt_key(&self.key, 1, key).unwrap()
        }

        pub(crate) fn decrypt_receiver_key(&self, data: [u8; 32], tag: [u8; 16]) -> [u8; 32] {
            decrypt_key(&self.key, 2, data, &tag).unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::phone::Phone;
    use super::*;

    const USER: &str = "AA:BB:CC:DD:EE:FF";

    #[test]
    fn right_pin_exchanges_keys() {
        let mut server = PinPairing::new(USER.as_bytes(), "0427").unwrap();
        let phone = Phone::enter_pin(USER, "0427", server.salt(), server.public_key());
        let ours = server.check_proof(&phone.public, &phone.proof).unwrap();
        assert_eq!(ours, sha1(&[&phone.public, &phone.proof, &server.session_key.unwrap()]));

        let (data, tag) = phone.encrypt_own_key([7; 32]);
        let (phone_key, data, tag) = server.exchange_keys(&data, &tag, [9; 32]).unwrap();
        assert_eq!(phone_key, [7; 32]);
        assert_eq!(phone.decrypt_receiver_key(data, tag), [9; 32]);
    }

    #[test]
    fn wrong_pin_is_refused_and_keys_stay_locked() {
        let mut server = PinPairing::new(USER.as_bytes(), "0427").unwrap();
        let phone = Phone::enter_pin(USER, "0428", server.salt(), server.public_key());
        assert!(server.check_proof(&phone.public, &phone.proof).is_err());
        let (data, tag) = phone.encrypt_own_key([7; 32]);
        assert!(server.exchange_keys(&data, &tag, [9; 32]).is_err());
    }

    #[test]
    fn trivial_public_keys_are_refused() {
        let mut server = PinPairing::new(USER.as_bytes(), "0427").unwrap();
        for a in [vec![], vec![0; N_LEN], modulus().unwrap().to_bytes_be()] {
            assert!(server.check_proof(&a, &[0; 20]).is_err());
        }
    }

    /// Test vectors of RFC 5054 appendix B use a 1024-bit group; these check the shared formulas.
    #[test]
    fn password_key_matches_rfc_5054() {
        let salt = hex::decode("BEB25379D1A8581EB5A727673A2441EE").unwrap();
        assert_eq!(
            password_key(&salt, b"alice", "password123"),
            BigUint::parse_bytes(b"94B7555AABE9127CC58CCF4993DB6CF84D16C124", 16).unwrap()
        );
        assert_eq!(modulus().unwrap().bits(), 2048);
    }
}
