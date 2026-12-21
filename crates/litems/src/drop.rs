//! Definición de drops de nodo: qué ítems suelta un nodo al cavar.
//!
//! Subset de la semántica de drops upstream: cada contenido de nodo puede
//! declarar qué ítem suelta al ser cavado, con probabilidad y cantidad.

use serde::{Deserialize, Serialize};

/// Definición de drop de nodo: ítem soltado al cavar.
///
/// No deriva `Eq` porque contiene `chance: f32` que no implementa `Eq`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeDrop {
    /// Nombre del ítem soltado (debe existir en el registro de ítems).
    pub item: String,
    /// Cantidad soltada por cavada (1..=stack_max del ítem).
    pub count: u16,
    /// Probabilidad de soltar (0.0 = nunca, 1.0 = siempre).
    #[serde(default = "default_chance")]
    pub chance: f32,
}

/// Probabilidad por defecto (siempre suelta). Función libre para usarla
/// con `#[serde(default = "default_chance")]`.
pub fn default_chance() -> f32 {
    1.0
}

impl Default for NodeDrop {
    fn default() -> Self {
        Self {
            item: String::new(),
            count: 1,
            chance: 1.0,
        }
    }
}

impl NodeDrop {
    /// Crea un drop con ítem y cantidad.
    #[must_use]
    pub fn new(item: impl Into<String>, count: u16) -> Self {
        Self {
            item: item.into(),
            count,
            chance: 1.0,
        }
    }

    /// ¿Es un drop válido (ítem con nombre y count ≥ 1)?
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.item.is_empty() && self.count >= 1
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stone_drops_cobblestone() {
        let drop = NodeDrop::new("default:cobblestone", 1);
        assert_eq!(drop.item, "default:cobblestone");
        assert_eq!(drop.count, 1);
        assert!((drop.chance - 1.0).abs() < f32::EPSILON);
        assert!(drop.is_valid());
    }

    #[test]
    fn ore_drops_with_chance() {
        let drop = NodeDrop::new("default:gold_ingot", 1).with_chance(0.3);
        assert!((drop.chance - 0.3).abs() < f32::EPSILON);
        assert!(drop.is_valid());
    }

    #[test]
    fn invalid_drop_empty_item() {
        let drop = NodeDrop::new("", 1);
        assert!(!drop.is_valid());
    }

    #[test]
    fn invalid_drop_zero_count() {
        let drop = NodeDrop::new("default:stone", 0);
        assert!(!drop.is_valid());
    }

    impl NodeDrop {
        #[allow(dead_code)]
        fn with_chance(mut self, chance: f32) -> Self {
            self.chance = chance;
            self
        }
    }
}
