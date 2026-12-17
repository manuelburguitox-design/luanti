//! # lserver — servidor dedicado del motor Luanti en Rust
//!
//! Este crate implementa el servidor dedicado: un listener TCP sobre tokio
//! que posee el mundo (`lmap::Map` + `lmap::ContentDefinitions` + el
//! generador de terreno `lworldgen`) y atiende conexiones de clientes.
//!
//! ## Protocolo de conexión (fase 2)
//!
//! Sobre TCP viajan los *frames* de `lnet`: `u16` big-endian (id de comando)
//! seguido del payload `bincode` (ver [`lnet::encode_frame`]). Para delimitar
//! frames en el stream, cada frame va precedido de su longitud en `u16`
//! big-endian, igual que el prefijo de tamaño del protocolo TCP de Luanti
//! (ver `doc/protocol.txt` y `src/network/connection.h` upstream). Ver el
//! módulo [`framing`].
//!
//! Handshake con compuerta de versión (subset documentado en
//! [`ServerConfig`]; el `INIT2` completo con auth se difiere a la fase 3):
//!
//! 1. `TOSERVER_INIT` con versión de serialización más nueva que la del
//!    servidor, o sin intersección de rangos de protocolo de red →
//!    `TOCLIENT_ACCESS_DENIED` con código `SERVER_ACCESSDENIED_WRONG_VERSION`
//!    y cierre de la conexión.
//! 2. Si no → `TOCLIENT_HELLO` (sucesor del obsoleto `TOCLIENT_INIT`; ver
//!    [`lnet::commands`]) con
//!    `proto_version = min(client.max, server.max)` y, antes de cualquier
//!    generación, streaming del área de spawn con `TOCLIENT_BLOCKDATA` en
//!    orden determinista cuando `ServerConfig::gen_radius > 0` (los
//!    bloques se generan con `lworldgen` a partir de `ServerConfig::seed` y
//!    se reutilizan entre conexiones: el mundo es compartido).
//!
//! Ante un frame malformado, un payload inválido, un id de comando
//! desconocido o un error de decoding, la conexión se cierra limpiamente: el
//! error se loguea con `tracing` y la tarea muere sola. El servidor
//! **nunca** hace pánico por datos de un cliente.
//!
//! ## Ejemplo
//!
//! ```no_run
//! use lserver::{Server, ServerConfig};
//!
//! #[tokio::main]
//! async fn main() {
//!     let mut server = Server::new(ServerConfig::default());
//!     let addr = server.bind().await.expect("bind falló");
//!     println!("servidor en {addr}");
//!     server.run().await.expect("run falló");
//! }
//! ```

pub mod config;
pub mod framing;
pub mod server;

/// Streaming del área de spawn (módulo interno de la fase 2).
pub(crate) mod streaming;

pub use config::ServerConfig;
pub use server::Server;
