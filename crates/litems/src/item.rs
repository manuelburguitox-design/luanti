//! Definición de ítem y registro de ítems.
//!
//! Subset de `ItemDefinition` upstream (`src/itemdef.h`): nombre,
//! descripción, stack máximo, grupo y tipo. Los campos específicos de cada
//! tipo (daño de herramienta, protección de armadura, hambre de comida…)
//! viven en las definiciones dedicadas de [`tool`], [`armor`], [`food`],
//! [`fuel`] y [`liquid`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::armor::ArmorDef;
use crate::food::FoodDef;
use crate::fuel::FuelDef;
use crate::tool::ToolDef;

/// Identificador de ítem (nombre único en el registro).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ItemId(pub u16);

impl std::fmt::Display for ItemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl ItemId {
    /// Nuevo id desde un número.
    #[must_use]
    pub fn new(id: u16) -> Self {
        Self(id)
    }

    /// Valor numérico del id.
    #[must_use]
    pub fn get(self) -> u16 {
        self.0
    }
}

/// Tipo de ítem: determina qué definición dedicada lleva.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ItemType {
    /// Ítem genérico (piedra, tierra, madera cruda…).
    #[default]
    Raw,
    /// Herramienta (pico, pala, hacha, espada…). Ver [`ToolDef`].
    Tool,
    /// Armadura (casco, pechera, piernas, botas). Ver [`ArmorDef`].
    Armor,
    /// Comida (pan, manzana, carne…). Ver [`FoodDef`].
    Food,
    /// Combustible para horno (carbón, leña…). Ver [`FuelDef`].
    Fuel,
    /// Máquina (horno, cofre, dispensador…). Ver [`LiquidDef`] no aplica;
    /// las máquinas se definen por contenido de nodo + metadatos.
    Machine,
    /// Líquido (agua, lava). Ver [`LiquidDef`].
    Liquid,
}

/// Definición de un ítem: propiedades compartidas por todos los tipos.
///
/// No deriva `Eq` porque contiene `f32` (velocidad de cavado de herramientas,
/// etc.) que no implementa `Eq`. Usa [`PartialEq`] para comparaciones.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemDef {
    /// Nombre único del ítem (p. ej. `"default:wood"`, `"default:stone"`).
    pub name: String,
    /// Descripción legible (opcional).
    #[serde(default)]
    pub description: String,
    /// Stack máximo (1..=65535; default 99 como upstream).
    #[serde(default = "default_stack_max")]
    pub stack_max: u16,
    /// Grupo del ítem (p. ej. `"stone"`, `"wood"`, `"metal"`). Usado por
    /// recetas y herramientas para determinar qué nodos puede cavar.
    #[serde(default)]
    pub group: String,
    /// Tipo de ítem: determina qué definición dedicada aplica.
    #[serde(default)]
    pub item_type: ItemType,
    /// Definición de herramienta (solo si `item_type == Tool`).
    #[serde(default)]
    pub tool: Option<ToolDef>,
    /// Definición de armadura (solo si `item_type == Armor`).
    #[serde(default)]
    pub armor: Option<ArmorDef>,
    /// Definición de comida (solo si `item_type == Food`).
    #[serde(default)]
    pub food: Option<FoodDef>,
    /// Definición de combustible (solo si `item_type == Fuel`).
    #[serde(default)]
    pub fuel: Option<FuelDef>,
}

impl Default for ItemDef {
    fn default() -> Self {
        Self::new("default:unknown", "Ítem desconocido")
    }
}

impl ItemDef {
    /// Crea un ítem genérico (Raw) con nombre y descripción.
    #[must_use]
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            stack_max: 99,
            group: String::new(),
            item_type: ItemType::Raw,
            tool: None,
            armor: None,
            food: None,
            fuel: None,
        }
    }

    /// ¿Es el ítem una herramienta?
    #[must_use]
    pub fn is_tool(&self) -> bool {
        self.item_type == ItemType::Tool
    }

    /// ¿Es el ítem una armadura?
    #[must_use]
    pub fn is_armor(&self) -> bool {
        self.item_type == ItemType::Armor
    }

    /// ¿Es el ítem comida?
    #[must_use]
    pub fn is_food(&self) -> bool {
        self.item_type == ItemType::Food
    }

    /// ¿Es el ítem combustible?
    #[must_use]
    pub fn is_fuel(&self) -> bool {
        self.item_type == ItemType::Fuel
    }

    /// ¿Es el ítem una máquina?
    #[must_use]
    pub fn is_machine(&self) -> bool {
        self.item_type == ItemType::Machine
    }

    /// ¿Es el ítem un líquido?
    #[must_use]
    pub fn is_liquid(&self) -> bool {
        self.item_type == ItemType::Liquid
    }
}

/// Stack máximo por defecto.
fn default_stack_max() -> u16 {
    99
}

/// Errores del registro de ítems.
#[derive(Debug, Error)]
pub enum ItemRegistryError {
    /// El nombre del ítem está vacío.
    #[error("item name must not be empty")]
    EmptyName,
    /// El ítem ya está registrado con este nombre.
    #[error("item '{name}' already registered (id {id})")]
    DuplicateName {
        /// Nombre duplicado.
        name: String,
        /// Id existente.
        id: ItemId,
    },
    /// El ítem no existe en el registro.
    #[error("item '{name}' not found")]
    NotFound {
        /// Nombre no encontrado.
        name: String,
    },
    /// El id no existe en el registro.
    #[error("item id {id} not found")]
    NotFoundById {
        /// Id no encontrado.
        id: ItemId,
    },
}

