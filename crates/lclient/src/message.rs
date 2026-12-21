//! Mensajes del servidor ya decodificados: [`ServerMessage`].
//!
//! [`Client::read_message_with`](crate::Client::read_message_with) lee un
//! frame de `lnet` del stream y lo convierte en un [`ServerMessage`] con
//! [`ServerMessage::decode`]: los comandos del subset (el chat
//! [`ServerMessage::Chat`] es la extensión de la fase 5; el login
//! [`ServerMessage::LoginOk`] y la hora del mundo
//! [`ServerMessage::TimeOfDay`] son las extensiones de la ola 2, fase 6; el
//! snapshot de inventario [`ServerMessage::Inventory`] es la extensión de
//! la ola 3 + gameplay) se decodifican a su struct tipada de `lnet`;
//! cualquier otro id se expone como [`ServerMessage::Unknown`] sin
//! decodificar el payload (un id desconocido no es un error de protocolo:
//! puede ser un comando de una fase futura o de una extensión propia, como
//! el rango `0x8000..=0xFFFF` de [`lnet::EXTENSION_BASE`]).

use std::fmt;

use lnet::{
    command_name, decode_message, ToClientAccessDenied, ToClientAddNode, ToClientAuthAccept,
    ToClientBlockData, ToClientChatMessage, ToClientContentsSync, ToClientHello, ToClientInventory,
    ToClientLoginOk, ToClientRemoveNode, ToClientTimeOfDay, TOCLIENT_ACCESS_DENIED,
    TOCLIENT_ADDNODE, TOCLIENT_AUTH_ACCEPT, TOCLIENT_BLOCKDATA, TOCLIENT_CHAT_MESSAGE,
    TOCLIENT_CONTENTS_SYNC, TOCLIENT_HELLO, TOCLIENT_INVENTORY, TOCLIENT_LOGIN_OK,
    TOCLIENT_REMOVENODE, TOCLIENT_TIME_OF_DAY,
};

use crate::error::{Error, Result};

/// Mensaje del servidor decodificado tras leer un frame.
///
/// Las variantes cubren los comandos `TOCLIENT_*` del subset de las fases
/// 1-6 del protocolo (ids verificados en `src/network/networkprotocol.h`
/// upstream; ver [`lnet::commands`]). Los ids ajenos al subset se exponen en
/// [`ServerMessage::Unknown`] con su id crudo.
#[derive(Clone, Debug, PartialEq)]
pub enum ServerMessage {
    /// `TOCLIENT_BLOCKDATA` (`0x20`): un MapBlock completo serializado en
    /// bulk (formato `serialize_bulk(2, 1)` de `lmap`, 16 KiB/bloque).
    BlockData(ToClientBlockData),
    /// `TOCLIENT_ADDNODE` (`0x21`): actualización de un único nodo (posición
    /// absoluta + params crudos).
    AddNode(ToClientAddNode),
    /// `TOCLIENT_REMOVENODE` (`0x22`): eliminación de un único nodo
    /// (posición absoluta).
    RemoveNode(ToClientRemoveNode),
    /// `TOCLIENT_HELLO` (`0x02`): respuesta del servidor al `TOSERVER_INIT`
    /// del handshake (versiones desplegadas + métodos de auth).
    Hello(ToClientHello),
    /// `TOCLIENT_AUTH_ACCEPT` (`0x03`): el servidor acepta la auth del
    /// cliente; el cliente responde con `TOSERVER_INIT2`.
    Accept(ToClientAuthAccept),
    /// `TOCLIENT_ACCESS_DENIED` (`0x0A`): el servidor rechaza la conexión
    /// (compuerta de versión, auth fallida, ...); el código viaja en el
    /// payload.
    Denied(ToClientAccessDenied),
    /// `TOCLIENT_CHAT_MESSAGE` (`0x8003`, extensión propia de la fase 5):
    /// mensaje de chat que el servidor difunde (chat de jugadores y `Chat`
    /// encolados por mods). El gate `chat.enabled` y la validación (512 bytes
    /// de contenido, identidad del emisor) las aplica `lserver` (ver
    /// [`lnet::ToClientChatMessage`]); el cliente solo expone el mensaje.
    Chat(ToClientChatMessage),
    /// `TOCLIENT_LOGIN_OK` (`0x8005`, extensión propia de la fase 6 / ola 2):
    /// el servidor aceptó el login del jugador tras [`Client::connect`];
    /// lleva el username AUTENTICADO (lo fija el servidor desde las
    /// credenciales verificadas, no lo eco del cliente; ver
    /// [`lnet::ToClientLoginOk`]). El rechazo es [`ServerMessage::Denied`]
    /// con [`lnet::SERVER_ACCESSDENIED_WRONG_PASSWORD`] (upstream no define
    /// un "login rechazado" dedicado).
    LoginOk(ToClientLoginOk),
    /// `TOCLIENT_TIME_OF_DAY` (`0x8006`, extensión propia de la fase 6 / ola
    /// 2): hora del mundo normalizada `0.0..=1.0` (`0.5` = mediodía; ver
    /// [`lnet::ToClientTimeOfDay`]). El gate `daynight.enabled` lo aplica
    /// `lserver`; este cliente la registra en
    /// [`Client::daynight_time`](crate::Client::daynight_time) al recibirla.
    TimeOfDay(ToClientTimeOfDay),
    /// `TOCLIENT_INVENTORY` (`0x8007`, extensión propia de la ola 3 +
    /// gameplay): snapshot del inventario del jugador —solo slots
    /// ocupados, con `(list, slot, item, count)`; los slots NO listados
    /// están vacíos (ver [`lnet::ToClientInventory`]). El jugador es el
    /// dueño de ESTA conexión (el servidor nunca manda el inventario de
    /// otro). Este cliente lo registra en
    /// [`Client::inventory`](crate::Client::inventory) al recibirlo.
    Inventory(ToClientInventory),
    /// `TOCLIENT_CONTENTS_SYNC` (`EXTENSION_BASE + 11`, extensión propia de
    /// la ola A1 — API de contenido): snapshot del registro de contenidos
    /// del servidor (`id` + definición plana; ver [`lnet::ContentEntry`]).
    /// El cliente lo aplica a su registro local al decodificarlo
    /// (`record_session_state`) y lo expone en
    /// [`Client::contents()`](crate::Client::contents).
    ContentsSync(ToClientContentsSync),
    /// Id de comando fuera del subset de las fases 1-6. El payload NO se
    /// decodifica: [`ServerMessage::decode`] devuelve la variante con el id
    /// crudo y quien llama decide (loguear y seguir, o cerrar).
    Unknown(u16),
}

