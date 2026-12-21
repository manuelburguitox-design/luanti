//! Cliente headless del motor: [`Client`], handshake completo y aplicación
//! del mundo recibido del servidor.
//!
//! # Alcance de la fase 4
//!
//! Este crate es el **cliente headless** de la migración: habla el protocolo
//! TCP de `lnet` (frames con prefijo de longitud de [`crate::framing`]),
//! completa el handshake de las fases 2-3 (`TOSERVER_INIT` → `TOCLIENT_HELLO`
//! → `TOCLIENT_AUTH_ACCEPT` → `TOSERVER_INIT2`), recibe
//! `TOCLIENT_BLOCKDATA`/`TOCLIENT_ADDNODE`/`TOCLIENT_REMOVENODE` y los aplica
//! a un [`lmap::Map`] local, y envía ediciones de nodo con
//! [`TOSERVER_EDIT_NODE`](lnet::TOSERVER_EDIT_NODE). El renderizador GPU se
//! difiere a la fase 6 (`NOTES.md`: este entorno no tiene display y código
//! wgpu sin testear serían stubs, prohibidos por `AGENTS.md` §3). La fase 5
//! (ola 2) añade el chat bidireccional: [`Client::send_chat`] y
//! [`ServerMessage::Chat`].
//!
//! # Handshake (lo que espera `lserver`)
//!
//! [`Client::connect`] replica el flujo que `lserver::serve_client` espera
//! (verificado leyendo `lserver` como referencia; `lclient` NO depende de
//! `lserver`, `AGENTS.md` §1):
//!
//! 1. TCP connect a [`ClientConfig::server_addr`].
//! 2. [`TOSERVER_INIT`](lnet::TOSERVER_INIT) con
//!    [`ToServerInit`](lnet::ToServerInit): `serialization_ver =
//!    [`SERIALIZATION_VERSION`]`, compresión `0` (ninguna), rango de
//!    protocolo `1..=7` y `player_name`.
//! 3. [`TOCLIENT_HELLO`](lnet::TOCLIENT_HELLO) — validado contra lo que el
//!    cliente soporta (`validate_hello`: versión de serialización, rango de
//!    protocolo, compresión y métodos de auth del subset). Un
//!    [`TOCLIENT_ACCESS_DENIED`](lnet::TOCLIENT_ACCESS_DENIED) en cualquier
//!    etapa se reporta como [`Error::AccessDenied`] sin pánico.
//! 4. [`TOCLIENT_AUTH_ACCEPT`](lnet::TOCLIENT_AUTH_ACCEPT) — guardado
//!    (semilla del mapa, intervalo recomendado) y accesible vía
//!    [`Client::auth_accept`].
//! 5. [`TOSERVER_INIT2`](lnet::TOSERVER_INIT2) — ACK del servidor ("After
//!    this, the server can send data", comentario del enum
//!    `ToServerCommand` en `src/network/networkprotocol.h` upstream). Se
//!    manda con `lang: None`: el formato de 5.7.0 sin campos, que
//!    `lserver::decode_init2` acepta explícitamente.
//!
//! # Login opcional (fase 6, ola 2)
//!
//! Si [`ClientConfig::username`] y [`ClientConfig::password`] están ambos
//! fijados, tras `TOSERVER_INIT2` el cliente envía
//! [`TOSERVER_LOGIN`](lnet::TOSERVER_LOGIN) (`0x8004`, subset propio
//! Rust↔Rust gateado por `auth.enabled` —el gate lo aplica `lserver`—) con
//! las credenciales y espera la respuesta con
//! [`ClientConfig::login_timeout`](crate::ClientConfig::login_timeout):
//!
//! * [`TOCLIENT_LOGIN_OK`](lnet::TOCLIENT_LOGIN_OK) (`0x8005`) → el username
//!   autenticado queda en [`Client::authenticated_username`].
//! * [`TOCLIENT_ACCESS_DENIED`](lnet::TOCLIENT_ACCESS_DENIED) (`0x0A`) →
//!   [`Error::LoginDenied`](crate::Error::LoginDenied) con código + razón
//!   (el cliente queda descartado).
//! * Timeout u otro mensaje → [`Error::LoginTimeout`](crate::Error::LoginTimeout)
//!   o [`Error::Protocol`](crate::Error::Protocol) (cliente descartado).
//!
//! Sin credenciales el flujo es IDÉNTICO al de las fases 4-5 (servidores con
//! `auth.enabled = false`): cero regresiones. **Advertencia de seguridad
//! (documentada con honestidad)**: la password viaja EN CLARO por TCP hasta
//! la fase 7 (SRP-6a/TLS upstream); es el subset Rust↔Rust de la ola 2 (ver
//! [`lnet::ToServerLogin`]).
//!
//! # Hora del día (fase 6, ola 2)
//!
//! El servidor puede difundir [`TOCLIENT_TIME_OF_DAY`](lnet::TOCLIENT_TIME_OF_DAY)
//! (`0x8006`, gateado por `daynight.enabled`): la hora del mundo normalizada
//! `0.0..=1.0` (`0.5` = mediodía). El cliente la registra al recibirla
//! ([`Client::daynight_time`]); no afecta al [`Map`](lmap::Map) local (no hay
//! estado de mundo que aplicar —ver [`Client::apply_message`]).
//!
//! # Bucle de recepción
//!
//! [`Client::read_message`] (y [`Client::read_message_with`] para un timeout
//! explícito) lee un frame con timeout configurable —el cliente **nunca**
//! bloquea para siempre— y lo decodifica en un [`ServerMessage`]. El patrón
//! recomendado:
//!
//! ```no_run
//! # async fn example() -> lclient::Result<()> {
//! let mut client = lclient::Client::connect(lclient::ClientConfig::default()).await?;
//! while client.is_connected() {
//!     let msg = match client.read_message().await {
//!         Ok(msg) => msg,
//!         // El error ya se logueó y la conexión quedó cerrada: salir.
//!         Err(err) => {
//!             tracing::warn!(%err, "recepción terminada");
//!             break;
//!         }
//!     };
//!     client.apply_message(&msg)?;
//!     if matches!(msg, lclient::ServerMessage::Denied(_)) {
//!         break; // el servidor expulsó al cliente
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! [`Client::apply_message`] procesa el mundo: `BlockData` descodifica el
//! bulk con [`lmap::MapBlock::deserialize_bulk`] (anchos `2, 1`, el formato
//! de cable de `TOCLIENT_BLOCKDATA`) y guarda el bloque en el `Map` local;
//! `AddNode` aplica el nodo en su posición absoluta (deriva bloque y coords
//! locales, crea el bloque si falta); `RemoveNode` lo marca como
//! [`lmap::MapNode::IGNORE`] (decisión del subset, documentada en el método).
//!
//! # Edición de nodos
//!
//! [`Client::send_edit`] envía [`ToServerEditNode`](lnet::ToServerEditNode)
//! con el comando de extensión [`TOSERVER_EDIT_NODE`](lnet::TOSERVER_EDIT_NODE)
//! (`0x8001`, subset propio Rust↔Rust de la fase 4: el protocolo upstream no
//! define un comando simple de colocación/cavado; verificación completa en
//! `lnet::commands`). El servidor valida la edición y la difunde de vuelta
//! con `TOCLIENT_ADDNODE`/`TOCLIENT_REMOVENODE`, que este cliente aplica por
//! [`Client::apply_message`]; si el servidor la deniega, no responde nada
//! (decisión documentada en `lnet::TOSERVER_EDIT_NODE`).
//!
//! # Chat (fase 5)
//!
//! [`Client::send_chat`] envía [`ToServerChatMessage`](lnet::ToServerChatMessage)
//! con el comando de extensión [`TOSERVER_CHAT_MESSAGE`](lnet::TOSERVER_CHAT_MESSAGE)
//! (`0x8002`); el remitente es siempre el `player_name` de la configuración
//! (el cliente nunca lo forja). Los mensajes del servidor llegan como
//! [`ServerMessage::Chat`] (`TOCLIENT_CHAT_MESSAGE`, `0x8003`). La
//! validación autoritativa —gate `chat.enabled`, límite de 512 bytes e
//! identidad del emisor— la aplica el SERVIDOR; el cliente solo pre-chequea
//! la longitud ([`CHAT_MAX_CONTENT_BYTES`]).
//!
//! # Inventario y crafteo (ola 3 + gameplay)
//!
//! El servidor envía el snapshot del inventario del jugador como
//! [`ServerMessage::Inventory`] (`TOCLIENT_INVENTORY`, `0x8007`): el
//! cliente lo registra al recibirlo ([`Client::inventory`] —solo slots
//! ocupados, con `(list, slot, item, count)`; los no listados están
//! vacíos—). Para operar se envía [`Client::send_inventory_move`]
//! (`TOSERVER_INVENTORY_MOVE`, `0x8008`), [`Client::send_craft_request`]
//! (`TOSERVER_CRAFT_REQUEST`, `0x8009`) o [`Client::send_inventory_request`]
//! (`TOSERVER_INVENTORY_REQUEST`, `0x800A`). El jugador objetivo es SIEMPRE
//! la identidad autenticada de la conexión (los mensajes no llevan
//! jugador); la validación autoritativa —listas, rangos, límites de stack—
//! la aplica el servidor (el cliente solo pre-chequea `count >= 1`).
//!
//! # Errores
//!
//! Ninguna operación paniquea (`AGENTS.md` §3): los frames malformados, los
//! payloads inválidos, los timeouts y los errores de E/S se loguean con
//! `tracing` y se devuelven como [`Error`]. Todo error de lectura deja la
//! conexión cerrada (un frame a medias desincroniza el stream TCP); el
//! llamador solo debe loguear y descartar el cliente.

use std::sync::{RwLock, RwLockWriteGuard};
use std::time::Duration;

use lcore::{NodeId, MAP_BLOCK_SIZE, V3S};
use lmap::{ContentDefinition, ContentDefinitions, DrawType, Map, MapBlock, MapNode};
use lnet::{
    command_name, decode_frame, encode_frame, ToClientAccessDenied, ToClientAddNode,
    ToClientAuthAccept, ToClientBlockData, ToClientContentsSync, ToClientHello, ToClientInventory,
    ToClientRemoveNode, ToServerChatMessage, ToServerCraftRequest, ToServerEditNode, ToServerInit,
    ToServerInit2, ToServerInventoryMove, ToServerInventoryRequest, ToServerLogin,
    AUTH_MECHANISM_NONE, TOSERVER_CHAT_MESSAGE, TOSERVER_CRAFT_REQUEST, TOSERVER_EDIT_NODE,
    TOSERVER_INIT, TOSERVER_INIT2, TOSERVER_INVENTORY_MOVE, TOSERVER_INVENTORY_REQUEST,
    TOSERVER_LOGIN,
};
use tokio::net::TcpStream;
use tracing::{debug, info, warn};

