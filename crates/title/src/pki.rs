//! Key material for the emulated billing service.
//!
//! The cabinet's security hook hands the game two files: an RSA public key
//! that billing replies must verify against, and a CA certificate that the
//! billing server's TLS certificate must chain to. Both are generated
//! locally on first use, so the matching private keys never leave this
//! machine and are unique to it.

use rsa::PrivateKey;
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum PkiError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("could not generate keys: {0}")]
    Generate(String),
}

/// The public halves, as the game expects them on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pki {
    /// DER SubjectPublicKeyInfo of the 1024-bit billing key.
    pub billing_pub: Vec<u8>,
    /// DER X.509 certificate of the local CA. Must stay under 1024 bytes.
    pub ca_crt: Vec<u8>,
}

const FILES: [&str; 4] = ["billing.key", "billing.pub", "ca.key", "ca.crt"];

fn generate_err(e: impl std::fmt::Display) -> PkiError {
    PkiError::Generate(e.to_string())
}

fn write(path: &Path, bytes: &[u8], private: bool) -> Result<(), PkiError> {
    let io = |source| PkiError::Io { path: path.to_owned(), source };
    std::fs::write(path, bytes).map_err(io)?;
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(io)?;
    }
    let _ = private;
    Ok(())
}

/// The local CA's certificate contents; also what names it as issuer.
fn ca_params() -> Result<rcgen::CertificateParams, PkiError> {
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).map_err(generate_err)?;
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.distinguished_name.push(rcgen::DnType::CommonName, "revlink local CA");
    Ok(params)
}

fn generate(dir: &Path) -> Result<(), PkiError> {
    let mut rng = rand::rng();
    let billing = PrivateKey::new(&mut rng, 1024).map_err(generate_err)?;
    let ca = PrivateKey::new(&mut rng, 2048).map_err(generate_err)?;
    let billing_key = billing.to_pkcs8_der().map_err(generate_err)?;
    let billing_pub = billing.to_public_key().to_public_key_der().map_err(generate_err)?;
    let ca_key = ca.to_pkcs8_der().map_err(generate_err)?;

    let signer = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(
        &ca_key.as_bytes().to_vec().into(),
        &rcgen::PKCS_RSA_SHA256,
    )
    .map_err(generate_err)?;
    let ca_crt = ca_params()?.self_signed(&signer).map_err(generate_err)?;

    // Private keys first: if anything fails midway, `ensure` regenerates
    // the whole set rather than pairing a new public key with an old one.
    write(&dir.join("billing.key"), billing_key.as_bytes(), true)?;
    write(&dir.join("ca.key"), ca_key.as_bytes(), true)?;
    write(&dir.join("billing.pub"), billing_pub.as_bytes(), false)?;
    write(&dir.join("ca.crt"), ca_crt.der(), false)
}

fn pem(label: &str, der: &[u8]) -> Vec<u8> {
    use base64::Engine;
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let lines: Vec<&str> = body.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).expect("base64 is ASCII")).collect();
    format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", lines.join("\n")).into_bytes()
}

/// What the billing service needs to run: its TLS certificate and key
/// (PEM), and the key that signs its replies.
pub struct BillingIdentity {
    pub certificate_pem: Vec<u8>,
    pub private_key_pem: Vec<u8>,
    pub signing_key: PrivateKey,
}

