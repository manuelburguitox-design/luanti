//! # lcore — fundamentos del motor
//!
//! Tipos compartidos por la reescritura en Rust del motor de Luanti:
//! coordenadas, identificadores de nodo y tipos de error. El resto de los
//! crates (`lmap`, `lnet`, `lserver`) se apoyan en este.
//!
//! La semántica sigue al motor C++ original (ver upstream
//! `luanti-org/luanti`); la bitácora de la migración está en `NOTES.md`.

pub mod coords;
pub mod error;
pub mod node;

pub use coords::{V3F, V3S};
pub use error::{Error, Result};
pub use node::NodeId;

/// Lado (en nodos) de un MapBlock cúbico.
///
/// Mismo valor que `MAP_BLOCKSIZE` de Luanti (ver `src/constants.h` upstream).
pub const MAP_BLOCK_SIZE: i16 = 16;

/// Total de nodos dentro de un MapBlock: 16³ = 4096.
pub const MAP_BLOCK_AREA: i32 = 4096;

/// Versión de la API del motor (Fase 16).
///
/// Se incrementa cuando cambia el protocolo de red, los comandos de mods,
/// los mensajes de cable o el formato de guardado. Clientes y servidores
/// negocian en el handshake: si difieren, se rechaza la conexión con una
/// denegación versión. Los mods pueden consultarla con `get_api_version` para
/// saber qué funcionalidades están disponibles.
///
/// Semántica: MAJOR.MINOR.PATCH empaquetado en u32
/// (MAJOR << 16 | MINOR << 8 | PATCH).
/// - MAJOR: cambio incompatible (protocolo, comandos de mods, formato).
/// - MINOR: nueva funcionalidad retrocompatible.
/// - PATCH: corrección sin cambios de API.
pub const API_VERSION: u32 = 0x0001_00_00; // 1.0.0

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_constants_match_luanti() {
        assert_eq!(MAP_BLOCK_SIZE, 16);
        assert_eq!(MAP_BLOCK_AREA, (MAP_BLOCK_SIZE as i32).pow(3));
    }
}
