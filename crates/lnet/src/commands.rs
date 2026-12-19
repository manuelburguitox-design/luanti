//! Ids de comando del protocolo de red de Luanti (fase 1: handshake;
//! fase 2: transferencia de bloques; fase 3: `INIT2`/aceptación de auth;
//! fase 4: edición de nodos; fase 5: chat cliente↔servidor; fase 6: login
//! de jugadores y hora del día), con los comandos del rango de extensión
//! propio [`EXTENSION_BASE`].
//!
//! # Fuentes
//!
//! El `doc/protocol.txt` de este repositorio (borrador de 2011) solo describe
//! la capa MTP/UDP y no define ids de comando. Los ids se verificaron contra
//! `src/network/networkprotocol.h` del Luanti upstream (enums
//! `ToServerCommand` y `ToClientCommand`), tags `5.7.0` y `master`, que
//! coinciden en los mensajes de abajo; cada constante cita su fuente.
//!
//! # Ids por dirección
//!
//! El protocolo usa dos espacios de ids independientes: cliente→servidor
//! (`TOSERVER_*`) y servidor→cliente (`TOCLIENT_*`). El mismo valor numérico
//! puede existir en ambos espacios (`0x02` es a la vez `TOSERVER_INIT` y
//! `TOCLIENT_HELLO`), por lo que [`command_name`] devuelve un nombre
//! combinado para el id ambiguo.
//!
//! # Historia (legacy)
//!
//! Antes de la versión de protocolo 25 (changelog en el
//! `networkprotocol.h` upstream) los ids eran otros y hoy están obsoletos
//! ("Obsolete"): `TOSERVER_INIT` y `TOCLIENT_INIT` = `0x10`,
//! `TOCLIENT_ACCESS_DENIED` = `0x35`. En el protocolo actual,
//! `TOCLIENT_INIT` fue reemplazado por `TOCLIENT_HELLO`.
//!
//! # Keepalive
//!
//! El Luanti upstream (5.7.0 y `master`) no define ningún comando KEEPALIVE:
//! la confiabilidad la da la capa MTP (paquetes confiables con reenvío por
//! `seqnum`; véase `doc/protocol.txt`). Por eso aquí no hay keepalive.
//!
//! # Rechazo de autenticación (fase 3)
//!
//! El enum `ToClientCommand` upstream (5.7.0 y `master`, consultados el
//! 2026-12-17) NO define `TOCLIENT_AUTH_REJECT`: no existe ningún comando
//! dedicado para rechazar la auth. El upstream rechaza con
//! [`TOCLIENT_ACCESS_DENIED`] (`0x0A`) y un código del enum `AccessDeniedCode`
//! (constantes `SERVER_ACCESSDENIED_*` en [`crate::messages`]): p. ej.
//! `WRONG_PASSWORD` si la verificación SRP falla y `UNEXPECTED_DATA` si el
//! cliente usa un mecanismo no permitido (ver `Server::handleCommand_SrpBytesA`
//! / `handleCommand_SrpBytesM` / `handleCommand_FirstSrp` en
//! `src/network/serverpackethandler.cpp`). El subset fase 3 rechaza así los
//! mecanismos de auth distintos de `AUTH_MECHANISM_NONE`.
//!
//! # Edición de nodos y rango de extensión propio (fase 4)
//!
//! Verificado el 2026-12-17 en `src/network/networkprotocol.h` upstream
//! (enums `ToServerCommand`/`ToClientCommand`, tag `master` y tag `5.7.0`):
//! el protocolo upstream NO define un comando simple de "colocar/cavar un
//! nodo" cliente→servidor. En `master` las acciones del jugador sobre nodos
//! viajan en `TOSERVER_INTERACT` (`0x39`, enum `InteractAction`), acopladas
//! al estado del jugador (un `PointedThing` serializado, posición/velocidad,
//! item en mano, fov y rango de dibujo) y resueltas por los Lua del `builtin`
//! del servidor; en 5.7.0 existieron comandos directos
//! (`TOSERVER_ADDNODE`/`TOSERVER_REMOVENODE`/`TOSERVER_ADDNODE_FROM_INVENTORY`)
//! pero están marcados "Obsolete" y desaparecieron por completo de `master`.
//! Por eso la fase 4 define un subset propio Rust↔Rust en un rango de
//! extensión con el bit alto a 1 ([`EXTENSION_BASE`]), garantizado libre de
//! colisiones con upstream (cuyo id máximo es `0x65`). El primer comando de
//! extensión es [`TOSERVER_EDIT_NODE`]; la difusión del cambio reutiliza los
//! mensajes de fase 2 [`TOCLIENT_ADDNODE`] (`0x21`) y [`TOCLIENT_REMOVENODE`]
//! (`0x22`), sin duplicarlos.
//!
//! # Chat cliente↔servidor y rango de extensión (fase 5)
//!
//! Verificado el 2026-12-17 en `src/network/networkprotocol.h` upstream
//! (tag `master` y tag `5.7.0`): el protocolo upstream **SÍ** define comandos
//! de chat:
//!
//! * `TOSERVER_CHAT_MESSAGE = 0x32` (cliente → servidor), en ambas tags:
//!   `u16 length` + `wstring message`. **Sin campo de remitente**: el emisor
//!   es la conexión autenticada implícitamente.
//! * `TOCLIENT_CHAT_MESSAGE = 0x2F` (servidor → cliente). En `master`:
//!   `u8 version (=1)`, `u8 message_type`, `u16 + wstring sendername`
//!   (comentado "empty, unused"), `u16 + wstring message` (comentado
//!   "includes the player name") y `u64 unix timestamp`. En 5.7.0:
//!   `u8 version`, `u8 message_type`, `u16 sendername length`,
//!   `wstring sendername`, `u16 length`, `wstring message`; además existía
//!   el obsoleto `TOCLIENT_CHAT_MESSAGE_OLD = 0x30`.
//!
//! Aun existiendo, su cable NO es reutilizable limpio para el subset de la
//! fase 5:
//!
//! * El subset fase 5 lleva remitente explícito (`sender`) en ambas
//!   direcciones; upstream no lo tiene (cliente: conexión implícita;
//!   servidor: el nombre del jugador va incrustado en el texto del mensaje y
//!   el campo `sendername` de `master` está marcado "empty, unused"), y
//!   añade maquinaria `version`/`message_type`/timestamp que el subset no
//!   modela.
//! * El texto upstream viaja como `wstring` (cadena ancha, acotada por
//!   `WIDE_STRING_MAX_LEN = 0xFFFF`; ver `src/util/serialize.h`), no como
//!   `String` UTF-8 de bincode.
//! * Este framing es bincode Rust↔Rust desde la fase 1 (la compatibilidad de
//!   cable con el motor C++ es fase 6 según `NOTES.md`), de modo que
//!   reutilizar los ids upstream (`0x32`/`0x2F`) con un payload distinto
//!   sugeriría una compatibilidad de wire que no existe.
//!
//! Por eso la fase 5 sigue el precedente de [`TOSERVER_EDIT_NODE`] y define
//! el chat en el rango de extensión propio: [`TOSERVER_CHAT_MESSAGE`]
//! (`0x8002`) y [`TOCLIENT_CHAT_MESSAGE`] (`0x8003`). Los nombres coinciden
//! con los comandos upstream pero los ids NO: no hay colisión de ids
//! (testeado en `extension_ids_do_not_collide_with_upstream`, cuya lista
//! incluye `0x2F`, `0x30` y `0x32` de upstream).
//!
//! # Inventario y crafteo por cable (ola 3 + gameplay)
//!
//! Verificado el 2026-12-18 en `src/network/networkprotocol.h` upstream
//! (tag `master`) y en `src/inventorymanager.h` (tag `master`):
//!
//! * `TOCLIENT_INVENTORY = 0x27` (servidor → cliente) SÍ existe upstream,
//!   pero su cable es `<long string> serialized inventory` + `bool
//!   skip_wield_anim`: el inventario C++ serializado (formato propio de
//!   `src/inventory.cpp`), ilegible para un cliente que no implemente ese
//!   serializador.
//! * `TOSERVER_INVENTORY_ACTION = 0x31` (cliente → servidor) existe y lleva
//!   un `InventoryAction` serializado (ver `src/inventorymanager.h`:
//!   `IMoveAction`/`IDropAction`/`ICraftAction` con `from_inv`/`from_list`/
//!   `from_i`/`to_inv`/`to_list`/`to_i` + `u16 count`, donde "count=0 means
//!   everything"); el crafteo upstream viaja TAMBIÉN por ahí
//!   (`ICraftAction`), no hay un comando dedicado. La serialización es la de
//!   `InventoryAction::deSerialize` (texto C++), incompatible con bincode.
//!
//! Mismo precedente que el chat (y la edición de nodos): ids del rango de
//! extensión propio con los nombres conceptuales de upstream, cable
//! bincode Rust↔Rust. Este subset define [`TOCLIENT_INVENTORY`] (`0x8007`,
//! snapshot en entradas planas), [`TOSERVER_INVENTORY_MOVE`] (`0x8008`),
//! [`TOSERVER_CRAFT_REQUEST`] (`0x8009`, dedicado —upstream lo funde en
//! `INVENTORY_ACTION`—) y [`TOSERVER_INVENTORY_REQUEST`] (`0x800A`,
//! bajo demanda —upstream no tiene comando de "manda mi inventario"—).

