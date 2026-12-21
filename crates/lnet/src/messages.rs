//! Mensajes del protocolo de red: handshake (fase 1), transferencia de
//! bloques (fase 2), aceptación de auth con `INIT2` (fase 3), edición de
//! nodos (fase 4, [`ToServerEditNode`]), chat cliente↔servidor (fase 5,
//! [`ToServerChatMessage`]/[`ToClientChatMessage`]; subset propio
//! Rust↔Rust gateado por el ajuste `chat.enabled`), login de jugadores y
//! hora del día (fase 6, [`ToServerLogin`]/[`ToClientLoginOk`]/
//! [`ToClientTimeOfDay`]; gateados por `auth.enabled`/`daynight.enabled`),
//! cable de inventario/crafteo (ola 3 + gameplay,
//! [`ToClientInventory`]/[`ToServerInventoryMove`]/[`ToServerCraftRequest`]/
//! [`ToServerInventoryRequest`]; sin gates de settings —mecanismo de cable,
//! el acceso lo gatean el login y la identidad de la conexión).
//!
//! Las structs reflejan los campos que el Luanti upstream escribe/lee para
//! cada mensaje, verificados en `src/network/networkprotocol.h` y en los
//! handlers de paquetes `serverpackethandler.cpp` /
//! `clientpackethandler.cpp` (tags 5.7.0 y `master`); cada struct cita su
//! fuente y documenta las diferencias del subset Rust con el wire upstream.
//!
//! La serialización es `bincode` (no el formato wire del C++). Los bytes
//! opacos del payload de [`ToClientBlockData`] los produce `lmap` con un
//! formato bulk espejo del upstream (fase 2, ver `NOTES.md`); `lnet` no
//! depende de `lmap` y los trata como bytes crudos.

use serde::{Deserialize, Serialize};

/// Payload de [`crate::TOSERVER_INIT`] (cliente → servidor, id `0x02`).
///
/// Primer paquete que envía el cliente tras conectar. Orden de campos
/// verificado en `src/network/serverpackethandler.cpp` upstream
/// (`Server::handleCommand_Init`):
/// `client_max >> supp_compr_modes >> min_net_proto_version
/// >> max_net_proto_version >> playerName`.
///
/// Fase 16: se añade `api_version` al final para negociar la versión de la
/// API del motor (compatibilidad de mods y protocolo). Los clientes viejos
/// (sin el campo) se tratan como `api_version = 0` y el servidor los rechaza
/// si exige una versión mínima mayor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToServerInit {
    /// Versión máxima del formato de serialización soportada por el cliente
    /// (C++: `client_max`; el servidor usa el mínimo con
    /// `SER_FMT_VER_HIGHEST_READ`).
    pub serialization_ver: u8,
    /// Máscara de bits de modos de compresión de red soportados (C++:
    /// `supp_compr_modes`; `0` = `NETPROTO_COMPRESSION_NONE`).
    pub compression_modes: u16,
    /// Versión mínima del protocolo de red soportada (C++:
    /// `min_net_proto_version`).
    pub min_proto_version: u16,
    /// Versión máxima del protocolo de red soportada (C++:
    /// `max_net_proto_version`).
    pub max_proto_version: u16,
    /// Nombre de jugador elegido por el cliente (C++: `playerName`).
    pub player_name: String,
    /// Fase 16: versión de la API del motor que usa el cliente
    /// ([`lcore::API_VERSION`]). El servidor la compara con la suya y rechaza
    /// la conexión si son incompatibles (MAJOR distinto).
    #[serde(default)]
    pub api_version: u32,
}

/// Payload de [`crate::TOSERVER_INIT2`] (cliente → servidor, id `0x11`).
///
/// El cliente lo envía como ACK tras recibir [`crate::TOCLIENT_AUTH_ACCEPT`];
/// a partir de ahí el servidor puede empezar a mandar datos (comentario del
/// enum `ToServerCommand` en `src/network/networkprotocol.h` upstream,
/// `master`: "Sent as an ACK for TOCLIENT_AUTH_ACCEPT. After this, the server
/// can send data.").
///
/// Campos verificados en el handler `Server::handleCommand_Init2`
/// (`src/network/serverpackethandler.cpp` upstream, `master`):
///
/// ```text
/// std::string lang;
/// if (pkt->getSize() > 0)
///     *pkt >> lang;
/// ```
///
/// Es decir, el paquete puede llegar sin payload (el comentario de 5.7.0 lo
/// describe como "[0] u16 TOSERVER_INIT2", sin campos) o con un único
/// `std::string` opcional con el código de idioma del cliente. El cliente
/// actual lo envía siempre: `Client::handleCommand_AuthAccept`
/// (`src/network/clientpackethandler.cpp`) hace `resp_pkt << lang` con
/// `gettext_get_lang_code()`.
///
/// Subset fase 3: [`lang`] modela esa opcionalidad con `Option<String>`
/// (`None` = paquete sin el campo, `Some` = código de idioma). No se omite
/// ningún otro campo: INIT2 no tiene más campos upstream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToServerInit2 {
    /// Código de idioma del cliente (C++: `lang`, p. ej. `"es"`, `"en"`);
    /// `None` si el paquete no trae el campo.
    pub lang: Option<String>,
}

/// Payload de [`crate::TOCLIENT_HELLO`] (servidor → cliente, id `0x02`).
///
/// Se envía como respuesta a `TOSERVER_INIT`. Sucesor del obsoleto
/// `TOCLIENT_INIT` (id `0x10`, "Obsolete" en el `networkprotocol.h`
/// upstream desde la versión de protocolo 25).
///
/// Orden de campos verificado en el write del servidor
/// (`serverpackethandler.cpp`: `depl_serial_v << depl_compress_mode
/// << net_proto_version << auth_mechs << legacyPlayerNameCasing`) y en el
/// read del cliente (`clientpackethandler.cpp::handleCommand_Hello`).
///
/// Fase 16: se añade `api_version` al final para que el servidor anuncie su
/// versión de la API del motor. Clientes viejos (sin el campo) reciben
/// `api_version = 0` y deben aceptar la conexión; si el cliente exige una
/// versión mínima mayor que la del servidor, la rechaza localmente.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToClientHello {
    /// Versión del formato de serialización desplegada por el servidor
    /// (u8; C++: `depl_serial_v`).
    pub serialization_ver: u8,
    /// Modo de compresión de red desplegado (u16; C++: `depl_compress_mode`,
    /// `NETPROTO_COMPRESSION_NONE = 0`).
    pub compression_mode: u16,
    /// Versión del protocolo de red desplegada (u16; C++:
    /// `net_proto_version`).
    pub proto_version: u16,
    /// Máscara de bits de métodos de autenticación soportados (u32; C++:
    /// `auth_mechs`, p. ej. `AUTH_MECHANISM_*` en `networkprotocol.h`).
    pub auth_methods: u32,
    /// Nombre de jugador con el casing usado por el hash de auth legacy
    /// (C++: `legacyPlayerNameCasing`; el enum upstream lo describe como
    /// "username that should be used for legacy hash (for proper casing)").
    pub legacy_player_name_casing: String,
    /// Fase 16: versión de la API del motor del servidor
    /// ([`lcore::API_VERSION`]).
    #[serde(default)]
    pub api_version: u32,
}

