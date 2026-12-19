// REALITY certificate authentication (HMAC and optional ML-DSA)

use std::io;

use aws_lc_rs::hmac;
use subtle::ConstantTimeEq;
use x509_parser::certificate::X509Certificate;
use x509_parser::prelude::FromDer;

pub fn verify_certificate_mldsa(
    cert_der: &[u8],
    auth_key: &[u8; 32],
    hellos: &[u8],
    verify_key: &super::reality_mldsa::VerifyKey,
) -> io::Result<()> {
    let (remaining, cert) = X509Certificate::from_der(cert_der)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid REALITY certificate"))?;
    if !remaining.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Trailing certificate bytes",
        ));
    }
    // OID 0.0 encodes as one zero byte; the parser displays it as "0".
    let mut signatures = cert
        .extensions()
        .iter()
        .filter(|ext| ext.oid.as_bytes() == [0]);
    let ext = signatures.next().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "REALITY ML-DSA-65 signature required",
        )
    })?;
    if signatures.next().is_some() || ext.critical {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Invalid REALITY ML-DSA-65 extension",
        ));
    }
    let public = ed25519_public_key(&cert)?;
    let message = super::reality_mldsa::certificate_message(auth_key, &public, &[hellos]);
    super::reality_mldsa::verify(verify_key, &message, ext.value)
}

/// Verifies the certificate HMAC and returns the authenticated Ed25519 public key.
///
/// In REALITY protocol, the server embeds HMAC-SHA512(auth_key, ed25519_public_key)
/// in the signature field of the certificate.
///
/// Uses x509-parser for robust extraction.
#[inline]
pub fn verify_certificate_hmac(cert_der: &[u8], auth_key: &[u8; 32]) -> io::Result<[u8; 32]> {
    let (remaining, cert) = X509Certificate::from_der(cert_der).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Failed to parse X.509 certificate: {}", e),
        )
    })?;

    if !remaining.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Trailing certificate bytes",
        ));
    }
    let spki = cert.public_key();
    let pubkey_data: &[u8] = &spki.subject_public_key.data;
    let signature: &[u8] = &cert.signature_value.data;

    log::debug!(
        "REALITY CLIENT: Parsed certificate - pubkey len={}, sig len={}",
        pubkey_data.len(),
        signature.len()
    );

    let public_key = ed25519_public_key(&cert)?;

    // Verify signature is exactly 64 bytes (HMAC-SHA512 output)
    if signature.len() != 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Expected 64-byte signature for HMAC-SHA512 verification, got {} bytes",
                signature.len()
            ),
        ));
    }

    // Compute expected HMAC: HMAC-SHA512(auth_key, ed25519_public_key)
    // Reference: sing-box reality_client.go lines 273-275
    let hmac_key = hmac::Key::new(hmac::HMAC_SHA512, auth_key);
    let hmac_tag = hmac::sign(&hmac_key, pubkey_data);
    let expected_signature = hmac_tag.as_ref(); // Full 64 bytes

    log::debug!(
        "REALITY CLIENT: HMAC verification - ed25519_pubkey={:02x?}",
        pubkey_data
    );
    log::debug!(
        "REALITY CLIENT: HMAC verification - actual_sig={:02x?}",
        signature
    );

    // Compare full 64-byte signature with expected HMAC using constant-time comparison
    // to prevent timing attacks that could leak information about the expected signature
    if expected_signature.ct_eq(signature).unwrap_u8() == 0 {
        // HMAC mismatch - the certificate is not signed by a REALITY server.
        // Possible causes:
        // 1. Connection intercepted/MITM (received real certificate from target site)
        // 2. ISP traffic hijacking/redirection
        // 3. Misconfigured server (wrong keys)
        // 4. Connection to wrong server
        // Note: Unlike Xray-core, we don't fall back to X.509 validation and spider crawling.
        log::warn!(
            "REALITY CLIENT: Certificate HMAC mismatch - not a REALITY server (possible MITM or misconfiguration)"
        );
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Certificate HMAC verification failed - not a REALITY-signed certificate",
        ));
    }

    log::debug!("REALITY CLIENT: Certificate HMAC verified successfully");
    Ok(public_key)
}

/// Extract the Ed25519 public key from a DER-encoded certificate
///
/// Returns the 32-byte Ed25519 public key.
#[inline]
pub fn extract_ed25519_public_key(cert_der: &[u8]) -> io::Result<[u8; 32]> {
    let (_, cert) = X509Certificate::from_der(cert_der).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Failed to parse X.509 certificate: {}", e),
        )
    })?;

    ed25519_public_key(&cert)
}

fn ed25519_public_key(cert: &X509Certificate<'_>) -> io::Result<[u8; 32]> {
    let spki = cert.public_key();
    let pubkey_data: &[u8] = &spki.subject_public_key.data;

    if pubkey_data.len() != 32 || spki.algorithm.algorithm.to_id_string() != "1.3.101.112" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Expected Ed25519 public key (32 bytes), got {} bytes",
                pubkey_data.len()
            ),
        ));
    }

    let mut public_key = [0u8; 32];
    public_key.copy_from_slice(pubkey_data);
    Ok(public_key)
}

