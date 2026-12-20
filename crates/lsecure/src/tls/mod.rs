//! Configuración y canal TLS (rustls + ring + tokio-rustls).
//!
//! Proporciona helpers para construir un `ServerConfig` (certificado + clave
//! PEM) y un `ClientConfig` con verificación estricta: por certificado raíz
//! o por *pin* SHA-256 del certificado (el cliente confía únicamente en ese
//! certificado, sin verifier inseguro). Además, un canal de tramas
//! length-prefixed acotado (`channel`) que transporta el handshake SRP sobre
//! TLS.

pub mod channel;
pub mod config;

pub use config::{TlsClientConfig, TlsServerConfig};
