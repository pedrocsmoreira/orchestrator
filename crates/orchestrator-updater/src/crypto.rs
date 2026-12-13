use crate::error::UpdaterError;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Production Ed25519 public key (standard base64 of the 32-byte verifying key).
///
/// Paired with the private key stored exclusively in GitHub Actions secret
/// `UPDATER_SIGNING_KEY`. Regenerate both via `updater-sign keygen` if rotating keys.
pub const PRODUCTION_PUBLIC_KEY_BASE64: &str = "F4Re5uQ0SXZr/oo4D5AoSWrSmiAzRJiDkioIFPhcYF4=";

/// Generates a fresh Ed25519 keypair, returning `(secret_key_base64, public_key_base64)`.
pub fn generate_keypair() -> (String, String) {
    let mut os_rng = rand_core::OsRng;
    let signing_key = SigningKey::generate(&mut os_rng);
    let secret_b64 = BASE64.encode(signing_key.to_bytes());
    let public_b64 = BASE64.encode(signing_key.verifying_key().to_bytes());
    (secret_b64, public_b64)
}

/// Derives the standard base64-encoded Ed25519 public key from a base64 secret key.
pub fn public_key_from_secret_b64(secret_b64: &str) -> Result<String, UpdaterError> {
    let signing_key = parse_signing_key(secret_b64)?;
    Ok(BASE64.encode(signing_key.verifying_key().to_bytes()))
}

/// Computes the lowercase hex-encoded SHA-256 digest of a byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

/// Computes the lowercase hex-encoded SHA-256 digest of a file using streaming reads.
pub fn sha256_file(path: &Path) -> Result<String, UpdaterError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Signs raw archive bytes with a base64-encoded 32-byte Ed25519 secret key.
/// Returns the standard base64-encoded 64-byte signature.
pub fn sign_bytes(bytes: &[u8], secret_b64: &str) -> Result<String, UpdaterError> {
    let signing_key = parse_signing_key(secret_b64)?;
    let signature = signing_key.sign(bytes);
    Ok(BASE64.encode(signature.to_bytes()))
}

/// Signs the full contents of a file and returns `(sha256_hex, signature_base64)`.
pub fn sign_file(path: &Path, secret_b64: &str) -> Result<(String, String), UpdaterError> {
    let bytes = std::fs::read(path)?;
    let sha256 = sha256_hex(&bytes);
    let signature = sign_bytes(&bytes, secret_b64)?;
    Ok((sha256, signature))
}

/// Verifies both the SHA-256 digest and strict Ed25519 signature over `bytes`.
pub fn verify_bytes(
    bytes: &[u8],
    expected_sha256: &str,
    signature_b64: &str,
    public_key_b64: &str,
) -> Result<(), UpdaterError> {
    let expected = expected_sha256.trim().to_ascii_lowercase();
    let actual = sha256_hex(bytes);
    if expected.is_empty() || actual != expected {
        return Err(UpdaterError::ChecksumMismatch { expected, actual });
    }

    let verifying_key = parse_verifying_key(public_key_b64)?;
    let signature = parse_signature(signature_b64)?;
    verifying_key
        .verify_strict(bytes, &signature)
        .map_err(|_| UpdaterError::SignatureVerificationFailed)
}

/// Verifies both the SHA-256 digest and strict Ed25519 signature over a file on disk.
pub fn verify_file(
    path: &Path,
    expected_sha256: &str,
    signature_b64: &str,
    public_key_b64: &str,
) -> Result<(), UpdaterError> {
    let bytes = std::fs::read(path)?;
    verify_bytes(&bytes, expected_sha256, signature_b64, public_key_b64)
}

fn parse_signing_key(secret_b64: &str) -> Result<SigningKey, UpdaterError> {
    let trimmed = secret_b64.trim();
    if trimmed.is_empty() {
        return Err(UpdaterError::InvalidSecretKey(
            "secret key is empty".to_string(),
        ));
    }
    let decoded = BASE64
        .decode(trimmed)
        .map_err(|err| UpdaterError::InvalidSecretKey(format!("base64 decode failed: {err}")))?;
    let key_bytes: [u8; 32] = decoded.try_into().map_err(|v: Vec<u8>| {
        UpdaterError::InvalidSecretKey(format!("expected 32 bytes, got {}", v.len()))
    })?;
    Ok(SigningKey::from_bytes(&key_bytes))
}