/// `TOSERVER_INIT` — primer paquete que envía el cliente tras conectar
/// (cliente → servidor).
///
/// Id verificado en `src/network/networkprotocol.h` upstream, enum
/// `ToServerCommand`: `TOSERVER_INIT = 0x02` (Luanti 5.7.0; idéntico en
/// `master`). Payload: [`crate::ToServerInit`].
pub const TOSERVER_INIT: u16 = 0x02;

/// `TOCLIENT_HELLO` — respuesta del servidor a `TOSERVER_INIT`
/// (servidor → cliente).
///
/// Id verificado en `src/network/networkprotocol.h` upstream, enum
/// `ToClientCommand`: `TOCLIENT_HELLO = 0x02` (Luanti 5.7.0; idéntico en
/// `master`). Sucesor del obsoleto `TOCLIENT_INIT` (id `0x10`, "Obsolete").
/// Payload: [`crate::ToClientHello`].
pub const TOCLIENT_HELLO: u16 = 0x02;

/// `TOCLIENT_AUTH_ACCEPT` — el servidor acepta la autenticación del cliente
/// (servidor → cliente).
///
/// Id verificado en `src/network/networkprotocol.h` upstream, enum
/// `ToClientCommand`: `TOCLIENT_AUTH_ACCEPT = 0x03` (Luanti 5.7.0 y
/// `master`, consultados el 2026-12-17; el changelog del propio header lo
/// añade en la versión de protocolo 25). El writer upstream es
/// `Server::acceptAuth` (`src/server.cpp`) y el reader es
/// `Client::handleCommand_AuthAccept` (`src/network/clientpackethandler.cpp`),
/// que responde con [`TOSERVER_INIT2`]. Payload: [`crate::ToClientAuthAccept`].
///
/// **No existe `TOCLIENT_AUTH_REJECT` upstream**: ni el enum `ToClientCommand`
/// de 5.7.0 ni el de `master` definen ese comando (verificado el 2026-12-17).
/// El upstream rechaza la autenticación con [`TOCLIENT_ACCESS_DENIED`] (`0x0A`)
/// y un código del enum `AccessDeniedCode`: p. ej.
/// [`crate::SERVER_ACCESSDENIED_WRONG_PASSWORD`] si la verificación SRP falla
/// y [`crate::SERVER_ACCESSDENIED_UNEXPECTED_DATA`] si el cliente intenta un
/// mecanismo no permitido o manda datos inesperados (ver
/// `Server::handleCommand_FirstSrp` / `handleCommand_SrpBytesA` /
/// `handleCommand_SrpBytesM` en `src/network/serverpackethandler.cpp`). El
/// subset fase 3 de `lserver` debe rechazar con [`TOCLIENT_ACCESS_DENIED`]
/// cualquier mecanismo de auth distinto de [`crate::AUTH_MECHANISM_NONE`].
pub const TOCLIENT_AUTH_ACCEPT: u16 = 0x03;