/// Loads the billing service's identity from `dir`, creating the key set
/// and a TLS certificate issued by the local CA as needed.
pub fn billing_identity(dir: &Path) -> Result<BillingIdentity, PkiError> {
    use rsa::pkcs8::DecodePrivateKey;
    ensure(dir)?;
    let read = |name: &str| {
        let path = dir.join(name);
        std::fs::read(&path).map_err(|source| PkiError::Io { path, source })
    };
    let (key_path, crt_path) = (dir.join("server.key"), dir.join("server.crt"));
    // Reissue when missing or older than the CA (a regenerated CA would
    // otherwise leave a certificate that no longer chains to it).
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let stale = match (modified(&crt_path), modified(&dir.join("ca.crt"))) {
        (Some(server), Some(ca)) => server < ca,
        _ => true,
    };
    if stale || !key_path.is_file() {
        let rsa_sha256 = &rcgen::PKCS_RSA_SHA256;
        let ca_signer = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&read("ca.key")?.into(), rsa_sha256)
            .map_err(generate_err)?;
        let issuer = rcgen::Issuer::new(ca_params()?, ca_signer);
        let server = PrivateKey::new(&mut rand::rng(), 2048).map_err(generate_err)?;
        let server_key = server.to_pkcs8_der().map_err(generate_err)?;
        let server_signer =
            rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&server_key.as_bytes().to_vec().into(), rsa_sha256)
                .map_err(generate_err)?;
        // The daemon reaches billing by address, not by name; the names
        // cover clients that do check.
        let names = ["ib.naominet.jp", "localhost", "127.0.0.1"].map(String::from).to_vec();
        let mut params = rcgen::CertificateParams::new(names).map_err(generate_err)?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params.distinguished_name.push(rcgen::DnType::CommonName, "revlink billing");
        let certificate = params.signed_by(&server_signer, &issuer).map_err(generate_err)?;
        write(&key_path, server_key.as_bytes(), true)?;
        write(&crt_path, certificate.der(), false)?;
    }
    Ok(BillingIdentity {
        certificate_pem: pem("CERTIFICATE", &read("server.crt")?),
        private_key_pem: pem("PRIVATE KEY", &read("server.key")?),
        signing_key: PrivateKey::from_pkcs8_der(&read("billing.key")?).map_err(generate_err)?,
    })
}

/// The local CA certificate as a PEM file, for games that read their trust
/// anchor with OpenSSL (the DER `ca.crt` is for the security hook). Written
/// next to the keys; rewritten when the CA changes.
pub fn ca_pem(dir: &Path) -> Result<PathBuf, PkiError> {
    let pki = ensure(dir)?;
    let path = dir.join("ca.pem");
    let wanted = pem("CERTIFICATE", &pki.ca_crt);
    if std::fs::read(&path).ok().as_deref() != Some(wanted.as_slice()) {
        write(&path, &wanted, false)?;
    }
    Ok(path)
}

/// Loads the key set from `dir`, generating it if any part is missing.
pub fn ensure(dir: &Path) -> Result<Pki, PkiError> {
    std::fs::create_dir_all(dir).map_err(|source| PkiError::Io { path: dir.to_owned(), source })?;
    if !FILES.iter().all(|f| dir.join(f).is_file()) {
        generate(dir)?;
    }
    let read = |name: &str| {
        let path = dir.join(name);
        std::fs::read(&path).map_err(|source| PkiError::Io { path, source })
    };
    Ok(Pki { billing_pub: read("billing.pub")?, ca_crt: read("ca.crt")? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_the_ca_as_pem() {
        let dir = std::env::temp_dir().join(format!("revlink-pki-pem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = ca_pem(&dir).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("-----BEGIN CERTIFICATE-----\n") && text.ends_with("-----END CERTIFICATE-----\n"));
        assert_eq!(ca_pem(&dir).unwrap(), path);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn generates_once_and_reuses() {
        let dir = std::env::temp_dir().join(format!("revlink-pki-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = ensure(&dir).unwrap();
        // A 1024-bit RSA SubjectPublicKeyInfo is always 162 bytes of DER.
        assert_eq!(first.billing_pub.len(), 162);
        assert_eq!(first.billing_pub[0], 0x30);
        assert!(first.ca_crt.len() < 1024, "CA certificate is {} bytes", first.ca_crt.len());
        assert_eq!(ensure(&dir).unwrap(), first);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("billing.key")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // A missing piece regenerates the whole set, never half of it.
        std::fs::remove_file(dir.join("ca.key")).unwrap();
        let second = ensure(&dir).unwrap();
        assert_ne!(second.billing_pub, first.billing_pub);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
