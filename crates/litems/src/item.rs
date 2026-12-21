//! Definicion de item y registro de items.
//!
//! Subset de ItemDefinition upstream (src/itemdef.h): nombre,
//! descripcion, stack maximo, grupo y tipo. Los campos especificos de cada
//! tipo (dano de herramienta, proteccion de armadura, hambre de comida...)
//! viven en las definiciones dedicadas de tool, armor, food, fuel y liquid.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::armor::ArmorDef;
use crate::food::FoodDef;
use crate::fuel::FuelDef;
use crate::tool::ToolDef;

/// Identificador de item: nombre unico en el registro.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ItemId(pub u16);

impl std::fmt::Display for ItemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl ItemId {
    /// Nuevo id desde un numero.
    #[must_use]
    pub fn new(id: u16) -> Self {
        Self(id)
    }

    /// Valor numerico del id.
    #[must_use]
    pub fn get(self) -> u16 {
        self.0
    }
}

/// Tipo de item: determina que definicion dedicada lleva.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ItemType {
    /// Item generico (piedra, tierra, madera cruda).
    #[default]
    Raw,
    /// Herramienta (pico, pala, hacha, espada). Ver ToolDef.
    Tool,
    /// Armadura (casco, pechera, piernas, botas). Ver ArmorDef.
    Armor,
    /// Comida (pan, manzana, carne). Ver FoodDef.
    Food,
    /// Combustible para horno (carbon, leña). Ver FuelDef.
    Fuel,
    /// Maquina (horno, cofre, dispensador). Las maquinas se definen por
    /// contenido de nodo + metadatos.
    Machine,
    /// Liquid (agua, lava). Ver LiquidDef.
    Liquid,
}

/// Definicion de un item: propiedades compartidas por todos los tipos.
///
/// No deriva Eq porque contiene f32 (velocidad de cavado de herramientas,
/// etc.) que no implementa Eq. Usa PartialEq para comparaciones.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemDef {
    /// Nombre unico del item (p. ej. default:wood, default:stone).
    pub name: String,
    /// Descripcion legible (opcional).
    #[serde(default)]
    pub description: String,
    /// Stack maximo (1..=65535; default 99 como upstream).
    #[serde(default)]
    pub stack_max: u16,
    /// Grupo del item (p. ej. stone, wood, metal). Usado por recetas y
    /// herramientas para determinar que nodos puede cavar.
    #[serde(default)]
    pub group: String,
    /// Tipo de item: determina que definicion dedicada aplica.
    #[serde(default)]
    pub item_type: ItemType,
    /// Definicion de herramienta (solo si item_type == Tool).
    #[serde(default)]
    pub tool: Option<ToolDef>,
    /// Definicion de armadura (solo si item_type == Armor).
    #[serde(default)]
    pub armor: Option<ArmorDef>,
    /// Definicion de comida (solo si item_type == Food).
    #[serde(default)]
    pub food: Option<FoodDef>,
    /// Definicion de combustible (solo si item_type == Fuel).
    #[serde(default)]
    pub fuel: Option<FuelDef>,
}

impl Default for ItemDef {
    fn default() -> Self {
        Self::new("default:unknown", "Item desconocido")
    }
}

impl ItemDef {
    /// Crea un item generico (Raw) con nombre y descripcion.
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

    /// Es el item una herramienta?
    #[must_use]
    pub fn is_tool(&self) -> bool {
        self.item_type == ItemType::Tool
    }

    /// Es el item una armadura?
    #[must_use]
    pub fn is_armor(&self) -> bool {
        self.item_type == ItemType::Armor
    }

    /// Es el item comida?
    #[must_use]
    pub fn is_food(&self) -> bool {
        self.item_type == ItemType::Food
    }

    /// Es el item combustible?
    #[must_use]
    pub fn is_fuel(&self) -> bool {
        self.item_type == ItemType::Fuel
    }

    /// Es el item una maquina?
    #[must_use]
    pub fn is_machine(&self) -> bool {
        self.item_type == ItemType::Machine
    }

    /// Es el item un liquido?
    #[must_use]
    pub fn is_liquid(&self) -> bool {
        self.item_type == ItemType::Liquid
    }
}

/// Errores del registro de items.
#[derive(Debug, Error)]
pub enum ItemRegistryError {
    /// El nombre del item esta vacio.
    #[error("item name must not be empty")]
    EmptyName,
    /// El item ya esta registrado con este nombre.
    #[error("item '{name}' already registered (id {id})")]
    DuplicateName {
        /// Nombre duplicado.
        name: String,
        /// Id existente.
        id: ItemId,
    },
    /// El item no existe en el registro.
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

/// Registro de items: nombre -> ItemDef e id -> ItemDef.
///
/// Los ids se asignan secuencialmente al registrar. La iteracion es
/// determinista (orden de registro) gracias a BTreeMap por nombre.
///
/// No deriva Eq porque ItemDef contiene f32 (velocidad de cavado de
/// herramientas, etc.) que no implementa Eq.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemRegistry {
    /// Nombre -> id.
    by_name: BTreeMap<String, ItemId>,
    /// Id -> definicion.
    by_id: BTreeMap<ItemId, ItemDef>,
    /// Siguiente id a asignar.
    next_id: u16,
}

impl ItemRegistry {
    /// Registro vacio.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Numero de items registrados.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Esta vacio el registro?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Registra un item y devuelve su id asignado.
    ///
    /// # Errors
    ///
    /// ItemRegistryError::EmptyName si el nombre esta vacio;
    /// ItemRegistryError::DuplicateName si el nombre ya existe.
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

    /// Devuelve el id de un item por nombre, si existe.
    #[must_use]
    pub fn id_of(&self, name: &str) -> Option<ItemId> {
        self.by_name.get(name).copied()
    }

    /// Devuelve la definicion por id, si existe.
    #[must_use]
    pub fn get(&self, id: ItemId) -> Option<&ItemDef> {
        self.by_id.get(&id)
    }

    /// Devuelve la definicion por nombre, si existe.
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
        self.ids()
            .iter()
            .filter_map(|id| self.by_id.get(id))
            .collect()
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
            .register(ItemDef::new("", "vacio"))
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
        assert!(reg
            .get_by_name("default:pick_wood")
            .expect("found")
            .is_tool());

        let mut armor = ItemDef::new("default:armor_steel", "Armadura de acero");
        armor.item_type = ItemType::Armor;
        reg.register(armor).expect("armor");
        assert!(reg
            .get_by_name("default:armor_steel")
            .expect("found")
            .is_armor());
    }
}
