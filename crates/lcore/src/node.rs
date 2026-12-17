//! Identificadores de nodo/contenido.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Identificador de contenido de un nodo.
///
/// En Luanti el id de contenido viaja dentro de `MapNode::param0` junto a
/// flags; aquí se conserva el id plano y el encoding de params pertenece a
/// `lmap`. El id `0` está reservado al contenido "ignore"
/// (nodo desconocido/marca posicion).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct NodeId(pub u16);

impl NodeId {
    /// Id 0: contenido "ignore" (nodo sin resolver/marca posicion).
    pub const IGNORE: Self = Self(0);

    /// Valor crudo del id.
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignore_is_zero() {
        assert_eq!(NodeId::IGNORE.get(), 0);
        assert_eq!(NodeId::IGNORE, NodeId(0));
    }

    #[test]
    fn display_shows_number() {
        assert_eq!(NodeId(42).to_string(), "42");
    }
}