/// Payload de [`crate::TOCLIENT_AUTH_ACCEPT`] (servidor → cliente,
/// id `0x03`).
///
/// El servidor lo envía cuando la autenticación del cliente ha sido aceptada;
/// el cliente responde con [`crate::TOSERVER_INIT2`] ([`ToServerInit2`]).
/// Campos verificados en `src/network/networkprotocol.h` upstream (enum
/// `ToClientCommand`, `master`): `v3f unused`, `u64 map seed`, `f1000
/// recommended send interval`, `u32` de auth methods para el modo sudo. El
/// writer es `Server::acceptAuth` (`src/server.cpp`, `master`):
///
/// ```text
/// resp_pkt << v3f() << (u64) seed
///          << g_settings->getFloat("dedicated_server_step")
///          << client->allowed_auth_mechs;
/// ```
///
/// y el reader es `Client::handleCommand_AuthAccept`
/// (`src/network/clientpackethandler.cpp`):
///
/// ```text
/// *pkt >> unused >> m_map_seed >> m_recommended_send_interval
///      >> m_sudo_auth_methods;
/// ```
///
/// Nota de versión: en 5.7.0 el primer campo era la posición del jugador
/// (`v3s16`, según el comentario del header de 5.7.0); en `master` se marcó
/// `unused` y el servidor escribe `v3f()` (ceros). Este subset sigue a
/// `master` (`AGENTS.md` §4: manda upstream).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToClientAuthAccept {
    /// Posición del jugador (C++: `v3f`); en `master` el servidor escribe
    /// `v3f()` y el cliente lo descarta (`unused`).
    pub position: lcore::V3F,
    /// Semilla del mapa (C++: `u64 map seed`).
    pub map_seed: u64,
    /// Intervalo de envío recomendado (C++: `f1000 recommended send interval`;
    /// `master` escribe el ajuste `dedicated_server_step`, un `f32`).
    pub recommended_send_interval: f32,
    /// Máscara de bits de mecanismos de auth soportados para el modo sudo
    /// (cambio de password; C++: `u32`, máscara `AUTH_MECHANISM_*`).
    pub sudo_auth_methods: u32,
}

// Mecanismos de autenticación: enum `AuthMechanism` en
// `src/network/networkprotocol.h` upstream (Luanti 5.7.0; idéntico en
// `master`, consultados el 2026-12-17). Son máscara de bits (u32): se
// combinan en el campo `auth_methods` de [`ToClientHello`] y en
// [`ToClientAuthAccept::sudo_auth_methods`].
//
// Subset fase 3 (NOTES.md): los mecanismos completos SRP/legacy NO se
// implementan. El servidor Rust anunciará solo [`AUTH_MECHANISM_NONE`]
// ("sin autenticación"), responderá de inmediato con
// [`crate::TOCLIENT_AUTH_ACCEPT`] y rechazará con [`crate::TOCLIENT_ACCESS_DENIED`]
// (código [`SERVER_ACCESSDENIED_UNEXPECTED_DATA`]) cualquier intento de usar
// otro mecanismo (verificado en `serverpackethandler.cpp`: los handlers SRP
// rechazan con ese código a un cliente cuyo `chosen_mech` no está permitido).
// `TOCLIENT_FORMSPEC` y el modo sudo quedan diferidos.

/// `AUTH_MECHANISM_NONE` (0): upstream lo marca "reserved" (ningún servidor
/// real lo anuncia); en el subset fase 3 significa "sin autenticación": el
/// servidor no pide password y responde AUTH_ACCEPT de inmediato.
pub const AUTH_MECHANISM_NONE: u32 = 0;
/// `AUTH_MECHANISM_LEGACY_PASSWORD` (`1 << 0`): SRP basado en el hash legacy
/// de la password.
pub const AUTH_MECHANISM_LEGACY_PASSWORD: u32 = 1;
/// `AUTH_MECHANISM_SRP` (`1 << 1`): SRP basado en la srp verification key.
pub const AUTH_MECHANISM_SRP: u32 = 2;
/// `AUTH_MECHANISM_FIRST_SRP` (`1 << 2`): establece la srp verification key
/// (primer login y cambio de password).
pub const AUTH_MECHANISM_FIRST_SRP: u32 = 4;

/// Payload de [`crate::TOCLIENT_ACCESS_DENIED`] (servidor → cliente,
/// id `0x0A`).
///
/// En el protocolo C++ la presencia de `reason`/`reconnect` depende de
/// `code` (ver `clientpackethandler.cpp::handleCommand_AccessDenied`):
/// los códigos estándar (`< SERVER_ACCESSDENIED_MAX`) no llevan campos
/// extra; `SHUTDOWN`/`CRASH` llevan reason opcional + reconnect;
/// `CUSTOM_STRING` y los códigos desconocidos (`>= MAX`) llevan reason.
/// El subset fase 1 usa una forma fija (los tres campos siempre presentes),
/// suficiente mientras ambos extremos de la conexión sean Rust.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToClientAccessDenied {
    /// Código de rechazo (u8; ver las constantes `SERVER_ACCESSDENIED_*`).
    pub code: u8,
    /// Razón legible por humanos (C++: `std::string`; `""` cuando el código
    /// tiene un mensaje por defecto en el cliente).
    pub reason: String,
    /// Si el cliente debe intentar reconectarse (u8 bool; C++:
    /// `reconnect`).
    pub reconnect: bool,
}

// Códigos de rechazo: enum `AccessDeniedCode : u8` en
// `src/network/networkprotocol.h` upstream (Luanti 5.7.0; idéntico en
// `master`). El cliente los mapea a mensajes por defecto
// (`accessDeniedStrings`).

/// `SERVER_ACCESSDENIED_WRONG_PASSWORD` (0): "Invalid password".
pub const SERVER_ACCESSDENIED_WRONG_PASSWORD: u8 = 0;
/// `SERVER_ACCESSDENIED_UNEXPECTED_DATA` (1): datos inesperados del cliente.
pub const SERVER_ACCESSDENIED_UNEXPECTED_DATA: u8 = 1;
/// `SERVER_ACCESSDENIED_SINGLEPLAYER` (2): servidor en modo singleplayer.
pub const SERVER_ACCESSDENIED_SINGLEPLAYER: u8 = 2;
/// `SERVER_ACCESSDENIED_WRONG_VERSION` (3): versión no soportada.
pub const SERVER_ACCESSDENIED_WRONG_VERSION: u8 = 3;
/// `SERVER_ACCESSDENIED_WRONG_CHARS_IN_NAME` (4): nombre con caracteres
/// inválidos.
pub const SERVER_ACCESSDENIED_WRONG_CHARS_IN_NAME: u8 = 4;
/// `SERVER_ACCESSDENIED_WRONG_NAME` (5): nombre no permitido.
pub const SERVER_ACCESSDENIED_WRONG_NAME: u8 = 5;
/// `SERVER_ACCESSDENIED_TOO_MANY_USERS` (6): demasiados usuarios.
pub const SERVER_ACCESSDENIED_TOO_MANY_USERS: u8 = 6;
/// `SERVER_ACCESSDENIED_EMPTY_PASSWORD` (7): password vacía no permitida.
pub const SERVER_ACCESSDENIED_EMPTY_PASSWORD: u8 = 7;
/// `SERVER_ACCESSDENIED_ALREADY_CONNECTED` (8): ya hay un cliente con ese
/// nombre.
pub const SERVER_ACCESSDENIED_ALREADY_CONNECTED: u8 = 8;
/// `SERVER_ACCESSDENIED_SERVER_FAIL` (9): error interno del servidor.
pub const SERVER_ACCESSDENIED_SERVER_FAIL: u8 = 9;
/// `SERVER_ACCESSDENIED_CUSTOM_STRING` (10): lleva una razón personalizada.
pub const SERVER_ACCESSDENIED_CUSTOM_STRING: u8 = 10;
/// `SERVER_ACCESSDENIED_SHUTDOWN` (11): el servidor se está apagando.
pub const SERVER_ACCESSDENIED_SHUTDOWN: u8 = 11;
/// `SERVER_ACCESSDENIED_CRASH` (12): el servidor sufrió un error interno.
pub const SERVER_ACCESSDENIED_CRASH: u8 = 12;
/// `SERVER_ACCESSDENIED_MAX` (13): límite superior exclusivo de los códigos
/// definidos; por encima el protocolo permite razões personalizadas.
pub const SERVER_ACCESSDENIED_MAX: u8 = 13;

