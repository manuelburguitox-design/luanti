//! # lclient — cliente headless del motor Luanti en Rust
//!
//! Crate del **cliente headless** de la migración (fases 4-5, ver
//! `NOTES.md`): habla el protocolo TCP de [`lnet`] contra un `lserver`,
//! reconstruye el mundo en un [`lmap::Map`] local, permite editar nodos y —
//! desde la fase 5 (ola 2)— chatear. El renderizador GPU se difiere a la
//! fase 6: este entorno no tiene display y código wgpu sin testear serían
//! stubs, prohibidos por `AGENTS.md` §3.
//!
//! ## Handshake (fases 2-3 completas)
//!
//! [`Client::connect`] implementa el flujo exacto que `lserver` espera
//! (verificado leyendo `lserver` como referencia; `lclient` NO depende de
//! `lserver`, `AGENTS.md` §1):
//!
//! ```text
//! cliente                                      servidor (lserver)
//! -------                                      ------------------
//! TCP connect  ----------------------------->
//! TOSERVER_INIT (ser_ver 1, comp 0,           -->
//!   proto 1..=7, player_name)
//!                                              compuerta de versión
//! <-------------------------------------------  TOCLIENT_HELLO (validado)
//! <-------------------------------------------  TOCLIENT_AUTH_ACCEPT
//! TOSERVER_INIT2 (ACK, lang: None)  --------->
//!                                              (a partir de aquí el
//!                                               servidor streamea datos)
//! TOSERVER_LOGIN (opcional: solo con         -->
//!   username+password en la config)
//! <-------------------------------------------  TOCLIENT_LOGIN_OK
//!                                              (o ACCESS_DENIED: login
//!                                               rechazado)
//! ```
//!
//! Un `TOCLIENT_ACCESS_DENIED` en cualquier etapa se reporta limpiamente
//! como [`Error::AccessDenied`] (código + razón del servidor). El framing
//! sobre TCP (prefijo `u16` BE de longitud + frame `lnet`) vive en
//! [`framing`]: una reimplementación local de ~40 líneas del módulo homónimo
//! de `lserver` (no se depende de `lserver`; moverlo a `lnet` es fase 5).
//!
//! ## Recepción y mundo
//!
//! [`Client::read_message`] lee un frame con timeout configurable (el
//! cliente nunca bloquea para siempre) y devuelve un [`ServerMessage`]:
//! `BlockData`/`AddNode`/`RemoveNode`/`Hello`/`Accept`/`Denied` o
//! `Unknown(id)`. [`Client::apply_message`] procesa el mundo:
//!
//! * `BlockData` → [`lmap::MapBlock::deserialize_bulk`] con anchos `(2, 1)`
//!   (el formato de cable de `TOCLIENT_BLOCKDATA`, 16 KiB/bloque) y el
//!   bloque se guarda en [`Client::world`] (creándose si no existe).
//! * `AddNode` → el nodo se aplica en su posición absoluta; el bloque se
//!   deriva con división por piso entre 16 (equivalente al `>> 4` upstream)
//!   y las coords locales son `pos - bloque * 16` (el bloque se crea si
//!   falta).
//! * `RemoveNode` → el subset fase 4 lo aplica escribiendo
//!   [`lmap::MapNode::IGNORE`] (contenido `0`, el "ignore" de `lcore`) si el
//!   bloque existe; si no, no-op. Decisión completa y comparaciones con
//!   upstream en [`Client::apply_message`].
//!
//! ## Edición de nodos
//!
//! [`Client::send_edit`] envía [`lnet::ToServerEditNode`] con el comando de
//! extensión propio [`lnet::TOSERVER_EDIT_NODE`] (`0x8001`): el protocolo
//! upstream no define un comando simple de colocación/cavado (ver la
//! verificación en `lnet::commands`). El servidor valida y difunde el
//! cambio de vuelta con `TOCLIENT_ADDNODE`/`TOCLIENT_REMOVENODE`, que este
//! cliente aplica por [`Client::apply_message`]; una denegación del servidor
//! es silenciosa por protocolo (decisión documentada en `lnet`).
//!
//! ## Chat (fase 5)
//!
//! [`Client::send_chat`] envía [`lnet::ToServerChatMessage`] con el comando
//! de extensión propio [`lnet::TOSERVER_CHAT_MESSAGE`] (`0x8002`); el
//! remitente es siempre el `player_name` de la configuración. Los mensajes
//! del servidor llegan como [`ServerMessage::Chat`]
//! (`TOCLIENT_CHAT_MESSAGE`, `0x8003`). La validación autoritativa —gate
//! `chat.enabled` (apagado por defecto), límite de
//! [`CHAT_MAX_CONTENT_BYTES`] bytes e identidad del emisor— la aplica el
//! SERVIDOR; el cliente solo pre-chequea la longitud.
//!
//! ## Login opcional y hora del día (fase 6, ola 2)
//!
//! Si [`ClientConfig::username`] y [`ClientConfig::password`] están ambos
//! fijados, [`Client::connect`] envía [`lnet::TOSERVER_LOGIN`] (`0x8004`)
//! tras `TOSERVER_INIT2` y espera `TOCLIENT_LOGIN_OK` (`0x8005`) o el
//! rechazo `TOCLIENT_ACCESS_DENIED` (`0x0A`, código
//! `SERVER_ACCESSDENIED_WRONG_PASSWORD`) con
//! [`DEFAULT_LOGIN_TIMEOUT`] (10 s; inyectable con
//! [`ClientConfig::with_login_timeout`]): éxito →
//! [`Client::authenticated_username`]; rechazo → [`Error::LoginDenied`];
//! timeout → [`Error::LoginTimeout`]. SIN credenciales el flujo es idéntico
//! a las fases 4-5 (cero regresiones). **Advertencia de seguridad
//! (honestidad documentada)**: la password viaja EN CLARO por TCP hasta la
//! fase 7 (SRP-6a/TLS upstream); subset Rust↔Rust de la ola 2 (ver
//! [`lnet::ToServerLogin`]).
//!
//! El servidor puede difundir [`lnet::TOCLIENT_TIME_OF_DAY`] (`0x8006`,
//! gateado por `daynight.enabled`): la hora del mundo normalizada
//! `0.0..=1.0` (`0.5` = mediodía). El cliente la registra al recibirla
//! ([`Client::daynight_time`]); no afecta al [`Map`] local.
//!
//! ## Inventario y crafteo (ola 3 + gameplay)
//!
//! El snapshot del inventario del jugador llega como
//! [`ServerMessage::Inventory`] (`lnet::TOCLIENT_INVENTORY`, `0x8007`): el
//! cliente lo registra al recibirlo ([`Client::inventory`] —solo slots
//! ocupados, identificados por `(list, slot)`; los no listados están
//! vacíos—). Para operar: [`Client::send_inventory_move`] (`0x8008`),
//! [`Client::send_craft_request`] (`0x8009`) y
//! [`Client::send_inventory_request`] (`0x800A`). El jugador objetivo es
//! SIEMPRE la identidad autenticada de la conexión (los mensajes no llevan
//! jugador —nunca se opera el inventario de otro—); la validación
//! autoritativa (listas, rangos, límites de stack) la aplica el servidor.
//!
//! ## Errores
//!
//! Ninguna operación paniquea (`AGENTS.md` §3): frames malformados, payloads
//! inválidos, timeouts, E/S y rechazos del servidor se loguean con `tracing`
//! y se devuelven como [`Error`]. Todo error de lectura deja la conexión
//! cerrada (un frame a medias desincronizaría el stream).
//!
//! ## Ejemplo
//!
//! ```no_run
//! # async fn example() -> lclient::Result<()> {
//! use lclient::{Client, ClientConfig, ServerMessage};
//!
//! let config = ClientConfig::default()
//!     .with_player_name("alice")
//!     .with_read_timeout(std::time::Duration::from_secs(10));
//! let mut client = Client::connect(config).await?;
//!
//! while client.is_connected() {
//!     let msg = match client.read_message().await {
//!         Ok(msg) => msg,
//!         Err(err) => break, // ya logueado; la conexión quedó cerrada
//!     };
//!     client.apply_message(&msg)?;
//!     if matches!(msg, ServerMessage::BlockData(_)) {
//!         println!("bloques en el mundo local: {}", client.world().block_count());
//!     }
//!     if matches!(msg, ServerMessage::Denied(_)) {
//!         break;
//!     }
//! }
//! # Ok(())
//! # }
//! ```

