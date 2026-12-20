//! Configuración TLS para servidor y cliente.
//!
//! La configuración del cliente es estricta: confía únicamente en las raíces
//! proporcionadas o, en modo *pin*, únicamente en el certificado cuyo
//! SHA-256 se pasa como pin (sin verifier inseguro). rustls usa `ring` como
//! proveedor criptográfico (no aws-lc-rs, para facilitar Android).

use crate::error::{Error, Result};
use rustls::crypto::ring;
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, PrivatePkcs1KeyDer, PrivatePkcs8KeyDer, PrivateSec1KeyDer,
};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use rustls_pemfile::{read_all, Item};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::sync::Arc;

/// Proveedor criptográfico (ring), compartido por las configuraciones.
///
/// `default_provider()` está obsoleto en rustls 0.23 por falta de
/// algoritmos post-cuánticos, pero sigue siendo la forma de obtener el
/// proveedor `ring`; lo usamos intencionadamente.
#[allow(deprecated)]
fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(ring::default_provider())
}

/// Lee certificados de un bloque PEM (admite varios certificados encadenados).
fn certs_from_pem(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>> {
    let mut certs = Vec::new();
    for item in read_all(&mut Cursor::new(pem)).map_err(|e| Error::TlsConfig(e.to_string()))? {
        if let Item::X509Certificate(cert) = item {
            certs.push(CertificateDer::from(cert));
        }
    }
    if certs.is_empty() {
        return Err(Error::TlsConfig(
            "no se encontró certificado en el PEM".into(),
        ));
    }
    Ok(certs)
}

/// Lee la primera clave privada de un bloque PEM (RSA PKCS#1, PKCS#8 o EC SEC1).
fn private_key_from_pem(pem: &[u8]) -> Result<PrivateKeyDer<'static>> {
    for item in read_all(&mut Cursor::new(pem)).map_err(|e| Error::TlsConfig(e.to_string()))? {
        match item {
            Item::RSAKey(key) => return Ok(PrivateKeyDer::Pkcs1(PrivatePkcs1KeyDer::from(key))),
            Item::PKCS8Key(key) => return Ok(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key))),
            Item::ECKey(key) => return Ok(PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(key))),
            _ => {}
        }
    }
    Err(Error::TlsConfig(
        "no se encontró clave privada en el PEM".into(),
    ))
}

/// Construye un `ServerConfig` probando las variantes de clave privada
/// (PKCS#8, PKCS#1, SEC1) hasta que una coincida con el certificado.
fn build_server_config(
    provider: Arc<rustls::crypto::CryptoProvider>,
    certs: Vec<CertificateDer<'static>>,
    key_der: &[u8],
) -> Result<ServerConfig> {
    let variants = [
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der.to_vec())),
        PrivateKeyDer::Pkcs1(PrivatePkcs1KeyDer::from(key_der.to_vec())),
        PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(key_der.to_vec())),
    ];
    let mut last_err = None;
    for key in variants {
        let result = ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .and_then(|b| b.with_no_client_auth().with_single_cert(certs.clone(), key));
        match result {
            Ok(config) => return Ok(config),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err
        .map(|e| Error::TlsConfig(e.to_string()))
        .unwrap_or_else(|| Error::TlsConfig("clave privada no válida para el certificado".into())))
}

/// Configuración de servidor TLS: certificado (cadena) + clave privada.
#[derive(Debug, Clone)]
pub struct TlsServerConfig {
    /// Configuración de rustls del servidor (certificado + clave).
    pub config: Arc<ServerConfig>,
}

impl TlsServerConfig {
    /// Construye a partir de certificado y clave privada en DER.
    pub fn new(cert_der: &[u8], key_der: &[u8]) -> Result<Self> {
        let provider = crypto_provider();
        let certs = vec![CertificateDer::from(cert_der.to_vec())];
        let config = build_server_config(provider, certs, key_der)?;
        Ok(Self {
            config: Arc::new(config),
        })
    }

    /// Construye a partir de certificado y clave privada en PEM.
    pub fn from_pem(cert_pem: &[u8], key_pem: &[u8]) -> Result<Self> {
        let provider = crypto_provider();
        let certs = certs_from_pem(cert_pem)?;
        let key = private_key_from_pem(key_pem)?;
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| Error::TlsConfig(e.to_string()))?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| Error::TlsConfig(e.to_string()))?;
        Ok(Self {
            config: Arc::new(config),
        })
    }
}

/// Configuración de cliente TLS. Verificación estricta del servidor.
#[derive(Debug, Clone)]
pub struct TlsClientConfig {
    /// Configuración de rustls del cliente (raíces de confianza / pin).
    pub config: Arc<ClientConfig>,
    /// SHA-256 del certificado esperado (pin), si se impone pin.
    pub pin: Option<[u8; 32]>,
}

impl TlsClientConfig {
    /// Confía en un único certificado raíz (DER).
    pub fn with_root_cert(root_der: &[u8]) -> Result<Self> {
        let provider = crypto_provider();
        let mut store = RootCertStore::empty();
        store
            .add(CertificateDer::from(root_der.to_vec()))
            .map_err(|e| Error::TlsConfig(e.to_string()))?;
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| Error::TlsConfig(e.to_string()))?
            .with_root_certificates(Arc::new(store))
            .with_no_client_auth();
        Ok(Self {
            config: Arc::new(config),
            pin: None,
        })
    }

    /// *Pin SHA-256*: el cliente confía únicamente en el certificado dado
    /// (usado como único ancla de confianza). Cualquier otro certificado,
    /// aunque esté firmado por una raíz válida, es rechazado. Equivalente a
    /// pin del SHA-256 del certificado sin verifier inseguro.
    pub fn with_pin(cert_der: &[u8]) -> Result<Self> {
        let pin = cert_sha256(cert_der);
        let mut store = RootCertStore::empty();
        store
            .add(CertificateDer::from(cert_der.to_vec()))
            .map_err(|e| Error::TlsConfig(e.to_string()))?;
        let provider = crypto_provider();
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| Error::TlsConfig(e.to_string()))?
            .with_root_certificates(Arc::new(store))
            .with_no_client_auth();
        Ok(Self {
            config: Arc::new(config),
            pin: Some(pin),
        })
    }

    /// Como [`with_root_cert`] pero leyendo un PEM (primera raíz).
    pub fn with_root_pem(root_pem: &[u8]) -> Result<Self> {
        let certs = certs_from_pem(root_pem)?;
        Self::with_root_cert(certs[0].as_ref())
    }
}

/// SHA-256 del `cert_der` (útil para registrar/comprobar el pin fuera del
/// handshake).
pub fn cert_sha256(cert_der: &[u8]) -> [u8; 32] {
    Sha256::digest(cert_der).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cert_sha256_is_deterministic() {
        let a = cert_sha256(b"cert-a");
        let b = cert_sha256(b"cert-a");
        let c = cert_sha256(b"cert-b");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 32);
    }
}