fn parse_verifying_key(public_key_b64: &str) -> Result<VerifyingKey, UpdaterError> {
    let trimmed = public_key_b64.trim();
    if trimmed.is_empty() {
        return Err(UpdaterError::InvalidPublicKey(
            "updater signing public key is not configured".to_string(),
        ));
    }
    let decoded = BASE64
        .decode(trimmed)
        .map_err(|err| UpdaterError::InvalidPublicKey(format!("base64 decode failed: {err}")))?;
    let key_bytes: [u8; 32] = decoded.try_into().map_err(|v: Vec<u8>| {
        UpdaterError::InvalidPublicKey(format!("expected 32 bytes, got {}", v.len()))
    })?;
    VerifyingKey::from_bytes(&key_bytes)
        .map_err(|err| UpdaterError::InvalidPublicKey(format!("invalid Ed25519 key: {err}")))
}

fn parse_signature(signature_b64: &str) -> Result<Signature, UpdaterError> {
    let trimmed = signature_b64.trim();
    if trimmed.is_empty() {
        return Err(UpdaterError::InvalidSignatureEncoding(
            "signature is empty".to_string(),
        ));
    }
    let decoded = BASE64.decode(trimmed).map_err(|err| {
        UpdaterError::InvalidSignatureEncoding(format!("base64 decode failed: {err}"))
    })?;
    let sig_bytes: [u8; 64] = decoded.try_into().map_err(|v: Vec<u8>| {
        UpdaterError::InvalidSignatureEncoding(format!("expected 64 bytes, got {}", v.len()))
    })?;
    Ok(Signature::from_bytes(&sig_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keypair_sign_and_verify_roundtrip() {
        let (secret, public) = generate_keypair();
        assert_eq!(public_key_from_secret_b64(&secret).unwrap(), public);

        let payload = b"orchestrator release archive bytes";
        let sha = sha256_hex(payload);
        let sig = sign_bytes(payload, &secret).unwrap();

        assert!(verify_bytes(payload, &sha, &sig, &public).is_ok());
        // Uppercase hex checksums should also be accepted.
        assert!(verify_bytes(payload, &sha.to_uppercase(), &sig, &public).is_ok());
    }

    #[test]
    fn verify_rejects_tampered_payload_and_wrong_key() {
        let (secret_a, public_a) = generate_keypair();
        let (_secret_b, public_b) = generate_keypair();

        let payload = b"legit release payload";
        let sha = sha256_hex(payload);
        let sig = sign_bytes(payload, &secret_a).unwrap();

        // Tampered payload fails checksum first.
        let tampered = b"tampered release payload";
        let err = verify_bytes(tampered, &sha, &sig, &public_a).unwrap_err();
        assert!(matches!(err, UpdaterError::ChecksumMismatch { .. }));

        // Tampered payload with recomputed attacker SHA-256 still fails Ed25519 signature.
        let attacker_sha = sha256_hex(tampered);
        let err = verify_bytes(tampered, &attacker_sha, &sig, &public_a).unwrap_err();
        assert!(matches!(err, UpdaterError::SignatureVerificationFailed));

        // Valid payload verified against a different public key fails Ed25519 signature.
        let err = verify_bytes(payload, &sha, &sig, &public_b).unwrap_err();
        assert!(matches!(err, UpdaterError::SignatureVerificationFailed));
    }

    #[test]
    fn empty_public_key_fails_closed() {
        let (secret, _) = generate_keypair();
        let payload = b"payload";
        let sha = sha256_hex(payload);
        let sig = sign_bytes(payload, &secret).unwrap();

        let err = verify_bytes(payload, &sha, &sig, "").unwrap_err();
        assert!(matches!(err, UpdaterError::InvalidPublicKey(_)));
    }

    #[test]
    fn embedded_production_public_key_is_valid_ed25519() {
        assert!(parse_verifying_key(PRODUCTION_PUBLIC_KEY_BASE64).is_ok());
    }
}
