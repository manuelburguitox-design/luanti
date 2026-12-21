//! # lnet — protocolo de red
//!
//! Framing binario y mensajes tipados del protocolo de red del motor Luanti,
//! en su reescritura en Rust (fase 1: subset del handshake; fase 2:
//! transferencia de bloques — [`ToClientBlockData`], [`ToClientAddNode`],
//! [`ToClientRemoveNode`]; fase 3: aceptación de auth — [`ToServerInit2`],
//! [`ToClientAuthAccept`], constantes `AUTH_MECHANISM_*`; upstream no define
//! `TOCLIENT_AUTH_REJECT`, el rechazo viaja en [`ToClientAccessDenied`];
//! fase 4: edición de nodos — [`ToServerEditNode`] con el comando de
//! extensión propio [`TOSERVER_EDIT_NODE`]; upstream no define un comando
//! simple de colocación/cavado, ver [`commands`] para la verificación;
//! fase 5: chat cliente↔servidor — [`ToServerChatMessage`] y
//! [`ToClientChatMessage`] con los ids de extensión [`TOSERVER_CHAT_MESSAGE`]
//! y [`TOCLIENT_CHAT_MESSAGE`]; upstream define comandos de chat (`0x32`/
//! `0x2F`) pero con forma de cable distinta, ver [`commands`] para la
//! verificación).
//!
//! ## Formato sobre el cable
//!
//! Cada paquete consta de:
//!
//! ```text
//! +--------------------------------+--------------------------+
//! | id de comando (u16, big-endian) | payload (bincode)         |
//! +--------------------------------+--------------------------+
//! ```
//!
//! * El id de comando viaja como `u16` en **big-endian**, siguiendo
//!   `doc/protocol.txt` ("Integers are big endian").
//! * El payload se serializa con `bincode` (con su propio endian). Este
//!   framing es Rust↔Rust; la compatibilidad con el motor C++ (capa MTP/UDP,
//!   `PROTOCOL_ID`, serializadores legacy) es objetivo de la fase 2 según
//!   `NOTES.md`.
//!
//! ## Fuentes del protocolo
//!
//! El `doc/protocol.txt` de este repositorio es un borrador temprano (2011)
//! que solo describe la capa MTP/UDP (`PROTOCOL_ID`, `peer_id`, paquetes
//! confiables con `seqnum`) y **no** define ids de comando ni campos del
//! handshake. Siguiendo `AGENTS.md` §4, los ids y los campos se verificaron
//! contra el Luanti upstream (`src/network/networkprotocol.h`, tags `5.7.0` y
//! `master`, que coinciden en estos mensajes); cada constante pública cita su
//! fuente en su doc comment.
//!
//! ## Keepalive
//!
//! Ni `doc/protocol.txt` ni el Luanti upstream definen un comando KEEPALIVE:
//! la confiabilidad y la retransmisión son responsabilidad de la capa MTP
//! (paquetes `TYPE_RELIABLE` con `seqnum`; véase "Initialization" en
//! `doc/protocol.txt`). Por eso este crate no define mensajes keepalive.
//!
//! ## Errores
//!
//! Todo fallo produce [`lcore::Error::Protocol`] (`AGENTS.md` §3.7); el
//! código de librería nunca panica (sin `unwrap`/`expect`, §3.6).
//!
//! ## Ejemplo
//!
//! ```
//! use lnet::{decode_frame, decode_message, encode_frame, ToServerInit, TOSERVER_INIT};
//!
//! // Valores ilustrativos: el servidor los completa con los suyos propios.
//! let msg = ToServerInit {
//!     serialization_ver: 1,
//!     compression_modes: 0,
//!     min_proto_version: 1,
//!     max_proto_version: 2,
//!     player_name: "alice".to_owned(),
//!     api_version: lcore::API_VERSION,
//! };
//! let frame = encode_frame(TOSERVER_INIT, &msg).expect("serialize");
//! let (cmd, payload) = decode_frame(&frame).expect("frame");
//! assert_eq!(cmd, TOSERVER_INIT);
//! let decoded: ToServerInit = decode_message(&payload).expect("payload");
//! assert_eq!(decoded, msg);
//! ```

pub mod commands;
pub mod messages;

pub use commands::*;
pub use messages::*;

use serde::{de::DeserializeOwned, Serialize};

