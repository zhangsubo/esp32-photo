//! Cryptography primitives:
//! - NIST P-256 request signatures (device -> server)
//! - EPF1 Encrypt-then-Sign binary envelopes (server -> device):
//!   ECDH-P256 + HKDF-SHA256 + AES-256-GCM + ECDSA-P256
//! - Salted PBKDF2-HMAC-SHA256 hashing for local SoftAP shared codes

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::ecdh::diffie_hellman;
use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use p256::{PublicKey, SecretKey};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

pub const EPF1_MAGIC: &[u8; 4] = b"EPF1";
pub const EPF1_VERSION: u8 = 1;
pub const EPF1_HEADER_LEN: usize = 153;
pub const EPF1_TAG_LEN: usize = 16;
pub const EPF1_SIG_LEN: usize = 64;
pub const EPF1_MIN_LEN: usize = EPF1_HEADER_LEN + EPF1_TAG_LEN + EPF1_SIG_LEN;
const HKDF_INFO_PREFIX: &[u8] = b"esp32-photo-v1";
const PBKDF2_ITERATIONS: u32 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EnvelopePayloadType {
    Palette4Frame = 1,
    RemoteConfigJson = 2,
}

impl TryFrom<u8> for EnvelopePayloadType {
    type Error = CryptoError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Palette4Frame),
            2 => Ok(Self::RemoteConfigJson),
            _ => Err(CryptoError::InvalidEnvelope("unsupported payload type")),
        }
    }
}

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("key I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid PEM key: {0}")]
    Pem(String),
    #[error("invalid public key: {0}")]
    InvalidPublicKey(String),
    #[error("invalid signature")]
    InvalidSignature,
    #[error("invalid envelope: {0}")]
    InvalidEnvelope(&'static str),
    #[error("AEAD encryption/decryption failed")]
    AeadFailed,
    #[error("payload digest mismatch")]
    DigestMismatch,
}

/// Server-side master ECDSA P-256 signing keypair.
#[derive(Clone)]
pub struct ServerKeys {
    signing_key: SigningKey,
    verifying_key: VerifyingKey,
}

impl ServerKeys {
    pub fn load_or_create(data_dir: &Path) -> Result<Self, CryptoError> {
        fs::create_dir_all(data_dir)?;
        let pem_path = data_dir.join("server-sign.pem");
        if !pem_path.exists() {
            let sk = SigningKey::random(&mut OsRng);
            let pem = sk
                .to_pkcs8_pem(LineEnding::LF)
                .map_err(|e| CryptoError::Pem(e.to_string()))?;
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            opts.mode(0o600);
            match opts.open(&pem_path) {
                Ok(mut f) => {
                    f.write_all(pem.as_bytes())?;
                    f.sync_all()?;
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(CryptoError::Io(err)),
            }
        }
        let pem_str = fs::read_to_string(&pem_path)?;
        let signing_key =
            SigningKey::from_pkcs8_pem(&pem_str).map_err(|e| CryptoError::Pem(e.to_string()))?;
        let verifying_key = *signing_key.verifying_key();
        Ok(Self {
            signing_key,
            verifying_key,
        })
    }

    pub fn from_signing_key(signing_key: SigningKey) -> Self {
        let verifying_key = *signing_key.verifying_key();
        Self {
            signing_key,
            verifying_key,
        }
    }

    pub fn verifying_key(&self) -> &VerifyingKey {
        &self.verifying_key
    }

    pub fn signing_key(&self) -> &SigningKey {
        &self.signing_key
    }

    /// 65-byte uncompressed SEC1 point (`0x04 || X || Y`).
    pub fn public_key_bytes(&self) -> [u8; 65] {
        let point = self.verifying_key.to_encoded_point(false);
        let bytes = point.as_bytes();
        let mut out = [0u8; 65];
        out.copy_from_slice(bytes);
        out
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(self.public_key_bytes())
    }

    pub fn public_key_pem(&self) -> Result<String, CryptoError> {
        use p256::pkcs8::EncodePublicKey;
        let pk = PublicKey::from(&self.verifying_key);
        pk.to_public_key_pem(LineEnding::LF)
            .map_err(|e| CryptoError::Pem(e.to_string()))
    }

    /// Render a C header ready to embed into the ESP32-S3 firmware.
    pub fn render_c_header(&self) -> String {
        let bytes = self.public_key_bytes();
        let mut lines = Vec::new();
        for chunk in bytes.chunks(13) {
            let row = chunk
                .iter()
                .map(|b| format!("0x{b:02x}"))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("    {row}"));
        }
        format!(
            "#pragma once\n\
             #include <stdint.h>\n\n\
             // Uncompressed SEC1 NIST P-256 server master signing public key (65 bytes)\n\
             // SHA-256 fingerprint: {}\n\
             static const uint8_t ESP_PHOTO_SERVER_SIGN_PUBKEY[65] = {{\n\
             {}\n\
             }};\n",
            hex::encode(Sha256::digest(bytes)),
            lines.join(",\n")
        )
    }
}