use crate::config::{
    ClientConfig, PROTOCOL_VERSION_MAX, PROTOCOL_VERSION_MIN, SERIALIZATION_VERSION,
};
use crate::error::{Error, Result};
use crate::framing;
use crate::message::ServerMessage;

/// Convierte una entrada de cable [`lnet::ContentEntry`] (del snapshot
/// `TOCLIENT_CONTENTS_SYNC`, ola A1) en la definición de `lmap`.
///
/// `drawtype` desconocido se degrada a [`DrawType::Solid`] (mismo criterio
/// seguro que `lserver::mods`); `light_source` se clamp a 14 (`LIGHT_MAX`).
fn definition_from_entry(entry: &lnet::ContentEntry) -> ContentDefinition {
    ContentDefinition {
        name: entry.name.clone(),
        description: entry.description.clone(),
        solid: entry.solid,
        walkable: entry.walkable,
        pointable: entry.pointable,
        diggable: entry.diggable,
        drawtype: DrawType::from_name(&entry.drawtype).unwrap_or(DrawType::Solid),
        light_source: entry.light_source.min(14),
        color: entry.color,
        hardness: entry.hardness,
        drops: entry.drops.map(NodeId),
    }
}

/// Aplica un snapshot de contenidos al registro local (ola A1): cada entrada
/// se registra bajo `entry.id`; las que chocan por id o por nombre se saltan
/// (el registro del cliente coincide con el del servidor al arrancar).
/// Devuelve cuántas se añadieron.
fn apply_contents_sync(contents: &mut ContentDefinitions, sync: &ToClientContentsSync) -> usize {
    let mut added = 0usize;
    for entry in &sync.entries {
        let id = NodeId(entry.id);
        if contents.contains(id) || contents.find_by_name(&entry.name).is_some() {
            continue;
        }
        match contents.register(id, definition_from_entry(entry)) {
            Ok(()) => added += 1,
            Err(err) => {
                warn!(id = entry.id, name = %entry.name, %err, "contenido del sync ignorado");
            }
        }
    }
    added
}

/// Bloquea un bloque del mapa para escritura, recuperándose de un veneno.
///
/// Mismo patrón que `lserver`: un lock solo puede quedar envenenado si una
/// tarea paniqueó teniéndolo (no debería ocurrir —ningún camino de datos
/// paniquea—); en ese caso se recupera el estado con
/// [`PoisonError::into_inner`] y se loguea, en vez de propagar el fallo.
///
/// [`PoisonError::into_inner`]: std::sync::PoisonError::into_inner
fn write_block(block: &RwLock<MapBlock>) -> RwLockWriteGuard<'_, MapBlock> {
    match block.write() {
        Ok(guard) => guard,
        Err(poisoned) => {
            warn!("lock de bloque envenenado (escritura); se recupera el estado");
            poisoned.into_inner()
        }
    }
}

/// Convierte un `TOCLIENT_ACCESS_DENIED` en el error de handshake del cliente.
///
/// Loguea el rechazo (código + razón del servidor) y lo propaga como
/// [`Error::AccessDenied`]: el cliente reporta el rechazo limpiamente, sin
/// pánico ni reintento.
fn access_denied_error(denied: ToClientAccessDenied) -> Error {
    warn!(
        code = denied.code,
        reason = %denied.reason,
        "el servidor negó el acceso (TOCLIENT_ACCESS_DENIED)"
    );
    Error::AccessDenied {
        code: denied.code,
        reason: denied.reason,
    }
}

/// Convierte un `TOCLIENT_ACCESS_DENIED` recibido durante la etapa de login
/// en el error tipado de login del cliente.
///
/// Mismo patrón que [`access_denied_error`] (loguea código + razón y los
/// propaga), pero con [`Error::LoginDenied`]: la denegación ocurrió tras
/// `TOSERVER_LOGIN` (credenciales rechazadas; p. ej. código
/// `SERVER_ACCESSDENIED_WRONG_PASSWORD`), no en una etapa previa del
/// handshake.
fn login_denied_error(denied: ToClientAccessDenied) -> Error {
    warn!(
        code = denied.code,
        reason = %denied.reason,
        "el servidor rechazó el login (TOCLIENT_ACCESS_DENIED tras TOSERVER_LOGIN)"
    );
    Error::LoginDenied {
        code: denied.code,
        reason: denied.reason,
    }
}

/// Valida el `TOCLIENT_HELLO` contra lo que el subset fase 4 soporta.
///
/// Reglas (espejo de la compuerta de versión de `lserver`, del lado del
/// cliente):
///
/// 1. `hello.serialization_ver > [`SERIALIZATION_VERSION`]` → rechazo: el
///    servidor despliega un formato de serialización que el cliente no sabe
///    decodificar.
/// 2. `hello.proto_version` fuera de
///    `[`PROTOCOL_VERSION_MIN`, `PROTOCOL_VERSION_MAX`]` → rechazo: la
///    versión desplegada no está en el rango que el cliente anunció.
/// 3. `hello.compression_mode != 0` → rechazo: el subset no implementa
///    compresión (`NETPROTO_COMPRESSION_NONE = 0` es lo único soportado;
///    diferida según `NOTES.md`).
/// 4. `hello.auth_methods != [`AUTH_MECHANISM_NONE`]` → rechazo: el subset
///    solo soporta "sin autenticación" (SRP/legacy password se difirieron en
///    la fase 3; ver `NOTES.md`).
fn validate_hello(hello: &ToClientHello) -> Result<()> {
    if hello.serialization_ver > SERIALIZATION_VERSION {
        return Err(Error::Protocol(format!(
            "server deploys serialization version {} but this client only supports up to {SERIALIZATION_VERSION}",
            hello.serialization_ver
        )));
    }
    if !(PROTOCOL_VERSION_MIN..=PROTOCOL_VERSION_MAX).contains(&hello.proto_version) {
        return Err(Error::Protocol(format!(
            "server protocol version {} outside the supported range {}..={}",
            hello.proto_version, PROTOCOL_VERSION_MIN, PROTOCOL_VERSION_MAX
        )));
    }
    if hello.compression_mode != 0 {
        return Err(Error::Protocol(format!(
            "network compression mode {} not supported (phase-4 subset only supports NETPROTO_COMPRESSION_NONE)",
            hello.compression_mode
        )));
    }
    if hello.auth_methods != AUTH_MECHANISM_NONE {
        return Err(Error::Protocol(format!(
            "auth methods {:#x} not supported (phase-3/4 subset only supports AUTH_MECHANISM_NONE)",
            hello.auth_methods
        )));
    }
    Ok(())
}

/// Divide una posición absoluta de nodo en (bloque, coords locales).
///
/// El bloque es la división por piso de cada eje entre [`MAP_BLOCK_SIZE`]
/// (16); las coords locales son `pos - bloque * 16`, siempre en `0..=15`.
/// Equivale al `>> 4` de Luanti (desplazamiento aritmético a la derecha de
/// los `v3s16` de C++: para negativos es división por piso, p. ej. `-1 >> 4
/// = -1`); [`i16::div_euclid`] con divisor positivo es exactamente división
/// por piso (el residuo euclidiano siempre es `0..=15`), de forma explícita.
///
/// Ninguna aritmética desborda: `div_euclid` de un `i16` entre 16 está en
/// `-2048..=2047`, cuyo producto por 16 cabe en `i16`, y la diferencia con
/// `pos` queda en `0..=15`.
fn split_node_position(pos: V3S) -> (V3S, V3S) {
    let block = V3S::new(
        pos.x.div_euclid(MAP_BLOCK_SIZE),
        pos.y.div_euclid(MAP_BLOCK_SIZE),
        pos.z.div_euclid(MAP_BLOCK_SIZE),
    );
    let local = V3S::new(
        pos.x - block.x * MAP_BLOCK_SIZE,
        pos.y - block.y * MAP_BLOCK_SIZE,
        pos.z - block.z * MAP_BLOCK_SIZE,
    );
    (block, local)
}

/// Lee y decodifica UN frame del stream con timeout.
///
/// Timeout → [`Error::Timeout`]; E/S o frame truncado → el error se loguea y
/// se propaga; comando conocido con payload inválido → [`Error::Protocol`]
/// logueado. Quien llama decide qué hacer con el stream (en
/// [`Client::read_message_with`] todo error lo cierra).
async fn read_one_frame(stream: &mut TcpStream, timeout: Duration) -> Result<ServerMessage> {
    let frame = match tokio::time::timeout(timeout, framing::read_frame(stream)).await {
        Ok(Ok(frame)) => frame,
        Ok(Err(err)) => {
            warn!(%err, "error de E/S leyendo un frame del servidor");
            return Err(err.into());
        }
        Err(_elapsed) => {
            warn!(
                timeout_ms = timeout.as_millis(),
                "timeout esperando un frame del servidor; la conexión se cierra"
            );
            return Err(Error::Timeout(timeout));
        }
    };
    let (cmd, payload) = match decode_frame(&frame) {
        Ok(parts) => parts,
        Err(err) => {
            warn!(%err, "frame malformado desde el servidor");
            return Err(err.into());
        }
    };
    match ServerMessage::decode(cmd, &payload) {
        Ok(msg) => Ok(msg),
        Err(err) => {
            warn!(
                cmd,
                name = command_name(cmd),
                %err,
                "payload inválido para un comando conocido"
            );
            Err(err)
        }
    }
}

/// Límite de longitud (en bytes UTF-8) que `lserver` aplicará a los mensajes
/// de chat (fase 5, ola 2; política documentada en
/// [`lnet::ToServerChatMessage`]).
///
/// [`Client::send_chat`] pre-checa este límite y devuelve [`Error::Protocol`]
/// si `content` lo excede, sin tocar la red (el servidor lo rechazaría
/// igual). La validación autoritativa —gate `chat.enabled` (`lsettings`,
/// apagado por defecto), límite de 512 bytes e identidad del emisor— la
/// aplica `lserver`, con denegación silenciosa al cliente y log en el
/// servidor (política documentada en [`lnet::TOSERVER_CHAT_MESSAGE`]); el
/// cliente no la duplica.
pub const CHAT_MAX_CONTENT_BYTES: usize = 512;