/// `TOSERVER_INIT2` — ACK del cliente tras [`TOCLIENT_AUTH_ACCEPT`]
/// (cliente → servidor).
///
/// Id verificado en `src/network/networkprotocol.h` upstream, enum
/// `ToServerCommand`: `TOSERVER_INIT2 = 0x11` (Luanti 5.7.0 y `master`,
/// consultados el 2026-12-17). El header upstream lo describe como "Sent as
/// an ACK for TOCLIENT_AUTH_ACCEPT. After this, the server can send data."
/// (el comentario de 5.7.0 decía "ACK for TOCLIENT_INIT"). Payload:
/// [`crate::ToServerInit2`].
pub const TOSERVER_INIT2: u16 = 0x11;

/// `TOCLIENT_ACCESS_DENIED` — el servidor rechaza la conexión
/// (servidor → cliente).
///
/// Id verificado en `src/network/networkprotocol.h` upstream, enum
/// `ToClientCommand`: `TOCLIENT_ACCESS_DENIED = 0x0A` (Luanti 5.7.0;
/// idéntico en `master`). Payload: [`crate::ToClientAccessDenied`].
///
/// También transporta el rechazo de autenticación: upstream NO define un
/// comando `TOCLIENT_AUTH_REJECT` dedicado (ver [`TOCLIENT_AUTH_ACCEPT`]).
pub const TOCLIENT_ACCESS_DENIED: u16 = 0x0A;

/// `TOCLIENT_BLOCKDATA` — transferencia de un MapBlock completo
/// (servidor → cliente).
///
/// Id verificado en `src/network/networkprotocol.h` upstream, enum
/// `ToClientCommand`: `TOCLIENT_BLOCKDATA = 0x20` (Luanti 5.7.0 y
/// `master`, consultados el 2026-12-17; en 5.7.0 aparece comentado
/// `//TODO: Multiple blocks`). Payload del wire upstream: `v3s16
/// position` + `serialized MapBlock`. Payload: [`crate::ToClientBlockData`].
pub const TOCLIENT_BLOCKDATA: u16 = 0x20;

/// `TOCLIENT_ADDNODE` — actualización de un único nodo
/// (servidor → cliente).
///
/// Id verificado en `src/network/networkprotocol.h` upstream, enum
/// `ToClientCommand`: `TOCLIENT_ADDNODE = 0x21` (Luanti 5.7.0 y
/// `master`, consultados el 2026-12-17). **Nota de nombre**: upstream lo
/// llama `TOCLIENT_ADDNODE` (sin guion bajo entre "ADD" y "NODE");
/// `NOTES.md` lo refería como `TOCLIENT_ADD_NODE`, pero manda la fuente
/// upstream (`AGENTS.md` §4). Payload del wire upstream: `v3s16 position`,
/// `serialized mapnode` y `u8 keep_metadata`. Payload:
/// [`crate::ToClientAddNode`].
pub const TOCLIENT_ADDNODE: u16 = 0x21;

/// `TOCLIENT_REMOVENODE` — eliminación de un único nodo
/// (servidor → cliente).
///
/// Id verificado en `src/network/networkprotocol.h` upstream, enum
/// `ToClientCommand`: `TOCLIENT_REMOVENODE = 0x22` (Luanti 5.7.0 y
/// `master`, consultados el 2026-12-17). **Nota de nombre**: upstream lo
/// llama `TOCLIENT_REMOVENODE` (sin guion bajo entre "REMOVE" y "NODE");
/// `NOTES.md` lo refería como `TOCLIENT_REMOVE_NODE`, pero manda la fuente
/// upstream (`AGENTS.md` §4). Payload del wire upstream: `v3s16 position`.
/// Payload: [`crate::ToClientRemoveNode`].
pub const TOCLIENT_REMOVENODE: u16 = 0x22;

// ---------------------------------------------------------------------------
// Fase 4: edición de nodos — subset propio Rust↔Rust (rango de extensión)
// ---------------------------------------------------------------------------
//
// El upstream NO define un comando simple de colocación/cavado de nodos
// (verificado el 2026-12-17 en `src/network/networkprotocol.h`, tag `master`
// y tag `5.7.0`): las acciones de jugador viajan en `TOSERVER_INTERACT`
// (`0x39`), acopladas al estado del jugador (`PointedThing`, posición, item,
// fov, rango) y resueltas por los Lua del `builtin` del servidor; los
// antiguos comandos directos `TOSERVER_ADDNODE`/`TOSERVER_REMOVENODE` (`0x21`/
// `0x22` en 5.7.0) están marcados "Obsolete" y no existen en `master`. La
// difusión de cambios sí existe y se reutiliza: [`TOCLIENT_ADDNODE`] (`0x21`)
// y [`TOCLIENT_REMOVENODE`] (`0x22`), fase 2.

/// Base del espacio de ids de comandos de extensión propios (Rust↔Rust).
///
/// Los ids `0x8000..=0xFFFF` (bit alto a 1) quedan reservados para comandos
/// propios de esta reimplementación. **Ningún id upstream los usa**: en
/// `src/network/networkprotocol.h` (tag `master` y tag `5.7.0`, consultados
/// el 2026-12-17) los enums `ToServerCommand`/`ToClientCommand` crecen de
/// forma secuencial y su máximo es `TOSERVER_NUM_MSG_TYPES = 0x54` /
/// `TOCLIENT_NUM_MSG_TYPES = 0x65` (`0x64` en 5.7.0), muy por debajo de
/// `0x8000`; además upstream añade comandos nuevos de forma consecutiva
/// desde esos centinelas, así que el rango alto se mantiene estable en el
/// tiempo (sin colisión posible con las versiones futuras de Luanti).
///
/// El bit alto además auto-documenta el cable: un id con
/// `cmd & 0x8000 != 0` es una extensión propia, no un comando del protocolo
/// Luanti, lo que facilita depurar logs y tráfico desconocido.
pub const EXTENSION_BASE: u16 = 0x8000;