impl ServerMessage {
    /// Decodifica un frame (`cmd` + payload crudo, como los separa
    /// [`lnet::decode_frame`]) en un [`ServerMessage`].
    ///
    /// Los comandos conocidos se decodifican con [`lnet::decode_message`];
    /// un payload que no corresponde al tipo esperado es un error de
    /// protocolo ([`Error::Protocol`], con el nombre del comando vía
    /// [`lnet::command_name`]). Los ids desconocidos NO son error: devuelven
    /// [`ServerMessage::Unknown`].
    ///
    /// # Errors
    ///
    /// Devuelve [`Error::Protocol`] si `cmd` es un comando conocido del
    /// subset pero `payload` está corrupto, truncado o es de otro tipo.
    pub fn decode(cmd: u16, payload: &[u8]) -> Result<ServerMessage> {
        let msg = match cmd {
            TOCLIENT_HELLO => {
                ServerMessage::Hello(decode_message(payload).map_err(|e| invalid_payload(cmd, e))?)
            }
            TOCLIENT_AUTH_ACCEPT => {
                ServerMessage::Accept(decode_message(payload).map_err(|e| invalid_payload(cmd, e))?)
            }
            TOCLIENT_ACCESS_DENIED => {
                ServerMessage::Denied(decode_message(payload).map_err(|e| invalid_payload(cmd, e))?)
            }
            TOCLIENT_BLOCKDATA => ServerMessage::BlockData(
                decode_message(payload).map_err(|e| invalid_payload(cmd, e))?,
            ),
            TOCLIENT_ADDNODE => ServerMessage::AddNode(
                decode_message(payload).map_err(|e| invalid_payload(cmd, e))?,
            ),
            TOCLIENT_REMOVENODE => ServerMessage::RemoveNode(
                decode_message(payload).map_err(|e| invalid_payload(cmd, e))?,
            ),
            TOCLIENT_CHAT_MESSAGE => {
                ServerMessage::Chat(decode_message(payload).map_err(|e| invalid_payload(cmd, e))?)
            }
            TOCLIENT_LOGIN_OK => ServerMessage::LoginOk(
                decode_message(payload).map_err(|e| invalid_payload(cmd, e))?,
            ),
            TOCLIENT_TIME_OF_DAY => ServerMessage::TimeOfDay(
                decode_message(payload).map_err(|e| invalid_payload(cmd, e))?,
            ),
            TOCLIENT_INVENTORY => ServerMessage::Inventory(
                decode_message(payload).map_err(|e| invalid_payload(cmd, e))?,
            ),
            TOCLIENT_CONTENTS_SYNC => ServerMessage::ContentsSync(
                decode_message(payload).map_err(|e| invalid_payload(cmd, e))?,
            ),
            other => return Ok(ServerMessage::Unknown(other)),
        };
        Ok(msg)
    }
}

