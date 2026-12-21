//! Definición de herramientas: daño, durabilidad y grupos de nodo cavables.
//!
//! Subset de `ItemDefinition`/`ToolDefinition` upstream: cada herramienta
//! tiene un tipo (pico, pala, hacha…), daño por uso, durabilidad máxima y
//! los grupos de nodo que puede cavar eficazmente.

use serde::{Deserialize, Serialize};

/// Tipo de herramienta: determina qué grupos de nodo puede cavar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolType {
    /// Pico: cavar piedra, mineral, obsidiana…
    #[default]
    Pickaxe,
    /// Pala: cavar tierra, arena, grava, nieve…
    Shovel,
    /// Hacha: cavar madera, troncos, hojas…
    Axe,
    /// Espada: daño a entidades (no cavar nodos).
    Sword,
    /// Pala/azada: labrar tierra para cultivo.
    Hoe,
}

/// Definición de herramienta: daño, durabilidad y grupos cavables.
///
/// No deriva `Eq` porque contiene `dig_speed: f32` que no implementa `Eq`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    /// Tipo de herramienta.
    pub tool_type: ToolType,
    /// Daño que inflige al usar la herramienta (entidades o nodos).
    pub damage: u16,
    /// Durabilidad máxima (usos antes de romperse; 0 = sin durabilidad).
    pub max_durability: u16,
    /// Grupos de nodo que esta herramienta puede cavar eficazmente
    /// (p. ej. `"stone"`, `"wood"`, `"dirt"`).
    #[serde(default)]
    pub diggable_groups: Vec<String>,
    /// Velocidad de cavado relativa (1.0 = base; mayor = más rápido).
    #[serde(default = "default_speed")]
    pub dig_speed: f32,
}

impl Default for ToolDef {
    fn default() -> Self {
        Self {
            tool_type: ToolType::Pickaxe,
            damage: 1,
            max_durability: 0,
            diggable_groups: Vec::new(),
            dig_speed: 1.0,
        }
    }
}

impl ToolDef {
    /// Crea una herramienta con tipo, daño y durabilidad.
    #[must_use]
    pub fn new(tool_type: ToolType, damage: u16, max_durability: u16) -> Self {
        Self {
            tool_type,
            damage,
            max_durability,
            diggable_groups: Vec::new(),
            dig_speed: 1.0,
        }
    }

    /// ¿Tiene la herramienta durabilidad limitada?
    #[must_use]
    pub fn has_durability(&self) -> bool {
        self.max_durability > 0
    }

    /// ¿Puede cavar un nodo del grupo dado?
    #[must_use]
    pub fn can_dig_group(&self, group: &str) -> bool {
        self.diggable_groups.contains(&group.to_string())
    }

    /// Daño actual restante (0 = rota). Devuelve la durabilidad restante.
    #[must_use]
    pub fn remaining_durability(&self, current_durability: u16) -> u16 {
        self.max_durability.saturating_sub(current_durability)
    }
}

/// Velocidad de cavado por defecto.
fn default_speed() -> f32 {
    1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pickaxe_can_dig_stone() {
        let tool = ToolDef::new(ToolType::Pickaxe, 2, 100)
            .with_group("stone")
            .with_group("ore");
        assert!(tool.can_dig_group("stone"));
        assert!(tool.can_dig_group("ore"));
        assert!(!tool.can_dig_group("wood"));
    }

    #[test]
    fn shovel_can_dig_dirt() {
        let tool = ToolDef::new(ToolType::Shovel, 1, 50).with_group("dirt");
        assert!(tool.can_dig_group("dirt"));
        assert!(!tool.can_dig_group("stone"));
    }

    #[test]
    fn tool_without_durability_is_infinite() {
        let tool = ToolDef::new(ToolType::Sword, 3, 0);
        assert!(!tool.has_durability());
        assert_eq!(tool.remaining_durability(0), 0);
    }

    #[test]
    fn durability_decreases() {
        let tool = ToolDef::new(ToolType::Pickaxe, 2, 10);
        assert_eq!(tool.remaining_durability(0), 10);
        assert_eq!(tool.remaining_durability(5), 5);
        assert_eq!(tool.remaining_durability(10), 0);
        assert_eq!(tool.remaining_durability(15), 0);
    }

    #[test]
    fn sword_cannot_dig() {
        let tool = ToolDef::new(ToolType::Sword, 5, 0);
        assert!(!tool.can_dig_group("stone"));
        assert!(!tool.can_dig_group("wood"));
    }

    impl ToolDef {
        #[allow(dead_code)]
        fn with_group(mut self, group: &str) -> Self {
            self.diggable_groups.push(group.to_string());
            self
        }
    }
}