/// `TOSERVER_EDIT_NODE` — petición de edición de un único nodo
/// (cliente → servidor). Subset propio de la fase 4.
///
/// Id de extensión: [`EXTENSION_BASE`] + 1. **No existe en el Luanti
/// upstream** (verificación completa en el módulo: no hay comando simple de
/// colocación/cavado; `TOSERVER_INTERACT` va acoplado al estado del
/// jugador). Payload: [`crate::ToServerEditNode`].
///
/// Semántica: "poner el contenido `content` en la posición absoluta `pos`".
/// El servidor (fase 4) resuelve el nombre contra su registro de contenidos,
/// valida (contenido registrado, rango, permisos), aplica el cambio al `Map`
/// y difunde el resultado reutilizando los mensajes de fase 2
/// [`TOCLIENT_ADDNODE`] (`0x21`) o [`TOCLIENT_REMOVENODE`] (`0x22`).
///
/// **Denegaciones (decisión documentada)**: si el servidor deniega la
/// edición NO envía ningún mensaje al cliente; la denegación se loguea en el
/// servidor (`tracing`). Es el subset más simple y espeja el comportamiento
/// upstream, donde una acción fallida es silenciosa para el cliente (el
/// servidor simplemente no difunde el cambio) y tampoco existe ningún
/// comando "edición denegada".
pub const TOSERVER_EDIT_NODE: u16 = EXTENSION_BASE + 1;

/// `TOSERVER_CHAT_MESSAGE` — mensaje de chat del cliente al servidor
/// (cliente → servidor). Subset propio de la fase 5, gateado por el ajuste
/// `chat.enabled` (toda feature nueva es opt-in por defecto; el gate lo
/// aplica `lserver` en wave-2 — `lnet` es solo el mecanismo de cable).
///
/// Id de extensión: [`EXTENSION_BASE`] + 2. El upstream SÍ define un comando
/// con este nombre (`TOSERVER_CHAT_MESSAGE = 0x32`, verificado el
/// 2026-12-17 en `src/network/networkprotocol.h`, tags `master` y `5.7.0`),
/// pero su cable —`u16 length` + `wstring message`, sin remitente explícito—
/// no coincide con el subset `{ sender, content }` de la fase 5 y este
/// framing es bincode Rust↔Rust; verificación completa en la sección "Chat"
/// de la documentación del módulo. Payload: [`crate::ToServerChatMessage`].
///
/// Semántica: el cliente envía el contenido (texto plano UTF-8) con el
/// nombre del emisor. La validación la aplica `lserver` (wave-2): longitud
/// del contenido (límite sugerido y documentado: 512 bytes UTF-8) y
/// autenticidad del emisor (debe coincidir con el jugador autenticado de la
/// conexión). Las denegaciones son silenciosas para el cliente y se loguean
/// en el servidor (espeja la política de [`TOSERVER_EDIT_NODE`]).
pub const TOSERVER_CHAT_MESSAGE: u16 = EXTENSION_BASE + 2;

/// `TOCLIENT_CHAT_MESSAGE` — mensaje de chat del servidor al cliente
/// (servidor → cliente). Subset propio de la fase 5, gateado por el ajuste
/// `chat.enabled` (ver [`TOSERVER_CHAT_MESSAGE`]).
///
/// Id de extensión: [`EXTENSION_BASE`] + 3. El upstream SÍ define un comando
/// con este nombre (`TOCLIENT_CHAT_MESSAGE = 0x2F`; en `master`: `u8 version
/// (=1)`, `u8 message_type`, `u16 + wstring sendername` marcado "empty,
/// unused", `u16 + wstring message` que "includes the player name" y
/// `u64 unix timestamp`; en 5.7.0 existía además el obsoleto
/// `TOCLIENT_CHAT_MESSAGE_OLD = 0x30`), pero su cable no coincide con el
/// subset `{ sender, content }` de la fase 5; verificación completa en la
/// sección "Chat" de la documentación del módulo. Payload:
/// [`crate::ToClientChatMessage`].
///
/// Semántica: el servidor difunde el mensaje a los clientes (incluidos los
/// `Chat` encolados por mods, que en fase 4 solo se logueaban). El contenido
/// ya viene validado/formateado por el servidor (wave-2).
pub const TOCLIENT_CHAT_MESSAGE: u16 = EXTENSION_BASE + 3;

// ---------------------------------------------------------------------------
// Fase 6 (ola 2): login de jugadores y hora del día — rango de extensión
// ---------------------------------------------------------------------------
//
// La autenticación upstream es SRP-6a (handlers `Server::handleCommand_FirstSrp`
// / `handleCommand_SrpBytesA` / `handleCommand_SrpBytesM` en
// `src/network/serverpackethandler.cpp`; la contraseña NUNCA viaja en claro
// por la red). SRP-6a completo + TLS es fase 7 (ver `NOTES.md`). El subset de
// la ola 2 usa un login propio de extensión (`TOSERVER_LOGIN`) con la
// contraseña en claro sobre TCP — decisión honesta y documentada, gateada por
// `auth.enabled` (default `false`): en reposo `lauth` hashea con
// `sha256(salt||password)`, pero EN LA RED el password viaja en claro hasta que
// la fase 7 añada SRP-6a/TLS. No activar `auth.enabled` en redes no confiables.

/// `TOSERVER_LOGIN` — inicio de sesión de un jugador tras el handshake
/// (cliente → servidor). Subset propio Rust↔Rust de la fase 6 (ola 2),
/// gateado por el ajuste `auth.enabled` (default `false`; el gate lo aplica
/// `lserver`).
///
/// Id de extensión: [`EXTENSION_BASE`] + 4. **No existe en el Luanti
/// upstream**: la auth upstream es SRP-6a (ver la sección de arriba; los
/// comandos SRP tienen sus propios ids upstream y este subset no los
/// implementa). Payload: [`crate::ToServerLogin`].
///
/// Flujo (lo implementa `lserver` en la ola 2): el cliente completa el
/// handshake de fases 1-3 (`TOSERVER_INIT` → `TOCLIENT_HELLO` →
/// `TOCLIENT_AUTH_ACCEPT` → `TOSERVER_INIT2`) y a continuación, SOLO si
/// `auth.enabled = true`, envía [`TOSERVER_LOGIN`]. El servidor verifica las
/// credenciales contra `lauth::AuthManager`:
///
/// * Éxito → [`TOCLIENT_LOGIN_OK`] (`0x8005`) y la conexión queda
///   autorizada (edición/chat permitidos).
/// * Fallo → [`TOCLIENT_ACCESS_DENIED`] (`0x0A`) con el código
///   [`crate::SERVER_ACCESSDENIED_WRONG_PASSWORD`] (semántica upstream: es el
///   código que usa upstream cuando falla la verificación SRP) y cierre de la
///   conexión.
///
/// Simplificación documentada (fase 7 la elimina): si el `username` es
/// desconocido, `lserver` lo REGISTRA automáticamente en el primer login
/// (upstream tiene un flujo de registro explícito separado). Con
/// `auth.enabled = false` el flujo de fases 1-3 es idéntico a las fases
/// previas: no se espera este mensaje.
pub const TOSERVER_LOGIN: u16 = EXTENSION_BASE + 4;