/// Cliente headless del motor Luanti (fase 4).
///
/// Posee la conexión TCP al servidor, el [`Map`] local del mundo recibido y
/// los datos del handshake (`hello`, `auth_accept`). Se construye con
/// [`Client::connect`], que completa el handshake completo; después, el
/// bucle típico es [`Client::read_message`] + [`Client::apply_message`]
/// (ver el ejemplo del módulo [`crate`]) y, para editar o chatear,
/// [`Client::send_edit`] / [`Client::send_chat`].
///
/// El renderizador GPU NO vive aquí (diferido a la fase 6; ver el doc del
/// módulo). Ninguna operación paniquea: los fallos se loguean y se devuelven
/// como [`Error`].
#[derive(Debug)]
pub struct Client {
    /// Configuración usada para conectar (dirección, jugador, timeouts).
    config: ClientConfig,
    /// Conexión TCP viva; `None` = desconectado (antes de `connect`, después
    /// de `close` o de cualquier error de lectura/escritura).
    stream: Option<TcpStream>,
    /// Mundo local: bloques recibidos por `TOCLIENT_BLOCKDATA`/`ADDNODE` y
    /// sus ediciones.
    map: Map,
    /// `TOCLIENT_HELLO` del handshake (validado por [`validate_hello`]).
    hello: Option<ToClientHello>,
    /// `TOCLIENT_AUTH_ACCEPT` del handshake (semilla del mundo, intervalo
    /// recomendado de envío).
    auth_accept: Option<ToClientAuthAccept>,
    /// Username AUTENTICADO por el servidor (`TOCLIENT_LOGIN_OK`, fase 6 /
    /// ola 2). `None` si el cliente se conectó sin credenciales (flujo de las
    /// fases 4-5) o si el login aún no ha ocurrido. Lo registra
    /// [`Client::read_message_with`] al decodificar `TOCLIENT_LOGIN_OK`.
    authenticated_username: Option<String>,
    /// Última hora del mundo recibida (`TOCLIENT_TIME_OF_DAY`, fase 6 / ola
    /// 2; normalizada `0.0..=1.0`, `0.5` = mediodía). `None` hasta recibir el
    /// primer mensaje. La registra [`Client::read_message_with`] al
    /// decodificar el frame.
    daynight_time: Option<f32>,
    /// Último snapshot de inventario recibido (`TOCLIENT_INVENTORY`, ola 3 +
    /// gameplay): solo los slots OCUPADOS del inventario del jugador dueño
    /// de ESTA conexión (los no listados están vacíos). `None` hasta
    /// recibir el primer snapshot. Lo registra
    /// [`Client::read_message_with`] al decodificar el frame (método
    /// privado `record_session_state`), como el username autenticado y la
    /// hora del día.
    inventory: Option<ToClientInventory>,
    /// Registro de contenidos sincronizado del servidor
    /// (`TOCLIENT_CONTENTS_SYNC`, ola A1). Vacío hasta el primer sync; lo
    /// puebla `record_session_state` al decodificar el frame.
    contents: ContentDefinitions,
}

impl Client {
    /// Conecta al servidor y completa el handshake de las fases 1-3 (+ login
    /// opcional de la ola 2).
    ///
    /// Flujo (idéntico a lo que `lserver` espera; ver el ejemplo del módulo
    /// y la tabla del doc de [`crate`]):
    ///
    /// 1. TCP connect a [`ClientConfig::server_addr`].
    /// 2. Envia `TOSERVER_INIT` ([`ToServerInit`] con
    ///    [`SERIALIZATION_VERSION`], compresión `0`, proto
    ///    `PROTOCOL_VERSION_MIN..=PROTOCOL_VERSION_MAX` y `player_name`).
    /// 3. Espera `TOCLIENT_HELLO` (con [`ClientConfig::read_timeout`]) y lo
    ///    valida (`validate_hello`); `TOCLIENT_ACCESS_DENIED` →
    ///    [`Error::AccessDenied`].
    /// 4. Espera `TOCLIENT_AUTH_ACCEPT` y lo guarda
    ///    ([`Client::auth_accept`]); `TOCLIENT_ACCESS_DENIED` →
    ///    [`Error::AccessDenied`].
    /// 5. Envia `TOSERVER_INIT2` (ACK; `lang: None` = formato 5.7.0, válido
    ///    para `lserver::decode_init2`).
    /// 6. **Login opcional (fase 6, ola 2)**: si [`ClientConfig::username`] y
    ///    [`ClientConfig::password`] están ambos fijados, envía
    ///    [`TOSERVER_LOGIN`](lnet::TOSERVER_LOGIN) con las credenciales y
    ///    espera la respuesta con [`ClientConfig::login_timeout`]:
    ///    `TOCLIENT_LOGIN_OK` → el username autenticado queda en
    ///    [`Client::authenticated_username`] (lo registra
    ///    [`Client::read_message_with`] al decodificar el mensaje) y
    ///    `connect` devuelve el cliente; `TOCLIENT_ACCESS_DENIED` →
    ///    [`Error::LoginDenied`]; timeout → [`Error::LoginTimeout`]; cualquier
    ///    otro mensaje → [`Error::Protocol`]. SIN credenciales esta etapa se
    ///    omite por completo y el flujo es idéntico a las fases 4-5 (cero
    ///    regresiones). La password viaja EN CLARO por TCP hasta la fase 7
    ///    (SRP-6a/TLS; advertencia honesta en
    ///    [`ClientConfig::password`](crate::ClientConfig::password)).
    ///
    /// # Errors
    ///
    /// - [`Error::Io`]: fallo de connect/escritura, o EOF del servidor antes
    ///   de completar el handshake.
    /// - [`Error::Timeout`]: el servidor no respondió una etapa del handshake
    ///   dentro de [`ClientConfig::read_timeout`].
    /// - [`Error::AccessDenied`]: el servidor envió `TOCLIENT_ACCESS_DENIED`
    ///   en una etapa previa del handshake (código + razón del servidor).
    /// - [`Error::LoginDenied`]: el servidor rechazó el login con
    ///   `TOCLIENT_ACCESS_DENIED` (fase 6, ola 2; p. ej. código
    ///   `SERVER_ACCESSDENIED_WRONG_PASSWORD`).
    /// - [`Error::LoginTimeout`]: el servidor no respondió al login dentro de
    ///   [`ClientConfig::login_timeout`].
    /// - [`Error::Protocol`]: payload inválido, comando inesperado en una
    ///   etapa del handshake (incluido el login: se esperaba
    ///   `TOCLIENT_LOGIN_OK`/`TOCLIENT_ACCESS_DENIED`) o un `HELLO` que no
    ///   pasa `validate_hello`.
    ///
    /// En todo caso de error el cliente queda descartado (la conexión se
    /// cierra limpiamente —en las etapas que ya leyeron un frame, el cliente
    /// simplemente se descarta y el stream TCP se suelta—); nunca hay pánico.
    pub async fn connect(config: ClientConfig) -> Result<Client> {
        let stream = TcpStream::connect(config.server_addr).await?;
        info!(
            addr = %config.server_addr,
            player = %config.player_name,
            "conectado al servidor; iniciando handshake"
        );
        let mut client = Client {
            config,
            stream: Some(stream),
            map: Map::new(),
            hello: None,
            auth_accept: None,
            authenticated_username: None,
            daynight_time: None,
            inventory: None,
            contents: ContentDefinitions::new(),
        };

        // Etapa 1: TOSERVER_INIT (compresión 0 = NETPROTO_COMPRESSION_NONE;
        // el subset no implementa compresión de red).
        let init = ToServerInit {
            serialization_ver: SERIALIZATION_VERSION,
            compression_modes: 0,
            min_proto_version: PROTOCOL_VERSION_MIN,
            max_proto_version: PROTOCOL_VERSION_MAX,
            player_name: client.config.player_name.clone(),
            api_version: lcore::API_VERSION,
        };
        let frame = encode_frame(TOSERVER_INIT, &init)?;
        client.send_frame(frame).await?;

        // Etapa 2: TOCLIENT_HELLO + validación del subset.
        let hello = match client.read_message_with(client.config.read_timeout).await? {
            ServerMessage::Hello(hello) => hello,
            ServerMessage::Denied(denied) => return Err(access_denied_error(denied)),
            other => {
                return Err(Error::Protocol(format!(
                    "expected TOCLIENT_HELLO during the handshake, got {other}"
                )));
            }
        };
        validate_hello(&hello)?;
        debug!(
            proto_version = hello.proto_version,
            "handshake: TOCLIENT_HELLO recibido y validado"
        );
        client.hello = Some(hello);

        // Etapa 3: TOCLIENT_AUTH_ACCEPT (subset: auth NONE, aceptación
        // inmediata del servidor; ver lnet::TOCLIENT_AUTH_ACCEPT).
        let accept = match client.read_message_with(client.config.read_timeout).await? {
            ServerMessage::Accept(accept) => accept,
            ServerMessage::Denied(denied) => return Err(access_denied_error(denied)),
            other => {
                return Err(Error::Protocol(format!(
                    "expected TOCLIENT_AUTH_ACCEPT during the handshake, got {other}"
                )));
            }
        };
        debug!(
            map_seed = accept.map_seed,
            "handshake: TOCLIENT_AUTH_ACCEPT recibido"
        );
        client.auth_accept = Some(accept);

        // Etapa 4: TOSERVER_INIT2 — ACK del AUTH_ACCEPT. Upstream: "Sent as
        // an ACK for TOCLIENT_AUTH_ACCEPT. After this, the server can send
        // data." (enum ToServerCommand, networkprotocol.h). lang: None =
        // formato 5.7.0 sin campos, que lserver::decode_init2 acepta.
        let frame = encode_frame(TOSERVER_INIT2, &ToServerInit2 { lang: None })?;
        client.send_frame(frame).await?;

        // Etapa 5 (fase 6, ola 2; OPCIONAL por configuración): login con
        // credenciales. Solo si el par username+password está completo; sin
        // credenciales el flujo es IDÉNTICO a las fases 4-5 (servidores con
        // auth.enabled = false —el gate lo aplica lserver, no el cliente).
        // ADVERTENCIA (documentada con honestidad): la password viaja EN
        // CLARO por TCP hasta la fase 7 (SRP-6a/TLS upstream); subset
        // Rust↔Rust de la ola 2 (lnet::ToServerLogin).
        if let (Some(username), Some(password)) = (
            client.config.username.as_deref(),
            client.config.password.as_deref(),
        ) {
            let login = ToServerLogin {
                username: username.to_owned(),
                password: password.to_owned(),
            };
            let frame = encode_frame(TOSERVER_LOGIN, &login)?;
            client.send_frame(frame).await?;
            debug!("TOSERVER_LOGIN enviado; esperando la respuesta del servidor");

            let login_timeout = client.config.login_timeout;
            match client.read_message_with(login_timeout).await {
                Ok(ServerMessage::LoginOk(ok)) => {
                    // El username autenticado lo registró read_message_with
                    // al decodificar el frame (estado de sesión); el servidor
                    // lo fija desde las credenciales verificadas, no lo eco.
                    debug!(
                        username = %ok.username,
                        "login aceptado por el servidor (TOCLIENT_LOGIN_OK)"
                    );
                }
                Ok(ServerMessage::Denied(denied)) => {
                    // Rechazo de credenciales: error tipado propio del login
                    // (no el AccessDenied del handshake). El cliente queda
                    // descartado al devolver Err (el stream se suelta).
                    return Err(login_denied_error(denied));
                }
                Ok(other) => {
                    return Err(Error::Protocol(format!(
                        "expected TOCLIENT_LOGIN_OK or TOCLIENT_ACCESS_DENIED after TOSERVER_LOGIN, got {other}"
                    )));
                }
                // Timeout específico de la etapa de login (mismo patrón de
                // timeouts del crate, pero tipado para que el llamador
                // distinga esta etapa). read_message_with ya cerró la
                // conexión; el cliente se descarta con el Err.
                Err(Error::Timeout(_)) => return Err(Error::LoginTimeout(login_timeout)),
                Err(err) => return Err(err),
            }
        }

        info!("handshake completo; el cliente está listo para recibir datos del mundo");
        Ok(client)
    }

