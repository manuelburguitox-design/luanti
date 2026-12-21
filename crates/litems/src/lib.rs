//! # litems — registro de ítems, herramientas, armaduras, comida y más
//!
//! Crate de definiciones de ítems para la Fase 14 (Ítems, herramientas y
//! máquinas). Proporciona el mecanismo genérico de registro de ítems
//! ([`ItemRegistry`]); el contenido concreto (ítems del juego, recetas de
//! horno, máquinas…) lo registrarán después los mods/capas de contenido.
//!
//! # Diseño (verificada contra `src/itemdef.h` / `src/item.cpp` /
//! `src/armor.cpp` / `src/food.cpp` de luanti-org/luanti master)
//!
//! * Cada ítem tiene un [`ItemDef`] con nombre, descripción, stack máximo,
//!   grupo y tipo ([`ItemType`]).
//! * Los tipos [`Tool`], [`Armor`], [`Food`] y [`Fuel`] llevan definiciones
//!   dedicadas ([`ToolDef`], [`ArmorDef`], [`FoodDef`], [`FuelDef`]).
//! * Los nodos del mundo pueden declarar qué ítems sueltan al cavar
//!   ([`NodeDrop`]).
//! * Los líquidos (agua, lava) tienen su propia definición ([`LiquidDef`]).
//! * Todo es pura lógica (sin E/S, sin red), testeable de forma determinista.

pub mod armor;
pub mod drop;
pub mod food;
pub mod fuel;
pub mod item;
pub mod liquid;
pub mod tool;

pub use armor::{ArmorDef, ArmorType};
pub use drop::NodeDrop;
pub use food::FoodDef;
pub use fuel::FuelDef;
pub use item::{ItemDef, ItemRegistry, ItemType};
pub use liquid::{LiquidDef, LiquidType};
pub use tool::{ToolDef, ToolType};
