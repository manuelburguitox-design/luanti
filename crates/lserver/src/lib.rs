//! # lserver — servidor dedicado del motor Luanti en Rust
//!
//! Este crate implementa el servidor dedicado: un listener TCP sobre tokio
//! que posee el [`lmap::Map`] del mundo y atiende conexiones de clientes.
//!
//! ## Protocolo de conexión (fase 1)
//!
//! Sobre TCP viajan los *frames* de `lnet`: `u16` big-endian (id de comando)
//! seguido del payload `bincode` (ver [`lnet::encode_frame`]). Para delimitar
//! frames en el stream, cada frame va precedido de su longitud en `u16`
//! big-endian, igual que el prefijo de tamaño del protocolo TCP de Luanti
//! (ver `doc/protocol.txt` y `src/network/connection.h` upstream). Ver el
//! módulo [`framing`].
//!
//! Handshake mínimo: al recibir `TOSERVER_INIT` se responde `TOCLIENT_HELLO`
//! (sucesor del obsoleto `TOCLIENT_INIT`; ver [`lnet::commands`] y el
//! `networkprotocol.h` upstream citado allí). El payload del init se valida
//! como [`lnet::ToServerInit`]. Ante un frame malformado, un payload inválido,
//! un id de comando desconocido o un error de decoding, la conexión se cierra
//! limpiamente: el error se loguea con `tracing` y la tarea muere sola. El
//! servidor **nunca** hace pánico por datos de un cliente.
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

pub use config::ServerConfig;
pub use server::Server;