/// Payload de [`crate::TOCLIENT_BLOCKDATA`] (servidor → cliente,
/// id `0x20`).
///
/// Transfiere un MapBlock completo. Forma verificada en
/// `src/network/networkprotocol.h` upstream (comentario del enum
/// `ToClientCommand`; 5.7.0 y `master`): `v3s16 position` +
/// `serialized MapBlock`. El lector upstream es
/// `Client::handleCommand_BlockData` (`src/network/clientpackethandler.cpp`):
/// lee la posición `v3s16` y deserializa el MapBlock desde el resto del
/// paquete.
///
/// Subset fase 2: [`pos`] son las coordenadas del bloque (C++: `position`,
/// en unidades de bloque) y [`data`] los bytes opacos del MapBlock
/// serializado en bulk — los produce `lmap` (fase 2); `lnet` los trata como
/// bytes crudos y NO depende de `lmap`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToClientBlockData {
    /// Coordenadas del bloque (C++: `v3s16 position`).
    pub pos: lcore::V3S,
    /// Nodos del bloque serializados en bulk (C++: `serialized MapBlock`),
    /// como bytes opacos.
    pub data: Vec<u8>,
}

/// Payload de [`crate::TOCLIENT_ADDNODE`] (servidor → cliente,
/// id `0x21`).
///
/// Actualiza un único nodo. Forma verificada en `src/network/networkprotocol.h`
/// upstream (comentario del enum `ToClientCommand`; 5.7.0 y `master`):
/// `v3s16 position` + `serialized mapnode` + `u8 keep_metadata`. El lector
/// upstream es `Client::handleCommand_AddNode`
/// (`src/network/clientpackethandler.cpp`): lee la posición `v3s16`, el
/// MapNode serializado (`MapNode::serializedLength` bytes) y un `u8`
/// `keep_metadata`.
///
/// Subset fase 2 (diferencias con el wire upstream, según `AGENTS.md` §4):
///
/// * El wire upstream manda UNA posición absoluta; aquí se lleva además
///   [`block`] (coordenadas del bloque que contiene el nodo), derivable de
///   [`pos`], para enrutar el update sin recalcularlo.
/// * El `serialized mapnode` upstream se expande a sus params crudos
///   (4 bytes como `src/mapnode.h`: `param0: u16`, `param1: u8`,
///   `param2: u8`), evitando depender de `lmap`.
/// * Se omite el `u8 keep_metadata` upstream: la fase 2 no administra
///   metadata de nodos (diferida; ver `NOTES.md`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToClientAddNode {
    /// Coordenadas del MapBlock que contiene el nodo.
    pub block: lcore::V3S,
    /// Posición absoluta del nodo (C++: `v3s16 position`).
    pub pos: lcore::V3S,
    /// Id de contenido (C++: `MapNode::param0`, u16; `src/mapnode.h`).
    pub param0: u16,
    /// Param1 del nodo (C++: `MapNode::param1`, u8; semántica CPT_*,
    /// `src/nodedef.h` — pendiente para fases posteriores).
    pub param1: u8,
    /// Param2 del nodo (C++: `MapNode::param2`, u8; p. ej. facedir,
    /// `src/nodedef.h` — pendiente para fases posteriores).
    pub param2: u8,
}

/// Payload de [`crate::TOCLIENT_REMOVENODE`] (servidor → cliente,
/// id `0x22`).
///
/// Elimina un único nodo. Forma verificada en
/// `src/network/networkprotocol.h` upstream (comentario del enum
/// `ToClientCommand`; 5.7.0 y `master`): `v3s16 position`. El lector
/// upstream es `Client::handleCommand_RemoveNode`
/// (`src/network/clientpackethandler.cpp`): lee la posición `v3s16` y la
/// pasa a `removeNode`.
///
/// Subset fase 2: igual que [`ToClientAddNode`], además de la posición
/// absoluta [`pos`] (C++: `position`) se lleva [`block`] (coordenadas del
/// bloque que contiene el nodo), derivable de [`pos`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToClientRemoveNode {
    /// Coordenadas del MapBlock que contiene el nodo eliminado.
    pub block: lcore::V3S,
    /// Posición absoluta del nodo eliminado (C++: `v3s16 position`).
    pub pos: lcore::V3S,
}

/// Payload de [`crate::TOSERVER_EDIT_NODE`] (cliente → servidor,
/// id de extensión `0x8001`).
///
/// Petición de edición de un único nodo: "poner el contenido `content` en la
/// posición absoluta `pos`". Subset propio Rust↔Rust de la fase 4: el
/// protocolo upstream NO define un comando simple de colocación/cavado
/// (ver [`crate::TOSERVER_EDIT_NODE`] para la verificación upstream completa
/// y la justificación del rango de extensión propio).
///
/// Flujo esperado (integración fase 4 en `lserver`): el servidor resuelve
/// `content` contra su registro de contenidos (`lmap::ContentDefinitions`),
/// valida (contenido registrado, posición dentro de los límites del mundo,
/// permisos del jugador), aplica el cambio al `Map` y difunde el resultado a
/// los clientes con [`crate::TOCLIENT_ADDNODE`] (0x21) o
/// [`crate::TOCLIENT_REMOVENODE`] (0x22) — mensajes de fase 2, reutilizados,
/// sin duplicar.
///
/// Denegaciones: si el servidor rechaza la edición NO responde nada al
/// cliente; la denegación se loguea en el servidor (decisión documentada en
/// [`crate::TOSERVER_EDIT_NODE`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToServerEditNode {
    /// Posición ABSOLUTA del nodo a editar (equivalente al `v3s16` de
    /// Luanti; [`lcore::V3S`]). El servidor deriva de ella las coordenadas
    /// del bloque que contiene el nodo.
    pub pos: lcore::V3S,
    /// Nombre del contenido a colocar (p. ej. `"default:dirt"`; `"air"`
    /// para cavar). El servidor lo resuelve a su `NodeId` contra el registro
    /// de contenidos y lo valida; un nombre desconocido se deniega
    /// (silencioso para el cliente, logueado en el servidor).
    pub content: String,
}

/// Payload de [`crate::TOSERVER_CHAT_MESSAGE`] (cliente → servidor,
/// id de extensión `0x8002`).
///
/// Mensaje de chat que el cliente envía al servidor. Subset propio
/// Rust↔Rust de la fase 5: el upstream define `TOSERVER_CHAT_MESSAGE`
/// (`0x32`) pero su cable (`u16 length` + `wstring message`, sin remitente
/// explícito — el emisor es la conexión autenticada implícitamente) no
/// coincide con este subset; verificación completa y justificación en
/// [`crate::commands`] (sección "Chat").
///
/// Gateado por el ajuste `chat.enabled` (fase 5: toda feature nueva es
/// opt-in por defecto). El gate y la validación los aplica `lserver` en
/// wave-2 — `lnet` solo define el mecanismo de cable.
///
/// Validación que aplica `lserver` (wave-2), NO este crate:
///
/// * Longitud de `content`: límite sugerido y documentado de **512 bytes UTF-8**; los mensajes más largos se deniegan (silencio para el cliente + log del servidor, espejando la política de [`crate::TOSERVER_EDIT_NODE`]). El cable bincode de `lnet` no impone límite propio: transporta el contenido íntegro (testeado con unicode largo).
/// * Identidad del emisor: `sender` debe coincidir con el nombre del jugador autenticado en la conexión; un cliente no debe poder hacer pasar un mensaje por otro emisor (el servidor lo corrige o deniega).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToServerChatMessage {
    /// Remitente del mensaje: nombre del jugador que lo envía. El servidor
    /// (wave-2) debe validar que corresponda con la conexión autenticada.
    pub sender: String,
    /// Contenido del mensaje: texto plano en UTF-8. Límite sugerido de
    /// 512 bytes, aplicado por `lserver` (wave-2).
    pub content: String,
}