    /// Configuración con la que se construyó el cliente.
    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    /// El `TOCLIENT_HELLO` recibido durante el handshake.
    ///
    /// `None` solo antes de [`Client::connect`] (un cliente conectado siempre
    /// lo tiene, porque el handshake lo exige y lo valida).
    pub fn hello(&self) -> Option<&ToClientHello> {
        self.hello.as_ref()
    }

    /// El `TOCLIENT_AUTH_ACCEPT` recibido durante el handshake.
    ///
    /// De ahí se obtienen, p. ej., la semilla del mundo (`map_seed`) y el
    /// intervalo de envío recomendado (`recommended_send_interval`).
    pub fn auth_accept(&self) -> Option<&ToClientAuthAccept> {
        self.auth_accept.as_ref()
    }

    /// El mundo local: bloques recibidos del servidor y sus ediciones.
    ///
    /// Acceso de solo lectura a la estructura ([`lmap::Map::get_block`],
    /// `block_count`, `sorted_positions`); los bloques individuales son
    /// `Arc<RwLock<MapBlock>>`, así que su contenido se lee bloqueando el
    /// bloque, no el mapa.
    pub fn world(&self) -> &Map {
        &self.map
    }

    /// Si hay una conexión TCP viva.
    ///
    /// `false` antes de [`Client::connect`], tras [`Client::close`] y tras
    /// cualquier error de lectura/escritura (que cierran la conexión).
    pub fn is_connected(&self) -> bool {
        self.stream.is_some()
    }

    /// Cierra la conexión TCP de forma idempotente.
    ///
    /// El mundo local ([`Client::world`]) y los datos del handshake se
    /// conservan; solo se suelta el stream. Tras `close`,
    /// [`Client::read_message`], [`Client::send_edit`] y
    /// [`Client::send_chat`] fallan con [`Error::Protocol`] ("no conectado").
    pub fn close(&mut self) {
        self.stream = None;
    }

    /// Lee el próximo mensaje del servidor con el timeout configurado
    /// ([`ClientConfig::read_timeout`]).
    ///
    /// Atajo de [`Client::read_message_with`]. El cliente nunca bloquea para
    /// siempre: si no llega un frame dentro del timeout, devuelve
    /// [`Error::Timeout`] y cierra la conexión.
    pub async fn read_message(&mut self) -> Result<ServerMessage> {
        let timeout = self.config.read_timeout;
        self.read_message_with(timeout).await
    }

    /// Lee el próximo mensaje del servidor con un timeout explícito.
    ///
    /// Lee un frame ([`crate::framing`]), lo separa con
    /// [`lnet::decode_frame`] y lo decodifica en un [`ServerMessage`]
    /// ([`ServerMessage::decode`]). Los comandos fuera del subset se
    /// devuelven como [`ServerMessage::Unknown`] (no son error).
    ///
    /// Además registra el estado de sesión de los mensajes de la ola 2 (fase
    /// 6) al decodificarlos (método privado `record_session_state`):
    /// `TOCLIENT_TIME_OF_DAY` actualiza [`Client::daynight_time`] y
    /// `TOCLIENT_LOGIN_OK` actualiza [`Client::authenticated_username`].
    /// Así el estado refleja lo último RECIBIDO aunque el llamador no aplique
    /// el mensaje al mundo con [`Client::apply_message`].
    ///
    /// **Todo error deja la conexión cerrada** (`is_connected() == false`):
    /// un timeout o una lectura a medias pueden dejar un frame parcial en el
    /// stream, y reintentar leerlo desincronizaría el protocolo. El error ya
    /// se logueó con `tracing`; el llamador solo debe loguear contexto extra
    /// y descartar el cliente.
    ///
    /// # Errors
    ///
    /// - [`Error::Protocol`]: el cliente no está conectado, o el frame/payload
    ///   es malformado (logueado).
    /// - [`Error::Timeout`]: no llegó un frame entero dentro de `timeout`
    ///   (logueado; conexión cerrada).
    /// - [`Error::Io`]: error de E/S del stream, incluido EOF del servidor
    ///   (logueado; conexión cerrada).
    pub async fn read_message_with(&mut self, timeout: Duration) -> Result<ServerMessage> {
        let Some(mut stream) = self.stream.take() else {
            return Err(Error::Protocol(
                "no conectado a ningún servidor".to_string(),
            ));
        };
        match read_one_frame(&mut stream, timeout).await {
            Ok(msg) => {
                self.stream = Some(stream);
                self.record_session_state(&msg);
                Ok(msg)
            }
            // En error el stream local se descarta aquí: la conexión queda
            // cerrada limpiamente (ningún frame parcial puede desincronizar
            // una lectura posterior).
            Err(err) => Err(err),
        }
    }

    /// Registra el estado de sesión a partir de un mensaje recibido (fase 6,
    /// ola 2).
    ///
    /// Único punto donde el cliente actualiza su estado de sesión con lo
    /// recibido: [`ServerMessage::TimeOfDay`] →
    /// [`daynight_time`](Self::daynight_time); [`ServerMessage::LoginOk`] →
    /// [`authenticated_username`](Self::authenticated_username). Lo llama
    /// [`Client::read_message_with`] al decodificar cada frame (NO
    /// [`Client::apply_message`], que solo toca el [`Map`]), de modo que los
    /// accessors reflejan lo último recibido aunque el llamador no aplique el
    /// mensaje al mundo.
    fn record_session_state(&mut self, msg: &ServerMessage) {
        match msg {
            ServerMessage::TimeOfDay(tod) => {
                self.daynight_time = Some(tod.time);
                debug!(
                    time = tod.time,
                    "TOCLIENT_TIME_OF_DAY recibido; hora del mundo registrada"
                );
            }
            ServerMessage::LoginOk(ok) => {
                self.authenticated_username = Some(ok.username.clone());
                debug!(
                    username = %ok.username,
                    "TOCLIENT_LOGIN_OK recibido; username autenticado registrado"
                );
            }
            ServerMessage::Inventory(snapshot) => {
                self.inventory = Some(snapshot.clone());
                debug!(
                    entries = snapshot.entries.len(),
                    "TOCLIENT_INVENTORY recibido; snapshot de inventario registrado"
                );
            }
            ServerMessage::ContentsSync(sync) => {
                let added = apply_contents_sync(&mut self.contents, sync);
                debug!(
                    entries = sync.entries.len(),
                    added,
                    total = self.contents.len(),
                    "TOCLIENT_CONTENTS_SYNC recibido; registro de contenidos actualizado"
                );
            }
            _ => {}
        }
    }

    /// Username AUTENTICADO por el servidor (fase 6, ola 2).
    ///
    /// `Some` solo tras un [`TOSERVER_LOGIN`](lnet::TOSERVER_LOGIN) aceptado
    /// ([`TOCLIENT_LOGIN_OK`](lnet::TOCLIENT_LOGIN_OK)): lo fija el servidor
    /// desde las credenciales verificadas (no lo eco del cliente) y lo
    /// registra [`Client::read_message_with`] al decodificar el mensaje.
    /// `None` si el cliente se conectó sin credenciales (flujo de las fases
    /// 4-5) o si el login no ha ocurrido todavía.
    pub fn authenticated_username(&self) -> Option<&str> {
        self.authenticated_username.as_deref()
    }

    /// Última hora del mundo recibida (fase 6, ola 2).
    ///
    /// Normalizada `0.0..=1.0` (`0.0` = medianoche, `0.5` = mediodía; ver
    /// [`lnet::ToClientTimeOfDay`]). `None` hasta recibir el primer
    /// [`TOCLIENT_TIME_OF_DAY`](lnet::TOCLIENT_TIME_OF_DAY) —el gate
    /// `daynight.enabled` lo aplica el servidor; sin ese mensaje el cliente
    /// nunca la recibe—. La registra [`Client::read_message_with`] al
    /// decodificar el frame (no depende de [`Client::apply_message`]).
    pub fn daynight_time(&self) -> Option<f32> {
        self.daynight_time
    }

    /// Último snapshot de inventario recibido (ola 3 + gameplay).
    ///
    /// `Some` desde el primer [`TOCLIENT_INVENTORY`](lnet::TOCLIENT_INVENTORY)
    /// (`0x8007`) —el servidor lo envía al quedar la conexión lista, tras
    /// cada movimiento/crafteo propio y en cada
    /// [`Client::send_inventory_request`]—. **Contrato del snapshot** (ver
    /// [`lnet::ToClientInventory`]): las `entries` cubren SOLO los slots
    /// ocupados, cada una con `(list, slot, item, count)`; los slots NO
    /// listados están VACÍOS. Las listas son `"main"` (32 slots), `"craft"`
    /// (grid 3×3 = 9 slots, orden fila-mayor) y `"craftresult"` (1 slot);
    /// quien reconstruye la grilla (p. ej. el frontend Android) indexa por
    /// `(list, slot)` y trata el resto como vacío. El snapshot es SIEMPRE
    /// del jugador dueño de ESTA conexión (el servidor nunca manda el
    /// inventario de otro). Lo registra [`Client::read_message_with`] al
    /// decodificar el frame (no depende de [`Client::apply_message`]).
    pub fn inventory(&self) -> Option<&ToClientInventory> {
        self.inventory.as_ref()
    }