/// `TOCLIENT_LOGIN_OK` — el servidor acepta el login del jugador
/// (servidor → cliente). Subset propio de la fase 6 (ola 2); respuesta a
/// [`TOSERVER_LOGIN`] cuando `auth.enabled = true`.
///
/// Id de extensión: [`EXTENSION_BASE`] + 5. Upstream NO tiene un comando
/// equivalente dedicado: tras el éxito de SRP-6a el servidor sigue con la
/// sesión (formspec/media, etc.) sin un "login OK" explícito. Este subset
/// hace explícita la aceptación con el nombre de usuario autenticado. Payload:
/// [`crate::ToClientLoginOk`]. El rechazo es [`TOCLIENT_ACCESS_DENIED`] (`0x0A`)
/// con [`crate::SERVER_ACCESSDENIED_WRONG_PASSWORD`] (no existe un
/// "login rechazado" dedicado, espejando que upstream no define
/// `TOCLIENT_AUTH_REJECT`).
pub const TOCLIENT_LOGIN_OK: u16 = EXTENSION_BASE + 5;

/// `TOCLIENT_TIME_OF_DAY` — hora del mundo, difundida por el servidor
/// (servidor → cliente). Subset propio de la fase 6 (ola 2), gateado por el
/// ajuste `daynight.enabled` (default `false`; el gate lo aplica `lserver`,
/// que avanza su `llight::DayNightCycle` en el loop de tick).
///
/// Id de extensión: [`EXTENSION_BASE`] + 6. Upstream SÍ define un comando con
/// este nombre: `TOCLIENT_TIME_OF_DAY = 0x29` (verificado el 2026-12-17 en
/// `src/network/networkprotocol.h`, enum `ToClientCommand`, tag `master`). Su
/// cable upstream viaja como `u16` (un día = 24000 unidades de tiempo, ver el
/// análisis de `src/util/daynightratio.h` documentado en `llight::daynight`);
/// este subset bincode lleva `f32` en `0..=1` (`1.0` = un día completo,
/// `0.5` = mediodía, igual que `DayNightCycle::time`), de modo que reutilizar
/// el id upstream sugeriría una compatibilidad de wire que no existe (mismo
/// precedente y razón que el chat de la fase 5). La conversión a ids/cable
/// upstream es fase 7. Payload: [`crate::ToClientTimeOfDay`].
pub const TOCLIENT_TIME_OF_DAY: u16 = EXTENSION_BASE + 6;

// ---------------------------------------------------------------------------
// Ola 3 + gameplay: cable de inventario/crafteo — rango de extensión
// ---------------------------------------------------------------------------
//
// Verificación upstream completa en la sección "Inventario y crafteo por
// cable" de la documentación del módulo: `TOCLIENT_INVENTORY = 0x27` y
// `TOSERVER_INVENTORY_ACTION = 0x31` existen upstream pero con cable C++
// serializado incompatible; este subset usa el rango de extensión con
// nombres conceptuales homólogos. Sin gates de settings nuevos (decisión
// documentada): estos comandos son MECANISMO DE CABLE; el acceso lo gatean
// el login y la identidad de la conexión (un cliente solo opera su propio
// inventario —el patrón del chat de la ola 2).

/// `TOCLIENT_INVENTORY` — snapshot del inventario del jugador
/// (servidor → cliente). Subset propio de la ola 3 + gameplay.
///
/// Id de extensión: [`EXTENSION_BASE`] + 7. Upstream SÍ define un comando
/// con este nombre (`TOCLIENT_INVENTORY = 0x27`, verificado el 2026-12-18
/// en `src/network/networkprotocol.h`, tag `master`), pero su cable es
/// `<long string> serialized inventory` + `bool skip_wield_anim` (el
/// inventario C++ serializado, formato de `src/inventory.cpp`), incompatible
/// con el bincode de este framing; reutilizar el id sugeriría una
/// compatibilidad de wire que no existe (mismo precedente y razón que el
/// chat de la fase 5). La conversión a ids/cable upstream es fase 7.
/// Payload: [`crate::ToClientInventory`].
///
/// Semántica: snapshot COMPLETO del inventario del jugador (no diffs
/// incrementales —optimización futura documentada en `lserver`). El
/// servidor lo envía (a) al quedar la conexión lista (tras el login o el
/// `INIT2`, junto al primer streaming), (b) bajo demanda con
/// [`TOSERVER_INVENTORY_REQUEST`] y (c) tras las acciones del propio
/// cliente (`move`/`craft`). Los cambios causados por mods se reflejan en
/// la próxima REQUEST/acción del cliente (y `lserver` además los empuja por
/// el canal directo de la conexión).
pub const TOCLIENT_INVENTORY: u16 = EXTENSION_BASE + 7;

/// `TOSERVER_INVENTORY_MOVE` — mover ítems entre listas del inventario
/// (cliente → servidor). Subset propio de la ola 3 + gameplay.
///
/// Id de extensión: [`EXTENSION_BASE`] + 8. Upstream define
/// `TOSERVER_INVENTORY_ACTION = 0x31` (verificado el 2026-12-18 en
/// `src/network/networkprotocol.h`, tag `master`) que lleva un
/// `InventoryAction` serializado; para mover, `IMoveAction`
/// (`src/inventorymanager.h`) tiene `from_list`/`from_i`/`to_list`/`to_i` +
/// `u16 count` ("count=0 means everything"). Este subset espeja ESA
/// semántica de campos (listas por nombre + slots + cantidad) pero con
/// cable bincode y dos diferencias deliberadas:
///
/// * `count >= 1` SIEMPRE (el subset NO admite el centinela upstream
///   `count = 0` = "todo"; el cliente conoce el tamaño del stack en el
///   snapshot y envía la cantidad explícita).
/// * Sin `InventoryLocation` upstream (que permite apuntar a otros
///   jugadores/nodos/detachados con privilegios): el jugador objetivo es
///   SIEMPRE la identidad autenticada de la conexión —un cliente NUNCA
///   opera el inventario de otro (decisión de la ola 3, patrón del chat).
///
/// Payload: [`crate::ToServerInventoryMove`]. El servidor valida (listas
/// conocidas, slots en rango, `count >= 1`, origen/destino compatibles con
/// `lserver::inventory`), aplica el movimiento y responde con el snapshot
/// [`TOCLIENT_INVENTORY`] actualizado. Las denegaciones son SILENCIOSAS
/// para el cliente y se loguean en el servidor (política de
/// [`TOSERVER_EDIT_NODE`]/chat).
pub const TOSERVER_INVENTORY_MOVE: u16 = EXTENSION_BASE + 8;