/// Payload de [`crate::TOCLIENT_CHAT_MESSAGE`] (servidor → cliente,
/// id de extensión `0x8003`).
///
/// Mensaje de chat que el servidor difunde a los clientes: chat de
/// jugadores y mensajes `Chat` encolados por mods (que en fase 4 solo se
/// logueaban). Subset propio Rust↔Rust de la fase 5: el upstream define
/// `TOCLIENT_CHAT_MESSAGE` (`0x2F`) con maquinaria `version`/`message_type`/
/// timestamp y el nombre del jugador incrustado en el texto del mensaje;
/// este subset lleva emisor y contenido separados. Verificación completa en
/// [`crate::commands`] (sección "Chat").
///
/// Gateado por el ajuste `chat.enabled` (aplica `lserver`, wave-2). El
/// contenido ya viene validado/formateado por el servidor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToClientChatMessage {
    /// Remitente del mensaje (nombre del jugador o del sistema/mod).
    pub sender: String,
    /// Contenido del mensaje: texto plano en UTF-8, ya validado por el
    /// servidor (wave-2).
    pub content: String,
}

/// Payload de [`crate::TOSERVER_LOGIN`] (cliente → servidor, id de extensión
/// `0x8004`). Subset propio Rust↔Rust de la fase 6 (ola 2), gateado por
/// `auth.enabled` (default `false`).
///
/// **Seguridad honesta (decisión documentada)**: `password` viaja EN CLARO
/// sobre TCP. La auth upstream es SRP-6a (la contraseña nunca viaja en claro);
/// SRP-6a + TLS es fase 7 (`NOTES.md`). En reposo `lauth` hashea con
/// `sha256(salt||password)`, pero este cable no lo protege en tránsito: no
/// activar `auth.enabled` en redes no confiables.
///
/// Validación que aplica `lserver` (ola 2), NO este crate:
///
/// * `username` no vacío y sin caracteres prohibidos (política del servidor).
/// * Credenciales verificadas contra `lauth::AuthManager`; usuario desconocido
///   → registro automático en el primer login (simplificación documentada,
///   fase 7 la sustituye por el flujo de registro explícito de upstream).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToServerLogin {
    /// Nombre de usuario del jugador (sin normalizar; la política de casing
    /// la decide `lserver`, espejando `legacy_player_name_casing` de
    /// [`crate::ToClientHello`]).
    pub username: String,
    /// Contraseña en texto plano UTF-8 — vía EN CLARO hasta la fase 7 (SRP-6a/
    /// TLS); ver la advertencia de seguridad del struct.
    pub password: String,
}

/// Payload de [`crate::TOCLIENT_LOGIN_OK`] (servidor → cliente, id de
/// extensión `0x8005`). Respuesta a [`crate::TOSERVER_LOGIN`] cuando las
/// credenciales son correctas y `auth.enabled = true`.
///
/// Upstream no tiene comando equivalente dedicado (tras el éxito de SRP-6a
/// sigue la sesión sin un "login OK" explícito); el rechazo es
/// [`crate::TOCLIENT_ACCESS_DENIED`] con
/// [`crate::SERVER_ACCESSDENIED_WRONG_PASSWORD`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToClientLoginOk {
    /// Nombre de usuario AUTENTICADO (lo fija el servidor a partir de las
    /// credenciales verificadas, no lo eco del cliente).
    pub username: String,
}

/// Payload de [`crate::TOCLIENT_TIME_OF_DAY`] (servidor → cliente, id de
/// extensión `0x8006`). Subset propio de la fase 6 (ola 2), gateado por
/// `daynight.enabled`; lo difunde `lserver` desde su ciclo
/// `llight::DayNightCycle`.
///
/// El cable upstream (`TOCLIENT_TIME_OF_DAY = 0x29`) usa `u16` (día = 24000
/// unidades, ver `llight::daynight`); este subset bincode usa `f32` normalizado
/// — conversión a wire upstream en fase 7 (verificación completa en
/// [`crate::TOCLIENT_TIME_OF_DAY`]).
///
/// Nota: `f32` no es `Eq` (ni lo debe ser: los tiempos de tick difieren en
/// bits), porque el struct deriva `PartialEq` y no `Eq`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToClientTimeOfDay {
    /// Hora del día normalizada: `0.0..=1.0`, donde `0.0` = medianoche,
    /// `0.5` = mediodía y `1.0` = un día completo (equivale a
    /// `DayNightCycle::time` en `llight`). Fuera de rango el receptor puede
    /// normalizarla con `% 1.0`; el servidor siempre emite dentro de rango.
    pub time: f32,
}

/// Una entrada de inventario del snapshot [`ToClientInventory`]: un stack
/// NO vacío de una lista, identificado por `(list, slot)`.
///
/// Subset propio de la ola 3 + gameplay (cable de inventario): los nombres
/// de lista son los de convención upstream verificados en
/// `src/inventorymanager.cpp` (`"main"`/`"craft"`/`"craftresult"`), los
/// mismos que viajan por el puente de mods de `lserver`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToClientInventoryEntry {
    /// Nombre de la lista del item: `"main"` (32 slots), `"craft"` (grid de
    /// crafteo 3×3 = 9 slots, orden fila-mayor) o `"craftresult"` (1 slot).
    /// Los fija el servidor ([`lserver`]: `InventoryListId::as_str`); un
    /// nombre desconocido en el receptor se ignora (forward-compatible con
    /// listas futuras).
    pub list: String,
    /// Índice del slot DENTRO de la lista (0-based; el grid `"craft"` es
    /// fila-mayor: slot 0..=8 = filas 0..=2 × columnas 0..=2).
    pub slot: u16,
    /// Nombre del item (p. ej. `"default:wood"`); nunca vacío en un
    /// snapshot (los slots vacíos NO se listan).
    pub item: String,
    /// Unidades en el stack (≥ 1; los stacks vacíos no se listan).
    pub count: u16,
}

/// Payload de [`crate::TOCLIENT_INVENTORY`] (servidor → cliente, id de
/// extensión `0x8007`). Subset propio de la ola 3 + gameplay: snapshot
/// COMPLETO del inventario del jugador (los diffs incrementales son una
/// optimización futura documentada en `lserver`).
///
/// **Diseño elegido y documentado** (frente a la alternativa de un
/// snapshot por lista con anchos explícitos): una lista PLANA de entradas,
/// cada una `(list, slot, item, count)`, con SOLO los slots ocupados:
///
/// * Compacto: un inventario de 42 slots con 3 ítems viaja con 3 entradas
///   (la alternativa mandarían 42 slots, ~39 de ellos vacíos).
/// * El cliente reconstruye la grilla indexando por `(list, slot)`; los
///   slots NO listados están VACÍOS (contrato del snapshot).
/// * Forward-compatible: una lista futura (p. ej. `"hand"`) llega como un
///   `list` nuevo sin cambiar el shape del mensaje.
/// * Orden determinista: `main` → `craft` → `craftresult`, índices
///   ascendentes dentro de cada lista (mismo orden que
///   `PlayerInventory::listing` de `lserver`).
///
/// El cable upstream (`TOCLIENT_INVENTORY = 0x27`: `<long string>
/// serialized inventory` + `bool skip_wield_anim`) es el inventario C++
/// serializado; incompatible con este bincode (verificación completa en
/// [`crate::commands`], sección "Inventario y crafteo por cable").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToClientInventory {
    /// Stacks ocupados del inventario (ver el diseño del struct). Un
    /// inventario vacío se manda con `entries` VACÍO (no es un mensaje
    /// ausente: el cliente recibe la confirmación de "nada que mostrar").
    pub entries: Vec<ToClientInventoryEntry>,
}

