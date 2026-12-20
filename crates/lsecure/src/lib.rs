//! # lsecure — SRP-6a (RFC 5054) + TLS real para el APK final
//!
//! Este crate implementa el núcleo criptográfico de autenticación de remoto
//! para el cliente Android (APK final), **sin integrar todavía en
//! `lserver`/`lnet`**:
//!
//! 1. **SRP-6a (RFC 5054)** cliente y servidor en Rust puro
//!    ([`crate::session`]): grupo de 2048 bits por defecto (y 1024 bits para
//!    el vector de prueba oficial del RFC 5054 Apéndice B), derivación del
//!    verifier `v = g^x mod N` con `x = SHA1(s | SHA1(I | ":" | P))` sin
//!    almacenar la contraseña en claro, valores públicos `A`/`B` con
//!    rechazo de `0 mod N`, clave de sesión `K = SHA1(S)`, pruebas mutuas
//!    `M1`/`M2` con comparación en tiempo constante, y serialización
//!    estricta con límite de tamaño.
//! 2. **TLS real** con `rustls` + `ring` y `tokio-rustls`
//!    ([`crate::tls`]): helpers para configurar servidor (cert/clave PEM) y
//!    cliente con verificación estricta por certificado raíz o pin
//!    SHA-256 de certificado (sin verifier inseguro), más un canal de
//!    tramas con *framing* length-prefixed acotado que transporta el
//!    handshake SRP sobre TLS.
//!
//! ## Fuentes de la semántica
//!
//! * SRP-6a: RFC 5054 ("Using the Secure Remote Password Protocol for TLS
//!   Authentication"), especialmente §2.4 (verifier), §2.6 (premaster
//!   secreto) y Apéndices A (parámetros de grupo) y B (vectores de prueba).
//!   Este crate sigue SRP-6a (`k = SHA1(N | PAD(g))`, multiplicador de
//!   SRP-6a) con SHA-1, tal como especifica RFC 5054.
//! * TLS: rustls/ring/tokio-rustls; el pin de certificado se impone
//!   haciendo del certificado (o su raíz) el único ancla de confianza del
//!   almacén de raíces del cliente.
//!
//! ## Seguridad honesta
//!
//! * Ningún secreto (contraseña, valor privado `a`/`b`, verifier, clave de
//!   sesión `K`) se imprime en logs ni se conserva más tiempo del
//!   necesario ([`zeroize`] para borrar buffers).
//! * Las pruebas M1/M2 se comparan en tiempo constante ([`subtle`]).
//! * Nunca hay `unwrap`/`expect` en código de librería.
//!
//! # Ejemplo (intercambio SRP completo, sin TLS)
//!
//! ```rust
//! use lsecure::{Client, Group, Server};
//! use lsecure::verifier::{make_verifier, Verifier};
//!
//! # fn main() -> lsecure::Result<()> {
//! let group = Group::default(); // 2048 bits
//! let salt = [0x42u8; 16];
//! let verifier = make_verifier(&group, "alice", "password123", &salt);
//!
//! // Cliente.
//! let (mut client, client_pub) =
//!     Client::start(group.clone(), "alice".into(), "password123".into())?;
//! // Servidor.
//! let (mut server, server_pub) =
//!     Server::receive_client(group.clone(), &verifier, &client_pub)?;
//! // Pruebas mutuas M1 (cliente) y M2 (servidor), luego clave de sesión.
//! let client_proof = client.receive_server(&server_pub)?;
//! let server_session = server.verify_client_proof(&client_proof)?;
//! let client_session = client.verify_server_proof(&server.server_proof()?)?;
//! assert_eq!(server_session.as_bytes(), client_session.as_bytes());
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod error;
pub mod group;
pub mod messages;
pub mod session;
pub mod tls;
pub mod verifier;

pub use error::{Error, Result};
pub use group::{Group, GroupId};
pub use messages::{ClientProof, ClientPublic, ServerProof, ServerPublic, SessionKey};
pub use session::{Client, Server};
pub use verifier::{compute_verifier, compute_x, make_verifier, Verifier};

/// Versión del protocolo de este crate (SRP-6a + TLS framing v1).
pub const PROTOCOL_VERSION: u16 = 1;