/// Cliente headless ([`Client`] y su handshake/aplicación de mundo).
pub mod client;
/// Configuración del cliente ([`ClientConfig`] y constantes de protocolo).
pub mod config;
/// Errores del cliente ([`Error`]).
pub mod error;
/// Delimitación de frames de `lnet` sobre TCP ([`framing`]); reimplementación
/// local documentada (la unificación en `lnet` es fase 5).
pub mod framing;
/// Mensajes del servidor decodificados ([`ServerMessage`]).
pub mod message;

pub use client::{Client, CHAT_MAX_CONTENT_BYTES};
pub use config::{
    ClientConfig, DEFAULT_LOGIN_TIMEOUT, DEFAULT_PLAYER_NAME, DEFAULT_PORT, DEFAULT_READ_TIMEOUT,
    PROTOCOL_VERSION_MAX, PROTOCOL_VERSION_MIN, SERIALIZATION_VERSION,
};
pub use error::{Error, Result};
pub use message::ServerMessage;

/// Re-export de [`lcore::V3S`]: las firmas públicas de [`Client::send_edit`]
/// y de las utilidades de posición lo usan, y conviene que quien solo
/// dependa de `lclient` pueda nombrar el tipo sin añadir `lcore` (mismo
/// motivo del re-export de `SunlightMask` en `lserver`).
pub use lcore::V3S;
/// Re-export de [`lmap::Map`]: [`Client::world`] lo devuelve por referencia
/// y conviene poder nombrar el tipo sin añadir `lmap` (mismo motivo que
/// [`V3S`]).
pub use lmap::Map;