/// `TOSERVER_CRAFT_REQUEST` — solicitar un crafteo (cliente → servidor).
/// Subset propio de la ola 3 + gameplay.
///
/// Id de extensión: [`EXTENSION_BASE`] + 9. Upstream NO define un comando
/// dedicado de crafteo: el crafteo viaja como `ICraftAction` dentro de
/// `TOSERVER_INVENTORY_ACTION` (`0x31`; verificado el 2026-12-18 en
/// `src/network/networkprotocol.h` y `src/inventorymanager.h`, tag
/// `master`). Este subset lo separa en un comando propio con payload
/// unitario (VACÍO): el jugador es la identidad autenticada de la conexión
/// (patrón chat —el mensaje no lleva jugador—) y el servidor craftea UNA
/// vez desde SU grid (`lserver::Server::craft`; el `count` de upstream no
/// se modela —crafteo único por petición, decisión documentada).
/// Payload: [`crate::ToServerCraftRequest`].
///
/// El servidor aplica el crafteo (resultado en `craftresult`, grid
/// consumido) y responde SIEMPRE con el snapshot [`TOCLIENT_INVENTORY`]
/// (las denegaciones —sin receta / resultado bloqueado— se loguean y son
/// silenciosas para el cliente; el snapshot deja ver el estado real en
/// cualquier caso).
pub const TOSERVER_CRAFT_REQUEST: u16 = EXTENSION_BASE + 9;

/// `TOSERVER_INVENTORY_REQUEST` — pedir el snapshot del inventario bajo
/// demanda (cliente → servidor). Subset propio de la ola 3 + gameplay.
///
/// Id de extensión: [`EXTENSION_BASE`] + 10. Upstream NO tiene comando de
/// "manda mi inventario": el servidor empuja `TOCLIENT_INVENTORY` (`0x27`)
/// cuando lo decide (verificado el 2026-12-18 en
/// `src/network/networkprotocol.h`, tag `master`). Este subset añade el
/// camino bajo demanda para que el cliente pueda refrescar su estado tras
/// cambios causados por MODS entre acciones del cliente. Payload unitario
/// (VACÍO): [`crate::ToServerInventoryRequest`]; el jugador es la identidad
/// autenticada de la conexión. El servidor responde SIEMPRE con el snapshot
/// [`TOCLIENT_INVENTORY`] (jugador sin inventario → snapshot vacío
/// estándar; la lectura no crea inventarios).
pub const TOSERVER_INVENTORY_REQUEST: u16 = EXTENSION_BASE + 10;

/// `TOCLIENT_CONTENTS_SYNC` — snapshot del registro de contenidos del
/// servidor (servidor → cliente). Subset propio de la API de contenido (ola
/// A1 de la directiva del propietario 2026-12-19).
///
/// Id de extensión: [`EXTENSION_BASE`] + 11. **No existe en el Luanti
/// upstream**: allí las node definitions viajan en el FORMSPEC del handshake
/// (y el cliente oficial es C++ con su propio serializador); este subset
/// Rust↔Rust manda el registro como payload bincode explícito
/// ([`crate::ToClientContentsSync`] con [`crate::ContentEntry`]).
///
/// Semántica: el servidor lo envía al conectar cada cliente (después del
/// auth-accept y ANTES del streaming de bloques): el cliente aplica las
/// entradas a SU registro de contenidos (mismo proceso de nombre: una
/// entrada cuyo nombre ya existe se salta — el registro de worldgen del
/// cliente coincide con el del servidor) y a partir de ahí puede mallar/dibujar
/// el contenido de mods con su color propio. El contenido se registra al
/// arrancar el servidor (manifiestos de mods, `lserver::mods::
/// register_mod_contents`), así que el snapshot es estable por sesión
/// (subset v1: cambios de contenido requieren reiniciar).
pub const TOCLIENT_CONTENTS_SYNC: u16 = EXTENSION_BASE + 11;