/// Registro de ítems: nombre → [`ItemDef`] e id → [`ItemDef`].
///
/// Los ids se asignan secuencialmente al registrar. La iteración es
/// determinista (orden de registro) gracias a `BTreeMap` por nombre.
///
/// No deriva `Eq` porque `ItemDef` contiene `f32` (velocidad de cavado de
/// herramientas) que no implementa `Eq`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemRegistry {
    /// Nombre → id.
    by_name: BTreeMap<String, ItemId>,
    /// Id → definición.
    by_id: BTreeMap<ItemId, ItemDef>,
    /// Siguiente id a asignar.
    next_id: u16,
}

impl ItemRegistry {
    /// Registro vacío.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Número de ítems registrados.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// ¿Está vacío el registro?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Registra un ítem y devuelve su id asignado.
    ///
    /// # Errors
    ///
    /// [`ItemRegistryError::EmptyName`] si el nombre está vacío;
    /// [`ItemRegistryError::DuplicateName`] si el nombre ya existe.
    pub fn register(&mut self, def: ItemDef) -> Result<ItemId, ItemRegistryError> {
        if def.name.is_empty() {
            return Err(ItemRegistryError::EmptyName);
        }
        if self.by_name.contains_key(&def.name) {
            let id = self.by_name[&def.name];
            return Err(ItemRegistryError::DuplicateName {
                name: def.name.clone(),
                id,
            });
        }
        let id = ItemId::new(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.by_name.insert(def.name.clone(), id);
        self.by_id.insert(id, def);
        Ok(id)
    }

    /// Devuelve el id de un ítem por nombre, si existe.
    #[must_use]
    pub fn id_of(&self, name: &str) -> Option<ItemId> {
        self.by_name.get(name).copied()
    }

    /// Devuelve la definición por id, si existe.
    #[must_use]
    pub fn get(&self, id: ItemId) -> Option<&ItemDef> {
        self.by_id.get(&id)
    }

    /// Devuelve la definición por nombre, si existe.
    #[must_use]
    pub fn get_by_name(&self, name: &str) -> Option<&ItemDef> {
        self.id_of(name).and_then(|id| self.by_id.get(&id))
    }

    /// Lista todos los ids en orden de registro (ascendente por id).
    #[must_use]
    pub fn ids(&self) -> Vec<ItemId> {
        let mut ids: Vec<ItemId> = self.by_id.keys().copied().collect();
        ids.sort_by_key(|id| id.0);
        ids
    }

    /// Lista todas las definiciones en orden de registro.
    #[must_use]
    pub fn defs(&self) -> Vec<&ItemDef> {
        self.ids().iter().filter_map(|id| self.by_id.get(id)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_and_get_by_name() {
        let mut reg = ItemRegistry::new();
        let id = reg
            .register(ItemDef::new("default:wood", "Madera"))
            .expect("register wood");
        assert_eq!(reg.id_of("default:wood"), Some(id));
        let def = reg.get(id).expect("get def");
        assert_eq!(def.name, "default:wood");
        assert_eq!(def.stack_max, 99);
        assert_eq!(def.item_type, ItemType::Raw);
    }

    #[test]
    fn duplicate_name_is_rejected() {
        let mut reg = ItemRegistry::new();
        reg.register(ItemDef::new("default:wood", "Madera"))
            .expect("first register");
        let err = reg
            .register(ItemDef::new("default:wood", "Madera dup"))
            .expect_err("dup register");
        assert!(matches!(err, ItemRegistryError::DuplicateName { .. }));
    }

    #[test]
    fn empty_name_is_rejected() {
        let mut reg = ItemRegistry::new();
        let err = reg
            .register(ItemDef::new("", "vacío"))
            .expect_err("empty name");
        assert!(matches!(err, ItemRegistryError::EmptyName));
    }

    #[test]
    fn not_found_returns_none() {
        let reg = ItemRegistry::new();
        assert_eq!(reg.id_of("default:inexistente"), None);
        assert_eq!(reg.get(ItemId::new(0)), None);
        assert_eq!(reg.get_by_name("default:inexistente"), None);
    }

    #[test]
    fn ids_are_sequential_and_sorted() {
        let mut reg = ItemRegistry::new();
        let id_a = reg.register(ItemDef::new("a", "a")).expect("a");
        let id_b = reg.register(ItemDef::new("b", "b")).expect("b");
        let id_c = reg.register(ItemDef::new("c", "c")).expect("c");
        assert_eq!(id_a.get(), 0);
        assert_eq!(id_b.get(), 1);
        assert_eq!(id_c.get(), 2);
        let ids = reg.ids();
        assert_eq!(ids, vec![id_a, id_b, id_c]);
    }

    #[test]
    fn tool_and_armor_flags() {
        let mut reg = ItemRegistry::new();
        let mut tool = ItemDef::new("default:pick_wood", "Pico de madera");
        tool.item_type = ItemType::Tool;
        reg.register(tool).expect("tool");
        assert!(reg.get_by_name("default:pick_wood").expect("found").is_tool());

        let mut armor = ItemDef::new("default:armor_steel", "Armadura de acero");
        armor.item_type = ItemType::Armor;
        reg.register(armor).expect("armor");
        assert!(reg.get_by_name("default:armor_steel").expect("found").is_armor());
    }
}