/// Payload de [`crate::TOSERVER_INVENTORY_MOVE`] (cliente → servidor, id
/// de extensión `0x8008`). Subset propio de la ola 3 + gameplay.
///
/// Semántica: mover hasta `count` unidades del slot `from_slot` de la lista
/// `from_list` al slot `to_slot` de la lista `to_list` del inventario del
/// jugador AUTENTICADO de la conexión (el mensaje NO lleva jugador —patrón
/// chat de la ola 2—: un cliente nunca opera el inventario de otro). Si
/// `count` excede el stack del origen, se mueve el stack entero.
///
/// Homólogo conceptual upstream: `IMoveAction` de `TOSERVER_INVENTORY_ACTION`
/// (`0x31`; `src/inventorymanager.h`, verificado el 2026-12-18), con dos
/// diferencias deliberadas del subset (ver [`crate::TOSERVER_INVENTORY_MOVE`]):
///
/// * `count >= 1` SIEMPRE: el subset no admite el centinela upstream
///   `count = 0` = "todo" (el cliente conoce el tamaño del stack en el
///   snapshot y envía la cantidad explícita).
/// * Sin `InventoryLocation` upstream (otros jugadores/nodos/detachados):
///   siempre el inventario propio de la conexión.
///
/// Validación autoritativa (la aplica `lserver`, NO este crate): listas
/// conocidas, slots en rango, `count >= 1` y compatibilidad origen/destino
/// (destino vacío → mover; mismo item → fusionar hasta el stack máximo;
/// item distinto → denegar). Las denegaciones son SILENCIOSAS para el
/// cliente y se loguean en el servidor; un movimiento válido se responde
/// con el snapshot [`crate::ToClientInventory`] actualizado.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToServerInventoryMove {
    /// Lista de origen (`"main"`/`"craft"`/`"craftresult"`); un nombre
    /// desconocido se deniega en el servidor.
    pub from_list: String,
    /// Slot de origen dentro de `from_list` (fuera de rango → denegado).
    pub from_slot: u16,
    /// Lista de destino (mismos nombres válidos que el origen).
    pub to_list: String,
    /// Slot de destino dentro de `to_list` (fuera de rango → denegado).
    pub to_slot: u16,
    /// Unidades a mover (≥ 1; el servidor mueve `min(count, stack del
    /// origen)`).
    pub count: u16,
}

/// Payload de [`crate::TOSERVER_CRAFT_REQUEST`] (cliente → servidor, id de
/// extensión `0x8009`). Subset propio de la ola 3 + gameplay: struct
/// UNITARIO (payload bincode VACÍO por diseño —verificado contra bincode
/// 1.3: `deserialize_unit_struct` no lee bytes—): el jugador es la
/// identidad autenticada de la conexión (patrón chat) y el servidor
/// craftea UNA vez desde SU grid (`lserver::Server::craft`; el `count` del
/// `ICraftAction` upstream no se modela —crafteo único por petición,
/// decisión documentada en [`crate::TOSERVER_CRAFT_REQUEST`]).
///
/// El servidor responde SIEMPRE con el snapshot
/// [`crate::ToClientInventory`] (el resultado cae en `craftresult`; las
/// denegaciones —sin receta / resultado bloqueado— se loguean y son
/// silenciosas para el cliente).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToServerCraftRequest;

/// Payload de [`crate::TOSERVER_INVENTORY_REQUEST`] (cliente → servidor, id
/// de extensión `0x800A`). Subset propio de la ola 3 + gameplay: struct
/// UNITARIO (payload bincode VACÍO por diseño; mismo comentario de
/// decodificación que [`ToServerCraftRequest`]). El jugador es la identidad
/// autenticada de la conexión; el servidor responde SIEMPRE con el snapshot
/// [`crate::ToClientInventory`] (cubre los cambios causados por mods entre
/// acciones del cliente; upstream no tiene comando equivalente —el servidor
/// empuja su `TOCLIENT_INVENTORY` cuando decide—).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToServerInventoryRequest;

/// Entrada de contenido del cable ([`crate::TOCLIENT_CONTENTS_SYNC`], ola
/// A1): el subconjunto serializable de una definición de contenido
/// (`lmap::ContentDefinition`) con tipos planos de cable.
///
/// Conversión (vive en los extremos, `lnet` no depende de `lmap`):
/// `lserver` construye cada entrada desde su registro al sincronizar; el
/// cliente reconstruye la definición (el `drawtype` viaja como nombre de
/// cable —`lmap::DrawType::from_name`—; `drops` como id o `None`).
///
/// `PartialEq` sin `Eq`: `hardness` es `f32`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContentEntry {
    /// Id del contenido en el registro del servidor.
    pub id: u16,
    /// Nombre interno (único; el cliente salta las entradas cuyo nombre ya
    /// conoce).
    pub name: String,
    /// Descripción legible.
    pub description: String,
    /// Color plano rgb (sustituto v1 de texturas).
    pub color: [u8; 3],
    /// El contenido es sólido.
    pub solid: bool,
    /// El jugador puede caminar sobre el contenido.
    pub walkable: bool,
    /// El jugador puede apuntar al contenido.
    pub pointable: bool,
    /// El contenido se puede cavar.
    pub diggable: bool,
    /// Segundos que tarda en romperse a mano.
    pub hardness: f32,
    /// Id de lo que suelta al romperse; `None` = suelta el mismo contenido.
    pub drops: Option<u16>,
    /// Nombre de cable del drawtype (`lmap::DrawType::as_name`).
    pub drawtype: String,
    /// Luz emitida 0..=14.
    pub light_source: u8,
}