/// Serializa `value` con bincode y antepone el id de comando en big-endian.
///
/// Formato sobre el cable: `cmd.to_be_bytes()` seguido de `bincode(value)`.
///
/// # Errors
///
/// Devuelve [`lcore::Error::Protocol`] si bincode no puede serializar `value`
/// (p. ej. un `Serialize` que falla o excede los límites de tamaño).
pub fn encode_frame(cmd: u16, value: &impl Serialize) -> lcore::Result<Vec<u8>> {
    let payload = bincode::serialize(value)
        .map_err(|e| lcore::Error::Protocol(format!("cannot serialize payload: {e}")))?;
    let mut frame = Vec::with_capacity(2 + payload.len());
    frame.extend_from_slice(&cmd.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Separa un frame en su id de comando y su payload bincode crudo.
///
/// Un frame es válido si contiene al menos 2 bytes (la cabecera); el payload
/// puede ser vacío (mensajes sin campos). El id se lee en big-endian.
///
/// # Errors
///
/// Devuelve [`lcore::Error::Protocol`] si `bytes` tiene menos de 2 bytes
/// (frame truncado). La truncación del payload (más corto de lo que exige el
/// tipo destino) se detecta después, en [`decode_message`].
pub fn decode_frame(bytes: &[u8]) -> lcore::Result<(u16, Vec<u8>)> {
    if bytes.len() < 2 {
        return Err(lcore::Error::Protocol(format!(
            "truncated frame: {} bytes, need at least 2 for the command header",
            bytes.len()
        )));
    }
    let cmd = u16::from_be_bytes([bytes[0], bytes[1]]);
    Ok((cmd, bytes[2..].to_vec()))
}

/// Serializa `value` y lo encuadra como paquete del comando `cmd`.
///
/// Atajo cómodo sobre [`encode_frame`] (espejo de [`decode_message`]).
///
/// # Errors
///
/// Igual que [`encode_frame`].
pub fn encode_message<T: Serialize>(cmd: u16, value: &T) -> lcore::Result<Vec<u8>> {
    encode_frame(cmd, value)
}

/// Deserializa un payload bincode crudo hacia un mensaje tipado.
///
/// Se usa en pareja con [`decode_frame`]: primero se separa el frame y luego
/// se decodifica el payload como el tipo de mensaje esperado.
///
/// # Errors
///
/// Devuelve [`lcore::Error::Protocol`] si el payload está corrupto,
/// truncado o no corresponde al tipo `T`.
pub fn decode_message<T: DeserializeOwned>(payload: &[u8]) -> lcore::Result<T> {
    bincode::deserialize(payload)
        .map_err(|e| lcore::Error::Protocol(format!("invalid bincode payload: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcore::Error;

    #[test]
    fn header_is_big_endian() {
        let frame = encode_frame(0x0102, &"hello").expect("serialize");
        assert_eq!(frame[0], 0x01);
        assert_eq!(frame[1], 0x02);
    }

    #[test]
    fn frame_round_trip_preserves_command_and_payload() {
        let msg = ToClientAccessDenied {
            code: SERVER_ACCESSDENIED_WRONG_VERSION,
            reason: String::new(),
            reconnect: false,
        };
        let frame = encode_message(commands::TOCLIENT_ACCESS_DENIED, &msg).expect("encode");
        let (cmd, payload) = decode_frame(&frame).expect("decode frame");
        assert_eq!(cmd, commands::TOCLIENT_ACCESS_DENIED);
        let decoded: ToClientAccessDenied = decode_message(&payload).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn encode_message_equals_encode_frame() {
        let msg = ToClientAccessDenied {
            code: SERVER_ACCESSDENIED_SHUTDOWN,
            reason: "bye".to_owned(),
            reconnect: true,
        };
        let via_message = encode_message(commands::TOCLIENT_ACCESS_DENIED, &msg).expect("encode");
        let via_frame = encode_frame(commands::TOCLIENT_ACCESS_DENIED, &msg).expect("encode");
        assert_eq!(via_message, via_frame);
    }

    #[test]
    fn command_ids_survive_round_trip() {
        for cmd in [
            commands::TOSERVER_INIT,
            commands::TOCLIENT_HELLO,
            commands::TOCLIENT_ACCESS_DENIED,
        ] {
            let frame = encode_frame(cmd, &"").expect("encode");
            let (decoded_cmd, payload) = decode_frame(&frame).expect("decode");
            assert_eq!(decoded_cmd, cmd);
            // Payload vacío de "" (u64 de longitud 0 en bincode).
            assert_eq!(payload.len(), 8);
        }
    }

    #[test]
    fn short_frames_are_rejected() {
        let err = decode_frame(&[]).expect_err("empty frame");
        assert!(matches!(err, Error::Protocol(_)));
        let err = decode_frame(&[0x00]).expect_err("one-byte frame");
        assert!(matches!(err, Error::Protocol(_)));
    }

    #[test]
    fn header_only_frame_has_empty_payload() {
        let (cmd, payload) = decode_frame(&[0xAB, 0xCD]).expect("decode");
        assert_eq!(cmd, 0xABCD);
        assert!(payload.is_empty());
    }

    #[test]
    fn corrupt_payload_is_rejected() {
        // Basura que no puede formar un ToServerInit válido.
        let err = decode_message::<ToServerInit>(&[0xDE, 0xAD, 0xBE, 0xEF]).expect_err("garbage");
        assert!(matches!(err, Error::Protocol(_)));
        // Payload vacío.
        let err = decode_message::<ToServerInit>(&[]).expect_err("empty");
        assert!(matches!(err, Error::Protocol(_)));
        // Serialización válida de otro tipo: forma equivocada.
        let other = bincode::serialize(&1u8).expect("serialize");
        let err = decode_message::<ToServerInit>(&other).expect_err("wrong type");
        assert!(matches!(err, Error::Protocol(_)));
    }
}