    /// Registro de contenidos sincronizado del servidor (ola A1, API de
    /// contenido): poblado por [`TOCLIENT_CONTENTS_SYNC`](lnet::TOCLIENT_CONTENTS_SYNC)
    /// al decodificar el frame (no depende de [`Client::apply_message`]).
    /// Incluye el contenido de worldgen y los contenidos declarados por mods
    /// (`mod.toml`), con su color, dureza, drops y drawtype.
    pub fn contents(&self) -> &ContentDefinitions {
        &self.contents
    }

    /// Aplica un mensaje del servidor al mundo local.
    ///
    /// - [`ServerMessage::BlockData`]: descodifica el bulk con
    ///   [`lmap::MapBlock::deserialize_bulk`] (anchos `2, 1` —el formato de
    ///   cable de `TOCLIENT_BLOCKDATA`, 16 KiB/bloque, ver
    ///   [`lmap::serialization`]) y guarda el bloque en
    ///   [`Client::world`]. El bloque se crea si no existe (el mapa del
    ///   cliente es esparso; un `BLOCKDATA` de una posición desconocida
    ///   materializa el bloque). Si los datos bulk son inválidos, `lmap`
    ///   garantiza atomicidad: el bloque queda como estaba (vacío si se
    ///   había creado) y se devuelve [`Error::Map`].
    /// - [`ServerMessage::AddNode`]: aplica el nodo en su posición absoluta.
    ///   El bloque se deriva de `pos` (`split_node_position`: división por
    ///   piso entre 16, equivalente al `>> 4` upstream) y las coords locales
    ///   son `pos - bloque * 16`. El campo `block` del mensaje de `lnet` se
    ///   ignora a propósito: es derivable de `pos` (así manda upstream:
    ///   `TOCLIENT_ADDNODE` solo lleva la posición absoluta) y recalcularlo
    ///   evita confiar en datos inconsistentes. El bloque se crea si no
    ///   existe.
    /// - [`ServerMessage::RemoveNode`]: **decisión del subset fase 4
    ///   documentada**: la eliminación se aplica escribiendo
    ///   [`lmap::MapNode::IGNORE`] (contenido `0`, el nodo "ignore" reservado
    ///   por [`lcore`]) en la posición, solo si el bloque ya existe en el
    ///   mapa. upstream fija `CONTENT_AIR` (126), pero ese id pertenece al
    ///   registro de contenidos del juego (`lworldgen` usa su propio registro
    ///   `10..=15`) y `lclient` no depende de `lworldgen`; `MapNode::IGNORE`
    ///   es el nodo "vacío" canónico de `lcore`/`lmap`. Cuando el cliente
    ///   tenga registro de contenidos, el AIR se resolverá desde ahí. Si el
    ///   bloque no existe, la eliminación es un no-op (no se crea un bloque
    ///   solo para vaciarlo; el `Map::removeNode` upstream tampoco crea
    ///   bloques). El bloque NO se elimina del mapa (puede contener otros
    ///   nodos).
    /// - [`ServerMessage::Chat`]: mensaje de chat del servidor (fase 5): se
    ///   loguea (remitente + contenido) y se devuelve `Ok(())` —el chat no
    ///   afecta al mundo; quien llama (p. ej. un renderizador futuro) decide
    ///   mostrarlo.
    /// - [`ServerMessage::LoginOk`] / [`ServerMessage::TimeOfDay`] (fase 6,
    ///   ola 2): **no tocan el `Map` porque no hay estado de mundo que
    ///   aplicar**. El username autenticado y la hora del día son estado de
    ///   SESIÓN, ya registrado por [`Client::read_message_with`] al
    ///   decodificar el frame (método privado `record_session_state`); no hay nodos ni
    ///   bloques que fijar. Que no haya más estado de mundo que aplicar no es
    ///   un vacío del subset sino una decisión documentada en `NOTES.md` (no
    ///   re-abrir): upstream NO difunde metadatos de nodos a clientes y la
    ///   ola 2 no los recibe. Se loguean y se devuelven `Ok(())`.
    /// - [`ServerMessage::Hello`] / [`ServerMessage::Accept`] /
    ///   [`ServerMessage::Denied`] / [`ServerMessage::Unknown`]: no afectan
    ///   al mundo; se loguean y se devuelven `Ok(())`. Un `Denied` fuera del
    ///   handshake (el servidor expulsa al cliente) conviene tratarlo como
    ///   cierre: el bucle del doc de [`crate`] hace `break`.
    ///
    /// # Errors
    ///
    /// Devuelve [`Error::Map`] si un `BlockData` trae datos bulk inválidos
    /// (longitud equivocada) o un `AddNode`/`RemoveNode` tuviera coords
    /// locales imposibles (imposible por construcción: `split_node_position`
    /// siempre devuelve `0..=15`). La conexión NO se cierra por estos errores.
    pub fn apply_message(&mut self, msg: &ServerMessage) -> Result<()> {
        match msg {
            ServerMessage::BlockData(block) => self.apply_block_data(block),
            ServerMessage::AddNode(add) => self.apply_add_node(add),
            ServerMessage::RemoveNode(remove) => self.apply_remove_node(remove),
            ServerMessage::Hello(_) => {
                debug!("TOCLIENT_HELLO recibido fuera del handshake; ignorado");
                Ok(())
            }
            ServerMessage::Accept(_) => {
                debug!("TOCLIENT_AUTH_ACCEPT recibido fuera del handshake; ignorado");
                Ok(())
            }
            ServerMessage::Chat(chat) => {
                debug!(
                    sender = %chat.sender,
                    content = %chat.content,
                    "mensaje de chat recibido del servidor"
                );
                Ok(())
            }
            // Fase 6 (ola 2): estado de sesión, NO estado de mundo. El
            // username autenticado y la hora del día los registró
            // read_message_with al decodificar el frame (record_session_state);
            // aquí no hay nada que aplicar al Map (decisión documentada en
            // NOTES.md: upstream no difunde metadatos de nodos y la ola 2 no
            // los recibe). Solo se loguea.
            ServerMessage::LoginOk(ok) => {
                debug!(
                    username = %ok.username,
                    "TOCLIENT_LOGIN_OK fuera de la etapa de login; estado de sesión ya registrado al recibirse"
                );
                Ok(())
            }
            ServerMessage::TimeOfDay(tod) => {
                debug!(
                    time = tod.time,
                    "TOCLIENT_TIME_OF_DAY recibido; hora del mundo ya registrada al decodificarse (no afecta al Map)"
                );
                Ok(())
            }
            ServerMessage::Inventory(snapshot) => {
                // Ola 3: el snapshot NO toca el `Map` (no hay estado de
                // mundo que aplicar —es inventario, no nodos—). Lo registró
                // read_message_with al decodificar el frame
                // (record_session_state); aquí solo se loguea.
                debug!(
                    entries = snapshot.entries.len(),
                    "TOCLIENT_INVENTORY recibido; snapshot ya registrado al decodificarse (no afecta al Map)"
                );
                Ok(())
            }
            ServerMessage::ContentsSync(sync) => {
                // Ola A1: el registro ya lo aplicó record_session_state al
                // decodificarse; no toca el Map.
                debug!(
                    entries = sync.entries.len(),
                    total = self.contents.len(),
                    "TOCLIENT_CONTENTS_SYNC recibido; registro de contenidos ya aplicado (no afecta al Map)"
                );
                Ok(())
            }
            ServerMessage::Denied(denied) => {
                warn!(
                    code = denied.code,
                    reason = %denied.reason,
                    "el servidor negó el acceso durante la sesión"
                );
                Ok(())
            }
            ServerMessage::Unknown(cmd) => {
                warn!(
                    cmd,
                    name = command_name(*cmd),
                    "comando desconocido del servidor; ignorado"
                );
                Ok(())
            }
        }
    }

    /// Envia una petición de edición de nodo al servidor
    /// (`TOSERVER_EDIT_NODE`, id de extensión `0x8001`).
    ///
    /// Semántica: "poner el contenido `content` en la posición absoluta
    /// `pos`" ([`ToServerEditNode`]). El servidor
    /// resuelve el nombre contra su registro de contenidos, valida (contenido
    /// registrado, rango, permisos), aplica el cambio a su `Map` y difunde el
    /// resultado con `TOCLIENT_ADDNODE`/`TOCLIENT_REMOVENODE` —este cliente
    /// los aplica con [`Client::apply_message`]. Si el servidor deniega la
    /// edición NO responde nada (decisión documentada en
    /// [`lnet::TOSERVER_EDIT_NODE`]); este método solo reporta fallos locales
    /// de envío.
    ///
    /// # Errors
    ///
    /// - [`Error::Protocol`]: el cliente no está conectado.
    /// - [`Error::Core`]: bincode no pudo serializar el mensaje.
    /// - [`Error::Io`]: error de escritura (la conexión se cierra).
    pub async fn send_edit(&mut self, pos: V3S, content: &str) -> Result<()> {
        let msg = ToServerEditNode {
            pos,
            content: content.to_owned(),
        };
        let frame = encode_frame(TOSERVER_EDIT_NODE, &msg)?;
        self.send_frame(frame).await?;
        debug!(%pos, content, "edición de nodo enviada al servidor");
        Ok(())
    }