/// Payload de [`crate::TOCLIENT_CONTENTS_SYNC`]: el registro de contenidos
/// completo del servidor (todas las entradas, en orden determinista —id
/// ascendente—; el cliente las aplica por nombre).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToClientContentsSync {
    /// Entradas del registro (puede incluir las de worldgen: el cliente ya
    /// las tiene y las salta por nombre).
    pub entries: Vec<ContentEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commands, decode_frame, decode_message, encode_frame};

    fn sample_init() -> ToServerInit {
        ToServerInit {
            serialization_ver: 1,
            compression_modes: 0,
            min_proto_version: 1,
            max_proto_version: 2,
            player_name: "alice".to_owned(),
            api_version: lcore::API_VERSION,
        }
    }

    fn sample_hello() -> ToClientHello {
        ToClientHello {
            serialization_ver: 1,
            compression_mode: 0,
            proto_version: 2,
            auth_methods: 0b101,
            legacy_player_name_casing: "Alice".to_owned(),
            api_version: lcore::API_VERSION,
        }
    }

    fn sample_denied() -> ToClientAccessDenied {
        ToClientAccessDenied {
            code: SERVER_ACCESSDENIED_WRONG_VERSION,
            reason: "unsupported protocol".to_owned(),
            reconnect: false,
        }
    }

    #[test]
    fn toserver_init_round_trip() {
        let msg = sample_init();
        let frame = encode_frame(commands::TOSERVER_INIT, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_INIT);
        let decoded: ToServerInit = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toclient_hello_round_trip() {
        let msg = sample_hello();
        let frame = encode_frame(commands::TOCLIENT_HELLO, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_HELLO);
        let decoded: ToClientHello = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toclient_access_denied_round_trip() {
        let msg = sample_denied();
        let frame = encode_frame(commands::TOCLIENT_ACCESS_DENIED, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_ACCESS_DENIED);
        let decoded: ToClientAccessDenied = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn access_denied_codes_match_upstream() {
        // Orden del enum AccessDeniedCode en networkprotocol.h (5.7.0).
        assert_eq!(SERVER_ACCESSDENIED_WRONG_PASSWORD, 0);
        assert_eq!(SERVER_ACCESSDENIED_UNEXPECTED_DATA, 1);
        assert_eq!(SERVER_ACCESSDENIED_SINGLEPLAYER, 2);
        assert_eq!(SERVER_ACCESSDENIED_WRONG_VERSION, 3);
        assert_eq!(SERVER_ACCESSDENIED_WRONG_CHARS_IN_NAME, 4);
        assert_eq!(SERVER_ACCESSDENIED_WRONG_NAME, 5);
        assert_eq!(SERVER_ACCESSDENIED_TOO_MANY_USERS, 6);
        assert_eq!(SERVER_ACCESSDENIED_EMPTY_PASSWORD, 7);
        assert_eq!(SERVER_ACCESSDENIED_ALREADY_CONNECTED, 8);
        assert_eq!(SERVER_ACCESSDENIED_SERVER_FAIL, 9);
        assert_eq!(SERVER_ACCESSDENIED_CUSTOM_STRING, 10);
        assert_eq!(SERVER_ACCESSDENIED_SHUTDOWN, 11);
        assert_eq!(SERVER_ACCESSDENIED_CRASH, 12);
        assert_eq!(SERVER_ACCESSDENIED_MAX, 13);
    }

    fn sample_init2() -> ToServerInit2 {
        ToServerInit2 {
            lang: Some("es".to_owned()),
        }
    }

    fn sample_auth_accept() -> ToClientAuthAccept {
        ToClientAuthAccept {
            position: lcore::V3F::ZERO,
            map_seed: 0xDEAD_BEEF,
            recommended_send_interval: 0.1,
            sudo_auth_methods: AUTH_MECHANISM_NONE,
        }
    }

    #[test]
    fn toserver_init2_round_trip_with_lang() {
        let msg = sample_init2();
        let frame = encode_frame(commands::TOSERVER_INIT2, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_INIT2);
        let decoded: ToServerInit2 = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toserver_init2_round_trip_without_lang() {
        // Caso borde: paquete sin el campo lang (formato de 5.7.0, que el
        // handler upstream acepta: `if (pkt->getSize() > 0)`).
        let msg = ToServerInit2 { lang: None };
        let frame = encode_frame(commands::TOSERVER_INIT2, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_INIT2);
        let decoded: ToServerInit2 = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
        assert_eq!(decoded.lang, None);
    }

    #[test]
    fn toclient_auth_accept_round_trip() {
        let msg = sample_auth_accept();
        let frame = encode_frame(commands::TOCLIENT_AUTH_ACCEPT, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_AUTH_ACCEPT);
        let decoded: ToClientAuthAccept = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toclient_auth_accept_round_trip_at_bounds() {
        // Caso borde: campos en los extremos de sus tipos.
        let msg = ToClientAuthAccept {
            position: lcore::V3F::new(f32::MAX, f32::MIN, 0.0),
            map_seed: u64::MAX,
            recommended_send_interval: f32::EPSILON,
            sudo_auth_methods: u32::MAX,
        };
        let frame = encode_frame(commands::TOCLIENT_AUTH_ACCEPT, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_AUTH_ACCEPT);
        let decoded: ToClientAuthAccept = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn auth_mechanism_values_match_upstream() {
        // Fuente: enum AuthMechanism en networkprotocol.h (5.7.0 y master).
        assert_eq!(AUTH_MECHANISM_NONE, 0);
        assert_eq!(AUTH_MECHANISM_LEGACY_PASSWORD, 1);
        assert_eq!(AUTH_MECHANISM_SRP, 2);
        assert_eq!(AUTH_MECHANISM_FIRST_SRP, 4);
    }

    #[test]
    fn corrupted_init2_and_auth_accept_payloads_are_rejected() {
        // Caso borde: payloads truncados de los mensajes nuevos.
        let init2 = encode_frame(commands::TOSERVER_INIT2, &sample_init2()).expect("encode");
        let (_, payload) = decode_frame(&init2).expect("decode frame");
        let err = decode_message::<ToServerInit2>(&payload[..1]).expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));

        let accept =
            encode_frame(commands::TOCLIENT_AUTH_ACCEPT, &sample_auth_accept()).expect("encode");
        let (_, payload) = decode_frame(&accept).expect("decode frame");
        let err = decode_message::<ToClientAuthAccept>(&payload[..4]).expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));
    }

    fn sample_block_data() -> ToClientBlockData {
        ToClientBlockData {
            pos: lcore::V3S::new(1, 2, 3),
            data: vec![0x00, 0x01, 0xDE, 0xAD, 0xBE, 0xEF],
        }
    }

    fn sample_add_node() -> ToClientAddNode {
        ToClientAddNode {
            block: lcore::V3S::new(1, 2, 3),
            pos: lcore::V3S::new(20, 35, 50),
            param0: 3,
            param1: 128,
            param2: 255,
        }
    }

    fn sample_remove_node() -> ToClientRemoveNode {
        ToClientRemoveNode {
            block: lcore::V3S::new(1, 2, 3),
            pos: lcore::V3S::new(20, 35, 50),
        }
    }

    #[test]
    fn toclient_blockdata_round_trip() {
        let msg = sample_block_data();
        let frame = encode_frame(commands::TOCLIENT_BLOCKDATA, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_BLOCKDATA);
        let decoded: ToClientBlockData = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toclient_blockdata_round_trip_with_empty_data() {
        // Caso borde: bloque sin bytes de datos (payload de `data` vacío).
        let msg = ToClientBlockData {
            pos: lcore::V3S::ZERO,
            data: Vec::new(),
        };
        let frame = encode_frame(commands::TOCLIENT_BLOCKDATA, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_BLOCKDATA);
        let decoded: ToClientBlockData = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
        assert!(decoded.data.is_empty());
    }

    #[test]
    fn toclient_add_node_round_trip() {
        let msg = sample_add_node();
        let frame = encode_frame(commands::TOCLIENT_ADDNODE, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_ADDNODE);
        let decoded: ToClientAddNode = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toclient_add_node_round_trip_at_param_bounds() {
        // Caso borde: params en los extremos de sus tipos y coordenadas
        // i16 en los extremos.
        let msg = ToClientAddNode {
            block: lcore::V3S::new(i16::MIN, i16::MIN, i16::MIN),
            pos: lcore::V3S::new(i16::MAX, i16::MAX, i16::MAX),
            param0: u16::MAX,
            param1: u8::MAX,
            param2: u8::MAX,
        };
        let frame = encode_frame(commands::TOCLIENT_ADDNODE, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_ADDNODE);
        let decoded: ToClientAddNode = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toclient_remove_node_round_trip() {
        let msg = sample_remove_node();
        let frame = encode_frame(commands::TOCLIENT_REMOVENODE, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_REMOVENODE);
        let decoded: ToClientRemoveNode = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn corrupted_block_data_payload_is_rejected() {
        // Caso borde: payload truncado del mensaje nuevo.
        let msg = sample_block_data();
        let frame = encode_frame(commands::TOCLIENT_BLOCKDATA, &msg).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let err = decode_message::<ToClientBlockData>(&payload[..2]).expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));
    }

    fn sample_edit_node() -> ToServerEditNode {
        ToServerEditNode {
            pos: lcore::V3S::new(20, 35, 50),
            content: "default:dirt".to_owned(),
        }
    }

    #[test]
    fn toserver_edit_node_round_trip() {
        let msg = sample_edit_node();
        let frame = encode_frame(commands::TOSERVER_EDIT_NODE, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_EDIT_NODE);
        let decoded: ToServerEditNode = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toserver_edit_node_frame_header_is_extension_id_big_endian() {
        // El id de extensión viaja en la cabecera big-endian (0x80 0x01),
        // igual que cualquier otro comando (bit alto = extensión propia).
        let frame =
            encode_frame(commands::TOSERVER_EDIT_NODE, &sample_edit_node()).expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x01);
    }

    #[test]
    fn toserver_edit_node_round_trip_at_bounds() {
        // Caso borde: coordenadas i16 en los extremos y contenido largo con
        // unicode.
        let msg = ToServerEditNode {
            pos: lcore::V3S::new(i16::MIN, i16::MAX, 0),
            content: "✨:tierra🌍".repeat(64),
        };
        let frame = encode_frame(commands::TOSERVER_EDIT_NODE, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_EDIT_NODE);
        let decoded: ToServerEditNode = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);

        // Caso borde: contenido vacío (el servidor lo deniega, pero el
        // mensaje debe viajar íntegro).
        let empty = ToServerEditNode {
            pos: lcore::V3S::ZERO,
            content: String::new(),
        };
        let frame = encode_frame(commands::TOSERVER_EDIT_NODE, &empty).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let decoded: ToServerEditNode = decode_message(&payload).expect("decode");
        assert_eq!(decoded, empty);
        assert!(decoded.content.is_empty());
    }

    #[test]
    fn corrupted_edit_node_payload_is_rejected() {
        // Caso borde: payload truncado y payload vacío del mensaje nuevo.
        let frame =
            encode_frame(commands::TOSERVER_EDIT_NODE, &sample_edit_node()).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let err = decode_message::<ToServerEditNode>(&payload[..payload.len() - 1])
            .expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));
        let err = decode_message::<ToServerEditNode>(&[]).expect_err("empty");
        assert!(matches!(err, lcore::Error::Protocol(_)));
    }

    fn sample_server_chat() -> ToServerChatMessage {
        ToServerChatMessage {
            sender: "alice".to_owned(),
            content: "hola, mundo".to_owned(),
        }
    }

    fn sample_client_chat() -> ToClientChatMessage {
        ToClientChatMessage {
            sender: "servidor".to_owned(),
            content: "bienvenida".to_owned(),
        }
    }

    #[test]
    fn toserver_chat_message_round_trip() {
        let msg = sample_server_chat();
        let frame = encode_frame(commands::TOSERVER_CHAT_MESSAGE, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_CHAT_MESSAGE);
        let decoded: ToServerChatMessage = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toclient_chat_message_round_trip() {
        let msg = sample_client_chat();
        let frame = encode_frame(commands::TOCLIENT_CHAT_MESSAGE, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_CHAT_MESSAGE);
        let decoded: ToClientChatMessage = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn chat_message_frame_headers_are_extension_ids_big_endian() {
        // 0x8002 → (0x80, 0x02) y 0x8003 → (0x80, 0x03): el bit alto marca
        // extensión propia, igual que TOSERVER_EDIT_NODE.
        let frame =
            encode_frame(commands::TOSERVER_CHAT_MESSAGE, &sample_server_chat()).expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x02);
        let frame =
            encode_frame(commands::TOCLIENT_CHAT_MESSAGE, &sample_client_chat()).expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x03);
    }

    #[test]
    fn chat_message_empty_content_round_trip() {
        // Caso borde: contenido vacío en ambas direcciones. El servidor
        // (wave-2) puede denegarlo, pero el mensaje debe viajar íntegro.
        let to_server = ToServerChatMessage {
            sender: "alice".to_owned(),
            content: String::new(),
        };
        let frame = encode_frame(commands::TOSERVER_CHAT_MESSAGE, &to_server).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let decoded: ToServerChatMessage = decode_message(&payload).expect("decode");
        assert_eq!(decoded, to_server);
        assert!(decoded.content.is_empty());

        let to_client = ToClientChatMessage {
            sender: String::new(),
            content: String::new(),
        };
        let frame = encode_frame(commands::TOCLIENT_CHAT_MESSAGE, &to_client).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let decoded: ToClientChatMessage = decode_message(&payload).expect("decode");
        assert_eq!(decoded, to_client);
        assert!(decoded.content.is_empty());
    }

    #[test]
    fn chat_message_long_unicode_content_round_trip() {
        // Caso borde: contenido unicode largo, por encima del límite
        // sugerido de 512 bytes UTF-8. El límite LO APLICA lserver
        // (wave-2); el cable de lnet debe transportar el contenido íntegro.
        let long = "✨🌍ñ".repeat(60); // 9 bytes UTF-8 por repetición
        assert!(long.len() > 512, "el caso debe superar el límite sugerido");

        let msg = ToServerChatMessage {
            sender: "alice".to_owned(),
            content: long.clone(),
        };
        let frame = encode_frame(commands::TOSERVER_CHAT_MESSAGE, &msg).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let decoded: ToServerChatMessage = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
        assert_eq!(decoded.content.len(), long.len());

        let msg = ToClientChatMessage {
            sender: "servidor".to_owned(),
            content: long,
        };
        let frame = encode_frame(commands::TOCLIENT_CHAT_MESSAGE, &msg).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let decoded: ToClientChatMessage = decode_message(&payload).expect("decode");
        assert_eq!(decoded.content.len(), msg.content.len());
    }

    #[test]
    fn corrupted_chat_message_payload_is_rejected() {
        // Caso borde: payload truncado y payload vacío en ambas direcciones.
        let frame =
            encode_frame(commands::TOSERVER_CHAT_MESSAGE, &sample_server_chat()).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let err = decode_message::<ToServerChatMessage>(&payload[..payload.len() - 1])
            .expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));
        let err = decode_message::<ToServerChatMessage>(&[]).expect_err("empty");
        assert!(matches!(err, lcore::Error::Protocol(_)));

        let frame =
            encode_frame(commands::TOCLIENT_CHAT_MESSAGE, &sample_client_chat()).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let err = decode_message::<ToClientChatMessage>(&payload[..payload.len() - 1])
            .expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));
    }

    fn sample_login() -> ToServerLogin {
        ToServerLogin {
            username: "alice".to_owned(),
            password: "s3cret!".to_owned(),
        }
    }

    fn sample_login_ok() -> ToClientLoginOk {
        ToClientLoginOk {
            username: "alice".to_owned(),
        }
    }

    #[test]
    fn toserver_login_round_trip() {
        let msg = sample_login();
        let frame = encode_frame(commands::TOSERVER_LOGIN, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_LOGIN);
        let decoded: ToServerLogin = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toclient_login_ok_round_trip() {
        let msg = sample_login_ok();
        let frame = encode_frame(commands::TOCLIENT_LOGIN_OK, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_LOGIN_OK);
        let decoded: ToClientLoginOk = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn login_frame_headers_are_extension_ids_big_endian() {
        // 0x8004 → (0x80, 0x04) y 0x8005 → (0x80, 0x05): el bit alto marca
        // extensión propia, igual que los comandos de las fases 4-5.
        let frame = encode_frame(commands::TOSERVER_LOGIN, &sample_login()).expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x04);
        let frame = encode_frame(commands::TOCLIENT_LOGIN_OK, &sample_login_ok()).expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x05);
    }

    #[test]
    fn toclient_time_of_day_round_trip() {
        // Valores representativos del ciclo: medianoche, cuartos, mediodía
        // y fin de día.
        for time in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
            let msg = ToClientTimeOfDay { time };
            let frame = encode_frame(commands::TOCLIENT_TIME_OF_DAY, &msg).expect("encode");
            let (cmd, payload) = decode_frame(&frame).expect("decode frame");
            assert_eq!(cmd, commands::TOCLIENT_TIME_OF_DAY);
            let decoded: ToClientTimeOfDay = decode_message(&payload).expect("decode");
            assert_eq!(decoded.time, time);
        }
    }

    #[test]
    fn time_of_day_frame_header_is_extension_id_big_endian_and_f32_survives() {
        // 0x8006 → (0x80, 0x06).
        let msg = ToClientTimeOfDay { time: 0.5 };
        let frame = encode_frame(commands::TOCLIENT_TIME_OF_DAY, &msg).expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x06);

        // Caso borde: el cable bincode transporta cualquier f32 (fuera del
        // rango 0..=1 que emite el servidor); el receptor normaliza.
        let extreme = ToClientTimeOfDay {
            time: f32::from_bits(0x7F7F_FFFF),
        };
        let frame = encode_frame(commands::TOCLIENT_TIME_OF_DAY, &extreme).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let decoded: ToClientTimeOfDay = decode_message(&payload).expect("decode");
        assert_eq!(decoded.time, extreme.time);
    }

    #[test]
    fn corrupted_login_and_time_of_day_payloads_are_rejected() {
        // Caso borde: payload truncado y vacío en los tres mensajes nuevos.
        let frame = encode_frame(commands::TOSERVER_LOGIN, &sample_login()).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let err =
            decode_message::<ToServerLogin>(&payload[..payload.len() - 1]).expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));
        let err = decode_message::<ToServerLogin>(&[]).expect_err("empty");
        assert!(matches!(err, lcore::Error::Protocol(_)));

        let frame = encode_frame(commands::TOCLIENT_LOGIN_OK, &sample_login_ok()).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let err = decode_message::<ToClientLoginOk>(&payload[..1]).expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));

        // f32 son 4 bytes: un payload de 3 está truncado.
        let msg = ToClientTimeOfDay { time: 0.5 };
        let frame = encode_frame(commands::TOCLIENT_TIME_OF_DAY, &msg).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let err = decode_message::<ToClientTimeOfDay>(&payload[..3]).expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));
    }

    // ---------------------------------------------------------------------
    // Ola 3 + gameplay: cable de inventario/crafteo
    // ---------------------------------------------------------------------

    fn sample_inventory() -> ToClientInventory {
        ToClientInventory {
            entries: vec![
                ToClientInventoryEntry {
                    list: "main".to_owned(),
                    slot: 0,
                    item: "default:wood".to_owned(),
                    count: 6,
                },
                ToClientInventoryEntry {
                    list: "craft".to_owned(),
                    slot: 4,
                    item: "default:wood".to_owned(),
                    count: 1,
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

    fn sample_inventory_move() -> ToServerInventoryMove {
        ToServerInventoryMove {
            from_list: "main".to_owned(),
            from_slot: 0,
            to_list: "craft".to_owned(),
            to_slot: 4,
            count: 1,
        }
    }

    #[test]
    fn toclient_inventory_round_trip() {
        let msg = sample_inventory();
        let frame = encode_frame(commands::TOCLIENT_INVENTORY, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_INVENTORY);
        let decoded: ToClientInventory = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn toclient_inventory_empty_entries_round_trip() {
        // Caso borde: inventario vacío (el snapshot CONFIRMA "nada que
        // mostrar"; no es un mensaje ausente).
        let msg = ToClientInventory {
            entries: Vec::new(),
        };
        let frame = encode_frame(commands::TOCLIENT_INVENTORY, &msg).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let decoded: ToClientInventory = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
        assert!(decoded.entries.is_empty());
    }

    #[test]
    fn toserver_inventory_move_round_trip() {
        let msg = sample_inventory_move();
        let frame = encode_frame(commands::TOSERVER_INVENTORY_MOVE, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_INVENTORY_MOVE);
        let decoded: ToServerInventoryMove = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn inventory_move_round_trip_at_bounds() {
        // Caso borde: slots y counts en los extremos de u16 y nombres de
        // lista/item con unicode (el cable los transporta íntegros; la
        // validación de rangos/nombres es del servidor).
        let msg = ToServerInventoryMove {
            from_list: "maín".to_owned(),
            from_slot: u16::MAX,
            to_list: "craftresult".to_owned(),
            to_slot: 0,
            count: u16::MAX,
        };
        let frame = encode_frame(commands::TOSERVER_INVENTORY_MOVE, &msg).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let decoded: ToServerInventoryMove = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);

        // Caso borde: entries con item unicode y slot en el extremo.
        let msg = ToClientInventory {
            entries: vec![ToClientInventoryEntry {
                list: "craft".to_owned(),
                slot: u16::MAX,
                item: "✨:madera🌍".to_owned(),
                count: u16::MAX,
            }],
        };
        let frame = encode_frame(commands::TOCLIENT_INVENTORY, &msg).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let decoded: ToClientInventory = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn empty_payload_requests_round_trip() {
        // Los dos comandos de payload unitario (crafteo y request de
        // snapshot) serializan a payload BINCODE VACÍO y decodifican de
        // payload vacío (structs unitarios: 0 bytes en ambos sentidos).
        let craft = ToServerCraftRequest;
        let frame = encode_frame(commands::TOSERVER_CRAFT_REQUEST, &craft).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_CRAFT_REQUEST);
        assert!(
            payload.is_empty(),
            "el payload bincode de un struct unitario debe estar vacío"
        );
        let decoded: ToServerCraftRequest = decode_message(&payload).expect("decode");
        assert_eq!(decoded, craft);

        let request = ToServerInventoryRequest;
        let frame = encode_frame(commands::TOSERVER_INVENTORY_REQUEST, &request).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOSERVER_INVENTORY_REQUEST);
        assert!(payload.is_empty());
        let decoded: ToServerInventoryRequest = decode_message(&payload).expect("decode");
        assert_eq!(decoded, request);
    }

    #[test]
    fn inventory_frame_headers_are_extension_ids_big_endian() {
        // 0x8007 → (0x80, 0x07), 0x8008 → (0x80, 0x08), 0x8009 →
        // (0x80, 0x09) y 0x800A → (0x80, 0x0A): el bit alto marca extensión
        // propia, igual que los comandos de las fases 4-6.
        let frame =
            encode_frame(commands::TOCLIENT_INVENTORY, &sample_inventory()).expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x07);

        let frame = encode_frame(commands::TOSERVER_INVENTORY_MOVE, &sample_inventory_move())
            .expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x08);

        let frame =
            encode_frame(commands::TOSERVER_CRAFT_REQUEST, &ToServerCraftRequest).expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x09);

        let frame = encode_frame(
            commands::TOSERVER_INVENTORY_REQUEST,
            &ToServerInventoryRequest,
        )
        .expect("encode");
        assert_eq!(frame[0], 0x80);
        assert_eq!(frame[1], 0x0A);
    }

    #[test]
    fn corrupted_inventory_and_move_payloads_are_rejected() {
        // Caso borde: payload truncado y vacío de los mensajes con campos
        // (los de payload unitario NO aplican: el vacío es su forma válida,
        // testeado arriba).
        let frame =
            encode_frame(commands::TOCLIENT_INVENTORY, &sample_inventory()).expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let err = decode_message::<ToClientInventory>(&payload[..payload.len() - 1])
            .expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));
        let err = decode_message::<ToClientInventory>(&[]).expect_err("empty");
        assert!(matches!(err, lcore::Error::Protocol(_)));

        let frame = encode_frame(commands::TOSERVER_INVENTORY_MOVE, &sample_inventory_move())
            .expect("encode");
        let (_, payload) = decode_frame(&frame).expect("decode frame");
        let err = decode_message::<ToServerInventoryMove>(&payload[..payload.len() - 1])
            .expect_err("truncated");
        assert!(matches!(err, lcore::Error::Protocol(_)));
        let err = decode_message::<ToServerInventoryMove>(&[]).expect_err("empty");
        assert!(matches!(err, lcore::Error::Protocol(_)));
    }
}
