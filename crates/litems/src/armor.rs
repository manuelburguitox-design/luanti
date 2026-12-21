//! Definición de armaduras: protección por parte del cuerpo.
//!
//! Subset de `ArmorDefinition` upstream: cada pieza de armadura cubre una
//! parte del cuerpo y aporta un valor de protección.

use serde::{Deserialize, Serialize};

/// Parte del cuerpo que cubre la armadura.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArmorType {
    /// Casco (cabeza).
    Helmet,
    /// Pechera (torso).
    Chestplate,
    /// Pantalones (piernas).
    Leggings,
    /// Botas (pies).
    Boots,
}

/// Definición de armadura: protección y durabilidad.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmorDef {
    /// Parte del cuerpo que cubre.
    pub armor_type: ArmorType,
    /// Valor de protección (reduce el daño recibido).
    pub protection: u16,
    /// Durabilidad máxima (usos antes de romperse; 0 = sin durabilidad).
    pub max_durability: u16,
    /// Grupo de material (p. ej. `"leather"`, `"iron"`, `"diamond"`).
    #[serde(default)]
    pub material_group: String,
}

impl Default for ArmorDef {
    fn default() -> Self {
        Self {
            armor_type: ArmorType::Helmet,
            protection: 0,
            max_durability: 0,
            material_group: String::new(),
        }
    }
}

impl ArmorDef {
    /// Crea una armadura con tipo, protección y durabilidad.
    #[must_use]
    pub fn new(armor_type: ArmorType, protection: u16, max_durability: u16) -> Self {
        Self {
            armor_type,
            protection,
            max_durability,
            material_group: String::new(),
        }
    }

    /// ¿Tiene la armadura durabilidad limitada?
    #[must_use]
    pub fn has_durability(&self) -> bool {
        self.max_durability > 0
    }

    /// Protección total de un conjunto de armadura (suma de todas las piezas).
    #[must_use]
    pub fn total_protection(pieces: &[&ArmorDef]) -> u16 {
        pieces.iter().map(|p| p.protection).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helmet_protection() {
        let helmet = ArmorDef::new(ArmorType::Helmet, 1, 100);
        assert_eq!(helmet.protection, 1);
        assert_eq!(helmet.armor_type, ArmorType::Helmet);
    }

    #[test]
    fn chestplate_protection() {
        let chest = ArmorDef::new(ArmorType::Chestplate, 3, 200);
        assert_eq!(chest.protection, 3);
        assert_eq!(chest.armor_type, ArmorType::Chestplate);
    }

    #[test]
    fn total_protection_full_set() {
        let helmet = ArmorDef::new(ArmorType::Helmet, 1, 100);
        let chest = ArmorDef::new(ArmorType::Chestplate, 3, 200);
        let legs = ArmorDef::new(ArmorType::Leggings, 2, 150);
        let boots = ArmorDef::new(ArmorType::Boots, 1, 100);
        let total = ArmorDef::total_protection(&[&helmet, &chest, &legs, &boots]);
        assert_eq!(total, 7);
    }

    #[test]
    fn armor_without_durability() {
        let armor = ArmorDef::new(ArmorType::Boots, 1, 0);
        assert!(!armor.has_durability());
    }
}
