//! Ids de comando del protocolo de red de Luanti (fase 1: handshake;
//! fase 2: transferencia de bloques; fase 3: `INIT2`/aceptación de auth).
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
}