/// Error de protocolo con contexto cuando el payload no corresponde al tipo
/// del comando conocido `cmd` (incluye su nombre legible vía
/// [`lnet::command_name`]).
fn invalid_payload(cmd: u16, err: lcore::Error) -> Error {
    Error::Protocol(format!(
        "invalid payload for command {cmd} ({}): {err}",
        command_name(cmd)
    ))
}

impl fmt::Display for ServerMessage {
    /// Nombre del comando del subset (o `UNKNOWN(id)` para ids ajenos).
    ///
    /// Pensado para logs y mensajes de error del handshake ("se esperaba
    /// TOCLIENT_HELLO, se recibió ...").
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BlockData(_) => f.write_str("TOCLIENT_BLOCKDATA"),
            Self::AddNode(_) => f.write_str("TOCLIENT_ADDNODE"),
            Self::RemoveNode(_) => f.write_str("TOCLIENT_REMOVENODE"),
            Self::Hello(_) => f.write_str("TOCLIENT_HELLO"),
            Self::Accept(_) => f.write_str("TOCLIENT_AUTH_ACCEPT"),
            Self::Denied(_) => f.write_str("TOCLIENT_ACCESS_DENIED"),
            Self::Chat(_) => f.write_str("TOCLIENT_CHAT_MESSAGE"),
            Self::LoginOk(_) => f.write_str("TOCLIENT_LOGIN_OK"),
            Self::TimeOfDay(_) => f.write_str("TOCLIENT_TIME_OF_DAY"),
            Self::Inventory(_) => f.write_str("TOCLIENT_INVENTORY"),
            Self::ContentsSync(_) => f.write_str("TOCLIENT_CONTENTS_SYNC"),
            Self::Unknown(cmd) => write!(f, "UNKNOWN({cmd:#06x})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcore::V3S;
    use lnet::{
        decode_frame, encode_frame, ToServerInit2, SERVER_ACCESSDENIED_SHUTDOWN,
        TOSERVER_EDIT_NODE, TOSERVER_INIT2,
    };

    /// Codifica `value` como frame de `cmd` y devuelve `(cmd, payload)` tal
    /// como los separa [`lnet::decode_frame`]: el camino exacto que recorre
    /// un frame recibido por TCP. (Macro —no función genérica— porque `serde`
    /// no es dependencia directa de `lclient` y no puede nombrarse el bound.)
    macro_rules! wire {
        ($cmd:expr, $value:expr) => {{
            let frame = encode_frame($cmd, $value).expect("encode");
            decode_frame(&frame).expect("decode frame")
        }};
    }

    #[test]
    fn decode_hello() {
        let hello = ToClientHello {
            serialization_ver: 1,
            compression_mode: 0,
            proto_version: 7,
            auth_methods: 0,
            legacy_player_name_casing: "rust_client".to_owned(),
            api_version: lcore::API_VERSION,
        };
        let (cmd, payload) = wire!(TOCLIENT_HELLO, &hello);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::Hello(h) if *h == hello));
        assert_eq!(msg.to_string(), "TOCLIENT_HELLO");
    }

    #[test]
    fn decode_accept() {
        let accept = ToClientAuthAccept {
            position: lcore::V3F::ZERO,
            map_seed: 0xBEEF,
            recommended_send_interval: 0.1,
            sudo_auth_methods: 0,
        };
        let (cmd, payload) = wire!(TOCLIENT_AUTH_ACCEPT, &accept);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::Accept(a) if *a == accept));
        assert_eq!(msg.to_string(), "TOCLIENT_AUTH_ACCEPT");
    }

    #[test]
    fn decode_denied() {
        let denied = ToClientAccessDenied {
            code: SERVER_ACCESSDENIED_SHUTDOWN,
            reason: "bye".to_owned(),
            reconnect: true,
        };
        let (cmd, payload) = wire!(TOCLIENT_ACCESS_DENIED, &denied);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::Denied(d) if *d == denied));
        assert_eq!(msg.to_string(), "TOCLIENT_ACCESS_DENIED");
    }

    #[test]
    fn decode_blockdata_addnode_removenode() {
        let block = ToClientBlockData {
            pos: V3S::new(1, 2, 3),
            data: vec![0u8; 16],
        };
        let (cmd, payload) = wire!(TOCLIENT_BLOCKDATA, &block);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::BlockData(b) if *b == block));
        assert_eq!(msg.to_string(), "TOCLIENT_BLOCKDATA");

        let add = ToClientAddNode {
            block: V3S::new(1, 2, 3),
            pos: V3S::new(20, 35, 50),
            param0: 3,
            param1: 128,
            param2: 255,
        };
        let (cmd, payload) = wire!(TOCLIENT_ADDNODE, &add);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::AddNode(a) if *a == add));
        assert_eq!(msg.to_string(), "TOCLIENT_ADDNODE");

        let remove = ToClientRemoveNode {
            block: V3S::new(1, 2, 3),
            pos: V3S::new(20, 35, 50),
        };
        let (cmd, payload) = wire!(TOCLIENT_REMOVENODE, &remove);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::RemoveNode(r) if *r == remove));
        assert_eq!(msg.to_string(), "TOCLIENT_REMOVENODE");
    }

    #[test]
    fn decode_chat() {
        // Chat de la fase 5: TOCLIENT_CHAT_MESSAGE (0x8003) se decodifica a
        // la variante Chat con sus campos (remitente + contenido).
        let chat = ToClientChatMessage {
            sender: "alice".to_owned(),
            content: "hola".to_owned(),
        };
        let (cmd, payload) = wire!(TOCLIENT_CHAT_MESSAGE, &chat);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::Chat(c) if *c == chat));
        assert_eq!(msg.to_string(), "TOCLIENT_CHAT_MESSAGE");
    }

    #[test]
    fn decode_login_ok() {
        // Fase 6 (ola 2): TOCLIENT_LOGIN_OK (0x8005) se decodifica a la
        // variante LoginOk con el username autenticado.
        let ok = ToClientLoginOk {
            username: "alice".to_owned(),
        };
        let (cmd, payload) = wire!(TOCLIENT_LOGIN_OK, &ok);
        assert_eq!(cmd, 0x8005);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::LoginOk(o) if *o == ok));
        assert_eq!(msg.to_string(), "TOCLIENT_LOGIN_OK");
    }

    #[test]
    fn decode_time_of_day() {
        // Fase 6 (ola 2): TOCLIENT_TIME_OF_DAY (0x8006) se decodifica a la
        // variante TimeOfDay con el f32 exacto (mediodía).
        let tod = ToClientTimeOfDay { time: 0.5 };
        let (cmd, payload) = wire!(TOCLIENT_TIME_OF_DAY, &tod);
        assert_eq!(cmd, 0x8006);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        match &msg {
            ServerMessage::TimeOfDay(t) => assert_eq!(t.time, 0.5),
            other => panic!("se esperaba ServerMessage::TimeOfDay, got {other}"),
        }
        assert_eq!(msg.to_string(), "TOCLIENT_TIME_OF_DAY");
    }

    #[test]
    fn decode_login_and_time_of_day_corrupted_payloads_are_protocol_errors() {
        // Mismo camino que los demás comandos conocidos: payload inválido →
        // Error::Protocol con el nombre del comando en el mensaje.
        let err = ServerMessage::decode(TOCLIENT_LOGIN_OK, &[0xDE, 0xAD]).expect_err("corrupt");
        assert!(matches!(err, Error::Protocol(_)));
        assert!(err.to_string().contains("TOCLIENT_LOGIN_OK"));

        // f32 son 4 bytes: un payload de 3 está truncado.
        let err = ServerMessage::decode(TOCLIENT_TIME_OF_DAY, &[0x00, 0x01, 0x02])
            .expect_err("truncated");
        assert!(matches!(err, Error::Protocol(_)));
        assert!(err.to_string().contains("TOCLIENT_TIME_OF_DAY"));
    }

    #[test]
    fn decode_chat_corrupted_payload_is_protocol_error() {
        // Mismo camino que los demás comandos conocidos: payload inválido →
        // Error::Protocol con el nombre del comando en el mensaje.
        let err = ServerMessage::decode(TOCLIENT_CHAT_MESSAGE, &[0xDE, 0xAD]).expect_err("corrupt");
        assert!(matches!(err, Error::Protocol(_)));
        assert!(err.to_string().contains("TOCLIENT_CHAT_MESSAGE"));

        // Payload vacío: tampoco forma dos Strings bincode.
        let err = ServerMessage::decode(TOCLIENT_CHAT_MESSAGE, &[]).expect_err("empty");
        assert!(matches!(err, Error::Protocol(_)));
    }

    #[test]
    fn decode_unknown_command_keeps_id_without_decoding() {
        // Un id fuera del subset NO es error, ni siquiera con payload basura:
        // Unknown no decodifica nada.
        let msg = ServerMessage::decode(0x7777, &[0xDE, 0xAD]).expect("unknown");
        assert!(matches!(msg, ServerMessage::Unknown(0x7777)));
        assert_eq!(msg.to_string(), "UNKNOWN(0x7777)");

        // El rango de extensión propio (0x8000..=0xFFFF) tampoco es error:
        // de servidor a cliente el subset solo conoce TOCLIENT_CHAT_MESSAGE
        // (0x8003, variante Chat); cualquier otro id de extensión (p. ej. el
        // cliente→servidor TOSERVER_EDIT_NODE) se reporta sin morir.
        let msg = ServerMessage::decode(TOSERVER_EDIT_NODE, &[]).expect("extension id");
        assert!(matches!(msg, ServerMessage::Unknown(id) if id == TOSERVER_EDIT_NODE));
    }

    #[test]
    fn decode_corrupted_payload_is_protocol_error() {
        // Payload truncado de un comando conocido: error de protocolo con el
        // nombre del comando en el mensaje.
        let err = ServerMessage::decode(TOCLIENT_HELLO, &[0x00]).expect_err("truncated");
        assert!(matches!(err, Error::Protocol(_)));
        assert!(err.to_string().contains("TOCLIENT_HELLO"));

        // Payload vacío para un comando que exige campos.
        let err = ServerMessage::decode(TOCLIENT_BLOCKDATA, &[]).expect_err("empty");
        assert!(matches!(err, Error::Protocol(_)));
    }

    #[test]
    fn decode_init2_is_not_a_server_command() {
        // TOSERVER_INIT2 es cliente→servidor: su id (0x11) visto "del otro
        // lado" no está en el subset TOCLIENT_* de las fases 1-4, así que
        // cae en Unknown (no se confunde con ningún mensaje de servidor).
        let init2 = ToServerInit2 { lang: None };
        let (cmd, payload) = wire!(TOSERVER_INIT2, &init2);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(msg, ServerMessage::Unknown(0x11)));
    }

    #[test]
    fn decode_inventory() {
        // Ola 3: TOCLIENT_INVENTORY (0x8007) se decodifica a la variante
        // Inventory con sus entradas planas (list/slot/item/count).
        use lnet::{ToClientInventory, ToClientInventoryEntry};
        let snapshot = ToClientInventory {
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
        };
        let (cmd, payload) = wire!(TOCLIENT_INVENTORY, &snapshot);
        assert_eq!(cmd, 0x8007);
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::Inventory(s) if *s == snapshot));
        assert_eq!(msg.to_string(), "TOCLIENT_INVENTORY");
    }

    #[test]
    fn decode_inventory_empty_entries() {
        // Caso borde: snapshot vacío (inventario sin items) — también es
        // un mensaje válido (confirma "nada que mostrar").
        use lnet::ToClientInventory;
        let (cmd, payload) = wire!(TOCLIENT_INVENTORY, &ToClientInventory { entries: vec![] });
        let msg = ServerMessage::decode(cmd, &payload).expect("decode");
        assert!(matches!(&msg, ServerMessage::Inventory(s) if s.entries.is_empty()));
    }

    #[test]
    fn decode_inventory_corrupted_payload_is_protocol_error() {
        // Mismo camino que los demás comandos conocidos: payload inválido →
        // Error::Protocol con el nombre del comando en el mensaje.
        let err = ServerMessage::decode(TOCLIENT_INVENTORY, &[0xDE, 0xAD]).expect_err("corrupt");
        assert!(matches!(err, Error::Protocol(_)));
        assert!(err.to_string().contains("TOCLIENT_INVENTORY"));

        // Payload vacío: tampoco forma el Vec de entradas.
        let err = ServerMessage::decode(TOCLIENT_INVENTORY, &[]).expect_err("empty");
        assert!(matches!(err, Error::Protocol(_)));
    }
}