    /// Envía un mensaje de chat al servidor (`TOSERVER_CHAT_MESSAGE`, id de
    /// extensión `0x8002`).
    ///
    /// Construye [`ToServerChatMessage`] con `sender` =
    /// [`ClientConfig::player_name`](crate::ClientConfig::player_name) (el
    /// cliente nunca forja el remitente) y `content` = `content`, y escribe
    /// el frame con el framing de [`crate::framing`] (prefijo `u16` BE de
    /// longitud; mismo camino que [`Client::send_edit`]).
    ///
    /// # Validación
    ///
    /// La validación autoritativa la aplica el **servidor** (fase 5, ola 2):
    /// gate `chat.enabled` (`lsettings`, apagado por defecto), límite de
    /// [`CHAT_MAX_CONTENT_BYTES`] bytes UTF-8 y correspondencia del `sender`
    /// con la conexión autenticada. Las denegaciones son silenciosas para el
    /// cliente y se loguean en el servidor (política documentada en
    /// [`lnet::TOSERVER_CHAT_MESSAGE`]). El cliente no la duplica: solo hace
    /// un pre-chequeo barato del límite, para no mandar por la red un
    /// mensaje que el servidor rechazaría sin responder nada.
    ///
    /// # Errors
    ///
    /// - [`Error::Protocol`]: el cliente no está conectado, o `content`
    ///   excede [`CHAT_MAX_CONTENT_BYTES`] bytes (no se envía nada).
    /// - [`Error::Core`]: bincode no pudo serializar el mensaje.
    /// - [`Error::Io`]: error de escritura (la conexión se cierra).
    pub async fn send_chat(&mut self, content: &str) -> Result<()> {
        // Pre-chequeo del límite del servidor (documentado en
        // CHAT_MAX_CONTENT_BYTES): barato y determinista; el servidor
        // valida igual (gate chat.enabled + identidad del emisor).
        if content.len() > CHAT_MAX_CONTENT_BYTES {
            return Err(Error::Protocol(format!(
                "chat content is {} bytes; the server rejects more than {CHAT_MAX_CONTENT_BYTES} bytes",
                content.len()
            )));
        }
        let msg = ToServerChatMessage {
            sender: self.config.player_name.clone(),
            content: content.to_owned(),
        };
        let frame = encode_frame(TOSERVER_CHAT_MESSAGE, &msg)?;
        self.send_frame(frame).await?;
        debug!(content, "mensaje de chat enviado al servidor");
        Ok(())
    }

    /// Envía un movimiento de inventario al servidor
    /// (`TOSERVER_INVENTORY_MOVE`, id de extensión `0x8008`).
    ///
    /// Mueve hasta `count` unidades del slot `from_slot` de la lista
    /// `from_list` al slot `to_slot` de la lista `to_list` del inventario
    /// del jugador AUTENTICADO de la conexión (el mensaje NO lleva jugador —
    /// patrón chat de la ola 2—: un cliente nunca opera el inventario de
    /// otro). Nombres de lista válidos (los fija el servidor): `"main"`,
    /// `"craft"`, `"craftresult"`.
    ///
    /// El servidor valida (listas conocidas, slots en rango, `count >= 1`,
    /// destino compatible), aplica el movimiento y responde con el snapshot
    /// [`TOCLIENT_INVENTORY`](lnet::TOCLIENT_INVENTORY) actualizado (que
    /// [`Client::read_message_with`] registra en [`Client::inventory`]).
    /// Las denegaciones (lista desconocida, slot fuera de rango, origen
    /// vacío, destino con otro item, `count` 0) son SILENCIOSAS para el
    /// cliente y se loguean en el servidor (política de edición/chat).
    ///
    /// # Errors
    ///
    /// - [`Error::Protocol`]: el cliente no está conectado, o `count` es 0
    ///   (pre-chequeo barato; la validación autoritativa —listas, rangos,
    ///   límites de stack— la aplica el servidor, no se duplica aquí).
    /// - [`Error::Core`]: bincode no pudo serializar el mensaje.
    /// - [`Error::Io`]: error de escritura (la conexión se cierra).
    pub async fn send_inventory_move(
        &mut self,
        from_list: &str,
        from_slot: u16,
        to_list: &str,
        to_slot: u16,
        count: u16,
    ) -> Result<()> {
        // Pre-chequeo mínimo (no autoritativo): el servidor exige count >= 1
        // y deniega en silencio; aquí se avisa al llamador sin tocar la red
        // (mismo patrón que el pre-chequeo de longitud de send_chat).
        if count == 0 {
            return Err(Error::Protocol(
                "inventory move count must be at least 1".to_owned(),
            ));
        }
        let msg = ToServerInventoryMove {
            from_list: from_list.to_owned(),
            from_slot,
            to_list: to_list.to_owned(),
            to_slot,
            count,
        };
        let frame = encode_frame(TOSERVER_INVENTORY_MOVE, &msg)?;
        self.send_frame(frame).await?;
        debug!(
            from_list,
            from_slot, to_list, to_slot, count, "movimiento de inventario enviado al servidor"
        );
        Ok(())
    }

    /// Solicita un crafteo al servidor (`TOSERVER_CRAFT_REQUEST`, id de
    /// extensión `0x8009`).
    ///
    /// Payload vacío por diseño (el jugador es la identidad autenticada de
    /// la conexión): el servidor craftea UNA vez desde el grid de SU
    /// inventario y responde SIEMPRE con el snapshot
    /// [`TOCLIENT_INVENTORY`](lnet::TOCLIENT_INVENTORY) actualizado —el
    /// resultado cae en `craftresult` y el cliente lo ve ahí—. Las
    /// denegaciones (grid sin receta / slot de resultado bloqueado) se
    /// loguean en el servidor y son silenciosas para el cliente.
    ///
    /// # Errors
    ///
    /// - [`Error::Protocol`]: el cliente no está conectado.
    /// - [`Error::Core`]: bincode no pudo serializar el mensaje.
    /// - [`Error::Io`]: error de escritura (la conexión se cierra).
    pub async fn send_craft_request(&mut self) -> Result<()> {
        let frame = encode_frame(TOSERVER_CRAFT_REQUEST, &ToServerCraftRequest)?;
        self.send_frame(frame).await?;
        debug!("solicitud de crafteo enviada al servidor");
        Ok(())
    }

    /// Pide el snapshot del inventario al servidor
    /// (`TOSERVER_INVENTORY_REQUEST`, id de extensión `0x800A`).
    ///
    /// Útil para refrescar el estado tras cambios causados por MODS entre
    /// acciones del cliente (el servidor también los empuja por su canal
    /// directo, pero una REQUEST es el camino determinista de reconciliar).
    /// El servidor responde SIEMPRE con el snapshot (jugador sin inventario
    /// → snapshot vacío estándar).
    ///
    /// # Errors
    ///
    /// - [`Error::Protocol`]: el cliente no está conectado.
    /// - [`Error::Core`]: bincode no pudo serializar el mensaje.
    /// - [`Error::Io`]: error de escritura (la conexión se cierra).
    pub async fn send_inventory_request(&mut self) -> Result<()> {
        let frame = encode_frame(TOSERVER_INVENTORY_REQUEST, &ToServerInventoryRequest)?;
        self.send_frame(frame).await?;
        debug!("solicitud de snapshot de inventario enviada al servidor");
        Ok(())
    }

    /// Escribe un frame ya codificado (`lnet::encode_frame`) en la conexión.
    ///
    /// Sin conexión devuelve [`Error::Protocol`]; un error de escritura cierra
    /// la conexión (el stream ya no es utilizable) y se loguea.
    async fn send_frame(&mut self, frame: Vec<u8>) -> Result<()> {
        let Some(mut stream) = self.stream.take() else {
            return Err(Error::Protocol(
                "no conectado a ningún servidor".to_string(),
            ));
        };
        match framing::write_frame(&mut stream, &frame).await {
            Ok(()) => {
                self.stream = Some(stream);
                Ok(())
            }
            Err(err) => {
                warn!(%err, "error de E/S escribiendo un frame al servidor; la conexión se cierra");
                // El stream local se descarta al salir: conexión cerrada.
                Err(err.into())
            }
        }
    }

    /// Aplica un `TOCLIENT_BLOCKDATA` al mundo (ver [`Client::apply_message`]).
    fn apply_block_data(&mut self, block: &ToClientBlockData) -> Result<()> {
        // El bloque se crea si no existe: el mapa del cliente es esparso y
        // este método es el único camino para materializar bloques nuevos.
        let arc = self.map.get_or_create_block(block.pos);
        let mut guard = write_block(&arc);
        // Anchos (2, 1): formato de cable de TOCLIENT_BLOCKDATA (el
        // serialize_bulk(2,1) de lmap = 16 KiB/bloque; ver lmap::serialization).
        guard.deserialize_bulk(&block.data, 2, 1)?;
        debug!(pos = %block.pos, "bloque recibido y deserializado en el mundo local");
        Ok(())
    }

    /// Aplica un `TOCLIENT_ADDNODE` al mundo (ver [`Client::apply_message`]).
    fn apply_add_node(&mut self, add: &ToClientAddNode) -> Result<()> {
        let (block_pos, local) = split_node_position(add.pos);
        // El bloque se crea si no existe (documentado en apply_message).
        let arc = self.map.get_or_create_block(block_pos);
        let mut guard = write_block(&arc);
        guard.set_node(
            local,
            MapNode {
                param0: add.param0,
                param1: add.param1,
                param2: add.param2,
            },
        )?;
        debug!(pos = %add.pos, "nodo añadido al mundo local");
        Ok(())
    }