/// Parse a 65-byte uncompressed SEC1 P-256 public key from hex (130 hex chars).
pub fn parse_uncompressed_pubkey_hex(hex_str: &str) -> Result<PublicKey, CryptoError> {
    let trimmed = hex_str.trim();
    let bytes = hex::decode(trimmed).map_err(|e| CryptoError::InvalidPublicKey(e.to_string()))?;
    if bytes.len() != 65 || bytes[0] != 0x04 {
        return Err(CryptoError::InvalidPublicKey(
            "expected 65-byte uncompressed SEC1 public key starting with 0x04".into(),
        ));
    }
    PublicKey::from_sec1_bytes(&bytes).map_err(|e| CryptoError::InvalidPublicKey(e.to_string()))
}

pub fn parse_verifying_key_hex(hex_str: &str) -> Result<VerifyingKey, CryptoError> {
    let pk = parse_uncompressed_pubkey_hex(hex_str)?;
    Ok(VerifyingKey::from(&pk))
}

/// Canonical signing input for device HTTP requests.
pub fn canonical_request_message(
    method: &str,
    path_and_query: &str,
    device_id: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> Vec<u8> {
    let body_hash = hex::encode(Sha256::digest(body));
    format!("{method}\n{path_and_query}\n{device_id}\n{timestamp}\n{nonce}\n{body_hash}").into_bytes()
}

/// Sign a device request (used by tests and reference clients).
pub fn sign_device_request(
    device_sk: &SigningKey,
    method: &str,
    path_and_query: &str,
    device_id: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> String {
    let msg = canonical_request_message(method, path_and_query, device_id, timestamp, nonce, body);
    let sig: Signature = device_sk.sign(&msg);
    BASE64_STD.encode(sig.to_bytes())
}

/// Verify an incoming device HTTP request signature against its registered P-256 public key.
pub fn verify_device_request(
    device_pk: &VerifyingKey,
    method: &str,
    path_and_query: &str,
    device_id: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
    sig_b64: &str,
) -> Result<(), CryptoError> {
    let raw_sig = BASE64_STD
        .decode(sig_b64.trim())
        .map_err(|_| CryptoError::InvalidSignature)?;
    let sig = Signature::from_slice(&raw_sig).map_err(|_| CryptoError::InvalidSignature)?;
    let msg = canonical_request_message(method, path_and_query, device_id, timestamp, nonce, body);
    device_pk
        .verify(&msg, &sig)
        .map_err(|_| CryptoError::InvalidSignature)
}

/// Canonical signing input for signed OTA firmware manifests.
pub fn canonical_ota_manifest(version: &str, size_bytes: u64, sha256_hex: &str) -> Vec<u8> {
    format!(
        "esp32-photo-ota-v1\n{}\n{}\n{}",
        version.trim(),
        size_bytes,
        sha256_hex.trim().to_ascii_lowercase()
    )
    .into_bytes()
}

/// Sign an OTA firmware manifest with the server master P-256 signing key.
/// Returns 128-char lowercase hex encoding of raw 64-byte `(r || s)` signature.
pub fn sign_ota_manifest(
    signing_key: &SigningKey,
    version: &str,
    size_bytes: u64,
    sha256_hex: &str,
) -> String {
    let msg = canonical_ota_manifest(version, size_bytes, sha256_hex);
    let sig: Signature = signing_key.sign(&msg);
    hex::encode(sig.to_bytes())
}

/// Verify an OTA firmware manifest signature against the server P-256 public key.
pub fn verify_ota_manifest(
    verifying_key: &VerifyingKey,
    version: &str,
    size_bytes: u64,
    sha256_hex: &str,
    signature_hex: &str,
) -> Result<(), CryptoError> {
    let raw_sig = hex::decode(signature_hex.trim()).map_err(|_| CryptoError::InvalidSignature)?;
    let sig = Signature::from_slice(&raw_sig).map_err(|_| CryptoError::InvalidSignature)?;
    let msg = canonical_ota_manifest(version, size_bytes, sha256_hex);
    verifying_key
        .verify(&msg, &sig)
        .map_err(|_| CryptoError::InvalidSignature)
}

pub fn device_id_hash16(device_id: &str) -> [u8; 16] {
    let digest = Sha256::digest(device_id.as_bytes());
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

fn derive_aes_key(
    shared_x: &[u8],
    nonce: &[u8; 12],
    dev_hash: &[u8; 16],
) -> Result<[u8; 32], CryptoError> {
    let hk = Hkdf::<Sha256>::new(Some(nonce), shared_x);
    let mut info = Vec::with_capacity(HKDF_INFO_PREFIX.len() + dev_hash.len());
    info.extend_from_slice(HKDF_INFO_PREFIX);
    info.extend_from_slice(dev_hash);
    let mut key = [0u8; 32];
    hk.expand(&info, &mut key)
        .map_err(|_| CryptoError::AeadFailed)?;
    Ok(key)
}

/// Encrypt and sign a server->device EPF1 envelope.
pub fn seal_envelope(
    server_sign_sk: &SigningKey,
    device_id: &str,
    device_kx_pk: &PublicKey,
    payload_type: EnvelopePayloadType,
    issued_at: u64,
    sequence: u64,
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let cipher_len = u32::try_from(plaintext.len())
        .map_err(|_| CryptoError::InvalidEnvelope("payload too large"))?;
    let dev_hash = device_id_hash16(device_id);
    let ephem_sk = SecretKey::random(&mut OsRng);
    let ephem_pub_point = ephem_sk.public_key().to_encoded_point(false);
    let ephem_pub = ephem_pub_point.as_bytes();
    if ephem_pub.len() != 65 {
        return Err(CryptoError::InvalidEnvelope("unexpected ephemeral key length"));
    }

    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);

    let shared = diffie_hellman(ephem_sk.to_nonzero_scalar(), device_kx_pk.as_affine());
    let aes_key = derive_aes_key(shared.raw_secret_bytes(), &nonce, &dev_hash)?;
    let plain_sha256: [u8; 32] = Sha256::digest(plaintext).into();

    let mut header = Vec::with_capacity(EPF1_HEADER_LEN);
    header.extend_from_slice(EPF1_MAGIC);
    header.push(EPF1_VERSION);
    header.push(payload_type as u8);
    header.extend_from_slice(&0u16.to_be_bytes());
    header.extend_from_slice(&issued_at.to_be_bytes());
    header.extend_from_slice(&sequence.to_be_bytes());
    header.extend_from_slice(&dev_hash);
    header.extend_from_slice(ephem_pub);
    header.extend_from_slice(&nonce);
    header.extend_from_slice(&cipher_len.to_be_bytes());
    header.extend_from_slice(&plain_sha256);
    debug_assert_eq!(header.len(), EPF1_HEADER_LEN);

    let cipher = Aes256Gcm::new_from_slice(&aes_key).map_err(|_| CryptoError::AeadFailed)?;
    let ciphertext_and_tag = cipher
        .encrypt(
            (&nonce).into(),
            Payload {
                msg: plaintext,
                aad: &header,
            },
        )
        .map_err(|_| CryptoError::AeadFailed)?;

    let mut out = Vec::with_capacity(header.len() + ciphertext_and_tag.len() + EPF1_SIG_LEN);
    out.extend_from_slice(&header);
    out.extend_from_slice(&ciphertext_and_tag);

    let sig: Signature = server_sign_sk.sign(&out);
    out.extend_from_slice(&sig.to_bytes());
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedEnvelope {
    pub payload_type: EnvelopePayloadType,
    pub issued_at: u64,
    pub sequence: u64,
    pub plaintext: Vec<u8>,
}

/// Verify server signature and decrypt an EPF1 envelope on the device side.
pub fn open_envelope(
    server_sign_pk: &VerifyingKey,
    expected_device_id: &str,
    device_kx_sk: &SecretKey,
    raw: &[u8],
) -> Result<OpenedEnvelope, CryptoError> {
    if raw.len() < EPF1_MIN_LEN {
        return Err(CryptoError::InvalidEnvelope("envelope too short"));
    }
    let signed_len = raw.len() - EPF1_SIG_LEN;
    let header = &raw[..EPF1_HEADER_LEN];
    let body = &raw[EPF1_HEADER_LEN..signed_len];
    let sig_bytes = &raw[signed_len..];

    if &header[0..4] != EPF1_MAGIC {
        return Err(CryptoError::InvalidEnvelope("bad magic"));
    }
    if header[4] != EPF1_VERSION {
        return Err(CryptoError::InvalidEnvelope("bad version"));
    }
    let payload_type = EnvelopePayloadType::try_from(header[5])?;
    let issued_at = u64::from_be_bytes(header[8..16].try_into().unwrap());
    let sequence = u64::from_be_bytes(header[16..24].try_into().unwrap());

    let expected_hash = device_id_hash16(expected_device_id);
    if header[24..40] != expected_hash {
        return Err(CryptoError::InvalidEnvelope("device_id_hash mismatch"));
    }

    // Verify server ECDSA-P256 signature BEFORE decryption (Encrypt-then-Sign).
    let sig = Signature::from_slice(sig_bytes).map_err(|_| CryptoError::InvalidSignature)?;
    server_sign_pk
        .verify(&raw[..signed_len], &sig)
        .map_err(|_| CryptoError::InvalidSignature)?;

    let ephem_pk = PublicKey::from_sec1_bytes(&header[40..105])
        .map_err(|_| CryptoError::InvalidEnvelope("bad ephemeral public key"))?;
    let nonce: [u8; 12] = header[105..117].try_into().unwrap();
    let cipher_len = u32::from_be_bytes(header[117..121].try_into().unwrap()) as usize;
    if body.len() != cipher_len + EPF1_TAG_LEN {
        return Err(CryptoError::InvalidEnvelope("cipher_len mismatch"));
    }
    let plain_sha256: [u8; 32] = header[121..153].try_into().unwrap();

    let shared = diffie_hellman(device_kx_sk.to_nonzero_scalar(), ephem_pk.as_affine());
    let aes_key = derive_aes_key(shared.raw_secret_bytes(), &nonce, &expected_hash)?;
    let cipher = Aes256Gcm::new_from_slice(&aes_key).map_err(|_| CryptoError::AeadFailed)?;
    let plaintext = cipher
        .decrypt(
            (&nonce).into(),
            Payload {
                msg: body,
                aad: header,
            },
        )
        .map_err(|_| CryptoError::AeadFailed)?;

    let actual_sha: [u8; 32] = Sha256::digest(&plaintext).into();
    if actual_sha != plain_sha256 {
        return Err(CryptoError::DigestMismatch);
    }

    Ok(OpenedEnvelope {
        payload_type,
        issued_at,
        sequence,
        plaintext,
    })
}

type HmacSha256 = Hmac<Sha256>;

fn pbkdf2_hmac_sha256_32(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut mac =
        <HmacSha256 as Mac>::new_from_slice(password).expect("HMAC key accepts any length");
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u: [u8; 32] = mac.finalize().into_bytes().into();
    let mut dk = u;
    for _ in 1..iterations {
        let mut mac =
            <HmacSha256 as Mac>::new_from_slice(password).expect("HMAC key accepts any length");
        mac.update(&u);
        u = mac.finalize().into_bytes().into();
        for (a, b) in dk.iter_mut().zip(u.iter()) {
            *a ^= *b;
        }
    }
    dk
}

/// Hash a local SoftAP family shared code using PBKDF2-HMAC-SHA256 (`v1$<salt_hex>$<dk_hex>`).
/// Directly compatible with `mbedtls_pkcs5_pbkdf2_hmac_ext` on ESP32-S3.
pub fn hash_shared_code(code: &str) -> String {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let dk = pbkdf2_hmac_sha256_32(code.as_bytes(), &salt, PBKDF2_ITERATIONS);
    format!("v1${}${}", hex::encode(salt), hex::encode(dk))
}

pub fn verify_shared_code(code: &str, encoded: &str) -> bool {
    let mut parts = encoded.split('$');
    let (Some("v1"), Some(salt_hex), Some(dk_hex), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let (Ok(salt), Ok(expected)) = (hex::decode(salt_hex), hex::decode(dk_hex)) else {
        return false;
    };
    if expected.len() != 32 {
        return false;
    }
    let actual = pbkdf2_hmac_sha256_32(code.as_bytes(), &salt, PBKDF2_ITERATIONS);
    bool::from(actual.ct_eq(&expected))
}

pub fn generate_hex_token(byte_len: usize) -> String {
    let mut buf = vec![0u8; byte_len];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    bool::from(ab.ct_eq(bb))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn server_key_persists_and_exports_c_header() {
        let dir = tempdir().unwrap();
        let first = ServerKeys::load_or_create(dir.path()).unwrap();
        let second = ServerKeys::load_or_create(dir.path()).unwrap();
        assert_eq!(first.public_key_bytes(), second.public_key_bytes());
        assert_eq!(first.public_key_bytes()[0], 0x04);
        assert_eq!(first.public_key_hex().len(), 130);
        let header = first.render_c_header();
        assert!(header.contains("ESP_PHOTO_SERVER_SIGN_PUBKEY[65]"));
    }

    #[test]
    fn request_signing_and_tamper_rejection() {
        let device_sk = SigningKey::random(&mut OsRng);
        let device_pk = *device_sk.verifying_key();
        let body = br#"{"battery_pct":78}"#;
        let sig = sign_device_request(
            &device_sk,
            "POST",
            "/api/v1/device/sync",
            "frame-01",
            1_700_000_000,
            "abcd1234ef567890",
            body,
        );
        verify_device_request(
            &device_pk,
            "POST",
            "/api/v1/device/sync",
            "frame-01",
            1_700_000_000,
            "abcd1234ef567890",
            body,
            &sig,
        )
        .unwrap();

        // Body modification must fail.
        assert!(verify_device_request(
            &device_pk,
            "POST",
            "/api/v1/device/sync",
            "frame-01",
            1_700_000_000,
            "abcd1234ef567890",
            br#"{"battery_pct":10}"#,
            &sig,
        )
        .is_err());

        // Wrong device key must fail.
        let other_pk = *SigningKey::random(&mut OsRng).verifying_key();
        assert!(verify_device_request(
            &other_pk,
            "POST",
            "/api/v1/device/sync",
            "frame-01",
            1_700_000_000,
            "abcd1234ef567890",
            body,
            &sig,
        )
        .is_err());
    }

    #[test]
    fn epf1_envelope_roundtrip_and_tamper_checks() {
        let server = ServerKeys::from_signing_key(SigningKey::random(&mut OsRng));
        let device_kx_sk = SecretKey::random(&mut OsRng);
        let device_kx_pk = device_kx_sk.public_key();
        let plaintext = b"hello esp32-s3 photopainter rev2";

        let envelope = seal_envelope(
            server.signing_key(),
            "frame-livingroom",
            &device_kx_pk,
            EnvelopePayloadType::RemoteConfigJson,
            1_700_000_123,
            42,
            plaintext,
        )
        .unwrap();

        let opened = open_envelope(
            server.verifying_key(),
            "frame-livingroom",
            &device_kx_sk,
            &envelope,
        )
        .unwrap();
        assert_eq!(opened.payload_type, EnvelopePayloadType::RemoteConfigJson);
        assert_eq!(opened.issued_at, 1_700_000_123);
        assert_eq!(opened.sequence, 42);
        assert_eq!(opened.plaintext, plaintext);

        // Wrong server public key must fail before decryption.
        let fake_server = ServerKeys::from_signing_key(SigningKey::random(&mut OsRng));
        assert!(matches!(
            open_envelope(
                fake_server.verifying_key(),
                "frame-livingroom",
                &device_kx_sk,
                &envelope,
            ),
            Err(CryptoError::InvalidSignature)
        ));

        // Wrong device kx private key cannot decrypt.
        let other_kx_sk = SecretKey::random(&mut OsRng);
        assert!(matches!(
            open_envelope(
                server.verifying_key(),
                "frame-livingroom",
                &other_kx_sk,
                &envelope,
            ),
            Err(CryptoError::AeadFailed)
        ));

        // Wrong device_id fails header check.
        assert!(matches!(
            open_envelope(
                server.verifying_key(),
                "frame-bedroom",
                &device_kx_sk,
                &envelope,
            ),
            Err(CryptoError::InvalidEnvelope(_))
        ));

        // Ciphertext tampering fails signature verification.
        let mut tampered = envelope.clone();
        tampered[EPF1_HEADER_LEN] ^= 0xff;
        assert!(matches!(
            open_envelope(
                server.verifying_key(),
                "frame-livingroom",
                &device_kx_sk,
                &tampered,
            ),
            Err(CryptoError::InvalidSignature)
        ));

        // Header tampering fails signature verification.
        let mut tampered_hdr = envelope.clone();
        tampered_hdr[10] ^= 0x01;
        assert!(matches!(
            open_envelope(
                server.verifying_key(),
                "frame-livingroom",
                &device_kx_sk,
                &tampered_hdr,
            ),
            Err(CryptoError::InvalidSignature)
        ));
    }

    #[test]
    fn shared_code_pbkdf2_roundtrip() {
        let encoded = hash_shared_code("884219");
        assert!(encoded.starts_with("v1$"));
        assert!(verify_shared_code("884219", &encoded));
        assert!(!verify_shared_code("000000", &encoded));
        assert!(!verify_shared_code("884219", "v1$bad$hash"));
    }

    #[test]
    fn ota_manifest_sign_and_tamper_rejection() {
        let server = ServerKeys::from_signing_key(SigningKey::random(&mut OsRng));
        let sha_hex = hex::encode(Sha256::digest(b"esp32-ota-sample-binary"));
        let sig_hex = sign_ota_manifest(server.signing_key(), "0.3.0", 1_096_800, &sha_hex);
        assert_eq!(sig_hex.len(), 128);
        verify_ota_manifest(server.verifying_key(), "0.3.0", 1_096_800, &sha_hex, &sig_hex).unwrap();
        // Tampered version, size, digest, or wrong key must all fail.
        assert!(verify_ota_manifest(server.verifying_key(), "0.3.1", 1_096_800, &sha_hex, &sig_hex).is_err());
        assert!(verify_ota_manifest(server.verifying_key(), "0.3.0", 1_096_801, &sha_hex, &sig_hex).is_err());
        let bad_sha = hex::encode(Sha256::digest(b"tampered"));
        assert!(verify_ota_manifest(server.verifying_key(), "0.3.0", 1_096_800, &bad_sha, &sig_hex).is_err());
        let other = ServerKeys::from_signing_key(SigningKey::random(&mut OsRng));
        assert!(verify_ota_manifest(other.verifying_key(), "0.3.0", 1_096_800, &sha_hex, &sig_hex).is_err());
    }
}
