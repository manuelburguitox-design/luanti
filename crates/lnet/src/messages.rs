//! Mensajes del handshake (subset fase 1).
//!
//! Las structs reflejan los campos que el Luanti upstream escribe/lee para
//! cada mensaje, verificados en `src/network/networkprotocol.h` y en los
//! handlers de paquetes `serverpackethandler.cpp` /
//! `clientpackethandler.cpp` (tag 5.7.0); cada struct cita su fuente.
//!
//! La serialización es `bincode` (no el formato wire del C++); la
//! compatibilidad con el motor original es objetivo de la fase 2 según
//! `NOTES.md`.

use serde::{Deserialize, Serialize};

/// Payload de [`crate::TOSERVER_INIT`] (cliente → servidor, id `0x02`).
///
/// Primer paquete que envía el cliente tras conectar. Orden de campos
/// verificado en `src/network/serverpackethandler.cpp` upstream
/// (`Server::handleCommand_Init`):
/// `client_max >> supp_compr_modes >> min_net_proto_version
/// >> max_net_proto_version >> playerName`.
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
}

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
        }
    }

    fn sample_hello() -> ToClientHello {
        ToClientHello {
            serialization_ver: 1,
            compression_mode: 0,
            proto_version: 2,
            auth_methods: 0b101,
            legacy_player_name_casing: "Alice".to_owned(),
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
}
