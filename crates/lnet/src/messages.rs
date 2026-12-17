//! Mensajes del protocolo de red: handshake (fase 1) y transferencia de
//! bloques (fase 2).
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
}
