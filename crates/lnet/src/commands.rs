//! Ids de comando del protocolo de red de Luanti (subset fase 1).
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

/// `TOCLIENT_ACCESS_DENIED` — el servidor rechaza la conexión
/// (servidor → cliente).
///
/// Id verificado en `src/network/networkprotocol.h` upstream, enum
/// `ToClientCommand`: `TOCLIENT_ACCESS_DENIED = 0x0A` (Luanti 5.7.0;
/// idéntico en `master`). Payload: [`crate::ToClientAccessDenied`].
pub const TOCLIENT_ACCESS_DENIED: u16 = 0x0A;

/// Devuelve un nombre legible de `cmd` para debugging y logs.
///
/// Cubre los ids definidos en este módulo; un id desconocido devuelve
/// `"UNKNOWN"`. Nota: `0x02` existe en las dos direcciones
/// (`TOSERVER_INIT` y `TOCLIENT_HELLO`), así que su nombre es combinado:
/// `"TOSERVER_INIT/TOCLIENT_HELLO"`.
pub fn command_name(cmd: u16) -> &'static str {
    match cmd {
        TOSERVER_INIT => "TOSERVER_INIT/TOCLIENT_HELLO",
        TOCLIENT_ACCESS_DENIED => "TOCLIENT_ACCESS_DENIED",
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
    fn command_name_covers_defined_ids() {
        assert_eq!(command_name(TOSERVER_INIT), "TOSERVER_INIT/TOCLIENT_HELLO");
        assert_eq!(
            command_name(TOCLIENT_ACCESS_DENIED),
            "TOCLIENT_ACCESS_DENIED"
        );
    }

    #[test]
    fn command_name_of_unknown_id() {
        assert_eq!(command_name(0x0000), "UNKNOWN");
        assert_eq!(command_name(0x000B), "UNKNOWN");
        assert_eq!(command_name(0xFFFF), "UNKNOWN");
    }
}