    /// Aplica un `TOCLIENT_REMOVENODE` al mundo (ver [`Client::apply_message`]).
    fn apply_remove_node(&mut self, remove: &ToClientRemoveNode) -> Result<()> {
        let (block_pos, local) = split_node_position(remove.pos);
        match self.map.get_block(block_pos) {
            Ok(arc) => {
                let mut guard = write_block(&arc);
                // Subset fase 4: "AIR" == MapNode::IGNORE (ver el doc de
                // Client::apply_message para la decisión completa).
                guard.set_node(local, MapNode::IGNORE)?;
                debug!(pos = %remove.pos, "nodo eliminado del mundo local (fijado a IGNORE)");
                Ok(())
            }
            // get_block solo falla con BlockNotFound: el bloque nunca se
            // recibió (o fue retirado); no hay nada que eliminar y NO se crea
            // un bloque solo para vaciarlo (no-op documentado).
            Err(_) => {
                debug!(
                    pos = %remove.pos,
                    "REMOVENODE sobre un bloque ausente del mapa; ignorado"
                );
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcore::NodeId;
    use lnet::{
        ToClientChatMessage, ToClientLoginOk, ToClientTimeOfDay, AUTH_MECHANISM_SRP,
        SERVER_ACCESSDENIED_SHUTDOWN,
    };
    use std::sync::Arc;

    /// Cliente sin conexión (mundo vacío): permite probar la aplicación del
    /// mundo y los caminos de error sin abrir sockets.
    fn detached() -> Client {
        Client {
            config: ClientConfig::default(),
            stream: None,
            map: Map::new(),
            hello: None,
            auth_accept: None,
            authenticated_username: None,
            daynight_time: None,
            inventory: None,
            contents: ContentDefinitions::new(),
        }
    }

    fn hello_sample() -> ToClientHello {
        ToClientHello {
            serialization_ver: SERIALIZATION_VERSION,
            compression_mode: 0,
            proto_version: PROTOCOL_VERSION_MAX,
            auth_methods: AUTH_MECHANISM_NONE,
            legacy_player_name_casing: "rust_client".to_owned(),
            api_version: lcore::API_VERSION,
        }
    }

    fn accept_sample() -> ToClientAuthAccept {
        ToClientAuthAccept {
            position: lcore::V3F::ZERO,
            map_seed: 0xBEEF,
            recommended_send_interval: 0.1,
            sudo_auth_methods: AUTH_MECHANISM_NONE,
        }
    }

    // -- split_node_position -------------------------------------------

    #[test]
    fn split_node_position_basics() {
        // Origen y borde superior del bloque 0.
        assert_eq!(split_node_position(V3S::ZERO), (V3S::ZERO, V3S::ZERO));
        assert_eq!(
            split_node_position(V3S::new(15, 15, 15)),
            (V3S::ZERO, V3S::new(15, 15, 15))
        );
        // Múltiplos exactos de 16: el bloque empieza en la posición.
        assert_eq!(
            split_node_position(V3S::new(16, 32, 48)),
            (V3S::new(1, 2, 3), V3S::ZERO)
        );
        // Caso mixto (el mismo del test de integración): (20,4,50) →
        // bloque (1,0,3), local (4,4,2).
        assert_eq!(
            split_node_position(V3S::new(20, 4, 50)),
            (V3S::new(1, 0, 3), V3S::new(4, 4, 2))
        );
    }

    #[test]
    fn split_node_position_negative_uses_floor_division() {
        // Posiciones negativas: división por PISO (como el >> 4 aritmético
        // de upstream), no truncación hacia cero.
        // -1 → bloque -1, local 15 (con truncación sería bloque 0, local -1:
        // inválido).
        assert_eq!(
            split_node_position(V3S::new(-1, 0, 0)),
            (V3S::new(-1, 0, 0), V3S::new(15, 0, 0))
        );
        assert_eq!(
            split_node_position(V3S::new(-16, 0, 0)),
            (V3S::new(-1, 0, 0), V3S::ZERO)
        );
        assert_eq!(
            split_node_position(V3S::new(-17, 0, 0)),
            (V3S::new(-2, 0, 0), V3S::new(15, 0, 0))
        );
        // Los tres ejes a la vez.
        assert_eq!(
            split_node_position(V3S::new(-1, -1, -1)),
            (V3S::new(-1, -1, -1), V3S::new(15, 15, 15))
        );
    }

    #[test]
    fn split_node_position_at_i16_extremes() {
        // i16::MIN / i16::MAX: la aritmética de split_node_position no debe
        // desbordar (en debug, desbordar paniquea; estos casos lo cubren).
        assert_eq!(
            split_node_position(V3S::new(i16::MIN, i16::MIN, i16::MIN)),
            (
                V3S::new(-2048, -2048, -2048),
                V3S::new(0, 0, 0) // -32768 = -2048 * 16
            )
        );
        assert_eq!(
            split_node_position(V3S::new(i16::MAX, i16::MAX, i16::MAX)),
            (
                V3S::new(2047, 2047, 2047),
                V3S::new(15, 15, 15) // 32767 = 2047 * 16 + 15
            )
        );
    }

    // -- apply_block_data ------------------------------------------------

    #[test]
    fn apply_block_data_deserializes_bulk_into_world() {
        let mut client = detached();
        let mut source = MapBlock::new();
        source
            .set_node(
                V3S::new(1, 2, 3),
                MapNode {
                    param0: 300,
                    param1: 0x3c,
                    param2: 200,
                },
            )
            .unwrap();
        source
            .set_node(V3S::ZERO, MapNode::new(NodeId(11)))
            .unwrap();
        let data = source.serialize_bulk(2, 1).unwrap();
        assert_eq!(data.len(), 16384);

        let msg = ServerMessage::BlockData(ToClientBlockData {
            pos: V3S::new(4, 5, 6),
            data,
        });
        client.apply_message(&msg).unwrap();

        // El bloque se materializó en la posición del mensaje.
        assert_eq!(client.world().block_count(), 1);
        let block = client.world().get_block(V3S::new(4, 5, 6)).unwrap();
        let guard = block.read().unwrap();
        assert_eq!(guard.get_node(V3S::ZERO).unwrap(), MapNode::new(NodeId(11)));
        assert_eq!(
            guard.get_node(V3S::new(1, 2, 3)).unwrap(),
            MapNode {
                param0: 300,
                param1: 0x3c,
                param2: 200,
            }
        );
    }

    #[test]
    fn apply_block_data_with_bad_bulk_length_fails_without_breaking() {
        let mut client = detached();
        let msg = ServerMessage::BlockData(ToClientBlockData {
            pos: V3S::ZERO,
            data: vec![0u8; 100], // no son los 16384 del bulk (2, 1)
        });
        let err = client.apply_message(&msg).unwrap_err();
        assert!(matches!(
            err,
            Error::Map(lmap::Error::InvalidBulkLength {
                expected: 16384,
                got: 100
            })
        ));
        // Atomicidad de lmap: el bloque quedó creado pero intacto (vacío).
        assert_eq!(client.world().block_count(), 1);
        let block = client.world().get_block(V3S::ZERO).unwrap();
        let guard = block.read().unwrap();
        assert!(guard.nodes().iter().all(|n| *n == MapNode::IGNORE));
    }

    // -- apply_add_node ----------------------------------------------------

    #[test]
    fn apply_add_node_creates_block_with_derived_local_coords() {
        let mut client = detached();
        let msg = ServerMessage::AddNode(ToClientAddNode {
            // El campo `block` de lnet se ignora: se deriva de `pos`. Se
            // envía a propósito inconsistente para probarlo.
            block: V3S::new(9, 9, 9),
            pos: V3S::new(20, 4, 50),
            param0: 14,
            param1: 1,
            param2: 2,
        });
        client.apply_message(&msg).unwrap();

        assert_eq!(client.world().block_count(), 1);
        let block = client.world().get_block(V3S::new(1, 0, 3)).unwrap();
        let guard = block.read().unwrap();
        assert_eq!(
            guard.get_node(V3S::new(4, 4, 2)).unwrap(),
            MapNode {
                param0: 14,
                param1: 1,
                param2: 2,
            }
        );
        // Los vecinos inmediatos siguen "ignore".
        assert_eq!(guard.get_node(V3S::new(4, 4, 3)).unwrap(), MapNode::IGNORE);
    }

    #[test]
    fn apply_add_node_with_negative_position() {
        // pos -1 → bloque -1, local 15 (división por piso).
        let mut client = detached();
        let msg = ServerMessage::AddNode(ToClientAddNode {
            block: V3S::ZERO,
            pos: V3S::new(-1, -16, 0),
            param0: 7,
            param1: 0,
            param2: 0,
        });
        client.apply_message(&msg).unwrap();
        let block = client.world().get_block(V3S::new(-1, -1, 0)).unwrap();
        let guard = block.read().unwrap();
        assert_eq!(
            guard.get_node(V3S::new(15, 0, 0)).unwrap(),
            MapNode::new(NodeId(7))
        );
    }

    // -- apply_remove_node ------------------------------------------------

    #[test]
    fn apply_remove_node_sets_ignore_on_existing_block() {
        let mut client = detached();
        // Primero materializa el bloque con un nodo real.
        let mut source = MapBlock::new();
        source
            .set_node(V3S::new(1, 2, 3), MapNode::new(NodeId(12)))
            .unwrap();
        let block_msg = ServerMessage::BlockData(ToClientBlockData {
            pos: V3S::ZERO,
            data: source.serialize_bulk(2, 1).unwrap(),
        });
        client.apply_message(&block_msg).unwrap();

        // Ahora la eliminación: el nodo pasa a IGNORE y el bloque NO se
        // elimina del mapa.
        let remove_msg = ServerMessage::RemoveNode(ToClientRemoveNode {
            block: V3S::ZERO,
            pos: V3S::new(1, 2, 3),
        });
        client.apply_message(&remove_msg).unwrap();

        assert_eq!(client.world().block_count(), 1);
        let block = client.world().get_block(V3S::ZERO).unwrap();
        let guard = block.read().unwrap();
        assert_eq!(guard.get_node(V3S::new(1, 2, 3)).unwrap(), MapNode::IGNORE);
        // El resto del bloque no se toca.
        assert_eq!(guard.get_node(V3S::ZERO).unwrap(), MapNode::IGNORE);
    }

    #[test]
    fn apply_remove_node_on_missing_block_is_noop() {
        let mut client = detached();
        let msg = ServerMessage::RemoveNode(ToClientRemoveNode {
            block: V3S::ZERO,
            pos: V3S::ZERO,
        });
        client.apply_message(&msg).unwrap();
        // No se crea un bloque solo para vaciarlo.
        assert_eq!(client.world().block_count(), 0);
        assert!(client.world().get_block(V3S::ZERO).is_err());
    }

    // -- apply_message: mensajes no-mundo ---------------------------------

    #[test]
    fn apply_message_ignores_non_world_messages() {
        let mut client = detached();
        // Hello/Accept/Denied/Unknown no tocan el mundo ni fallan.
        client
            .apply_message(&ServerMessage::Hello(hello_sample()))
            .unwrap();
        client
            .apply_message(&ServerMessage::Accept(accept_sample()))
            .unwrap();
        client
            .apply_message(&ServerMessage::Denied(ToClientAccessDenied {
                code: SERVER_ACCESSDENIED_SHUTDOWN,
                reason: "bye".to_owned(),
                reconnect: false,
            }))
            .unwrap();
        client
            .apply_message(&ServerMessage::Unknown(0x7777))
            .unwrap();
        assert_eq!(client.world().block_count(), 0);
    }

    // -- conexión ausente / close ------------------------------------------

    #[tokio::test]
    async fn read_without_connection_fails_cleanly() {
        let mut client = detached();
        assert!(!client.is_connected());
        let err = client.read_message().await.unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
        let err = client
            .read_message_with(Duration::from_millis(10))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
    }

    #[tokio::test]
    async fn send_edit_without_connection_fails_cleanly() {
        let mut client = detached();
        let err = client
            .send_edit(V3S::ZERO, "default:stone")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
    }

    // -- send_chat -----------------------------------------------------------

    #[tokio::test]
    async fn send_chat_without_connection_fails_cleanly() {
        let mut client = detached();
        let err = client.send_chat("hola").await.unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
    }

    #[tokio::test]
    async fn send_chat_prechecks_the_server_length_limit() {
        let mut client = detached();

        // Exactamente 512 bytes: PASA el pre-chequeo de longitud (falla
        // después por no estar conectado, con el error de "no conectado").
        let at_limit = "x".repeat(CHAT_MAX_CONTENT_BYTES);
        let err = client.send_chat(&at_limit).await.unwrap_err();
        assert!(
            err.to_string().contains("no conectado"),
            "512 bytes debe pasar el pre-chequeo (el fallo debe ser el de conexión), got {err}"
        );

        // 513 bytes: rechazado ANTES de tocar la red, por el límite.
        let too_long = "x".repeat(CHAT_MAX_CONTENT_BYTES + 1);
        let err = client.send_chat(&too_long).await.unwrap_err();
        assert!(
            matches!(err, Error::Protocol(_)),
            "el límite debe producir Error::Protocol, got {err:?}"
        );
        assert!(
            err.to_string()
                .contains(&CHAT_MAX_CONTENT_BYTES.to_string()),
            "el error debe mencionar el límite de bytes, got {err}"
        );

        // El límite es de BYTES UTF-8, no de caracteres: 256 'é' (2 bytes
        // cada una) = 512 bytes pasa; 257 = 514 bytes no.
        let unicode_at_limit = "é".repeat(CHAT_MAX_CONTENT_BYTES / 2);
        let err = client.send_chat(&unicode_at_limit).await.unwrap_err();
        assert!(
            err.to_string().contains("no conectado"),
            "256 'é' (512 bytes) debe pasar el pre-chequeo, got {err}"
        );
        let unicode_over = "é".repeat(CHAT_MAX_CONTENT_BYTES / 2 + 1);
        let err = client.send_chat(&unicode_over).await.unwrap_err();
        assert!(
            err.to_string()
                .contains(&CHAT_MAX_CONTENT_BYTES.to_string()),
            "257 'é' (514 bytes) debe chocar con el límite, got {err}"
        );
    }

    #[test]
    fn apply_message_logs_chat_without_touching_the_world() {
        let mut client = detached();
        client
            .apply_message(&ServerMessage::Chat(ToClientChatMessage {
                sender: "alice".to_owned(),
                content: "hola".to_owned(),
            }))
            .expect("el chat no afecta al mundo ni falla");
        assert_eq!(client.world().block_count(), 0);
    }

    // -- fase 6 (ola 2): estado de sesión ---------------------------------

    #[test]
    fn detached_client_starts_without_session_state() {
        // Sin conexión ni mensajes recibidos, no hay username autenticado ni
        // hora del mundo (los accessors devuelven None).
        let client = detached();
        assert_eq!(client.authenticated_username(), None);
        assert_eq!(client.daynight_time(), None);
    }

    #[test]
    fn apply_message_does_not_touch_the_world_for_login_and_time_of_day() {
        // Las variantes de la ola 2 no tocan el Map: no hay estado de mundo
        // que aplicar (decisión documentada en NOTES.md: upstream no difunde
        // metadatos de nodos y la ola 2 no los recibe). El estado de sesión
        // lo registra read_message_with al decodificar (no apply_message),
        // así que los accessors siguen en None al aplicar directamente.
        let mut client = detached();
        client
            .apply_message(&ServerMessage::LoginOk(ToClientLoginOk {
                username: "alice".to_owned(),
            }))
            .expect("LoginOk no afecta al mundo ni falla");
        client
            .apply_message(&ServerMessage::TimeOfDay(ToClientTimeOfDay { time: 0.5 }))
            .expect("TimeOfDay no afecta al mundo ni falla");
        assert_eq!(client.world().block_count(), 0);
        assert_eq!(client.daynight_time(), None);
        assert_eq!(client.authenticated_username(), None);
    }

    #[test]
    fn record_session_state_updates_accessors_on_receipt() {
        // record_session_state es el único punto de registro del estado de
        // sesión (lo llama read_message_with al decodificar cada frame).
        let mut client = detached();
        client.record_session_state(&ServerMessage::TimeOfDay(ToClientTimeOfDay { time: 0.25 }));
        assert_eq!(client.daynight_time(), Some(0.25));
        client.record_session_state(&ServerMessage::LoginOk(ToClientLoginOk {
            username: "alice".to_owned(),
        }));
        assert_eq!(client.authenticated_username(), Some("alice"));
        // Otros mensajes no tocan el estado de sesión.
        client.record_session_state(&ServerMessage::Unknown(0x7777));
        assert_eq!(client.daynight_time(), Some(0.25));
        assert_eq!(client.authenticated_username(), Some("alice"));
    }

    #[test]
    fn close_is_idempotent() {
        let mut client = detached();
        client.close();
        client.close();
        assert!(!client.is_connected());
    }

    // -- validación del HELLO y ACCESS_DENIED ------------------------------

    #[test]
    fn validate_hello_accepts_the_phase4_subset() {
        validate_hello(&hello_sample()).unwrap();
    }

    #[test]
    fn validate_hello_rejects_newer_serialization() {
        let mut hello = hello_sample();
        hello.serialization_ver = SERIALIZATION_VERSION + 1;
        let err = validate_hello(&hello).unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
        assert!(err.to_string().contains("serialization version"));
    }

    #[test]
    fn validate_hello_rejects_proto_out_of_range() {
        let mut too_new = hello_sample();
        too_new.proto_version = PROTOCOL_VERSION_MAX + 1;
        assert!(matches!(validate_hello(&too_new), Err(Error::Protocol(_))));

        let mut too_old = hello_sample();
        too_old.proto_version = PROTOCOL_VERSION_MIN - 1;
        assert!(matches!(validate_hello(&too_old), Err(Error::Protocol(_))));
    }

    #[test]
    fn validate_hello_rejects_compression_and_auth_mechanisms() {
        let mut compressed = hello_sample();
        compressed.compression_mode = 1;
        let err = validate_hello(&compressed).unwrap_err();
        assert!(err.to_string().contains("compression"));

        let mut srp = hello_sample();
        srp.auth_methods = AUTH_MECHANISM_SRP;
        let err = validate_hello(&srp).unwrap_err();
        assert!(err.to_string().contains("auth methods"));
    }

    #[test]
    fn access_denied_error_maps_code_and_reason() {
        let denied = ToClientAccessDenied {
            code: SERVER_ACCESSDENIED_SHUTDOWN,
            reason: "server closing".to_owned(),
            reconnect: true,
        };
        let err = access_denied_error(denied);
        match err {
            Error::AccessDenied { code, reason } => {
                assert_eq!(code, SERVER_ACCESSDENIED_SHUTDOWN);
                assert_eq!(reason, "server closing");
            }
            other => panic!("se esperaba AccessDenied, got {other:?}"),
        }
    }

    // -- recuperación de veneno en los locks de bloque ---------------------

    #[test]
    fn write_block_recovers_from_poison() {
        let lock = Arc::new(RwLock::new(MapBlock::new()));
        {
            let mut guard = lock.write().unwrap();
            guard.set_node(V3S::ZERO, MapNode::new(NodeId(5))).unwrap();
        }
        // Envenenar el lock desde otro hilo: paniquea teniéndolo.
        let poison_arc = Arc::clone(&lock);
        let handle = std::thread::spawn(move || {
            let _guard = poison_arc.write().unwrap();
            panic!("pánico simulado con el lock tomado");
        });
        let _ = handle.join(); // Err: el hilo hijo paniqueó; el lock queda envenenado.

        // write_block debe recuperar el estado en vez de paniquear.
        let guard = write_block(&lock);
        assert_eq!(guard.get_node(V3S::ZERO).unwrap(), MapNode::new(NodeId(5)));
    }

    // -- ola 3: inventario/crafteo -----------------------------------------

    /// Snapshot de ejemplo (mismo shape que produce el servidor).
    fn inventory_sample() -> ToClientInventory {
        use lnet::ToClientInventoryEntry;
        ToClientInventory {
            entries: vec![
                ToClientInventoryEntry {
                    list: "main".to_owned(),
                    slot: 0,
                    item: "default:wood".to_owned(),
                    count: 6,
                },
                ToClientInventoryEntry {
                    list: "craftresult".to_owned(),
                    slot: 0,
                    item: "default:planks".to_owned(),
                    count: 4,
                },
            ],
        }
    }

    #[test]
    fn detached_client_starts_without_inventory() {
        // Sin conexión ni mensajes recibidos no hay snapshot (accessor None).
        let client = detached();
        assert_eq!(client.inventory(), None);
    }

    #[test]
    fn record_session_state_updates_inventory_on_receipt() {
        // record_session_state es el punto de registro del snapshot (lo
        // llama read_message_with al decodificar cada frame): el accessor
        // refleja el ÚLTIMO snapshot recibido.
        let mut client = detached();
        client.record_session_state(&ServerMessage::Inventory(inventory_sample()));
        let snapshot = client.inventory().expect("snapshot registrado");
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.entries[0].item, "default:wood");
        // Un segundo snapshot reemplaza al primero (el estado es "lo último").
        client.record_session_state(&ServerMessage::Inventory(ToClientInventory {
            entries: vec![],
        }));
        assert!(client.inventory().expect("snapshot").entries.is_empty());
        // Otros mensajes no tocan el snapshot.
        client.record_session_state(&ServerMessage::Unknown(0x7777));
        assert!(client.inventory().expect("snapshot").entries.is_empty());
    }

    #[test]
    fn apply_message_does_not_touch_the_world_for_inventory() {
        // El snapshot NO toca el Map (no hay estado de mundo que aplicar:
        // es inventario, no nodos). El registro lo hace read_message_with
        // al decodificar (record_session_state), así que aplicar directamente
        // deja el accessor en None.
        let mut client = detached();
        client
            .apply_message(&ServerMessage::Inventory(inventory_sample()))
            .expect("Inventory no afecta al mundo ni falla");
        assert_eq!(client.world().block_count(), 0);
        assert_eq!(client.inventory(), None);
    }

    #[tokio::test]
    async fn send_inventory_without_connection_fails_cleanly() {
        let mut client = detached();
        let err = client
            .send_inventory_move("main", 0, "craft", 0, 1)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
        let err = client.send_craft_request().await.unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
        let err = client.send_inventory_request().await.unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
    }

    #[tokio::test]
    async fn send_inventory_move_rejects_zero_count() {
        // Pre-chequeo mínimo (no autoritativo): count 0 se rechaza ANTES de
        // tocar la red (el servidor lo deniega en silencio).
        let mut client = detached();
        let err = client
            .send_inventory_move("main", 0, "craft", 0, 0)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
        assert!(
            err.to_string().contains("count"),
            "el error debe mencionar el count, got {err}"
        );
        // count 1 pasa el pre-chequeo (falla después por no estar
        // conectado, con el error de "no conectado").
        let err = client
            .send_inventory_move("main", 0, "craft", 0, 1)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("no conectado"),
            "count 1 debe pasar el pre-chequeo, got {err}"
        );
    }
}