/// Devuelve un nombre legible de `cmd` para debugging y logs.
///
/// Cubre los ids definidos en este módulo; un id desconocido devuelve
/// `"UNKNOWN"`. Nota: `0x02` existe en las dos direcciones
/// (`TOSERVER_INIT` y `TOCLIENT_HELLO`), así que su nombre es combinado:
/// `"TOSERVER_INIT/TOCLIENT_HELLO"`.
pub fn command_name(cmd: u16) -> &'static str {
    match cmd {
        TOSERVER_INIT => "TOSERVER_INIT/TOCLIENT_HELLO",
        TOCLIENT_AUTH_ACCEPT => "TOCLIENT_AUTH_ACCEPT",
        TOSERVER_INIT2 => "TOSERVER_INIT2",
        TOCLIENT_ACCESS_DENIED => "TOCLIENT_ACCESS_DENIED",
        TOCLIENT_BLOCKDATA => "TOCLIENT_BLOCKDATA",
        TOCLIENT_ADDNODE => "TOCLIENT_ADDNODE",
        TOCLIENT_REMOVENODE => "TOCLIENT_REMOVENODE",
        TOSERVER_EDIT_NODE => "TOSERVER_EDIT_NODE",
        TOSERVER_CHAT_MESSAGE => "TOSERVER_CHAT_MESSAGE",
        TOCLIENT_CHAT_MESSAGE => "TOCLIENT_CHAT_MESSAGE",
        TOSERVER_LOGIN => "TOSERVER_LOGIN",
        TOCLIENT_LOGIN_OK => "TOCLIENT_LOGIN_OK",
        TOCLIENT_TIME_OF_DAY => "TOCLIENT_TIME_OF_DAY",
        TOCLIENT_INVENTORY => "TOCLIENT_INVENTORY",
        TOSERVER_INVENTORY_MOVE => "TOSERVER_INVENTORY_MOVE",
        TOSERVER_CRAFT_REQUEST => "TOSERVER_CRAFT_REQUEST",
        TOSERVER_INVENTORY_REQUEST => "TOSERVER_INVENTORY_REQUEST",
        TOCLIENT_CONTENTS_SYNC => "TOCLIENT_CONTENTS_SYNC",
        _ => "UNKNOWN",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_match_upstream_networkprotocol_h() {
        // Fuente: src/network/networkprotocol.h upstream (5.7.0 y master).
        assert_eq!(TOSERVER_INIT, 0x02);
        assert_eq!(TOCLIENT_HELLO, 0x02);
        assert_eq!(TOCLIENT_ACCESS_DENIED, 0x0A);
    }

    #[test]
    fn block_transfer_ids_match_upstream_networkprotocol_h() {
        // Fuente: src/network/networkprotocol.h upstream, enum
        // ToClientCommand (5.7.0 y master, consultados el 2026-12-17).
        // Ojo: los nombres upstream son ADDNODE/REMOVENODE, sin guion bajo.
        assert_eq!(TOCLIENT_BLOCKDATA, 0x20);
        assert_eq!(TOCLIENT_ADDNODE, 0x21);
        assert_eq!(TOCLIENT_REMOVENODE, 0x22);
    }

    #[test]
    fn command_name_covers_defined_ids() {
        assert_eq!(command_name(TOSERVER_INIT), "TOSERVER_INIT/TOCLIENT_HELLO");
        assert_eq!(
            command_name(TOCLIENT_ACCESS_DENIED),
            "TOCLIENT_ACCESS_DENIED"
        );
    }

    #[test]
    fn init2_and_auth_accept_ids_match_upstream_networkprotocol_h() {
        // Fuente: src/network/networkprotocol.h upstream, enums
        // ToServerCommand / ToClientCommand (5.7.0 y master, consultados el
        // 2026-12-17). Ojo: upstream NO define TOCLIENT_AUTH_REJECT; el
        // rechazo de auth viaja en TOCLIENT_ACCESS_DENIED (0x0A).
        assert_eq!(TOCLIENT_AUTH_ACCEPT, 0x03);
        assert_eq!(TOSERVER_INIT2, 0x11);
    }

    #[test]
    fn command_name_covers_init2_and_auth_accept() {
        assert_eq!(command_name(TOCLIENT_AUTH_ACCEPT), "TOCLIENT_AUTH_ACCEPT");
        assert_eq!(command_name(TOSERVER_INIT2), "TOSERVER_INIT2");
    }

    #[test]
    fn command_name_covers_block_transfer_ids() {
        assert_eq!(command_name(TOCLIENT_BLOCKDATA), "TOCLIENT_BLOCKDATA");
        assert_eq!(command_name(TOCLIENT_ADDNODE), "TOCLIENT_ADDNODE");
        assert_eq!(command_name(TOCLIENT_REMOVENODE), "TOCLIENT_REMOVENODE");
    }

    #[test]
    fn command_name_of_unknown_id() {
        assert_eq!(command_name(0x0000), "UNKNOWN");
        assert_eq!(command_name(0x000B), "UNKNOWN");
        assert_eq!(command_name(0xFFFF), "UNKNOWN");
    }

    #[test]
    fn extension_range_ids_match_chosen_values() {
        // Rango de extensión propio (bit alto a 1): 0x8000..=0xFFFF.
        // Justificación completa en el doc de EXTENSION_BASE.
        assert_eq!(EXTENSION_BASE, 0x8000);
        assert_eq!(TOSERVER_EDIT_NODE, 0x8001);
        // Fase 5: chat cliente↔servidor (ids de extensión; upstream tiene
        // comandos con los mismos nombres en 0x32/0x2F, ver sección "Chat").
        assert_eq!(TOSERVER_CHAT_MESSAGE, 0x8002);
        assert_eq!(TOCLIENT_CHAT_MESSAGE, 0x8003);
        // Fase 6 (ola 2): login y hora del día.
        assert_eq!(TOSERVER_LOGIN, 0x8004);
        assert_eq!(TOCLIENT_LOGIN_OK, 0x8005);
        assert_eq!(TOCLIENT_TIME_OF_DAY, 0x8006);
        // Ola 3 + gameplay: cable de inventario/crafteo (ids consecutivos;
        // upstream tiene 0x27/0x31 con cable incompatible — ver sección
        // "Inventario y crafteo por cable").
        assert_eq!(TOCLIENT_INVENTORY, 0x8007);
        assert_eq!(TOSERVER_INVENTORY_MOVE, 0x8008);
        assert_eq!(TOSERVER_CRAFT_REQUEST, 0x8009);
        assert_eq!(TOSERVER_INVENTORY_REQUEST, 0x800A);
        // El bit alto está activo en todos (marcan extensión propia).
        assert_eq!(EXTENSION_BASE & 0x8000, 0x8000);
        assert_eq!(TOSERVER_EDIT_NODE & 0x8000, 0x8000);
        assert_eq!(TOSERVER_CHAT_MESSAGE & 0x8000, 0x8000);
        assert_eq!(TOCLIENT_CHAT_MESSAGE & 0x8000, 0x8000);
        assert_eq!(TOSERVER_LOGIN & 0x8000, 0x8000);
        assert_eq!(TOCLIENT_LOGIN_OK & 0x8000, 0x8000);
        assert_eq!(TOCLIENT_TIME_OF_DAY & 0x8000, 0x8000);
        assert_eq!(TOCLIENT_INVENTORY & 0x8000, 0x8000);
        assert_eq!(TOSERVER_INVENTORY_MOVE & 0x8000, 0x8000);
        assert_eq!(TOSERVER_CRAFT_REQUEST & 0x8000, 0x8000);
        assert_eq!(TOSERVER_INVENTORY_REQUEST & 0x8000, 0x8000);
    }

    #[test]
    fn extension_ids_do_not_collide_with_upstream() {
        // Todos los ids definidos en los enums ToServerCommand y
        // ToClientCommand de src/network/networkprotocol.h upstream (tag
        // master y tag 5.7.0, consultados el 2026-12-17), incluyendo los
        // obsoletos/legacy (no se reutilizan ni se pisan). El hueco 0x3E no
        // está definido en ninguna versión y tampoco se usa. La lista cubre
        // además los ids de chat upstream: 0x2F (TOCLIENT_CHAT_MESSAGE),
        // 0x30 (TOCLIENT_CHAT_MESSAGE_OLD en 5.7.0) y 0x32
        // (TOSERVER_CHAT_MESSAGE en 5.7.0 / TOCLIENT_ACTIVE_OBJECT_MESSAGES
        // en master). Ojo: 0x27 (TOCLIENT_INVENTORY) y 0x31
        // (TOSERVER_INVENTORY_ACTION) de master están en la lista y son los
        // homólogos upstream del cable de inventario de la ola 3, con cable
        // C++ serializado incompatible (ver la sección "Inventario y
        // crafteo por cable" del módulo): este subset los redefine en el
        // rango de extensión.
        const UPSTREAM_IDS: [u16; 75] = [
            // ToClientCommand (master):
            0x02, 0x03, 0x04, 0x05, 0x0A, 0x20, 0x21, 0x22, 0x27, 0x29, 0x2A, 0x2B, 0x2C, 0x2F,
            0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x3A, 0x3C, 0x3D, 0x3F, 0x40, 0x41,
            0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x4B, 0x4C, 0x4D, 0x4E, 0x4F,
            0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x5B, 0x5C, 0x5D,
            0x60, 0x61, 0x62, 0x63, 0x64, 0x65,
            // ToServerCommand (master, no solapados arriba):
            0x11, 0x17, 0x18, 0x19, 0x23, 0x24, 0x25, 0x39, 0x3B,
            // Obsoletos/legacy (solo 5.7.0; ausentes de master), nunca
            // reutilizados:
            0x10, // TOSERVER_INIT_LEGACY / TOCLIENT_INIT_LEGACY
            0x26, // TOSERVER_ADDNODE_FROM_INVENTORY / TOCLIENT_SECTORMETA
            0x28, // TOSERVER_GROUND_ACTION / TOCLIENT_OBJECTDATA
            0x30, // TOSERVER_SIGNTEXT / TOCLIENT_CHAT_MESSAGE_OLD
        ];
        // Todos los ids de extensión definidos en este módulo.
        const OWN_IDS: [u16; 10] = [
            TOSERVER_EDIT_NODE,
            TOSERVER_CHAT_MESSAGE,
            TOCLIENT_CHAT_MESSAGE,
            TOSERVER_LOGIN,
            TOCLIENT_LOGIN_OK,
            TOCLIENT_TIME_OF_DAY,
            TOCLIENT_INVENTORY,
            TOSERVER_INVENTORY_MOVE,
            TOSERVER_CRAFT_REQUEST,
            TOSERVER_INVENTORY_REQUEST,
        ];
        for id in UPSTREAM_IDS {
            for &own in &OWN_IDS {
                assert_ne!(own, id, "colisión con un id upstream: {id:#06x}");
            }
            assert!(
                id < EXTENSION_BASE,
                "id upstream por encima del rango de extensión: {id:#06x}"
            );
        }
    }

    #[test]
    fn command_name_covers_edit_node() {
        assert_eq!(command_name(TOSERVER_EDIT_NODE), "TOSERVER_EDIT_NODE");
        // Un id de extensión todavía no definido sigue siendo UNKNOWN.
        // (0x8002..=0x800A ya NO son libres: chat de fase 5, login/hora del
        // día de fase 6 e inventario/crafteo de la ola 3; se usa el extremo
        // alto del rango, que permanece libre.)
        assert_eq!(command_name(EXTENSION_BASE), "UNKNOWN");
        assert_eq!(command_name(0xFFFE), "UNKNOWN");
    }

    #[test]
    fn command_name_covers_chat_ids() {
        // Los nombres coinciden con los comandos upstream de chat
        // (TOSERVER_CHAT_MESSAGE=0x32, TOCLIENT_CHAT_MESSAGE=0x2F) pero los
        // ids son de extensión (0x8002/0x8003); ver sección "Chat" del
        // módulo.
        assert_eq!(command_name(TOSERVER_CHAT_MESSAGE), "TOSERVER_CHAT_MESSAGE");
        assert_eq!(command_name(TOCLIENT_CHAT_MESSAGE), "TOCLIENT_CHAT_MESSAGE");
    }

    #[test]
    fn command_name_covers_login_and_time_of_day() {
        // Fase 6 (ola 2): TOSERVER_LOGIN no existe upstream (la auth upstream
        // es SRP-6a); TOCLIENT_TIME_OF_DAY sí existe upstream (0x29) pero con
        // cable distinto — ver docs de cada constante.
        assert_eq!(command_name(TOSERVER_LOGIN), "TOSERVER_LOGIN");
        assert_eq!(command_name(TOCLIENT_LOGIN_OK), "TOCLIENT_LOGIN_OK");
        assert_eq!(command_name(TOCLIENT_TIME_OF_DAY), "TOCLIENT_TIME_OF_DAY");
    }

    #[test]
    fn command_name_covers_inventory_and_craft_ids() {
        // Ola 3 + gameplay: cable de inventario/crafteo. Los nombres son
        // homólogos de upstream (TOCLIENT_INVENTORY=0x27,
        // TOSERVER_INVENTORY_ACTION=0x31) pero los ids son de extensión —
        // ver docs de cada constante.
        assert_eq!(command_name(TOCLIENT_INVENTORY), "TOCLIENT_INVENTORY");
        assert_eq!(
            command_name(TOSERVER_INVENTORY_MOVE),
            "TOSERVER_INVENTORY_MOVE"
        );
        assert_eq!(
            command_name(TOSERVER_CRAFT_REQUEST),
            "TOSERVER_CRAFT_REQUEST"
        );
        assert_eq!(
            command_name(TOSERVER_INVENTORY_REQUEST),
            "TOSERVER_INVENTORY_REQUEST"
        );
    }
}
